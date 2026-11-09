//! H.266 §7.3.10 coding-unit and DC-only residual syntax.
//!
//! Binarization checked against `VVenC` `CABACWriter` (BSD-3-Clause-Clear;
//! see `THIRD_PARTY.md`). One CU/TU per CTU; no partition bins are present.
use crate::{cabac::CabacWriter, contexts::Contexts};

/// Backend syntax choice for an engine-selected prediction mode.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Coding {
    pub mode: nc_encoder::PredictionMode,
    pub levels: [i32; 3],
    pub merge: bool,
    pub skip: bool,
    pub mvp: usize,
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
    } = coding;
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
            let present = levels.iter().any(|&v| v != 0);
            w.encode_bin(&mut c.root_cbf, present);
            if !present {
                return;
            }
        }
    } else {
        w.encode_bin(&mut c.mpm, true);
        w.encode_bin(&mut c.planar, true);
        w.encode_bypass(0, 1); // DC is MPM index 1 with DC/intra or inter neighbours.
        w.encode_bin(&mut c.chroma_mode, false);
    }
    w.encode_bin(&mut c.cbf_cb, levels[1] != 0);
    w.encode_bin(&mut c.cbf_cr[usize::from(levels[1] != 0)], levels[2] != 0);
    if intra || levels[1] != 0 || levels[2] != 0 {
        w.encode_bin(&mut c.cbf_y, levels[0] != 0);
    } // Inter TU luma CBF is inferred when both chroma CBFs are zero.
    for (plane, level) in levels.into_iter().enumerate() {
        if level != 0 {
            residual(w, c, usize::from(plane != 0), level);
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

fn residual(w: &mut CabacWriter, c: &mut Contexts, channel: usize, level: i32) {
    w.encode_bin(&mut c.last_x[channel], false);
    w.encode_bin(&mut c.last_y[channel], false);
    let magnitude = level.unsigned_abs();
    w.encode_bin(&mut c.greater1[channel], magnitude > 1);
    if magnitude > 1 {
        w.encode_bin(&mut c.parity[channel], magnitude & 1 != 0);
        w.encode_bin(&mut c.greater2[channel], magnitude > 3);
        if magnitude > 3 {
            remainder(w, (magnitude - 4) >> 1);
        }
    }
    w.encode_bypass(u32::from(level < 0), 1);
}

/// §9.3.3.11: Rice parameter zero, cutoff five; the DC template is empty.
fn remainder(w: &mut CabacWriter, value: u32) {
    const CUTOFF: u32 = 5;
    if value < CUTOFF {
        w.encode_bypass((1 << (value + 1)) - 2, value + 1);
    } else {
        let code = value - CUTOFF;
        let prefix = (code + 1).ilog2();
        w.encode_bypass((1 << (prefix + CUTOFF)) - 1, prefix + CUTOFF);
        w.encode_bypass(code - ((1 << prefix) - 1), prefix + 1);
    }
}
