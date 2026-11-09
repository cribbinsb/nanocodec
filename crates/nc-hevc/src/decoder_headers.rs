//! Parse the independently signalled HEVC Main 8-bit single-reference subset,
//! including temporal sub-layers and per-position reference picture sets.
use crate::contexts::SliceKind;
use crate::decoder_dpb::SetEntry;
use nc_common::ColourInfo;
use nc_common::colour::read_video_signal_type;
use nc_common::decode::{BitReader, DecodeError};

/// Most temporal sub-layers emitted (hierarchical P with three layers).
pub(super) const MAX_SUB_LAYERS: u32 = 3;
/// Most SPS reference picture sets emitted (one per L1T3 position).
const MAX_REFERENCE_SETS: usize = 4;
/// Largest `max_transform_hierarchy_depth_intra`: a 64x64 CU down to 8x8
/// transforms (4x4 intra luma transforms come from smaller CUs).
const MAX_TRANSFORM_DEPTH: u32 = 3;
/// Most pictures in one emitted reference picture set (L1T3 with a
/// long-term reference: the reference, slot 0's T0 picture and the LTR).
const MAX_SET_PICTURES: usize = 3;
/// Largest POC distance a reference set entry can name
/// (`delta_poc_s0_minus1` is at most 2^15 − 1, §7.4.8): a long-term
/// reference can be that old.
const MAX_REFERENCE_DISTANCE: u32 = 1 << 15;
/// Largest DPB the emitted structures need (`max_dec_pic_buffering_minus1`):
/// L1T3 with a long-term reference holds three pictures beside the current.
const MAX_DPB_MINUS1: u32 = 3;

/// One short-term reference picture set (negative pictures only).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ReferenceSet {
    entries: [SetEntry; MAX_SET_PICTURES],
    len: usize,
}
impl ReferenceSet {
    pub fn entries(&self) -> &[SetEntry] {
        &self.entries[..self.len]
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Sequence {
    pub width: usize,
    pub height: usize,
    pub max_tu: u8,
    pub inter_depth: u8,
    /// `max_transform_hierarchy_depth_intra`.
    pub intra_depth: u8,
    /// `sps_max_sub_layers_minus1 + 1`.
    pub sub_layers: u32,
    /// Display size after the conformance window (§7.4.3.2.1).
    pub visible: (usize, usize),
    reference_sets: [ReferenceSet; MAX_REFERENCE_SETS],
    reference_set_count: usize,
    /// Colour signalling from the VUI (default when absent).
    pub colour: ColourInfo,
}
impl Sequence {
    /// The SPS reference picture set `index`.
    pub fn reference_set(&self, index: usize) -> Option<&ReferenceSet> {
        self.reference_sets[..self.reference_set_count].get(index)
    }
}
#[derive(Debug, Clone, Copy)]
pub(super) struct Parameters {
    pub qp: i32,
    pub chroma_offset: i32,
    pub beta: i32,
    pub tc: i32,
    pub sign_hiding: bool,
    /// `deblocking_filter_override_enabled_flag`.
    pub deblock_override: bool,
}
pub(super) struct Slice<'a> {
    pub kind: SliceKind,
    /// `slice_pic_order_cnt_lsb` (0 for IDR pictures).
    pub poc_lsb: u32,
    /// `short_term_ref_pic_set_idx` (0 for IDR pictures and explicit sets).
    pub reference_set: usize,
    /// A reference set coded in the slice header
    /// (`short_term_ref_pic_set_sps_flag` 0; long-term reference streams).
    pub explicit_set: Option<ReferenceSet>,
    pub qp: i32,
    pub sao: (bool, bool),
    /// `slice_temporal_mvp_enabled_flag` (false for IDR pictures).
    pub temporal_mvp: bool,
    /// The deblocking `(beta, tc)` offsets (`_div2`), `None` when the
    /// filter is off for the slice.
    pub deblock: Option<(i32, i32)>,
    pub data: &'a [u8],
}
fn eq(actual: u32, expected: u32, field: &'static str) -> Result<(), DecodeError> {
    if actual == expected {
        Ok(())
    } else {
        Err(DecodeError::Unsupported(field))
    }
}
fn flag(r: &mut BitReader<'_>, expected: bool, field: &'static str) -> Result<(), DecodeError> {
    eq(u32::from(r.read_bit()?), u32::from(expected), field)
}
fn ue(r: &mut BitReader<'_>, expected: u32, field: &'static str) -> Result<(), DecodeError> {
    let value = r.read_ue()?;
    eq(value, expected, field)
}
/// `profile_tier_level(1, sub_layers_minus1)` (§7.3.3) without sub-layer
/// profiles or levels.
fn profile(r: &mut BitReader<'_>, sub_layers_minus1: u32) -> Result<(), DecodeError> {
    eq(r.read_bits(2)?, 0, "profile space")?;
    flag(r, false, "high tier")?;
    eq(r.read_bits(5)?, 1, "Main profile")?;
    r.skip_bits(88)?;
    for _ in 0..sub_layers_minus1 {
        flag(r, false, "sub-layer profile")?;
        flag(r, false, "sub-layer level")?;
    }
    if sub_layers_minus1 > 0 {
        for _ in sub_layers_minus1..8 {
            eq(r.read_bits(2)?, 0, "profile reserved bits")?;
        }
    }
    Ok(())
}
/// The sub-layer count (`max_sub_layers_minus1`, 3 bits) and nesting flag.
fn sub_layers_minus1(r: &mut BitReader<'_>) -> Result<u32, DecodeError> {
    let minus1 = r.read_bits(3)?;
    if minus1 >= MAX_SUB_LAYERS {
        return Err(DecodeError::Unsupported("temporal sub-layer count"));
    }
    flag(r, true, "temporal nesting")?;
    Ok(minus1)
}
/// Per-sub-layer DPB sizes: no reordering, at most the emitted DPB.
fn dpb_sizes(r: &mut BitReader<'_>, sub_layers_minus1: u32) -> Result<(), DecodeError> {
    flag(r, true, "sublayer ordering")?;
    for _ in 0..=sub_layers_minus1 {
        if r.read_ue()? > MAX_DPB_MINUS1 {
            return Err(DecodeError::Unsupported("DPB size"));
        }
        ue(r, 0, "picture reordering")?;
        ue(r, 0, "latency")?;
    }
    Ok(())
}
/// `st_ref_pic_set(index)` (§7.3.7) without inter-set prediction.
fn st_ref_pic_set(r: &mut BitReader<'_>, index: usize) -> Result<ReferenceSet, DecodeError> {
    if index != 0 {
        flag(r, false, "reference set prediction")?;
    }
    let len = r.read_ue()? as usize;
    if len == 0 || len > MAX_SET_PICTURES {
        return Err(DecodeError::Unsupported("reference set size"));
    }
    ue(r, 0, "positive references")?;
    let mut set = ReferenceSet {
        len,
        ..ReferenceSet::default()
    };
    let mut distance = 0u32;
    for entry in &mut set.entries[..len] {
        let delta = r.read_ue()?;
        distance = distance
            .checked_add(delta)
            .and_then(|d| d.checked_add(1))
            .filter(|&d| d <= MAX_REFERENCE_DISTANCE)
            .ok_or(DecodeError::Unsupported("reference distance"))?;
        *entry = (distance, r.read_bit()?);
    }
    Ok(set)
}
pub(super) fn vps(bytes: &[u8]) -> Result<(), DecodeError> {
    let mut r = BitReader::new(bytes);
    eq(r.read_bits(4)?, 0, "VPS id")?;
    eq(r.read_bits(2)?, 3, "base layer flags")?;
    eq(r.read_bits(6)?, 0, "multiple layers")?;
    let sub_layers_minus1 = sub_layers_minus1(&mut r)?;
    eq(r.read_bits(16)?, 65535, "VPS reserved bits")?;
    profile(&mut r, sub_layers_minus1)?;
    dpb_sizes(&mut r, sub_layers_minus1)?;
    eq(r.read_bits(6)?, 0, "maximum layer")?;
    ue(&mut r, 0, "layer sets")?;
    flag(&mut r, false, "VPS timing")?;
    flag(&mut r, false, "VPS extension")?;
    r.trailing_bits()?;
    if r.remaining_bits() != 0 {
        return Err(DecodeError::Malformed("VPS trailing data"));
    }
    Ok(())
}
pub(super) fn sequence(bytes: &[u8]) -> Result<Sequence, DecodeError> {
    let mut r = BitReader::new(bytes);
    eq(r.read_bits(4)?, 0, "VPS id")?;
    let sub_layers_minus1 = sub_layers_minus1(&mut r)?;
    profile(&mut r, sub_layers_minus1)?;
    ue(&mut r, 0, "SPS id")?;
    ue(&mut r, 1, "chroma format")?;
    let width = r.read_ue()? as usize;
    let height = r.read_ue()? as usize;
    if width == 0
        || height == 0
        || width > 8192
        || height > 8192
        || width * height > 16_777_216
        || !width.is_multiple_of(8)
        || !height.is_multiple_of(8)
    {
        return Err(DecodeError::Unsupported("picture dimensions"));
    }
    let mut visible = (width, height);
    if r.read_bit()? {
        // Offsets count chroma samples (SubWidthC = SubHeightC = 2); only
        // right/bottom cropping of less than one minimum CU is emitted.
        let mut offset = || -> Result<usize, DecodeError> { Ok(r.read_ue()? as usize * 2) };
        let (left, right, top, bottom) = (offset()?, offset()?, offset()?, offset()?);
        if left != 0 || top != 0 || right >= 8 || bottom >= 8 {
            return Err(DecodeError::Unsupported("conformance window"));
        }
        visible = (width - right, height - bottom);
    }
    ue(&mut r, 0, "luma bitdepth")?;
    ue(&mut r, 0, "chroma bitdepth")?;
    ue(&mut r, 4, "POC width")?;
    dpb_sizes(&mut r, sub_layers_minus1)?;
    ue(&mut r, 0, "minimum CU")?;
    ue(&mut r, 3, "CTU size")?;
    ue(&mut r, 0, "minimum TU")?;
    let max_tu = r
        .read_ue()?
        .checked_add(2)
        .ok_or(DecodeError::Malformed("maximum TU"))?;
    if !(4..=5).contains(&max_tu) {
        return Err(DecodeError::Unsupported("maximum TU size"));
    }
    let inter_depth = r.read_ue()?;
    if inter_depth > 2 {
        return Err(DecodeError::Unsupported("inter transform depth"));
    }
    let intra_depth = r.read_ue()?;
    if intra_depth > MAX_TRANSFORM_DEPTH {
        return Err(DecodeError::Unsupported("intra transform depth"));
    }
    flag(&mut r, false, "scaling lists")?;
    flag(&mut r, false, "asymmetric partitions")?;
    flag(&mut r, true, "SAO support")?;
    flag(&mut r, false, "PCM")?;
    let reference_set_count = r.read_ue()? as usize;
    if reference_set_count == 0 || reference_set_count > MAX_REFERENCE_SETS {
        return Err(DecodeError::Unsupported("reference set count"));
    }
    let mut reference_sets = [ReferenceSet::default(); MAX_REFERENCE_SETS];
    for (index, set) in reference_sets[..reference_set_count].iter_mut().enumerate() {
        *set = st_ref_pic_set(&mut r, index)?;
    }
    flag(&mut r, false, "long term references")?;
    flag(&mut r, true, "temporal MVP")?;
    flag(&mut r, false, "strong smoothing")?;
    let colour = if r.read_bit()? {
        vui(&mut r)?
    } else {
        ColourInfo::default()
    };
    flag(&mut r, false, "SPS extension")?;
    r.trailing_bits()?;
    if r.remaining_bits() != 0 {
        return Err(DecodeError::Malformed("SPS trailing data"));
    }
    Ok(Sequence {
        width,
        height,
        max_tu: max_tu as u8,
        inter_depth: inter_depth as u8,
        intra_depth: intra_depth as u8,
        sub_layers: sub_layers_minus1 + 1,
        visible,
        reference_sets,
        reference_set_count,
        colour,
    })
}
/// The `vui_parameters()` subset the encoder emits (HEVC §E.2.1): only the
/// video signal type, which is returned.
fn vui(r: &mut BitReader<'_>) -> Result<ColourInfo, DecodeError> {
    flag(r, false, "VUI aspect ratio")?;
    flag(r, false, "VUI overscan")?;
    let colour = if r.read_bit()? {
        read_video_signal_type(r)?
    } else {
        ColourInfo::default()
    };
    flag(r, false, "VUI chroma location")?;
    flag(r, false, "VUI neutral chroma")?;
    flag(r, false, "VUI field sequence")?;
    flag(r, false, "VUI frame/field info")?;
    flag(r, false, "VUI display window")?;
    if r.read_bit()? {
        // vui_timing_info (§E.2.1): informative only.
        if r.read_bits(32)? == 0 || r.read_bits(32)? == 0 {
            return Err(DecodeError::Malformed("VUI timing zero tick"));
        }
        if r.read_bit()? {
            r.read_ue()?; // vui_num_ticks_poc_diff_one_minus1
        }
        flag(r, false, "VUI HRD parameters")?;
    }
    flag(r, false, "VUI bitstream restriction")?;
    Ok(colour)
}
pub(super) fn parameters(bytes: &[u8]) -> Result<Parameters, DecodeError> {
    let mut r = BitReader::new(bytes);
    ue(&mut r, 0, "PPS id")?;
    ue(&mut r, 0, "SPS id")?;
    flag(&mut r, false, "dependent slices")?;
    flag(&mut r, false, "output flags")?;
    eq(r.read_bits(3)?, 0, "extra header bits")?;
    let sign_hiding = r.read_bit()?;
    flag(&mut r, false, "CABAC init")?;
    ue(&mut r, 0, "L0 references")?;
    ue(&mut r, 0, "L1 references")?;
    let qp = r
        .read_se()?
        .checked_add(26)
        .ok_or(DecodeError::Malformed("PPS QP"))?;
    if !(0..=51).contains(&qp) {
        return Err(DecodeError::Malformed("PPS QP"));
    }
    for field in ["constrained intra", "transform skip", "CU QP delta"] {
        flag(&mut r, false, field)?;
    }
    let chroma_offset = r.read_se()?;
    if !(-12..=12).contains(&chroma_offset) || r.read_se()? != chroma_offset {
        return Err(DecodeError::Unsupported("chroma QP offsets"));
    }
    for field in [
        "slice chroma QP",
        "weighted prediction",
        "weighted biprediction",
        "transquant bypass",
        "tiles",
        "wavefront",
        "cross-slice filtering",
    ] {
        flag(&mut r, false, field)?;
    }
    flag(&mut r, true, "deblock control")?;
    let deblock_override = r.read_bit()?;
    flag(&mut r, false, "deblock disabled")?;
    let (beta, tc) = deblock_offsets(&mut r)?;
    flag(&mut r, false, "PPS scaling lists")?;
    flag(&mut r, false, "reference lists")?;
    ue(&mut r, 0, "parallel merge level")?;
    flag(&mut r, false, "slice header extension")?;
    flag(&mut r, false, "PPS extension")?;
    r.trailing_bits()?;
    if r.remaining_bits() != 0 {
        return Err(DecodeError::Malformed("PPS trailing data"));
    }
    Ok(Parameters {
        qp,
        chroma_offset,
        beta,
        tc,
        sign_hiding,
        deblock_override,
    })
}
/// `beta_offset_div2` and `tc_offset_div2`, each in -6..=6 (§7.4.3.3).
fn deblock_offsets(r: &mut BitReader<'_>) -> Result<(i32, i32), DecodeError> {
    let beta = r.read_se()?;
    let tc = r.read_se()?;
    if !(-6..=6).contains(&beta) || !(-6..=6).contains(&tc) {
        return Err(DecodeError::Malformed("deblock offsets"));
    }
    Ok((beta, tc))
}
/// The slice's deblocking control (§7.3.6.1): the PPS one unless the slice
/// overrides it.
fn slice_deblocking(
    r: &mut BitReader<'_>,
    params: Parameters,
) -> Result<Option<(i32, i32)>, DecodeError> {
    let pps = Some((params.beta, params.tc));
    if !params.deblock_override || !r.read_bit()? {
        return Ok(pps);
    }
    if r.read_bit()? {
        return Ok(None); // slice_deblocking_filter_disabled_flag
    }
    deblock_offsets(r).map(Some)
}
pub(super) fn slice<'a>(
    bytes: &'a [u8],
    idr: bool,
    params: Parameters,
    seq: &Sequence,
) -> Result<Slice<'a>, DecodeError> {
    let mut r = BitReader::new(bytes);
    flag(&mut r, true, "multiple slices")?;
    if idr {
        flag(&mut r, false, "prior picture output")?;
    }
    ue(&mut r, 0, "slice PPS")?;
    let expected = if idr { 2 } else { 1 };
    ue(&mut r, expected, "slice type")?;
    let (mut poc_lsb, mut reference_set, mut temporal_mvp) = (0, 0, false);
    let mut explicit_set = None;
    if !idr {
        poc_lsb = r.read_bits(8)?;
        if r.read_bit()? {
            // short_term_ref_pic_set_sps_flag
            let bits = seq.reference_set_count.next_power_of_two().trailing_zeros();
            reference_set = r.read_bits(bits)? as usize;
            if reference_set >= seq.reference_set_count {
                return Err(DecodeError::Malformed("reference set index"));
            }
        } else {
            explicit_set = Some(st_ref_pic_set(&mut r, seq.reference_set_count)?);
        }
        temporal_mvp = r.read_bit()?;
    }
    let sao = (r.read_bit()?, r.read_bit()?);
    if !idr {
        flag(&mut r, false, "reference count override")?;
        ue(
            &mut r,
            5 - crate::mvpred::MAX_MERGE_CANDIDATES as u32,
            "merge candidate count",
        )?;
    }
    let qp = params
        .qp
        .checked_add(r.read_se()?)
        .ok_or(DecodeError::Malformed("slice QP"))?;
    if !(0..=51).contains(&qp) {
        return Err(DecodeError::Malformed("slice QP"));
    }
    let deblock = slice_deblocking(&mut r, params)?;
    r.trailing_bits()?;
    let data = r.remaining_bytes()?;
    Ok(Slice {
        kind: if idr {
            SliceKind::Intra
        } else {
            SliceKind::Predicted
        },
        poc_lsb,
        reference_set,
        explicit_set,
        qp,
        sao,
        temporal_mvp,
        deblock,
        data,
    })
}
