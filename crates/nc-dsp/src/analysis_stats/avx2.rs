//! AVX2 contiguous loads and row-statistic deinterleaving, 8 blocks at a
//! time. Each dword lane is a different block: no pixel row gathering or
//! block-wise call.

#![allow(
    clippy::inline_always,
    reason = "ISA primitives and the shared graph must inline into their target-feature wrapper"
)]

use super::generic::{self, Lanes};
use super::{AnalysisBlock, BlockSads, Moments};
use core::arch::x86_64::{
    __m256i, _mm_loadu_si128, _mm256_add_epi32, _mm256_cvtepu16_epi32, _mm256_loadu_si256,
    _mm256_mullo_epi32, _mm256_permute2x128_si256, _mm256_permutevar8x32_epi32, _mm256_set1_epi32,
    _mm256_setr_epi32, _mm256_slli_epi32, _mm256_srli_epi32, _mm256_storeu_si256, _mm256_sub_epi32,
    _mm256_unpackhi_epi32, _mm256_unpacklo_epi32,
};

#[derive(Clone, Copy)]
struct Avx2(__m256i);

impl Lanes for Avx2 {
    const LANES: usize = 8;
    #[inline(always)]
    fn splat(value: i32) -> Self {
        // SAFETY: only instantiated inside the matching feature wrapper.
        Self(unsafe { _mm256_set1_epi32(value) })
    }
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: only instantiated inside the matching feature wrapper.
        Self(unsafe { _mm256_add_epi32(self.0, other.0) })
    }
    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: only instantiated inside the matching feature wrapper.
        Self(unsafe { _mm256_sub_epi32(self.0, other.0) })
    }
    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        // SAFETY: only instantiated inside the matching feature wrapper.
        Self(unsafe { _mm256_mullo_epi32(self.0, other.0) })
    }
    #[inline(always)]
    fn shr6(self) -> Self {
        // SAFETY: only instantiated inside the matching feature wrapper.
        Self(unsafe { _mm256_srli_epi32::<6>(self.0) })
    }
    #[inline(always)]
    fn shl16(self) -> Self {
        // SAFETY: only instantiated inside the matching feature wrapper.
        Self(unsafe { _mm256_slli_epi32::<16>(self.0) })
    }
    #[inline(always)]
    unsafe fn store_records(header: Self, spread: Self, out: *mut AnalysisBlock) {
        // SAFETY: each store covers four complete eight-byte records.
        unsafe {
            let lo = _mm256_unpacklo_epi32(header.0, spread.0);
            let hi = _mm256_unpackhi_epi32(header.0, spread.0);
            _mm256_storeu_si256(out.cast(), _mm256_permute2x128_si256::<0x20>(lo, hi));
            _mm256_storeu_si256(out.add(4).cast(), _mm256_permute2x128_si256::<0x31>(lo, hi));
        }
    }
    #[inline(always)]
    unsafe fn moments(src: *const Moments) -> (Self, Self) {
        // SAFETY: a complete batch of repr(C) pairs, inside the ISA wrapper.
        unsafe {
            let index = _mm256_setr_epi32(0, 2, 4, 6, 1, 3, 5, 7);
            let low = _mm256_permutevar8x32_epi32(_mm256_loadu_si256(src.cast()), index);
            let high = _mm256_permutevar8x32_epi32(_mm256_loadu_si256(src.add(4).cast()), index);
            (
                Self(_mm256_permute2x128_si256::<0x20>(low, high)),
                Self(_mm256_permute2x128_si256::<0x31>(low, high)),
            )
        }
    }
    #[inline(always)]
    unsafe fn block_sads(sads: *const u16) -> Self {
        // SAFETY: a complete batch of block SADs and the matching ISA.
        unsafe { Self(_mm256_cvtepu16_epi32(_mm_loadu_si128(sads.cast()))) }
    }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn avx2(m: &[Moments], luma: Option<BlockSads<'_>>, out: &mut [AnalysisBlock]) {
    // SAFETY: the table validates AVX2 support and the caller checks slices.
    unsafe { generic::run::<Avx2>(m, luma, out) }
}
