//! Guarded eight-lane AV1 inverse DCTs for 16x16, 32x32 and 64x64 (full and
//! EOB-sparse) on NEON 16-bit lanes.
//!
//! At 8-bit depth libaom clamps every inverse stage to 16 bits (AV1
//! §7.13.3). When the L1 norm of one 1-D transform's inputs is at most
//! [`NARROW_INVERSE_L1_LIMIT`], no node of the graph can leave `i16` (proved
//! by `range_probe`), so every clamp is the identity and the graph runs
//! exactly on eight 16-bit lanes: wrapping adds, widening multiplies with a
//! rounding narrow, and rounding doubling-high multiplies for single and
//! equal weights. Each pass checks the norm of its eight transforms while
//! loading their inputs; a batch above the limit runs the libaom-exact
//! 32-bit graph instead, so the result equals the scalar reference for every
//! input. Real dequantised blocks are almost always far below the limit.
//!
//! The idea of 16-bit intermediates for 8-bit inverse transforms follows
//! dav1d (BSD-2-Clause; see `THIRD_PARTY.md`); dav1d relies on the bitstream
//! conformance range instead of a guard, so nothing here is transliterated.
//!
//! Kernel contract: see the `txfm` module docs.

#![allow(clippy::inline_always)]

use core::arch::aarch64::{
    int16x8_t, uint16x8_t, vabsq_s16, vaddq_s16, vaddw_u8, vdupq_n_s16, vdupq_n_u16, vget_low_s16,
    vld1_u8, vld1q_s16, vld1q_s32, vmaxvq_u16, vmlal_high_n_s16, vmlal_n_s16, vmull_high_n_s16,
    vmull_n_s16, vqaddq_u16, vqmovn_high_s32, vqmovn_s32, vqmovun_s16, vqrdmulhq_n_s16,
    vreinterpretq_s16_u16, vreinterpretq_u16_s16, vrshrn_high_n_s32, vrshrn_n_s32, vrshrq_n_s16,
    vst1_u8, vst1q_s16, vsubq_s16,
};
use core::mem::MaybeUninit;

use super::generic::{CODED_64, INVERSE_64_ROW_SHIFT, INVERSE_COLUMN_SHIFT, INVERSE_COS_BIT};
use super::inverse_lanes::{InverseLanes, NARROW_INVERSE_L1_LIMIT};
use super::neon_forward::transpose;
use super::{COSPI_12, dct};
use crate::simd::I32Lanes;
use crate::simd::neon::I32x4;

/// Transforms per batch: one 16-bit lane each.
const LANES: usize = 8;
/// Largest coded coefficient stride (64x64 codes only its top-left 32x32).
/// Smaller transforms use their own side length.
const COEFF_STRIDE: usize = CODED_64;
/// Rounding shift after the row pass; libaom inverse shifts for
/// 16x16, 32x32 and 64x64 are all -2.
const ROW_SHIFT: i32 = INVERSE_64_ROW_SHIFT as i32;
const COLUMN_SHIFT: i32 = INVERSE_COLUMN_SHIFT as i32;
const COS_BIT: i32 = INVERSE_COS_BIT as i32;
/// Row-pass outputs of the largest block: 32 coded rows of 64.
const ROWS_CAPACITY: usize = CODED_64 * 64;
/// `vqrdmulh` computes `(2 * a * b + 2^15) >> 16`; a weight scaled by
/// `2^(15 - COS_BIT)` turns that into libaom's `round_shift(a * w, COS_BIT)`.
const Q15_WEIGHT_SHIFT: i32 = 15 - COS_BIT;

/// Eight 16-bit lanes of one inverse pass, valid only inside the L1 limit.
#[derive(Clone, Copy)]
struct Narrow(int16x8_t);

impl Narrow {
    /// `round_shift(a * w, COS_BIT)` by widening, for any 16-bit weight.
    #[inline(always)]
    fn widening_mul_round(w: i16, a: Self) -> Self {
        // SAFETY: NEON kernels only. The products are exact in 32 bits; the
        // guard keeps the rounded result in 16 bits.
        unsafe {
            let low = vmull_n_s16(vget_low_s16(a.0), w);
            let high = vmull_high_n_s16(a.0, w);
            Self(vrshrn_high_n_s32::<COS_BIT>(
                vrshrn_n_s32::<COS_BIT>(low),
                high,
            ))
        }
    }
}

impl InverseLanes for Narrow {
    #[inline(always)]
    fn splat(value: i32) -> Self {
        // SAFETY: NEON kernels only; the graphs splat only zero.
        unsafe { Self(vdupq_n_s16(value as i16)) }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: NEON kernels only; the guard keeps the sum in 16 bits.
        unsafe { Self(vaddq_s16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: NEON kernels only; the guard keeps the difference in 16 bits.
        unsafe { Self(vsubq_s16(self.0, other.0)) }
    }

    #[inline(always)]
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, INVERSE_COS_BIT);
        // Equal-magnitude weights (the cospi[32] rotations) add or subtract
        // first: the guard keeps that pre-add in 16 bits too.
        if w0.abs() < 1 << COS_BIT {
            if w0 == w1 {
                return Self::mul_round(w0, a.add(b), bit);
            }
            if w0 == -w1 {
                return Self::mul_round(w0, a.sub(b), bit);
            }
        }
        // SAFETY: NEON kernels only. Q12 weights fit 16 bits; the widened
        // product sums are exact, and the guard keeps the rounded result in
        // 16 bits.
        unsafe {
            let low = vmlal_n_s16(
                vmull_n_s16(vget_low_s16(a.0), w0 as i16),
                vget_low_s16(b.0),
                w1 as i16,
            );
            let high = vmlal_high_n_s16(vmull_high_n_s16(a.0, w0 as i16), b.0, w1 as i16);
            Self(vrshrn_high_n_s32::<COS_BIT>(
                vrshrn_n_s32::<COS_BIT>(low),
                high,
            ))
        }
    }

    #[inline(always)]
    fn mul_round(w: i32, a: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, INVERSE_COS_BIT);
        if w.abs() < 1 << COS_BIT {
            // SAFETY: NEON kernels only. The scaled weight is not -2^15, so
            // the doubling multiply never saturates and rounds exactly as
            // libaom's round_shift.
            unsafe { Self(vqrdmulhq_n_s16(a.0, (w << Q15_WEIGHT_SHIFT) as i16)) }
        } else {
            Self::widening_mul_round(w as i16, a)
        }
    }

    /// Inside the guard every node already fits 16 bits.
    #[inline(always)]
    fn clamp16(self) -> Self {
        self
    }
}

/// The 16-, 32- or 64-point inverse graph with inputs `limit..` structurally zero.
#[inline(always)]
fn idct<V: InverseLanes, const N: usize>(x: &[V; N], y: &mut [V; N], limit: usize) {
    let (cospi, bit) = (&COSPI_12, INVERSE_COS_BIT);
    match N {
        16 => dct::idct16(
            x.as_slice().try_into().unwrap(),
            y.as_mut_slice().try_into().unwrap(),
            cospi,
            bit,
        ),
        32 => {
            let (x, y) = (
                x.as_slice().try_into().unwrap(),
                y.as_mut_slice().try_into().unwrap(),
            );
            match limit {
                8 => dct::idct32_low8(x, y, cospi, bit),
                16 => dct::idct32_low16(x, y, cospi, bit),
                _ => dct::idct32(x, y, cospi, bit),
            }
        }
        64 => {
            let (x, y) = (
                x.as_slice().try_into().unwrap(),
                y.as_mut_slice().try_into().unwrap(),
            );
            match limit {
                8 => dct::idct64_low8(x, y, cospi, bit),
                16 => dct::idct64_low16(x, y, cospi, bit),
                _ => dct::idct64_low32(x, y, cospi, bit),
            }
        }
        _ => unreachable!("inverse sizes are 16, 32 and 64"),
    }
}

/// Add `|v|` to each lane's L1 norm (saturating, so an overflowing norm
/// still exceeds the limit; `|i16::MIN|` reads correctly as unsigned).
#[inline(always)]
fn accumulate_l1(l1: uint16x8_t, v: int16x8_t) -> uint16x8_t {
    // SAFETY: NEON kernels only.
    unsafe { vqaddq_u16(l1, vreinterpretq_u16_s16(vabsq_s16(v))) }
}

#[inline(always)]
fn within_limit(l1: uint16x8_t) -> bool {
    // SAFETY: NEON kernels only.
    unsafe { vmaxvq_u16(l1) <= NARROW_INVERSE_L1_LIMIT }
}

/// The same L1 guard applies to idct16: outward-rounded Q40 intervals in
/// `range_probe` bound every graph node and equal-weight pre-add by
/// `L1 * max_coefficient + rounding_error`, below `i16::MAX` through L1 = 23277
/// (guard: 23000).
/// Both passes guard independently; saturation on input and the wide fallback
/// preserve the scalar stage clamps for coefficients outside that envelope.
#[target_feature(enable = "neon")]
pub(crate) unsafe fn inverse_16(coeffs: &[i32], dst: &mut [u8], stride: usize) {
    // SAFETY: NEON is enabled; the dispatcher checked the buffer sizes.
    unsafe { inverse::<16>(coeffs, dst, stride, 16) }
}

#[target_feature(enable = "neon")]
pub(crate) unsafe fn inverse_32(coeffs: &[i32], dst: &mut [u8], stride: usize) {
    // SAFETY: NEON is enabled; the dispatcher checked the buffer sizes.
    unsafe { inverse::<32>(coeffs, dst, stride, COEFF_STRIDE) }
}

#[target_feature(enable = "neon")]
pub(crate) unsafe fn inverse_64(coeffs: &[i32], dst: &mut [u8], stride: usize) {
    // SAFETY: NEON is enabled; the dispatcher checked the buffer sizes.
    unsafe { inverse::<64>(coeffs, dst, stride, COEFF_STRIDE) }
}

#[target_feature(enable = "neon")]
pub(crate) unsafe fn inverse_32_sparse(
    coeffs: &[i32],
    dst: &mut [u8],
    stride: usize,
    limit: usize,
) {
    // SAFETY: NEON is enabled; the dispatcher checked sizes and `limit`.
    unsafe { inverse::<32>(coeffs, dst, stride, limit) }
}

#[target_feature(enable = "neon")]
pub(crate) unsafe fn inverse_64_sparse(
    coeffs: &[i32],
    dst: &mut [u8],
    stride: usize,
    limit: usize,
) {
    // SAFETY: NEON is enabled; the dispatcher checked sizes and `limit`.
    unsafe { inverse::<64>(coeffs, dst, stride, limit) }
}

/// Inverse `N`x`N` DCT of the column-major coefficients (nonzero only in
/// the top-left `limit` square), added to `dst` with 8-bit clipping.
#[target_feature(enable = "neon")]
unsafe fn inverse<const N: usize>(coeffs: &[i32], dst: &mut [u8], stride: usize, limit: usize) {
    assert!(matches!(limit, 8 | 16 | 32));
    // Row transforms' outputs, row-major: `rows[r * N + c]`. Rows from
    // `limit` on have zero coefficients, transform to zero and are skipped.
    let mut rows = [MaybeUninit::<i16>::uninit(); ROWS_CAPACITY];
    for r0 in (0..limit).step_by(LANES) {
        // SAFETY: NEON is enabled.
        let output = unsafe { row_batch::<N>(coeffs, r0, limit) };
        for k0 in (0..N).step_by(LANES) {
            // The row graphs end in clamped stages, so their outputs fit 16
            // bits and this rounding shift equals libaom's 32-bit one.
            let tile = core::array::from_fn(|i| vrshrq_n_s16::<ROW_SHIFT>(output[k0 + i].0));
            // SAFETY: NEON is enabled; register-only transpose.
            let tile = unsafe { transpose(tile) };
            for (i, row) in tile.into_iter().enumerate() {
                let dest = &mut rows[(r0 + i) * N + k0..][..LANES];
                // SAFETY: an eight-element checked slice.
                unsafe { vst1q_s16(dest.as_mut_ptr().cast::<i16>(), row) };
            }
        }
    }
    // SAFETY: the loop above wrote rows 0..limit completely (every r0 batch
    // stores all N columns of its eight rows); only those are viewed.
    let rows = unsafe { core::slice::from_raw_parts(rows.as_ptr().cast::<i16>(), limit * N) };
    for c0 in (0..N).step_by(LANES) {
        // SAFETY: NEON is enabled; the dispatcher checked `dst` covers N rows.
        unsafe { column_batch::<N>(rows, c0, limit, dst, stride) };
    }
}

/// Row transforms of rows `r0..r0 + 8` (one per lane), before the row
/// shift. Coefficients are clamped to 16 bits on load (libaom's input clamp).
#[target_feature(enable = "neon")]
unsafe fn row_batch<const N: usize>(coeffs: &[i32], r0: usize, limit: usize) -> [Narrow; N] {
    let mut x = [Narrow::splat(0); N];
    let mut l1 = vdupq_n_u16(0);
    for (c, lane) in x[..limit].iter_mut().enumerate() {
        let src = &coeffs[c * N.min(COEFF_STRIDE) + r0..][..LANES];
        // SAFETY: an eight-element checked slice; saturating narrowing is
        // the clamp to 16 bits.
        let v = unsafe {
            vqmovn_high_s32(
                vqmovn_s32(vld1q_s32(src.as_ptr())),
                vld1q_s32(src.as_ptr().add(4)),
            )
        };
        l1 = accumulate_l1(l1, v);
        *lane = Narrow(v);
    }
    let mut y = [Narrow::splat(0); N];
    if within_limit(l1) {
        idct(&x, &mut y, limit);
    } else {
        // SAFETY: NEON is enabled.
        unsafe { wide_row_batch::<N>(coeffs, r0, limit, &mut y) };
    }
    y
}

/// [`row_batch`] above the L1 limit: libaom's clamped 32-bit graph, four
/// lanes at a time. Its outputs come from clamped stages, so narrowing them
/// is exact.
#[inline(never)]
#[target_feature(enable = "neon")]
unsafe fn wide_row_batch<const N: usize>(
    coeffs: &[i32],
    r0: usize,
    limit: usize,
    y: &mut [Narrow; N],
) {
    let mut wide = [[0_i32; LANES]; N];
    let mut x = [<I32x4 as I32Lanes>::splat(0); N];
    let mut out = x;
    for half in (0..LANES).step_by(I32x4::LANES) {
        for (c, lane) in x[..limit].iter_mut().enumerate() {
            *lane = I32Lanes::clamp16(I32x4::load(&coeffs[c * N.min(COEFF_STRIDE) + r0 + half..]));
        }
        idct(&x, &mut out, limit);
        for (k, value) in out.iter().enumerate() {
            value.store(&mut wide[k][half..]);
        }
    }
    for (lane, values) in y.iter_mut().zip(&wide) {
        // SAFETY: NEON kernels only; two four-element loads of an
        // eight-element array.
        *lane = Narrow(unsafe {
            vqmovn_high_s32(
                vqmovn_s32(vld1q_s32(values.as_ptr())),
                vld1q_s32(values.as_ptr().add(4)),
            )
        });
    }
}

/// Column transforms of columns `c0..c0 + 8` (one per lane), rounded and
/// added to the prediction with 8-bit clipping.
#[target_feature(enable = "neon")]
unsafe fn column_batch<const N: usize>(
    rows: &[i16],
    c0: usize,
    limit: usize,
    dst: &mut [u8],
    stride: usize,
) {
    let mut x = [Narrow::splat(0); N];
    let mut l1 = vdupq_n_u16(0);
    for (r, lane) in x[..limit].iter_mut().enumerate() {
        let src = &rows[r * N + c0..][..LANES];
        // SAFETY: an eight-element checked slice.
        let v = unsafe { vld1q_s16(src.as_ptr()) };
        l1 = accumulate_l1(l1, v);
        *lane = Narrow(v);
    }
    if !within_limit(l1) {
        // SAFETY: NEON is enabled.
        unsafe { wide_column_batch::<N>(rows, c0, limit, dst, stride) };
        return;
    }
    let mut y = [Narrow::splat(0); N];
    idct(&x, &mut y, limit);
    for (r, value) in y.iter().enumerate() {
        let pixels = &mut dst[r * stride + c0..][..LANES];
        // SAFETY: an eight-byte checked slice. The shifted residual and the
        // pixel sum is within i16, so the wrapping unsigned add is exact;
        // the unsigned saturating narrow is the 8-bit clip.
        unsafe {
            let residual = vrshrq_n_s16::<COLUMN_SHIFT>(value.0);
            let sum = vaddw_u8(vreinterpretq_u16_s16(residual), vld1_u8(pixels.as_ptr()));
            vst1_u8(pixels.as_mut_ptr(), vqmovun_s16(vreinterpretq_s16_u16(sum)));
        }
    }
}

/// [`column_batch`] above the L1 limit: libaom's clamped 32-bit graph.
/// The row outputs are already within 16 bits (libaom's column input clamp).
#[inline(never)]
#[target_feature(enable = "neon")]
unsafe fn wide_column_batch<const N: usize>(
    rows: &[i16],
    c0: usize,
    limit: usize,
    dst: &mut [u8],
    stride: usize,
) {
    let mut x = [<I32x4 as I32Lanes>::splat(0); N];
    let mut out = x;
    for half in (0..LANES).step_by(I32x4::LANES) {
        for (r, lane) in x[..limit].iter_mut().enumerate() {
            *lane = I32x4::load_i16(&rows[r * N + c0 + half..]);
        }
        idct(&x, &mut out, limit);
        for (r, value) in out.iter().enumerate() {
            value
                .round_shift(INVERSE_COLUMN_SHIFT)
                .add_to_u8(&mut dst[r * stride + c0 + half..]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::txfm::{DctSize, scalar};

    /// Coefficients whose first row (one transform input vector) has L1
    /// norm exactly `l1`, spread over `limit` inputs with a sign pattern;
    /// the other rows are small so the column pass stays narrow.
    fn boundary_block(limit: usize, l1: i32, pattern: usize) -> Vec<i32> {
        let mut coeffs = vec![0_i32; COEFF_STRIDE * COEFF_STRIDE];
        let per_input = l1 / limit as i32;
        for c in 0..limit {
            let magnitude = per_input + i32::from(c == 0) * (l1 - per_input * limit as i32);
            let negative = match pattern {
                0 => false,
                1 => c % 2 == 1,
                2 => (c / 2) % 2 == 1,
                _ => (c * 7 + 3) % 5 < 2,
            };
            coeffs[c * COEFF_STRIDE] = if negative { -magnitude } else { magnitude };
            for r in 1..limit {
                coeffs[c * COEFF_STRIDE + r] = ((c * 31 + r * 17) % 9) as i32 - 4;
            }
        }
        coeffs
    }

    #[test]
    fn guard_boundary_matches_scalar_on_both_sides() {
        const PREDICTION: u8 = 128;
        let reference = scalar::txfm_fns();
        for n in [32, 64] {
            for limit in [8, 16, 32] {
                for l1 in [
                    i32::from(NARROW_INVERSE_L1_LIMIT),
                    i32::from(NARROW_INVERSE_L1_LIMIT) + 1,
                ] {
                    for pattern in 0..4 {
                        let coeffs = boundary_block(limit, l1, pattern);
                        let mut expected = vec![PREDICTION; n * n];
                        let mut actual = expected.clone();
                        // SAFETY: NEON is mandatory on AArch64; buffers cover
                        // the n x n block and 32x32 coefficients.
                        unsafe {
                            if n == 32 {
                                (reference.inverse_dct_add[DctSize::N32 as usize])(
                                    &coeffs,
                                    &mut expected,
                                    n,
                                );
                                inverse_32_sparse(&coeffs, &mut actual, n, limit);
                            } else {
                                (reference.inverse_dct_add_64)(&coeffs, &mut expected, n);
                                inverse_64_sparse(&coeffs, &mut actual, n, limit);
                            }
                        }
                        assert_eq!(
                            actual, expected,
                            "N{n} low{limit} l1 {l1} pattern {pattern}"
                        );
                    }
                }
            }
        }
    }
}
