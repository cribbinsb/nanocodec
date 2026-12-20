//! x86-64 vector types: 256-bit AVX2 for wide rows, 128-bit SSE4.1 (implied
//! by AVX2) for narrow ones.
//!
//! See the `simd` module docs for why the methods are safe functions: they
//! are only ever called from kernels running under
//! `#[target_feature(enable = "avx2")]`.

#![allow(clippy::inline_always)]

use core::arch::x86_64::{
    __m128i, __m256i, _mm_cvtsi32_si128, _mm256_blend_epi16, _mm256_madd_epi16, _mm256_set1_epi32,
    _mm256_slli_epi32,
};

mod i16_filter;
mod i16_lanes;
mod i32_lanes;
mod u8_lanes;
pub(crate) use i32_lanes::{sum_i32x8, transpose_i32x8};
pub(crate) use u8_lanes::{U8x16, U8x32, tier, x86_u8_lanes};

/// Eight `i32` lanes (AVX2).
#[derive(Debug, Clone, Copy)]
pub(crate) struct I32x8(pub(crate) __m256i);

/// Four `i32` lanes (SSE4.1).
#[derive(Debug, Clone, Copy)]
pub(crate) struct I32x4(pub(crate) __m128i);

/// Eight lanes of two `i16` each: the low 16 bits of two [`I32x8`] vectors,
/// interleaved for `vpmaddwd` dot products.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WordPairs8(__m256i);

impl I32x8 {
    /// Lane `i` holds (`self[i]`, `high[i]`) truncated to 16 bits each:
    /// exact when every value fits `i16`.
    #[inline(always)]
    pub(crate) fn word_pairs(self, high: Self) -> WordPairs8 {
        /// Word blend mask taking the odd (high) word of each lane from `high`.
        const ODD_WORDS: i32 = 0xAA;
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            WordPairs8(_mm256_blend_epi16::<ODD_WORDS>(
                self.0,
                _mm256_slli_epi32::<16>(high.0),
            ))
        }
    }
}

impl WordPairs8 {
    /// `low * w0 + high * w1` per lane, exact in `i32` (`vpmaddwd`), with
    /// the weights packed as `weights = (w1 << 16) | (w0 as u16)`.
    #[inline(always)]
    pub(crate) fn dot(self, weights: i32) -> I32x8 {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { I32x8(_mm256_madd_epi16(self.0, _mm256_set1_epi32(weights))) }
    }
}

/// Sixteen `i16` lanes (AVX2).
#[derive(Debug, Clone, Copy)]
pub(crate) struct I16x16(pub(crate) __m256i);

/// Eight `i16` lanes (SSE4.1).
#[derive(Debug, Clone, Copy)]
pub(crate) struct I16x8(pub(crate) __m128i);

/// Four `i16` lanes in the low half of an SSE register; the high half
/// stays zero.
#[derive(Debug, Clone, Copy)]
pub(crate) struct I16x4(pub(crate) __m128i);

/// Shift counts for the variable-shift intrinsics.
#[inline(always)]
fn count(bits: u32) -> __m128i {
    // SAFETY: these types run only inside AVX2 kernels (module docs);
    // slices are indexed before every load and store.
    unsafe { _mm_cvtsi32_si128(bits as i32) }
}

// ---------------------------------------------------------------- I32x8 ----

// ---------------------------------------------------------------- I32x4 ----

// --------------------------------------------------------------- I16x16 ----

// ---------------------------------------------------------------- I16x8 ----

// ---------------------------------------------------------------- I16x4 ----

// ------------------------------------------------------- filter lanes ----
