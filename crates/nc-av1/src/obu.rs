//! AV1 OBU framing, sequence header and frame header (AV1 §5.3–§5.9).
//!
//! The headers describe exactly the subset this encoder produces: profile 0
//! (8-bit 4:2:0), 64x64 superblocks, one tile, CDEF on, and every other
//! optional tool off (filter intra, intra edge filter, loop restoration,
//! superres, screen content, order hints, film grain). Every field is written
//! explicitly with its spec name so the header can be checked line by line
//! against §5.5 and §5.9.

use nc_common::{BitWriter, leb128};

use crate::cdef::CdefParams;

/// OBU types used (AV1 §6.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ObuType {
    /// `OBU_SEQUENCE_HEADER`.
    SequenceHeader = 1,
    /// `OBU_TEMPORAL_DELIMITER`.
    TemporalDelimiter = 2,
    /// `OBU_FRAME`: frame header plus tile group.
    Frame = 6,
}

/// Append one OBU with `obu_has_size_field = 1` (AV1 §5.3.1).
pub fn write_obu(out: &mut Vec<u8>, obu_type: ObuType, payload: &[u8]) {
    // obu_forbidden_bit(0) obu_type(4) obu_extension_flag(0) obu_has_size_field(1) reserved(0)
    out.push(((obu_type as u8) << 3) | 0b10);
    out.extend(leb128(payload.len() as u64));
    out.extend_from_slice(payload);
}

/// `seq_level_idx` 31: no level constraints signalled (AV1 Annex A.3).
const SEQ_LEVEL_MAX_PARAMETERS: u32 = 31;
/// `CSP_UNKNOWN` chroma sample position.
const CHROMA_SAMPLE_POSITION_UNKNOWN: u32 = 0;

/// Sequence header OBU payload (AV1 §5.5).
#[must_use]
pub fn sequence_header(width: usize, height: usize) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.put_bits(0, 3); // seq_profile: Main (8/10-bit 4:2:0)
    w.put_bit(false); // still_picture
    w.put_bit(false); // reduced_still_picture_header
    w.put_bit(false); // timing_info_present_flag
    w.put_bit(false); // initial_display_delay_present_flag
    w.put_bits(0, 5); // operating_points_cnt_minus_1
    w.put_bits(0, 12); // operating_point_idc[0]
    w.put_bits(SEQ_LEVEL_MAX_PARAMETERS, 5); // seq_level_idx[0]
    w.put_bit(false); // seq_tier[0] (present because seq_level_idx > 7)
    let width_bits = bits_for(width - 1);
    let height_bits = bits_for(height - 1);
    w.put_bits(width_bits - 1, 4); // frame_width_bits_minus_1
    w.put_bits(height_bits - 1, 4); // frame_height_bits_minus_1
    w.put_bits((width - 1) as u32, width_bits); // max_frame_width_minus_1
    w.put_bits((height - 1) as u32, height_bits); // max_frame_height_minus_1
    w.put_bit(false); // frame_id_numbers_present_flag
    w.put_bit(false); // use_128x128_superblock
    w.put_bit(false); // enable_filter_intra
    w.put_bit(false); // enable_intra_edge_filter
    w.put_bit(false); // enable_interintra_compound
    w.put_bit(false); // enable_masked_compound
    w.put_bit(false); // enable_warped_motion
    w.put_bit(false); // enable_dual_filter
    w.put_bit(false); // enable_order_hint
    w.put_bit(false); // seq_choose_screen_content_tools
    w.put_bit(false); // seq_force_screen_content_tools = 0
    // seq_force_integer_mv is not coded: screen content tools are off.
    w.put_bit(false); // enable_superres
    w.put_bit(true); // enable_cdef
    w.put_bit(false); // enable_restoration
    // color_config() (§5.5.2)
    w.put_bit(false); // high_bitdepth
    w.put_bit(false); // mono_chrome
    w.put_bit(false); // color_description_present_flag
    w.put_bit(false); // color_range: studio swing
    w.put_bits(CHROMA_SAMPLE_POSITION_UNKNOWN, 2); // chroma_sample_position
    w.put_bit(false); // separate_uv_delta_q
    w.put_bit(false); // film_grain_params_present
    w.trailing_bits();
    w.into_bytes()
}

/// Number of bits needed to represent `value` (at least 1).
fn bits_for(value: usize) -> u32 {
    (usize::BITS - value.leading_zeros()).max(1)
}

/// Superblock size (log2, in luma samples) signalled by the sequence header.
const SUPERBLOCK_LOG2: u32 = 6;
/// Tile limits from AV1 §A.3 / §5.9.15.
const MAX_TILE_WIDTH: usize = 4096;
const MAX_TILE_AREA: usize = 4096 * 2304;
const MAX_TILE_COLS: usize = 64;
const MAX_TILE_ROWS: usize = 64;

/// The two kinds of frame this encoder produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    /// `KEY_FRAME`: intra only, refreshes every reference slot.
    Key,
    /// `INTER_FRAME` predicted from reference slot 0 (`LAST_FRAME`), which it
    /// then replaces.
    Inter,
}

/// Reference slot every inter frame reads and refreshes.
const LAST_SLOT_REFRESH: u32 = 0b0000_0001;
/// `primary_ref_frame` of inter frames: `LAST_FRAME − LAST_FRAME`, so
/// they load the CDFs saved with reference slot 0 (AV1 §5.9.2 `load_cdfs`).
const PRIMARY_REF_LAST: u32 = 0;
/// `REFS_PER_FRAME`: `LAST_FRAME` .. `ALTREF_FRAME`.
const REFS_PER_FRAME: usize = 7;
/// `EIGHTTAP` (regular) interpolation filter.
const INTERP_FILTER_EIGHTTAP: u32 = 0;

/// The frame-level choices a frame header carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    /// Key or inter frame.
    pub kind: FrameKind,
    /// Luma width.
    pub width: usize,
    /// Luma height.
    pub height: usize,
    /// `base_q_idx` (1..=255; 0 would select lossless coding).
    pub base_q_idx: u32,
    /// `DeltaQUDc` = `DeltaQUAc` (−64..=63), shared by U and V
    /// (`separate_uv_delta_q = 0`): chroma quantiser offset in qindex units.
    pub chroma_delta_q: i32,
    /// CDEF strengths of the frame.
    pub cdef: CdefParams,
    /// Optional second strength set, selected by one literal per filter block.
    pub cdef_alternate: Option<CdefParams>,
}

impl FrameHeader {
    /// Write `frame_header_obu()` for a shown frame (AV1 §5.9.2), followed by
    /// `byte_alignment()` as required inside `OBU_FRAME`.
    pub fn write(&self, w: &mut BitWriter) {
        let inter = self.kind == FrameKind::Inter;
        w.put_bit(false); // show_existing_frame
        w.put_bits(u32::from(inter), 2); // frame_type: KEY_FRAME (0) / INTER_FRAME (1)
        w.put_bit(true); // show_frame
        // showable_frame: not coded for shown frames.
        if inter {
            // Implied (1) for shown key frames; inter frames need 0 to load
            // their reference's CDFs.
            w.put_bit(false); // error_resilient_mode
        }
        w.put_bit(false); // disable_cdf_update: CDFs adapt within the tile
        // allow_screen_content_tools = seq_force_screen_content_tools (0): not
        // coded, so force_integer_mv = 0 is not coded either.
        w.put_bit(false); // frame_size_override_flag
        // order_hint: OrderHintBits = 0.
        if inter {
            w.put_bits(PRIMARY_REF_LAST, 3); // primary_ref_frame
            w.put_bits(LAST_SLOT_REFRESH, 8); // refresh_frame_flags
            // frame_refs_short_signaling: not coded without order hints.
            for _ in 0..REFS_PER_FRAME {
                w.put_bits(0, 3); // ref_frame_idx[i]: every reference is slot 0
            }
            // frame_size(): sizes come from the sequence header; superres off.
            w.put_bit(false); // render_and_frame_size_different
            w.put_bit(false); // allow_high_precision_mv: quarter-sample vectors
            w.put_bit(false); // is_filter_switchable
            w.put_bits(INTERP_FILTER_EIGHTTAP, 2); // interpolation_filter
            w.put_bit(false); // is_motion_mode_switchable: SIMPLE only
        // use_ref_frame_mvs: not coded (enable_ref_frame_mvs = 0).
        } else {
            // primary_ref_frame: PRIMARY_REF_NONE implied for intra frames.
            // refresh_frame_flags = 0xFF implied for shown key frames.
            // frame_size(): sizes come from the sequence header; superres off.
            w.put_bit(false); // render_and_frame_size_different
            // allow_intrabc: not coded without screen content tools.
        }
        // The tile's final CDFs are saved with the frame for the next one.
        w.put_bit(false); // disable_frame_end_update_cdf
        self.write_tile_info(w);
        // quantization_params()
        w.put_bits(self.base_q_idx, 8); // base_q_idx
        w.put_bit(false); // DeltaQYDc: delta_coded
        // DeltaQUDc, DeltaQUAc (diff_uv_delta not coded): delta_coded,
        // then delta_q su(1+6).
        for _ in 0..2 {
            w.put_bit(self.chroma_delta_q != 0);
            if self.chroma_delta_q != 0 {
                w.put_bits((self.chroma_delta_q as u32) & 0x7f, 7);
            }
        }
        w.put_bit(false); // using_qmatrix
        w.put_bit(false); // segmentation_enabled
        w.put_bit(false); // delta_q_present (coded because base_q_idx > 0)
        // loop_filter_params()
        w.put_bits(0, 6); // loop_filter_level[0]
        w.put_bits(0, 6); // loop_filter_level[1] (U/V levels not coded: both zero)
        w.put_bits(0, 3); // loop_filter_sharpness
        w.put_bit(false); // loop_filter_delta_enabled
        self.cdef.write(w, self.cdef_alternate); // cdef_params()
        // lr_params(): loop restoration is disabled in the sequence header.
        w.put_bit(false); // tx_mode_select: TX_MODE_LARGEST
        if inter {
            w.put_bit(false); // reference_select: single reference only
            // skip_mode_present: not coded without order hints.
            // allow_warped_motion: not coded (enable_warped_motion = 0).
        }
        w.put_bit(false); // reduced_tx_set
        if inter {
            // global_motion_params(): identity model for every reference.
            for _ in 0..REFS_PER_FRAME {
                w.put_bit(false); // is_global
            }
        }
        // film_grain_params(): not coded.
        w.byte_align_zero();
    }

    /// `tile_info()` for a single uniformly spaced tile (AV1 §5.9.15).
    fn write_tile_info(&self, w: &mut BitWriter) {
        let mi_cols = 2 * self.width.div_ceil(8);
        let mi_rows = 2 * self.height.div_ceil(8);
        let sb_shift = SUPERBLOCK_LOG2 - 2;
        let sb_cols = (mi_cols + (1 << sb_shift) - 1) >> sb_shift;
        let sb_rows = (mi_rows + (1 << sb_shift) - 1) >> sb_shift;
        let max_tile_width_sb = MAX_TILE_WIDTH >> SUPERBLOCK_LOG2;
        let max_tile_area_sb = MAX_TILE_AREA >> (2 * SUPERBLOCK_LOG2);
        let min_log2_tile_cols = tile_log2(max_tile_width_sb, sb_cols);
        let max_log2_tile_cols = tile_log2(1, sb_cols.min(MAX_TILE_COLS));
        let max_log2_tile_rows = tile_log2(1, sb_rows.min(MAX_TILE_ROWS));
        let min_log2_tiles = min_log2_tile_cols.max(tile_log2(max_tile_area_sb, sb_rows * sb_cols));
        assert!(min_log2_tiles == 0, "frame too large for a single tile");

        w.put_bit(true); // uniform_tile_spacing_flag
        if min_log2_tile_cols < max_log2_tile_cols {
            w.put_bit(false); // increment_tile_cols_log2: stay at 1 column
        }
        if max_log2_tile_rows > 0 {
            w.put_bit(false); // increment_tile_rows_log2: stay at 1 row
        }
        // One tile: context_update_tile_id and tile_size_bytes are not coded.
    }
}

/// Smallest `k` with `block << k >= target` (AV1 §5.9.15 `tile_log2`).
fn tile_log2(block: usize, target: usize) -> u32 {
    let mut k = 0;
    while (block << k) < target {
        k += 1;
    }
    k
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obu_header_byte_and_size() {
        let mut out = Vec::new();
        write_obu(&mut out, ObuType::TemporalDelimiter, &[]);
        assert_eq!(out, vec![0x12, 0x00]);
    }

    #[test]
    fn tile_log2_examples() {
        assert_eq!(tile_log2(1, 20), 5);
        assert_eq!(tile_log2(64, 20), 0);
        assert_eq!(tile_log2(1, 1), 0);
    }
}
