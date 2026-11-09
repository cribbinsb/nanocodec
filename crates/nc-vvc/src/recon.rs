//! H.266 §8.4 DC prediction/PDPC and §8.7 DC-only inverse DCT-II.
//!
//! Normative arithmetic checked against `VVenC` `IntraPrediction` and Quant
//! (BSD-3-Clause-Clear; see `THIRD_PARTY.md`). Scalar Rust, no unsafe kernels.
use crate::headers::CTU_SIZE;
use nc_common::{Picture, PlaneIndex};

const INVERSE_SCALES: [i32; 6] = [40, 45, 51, 57, 64, 72];
const TRANSFORM_MIN: i32 = -32768;
const TRANSFORM_MAX: i32 = 32767;
/// Neighbours covering rounding at the two inverse-transform passes.
const DC_LEVEL_RADIUS: i32 = 2;

pub(crate) fn prediction(picture: &Picture, plane: PlaneIndex, x: usize, y: usize) -> Vec<u8> {
    let side = CTU_SIZE >> usize::from(plane != PlaneIndex::Y);
    let view = picture.plane(plane).view();
    let mut top = vec![128i32; side];
    let mut left = top.clone();
    if y > 0 {
        for (i, value) in top.iter_mut().enumerate() {
            *value = i32::from(view.row(y - 1)[x + i]);
        }
    }
    if x > 0 {
        for (i, value) in left.iter_mut().enumerate() {
            *value = i32::from(view.row(y + i)[x - 1]);
        }
    }
    if y == 0 && x > 0 {
        top.fill(left[0]);
    }
    if x == 0 && y > 0 {
        left.fill(top[0]);
    }
    let dc = (top.iter().chain(&left).sum::<i32>() + side as i32) / (2 * side as i32);
    let scale = (2 * side.ilog2() - 2) >> 2;
    let mut out = vec![0; side * side];
    for (y, (row, &l)) in out.chunks_exact_mut(side).zip(&left).enumerate() {
        let wt = 32 >> ((2 * y) >> scale).min(31);
        for (x, (sample, &t)) in row.iter_mut().zip(&top).enumerate() {
            let wl = 32 >> ((2 * x) >> scale).min(31);
            *sample = (dc + ((wl * (l - dc) + wt * (t - dc) + 32) >> 6)) as u8;
        }
    }
    out
}

/// Normative dequantization followed by two DCT-II DC passes (8-bit output).
pub(crate) fn inverse_dc(level: i32, qp: u32, log2: u32) -> i32 {
    // transformShift = 15 - bitDepth - log2(side); IQUANT_SHIFT = 6.
    let shift = log2 as i32 - 1 - (qp / 6) as i32;
    let product = level * INVERSE_SCALES[(qp % 6) as usize];
    let dequant = if shift > 0 {
        (product + (1 << (shift - 1))) >> shift
    } else {
        product << -shift
    };
    let dequant = dequant.clamp(TRANSFORM_MIN, TRANSFORM_MAX);
    let first = ((dequant * 64 + 64) >> 7).clamp(TRANSFORM_MIN, TRANSFORM_MAX);
    (first * 64 + 2048) >> 12
}

pub(crate) fn choose_level(
    source: &Picture,
    plane: PlaneIndex,
    x: usize,
    y: usize,
    pred: &[u8],
    qp: u32,
) -> i32 {
    let side = CTU_SIZE >> usize::from(plane != PlaneIndex::Y);
    let view = source.plane(plane).view();
    let sum: i32 = pred
        .chunks_exact(side)
        .enumerate()
        .map(|(dy, row)| {
            row.iter()
                .zip(&view.row(y + dy)[x..x + side])
                .map(|(&p, &s)| i32::from(s) - i32::from(p))
                .sum::<i32>()
        })
        .sum();
    let mean = f64::from(sum) / (side * side) as f64;
    // Search adjacent quantized DC levels around the analytic inverse scale.
    // This defines the restricted DC-only representation, not an early exit.
    let step = f64::from(INVERSE_SCALES[(qp % 6) as usize])
        * 2f64.powi((qp / 6) as i32 + 1 - side.ilog2() as i32)
        / 128.;
    let center = (mean / step).round() as i32;
    (center - DC_LEVEL_RADIUS..=center + DC_LEVEL_RADIUS)
        .chain(std::iter::once(0))
        .min_by_key(|&level| {
            let residual = inverse_dc(level, qp, side.ilog2());
            let distortion = pred
                .chunks_exact(side)
                .enumerate()
                .map(|(dy, row)| {
                    row.iter()
                        .zip(&view.row(y + dy)[x..x + side])
                        .map(|(&p, &s)| {
                            let error = (i32::from(p) + residual).clamp(0, 255) - i32::from(s);
                            i64::from(error) * i64::from(error)
                        })
                        .sum::<i64>()
                })
                .sum::<i64>();
            // Quantizer rounding can map several levels to identical pixels.
            // Prefer zero/smaller levels instead of coding invisible residual.
            (distortion, level.unsigned_abs())
        })
        .unwrap_or(0)
}

pub(crate) fn store(
    picture: &mut Picture,
    plane: PlaneIndex,
    x: usize,
    y: usize,
    pred: &[u8],
    level: i32,
    qp: u32,
) {
    let side = CTU_SIZE >> usize::from(plane != PlaneIndex::Y);
    let residual = inverse_dc(level, qp, side.ilog2());
    let mut view = picture.plane_mut(plane).view_mut();
    for (dy, row) in pred.chunks_exact(side).enumerate() {
        for (dst, &p) in view.row_mut(y + dy)[x..x + side].iter_mut().zip(row) {
            *dst = (i32::from(p) + residual).clamp(0, 255) as u8;
        }
    }
}
