//! 512-bit byte lanes ([`U8Lanes`]) for the AVX-512 (Ice Lake: BW, VL,
//! GFNI) table: [`U8x64`], with the x86 implementation of `simd::avx2`
//! over the [`zmm`] intrinsic names. Byte shifts always use GFNI.

use super::avx2::{tier, x86_u8_lanes};
use super::{U8Lanes, layout};
use core::arch::x86_64::__m512i;

/// Sixty-four byte lanes, laid out as `LAYOUT` (`simd::layout`).
#[derive(Clone, Copy)]
pub(crate) struct U8x64<const LAYOUT: u8 = { layout::FULL }>(pub(crate) __m512i);

/// The 512-bit intrinsics under the names of `simd::avx2::xmm`; compares
/// and selects go through mask registers.
pub(crate) mod zmm {
    pub(crate) use core::arch::x86_64::{
        __m512i as Reg, _mm512_add_epi8 as add, _mm512_adds_epi8 as adds_i8,
        _mm512_adds_epu8 as adds, _mm512_and_si512 as and, _mm512_andnot_si512 as andnot,
        _mm512_avg_epu8 as avg, _mm512_gf2p8affine_epi64_epi8 as affine,
        _mm512_loadu_si512 as loadu, _mm512_max_epi8 as maxs, _mm512_max_epu8 as maxu,
        _mm512_min_epi8 as mins, _mm512_min_epu8 as minu, _mm512_or_si512 as or,
        _mm512_set1_epi8 as splat, _mm512_set1_epi64 as splat64, _mm512_storeu_si512 as storeu,
        _mm512_sub_epi8 as sub, _mm512_subs_epi8 as subs_i8, _mm512_subs_epu8 as subs,
        _mm512_xor_si512 as xor,
    };
    use core::arch::x86_64::{
        _mm512_cmpeq_epi8_mask, _mm512_mask_blend_epi8, _mm512_movepi8_mask, _mm512_movm_epi8,
    };
    /// Logical right shift of every byte by `N`: one GFNI affine transform
    /// (the table enables GFNI at every `TIER`).
    #[allow(clippy::inline_always)]
    #[inline(always)]
    pub(crate) fn shr<const N: i32, const TIER: u8>(a: Reg) -> Reg {
        // SAFETY: AVX-512BW and GFNI, enabled by every kernel using these lanes.
        unsafe {
            affine::<0>(
                a,
                splat64(const { super::super::gfni::shift_matrix(N, false) }),
            )
        }
    }
    /// Mask of `a == b` per byte.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    pub(crate) fn eq(a: Reg, b: Reg) -> Reg {
        // SAFETY: AVX-512BW, enabled by every kernel using these lanes.
        unsafe { _mm512_movm_epi8(_mm512_cmpeq_epi8_mask(a, b)) }
    }
    /// `m ? a : b` per byte (`m` a mask).
    #[allow(clippy::inline_always)]
    #[inline(always)]
    pub(crate) fn select(m: Reg, a: Reg, b: Reg) -> Reg {
        // SAFETY: AVX-512BW, enabled by every kernel using these lanes.
        unsafe { _mm512_mask_blend_epi8(_mm512_movepi8_mask(m), b, a) }
    }
}

x86_u8_lanes!(zmm, [const LAYOUT: u8], U8x64<LAYOUT>, { tier::ICL });
