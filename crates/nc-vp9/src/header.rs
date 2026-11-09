//! VP9 Profile 0 frame headers: the uncompressed header (VP9 §6.2 / §7.2)
//! and the compressed header (§6.3), written by the encoder and parsed by
//! the subset decoder. Field order follows libvpx `vp9_decodeframe.c`
//! `read_uncompressed_header` / `read_compressed_header` (BSD-3-Clause; see
//! `THIRD_PARTY.md`).
//!
//! Subset: 8-bit 4:2:0 BT.601 studio range, backward probability
//! adaptation into frame context 0 (except error-resilient frames, which
//! decode from default probabilities without previous-frame vectors), one interpolation filter per frame (any of the four) or per block (switchable), one reference (all three logical references name one slot),
//! one tile, segmentation with an explicit map and per-segment filter
//! levels only, no loop-filter deltas, per-block transform
//! sizes (`TX_MODE_SELECT`; lossless: 4x4), and a compressed header whose
//! only probability updates are coefficient models. The parser rejects anything else.

use nc_common::BitWriter;
use nc_common::decode::{BitReader, DecodeError, Result};

use crate::bool_coder::{BoolReader, BoolWriter};
use crate::probs::CoefUpdates;
use crate::segmentation::{SegmentFeatures, Segmentation};
use crate::subexp::{read_update, write_update};
use crate::tables::BandProbs;

const FRAME_MARKER: u32 = 2;
const SYNC_CODE: u32 = 0x49_83_42;
/// `BT_601` colour space, the Profile 0 default.
const COLOR_SPACE_BT601: u32 = 1;
/// Logical references of an inter frame (LAST, GOLDEN, ALTREF).
const REFS_PER_FRAME: usize = 3;
/// `literal_to_filter`: the frame filter's 2-bit code.
const FILTER_LITERALS: [nc_dsp::Vp9Filter; 4] = [
    nc_dsp::Vp9Filter::Smooth,
    nc_dsp::Vp9Filter::Regular,
    nc_dsp::Vp9Filter::Sharp,
    nc_dsp::Vp9Filter::Bilinear,
];
/// Every slot: key frames refresh all eight.
pub(crate) const ALL_SLOTS: u8 = 0xff;
/// Largest picture side this one-tile subset codes.
pub(crate) const MAX_DIMENSION: usize = 4096;
/// Probability of every "update" flag (`DIFF_UPDATE_PROB`, `MV_UPDATE_PROB`).
const UPDATE_PROB: u8 = 252;
/// Probability-update groups of an inter frame's compressed header, in
/// order: inter mode (7x3), intra/inter (4), single reference (5x2),
/// y mode (4x9), partition (16x3), motion vectors (joints 3, two
/// components of 22 + 9).
const INTER_UPDATE_FLAGS: usize = 21 + 4 + 10 + 36 + 48 + (3 + 2 * 22 + 2 * 9);
/// Switchable filter probability update flags (4 contexts x 2 nodes).
const SWITCHABLE_UPDATE_FLAGS: usize = 8;
/// Skip probability update flags (both frame types).
const SKIP_UPDATE_FLAGS: usize = 3;
/// `ALLOW_32X32`, the largest transform mode (written as `11` + `0`).
const TX_MODE_ALLOW_32X32: u32 = 3;
/// `read_tx_mode_probs` flags: 2 contexts x (1 + 2 + 3) nodes.
const TX_PROB_UPDATE_FLAGS: usize = 12;
/// Transform sizes whose coefficient models may be updated.
const TX_SIZES: usize = 4;

/// Fields of one coded frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameHeader {
    pub key: bool,
    /// `error_resilient_mode`: decodable without the previous frame's
    /// vectors or adapted probabilities (default contexts, no adaptation).
    pub error_resilient: bool,
    pub width: usize,
    pub height: usize,
    /// Slot LAST (and GOLDEN/ALTREF) read; ignored on key frames.
    pub reference_slot: u8,
    /// Slots this frame refreshes (all on key frames).
    pub refresh: u8,
    pub filter_level: u8,
    /// `sharpness_level` of the loop filter (0..=7).
    pub sharpness: u8,
    /// The interpolation filter of every inter block (inter frames),
    /// unless `switchable` lets each block code its own.
    pub interp_filter: Option<nc_dsp::Vp9Filter>,
    /// `allow_high_precision_mv` (inter frames).
    pub allow_hp: bool,
    pub base_q_idx: u8,
    /// `segmentation_params`.
    pub segmentation: Segmentation,
    /// `delta_q_uv_dc` and `delta_q_uv_ac` (equal in this subset; -15..=15).
    pub chroma_delta_q: i8,
}

impl FrameHeader {
    /// Lossless frames (qindex 0, no deltas) use the WHT and 4x4 transforms.
    pub(crate) fn lossless(&self) -> bool {
        self.base_q_idx == 0 && self.chroma_delta_q == 0
    }

    /// Quantizer steps of `plane`.
    pub(crate) fn steps(&self, plane: nc_common::PlaneIndex) -> crate::transform::Steps {
        let delta = if plane == nc_common::PlaneIndex::Y {
            0
        } else {
            self.chroma_delta_q
        };
        crate::transform::Steps::new(self.base_q_idx, delta, delta)
    }

    /// Write the uncompressed header for a compressed header of
    /// `compressed_size` bytes.
    pub(crate) fn write(&self, compressed_size: usize) -> Vec<u8> {
        let mut bits = BitWriter::new();
        bits.put_bits(FRAME_MARKER, 2);
        bits.put_bits(0, 2); // profile 0
        bits.put_bit(false); // show_existing_frame
        bits.put_bit(!self.key); // frame_type
        bits.put_bit(true); // show_frame
        bits.put_bit(self.error_resilient);
        if self.key {
            bits.put_bits(SYNC_CODE, 24);
            bits.put_bits(COLOR_SPACE_BT601, 3);
            bits.put_bit(false); // studio range
            write_size(&mut bits, self.width, self.height);
        } else {
            if !self.error_resilient {
                bits.put_bits(0, 2); // reset_frame_context: none
            }
            bits.put_bits(u32::from(self.refresh), 8);
            for _ in 0..REFS_PER_FRAME {
                bits.put_bits(u32::from(self.reference_slot), 3);
                bits.put_bit(false); // sign bias: no compound prediction
            }
            bits.put_bit(true); // size from the LAST reference
            bits.put_bit(false); // render size equals frame size
            bits.put_bit(self.allow_hp);
            bits.put_bit(self.interp_filter.is_none()); // is_filter_switchable
            if let Some(filter) = self.interp_filter {
                let literal = FILTER_LITERALS
                    .iter()
                    .position(|&f| f == filter)
                    .expect("every filter has a literal");
                bits.put_bits(literal as u32, 2);
            }
        }
        if !self.error_resilient {
            bits.put_bit(true); // refresh_frame_context: adapt
            bits.put_bit(false); // frame_parallel_decoding_mode: off
        }
        bits.put_bits(0, 2); // frame_context_idx
        bits.put_bits(u32::from(self.filter_level), 6);
        bits.put_bits(u32::from(self.sharpness), 3);
        bits.put_bit(false); // mode_ref_delta_enabled
        bits.put_bits(u32::from(self.base_q_idx), 8);
        bits.put_bit(false); // delta_q_y_dc
        for _ in 0..2 {
            // delta_q_uv_dc, delta_q_uv_ac
            let delta = self.chroma_delta_q;
            bits.put_bit(delta != 0);
            if delta != 0 {
                bits.put_bits(u32::from(delta.unsigned_abs()), 4);
                bits.put_bit(delta < 0);
            }
        }
        self.segmentation.write(&mut bits);
        if has_tile_column_bit(self.width) {
            bits.put_bit(false); // one tile column
        }
        bits.put_bit(false); // one tile row
        bits.put_bits(compressed_size as u32, 16);
        bits.byte_align_zero();
        bits.into_bytes()
    }

    /// Parse the uncompressed header; returns it with the compressed
    /// header and tile data. `slot_size` gives the size of the picture in a
    /// reference slot, which inter frames inherit.
    /// `segment_state` holds the segment features before the frame.
    pub(crate) fn parse(
        packet: &[u8],
        slot_size: impl Fn(u8) -> Option<(usize, usize)>,
        segment_state: SegmentFeatures,
    ) -> Result<(Self, &[u8], &[u8])> {
        let mut bits = BitReader::new(packet);
        expect(bits.read_bits(2)? == FRAME_MARKER, "VP9 frame marker")?;
        expect(bits.read_bits(2)? == 0, "VP9 profile other than 0")?;
        expect(!bits.read_bit()?, "VP9 show-existing frame")?;
        let key = !bits.read_bit()?;
        expect(bits.read_bit()?, "VP9 hidden frame")?;
        let error_resilient = bits.read_bit()?;
        let (width, height, inter) = if key {
            expect(bits.read_bits(24)? == SYNC_CODE, "VP9 sync code")?;
            expect(bits.read_bits(3)? == COLOR_SPACE_BT601, "VP9 colour space")?;
            expect(!bits.read_bit()?, "VP9 full range")?;
            let (width, height) = read_size(&mut bits)?;
            (width, height, InterFields::KEY)
        } else {
            let inter = InterFields::read(&mut bits, error_resilient)?;
            let (width, height) = slot_size(inter.reference_slot)
                .ok_or(DecodeError::Malformed("VP9 inter frame before key frame"))?;
            (width, height, inter)
        };
        let InterFields {
            refresh,
            reference_slot,
            interp_filter,
            allow_hp,
        } = inter;
        if !error_resilient {
            expect(bits.read_bit()?, "VP9 frame without context refresh")?;
            expect(!bits.read_bit()?, "VP9 parallel decoding mode")?;
        }
        expect(bits.read_bits(2)? == 0, "VP9 frame context")?;
        let filter_level = bits.read_bits(6)? as u8;
        let sharpness = bits.read_bits(3)? as u8;
        expect(!bits.read_bit()?, "VP9 loop-filter deltas")?;
        let base_q_idx = bits.read_bits(8)? as u8;
        expect(!bits.read_bit()?, "VP9 luma DC quantizer delta")?;
        let mut deltas = [0i8; 2];
        for delta in &mut deltas {
            if bits.read_bit()? {
                let magnitude = bits.read_bits(4)? as i8;
                *delta = if bits.read_bit()? {
                    -magnitude
                } else {
                    magnitude
                };
            }
        }
        expect(deltas[0] == deltas[1], "VP9 distinct chroma DC/AC deltas")?;
        let chroma_delta_q = deltas[0];
        // `vp9_setup_past_independence` clears the features first.
        let segmentation = Segmentation::parse(
            &mut bits,
            if key || error_resilient {
                SegmentFeatures::default()
            } else {
                segment_state
            },
        )?;
        if has_tile_column_bit(width) {
            expect(!bits.read_bit()?, "VP9 tile columns")?;
        }
        expect(!bits.read_bit()?, "VP9 tile rows")?;
        let compressed_size = bits.read_bits(16)? as usize;
        expect(compressed_size != 0, "VP9 empty compressed header")?;
        let start = bits.position().div_ceil(8);
        let compressed = packet
            .get(start..start + compressed_size)
            .ok_or(DecodeError::Truncated)?;
        let tile = packet
            .get(start + compressed_size..)
            .filter(|t| !t.is_empty())
            .ok_or(DecodeError::Truncated)?;
        let header = Self {
            key,
            error_resilient,
            width,
            height,
            reference_slot,
            refresh,
            filter_level,
            sharpness,
            interp_filter,
            allow_hp,
            base_q_idx,
            segmentation,
            chroma_delta_q,
        };
        Ok((header, compressed, tile))
    }

    /// "No update" flags of an inter frame's mode/vector probabilities
    /// (all of them, since none is updated): switchable frames also have
    /// the filter probabilities (`read_switchable_interp_probs`).
    fn inter_update_flags(&self) -> usize {
        match (self.key, self.interp_filter.is_none()) {
            (true, _) => 0,
            (false, false) => INTER_UPDATE_FLAGS,
            (false, true) => INTER_UPDATE_FLAGS + SWITCHABLE_UPDATE_FLAGS,
        }
    }

    /// The compressed header: transform mode and "no update" flags.
    /// `updates` are the coefficient tables chosen for the frame against
    /// the context's `coef` (forward probability updates).
    pub(crate) fn write_compressed(
        &self,
        coef: &[[[BandProbs; 2]; 2]; 4],
        updates: &CoefUpdates,
    ) -> Vec<u8> {
        let mut writer = BoolWriter::new();
        if !self.lossless() {
            writer.write(true, 128);
            writer.write(true, 128); // tx_mode literal 3 (ALLOW_32X32) ...
            writer.write(true, 128); // ... plus one: TX_MODE_SELECT
            for _ in 0..TX_PROB_UPDATE_FLAGS {
                writer.write(false, UPDATE_PROB); // tx_probs: no update
            }
        }
        let tables = coef.iter().zip(&updates.coef).zip(updates.sent);
        for ((old, new), sent) in tables.take(self.coefficient_sizes()) {
            writer.write(sent, 128);
            if sent {
                for_each_node(|p, r, b, c, node| {
                    write_update(&mut writer, old[p][r][b][c][node], new[p][r][b][c][node]);
                });
            }
        }
        let flags = SKIP_UPDATE_FLAGS + self.inter_update_flags();
        for _ in 0..flags {
            writer.write(false, UPDATE_PROB);
        }
        writer.finish()
    }

    /// Parse a compressed header of the emitted subset, applying its
    /// coefficient probability updates to `coef`.
    pub(crate) fn read_compressed(
        &self,
        data: &[u8],
        coef: &mut [[[BandProbs; 2]; 2]; 4],
    ) -> Result<()> {
        let mut reader = BoolReader::new(data)?;
        if !self.lossless() {
            let mode = 2 * u32::from(reader.read(128)?) + u32::from(reader.read(128)?);
            expect(
                mode == TX_MODE_ALLOW_32X32 && reader.read(128)?,
                "VP9 transform mode other than TX_MODE_SELECT",
            )?;
            for _ in 0..TX_PROB_UPDATE_FLAGS {
                expect(
                    !reader.read(UPDATE_PROB)?,
                    "VP9 transform probability update",
                )?;
            }
        }
        for table in coef.iter_mut().take(self.coefficient_sizes()) {
            if reader.read(128)? {
                let mut result = Ok(());
                for_each_node(|p, r, b, c, node| {
                    if result.is_ok() {
                        result = read_update(&mut reader, &mut table[p][r][b][c][node]);
                    }
                });
                result?;
            }
        }
        let flags = SKIP_UPDATE_FLAGS + self.inter_update_flags();
        for _ in 0..flags {
            expect(!reader.read(UPDATE_PROB)?, "VP9 probability update")?;
        }
        Ok(())
    }

    /// Coefficient models present: up to the largest allowed transform.
    fn coefficient_sizes(&self) -> usize {
        if self.lossless() { 1 } else { TX_SIZES }
    }
}

/// Every updatable node of one transform size's coefficient table, in
/// bitstream order (`read_coef_probs_common`).
fn for_each_node(mut f: impl FnMut(usize, usize, usize, usize, usize)) {
    for p in 0..2 {
        for r in 0..2 {
            for b in 0..6 {
                for c in 0..if b == 0 { 3 } else { 6 } {
                    for node in 0..3 {
                        f(p, r, b, c, node);
                    }
                }
            }
        }
    }
}

fn expect(condition: bool, what: &'static str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(DecodeError::Unsupported(what))
    }
}

fn write_size(bits: &mut BitWriter, width: usize, height: usize) {
    bits.put_bits(width as u32 - 1, 16);
    bits.put_bits(height as u32 - 1, 16);
    bits.put_bit(false); // render size equals frame size
}

/// The uncompressed-header fields of an inter frame (refresh mask,
/// references, filter, vector precision).
struct InterFields {
    refresh: u8,
    reference_slot: u8,
    interp_filter: Option<nc_dsp::Vp9Filter>,
    allow_hp: bool,
}

impl InterFields {
    /// What a key frame implies.
    const KEY: Self = Self {
        refresh: ALL_SLOTS,
        reference_slot: 0,
        interp_filter: Some(nc_dsp::Vp9Filter::Regular),
        allow_hp: false,
    };

    /// From `reset_frame_context` (absent when error resilient) to the
    /// interpolation filter; the frame size must come from the reference.
    fn read(bits: &mut BitReader<'_>, error_resilient: bool) -> Result<Self> {
        if !error_resilient {
            expect(bits.read_bits(2)? == 0, "VP9 frame context reset")?;
        }
        let refresh = bits.read_bits(8)? as u8;
        let slot = bits.read_bits(3)? as u8;
        expect(!bits.read_bit()?, "VP9 sign bias")?;
        for _ in 1..REFS_PER_FRAME {
            expect(
                bits.read_bits(3)? == u32::from(slot),
                "VP9 distinct references",
            )?;
            expect(!bits.read_bit()?, "VP9 sign bias")?;
        }
        expect(bits.read_bit()?, "VP9 explicit inter frame size")?;
        expect(!bits.read_bit()?, "VP9 render size")?;
        let allow_hp = bits.read_bit()?;
        Ok(Self {
            refresh,
            reference_slot: slot,
            interp_filter: read_filter(bits)?,
            allow_hp,
        })
    }
}

/// `read_interp_filter`: the frame filter, or `None` when blocks code
/// their own (switchable).
fn read_filter(bits: &mut BitReader<'_>) -> Result<Option<nc_dsp::Vp9Filter>> {
    if bits.read_bit()? {
        return Ok(None);
    }
    Ok(Some(FILTER_LITERALS[bits.read_bits(2)? as usize]))
}

fn read_size(bits: &mut BitReader<'_>) -> Result<(usize, usize)> {
    let width = bits.read_bits(16)? as usize + 1;
    let height = bits.read_bits(16)? as usize + 1;
    expect(!bits.read_bit()?, "VP9 render size")?;
    expect(
        width <= MAX_DIMENSION && height <= MAX_DIMENSION,
        "VP9 dimensions beyond one tile",
    )?;
    Ok((width, height))
}

/// Whether the tile-column increment bit is present: from 8 superblock
/// columns more than one tile column is allowed (`get_tile_n_bits`), and
/// a zero bit keeps one.
fn has_tile_column_bit(width: usize) -> bool {
    width.div_ceil(64) >= 8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_round_trip() {
        for key in [true, false] {
            for (width, height) in [(64, 48), (640, 360), (1920, 1080)] {
                let header = FrameHeader {
                    key,
                    error_resilient: !key,
                    width,
                    height,
                    reference_slot: if key { 0 } else { 2 },
                    refresh: if key { ALL_SLOTS } else { 0b100 },
                    filter_level: 17,
                    sharpness: if key { 0 } else { 5 },
                    interp_filter: Some(if key {
                        nc_dsp::Vp9Filter::Regular
                    } else {
                        nc_dsp::Vp9Filter::Sharp
                    }),
                    allow_hp: !key,
                    base_q_idx: 99,
                    segmentation: Segmentation::disabled(SegmentFeatures::default()),
                    chroma_delta_q: if key { -7 } else { 3 },
                };
                let coef = crate::tables::COEFFICIENTS;
                let compressed = header.write_compressed(
                    &coef,
                    &CoefUpdates {
                        coef,
                        sent: [false; 4],
                    },
                );
                let mut packet = header.write(compressed.len());
                packet.extend(&compressed);
                packet.push(0x55);
                let (parsed, c, tile) = FrameHeader::parse(
                    &packet,
                    |_| Some((width, height)),
                    SegmentFeatures::default(),
                )
                .unwrap();
                assert_eq!(parsed, header);
                assert_eq!((c, tile), (compressed.as_slice(), [0x55].as_slice()));
                parsed.read_compressed(c, &mut coef.clone()).unwrap();
            }
        }
    }
}
