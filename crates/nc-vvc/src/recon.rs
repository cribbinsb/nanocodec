//! H.266 §8.7 DCT-II quantization and reconstruction through shared DSP.
//!
//! Normative arithmetic checked against `VVenC` Quant
//! (BSD-3-Clause-Clear; see `THIRD_PARTY.md`). Codec control is safe Rust; arithmetic uses shared DSP dispatch.
use nc_common::{Picture, PlaneIndex, PlaneView, PlaneViewMut};
use nc_dsp::{BlockSize, VvcQuantizer};

/// Samples of the largest transform block (32x32).
const MAX_SAMPLES: usize = 32 * 32;

/// HM's intra rounding offset, in 1/512 of a step (the default of
/// `vvc.intra_rounding`, as HEVC's `hevc.intra_rounding`).
pub(crate) const INTRA_ROUNDING_512THS: f32 = 171.;
/// Inter rounding offset (the default of `vvc.inter_rounding` and
/// `vvc.chroma_inter_rounding`): HEVC's 128, which keeps the small texture
/// coefficients a wider dead zone (HM 85) drops.
pub(crate) const INTER_ROUNDING_512THS: f32 = 128.;

/// One block's forward quantiser: the plane's QP and the encoder's rounding
/// offset (1/512 of a step; 256 rounds to nearest, smaller widens the dead
/// zone). Rounding is an encoder choice; the decoder only sees `qp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Quant {
    pub(crate) qp: u32,
    pub(crate) rounding_512ths: i32,
}

/// The picture's forward quantisers by plane and prediction type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Quantizers {
    /// Luma (slice) and chroma QP.
    pub(crate) qp: [u32; 2],
    /// Intra rounding (every plane).
    pub(crate) intra_rounding: i32,
    /// Inter rounding: luma, chroma.
    pub(crate) inter_rounding: [i32; 2],
}

impl Quantizers {
    pub(crate) fn plane(&self, plane: PlaneIndex, intra: bool) -> Quant {
        let chroma = usize::from(plane != PlaneIndex::Y);
        Quant {
            qp: self.qp[chroma],
            rounding_512ths: if intra {
                self.intra_rounding
            } else {
                self.inter_rounding[chroma]
            },
        }
    }
}

#[cfg(test)]
impl Quantizers {
    /// The default dead zones at `qp`, chroma at the luma QP.
    pub(crate) fn defaults(qp: u32) -> Self {
        Self {
            qp: [qp; 2],
            intra_rounding: INTRA_ROUNDING_512THS as i32,
            inter_rounding: [INTER_ROUNDING_512THS as i32; 2],
        }
    }
}

/// DCT-II uses the existing shared DSP implementation (same integer matrix and
/// pass scaling as HEVC for 8-bit square transforms). VVC QP extends to 63.
///
/// Returns the levels in raster order, or an empty vector when every level
/// is zero (most inter blocks at our rates: nothing is allocated or kept
/// for them).
pub(crate) fn quantize(
    dsp: &nc_dsp::Dsp,
    source: &Picture,
    plane: PlaneIndex,
    x: usize,
    y: usize,
    pred: &[u8],
    quant: Quant,
) -> Vec<i32> {
    let side = pred.len().isqrt();
    let source = source
        .plane(plane)
        .region(x as isize, y as isize, side, side)
        .unwrap();
    let prediction = PlaneView::new(pred, side, side, side).unwrap();
    match pred.len() {
        16 => quantize_sized::<16>(dsp, &source, &prediction, quant),
        64 => quantize_sized::<64>(dsp, &source, &prediction, quant),
        256 => quantize_sized::<256>(dsp, &source, &prediction, quant),
        MAX_SAMPLES => quantize_sized::<MAX_SAMPLES>(dsp, &source, &prediction, quant),
        other => unreachable!("{other} samples: not a VVC transform block"),
    }
}

/// [`quantize`] for blocks of `N` samples, residual scratch on the stack.
fn quantize_sized<const N: usize>(
    dsp: &nc_dsp::Dsp,
    source: &PlaneView<'_>,
    prediction: &PlaneView<'_>,
    quant: Quant,
) -> Vec<i32> {
    let side = N.isqrt();
    let mut residual = [0i16; N];
    dsp.residual(
        BlockSize::new(side, side).unwrap(),
        source,
        prediction,
        &mut residual,
        side,
    );
    let tx = nc_dsp::HevcTransform::dct(side.ilog2() as u8).unwrap();
    let quantizer =
        VvcQuantizer::with_rounding(quant.qp as u8, side.ilog2() as u8, quant.rounding_512ths);
    // Exact: when every coefficient provably quantises to zero the forward
    // transform stops after its first pass and the levels stay zero.
    let mut levels = [0; N];
    if !dsp.hevc_forward_unless_zero(
        tx,
        &residual,
        side,
        quantizer.largest_zero_coefficient(),
        &mut levels,
    ) {
        return Vec::new();
    }
    dsp.vvc_quantize(&mut levels, &quantizer);
    if levels.iter().all(|&level| level == 0) {
        return Vec::new();
    }
    levels.to_vec()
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
    if levels.iter().all(|&level| level == 0) {
        return; // no residual: the reconstruction is the prediction
    }
    // Scratch sized to the block: zeroing a 32x32 buffer for every 8x8
    // block cost more than the inverse transform itself.
    match levels.len() {
        16 => add_sized::<16>(dsp, prediction, levels, qp),
        64 => add_sized::<64>(dsp, prediction, levels, qp),
        256 => add_sized::<256>(dsp, prediction, levels, qp),
        MAX_SAMPLES => add_sized::<MAX_SAMPLES>(dsp, prediction, levels, qp),
        other => unreachable!("{other} levels: not a VVC transform block"),
    }
}

/// [`add`] for blocks of `N` samples: inverse scaling and transform, then
/// the residual added to the prediction.
fn add_sized<const N: usize>(
    dsp: &nc_dsp::Dsp,
    prediction: &mut PlaneViewMut<'_>,
    levels: &[i32],
    qp: u32,
) {
    let side = N.isqrt();
    let quantizer = VvcQuantizer::new(qp as u8, side.ilog2() as u8);
    let mut scaled = [0; N];
    dsp.vvc_dequantize(levels, &quantizer, &mut scaled);
    let tx = nc_dsp::HevcTransform::dct(side.ilog2() as u8).unwrap();
    let mut wide = [0; N];
    dsp.hevc_inverse(tx, &scaled, &mut wide);
    // The inverse 8-bit DCT-II stays within ±23040 even at 32x32: the
    // first pass clamps to 16 bits, then at most 32 taps of magnitude 90
    // accumulate before a 12-bit shift. This fits the shared add contract.
    let residual: [i16; N] = std::array::from_fn(|i| wide[i] as i16);
    dsp.add_residual(
        BlockSize::new(side, side).unwrap(),
        prediction,
        &residual,
        side,
    );
}
