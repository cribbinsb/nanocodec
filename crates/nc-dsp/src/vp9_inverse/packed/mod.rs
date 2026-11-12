//! VP9 inverse transforms with eight wrapping i16 lanes per butterfly.
//! The unchanged `vp9_txfm` functions are the oracle. Like libvpx's NEON
//! and SSE kernels (BSD-3-Clause; `THIRD_PARTY.md`), rotations widen before
//! rounding and the separable passes transpose eight transforms together.
//! Unlike a saturating pack, narrowing preserves VP9's stage wrapping even
//! for arbitrary i32 input coefficients after their initial i16 truncation.

#![allow(clippy::inline_always)]

use crate::Vp9Pass;
use crate::txfm::{dct, inverse_lanes::InverseLanes};

mod adst;
#[cfg(target_arch = "x86_64")]
pub(super) mod avx2;
#[cfg(target_arch = "aarch64")]
pub(super) mod neon;
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
pub(super) mod simd128;

const LANES: usize = 8;
const COS_BITS: u32 = 14;
const COSINE: [i32; 64] = {
    let mut values = [0; 64];
    let mut i = 0;
    while i < 32 {
        values[2 * i] = crate::vp9_txfm::VP9_COSPI_64[i];
        i += 1;
    }
    values
};

/// Wide products may wrap modulo 2^32: after rounding by 14 and truncating
/// to i16, the discarded multiple is 2^18, itself a multiple of 2^16.
/// This is exact for the ADST's four-product rotations even at extremes.
trait Products: Copy {
    type Narrow: Lanes<Wide = Self>;
    fn add(self, other: Self) -> Self;
    fn sub(self, other: Self) -> Self;
    fn narrow(self) -> Self::Narrow;
    fn round14(self) -> Self::Narrow;
}

trait Lanes: InverseLanes {
    type Wide: Products<Narrow = Self>;
    fn wide(self, weight: i32) -> Self::Wide;
    fn products(w0: i32, a: Self, w1: i32, b: Self) -> Self::Wide;
    fn load_i32_wrapping(src: &[i32]) -> Self;
    fn load_i16(src: &[i16]) -> Self;
    fn store_i16(self, dst: &mut [i16]);
    fn store_shifted(self, dst: &mut [i32], shift: u32);
    /// Round by `shift` and add to the eight samples at `dst`, clipping to
    /// 8 bits.
    fn add_shifted(self, dst: &mut [u8], shift: u32);
    fn zip_lo(self, other: Self) -> Self;
    fn zip_hi(self, other: Self) -> Self;
}

#[inline(always)]
fn transpose<V: Lanes>(mut rows: [V; LANES]) -> [V; LANES] {
    for _ in 0..3 {
        let mut next = rows;
        for i in 0..LANES / 2 {
            next[2 * i] = rows[i].zip_lo(rows[i + LANES / 2]);
            next[2 * i + 1] = rows[i].zip_hi(rows[i + LANES / 2]);
        }
        rows = next;
    }
    rows
}

#[inline(always)]
fn line<V: Lanes, const N: usize>(kind: Vp9Pass, input: &[V; N], output: &mut [V; N]) {
    match (kind, N) {
        (Vp9Pass::Dct, 8) => dct::idct8(
            input.first_chunk().unwrap(),
            output.first_chunk_mut().unwrap(),
            &COSINE,
            COS_BITS,
        ),
        (Vp9Pass::Dct, 16) => dct::idct16(
            input.first_chunk().unwrap(),
            output.first_chunk_mut().unwrap(),
            &COSINE,
            COS_BITS,
        ),
        (Vp9Pass::Dct, 32) => dct::idct32(
            input.first_chunk().unwrap(),
            output.first_chunk_mut().unwrap(),
            &COSINE,
            COS_BITS,
        ),
        (Vp9Pass::Adst, 8) => adst::iadst8(
            input.first_chunk().unwrap(),
            output.first_chunk_mut().unwrap(),
        ),
        (Vp9Pass::Adst, 16) => adst::iadst16(
            input.first_chunk().unwrap(),
            output.first_chunk_mut().unwrap(),
        ),
        _ => unreachable!("validated VP9 transform size/pass"),
    }
}

/// The row pass into `temp` (i16, row-major). Rows from `nonzero_rows` on
/// hold only zero coefficients and transform to zero, so their groups of
/// eight are cleared instead of transformed.
#[inline(always)]
fn first_pass<V: Lanes, const N: usize>(
    rows: Vp9Pass,
    input: &[i32],
    nonzero_rows: usize,
    temp: &mut [i16],
) {
    for first in (0..N).step_by(LANES) {
        if first >= nonzero_rows {
            temp[first * N..(first + LANES) * N].fill(0);
            continue;
        }
        let mut x = [V::splat(0); N];
        for col in (0..N).step_by(LANES) {
            let tile =
                core::array::from_fn(|row| V::load_i32_wrapping(&input[(first + row) * N + col..]));
            x[col..col + LANES].copy_from_slice(&transpose(tile));
        }
        let mut y = x;
        line(rows, &x, &mut y);
        for col in (0..N).step_by(LANES) {
            let tile = transpose(core::array::from_fn(|i| y[col + i]));
            for (row, value) in tile.into_iter().enumerate() {
                value.store_i16(&mut temp[(first + row) * N + col..]);
            }
        }
    }
}

/// The column pass of eight columns from `col`: rows of `N` results.
#[inline(always)]
fn column_pass<V: Lanes, const N: usize>(columns: Vp9Pass, temp: &[i16], col: usize) -> [V; N] {
    let x: [V; N] = core::array::from_fn(|row| V::load_i16(&temp[row * N + col..]));
    let mut y = x;
    line(columns, &x, &mut y);
    y
}

/// Final rounding shift of the inverse transforms (`ROUND_POWER_OF_TWO`).
const fn output_shift(n: usize) -> u32 {
    if n == 8 { 5 } else { 6 }
}

#[inline(always)]
fn transform<V: Lanes, const N: usize>(
    columns: Vp9Pass,
    rows: Vp9Pass,
    input: &[i32],
    output: &mut [i32],
) {
    let input = &input[..N * N];
    let output = &mut output[..N * N];
    // Keep scratch proportional to this transform: 16×16 must not clear a
    // 32×32 buffer. Every entry is written by the first pass before reuse.
    let mut temp = [[0_i16; N]; N];
    let temp = temp.as_flattened_mut();
    first_pass::<V, N>(rows, input, N, temp);
    for col in (0..N).step_by(LANES) {
        let y = column_pass::<V, N>(columns, temp, col);
        for (row, value) in y.into_iter().enumerate() {
            value.store_shifted(&mut output[row * N + col..], output_shift(N));
        }
    }
}

/// [`transform`] added into the picture block at the start of `dst`.
#[inline(always)]
fn transform_add<V: Lanes, const N: usize>(
    (columns, rows): (Vp9Pass, Vp9Pass),
    input: &[i32],
    nonzero_rows: usize,
    dst: &mut [u8],
    dst_stride: usize,
) {
    let input = &input[..N * N];
    let mut temp = [[0_i16; N]; N];
    let temp = temp.as_flattened_mut();
    first_pass::<V, N>(rows, input, nonzero_rows, temp);
    for col in (0..N).step_by(LANES) {
        let y = column_pass::<V, N>(columns, temp, col);
        for (row, value) in y.into_iter().enumerate() {
            value.add_shifted(&mut dst[row * dst_stride + col..], output_shift(N));
        }
    }
}

#[inline(always)]
fn inverse_add<V: Lanes>(
    log2: u8,
    passes: (Vp9Pass, Vp9Pass),
    input: &[i32],
    nonzero_rows: usize,
    (dst, dst_stride): (&mut [u8], usize),
) {
    match log2 {
        3 => transform_add::<V, 8>(passes, input, nonzero_rows, dst, dst_stride),
        4 => transform_add::<V, 16>(passes, input, nonzero_rows, dst, dst_stride),
        5 => transform_add::<V, 32>(passes, input, nonzero_rows, dst, dst_stride),
        _ => unreachable!("validated VP9 transform size"),
    }
}

#[inline(always)]
fn inverse<V: Lanes>(log2: u8, columns: Vp9Pass, rows: Vp9Pass, input: &[i32], output: &mut [i32]) {
    match log2 {
        3 => transform::<V, 8>(columns, rows, input, output),
        4 => transform::<V, 16>(columns, rows, input, output),
        5 => transform::<V, 32>(columns, rows, input, output),
        _ => unreachable!("validated VP9 transform size"),
    }
}
