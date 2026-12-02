//! The AVX2 / SSE4.1 16-bit filter, pair, shuffle and tile operations:
//! [`I16FilterLanes`], [`I16Pairs`], [`I16x8Shuffles`], the 8x8 tiles of
//! `I16x16` and the SAO word lanes.

use super::super::{I16FilterLanes, I16Pairs, I16x8Shuffles, packed_pair};
use super::{I16x8, I16x16, I32x4, I32x8};
use crate::simd::I16Lanes;
use core::arch::x86_64::{
    _mm_add_epi16, _mm_add_epi32, _mm_alignr_epi8, _mm_and_si128, _mm_blend_epi16, _mm_blendv_epi8,
    _mm_cmpeq_epi16, _mm_cmpgt_epi16, _mm_cvtepu8_epi16, _mm_cvtsi128_si32, _mm_extract_epi32,
    _mm_hadd_epi32, _mm_loadl_epi64, _mm_loadu_si128, _mm_madd_epi16, _mm_max_epi16, _mm_min_epi16,
    _mm_min_epu16, _mm_packs_epi32, _mm_packus_epi16, _mm_set1_epi32, _mm_setr_epi32,
    _mm_setzero_si128, _mm_shuffle_epi8, _mm_shuffle_epi32, _mm_slli_epi32, _mm_storel_epi64,
    _mm_storeu_si128, _mm_sub_epi16, _mm_subs_epu16, _mm_testz_si128, _mm_unpackhi_epi16,
    _mm_unpackhi_epi32, _mm_unpackhi_epi64, _mm_unpacklo_epi16, _mm_unpacklo_epi32,
    _mm_unpacklo_epi64, _mm256_add_epi16, _mm256_add_epi32, _mm256_alignr_epi8, _mm256_and_si256,
    _mm256_blend_epi16, _mm256_blendv_epi8, _mm256_castsi256_si128, _mm256_cmpeq_epi16,
    _mm256_cmpgt_epi16, _mm256_cvtepu8_epi16, _mm256_cvtepu32_epi64, _mm256_extracti128_si256,
    _mm256_loadu_si256, _mm256_madd_epi16, _mm256_max_epi16, _mm256_min_epi16, _mm256_min_epu16,
    _mm256_packs_epi32, _mm256_permute2x128_si256, _mm256_permute4x64_epi64, _mm256_set_m128i,
    _mm256_set1_epi32, _mm256_setr_epi8, _mm256_setzero_si256, _mm256_shuffle_epi8,
    _mm256_shuffle_epi32, _mm256_slli_epi32, _mm256_sub_epi16, _mm256_subs_epu16,
    _mm256_testz_si256, _mm256_unpackhi_epi16, _mm256_unpackhi_epi32, _mm256_unpackhi_epi64,
    _mm256_unpacklo_epi16, _mm256_unpacklo_epi32, _mm256_unpacklo_epi64,
};

impl I16FilterLanes for I16x16 {
    #[inline(always)]
    fn load_halves(lo: &[i16], hi: &[i16]) -> Self {
        let (lo, hi) = (&lo[..8], &hi[..8]);
        // SAFETY: AVX2 kernels only (module docs); `lo` and `hi` hold 8
        // values each.
        unsafe {
            Self(_mm256_set_m128i(
                _mm_loadu_si128(hi.as_ptr().cast()),
                _mm_loadu_si128(lo.as_ptr().cast()),
            ))
        }
    }

    #[inline(always)]
    fn load_u8_halves(lo: &[u8], hi: &[u8]) -> Self {
        let (lo, hi) = (&lo[..8], &hi[..8]);
        // SAFETY: AVX2 kernels only (module docs); `lo` and `hi` hold 8 bytes each.
        unsafe {
            Self(_mm256_cvtepu8_epi16(_mm_unpacklo_epi64(
                _mm_loadl_epi64(lo.as_ptr().cast()),
                _mm_loadl_epi64(hi.as_ptr().cast()),
            )))
        }
    }

    #[inline(always)]
    fn store_u8_sat_halves(self, lo: &mut [u8], hi: &mut [u8]) {
        let (lo, hi) = (&mut lo[..8], &mut hi[..8]);
        // SAFETY: AVX2 kernels only (module docs); `lo` and `hi` hold 8
        // bytes each.
        unsafe {
            let packed = _mm_packus_epi16(
                _mm256_castsi256_si128(self.0),
                _mm256_extracti128_si256::<1>(self.0),
            );
            _mm_storel_epi64(lo.as_mut_ptr().cast(), packed);
            _mm_storel_epi64(hi.as_mut_ptr().cast(), _mm_unpackhi_epi64(packed, packed));
        }
    }

    #[inline(always)]
    fn store_halves(self, lo: &mut [i16], hi: &mut [i16]) {
        let (lo, hi) = (&mut lo[..8], &mut hi[..8]);
        // SAFETY: AVX2 kernels only; `lo` and `hi` hold 8 words each.
        unsafe {
            _mm_storeu_si128(lo.as_mut_ptr().cast(), _mm256_castsi256_si128(self.0));
            _mm_storeu_si128(
                hi.as_mut_ptr().cast(),
                _mm256_extracti128_si256::<1>(self.0),
            );
        }
    }

    #[inline(always)]
    fn combine_hi_lo(self, next: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm256_permute2x128_si256::<0x21>(self.0, next.0)) }
    }

    #[inline(always)]
    fn transpose_groups8(rows: [Self; 8]) -> [Self; 8] {
        // SAFETY: AVX2 kernels only; in-lane unpacks transpose both 128-bit 8x8 tiles.
        unsafe {
            let [r0, r1, r2, r3, r4, r5, r6, r7] = rows;
            let (p0, p1) = (
                _mm256_unpacklo_epi16(r0.0, r1.0),
                _mm256_unpackhi_epi16(r0.0, r1.0),
            );
            let (p2, p3) = (
                _mm256_unpacklo_epi16(r2.0, r3.0),
                _mm256_unpackhi_epi16(r2.0, r3.0),
            );
            let (p4, p5) = (
                _mm256_unpacklo_epi16(r4.0, r5.0),
                _mm256_unpackhi_epi16(r4.0, r5.0),
            );
            let (p6, p7) = (
                _mm256_unpacklo_epi16(r6.0, r7.0),
                _mm256_unpackhi_epi16(r6.0, r7.0),
            );
            let (q0, q1) = (_mm256_unpacklo_epi32(p0, p2), _mm256_unpackhi_epi32(p0, p2));
            let (q2, q3) = (_mm256_unpacklo_epi32(p1, p3), _mm256_unpackhi_epi32(p1, p3));
            let (q4, q5) = (_mm256_unpacklo_epi32(p4, p6), _mm256_unpackhi_epi32(p4, p6));
            let (q6, q7) = (_mm256_unpacklo_epi32(p5, p7), _mm256_unpackhi_epi32(p5, p7));
            [
                Self(_mm256_unpacklo_epi64(q0, q4)),
                Self(_mm256_unpackhi_epi64(q0, q4)),
                Self(_mm256_unpacklo_epi64(q1, q5)),
                Self(_mm256_unpackhi_epi64(q1, q5)),
                Self(_mm256_unpacklo_epi64(q2, q6)),
                Self(_mm256_unpackhi_epi64(q2, q6)),
                Self(_mm256_unpacklo_epi64(q3, q7)),
                Self(_mm256_unpackhi_epi64(q3, q7)),
            ]
        }
    }

    #[inline(always)]
    fn load_quarters(rows: [&[i16]; 4]) -> Self {
        let r0 = &rows[0][..4];
        let r1 = &rows[1][..4];
        let r2 = &rows[2][..4];
        let r3 = &rows[3][..4];
        // SAFETY: AVX2 kernels only; each row slice holds 4 words (8 bytes).
        unsafe {
            let lo = _mm_unpacklo_epi64(
                _mm_loadl_epi64(r0.as_ptr().cast()),
                _mm_loadl_epi64(r1.as_ptr().cast()),
            );
            let hi = _mm_unpacklo_epi64(
                _mm_loadl_epi64(r2.as_ptr().cast()),
                _mm_loadl_epi64(r3.as_ptr().cast()),
            );
            Self(_mm256_set_m128i(hi, lo))
        }
    }

    #[inline(always)]
    fn load_u8_quarters(rows: [&[u8]; 4]) -> Self {
        let r0 = i32::from_le_bytes(rows[0][..4].try_into().unwrap());
        let r1 = i32::from_le_bytes(rows[1][..4].try_into().unwrap());
        let r2 = i32::from_le_bytes(rows[2][..4].try_into().unwrap());
        let r3 = i32::from_le_bytes(rows[3][..4].try_into().unwrap());
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm256_cvtepu8_epi16(_mm_setr_epi32(r0, r1, r2, r3))) }
    }

    #[inline(always)]
    fn store_quarters(self, rows: [&mut [i16]; 4]) {
        let [r0, r1, r2, r3] = rows;
        let (r0, r1) = (&mut r0[..4], &mut r1[..4]);
        let (r2, r3) = (&mut r2[..4], &mut r3[..4]);
        // SAFETY: AVX2 kernels only; each row slice holds 4 words (8 bytes).
        unsafe {
            let lo = _mm256_castsi256_si128(self.0);
            let hi = _mm256_extracti128_si256::<1>(self.0);
            _mm_storel_epi64(r0.as_mut_ptr().cast(), lo);
            _mm_storel_epi64(r1.as_mut_ptr().cast(), _mm_unpackhi_epi64(lo, lo));
            _mm_storel_epi64(r2.as_mut_ptr().cast(), hi);
            _mm_storel_epi64(r3.as_mut_ptr().cast(), _mm_unpackhi_epi64(hi, hi));
        }
    }

    #[inline(always)]
    fn min_u16(self, other: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm256_min_epu16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub_sat_u16(self, other: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm256_subs_epu16(self.0, other.0)) }
    }

    #[inline(always)]
    fn eq_mask(self, other: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm256_cmpeq_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn and(self, other: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm256_and_si256(self.0, other.0)) }
    }

    #[inline(always)]
    fn gt_mask(self, other: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm256_cmpgt_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn blend(self, if_set: Self, if_clear: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs). Mask lanes are all ones
        // or all zeros, so a byte blend is a lane blend.
        unsafe { Self(_mm256_blendv_epi8(if_clear.0, if_set.0, self.0)) }
    }

    #[inline(always)]
    fn any_nonzero(self) -> bool {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { _mm256_testz_si256(self.0, self.0) == 0 }
    }

    #[inline(always)]
    fn load_u8_deinterleaved(src: &[u8]) -> (Self, Self) {
        let src = &src[..32];
        // SAFETY: AVX2 kernels only; `src` holds 32 bytes and `_mm256_loadu_si256`
        // accepts 1-byte alignment.
        unsafe {
            let raw = Self(_mm256_loadu_si256(src.as_ptr().cast()));
            (raw.and(Self::splat(0x00ff)), raw.srl(8))
        }
    }

    #[inline(always)]
    fn load_u16_deinterleaved(src: &[u16]) -> (Self, Self) {
        let src = &src[..32];
        // SAFETY: AVX2 kernels only; `src` holds 32 `u16` elements (64 bytes).
        unsafe {
            let v0 = _mm256_loadu_si256(src.as_ptr().cast());
            let v1 = _mm256_loadu_si256(src.as_ptr().add(16).cast());
            let shuf = _mm256_setr_epi8(
                0, 1, 4, 5, 8, 9, 12, 13, 2, 3, 6, 7, 10, 11, 14, 15, 0, 1, 4, 5, 8, 9, 12, 13, 2,
                3, 6, 7, 10, 11, 14, 15,
            );
            let s0 = _mm256_shuffle_epi8(v0, shuf);
            let s1 = _mm256_shuffle_epi8(v1, shuf);
            let even = _mm256_permute4x64_epi64::<0b11_01_10_00>(_mm256_unpacklo_epi64(s0, s1));
            let odd = _mm256_permute4x64_epi64::<0b11_01_10_00>(_mm256_unpackhi_epi64(s0, s1));
            (Self(even), Self(odd))
        }
    }

    #[inline(always)]
    fn combine_mid_halves(self, next: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm256_permute2x128_si256::<0x21>(self.0, next.0)) }
    }

    #[inline(always)]
    fn shift_quarter(self, next: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe {
            let mid = _mm256_permute2x128_si256::<0x21>(self.0, next.0);
            Self(_mm256_alignr_epi8::<8>(mid, self.0))
        }
    }

    #[inline(always)]
    fn expand_alf_params(blocks: &[[i16; 12]]) -> [[Self; 2]; 6] {
        let b = &blocks[..4];
        // `_mm256_unpacklo_epi16` places block 0 in lane 0 and block 2 in lane 1;
        // `_mm256_unpackhi_epi16` places block 1 in lane 0 and block 3 in lane 1
        // (matching VVdeC `simdFilter7x7Blk<AVX2>`).
        // SAFETY: AVX2 kernels only; each block has 12 `i16` elements (24 bytes).
        unsafe {
            let lo0 = _mm256_set_m128i(
                _mm_loadu_si128(b[2].as_ptr().cast()),
                _mm_loadu_si128(b[0].as_ptr().cast()),
            );
            let hi0 = _mm256_set_m128i(
                _mm_loadl_epi64(b[2].as_ptr().add(8).cast()),
                _mm_loadl_epi64(b[0].as_ptr().add(8).cast()),
            );
            let lo1 = _mm256_set_m128i(
                _mm_loadu_si128(b[3].as_ptr().cast()),
                _mm_loadu_si128(b[1].as_ptr().cast()),
            );
            let hi1 = _mm256_set_m128i(
                _mm_loadl_epi64(b[3].as_ptr().add(8).cast()),
                _mm_loadl_epi64(b[1].as_ptr().add(8).cast()),
            );
            [
                [
                    Self(_mm256_shuffle_epi32::<0x00>(lo0)),
                    Self(_mm256_shuffle_epi32::<0x00>(lo1)),
                ],
                [
                    Self(_mm256_shuffle_epi32::<0x55>(lo0)),
                    Self(_mm256_shuffle_epi32::<0x55>(lo1)),
                ],
                [
                    Self(_mm256_shuffle_epi32::<0xAA>(lo0)),
                    Self(_mm256_shuffle_epi32::<0xAA>(lo1)),
                ],
                [
                    Self(_mm256_shuffle_epi32::<0xFF>(lo0)),
                    Self(_mm256_shuffle_epi32::<0xFF>(lo1)),
                ],
                [
                    Self(_mm256_shuffle_epi32::<0x00>(hi0)),
                    Self(_mm256_shuffle_epi32::<0x00>(hi1)),
                ],
                [
                    Self(_mm256_shuffle_epi32::<0x55>(hi0)),
                    Self(_mm256_shuffle_epi32::<0x55>(hi1)),
                ],
            ]
        }
    }

    #[inline(always)]
    fn splat_alf_pair(t0: i16, t1: i16) -> [Self; 2] {
        // SAFETY: AVX2 kernels only (module docs).
        let v = unsafe { Self(_mm256_set1_epi32(packed_pair(t0, t1))) };
        [v, v]
    }

    #[inline(always)]
    fn acc_alf_clipped_pair(
        acc: Self::Acc,
        (a0, b0): (Self, Self),
        (a1, b1): (Self, Self),
        centre: Self,
        lim: [Self; 2],
        coeff: [Self; 2],
    ) -> Self::Acc {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe {
            let v00 = _mm256_sub_epi16(a0.0, centre.0);
            let v10 = _mm256_sub_epi16(a1.0, centre.0);
            let v01 = _mm256_sub_epi16(b0.0, centre.0);
            let v11 = _mm256_sub_epi16(b1.0, centre.0);
            let (mut u0, mut u1) = (
                _mm256_unpacklo_epi16(v00, v10),
                _mm256_unpackhi_epi16(v00, v10),
            );
            let (mut u2, mut u3) = (
                _mm256_unpacklo_epi16(v01, v11),
                _mm256_unpackhi_epi16(v01, v11),
            );
            let zero = _mm256_setzero_si256();
            let (neg0, neg1) = (
                _mm256_sub_epi16(zero, lim[0].0),
                _mm256_sub_epi16(zero, lim[1].0),
            );
            u0 = _mm256_max_epi16(_mm256_min_epi16(u0, lim[0].0), neg0);
            u1 = _mm256_max_epi16(_mm256_min_epi16(u1, lim[1].0), neg1);
            u2 = _mm256_max_epi16(_mm256_min_epi16(u2, lim[0].0), neg0);
            u3 = _mm256_max_epi16(_mm256_min_epi16(u3, lim[1].0), neg1);
            let sum_lo = _mm256_add_epi16(u0, u2);
            let sum_hi = _mm256_add_epi16(u1, u3);
            [
                _mm256_add_epi32(acc[0], _mm256_madd_epi16(sum_lo, coeff[0].0)),
                _mm256_add_epi32(acc[1], _mm256_madd_epi16(sum_hi, coeff[1].0)),
            ]
        }
    }

    #[inline(always)]
    fn acc_alf_linear_pair(acc: Self::Acc, d0: Self, d1: Self, coeff: [Self; 2]) -> Self::Acc {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe {
            let lo = _mm256_unpacklo_epi16(d0.0, d1.0);
            let hi = _mm256_unpackhi_epi16(d0.0, d1.0);
            [
                _mm256_add_epi32(acc[0], _mm256_madd_epi16(lo, coeff[0].0)),
                _mm256_add_epi32(acc[1], _mm256_madd_epi16(hi, coeff[1].0)),
            ]
        }
    }

    #[inline(always)]
    fn expand_alf_pair(blocks: &[[i16; 12]], p: usize) -> [Self; 2] {
        let b = &blocks[..4];
        let t = 2 * p;
        assert!(t + 1 < 12);
        // SAFETY: AVX2 kernels only; `t + 1 < 12` checked above so reading 4 bytes at `t` is in-bounds.
        unsafe {
            let p0 = b[0].as_ptr().add(t).cast::<i32>().read_unaligned();
            let p1 = b[1].as_ptr().add(t).cast::<i32>().read_unaligned();
            let p2 = b[2].as_ptr().add(t).cast::<i32>().read_unaligned();
            let p3 = b[3].as_ptr().add(t).cast::<i32>().read_unaligned();
            let wide = _mm256_cvtepu32_epi64(_mm_setr_epi32(p0, p1, p2, p3));
            let shuf0 = _mm256_setr_epi8(
                0, 1, 0, 1, 0, 1, 0, 1, 8, 9, 8, 9, 8, 9, 8, 9, 0, 1, 0, 1, 0, 1, 0, 1, 8, 9, 8, 9,
                8, 9, 8, 9,
            );
            let shuf1 = _mm256_setr_epi8(
                2, 3, 2, 3, 2, 3, 2, 3, 10, 11, 10, 11, 10, 11, 10, 11, 2, 3, 2, 3, 2, 3, 2, 3, 10,
                11, 10, 11, 10, 11, 10, 11,
            );
            [
                Self(_mm256_shuffle_epi8(wide, shuf0)),
                Self(_mm256_shuffle_epi8(wide, shuf1)),
            ]
        }
    }
}

impl I16FilterLanes for I16x8 {
    #[inline(always)]
    fn load_halves(lo: &[i16], hi: &[i16]) -> Self {
        let (lo, hi) = (&lo[..4], &hi[..4]);
        // SAFETY: AVX2 kernels only (module docs); `lo` and `hi` hold 4
        // values (8 bytes) each.
        unsafe {
            Self(_mm_unpacklo_epi64(
                _mm_loadl_epi64(lo.as_ptr().cast()),
                _mm_loadl_epi64(hi.as_ptr().cast()),
            ))
        }
    }

    #[inline(always)]
    fn load_u8_halves(lo: &[u8], hi: &[u8]) -> Self {
        let lo = i32::from_le_bytes(lo[..4].try_into().unwrap());
        let hi = i32::from_le_bytes(hi[..4].try_into().unwrap());
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm_cvtepu8_epi16(_mm_setr_epi32(lo, hi, 0, 0))) }
    }

    #[inline(always)]
    fn store_u8_sat_halves(self, lo: &mut [u8], hi: &mut [u8]) {
        // SAFETY: AVX2 kernels only (module docs).
        let (lo_bytes, hi_bytes) = unsafe {
            let packed = _mm_packus_epi16(self.0, self.0);
            (_mm_cvtsi128_si32(packed), _mm_extract_epi32::<1>(packed))
        };
        lo[..4].copy_from_slice(&lo_bytes.to_le_bytes());
        hi[..4].copy_from_slice(&hi_bytes.to_le_bytes());
    }

    #[inline(always)]
    fn store_halves(self, lo: &mut [i16], hi: &mut [i16]) {
        let (lo, hi) = (&mut lo[..4], &mut hi[..4]);
        // SAFETY: AVX2 kernels only; `lo` and `hi` hold 4 words (8 bytes) each.
        unsafe {
            _mm_storel_epi64(lo.as_mut_ptr().cast(), self.0);
            _mm_storel_epi64(hi.as_mut_ptr().cast(), _mm_unpackhi_epi64(self.0, self.0));
        }
    }

    #[inline(always)]
    fn combine_hi_lo(self, next: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm_alignr_epi8::<8>(next.0, self.0)) }
    }

    #[inline(always)]
    fn min_u16(self, other: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm_min_epu16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub_sat_u16(self, other: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm_subs_epu16(self.0, other.0)) }
    }

    #[inline(always)]
    fn eq_mask(self, other: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm_cmpeq_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn and(self, other: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm_and_si128(self.0, other.0)) }
    }

    #[inline(always)]
    fn gt_mask(self, other: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm_cmpgt_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn blend(self, if_set: Self, if_clear: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs). Mask lanes are all ones
        // or all zeros, so a byte blend is a lane blend.
        unsafe { Self(_mm_blendv_epi8(if_clear.0, if_set.0, self.0)) }
    }

    #[inline(always)]
    fn combine_mid_halves(self, next: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm_alignr_epi8::<8>(next.0, self.0)) }
    }

    #[inline(always)]
    fn shift_quarter(self, next: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm_alignr_epi8::<4>(next.0, self.0)) }
    }

    #[inline(always)]
    fn expand_alf_params(blocks: &[[i16; 12]]) -> [[Self; 2]; 6] {
        let b = &blocks[..2];
        // SAFETY: AVX2 kernels only; each block has 12 `i16` elements (24 bytes).
        unsafe {
            let lo0 = _mm_loadu_si128(b[0].as_ptr().cast());
            let hi0 = _mm_loadl_epi64(b[0].as_ptr().add(8).cast());
            let lo1 = _mm_loadu_si128(b[1].as_ptr().cast());
            let hi1 = _mm_loadl_epi64(b[1].as_ptr().add(8).cast());
            [
                [
                    Self(_mm_shuffle_epi32::<0x00>(lo0)),
                    Self(_mm_shuffle_epi32::<0x00>(lo1)),
                ],
                [
                    Self(_mm_shuffle_epi32::<0x55>(lo0)),
                    Self(_mm_shuffle_epi32::<0x55>(lo1)),
                ],
                [
                    Self(_mm_shuffle_epi32::<0xAA>(lo0)),
                    Self(_mm_shuffle_epi32::<0xAA>(lo1)),
                ],
                [
                    Self(_mm_shuffle_epi32::<0xFF>(lo0)),
                    Self(_mm_shuffle_epi32::<0xFF>(lo1)),
                ],
                [
                    Self(_mm_shuffle_epi32::<0x00>(hi0)),
                    Self(_mm_shuffle_epi32::<0x00>(hi1)),
                ],
                [
                    Self(_mm_shuffle_epi32::<0x55>(hi0)),
                    Self(_mm_shuffle_epi32::<0x55>(hi1)),
                ],
            ]
        }
    }

    #[inline(always)]
    fn splat_alf_pair(t0: i16, t1: i16) -> [Self; 2] {
        // SAFETY: AVX2 kernels only (module docs).
        let v = unsafe { Self(_mm_set1_epi32(packed_pair(t0, t1))) };
        [v, v]
    }

    #[inline(always)]
    fn acc_alf_clipped_pair(
        acc: Self::Acc,
        (a0, b0): (Self, Self),
        (a1, b1): (Self, Self),
        centre: Self,
        lim: [Self; 2],
        coeff: [Self; 2],
    ) -> Self::Acc {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe {
            let v00 = _mm_sub_epi16(a0.0, centre.0);
            let v10 = _mm_sub_epi16(a1.0, centre.0);
            let v01 = _mm_sub_epi16(b0.0, centre.0);
            let v11 = _mm_sub_epi16(b1.0, centre.0);
            let (mut u0, mut u1) = (_mm_unpacklo_epi16(v00, v10), _mm_unpackhi_epi16(v00, v10));
            let (mut u2, mut u3) = (_mm_unpacklo_epi16(v01, v11), _mm_unpackhi_epi16(v01, v11));
            let zero = _mm_setzero_si128();
            let (neg0, neg1) = (_mm_sub_epi16(zero, lim[0].0), _mm_sub_epi16(zero, lim[1].0));
            u0 = _mm_max_epi16(_mm_min_epi16(u0, lim[0].0), neg0);
            u1 = _mm_max_epi16(_mm_min_epi16(u1, lim[1].0), neg1);
            u2 = _mm_max_epi16(_mm_min_epi16(u2, lim[0].0), neg0);
            u3 = _mm_max_epi16(_mm_min_epi16(u3, lim[1].0), neg1);
            let sum_lo = _mm_add_epi16(u0, u2);
            let sum_hi = _mm_add_epi16(u1, u3);
            [
                _mm_add_epi32(acc[0], _mm_madd_epi16(sum_lo, coeff[0].0)),
                _mm_add_epi32(acc[1], _mm_madd_epi16(sum_hi, coeff[1].0)),
            ]
        }
    }

    #[inline(always)]
    fn acc_alf_linear_pair(acc: Self::Acc, d0: Self, d1: Self, coeff: [Self; 2]) -> Self::Acc {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe {
            let lo = _mm_unpacklo_epi16(d0.0, d1.0);
            let hi = _mm_unpackhi_epi16(d0.0, d1.0);
            [
                _mm_add_epi32(acc[0], _mm_madd_epi16(lo, coeff[0].0)),
                _mm_add_epi32(acc[1], _mm_madd_epi16(hi, coeff[1].0)),
            ]
        }
    }

    #[inline(always)]
    fn any_nonzero(self) -> bool {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { _mm_testz_si128(self.0, self.0) == 0 }
    }

    #[inline(always)]
    fn transpose_groups8(rows: [Self; 8]) -> [Self; 8] {
        // SAFETY: AVX2 kernels only; in-lane unpacks transpose the 8x8 tile.
        unsafe {
            let [r0, r1, r2, r3, r4, r5, r6, r7] = rows;
            let (p0, p1) = (
                _mm_unpacklo_epi16(r0.0, r1.0),
                _mm_unpackhi_epi16(r0.0, r1.0),
            );
            let (p2, p3) = (
                _mm_unpacklo_epi16(r2.0, r3.0),
                _mm_unpackhi_epi16(r2.0, r3.0),
            );
            let (p4, p5) = (
                _mm_unpacklo_epi16(r4.0, r5.0),
                _mm_unpackhi_epi16(r4.0, r5.0),
            );
            let (p6, p7) = (
                _mm_unpacklo_epi16(r6.0, r7.0),
                _mm_unpackhi_epi16(r6.0, r7.0),
            );
            let (q0, q1) = (_mm_unpacklo_epi32(p0, p2), _mm_unpackhi_epi32(p0, p2));
            let (q2, q3) = (_mm_unpacklo_epi32(p1, p3), _mm_unpackhi_epi32(p1, p3));
            let (q4, q5) = (_mm_unpacklo_epi32(p4, p6), _mm_unpackhi_epi32(p4, p6));
            let (q6, q7) = (_mm_unpacklo_epi32(p5, p7), _mm_unpackhi_epi32(p5, p7));
            [
                Self(_mm_unpacklo_epi64(q0, q4)),
                Self(_mm_unpackhi_epi64(q0, q4)),
                Self(_mm_unpacklo_epi64(q1, q5)),
                Self(_mm_unpackhi_epi64(q1, q5)),
                Self(_mm_unpacklo_epi64(q2, q6)),
                Self(_mm_unpackhi_epi64(q2, q6)),
                Self(_mm_unpacklo_epi64(q3, q7)),
                Self(_mm_unpackhi_epi64(q3, q7)),
            ]
        }
    }
}

impl I16Pairs for I16x16 {
    type Pairs = I32x8;

    #[inline(always)]
    fn splat_pair(first: i16, second: i16) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm256_set1_epi32(packed_pair(first, second))) }
    }

    #[inline(always)]
    fn pair_dot(self, other: Self) -> I32x8 {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { I32x8(_mm256_madd_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn narrow_pairs(low: I32x8, high: I32x8) -> Self {
        // `packs` interleaves the 128-bit halves (low 0-3, high 0-3, low
        // 4-7, high 4-7); the permute restores lane order.
        // SAFETY: AVX2 kernels only (module docs).
        unsafe {
            Self(_mm256_permute4x64_epi64::<0b11_01_10_00>(
                _mm256_packs_epi32(low.0, high.0),
            ))
        }
    }

    #[inline(always)]
    fn interleave_pairs(even: I32x8, odd: I32x8) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe {
            Self(_mm256_blend_epi16::<0xAA>(
                even.0,
                _mm256_slli_epi32::<16>(odd.0),
            ))
        }
    }
}

impl I16Pairs for I16x8 {
    type Pairs = I32x4;

    #[inline(always)]
    fn splat_pair(first: i16, second: i16) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm_set1_epi32(packed_pair(first, second))) }
    }

    #[inline(always)]
    fn pair_dot(self, other: Self) -> I32x4 {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { I32x4(_mm_madd_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn narrow_pairs(low: I32x4, high: I32x4) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm_packs_epi32(low.0, high.0)) }
    }

    #[inline(always)]
    fn interleave_pairs(even: I32x4, odd: I32x4) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm_blend_epi16::<0xAA>(even.0, _mm_slli_epi32::<16>(odd.0))) }
    }
}

impl I16x8Shuffles for I16x8 {
    #[inline(always)]
    fn zip_pairs_lo(self, other: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(core::arch::x86_64::_mm_unpacklo_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn zip_pairs_hi(self, other: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(core::arch::x86_64::_mm_unpackhi_epi32(self.0, other.0)) }
    }
    type Wide = I32x4;

    #[inline(always)]
    fn shuffle_bytes(self, pattern: &[u8; 16]) -> Self {
        // SAFETY: AVX2 kernels only (module docs); `pattern` holds 16 bytes.
        // `pshufb` zeroes the bytes whose pattern has bit 7 set.
        unsafe {
            Self(_mm_shuffle_epi8(
                self.0,
                _mm_loadu_si128(pattern.as_ptr().cast()),
            ))
        }
    }

    #[inline(always)]
    fn zip_lo(self, other: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm_unpacklo_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn zip_hi(self, other: Self) -> Self {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { Self(_mm_unpackhi_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn madd(self, other: Self) -> I32x4 {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe { I32x4(_mm_madd_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sum_lanes4(x: [I32x4; 4]) -> I32x4 {
        // SAFETY: AVX2 kernels only (module docs).
        unsafe {
            I32x4(_mm_hadd_epi32(
                _mm_hadd_epi32(x[0].0, x[1].0),
                _mm_hadd_epi32(x[2].0, x[3].0),
            ))
        }
    }
}

impl crate::simd::I16x8Tiles for I16x16 {
    #[inline(always)]
    fn splat_segments(values: &[i16; 8]) -> Self {
        const SELECT: [u8; 32] = [
            0, 1, 0, 1, 0, 1, 0, 1, 2, 3, 2, 3, 2, 3, 2, 3, 4, 5, 4, 5, 4, 5, 4, 5, 6, 7, 6, 7, 6,
            7, 6, 7,
        ];
        // SAFETY: enabled ISA; eight words and one complete shuffle vector.
        unsafe {
            let data = _mm_loadu_si128(values.as_ptr().cast());
            Self(_mm256_shuffle_epi8(
                _mm256_set_m128i(data, data),
                _mm256_loadu_si256(SELECT.as_ptr().cast()),
            ))
        }
    }
    #[inline(always)]
    fn zip_tiles_lo(self, other: Self) -> Self {
        // SAFETY: private lanes run only inside an AVX2 entry point.
        unsafe { Self(_mm256_unpacklo_epi16(self.0, other.0)) }
    }
    #[inline(always)]
    fn zip_tiles_hi(self, other: Self) -> Self {
        // SAFETY: as above; unpacks stay inside each 128-bit tile.
        unsafe { Self(_mm256_unpackhi_epi16(self.0, other.0)) }
    }
    #[inline(always)]
    fn shuffle_tiles(self, pattern: &[u8; 16]) -> Self {
        // SAFETY: enabled ISA; the pattern is exactly sixteen readable bytes.
        unsafe {
            let p = _mm_loadu_si128(pattern.as_ptr().cast());
            Self(_mm256_shuffle_epi8(self.0, _mm256_set_m128i(p, p)))
        }
    }
    #[inline(always)]
    fn load_tiles8(rows: [&[u8]; 4]) -> Self {
        let (a, b) = (&rows[0][..8], &rows[1][..8]);
        // SAFETY: enabled ISA; each load reads eight checked bytes.
        unsafe {
            Self(_mm256_cvtepu8_epi16(_mm_unpacklo_epi64(
                _mm_loadl_epi64(a.as_ptr().cast()),
                _mm_loadl_epi64(b.as_ptr().cast()),
            )))
        }
    }
    #[inline(always)]
    fn store_tiles8(self, rows: [&mut [u8]; 4]) {
        let [a, b, _, _] = rows;
        self.store_u8_sat_halves(a, b);
    }
    #[inline(always)]
    fn load_u16_tiles8(rows: [&[u16]; 4]) -> Self {
        let (a, b) = (&rows[0][..8], &rows[1][..8]);
        // SAFETY: enabled ISA; each load reads eight checked `u16` samples.
        unsafe {
            Self(_mm256_set_m128i(
                _mm_loadu_si128(b.as_ptr().cast()),
                _mm_loadu_si128(a.as_ptr().cast()),
            ))
        }
    }
    #[inline(always)]
    fn store_u16_tiles8(self, rows: [&mut [u16]; 4], max_val: i16) {
        let [a, b, _, _] = rows;
        let (a, b) = (&mut a[..8], &mut b[..8]);
        let clamped = self.max(Self::splat(0)).min(Self::splat(max_val)).0;
        // SAFETY: enabled ISA; each destination has eight writable `u16` samples.
        unsafe {
            _mm_storeu_si128(a.as_mut_ptr().cast(), _mm256_castsi256_si128(clamped));
            _mm_storeu_si128(
                b.as_mut_ptr().cast(),
                _mm256_extracti128_si256::<1>(clamped),
            );
        }
    }
}

impl crate::sao::high_simd::SaoWordLanes for I16x16 {
    #[inline(always)]
    fn offset_table(offsets: [i16; 8]) -> Self {
        use core::arch::x86_64::{_mm_loadu_si128, _mm256_broadcastsi128_si256};
        // SAFETY: the table is eight readable words, in the AVX2 SAO entry.
        unsafe {
            Self(_mm256_broadcastsi128_si256(_mm_loadu_si128(
                offsets.as_ptr().cast(),
            )))
        }
    }

    #[inline(always)]
    fn select_offset<const BIAS: i16>(self, table: Self) -> Self {
        use core::arch::x86_64::{
            _mm256_add_epi16, _mm256_mullo_epi16, _mm256_set1_epi16, _mm256_shuffle_epi8,
        };
        // SAFETY: called from AVX2 SAO. The two byte indices within each
        // word select the full signed offset, even outside the i8 range.
        unsafe {
            let index = _mm256_add_epi16(
                _mm256_mullo_epi16(self.0, _mm256_set1_epi16(0x0202)),
                _mm256_set1_epi16(BIAS * 0x0202 + 0x0100),
            );
            Self(_mm256_shuffle_epi8(table.0, index))
        }
    }
}
