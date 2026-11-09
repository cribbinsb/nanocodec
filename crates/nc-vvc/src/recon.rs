//! H.266 §8.7 DCT-II quantization and reconstruction through shared DSP.
//!
//! Normative arithmetic checked against `VVenC` Quant
//! (BSD-3-Clause-Clear; see `THIRD_PARTY.md`). Codec control is safe Rust; arithmetic uses shared DSP dispatch.
use nc_common::{Picture, PlaneIndex, PlaneView, PlaneViewMut};
use nc_dsp::{BlockSize, VvcQuantizer};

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
    let size = BlockSize::new(side, side).unwrap();
    let source = source
        .plane(plane)
        .region(x as isize, y as isize, side, side)
        .unwrap();
    let prediction = PlaneView::new(pred, side, side, side).unwrap();
    dsp.residual(size, &source, &prediction, &mut residual, side);
    let tx = nc_dsp::HevcTransform::dct(side.ilog2() as u8).unwrap();
    let mut coeff = vec![0; pred.len()];
    dsp.hevc_forward(tx, &residual, side, &mut coeff);
    dsp.vvc_quantize(&mut coeff, &VvcQuantizer::new(qp as u8, side.ilog2() as u8));
    coeff
}

pub(crate) fn inverse(dsp: &nc_dsp::Dsp, levels: &[i32], qp: u32) -> Vec<i32> {
    let side = levels.len().isqrt();
    let mut scaled = vec![0; levels.len()];
    dsp.vvc_dequantize(
        levels,
        &VvcQuantizer::new(qp as u8, side.ilog2() as u8),
        &mut scaled,
    );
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
    let mut view = picture
        .plane_mut(plane)
        .region_mut(x as isize, y as isize, side, side)
        .unwrap();
    for row in 0..side {
        view.row_mut(row)
            .copy_from_slice(&pred[row * side..(row + 1) * side]);
    }
    add(dsp, &mut view, levels, qp);
}

/// Reconstruct a predicted block through the existing shared residual-add kernel.
pub(crate) fn add(dsp: &nc_dsp::Dsp, prediction: &mut PlaneViewMut<'_>, levels: &[i32], qp: u32) {
    let side = levels.len().isqrt();
    let residual = inverse(dsp, levels, qp);
    // The inverse 8-bit DCT-II stays within ±23040 even at 32x32: the
    // first pass clamps to 16 bits, then at most 32 taps of magnitude 90
    // accumulate before a 12-bit shift. This fits the shared add contract.
    let residual: Vec<i16> = residual.into_iter().map(|v| v as i16).collect();
    dsp.add_residual(
        BlockSize::new(side, side).unwrap(),
        prediction,
        &residual,
        side,
    );
}
