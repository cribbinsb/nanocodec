//! Low-square byte inverse DCT. dav1d's Ice Lake `itx_avx512.asm`
//! (BSD-2-Clause) uses a sparse widened column pass. Here the existing
//! shared libaom graph and L1 guard keep the fallback exact on all inputs.

#![allow(clippy::inline_always)]

use super::COSPI_12;
use super::avx2_inverse::{Narrow, inverse_32_sparse};
use super::dct::{idct32_low8, idct32_low8_half_scheduled};
use super::generic::{INVERSE_COLUMN_SHIFT, INVERSE_COS_BIT};
use super::inverse_lanes::{InverseLanes, NARROW_INVERSE_L1_LIMIT};
use super::narrow_inverse::NarrowLanes;
use crate::simd::I16FilterLanes;
use crate::simd::avx512_i16::I16x32;
use core::arch::x86_64::{
    _mm256_loadu_si256, _mm256_storeu_si256, _mm512_abs_epi16, _mm512_add_epi16, _mm512_adds_epu16,
    _mm512_castsi128_si512, _mm512_cmpgt_epu16_mask, _mm512_cvtepu8_epi16, _mm512_cvtusepi16_epi8,
    _mm512_dpwssd_epi32, _mm512_inserti32x4, _mm512_max_epi16, _mm512_mulhrs_epi16,
    _mm512_packs_epi32, _mm512_set1_epi16, _mm512_set1_epi32, _mm512_setzero_si512,
    _mm512_srai_epi32, _mm512_sub_epi16, _mm512_unpackhi_epi16, _mm512_unpacklo_epi16,
};

const SIDE: usize = 32;
const LIVE: usize = 8;
const BITS: u32 = INVERSE_COS_BIT;

impl InverseLanes for I16x32 {
    #[inline(always)]
    fn splat(value: i32) -> Self {
        // SAFETY: this trait implementation is used only by the ICL inverse.
        unsafe { Self(_mm512_set1_epi16(value as i16)) }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: the guard proves the sum stays in the word range.
        unsafe { Self(_mm512_add_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: the guard proves the difference stays in the word range.
        unsafe { Self(_mm512_sub_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, BITS);
        if w0.abs() < (1 << BITS) {
            if w0 == w1 {
                return Self::mul_round(w0, a.add(b), bit);
            }
            if w0 == -w1 {
                return Self::mul_round(w0, a.sub(b), bit);
            }
        }
        // SAFETY: only the ICL inverse uses these lanes. The Q12 pair
        // products and rounding offset fit dwords before exact narrowing.
        unsafe {
            let weights = _mm512_set1_epi32((w0 & 0xffff) | (w1 << 16));
            let round = _mm512_set1_epi32(1 << (BITS - 1));
            let lo = _mm512_dpwssd_epi32(round, _mm512_unpacklo_epi16(a.0, b.0), weights);
            let hi = _mm512_dpwssd_epi32(round, _mm512_unpackhi_epi16(a.0, b.0), weights);
            Self(_mm512_packs_epi32(
                _mm512_srai_epi32::<BITS>(lo),
                _mm512_srai_epi32::<BITS>(hi),
            ))
        }
    }

    #[inline(always)]
    fn mul_round(w: i32, a: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, BITS);
        // SAFETY: the inverse constants have absolute value below 4096.
        unsafe {
            Self(_mm512_mulhrs_epi16(
                a.0,
                _mm512_set1_epi16((w << (15 - BITS)) as i16),
            ))
        }
    }

    #[inline(always)]
    fn clamp16(self) -> Self {
        self
    }
}

/// Checked low-eight coefficient square. Higher EOBs retain the AVX2
/// graph until an equally exact narrow schedule wins there.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
pub(crate) unsafe fn sparse32(coeffs: &[i16], dst: &mut [u8], stride: usize, limit: usize) {
    // SAFETY: dispatch validated both buffer extents. A failed guard writes
    // nothing, so fallback receives the original coefficients and pixels.
    unsafe {
        if limit != LIVE || !low8(coeffs, dst, stride) {
            inverse_32_sparse(coeffs, dst, stride, limit);
        }
    }
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn low8(coeffs: &[i16], dst: &mut [u8], stride: usize) -> bool {
    type Row = Narrow<true>;
    let row_zero = Row::splat(0);
    let mut input = [row_zero; SIDE];
    let mut norm = Row::norm_zero();
    for (col, value) in input[..LIVE].iter_mut().enumerate() {
        *value = Row::load_i16(&coeffs[col * SIDE..]);
        norm = value.accumulate_l1(norm);
    }
    if !Row::within_limit(norm, NARROW_INVERSE_L1_LIMIT) {
        return false;
    }
    let mut row_result = [row_zero; SIDE];
    idct32_low8(&input, &mut row_result, &COSPI_12, BITS);
    let tiles = core::array::from_fn(|col| {
        let a = row_result[col].round_shift::<2>().0;
        let b = row_result[col + 8].round_shift::<2>().0;
        let c = row_result[col + 16].round_shift::<2>().0;
        let d = row_result[col + 24].round_shift::<2>().0;
        I16x32(_mm512_inserti32x4::<3>(
            _mm512_inserti32x4::<2>(_mm512_inserti32x4::<1>(_mm512_castsi128_si512(a), b), c),
            d,
        ))
    });
    let columns = I16x32::transpose_groups8(tiles);
    let mut input = [<I16x32 as InverseLanes>::splat(0); SIDE];
    input[..LIVE].copy_from_slice(&columns);
    let mut norm = _mm512_setzero_si512();
    for value in columns {
        norm = _mm512_adds_epu16(norm, _mm512_abs_epi16(value.0));
    }
    if _mm512_cmpgt_epu16_mask(norm, _mm512_set1_epi16(NARROW_INVERSE_L1_LIMIT as i16)) != 0 {
        return false;
    }
    let mut output = [<I16x32 as InverseLanes>::splat(0); SIDE];
    idct32_low8_half_scheduled(&input, &mut output, &COSPI_12, BITS);
    let shift = _mm512_set1_epi16(1 << (15 - INVERSE_COLUMN_SHIFT));
    let destination = dst.as_mut_ptr();
    let add_row = |row: usize, value: I16x32| {
        // SAFETY: output has 32 complete 32-pixel rows. The rounded word
        // residual and zero-extended prediction sum are bounded by i16.
        unsafe {
            let pixels = destination.add(row * stride);
            let pred = _mm512_cvtepu8_epi16(_mm256_loadu_si256(pixels.cast()));
            let delta = _mm512_mulhrs_epi16(value.0, shift);
            let sum = _mm512_max_epi16(_mm512_add_epi16(pred, delta), _mm512_setzero_si512());
            _mm256_storeu_si256(pixels.cast(), _mm512_cvtusepi16_epi8(sum));
        }
    };
    // Consume each final butterfly pair together. Fixed indices let the
    // compiler fold both adds directly into the output instead of saving
    // all 32 vector rows to the stack before the reconstruction loop.
    macro_rules! add_pairs {
        ($($row:literal),+ $(,)?) => {
            $(add_row($row, output[$row]);
              add_row(SIDE - 1 - $row, output[SIDE - 1 - $row]);)+
        };
    }
    add_pairs!(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15);
    true
}
