//! The full VP9 16-point inverse on sixteen parallel word lanes. The two
//! transposes, rotations and packed pixel add follow libvpx's
//! `vpx_idct16x16_256_add_avx2` (BSD-3-Clause, `THIRD_PARTY.md`).

#![allow(clippy::inline_always)]

use super::{COS_BITS, COSINE, block_rows, doubled_weight};
use crate::txfm::{avx2_forward::transpose16, dct, inverse_lanes::InverseLanes};
use core::arch::x86_64::{
    __m256i, _mm_loadu_si128, _mm_packus_epi16, _mm_storeu_si128, _mm256_add_epi16,
    _mm256_add_epi32, _mm256_castsi256_si128, _mm256_cvtepu8_epi16, _mm256_extracti128_si256,
    _mm256_loadu_si256, _mm256_madd_epi16, _mm256_mulhrs_epi16, _mm256_packs_epi32,
    _mm256_set1_epi16, _mm256_set1_epi32, _mm256_slli_epi32, _mm256_srai_epi32, _mm256_sub_epi16,
    _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
};

const SIDE: usize = 16;

#[derive(Clone, Copy)]
struct Words(__m256i);

impl InverseLanes for Words {
    type Range = ();
    #[inline(always)]
    fn splat(value: i32) -> Self {
        // SAFETY: all callers run within the AVX2 transform.
        unsafe { Self(_mm256_set1_epi16(value as i16)) }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: all callers run within the AVX2 transform.
        unsafe { Self(_mm256_add_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: all callers run within the AVX2 transform.
        unsafe { Self(_mm256_sub_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, COS_BITS);
        // SAFETY: AVX2 is enabled. The shifts sign-extend the low word
        // of each rounded Q14 result, so signed packing preserves wrap.
        unsafe {
            let weights = _mm256_set1_epi32((w1 << 16) | i32::from(w0 as u16));
            let round = |products| {
                _mm256_srai_epi32::<16>(_mm256_add_epi32(
                    _mm256_slli_epi32::<2>(products),
                    _mm256_set1_epi32(1 << 15),
                ))
            };
            let low = round(_mm256_madd_epi16(_mm256_unpacklo_epi16(a.0, b.0), weights));
            let high = round(_mm256_madd_epi16(_mm256_unpackhi_epi16(a.0, b.0), weights));
            Self(_mm256_packs_epi32(low, high))
        }
    }

    #[inline(always)]
    fn mul_round(weight: i32, value: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, COS_BITS);
        if let Some(doubled) = doubled_weight(weight) {
            // SAFETY: AVX2 is enabled and the coefficient fits a signed word.
            unsafe { Self(_mm256_mulhrs_epi16(value.0, _mm256_set1_epi16(doubled))) }
        } else {
            Self::half_btf(weight, value, 0, Self::splat(0), bit)
        }
    }

    #[inline(always)]
    fn clamp_stage(self, (): ()) -> Self {
        self
    }
}

// Both axes use one linked butterfly. The explicit conversions inline into
// its AVX2 context and leave the transposes outside its register live range.
#[inline(never)]
#[target_feature(enable = "avx2")]
unsafe fn dct16_pass(block: &mut [__m256i; SIDE]) {
    let mut input = [Words(block[0]); SIDE];
    for (word, &vector) in input.iter_mut().zip(block.iter()) {
        *word = Words(vector);
    }
    let mut output = [input[0]; SIDE];
    dct::idct16(&input, &mut output, &COSINE, COS_BITS, ());
    for (vector, word) in block.iter_mut().zip(output) {
        *vector = word.0;
    }
}

#[inline(never)]
#[target_feature(enable = "avx2")]
pub(super) unsafe fn dct16_add(input: &[i16], dst: &mut [u8], stride: usize) {
    let input = &input[..SIDE * SIDE];
    let dst = block_rows::<SIDE>(dst, stride);
    // SAFETY: input holds a full 16x16 raster and the output block is
    // checked by block_rows. The current kernel enables AVX2.
    unsafe {
        let source =
            core::array::from_fn(|row| _mm256_loadu_si256(input.as_ptr().add(row * SIDE).cast()));
        let mut rows = transpose16(source);
        dct16_pass(&mut rows);
        rows = transpose16(rows);
        dct16_pass(&mut rows);
        let scale = _mm256_set1_epi16(1 << (15 - 6));
        for (row, values) in rows.into_iter().enumerate() {
            let pixel = dst.add(row * stride).cast();
            let prediction = _mm256_cvtepu8_epi16(_mm_loadu_si128(pixel));
            let sum = _mm256_add_epi16(prediction, _mm256_mulhrs_epi16(values, scale));
            _mm_storeu_si128(
                pixel,
                _mm_packus_epi16(
                    _mm256_castsi256_si128(sum),
                    _mm256_extracti128_si256::<1>(sum),
                ),
            );
        }
    }
}
