//! H.266 §7.3.10 coding-unit and transform residual syntax.
//!
//! Binarization checked against `VVenC` `CABACWriter` (BSD-3-Clause-Clear;
//! see `THIRD_PARTY.md`). Quadtree coding units and the rectangular leaves
//! of one multi-type tree level, each one transform unit unless larger than
//! the largest transform (`transform_tree`).
use crate::{
    coeff::Bins,
    contexts::{Context, Contexts, SliceKind},
    motion::{AmvpLists, Amvr, Motion, Mv16},
    transform_tree,
};
use nc_common::decode::Result;
use nc_dsp::Dsp;

/// Write (or price, [`crate::coeff::BitCost`]) one context-coded bin:
/// writing never fails.
fn put(w: &mut impl Bins, c: &mut Context, value: bool) {
    w.bin(c, value).expect("writing a bin never fails");
}

/// Write (or price) `bits` bypass bins of `value`.
fn put_bypass(w: &mut impl Bins, value: u32, bits: u32) {
    w.bypass(value, bits)
        .expect("writing bypass bins never fails");
}

/// How an inter CU's motion is signalled (§7.3.11.5, §7.3.11.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InterSyntax {
    /// Regular merge candidate `merge_idx` (a skip CU when no residual).
    Merge(usize),
    /// Sub-block (affine) merge candidate `merge_subblock_idx`.
    SubblockMerge(usize),
    /// Affine AMVP: `mvp_l0_flag` and the MVD of each control point
    /// (quarter samples; the second and third are coded relative to the
    /// first, §7.4.11.7).
    AffineAmvp { mvp: usize, mvd: [[i32; 2]; 3] },
    /// AMVP: `mvp_l0_flag`, the MVD precision, and the MVD in its steps.
    Amvp {
        mvp: usize,
        amvr: Amvr,
        mvd: [i32; 2],
    },
    /// AMVP in both lists of a B slice: each list's predictor index and MVD,
    /// at one precision.
    PairAmvp {
        mvp: [usize; 2],
        amvr: Amvr,
        mvd: [[i32; 2]; 2],
    },
}

/// A coded inter CU's motion, the reference it predicts from
/// (`RefIdxL0`: signalled for AMVP, inherited by merge; in a B slice the
/// list, each of one active entry) and its signalling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Inter {
    pub motion: Motion,
    pub ref_idx: u8,
    pub syntax: InterSyntax,
}

/// Backend syntax choice for an engine-selected prediction mode.
#[derive(Debug, Clone)]
pub(crate) struct Coding {
    /// The CU's motion; `None` for an intra CU.
    pub inter: Option<Inter>,
    /// The coding unit (its luma size sets the transform units).
    pub cu: nc_encoder::Block,
    /// Levels by plane, in `transform_tree` layout.
    pub levels: [Vec<i32>; 3],
    pub skip: bool,
    pub intra_mode: u8,
    pub chroma_mode: u8,
    /// The intra sub-partitions of an intra CU (`isp.rs`), if split.
    pub isp: Option<crate::isp::Split>,
    /// The `CuQpDeltaVal` the CU's first transform unit with a coded block
    /// carries (`quant_group.rs`); `None` when it codes none.
    pub qp_delta: Option<i32>,
    /// `mts_idx` (`mts.rs`): 0 (DCT-II) unless signalled.
    pub mts: u8,
    /// `lfnst_idx` (`lfnst.rs`): 0 unless signalled.
    pub lfnst: u8,
}

/// Decisions recorded during the shared walk. Like HEVC, entropy coding waits
/// until frame filtering has chosen SAO parameters, which precede each CTU.
#[derive(Debug, Clone)]
pub(crate) enum Item {
    Ctu {
        x: usize,
        y: usize,
    },
    /// A quadtree node's split (only nodes that code split bins).
    Split {
        allowed: crate::coding_tree::Allowed,
        contexts: crate::coding_tree::SplitContexts,
        split: crate::coding_tree::TreeSplit,
    },
    Leaf {
        contexts: crate::motion::CuContexts,
        coding: Coding,
    },
}

/// The slice a coding unit is written in.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Slice {
    pub kind: SliceKind,
    /// `NumRefIdxActive[0]`; a B slice's lists have one active entry each.
    pub references: usize,
    /// The SPS's optional tools.
    pub tools: crate::headers::Tools,
}

/// Coding unit `coding` of `slice`.
pub(crate) fn block(
    w: &mut impl Bins,
    c: &mut Contexts,
    dsp: &Dsp,
    slice: Slice,
    p: &crate::motion::CuContexts,
    coding: &Coding,
) {
    let tools = slice.tools;
    let &Coding {
        inter: motion,
        cu,
        ref levels,
        skip,
        intra_mode,
        chroma_mode,
        isp,
        qp_delta,
        mts,
        lfnst,
    } = coding;
    let mut qp_delta = qp_delta;
    let intra = motion.is_none();
    if slice.kind != SliceKind::Intra {
        put(w, &mut c.skip[p.skip_ctx], skip);
        if skip {
            let syntax = motion.expect("a skip CU merges").syntax;
            merge_data(w, c, tools, p, &cu, syntax);
            return;
        }
        put(w, &mut c.intra[p.intra_ctx], intra);
    }
    if let Some(motion) = motion {
        let merged = matches!(
            motion.syntax,
            InterSyntax::Merge(_) | InterSyntax::SubblockMerge(_)
        );
        put(w, &mut c.merge, merged);
        if merged {
            merge_data(w, c, tools, p, &cu, motion.syntax);
        } else {
            amvp_data(w, c, slice, p, &cu, motion);
            let present = levels.iter().flatten().any(|&v| v != 0);
            put(w, &mut c.root_cbf, present);
            if !present {
                return;
            }
        }
    } else {
        // §7.3.11.5: a MIP CU codes its prediction instead of the
        // sub-partition and direction syntax.
        let mip = crate::mip::Mip::of(intra_mode);
        if tools.mip {
            crate::mip::code(w, &mut c.mip, (&cu, p.mip_ctx), mip).expect("valid MIP syntax");
        }
        if mip.is_none() {
            crate::isp::code_split(w, c, tools, &cu, isp).expect("valid ISP flags");
            crate::intra::mode(w, c, p.mpm, intra_mode, isp.is_some()).expect("valid intra mode");
        }
        let luma = crate::mip::as_direction(intra_mode);
        crate::cclm::code_mode(w, c, tools.cclm, luma, chroma_mode).expect("valid chroma mode");
    }
    if let Some(split) = isp {
        isp_units((w, c, dsp), &cu, split, levels, qp_delta);
        lfnst_index(w, c, (tools, intra), &cu, isp, coding);
        return;
    }
    let max_tb_log2 = tools.max_tb_log2();
    let count = transform_tree::count(&cu, max_tb_log2);
    let tu = transform_tree::unit_of(&cu, max_tb_log2);
    let luma_flag = intra || transform_tree::splits(&cu, max_tb_log2);
    for index in 0..count {
        let unit = std::array::from_fn(|plane| {
            let samples = transform_tree::plane_samples(&tu, plane);
            transform_tree::unit_levels(&levels[plane], index, samples)
        });
        transform_unit(
            (w, c, dsp),
            unit,
            (tu.width(), tu.height()),
            luma_flag,
            &mut qp_delta,
        );
    }
    lfnst_index(w, c, (tools, intra), &cu, isp, coding);
    if lfnst == 0 && tools.mts.is_some() && crate::mts::signalled(tools.mts, intra, &cu, &levels[0])
    {
        crate::mts::code(w, &mut c.mts_idx, mts).expect("valid mts_idx");
    } else {
        debug_assert_eq!(mts, 0, "mts_idx without its syntax");
    }
}

/// §7.3.11.5 `lfnst_idx` of CU `cu` (`intra`, its luma split as `isp`)
/// after its transform units, when its levels let it be coded.
fn lfnst_index(
    w: &mut impl Bins,
    c: &mut Contexts,
    (tools, intra): (crate::headers::Tools, bool),
    cu: &nc_encoder::Block,
    isp: Option<crate::isp::Split>,
    coding: &Coding,
) {
    let mip = crate::mip::Mip::of(coding.intra_mode).is_some();
    if tools.lfnst
        && intra
        && crate::lfnst::signalled((cu, isp, mip), &coding.levels, tools.max_tb_log2())
    {
        crate::lfnst::code(w, &mut c.lfnst_idx, coding.lfnst).expect("valid lfnst_idx");
    } else {
        debug_assert_eq!(coding.lfnst, 0, "lfnst_idx without its syntax");
    }
}

/// §7.3.11.5 the motion of an AMVP CU `cu` (`inter` not a merge) in
/// `slice`: `inter_pred_idc` (B slices), the affine flags, `ref_idx_l0`,
/// each list's MVDs and `mvp_lX_flag`, and the AMVR precision.
fn amvp_data(
    w: &mut impl Bins,
    c: &mut Contexts,
    slice: Slice,
    p: &crate::motion::CuContexts,
    cu: &nc_encoder::Block,
    inter: Inter,
) {
    let Inter {
        motion,
        ref_idx,
        syntax,
    } = inter;
    let tools = slice.tools;
    if slice.kind == SliceKind::Bi {
        let direction = match motion {
            Motion::Pair(_) => Direction::Both,
            Motion::Vector(_) | Motion::Affine(_) => Direction::One(ref_idx),
        };
        inter_direction(w, c, cu, direction);
    }
    if affine_signalled(tools, cu) {
        let model = match motion {
            Motion::Affine(model) => Some(model.six),
            Motion::Vector(_) | Motion::Pair(_) => None,
        };
        affine_flags(w, c, tools, p.affine_ctx, model).expect("valid affine flags");
    }
    if slice.kind == SliceKind::Predicted {
        ref_index(w, c, slice.references, ref_idx).expect("an active reference");
    }
    match syntax {
        InterSyntax::Amvp { mvp, amvr, mvd } => {
            write_mvd(w, c, mvd);
            put(w, &mut c.mvp, mvp != 0);
            if mvd != [0; 2] {
                amvr_precision(w, c, amvr).expect("valid AMVR precision");
            }
        }
        InterSyntax::PairAmvp { mvp, amvr, mvd } => {
            for (delta, mvp) in mvd.into_iter().zip(mvp) {
                write_mvd(w, c, delta);
                put(w, &mut c.mvp, mvp != 0);
            }
            if mvd != [[0; 2]; 2] {
                amvr_precision(w, c, amvr).expect("valid AMVR precision");
            }
        }
        InterSyntax::AffineAmvp { mvp, mvd } => {
            let Motion::Affine(model) = motion else {
                unreachable!("affine AMVP codes an affine model");
            };
            for &delta in &mvd[..model.points()] {
                write_mvd(w, c, delta);
            }
            put(w, &mut c.mvp, mvp != 0);
        }
        InterSyntax::Merge(_) | InterSyntax::SubblockMerge(_) => {
            unreachable!("AMVP data of a merge CU")
        }
    }
}

/// The lists an AMVP CU of a B slice predicts from (`inter_pred_idc`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    /// `PRED_L0` or `PRED_L1`.
    One(u8),
    /// `PRED_BI`.
    Both,
}

/// The `inter_direction` context of the bin choosing between the lists.
const LIST_BIN_CONTEXT: usize = 5;

/// §9.3.4.2.2 (Table 132): the context of `inter_pred_idc`'s first bin,
/// whether both lists are used, by the CU's size.
fn both_lists_context(cu: &nc_encoder::Block) -> usize {
    // Units of 4x8 and 8x4 samples code no such bin; ours are 8x8 and up.
    debug_assert!(cu.width() + cu.height() > 12);
    7 - ((1 + usize::from(cu.log2_width) + usize::from(cu.log2_height)) >> 1)
}

/// §7.3.11.7 `inter_pred_idc` of CU `cu` (§9.3.3.9): whether both lists,
/// then which one.
fn inter_direction(
    w: &mut impl Bins,
    c: &mut Contexts,
    cu: &nc_encoder::Block,
    direction: Direction,
) {
    let both = &mut c.inter_direction[both_lists_context(cu)];
    put(w, both, direction == Direction::Both);
    if let Direction::One(list) = direction {
        put(w, &mut c.inter_direction[LIST_BIN_CONTEXT], list != 0);
    }
}

/// Estimated bits of [`inter_direction`], without changing state.
pub(crate) fn inter_direction_bits(
    c: &Contexts,
    cu: &nc_encoder::Block,
    direction: Direction,
) -> f32 {
    let both = c.inter_direction[both_lists_context(cu)];
    match direction {
        Direction::Both => both.bits(true),
        Direction::One(list) => {
            both.bits(false) + c.inter_direction[LIST_BIN_CONTEXT].bits(list != 0)
        }
    }
}

/// `cu_qp_delta_abs`/`cu_qp_delta_sign_flag` of a transform unit with a
/// coded block, when the CU still carries its group's delta (§7.3.11.10).
fn write_qp_delta(w: &mut impl Bins, c: &mut Contexts, qp_delta: &mut Option<i32>) {
    if let Some(delta) = qp_delta.take() {
        crate::quant_group::code_delta(w, &mut c.cu_qp_delta, delta).expect("valid QP delta");
    }
}

/// §7.3.11.10 `transform_unit`: the coded flags and residuals of one TU.
/// `luma_flag`: `tu_y_coded_flag` is coded even when both chroma flags are
/// zero (intra CUs, CUs of several TUs); otherwise it is inferred 1.
/// `size` is the TU's luma width and height; `qp_delta`: the CU's delta
/// while still to be coded.
fn transform_unit<W: Bins>(
    (w, c, dsp): (&mut W, &mut Contexts, &Dsp),
    levels: [&[i32]; 3],
    (width, height): (usize, usize),
    luma_flag: bool,
    qp_delta: &mut Option<i32>,
) {
    let present = levels.each_ref().map(|v| v.iter().any(|&c| c != 0));
    put(w, &mut c.cbf_cb, present[1]);
    put(w, &mut c.cbf_cr[usize::from(present[1])], present[2]);
    if luma_flag || present[1] || present[2] {
        put(w, &mut c.cbf_y, present[0]);
    }
    if present.contains(&true) {
        write_qp_delta(w, c, qp_delta);
    }
    for (plane, level) in levels.iter().enumerate() {
        if present[plane] {
            let shift = usize::from(plane != 0);
            crate::coeff::emit_rect(
                w,
                &mut c.coeff,
                dsp,
                level,
                (width >> shift, height >> shift),
                shift,
            );
        }
    }
}

/// §7.3.11.8-10 the transform units of an ISP CU: one per sub-partition,
/// the CU's chroma flags and residuals with the last (§7.3.11.10 `chromaAvailable`).
fn isp_units<W: Bins>(
    (w, c, dsp): (&mut W, &mut Contexts, &Dsp),
    cu: &nc_encoder::Block,
    split: crate::isp::Split,
    levels: &[Vec<i32>; 3],
    mut qp_delta: Option<i32>,
) {
    let parts = crate::isp::parts(cu, split);
    let mut coded = [false; crate::isp::PARTS];
    for (index, part) in parts.iter().enumerate() {
        let luma = transform_tree::unit_levels(&levels[0], index, part.area());
        coded[index] = luma.iter().any(|&v| v != 0);
        let last = index == crate::isp::PARTS - 1;
        let chroma = [&levels[1], &levels[2]].map(|v| last && v.iter().any(|&l| l != 0));
        if last {
            put(w, &mut c.cbf_cb, chroma[0]);
            put(w, &mut c.cbf_cr[usize::from(chroma[0])], chroma[1]);
        }
        crate::isp::code_luma_flag(w, c, index, &coded[..index], coded[index])
            .expect("a coded last sub-partition after empty ones");
        if coded[index] || chroma.contains(&true) {
            write_qp_delta(w, c, &mut qp_delta);
        }
        if coded[index] {
            crate::coeff::emit_rect(w, &mut c.coeff, dsp, luma, (part.width(), part.height()), 0);
        }
        for (plane, present) in chroma.into_iter().enumerate() {
            if present {
                let size = (cu.width() / 2, cu.height() / 2);
                crate::coeff::emit_rect(w, &mut c.coeff, dsp, &levels[plane + 1], size, 1);
            }
        }
    }
}

/// §7.3.11.7 `merge_data` of a skip or merge CU (`syntax` a merge).
fn merge_data(
    w: &mut impl Bins,
    c: &mut Contexts,
    tools: crate::headers::Tools,
    p: &crate::motion::CuContexts,
    cu: &nc_encoder::Block,
    syntax: InterSyntax,
) {
    let subblock = match syntax {
        InterSyntax::SubblockMerge(index) => Some(index),
        _ => None,
    };
    if subblock_merge_signalled(tools, cu) {
        subblock_merge_flag(w, c, p.affine_ctx, subblock.is_some()).expect("valid flag");
    }
    match (syntax, subblock) {
        (_, Some(index)) => {
            subblock_merge_index(w, c, index).expect("valid sub-block merge index");
        }
        (InterSyntax::Merge(index), None) => {
            merge_index(w, c, tools.merge_candidates, index).expect("valid merge index");
        }
        _ => unreachable!("merge_data codes a merge"),
    }
}

/// Whether CU `cu` codes `merge_subblock_flag` (§7.3.11.7:
/// `MaxNumSubblockMergeCand` > 0, at least 8x8).
pub(crate) fn subblock_merge_signalled(
    tools: crate::headers::Tools,
    cu: &nc_encoder::Block,
) -> bool {
    tools.affine.enabled() && cu.width() >= 8 && cu.height() >= 8
}

/// Whether AMVP CU `cu` codes `inter_affine_flag` (§7.3.11.5: at least
/// 16x16).
pub(crate) fn affine_signalled(tools: crate::headers::Tools, cu: &nc_encoder::Block) -> bool {
    tools.affine.enabled() && cu.width() >= 16 && cu.height() >= 16
}

/// `merge_subblock_flag` at context `ctx` (affine neighbours).
pub(crate) fn subblock_merge_flag(
    io: &mut impl Bins,
    c: &mut Contexts,
    ctx: usize,
    subblock: bool,
) -> Result<bool> {
    io.bin(&mut c.subblock_merge[ctx], subblock)
}

/// §7.3.11.7 `merge_subblock_idx`: truncated unary up to
/// `MaxNumSubblockMergeCand` − 1, the first bin context coded, the rest
/// bypass (§9.3.4.2, Table 132).
pub(crate) fn subblock_merge_index(
    io: &mut impl Bins,
    c: &mut Contexts,
    index: usize,
) -> Result<usize> {
    let last = crate::affine_candidates::MAX_SUBBLOCK_MERGE - 1;
    if !io.bin(&mut c.subblock_merge_idx, index > 0)? {
        return Ok(0);
    }
    let mut decoded = 1;
    while decoded < last && io.bypass(u32::from(index > decoded), 1)? == 1 {
        decoded += 1;
    }
    Ok(decoded)
}

/// Estimated bits of a sub-block merge: the flag and index.
pub(crate) fn subblock_merge_bits(c: &Contexts, ctx: usize, index: usize) -> f32 {
    let last = crate::affine_candidates::MAX_SUBBLOCK_MERGE - 1;
    c.subblock_merge[ctx].bits(true)
        + c.subblock_merge_idx.bits(index > 0)
        + index.min(last - 1) as f32
}

/// `inter_affine_flag` (context `ctx`) and, with 6-parameter models
/// enabled, `cu_affine_type_flag` of an AMVP CU: `six` is `None` for a
/// translational CU, else whether its model has 6 parameters.
pub(crate) fn affine_flags(
    io: &mut impl Bins,
    c: &mut Contexts,
    tools: crate::headers::Tools,
    ctx: usize,
    six: Option<bool>,
) -> Result<Option<bool>> {
    if !io.bin(&mut c.affine[ctx], six.is_some())? {
        return Ok(None);
    }
    if !tools.affine.six() {
        return Ok(Some(false));
    }
    io.bin(&mut c.affine_type, six == Some(true)).map(Some)
}

/// §7.3.11.7 `merge_idx` of a list of `size` (`MaxNumMergeCand`):
/// truncated unary up to `size` − 1, the first bin context coded, the rest
/// bypass (§9.3.4.2, Table 132); absent from a one-entry list.
pub(crate) fn merge_index(
    io: &mut impl Bins,
    c: &mut Contexts,
    size: usize,
    index: usize,
) -> Result<usize> {
    debug_assert!(index < size);
    if size == 1 || !io.bin(&mut c.merge_idx, index > 0)? {
        return Ok(0);
    }
    let mut decoded = 1;
    while decoded < size - 1 && io.bypass(u32::from(index > decoded), 1)? == 1 {
        decoded += 1;
    }
    Ok(decoded)
}

/// §7.3.11.7 `ref_idx_l0` of an AMVP CU in a slice of `references` active
/// references: truncated Rice up to `references` − 1, the first two bins
/// context coded, the rest bypass (§9.3.4.2, Table 132); absent with one
/// reference.
pub(crate) fn ref_index(
    io: &mut impl Bins,
    c: &mut Contexts,
    references: usize,
    ref_idx: u8,
) -> Result<u8> {
    if references <= 1 {
        return Ok(0);
    }
    let last = references - 1;
    let mut decoded = 0;
    for bin in 0..last {
        let more = usize::from(ref_idx) > decoded;
        let coded = match c.ref_idx.get_mut(bin) {
            Some(context) => io.bin(context, more)?,
            None => io.bypass(u32::from(more), 1)? == 1,
        };
        if !coded {
            break;
        }
        decoded += 1;
    }
    Ok(decoded as u8)
}

/// Estimated bits of [`ref_index`], without changing state.
#[inline]
pub(crate) fn ref_index_bits(c: &Contexts, references: usize, ref_idx: u8) -> f32 {
    if references <= 1 {
        return 0.;
    }
    let ref_idx = usize::from(ref_idx);
    (0..references.saturating_sub(1))
        .take(ref_idx + 1)
        .map(|bin| {
            let more = ref_idx > bin;
            c.ref_idx.get(bin).map_or(1., |context| context.bits(more))
        })
        .sum()
}

/// Estimated bits of [`merge_index`], without changing state.
pub(crate) fn merge_index_bits(c: &Contexts, size: usize, index: usize) -> f32 {
    if size == 1 {
        return 0.;
    }
    c.merge_idx.bits(index > 0) + index.min(size - 2) as f32
}

/// The MVD of `mv` from predictor `pred` (both on `amvr`'s grid), in its
/// steps (§7.4.11.8: `MvdL0` is shifted by `AmvrShift`).
pub(crate) fn mvd_of(mv: Mv16, pred: Mv16, amvr: Amvr) -> [i32; 2] {
    let shift = amvr.shift();
    [(mv.x - pred.x) >> shift, (mv.y - pred.y) >> shift]
}

/// §7.3.10.5 `amvr_flag` and `amvr_precision_idx` (after a nonzero MVD):
/// the flag, then whether the precision is not half a sample (always, here),
/// then integer or four samples.
pub(crate) fn amvr_precision(io: &mut impl Bins, c: &mut Contexts, amvr: Amvr) -> Result<Amvr> {
    if !io.bin(&mut c.amvr_flag, amvr != Amvr::Quarter)? {
        return Ok(Amvr::Quarter);
    }
    if !io.bin(&mut c.amvr_not_half, true)? {
        return Err(nc_common::decode::DecodeError::Unsupported(
            "VVC half-sample AMVR",
        ));
    }
    Ok(if io.bin(&mut c.amvr_four, amvr == Amvr::FourSamples)? {
        Amvr::FourSamples
    } else {
        Amvr::Integer
    })
}

/// Bit lengths of an MVD component's magnitude (0 to 31; an MVD is within
/// ±2^17, §7.4.11.8), each a price of [`AmvpRates::component`].
const MVD_LENGTHS: usize = u32::BITS as usize;
/// Bits of the order-one exponential-Golomb tail (`abs_mvd_minus2`,
/// §9.3.3.6) of a magnitude of each bit length above 1: `length` − 2 prefix
/// ones, the zero ending them and `length` − 1 suffix bits. The first two
/// lengths (magnitudes 0 and 1) code no tail.
const MVD_TAIL_BITS: [f32; MVD_LENGTHS] = {
    let mut bits = [0.; MVD_LENGTHS];
    let mut length = 2;
    while length < MVD_LENGTHS {
        bits[length] = (2 * length - 2) as f32;
        length += 1;
    }
    bits
};

/// Estimated bits of AMVP motion syntax at one state of the contexts,
/// which are read once: pricing a vector is then a table lookup per MVD
/// component. Set-up is a few vector instructions, so it pays from the
/// first vector on (each is priced against two predictors or more).
#[derive(Debug)]
pub(crate) struct AmvpRates {
    /// One MVD component, by the bit length of its magnitude.
    component: [f32; MVD_LENGTHS],
    /// `mvp_l0_flag`.
    mvp: [f32; 2],
    /// The bins of [`amvr_precision`] by [`Amvr`], after a nonzero MVD.
    amvr: [f32; Amvr::ALL.len()],
}

impl AmvpRates {
    #[inline]
    pub(crate) fn new(c: &Contexts) -> Self {
        let nonzero = c.mvd[0].bits(true);
        // The greater-than-one bin and the sign.
        let long = c.mvd[1].bits(true) + 1.;
        // Each sum keeps the order of the bins' own prices (f32 addition
        // does not associate, and the prices decide the streams).
        let mut component = MVD_TAIL_BITS.map(|tail| nonzero + (long + tail));
        component[0] = c.mvd[0].bits(false);
        component[1] = nonzero + (c.mvd[1].bits(false) + 1.);
        let coarse = c.amvr_flag.bits(true);
        let not_half = c.amvr_not_half.bits(true);
        Self {
            component,
            mvp: [false, true].map(|second| c.mvp.bits(second)),
            amvr: [
                c.amvr_flag.bits(false),
                coarse + (not_half + c.amvr_four.bits(false)),
                coarse + (not_half + c.amvr_four.bits(true)),
            ],
        }
    }

    /// Bits of `delta` (in steps).
    #[inline]
    fn mvd(&self, delta: [i32; 2]) -> f32 {
        // The magnitude's bit length, as the logarithm of a number that is
        // never zero: no zero test, and always inside the table.
        let [x, y] = delta.map(|d| self.component[((d.unsigned_abs() << 1) | 1).ilog2() as usize]);
        x + y
    }

    /// The cheapest way to code AMVP vector `mv` against the predictors
    /// `amvp` of its reference: its precision, predictor index and
    /// estimated bits (MVD, `mvp_l0_flag` and the AMVR bins). A coarser
    /// precision needs `mv` on its grid and a nonzero MVD (a zero MVD codes
    /// no `amvr_flag`, which means quarter samples).
    #[inline]
    pub(crate) fn vector_coding(&self, amvp: &AmvpLists, mv: Mv16) -> (Amvr, usize, f32) {
        let mut best = (Amvr::Quarter, 0, f32::INFINITY);
        for amvr in Amvr::ALL.into_iter().filter(|a| a.holds(mv)) {
            for (index, &pred) in amvp[amvr as usize].iter().enumerate() {
                let delta = mvd_of(mv, pred, amvr);
                let zero = delta == [0; 2];
                if zero && amvr != Amvr::Quarter {
                    continue;
                }
                let precision = if zero { 0. } else { self.amvr[amvr as usize] };
                let bits = self.mvd(delta) + self.mvp[index] + precision;
                if bits < best.2 {
                    best = (amvr, index, bits);
                }
            }
        }
        best
    }

    /// The cheapest way to code vectors `mvs` into both lists against each
    /// list's predictors: the precision, one for both, each list's
    /// predictor index, and the estimated bits. As [`Self::vector_coding`],
    /// a coarser precision needs a nonzero MVD, in either list.
    pub(crate) fn pair_coding(
        &self,
        amvp: &[AmvpLists; 2],
        mvs: [Mv16; 2],
    ) -> (Amvr, [usize; 2], f32) {
        let mut best = (Amvr::Quarter, [0; 2], f32::INFINITY);
        for amvr in Amvr::ALL
            .into_iter()
            .filter(|a| mvs.iter().all(|&mv| a.holds(mv)))
        {
            let mut zero = true;
            let mut mvp = [0; 2];
            let mut bits = 0.;
            for list in 0..2 {
                let priced = amvp[list][amvr as usize].map(|pred| {
                    let delta = mvd_of(mvs[list], pred, amvr);
                    (delta == [0; 2], self.mvd(delta))
                });
                let cost = [0, 1].map(|index| priced[index].1 + self.mvp[index]);
                mvp[list] = usize::from(cost[1] < cost[0]);
                zero &= priced[mvp[list]].0;
                bits += cost[mvp[list]];
            }
            if zero && amvr != Amvr::Quarter {
                continue;
            }
            if !zero {
                bits += self.amvr[amvr as usize];
            }
            if bits < best.2 {
                best = (amvr, mvp, bits);
            }
        }
        best
    }

    /// The cheapest affine AMVP coding of quarter-sample `model` against the
    /// predictors `preds`: `mvp_l0_flag`, the coded MVDs (the later control
    /// points' relative to the first, §7.4.11.7) and their estimated bits.
    pub(crate) fn affine_coding(
        &self,
        preds: &[crate::affine::Model; crate::affine_candidates::AFFINE_AMVP],
        model: &crate::affine::Model,
    ) -> (usize, [[i32; 2]; 3], f32) {
        let mut best = (0, [[0; 2]; 3], f32::INFINITY);
        for (index, pred) in preds.iter().enumerate() {
            let mut mvd = [[0; 2]; 3];
            for i in 0..model.points() {
                mvd[i] = mvd_of(model.cp[i], pred.cp[i], Amvr::Quarter);
                if i > 0 {
                    mvd[i] = [mvd[i][0] - mvd[0][0], mvd[i][1] - mvd[0][1]];
                }
            }
            let bits = mvd[..model.points()]
                .iter()
                .map(|&delta| self.mvd(delta))
                .sum::<f32>()
                + self.mvp[index];
            if bits < best.2 {
                best = (index, mvd, bits);
            }
        }
        best
    }
}

fn write_mvd(w: &mut impl Bins, c: &mut Contexts, delta: [i32; 2]) {
    for d in delta {
        put(w, &mut c.mvd[0], d != 0);
    }
    for d in delta {
        if d != 0 {
            put(w, &mut c.mvd[1], d.unsigned_abs() > 1);
        }
    }
    for d in delta {
        if d.unsigned_abs() > 1 {
            let code = d.unsigned_abs() - 2;
            let prefix = ((code >> 1) + 1).ilog2();
            put_bypass(w, (1 << prefix) - 1, prefix);
            put_bypass(w, code - (((1 << prefix) - 1) << 1), prefix + 2);
        }
        if d != 0 {
            put_bypass(w, u32::from(d < 0), 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bits of one MVD component as its bins cost them one by one
    /// (§7.3.10.10): the significance and greater-than-one bins, the sign,
    /// and the order-one exponential-Golomb tail.
    fn component_bits(c: &Contexts, d: i32) -> f32 {
        let magnitude = d.unsigned_abs();
        c.mvd[0].bits(magnitude > 0)
            + match magnitude {
                0 => 0.,
                1 => c.mvd[1].bits(false) + 1.,
                _ => {
                    let prefix = (((magnitude - 2) >> 1) + 1).ilog2();
                    c.mvd[1].bits(true) + 1. + (2 * prefix + 2) as f32
                }
            }
    }

    #[test]
    fn tabulated_mvd_prices_equal_the_bins_exactly() {
        for qp in [20, 32, 45] {
            let c = Contexts::new(qp, true);
            let rates = AmvpRates::new(&c);
            // Every small magnitude, and both sides of each longer length.
            let magnitudes = (0..300).chain((8..18).flat_map(|n| [(1 << n) - 1, 1 << n]));
            for d in magnitudes.flat_map(|m| [m, -m]) {
                for delta in [[d, 0], [0, d], [d, 5], [-1, d]] {
                    let expected: f32 = delta.map(|d| component_bits(&c, d)).iter().sum();
                    assert_eq!(rates.mvd(delta).to_bits(), expected.to_bits(), "{delta:?}");
                }
            }
            for amvr in Amvr::ALL {
                let expected = amvr_bits(&c, amvr);
                assert_eq!(rates.amvr[amvr as usize].to_bits(), expected.to_bits());
            }
        }
    }

    /// The bins of [`amvr_precision`], priced one by one.
    fn amvr_bits(c: &Contexts, amvr: Amvr) -> f32 {
        c.amvr_flag.bits(amvr != Amvr::Quarter)
            + if amvr == Amvr::Quarter {
                0.
            } else {
                c.amvr_not_half.bits(true) + c.amvr_four.bits(amvr == Amvr::FourSamples)
            }
    }
}
