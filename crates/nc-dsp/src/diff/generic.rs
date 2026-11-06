//! Residual and variance kernels generic over [`I16Lanes`]: `V::LANES`
//! samples of a row per step.
//!
//! The functions are `unsafe` only because `V`'s instructions need its ISA
//! (see the `simd` module docs).

#![allow(clippy::inline_always)]

use super::{Variance, bilinear_taps};
use crate::simd::I16Lanes;

/// Most column chunks of any block: 64 samples in vectors of at least 8
/// lanes (4-lane vectors only serve 4-wide blocks).
const MAX_CHUNKS: usize = 8;

/// `src - pred` into `out`.
///
/// # Safety
///
/// `V`'s ISA must be available.
#[inline(always)]
pub(crate) unsafe fn residual<V: I16Lanes>(
    src: &[u8],
    src_stride: usize,
    pred: &[u8],
    pred_stride: usize,
    out: &mut [i16],
    out_stride: usize,
    w: usize,
    h: usize,
) {
    for r in 0..h {
        let source = &src[r * src_stride..][..w];
        let prediction = &pred[r * pred_stride..][..w];
        let difference = &mut out[r * out_stride..][..w];
        for c0 in (0..w).step_by(V::LANES) {
            V::load_u8(&source[c0..])
                .sub(V::load_u8(&prediction[c0..]))
                .store(&mut difference[c0..]);
        }
    }
}

/// `dst = clamp(dst + residual)`.
///
/// # Safety
///
/// `V`'s ISA must be available.
#[inline(always)]
pub(crate) unsafe fn add_residual<V: I16Lanes>(
    dst: &mut [u8],
    dst_stride: usize,
    residual: &[i16],
    residual_stride: usize,
    w: usize,
    h: usize,
) {
    for r in 0..h {
        for c0 in (0..w).step_by(V::LANES) {
            let d = &mut dst[r * dst_stride + c0..];
            // The 16-bit add cannot wrap for 8-bit samples plus residuals
            // within the transform range (|r| < 2^15 - 255); the saturating
            // store then clips.
            V::load_u8(d)
                .add(V::load(&residual[r * residual_stride + c0..]))
                .store_u8_sat(d);
        }
    }
}

/// Variance of `src - pred`.
///
/// # Safety
///
/// `V`'s ISA must be available.
#[inline(always)]
pub(crate) unsafe fn variance<V: I16Lanes>(
    src: &[u8],
    src_stride: usize,
    pred: &[u8],
    pred_stride: usize,
    w: usize,
    h: usize,
) -> Variance {
    let (mut sum, mut sse) = (V::acc_zero(), V::acc_zero());
    for r in 0..h {
        let source = &src[r * src_stride..][..w];
        let prediction = &pred[r * pred_stride..][..w];
        for c0 in (0..w).step_by(V::LANES) {
            let difference = V::load_u8(&source[c0..]).sub(V::load_u8(&prediction[c0..]));
            sum = V::acc_add(sum, difference);
            sse = V::acc_add_sq(sse, difference);
        }
    }
    Variance {
        sse: V::acc_sum(sse) as u32,
        sum: V::acc_sum(sum) as i32,
    }
}

/// Variance of `src` against libaom's two-pass bilinear prediction from
/// `rf`. Each column of `V::LANES` samples carries its previous first-pass
/// row in a register, so the two passes need no scratch buffer.
///
/// # Safety
///
/// `V`'s ISA must be available.
#[inline(always)]
pub(crate) unsafe fn sub_pixel_variance<V: I16Lanes>(
    rf: &[u8],
    ref_stride: usize,
    x_offset: usize,
    y_offset: usize,
    src: &[u8],
    src_stride: usize,
    w: usize,
    h: usize,
) -> Variance {
    // A zero offset's taps are (128, 0), so its pass returns its input
    // exactly: skipping it gives the same result. The fixed-stage sub-sample
    // search mostly tries positions with one zero offset.
    let block = Block {
        rf,
        ref_stride,
        src,
        src_stride,
        w,
        h,
    };
    match (x_offset, y_offset) {
        (_, 0) => block.variance::<V, true, false>(x_offset, y_offset),
        (0, _) => block.variance::<V, false, true>(x_offset, y_offset),
        _ => block.variance::<V, true, true>(x_offset, y_offset),
    }
}

/// The reference window and source block of one sub-pixel variance.
struct Block<'a> {
    rf: &'a [u8],
    ref_stride: usize,
    src: &'a [u8],
    src_stride: usize,
    w: usize,
    h: usize,
}

impl Block<'_> {
    /// [`sub_pixel_variance`] with the horizontal and vertical passes
    /// enabled or skipped (`H`, `V_PASS`); a skipped pass must have offset 0.
    #[inline(always)]
    fn variance<V: I16Lanes, const H: bool, const V_PASS: bool>(
        &self,
        x_offset: usize,
        y_offset: usize,
    ) -> Variance {
        let (w, h) = (self.w, self.h);
        let fx = bilinear_taps(x_offset);
        let (fy0, fy1) = bilinear_taps(y_offset);
        let round = V::splat(64);
        let chunks = w / V::LANES;
        // First-pass output of the previous row, per column chunk.
        let mut upper = [V::splat(0); MAX_CHUNKS];
        if V_PASS {
            let top = &self.rf[..=w];
            for (i, row) in upper.iter_mut().enumerate().take(chunks) {
                *row = first_pass::<V, H>(top, i * V::LANES, fx);
            }
        }
        let (mut sum, mut sse) = (V::acc_zero(), V::acc_zero());
        for r in 0..h {
            // Whole rows of known length, sliced once: the compiler can then
            // drop the bounds checks of every load inside them.
            let next_row = if V_PASS { r + 1 } else { r };
            let next = &self.rf[next_row * self.ref_stride..][..=w];
            let source = &self.src[r * self.src_stride..][..w];
            for (i, previous) in upper.iter_mut().enumerate().take(chunks) {
                let c0 = i * V::LANES;
                let lower = first_pass::<V, H>(next, c0, fx);
                let pred = if V_PASS {
                    previous
                        .mul(V::splat(fy0))
                        .add(lower.mul(V::splat(fy1)))
                        .add(round)
                        .sra(7)
                } else {
                    lower
                };
                let diff = V::load_u8(&source[c0..]).sub(pred);
                sum = V::acc_add(sum, diff);
                sse = V::acc_add_sq(sse, diff);
                *previous = lower;
            }
        }
        Variance {
            sse: V::acc_sum(sse) as u32,
            sum: V::acc_sum(sum) as i32,
        }
    }
}

/// The first (horizontal) pass, or the samples themselves when it is
/// skipped (an `#[inline(always)]` function, not a closure: closures do not
/// inherit the kernel's target features).
#[inline(always)]
fn first_pass<V: I16Lanes, const H: bool>(row: &[u8], c0: usize, fx: (i16, i16)) -> V {
    if H {
        bilinear_row::<V>(row, c0, fx)
    } else {
        V::load_u8(&row[c0..])
    }
}

/// libaom's first (horizontal) bilinear pass on `V::LANES` samples of a
/// row: at most `255 * 128 + 64 < 2^15`.
#[inline(always)]
fn bilinear_row<V: I16Lanes>(row: &[u8], c0: usize, (f0, f1): (i16, i16)) -> V {
    let left = V::load_u8(&row[c0..]).mul(V::splat(f0));
    let right = V::load_u8(&row[c0 + 1..]).mul(V::splat(f1));
    left.add(right).add(V::splat(64)).sra(7)
}
