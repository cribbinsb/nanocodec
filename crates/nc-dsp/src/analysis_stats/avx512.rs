//! AVX-512 (Ice Lake tier) contiguous loads and row-statistic
//! deinterleaving, 16 blocks at a time. Each dword lane is a different
//! block: no pixel row gathering or block-wise call.

#![allow(
    clippy::inline_always,
    reason = "ISA primitives and the shared graph must inline into their target-feature wrapper"
)]

use super::generic::{self, Lanes};
use super::{AnalysisBlock, BlockSads, Moments};
use core::arch::x86_64::{
    __m512i, _mm256_loadu_si256, _mm512_add_epi32, _mm512_cvtepu16_epi32, _mm512_loadu_si512,
    _mm512_mullo_epi32, _mm512_permutex2var_epi32, _mm512_set1_epi32, _mm512_setr_epi32,
    _mm512_slli_epi32, _mm512_srli_epi32, _mm512_storeu_si512, _mm512_sub_epi32,
};

#[derive(Clone, Copy)]
struct Icl(__m512i);

impl Lanes for Icl {
    const LANES: usize = 16;
    #[inline(always)]
    fn splat(value: i32) -> Self {
        // SAFETY: only instantiated inside the matching feature wrapper.
        Self(unsafe { _mm512_set1_epi32(value) })
    }
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: only instantiated inside the matching feature wrapper.
        Self(unsafe { _mm512_add_epi32(self.0, other.0) })
    }
    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: only instantiated inside the matching feature wrapper.
        Self(unsafe { _mm512_sub_epi32(self.0, other.0) })
    }
    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        // SAFETY: only instantiated inside the matching feature wrapper.
        Self(unsafe { _mm512_mullo_epi32(self.0, other.0) })
    }
    #[inline(always)]
    fn shr6(self) -> Self {
        // SAFETY: only instantiated inside the matching feature wrapper.
        Self(unsafe { _mm512_srli_epi32::<6>(self.0) })
    }
    #[inline(always)]
    fn shl16(self) -> Self {
        // SAFETY: only instantiated inside the matching feature wrapper.
        Self(unsafe { _mm512_slli_epi32::<16>(self.0) })
    }
    #[inline(always)]
    unsafe fn store_records(header: Self, spread: Self, out: *mut AnalysisBlock) {
        // SAFETY: each store covers eight complete eight-byte records.
        unsafe {
            let lo = _mm512_setr_epi32(0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23);
            let hi = _mm512_add_epi32(lo, _mm512_set1_epi32(8));
            _mm512_storeu_si512(
                out.cast(),
                _mm512_permutex2var_epi32(header.0, lo, spread.0),
            );
            _mm512_storeu_si512(
                out.add(8).cast(),
                _mm512_permutex2var_epi32(header.0, hi, spread.0),
            );
        }
    }
    #[inline(always)]
    unsafe fn moments(src: *const Moments) -> (Self, Self) {
        // SAFETY: a complete batch of repr(C) pairs, inside the ISA wrapper.
        unsafe {
            let low = _mm512_loadu_si512(src.cast());
            let high = _mm512_loadu_si512(src.add(8).cast());
            let even = _mm512_setr_epi32(0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30);
            (
                Self(_mm512_permutex2var_epi32(low, even, high)),
                Self(_mm512_permutex2var_epi32(
                    low,
                    _mm512_add_epi32(even, _mm512_set1_epi32(1)),
                    high,
                )),
            )
        }
    }
    #[inline(always)]
    unsafe fn block_sads(sads: *const u16) -> Self {
        // SAFETY: a complete batch of block SADs and the matching ISA.
        unsafe { Self(_mm512_cvtepu16_epi32(_mm256_loadu_si256(sads.cast()))) }
    }
}

#[target_feature(
    enable = "avx2,avx512f,avx512bw,avx512dq,avx512vl,avx512cd,avx512vbmi,avx512vbmi2,avx512vnni,avx512bitalg,avx512vpopcntdq,gfni"
)]
pub(super) unsafe fn icl(m: &[Moments], luma: Option<BlockSads<'_>>, out: &mut [AnalysisBlock]) {
    // SAFETY: the table validates the full ICL tier and the caller checks slices.
    unsafe { generic::run::<Icl>(m, luma, out) }
}
