//! SAO's byte operations ([`Bytes`]) on the x86 byte lanes; scheduling and
//! scalar tails are shared (`sao::bytes`).
#![allow(clippy::inline_always)]
use super::bytes::Bytes;
use crate::simd::avx2::{U8x16, U8x32};
use core::arch::x86_64::{
    _mm_cmpgt_epi8, _mm_loadu_si128, _mm_set1_epi8, _mm_shuffle_epi8, _mm_xor_si128,
    _mm256_broadcastsi128_si256, _mm256_cmpgt_epi8, _mm256_set1_epi8, _mm256_shuffle_epi8,
    _mm256_xor_si256,
};

/// The sign bit: flipping it maps unsigned order onto signed order.
const SIGN: i8 = i8::MIN;

impl Bytes for U8x16 {
    #[inline(always)]
    fn gt(self, b: Self) -> Self {
        // SAFETY: inlined only into the corresponding target-feature entry.
        unsafe {
            let sign = _mm_set1_epi8(SIGN);
            Self(_mm_cmpgt_epi8(
                _mm_xor_si128(self.0, sign),
                _mm_xor_si128(b.0, sign),
            ))
        }
    }
    #[inline(always)]
    fn table(values: [u8; 16]) -> Self {
        // SAFETY: the AVX2 entry is active, and the table is a full 16 bytes.
        unsafe { Self(_mm_loadu_si128(values.as_ptr().cast())) }
    }
    #[inline(always)]
    fn lookup(self, table: Self) -> Self {
        // SAFETY: inlined into the AVX2 entry; the byte indices are below 16.
        unsafe { Self(_mm_shuffle_epi8(table.0, self.0)) }
    }
}

impl Bytes for U8x32 {
    #[inline(always)]
    fn gt(self, b: Self) -> Self {
        // SAFETY: inlined only into the corresponding target-feature entry.
        unsafe {
            let sign = _mm256_set1_epi8(SIGN);
            Self(_mm256_cmpgt_epi8(
                _mm256_xor_si256(self.0, sign),
                _mm256_xor_si256(b.0, sign),
            ))
        }
    }
    #[inline(always)]
    fn table(values: [u8; 16]) -> Self {
        // SAFETY: the AVX2 entry is active, and the table is a full 16 bytes.
        unsafe {
            Self(_mm256_broadcastsi128_si256(_mm_loadu_si128(
                values.as_ptr().cast(),
            )))
        }
    }
    #[inline(always)]
    fn lookup(self, table: Self) -> Self {
        // SAFETY: inlined into the AVX2 entry; the byte indices are below 16.
        unsafe { Self(_mm256_shuffle_epi8(table.0, self.0)) }
    }
}
