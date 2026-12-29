//! NAL unit headers and parameter sets (HEVC §7.3.1–7.3.3, §7.3.6.1).
//!
//! The stream uses one VPS, SPS and PPS, all with id 0, and resent before
//! every IDR picture with identical content, so a decoder (or a CMAF
//! segmenter) can start at any IDR. Between IDRs every picture is a P
//! picture predicted from one earlier picture. A flat chain's SPS carries a
//! single short-term reference picture set, "the picture with POC − 1".
//! Hierarchical-P structures (`nc_encoder` `structure.rs`) are temporal
//! sub-layers: one sub-layer per temporal layer (`TemporalId`), one SPS
//! reference picture set per mini-GOP position, and `TSA_N` top-layer
//! pictures, so sub-bitstream extraction by `TemporalId` (§10) leaves a
//! conforming stream and a receiver may switch up at any picture above the base
//! layer. A stream with a frame of delay (`nc_encoder::delays_output`) signals
//! one picture of reordering, and its B pictures, `TRAIL_N` or `TSA_N`, predict
//! from the pictures before and after them.

use nc_common::colour::write_video_signal_type;
use nc_common::decode::{DecodeError, annex_b_units};
use nc_common::{BitWriter, ColourInfo};
use nc_encoder::{FrameRate, StreamSignal, TimingSignal};

/// NAL unit types used (HEVC Table 7-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NalType {
    /// Coded slice segment of a trailing, sub-layer non-reference picture.
    TrailN = 0,
    /// Coded slice segment of a trailing, reference picture.
    TrailR = 1,
    /// Coded slice segment of a temporal sub-layer access picture nothing in
    /// its sub-layer references.
    TsaN = 2,
    /// Coded slice segment of a temporal sub-layer access picture that is a
    /// reference.
    TsaR = 3,
    /// Coded slice segment of an IDR picture that may have leading pictures
    /// (ours has none).
    IdrWRadl = 19,
    /// Coded slice segment of an IDR picture without leading pictures.
    IdrNLp = 20,
    /// Coded slice segment of a clean random access picture: an IRAP
    /// picture that keeps the POC count going (see `irap_slice_header`).
    Cra = 21,
    /// Video parameter set.
    Vps = 32,
    /// Sequence parameter set.
    Sps = 33,
    /// Picture parameter set.
    Pps = 34,
    /// Prefix SEI message.
    PrefixSei = 39,
}

impl NalType {
    /// The type of a trailing picture of sub-layer `temporal_id`, a sub-layer
    /// non-reference picture if `non_reference`.
    ///
    /// Above sub-layer 0 it is a TSA picture, the only trailing type
    /// `sps_temporal_id_nesting_flag` 1 allows there (§7.4.2.2): its reference
    /// picture set never has a picture of its own sub-layer or a higher one
    /// (§8.3.2). L1T2's top pictures and those between two others read T0
    /// pictures; the last of L1T3 reads T0 and the T1 picture of its mini-GOP,
    /// which reads T0. Only T0 pictures are kept for later mini-GOPs or
    /// held in the long-term slot.
    #[must_use]
    pub fn trailing(temporal_id: u8, non_reference: bool) -> Self {
        match (temporal_id, non_reference) {
            (0, true) => Self::TrailN,
            (0, false) => Self::TrailR,
            (_, true) => Self::TsaN,
            (_, false) => Self::TsaR,
        }
    }
}

/// `nal_unit_header()` (HEVC §7.3.1.2): layer 0, `temporal_id`.
#[must_use]
pub fn nal_header(nal_type: NalType, temporal_id: u8) -> [u8; 2] {
    // forbidden_zero_bit (0) | nal_unit_type (6) | nuh_layer_id (6, = 0)
    // | nuh_temporal_id_plus1 (3).
    [(nal_type as u8) << 1, temporal_id + 1]
}

/// The temporal layer of an emitted access unit: its slice's `TemporalId`
/// (`nuh_temporal_id_plus1 − 1`), what sub-bitstream extraction (§10)
/// compares against the highest sub-layer it keeps.
///
/// # Errors
///
/// Malformed Annex B framing, or an access unit without a slice.
pub fn access_unit_layer(access_unit: &[u8]) -> Result<u8, DecodeError> {
    annex_b_units(access_unit)?
        .into_iter()
        .filter(|unit| unit.len() >= 2 && (unit[0] >> 1) < FIRST_NON_VCL_TYPE)
        .map(|unit| unit[1].saturating_sub(1))
        .next()
        .ok_or(DecodeError::Malformed("access unit without a slice"))
}

/// The first non-VCL NAL unit type (Table 7-1): smaller types are slices.
const FIRST_NON_VCL_TYPE: u8 = 32;

/// One short-term reference picture set (§7.3.7): the POC distances back to
/// each picture kept, and whether the current picture uses it.
pub type ReferenceSet = &'static [(u32, bool)];

/// How a P slice names its reference picture set.
#[derive(Debug, Clone, Copy)]
pub enum SliceReferenceSet<'a> {
    /// SPS set `index` of `count`.
    Sps {
        /// `short_term_ref_pic_set_idx`.
        index: usize,
        /// `num_short_term_ref_pic_sets`.
        count: usize,
    },
    /// Coded in the slice header (`short_term_ref_pic_set_sps_flag` 0):
    /// POC distances back and whether the picture is used, nearest first;
    /// the SPS has `sps_count` sets.
    Explicit {
        /// (distance, used) pairs.
        entries: &'a [(u32, bool)],
        /// The same for the pictures that follow (distances ahead).
        following: &'a [(u32, bool)],
        /// `num_short_term_ref_pic_sets`.
        sps_count: usize,
        /// The long-term pictures, when the SPS has
        /// `long_term_ref_pics_present_flag` ([`KeptSlot::LongTerm`]).
        long_term: Option<&'a [LongTermEntry]>,
    },
}

/// A long-term picture of a slice's reference picture set, coded in the
/// slice header (`num_long_term_pics`; §7.3.6.1, semantics §7.4.7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LongTermEntry {
    /// `poc_lsb_lt`: the picture's POC LSBs.
    pub poc_lsb: u32,
    /// `used_by_curr_pic_lt_flag`.
    pub used: bool,
    /// `delta_poc_msb_cycle_lt` when `delta_poc_msb_present_flag` is 1: the
    /// current picture's POC MSBs minus the long-term picture's, in units
    /// of `MaxPicOrderCntLsb` (eq. 7-52; the first entry's value is the
    /// whole difference).
    pub msb_cycle: Option<u32>,
}

impl LongTermEntry {
    /// The entry of the picture at POC `poc` for the current picture at
    /// `current` with `lsb_bits` POC LSBs. The MSB cycle is coded once the
    /// picture is a whole LSB cycle back: nearer, no other picture of the
    /// decoder's previous-POC set (§7.4.7.1, `setOfPrevPocVals`: the
    /// previous T0 picture, its references and the pictures after it, all
    /// between this picture and the current one) can share its LSBs.
    #[must_use]
    pub fn new(poc: u32, current: u32, lsb_bits: u32, used: bool) -> Self {
        let max_lsb = 1u32 << lsb_bits;
        let msb_cycle =
            (current - poc >= max_lsb).then(|| (current >> lsb_bits) - (poc >> lsb_bits));
        Self {
            poc_lsb: poc & (max_lsb - 1),
            used,
            msb_cycle,
        }
    }

    /// `poc_lsb_lt`, `used_by_curr_pic_lt_flag`, `delta_poc_msb_present_flag`
    /// and `delta_poc_msb_cycle_lt`.
    fn write(self, w: &mut BitWriter, lsb_bits: u32) {
        w.put_bits(self.poc_lsb, lsb_bits); // poc_lsb_lt
        w.put_bit(self.used); // used_by_curr_pic_lt_flag
        w.put_bit(self.msb_cycle.is_some()); // delta_poc_msb_present_flag
        if let Some(cycle) = self.msb_cycle {
            w.put_ue(cycle); // delta_poc_msb_cycle_lt
        }
    }
}

/// The SPS reference picture sets of each structure (indexed by
/// `temporal_layers - 1`), one per mini-GOP position: the reference
/// (used), plus any picture a later position still needs (not used). L1T3
/// position 3 keeps its T0 three pictures back for the next T0.
pub const REFERENCE_SETS: [&[ReferenceSet]; 3] = [
    &[&[(1, true)]],
    &[&[(2, true)], &[(1, true)]],
    &[
        &[(4, true)],
        &[(1, true)],
        &[(2, true)],
        &[(1, true), (3, false)],
    ],
];

/// `SubWidthC` = `SubHeightC` of 4:2:0 (Table 6-1): conformance window
/// offsets count chroma samples.
const CHROMA_SUBSAMPLING: usize = 2;
/// Coding geometry signalled in the SPS.
pub const LOG2_MIN_CB: u32 = 3;
/// CTU size 64.
pub const LOG2_CTB: u32 = 6;
/// `diff_cu_qp_delta_depth` (HEVC §7.4.3.3) with block QP: quantization
/// groups are whole CTBs. The engine plans offsets per 64x64 square
/// (`BLOCK_QP_LOG2`, as AV1's superblock `delta_q`), so a finer group would
/// only add deltas; a CTB group also makes `qPY_PRED` simply the previous
/// group's last `QpY` (§8.6.1: left/above count only inside the CTB).
pub const QUANT_GROUP_DEPTH: u32 = 0;
/// Smallest transform block, 4x4.
pub const LOG2_MIN_TB: u32 = 2;
/// Largest transform block, 32x32.
pub const LOG2_MAX_TB: u32 = 5;
/// Bits of `slice_pic_order_cnt_lsb` (`log2_max_pic_order_cnt_lsb_minus4`
/// plus 4): 8, so a reference stays within half the LSB range (§8.3.1) up
/// to the engine's 64-frame second reference.
pub const POC_LSB_BITS: u32 = 8;
/// With a long-held second reference (`nc_encoder::holds_second_reference`):
/// 16, the most §7.4.3.2.1 allows, for references up to
/// `nc_encoder::MAX_REFERENCE_AGE` back, at one more byte a slice.
pub const LONG_POC_LSB_BITS: u32 = 16;
/// `sign_data_hiding_enabled_flag`: one sign per 4x4 sub-block is carried
/// by the parity of its levels instead of a bit (about 1–2% fewer bits).
pub const SIGN_DATA_HIDING: bool = true;
/// Main profile (`general_profile_idc`, HEVC §A.3.2).
const PROFILE_MAIN: u32 = 1;
/// Main 10 (Main streams also conform to it, so its compatibility flag is set).
const PROFILE_MAIN10: u32 = 2;

/// How the engine's long-term slot (`nc_encoder::long_term_slot`) is kept
/// in the slices' reference picture sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeptSlot {
    /// No picture is kept there.
    None,
    /// The second reference (`refs.second`): a short-term entry.
    ShortTerm,
    /// The long-term reference (`ltr.interval`): a long-term picture of the
    /// sets once no short-term entry names it ([`LongTermEntry`];
    /// `long_term_ref_pics_present_flag`).
    LongTerm,
}

impl KeptSlot {
    /// Whether a picture is kept in the slot.
    #[must_use]
    pub fn is_kept(self) -> bool {
        self != Self::None
    }

    /// `long_term_ref_pics_present_flag`.
    #[must_use]
    pub fn long_term_refs(self) -> bool {
        self == Self::LongTerm
    }
}

/// Stream-level properties needed by the parameter sets.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent flags of the parameter sets"
)]
#[derive(Debug, Clone, Copy)]
pub struct StreamInfo {
    /// Coded luma width (a multiple of the minimum CU size).
    pub width: usize,
    /// Coded luma height.
    pub height: usize,
    /// Luma samples cropped from the right and bottom of the coded picture
    /// for display (the conformance window; even for 4:2:0).
    pub crop: (usize, usize),
    /// `general_level_idc` (30 × level number, `nc_encoder::luma_level`).
    pub level_idc: u32,
    /// Initial QP signalled in the PPS (`init_qp_minus26 + 26`).
    pub init_qp: i32,
    /// Largest luma transform side, log2 (16 or32 samples).
    pub max_transform_log2: u8,
    /// Optional transform-tree depth below the CU in inter prediction.
    pub inter_transform_depth: u8,
    /// Optional transform-tree depth below the CU in intra prediction
    /// (`max_transform_hierarchy_depth_intra`; 0 except in the syntax
    /// stress test).
    pub intra_transform_depth: u8,
    /// `pps_cb_qp_offset` and `pps_cr_qp_offset`.
    pub chroma_qp_offset: i32,
    /// The engine chroma policy (`nc_encoder::chroma_policy`), if on:
    /// `pps_slice_chroma_qp_offsets_present_flag`, and each slice carries
    /// its picture's offset ([`SliceQp::chroma_offset`]).
    pub chroma_policy: Option<nc_encoder::chroma_policy::ChromaPolicy>,
    /// `pps_beta_offset_div2` and `pps_tc_offset_div2`.
    pub deblock_offsets_div2: (i32, i32),
    /// `deblocking_filter_override_enabled_flag`: slices may override the
    /// PPS deblocking control (`hevc.deblock_inter` 0, on every frame or on
    /// non-base frames, and the syntax stress test).
    pub deblock_override: bool,
    /// Temporal sub-layers (1 for a flat chain).
    pub temporal_layers: u8,
    /// Bits of `slice_pic_order_cnt_lsb`: [`POC_LSB_BITS`] or
    /// [`LONG_POC_LSB_BITS`].
    pub poc_lsb_bits: u32,

    /// Colour and timing signalling; when either is set, the SPS carries a
    /// VUI for it.
    pub signal: StreamSignal,
    /// Nominal frame rate (the VUI timing clock).
    pub frame_rate: FrameRate,
    /// Whether, and how, a picture is kept in the long-term slot: slices
    /// keeping one carry their own reference picture sets
    /// ([`SliceReferenceSet::Explicit`]).
    pub kept_slot: KeptSlot,
    /// The last anchor is kept too, for small ones (`ltr.anchor_levels`).
    pub keeps_anchor: bool,
    /// Pictures may be coded before the one shown just before them
    /// (`nc_encoder::delays_output`): slices carry their own reference picture
    /// sets and output lags coding by one picture.
    pub output_delay: bool,
    /// CUs carry `cu_qp_delta` (`cu_qp_delta_enabled_flag`), one per
    /// CTB-sized quantization group (`diff_cu_qp_delta_depth` 0).
    pub block_qp: bool,
    /// `MaxNumMergeCand` of every P slice (1..=5,
    /// `mvpred::MAX_MERGE_CANDIDATES`).
    pub merge_candidates: usize,
    /// Enable HEVC normative default scaling lists (Table 7-5 / 7-6) via
    /// `scaling_list_enabled_flag = 1`, `sps_scaling_list_data_present_flag = 0`.
    pub scaling_list: bool,
}

impl StreamInfo {
    /// `pps_slice_chroma_qp_offsets_present_flag`: the chroma offset
    /// changes with the picture QP (the engine chroma policy).
    #[must_use]
    pub fn slice_chroma_offsets(&self) -> bool {
        self.chroma_policy.is_some()
    }

    /// The reference picture sets of this stream's structure.
    #[must_use]
    pub fn reference_sets(&self) -> &'static [ReferenceSet] {
        REFERENCE_SETS[usize::from(self.temporal_layers - 1)]
    }

    /// Pictures the DPB must hold: the largest reference set plus the
    /// current picture.
    fn dpb_pictures(&self) -> u32 {
        let largest = self.reference_sets().iter().map(|set| set.len()).max();
        let largest = largest.unwrap_or(0) as u32;
        // A long-term or second reference is kept beside the structure's
        // pictures.
        let kept = largest + u32::from(self.kept_slot.is_kept()) + u32::from(self.keeps_anchor);
        // A B picture has the anchor after it beside the one before.
        kept + u32::from(self.output_delay) + 1
    }

    /// Whether inter slices carry their own reference picture sets
    /// ([`SliceReferenceSet::Explicit`]).
    #[must_use]
    pub fn explicit_reference_sets(&self) -> bool {
        self.kept_slot.is_kept() || self.output_delay
    }
}

/// `profile_tier_level(1, max_sub_layers_minus1)` for Main profile, Main
/// tier (HEVC §7.3.3); sub-layers signal no profile or level of their own.
fn profile_tier_level(w: &mut BitWriter, level_idc: u32, max_sub_layers_minus1: u32) {
    w.put_bits(0, 2); // general_profile_space
    w.put_bit(false); // general_tier_flag: Main tier
    w.put_bits(PROFILE_MAIN, 5);
    for j in 0..32 {
        w.put_bit(j == PROFILE_MAIN || j == PROFILE_MAIN10);
    }
    w.put_bit(true); // general_progressive_source_flag
    w.put_bit(false); // general_interlaced_source_flag
    w.put_bit(false); // general_non_packed_constraint_flag
    w.put_bit(true); // general_frame_only_constraint_flag
    w.put_bits(0, 32); // general_reserved_zero_43bits (first 32)
    w.put_bits(0, 11); //   ... (last 11)
    w.put_bit(false); // general_inbld_flag / reserved
    w.put_bits(level_idc, 8);
    for _ in 0..max_sub_layers_minus1 {
        w.put_bit(false); // sub_layer_profile_present_flag
        w.put_bit(false); // sub_layer_level_present_flag
    }
    if max_sub_layers_minus1 > 0 {
        for _ in max_sub_layers_minus1..8 {
            w.put_bits(0, 2); // reserved_zero_2bits
        }
    }
}

/// `video_parameter_set_rbsp()` (HEVC §7.3.2.1).
#[must_use]
pub fn vps(info: &StreamInfo) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.put_bits(0, 4); // vps_video_parameter_set_id
    w.put_bits(0b11, 2); // vps_base_layer_internal_flag, vps_base_layer_available_flag
    w.put_bits(0, 6); // vps_max_layers_minus1
    let sub_layers_minus1 = u32::from(info.temporal_layers - 1);
    w.put_bits(sub_layers_minus1, 3); // vps_max_sub_layers_minus1
    w.put_bit(true); // vps_temporal_id_nesting_flag
    w.put_bits(0xffff, 16); // vps_reserved_0xffff_16bits
    profile_tier_level(&mut w, info.level_idc, sub_layers_minus1);
    w.put_bit(true); // vps_sub_layer_ordering_info_present_flag
    write_dpb_sizes(&mut w, info);
    w.put_bits(0, 6); // vps_max_layer_id
    w.put_ue(0); // vps_num_layer_sets_minus1
    w.put_bit(false); // vps_timing_info_present_flag
    w.put_bit(false); // vps_extension_flag
    w.trailing_bits();
    w.into_bytes()
}

/// `seq_parameter_set_rbsp()` (HEVC §7.3.2.2): 8-bit 4:2:0, CTU 64, CU
/// 8..64, TU 4..32 with no transform hierarchy beyond what sizes imply,
/// and every optional tool off.
#[must_use]
pub fn sps(info: &StreamInfo) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.put_bits(0, 4); // sps_video_parameter_set_id
    let sub_layers_minus1 = u32::from(info.temporal_layers - 1);
    w.put_bits(sub_layers_minus1, 3); // sps_max_sub_layers_minus1
    w.put_bit(true); // sps_temporal_id_nesting_flag
    profile_tier_level(&mut w, info.level_idc, sub_layers_minus1);
    w.put_ue(0); // sps_seq_parameter_set_id
    w.put_ue(1); // chroma_format_idc: 4:2:0
    w.put_ue(info.width as u32); // pic_width_in_luma_samples
    w.put_ue(info.height as u32); // pic_height_in_luma_samples
    // Pictures are coded in whole minimum CUs; the conformance window
    // (in chroma sample units, SubWidthC = SubHeightC = 2) crops the
    // display size back out (§7.4.3.2.1).
    let cropped = info.crop != (0, 0);
    w.put_bit(cropped); // conformance_window_flag
    if cropped {
        w.put_ue(0); // conf_win_left_offset
        w.put_ue((info.crop.0 / CHROMA_SUBSAMPLING) as u32); // conf_win_right_offset
        w.put_ue(0); // conf_win_top_offset
        w.put_ue((info.crop.1 / CHROMA_SUBSAMPLING) as u32); // conf_win_bottom_offset
    }
    w.put_ue(0); // bit_depth_luma_minus8
    w.put_ue(0); // bit_depth_chroma_minus8
    w.put_ue(info.poc_lsb_bits - 4); // log2_max_pic_order_cnt_lsb_minus4
    w.put_bit(true); // sps_sub_layer_ordering_info_present_flag
    write_dpb_sizes(&mut w, info);
    w.put_ue(LOG2_MIN_CB - 3); // log2_min_luma_coding_block_size_minus3
    w.put_ue(LOG2_CTB - LOG2_MIN_CB); // log2_diff_max_min_luma_coding_block_size
    w.put_ue(LOG2_MIN_TB - 2); // log2_min_luma_transform_block_size_minus2
    w.put_ue(u32::from(info.max_transform_log2) - LOG2_MIN_TB); // log2_diff_max_min_luma_transform_block_size
    w.put_ue(u32::from(info.inter_transform_depth)); // max_transform_hierarchy_depth_inter
    w.put_ue(u32::from(info.intra_transform_depth)); // max_transform_hierarchy_depth_intra
    w.put_bit(info.scaling_list); // scaling_list_enabled_flag
    if info.scaling_list {
        // sps_scaling_list_data_present_flag = 0: normative default scaling lists (Table 7-5, 7-6).
        w.put_bit(false);
    }
    w.put_bit(false); // amp_enabled_flag
    w.put_bit(true); // sample_adaptive_offset_enabled_flag
    w.put_bit(false); // pcm_enabled_flag
    let sets = info.reference_sets();
    w.put_ue(sets.len() as u32); // num_short_term_ref_pic_sets
    for (index, set) in sets.iter().enumerate() {
        write_reference_set(&mut w, index, set, &[]);
    }
    w.put_bit(info.kept_slot.long_term_refs()); // long_term_ref_pics_present_flag
    if info.kept_slot.long_term_refs() {
        // Slices code their long-term pictures themselves.
        w.put_ue(0); // num_long_term_ref_pics_sps
    }
    w.put_bit(true); // sps_temporal_mvp_enabled_flag
    w.put_bit(false); // strong_intra_smoothing_enabled_flag
    // The VUI always carries the timing: a raw Annex-B stream has no other
    // frame rate.
    w.put_bit(true); // vui_parameters_present_flag
    write_vui(&mut w, info.signal, info.frame_rate);
    w.put_bit(false); // sps_extension_present_flag
    w.trailing_bits();
    w.into_bytes()
}

/// `vui_parameters()` (HEVC §E.2.1) carrying the video signal type when
/// configured, and the timing.
fn write_vui(w: &mut BitWriter, signal: StreamSignal, frame_rate: FrameRate) {
    w.put_bit(false); // aspect_ratio_info_present_flag
    w.put_bit(false); // overscan_info_present_flag
    write_signal_type(w, signal.colour);
    w.put_bit(false); // chroma_loc_info_present_flag
    w.put_bit(false); // neutral_chroma_indication_flag
    w.put_bit(false); // field_seq_flag
    w.put_bit(false); // frame_field_info_present_flag
    w.put_bit(false); // default_display_window_flag
    w.put_bit(true); // vui_timing_info_present_flag
    // One clock tick per nominal picture.
    w.put_bits(frame_rate.den, 32); // vui_num_units_in_tick
    w.put_bits(frame_rate.num, 32); // vui_time_scale
    // POC counts frames in display order, so at a constant rate it is
    // proportional to output time, one tick per POC step.
    let proportional = signal.timing == TimingSignal::Constant;
    w.put_bit(proportional); // vui_poc_proportional_to_timing_flag
    if proportional {
        w.put_ue(0); // vui_num_ticks_poc_diff_one_minus1
    }
    w.put_bit(false); // vui_hrd_parameters_present_flag
    w.put_bit(false); // bitstream_restriction_flag
}

/// `video_signal_type_present_flag` and, when set, the video signal type.
fn write_signal_type(w: &mut BitWriter, colour: ColourInfo) {
    w.put_bit(colour.is_signalled()); // video_signal_type_present_flag
    if colour.is_signalled() {
        write_video_signal_type(w, colour);
    }
}

/// `pic_parameter_set_rbsp()` (HEVC §7.3.2.3). The deblocking filter is on
/// with the stream's offsets.
#[must_use]
pub fn pps(info: &StreamInfo) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.put_ue(0); // pps_pic_parameter_set_id
    w.put_ue(0); // pps_seq_parameter_set_id
    w.put_bit(false); // dependent_slice_segments_enabled_flag
    w.put_bit(false); // output_flag_present_flag
    w.put_bits(0, 3); // num_extra_slice_header_bits
    w.put_bit(SIGN_DATA_HIDING); // sign_data_hiding_enabled_flag
    w.put_bit(false); // cabac_init_present_flag
    w.put_ue(0); // num_ref_idx_l0_default_active_minus1
    w.put_ue(0); // num_ref_idx_l1_default_active_minus1
    w.put_se(info.init_qp - 26); // init_qp_minus26
    w.put_bit(false); // constrained_intra_pred_flag
    w.put_bit(false); // transform_skip_enabled_flag
    w.put_bit(info.block_qp); // cu_qp_delta_enabled_flag
    if info.block_qp {
        w.put_ue(QUANT_GROUP_DEPTH); // diff_cu_qp_delta_depth
    }
    w.put_se(info.chroma_qp_offset); // pps_cb_qp_offset
    w.put_se(info.chroma_qp_offset); // pps_cr_qp_offset
    w.put_bit(info.slice_chroma_offsets()); // pps_slice_chroma_qp_offsets_present_flag
    w.put_bit(false); // weighted_pred_flag
    w.put_bit(false); // weighted_bipred_flag
    w.put_bit(false); // transquant_bypass_enabled_flag
    w.put_bit(false); // tiles_enabled_flag
    w.put_bit(false); // entropy_coding_sync_enabled_flag
    w.put_bit(false); // pps_loop_filter_across_slices_enabled_flag
    w.put_bit(true); // deblocking_filter_control_present_flag
    w.put_bit(info.deblock_override); //   deblocking_filter_override_enabled_flag
    w.put_bit(false); //   pps_deblocking_filter_disabled_flag
    w.put_se(info.deblock_offsets_div2.0); //   pps_beta_offset_div2
    w.put_se(info.deblock_offsets_div2.1); //   pps_tc_offset_div2
    w.put_bit(false); // pps_scaling_list_data_present_flag
    w.put_bit(false); // lists_modification_present_flag
    w.put_ue(0); // log2_parallel_merge_level_minus2
    w.put_bit(false); // slice_segment_header_extension_present_flag
    w.put_bit(false); // pps_extension_present_flag
    w.trailing_bits();
    w.into_bytes()
}

/// A slice's quantiser syntax (HEVC §7.3.6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SliceQp {
    /// `slice_qp_delta`: the slice QP minus the PPS initial QP.
    pub delta: i32,
    /// `slice_cb_qp_offset` = `slice_cr_qp_offset`, present when the PPS
    /// sets `pps_slice_chroma_qp_offsets_present_flag`.
    pub chroma_offset: Option<i32>,
}

impl SliceQp {
    fn write(self, w: &mut BitWriter) {
        w.put_se(self.delta); // slice_qp_delta
        if let Some(offset) = self.chroma_offset {
            w.put_se(offset); // slice_cb_qp_offset
            w.put_se(offset); // slice_cr_qp_offset
        }
    }
}

/// The POC syntax of a CRA picture's slice (absent for IDR pictures).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CraPoc {
    /// `slice_pic_order_cnt_lsb`.
    pub lsb: u32,
    /// Its bits (`StreamInfo::poc_lsb_bits`).
    pub lsb_bits: u32,
    /// `num_short_term_ref_pic_sets` of the SPS: the explicit (empty)
    /// reference set follows them.
    pub sps_sets: usize,
    /// `long_term_ref_pics_present_flag` of the SPS: an empty long-term
    /// set follows.
    pub long_term_refs: bool,
}

/// `slice_segment_header()` (HEVC §7.3.6.1) of the single I slice of an
/// IRAP picture, ending in `byte_alignment()`: an IDR picture (`cra`
/// `None`), or a CRA picture with its POC and an empty reference picture
/// set, which releases every earlier picture as an IDR does (§8.3.2).
///
/// A key frame after the first is a CRA picture so POC keeps counting
/// across it: an IDR restarts POC at 0, and a receiver that lost the IDR
/// would take the next pictures' references (POC deltas from 0) for
/// pictures it still holds from before. With CRA the lost key's POC is
/// missing from the receiver's DPB, and the pictures after it are refused
/// ("no reference picture", §8.3.2). Without leading pictures a CRA starts
/// decoding as an IDR does.
pub fn irap_slice_header(
    w: &mut BitWriter,
    cra: Option<CraPoc>,
    qp: SliceQp,
    sao: (bool, bool),
    deblocking: SliceDeblocking,
) {
    w.put_bit(true); // first_slice_segment_in_pic_flag
    w.put_bit(false); // no_output_of_prior_pics_flag (IRAP picture)
    w.put_ue(0); // slice_pic_parameter_set_id
    w.put_ue(SLICE_TYPE_I); // slice_type
    if let Some(cra) = cra {
        w.put_bits(cra.lsb, cra.lsb_bits); // slice_pic_order_cnt_lsb
        w.put_bit(false); // short_term_ref_pic_set_sps_flag
        write_reference_set(w, cra.sps_sets, &[], &[]); // st_ref_pic_set(): empty
        if cra.long_term_refs {
            w.put_ue(0); // num_long_term_pics
        }
        // An I slice uses no temporal vectors.
        w.put_bit(false); // slice_temporal_mvp_enabled_flag
    }
    w.put_bit(sao.0); // slice_sao_luma_flag
    w.put_bit(sao.1); // slice_sao_chroma_flag
    qp.write(w);
    deblocking.write(w);
    w.trailing_bits(); // byte_alignment(): a one bit, then zero bits
}

/// A slice's deblocking control (§7.3.6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliceDeblocking {
    /// The PPS does not enable overrides: nothing is coded and the PPS
    /// control applies.
    Fixed,
    /// `deblocking_filter_override_flag` 0: the PPS control applies.
    Inherited,
    /// `deblocking_filter_override_flag` 1 with the slice's own control.
    Override {
        /// `slice_deblocking_filter_disabled_flag`.
        disabled: bool,
        /// `slice_beta_offset_div2` (coded unless disabled).
        beta_offset_div2: i32,
        /// `slice_tc_offset_div2` (coded unless disabled).
        tc_offset_div2: i32,
    },
}

impl SliceDeblocking {
    /// The override syntax. `slice_loop_filter_across_slices_enabled_flag`
    /// that may follow is absent: the PPS disables filtering across slices.
    fn write(self, w: &mut BitWriter) {
        match self {
            Self::Fixed => {}
            Self::Inherited => w.put_bit(false), // deblocking_filter_override_flag
            Self::Override {
                disabled,
                beta_offset_div2,
                tc_offset_div2,
            } => {
                w.put_bit(true); // deblocking_filter_override_flag
                w.put_bit(disabled); // slice_deblocking_filter_disabled_flag
                if !disabled {
                    w.put_se(beta_offset_div2);
                    w.put_se(tc_offset_div2);
                }
            }
        }
    }

    /// The `(beta, tc)` offsets the filter uses, given the PPS ones, or
    /// `None` when the filter is off for the slice.
    #[must_use]
    pub fn offsets_div2(self, pps: (i32, i32)) -> Option<(i32, i32)> {
        match self {
            Self::Fixed | Self::Inherited => Some(pps),
            Self::Override { disabled: true, .. } => None,
            Self::Override {
                beta_offset_div2,
                tc_offset_div2,
                ..
            } => Some((beta_offset_div2, tc_offset_div2)),
        }
    }
}

/// `st_ref_pic_set(index)` (§7.3.7), explicit: the pictures before the
/// current one and those `following` it, each nearest first.
fn write_reference_set(
    w: &mut BitWriter,
    index: usize,
    set: &[(u32, bool)],
    following: &[(u32, bool)],
) {
    if index != 0 {
        w.put_bit(false); // inter_ref_pic_set_prediction_flag
    }
    w.put_ue(set.len() as u32); // num_negative_pics
    w.put_ue(following.len() as u32); // num_positive_pics
    for side in [set, following] {
        let mut previous = 0;
        for &(distance, used) in side {
            w.put_ue(distance - previous - 1); // delta_poc_s0_minus1, delta_poc_s1_minus1
            w.put_bit(used); // used_by_curr_pic_s0_flag, used_by_curr_pic_s1_flag
            previous = distance;
        }
    }
}

/// Bits of `short_term_ref_pic_set_idx`: `Ceil(Log2(num_short_term_ref_pic_sets))`.
#[must_use]
pub fn reference_set_index_bits(sets: usize) -> u32 {
    sets.next_power_of_two().trailing_zeros()
}

/// An inter slice's type and how its list 1 relates to list 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterLists {
    /// A P slice.
    L0,
    /// A generalised B slice: both lists the same past pictures.
    Same,
    /// A B slice between its two references: list 1 the following picture
    /// alone, which is also the collocated one.
    Between,
}

/// `slice_segment_header()` of the single P or B slice (`lists`) of a trailing
/// picture with POC LSBs `poc_lsb`, predicted through `references`.
pub fn inter_slice_header(
    w: &mut BitWriter,
    (poc_lsb, poc_lsb_bits): (u32, u32),
    references: SliceReferenceSet<'_>,
    qp: SliceQp,
    sao: (bool, bool),
    (temporal_mvp, lists): (bool, InterLists),
    (references_active, merge_candidates): (usize, usize),
    deblocking: SliceDeblocking,
) {
    let bi = lists != InterLists::L0;
    w.put_bit(true); // first_slice_segment_in_pic_flag
    w.put_ue(0); // slice_pic_parameter_set_id
    w.put_ue(if bi { SLICE_TYPE_B } else { SLICE_TYPE_P }); // slice_type
    w.put_bits(poc_lsb, poc_lsb_bits); // slice_pic_order_cnt_lsb
    match references {
        SliceReferenceSet::Sps { index, count } => {
            w.put_bit(true); // short_term_ref_pic_set_sps_flag
            // short_term_ref_pic_set_idx (no bits with a single set).
            w.put_bits(index as u32, reference_set_index_bits(count));
        }
        SliceReferenceSet::Explicit {
            entries,
            following,
            sps_count,
            long_term,
        } => {
            w.put_bit(false); // short_term_ref_pic_set_sps_flag
            // st_ref_pic_set(num_short_term_ref_pic_sets) (§7.3.7).
            write_reference_set(w, sps_count, entries, following);
            if let Some(long_term) = long_term {
                // num_long_term_sps is absent (num_long_term_ref_pics_sps 0).
                w.put_ue(long_term.len() as u32); // num_long_term_pics
                for entry in long_term {
                    entry.write(w, poc_lsb_bits);
                }
            }
        }
    }
    w.put_bit(temporal_mvp); // slice_temporal_mvp_enabled_flag
    w.put_bit(sao.0); // slice_sao_luma_flag
    w.put_bit(sao.1); // slice_sao_chroma_flag
    // num_ref_idx_active_override_flag: the PPS default is one reference
    // per list; a slice with the second reference (`refs.second`) has two.
    let two_references = references_active > 1;
    w.put_bit(two_references);
    if two_references {
        w.put_ue(references_active as u32 - 1); // num_ref_idx_l0_active_minus1
        // num_ref_idx_l1_active_minus1
        match lists {
            InterLists::L0 => {}
            InterLists::Same => w.put_ue(references_active as u32 - 1),
            InterLists::Between => w.put_ue(0),
        }
    }
    // No ref_pic_lists_modification (`lists_modification_present_flag` 0):
    // list 1 is initialised as list 0 where every reference precedes the
    // picture, and with the following picture first otherwise (§8.3.4).
    if bi {
        w.put_bit(false); // mvd_l1_zero_flag: list 1's differences are coded
    }
    if temporal_mvp {
        if bi {
            w.put_bit(lists == InterLists::Same); // collocated_from_l0_flag
        }
        if two_references && lists != InterLists::Between {
            // collocated_ref_idx (from list 0): the first reference. With
            // one reference in the list it is inferred 0 and not coded.
            w.put_ue(0);
        }
    }
    // five_minus_max_num_merge_cand (§7.4.7.1)
    w.put_ue((crate::mvpred::MAX_MERGE_CANDIDATES - merge_candidates) as u32);
    qp.write(w);
    deblocking.write(w);
    w.trailing_bits(); // byte_alignment()
}

/// `slice_type` value of a B slice (HEVC Table 7-7).
const SLICE_TYPE_B: u32 = 0;
/// `slice_type` value of a P slice (HEVC Table 7-7).
const SLICE_TYPE_P: u32 = 1;
/// `slice_type` value of an I slice (HEVC Table 7-7).
const SLICE_TYPE_I: u32 = 2;

/// DPB sizing of every sub-layer: the current picture and the largest
/// reference set (all sub-layers alike: an upper bound for each), and no
/// reordering but the B patterns' one picture.
fn write_dpb_sizes(w: &mut BitWriter, info: &StreamInfo) {
    for _ in 0..info.temporal_layers {
        w.put_ue(info.dpb_pictures() - 1); // max_dec_pic_buffering_minus1
        w.put_ue(u32::from(info.output_delay)); // max_num_reorder_pics
        w.put_ue(0); // max_latency_increase_plus1
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_term_entries_code_the_msb_cycle_only_a_cycle_back() {
        use super::LongTermEntry;
        let near = LongTermEntry::new(300, 555, 8, true);
        assert_eq!((near.poc_lsb, near.msb_cycle), (300 - 256, None));
        // 256 back: the LSBs alone could name a newer picture.
        let far = LongTermEntry::new(299, 555, 8, false);
        assert_eq!((far.poc_lsb, far.msb_cycle), (299 - 256, Some(1)));
    }

    use super::*;

    #[test]
    fn nal_header_bytes() {
        assert_eq!(nal_header(NalType::Vps, 0), [0x40, 0x01]);
        assert_eq!(nal_header(NalType::IdrWRadl, 0), [0x26, 0x01]);
        assert_eq!(nal_header(NalType::trailing(0, false), 0), [0x02, 0x01]);
        assert_eq!(nal_header(NalType::trailing(1, false), 1), [0x06, 0x02]);
        assert_eq!(nal_header(NalType::trailing(2, true), 2), [0x04, 0x03]);
    }

    #[test]
    fn reference_set_index_widths() {
        assert_eq!(reference_set_index_bits(1), 0);
        assert_eq!(reference_set_index_bits(2), 1);
        assert_eq!(reference_set_index_bits(4), 2);
    }
}
