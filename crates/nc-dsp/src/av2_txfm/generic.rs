//! The AV2 DCTs generic over [`I32Lanes`]: each 1-D pass transforms
//! `V::LANES` lines at once, with register tile transposes between passes
//! (as `codec_txfm::generic`). The `i32` instantiation is the scalar
//! reference.
//!
//! The 1-D transforms are even/odd butterflies over [`DCT_BASIS`] ("partial
//! butterflies"), written as loops over the levels `s = 2, 4, .., N` rather
//! than one function per size: the integer matrices nest (module docs of
//! `av2_txfm`), so the result is exactly AVM's matrix product.
//!
//! The functions are `unsafe` only because `V`'s instructions need its ISA
//! (see the `simd` module docs): call them from a `#[target_feature]`
//! function of that ISA, or with the scalar `i32` lane type.

#![allow(clippy::inline_always)]
#![allow(unsafe_code)]

use core::mem::MaybeUninit;

use super::{DC_WEIGHT, DCT_BASIS, MAX_CODED_SIDE, MAX_POINTS};
use crate::codec_txfm::generic::{as_uninit, written};
use crate::simd::I32Lanes;
use crate::txfm::generic::store_pass;

/// Coded coefficients of the largest transform.
const MAX_CODED_AREA: usize = MAX_CODED_SIDE * MAX_CODED_SIDE;

/// Range of the inverse column pass output: the 8-bit residual range
/// (AVM `inv_txfm_c`: `±(1 << bd)`, upper bound exclusive).
const RESIDUAL_MIN: i32 = -256;
const RESIDUAL_MAX: i32 = 255;

/// Entry `(k, j)` (`j < N / 2`) of the `N`-point matrix.
#[inline(always)]
fn basis(points: usize, k: usize, j: usize) -> i32 {
    i32::from(DCT_BASIS[k * (MAX_POINTS / points)][j])
}

/// `N`-point inverse DCT, `y = Mᵀ c`.
///
/// After the level for size `s`, `y[..s]` holds the `s`-point inverse of the
/// even-subsampled coefficients `c[0], c[N/s], c[2N/s], ..`: the previous
/// level's `y[i]` is its even part `E`, the odd coefficients give `O`, and
/// `y[i] = E[i] + O[i]`, `y[s − 1 − i] = E[i] − O[i]` (AVM computes the same
/// sums as `a ± b` in `inv_txfm_dct2_size*_c`).
#[inline(always)]
fn inverse_dct<V: I32Lanes, const N: usize>(c: &[V; N], y: &mut [V; N]) {
    y[0] = c[0].mul_scalar(DC_WEIGHT);
    let mut points = 2;
    while points <= N {
        let step = N / points;
        for i in 0..points / 2 {
            let mut odd = c[step].mul_scalar(basis(points, 1, i));
            for k in (3..points).step_by(2) {
                odd = odd.add(c[k * step].mul_scalar(basis(points, k, i)));
            }
            let even = y[i];
            y[i] = even.add(odd);
            y[points - 1 - i] = even.sub(odd);
        }
        points *= 2;
    }
}

/// `N`-point forward DCT, `y = M x`, of which only outputs `y[..outputs]`
/// are computed (the rest are left unchanged).
///
/// The level for size `s` folds the working vector into sums
/// `x[i] + x[s − 1 − i]` (the next, half-size level's input) and differences,
/// whose products with the odd basis vectors are the outputs at odd
/// multiples of `N / s` (AVM's `a`/`b`, `c`/`d`, .. in
/// `fwd_txfm_dct2_size*_c`).
#[inline(always)]
fn forward_dct<V: I32Lanes, const N: usize>(x: &[V; N], y: &mut [V; N], outputs: usize) {
    let mut sums = *x;
    let mut differences = [V::splat(0); N];
    let mut points = N;
    while points > 1 {
        let half = points / 2;
        for i in 0..half {
            let (a, b) = (sums[i], sums[points - 1 - i]);
            sums[i] = a.add(b);
            differences[i] = a.sub(b);
        }
        let step = N / points;
        for k in (1..points).step_by(2).take_while(|&k| k * step < outputs) {
            let mut acc = differences[0].mul_scalar(basis(points, k, 0));
            for (j, &d) in differences.iter().enumerate().take(half).skip(1) {
                acc = acc.add(d.mul_scalar(basis(points, k, j)));
            }
            y[k * step] = acc;
        }
        points = half;
    }
    y[0] = sums[0].mul_scalar(DC_WEIGHT);
}

/// Inverse 2-D DCT of side `C` (AVM `inv_txfm_c` without the pixel add):
/// row-major `coeffs` (`C * C`) to the row-major residual `out` (`C * C`).
///
/// # Safety
///
/// `V`'s ISA must be available (module docs); `V::LANES <= C`.
#[inline(always)]
pub(crate) unsafe fn inverse<V: I32Lanes, const C: usize>(
    coeffs: &[i32],
    shifts: (u32, u32),
    out: &mut [i32],
) {
    let lanes = V::LANES;
    let mut x = [V::splat(0); C];
    let mut y = [V::splat(0); C];
    // The input transposed, `t[k * C + r] = coeffs[r][k]`, so that the row
    // pass is lane-parallel; clamped to 16 bits (AVM `clamp_buf`).
    let mut t = [MaybeUninit::<i32>::uninit(); MAX_CODED_AREA];
    for r0 in (0..C).step_by(lanes) {
        for k0 in (0..C).step_by(lanes) {
            for (i, lane) in x[..lanes].iter_mut().enumerate() {
                *lane = V::load(&coeffs[(r0 + i) * C + k0..]).clamp16();
            }
            V::store_transposed(&x[..lanes], &mut t[k0 * C + r0..], C);
        }
    }
    // SAFETY: every (r0, k0) tile of the C x C buffer was written above.
    let t = unsafe { written(&t, C * C) };
    // The row pass's output, row-major.
    let mut m = [MaybeUninit::<i32>::uninit(); MAX_CODED_AREA];
    for r0 in (0..C).step_by(lanes) {
        for (k, lane) in x.iter_mut().enumerate() {
            *lane = V::load(&t[k * C + r0..]);
        }
        inverse_dct(&x, &mut y);
        for lane in &mut y {
            *lane = lane.round_shift(shifts.0).clamp16();
        }
        store_pass::<V>(&y, r0, C, &mut m);
    }
    // SAFETY: rows r0..r0 + LANES of `m` were written for every r0.
    let m = unsafe { written(&m, C * C) };
    let (low, high) = (V::splat(RESIDUAL_MIN), V::splat(RESIDUAL_MAX));
    for x0 in (0..C).step_by(lanes) {
        for (r, lane) in x.iter_mut().enumerate() {
            *lane = V::load(&m[r * C + x0..]);
        }
        inverse_dct(&x, &mut y);
        for (r, lane) in y.iter().enumerate() {
            let sample = lane.round_shift(shifts.1).max(low).min(high);
            sample.store(&mut out[r * C + x0..]);
        }
    }
}

/// Inverse 64x64 DCT: the 32x32 inverse of the coded coefficients, each
/// residual sample repeated in a 2x2 square (AVM `inv_txfm_c` for sides
/// above `MAX_TX_SIZE >> 1`).
///
/// # Safety
///
/// As [`inverse`].
#[inline(always)]
pub(crate) unsafe fn inverse64<V: I32Lanes>(coeffs: &[i32], shifts: (u32, u32), out: &mut [i32]) {
    const SIDE: usize = 2 * MAX_CODED_SIDE;
    let mut coded = [0; MAX_CODED_AREA];
    // SAFETY: forwarded contract.
    unsafe { inverse::<V, MAX_CODED_SIDE>(coeffs, shifts, &mut coded) };
    let (pairs, _) = out[..SIDE * SIDE].as_chunks_mut::<{ 2 * SIDE }>();
    let (rows, _) = coded.as_chunks::<MAX_CODED_SIDE>();
    for (pair, row) in pairs.iter_mut().zip(rows) {
        let (upper, lower) = pair.split_at_mut(SIDE);
        let (samples, _) = upper.as_chunks_mut::<2>();
        for (sample, &value) in samples.iter_mut().zip(row) {
            *sample = [value; 2];
        }
        lower.copy_from_slice(upper);
    }
}

/// Forward 2-D DCT of side `N` (AVM `fwd_txfm_c`) of the residual at
/// `stride` into the row-major coded coefficients `out` (`C * C`, `C =
/// min(N, 32)`).
///
/// # Safety
///
/// `V`'s ISA must be available (module docs); `V::LANES <= C`.
#[inline(always)]
pub(crate) unsafe fn forward<V: I32Lanes, const N: usize, const C: usize>(
    residual: &[i16],
    stride: usize,
    shifts: (u32, u32),
    out: &mut [i32],
) {
    let lanes = V::LANES;
    let mut x = [V::splat(0); N];
    let mut y = [V::splat(0); N];
    // The column pass's coded outputs, column-major: `g[col * C + k]`.
    let mut g = [MaybeUninit::<i32>::uninit(); MAX_POINTS * MAX_CODED_SIDE];
    for x0 in (0..N).step_by(lanes) {
        for (r, lane) in x.iter_mut().enumerate() {
            *lane = V::load_i16(&residual[r * stride + x0..]);
        }
        forward_dct(&x, &mut y, C);
        for lane in &mut y[..C] {
            *lane = lane.round_shift(shifts.0);
        }
        store_pass::<V>(&y[..C], x0, C, &mut g);
    }
    // SAFETY: rows x0..x0 + LANES of `g` were written for every x0.
    let g = unsafe { written(&g, N * C) };
    let out = as_uninit(&mut out[..C * C]);
    for k0 in (0..C).step_by(lanes) {
        for (column, lane) in x.iter_mut().enumerate() {
            *lane = V::load(&g[column * C + k0..]);
        }
        forward_dct(&x, &mut y, C);
        for lane in &mut y[..C] {
            *lane = lane.round_shift(shifts.1);
        }
        store_pass::<V>(&y[..C], k0, C, out);
    }
}

/// Instantiates the AV2 kernels for one ISA: `$v4` lanes for 4x4, `$v`
/// otherwise.
macro_rules! av2_txfm_kernels {
    ($(#[$attr:meta])*; $v4:ty, $v:ty) => {
        use $crate::av2_txfm::generic as g;
        use $crate::av2_txfm::{Av2TxSize, Av2TxfmFns};

        /// The AV2 transform table of this ISA.
        pub(crate) fn av2_txfm_fns() -> Av2TxfmFns {
            Av2TxfmFns {
                forward: [forward4, forward8, forward16, forward32, forward64],
                inverse: [inverse4, inverse8, inverse16, inverse32, inverse64],
            }
        }

        $crate::av2_txfm::generic::av2_txfm_kernels!(@size [$(#[$attr])*]
            forward4, inverse4, $v4, Tx4, 4);
        $crate::av2_txfm::generic::av2_txfm_kernels!(@size [$(#[$attr])*]
            forward8, inverse8, $v, Tx8, 8);
        $crate::av2_txfm::generic::av2_txfm_kernels!(@size [$(#[$attr])*]
            forward16, inverse16, $v, Tx16, 16);
        $crate::av2_txfm::generic::av2_txfm_kernels!(@size [$(#[$attr])*]
            forward32, inverse32, $v, Tx32, 32);

        $(#[$attr])*
        unsafe fn forward64(residual: &[i16], stride: usize, out: &mut [i32]) {
            // SAFETY: see the module docs.
            unsafe {
                g::forward::<$v, 64, 32>(residual, stride, Av2TxSize::Tx64.forward_shifts(), out)
            }
        }

        $(#[$attr])*
        unsafe fn inverse64(coeffs: &[i32], out: &mut [i32]) {
            // SAFETY: see the module docs.
            unsafe { g::inverse64::<$v>(coeffs, Av2TxSize::Tx64.inverse_shifts(), out) }
        }
    };
    (@size [$(#[$attr:meta])*]
     $forward:ident, $inverse:ident, $lanes:ty, $size:ident, $n:literal) => {
        $(#[$attr])*
        unsafe fn $forward(residual: &[i16], stride: usize, out: &mut [i32]) {
            // SAFETY: see the module docs.
            unsafe {
                g::forward::<$lanes, $n, $n>(
                    residual, stride, Av2TxSize::$size.forward_shifts(), out,
                )
            }
        }

        $(#[$attr])*
        unsafe fn $inverse(coeffs: &[i32], out: &mut [i32]) {
            // SAFETY: see the module docs.
            unsafe { g::inverse::<$lanes, $n>(coeffs, Av2TxSize::$size.inverse_shifts(), out) }
        }
    };
}

pub(crate) use av2_txfm_kernels;
