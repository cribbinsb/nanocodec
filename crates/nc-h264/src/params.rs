//! Parameter sets and slice headers (H.264 §7.3.2.1, §7.3.2.2, §7.3.3).
//!
//! One SPS and one PPS, both with the stream's parameter set id (0), are
//! re-sent before every IDR picture with identical content (constant ids keep
//! CMAF segmenters happy, see `eval/README.md` "Methodology: Anchors"). A resolution change
//! switches to the other id (0 ↔ 1): the new SPS changes content, and
//! decoders that re-activate a parameter set only when its id changes (JM)
//! would otherwise keep the old picture size.

use nc_common::BitWriter;
use nc_common::colour::write_video_signal_type;
use nc_encoder::{FrameRate, StreamRate, StreamSignal, TimingSignal};

use crate::cabac::SliceKind;
use crate::deblock::DeblockControl;
use crate::references::{
    LONG_TERM_EXTRA_FRAMES, LONG_TERM_FRAME_INDICES, ListModification, Marking, PictureReferences,
};
use crate::tables::{HIGH_CPB_BR_VCL_FACTOR, LEVELS};

/// High profile (H.264 §A.2.4): CABAC plus 8x8 transforms.
const PROFILE_IDC_HIGH: u32 = 100;
/// `chroma_format_idc` for 4:2:0.
const CHROMA_FORMAT_IDC_420: u32 = 1;
/// `log2_max_frame_num_minus4`: `frame_num` is 8 bits. A receiver tells a
/// loss by the gap in `frame_num` (§8.2.5.2); with 8 bits a gap goes
/// unnoticed only when exactly a multiple of 256 reference frames are lost,
/// or when an IDR picture is lost right after a picture with `frame_num` 0
/// (1 in 256), for 4 bits more per slice than the smallest field.
const LOG2_MAX_FRAME_NUM_MINUS4: u32 = 4;
const FRAME_NUM_BITS: u32 = LOG2_MAX_FRAME_NUM_MINUS4 + 4;
/// `MaxFrameNum` (eq. 7-10): `frame_num` counts modulo this.
pub const MAX_FRAME_NUM: u32 = 1 << FRAME_NUM_BITS;
/// `pic_order_cnt_type` 2: output order = decoding order, nothing in the
/// slice header (valid where frames are never reordered).
const PIC_ORDER_CNT_TYPE_CODING_ORDER: u32 = 2;
/// `pic_order_cnt_type` 0: every slice header codes the count's low bits
/// (§8.2.1.1). In streams with a frame of delay.
const PIC_ORDER_CNT_TYPE_LSB: u32 = 0;
/// `log2_max_pic_order_cnt_lsb_minus4`: 6 bits. Consecutive reference
/// pictures' counts are at most 2 apart (`references/reordered.rs`), of the 31 the
/// field resolves (eq. 8-3), so a receiver that is sent only the base
/// layer, or loses a few pictures, still derives them.
const LOG2_MAX_POC_LSB_MINUS4: u32 = 2;
const POC_LSB_BITS: u32 = LOG2_MAX_POC_LSB_MINUS4 + 4;
/// `pic_init_qp_minus26`: slice QPs are sent as deltas from 26.
const PIC_INIT_QP: i32 = 26;
/// `slice_type` 7: I, and all slices of the picture are I (Table 7-6).
const SLICE_TYPE_I_ALL: u32 = 7;
/// `slice_type` 5: P, and all slices of the picture are P (Table 7-6).
const SLICE_TYPE_P_ALL: u32 = 5;
/// `slice_type` 6: B, and all slices of the picture are B (Table 7-6).
const SLICE_TYPE_B_ALL: u32 = 6;
/// `modification_of_pic_nums_idc` 0: subtract from the predicted picture
/// number (Table 7-7).
const MODIFICATION_SUBTRACT: u32 = 0;
/// `modification_of_pic_nums_idc` 2: a long-term picture by
/// `long_term_pic_num`.
const MODIFICATION_LONG_TERM: u32 = 2;
/// `modification_of_pic_nums_idc` 3: end of the modification loop.
const MODIFICATION_END: u32 = 3;
/// `memory_management_control_operation` 0: end of the loop (Table 7-9).
const MMCO_END: u32 = 0;
/// `memory_management_control_operation` 1: a short-term picture becomes
/// unused for reference.
const MMCO_RELEASE_SHORT_TERM: u32 = 1;
/// `memory_management_control_operation` 2: a long-term picture becomes
/// unused for reference.
const MMCO_RELEASE_LONG_TERM: u32 = 2;
/// `memory_management_control_operation` 4: `max_long_term_frame_idx_plus1`.
const MMCO_MAX_LONG_TERM_FRAME_IDX: u32 = 4;
/// `memory_management_control_operation` 6: the current picture becomes a
/// long-term picture.
const MMCO_CURRENT_TO_LONG_TERM: u32 = 6;
/// Chroma cropping unit for 4:2:0 progressive video (§7.4.2.1.1, eq. 7-19/7-20).
const CROP_UNIT: usize = 2;

/// Stream-level parameters shared by the SPS, PPS and slice headers.
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is one flag of the parameter sets, independent of the others"
)]
pub struct StreamParams {
    /// Visible picture size.
    pub width: usize,
    /// Visible picture height.
    pub height: usize,
    /// Picture size in macroblocks.
    pub mb_cols: usize,
    /// Picture height in macroblocks.
    pub mb_rows: usize,
    /// Signalled in the VUI timing information.
    pub frame_rate: FrameRate,
    /// The delivery rate the level must hold under rate control
    /// ([`StreamParams::with_rate`]); `None` with a fixed quantizer.
    rate: Option<StreamRate>,
    /// The vectors the level of the picture size and frame rate allows: a
    /// level raised for the bit rate or the reference count allows at least
    /// these, and the coded vectors must depend on neither.
    mv_range: MvRange,
    /// `max_num_ref_frames`: the engine's reference slot count (§7.4.2.1.1).
    pub max_num_ref_frames: u32,
    /// `gaps_in_frame_num_value_allowed_flag`: set for three-layer streams
    /// so that their T0 layer alone is a conforming stream, and with a
    /// long-term reference so that a stream missing lost frames is one
    /// (`references.rs`).
    pub frame_num_gaps: bool,
    /// Whether pictures may be coded out of display order, by one picture
    /// (a stream with a frame of delay): picture order counts are coded.
    pub reordering: bool,
    /// Colour and timing signalling written in the VUI.
    pub signal: StreamSignal,
    /// `fixed_frame_rate_flag`: only for [`TimingSignal::Constant`] (the
    /// engine's resolved timing, `nc_encoder::signalled_timing`).
    pub fixed_frame_rate: bool,
    /// `seq_parameter_set_id` and `pic_parameter_set_id` (0, or 1 after an
    /// odd number of resolution changes; see the module notes).
    pub parameter_set_id: u32,
    /// Whether the SPS codes the encoder's 8x8 scaling lists
    /// (`nc_dsp::H264_PSY_8X8_ZIGZAG`, `h264.scaling_list`) and flat 4x4
    /// ones; otherwise no scaling matrix (flat 16 everywhere).
    pub scaling_lists: bool,
}

/// The motion vectors a level allows, in quarter luma samples: Table A-1
/// `MaxVmvR` vertically, and horizontally [-2048, 2047.75] samples up to
/// level 5.2 (§A.3.1, §A.3.2). From level 6 the table allows [-8192,
/// 8191.75] samples; this encoder keeps to [-4096, 4095.75], so that a
/// vector difference stays within the `mvd` range (§7.4.5.1: [-8192,
/// 8191.75] samples) and the vectors' `i16` quarter-sample arithmetic
/// (`mv - mvp`, partition offsets) cannot overflow. No sub-8x8
/// partitions are coded, so `MaxMvsPer2Mb` (16 from level 3.1) always
/// holds: at most four vectors a macroblock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MvRange {
    /// Exclusive bound of |horizontal| + 1/4 sample, in quarter samples.
    horizontal: i32,
    /// Exclusive bound of |vertical| + 1/4 sample, in quarter samples.
    vertical: i32,
}

/// Quarter samples per luma sample of an H.264 vector (§8.4.2.2).
const QUARTERS: i32 = 4;
/// The largest vector component, in luma samples, coded from level 6
/// ([`MvRange`]): half the `mvd` range, so differences of two such
/// vectors stay in it.
const MAX_LEVEL6_VECTOR: i32 = 4096;

impl MvRange {
    /// The range of `level_idc` (Table A-1).
    pub fn of_level(level_idc: u8) -> Self {
        let (horizontal, vertical) = match level_idc {
            ..=10 => (2048, 64),
            11..=20 => (2048, 128),
            21..=30 => (2048, 256),
            31..=52 => (2048, 512),
            _ => (MAX_LEVEL6_VECTOR, MAX_LEVEL6_VECTOR),
        };
        Self {
            horizontal: horizontal * QUARTERS,
            vertical: vertical * QUARTERS,
        }
    }

    /// Whether `(x, y)` (quarter samples) lies within the range.
    pub fn contains(self, x: i32, y: i32) -> bool {
        (-self.horizontal..self.horizontal).contains(&x)
            && (-self.vertical..self.vertical).contains(&y)
    }
}

impl StreamParams {
    /// The vectors this stream codes: those its size level allows.
    pub fn mv_range(&self) -> MvRange {
        self.mv_range
    }

    /// Parameters for a `width` x `height` stream at `frame_rate`.
    pub fn new(width: usize, height: usize, frame_rate: FrameRate) -> Self {
        let mb_cols = width.div_ceil(16);
        let mb_rows = height.div_ceil(16);
        let size_level = LevelNeeds {
            mb_cols,
            mb_rows,
            frame_rate,
            reference_frames: 1,
            rate: None,
        }
        .level_idc();
        Self {
            width,
            height,
            mb_cols,
            mb_rows,
            frame_rate,
            rate: None,
            mv_range: MvRange::of_level(size_level),
            max_num_ref_frames: 1,
            frame_num_gaps: false,
            reordering: false,
            signal: StreamSignal::default(),
            fixed_frame_rate: true,
            parameter_set_id: 0,
            scaling_lists: false,
        }
    }

    /// These parameters for a structure of `temporal_layers` layers keeping
    /// `reference_slots` references.
    #[must_use]
    pub fn with_structure(self, temporal_layers: u8, reference_slots: usize) -> Self {
        Self {
            max_num_ref_frames: reference_slots as u32,
            frame_num_gaps: temporal_layers > 2,
            ..self
        }
    }

    /// These parameters for a stream with a frame of delay, whose pictures
    /// may be `reordering`.
    #[must_use]
    pub fn with_reordering(self, reordering: bool) -> Self {
        Self { reordering, ..self }
    }

    /// These parameters with a long-term reference beside the structure's
    /// short-term ones (`references.rs`).
    #[must_use]
    pub fn with_long_term_reference(self) -> Self {
        Self {
            max_num_ref_frames: self.max_num_ref_frames + LONG_TERM_EXTRA_FRAMES as u32,
            frame_num_gaps: true,
            ..self
        }
    }

    /// These parameters with `signal` written in the VUI.
    #[must_use]
    pub fn with_signal(self, signal: StreamSignal) -> Self {
        Self {
            signal,
            fixed_frame_rate: signal.timing == TimingSignal::Constant,
            ..self
        }
    }

    /// These parameters with the level covering delivery at `rate` (`None`:
    /// a fixed quantizer, the size level).
    #[must_use]
    pub fn with_rate(self, rate: Option<StreamRate>) -> Self {
        Self { rate, ..self }
    }

    /// `level_idc` (Table A-1): the lowest level holding the picture size
    /// and rate, the reference frames and the delivery rate.
    pub fn level_idc(&self) -> u8 {
        LevelNeeds {
            mb_cols: self.mb_cols,
            mb_rows: self.mb_rows,
            frame_rate: self.frame_rate,
            reference_frames: self.max_num_ref_frames,
            rate: self.rate,
        }
        .level_idc()
    }

    /// Number of macroblocks in a picture.
    pub fn mb_count(&self) -> usize {
        self.mb_cols * self.mb_rows
    }
}

/// What a stream asks of its level (Table A-1).
struct LevelNeeds {
    mb_cols: usize,
    mb_rows: usize,
    frame_rate: FrameRate,
    /// `max_num_ref_frames`, and the VUI's `max_dec_frame_buffering`.
    reference_frames: u32,
    rate: Option<StreamRate>,
}

impl LevelNeeds {
    /// The lowest level whose frame size, macroblock rate and decoded
    /// picture buffer limits hold (Table A-1, §A.3.1 h), and whose
    /// High-profile `MaxBR` and `MaxCPB` hold the delivery rate when given
    /// (§A.3.1 j); the highest level if none does (never refuse a size).
    fn level_idc(&self) -> u8 {
        let frame_mbs = (self.mb_cols * self.mb_rows) as u64;
        let mbs_per_second =
            (frame_mbs * u64::from(self.frame_rate.num)).div_ceil(u64::from(self.frame_rate.den));
        let longest_side = self.mb_cols.max(self.mb_rows) as u64;
        LEVELS
            .iter()
            .find(|l| {
                let max_fs = u64::from(l.max_frame_mbs);
                // §A.3.1: neither dimension may exceed sqrt(8 * MaxFS).
                frame_mbs <= max_fs
                    && longest_side * longest_side <= 8 * max_fs
                    && mbs_per_second <= u64::from(l.max_mbs_per_second)
                    && frame_mbs * u64::from(self.reference_frames) <= u64::from(l.max_dpb_mbs)
                    && self.rate.is_none_or(|r| {
                        r.peak_bps <= u64::from(l.max_br) * HIGH_CPB_BR_VCL_FACTOR
                            && r.buffer_bits <= u64::from(l.max_cpb) * HIGH_CPB_BR_VCL_FACTOR
                    })
            })
            .map_or(LEVELS[LEVELS.len() - 1].level_idc, |l| l.level_idc)
    }
}

/// `seq_parameter_set_rbsp()` (§7.3.2.1.1), with VUI timing and bitstream
/// restrictions saying how far frames are reordered (not at all without a
/// frame of delay).
pub fn sequence_parameter_set(p: &StreamParams) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.put_bits(PROFILE_IDC_HIGH, 8);
    w.put_bits(0, 8); // constraint_set0..5_flag, reserved_zero_2bits
    w.put_bits(u32::from(p.level_idc()), 8);
    w.put_ue(p.parameter_set_id); // seq_parameter_set_id
    w.put_ue(CHROMA_FORMAT_IDC_420);
    w.put_ue(0); // bit_depth_luma_minus8
    w.put_ue(0); // bit_depth_chroma_minus8
    w.put_bit(false); // qpprime_y_zero_transform_bypass_flag
    w.put_bit(p.scaling_lists); // seq_scaling_matrix_present_flag
    if p.scaling_lists {
        write_psy_scaling_lists(&mut w);
    }
    w.put_ue(LOG2_MAX_FRAME_NUM_MINUS4);
    if p.reordering {
        w.put_ue(PIC_ORDER_CNT_TYPE_LSB);
        w.put_ue(LOG2_MAX_POC_LSB_MINUS4);
    } else {
        w.put_ue(PIC_ORDER_CNT_TYPE_CODING_ORDER);
    }
    w.put_ue(p.max_num_ref_frames);
    w.put_bit(p.frame_num_gaps); // gaps_in_frame_num_value_allowed_flag
    w.put_ue(p.mb_cols as u32 - 1); // pic_width_in_mbs_minus1
    w.put_ue(p.mb_rows as u32 - 1); // pic_height_in_map_units_minus1
    w.put_bit(true); // frame_mbs_only_flag
    w.put_bit(true); // direct_8x8_inference_flag
    let crop_right = (p.mb_cols * 16 - p.width) / CROP_UNIT;
    let crop_bottom = (p.mb_rows * 16 - p.height) / CROP_UNIT;
    let cropping = crop_right != 0 || crop_bottom != 0;
    w.put_bit(cropping); // frame_cropping_flag
    if cropping {
        w.put_ue(0); // frame_crop_left_offset
        w.put_ue(crop_right as u32);
        w.put_ue(0); // frame_crop_top_offset
        w.put_ue(crop_bottom as u32);
    }
    w.put_bit(true); // vui_parameters_present_flag
    write_vui(&mut w, p);
    w.trailing_bits();
    w.into_bytes()
}

/// The `seq_scaling_list_present_flag`s and `scaling_list()`s of a 4:2:0
/// SPS (§7.3.2.1.1): the 4x4 lists flat, the 8x8 ones the encoder's. Only
/// the luma 4x4 lists are coded (intra list 0 and inter list 3); the chroma
/// ones are absent and so copy them (fall-back rule A, Table 7-2), whereas
/// an absent list 0 or 3 would take Table 7-3's default instead.
fn write_psy_scaling_lists(w: &mut BitWriter) {
    for list in 0..SCALING_LISTS_4X4 {
        let coded = list == INTRA_Y_4X4_LIST || list == INTER_Y_4X4_LIST;
        w.put_bit(coded); // seq_scaling_list_present_flag
        if coded {
            write_flat_scaling_list(w);
        }
    }
    for list in &nc_dsp::H264_PSY_8X8_ZIGZAG {
        w.put_bit(true); // seq_scaling_list_present_flag
        write_scaling_list(w, list);
    }
}

/// 4x4 scaling lists of a 4:2:0 SPS: intra Y, Cb, Cr, then inter Y, Cb, Cr.
const SCALING_LISTS_4X4: usize = 6;
const INTRA_Y_4X4_LIST: usize = 0;
const INTER_Y_4X4_LIST: usize = 3;
/// `lastScale` before a list's first `delta_scale` (§7.3.2.1.1.1).
const SCALING_LIST_START: i32 = 8;
/// The flat weight (§8.5.6: 16 is the unscaled step).
const FLAT_WEIGHT: i32 = 16;

/// A flat `scaling_list()` (§7.3.2.1.1.1): `delta_scale` 8 makes the first
/// weight 16, then a delta to `nextScale` 0 repeats it to the end.
fn write_flat_scaling_list(w: &mut BitWriter) {
    w.put_se(FLAT_WEIGHT - SCALING_LIST_START);
    w.put_se(-FLAT_WEIGHT);
}

/// `scaling_list()` (§7.3.2.1.1.1) of `list`'s weights (zig-zag order,
/// each 1..=255): each `delta_scale` is the change from the previous
/// weight, wrapped into -128..=127 as `nextScale` wraps modulo 256.
fn write_scaling_list(w: &mut BitWriter, list: &[u8]) {
    let mut last = SCALING_LIST_START;
    for &weight in list {
        let delta = (i32::from(weight) - last + 128).rem_euclid(256) - 128;
        w.put_se(delta);
        last = i32::from(weight);
    }
}

/// `vui_parameters()` (§E.1.1): colour signalling when configured, timing
/// information and bitstream restrictions.
fn write_vui(w: &mut BitWriter, p: &StreamParams) {
    let (frame_rate, max_num_ref_frames) = (p.frame_rate, p.max_num_ref_frames);
    w.put_bit(false); // aspect_ratio_info_present_flag
    w.put_bit(false); // overscan_info_present_flag
    let colour = p.signal.colour;
    w.put_bit(colour.is_signalled()); // video_signal_type_present_flag
    if colour.is_signalled() {
        write_video_signal_type(w, colour);
    }
    w.put_bit(false); // chroma_loc_info_present_flag
    w.put_bit(true); // timing_info_present_flag
    // A frame lasts two ticks (§E.2.1: frame rate = time_scale / (2 * num_units_in_tick)).
    w.put_bits(frame_rate.den, 32); // num_units_in_tick
    w.put_bits(frame_rate.num * 2, 32); // time_scale
    // Variable-rate camera input, or a stream missing held frames, has no
    // fixed picture interval; the nominal rate then only defines the tick.
    w.put_bit(p.fixed_frame_rate); // fixed_frame_rate_flag
    w.put_bit(false); // nal_hrd_parameters_present_flag
    w.put_bit(false); // vcl_hrd_parameters_present_flag
    w.put_bit(false); // pic_struct_present_flag
    w.put_bit(true); // bitstream_restriction_flag
    w.put_bit(true); // motion_vectors_over_pic_boundaries_flag
    w.put_ue(0); // max_bytes_per_pic_denom: no limit
    w.put_ue(0); // max_bits_per_mb_denom: no limit
    w.put_ue(16); // log2_max_mv_length_horizontal
    w.put_ue(16); // log2_max_mv_length_vertical
    // max_num_reorder_frames: zero-latency output, or one picture coded
    // before the one shown before it.
    w.put_ue(u32::from(p.reordering));
    // max_dec_frame_buffering: a picture waiting for its output is one of
    // the reference pictures, and the one coded meanwhile is a
    // non-reference picture output at once (§C.4.5.2).
    w.put_ue(max_num_ref_frames);
}

/// `pic_parameter_set_rbsp()` (§7.3.2.2): the stream's entropy coder, the
/// 8x8 transform allowed, no PPS scaling matrices, deblocking control in
/// the slice header. Both chroma
/// components use `chroma_qp_offset` (§7.4.2.2).
pub fn picture_parameter_set(
    pic_parameter_set_id: u32,
    seq_parameter_set_id: u32,
    chroma_qp_offset: i8,
    entropy: Entropy,
) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.put_ue(pic_parameter_set_id); // pic_parameter_set_id
    w.put_ue(seq_parameter_set_id); // seq_parameter_set_id
    w.put_bit(entropy == Entropy::Cabac); // entropy_coding_mode_flag
    w.put_bit(false); // bottom_field_pic_order_in_frame_present_flag
    w.put_ue(0); // num_slice_groups_minus1
    w.put_ue(0); // num_ref_idx_l0_default_active_minus1
    w.put_ue(0); // num_ref_idx_l1_default_active_minus1
    w.put_bit(false); // weighted_pred_flag
    w.put_bits(0, 2); // weighted_bipred_idc
    w.put_se(PIC_INIT_QP - 26); // pic_init_qp_minus26
    w.put_se(0); // pic_init_qs_minus26
    w.put_se(i32::from(chroma_qp_offset)); // chroma_qp_index_offset
    w.put_bit(true); // deblocking_filter_control_present_flag
    w.put_bit(false); // constrained_intra_pred_flag
    w.put_bit(false); // redundant_pic_cnt_present_flag
    w.put_bit(true); // transform_8x8_mode_flag: inter macroblocks may use 8x8
    w.put_bit(false); // pic_scaling_matrix_present_flag
    w.put_se(i32::from(chroma_qp_offset)); // second_chroma_qp_index_offset
    w.trailing_bits();
    w.into_bytes()
}

/// The entropy coder of the slice data (`entropy_coding_mode_flag`,
/// §7.4.2.2); one per stream, as the encoder writes one PPS per chroma
/// offset and never switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entropy {
    /// Exp-Golomb and CAVLC codes (§9.1, §9.2).
    Cavlc,
    /// CABAC (§9.3).
    Cabac,
}

/// `slice_header()` (§7.3.3) of the single I slice of an IDR picture. For
/// CABAC it is followed by `cabac_alignment_one_bit`s (§7.3.4), leaving the
/// writer byte aligned; CAVLC slice data follows the header directly. A
/// [`Marking::LongTerm`] IDR picture becomes the long-term reference.
pub fn idr_slice_header(
    parameter_set_id: u32,
    idr_pic_id: u32,
    refs: &PictureReferences,
    slice_qp: u8,
    deblock: DeblockControl,
    entropy: Entropy,
) -> BitWriter {
    let mut w = BitWriter::new();
    w.put_ue(0); // first_mb_in_slice
    w.put_ue(SLICE_TYPE_I_ALL);
    w.put_ue(parameter_set_id); // pic_parameter_set_id
    w.put_bits(0, FRAME_NUM_BITS); // frame_num: 0 for IDR pictures
    w.put_ue(idr_pic_id);
    write_order_count(&mut w, refs);
    // dec_ref_pic_marking() for IDR (§7.3.3.3).
    w.put_bit(false); // no_output_of_prior_pics_flag
    w.put_bit(matches!(refs.marking, Marking::LongTerm { .. })); // long_term_reference_flag
    w.put_se(i32::from(slice_qp) - PIC_INIT_QP); // slice_qp_delta
    write_deblocking_control(&mut w, deblock);
    if entropy == Entropy::Cabac {
        align_for_cabac(&mut w);
    }
    w
}

/// `pic_order_cnt_lsb` (§7.3.3), in streams whose pictures may be reordered.
fn write_order_count(w: &mut BitWriter, refs: &PictureReferences) {
    if let Some(order_count) = refs.order_count {
        w.put_bits(order_count % (1 << POC_LSB_BITS), POC_LSB_BITS);
    }
}

/// `ref_pic_list_modification()` of one list (§7.3.3.1): its flag, and the
/// `commands` if any.
fn write_list_modification(
    w: &mut BitWriter,
    commands: impl IntoIterator<Item = ListModification>,
) {
    let mut commands = commands.into_iter().peekable();
    let modified = commands.peek().is_some();
    w.put_bit(modified); // ref_pic_list_modification_flag_lX
    for modification in commands {
        match modification {
            ListModification::Subtract(abs_diff_pic_num_minus1) => {
                w.put_ue(MODIFICATION_SUBTRACT);
                w.put_ue(abs_diff_pic_num_minus1);
            }
            ListModification::LongTerm(long_term_pic_num) => {
                w.put_ue(MODIFICATION_LONG_TERM);
                w.put_ue(long_term_pic_num);
            }
        }
    }
    if modified {
        w.put_ue(MODIFICATION_END);
    }
}

/// `slice_header()` of the single P or B slice (`kind`) of a picture with one
/// active reference per list (the PPS default), moved to index 0 by a list modification if
/// needed (see `references.rs`); sliding-window marking for reference
/// pictures unless they become long-term; the deblocking control, and with
/// CABAC (`cabac_init_idc` given) the init index and the alignment bits.
pub fn inter_slice_header(
    parameter_set_id: u32,
    kind: SliceKind,
    refs: &PictureReferences,
    slice_qp: u8,
    cabac_init_idc: Option<u8>,
    deblock: DeblockControl,
) -> BitWriter {
    debug_assert!(refs.frame_num < MAX_FRAME_NUM);
    let mut w = BitWriter::new();
    w.put_ue(0); // first_mb_in_slice
    let bidirectional = kind == SliceKind::B;
    w.put_ue(if bidirectional {
        SLICE_TYPE_B_ALL
    } else {
        SLICE_TYPE_P_ALL
    });
    w.put_ue(parameter_set_id); // pic_parameter_set_id
    w.put_bits(refs.frame_num, FRAME_NUM_BITS);
    write_order_count(&mut w, refs);
    if bidirectional {
        w.put_bit(true); // direct_spatial_mv_pred_flag (`direct.rs`)
    }
    // num_ref_idx_active_override_flag: the PPS default is one reference.
    w.put_bit(refs.active_references > 1);
    if refs.active_references > 1 {
        w.put_ue(u32::from(refs.active_references) - 1); // num_ref_idx_l0_active_minus1
    }
    let first = refs.list_modification;
    write_list_modification(
        &mut w,
        first
            .into_iter()
            .chain(refs.second_modification.filter(|_| first.is_some())),
    );
    if bidirectional {
        write_list_modification(&mut w, refs.list1_modification);
    }
    // dec_ref_pic_marking() (§7.3.3.3) is present only for reference pictures.
    if refs.is_reference() {
        write_adaptive_marking(&mut w, &refs.marking);
    }
    if let Some(init_idc) = cabac_init_idc {
        w.put_ue(u32::from(init_idc));
    }
    w.put_se(i32::from(slice_qp) - PIC_INIT_QP); // slice_qp_delta
    write_deblocking_control(&mut w, deblock);
    if cabac_init_idc.is_some() {
        align_for_cabac(&mut w);
    }
    w
}

/// `dec_ref_pic_marking()` of a non-IDR reference picture (§7.3.3.3): the
/// sliding window, or memory management operations releasing pictures
/// (§8.2.5.4.1, §8.2.5.4.2) and making this one long-term (§8.2.5.4.6).
fn write_adaptive_marking(w: &mut BitWriter, marking: &Marking) {
    let (release, long_term_idx) = match marking {
        Marking::ShortTerm => {
            w.put_bit(false); // adaptive_ref_pic_marking_mode_flag
            return;
        }
        Marking::Release(release) => (release, None),
        Marking::LongTerm { release, idx } => (release, Some(*idx)),
    };
    w.put_bit(true); // adaptive_ref_pic_marking_mode_flag
    for &difference_of_pic_nums_minus1 in &release.short_term {
        w.put_ue(MMCO_RELEASE_SHORT_TERM);
        w.put_ue(difference_of_pic_nums_minus1);
    }
    for &long_term_pic_num in &release.long_term {
        w.put_ue(MMCO_RELEASE_LONG_TERM);
        w.put_ue(long_term_pic_num);
    }
    if let Some(idx) = long_term_idx {
        w.put_ue(MMCO_MAX_LONG_TERM_FRAME_IDX);
        w.put_ue(LONG_TERM_FRAME_INDICES); // max_long_term_frame_idx_plus1
        w.put_ue(MMCO_CURRENT_TO_LONG_TERM);
        w.put_ue(idx); // long_term_frame_idx
    }
    w.put_ue(MMCO_END);
}

/// Deblocking control of the slice header (present because the PPS sets
/// `deblocking_filter_control_present_flag`).
fn write_deblocking_control(w: &mut BitWriter, deblock: DeblockControl) {
    w.put_ue(u32::from(deblock.disable_idc));
    if deblock.offsets_coded() {
        w.put_se(i32::from(deblock.alpha_offset_div2));
        w.put_se(i32::from(deblock.beta_offset_div2));
    }
}

fn align_for_cabac(w: &mut BitWriter) {
    while !w.is_byte_aligned() {
        w.put_bit(true); // cabac_alignment_one_bit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FPS30: FrameRate = FrameRate { num: 30, den: 1 };

    #[test]
    fn level6_vectors_and_their_differences_fit_i16() {
        let range = MvRange::of_level(60);
        let (low, high) = (i32::from(i16::MIN) / 2, i32::from(i16::MAX) / 2);
        assert!(range.contains(low, high) && !range.contains(low - 1, 0));
        assert!(!range.contains(0, high + 1));
        assert!(high - low <= i32::from(i16::MAX));
    }

    #[test]
    fn levels_for_common_sizes() {
        assert_eq!(StreamParams::new(640, 360, FPS30).level_idc(), 30);
        assert_eq!(StreamParams::new(1280, 720, FPS30).level_idc(), 31);
        assert_eq!(StreamParams::new(1920, 1080, FPS30).level_idc(), 40);
    }

    #[test]
    fn the_level_holds_the_reference_frames() {
        // (size, frame rate, references, level by size alone, level): the
        // largest pictures of a level leave room for two frames at 1.1 and
        // four at 3.2 to 4.2 (`MaxDpbMbs` over `MaxFS`).
        let fps = |num| FrameRate { num, den: 1 };
        for ((width, height), rate, references, size_level, level) in [
            ((352, 288), 7, 2, 11, 11),
            ((352, 288), 7, 4, 11, 12),
            ((1920, 1080), 30, 4, 40, 40),
            ((1920, 1088), 60, 4, 42, 42),
            ((2048, 1088), 30, 5, 42, 50),
            ((3840, 2160), 30, 4, 51, 51),
            ((4096, 2304), 30, 5, 52, 52),
        ] {
            let size = StreamParams::new(width, height, fps(rate));
            assert_eq!(size.level_idc(), size_level, "{width}x{height}");
            let stream = size.with_structure(3, references);
            assert_eq!(stream.level_idc(), level, "{width}x{height} x{references}");
            assert_eq!(stream.mv_range(), size.mv_range());
        }
    }

    #[test]
    fn the_delivery_rate_raises_the_level_not_the_vectors() {
        let size = StreamParams::new(320, 180, FPS30);
        let rate = |peak_bps, buffer_bits| {
            Some(StreamRate {
                peak_bps,
                buffer_bits,
            })
        };
        assert_eq!(size.with_rate(rate(600_000, 300_000)).level_idc(), 13);
        // 1.3 allows 960 kbit/s at High (768 x 1250 bits); 2 allows 2.5 Mbit/s.
        assert_eq!(size.with_rate(rate(2_000_000, 1_000_000)).level_idc(), 20);
        let fast = StreamParams::new(1920, 1080, FPS30).with_rate(rate(40_000_000, 20_000_000));
        assert_eq!(fast.level_idc(), 41);
        assert_eq!(
            fast.mv_range(),
            StreamParams::new(1920, 1080, FPS30).mv_range()
        );
    }

    #[test]
    fn vectors_stay_within_the_level_range() {
        // Table A-1 MaxVmvR from level 3.1: [-512, +511.75] samples.
        let range = StreamParams::new(1280, 720, FPS30).mv_range();
        assert!(range.contains(-2048, 2047));
        assert!(!range.contains(0, 2048) && !range.contains(0, -2049));
        assert!(range.contains(8191, 0) && !range.contains(8192, 0));
        // Level 3.0 (640x360): [-256, +255.75].
        let range = StreamParams::new(640, 360, FPS30).mv_range();
        assert!(range.contains(0, 1023) && !range.contains(0, 1024));
    }

    #[test]
    fn cropping_only_when_needed() {
        let exact = StreamParams::new(1280, 720, FPS30);
        let cropped = StreamParams::new(1920, 1080, FPS30);
        assert_eq!((cropped.mb_cols, cropped.mb_rows), (120, 68));
        assert_ne!(
            sequence_parameter_set(&exact),
            sequence_parameter_set(&cropped)
        );
    }
}
