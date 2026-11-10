//! H.266 §7.3.10 coding-unit and transform residual syntax.
//!
//! Binarization checked against `VVenC` `CABACWriter` (BSD-3-Clause-Clear;
//! see `THIRD_PARTY.md`). Quadtree coding units and the rectangular leaves
//! of one multi-type tree level, each one transform unit unless larger than
//! the largest transform (`transform_tree`).
use crate::{
    cabac::CabacWriter,
    coeff::Bins,
    contexts::Contexts,
    motion::{Amvr, MAX_MERGE_CANDIDATES, Predictors},
    transform_tree,
};
use nc_common::decode::Result;
use nc_encoder::Mv;

/// Backend syntax choice for an engine-selected prediction mode.
#[derive(Debug, Clone)]
pub(crate) struct Coding {
    pub mode: nc_encoder::PredictionMode,
    /// The coding unit (its luma size sets the transform units).
    pub cu: nc_encoder::Block,
    /// Levels by plane, in `transform_tree` layout.
    pub levels: [Vec<i32>; 3],
    /// `merge_idx` of a merge (or skip) CU; `None` for AMVP and intra.
    pub merge: Option<usize>,
    pub skip: bool,
    pub mvp: usize,
    /// The MVD precision of an AMVP CU.
    pub amvr: Amvr,
    pub intra_mode: u8,
    pub chroma_mode: u8,
    /// The intra sub-partitions of an intra CU (`isp.rs`), if split.
    pub isp: Option<crate::isp::Split>,
}

/// Decisions recorded during the shared walk. Like HEVC, entropy coding waits
/// until frame filtering has chosen SAO parameters, which precede each CTU.
#[derive(Debug)]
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
        predictors: crate::motion::Predictors,
        coding: Coding,
    },
}

/// Coding unit `coding`; `isp_enabled`: `sps_isp_enabled_flag`.
pub(crate) fn block(
    w: &mut CabacWriter,
    c: &mut Contexts,
    (inter, isp_enabled): (bool, bool),
    p: &crate::motion::Predictors,
    coding: &Coding,
) {
    use nc_encoder::PredictionMode;
    let &Coding {
        mode,
        cu,
        ref levels,
        merge,
        skip,
        mvp,
        amvr,
        intra_mode,
        chroma_mode,
        isp,
    } = coding;
    let intra = mode == PredictionMode::IntraDc;
    if inter {
        w.encode_bin(&mut c.skip[p.skip_ctx], skip);
        if skip {
            merge_index(w, c, merge.expect("a skip CU merges")).expect("valid merge index");
            return;
        }
        w.encode_bin(&mut c.intra[p.intra_ctx], intra);
    }
    if let PredictionMode::Inter(mv) = mode {
        w.encode_bin(&mut c.merge, merge.is_some());
        if let Some(index) = merge {
            merge_index(w, c, index).expect("valid merge index");
        } else {
            let delta = mvd(mv, p.amvp[amvr as usize][mvp], amvr);
            write_mvd(w, c, delta);
            w.encode_bin(&mut c.mvp, mvp != 0);
            if delta != [0; 2] {
                amvr_precision(w, c, amvr).expect("valid AMVR precision");
            }
            let present = levels.iter().flatten().any(|&v| v != 0);
            w.encode_bin(&mut c.root_cbf, present);
            if !present {
                return;
            }
        }
    } else {
        crate::isp::code_split(w, c, isp_enabled, &cu, isp).expect("valid ISP flags");
        crate::intra::mode(w, c, p.mpm, intra_mode, isp.is_some()).expect("valid intra mode");
        crate::chroma::code(w, c, intra_mode, chroma_mode).expect("valid chroma mode");
    }
    if let Some(split) = isp {
        isp_units(w, c, &cu, split, levels);
        return;
    }
    let count = transform_tree::count(&cu);
    let tu = transform_tree::unit_of(&cu);
    let luma_flag = intra || transform_tree::splits(&cu);
    for index in 0..count {
        let unit = std::array::from_fn(|plane| {
            let samples = tu.area() >> (2 * usize::from(plane != 0));
            transform_tree::unit_levels(&levels[plane], index, samples)
        });
        transform_unit(w, c, unit, (tu.width(), tu.height()), luma_flag);
    }
}

/// §7.3.11.10 `transform_unit`: the coded flags and residuals of one TU.
/// `luma_flag`: `tu_y_coded_flag` is coded even when both chroma flags are
/// zero (intra CUs, CUs of several TUs); otherwise it is inferred 1.
/// `size` is the TU's luma width and height.
fn transform_unit(
    w: &mut CabacWriter,
    c: &mut Contexts,
    levels: [&[i32]; 3],
    (width, height): (usize, usize),
    luma_flag: bool,
) {
    let present = levels.each_ref().map(|v| v.iter().any(|&c| c != 0));
    w.encode_bin(&mut c.cbf_cb, present[1]);
    w.encode_bin(&mut c.cbf_cr[usize::from(present[1])], present[2]);
    if luma_flag || present[1] || present[2] {
        w.encode_bin(&mut c.cbf_y, present[0]);
    }
    for (plane, level) in levels.iter().enumerate() {
        if present[plane] {
            let shift = usize::from(plane != 0);
            crate::coeff::emit_rect(
                w,
                &mut c.coeff,
                level,
                (width >> shift, height >> shift),
                shift,
            );
        }
    }
}

/// §7.3.11.8-10 the transform units of an ISP CU: one per sub-partition,
/// the CU's chroma flags and residuals with the last (§7.3.11.10 `chromaAvailable`).
fn isp_units(
    w: &mut CabacWriter,
    c: &mut Contexts,
    cu: &nc_encoder::Block,
    split: crate::isp::Split,
    levels: &[Vec<i32>; 3],
) {
    let parts = crate::isp::parts(cu, split);
    let mut coded = [false; crate::isp::PARTS];
    for (index, part) in parts.iter().enumerate() {
        let luma = transform_tree::unit_levels(&levels[0], index, part.area());
        coded[index] = luma.iter().any(|&v| v != 0);
        let last = index == crate::isp::PARTS - 1;
        let chroma = [&levels[1], &levels[2]].map(|v| last && v.iter().any(|&l| l != 0));
        if last {
            w.encode_bin(&mut c.cbf_cb, chroma[0]);
            w.encode_bin(&mut c.cbf_cr[usize::from(chroma[0])], chroma[1]);
        }
        crate::isp::code_luma_flag(w, c, index, &coded[..index], coded[index])
            .expect("a coded last sub-partition after empty ones");
        if coded[index] {
            crate::coeff::emit_rect(w, &mut c.coeff, luma, (part.width(), part.height()), 0);
        }
        for (plane, present) in chroma.into_iter().enumerate() {
            if present {
                let size = (cu.width() / 2, cu.height() / 2);
                crate::coeff::emit_rect(w, &mut c.coeff, &levels[plane + 1], size, 1);
            }
        }
    }
}

/// §7.3.10.7 `merge_idx`: truncated unary up to `MaxNumMergeCand` − 1, the
/// first bin context coded (§9.3.4.2, Table 132). With two candidates
/// (`motion::MAX_MERGE_CANDIDATES`) that first bin is the whole index.
pub(crate) fn merge_index(io: &mut impl Bins, c: &mut Contexts, index: usize) -> Result<usize> {
    debug_assert!(index < MAX_MERGE_CANDIDATES);
    Ok(usize::from(io.bin(&mut c.merge_idx, index > 0)?))
}

/// Estimated bits of [`merge_index`], without changing state.
pub(crate) fn merge_index_bits(c: &Contexts, index: usize) -> f32 {
    c.merge_idx.bits(index > 0)
}

/// The MVD of `mv` from predictor `pred` (both on `amvr`'s grid), in its
/// steps (§7.4.11.8: `MvdL0` is shifted by `AmvrShift`).
pub(crate) fn mvd(mv: Mv, pred: Mv, amvr: Amvr) -> [i32; 2] {
    let shift = amvr.shift();
    [
        (i32::from(mv.x) - i32::from(pred.x)) >> shift,
        (i32::from(mv.y) - i32::from(pred.y)) >> shift,
    ]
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

/// Estimated bits of [`amvr_precision`], without changing state.
fn amvr_bits(c: &Contexts, amvr: Amvr) -> f32 {
    c.amvr_flag.bits(amvr != Amvr::Quarter)
        + if amvr == Amvr::Quarter {
            0.
        } else {
            c.amvr_not_half.bits(true) + c.amvr_four.bits(amvr == Amvr::FourSamples)
        }
}

/// The cheapest way to code AMVP vector `mv`: its precision, predictor
/// index and estimated bits (MVD, `mvp_l0_flag` and the AMVR bins). A
/// coarser precision needs `mv` on its grid and a nonzero MVD (a zero MVD
/// codes no `amvr_flag`, which means quarter samples).
pub(crate) fn amvp_coding(c: &Contexts, p: &Predictors, mv: Mv) -> (Amvr, usize, f32) {
    let mut best = (Amvr::Quarter, 0, f32::INFINITY);
    for amvr in Amvr::ALL.into_iter().filter(|a| a.holds(mv)) {
        for (index, &pred) in p.amvp[amvr as usize].iter().enumerate() {
            let delta = mvd(mv, pred, amvr);
            let zero = delta == [0; 2];
            if zero && amvr != Amvr::Quarter {
                continue;
            }
            let bits = mvd_bits(c, delta)
                + c.mvp.bits(index != 0)
                + if zero { 0. } else { amvr_bits(c, amvr) };
            if bits < best.2 {
                best = (amvr, index, bits);
            }
        }
    }
    best
}

fn write_mvd(w: &mut CabacWriter, c: &mut Contexts, delta: [i32; 2]) {
    for d in delta {
        w.encode_bin(&mut c.mvd[0], d != 0);
    }
    for d in delta {
        if d != 0 {
            w.encode_bin(&mut c.mvd[1], d.unsigned_abs() > 1);
        }
    }
    for d in delta {
        if d.unsigned_abs() > 1 {
            let code = d.unsigned_abs() - 2;
            let prefix = ((code >> 1) + 1).ilog2();
            w.encode_bypass((1 << prefix) - 1, prefix);
            w.encode_bypass(code - (((1 << prefix) - 1) << 1), prefix + 2);
        }
        if d != 0 {
            w.encode_bypass(u32::from(d < 0), 1);
        }
    }
}

/// MVD contexts plus order-one exponential-Golomb tails of `delta` (in
/// steps), without changing state.
pub(crate) fn mvd_bits(c: &Contexts, delta: [i32; 2]) -> f32 {
    delta
        .into_iter()
        .map(|d| {
            let a = d.unsigned_abs();
            c.mvd[0].bits(a > 0)
                + if a == 0 {
                    0.
                } else {
                    c.mvd[1].bits(a > 1)
                        + 1.
                        + if a <= 1 {
                            0.
                        } else {
                            (2 * ((((a - 2) >> 1) + 1).ilog2()) + 2) as f32
                        }
                }
        })
        .sum()
}
