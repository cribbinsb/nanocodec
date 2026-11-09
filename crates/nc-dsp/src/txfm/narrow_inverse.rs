//! Guarded eight-lane AV1 inverse DCTs for 16x16, 32x32 and 64x64 (full and
//! EOB-sparse) on 16-bit lanes, written once over [`NarrowLanes`] (NEON in
//! `neon_inverse`, SIMD128 in `simd128_inverse`).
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
//! The same L1 guard applies to idct16: outward-rounded Q40 intervals in
//! `range_probe` bound every graph node and equal-weight pre-add by
//! `L1 * max_coefficient + rounding_error`, below `i16::MAX` through
//! L1 = 23277 (guard: 23000). Both passes guard independently; saturation on
//! input and the wide fallback preserve the scalar stage clamps for
//! coefficients outside that envelope.
//!
//! Kernel contract: see the `txfm` module docs. Only ISAs whose vector
//! features are on for the whole build (`AArch64` NEON, the SIMD128 build)
//! use these drivers, so they need no `#[target_feature]` of their own.

#![allow(clippy::inline_always)]

use core::mem::MaybeUninit;

use super::generic::{CODED_64, INVERSE_64_ROW_SHIFT, INVERSE_COLUMN_SHIFT, INVERSE_COS_BIT};
use super::inverse_lanes::InverseLanes;
#[cfg(test)]
use super::inverse_lanes::NARROW_INVERSE_L1_LIMIT;
use super::{COSPI_12, dct};
use crate::simd::I32Lanes;

/// Transforms per batch: one 16-bit lane each.
pub(super) const LANES: usize = 8;
/// Largest coded coefficient stride (64x64 codes only its top-left 32x32).
/// Smaller transforms use their own side length.
const COEFF_STRIDE: usize = CODED_64;
/// Rounding shift after the row pass; libaom inverse shifts for
/// 16x16, 32x32 and 64x64 are all -2.
pub(super) const ROW_SHIFT: u32 = INVERSE_64_ROW_SHIFT;
/// Rounding shift after the column pass.
pub(super) const COLUMN_SHIFT: u32 = INVERSE_COLUMN_SHIFT;
/// Row-pass outputs of the largest block: 32 coded rows of 64.
const ROWS_CAPACITY: usize = CODED_64 * 64;

/// Eight 16-bit lanes of one inverse pass, exact only inside the L1 limit
/// (the [`InverseLanes`] arithmetic wraps), plus the loads, stores and
/// shuffles the pass drivers need.
pub(super) trait NarrowLanes: InverseLanes {
    /// Per-lane L1 norms, saturating.
    type Norm: Copy;
    /// The libaom-exact 32-bit lanes of the fallback graph.
    type Wide: I32Lanes;
    fn norm_zero() -> Self::Norm;
    /// Add `|self|` to each lane's norm (saturating, so an overflowing norm
    /// still exceeds the limit; `|i16::MIN|` reads correctly as unsigned).
    fn accumulate_l1(self, norm: Self::Norm) -> Self::Norm;
    /// Every lane's norm is at most [`NARROW_INVERSE_L1_LIMIT`].
    fn within_limit(norm: Self::Norm) -> bool;
    /// Eight `i32` values saturated to 16 bits (libaom's input clamp).
    fn load_i32_saturating(src: &[i32; LANES]) -> Self;
    fn load_i16(src: &[i16; LANES]) -> Self;
    fn store_i16(self, dst: &mut [i16; LANES]);
    /// `round_shift(self, SHIFT)` exactly (no intermediate overflow).
    fn round_shift<const SHIFT: u32>(self) -> Self;
    /// The 8x8 transpose of eight rows.
    fn transpose(rows: [Self; LANES]) -> [Self; LANES];
    /// Add the residual `self` to eight pixels with 8-bit clipping.
    fn add_to_pixels(self, pixels: &mut [u8; LANES]);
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

/// The coefficient stride of an `N`x`N` block.
const fn coeff_stride(n: usize) -> usize {
    if n < COEFF_STRIDE { n } else { COEFF_STRIDE }
}

/// Inverse `N`x`N` DCT of the column-major coefficients (nonzero only in
/// the top-left `limit` square), added to `dst` with 8-bit clipping.
///
/// # Panics
///
/// If `limit` is not 8, 16 or 32, or a buffer is too short.
#[inline]
pub(super) fn inverse<V: NarrowLanes, const N: usize>(
    coeffs: &[i32],
    dst: &mut [u8],
    stride: usize,
    limit: usize,
) {
    assert!(matches!(limit, 8 | 16 | 32));
    // Row transforms' outputs, row-major: `rows[r * N + c]`. Rows from
    // `limit` on have zero coefficients, transform to zero and are skipped.
    let mut rows = [MaybeUninit::<i16>::uninit(); ROWS_CAPACITY];
    for r0 in (0..limit).step_by(LANES) {
        let output = row_batch::<V, N>(coeffs, r0, limit);
        for k0 in (0..N).step_by(LANES) {
            // The row graphs end in clamped stages, so their outputs fit 16
            // bits and this rounding shift equals libaom's 32-bit one.
            let mut tile = [V::splat(0); LANES];
            for (lane, value) in tile.iter_mut().zip(&output[k0..k0 + LANES]) {
                *lane = value.round_shift::<ROW_SHIFT>();
            }
            for (i, row) in V::transpose(tile).into_iter().enumerate() {
                let dest = &mut rows[(r0 + i) * N + k0..][..LANES];
                // SAFETY: `MaybeUninit<i16>` has `i16`'s layout; the slice
                // holds exactly LANES elements, all written here.
                let dest = unsafe { &mut *dest.as_mut_ptr().cast::<[i16; LANES]>() };
                row.store_i16(dest);
            }
        }
    }
    // SAFETY: the loop above wrote rows 0..limit completely (every r0 batch
    // stores all N columns of its eight rows); only those are viewed.
    let rows = unsafe { core::slice::from_raw_parts(rows.as_ptr().cast::<i16>(), limit * N) };
    for c0 in (0..N).step_by(LANES) {
        column_batch::<V, N>(rows, c0, limit, dst, stride);
    }
}

/// Row transforms of rows `r0..r0 + 8` (one per lane), before the row
/// shift. Coefficients are clamped to 16 bits on load (libaom's input clamp).
#[inline]
fn row_batch<V: NarrowLanes, const N: usize>(coeffs: &[i32], r0: usize, limit: usize) -> [V; N] {
    let mut x = [V::splat(0); N];
    let mut norm = V::norm_zero();
    for (c, lane) in x[..limit].iter_mut().enumerate() {
        let src = coeffs[c * coeff_stride(N) + r0..][..LANES]
            .try_into()
            .expect("eight coefficients");
        let v = V::load_i32_saturating(src);
        norm = v.accumulate_l1(norm);
        *lane = v;
    }
    let mut y = [V::splat(0); N];
    if V::within_limit(norm) {
        idct(&x, &mut y, limit);
    } else {
        wide_row_batch::<V, N>(coeffs, r0, limit, &mut y);
    }
    y
}

/// [`row_batch`] above the L1 limit: libaom's clamped 32-bit graph,
/// `V::Wide::LANES` lanes at a time. Its outputs come from clamped stages,
/// so narrowing them is exact.
#[inline(never)]
fn wide_row_batch<V: NarrowLanes, const N: usize>(
    coeffs: &[i32],
    r0: usize,
    limit: usize,
    y: &mut [V; N],
) {
    let mut wide = [[0_i32; LANES]; N];
    let mut x = [<V::Wide as I32Lanes>::splat(0); N];
    let mut out = x;
    for part in (0..LANES).step_by(V::Wide::LANES) {
        for (c, lane) in x[..limit].iter_mut().enumerate() {
            *lane = I32Lanes::clamp16(V::Wide::load(&coeffs[c * coeff_stride(N) + r0 + part..]));
        }
        idct(&x, &mut out, limit);
        for (k, value) in out.iter().enumerate() {
            value.store(&mut wide[k][part..]);
        }
    }
    for (lane, values) in y.iter_mut().zip(&wide) {
        *lane = V::load_i32_saturating(values);
    }
}

/// Column transforms of columns `c0..c0 + 8` (one per lane), rounded and
/// added to the prediction with 8-bit clipping.
#[inline]
fn column_batch<V: NarrowLanes, const N: usize>(
    rows: &[i16],
    c0: usize,
    limit: usize,
    dst: &mut [u8],
    stride: usize,
) {
    let mut x = [V::splat(0); N];
    let mut norm = V::norm_zero();
    for (r, lane) in x[..limit].iter_mut().enumerate() {
        let v = V::load_i16(rows[r * N + c0..][..LANES].try_into().expect("eight rows"));
        norm = v.accumulate_l1(norm);
        *lane = v;
    }
    if !V::within_limit(norm) {
        wide_column_batch::<V, N>(rows, c0, limit, dst, stride);
        return;
    }
    let mut y = [V::splat(0); N];
    idct(&x, &mut y, limit);
    for (r, value) in y.iter().enumerate() {
        let pixels = (&mut dst[r * stride + c0..][..LANES])
            .try_into()
            .expect("eight pixels");
        value.round_shift::<COLUMN_SHIFT>().add_to_pixels(pixels);
    }
}

/// [`column_batch`] above the L1 limit: libaom's clamped 32-bit graph.
/// The row outputs are already within 16 bits (libaom's column input clamp).
#[inline(never)]
fn wide_column_batch<V: NarrowLanes, const N: usize>(
    rows: &[i16],
    c0: usize,
    limit: usize,
    dst: &mut [u8],
    stride: usize,
) {
    let mut x = [<V::Wide as I32Lanes>::splat(0); N];
    let mut out = x;
    for part in (0..LANES).step_by(V::Wide::LANES) {
        for (r, lane) in x[..limit].iter_mut().enumerate() {
            *lane = V::Wide::load_i16(&rows[r * N + c0 + part..]);
        }
        idct(&x, &mut out, limit);
        for (r, value) in out.iter().enumerate() {
            value
                .round_shift(INVERSE_COLUMN_SHIFT)
                .add_to_u8(&mut dst[r * stride + c0 + part..]);
        }
    }
}

/// The guard-boundary check every ISA's tests run.
#[cfg(test)]
pub(super) mod tests {
    use super::{COEFF_STRIDE, NARROW_INVERSE_L1_LIMIT};
    use crate::txfm::{DctSize, scalar};

    /// A sparse inverse entry point: `(coeffs, dst, stride, limit)`.
    pub(in crate::txfm) type SparseInverse = unsafe fn(&[i32], &mut [u8], usize, usize);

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

    /// The 32- and 64-point sparse inverses equal the scalar reference just
    /// inside and just outside the guard.
    ///
    /// # Safety
    ///
    /// The entry points' ISA must be available.
    pub(in crate::txfm) unsafe fn assert_guard_boundary(
        inverse_32_sparse: SparseInverse,
        inverse_64_sparse: SparseInverse,
    ) {
        const PREDICTION: u8 = 128;
        let reference = scalar::txfm_fns();
        let limit_norm = i32::from(NARROW_INVERSE_L1_LIMIT);
        for n in [32, 64] {
            for limit in [8, 16, 32] {
                for l1 in [limit_norm, limit_norm + 1] {
                    for pattern in 0..4 {
                        let coeffs = boundary_block(limit, l1, pattern);
                        let mut expected = vec![PREDICTION; n * n];
                        let mut actual = expected.clone();
                        // SAFETY: the caller's ISA; buffers cover the n x n
                        // block and 32x32 coefficients.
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
