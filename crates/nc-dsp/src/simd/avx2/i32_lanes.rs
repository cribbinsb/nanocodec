//! The AVX2 / SSE4.1 32-bit lane types' arithmetic: [`I32Lanes`] and
//! [`WordPairLanes`] for `I32x8` and `I32x4`, with their reductions and tile
//! transposes.

use super::super::{I32Lanes, WordPairLanes};
use super::{I32x4, I32x8, WordPairs8, count};
use core::arch::x86_64::{
    __m128i, __m256i, _mm_abs_epi32, _mm_add_epi16, _mm_add_epi32, _mm_blendv_epi8,
    _mm_castsi128_ps, _mm_cmpeq_epi32, _mm_cmpgt_epi32, _mm_cvtepi16_epi32, _mm_cvtepu8_epi16,
    _mm_cvtepu8_epi32, _mm_cvtepu16_epi32, _mm_cvtsi32_si128, _mm_cvtsi128_si32, _mm_loadl_epi64,
    _mm_loadu_si128, _mm_max_epi32, _mm_min_epi32, _mm_movemask_ps, _mm_mullo_epi32, _mm_or_si128,
    _mm_packs_epi32, _mm_packus_epi16, _mm_packus_epi32, _mm_set1_epi32, _mm_setzero_si128,
    _mm_sign_epi32, _mm_sll_epi32, _mm_sra_epi32, _mm_srl_epi32, _mm_srli_si128, _mm_storel_epi64,
    _mm_storeu_si128, _mm_sub_epi32, _mm_unpackhi_epi32, _mm_unpackhi_epi64, _mm_unpacklo_epi32,
    _mm_unpacklo_epi64, _mm256_abs_epi32, _mm256_add_epi32, _mm256_blendv_epi8,
    _mm256_castsi256_ps, _mm256_castsi256_si128, _mm256_cmpeq_epi32, _mm256_cmpgt_epi32,
    _mm256_cvtepi16_epi32, _mm256_cvtepu16_epi32, _mm256_extracti128_si256, _mm256_loadu_si256,
    _mm256_max_epi32, _mm256_min_epi32, _mm256_movemask_ps, _mm256_mullo_epi32, _mm256_or_si256,
    _mm256_packs_epi32, _mm256_permute2x128_si256, _mm256_permute4x64_epi64, _mm256_set1_epi32,
    _mm256_setzero_si256, _mm256_sign_epi32, _mm256_sll_epi32, _mm256_sra_epi32, _mm256_srl_epi32,
    _mm256_storeu_si256, _mm256_sub_epi32, _mm256_testz_si256, _mm256_unpackhi_epi32,
    _mm256_unpackhi_epi64, _mm256_unpacklo_epi32, _mm256_unpacklo_epi64,
};
use core::mem::MaybeUninit;

impl WordPairLanes for I32x8 {
    type Pairs = WordPairs8;

    #[inline(always)]
    fn transpose_registers(rows: &[Self], columns: &mut [Self]) {
        columns.copy_from_slice(&transpose_i32x8(rows));
    }

    #[inline(always)]
    fn word_pairs(self, high: Self) -> WordPairs8 {
        I32x8::word_pairs(self, high)
    }

    #[inline(always)]
    fn checked_word_pairs<const N: usize>(values: &[Self; N]) -> Option<[WordPairs8; N]> {
        // SAFETY: lane methods run only in the AVX2 kernel's ISA context.
        unsafe {
            let zero = _mm256_setzero_si256();
            let bias = _mm256_set1_epi32(32768);
            let mut combined = zero;
            let mut pairs = [WordPairs8(zero); N];
            for (out, [lo, hi]) in pairs.iter_mut().zip(values.as_chunks::<2>().0) {
                let lo_biased = _mm256_add_epi32(lo.0, bias);
                let hi_biased = _mm256_add_epi32(hi.0, bias);
                combined = _mm256_or_si256(combined, _mm256_or_si256(lo_biased, hi_biased));
                *out = lo.word_pairs(*hi);
            }
            // The high word clears exactly for -32768..=32767 after adding
            // the bias modulo 2^32.
            if _mm256_testz_si256(combined, _mm256_set1_epi32(-65536)) != 0 {
                Some(pairs)
            } else {
                None
            }
        }
    }

    #[inline(always)]
    fn pair_dot(pairs: WordPairs8, weights: i32) -> Self {
        pairs.dot(weights)
    }
}

impl I32Lanes for I32x8 {
    const LANES: usize = 8;

    #[inline(always)]
    fn splat(value: i32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm256_set1_epi32(value)) }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm256_add_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm256_sub_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let sum = _mm256_add_epi32(
                _mm256_mullo_epi32(a.0, _mm256_set1_epi32(w0)),
                _mm256_mullo_epi32(b.0, _mm256_set1_epi32(w1)),
            );
            let rounded = _mm256_add_epi32(sum, _mm256_set1_epi32(1 << (bit - 1)));
            Self(_mm256_sra_epi32(rounded, count(bit)))
        }
    }

    #[inline(always)]
    fn clamp16(self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            Self(_mm256_max_epi32(
                _mm256_min_epi32(self.0, _mm256_set1_epi32(i32::from(i16::MAX))),
                _mm256_set1_epi32(i32::from(i16::MIN)),
            ))
        }
    }

    #[inline(always)]
    fn round_shift(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            if bits == 0 {
                return self;
            }
            let rounded = _mm256_add_epi32(self.0, _mm256_set1_epi32(1 << (bits - 1)));
            Self(_mm256_sra_epi32(rounded, count(bits)))
        }
    }

    #[inline(always)]
    fn shl(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm256_sll_epi32(self.0, count(bits))) }
    }

    #[inline(always)]
    fn mul_scalar(self, c: i32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_mullo_epi32(self.0, _mm256_set1_epi32(c))) }
    }

    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_mullo_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn abs(self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_abs_epi32(self.0)) }
    }

    #[inline(always)]
    fn shr_logical(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_srl_epi32(self.0, count(bits))) }
    }

    #[inline(always)]
    fn sra(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_sra_epi32(self.0, count(bits))) }
    }

    #[inline(always)]
    fn min(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_min_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn max(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_max_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn with_sign_of(self, like: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            Self(_mm256_sign_epi32(
                self.0,
                _mm256_or_si256(like.0, _mm256_set1_epi32(1)),
            ))
        }
    }

    #[inline(always)]
    fn count_nonzero(self) -> u32 {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            let zero = _mm256_cmpeq_epi32(self.0, _mm256_setzero_si256());
            8 - (_mm256_movemask_ps(_mm256_castsi256_ps(zero)) as u32).count_ones()
        }
    }

    #[inline(always)]
    fn load(src: &[i32]) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let src = &src[..8];
            Self(_mm256_loadu_si256(src.as_ptr().cast()))
        }
    }

    #[inline(always)]
    fn store(self, dst: &mut [i32]) {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let dst = &mut dst[..8];
            _mm256_storeu_si256(dst.as_mut_ptr().cast(), self.0);
        }
    }

    #[inline(always)]
    fn load_i16(src: &[i16]) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let src = &src[..8];
            Self(_mm256_cvtepi16_epi32(_mm_loadu_si128(src.as_ptr().cast())))
        }
    }

    #[inline(always)]
    fn add_to_u8(self, dst: &mut [u8]) {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let dst = &mut dst[..8];
            let residual = _mm_packs_epi32(
                _mm256_castsi256_si128(self.0),
                _mm256_extracti128_si256::<1>(self.0),
            );
            let pred = _mm_cvtepu8_epi16(_mm_loadl_epi64(dst.as_ptr().cast()));
            // Saturating the residual to 16 bits cannot change the clipped sum.
            let sum = _mm_packus_epi16(_mm_add_epi16(residual, pred), _mm_setzero_si128());
            _mm_storel_epi64(dst.as_mut_ptr().cast(), sum);
        }
    }

    #[inline(always)]
    fn add_constant_u8(residual: i32, n: usize, dst: &mut [u8], stride: usize) {
        // SAFETY: AVX2 kernels only; caller's slice covers `n` rows at `stride`.
        unsafe {
            crate::constant_add::add::<crate::constant_add::avx2::Bytes>(
                residual, n, n, dst, stride,
            );
        }
    }

    #[inline(always)]
    fn add_to_u16(self, dst: &mut [u16], max_val: i32) {
        let dst = &mut dst[..8];
        // SAFETY: AVX2 kernels only; `dst` holds 8 `u16` samples.
        unsafe {
            let pred = _mm256_cvtepu16_epi32(_mm_loadu_si128(dst.as_ptr().cast()));
            let sum = _mm256_min_epi32(
                _mm256_max_epi32(_mm256_add_epi32(pred, self.0), _mm256_setzero_si256()),
                _mm256_set1_epi32(max_val),
            );
            let packed = _mm_packus_epi32(
                _mm256_castsi256_si128(sum),
                _mm256_extracti128_si256::<1>(sum),
            );
            _mm_storeu_si128(dst.as_mut_ptr().cast(), packed);
        }
    }

    #[inline(always)]
    fn store_transposed(rows: &[Self], dst: &mut [MaybeUninit<i32>], dst_stride: usize) {
        for (r, value) in transpose_i32x8(rows).into_iter().enumerate() {
            let dst = &mut dst[r * dst_stride..][..Self::LANES];
            // SAFETY: ISA enabled; the slice covers one complete vector.
            unsafe {
                _mm256_storeu_si256(dst.as_mut_ptr().cast(), value.0);
            }
        }
    }

    #[inline(always)]
    fn store_sat16(self, dst: &mut [i16]) {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let dst = &mut dst[..8];
            let words = _mm_packs_epi32(
                _mm256_castsi256_si128(self.0),
                _mm256_extracti128_si256::<1>(self.0),
            );
            _mm_storeu_si128(dst.as_mut_ptr().cast(), words);
        }
    }

    #[inline(always)]
    fn store_sat16_pair(low: Self, high: Self, dst: &mut [i16]) {
        /// `vpermq` order putting the pack's `low` quads before its `high`
        /// quads.
        const LOW_THEN_HIGH: i32 = 0b11_01_10_00;
        let dst = &mut dst[..16];
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // `dst` holds 16 values.
        unsafe {
            let words =
                _mm256_permute4x64_epi64::<LOW_THEN_HIGH>(_mm256_packs_epi32(low.0, high.0));
            _mm256_storeu_si256(dst.as_mut_ptr().cast(), words);
        }
    }

    #[inline(always)]
    fn store_transposed_sat16(rows: &[Self], dst: &mut [MaybeUninit<i16>], dst_stride: usize) {
        /// `vpermq` order putting each pack's first-row quads before its
        /// second-row quads.
        const ROWS_IN_HALVES: i32 = 0b11_01_10_00;
        let out = transpose_i32x8(rows);
        for (r, pair) in out.as_chunks::<2>().0.iter().enumerate() {
            // SAFETY: ISA enabled; each slice covers one complete 8-lane row.
            unsafe {
                let words = _mm256_permute4x64_epi64::<ROWS_IN_HALVES>(_mm256_packs_epi32(
                    pair[0].0, pair[1].0,
                ));
                let first = &mut dst[2 * r * dst_stride..][..Self::LANES];
                _mm_storeu_si128(first.as_mut_ptr().cast(), _mm256_castsi256_si128(words));
                let second = &mut dst[(2 * r + 1) * dst_stride..][..Self::LANES];
                _mm_storeu_si128(
                    second.as_mut_ptr().cast(),
                    _mm256_extracti128_si256::<1>(words),
                );
            }
        }
    }

    #[inline(always)]
    fn add_transposed_u8(rows: &[Self], dst: &mut [u8], dst_stride: usize) {
        let needed = dst_stride
            .checked_mul(Self::LANES - 1)
            .and_then(|n| n.checked_add(Self::LANES))
            .expect("transpose tile extent");
        let dst = &mut dst[..needed];
        for (r, value) in transpose_i32x8(rows).into_iter().enumerate() {
            // SAFETY: r < LANES and the checked span covers the last row's
            // full vector; each temporary row borrow ends in this iteration.
            let row = unsafe {
                core::slice::from_raw_parts_mut(dst.as_mut_ptr().add(r * dst_stride), Self::LANES)
            };
            value.add_to_u8(row);
        }
    }

    #[inline(always)]
    fn add_transposed_u16(rows: &[Self], dst: &mut [u16], dst_stride: usize, max_val: i32) {
        let needed = dst_stride
            .checked_mul(Self::LANES - 1)
            .and_then(|n| n.checked_add(Self::LANES))
            .expect("transpose tile extent");
        let dst = &mut dst[..needed];
        for (r, value) in transpose_i32x8(rows).into_iter().enumerate() {
            // SAFETY: r < LANES and the checked span covers the last row's
            // full vector; each temporary row borrow ends in this iteration.
            let row = unsafe {
                core::slice::from_raw_parts_mut(dst.as_mut_ptr().add(r * dst_stride), Self::LANES)
            };
            value.add_to_u16(row, max_val);
        }
    }

    #[inline(always)]
    fn gt(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_cmpgt_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn eq(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_cmpeq_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn or(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_or_si256(self.0, other.0)) }
    }

    #[inline(always)]
    fn select(self, if_set: Self, if_clear: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm256_blendv_epi8(if_clear.0, if_set.0, self.0)) }
    }
}

impl I32Lanes for I32x4 {
    const LANES: usize = 4;

    #[inline(always)]
    fn splat(value: i32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm_set1_epi32(value)) }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm_add_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm_sub_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let sum = _mm_add_epi32(
                _mm_mullo_epi32(a.0, _mm_set1_epi32(w0)),
                _mm_mullo_epi32(b.0, _mm_set1_epi32(w1)),
            );
            let rounded = _mm_add_epi32(sum, _mm_set1_epi32(1 << (bit - 1)));
            Self(_mm_sra_epi32(rounded, count(bit)))
        }
    }

    #[inline(always)]
    fn clamp16(self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            Self(_mm_max_epi32(
                _mm_min_epi32(self.0, _mm_set1_epi32(i32::from(i16::MAX))),
                _mm_set1_epi32(i32::from(i16::MIN)),
            ))
        }
    }

    #[inline(always)]
    fn round_shift(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            if bits == 0 {
                return self;
            }
            let rounded = _mm_add_epi32(self.0, _mm_set1_epi32(1 << (bits - 1)));
            Self(_mm_sra_epi32(rounded, count(bits)))
        }
    }

    #[inline(always)]
    fn shl(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm_sll_epi32(self.0, count(bits))) }
    }

    #[inline(always)]
    fn mul_scalar(self, c: i32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_mullo_epi32(self.0, _mm_set1_epi32(c))) }
    }

    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_mullo_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn abs(self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_abs_epi32(self.0)) }
    }

    #[inline(always)]
    fn shr_logical(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_srl_epi32(self.0, count(bits))) }
    }

    #[inline(always)]
    fn sra(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_sra_epi32(self.0, count(bits))) }
    }

    #[inline(always)]
    fn min(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_min_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn max(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_max_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn with_sign_of(self, like: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            Self(_mm_sign_epi32(
                self.0,
                _mm_or_si128(like.0, _mm_set1_epi32(1)),
            ))
        }
    }

    #[inline(always)]
    fn count_nonzero(self) -> u32 {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe {
            let zero = _mm_cmpeq_epi32(self.0, _mm_setzero_si128());
            4 - (_mm_movemask_ps(_mm_castsi128_ps(zero)) as u32).count_ones()
        }
    }

    #[inline(always)]
    fn load(src: &[i32]) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let src = &src[..4];
            Self(_mm_loadu_si128(src.as_ptr().cast()))
        }
    }

    #[inline(always)]
    fn store(self, dst: &mut [i32]) {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let dst = &mut dst[..4];
            _mm_storeu_si128(dst.as_mut_ptr().cast(), self.0);
        }
    }

    #[inline(always)]
    fn load_i16(src: &[i16]) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let src = &src[..4];
            Self(_mm_cvtepi16_epi32(_mm_loadl_epi64(src.as_ptr().cast())))
        }
    }

    #[inline(always)]
    fn add_to_u8(self, dst: &mut [u8]) {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let dst = &mut dst[..4];
            let pred = _mm_cvtepu8_epi32(_mm_cvtsi32_si128(i32::from_le_bytes(
                (&*dst).try_into().expect("4 bytes"),
            )));
            let sum = _mm_add_epi32(self.0, pred);
            let packed = _mm_packus_epi16(_mm_packs_epi32(sum, sum), _mm_setzero_si128());
            dst.copy_from_slice(&_mm_cvtsi128_si32(packed).to_le_bytes());
        }
    }

    #[inline(always)]
    fn add_constant_u8(residual: i32, n: usize, dst: &mut [u8], stride: usize) {
        // SAFETY: AVX2 kernels only; caller's slice covers `n` rows at `stride`.
        unsafe {
            crate::constant_add::add::<crate::constant_add::avx2::Bytes>(
                residual, n, n, dst, stride,
            );
        }
    }

    #[inline(always)]
    fn add_to_u16(self, dst: &mut [u16], max_val: i32) {
        let dst = &mut dst[..4];
        // SAFETY: AVX2 kernels only; `dst` holds 4 `u16` samples.
        unsafe {
            let pred = _mm_cvtepu16_epi32(_mm_loadl_epi64(dst.as_ptr().cast()));
            let sum = _mm_min_epi32(
                _mm_max_epi32(_mm_add_epi32(pred, self.0), _mm_setzero_si128()),
                _mm_set1_epi32(max_val),
            );
            _mm_storel_epi64(dst.as_mut_ptr().cast(), _mm_packus_epi32(sum, sum));
        }
    }

    #[inline(always)]
    fn store_transposed(rows: &[Self], dst: &mut [MaybeUninit<i32>], dst_stride: usize) {
        for (r, value) in transpose_i32x4(rows).into_iter().enumerate() {
            let dst = &mut dst[r * dst_stride..][..Self::LANES];
            // SAFETY: ISA enabled; the slice covers one complete vector.
            unsafe {
                _mm_storeu_si128(dst.as_mut_ptr().cast(), value.0);
            }
        }
    }

    #[inline(always)]
    fn store_sat16(self, dst: &mut [i16]) {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let dst = &mut dst[..4];
            _mm_storel_epi64(dst.as_mut_ptr().cast(), _mm_packs_epi32(self.0, self.0));
        }
    }

    #[inline(always)]
    fn store_sat16_pair(low: Self, high: Self, dst: &mut [i16]) {
        // SAFETY: these types run only inside AVX2 kernels (module docs);
        // `dst` holds eight values.
        unsafe {
            let dst = &mut dst[..8];
            _mm_storeu_si128(dst.as_mut_ptr().cast(), _mm_packs_epi32(low.0, high.0));
        }
    }

    #[inline(always)]
    fn store_transposed_sat16(rows: &[Self], dst: &mut [MaybeUninit<i16>], dst_stride: usize) {
        /// Bytes of one 4-lane row of words: the second row's offset.
        const ROW_BYTES: i32 = 8;
        let out = transpose_i32x4(rows);
        for (r, pair) in out.as_chunks::<2>().0.iter().enumerate() {
            // SAFETY: ISA enabled; each slice covers one complete 4-lane row.
            unsafe {
                let words = _mm_packs_epi32(pair[0].0, pair[1].0);
                let first = &mut dst[2 * r * dst_stride..][..Self::LANES];
                _mm_storel_epi64(first.as_mut_ptr().cast(), words);
                let second = &mut dst[(2 * r + 1) * dst_stride..][..Self::LANES];
                _mm_storel_epi64(
                    second.as_mut_ptr().cast(),
                    _mm_srli_si128::<ROW_BYTES>(words),
                );
            }
        }
    }

    #[inline(always)]
    fn add_transposed_u8(rows: &[Self], dst: &mut [u8], dst_stride: usize) {
        let needed = dst_stride
            .checked_mul(Self::LANES - 1)
            .and_then(|n| n.checked_add(Self::LANES))
            .expect("transpose tile extent");
        let dst = &mut dst[..needed];
        for (r, value) in transpose_i32x4(rows).into_iter().enumerate() {
            // SAFETY: r < LANES and the checked span covers the last row's
            // full vector; each temporary row borrow ends in this iteration.
            let row = unsafe {
                core::slice::from_raw_parts_mut(dst.as_mut_ptr().add(r * dst_stride), Self::LANES)
            };
            value.add_to_u8(row);
        }
    }

    #[inline(always)]
    fn add_transposed_u16(rows: &[Self], dst: &mut [u16], dst_stride: usize, max_val: i32) {
        let needed = dst_stride
            .checked_mul(Self::LANES - 1)
            .and_then(|n| n.checked_add(Self::LANES))
            .expect("transpose tile extent");
        let dst = &mut dst[..needed];
        for (r, value) in transpose_i32x4(rows).into_iter().enumerate() {
            // SAFETY: r < LANES and the checked span covers the last row's
            // full vector; each temporary row borrow ends in this iteration.
            let row = unsafe {
                core::slice::from_raw_parts_mut(dst.as_mut_ptr().add(r * dst_stride), Self::LANES)
            };
            value.add_to_u16(row, max_val);
        }
    }

    #[inline(always)]
    fn gt(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_cmpgt_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn eq(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_cmpeq_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn or(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_or_si128(self.0, other.0)) }
    }

    #[inline(always)]
    fn select(self, if_set: Self, if_clear: Self) -> Self {
        // SAFETY: these types run only inside AVX2 kernels (module docs).
        unsafe { Self(_mm_blendv_epi8(if_clear.0, if_set.0, self.0)) }
    }
}

/// Sum the eight `i32` lanes of `v` into an `i64`.
#[inline(always)]
pub(crate) fn sum_i32x8(v: __m256i) -> i64 {
    let mut lanes = [0i32; 8];
    I32x8(v).store(&mut lanes);
    lanes.iter().map(|&x| i64::from(x)).sum()
}

/// Sum the four `i32` lanes of `v` into an `i64`.
#[inline(always)]
pub(super) fn sum_i32x4(v: __m128i) -> i64 {
    let mut lanes = [0i32; 4];
    I32x4(v).store(&mut lanes);
    lanes.iter().map(|&x| i64::from(x)).sum()
}

/// `clamp((v + round) >> shift)` on four `i32` lanes, as `i32`.
#[inline(always)]
pub(super) fn round_shift_x4(v: __m128i, round: i32, shift: u32) -> __m128i {
    // SAFETY: these types run only inside AVX2 kernels (module docs);
    // slices are indexed before every load and store.
    unsafe { _mm_sra_epi32(_mm_add_epi32(v, _mm_set1_epi32(round)), count(shift)) }
}

/// Register transpose shared by residual stores and fused reconstruction.
#[inline(always)]
pub(crate) fn transpose_i32x8(rows: &[I32x8]) -> [I32x8; 8] {
    // SAFETY: called only by this module's ISA-enabled kernels.
    unsafe {
        let r = [
            rows[0].0, rows[1].0, rows[2].0, rows[3].0, rows[4].0, rows[5].0, rows[6].0, rows[7].0,
        ];
        // Stage 1: interleave pairs of rows within 128-bit lanes.
        let a0 = _mm256_unpacklo_epi32(r[0], r[1]);
        let a1 = _mm256_unpackhi_epi32(r[0], r[1]);
        let a2 = _mm256_unpacklo_epi32(r[2], r[3]);
        let a3 = _mm256_unpackhi_epi32(r[2], r[3]);
        let a4 = _mm256_unpacklo_epi32(r[4], r[5]);
        let a5 = _mm256_unpackhi_epi32(r[4], r[5]);
        let a6 = _mm256_unpacklo_epi32(r[6], r[7]);
        let a7 = _mm256_unpackhi_epi32(r[6], r[7]);
        // Stage 2: 64-bit interleave gives 4x4 transposes within each lane.
        let b0 = _mm256_unpacklo_epi64(a0, a2);
        let b1 = _mm256_unpackhi_epi64(a0, a2);
        let b2 = _mm256_unpacklo_epi64(a1, a3);
        let b3 = _mm256_unpackhi_epi64(a1, a3);
        let b4 = _mm256_unpacklo_epi64(a4, a6);
        let b5 = _mm256_unpackhi_epi64(a4, a6);
        let b6 = _mm256_unpacklo_epi64(a5, a7);
        let b7 = _mm256_unpackhi_epi64(a5, a7);
        // Stage 3: combine the 128-bit halves of rows 0-3 and 4-7.
        let out = [
            _mm256_permute2x128_si256::<0x20>(b0, b4),
            _mm256_permute2x128_si256::<0x20>(b1, b5),
            _mm256_permute2x128_si256::<0x20>(b2, b6),
            _mm256_permute2x128_si256::<0x20>(b3, b7),
            _mm256_permute2x128_si256::<0x31>(b0, b4),
            _mm256_permute2x128_si256::<0x31>(b1, b5),
            _mm256_permute2x128_si256::<0x31>(b2, b6),
            _mm256_permute2x128_si256::<0x31>(b3, b7),
        ];
        out.map(I32x8)
    }
}

/// Register transpose shared by residual stores and fused reconstruction.
#[inline(always)]
pub(crate) fn transpose_i32x4(rows: &[I32x4]) -> [I32x4; 4] {
    // SAFETY: called only by this module's ISA-enabled kernels.
    unsafe {
        let r = [rows[0].0, rows[1].0, rows[2].0, rows[3].0];
        let a0 = _mm_unpacklo_epi32(r[0], r[1]);
        let a1 = _mm_unpackhi_epi32(r[0], r[1]);
        let a2 = _mm_unpacklo_epi32(r[2], r[3]);
        let a3 = _mm_unpackhi_epi32(r[2], r[3]);
        let out = [
            _mm_unpacklo_epi64(a0, a2),
            _mm_unpackhi_epi64(a0, a2),
            _mm_unpacklo_epi64(a1, a3),
            _mm_unpackhi_epi64(a1, a3),
        ];
        out.map(I32x4)
    }
}
