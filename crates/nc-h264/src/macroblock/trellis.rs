//! Trellis quantization and rate trim of a macroblock's coefficients: the luma
//! 4x4 / 8x8 trellis, the rate-trim pass, and chroma AC.

use super::{
    CBP_CHROMA_AC, MB_CHROMA, MbQuantizers, Prediction, Residual, ResidualKind, all_zero,
    chroma_pattern, luma_8x8_coefficients, residual_views,
};
use crate::cabac::BitCounter;
use crate::residual::BlockCat;
use crate::residual::trellis::{BlockScale, RateModel, TrellisBlock, TrellisQuantizer};
use crate::tables::{ZIGZAG_4X4, ZIGZAG_8X8};
use nc_common::{PlaneIndex, Source};
use nc_dsp::h264_blocks_of_8x8 as blocks_of_8x8;
use nc_dsp::{Dsp, H264Quantizer};

/// What trellis quantisation (`quant.trellis`) of a macroblock's residual
/// needs besides the levels: the rate model's bin prices, λ (sample SSE per
/// bit) and the survivors per scan position.
#[derive(Clone, Copy)]
pub struct TrellisSettings<'a> {
    pub bins: &'a BitCounter<'a>,
    pub lambda: f32,
    pub max_states: usize,
    pub csf_tilt: f32,
}

/// [`TrellisSettings`] for a macroblock's luma, with the `coded_block_flag`
/// neighbours outside the macroblock.
pub struct LumaTrellis<'a> {
    pub settings: TrellisSettings<'a>,
    /// Whether the 4x4 block left of row `by` (in the left macroblock) is
    /// coded, as `condTermFlagA` (§9.3.3.1.1.9).
    pub left_coded: [bool; 4],
    /// Whether the 4x4 block above column `bx` is coded (`condTermFlagB`).
    pub above_coded: [bool; 4],
}

/// [`TrellisSettings`] for a macroblock's chroma AC, with the
/// `coded_block_flag` neighbours outside the macroblock per component.
pub struct ChromaTrellis<'a> {
    pub settings: TrellisSettings<'a>,
    /// `condTermFlagA` of row `by` of component `c` (`[c][by]`).
    pub left_coded: [[bool; 2]; 2],
    /// `condTermFlagB` of column `bx` of component `c` (`[c][bx]`).
    pub above_coded: [[bool; 2]; 2],
}

/// `ctxIdxInc` of a `coded_block_flag` (§9.3.3.1.1.9) from `condTermFlagA`
/// and `condTermFlagB`.
fn cbf_ctx_inc(left: bool, above: bool) -> usize {
    usize::from(left) + 2 * usize::from(above)
}

/// The forward quantiser of `q`'s 4x4 blocks as the trellis needs it.
pub(crate) fn scale_4x4(q: &H264Quantizer) -> BlockScale<'static> {
    let step = q.step();
    let (mf, qbits) = q.forward_scale_4x4();
    BlockScale {
        mf,
        qbits,
        step_sse: (step * step) as f32,
    }
}

/// The forward quantiser of `q`'s 8x8 blocks as the trellis needs it.
pub(crate) fn scale_8x8(q: &H264Quantizer) -> BlockScale<'static> {
    let step = q.step();
    let (mf, qbits) = q.forward_scale_8x8();
    BlockScale {
        mf,
        qbits,
        step_sse: (step * step) as f32,
    }
}

/// Trellis-quantise the coded luma blocks of an inter or `I_16x16`
/// macroblock in `out` (its 4x4, 8x8 or AC levels, after quantisation and
/// elimination), using the coefficients or residual `out` still holds,
/// and update `cbp_luma`. Blocks the plain quantiser left
/// empty stay empty; `I_16x16` DC levels keep the plain quantiser.
pub fn trellis_luma(
    dsp: &Dsp,
    out: &mut Residual,
    quantizers: &MbQuantizers,
    trellis: &LumaTrellis<'_>,
    search: &mut TrellisQuantizer,
) {
    debug_assert!(!out.kind.is_intra_nxn(), "see intra4x4 / intra8x8");
    let (luma_q, _) = quantizers.for_kind(out.kind);
    let TrellisSettings {
        bins,
        lambda,
        max_states,
        ..
    } = trellis.settings;
    if out.kind == ResidualKind::Inter8x8 {
        let scale = scale_8x8(luma_q);
        let mut scratch = [0; 64];
        for b8 in 0..4 {
            if (out.cbp_luma >> b8) & 1 == 0 {
                continue;
            }
            let coeffs =
                luma_8x8_coefficients(dsp, &out.luma_input, out.retained_8x8, b8, &mut scratch);
            let mut model = RateModel::new(bins, TrellisBlock::Luma8x8);
            let levels = &mut out.luma_8x8[b8];
            if !search.quantize(
                &mut model,
                coeffs,
                &ZIGZAG_8X8,
                (scale, lambda, max_states, trellis.settings.csf_tilt),
                levels,
            ) {
                out.cbp_luma &= !(1 << b8);
            }
        }
        return;
    }
    // I_16x16 codes the AC of every block (positions 1..16) and its DC
    // apart; inter 4x4 blocks code all sixteen positions.
    let (cat, scan) = if out.kind == ResidualKind::Intra16x16 {
        (BlockCat::LumaAc, &ZIGZAG_4X4[1..])
    } else {
        (BlockCat::Luma4x4, &ZIGZAG_4X4[..])
    };
    let scale = scale_4x4(luma_q);
    let coded = |out: &Residual, blk: usize| out.luma[blk].iter().any(|&l| l != 0);
    for b8 in 0..4 {
        if (out.cbp_luma >> b8) & 1 == 0 {
            continue;
        }
        for blk in blocks_of_8x8(b8) {
            if !coded(out, blk) {
                continue;
            }
            let (bx, by) = (blk % 4, blk / 4);
            let a = if bx > 0 {
                coded(out, blk - 1)
            } else {
                trellis.left_coded[by]
            };
            let b = if by > 0 {
                coded(out, blk - 4)
            } else {
                trellis.above_coded[bx]
            };
            let block = TrellisBlock::Small {
                cat,
                cbf_ctx_inc: cbf_ctx_inc(a, b),
            };
            let mut model = RateModel::new(bins, block);
            search.quantize(
                &mut model,
                &out.luma_input[blk],
                scan,
                (scale, lambda, max_states, trellis.settings.csf_tilt),
                &mut out.luma[blk],
            );
        }
        if out.kind != ResidualKind::Intra16x16
            && blocks_of_8x8(b8).iter().all(|&blk| !coded(out, blk))
        {
            out.cbp_luma &= !(1 << b8);
        }
    }
    // I_16x16 signals its AC for the whole macroblock or not at all.
    if out.kind == ResidualKind::Intra16x16 && all_zero(out.luma.as_flattened()) {
        out.cbp_luma = 0;
    }
}

/// The shared rate-aware trimming (`quant.rd_trim`, `nc_encoder::trim_levels`)
/// of the coded luma blocks of an inter macroblock in `out`, the cheap
/// substitute for [`trellis_luma`]: the same coefficients and
/// distortion (`Qstep²` per squared level step), λ `lambda` (sample SSE per
/// bit), a static rate estimate in place of the CABAC model. Updates
/// `cbp_luma`.
pub fn rate_trim_luma(
    dsp: &Dsp,
    out: &mut Residual,
    quantizers: &MbQuantizers,
    trim: &nc_encoder::RateTrim,
    lambda: f64,
) {
    debug_assert!(out.kind.is_inter(), "inter macroblocks only");
    let (luma_q, _) = quantizers.for_kind(out.kind);
    let step = luma_q.step();
    let step_sse = step * step;
    if out.kind == ResidualKind::Inter8x8 {
        let scale = scale_8x8(luma_q);
        let unit = 1.0 / f64::from(1_u32 << scale.qbits);
        let mut scratch = [0; 64];
        for b8 in 0..4 {
            if (out.cbp_luma >> b8) & 1 == 0 {
                continue;
            }
            let coeffs =
                luma_8x8_coefficients(dsp, &out.luma_input, out.retained_8x8, b8, &mut scratch);
            if trim_block(
                trim,
                &mut out.luma_8x8[b8],
                &ZIGZAG_8X8,
                lambda,
                |p| (i64::from(coeffs[p].unsigned_abs()) * i64::from(scale.mf[p])) as f64 * unit,
                step_sse,
            ) == 0
            {
                out.cbp_luma &= !(1 << b8);
            }
        }
        return;
    }
    let (mf, qbits) = luma_q.forward_scale_4x4();
    let unit = 1.0 / f64::from(1_u32 << qbits);
    for b8 in 0..4 {
        if (out.cbp_luma >> b8) & 1 == 0 {
            continue;
        }
        let mut any = false;
        for blk in blocks_of_8x8(b8) {
            let c = &out.luma_input[blk];
            any |= trim_block(
                trim,
                &mut out.luma[blk],
                &ZIGZAG_4X4,
                lambda,
                |p| (i64::from(c[p].unsigned_abs()) * i64::from(mf[p])) as f64 * unit,
                step_sse,
            ) != 0;
        }
        if !any {
            out.cbp_luma &= !(1 << b8);
        }
    }
}

/// [`rate_trim_luma`] on one block of `levels` coded in `scan`, whose
/// coefficient at raster `p` is `value(p)` quantiser steps (of its own
/// position under a scaling list), each of squared error `step_sse`.
/// Returns the new end of block.
fn trim_block(
    trim: &nc_encoder::RateTrim,
    levels: &mut [i16],
    scan: &[usize],
    lambda: f64,
    value: impl Fn(usize) -> f64,
    step_sse: f64,
) -> usize {
    let Some(last) = scan.iter().rposition(|&p| levels[p] != 0) else {
        return 0;
    };
    nc_encoder::trim_levels(trim, levels, scan, last + 1, lambda, |p, magnitude| {
        nc_encoder::level_removal_sse(value(p), magnitude, step_sse)
    })
}

/// Trellis-quantise the coded chroma AC blocks of the macroblock at luma
/// `(x, y)` in `out`, re-deriving their coefficients from `source` and
/// `pred`, and update `cbp_chroma`. Blocks the plain quantiser left empty
/// stay empty; the DC levels keep the plain quantiser.
pub fn trellis_chroma_ac(
    dsp: &Dsp,
    source: &Source<'_>,
    pred: &Prediction,
    (x, y): (usize, usize),
    quantizers: &MbQuantizers,
    trellis: &ChromaTrellis<'_>,
    search: &mut TrellisQuantizer,
    out: &mut Residual,
) {
    if out.cbp_chroma != CBP_CHROMA_AC {
        return;
    }
    let (_, chroma_q) = quantizers.for_kind(out.kind);
    let scale = scale_4x4(chroma_q);
    let TrellisSettings {
        bins,
        lambda,
        max_states,
        ..
    } = trellis.settings;
    for (c, plane) in [PlaneIndex::U, PlaneIndex::V].into_iter().enumerate() {
        let coded = |out: &Residual, blk: usize| !all_zero(&out.chroma_ac[c][blk]);
        if (0..4).all(|blk| !coded(out, blk)) {
            continue;
        }
        let (src, pred) = residual_views(
            source.plane(plane),
            (x / 2, y / 2),
            &pred.chroma[c],
            MB_CHROMA,
        );
        let mut coeffs = [[0; 16]; 4];
        let mut scratch = [0; MB_CHROMA * MB_CHROMA];
        dsp.h264_forward_chroma_pixels(&src, &pred, &mut scratch, &mut coeffs);
        for (blk, coeffs) in coeffs.iter().enumerate() {
            if !coded(out, blk) {
                continue;
            }
            let (bx, by) = (blk % 2, blk / 2);
            let a = if bx > 0 {
                coded(out, blk - 1)
            } else {
                trellis.left_coded[c][by]
            };
            let b = if by > 0 {
                coded(out, blk - 2)
            } else {
                trellis.above_coded[c][bx]
            };
            let block = TrellisBlock::Small {
                cat: BlockCat::ChromaAc,
                cbf_ctx_inc: cbf_ctx_inc(a, b),
            };
            let mut model = RateModel::new(bins, block);
            search.quantize(
                &mut model,
                coeffs,
                &ZIGZAG_4X4[1..],
                (scale, lambda, max_states, trellis.settings.csf_tilt),
                &mut out.chroma_ac[c][blk],
            );
        }
    }
    out.cbp_chroma = chroma_pattern(out);
}
