//! Per-receiver VP9 stream extraction: spatial-SVC superframe stripping
//! (`L2T*`/`L3T*` and `_KEY`) via [`Vp9StreamExtractor`], and single-layer
//! temporal sub-stream classification (`L1T2`/`L1T3`) via [`access_unit_layer`].
//! VP9 carries no layer ids (§6.2), so spatial extraction follows each
//! superframe's frames (Annex B §B.1–§B.3) through the eight reference slots
//! (`refresh_frame_flags`, `ref_frame_idx`, §6.2 / §7.2) and keeps, per
//! temporal unit, the frames the target layer's frame reaches: `[S0..=Sk]`
//! in full SVC, and in K-SVC `[S0..=Sk]` on key units and `[Sk]` alone
//! otherwise (a hidden `Sk`, in other encoders' streams, with a
//! `show_existing_frame`). In a stream with a frame of delay a layer may have two
//! frames in a unit, the anchor hidden before the picture between, or only the header
//! that shows an anchor: a layer's frames are taken together. `nanocodec extract` and
//! `Decoder::set_operating_point` use it.

use nc_common::decode::{BitReader, DecodeError, Result};

use crate::superframe::show_existing_frame;
use crate::superframe::{
    FRAME_MARKER, REFS_PER_FRAME, SYNC_CODE, pack_coded_layers, read_color_config_profile0,
    split_superframe, trim_escape_padding,
};

/// Maximum spatial operating point index for VP9 (`0` = highest spatial layer,
/// `1` = middle of 3 or base of 2, `2` = lowest of 3).
pub const MAX_VP9_OPERATING_POINT: u8 = 2;

/// Target spatial view selected on [`Vp9StreamExtractor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vp9ExtractTarget {
    /// Operating point `0..=2` (`0` = highest spatial layer, `1` = one spatial
    /// step down, `2` = two spatial steps down).
    OperatingPoint(u8),
    /// Lowest spatial layer (`spatial_id = 0`) regardless of stream layer count.
    BaseOnly,
}

#[derive(Debug, Clone, Copy)]
struct FramePrefix {
    show_existing_slot: Option<u8>,
    key_frame: bool,
    show_frame: bool,
    /// `error_resilient_mode` (VP9 §6.2): the frame decodes the same
    /// whatever frame came before it.
    error_resilient: bool,
    refresh_mask: u8,
    needed_mask: u8,
    size_ref_slot: Option<u8>,
    explicit_size: Option<(usize, usize)>,
}

fn parse_frame_prefix(frame: &[u8]) -> Result<FramePrefix> {
    let mut bits = BitReader::new(frame);
    if bits.read_bits(2)? != FRAME_MARKER {
        return Err(DecodeError::Malformed("VP9 frame marker"));
    }
    let profile = u8::from(bits.read_bit()?) | (u8::from(bits.read_bit()?) << 1);
    if profile == 3 && bits.read_bit()? {
        return Err(DecodeError::Unsupported("VP9 reserved profile"));
    }
    if profile != 0 {
        return Err(DecodeError::Unsupported("VP9 profile other than 0"));
    }
    if bits.read_bit()? {
        let slot = bits.read_bits(3)? as u8;
        return Ok(FramePrefix {
            show_existing_slot: Some(slot),
            key_frame: false,
            show_frame: true,
            error_resilient: false,
            refresh_mask: 0,
            needed_mask: 1u8 << slot,
            size_ref_slot: Some(slot),
            explicit_size: None,
        });
    }
    let key_frame = !bits.read_bit()?;
    let show_frame = bits.read_bit()?;
    let error_resilient = bits.read_bit()?;
    if key_frame {
        if bits.read_bits(24)? != SYNC_CODE {
            return Err(DecodeError::Malformed("VP9 sync code"));
        }
        read_color_config_profile0(&mut bits)?;
        let w = bits.read_bits(16)? as usize + 1;
        let h = bits.read_bits(16)? as usize + 1;
        return Ok(FramePrefix {
            show_existing_slot: None,
            key_frame: true,
            show_frame,
            error_resilient,
            refresh_mask: u8::MAX,
            needed_mask: 0,
            size_ref_slot: None,
            explicit_size: Some((w, h)),
        });
    }
    parse_inter_prefix(&mut bits, show_frame, error_resilient)
}

fn parse_inter_prefix(
    bits: &mut BitReader<'_>,
    show_frame: bool,
    error_resilient: bool,
) -> Result<FramePrefix> {
    let intra_only = !show_frame && bits.read_bit()?;
    if !error_resilient {
        let _reset_ctx = bits.read_bits(2)?;
    }
    if intra_only {
        if bits.read_bits(24)? != SYNC_CODE {
            return Err(DecodeError::Malformed("VP9 intra-only sync code"));
        }
        let refresh_mask = bits.read_bits(8)? as u8;
        let w = bits.read_bits(16)? as usize + 1;
        let h = bits.read_bits(16)? as usize + 1;
        return Ok(FramePrefix {
            show_existing_slot: None,
            key_frame: false,
            show_frame,
            error_resilient,
            refresh_mask,
            needed_mask: 0,
            size_ref_slot: None,
            explicit_size: Some((w, h)),
        });
    }
    let refresh_mask = bits.read_bits(8)? as u8;
    let mut ref_slots = [0u8; REFS_PER_FRAME];
    let mut needed_mask = 0u8;
    for slot in &mut ref_slots {
        *slot = bits.read_bits(3)? as u8;
        let _sign_bias = bits.read_bit()?;
        needed_mask |= 1u8 << *slot;
    }
    let mut size_ref_slot = None;
    for &slot in &ref_slots {
        if bits.read_bit()? {
            size_ref_slot = Some(slot);
            break;
        }
    }
    let explicit_size = if size_ref_slot.is_none() {
        let w = bits.read_bits(16)? as usize + 1;
        let h = bits.read_bits(16)? as usize + 1;
        Some((w, h))
    } else {
        None
    };
    Ok(FramePrefix {
        show_existing_slot: None,
        key_frame: false,
        show_frame,
        error_resilient,
        refresh_mask,
        needed_mask,
        size_ref_slot,
        explicit_size,
    })
}

struct ScannedFrame<'a> {
    raw: &'a [u8],
    prefix: FramePrefix,
    uid: u64,
    size: Option<(usize, usize)>,
}

impl ScannedFrame<'_> {
    /// Whether this frame and `next`, the one after it in the unit, are of one layer:
    /// `next` shows this hidden one, or is the picture between that predicts from it,
    /// the only frames of a spatial stream that are not error resilient
    /// (`Vp9Backend::context_use`).
    fn shares_layer(&self, next: &Self) -> bool {
        !self.prefix.show_frame
            && self.size == next.size
            && (next.prefix.show_existing_slot.is_some() || !next.prefix.error_resilient)
    }

    /// Whether it decodes the same without the frames before `previous`, the one before
    /// it of its layer: it is error resilient or shows a slot (no previous vectors or
    /// adapted contexts, VP9 §7.2), or `previous` is hidden (`LastShowFrame` 0).
    fn stands_alone(&self, previous: Option<&Self>) -> bool {
        !self.prefix.show_frame
            || self.prefix.error_resilient
            || self.prefix.show_existing_slot.is_some()
            || previous.is_some_and(|p| !p.prefix.show_frame)
    }
}

/// Extracted VP9 packet bytes paired with the shown frame's `(width, height)`.
pub type ExtractedVp9Packet = (Vec<u8>, Option<(usize, usize)>);

/// Temporal layer (`0..temporal_layers`) of an emitted single-spatial-layer VP9
/// packet (`VP9 §6.2`, `nc_encoder::structure`):
/// - Key frames, single-layer streams (`temporal_layers == 1`), and base-layer
///   inter frames refreshing slot `0` (`refresh_frame_flags & 1 != 0`) return `0`.
/// - Non-reference inter frames (`refresh_frame_flags == 0`) return the top
///   temporal layer (`temporal_layers - 1`).
/// - Middle-layer inter frames (`refresh_frame_flags != 0` without slot `0`,
///   i.e. `T1` in `L1T3` refreshing slot `1`) return `1.min(temporal_layers - 1)`.
/// - The packets of a pair coded out of order (`display_order.rs`) return `0`: the
///   superframe that shows a slot carries the anchor, and the next packet shows it.
///
/// # Errors
///
/// Returns [`DecodeError`] if `temporal_layers` is outside `1..=3`, `packet` is
/// a multi-frame spatial superframe, or its uncompressed header is malformed.
pub fn access_unit_layer(packet: &[u8], temporal_layers: u8) -> Result<u8> {
    if !(1..=3).contains(&temporal_layers) {
        return Err(DecodeError::Unsupported(
            "VP9 temporal layer count out of range",
        ));
    }
    let shows_slot =
        |frame: &[u8]| matches!(frame, &[byte] if byte & !0b111 == show_existing_frame(0));
    let frames = split_superframe(packet);
    if shows_slot(
        frames
            .as_ref()
            .and_then(|f| f.last())
            .copied()
            .unwrap_or(packet),
    ) {
        return Ok(0);
    }
    if frames.is_some() {
        return Err(DecodeError::Unsupported(
            "VP9 spatial superframe; use --operating-point",
        ));
    }
    let prefix = parse_frame_prefix(trim_escape_padding(packet))?;
    let top = temporal_layers - 1;
    if temporal_layers == 1 || prefix.key_frame || (prefix.refresh_mask & 1) != 0 {
        Ok(0)
    } else if prefix.refresh_mask == 0 {
        Ok(top)
    } else {
        Ok(1.min(top))
    }
}

/// Stateful VP9 Annex B superframe selective-forwarding extractor (`VP9 §6.2`,
/// `Annex B §B.1–§B.3`).
///
/// Tracks the 8 DPB reference slots across temporal units and walks backward
/// slot reachability from the target spatial layer:
/// - In full SVC (`L2T*`, `L3T*`), retains `[S0..=Sk]` on every temporal unit.
/// - In K-SVC (`L2T*_KEY`, `L3T*_KEY`), retains `[S0..=Sk]` on key units and
///   `[Sk, show_existing_frame]` alone on non-key units (and standalone repairs),
///   omitting non-key units where `Sk` was dropped.
#[derive(Debug, Clone)]
pub struct Vp9StreamExtractor {
    target: Vp9ExtractTarget,
    num_layers: Option<u8>,
    layer_sizes: Vec<(usize, usize)>,
    next_uid: u64,
    stream_uids: [Option<u64>; 8],
    kept_uids: [Option<u64>; 8],
    slot_sizes: [Option<(usize, usize)>; 8],
    stripped_lower: bool,
}

impl Vp9StreamExtractor {
    /// Extractor for spatial `operating_point` (`0..=2`).
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError::Unsupported`] if `operating_point > MAX_VP9_OPERATING_POINT`.
    pub fn new(operating_point: u8) -> Result<Self> {
        Self::with_target(Vp9ExtractTarget::OperatingPoint(operating_point))
    }

    /// Extractor targeting the lowest spatial layer (`spatial_id = 0`).
    #[must_use]
    pub fn base_only() -> Self {
        Self {
            target: Vp9ExtractTarget::BaseOnly,
            num_layers: None,
            layer_sizes: Vec::new(),
            next_uid: 1,
            stream_uids: [None; 8],
            kept_uids: [None; 8],
            slot_sizes: [None; 8],
            stripped_lower: false,
        }
    }

    /// Extractor for `target`.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError::Unsupported`] if an `OperatingPoint` exceeds `2`.
    pub fn with_target(target: Vp9ExtractTarget) -> Result<Self> {
        if let Vp9ExtractTarget::OperatingPoint(op) = target
            && op > MAX_VP9_OPERATING_POINT
        {
            return Err(DecodeError::Unsupported("VP9 operating point out of range"));
        }
        Ok(Self {
            target,
            ..Self::base_only()
        })
    }

    /// Change the target spatial view while preserving stream and kept DPB
    /// slot tracking across mid-stream operating-point switches.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError::Unsupported`] if an `OperatingPoint` exceeds `2`.
    pub fn set_target(&mut self, target: Vp9ExtractTarget) -> Result<()> {
        if let Vp9ExtractTarget::OperatingPoint(op) = target
            && op > MAX_VP9_OPERATING_POINT
        {
            return Err(DecodeError::Unsupported("VP9 operating point out of range"));
        }
        self.target = target;
        Ok(())
    }

    /// Seed known spatial layer sizes and currently populated decoder DPB
    /// slots when [`crate::Decoder`] enables extraction mid-stream after
    /// decoding every layer from the key frame.
    pub fn seed_decoder_state(
        &mut self,
        layer_sizes: &[(usize, usize)],
        slot_sizes: [Option<(usize, usize)>; 8],
    ) {
        if !layer_sizes.is_empty() {
            self.num_layers = Some(layer_sizes.len() as u8);
            self.layer_sizes.clear();
            self.layer_sizes.extend_from_slice(layer_sizes);
        }
        for (slot, size) in slot_sizes.into_iter().enumerate() {
            if let Some(sz) = size {
                let uid = self.next_uid;
                self.next_uid += 1;
                self.stream_uids[slot] = Some(uid);
                self.kept_uids[slot] = Some(uid);
                self.slot_sizes[slot] = Some(sz);
            }
        }
    }

    /// Visible `(width, height)` per spatial layer observed on the latest key unit.
    #[must_use]
    pub fn layer_sizes(&self) -> &[(usize, usize)] {
        &self.layer_sizes
    }

    /// Advance stream DPB tracking across a packet dropped by temporal filtering.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError`] if any header in `packet` is malformed.
    pub fn skip_packet(&mut self, packet: &[u8]) -> Result<()> {
        let _ = self.scan_packet(packet)?;
        Ok(())
    }

    /// The frames of `packet`, tracked through the slots.
    fn scan_packet<'a>(&mut self, packet: &'a [u8]) -> Result<Vec<ScannedFrame<'a>>> {
        let raw_frames =
            split_superframe(packet).unwrap_or_else(|| vec![trim_escape_padding(packet)]);
        let mut frames = Vec::with_capacity(raw_frames.len());
        for raw in raw_frames {
            let prefix = parse_frame_prefix(raw)?;
            let size = prefix.explicit_size.or_else(|| {
                prefix
                    .size_ref_slot
                    .and_then(|s| self.slot_sizes[usize::from(s)])
            });
            let uid = self.next_uid;
            self.next_uid += 1;
            for s in 0..8 {
                if (prefix.refresh_mask & (1u8 << s)) != 0 {
                    self.stream_uids[s] = Some(uid);
                    if let Some(sz) = size {
                        self.slot_sizes[s] = Some(sz);
                    }
                }
            }
            frames.push(ScannedFrame {
                raw,
                prefix,
                uid,
                size,
            });
        }
        Ok(frames)
    }

    /// The layers of a unit of `frames`, lowest first: where each ends.
    fn layer_ends(&self, frames: &[ScannedFrame<'_>]) -> Vec<usize> {
        // Without spatial layers the unit is one layer's, whatever it holds.
        let single = self.num_layers == Some(1);
        (1..=frames.len())
            .filter(|&end| {
                end == frames.len() || (!single && !frames[end - 1].shares_layer(&frames[end]))
            })
            .collect()
    }

    fn resolve_target_sid(&self, coded_len: usize) -> Result<u8> {
        let n = self.num_layers.unwrap_or(coded_len as u8).max(1);
        match self.target {
            Vp9ExtractTarget::BaseOnly => Ok(0),
            Vp9ExtractTarget::OperatingPoint(op) => {
                if op >= n {
                    return Err(DecodeError::Unsupported("VP9 operating point out of range"));
                }
                Ok(n - 1 - op)
            }
        }
    }

    /// The layer of a unit whose layers have `sizes` that the view of `target_sid`
    /// shows.
    fn select_top_index(&self, sizes: &[Option<(usize, usize)>], target_sid: u8) -> Option<usize> {
        let distinct_sizes = self
            .num_layers
            .is_some_and(|n| self.layer_sizes.len() == usize::from(n))
            && self.layer_sizes.windows(2).all(|w| w[0] != w[1]);
        // With every layer's size matched to a layer, the spatial ids follow
        // from the sizes.
        let spatial_ids = || -> Option<Vec<u8>> {
            sizes
                .iter()
                .map(|&size| {
                    let size = size?;
                    let sid = self.layer_sizes.iter().position(|&lsz| lsz == size)?;
                    Some(sid as u8)
                })
                .collect()
        };
        if distinct_sizes && let Some(sids) = spatial_ids() {
            if let Some(idx) = sids.iter().position(|&s| s == target_sid) {
                return Some(idx);
            }
            if self.stripped_lower {
                return None;
            }
            return sids.iter().rposition(|&s| s < target_sid);
        }
        if usize::from(target_sid) < sizes.len() {
            Some(usize::from(target_sid))
        } else if self.stripped_lower {
            None
        } else {
            Some(sizes.len() - 1)
        }
    }

    /// Filter `packet` to the frames required by this extractor's target view.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError`] on malformed headers or an out-of-range operating point.
    pub fn extract_packet(&mut self, packet: &[u8]) -> Result<Option<ExtractedVp9Packet>> {
        let stream_uids_before = self.stream_uids;
        let frames = self.scan_packet(packet)?;
        if frames.first().is_some_and(|f| f.prefix.key_frame) {
            self.num_layers = None;
        }
        let ends = self.layer_ends(&frames);
        let sizes: Vec<_> = ends.iter().map(|&end| frames[end - 1].size).collect();
        if frames.first().is_some_and(|f| f.prefix.key_frame) {
            self.num_layers = Some(ends.len() as u8);
            self.stripped_lower = false;
            if let Some(sizes) = sizes.iter().copied().collect() {
                self.layer_sizes = sizes;
            }
        }
        let target_sid = self.resolve_target_sid(ends.len())?;
        let Some(top) = self.select_top_index(&sizes, target_sid) else {
            return Ok(None);
        };
        let start = top.checked_sub(1).map_or(0, |below| ends[below]);
        let frames_kept = &frames[..ends[top]];

        // Stripping unreferenced lower layers is safe when the target layer's
        // frames decode the same whatever frame came before them. Otherwise the
        // lower layers stay, so the frame before is the same as in the whole
        // stream.
        let can_strip_lower = (start..ends[top]).all(|at| {
            let previous = (at > start).then(|| &frames[at - 1]);
            frames[at].stands_alone(previous)
        });
        // A layer's frames stay together, wherever one fills or shows a slot needed.
        let mut keep = vec![false; frames_kept.len()];
        let mut needed = 0u8;
        for layer in (0..=top).rev() {
            let first = layer.checked_sub(1).map_or(0, |below| ends[below]);
            let own = first..ends[layer];
            let provides = |frame: &ScannedFrame<'_>| {
                let shown = frame
                    .prefix
                    .show_existing_slot
                    .map_or(0, |slot| 1u8 << slot);
                (frame.prefix.refresh_mask | shown) & needed != 0
            };
            if can_strip_lower && layer != top && !frames[own.clone()].iter().any(provides) {
                continue;
            }
            keep[own.clone()].fill(true);
            for frame in frames[own].iter().rev() {
                needed = (needed & !frame.prefix.refresh_mask) | frame.prefix.needed_mask;
            }
        }
        let missing_ref = (0..8).any(|slot| {
            (needed & (1u8 << slot)) != 0 && self.kept_uids[slot] != stream_uids_before[slot]
        });
        if missing_ref {
            return Ok(None);
        }
        let all_kept = keep.iter().all(|&k| k);
        // Without a header that shows a lower layer, no frame is missing.
        self.stripped_lower |= frames_kept
            .iter()
            .zip(&keep)
            .any(|(frame, &kept)| !kept && frame.prefix.show_existing_slot.is_none());
        let mut kept_slices = Vec::with_capacity(frames_kept.len());
        for (frame, _) in frames_kept.iter().zip(&keep).filter(|(_, k)| **k) {
            for (slot, dst) in self.kept_uids.iter_mut().enumerate() {
                if (frame.prefix.refresh_mask & (1u8 << slot)) != 0 {
                    *dst = Some(frame.uid);
                }
            }
            kept_slices.push(frame.raw);
        }
        let out = if all_kept && frames_kept.len() == frames.len() {
            packet.to_vec()
        } else {
            pack_coded_layers(&kept_slices)?
        };
        Ok(Some((out, sizes[top])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Vp9Backend;
    use nc_common::{Picture, PlaneIndex};
    use nc_encoder::{Codec, Encoder, EncoderConfig, FrameRate, ParamOverrides, StreamSignal};

    #[test]
    fn access_unit_layer_matches_emitted_vp9_temporal_layers() {
        for temporal_layers in [1u8, 2, 3] {
            let mut params = ParamOverrides::default();
            params.set("layers.adaptive", 0.0);
            params.set("hold.enable", 0.0);
            let mut enc = Encoder::<Vp9Backend>::new(EncoderConfig {
                codec: Codec::Vp9,
                width: 64,
                height: 64,
                frame_rate: FrameRate { num: 30, den: 1 },
                quantizer: 120,
                intra_period: 30,
                temporal_layers,
                block_log2: 4,
                key_qp_offset: None,
                signal: StreamSignal::default(),
                params,
            })
            .unwrap();
            let mut pic = Picture::new(64, 64, 0).unwrap();
            for f in 0..5u8 {
                let mut view = pic.plane_mut(PlaneIndex::Y).view_mut();
                for y in 0..view.height() {
                    view.row_mut(y).fill(40u8.wrapping_add(f * 19));
                }
                let coded = enc.encode(&pic);
                assert_eq!(
                    access_unit_layer(&coded.data, temporal_layers).unwrap(),
                    coded.metadata.temporal_layer
                );
            }
        }
        assert!(access_unit_layer(&[0x82], 0).is_err());
        assert!(access_unit_layer(&[0x82], 4).is_err());
    }

    #[test]
    fn mid_stream_operating_point_switches_preserve_dpb_tracking() {
        let mut params = ParamOverrides::default();
        params.set("spatial.layers", 3.0);
        params.set("spatial.s0_scale", 0.25);
        params.set("spatial.s1_scale", 0.5);
        params.set("spatial.inter_layer", 1.0);
        params.set("hold.enable", 0.0);
        let mut enc = Encoder::<Vp9Backend>::new(EncoderConfig {
            codec: Codec::Vp9,
            width: 256,
            height: 128,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 130,
            intra_period: 30,
            temporal_layers: 1,
            block_log2: 4,
            key_qp_offset: None,
            signal: StreamSignal::default(),
            params,
        })
        .unwrap();
        let mut dec = crate::Decoder::new();
        let mut pic = Picture::new(256, 128, 0).unwrap();
        for f in 0..8u8 {
            let mut view = pic.plane_mut(PlaneIndex::Y).view_mut();
            for y in 0..view.height() {
                view.row_mut(y).fill(32u8.wrapping_add(f * 17));
            }
            if f == 2 {
                dec.set_operating_point(1).unwrap();
            } else if f == 4 {
                dec.set_operating_point(2).unwrap();
            } else if f == 6 {
                enc.request_keyframe();
                dec.set_operating_point(1).unwrap();
            } else if f == 7 {
                enc.request_keyframe();
                dec.set_operating_point(0).unwrap();
            }
            let coded = enc.encode(&pic);
            let shown = dec.decode(&coded.data).unwrap();
            let expected = match f {
                0 | 1 | 7 => (256, 128),
                2 | 3 | 6 => (128, 64),
                _ => (64, 32),
            };
            assert_eq!((shown.width(), shown.height()), expected);
        }
    }
}
