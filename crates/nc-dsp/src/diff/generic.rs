//! Residual and variance kernels generic over [`I16Lanes`]: `V::LANES`
//! samples of a row per step.
//!
//! The functions are `unsafe` only because `V`'s instructions need its ISA
//! (see the `simd` module docs).

#![allow(clippy::inline_always)]

use super::{Variance, bilinear_taps};
use crate::simd::I16Lanes;

/// Rows of first-pass output the sub-pixel variance reads, for any block
/// height (`h + 1 <= 65`); scratch buffers hold `FIRST_PASS_ROWS * w` values.
pub(crate) const FIRST_PASS_ROWS: usize = 64 + 1;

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
        for c0 in (0..w).step_by(V::LANES) {
            let s = V::load_u8(&src[r * src_stride + c0..]);
            let p = V::load_u8(&pred[r * pred_stride + c0..]);
            s.sub(p).store(&mut out[r * out_stride + c0..]);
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
        for c0 in (0..w).step_by(V::LANES) {
            let d = V::load_u8(&src[r * src_stride + c0..])
                .sub(V::load_u8(&pred[r * pred_stride + c0..]));
            sum = V::acc_add(sum, d);
            sse = V::acc_add_sq(sse, d);
        }
    }
    Variance {
        sse: V::acc_sum(sse) as u32,
        sum: V::acc_sum(sum) as i32,
    }
}

/// Variance of `src` against libaom's two-pass bilinear prediction from `rf`,
/// using `first` (at least `(h + 1) * w` values) as scratch.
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
    first: &mut [i16],
) -> Variance {
    let (fx0, fx1) = bilinear_taps(x_offset);
    let (fy0, fy1) = bilinear_taps(y_offset);
    let round = V::splat(64);
    // First pass: h + 1 rows, each output at most 255 * 128 + 64 < 2^15.
    for r in 0..=h {
        let row = &rf[r * ref_stride..];
        for c0 in (0..w).step_by(V::LANES) {
            let left = V::load_u8(&row[c0..]).mul(V::splat(fx0));
            let right = V::load_u8(&row[c0 + 1..]).mul(V::splat(fx1));
            left.add(right)
                .add(round)
                .sra(7)
                .store(&mut first[r * w + c0..]);
        }
    }
    let (mut sum, mut sse) = (V::acc_zero(), V::acc_zero());
    for r in 0..h {
        for c0 in (0..w).step_by(V::LANES) {
            let upper = V::load(&first[r * w + c0..]).mul(V::splat(fy0));
            let lower = V::load(&first[(r + 1) * w + c0..]).mul(V::splat(fy1));
            let pred = upper.add(lower).add(round).sra(7);
            let diff = V::load_u8(&src[r * src_stride + c0..]).sub(pred);
            sum = V::acc_add(sum, diff);
            sse = V::acc_add_sq(sse, diff);
        }
    }
    Variance {
        sse: V::acc_sum(sse) as u32,
        sum: V::acc_sum(sum) as i32,
    }
}
