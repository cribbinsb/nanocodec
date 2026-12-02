//! The AVX2 / SSE4.1 16-bit lane types' arithmetic: [`I16Lanes`] for `I16x16`,
//! `I16x8` and `I16x4`.

use super::super::{HIGH_LOOKUP_TABLE, I16Lanes, LOOKUP_TABLE};
use super::i32_lanes::{round_shift_x4, sum_i32x4, sum_i32x8};
use super::{I16x4, I16x8, I16x16, count};
use core::arch::x86_64::{
    __m128i, __m256i, _mm_abs_epi16, _mm_add_epi16, _mm_add_epi32, _mm_adds_epi16,
    _mm_cvtepu8_epi16, _mm_cvtsi32_si128, _mm_cvtsi128_si32, _mm_loadl_epi64, _mm_loadu_si128,
    _mm_madd_epi16, _mm_maddubs_epi16, _mm_max_epi16, _mm_min_epi16, _mm_mulhrs_epi16,
    _mm_mullo_epi16, _mm_packs_epi32, _mm_packus_epi16, _mm_set1_epi16, _mm_set1_epi32,
    _mm_setzero_si128, _mm_sign_epi16, _mm_sra_epi16, _mm_srl_epi16, _mm_srli_si128,
    _mm_storel_epi64, _mm_storeu_si128, _mm_sub_epi16, _mm_unpackhi_epi8, _mm_unpackhi_epi16,
    _mm_unpacklo_epi8, _mm_unpacklo_epi16, _mm_unpacklo_epi64, _mm256_abs_epi16, _mm256_add_epi16,
    _mm256_add_epi32, _mm256_adds_epi16, _mm256_and_si256, _mm256_castsi256_si128,
    _mm256_cvtepu8_epi16, _mm256_cvtepu8_epi32, _mm256_cvtepu16_epi32, _mm256_extracti128_si256,
    _mm256_i32gather_epi32, _mm256_loadu_si256, _mm256_madd_epi16, _mm256_maddubs_epi16,
    _mm256_max_epi16, _mm256_min_epi16, _mm256_mulhrs_epi16, _mm256_mullo_epi16,
    _mm256_packs_epi32, _mm256_permute4x64_epi64, _mm256_set_m128i, _mm256_set1_epi16,
    _mm256_set1_epi32, _mm256_setzero_si256, _mm256_sign_epi16, _mm256_slli_epi32,
    _mm256_sra_epi16, _mm256_sra_epi32, _mm256_srai_epi32, _mm256_srl_epi16, _mm256_srli_epi32,
    _mm256_storeu_si256, _mm256_sub_epi16, _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
};

impl I16Lanes for I16x16 {
    const LANES: usize = 16;
    type Acc = [__m256i; 2];

    #[inline(always)]
    fn min(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_min_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn max(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_max_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn abs(self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_abs_epi16(self.0)) }
    }

    #[inline(always)]
    fn with_sign_of(self, like: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_sign_epi16(self.0, like.0)) }
    }

    #[inline(always)]
    fn splat(value: i16) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm256_set1_epi16(value)) }
    }

    #[inline(always)]
    fn load_u8(src: &[u8]) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let src = &src[..16];
            Self(_mm256_cvtepu8_epi16(_mm_loadu_si128(src.as_ptr().cast())))
        }
    }

    #[inline(always)]
    fn pair_sum_u8(src: &[u8]) -> Self {
        use core::arch::x86_64::{_mm256_loadu_si256, _mm256_maddubs_epi16, _mm256_set1_epi8};
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load.
        unsafe {
            let src = &src[..32];
            Self(_mm256_maddubs_epi16(
                _mm256_loadu_si256(src.as_ptr().cast()),
                _mm256_set1_epi8(1),
            ))
        }
    }

    #[inline(always)]
    fn load_i8(src: &[i8]) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let src = &src[..16];
            Self(core::arch::x86_64::_mm256_cvtepi8_epi16(_mm_loadu_si128(
                src.as_ptr().cast(),
            )))
        }
    }

    #[inline(always)]
    fn store_i8(self, dst: &mut [i8]) {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let dst = &mut dst[..16];
            let bytes = core::arch::x86_64::_mm_packs_epi16(
                _mm256_castsi256_si128(self.0),
                _mm256_extracti128_si256::<1>(self.0),
            );
            _mm_storeu_si128(dst.as_mut_ptr().cast(), bytes);
        }
    }

    #[inline(always)]
    fn load(src: &[i16]) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let src = &src[..16];
            Self(_mm256_loadu_si256(src.as_ptr().cast()))
        }
    }

    #[inline(always)]
    fn lookup(table: &[i16; LOOKUP_TABLE], indices: &[u8]) -> Self {
        let indices: &[u8; 16] = indices[..16].try_into().expect("sixteen indices");
        // Two 32-bit gathers at `table + 2 * index` (the padding entry keeps
        // the last one inside), the low halves sign-extended and packed.
        // SAFETY: AVX2 kernels only; every 4-byte read starts at an entry
        // below 256 of the 257-entry table.
        unsafe {
            let bytes = _mm_loadu_si128(indices.as_ptr().cast());
            // The gather reads unaligned 32-bit words; it needs no alignment.
            #[allow(
                clippy::cast_ptr_alignment,
                reason = "vpgatherdd has no alignment requirement"
            )]
            let base = table.as_ptr().cast::<i32>();
            let low = _mm256_i32gather_epi32::<2>(base, _mm256_cvtepu8_epi32(bytes));
            let high =
                _mm256_i32gather_epi32::<2>(base, _mm256_cvtepu8_epi32(_mm_srli_si128::<8>(bytes)));
            let extend = |v: __m256i| _mm256_srai_epi32::<16>(_mm256_slli_epi32::<16>(v));
            // packs interleaves the 128-bit halves; the permute restores order.
            Self(_mm256_permute4x64_epi64::<0b11_01_10_00>(
                _mm256_packs_epi32(extend(low), extend(high)),
            ))
        }
    }

    #[inline(always)]
    fn lookup_u12(self, table: &[i16; HIGH_LOOKUP_TABLE]) -> Self {
        // SAFETY: AVX2 kernels only; `clamped` keeps every index in 0..=4095
        // inside the 4097-entry table.
        unsafe {
            let clamped = _mm256_min_epi16(
                _mm256_max_epi16(self.0, _mm256_setzero_si256()),
                _mm256_set1_epi16(4095),
            );
            #[allow(clippy::cast_ptr_alignment, reason = "vpgatherdd is unaligned")]
            let base = table.as_ptr().cast::<i32>();
            let lo_idx = _mm256_cvtepu16_epi32(_mm256_castsi256_si128(clamped));
            let hi_idx = _mm256_cvtepu16_epi32(_mm256_extracti128_si256::<1>(clamped));
            let low = _mm256_i32gather_epi32::<2>(base, lo_idx);
            let high = _mm256_i32gather_epi32::<2>(base, hi_idx);
            let low = _mm256_srai_epi32::<16>(_mm256_slli_epi32::<16>(low));
            let high = _mm256_srai_epi32::<16>(_mm256_slli_epi32::<16>(high));
            Self(_mm256_permute4x64_epi64::<0b11_01_10_00>(
                _mm256_packs_epi32(low, high),
            ))
        }
    }

    #[inline(always)]
    fn pair_avg_u16(pairs: &[u16]) -> Self {
        let pairs = &pairs[..32];
        // SAFETY: AVX2 kernels only; `pairs` holds 32 `u16` elements.
        unsafe {
            let p0 = _mm256_loadu_si256(pairs.as_ptr().cast());
            let p1 = _mm256_loadu_si256(pairs.as_ptr().add(16).cast());
            let mask = _mm256_set1_epi32(0xFFFF);
            let one = _mm256_set1_epi32(1);
            let avg8 = |p: __m256i| {
                let sum = _mm256_add_epi32(_mm256_and_si256(p, mask), _mm256_srli_epi32::<16>(p));
                _mm256_srli_epi32::<1>(_mm256_add_epi32(sum, one))
            };
            Self(_mm256_permute4x64_epi64::<0b11_01_10_00>(
                _mm256_packs_epi32(avg8(p0), avg8(p1)),
            ))
        }
    }

    #[inline(always)]
    fn store(self, dst: &mut [i16]) {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let dst = &mut dst[..16];
            _mm256_storeu_si256(dst.as_mut_ptr().cast(), self.0);
        }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm256_add_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn add_sat(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs); register
        // operations only.
        unsafe { Self(_mm256_adds_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm256_sub_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm256_mullo_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn mul_q15_round(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_mulhrs_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sra(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm256_sra_epi16(self.0, count(bits))) }
    }

    #[inline(always)]
    fn srl(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_srl_epi16(self.0, count(bits))) }
    }

    #[inline(always)]
    fn clamp_u8(self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            Self(_mm256_max_epi16(
                _mm256_min_epi16(self.0, _mm256_set1_epi16(255)),
                _mm256_setzero_si256(),
            ))
        }
    }

    #[inline(always)]
    fn mul_add_u8_pair(a: &[u8], b: &[u8], wa: u8, wb: u8) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load.
        unsafe {
            let (a, b) = (&a[..16], &b[..16]);
            let (a, b) = (
                _mm_loadu_si128(a.as_ptr().cast()),
                _mm_loadu_si128(b.as_ptr().cast()),
            );
            let pairs = _mm256_set_m128i(_mm_unpackhi_epi8(a, b), _mm_unpacklo_epi8(a, b));
            let weights = _mm256_set1_epi16(i16::from_le_bytes([wa, wb]));
            Self(_mm256_maddubs_epi16(pairs, weights))
        }
    }

    #[inline(always)]
    fn store_u8_sat(self, dst: &mut [u8]) {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let dst = &mut dst[..16];
            let packed = _mm_packus_epi16(
                _mm256_castsi256_si128(self.0),
                _mm256_extracti128_si256::<1>(self.0),
            );
            _mm_storeu_si128(dst.as_mut_ptr().cast(), packed);
        }
    }

    #[inline(always)]
    fn acc_zero() -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { [_mm256_setzero_si256(); 2] }
    }

    #[inline(always)]
    fn acc_mul_add(acc: Self::Acc, a: Self, coeff: i16) -> Self::Acc {
        Self::acc_mul_add2(acc, a, coeff, Self::splat(0), 0)
    }

    /// `pmaddwd` on `a` and `b` interleaved. The accumulators hold lanes in
    /// unpack order (`acc[0]`: 0-3 and 8-11, `acc[1]`: 4-7 and 12-15), which
    /// `packssdw` turns back into lane order.
    #[inline(always)]
    fn acc_mul_add2(acc: Self::Acc, a: Self, ca: i16, b: Self, cb: i16) -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            let taps = _mm256_set1_epi32(i32::from(ca as u16) | (i32::from(cb) << 16));
            [
                _mm256_add_epi32(
                    acc[0],
                    _mm256_madd_epi16(_mm256_unpacklo_epi16(a.0, b.0), taps),
                ),
                _mm256_add_epi32(
                    acc[1],
                    _mm256_madd_epi16(_mm256_unpackhi_epi16(a.0, b.0), taps),
                ),
            ]
        }
    }

    #[inline(always)]
    fn acc_vec_mul_add2(a: Self, wa: Self, b: Self, wb: Self) -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            [
                _mm256_madd_epi16(
                    _mm256_unpacklo_epi16(a.0, b.0),
                    _mm256_unpacklo_epi16(wa.0, wb.0),
                ),
                _mm256_madd_epi16(
                    _mm256_unpackhi_epi16(a.0, b.0),
                    _mm256_unpackhi_epi16(wa.0, wb.0),
                ),
            ]
        }
    }

    #[inline(always)]
    fn acc_vec_fma2(acc: Self::Acc, a: Self, wa: Self, b: Self, wb: Self) -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            let prod = Self::acc_vec_mul_add2(a, wa, b, wb);
            [
                _mm256_add_epi32(acc[0], prod[0]),
                _mm256_add_epi32(acc[1], prod[1]),
            ]
        }
    }

    #[inline(always)]
    fn acc_add(acc: Self::Acc, a: Self) -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            [
                _mm256_add_epi32(acc[0], _mm256_madd_epi16(a.0, _mm256_set1_epi16(1))),
                acc[1],
            ]
        }
    }

    #[inline(always)]
    fn acc_add_sq(acc: Self::Acc, a: Self) -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            [
                _mm256_add_epi32(acc[0], _mm256_madd_epi16(a.0, a.0)),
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
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            let (r, n) = (_mm256_set1_epi32(round), count(shift));
            let lo = _mm256_sra_epi32(_mm256_add_epi32(acc[0], r), n);
            let hi = _mm256_sra_epi32(_mm256_add_epi32(acc[1], r), n);
            // Unpack order in, lane order out (see `acc_mul_add2`).
            Self(_mm256_packs_epi32(lo, hi))
        }
    }

    #[inline(always)]
    fn acc_sum(acc: Self::Acc) -> i64 {
        sum_i32x8(acc[0]) + sum_i32x8(acc[1])
    }
}

impl I16Lanes for I16x8 {
    const LANES: usize = 8;
    type Acc = [__m128i; 2];

    #[inline(always)]
    fn min(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_min_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn max(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_max_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn abs(self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_abs_epi16(self.0)) }
    }

    #[inline(always)]
    fn with_sign_of(self, like: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_sign_epi16(self.0, like.0)) }
    }

    #[inline(always)]
    fn splat(value: i16) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm_set1_epi16(value)) }
    }

    #[inline(always)]
    fn load_u8(src: &[u8]) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let src = &src[..8];
            Self(_mm_cvtepu8_epi16(_mm_loadl_epi64(src.as_ptr().cast())))
        }
    }

    #[inline(always)]
    fn pair_sum_u8(src: &[u8]) -> Self {
        use core::arch::x86_64::{_mm_loadu_si128, _mm_maddubs_epi16, _mm_set1_epi8};
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load.
        unsafe {
            let src = &src[..16];
            Self(_mm_maddubs_epi16(
                _mm_loadu_si128(src.as_ptr().cast()),
                _mm_set1_epi8(1),
            ))
        }
    }

    #[inline(always)]
    fn load(src: &[i16]) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let src = &src[..8];
            Self(_mm_loadu_si128(src.as_ptr().cast()))
        }
    }

    #[inline(always)]
    fn store(self, dst: &mut [i16]) {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let dst = &mut dst[..8];
            _mm_storeu_si128(dst.as_mut_ptr().cast(), self.0);
        }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm_add_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn add_sat(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs); register
        // operations only.
        unsafe { Self(_mm_adds_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm_sub_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm_mullo_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn mul_q15_round(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_mulhrs_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sra(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm_sra_epi16(self.0, count(bits))) }
    }

    #[inline(always)]
    fn srl(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_srl_epi16(self.0, count(bits))) }
    }

    #[inline(always)]
    fn clamp_u8(self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            Self(_mm_max_epi16(
                _mm_min_epi16(self.0, _mm_set1_epi16(255)),
                _mm_setzero_si128(),
            ))
        }
    }

    #[inline(always)]
    fn mul_add_u8_pair(a: &[u8], b: &[u8], wa: u8, wb: u8) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load.
        unsafe {
            let (a, b) = (&a[..8], &b[..8]);
            let pairs = _mm_unpacklo_epi8(
                _mm_loadl_epi64(a.as_ptr().cast()),
                _mm_loadl_epi64(b.as_ptr().cast()),
            );
            let weights = _mm_set1_epi16(i16::from_le_bytes([wa, wb]));
            Self(_mm_maddubs_epi16(pairs, weights))
        }
    }

    #[inline(always)]
    fn store_u8_sat(self, dst: &mut [u8]) {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let dst = &mut dst[..8];
            let packed = _mm_packus_epi16(self.0, _mm_setzero_si128());
            _mm_storel_epi64(dst.as_mut_ptr().cast(), packed);
        }
    }

    #[inline(always)]
    fn acc_zero() -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { [_mm_setzero_si128(); 2] }
    }

    #[inline(always)]
    fn acc_mul_add(acc: Self::Acc, a: Self, coeff: i16) -> Self::Acc {
        Self::acc_mul_add2(acc, a, coeff, Self::splat(0), 0)
    }

    /// `pmaddwd` on `a` and `b` interleaved (`acc[0]`: lanes 0-3, `acc[1]`:
    /// lanes 4-7).
    #[inline(always)]
    fn acc_mul_add2(acc: Self::Acc, a: Self, ca: i16, b: Self, cb: i16) -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            let taps = _mm_set1_epi32(i32::from(ca as u16) | (i32::from(cb) << 16));
            [
                _mm_add_epi32(acc[0], _mm_madd_epi16(_mm_unpacklo_epi16(a.0, b.0), taps)),
                _mm_add_epi32(acc[1], _mm_madd_epi16(_mm_unpackhi_epi16(a.0, b.0), taps)),
            ]
        }
    }

    #[inline(always)]
    fn acc_add(acc: Self::Acc, a: Self) -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            [
                _mm_add_epi32(acc[0], _mm_madd_epi16(a.0, _mm_set1_epi16(1))),
                acc[1],
            ]
        }
    }

    #[inline(always)]
    fn acc_vec_mul_add2(a: Self, wa: Self, b: Self, wb: Self) -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            [
                _mm_madd_epi16(_mm_unpacklo_epi16(a.0, b.0), _mm_unpacklo_epi16(wa.0, wb.0)),
                _mm_madd_epi16(_mm_unpackhi_epi16(a.0, b.0), _mm_unpackhi_epi16(wa.0, wb.0)),
            ]
        }
    }

    #[inline(always)]
    fn acc_vec_fma2(acc: Self::Acc, a: Self, wa: Self, b: Self, wb: Self) -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            let prod = Self::acc_vec_mul_add2(a, wa, b, wb);
            [
                _mm_add_epi32(acc[0], prod[0]),
                _mm_add_epi32(acc[1], prod[1]),
            ]
        }
    }

    #[inline(always)]
    fn acc_add_sq(acc: Self::Acc, a: Self) -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { [_mm_add_epi32(acc[0], _mm_madd_epi16(a.0, a.0)), acc[1]] }
    }

    #[inline(always)]
    fn acc_round_shift_store_u8(acc: Self::Acc, round: i32, shift: u32, dst: &mut [u8]) {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let dst = &mut dst[..8];
            let words = _mm_packs_epi32(
                round_shift_x4(acc[0], round, shift),
                round_shift_x4(acc[1], round, shift),
            );
            let packed = _mm_packus_epi16(words, _mm_setzero_si128());
            _mm_storel_epi64(dst.as_mut_ptr().cast(), packed);
        }
    }

    #[inline(always)]
    fn acc_round_shift_narrow(acc: Self::Acc, round: i32, shift: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            Self(_mm_packs_epi32(
                round_shift_x4(acc[0], round, shift),
                round_shift_x4(acc[1], round, shift),
            ))
        }
    }

    #[inline(always)]
    fn acc_sum(acc: Self::Acc) -> i64 {
        sum_i32x4(acc[0]) + sum_i32x4(acc[1])
    }
}

impl I16Lanes for I16x4 {
    const LANES: usize = 4;
    type Acc = __m128i;

    #[inline(always)]
    fn min(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_min_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn max(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_max_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn abs(self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_abs_epi16(self.0)) }
    }

    #[inline(always)]
    fn with_sign_of(self, like: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_sign_epi16(self.0, like.0)) }
    }

    #[inline(always)]
    fn splat(value: i16) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            Self(_mm_unpacklo_epi64(
                _mm_set1_epi16(value),
                _mm_setzero_si128(),
            ))
        }
    }

    #[inline(always)]
    fn load_u8(src: &[u8]) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let bytes = i32::from_le_bytes(src[..4].try_into().expect("4 bytes"));
            Self(_mm_cvtepu8_epi16(_mm_cvtsi32_si128(bytes)))
        }
    }

    #[inline(always)]
    fn load(src: &[i16]) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let src = &src[..4];
            Self(_mm_loadl_epi64(src.as_ptr().cast()))
        }
    }

    #[inline(always)]
    fn store(self, dst: &mut [i16]) {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let dst = &mut dst[..4];
            _mm_storel_epi64(dst.as_mut_ptr().cast(), self.0);
        }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm_add_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn add_sat(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs); register
        // operations only.
        unsafe { Self(_mm_adds_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm_sub_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm_mullo_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn mul_q15_round(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_mulhrs_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sra(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm_sra_epi16(self.0, count(bits))) }
    }

    #[inline(always)]
    fn srl(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_srl_epi16(self.0, count(bits))) }
    }

    #[inline(always)]
    fn clamp_u8(self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            Self(_mm_max_epi16(
                _mm_min_epi16(self.0, _mm_set1_epi16(255)),
                _mm_setzero_si128(),
            ))
        }
    }

    #[inline(always)]
    fn store_u8_sat(self, dst: &mut [u8]) {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let packed = _mm_packus_epi16(self.0, _mm_setzero_si128());
            dst[..4].copy_from_slice(&_mm_cvtsi128_si32(packed).to_le_bytes());
        }
    }

    #[inline(always)]
    fn acc_zero() -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { _mm_setzero_si128() }
    }

    #[inline(always)]
    fn acc_mul_add(acc: Self::Acc, a: Self, coeff: i16) -> Self::Acc {
        Self::acc_mul_add2(acc, a, coeff, Self::splat(0), 0)
    }

    /// `pmaddwd` on the low four lanes of `a` and `b` interleaved.
    #[inline(always)]
    fn acc_mul_add2(acc: Self::Acc, a: Self, ca: i16, b: Self, cb: i16) -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            let taps = _mm_set1_epi32(i32::from(ca as u16) | (i32::from(cb) << 16));
            _mm_add_epi32(acc, _mm_madd_epi16(_mm_unpacklo_epi16(a.0, b.0), taps))
        }
    }

    #[inline(always)]
    fn acc_vec_mul_add2(a: Self, wa: Self, b: Self, wb: Self) -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { _mm_madd_epi16(_mm_unpacklo_epi16(a.0, b.0), _mm_unpacklo_epi16(wa.0, wb.0)) }
    }

    #[inline(always)]
    fn acc_vec_fma2(acc: Self::Acc, a: Self, wa: Self, b: Self, wb: Self) -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { _mm_add_epi32(acc, Self::acc_vec_mul_add2(a, wa, b, wb)) }
    }

    #[inline(always)]
    fn acc_add(acc: Self::Acc, a: Self) -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { _mm_add_epi32(acc, _mm_madd_epi16(a.0, _mm_set1_epi16(1))) }
    }

    #[inline(always)]
    fn acc_add_sq(acc: Self::Acc, a: Self) -> Self::Acc {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { _mm_add_epi32(acc, _mm_madd_epi16(a.0, a.0)) }
    }

    #[inline(always)]
    fn acc_round_shift_store_u8(acc: Self::Acc, round: i32, shift: u32, dst: &mut [u8]) {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let v = round_shift_x4(acc, round, shift);
            let packed = _mm_packus_epi16(_mm_packs_epi32(v, v), _mm_setzero_si128());
            dst[..4].copy_from_slice(&_mm_cvtsi128_si32(packed).to_le_bytes());
        }
    }

    #[inline(always)]
    fn acc_round_shift_narrow(acc: Self::Acc, round: i32, shift: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            Self(_mm_packs_epi32(
                round_shift_x4(acc, round, shift),
                _mm_setzero_si128(),
            ))
        }
    }

    #[inline(always)]
    fn acc_sum(acc: Self::Acc) -> i64 {
        sum_i32x4(acc)
    }
}
