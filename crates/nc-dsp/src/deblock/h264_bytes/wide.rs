//! Full byte lanes for two/four independent sixteen-line H.264 edges.
//! Byte decisions and updates stay narrow; delta and strong sums widen only
//! while needed (`h264_bytes::x86`). The shared narrow filter graph also
//! serves NEON/SIMD128. Per-edge SSE transposes keep the proven footprint
//! and layout; wide arithmetic combines their results in independent
//! 128-bit lanes.
#![allow(clippy::inline_always)]
use super::H264ByteLanes;
use super::x86::B as Narrow;
pub(crate) use super::x86::{IclPair, Pair, Quad};
use crate::simd::avx2::{U8x16, U8x32};
use crate::simd::{U8Lanes, layout};
use core::arch::x86_64::{
    _mm256_castsi256_si128, _mm256_extracti128_si256, _mm256_set_m128i, _mm512_castsi128_si512,
    _mm512_castsi512_si128, _mm512_extracti32x4_epi32, _mm512_inserti32x4,
};

pub(crate) trait BatchBytes: H264ByteLanes {
    const EDGES: usize;
    type Pair: BatchBytes;
    fn assemble(values: [Narrow; 4]) -> Self;
    fn split(self) -> [Narrow; 4];
}

/// Both 256-bit tiers hold one edge per 128-bit lane.
impl<const TIER: u8> BatchBytes for U8x32<{ layout::FULL }, TIER>
where
    Self: H264ByteLanes,
{
    type Pair = Self;
    const EDGES: usize = 2;
    #[inline(always)]
    fn assemble(v: [Narrow; 4]) -> Self {
        // SAFETY: AVX2 enabled by the kernel.
        unsafe { Self(_mm256_set_m128i(v[1].0, v[0].0)) }
    }
    #[inline(always)]
    fn split(self) -> [Narrow; 4] {
        // SAFETY: AVX2 enabled by the kernel.
        unsafe {
            [
                U8x16(_mm256_castsi256_si128(self.0)),
                U8x16(_mm256_extracti128_si256::<1>(self.0)),
                Narrow::splat(0),
                Narrow::splat(0),
            ]
        }
    }
}
impl BatchBytes for Quad {
    type Pair = IclPair;
    const EDGES: usize = 4;
    #[inline(always)]
    fn assemble(v: [Narrow; 4]) -> Self {
        // SAFETY: AVX-512 enabled by the kernel.
        unsafe {
            let a = _mm512_castsi128_si512(v[0].0);
            let a = _mm512_inserti32x4::<1>(a, v[1].0);
            let a = _mm512_inserti32x4::<2>(a, v[2].0);
            Self(_mm512_inserti32x4::<3>(a, v[3].0))
        }
    }
    #[inline(always)]
    fn split(self) -> [Narrow; 4] {
        // SAFETY: AVX-512 enabled by the kernel.
        unsafe {
            [
                U8x16(_mm512_castsi512_si128(self.0)),
                U8x16(_mm512_extracti32x4_epi32::<1>(self.0)),
                U8x16(_mm512_extracti32x4_epi32::<2>(self.0)),
                U8x16(_mm512_extracti32x4_epi32::<3>(self.0)),
            ]
        }
    }
}
