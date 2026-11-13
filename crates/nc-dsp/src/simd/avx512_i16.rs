//! Thirty-two word lanes for the shared prediction graph. Accumulators use
//! the AVX2 lane implementation's paired-tap layout, widened to four 128-bit
//! groups: no filter equations or reference-window rules are duplicated.
//! See `simd`'s private-lane contract: methods inline only into wrappers with
//! AVX-512F/BW/VL enabled. No DQ or VNNI instructions are required.
//! HEVC horizontal sums remain below 112 * 255 = 28,560; vertical
//! accumulation stays in i32, with rounding before signed-word narrowing.

#![allow(clippy::inline_always)]

use super::I16Lanes;
use core::arch::x86_64::{
    __m512i, _mm_cvtsi32_si128, _mm256_loadu_si256, _mm256_storeu_si256, _mm512_abs_epi16,
    _mm512_add_epi16, _mm512_add_epi32, _mm512_cmplt_epi16_mask, _mm512_cvtepu8_epi16,
    _mm512_cvtusepi16_epi8, _mm512_loadu_si512, _mm512_madd_epi16, _mm512_mask_sub_epi16,
    _mm512_max_epi16, _mm512_min_epi16, _mm512_mulhrs_epi16, _mm512_mullo_epi16,
    _mm512_packs_epi32, _mm512_set1_epi16, _mm512_set1_epi32, _mm512_setzero_si512,
    _mm512_sra_epi16, _mm512_sra_epi32, _mm512_storeu_si512, _mm512_sub_epi16,
    _mm512_unpackhi_epi16, _mm512_unpacklo_epi16,
};

/// Thirty-two signed words, private to AVX-512 kernels.
#[derive(Clone, Copy)]
pub(crate) struct I16x32(__m512i);

impl I16Lanes for I16x32 {
    const LANES: usize = 32;
    type Acc = [__m512i; 2];

    #[inline(always)]
    fn min(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs).
        unsafe { Self(_mm512_min_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn max(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs).
        unsafe { Self(_mm512_max_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn abs(self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs).
        unsafe { Self(_mm512_abs_epi16(self.0)) }
    }

    #[inline(always)]
    fn with_sign_of(self, like: Self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs).
        unsafe {
            Self(_mm512_mask_sub_epi16(
                self.0,
                _mm512_cmplt_epi16_mask(like.0, _mm512_setzero_si512()),
                _mm512_setzero_si512(),
                self.0,
            ))
        }
    }

    #[inline(always)]
    fn splat(value: i16) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm512_set1_epi16(value)) }
    }

    #[inline(always)]
    fn load_u8(src: &[u8]) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let src = &src[..32];
            Self(_mm512_cvtepu8_epi16(_mm256_loadu_si256(
                src.as_ptr().cast(),
            )))
        }
    }

    #[inline(always)]
    fn load(src: &[i16]) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let src = &src[..32];
            Self(_mm512_loadu_si512(src.as_ptr().cast()))
        }
    }

    #[inline(always)]
    fn store(self, dst: &mut [i16]) {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let dst = &mut dst[..32];
            _mm512_storeu_si512(dst.as_mut_ptr().cast(), self.0);
        }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm512_add_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm512_sub_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm512_mullo_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn mul_q15_round(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs).
        unsafe { Self(_mm512_mulhrs_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sra(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm512_sra_epi16(self.0, _mm_cvtsi32_si128(bits as i32))) }
    }

    #[inline(always)]
    fn clamp_u8(self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs).
        unsafe {
            Self(_mm512_max_epi16(
                _mm512_min_epi16(self.0, _mm512_set1_epi16(255)),
                _mm512_setzero_si512(),
            ))
        }
    }

    #[inline(always)]
    fn store_u8_sat(self, dst: &mut [u8]) {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let dst = &mut dst[..32];
            // vpmovuswb interprets its input as unsigned: clamp negatives
            // first, or negative filter lobes would become white pixels.
            let nonnegative = _mm512_max_epi16(self.0, _mm512_setzero_si512());
            _mm256_storeu_si256(dst.as_mut_ptr().cast(), _mm512_cvtusepi16_epi8(nonnegative));
        }
    }

    #[inline(always)]
    fn acc_zero() -> Self::Acc {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { [_mm512_setzero_si512(); 2] }
    }

    #[inline(always)]
    fn acc_mul_add(acc: Self::Acc, a: Self, coeff: i16) -> Self::Acc {
        Self::acc_mul_add2(acc, a, coeff, Self::splat(0), 0)
    }

    /// `pmaddwd` on `a` and `b` interleaved. The accumulators hold lanes in
    /// unpack order: `acc[0]` contains 0-3, 8-11, 16-19, 24-27 and
    /// `acc[1]` the other four-lane groups. Lane-local `packssdw` restores
    /// the original contiguous word order.
    #[inline(always)]
    fn acc_mul_add2(acc: Self::Acc, a: Self, ca: i16, b: Self, cb: i16) -> Self::Acc {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs).
        unsafe {
            let taps = _mm512_set1_epi32(i32::from(ca as u16) | (i32::from(cb) << 16));
            [
                _mm512_add_epi32(
                    acc[0],
                    _mm512_madd_epi16(_mm512_unpacklo_epi16(a.0, b.0), taps),
                ),
                _mm512_add_epi32(
                    acc[1],
                    _mm512_madd_epi16(_mm512_unpackhi_epi16(a.0, b.0), taps),
                ),
            ]
        }
    }

    #[inline(always)]
    fn acc_add(acc: Self::Acc, a: Self) -> Self::Acc {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            [
                _mm512_add_epi32(acc[0], _mm512_madd_epi16(a.0, _mm512_set1_epi16(1))),
                acc[1],
            ]
        }
    }

    #[inline(always)]
    fn acc_add_sq(acc: Self::Acc, a: Self) -> Self::Acc {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            [
                _mm512_add_epi32(acc[0], _mm512_madd_epi16(a.0, a.0)),
                acc[1],
            ]
        }
    }

    #[inline(always)]
    fn acc_round_shift_store_u8(acc: Self::Acc, round: i32, shift: u32, dst: &mut [u8]) {
        let words = Self::acc_round_shift_narrow(acc, round, shift);
        words.store_u8_sat(dst);
    }

    #[inline(always)]
    fn acc_round_shift_narrow(acc: Self::Acc, round: i32, shift: u32) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs).
        unsafe {
            let (r, n) = (_mm512_set1_epi32(round), _mm_cvtsi32_si128(shift as i32));
            let lo = _mm512_sra_epi32(_mm512_add_epi32(acc[0], r), n);
            let hi = _mm512_sra_epi32(_mm512_add_epi32(acc[1], r), n);
            // Unpack order in, lane order out (see `acc_mul_add2`).
            Self(_mm512_packs_epi32(lo, hi))
        }
    }

    #[inline(always)]
    fn acc_sum(acc: Self::Acc) -> i64 {
        let mut lanes = [0_i32; 32];
        // SAFETY: each half of `lanes` holds sixteen i32 slots (64 bytes).
        unsafe {
            _mm512_storeu_si512(lanes.as_mut_ptr().cast(), acc[0]);
            _mm512_storeu_si512(lanes.as_mut_ptr().add(16).cast(), acc[1]);
        }
        lanes.into_iter().map(i64::from).sum()
    }
}
