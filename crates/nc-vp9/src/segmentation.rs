//! VP9 segmentation in the subset: `segmentation_params` of the
//! uncompressed header (VP9 §6.2.11 / §7.2.10; libvpx
//! `vp9_decodeframe.c` `setup_segmentation`, BSD-3-Clause, see
//! `THIRD_PARTY.md`) and the per-block segment id.
//!
//! Supported: an explicit segment map every enabled frame (`update_map`
//! = 1, no temporal prediction) and the per-segment loop-filter level
//! (`SEG_LVL_ALT_LF`, absolute or a delta from the frame level). The
//! segment features persist across frames until a key frame resets them.

use nc_common::BitWriter;
use nc_common::decode::{BitReader, DecodeError, Result};

/// `MAX_SEGMENTS`.
pub(crate) const MAX_SEGMENTS: usize = 8;
/// `SEG_TREE_PROBS`: node probabilities of the segment-id tree.
pub(crate) const TREE_PROBS: usize = MAX_SEGMENTS - 1;
/// `vp9_segment_tree`: a balanced tree over the eight ids.
pub(crate) const SEGMENT_TREE: &crate::tree::Tree =
    &[2, 4, 6, 8, 10, 12, 0, -1, -2, -3, -4, -5, -6, -7];
/// A tree probability left at `MAX_PROB` is not sent.
const MAX_PROB: u8 = 255;
const PROB_BITS: u32 = 8;
/// Magnitude bits of `SEG_LVL_ALT_LF` data (`get_unsigned_bits(63)`).
/// Its features are coded in the order `SEG_LVL_ALT_Q`, `_ALT_LF`,
/// `_REF_FRAME`, `_SKIP`; only `_ALT_LF` is supported.
const ALT_LF_BITS: u32 = 6;
/// Largest filter level.
const MAX_FILTER_LEVEL: i32 = 63;

/// The segment features in force (decoder state across frames).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct SegmentFeatures {
    /// `abs_delta`: feature data replaces the frame value instead of
    /// adjusting it.
    pub absolute: bool,
    /// `SEG_LVL_ALT_LF` data of each segment.
    pub filter: [Option<i8>; MAX_SEGMENTS],
}

impl SegmentFeatures {
    /// Filter level of every segment for frame level `level`
    /// (`vp9_loop_filter_frame_init`).
    pub(crate) fn filter_levels(&self, level: u8) -> [u8; MAX_SEGMENTS] {
        self.filter.map(|data| match data {
            None => level,
            Some(data) => {
                let base = if self.absolute { 0 } else { i32::from(level) };
                (base + i32::from(data)).clamp(0, MAX_FILTER_LEVEL) as u8
            }
        })
    }
}

/// One frame's `segmentation_params`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Segmentation {
    pub enabled: bool,
    /// Segment-id tree probabilities of this frame's map.
    pub tree_probs: [u8; TREE_PROBS],
    /// Whether this frame sends `features` (otherwise they carry over).
    pub update_data: bool,
    /// The features in force after this header.
    pub features: SegmentFeatures,
}

impl Segmentation {
    /// Segmentation off; `features` carry over unchanged.
    pub(crate) fn disabled(features: SegmentFeatures) -> Self {
        Self {
            enabled: false,
            tree_probs: [MAX_PROB; TREE_PROBS],
            update_data: false,
            features,
        }
    }

    /// The filter level of each segment, if the frame codes segment ids.
    pub(crate) fn active_filter_levels(&self, level: u8) -> Option<[u8; MAX_SEGMENTS]> {
        self.enabled.then(|| self.features.filter_levels(level))
    }

    pub(crate) fn write(&self, bits: &mut BitWriter) {
        bits.put_bit(self.enabled);
        if !self.enabled {
            return;
        }
        bits.put_bit(true); // update_map
        for &prob in &self.tree_probs {
            bits.put_bit(prob != MAX_PROB);
            if prob != MAX_PROB {
                bits.put_bits(u32::from(prob), PROB_BITS);
            }
        }
        bits.put_bit(false); // temporal_update
        bits.put_bit(self.update_data);
        if !self.update_data {
            return;
        }
        bits.put_bit(self.features.absolute);
        for filter in self.features.filter {
            bits.put_bit(false); // SEG_LVL_ALT_Q
            bits.put_bit(filter.is_some());
            if let Some(data) = filter {
                bits.put_bits(u32::from(data.unsigned_abs()), ALT_LF_BITS);
                bits.put_bit(data < 0);
            }
            bits.put_bit(false); // SEG_LVL_REF_FRAME
            bits.put_bit(false); // SEG_LVL_SKIP
        }
    }

    /// Parse against the features in force before the frame (`state`,
    /// already reset on key frames).
    pub(crate) fn parse(bits: &mut BitReader<'_>, state: SegmentFeatures) -> Result<Self> {
        if !bits.read_bit()? {
            return Ok(Self::disabled(state));
        }
        if !bits.read_bit()? {
            return Err(DecodeError::Unsupported("VP9 segment map without update"));
        }
        let mut tree_probs = [MAX_PROB; TREE_PROBS];
        for prob in &mut tree_probs {
            if bits.read_bit()? {
                *prob = bits.read_bits(PROB_BITS)? as u8;
            }
        }
        if bits.read_bit()? {
            return Err(DecodeError::Unsupported("VP9 temporal segment map"));
        }
        let update_data = bits.read_bit()?;
        let mut features = state;
        if update_data {
            features = SegmentFeatures {
                absolute: bits.read_bit()?,
                filter: [None; MAX_SEGMENTS],
            };
            for filter in &mut features.filter {
                if bits.read_bit()? {
                    return Err(DecodeError::Unsupported("VP9 segment quantizer"));
                }
                if bits.read_bit()? {
                    let magnitude =
                        (bits.read_bits(ALT_LF_BITS)? as i32).min(MAX_FILTER_LEVEL) as i8;
                    *filter = Some(if bits.read_bit()? {
                        -magnitude
                    } else {
                        magnitude
                    });
                }
                if bits.read_bit()? || bits.read_bit()? {
                    return Err(DecodeError::Unsupported("VP9 segment reference or skip"));
                }
            }
        }
        Ok(Self {
            enabled: true,
            tree_probs,
            update_data,
            features,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_round_trip() {
        let features = SegmentFeatures {
            absolute: false,
            filter: [None, Some(-63), Some(5), None, None, None, None, Some(-1)],
        };
        for update_data in [false, true] {
            let segmentation = Segmentation {
                enabled: true,
                tree_probs: [255, 3, 128, 255, 1, 255, 77],
                update_data,
                features,
            };
            let mut bits = BitWriter::new();
            segmentation.write(&mut bits);
            Segmentation::disabled(features).write(&mut bits);
            bits.byte_align_zero();
            let data = bits.into_bytes();
            let mut reader = BitReader::new(&data);
            let state = if update_data {
                SegmentFeatures::default()
            } else {
                features
            };
            assert_eq!(
                Segmentation::parse(&mut reader, state).unwrap(),
                segmentation
            );
            assert_eq!(
                Segmentation::parse(&mut reader, features).unwrap(),
                Segmentation::disabled(features)
            );
        }
    }

    #[test]
    fn filter_levels_clamp() {
        let features = SegmentFeatures {
            absolute: false,
            filter: [None, Some(-63), Some(40), None, None, None, None, None],
        };
        let levels = features.filter_levels(30);
        assert_eq!(levels[..3], [30, 0, 63]);
    }
}
