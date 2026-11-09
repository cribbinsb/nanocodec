//! H.266 §8.7 DCT-II quantization and reconstruction through shared DSP.
//!
//! Normative arithmetic checked against `VVenC` Quant
//! (BSD-3-Clause-Clear; see `THIRD_PARTY.md`). Scalar Rust, no unsafe kernels.
use nc_common::{Picture, PlaneIndex};

const INVERSE_SCALES: [i32; 6] = [40, 45, 51, 57, 64, 72];
const TRANSFORM_MIN: i32 = -32768;
const TRANSFORM_MAX: i32 = 32767;

/// DCT-II uses the existing shared DSP implementation (same integer matrix and
/// pass scaling as HEVC for 8-bit square transforms). VVC QP extends to 63.
pub(crate) fn quantize(
    dsp: &nc_dsp::Dsp,
    source: &Picture,
    plane: PlaneIndex,
    x: usize,
    y: usize,
    pred: &[u8],
    qp: u32,
) -> Vec<i32> {
    let side = pred.len().isqrt();
    let mut residual = vec![0i16; pred.len()];
    let view = source.plane(plane).view();
    for dy in 0..side {
        for dx in 0..side {
            residual[dy * side + dx] =
                i16::from(view.row(y + dy)[x + dx]) - i16::from(pred[dy * side + dx]);
        }
    }
    let tx = nc_dsp::HevcTransform::dct(side.ilog2() as u8).unwrap();
    let mut coeff = vec![0; pred.len()];
    dsp.hevc_forward(tx, &residual, side, &mut coeff);
    // Independent scalar quantization; no dependent quantization/sign hiding.
    let shift = 14 + qp / 6 + 7 - side.ilog2();
    let scale = [26214i64, 23302, 20560, 18396, 16384, 14564][(qp % 6) as usize];
    for v in &mut coeff {
        let a =
            ((i64::from(v.unsigned_abs()) * scale + (1 << (shift - 1))) >> shift).min(32767) as i32;
        *v = if *v < 0 { -a } else { a };
    }
    coeff
}

pub(crate) fn inverse(dsp: &nc_dsp::Dsp, levels: &[i32], qp: u32) -> Vec<i32> {
    let side = levels.len().isqrt();
    let shift = side.ilog2() as i32 - 1 - (qp / 6) as i32;
    let scaled: Vec<_> = levels
        .iter()
        .map(|&level| {
            let product = i64::from(level) * i64::from(INVERSE_SCALES[(qp % 6) as usize]);
            let value = if shift > 0 {
                (product + (1 << (shift - 1))) >> shift
            } else {
                product << -shift
            };
            value.clamp(i64::from(TRANSFORM_MIN), i64::from(TRANSFORM_MAX)) as i32
        })
        .collect();
    let tx = nc_dsp::HevcTransform::dct(side.ilog2() as u8).unwrap();
    let mut residual = vec![0; levels.len()];
    dsp.hevc_inverse(tx, &scaled, &mut residual);
    residual
}

pub(crate) fn store(
    dsp: &nc_dsp::Dsp,
    picture: &mut Picture,
    plane: PlaneIndex,
    x: usize,
    y: usize,
    pred: &[u8],
    levels: &[i32],
    qp: u32,
) {
    let side = pred.len().isqrt();
    let residual = inverse(dsp, levels, qp);
    let mut view = picture.plane_mut(plane).view_mut();
    for dy in 0..side {
        for dx in 0..side {
            view.row_mut(y + dy)[x + dx] =
                (i32::from(pred[dy * side + dx]) + residual[dy * side + dx]).clamp(0, 255) as u8;
        }
    }
}
