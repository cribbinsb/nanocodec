//! Ice Lake low-eight AV1 inverse DCT64. The two full-width column
//! passes follow dav1d's `itx_avx512.asm` (BSD-2-Clause) while the shared
//! libaom graph retains exact rounded operations and range fallback.

use super::COSPI_12;
use super::avx2_inverse::{Narrow, inverse_64_sparse};
use super::avx512_inverse32::{add_row32, column_norm_fits};
use super::dct::idct64_low_half_scheduled;
use super::generic::INVERSE_COS_BIT;
use super::inverse_lanes::{InverseLanes, NARROW_INVERSE_L1_LIMIT};
use super::narrow_inverse::NarrowLanes;
use crate::simd::I16FilterLanes;
use crate::simd::avx512_i16::I16x32;
use core::arch::x86_64::{_mm512_castsi128_si512, _mm512_inserti32x4};

const SIDE: usize = 64;
const CODED: usize = SIDE / 2;
const LIVE: usize = 8;

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
pub(crate) unsafe fn sparse64(coeffs: &[i16], dst: &mut [u8], stride: usize, limit: usize) {
    // SAFETY: dispatch checked the coded square and destination. The
    // low-eight guard completes before any pixels are changed.
    unsafe {
        if limit != LIVE || !low8(coeffs, dst, stride) {
            inverse_64_sparse(coeffs, dst, stride, limit);
        }
    }
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn low8(coeffs: &[i16], dst: &mut [u8], stride: usize) -> bool {
    type Row = Narrow<true>;
    let coeffs = &coeffs[..CODED * CODED];
    let mut input = [Row::splat(0); SIDE];
    let mut norm = Row::norm_zero();
    for (col, value) in input[..LIVE].iter_mut().enumerate() {
        *value = Row::load_i16(&coeffs[col * CODED..]);
        norm = value.accumulate_l1(norm);
    }
    if !Row::within_limit(norm, NARROW_INVERSE_L1_LIMIT) {
        return false;
    }
    let mut rows = input;
    idct64_low_half_scheduled::<_, 8>(&input, &mut rows, &COSPI_12, INVERSE_COS_BIT, ());
    let transpose = |base: usize| {
        I16x32::transpose_groups8(core::array::from_fn(|i| {
            let col = base + i;
            let a = rows[col].round_shift::<2>().0;
            let b = rows[col + LIVE].round_shift::<2>().0;
            let c = rows[col + 2 * LIVE].round_shift::<2>().0;
            let d = rows[col + 3 * LIVE].round_shift::<2>().0;
            I16x32(_mm512_inserti32x4::<3>(
                _mm512_inserti32x4::<2>(_mm512_inserti32x4::<1>(_mm512_castsi128_si512(a), b), c),
                d,
            ))
        }))
    };
    let left = transpose(0);
    let right = transpose(CODED);
    if !column_norm_fits(left) || !column_norm_fits(right) {
        return false;
    }
    // SAFETY: each half covers 32 columns in the validated 64-pixel rows.
    unsafe {
        write_columns(&left, dst, stride);
        write_columns(&right, &mut dst[CODED..], stride);
    }
    true
}

#[inline(never)]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn write_columns(columns: &[I16x32; LIVE], dst: &mut [u8], stride: usize) {
    let mut input = [<I16x32 as InverseLanes>::splat(0); SIDE];
    input[..LIVE].copy_from_slice(columns);
    let mut output = [<I16x32 as InverseLanes>::splat(0); SIDE];
    idct64_low_half_scheduled::<_, 8>(&input, &mut output, &COSPI_12, INVERSE_COS_BIT, ());
    let destination = dst.as_mut_ptr();
    let add = |row: usize| {
        // SAFETY: this half covers 32 bytes in each of the 64 rows.
        unsafe { add_row32(destination.add(row * stride), output[row]) }
    };
    // Consume the final butterfly pairs in the order they are produced.
    macro_rules! add_pairs {
        ($($row:literal),+ $(,)?) => {
            $(add($row); add(SIDE - 1 - $row);)+
        };
    }
    add_pairs!(
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
        25, 26, 27, 28, 29, 30, 31,
    );
}
