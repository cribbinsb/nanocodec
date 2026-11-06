//! One `I_16x16` macroblock with DC prediction: signal path and syntax.
//!
//! Signal path (per plane): predict, subtract, 4x4 core transform, separate
//! DC transform (4x4 Hadamard for luma, 2x2 for chroma), quantise, and
//! reconstruct with the normative scaling and inverse transforms (H.264
//! §8.5.2, §8.5.11), so the reconstruction is exactly what a decoder sees.
//!
//! Syntax (H.264 §7.3.5 `macroblock_layer()` for `I_16x16` with CABAC):
//! `mb_type`, `intra_chroma_pred_mode`, `mb_qp_delta`, then `residual()`:
//! luma DC, the 16 luma AC blocks (if `CodedBlockPatternLuma`), the two
//! chroma DC blocks and the eight chroma AC blocks (as `CodedBlockPatternChroma`
//! requires).

use nc_common::{Picture, PlaneIndex, PlaneView};

use crate::cabac::CabacEncoder;
use crate::predict::{chroma_dc_8x8, luma_dc_16x16};
use crate::residual::{BlockCat, write_residual_block};
use crate::tables::ZIGZAG_4X4;
use crate::transform::{Quantizer, forward_4x4, hadamard_2x2, hadamard_4x4, inverse_4x4};

/// `Intra16x16PredMode` DC (H.264 Table 8-4).
const INTRA_16X16_DC: u32 = 2;
/// `intra_chroma_pred_mode` DC (Table 7-16).
const INTRA_CHROMA_DC: u32 = 0;
/// `CodedBlockPatternLuma` of an `I_16x16` macroblock with AC coefficients:
/// all four 8x8 blocks.
const CBP_LUMA_ALL: u8 = 15;
/// `CodedBlockPatternChroma` values (§7.4.5).
const CBP_CHROMA_NONE: u8 = 0;
const CBP_CHROMA_DC: u8 = 1;
const CBP_CHROMA_AC: u8 = 2;

/// CABAC ctxIdx of the syntax elements coded here (H.264 Table 9-34, I slice).
const MB_TYPE_CTX: usize = 3;
const MB_QP_DELTA_CTX: usize = 60;
const INTRA_CHROMA_PRED_MODE_CTX: usize = 64;

/// What later macroblocks need to know about a coded one: the inputs of the
/// `coded_block_flag` context derivation (§9.3.3.1.1.9). All macroblocks are
/// `I_16x16` so far, so their `mb_type` and chroma mode contexts are implied.
#[derive(Debug, Clone, Copy, Default)]
pub struct MbInfo {
    cbp_luma: u8,
    cbp_chroma: u8,
    luma_dc_coded: bool,
    /// `coded_block_flag` of each luma AC 4x4 block, bit `by * 4 + bx`.
    luma_ac_coded: u16,
    chroma_dc_coded: [bool; 2],
    /// `coded_block_flag` of each chroma AC 4x4 block, bit `by * 2 + bx`.
    chroma_ac_coded: [u8; 2],
}

/// Quantised levels of a macroblock, in raster order within each block.
#[derive(Debug)]
pub struct MbLevels {
    /// Luma DC levels, raster over the 4x4 grid of luma blocks.
    luma_dc: [i32; 16],
    /// Luma AC levels per 4x4 block (index `by * 4 + bx`); position 0 unused.
    luma_ac: [[i32; 16]; 16],
    /// Chroma DC levels per component, raster over its 2x2 blocks.
    chroma_dc: [[i32; 4]; 2],
    /// Chroma AC levels per component and 4x4 block (index `by * 2 + bx`).
    chroma_ac: [[[i32; 16]; 4]; 2],
    cbp_luma: u8,
    cbp_chroma: u8,
}

/// Predict, transform, quantise and reconstruct the macroblock at luma
/// position `(x, y)`, writing its reconstruction into `recon`.
pub fn code_macroblock(
    source: &Picture,
    recon: &mut Picture,
    x: usize,
    y: usize,
    luma_q: Quantizer,
    chroma_q: Quantizer,
) -> MbLevels {
    let (luma_dc, mut luma_ac) = code_luma(source, recon, x, y, luma_q);
    let cbp_luma = if luma_ac.iter().flatten().any(|&c| c != 0) {
        CBP_LUMA_ALL
    } else {
        0
    };
    if cbp_luma == 0 {
        luma_ac = [[0; 16]; 16];
    }
    reconstruct_luma(recon, x, y, luma_q, &luma_dc, &luma_ac);

    let mut chroma_dc = [[0; 4]; 2];
    let mut chroma_ac = [[[0; 16]; 4]; 2];
    let mut chroma_pred = [[0u8; 4]; 2];
    for (c, plane) in [PlaneIndex::U, PlaneIndex::V].into_iter().enumerate() {
        (chroma_pred[c], chroma_dc[c], chroma_ac[c]) =
            transform_chroma(source, recon, plane, x / 2, y / 2, chroma_q);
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
    for (c, plane) in [PlaneIndex::U, PlaneIndex::V].into_iter().enumerate() {
        reconstruct_chroma(
            recon,
            plane,
            x / 2,
            y / 2,
            chroma_q,
            chroma_pred[c],
            &chroma_dc[c],
            &chroma_ac[c],
        );
    }

    MbLevels {
        luma_dc,
        luma_ac,
        chroma_dc,
        chroma_ac,
        cbp_luma,
        cbp_chroma,
    }
}

/// Luma: DC prediction from `recon`, forward transforms and quantisation.
/// Returns (DC levels, AC levels); the prediction is recomputed at
/// reconstruction, which reads the same, still unchanged, neighbours.
fn code_luma(
    source: &Picture,
    recon: &Picture,
    x: usize,
    y: usize,
    q: Quantizer,
) -> ([i32; 16], [[i32; 16]; 16]) {
    let pred = i32::from(luma_dc_16x16(&recon.plane(PlaneIndex::Y).view(), x, y));
    let src = source.plane(PlaneIndex::Y).view();
    let mut coeffs = [[0i32; 16]; 16];
    for (blk, c) in coeffs.iter_mut().enumerate() {
        let (bx, by) = (x + 4 * (blk % 4), y + 4 * (blk / 4));
        *c = forward_4x4(&residual_4x4(&src, bx, by, |_| pred));
    }
    // DC: 4x4 Hadamard over the blocks' DC terms, halved (reference encoder
    // convention), quantised with one extra bit of precision.
    let dc_in: [i32; 16] = core::array::from_fn(|blk| coeffs[blk][0]);
    let dc = hadamard_4x4(&dc_in).map(|v| q.quantize_dc(v >> 1));
    let ac = coeffs
        .map(|c| core::array::from_fn(|pos| if pos == 0 { 0 } else { q.quantize(c[pos], pos) }));
    (dc, ac)
}

/// Luma reconstruction (§8.5.2): scaled DC from the inverse Hadamard,
/// per-block scaling and inverse transform, added to the DC prediction.
fn reconstruct_luma(
    recon: &mut Picture,
    x: usize,
    y: usize,
    q: Quantizer,
    dc: &[i32; 16],
    ac: &[[i32; 16]; 16],
) {
    let pred = i32::from(luma_dc_16x16(&recon.plane(PlaneIndex::Y).view(), x, y));
    let dc_scaled = q.dequantize_luma_dc(dc);
    let mut out = recon.plane_mut(PlaneIndex::Y).view_mut();
    for (blk, levels) in ac.iter().enumerate() {
        let residual = inverse_4x4(&q.dequantize_4x4(levels, Some(dc_scaled[blk])));
        let (bx, by) = (x + 4 * (blk % 4), y + 4 * (blk / 4));
        for r in 0..4 {
            let row = &mut out.row_mut(by + r)[bx..bx + 4];
            for (s, &res) in row.iter_mut().zip(&residual[r * 4..r * 4 + 4]) {
                *s = (pred + res).clamp(0, 255) as u8;
            }
        }
    }
}

/// One chroma component of the 8x8 block at chroma position `(x, y)`:
/// predictors, DC levels and AC levels.
fn transform_chroma(
    source: &Picture,
    recon: &Picture,
    plane: PlaneIndex,
    x: usize,
    y: usize,
    q: Quantizer,
) -> ([u8; 4], [i32; 4], [[i32; 16]; 4]) {
    let pred = chroma_dc_8x8(&recon.plane(plane).view(), x, y);
    let src = source.plane(plane).view();
    let coeffs: [[i32; 16]; 4] = core::array::from_fn(|blk| {
        let p = i32::from(pred[blk]);
        forward_4x4(&residual_4x4(
            &src,
            x + 4 * (blk % 2),
            y + 4 * (blk / 2),
            |_| p,
        ))
    });
    let dc_in: [i32; 4] = core::array::from_fn(|blk| coeffs[blk][0]);
    let dc = hadamard_2x2(&dc_in).map(|v| q.quantize_dc(v));
    let ac = coeffs
        .map(|c| core::array::from_fn(|pos| if pos == 0 { 0 } else { q.quantize(c[pos], pos) }));
    (pred, dc, ac)
}

/// Chroma reconstruction (§8.5.11) of one component.
fn reconstruct_chroma(
    recon: &mut Picture,
    plane: PlaneIndex,
    x: usize,
    y: usize,
    q: Quantizer,
    pred: [u8; 4],
    dc: &[i32; 4],
    ac: &[[i32; 16]; 4],
) {
    let dc_scaled = q.dequantize_chroma_dc(dc);
    let mut out = recon.plane_mut(plane).view_mut();
    for (blk, levels) in ac.iter().enumerate() {
        let residual = inverse_4x4(&q.dequantize_4x4(levels, Some(dc_scaled[blk])));
        let (bx, by) = (x + 4 * (blk % 2), y + 4 * (blk / 2));
        let p = i32::from(pred[blk]);
        for r in 0..4 {
            let row = &mut out.row_mut(by + r)[bx..bx + 4];
            for (s, &res) in row.iter_mut().zip(&residual[r * 4..r * 4 + 4]) {
                *s = (p + res).clamp(0, 255) as u8;
            }
        }
    }
}

/// Source minus prediction for the 4x4 block at `(x, y)`.
fn residual_4x4(src: &PlaneView<'_>, x: usize, y: usize, pred: impl Fn(usize) -> i32) -> [i32; 16] {
    core::array::from_fn(|i| {
        let (r, c) = (i / 4, i % 4);
        i32::from(src.row(y + r)[x + c]) - pred(i)
    })
}

/// Neighbouring macroblocks, `None` where unavailable (outside the picture).
#[derive(Debug, Clone, Copy)]
pub struct Neighbours<'a> {
    /// Macroblock A (left).
    pub left: Option<&'a MbInfo>,
    /// Macroblock B (above).
    pub above: Option<&'a MbInfo>,
}

/// Write the macroblock's syntax and return what its neighbours will need.
pub fn write_macroblock(cabac: &mut CabacEncoder, levels: &MbLevels, nb: Neighbours<'_>) -> MbInfo {
    write_mb_type(cabac, levels, nb);
    // intra_chroma_pred_mode (TU, cMax 3): ctxIdxInc of bin 0 counts
    // neighbours with a non-DC chroma mode; there are none.
    debug_assert_eq!(INTRA_CHROMA_DC, 0);
    cabac.encode_decision(INTRA_CHROMA_PRED_MODE_CTX, false);
    // mb_qp_delta = 0; the previous macroblock's delta is also 0, so
    // ctxIdxInc = 0 (§9.3.3.1.1.5).
    cabac.encode_decision(MB_QP_DELTA_CTX, false);

    let mut info = MbInfo {
        cbp_luma: levels.cbp_luma,
        cbp_chroma: levels.cbp_chroma,
        ..MbInfo::default()
    };
    write_luma_residual(cabac, levels, nb, &mut info);
    write_chroma_residual(cabac, levels, nb, &mut info);
    info
}

/// `mb_type` of an I slice (§9.3.2.5, Table 9-36; contexts Table 9-39).
fn write_mb_type(cabac: &mut CabacEncoder, levels: &MbLevels, nb: Neighbours<'_>) {
    // Bin 0: I_NxN (0) or not (1); ctxIdxInc counts available neighbours
    // that are not I_NxN — all coded macroblocks are I_16x16.
    let inc = usize::from(nb.left.is_some()) + usize::from(nb.above.is_some());
    cabac.encode_decision(MB_TYPE_CTX + inc, true);
    cabac.encode_terminate(false); // not I_PCM
    cabac.encode_decision(MB_TYPE_CTX + 3, levels.cbp_luma != 0);
    cabac.encode_decision(MB_TYPE_CTX + 4, levels.cbp_chroma != CBP_CHROMA_NONE);
    if levels.cbp_chroma != CBP_CHROMA_NONE {
        cabac.encode_decision(MB_TYPE_CTX + 5, levels.cbp_chroma == CBP_CHROMA_AC);
    }
    // Intra16x16PredMode as two bins, most significant first; their
    // ctxIdxInc is 6 and 7 whether or not the chroma bin above was present.
    cabac.encode_decision(MB_TYPE_CTX + 6, INTRA_16X16_DC & 2 != 0);
    cabac.encode_decision(MB_TYPE_CTX + 7, INTRA_16X16_DC & 1 != 0);
}

/// condTermFlagN for a neighbouring block (§9.3.3.1.1.9): 1 if the
/// neighbouring macroblock is unavailable (the current one is intra), else
/// the neighbour block's `coded_block_flag`, or 0 if that block is not coded
/// at all (`coded` is `None`).
fn cond_term(neighbour_mb: Option<&MbInfo>, coded: impl Fn(&MbInfo) -> Option<bool>) -> usize {
    neighbour_mb.map_or(1, |mb| usize::from(coded(mb).unwrap_or(false)))
}

fn write_luma_residual(
    cabac: &mut CabacEncoder,
    levels: &MbLevels,
    nb: Neighbours<'_>,
    info: &mut MbInfo,
) {
    let a = cond_term(nb.left, |mb| Some(mb.luma_dc_coded));
    let b = cond_term(nb.above, |mb| Some(mb.luma_dc_coded));
    let dc_scan: [i32; 16] = ZIGZAG_4X4.map(|pos| levels.luma_dc[pos]);
    info.luma_dc_coded = write_residual_block(cabac, BlockCat::LumaDc, &dc_scan, a + 2 * b);

    if levels.cbp_luma == 0 {
        return;
    }
    let neighbour_ac = |mb: &MbInfo, bx: usize, by: usize| {
        (mb.cbp_luma != 0).then(|| (mb.luma_ac_coded >> (by * 4 + bx)) & 1 != 0)
    };
    for blk_idx in 0..16 {
        let (bx, by) = luma4x4_position(blk_idx);
        let a = if bx > 0 {
            usize::from((info.luma_ac_coded >> (by * 4 + bx - 1)) & 1 != 0)
        } else {
            cond_term(nb.left, |mb| neighbour_ac(mb, 3, by))
        };
        let b = if by > 0 {
            usize::from((info.luma_ac_coded >> ((by - 1) * 4 + bx)) & 1 != 0)
        } else {
            cond_term(nb.above, |mb| neighbour_ac(mb, bx, 3))
        };
        let block = &levels.luma_ac[by * 4 + bx];
        if write_residual_block(cabac, BlockCat::LumaAc, &ac_scan(block), a + 2 * b) {
            info.luma_ac_coded |= 1 << (by * 4 + bx);
        }
    }
}

fn write_chroma_residual(
    cabac: &mut CabacEncoder,
    levels: &MbLevels,
    nb: Neighbours<'_>,
    info: &mut MbInfo,
) {
    if levels.cbp_chroma == CBP_CHROMA_NONE {
        return;
    }
    for c in 0..2 {
        let coded_dc =
            |mb: &MbInfo| (mb.cbp_chroma != CBP_CHROMA_NONE).then_some(mb.chroma_dc_coded[c]);
        let a = cond_term(nb.left, coded_dc);
        let b = cond_term(nb.above, coded_dc);
        info.chroma_dc_coded[c] =
            write_residual_block(cabac, BlockCat::ChromaDc, &levels.chroma_dc[c], a + 2 * b);
    }
    if levels.cbp_chroma != CBP_CHROMA_AC {
        return;
    }
    for c in 0..2 {
        let neighbour_ac = |mb: &MbInfo, bx: usize, by: usize| {
            (mb.cbp_chroma == CBP_CHROMA_AC)
                .then(|| (mb.chroma_ac_coded[c] >> (by * 2 + bx)) & 1 != 0)
        };
        for blk in 0..4 {
            let (bx, by) = (blk % 2, blk / 2);
            let a = if bx > 0 {
                usize::from((info.chroma_ac_coded[c] >> (by * 2)) & 1 != 0)
            } else {
                cond_term(nb.left, |mb| neighbour_ac(mb, 1, by))
            };
            let b = if by > 0 {
                usize::from((info.chroma_ac_coded[c] >> bx) & 1 != 0)
            } else {
                cond_term(nb.above, |mb| neighbour_ac(mb, bx, 1))
            };
            let block = &levels.chroma_ac[c][blk];
            if write_residual_block(cabac, BlockCat::ChromaAc, &ac_scan(block), a + 2 * b) {
                info.chroma_ac_coded[c] |= 1 << blk;
            }
        }
    }
}

/// The 15 AC levels of a raster 4x4 block in zig-zag order (scan positions
/// 1..=15; the DC is coded separately).
fn ac_scan(block: &[i32; 16]) -> [i32; 15] {
    core::array::from_fn(|i| block[ZIGZAG_4X4[i + 1]])
}

/// Position `(bx, by)` in 4x4 units of `luma4x4BlkIdx` (§6.4.3): 8x8
/// quadrants in raster order, 4x4 blocks in raster order within each.
fn luma4x4_position(blk_idx: usize) -> (usize, usize) {
    let (b8, b4) = (blk_idx / 4, blk_idx % 4);
    (2 * (b8 % 2) + b4 % 2, 2 * (b8 / 2) + b4 / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luma_block_order() {
        assert_eq!(luma4x4_position(0), (0, 0));
        assert_eq!(luma4x4_position(1), (1, 0));
        assert_eq!(luma4x4_position(2), (0, 1));
        assert_eq!(luma4x4_position(4), (2, 0));
        assert_eq!(luma4x4_position(10), (0, 3));
        assert_eq!(luma4x4_position(15), (3, 3));
    }
}
