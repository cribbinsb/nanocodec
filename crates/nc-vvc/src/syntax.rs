//! H.266 §7.3.10 coding-unit and transform residual syntax.
//!
//! Binarization checked against `VVenC` `CABACWriter` (BSD-3-Clause-Clear;
//! see `THIRD_PARTY.md`). One square transform per quadtree coding unit.
use crate::{cabac::CabacWriter, contexts::Contexts};

/// Backend syntax choice for an engine-selected prediction mode.
#[derive(Debug, Clone)]
pub(crate) struct Coding {
    pub mode: nc_encoder::PredictionMode,
    pub levels: [Vec<i32>; 3],
    pub merge: bool,
    pub skip: bool,
    pub mvp: usize,
    pub intra_mode: u8,
    pub chroma_mode: u8,
}

/// Decisions recorded during the shared walk. Like HEVC, entropy coding waits
/// until frame filtering has chosen SAO parameters, which precede each CTU.
#[derive(Debug)]
pub(crate) enum Item {
    Ctu {
        x: usize,
        y: usize,
    },
    Split {
        context: usize,
        split: bool,
    },
    Leaf {
        predictors: crate::motion::Predictors,
        coding: Coding,
    },
}

pub(crate) fn block(
    w: &mut CabacWriter,
    c: &mut Contexts,
    inter: bool,
    p: &crate::motion::Predictors,
    coding: Coding,
) {
    use nc_encoder::PredictionMode;
    let Coding {
        mode,
        levels,
        merge,
        skip,
        mvp,
        intra_mode,
        chroma_mode,
    } = coding;
    let present = levels.each_ref().map(|v| v.iter().any(|&c| c != 0));
    let intra = mode == PredictionMode::IntraDc;
    if inter {
        w.encode_bin(&mut c.skip[p.skip_ctx], skip);
        if skip {
            return;
        } // sole merge candidate, no merge-index bins
        w.encode_bin(&mut c.intra[p.intra_ctx], intra);
    }
    if let PredictionMode::Inter(mv) = mode {
        w.encode_bin(&mut c.merge, merge);
        if !merge {
            write_mvd(w, c, mv, p.amvp[mvp]);
            w.encode_bin(&mut c.mvp, mvp != 0);
            let present = levels.iter().flatten().any(|&v| v != 0);
            w.encode_bin(&mut c.root_cbf, present);
            if !present {
                return;
            }
        }
    } else {
        crate::intra::mode(w, c, p.mpm, intra_mode).expect("valid intra mode");
        crate::chroma::code(w, c, intra_mode, chroma_mode).expect("valid chroma mode");
    }
    w.encode_bin(&mut c.cbf_cb, present[1]);
    w.encode_bin(&mut c.cbf_cr[usize::from(present[1])], present[2]);
    if intra || present[1] || present[2] {
        w.encode_bin(&mut c.cbf_y, present[0]);
    } // Inter TU luma CBF is inferred when both chroma CBFs are zero.
    for (plane, level) in levels.into_iter().enumerate() {
        if present[plane] {
            let coded = crate::coeff::code(
                w,
                &mut c.coeff,
                &level,
                level.len().isqrt(),
                usize::from(plane != 0),
            )
            .expect("valid encoder coefficients");
            debug_assert_eq!(coded, level, "coefficient walk");
        }
    }
}

fn write_mvd(w: &mut CabacWriter, c: &mut Contexts, mv: nc_encoder::Mv, pred: nc_encoder::Mv) {
    let delta = [
        i32::from(mv.x) - i32::from(pred.x),
        i32::from(mv.y) - i32::from(pred.y),
    ];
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

/// MVD contexts plus order-one exponential-Golomb tails, without changing state.
pub(crate) fn mvd_bits(c: &Contexts, mv: nc_encoder::Mv, pred: nc_encoder::Mv) -> f32 {
    [
        i32::from(mv.x) - i32::from(pred.x),
        i32::from(mv.y) - i32::from(pred.y),
    ]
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
