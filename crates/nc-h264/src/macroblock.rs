//! Macroblock signal path: prediction, transform, quantisation and
//! reconstruction for `I_16x16` (DC) and `P_L0_16x16` / `P_Skip`
//! macroblocks.
//!
//! Intra: 16 4x4 core transforms plus the 4x4 Hadamard of their DC terms
//! (H.264 §8.5.2). Inter: 16 plain 4x4 transforms, `CodedBlockPatternLuma`
//! per 8x8 (§8.5.12). Chroma (both): 4 transforms per component plus the
//! 2x2 DC transform (§8.5.11). Reconstruction uses the normative scaling and
//! inverse transforms, so it is exactly what a decoder sees.

use nc_common::{Picture, PlaneIndex, PlaneView};
use nc_dsp::Dsp;
use nc_encoder::Mv;

use crate::mc::{predict_chroma_8x8, predict_luma_16x16};
use crate::predict::{chroma_dc_8x8, luma_dc_16x16};
use crate::tables::ZIGZAG_4X4;
use crate::transform::{Quantizer, Rounding, forward_4x4, hadamard_2x2, hadamard_4x4, inverse_4x4};

/// `CodedBlockPatternLuma` with all four 8x8 blocks coded.
pub const CBP_LUMA_ALL: u8 = 15;
/// `CodedBlockPatternChroma` values (§7.4.5).
pub const CBP_CHROMA_NONE: u8 = 0;
pub const CBP_CHROMA_DC: u8 = 1;
pub const CBP_CHROMA_AC: u8 = 2;

/// The prediction of one macroblock.
#[derive(Debug, Clone)]
pub struct Prediction {
    /// 16x16 luma, raster.
    pub luma: [u8; 256],
    /// 8x8 Cb and Cr, raster.
    pub chroma: [[u8; 64]; 2],
}

/// Intra DC prediction from the (unfiltered) reconstruction of the current
/// picture (§8.3.3.3, §8.3.4).
pub fn predict_intra_dc(recon: &Picture, x: usize, y: usize) -> Prediction {
    let luma = luma_dc_16x16(&recon.plane(PlaneIndex::Y).view(), x, y);
    let mut chroma = [[0u8; 64]; 2];
    for (out, plane) in chroma.iter_mut().zip([PlaneIndex::U, PlaneIndex::V]) {
        let dc = chroma_dc_8x8(&recon.plane(plane).view(), x / 2, y / 2);
        for (i, v) in out.iter_mut().enumerate() {
            *v = dc[(i / 8 / 4) * 2 + (i % 8) / 4];
        }
    }
    Prediction {
        luma: [luma; 256],
        chroma,
    }
}

/// Motion-compensated prediction from `reference` (§8.4.2.2).
pub fn predict_inter(dsp: &Dsp, reference: &Picture, x: usize, y: usize, mv: Mv) -> Prediction {
    let mut luma = [0u8; 256];
    predict_luma_16x16(dsp, reference.plane(PlaneIndex::Y), x, y, mv, &mut luma);
    let mut chroma = [[0u8; 64]; 2];
    for (out, plane) in chroma.iter_mut().zip([PlaneIndex::U, PlaneIndex::V]) {
        predict_chroma_8x8(dsp, reference.plane(plane), x / 2, y / 2, mv, out);
    }
    Prediction { luma, chroma }
}

/// How the residual is coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResidualKind {
    /// `I_16x16`: separate luma DC, AC in the 4x4 blocks.
    Intra16x16,
    /// Inter: plain 4x4 luma blocks.
    Inter,
}

/// Quantised levels of a macroblock, raster order within each block.
#[derive(Debug, Clone)]
pub struct Residual {
    /// What the levels mean.
    pub kind: ResidualKind,
    /// `Intra16x16`: luma DC levels, raster over the 4x4 grid of blocks.
    pub luma_dc: [i32; 16],
    /// Luma levels per 4x4 block (index `by * 4 + bx`); position 0 unused
    /// for `Intra16x16`.
    pub luma: [[i32; 16]; 16],
    /// Chroma DC levels per component, raster over its 2x2 blocks.
    pub chroma_dc: [[i32; 4]; 2],
    /// Chroma AC levels per component and 4x4 block (index `by * 2 + bx`).
    pub chroma_ac: [[[i32; 16]; 4]; 2],
    /// `CodedBlockPatternLuma`.
    pub cbp_luma: u8,
    /// `CodedBlockPatternChroma`.
    pub cbp_chroma: u8,
}

impl Residual {
    /// True if nothing at all is coded (a `P_Skip` candidate).
    pub fn is_empty(&self) -> bool {
        self.cbp_luma == 0
            && self.cbp_chroma == CBP_CHROMA_NONE
            && self.luma_dc.iter().all(|&c| c == 0)
    }
}

/// Forward transform and quantise `source - pred` for the macroblock at
/// luma position `(x, y)`.
pub fn transform_macroblock(
    source: &Picture,
    pred: &Prediction,
    x: usize,
    y: usize,
    kind: ResidualKind,
    luma_q: Quantizer,
    chroma_q: Quantizer,
) -> Residual {
    let rounding = match kind {
        ResidualKind::Intra16x16 => Rounding::Intra,
        ResidualKind::Inter => Rounding::Inter,
    };
    let src = source.plane(PlaneIndex::Y).view();
    let coeffs: [[i32; 16]; 16] = core::array::from_fn(|blk| {
        let (bx, by) = (4 * (blk % 4), 4 * (blk / 4));
        forward_4x4(&residual_4x4(&src, x + bx, y + by, |r, c| {
            pred.luma[(by + r) * 16 + bx + c]
        }))
    });
    let quantize_block = |c: &[i32; 16], skip_dc: bool| -> [i32; 16] {
        core::array::from_fn(|pos| {
            if skip_dc && pos == 0 {
                0
            } else {
                luma_q.quantize(c[pos], pos, rounding)
            }
        })
    };

    let (luma_dc, mut luma, cbp_luma) = match kind {
        ResidualKind::Intra16x16 => {
            // DC: 4x4 Hadamard over the blocks' DC terms, halved (reference
            // encoder convention), quantised with one more bit of precision.
            let dc_in: [i32; 16] = core::array::from_fn(|blk| coeffs[blk][0]);
            let dc = hadamard_4x4(&dc_in).map(|v| luma_q.quantize_dc(v >> 1, rounding));
            let ac = coeffs.map(|c| quantize_block(&c, true));
            let any_ac = ac.iter().flatten().any(|&c| c != 0);
            (dc, ac, if any_ac { CBP_LUMA_ALL } else { 0 })
        }
        ResidualKind::Inter => {
            let mut levels = coeffs.map(|c| quantize_block(&c, false));
            let cbp = eliminate_sparse_luma(&mut levels);
            ([0; 16], levels, cbp)
        }
    };
    // Levels of 8x8 blocks that are not coded must be zero in the
    // reconstruction as well (only the Intra16x16 AC can be dropped here,
    // and only when all of it is zero anyway).
    if kind == ResidualKind::Intra16x16 && cbp_luma == 0 {
        luma = [[0; 16]; 16];
    }

    let mut chroma_dc = [[0; 4]; 2];
    let mut chroma_ac = [[[0; 16]; 4]; 2];
    for (c, plane) in [PlaneIndex::U, PlaneIndex::V].into_iter().enumerate() {
        let src = source.plane(plane).view();
        let coeffs: [[i32; 16]; 4] = core::array::from_fn(|blk| {
            let (bx, by) = (4 * (blk % 2), 4 * (blk / 2));
            forward_4x4(&residual_4x4(&src, x / 2 + bx, y / 2 + by, |r, col| {
                pred.chroma[c][(by + r) * 8 + bx + col]
            }))
        });
        let dc_in: [i32; 4] = core::array::from_fn(|blk| coeffs[blk][0]);
        chroma_dc[c] = hadamard_2x2(&dc_in).map(|v| chroma_q.quantize_dc(v, rounding));
        chroma_ac[c] = coeffs.map(|co| {
            core::array::from_fn(|pos| {
                if pos == 0 {
                    0
                } else {
                    chroma_q.quantize(co[pos], pos, rounding)
                }
            })
        });
    }
    if kind == ResidualKind::Inter {
        eliminate_sparse_chroma_ac(&mut chroma_ac);
    }
    let any_ac = chroma_ac.iter().flatten().flatten().any(|&c| c != 0);
    let any_dc = chroma_dc.iter().flatten().any(|&c| c != 0);
    let cbp_chroma = if any_ac {
        CBP_CHROMA_AC
    } else if any_dc {
        CBP_CHROMA_DC
    } else {
        CBP_CHROMA_NONE
    };

    Residual {
        kind,
        luma_dc,
        luma,
        chroma_dc,
        chroma_ac,
        cbp_luma,
        cbp_chroma,
    }
}

/// Write `pred + residual` (normative scaling and inverse transforms) into
/// `recon` for the macroblock at `(x, y)`.
pub fn reconstruct_macroblock(
    recon: &mut Picture,
    pred: &Prediction,
    x: usize,
    y: usize,
    res: &Residual,
    luma_q: Quantizer,
    chroma_q: Quantizer,
) {
    let dc =
        (res.kind == ResidualKind::Intra16x16).then(|| luma_q.dequantize_luma_dc(&res.luma_dc));
    let mut out = recon.plane_mut(PlaneIndex::Y).view_mut();
    for (blk, levels) in res.luma.iter().enumerate() {
        let residual = inverse_4x4(&luma_q.dequantize_4x4(levels, dc.map(|d| d[blk])));
        let (bx, by) = (4 * (blk % 4), 4 * (blk / 4));
        add_block(&mut out, x + bx, y + by, &residual, |r, c| {
            pred.luma[(by + r) * 16 + bx + c]
        });
    }
    for (c, plane) in [PlaneIndex::U, PlaneIndex::V].into_iter().enumerate() {
        let dc = chroma_q.dequantize_chroma_dc(&res.chroma_dc[c]);
        let mut out = recon.plane_mut(plane).view_mut();
        for (blk, levels) in res.chroma_ac[c].iter().enumerate() {
            let residual = inverse_4x4(&chroma_q.dequantize_4x4(levels, Some(dc[blk])));
            let (bx, by) = (4 * (blk % 2), 4 * (blk / 2));
            add_block(&mut out, x / 2 + bx, y / 2 + by, &residual, |r, col| {
                pred.chroma[c][(by + r) * 8 + bx + col]
            });
        }
    }
}

/// Copy the prediction into `recon` unchanged (`P_Skip`).
pub fn write_prediction(recon: &mut Picture, pred: &Prediction, x: usize, y: usize) {
    let mut out = recon.plane_mut(PlaneIndex::Y).view_mut();
    for r in 0..16 {
        out.row_mut(y + r)[x..x + 16].copy_from_slice(&pred.luma[r * 16..r * 16 + 16]);
    }
    for (c, plane) in [PlaneIndex::U, PlaneIndex::V].into_iter().enumerate() {
        let mut out = recon.plane_mut(plane).view_mut();
        for r in 0..8 {
            out.row_mut(y / 2 + r)[x / 2..x / 2 + 8]
                .copy_from_slice(&pred.chroma[c][r * 8..r * 8 + 8]);
        }
    }
}

/// Coefficient elimination thresholds of the reference encoder (JM
/// `_LUMA_COEFF_COST_`, `_LUMA_MB_COEFF_COST_`, `_CHROMA_COEFF_COST_`):
/// an inter 8x8 luma block whose levels cost less than `LUMA_8X8` is dropped,
/// all luma is dropped if the macroblock total is below `LUMA_MB`, and chroma
/// AC below `CHROMA_AC`. Sparse ±1 levels cost more bits (cbp, significance
/// map, contexts) than the distortion they remove, especially at low rates.
const ELIMINATE_LUMA_8X8: u32 = 4;
const ELIMINATE_LUMA_MB: u32 = 6;
const ELIMINATE_CHROMA_AC: u32 = 4;
/// Cost of a lone ±1 level by the number of zeros before it in scan order
/// (JM `COEFF_COST4x4`); any level beyond ±1 makes the block "expensive".
const COEFF_COST_BY_RUN: [u32; 16] = [3, 2, 2, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const EXPENSIVE_COEFF_COST: u32 = 9;

/// The elimination cost of one 4x4 block's levels (raster), skipping the
/// first `first` scan positions.
fn coefficient_cost(levels: &[i32; 16], first: usize) -> u32 {
    let mut cost = 0;
    let mut run = 0usize;
    for &pos in &ZIGZAG_4X4[first..] {
        match levels[pos].unsigned_abs() {
            0 => run += 1,
            1 => {
                cost += COEFF_COST_BY_RUN[run];
                run = 0;
            }
            _ => return EXPENSIVE_COEFF_COST,
        }
    }
    cost
}

/// Drop cheap, sparse inter luma residual (per 8x8, then the whole
/// macroblock) and return `CodedBlockPatternLuma`.
fn eliminate_sparse_luma(levels: &mut [[i32; 16]; 16]) -> u8 {
    let mut total = 0;
    for b8 in 0..4 {
        let blocks = blocks_of_8x8(b8);
        let cost: u32 = blocks
            .iter()
            .map(|&blk| coefficient_cost(&levels[blk], 0))
            .sum();
        if cost < ELIMINATE_LUMA_8X8 {
            for blk in blocks {
                levels[blk] = [0; 16];
            }
        } else {
            total += cost;
        }
    }
    if total < ELIMINATE_LUMA_MB {
        *levels = [[0; 16]; 16];
    }
    (0..4).fold(0u8, |cbp, b8| {
        let nonzero = blocks_of_8x8(b8)
            .iter()
            .any(|&blk| levels[blk].iter().any(|&c| c != 0));
        cbp | (u8::from(nonzero) << b8)
    })
}

/// Drop cheap, sparse inter chroma AC residual (both components together).
fn eliminate_sparse_chroma_ac(ac: &mut [[[i32; 16]; 4]; 2]) {
    let cost: u32 = ac
        .iter()
        .flatten()
        .map(|block| coefficient_cost(block, 1))
        .sum();
    if cost < ELIMINATE_CHROMA_AC {
        *ac = [[[0; 16]; 4]; 2];
    }
}

/// The four 4x4 blocks (`by * 4 + bx`) of 8x8 block `b8` (raster quadrants).
pub fn blocks_of_8x8(b8: usize) -> [usize; 4] {
    let (x, y) = (2 * (b8 % 2), 2 * (b8 / 2));
    [
        y * 4 + x,
        y * 4 + x + 1,
        (y + 1) * 4 + x,
        (y + 1) * 4 + x + 1,
    ]
}

/// Source minus prediction for the 4x4 block at `(x, y)`; `pred(r, c)`.
fn residual_4x4(
    src: &PlaneView<'_>,
    x: usize,
    y: usize,
    pred: impl Fn(usize, usize) -> u8,
) -> [i32; 16] {
    core::array::from_fn(|i| {
        let (r, c) = (i / 4, i % 4);
        i32::from(src.row(y + r)[x + c]) - i32::from(pred(r, c))
    })
}

fn add_block(
    out: &mut nc_common::PlaneViewMut<'_>,
    x: usize,
    y: usize,
    residual: &[i32; 16],
    pred: impl Fn(usize, usize) -> u8,
) {
    for r in 0..4 {
        let row = &mut out.row_mut(y + r)[x..x + 4];
        for (c, s) in row.iter_mut().enumerate() {
            *s = (i32::from(pred(r, c)) + residual[r * 4 + c]).clamp(0, 255) as u8;
        }
    }
}
