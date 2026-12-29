//! H.266 §7.3.2 parameter sets and §7.3.7/8 picture/slice headers.
//!
//! The field order was checked against `VVenC`'s `VLCWriter` (BSD-3-Clause-Clear;
//! see `THIRD_PARTY.md`). Optional coding tools are disabled explicitly.
use crate::chroma_qp::ChromaQpTable;
pub(crate) use crate::coding_tree::{MttFields, Partitioning};
use nc_common::{
    BitWriter,
    decode::{BitReader, DecodeError, Result},
    nal,
};
use nc_encoder::{FrameRate, TimingSignal, luma_level};

/// §7.4.3.4: `CtbLog2SizeY` is `sps_log2_ctu_size_minus5` + 5; a larger
/// CTU also signals `sps_max_luma_transform_size_64_flag` (§7.3.2.4).
pub(crate) const MIN_CTU_LOG2: u8 = 5;
/// log2 of `MinQtSizeY` (8x8): with multi-type trees off, the smallest
/// node, which carries no `split_cu_flag` (§7.3.11.4).
pub(crate) const MIN_QT_LOG2: u8 = 3;
/// log2 of the CTU sizes we code: 32x32 and 64x64.
pub(crate) const CTU_LOG2_RANGE: std::ops::RangeInclusive<u8> = MIN_CTU_LOG2..=6;
/// §7.4.3.4: `pps_pic_width/height_in_luma_samples` are multiples of
/// Max(8, `MinCbSizeY`); our `MinCbSizeY` is 4.
pub(crate) const CODED_SIZE_MULTIPLE: usize = 8;
pub(crate) const MAX_QP: u32 = 63;
/// Bounded native subset geometry, within the signalled level.
pub(crate) const MAX_DIMENSION: usize = 4096;
pub(crate) const SPS_NUT: u8 = 15;
pub(crate) const PPS_NUT: u8 = 16;
/// Prefix adaptation parameter set (ALF filters, `alf_aps.rs`).
pub(crate) const PREFIX_APS_NUT: u8 = 17;
/// Prefix SEI (H.266 Table 5).
pub(crate) const PREFIX_SEI_NUT: u8 = 23;
pub(crate) const IDR_N_LP: u8 = 8;
pub(crate) const TRAIL_NUT: u8 = 0;
/// Gradual decoding refresh picture (H.266 Table 5): an inter picture that
/// starts an intra-refresh sweep.
pub(crate) const GDR_NUT: u8 = 10;

/// How a picture is coded, as its NAL unit type and picture header say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PictureKind {
    /// An IDR picture (`IDR_N_LP`), all intra.
    Idr,
    /// A trailing inter picture (`TRAIL_NUT`).
    Trailing,
    /// A GDR inter picture starting an intra-refresh sweep (`GDR_NUT`):
    /// decoding from it, pictures are exact from POC `recovery_poc_cnt`
    /// later on (`ph_recovery_poc_cnt`, §7.4.3.8).
    Gdr {
        /// `ph_recovery_poc_cnt`.
        recovery_poc_cnt: u32,
    },
}

impl PictureKind {
    /// Whether the picture has inter slices.
    pub(crate) fn inter(self) -> bool {
        self != Self::Idr
    }

    /// The NAL unit type of its slices.
    pub(crate) fn nal_type(self) -> u8 {
        match self {
            Self::Idr => IDR_N_LP,
            Self::Trailing => TRAIL_NUT,
            Self::Gdr { .. } => GDR_NUT,
        }
    }
}
const MAIN_10_PROFILE: u32 = 1;
/// Bits of the SPS before `general_level_idc` (IDs, sublayers, chroma
/// format, CTU size, the PTL flag, profile and tier).
pub(crate) const SPS_BITS_BEFORE_LEVEL: usize = 24;
/// Bits of `ph_pic_order_cnt_lsb` (`sps_log2_max_pic_order_cnt_lsb_minus4`
/// plus 4): references within 126 pictures (`references.rs`).
pub(crate) const POC_BITS: u32 = 8;
/// With a long-held second reference (`nc_encoder::holds_second_reference`):
/// 16, the most §7.4.3.4 allows, for short-term references up to
/// `nc_encoder::MAX_REFERENCE_AGE` back, at one more byte a picture. The
/// long-term reference (`ltr.interval`) needs no more: it is a long-term
/// entry (`references.rs`).
pub(crate) const LONG_POC_BITS: u32 = 16;

/// Stream timing in the SPS without HRD buffer models
/// (`general_timing_hrd_parameters()` and `ols_timing_hrd_parameters()`,
/// H.266 §7.3.5.1-2): the clock tick and whether pictures are one tick
/// apart. Informative: it never changes decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Timing {
    /// `num_units_in_tick`: one tick per nominal picture.
    pub num_units_in_tick: u32,
    /// `time_scale`: ticks per `num_units_in_tick` seconds.
    pub time_scale: u32,
    /// `fixed_pic_rate_general_flag`: pictures are exactly one tick apart.
    /// Off for variable-rate captures (timestamps, skipped frames).
    pub fixed_rate: bool,
}

impl Timing {
    /// The timing the engine's (resolved) signalling asks for.
    pub(crate) fn from_signal(signal: TimingSignal, rate: FrameRate) -> Self {
        Self {
            num_units_in_tick: rate.den,
            time_scale: rate.num,
            fixed_rate: signal == TimingSignal::Constant,
        }
    }
}

/// The picture geometry a stream codes: the visible size, the coded size
/// (whole minimum coding units; CTUs crossing the right or bottom edge are
/// split implicitly, §7.3.11.4), the CTU size and the inter slices'
/// coding-tree constraints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Geometry {
    pub width: usize,
    pub height: usize,
    pub coded_width: usize,
    pub coded_height: usize,
    pub ctu_log2: u8,
    pub partitioning: Partitioning,
}

impl Geometry {
    /// The geometry the encoder codes for a `width` x `height` input.
    pub(crate) fn new(width: usize, height: usize, ctu_log2: u8) -> Self {
        debug_assert!(CTU_LOG2_RANGE.contains(&ctu_log2));
        Self {
            width,
            height,
            coded_width: width.next_multiple_of(CODED_SIZE_MULTIPLE),
            coded_height: height.next_multiple_of(CODED_SIZE_MULTIPLE),
            ctu_log2,
            partitioning: Partitioning::QUADTREE,
        }
    }

    /// This geometry with inter slices partitioned by `partitioning`.
    pub(crate) fn with_partitioning(self, partitioning: Partitioning) -> Self {
        Self {
            partitioning,
            ..self
        }
    }

    pub(crate) fn ctu_size(&self) -> usize {
        1 << self.ctu_log2
    }
}

pub(crate) fn nal(kind: u8, rbsp: &[u8], out: &mut Vec<u8>) {
    temporal_nal(kind, 0, rbsp, out);
}

/// H.266 §7.3.1.2: all NAL units of a picture carry its temporal id.
pub(crate) fn temporal_nal(kind: u8, layer: u8, rbsp: &[u8], out: &mut Vec<u8>) {
    nal::write_nal_unit(&[0, (kind << 3) | (layer + 1)], rbsp, out);
}

/// Pictures the temporal structure keeps for reference in a stream with a
/// frame of delay: a picture between two others reads both.
const REORDERED_SLOTS: usize = 2;

/// The optional coding tools a stream's SPS enables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "the SPS's flags")]
pub(crate) struct Tools {
    /// `sps_alf_enabled_flag` (luma: fixed sets or APS filters, `alf.rs`).
    pub alf: bool,
    /// `sps_isp_enabled_flag` (intra sub-partitions: `isp.rs`).
    pub isp: bool,
    /// `sps_dep_quant_enabled_flag`; every slice then uses dependent
    /// quantisation (`dep_quant.rs`) instead of sign data hiding.
    pub dep_quant: bool,
    /// `sps_affine_enabled_flag` and its model (`affine.rs`).
    pub affine: AffineTool,
    /// `sps_temporal_mvp_enabled_flag` (collocated candidates: `temporal.rs`;
    /// no sub-block temporal candidates).
    pub temporal_mvp: bool,
    /// `MaxNumMergeCand` (`motion::MergeList`), 1 to 6.
    pub merge_candidates: usize,
    /// `sps_mts_enabled_flag` and which prediction types signal `mts_idx`
    /// (`mts.rs`); `None`: every transform is a DCT-II.
    pub mts: Option<crate::mts::Mts>,
    /// `sps_mip_enabled_flag` (`mip.rs`). Our own decoder's fast path does
    /// not take it: such streams decode through the general path.
    pub mip: bool,
    /// `sps_cclm_enabled_flag` (`cclm.rs`). Our own decoder's fast path
    /// does not take it: such streams decode through the general path.
    pub cclm: bool,
    /// `sps_lfnst_enabled_flag` (`lfnst.rs`). Our own decoder's fast path
    /// does not take it: such streams decode through the general path.
    pub lfnst: bool,
    /// `sps_max_luma_transform_size_64_flag` (64x64 CTUs only): a 64x64 CU
    /// codes one 64-point transform unit (`transform_tree`).
    pub large_transforms: bool,
    /// The DPB also holds the engine's long-term slot (the second or the
    /// long-term reference, `references.rs`):
    /// `sps_max_dec_pic_buffering_minus1` one more.
    pub long_term_slot: bool,
    /// It also holds the last anchor, for small ones (`ltr.anchor_levels`): one more.
    pub keeps_anchor: bool,
    /// Bits of the POC LSBs: [`POC_BITS`] or [`LONG_POC_BITS`].
    pub poc_bits: u32,
    /// `sps_long_term_ref_pics_flag`: the long-term reference
    /// (`ltr.interval`) is a long-term entry of the lists (`references.rs`).
    pub long_term_refs: bool,
    /// Pictures may be coded one place before they are shown
    /// (`nc_encoder::delays_output`): `sps_max_num_reorder_pics` 1, and
    /// the DPB holds both of the engine's structure slots
    /// ([`REORDERED_SLOTS`]).
    pub output_delay: bool,
    /// `sps_gdr_enabled_flag`: intra-refresh sweeps start with GDR pictures
    /// ([`PictureKind::Gdr`]).
    pub gdr: bool,
}

impl Tools {
    /// These tools, the DPB also holding the long-term slot's picture when
    /// `listed`, with POC LSBs reaching it when it is `held` long as a
    /// short-term entry (`refs.second_hold`).
    pub(crate) fn with_long_term_slot(self, listed: bool, held: bool) -> Self {
        Self {
            long_term_slot: listed,
            poc_bits: if held { LONG_POC_BITS } else { POC_BITS },
            ..self
        }
    }

    /// log2 of `MaxTbSizeY` (§7.4.3.4).
    pub(crate) fn max_tb_log2(&self) -> u8 {
        crate::transform_tree::MAX_TB_LOG2 + u8::from(self.large_transforms)
    }
}

/// `sps_chroma_vertical_collocated_flag`: 4:2:0 chroma samples sit on
/// luma rows (CCLM's luma downsampling follows, `cclm.rs`).
pub(crate) const CHROMA_VERTICAL_COLLOCATED: bool = true;

/// Two merge candidates, as HEVC's backend: the second costs one context bin.
pub(crate) const DEFAULT_MERGE_CANDIDATES: usize = 2;

impl Default for Tools {
    fn default() -> Self {
        Self {
            alf: false,
            isp: false,
            dep_quant: false,
            affine: AffineTool::Off,
            temporal_mvp: false,
            merge_candidates: DEFAULT_MERGE_CANDIDATES,
            mts: None,
            mip: false,
            cclm: false,
            lfnst: false,
            large_transforms: false,
            long_term_slot: false,
            keeps_anchor: false,
            poc_bits: POC_BITS,
            long_term_refs: false,
            output_delay: false,
            gdr: false,
        }
    }
}

/// The affine motion an SPS enables (§7.4.3.4 `sps_affine_enabled_flag`,
/// `sps_6param_affine_enabled_flag`); sub-block merge lists of
/// `affine_candidates::MAX_SUBBLOCK_MERGE`, no affine AMVR, no PROF.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum AffineTool {
    #[default]
    Off,
    /// 4-parameter models only.
    FourParameter,
    /// 4- and 6-parameter models.
    SixParameter,
}

impl AffineTool {
    pub(crate) fn enabled(self) -> bool {
        self != Self::Off
    }

    /// `sps_6param_affine_enabled_flag`.
    pub(crate) fn six(self) -> bool {
        self == Self::SixParameter
    }
}

/// The SPS up to the VUI flag, around the chroma QP table: [`sps_head`],
/// the table, [`sps_tools`], then [`sps_timing`].
pub(crate) fn sps_prefix(
    geometry: &Geometry,
    chroma_qp: &ChromaQpTable,
    tools: Tools,
    timing: Option<Timing>,
    level_idc: u32,
) -> BitWriter {
    let mut w = sps_head(geometry, tools, level_idc);
    chroma_qp.write(&mut w);
    sps_tools(&mut w, tools);
    sps_timing(&mut w, timing, 1);
    w
}

/// The SPS up to `sps_same_qp_table_for_chroma_flag` (§7.3.2.4), with the
/// transform flags of `tools` (the largest transform, MTS) and
/// `general_level_idc` ([`level_idc`]).
pub(crate) fn sps_head(geometry: &Geometry, tools: Tools, level_idc: u32) -> BitWriter {
    sps_layered_head(geometry, tools, level_idc, 1)
}

/// The `general_level_idc` of a `geometry` stream at `frame_rate`
/// delivered at `rate`: the lowest level that fits (shared with HEVC,
/// `nc_encoder::luma_level`).
pub(crate) fn level_idc(
    geometry: &Geometry,
    frame_rate: FrameRate,
    rate: Option<nc_encoder::StreamRate>,
) -> u32 {
    luma_level(
        geometry.coded_width,
        geometry.coded_height,
        frame_rate,
        rate,
    )
    .vvc_idc()
}

fn sps_layered_head(geometry: &Geometry, tools: Tools, level_idc: u32, layers: u8) -> BitWriter {
    let &Geometry {
        width,
        height,
        coded_width: coded_w,
        coded_height: coded_h,
        ctu_log2,
        partitioning,
    } = geometry;
    let mut w = BitWriter::new();
    w.put_bits(0, 4); // sps_seq_parameter_set_id
    w.put_bits(0, 4); // sps_video_parameter_set_id: no VPS
    w.put_bits(u32::from(layers - 1), 3); // max sublayers minus one
    w.put_bits(1, 2); // 4:2:0
    w.put_bits(u32::from(ctu_log2 - MIN_CTU_LOG2), 2); // sps_log2_ctu_size_minus5
    w.put_bit(true); // PTL/DPB/HRD present
    w.put_bits(MAIN_10_PROFILE, 7);
    w.put_bit(false); // main tier
    w.put_bits(level_idc, 8); // general_level_idc
    w.put_bit(true); // frame only
    w.put_bit(false); // multilayer
    w.put_bit(false); // general constraints absent
    w.byte_align_zero();
    for _ in 1..layers {
        w.put_bit(false); // sublayer level inherited from highest layer
    }
    w.byte_align_zero();
    w.put_bits(0, 8); // subprofiles
    w.put_bit(tools.gdr); // sps_gdr_enabled_flag
    w.put_bit(false); // reference picture resampling
    w.put_ue(coded_w as u32);
    w.put_ue(coded_h as u32);
    let cropped = (coded_w, coded_h) != (width, height);
    w.put_bit(cropped);
    if cropped {
        w.put_ue(0);
        w.put_ue(((coded_w - width) / 2) as u32);
        w.put_ue(0);
        w.put_ue(((coded_h - height) / 2) as u32);
    }
    w.put_bit(false); // subpicture info
    w.put_ue(0); // bitdepth minus eight
    w.put_bit(false); // entropy sync
    w.put_bit(false); // entry points
    w.put_bits(tools.poc_bits - 4, 4); // sps_log2_max_pic_order_cnt_lsb_minus4
    w.put_bit(false); // POC MSB
    w.put_bits(0, 4); // extra PH/SH bytes
    if layers > 1 {
        w.put_bit(false); // sublayer DPB parameters inherited
    }
    // References plus the current picture (sps_max_dec_pic_buffering_minus1).
    let mut slots = nc_encoder::reference_slots(layers);
    if tools.output_delay {
        slots = slots.max(REORDERED_SLOTS);
    }
    w.put_ue((slots + usize::from(tools.long_term_slot) + usize::from(tools.keeps_anchor)) as u32);
    w.put_ue(u32::from(tools.output_delay)); // sps_max_num_reorder_pics
    w.put_ue(0); // max_latency_increase_plus1
    write_partitioning(&mut w, partitioning);
    write_transform_sizes(&mut w, ctu_log2, tools.large_transforms);
    write_mts(&mut w, tools.mts);
    write_after_mts(&mut w, tools.lfnst);
    w
}

/// [`sps_head`] after the inter partitioning fields, before MTS.
fn write_transform_sizes(w: &mut BitWriter, ctu_log2: u8, large_transforms: bool) {
    debug_assert!(!large_transforms || ctu_log2 > MIN_CTU_LOG2);
    if ctu_log2 > MIN_CTU_LOG2 {
        // sps_max_luma_transform_size_64_flag (MaxTbLog2SizeY is 5 plus
        // it): without it 64x64 CUs split into 32x32 transform units
        // (`transform_tree`).
        w.put_bit(large_transforms);
    }
    w.put_bit(false); // transform skip
}

/// `sps_max_luma_transform_size_64_flag` of an SPS whose fields before it
/// are those of `geometry` (absent, so 0, with 32x32 CTUs).
pub(crate) fn read_large_transforms(bytes: &[u8], geometry: &Geometry) -> Result<bool> {
    // The flag and the transform skip flag end the fields before MTS.
    const FLAG_FROM_MTS: usize = 2;
    if geometry.ctu_log2 == MIN_CTU_LOG2 {
        return Ok(false);
    }
    let mut r = BitReader::new(bytes);
    r.skip_bits(sps_bits_before_mts(geometry) - FLAG_FROM_MTS)?;
    r.read_bit()
}

/// `sps_mts_enabled_flag` and, when set, the explicit intra and inter flags.
fn write_mts(w: &mut BitWriter, mts: Option<crate::mts::Mts>) {
    w.put_bit(mts.is_some());
    if let Some(mts) = mts {
        w.put_bit(mts.intra); // sps_explicit_mts_intra_enabled_flag
        w.put_bit(mts.inter); // sps_explicit_mts_inter_enabled_flag
    }
}

/// The MTS flags [`write_mts`] wrote at `r`.
pub(crate) fn read_mts(r: &mut BitReader<'_>) -> Result<Option<crate::mts::Mts>> {
    if !r.read_bit()? {
        return Ok(None);
    }
    Ok(Some(crate::mts::Mts {
        intra: r.read_bit()?,
        inter: r.read_bit()?,
    }))
}

/// [`sps_head`] after the MTS flags.
fn write_after_mts(w: &mut BitWriter, lfnst: bool) {
    w.put_bit(lfnst); // sps_lfnst_enabled_flag
    w.put_bit(false); // joint CbCr
    w.put_bit(true); // same chroma QP table
}

/// The partition constraint fields of the SPS (§7.3.2.4), from
/// `sps_log2_min_luma_coding_block_size_minus2` to the inter slices'
/// multi-type tree: no overrides, `MinQtSizeY` 8 in both slice types, a
/// single tree in intra slices.
fn write_partitioning(w: &mut BitWriter, partitioning: Partitioning) {
    let min_cb_log2 = partitioning.min_cb_log2;
    w.put_ue(u32::from(min_cb_log2 - 2)); // sps_log2_min_luma_coding_block_size_minus2
    w.put_bit(false); // sps_partition_constraints_override_enabled_flag
    w.put_ue(u32::from(MIN_QT_LOG2 - min_cb_log2)); // intra min QT 8x8
    write_mtt(w, partitioning.intra);
    w.put_bit(false); // sps_qtbtt_dual_tree_intra_flag
    w.put_ue(u32::from(MIN_QT_LOG2 - min_cb_log2)); // inter min QT 8x8
    write_mtt(w, partitioning.inter);
}

/// A slice type's `sps_max_mtt_hierarchy_depth_*`, then (when nonzero) the
/// largest binary and ternary split sizes over `MinQtSizeY`.
fn write_mtt(w: &mut BitWriter, fields: MttFields) {
    w.put_ue(u32::from(fields.depth));
    if fields.depth > 0 {
        w.put_ue(u32::from(fields.bt_diff));
        w.put_ue(u32::from(fields.tt_diff));
    }
}

/// The partition constraints [`write_partitioning`] wrote at `r`; only our
/// configurations ([`Partitioning::of_modes`] in CTUs of `ctu_log2`) are
/// accepted.
pub(crate) fn read_partitioning(r: &mut BitReader<'_>, ctu_log2: u8) -> Result<Partitioning> {
    let mut fields = BitWriter::new();
    let min_cb = r.read_ue()?;
    fields.put_ue(min_cb);
    fields.put_bit(r.read_bit()?);
    fields.put_ue(r.read_ue()?);
    let mtt = |r: &mut BitReader<'_>, fields: &mut BitWriter| -> Result<()> {
        let depth = r.read_ue()?;
        fields.put_ue(depth);
        if depth > 0 {
            fields.put_ue(r.read_ue()?);
            fields.put_ue(r.read_ue()?);
        }
        Ok(())
    };
    mtt(r, &mut fields)?;
    fields.put_bit(r.read_bit()?);
    fields.put_ue(r.read_ue()?);
    mtt(r, &mut fields)?;
    let read = aligned(fields);
    (0..=crate::coding_tree::MAX_MODE)
        .flat_map(|inter| {
            (0..=crate::coding_tree::MAX_MODE)
                .map(move |intra| Partitioning::of_modes(inter, intra, ctu_log2))
        })
        .find(|&candidate| {
            let mut written = BitWriter::new();
            write_partitioning(&mut written, candidate);
            aligned(written) == read
        })
        .ok_or(DecodeError::Unsupported("VVC SPS partition constraints"))
}

/// `fields`' bit count and bytes, zero padded.
fn aligned(mut fields: BitWriter) -> (usize, Vec<u8>) {
    let bits = fields.bit_len();
    fields.byte_align_zero();
    (bits, fields.into_bytes())
}

/// Bits of [`sps_head`] of `geometry` before its partition constraints
/// (`sps_log2_min_luma_coding_block_size_minus2`).
pub(crate) fn sps_bits_before_partitioning(geometry: &Geometry) -> usize {
    sps_bits_before_mts(geometry) - partitioning_bits(geometry)
}

/// Bits of [`sps_head`] of `geometry` before `sps_mts_enabled_flag`.
pub(crate) fn sps_bits_before_mts(geometry: &Geometry) -> usize {
    // Everything after the MTS flags is the same for every geometry.
    let mut after = BitWriter::new();
    write_mts(&mut after, None);
    write_after_mts(&mut after, false);
    sps_head(geometry, Tools::default(), 0).bit_len() - after.bit_len()
}

/// Bits of the partition constraints and the transform sizes after them.
fn partitioning_bits(geometry: &Geometry) -> usize {
    let mut fields = BitWriter::new();
    write_partitioning(&mut fields, geometry.partitioning);
    write_transform_sizes(&mut fields, geometry.ctu_log2, false);
    fields.bit_len()
}

/// The SPS's fixed tool flags after the chroma QP table, up to
/// `sps_timing_hrd_params_present_flag`.
pub(crate) fn sps_tools(w: &mut BitWriter, tools: Tools) {
    w.put_bit(true); // SAO
    w.put_bit(tools.alf); // sps_alf_enabled_flag
    if tools.alf {
        w.put_bit(false); // sps_ccalf_enabled_flag
    }
    w.put_bit(false); // LMCS
    w.put_bit(false); // weighted prediction
    w.put_bit(false); // weighted biprediction
    w.put_bit(tools.long_term_refs); // sps_long_term_ref_pics_flag
    w.put_bit(false); // IDR RPL
    w.put_bit(true); // RPL1 copies RPL0
    w.put_ue(0); // no SPS RPLs
    w.put_bit(false); // wraparound
    w.put_bit(tools.temporal_mvp); // sps_temporal_mvp_enabled_flag
    if tools.temporal_mvp {
        w.put_bit(false); // sps_sbtmvp_enabled_flag
    }
    w.put_bit(true); // AMVR (sps_amvr_enabled_flag)
    w.put_bit(false); // BDOF
    w.put_bit(false); // SMVD
    w.put_bit(false); // DMVR
    w.put_bit(false); // MMVD
    // sps_six_minus_max_num_merge_cand
    w.put_ue((crate::motion::MAX_MERGE_CANDIDATES - tools.merge_candidates) as u32);
    w.put_bit(false); // SBT
    w.put_bit(tools.affine.enabled()); // sps_affine_enabled_flag
    if tools.affine.enabled() {
        // sps_five_minus_max_num_subblock_merge_cand
        w.put_ue((5 - crate::affine_candidates::MAX_SUBBLOCK_MERGE) as u32);
        w.put_bit(tools.affine.six()); // sps_6param_affine_enabled_flag
        w.put_bit(false); // sps_affine_amvr_enabled_flag (AMVR is on)
        w.put_bit(false); // sps_affine_prof_enabled_flag
    }
    w.put_bit(false); // BCW
    w.put_bit(false); // CIIP
    if tools.merge_candidates >= 2 {
        w.put_bit(false); // sps_gpm_enabled_flag (present from two merge candidates)
    }
    w.put_ue(0); // parallel merge level minus two
    w.put_bit(tools.isp); // sps_isp_enabled_flag
    w.put_bit(false); // MRL
    w.put_bit(tools.mip); // sps_mip_enabled_flag
    w.put_bit(tools.cclm); // sps_cclm_enabled_flag
    w.put_bit(false); // horizontal chroma collocation
    w.put_bit(CHROMA_VERTICAL_COLLOCATED); // sps_chroma_vertical_collocated_flag
    w.put_bit(false); // palette
    w.put_bit(false); // IBC
    w.put_bit(false); // LADF
    w.put_bit(false); // scaling lists
    w.put_bit(tools.dep_quant); // sps_dep_quant_enabled_flag
    w.put_bit(true); // sign hiding (sps_sign_data_hiding_enabled_flag)
    w.put_bit(false); // virtual boundaries
}

/// The SPS from `sps_timing_hrd_params_present_flag` (present: the PTL/DPB/HRD
/// flag is set) up to the VUI flag, for `layers` temporal sublayers.
fn sps_timing(w: &mut BitWriter, timing: Option<Timing>, layers: u8) {
    w.put_bit(timing.is_some()); // sps_timing_hrd_params_present_flag
    if let Some(timing) = timing {
        // general_timing_hrd_parameters() (§7.3.5.1), no NAL or VCL HRD.
        w.put_bits(timing.num_units_in_tick, 32);
        w.put_bits(timing.time_scale, 32);
        w.put_bit(false); // general_nal_hrd_params_present_flag
        w.put_bit(false); // general_vcl_hrd_params_present_flag
        if layers > 1 {
            // One set for the highest sublayer, inferred for the lower ones.
            w.put_bit(false); // sps_sublayer_cpb_params_present_flag
        }
        // ols_timing_hrd_parameters() (§7.3.5.2) for that sublayer.
        w.put_bit(timing.fixed_rate); // fixed_pic_rate_general_flag
        if timing.fixed_rate {
            // fixed_pic_rate_within_cvs_flag is inferred 1: one tick per picture.
            w.put_ue(0); // elemental_duration_in_tc_minus1
        } else {
            w.put_bit(false); // fixed_pic_rate_within_cvs_flag
        }
    }
    w.put_bit(false); // field sequence
}

/// The timing [`sps_timing`] wrote for one sublayer at `r`, which it leaves at
/// the VUI flag. Like [`read_sps_tools`] it reads, not checks: the decoder
/// compares the whole SPS with the one it would write.
pub(crate) fn read_sps_timing(r: &mut BitReader<'_>) -> Result<Option<Timing>> {
    let timing = if r.read_bit()? {
        let num_units_in_tick = r.read_bits(32)?;
        let time_scale = r.read_bits(32)?;
        r.skip_bits(2)?; // NAL and VCL HRD flags
        let fixed_rate = r.read_bit()?;
        if fixed_rate || r.read_bit()? {
            r.read_ue()?; // elemental_duration_in_tc_minus1
        }
        Some(Timing {
            num_units_in_tick,
            time_scale,
            fixed_rate,
        })
    } else {
        None
    };
    r.skip_bits(1)?; // field sequence
    Ok(timing)
}

/// The tools [`sps_tools`] wrote at `r`, which it leaves at
/// `sps_timing_hrd_params_present_flag`.
/// Fields this subset fixes are skipped, not checked: the decoder compares
/// the whole SPS with the one these tools write.
pub(crate) fn read_sps_tools(r: &mut BitReader<'_>) -> Result<Tools> {
    let mut tools = Tools::default();
    r.skip_bits(1)?; // SAO
    tools.alf = r.read_bit()?;
    if tools.alf {
        r.skip_bits(1)?; // CC-ALF
    }
    r.skip_bits(3)?; // LMCS, weighted (bi)prediction
    tools.long_term_refs = r.read_bit()?; // sps_long_term_ref_pics_flag
    r.skip_bits(2)?; // IDR RPL, RPL1 copies RPL0
    r.read_ue()?; // SPS RPLs
    r.skip_bits(1)?; // wraparound
    tools.temporal_mvp = r.read_bit()?;
    if tools.temporal_mvp {
        r.skip_bits(1)?; // sub-block TMVP
    }
    r.skip_bits(5)?; // AMVR, BDOF, SMVD, DMVR, MMVD
    let fewer = r.read_ue()? as usize;
    if fewer >= crate::motion::MAX_MERGE_CANDIDATES {
        return Err(DecodeError::Malformed("VVC MaxNumMergeCand"));
    }
    tools.merge_candidates = crate::motion::MAX_MERGE_CANDIDATES - fewer;
    r.skip_bits(1)?; // SBT
    if r.read_bit()? {
        r.read_ue()?; // sub-block merge candidates
        tools.affine = if r.read_bit()? {
            AffineTool::SixParameter
        } else {
            AffineTool::FourParameter
        };
        r.skip_bits(2)?; // affine AMVR, PROF
    }
    r.skip_bits(2)?; // BCW, CIIP
    if tools.merge_candidates >= 2 {
        r.skip_bits(1)?; // GPM
    }
    r.read_ue()?; // parallel merge level
    tools.isp = r.read_bit()?;
    // MRL, MIP, CCLM, chroma collocation (2), palette, IBC, LADF, scaling lists.
    r.skip_bits(9)?;
    tools.dep_quant = r.read_bit()?;
    r.skip_bits(2)?; // sign hiding, virtual boundaries
    Ok(tools)
}

pub(crate) fn sps(
    geometry: &Geometry,
    colour: nc_common::ColourInfo,
    chroma_qp: &ChromaQpTable,
    tools: Tools,
    timing: Option<Timing>,
    level_idc: u32,
) -> Vec<u8> {
    sps_layered(geometry, colour, chroma_qp, tools, timing, level_idc, 1)
}

/// SPS for the shared engine's low-delay temporal structure.
pub(crate) fn sps_layered(
    geometry: &Geometry,
    colour: nc_common::ColourInfo,
    chroma_qp: &ChromaQpTable,
    tools: Tools,
    timing: Option<Timing>,
    level_idc: u32,
    layers: u8,
) -> Vec<u8> {
    let mut w = if layers == 1 {
        sps_prefix(geometry, chroma_qp, tools, timing, level_idc)
    } else {
        let mut w = sps_layered_head(geometry, tools, level_idc, layers);
        chroma_qp.write(&mut w);
        sps_tools(&mut w, tools);
        sps_timing(&mut w, timing, layers);
        w
    };
    w.put_bit(colour.is_signalled());
    if colour.is_signalled() {
        let mut vui = BitWriter::new();
        vui.put_bit(true); // progressive source
        vui.put_bit(false); // interlaced source
        vui.put_bit(false); // no packing constraint
        vui.put_bit(false); // no projection constraint
        vui.put_bit(false); // aspect ratio absent
        vui.put_bit(false); // overscan absent
        vui.put_bit(true); // colour description, also needed to signal full range
        nc_common::colour::write_code_points(
            &mut vui,
            colour.description.unwrap_or(nc_common::ColourDescription {
                primaries: 2,
                transfer: 2,
                matrix: 2,
            }),
        );
        vui.put_bit(colour.full_range);
        vui.put_bit(false); // chroma location absent
        if !vui.is_byte_aligned() {
            vui.trailing_bits();
        }
        let bytes = vui.into_bytes();
        w.put_ue(bytes.len() as u32 - 1);
        w.byte_align_zero();
        w.put_bytes(&bytes);
    }
    w.put_bit(false); // extensions
    w.trailing_bits();
    w.into_bytes()
}

/// The PPS settings our streams vary.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PpsTools {
    /// `pps_cu_qp_delta_enabled_flag`: block quantizers coded as
    /// `cu_qp_delta` in CTB quantization groups (`quant_group.rs`).
    pub(crate) block_qp: bool,
    /// The luma deblocking offsets (chroma's are inferred equal, §7.4.3.5).
    pub(crate) deblock: crate::filter::Offsets,
    /// `pps_slice_chroma_qp_offsets_present_flag`: each slice moves its
    /// chroma QP from the SPS table's (`sh_cb_qp_offset`, `sh_cr_qp_offset`),
    /// as the chroma policy's error gap asks.
    pub(crate) slice_chroma_offsets: bool,
}

/// The PPS.
pub(crate) fn pps(geometry: &Geometry, tools: PpsTools) -> Vec<u8> {
    let (width, height) = (geometry.coded_width, geometry.coded_height);
    let mut w = BitWriter::new();
    w.put_bits(0, 6); // PPS id
    w.put_bits(0, 4); // SPS id
    w.put_bit(false); // mixed NAL types
    w.put_ue(width as u32);
    w.put_ue(height as u32);
    w.put_bit(false); // crop inherited from SPS
    w.put_bit(false); // scaling window
    w.put_bit(false); // output flag present
    w.put_bit(true); // no picture partition
    w.put_bit(false); // subpicture ID mapping
    w.put_bit(false); // CABAC init present
    w.put_ue(0); // default active L0 minus one
    w.put_ue(0); // default active L1 minus one
    w.put_bit(false); // RPL1 index present
    w.put_bit(false); // weighted prediction
    w.put_bit(false); // weighted biprediction
    w.put_bit(false); // wraparound
    w.put_se(0); // initial QP minus 26
    w.put_bit(tools.block_qp); // pps_cu_qp_delta_enabled_flag
    w.put_bit(tools.slice_chroma_offsets); // pps_chroma_tool_offsets_present_flag
    if tools.slice_chroma_offsets {
        w.put_se(0); // pps_cb_qp_offset
        w.put_se(0); // pps_cr_qp_offset
        w.put_bit(false); // pps_joint_cbcr_qp_offset_present_flag
        w.put_bit(true); // pps_slice_chroma_qp_offsets_present_flag
        w.put_bit(false); // pps_cu_chroma_qp_offset_list_enabled_flag
    }
    w.put_bit(true); // deblocking control present
    w.put_bit(false); // deblocking override
    w.put_bit(false); // deblocking enabled
    // pps_luma_beta_offset_div2 and pps_luma_tc_offset_div2; then, where
    // chroma tool offsets are present, Cb's and Cr's, else inferred equal.
    let planes = if tools.slice_chroma_offsets { 3 } else { 1 };
    for _ in 0..planes {
        w.put_se(i32::from(tools.deblock.beta_div2));
        w.put_se(i32::from(tools.deblock.tc_div2));
    }
    w.put_bit(false); // PH extension
    w.put_bit(false); // SH extension
    w.put_bit(false); // PPS extension
    w.trailing_bits();
    w.into_bytes()
}

/// A slice's luma ALF (`sh_alf_enabled_flag` and the APS it names; Cb and
/// Cr always off).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SliceAlf {
    Off,
    /// CTBs may choose a fixed set or, with `aps`, the filters of that
    /// luma ALF APS (`sh_alf_aps_id_luma[0]`, `alf_aps.rs`).
    On {
        aps: Option<u8>,
    },
}

/// The slice header with its embedded picture header of a picture with
/// one reference (tests). `alf`: `None` when the SPS has no ALF;
/// `block_qp`: the PPS enables `cu_qp_delta`; `temporal_mvp`:
/// `ph_temporal_mvp_enabled_flag` of an inter picture, `None` when the SPS
/// has no TMVP.
#[cfg(test)]
pub(crate) fn slice(
    qp: u32,
    inter: bool,
    poc: u16,
    alf: Option<SliceAlf>,
    block_qp: bool,
    temporal_mvp: Option<bool>,
) -> Vec<u8> {
    slice_layered(
        qp,
        if inter {
            PictureKind::Trailing
        } else {
            PictureKind::Idr
        },
        poc,
        alf,
        SliceQp {
            block_qp,
            chroma_offset: None,
        },
        temporal_mvp,
        &crate::references::Syntax::FLAT,
    )
}

/// The slice chroma QP offsets a bitstream may code (§7.4.8).
pub(crate) const CHROMA_QP_OFFSET_RANGE: std::ops::RangeInclusive<i8> = -12..=12;

/// What a slice header signals of quantisation beside the slice QP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SliceQp {
    /// The PPS enables `cu_qp_delta` ([`PpsTools::block_qp`]).
    pub(crate) block_qp: bool,
    /// `sh_cb_qp_offset` and `sh_cr_qp_offset`, one value; `None` where the
    /// PPS has none ([`PpsTools::slice_chroma_offsets`]).
    pub(crate) chroma_offset: Option<i8>,
}

/// The slice header with its embedded picture header (as [`slice`] for one
/// reference): its RPL0, active references and collocated reference follow
/// `references` (`references.rs`).
pub(crate) fn slice_layered(
    qp: u32,
    kind: PictureKind,
    poc: u16,
    alf: Option<SliceAlf>,
    slice_qp: SliceQp,
    temporal_mvp: Option<bool>,
    references: &crate::references::Syntax,
) -> Vec<u8> {
    let inter = kind.inter();
    let gdr = match kind {
        PictureKind::Gdr { recovery_poc_cnt } => Some(recovery_poc_cnt),
        PictureKind::Idr | PictureKind::Trailing => None,
    };
    let mut w = BitWriter::new();
    w.put_bit(true); // PH embedded in slice header
    w.put_bit(!inter || gdr.is_some()); // ph_gdr_or_irap_pic_flag
    w.put_bit(inter && references.non_reference); // ph_non_ref_pic_flag
    if !inter || gdr.is_some() {
        w.put_bit(gdr.is_some()); // ph_gdr_pic_flag
    }
    w.put_bit(inter); // inter slices allowed
    if inter {
        w.put_bit(true);
    } // intra slices allowed
    w.put_ue(0); // PPS id
    let lsb_mask = (1u32 << references.poc_bits) - 1;
    w.put_bits(u32::from(poc) & lsb_mask, references.poc_bits); // ph_pic_order_cnt_lsb
    if let Some(recovery_poc_cnt) = gdr {
        w.put_ue(recovery_poc_cnt); // ph_recovery_poc_cnt
    }
    if slice_qp.block_qp {
        // ph_cu_qp_delta_subdiv_intra_slice, then (P pictures)
        // ph_cu_qp_delta_subdiv_inter_slice: quantization groups are CTBs
        // (§7.3.2.8, §7.4.3.8).
        w.put_ue(QUANT_GROUP_SUBDIV);
        if inter {
            w.put_ue(QUANT_GROUP_SUBDIV);
        }
    }
    if inter {
        if let Some(temporal) = temporal_mvp {
            w.put_bit(temporal); // ph_temporal_mvp_enabled_flag
        }
        w.put_bit(false); // ph_mvd_l1_zero_flag; no RPL in PH
        w.put_ue(if references.following.is_some() {
            B_SLICE
        } else {
            P_SLICE
        });
        if gdr.is_some() {
            w.put_bit(false); // sh_no_output_of_prior_pics_flag (GDR_NUT)
        }
        slice_alf(&mut w, alf);
        write_reference_list(&mut w, poc, references);
        write_following(&mut w, references);
        if references.count > 1 {
            // sh_num_ref_idx_active_override_flag: the PPS default is one
            // active reference; the other entry is only retained in the DPB
            // unless this picture predicts from it.
            let both = references.active > 1;
            w.put_bit(both);
            if both {
                w.put_ue(references.active as u32 - 1); // sh_num_ref_idx_active_minus1[0]
            }
        }
        if temporal_mvp == Some(true) {
            if references.following.is_some() {
                // sh_collocated_from_l0_flag: the following picture, list
                // 1's only active entry, so its index is not coded.
                w.put_bit(false);
            } else if references.active > 1 {
                // sh_collocated_ref_idx: the previous picture (§7.3.7.1; P
                // slices infer sh_collocated_from_l0_flag 1).
                w.put_ue(COLLOCATED_REF_IDX);
            }
        }
    } else {
        w.put_bit(false); // no_output_of_prior_pics_flag
        slice_alf(&mut w, alf);
    }
    w.put_se(qp as i32 - 26);
    if let Some(offset) = slice_qp.chroma_offset {
        w.put_se(i32::from(offset)); // sh_cb_qp_offset
        w.put_se(i32::from(offset)); // sh_cr_qp_offset
    }
    w.put_bit(true); // luma SAO enabled
    w.put_bit(true); // chroma SAO enabled
    // sh_dep_quant_used_flag 1 when the SPS enables dependent quantisation
    // (then no sign hiding flag follows), else sh_sign_data_hiding_used_flag
    // 1: one set bit either way.
    w.put_bit(true);
    w.trailing_bits(); // byte_alignment before CABAC
    w.into_bytes()
}

/// The local RPL0 of `ref_pic_lists()` (§7.3.9) of the picture at `poc`:
/// `ref_pic_list_struct(0, 0)` (§7.3.10; no SPS lists), then the POC LSBs of
/// its long-term entries (`ltrp_in_header_flag` is inferred 1 for a local
/// list, §7.4.11).
fn write_reference_list(w: &mut BitWriter, poc: u16, references: &crate::references::Syntax) {
    let entries = references.distances[..references.count]
        .iter()
        .zip(&references.long_term);
    w.put_ue(references.count as u32); // num_ref_entries
    let mut previous = 0;
    for (&distance, &long_term) in entries.clone() {
        if references.long_term_refs {
            w.put_bit(!long_term); // st_ref_pic_flag
        }
        if !long_term {
            // Short-term deltas run from one short-term entry to the next.
            w.put_ue(distance.abs_diff(previous) - 1); // abs_delta_poc_st
            // strp_entry_sign_flag: a picture earlier than the last entry
            w.put_bit(distance > previous);
            previous = distance;
        }
    }
    let lsb_mask = (1u32 << references.poc_bits) - 1;
    for (&distance, _) in entries.filter(|(_, long_term)| **long_term) {
        let lsb = u32::from(poc).wrapping_sub(distance) & lsb_mask;
        w.put_bits(lsb, references.poc_bits); // poc_lsb_lt
        // Within one LSB cycle no other picture shares the LSBs.
        w.put_bit(false); // delta_poc_msb_cycle_present_flag
    }
}

/// The local RPL1 (§7.3.10): empty in a P slice, the following picture in a
/// B slice.
fn write_following(w: &mut BitWriter, references: &crate::references::Syntax) {
    w.put_ue(u32::from(references.following.is_some())); // num_ref_entries
    if let Some(distance) = references.following {
        if references.long_term_refs {
            w.put_bit(true); // st_ref_pic_flag
        }
        w.put_ue(distance - 1); // abs_delta_poc_st
        w.put_bit(false); // strp_entry_sign_flag: a later picture
    }
}

/// `sh_alf_enabled_flag` and, when set, the luma APS ids (none or one),
/// then `sh_alf_cb_enabled_flag` and `sh_alf_cr_enabled_flag` 0 (§7.3.7).
fn slice_alf(w: &mut BitWriter, alf: Option<SliceAlf>) {
    match alf {
        None => {}
        Some(SliceAlf::Off) => w.put_bit(false),
        Some(SliceAlf::On { aps }) => {
            w.put_bit(true);
            w.put_bits(u32::from(aps.is_some()), APS_ID_BITS); // sh_num_alf_aps_ids_luma
            if let Some(id) = aps {
                w.put_bits(u32::from(id), APS_ID_BITS); // sh_alf_aps_id_luma[0]
            }
            w.put_bit(false); // sh_alf_cb_enabled_flag
            w.put_bit(false); // sh_alf_cr_enabled_flag
        }
    }
}

/// `sh_slice_type` values (§7.4.8, Table 9).
const B_SLICE: u32 = 0;
const P_SLICE: u32 = 1;

/// `sh_collocated_ref_idx`: a P slice's collocated picture is always the
/// previous picture, reference index 0.
pub(crate) const COLLOCATED_REF_IDX: u32 = 0;

/// `ph_cu_qp_delta_subdiv_*_slice`: 0, one quantization group per CTB.
pub(crate) const QUANT_GROUP_SUBDIV: u32 = 0;

/// Bits of `sh_num_alf_aps_ids_luma` and of each `sh_alf_aps_id_luma`.
pub(crate) const APS_ID_BITS: u32 = 3;

/// Read the `TemporalId` of the first VCL NAL unit in an Annex-B access unit.
///
/// # Errors
/// Returns an error for invalid NAL headers or an access unit without a slice.
pub fn access_unit_layer(access_unit: &[u8]) -> nc_common::decode::Result<u8> {
    use nc_common::decode::{DecodeError, annex_b_units};
    for unit in annex_b_units(access_unit)? {
        if unit.len() < 2 || unit[0] != 0 || unit[1].trailing_zeros() >= 3 {
            return Err(DecodeError::Malformed("VVC NAL header"));
        }
        if unit[1] >> 3 < 12 {
            return Ok((unit[1] & 7) - 1);
        }
    }
    Err(DecodeError::Malformed("VVC access unit without a slice"))
}
