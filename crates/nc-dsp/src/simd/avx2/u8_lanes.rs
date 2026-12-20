//! x86 byte lanes ([`U8Lanes`]): 128-bit [`U8x16`] (SSE4.1, implied by
//! AVX2) and 256-bit [`U8x32`], written once over each width's intrinsic
//! spellings ([`xmm`], [`ymm`]; `simd::avx512::zmm` for 512 bits), since
//! the arithmetic is the same at every width and only the names differ.

use super::super::{U8Lanes, layout};
use core::arch::x86_64::{__m128i, __m256i};

/// The x86 tiers beyond AVX2 that a byte register's operations may use
/// (its `TIER` parameter): the kernel's `#[target_feature]` enables them.
pub(crate) mod tier {
    /// AVX2 alone.
    pub(crate) const AVX2: u8 = 0;
    /// AVX2 with GFNI: a byte shift is one affine transform
    /// (`gf2p8affineqb`) instead of a word shift and a mask.
    pub(crate) const GFNI: u8 = 1;
    /// The Ice Lake AVX-512 table (BW, VL, GFNI): families may widen 256-bit
    /// byte registers into 512-bit words.
    pub(crate) const ICL: u8 = 2;
}

/// Sixteen byte lanes (SSE4.1), laid out as `LAYOUT` (`simd::layout`).
#[derive(Clone, Copy)]
pub(crate) struct U8x16<const LAYOUT: u8 = { layout::FULL }, const TIER: u8 = { tier::AVX2 }>(
    pub(crate) __m128i,
);

/// Thirty-two byte lanes (AVX2), laid out as `LAYOUT` (`simd::layout`).
#[derive(Clone, Copy)]
pub(crate) struct U8x32<const LAYOUT: u8 = { layout::FULL }, const TIER: u8 = { tier::AVX2 }>(
    pub(crate) __m256i,
);

/// The 128-bit intrinsics under width-independent names.
pub(crate) mod xmm {
    use super::super::super::gfni::shift_matrix;
    pub(crate) use core::arch::x86_64::{
        __m128i as Reg, _mm_add_epi8 as add, _mm_adds_epi8 as adds_i8, _mm_adds_epu8 as adds,
        _mm_and_si128 as and, _mm_andnot_si128 as andnot, _mm_avg_epu8 as avg,
        _mm_gf2p8affine_epi64_epi8 as affine, _mm_loadu_si128 as loadu, _mm_max_epi8 as maxs,
        _mm_max_epu8 as maxu, _mm_min_epi8 as mins, _mm_min_epu8 as minu, _mm_or_si128 as or,
        _mm_set1_epi8 as splat, _mm_set1_epi64x as splat64, _mm_srli_epi16 as lshr,
        _mm_storeu_si128 as storeu, _mm_sub_epi8 as sub, _mm_subs_epi8 as subs_i8,
        _mm_subs_epu8 as subs, _mm_xor_si128 as xor,
    };
    /// Mask of `a == b` per byte.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    pub(crate) fn eq(a: Reg, b: Reg) -> Reg {
        // SAFETY: SSE2, enabled by every kernel using these lanes.
        unsafe { core::arch::x86_64::_mm_cmpeq_epi8(a, b) }
    }
    /// `m ? a : b` per byte (`m` a mask).
    #[allow(clippy::inline_always)]
    #[inline(always)]
    pub(crate) fn select(m: Reg, a: Reg, b: Reg) -> Reg {
        // SAFETY: SSE4.1, enabled by every kernel using these lanes.
        unsafe { core::arch::x86_64::_mm_blendv_epi8(b, a, m) }
    }
    /// Logical right shift of every byte by `N`, at the tier `TIER`.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    pub(crate) fn shr<const N: i32, const TIER: u8>(a: Reg) -> Reg {
        // SAFETY: the kernel's tier enables these instructions; GFNI only
        // where the tier has it.
        unsafe {
            if TIER == super::tier::AVX2 {
                // x86 has no byte shift: shift words, then clear the bits
                // that crossed in from the neighbouring byte.
                and(lshr::<N>(a), splat((u8::MAX >> N) as i8))
            } else {
                affine::<0>(a, splat64(const { shift_matrix(N, false) }))
            }
        }
    }
}

/// The 256-bit intrinsics under width-independent names.
pub(crate) mod ymm {
    use super::super::super::gfni::shift_matrix;
    pub(crate) use core::arch::x86_64::{
        __m256i as Reg, _mm256_add_epi8 as add, _mm256_adds_epi8 as adds_i8,
        _mm256_adds_epu8 as adds, _mm256_and_si256 as and, _mm256_andnot_si256 as andnot,
        _mm256_avg_epu8 as avg, _mm256_gf2p8affine_epi64_epi8 as affine,
        _mm256_loadu_si256 as loadu, _mm256_max_epi8 as maxs, _mm256_max_epu8 as maxu,
        _mm256_min_epi8 as mins, _mm256_min_epu8 as minu, _mm256_or_si256 as or,
        _mm256_set1_epi8 as splat, _mm256_set1_epi64x as splat64, _mm256_srli_epi16 as lshr,
        _mm256_storeu_si256 as storeu, _mm256_sub_epi8 as sub, _mm256_subs_epi8 as subs_i8,
        _mm256_subs_epu8 as subs, _mm256_xor_si256 as xor,
    };
    /// Mask of `a == b` per byte.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    pub(crate) fn eq(a: Reg, b: Reg) -> Reg {
        // SAFETY: AVX2, enabled by every kernel using these lanes.
        unsafe { core::arch::x86_64::_mm256_cmpeq_epi8(a, b) }
    }
    /// `m ? a : b` per byte (`m` a mask).
    #[allow(clippy::inline_always)]
    #[inline(always)]
    pub(crate) fn select(m: Reg, a: Reg, b: Reg) -> Reg {
        // SAFETY: AVX2, enabled by every kernel using these lanes.
        unsafe { core::arch::x86_64::_mm256_blendv_epi8(b, a, m) }
    }
    /// Logical right shift of every byte by `N`, at the tier `TIER`.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    pub(crate) fn shr<const N: i32, const TIER: u8>(a: Reg) -> Reg {
        // SAFETY: the kernel's tier enables these instructions; GFNI only
        // where the tier has it.
        unsafe {
            if TIER == super::tier::AVX2 {
                // x86 has no byte shift: shift words, then clear the bits
                // that crossed in from the neighbouring byte.
                and(lshr::<N>(a), splat((u8::MAX >> N) as i8))
            } else {
                affine::<0>(a, splat64(const { shift_matrix(N, false) }))
            }
        }
    }
}

/// [`U8Lanes`] for an x86 register type over the intrinsic names of its
/// width (`$ops`), at the tier `$tier`.
macro_rules! x86_u8_lanes {
    ($ops:ident, [$($params:tt)*], $ty:ty, $tier:tt) => {
        // SAFETY (every intrinsic below): the instructions are those of the
        // register type's tier, which every kernel instantiating it enables
        // (the `simd` module's contract); register-only intrinsics have no
        // other precondition, and memory ones state theirs.
        #[allow(clippy::inline_always)] // lane operations inline into the kernels
        impl<$($params)*> U8Lanes for $ty {
            const LANES: usize = core::mem::size_of::<$ops::Reg>();
            #[inline(always)]
            fn splat(v: u8) -> Self {
                // SAFETY: register-only (see above).
                unsafe { Self($ops::splat(v as i8)) }
            }
            #[inline(always)]
            unsafe fn load(p: *const u8) -> Self {
                // SAFETY: the caller provides `LANES` readable bytes.
                unsafe { Self($ops::loadu(p.cast())) }
            }
            #[inline(always)]
            unsafe fn store(self, p: *mut u8) {
                // SAFETY: the caller provides `LANES` writable bytes.
                unsafe { $ops::storeu(p.cast(), self.0) }
            }
            #[inline(always)]
            fn and(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self($ops::and(self.0, b.0)) }
            }
            #[inline(always)]
            fn or(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self($ops::or(self.0, b.0)) }
            }
            #[inline(always)]
            fn xor(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self($ops::xor(self.0, b.0)) }
            }
            #[inline(always)]
            fn and_not(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self($ops::andnot(b.0, self.0)) }
            }
            #[inline(always)]
            fn select(self, if_set: Self, if_clear: Self) -> Self {
                Self($ops::select(self.0, if_set.0, if_clear.0))
            }
            #[inline(always)]
            fn eq(self, b: Self) -> Self {
                Self($ops::eq(self.0, b.0))
            }
            #[inline(always)]
            fn max(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self($ops::maxu(self.0, b.0)) }
            }
            #[inline(always)]
            fn min(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self($ops::minu(self.0, b.0)) }
            }
            #[inline(always)]
            fn add(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self($ops::add(self.0, b.0)) }
            }
            #[inline(always)]
            fn sub(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self($ops::sub(self.0, b.0)) }
            }
            #[inline(always)]
            fn add_sat(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self($ops::adds(self.0, b.0)) }
            }
            #[inline(always)]
            fn sub_sat(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self($ops::subs(self.0, b.0)) }
            }
            #[inline(always)]
            fn signed_add(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self($ops::adds_i8(self.0, b.0)) }
            }
            #[inline(always)]
            fn signed_sub(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self($ops::subs_i8(self.0, b.0)) }
            }
            #[inline(always)]
            fn signed_max(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self($ops::maxs(self.0, b.0)) }
            }
            #[inline(always)]
            fn signed_min(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self($ops::mins(self.0, b.0)) }
            }
            #[inline(always)]
            fn avg_round(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self($ops::avg(self.0, b.0)) }
            }
            #[inline(always)]
            fn shr<const N: i32>(self) -> Self {
                Self($ops::shr::<N, $tier>(self.0))
            }
        }
    };
}
pub(crate) use x86_u8_lanes;

x86_u8_lanes!(
    xmm,
    [const LAYOUT: u8, const TIER: u8],
    U8x16<LAYOUT, TIER>,
    TIER
);
x86_u8_lanes!(
    ymm,
    [const LAYOUT: u8, const TIER: u8],
    U8x32<LAYOUT, TIER>,
    TIER
);
