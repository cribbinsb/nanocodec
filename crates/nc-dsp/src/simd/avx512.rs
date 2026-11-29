//! Sixteen i32 lanes for the shared transform graphs, with a 16x16
//! transpose and masked comparisons. Values stay private and methods inline
//! only into AVX-512F/BW/VL wrappers, as required by `simd`'s contract.
//! Uses the existing AVX2 arithmetic and range proofs; no transform graph is
//! duplicated. Narrow packed transforms in dav1d's BSD-2 `itx_avx512.asm`
//! informed the review, but are not substituted without matching range proofs.

#![allow(clippy::inline_always)]
use super::{I32Lanes, WordPairLanes};
use core::arch::x86_64::{
    __m512i, _mm_cvtsi32_si128, _mm_loadu_si128, _mm_storeu_si128, _mm256_loadu_si256,
    _mm256_storeu_si256, _mm512_abs_epi32, _mm512_add_epi32, _mm512_cmpeq_epi32_mask,
    _mm512_cmpgt_epi32_mask, _mm512_cmplt_epi32_mask, _mm512_cmpneq_epi32_mask,
    _mm512_cvtepi16_epi32, _mm512_cvtepu8_epi32, _mm512_cvtepu16_epi32, _mm512_cvtsepi32_epi16,
    _mm512_cvtusepi32_epi8, _mm512_cvtusepi32_epi16, _mm512_loadu_si512, _mm512_mask_blend_epi32,
    _mm512_mask_sub_epi32, _mm512_maskz_set1_epi32, _mm512_max_epi32, _mm512_min_epi32,
    _mm512_mullo_epi32, _mm512_or_si512, _mm512_set1_epi32, _mm512_setzero_si512,
    _mm512_shuffle_i32x4, _mm512_sll_epi32, _mm512_sra_epi32, _mm512_srl_epi32,
    _mm512_storeu_si512, _mm512_sub_epi32, _mm512_test_epi32_mask, _mm512_unpackhi_epi32,
    _mm512_unpackhi_epi64, _mm512_unpacklo_epi32, _mm512_unpacklo_epi64,
};
use core::arch::x86_64::{
    _mm256_castsi256_si128, _mm256_extracti128_si256, _mm512_broadcast_i64x4,
    _mm512_permutex2var_epi64, _mm512_setr_epi64,
};
use core::mem::MaybeUninit;

/// Round eight signed word-pair products and saturate to words.
///
/// # Safety
///
/// The caller must enable AVX2 and AVX-512BW/VL/VNNI. The sum of
/// each pair including the rounding constant must fit i32.
#[inline(always)]
pub(crate) unsafe fn round_word_pairs8<const BITS: i32>(
    a: core::arch::x86_64::__m128i,
    b: core::arch::x86_64::__m128i,
    wa: i32,
    wb: i32,
) -> core::arch::x86_64::__m128i {
    use core::arch::x86_64::{
        _mm_unpackhi_epi16, _mm_unpacklo_epi16, _mm256_cvtsepi32_epi16, _mm256_dpwssd_epi32,
        _mm256_set_m128i, _mm256_set1_epi32, _mm256_srai_epi32,
    };
    // SAFETY: the caller enables the required features and guarantees an exact dword dot.
    unsafe {
        let pair = _mm256_set_m128i(_mm_unpackhi_epi16(a, b), _mm_unpacklo_epi16(a, b));
        let weights = _mm256_set1_epi32((wa & 0xffff) | (wb << 16));
        let sum = _mm256_dpwssd_epi32(_mm256_set1_epi32(1 << (BITS - 1)), pair, weights);
        _mm256_cvtsepi32_epi16(_mm256_srai_epi32::<BITS>(sum))
    }
}

/// Round sixteen signed word-pair products and saturate to words.
///
/// # Safety
///
/// The caller must enable AVX2 and AVX-512BW/VL/VNNI. Each dot with
/// its rounding constant must fit a dword.
#[inline(always)]
pub(crate) unsafe fn round_word_pairs16(
    a: core::arch::x86_64::__m256i,
    b: core::arch::x86_64::__m256i,
    wa: i32,
    wb: i32,
    bit: u32,
) -> core::arch::x86_64::__m256i {
    use core::arch::x86_64::{
        _mm256_dpwssd_epi32, _mm256_packs_epi32, _mm256_set1_epi32, _mm256_sra_epi32,
        _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
    };
    // SAFETY: the caller guarantees the ISA and the two exact word dots.
    unsafe {
        let weights = _mm256_set1_epi32((wa & 0xffff) | (wb << 16));
        let round = _mm256_set1_epi32(1 << (bit - 1));
        let low = _mm256_dpwssd_epi32(round, _mm256_unpacklo_epi16(a, b), weights);
        let high = _mm256_dpwssd_epi32(round, _mm256_unpackhi_epi16(a, b), weights);
        let shift = _mm_cvtsi32_si128(bit as i32);
        _mm256_packs_epi32(_mm256_sra_epi32(low, shift), _mm256_sra_epi32(high, shift))
    }
}

/// Sixteen signed 32-bit transform lanes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct I32x16(pub(super) __m512i);

impl I32x16 {
    #[inline(always)]
    pub(crate) fn to_sat16(self) -> core::arch::x86_64::__m256i {
        // SAFETY: these lane values are used only in AVX-512F/BW/VL kernels.
        unsafe { _mm512_cvtsepi32_epi16(self.0) }
    }
}

impl WordPairLanes for I32x16 {
    type Pairs = WordPairs16;

    #[inline(always)]
    fn transpose_registers(rows: &[Self], columns: &mut [Self]) {
        columns.copy_from_slice(&transpose_i32x16(rows).map(Self));
    }

    #[inline(always)]
    fn word_pairs(self, high: Self) -> WordPairs16 {
        I32x16::word_pairs(self, high)
    }

    #[inline(always)]
    fn checked_word_pairs<const N: usize>(values: &[Self; N]) -> Option<[WordPairs16; N]> {
        // SAFETY: lane values exist only inside AVX-512F/BW/VL kernels.
        unsafe {
            let zero = _mm512_setzero_si512();
            let bias = _mm512_set1_epi32(32768);
            let mut combined = zero;
            let mut pairs = [WordPairs16(zero); N];
            for (out, [lo, hi]) in pairs.iter_mut().zip(values.as_chunks::<2>().0) {
                let lo_biased = _mm512_add_epi32(lo.0, bias);
                let hi_biased = _mm512_add_epi32(hi.0, bias);
                combined = _mm512_or_si512(combined, _mm512_or_si512(lo_biased, hi_biased));
                *out = lo.word_pairs(*hi);
            }
            // As on AVX2, the bias moves the entire signed word range into
            // the low 16 bits, so any set high bit requires wide products.
            if _mm512_test_epi32_mask(combined, _mm512_set1_epi32(-65536)) == 0 {
                Some(pairs)
            } else {
                None
            }
        }
    }

    #[inline(always)]
    fn pair_dot(pairs: WordPairs16, weights: i32) -> Self {
        pairs.dot(weights)
    }
}

/// The 16x16 transpose of `rows` (at least 16): lane `c` of `rows[r]` is
/// lane `r` of output `c`.
#[inline(always)]
fn transpose_i32x16(rows: &[I32x16]) -> [__m512i; 16] {
    assert!(rows.len() >= 16);
    // SAFETY: these private lane values exist only inside AVX-512 kernels.
    unsafe {
        let mut pairs = [_mm512_setzero_si512(); 16];
        for i in 0..8 {
            pairs[2 * i] = _mm512_unpacklo_epi32(rows[2 * i].0, rows[2 * i + 1].0);
            pairs[2 * i + 1] = _mm512_unpackhi_epi32(rows[2 * i].0, rows[2 * i + 1].0);
        }
        let mut quads = pairs;
        for i in (0..16).step_by(4) {
            quads[i] = _mm512_unpacklo_epi64(pairs[i], pairs[i + 2]);
            quads[i + 1] = _mm512_unpackhi_epi64(pairs[i], pairs[i + 2]);
            quads[i + 2] = _mm512_unpacklo_epi64(pairs[i + 1], pairs[i + 3]);
            quads[i + 3] = _mm512_unpackhi_epi64(pairs[i + 1], pairs[i + 3]);
        }
        let mut out = quads;
        for i in 0..4 {
            let a = _mm512_shuffle_i32x4::<0x88>(quads[i], quads[i + 4]);
            let b = _mm512_shuffle_i32x4::<0xdd>(quads[i], quads[i + 4]);
            let c = _mm512_shuffle_i32x4::<0x88>(quads[i + 8], quads[i + 12]);
            let d = _mm512_shuffle_i32x4::<0xdd>(quads[i + 8], quads[i + 12]);
            out[i] = _mm512_shuffle_i32x4::<0x88>(a, c);
            out[i + 4] = _mm512_shuffle_i32x4::<0x88>(b, d);
            out[i + 8] = _mm512_shuffle_i32x4::<0xdd>(a, c);
            out[i + 12] = _mm512_shuffle_i32x4::<0xdd>(b, d);
        }
        out
    }
}

impl I32Lanes for I32x16 {
    const LANES: usize = 16;

    #[inline(always)]
    fn splat(value: i32) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm512_set1_epi32(value)) }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm512_add_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm512_sub_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let sum = _mm512_add_epi32(
                _mm512_mullo_epi32(a.0, _mm512_set1_epi32(w0)),
                _mm512_mullo_epi32(b.0, _mm512_set1_epi32(w1)),
            );
            let rounded = _mm512_add_epi32(sum, _mm512_set1_epi32(1 << (bit - 1)));
            Self(_mm512_sra_epi32(rounded, _mm_cvtsi32_si128(bit as i32)))
        }
    }

    #[inline(always)]
    fn clamp16(self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            Self(_mm512_max_epi32(
                _mm512_min_epi32(self.0, _mm512_set1_epi32(i32::from(i16::MAX))),
                _mm512_set1_epi32(i32::from(i16::MIN)),
            ))
        }
    }

    #[inline(always)]
    fn round_shift(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            if bits == 0 {
                return self;
            }
            let rounded = _mm512_add_epi32(self.0, _mm512_set1_epi32(1 << (bits - 1)));
            Self(_mm512_sra_epi32(rounded, _mm_cvtsi32_si128(bits as i32)))
        }
    }

    #[inline(always)]
    fn shl(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe { Self(_mm512_sll_epi32(self.0, _mm_cvtsi32_si128(bits as i32))) }
    }

    #[inline(always)]
    fn mul_scalar(self, c: i32) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs).
        unsafe { Self(_mm512_mullo_epi32(self.0, _mm512_set1_epi32(c))) }
    }

    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs).
        unsafe { Self(_mm512_mullo_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn abs(self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs).
        unsafe { Self(_mm512_abs_epi32(self.0)) }
    }

    #[inline(always)]
    fn shr_logical(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs).
        unsafe { Self(_mm512_srl_epi32(self.0, _mm_cvtsi32_si128(bits as i32))) }
    }

    #[inline(always)]
    fn sra(self, bits: u32) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs).
        unsafe { Self(_mm512_sra_epi32(self.0, _mm_cvtsi32_si128(bits as i32))) }
    }

    #[inline(always)]
    fn min(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs).
        unsafe { Self(_mm512_min_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn max(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs).
        unsafe { Self(_mm512_max_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn with_sign_of(self, like: Self) -> Self {
        // SAFETY: these private lane values exist only inside AVX-512 kernels.
        unsafe {
            Self(_mm512_mask_sub_epi32(
                self.0,
                _mm512_cmplt_epi32_mask(like.0, _mm512_setzero_si512()),
                _mm512_setzero_si512(),
                self.0,
            ))
        }
    }

    #[inline(always)]
    fn count_nonzero(self) -> u32 {
        // SAFETY: these private lane values exist only inside AVX-512 kernels.
        unsafe { _mm512_cmpneq_epi32_mask(self.0, _mm512_setzero_si512()).count_ones() }
    }

    #[inline(always)]
    fn load(src: &[i32]) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let src = &src[..16];
            Self(_mm512_loadu_si512(src.as_ptr().cast()))
        }
    }

    #[inline(always)]
    fn store(self, dst: &mut [i32]) {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs);
        // slices are indexed before every load and store.
        unsafe {
            let dst = &mut dst[..16];
            _mm512_storeu_si512(dst.as_mut_ptr().cast(), self.0);
        }
    }

    #[inline(always)]
    fn load_i16(src: &[i16]) -> Self {
        let src = &src[..16];
        // SAFETY: sixteen readable i16 values; this ISA is available.
        unsafe {
            Self(_mm512_cvtepi16_epi32(_mm256_loadu_si256(
                src.as_ptr().cast(),
            )))
        }
    }

    #[inline(always)]
    fn add_to_u8(self, dst: &mut [u8]) {
        let dst = &mut dst[..16];
        // SAFETY: sixteen readable/writable bytes; this ISA is available.
        unsafe {
            let pred = _mm512_cvtepu8_epi32(_mm_loadu_si128(dst.as_ptr().cast()));
            let sum = _mm512_max_epi32(_mm512_setzero_si512(), _mm512_add_epi32(pred, self.0));
            _mm_storeu_si128(dst.as_mut_ptr().cast(), _mm512_cvtusepi32_epi8(sum));
        }
    }

    #[inline(always)]
    fn add_constant_u8(residual: i32, n: usize, dst: &mut [u8], stride: usize) {
        // SAFETY: AVX-512 implies AVX2; caller's slice covers `n` rows at `stride`.
        unsafe {
            crate::constant_add::add::<crate::constant_add::avx2::Bytes>(
                residual, n, n, dst, stride,
            );
        }
    }

    #[inline(always)]
    fn add_to_u16(self, dst: &mut [u16], max_val: i32) {
        let dst = &mut dst[..16];
        // SAFETY: AVX-512F/BW/VL enabled; `dst` holds 16 `u16` samples.
        unsafe {
            let pred = _mm512_cvtepu16_epi32(_mm256_loadu_si256(dst.as_ptr().cast()));
            let sum = _mm512_min_epi32(
                _mm512_max_epi32(_mm512_add_epi32(pred, self.0), _mm512_setzero_si512()),
                _mm512_set1_epi32(max_val),
            );
            _mm256_storeu_si256(dst.as_mut_ptr().cast(), _mm512_cvtusepi32_epi16(sum));
        }
    }

    #[inline(always)]
    fn store_sat16(self, dst: &mut [i16]) {
        let dst = &mut dst[..16];
        // SAFETY: sixteen writable i16 values; this ISA is available.
        unsafe { _mm256_storeu_si256(dst.as_mut_ptr().cast(), self.to_sat16()) }
    }

    #[inline(always)]
    fn store_transposed(rows: &[Self], dst: &mut [MaybeUninit<i32>], stride: usize) {
        for (i, value) in transpose_i32x16(rows).into_iter().enumerate() {
            let row = &mut dst[i * stride..][..16];
            // SAFETY: this ISA is available; the row is bounds-checked.
            unsafe { _mm512_storeu_si512(row.as_mut_ptr().cast(), value) };
        }
    }

    #[inline(always)]
    fn store_transposed_sat16(rows: &[Self], dst: &mut [MaybeUninit<i16>], stride: usize) {
        for (i, value) in transpose_i32x16(rows).into_iter().enumerate() {
            let row = &mut dst[i * stride..][..16];
            // SAFETY: this ISA is available; the row is bounds-checked.
            unsafe { _mm256_storeu_si256(row.as_mut_ptr().cast(), _mm512_cvtsepi32_epi16(value)) };
        }
    }

    #[inline(always)]
    fn add_transposed_u8(rows: &[Self], dst: &mut [u8], dst_stride: usize) {
        let needed = dst_stride
            .checked_mul(Self::LANES - 1)
            .and_then(|n| n.checked_add(Self::LANES))
            .expect("transpose tile extent");
        let dst = &mut dst[..needed];
        for (r, value) in transpose_i32x16(rows).into_iter().enumerate() {
            // SAFETY: r < LANES and the checked span covers the last row's
            // full vector; each temporary row borrow ends in this iteration.
            let row = unsafe {
                core::slice::from_raw_parts_mut(dst.as_mut_ptr().add(r * dst_stride), Self::LANES)
            };
            Self(value).add_to_u8(row);
        }
    }

    #[inline(always)]
    fn add_transposed_u16(rows: &[Self], dst: &mut [u16], dst_stride: usize, max_val: i32) {
        let needed = dst_stride
            .checked_mul(Self::LANES - 1)
            .and_then(|n| n.checked_add(Self::LANES))
            .expect("transpose tile extent");
        let dst = &mut dst[..needed];
        for (r, value) in transpose_i32x16(rows).into_iter().enumerate() {
            // SAFETY: r < LANES and the checked span covers the last row's
            // full vector; each temporary row borrow ends in this iteration.
            let row = unsafe {
                core::slice::from_raw_parts_mut(dst.as_mut_ptr().add(r * dst_stride), Self::LANES)
            };
            Self(value).add_to_u16(row, max_val);
        }
    }

    #[inline(always)]
    fn gt(self, other: Self) -> Self {
        // SAFETY: these private lane values exist only inside AVX-512 kernels.
        unsafe {
            Self(_mm512_maskz_set1_epi32(
                _mm512_cmpgt_epi32_mask(self.0, other.0),
                -1,
            ))
        }
    }

    #[inline(always)]
    fn eq(self, other: Self) -> Self {
        // SAFETY: these private lane values exist only inside AVX-512 kernels.
        unsafe {
            Self(_mm512_maskz_set1_epi32(
                _mm512_cmpeq_epi32_mask(self.0, other.0),
                -1,
            ))
        }
    }

    #[inline(always)]
    fn or(self, other: Self) -> Self {
        // SAFETY: these types run only inside AVX-512F/BW/VL kernels (module docs).
        unsafe { Self(_mm512_or_si512(self.0, other.0)) }
    }

    #[inline(always)]
    fn select(self, if_set: Self, if_clear: Self) -> Self {
        // SAFETY: these private lane values exist only inside AVX-512 kernels.
        unsafe {
            Self(_mm512_mask_blend_epi32(
                _mm512_cmpneq_epi32_mask(self.0, _mm512_setzero_si512()),
                if_clear.0,
                if_set.0,
            ))
        }
    }
}

/// Sixteen adjacent pairs of signed 16-bit transform values.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WordPairs16(__m512i);

impl I32x16 {
    /// Sign-extend sixteen packed words to the dword transform lanes.
    ///
    /// # Safety
    /// The caller must support AVX-512F.
    #[target_feature(enable = "avx512f")]
    #[inline]
    pub(crate) unsafe fn widen_i16(words: core::arch::x86_64::__m256i) -> Self {
        Self(_mm512_cvtepi16_epi32(words))
    }

    /// Pair lane values that the HEVC forward range proof keeps in i16.
    #[inline(always)]
    pub(crate) fn word_pairs(self, high: Self) -> WordPairs16 {
        // SAFETY: lane values exist only inside AVX-512F/BW/VL kernels.
        unsafe {
            WordPairs16(core::arch::x86_64::_mm512_mask_blend_epi16(
                0xaaaa_aaaa,
                self.0,
                core::arch::x86_64::_mm512_slli_epi32::<16>(high.0),
            ))
        }
    }
}
impl WordPairs16 {
    /// Accumulate two signed word products with signed i32 saturation.
    ///
    /// # Safety
    /// The caller must support AVX-512 VNNI.
    #[target_feature(enable = "avx512f,avx512vnni")]
    #[inline]
    pub(crate) unsafe fn add_dot_sat_vnni(self, acc: I32x16, weights: i32) -> I32x16 {
        I32x16(core::arch::x86_64::_mm512_dpwssds_epi32(
            acc.0,
            self.0,
            _mm512_set1_epi32(weights),
        ))
    }

    /// Exact signed paired dot product, with two packed i16 weights.
    #[inline(always)]
    pub(crate) fn dot(self, weights: i32) -> I32x16 {
        // SAFETY: lane values exist only inside AVX-512F/BW/VL kernels.
        unsafe {
            I32x16(core::arch::x86_64::_mm512_madd_epi16(
                self.0,
                _mm512_set1_epi32(weights),
            ))
        }
    }
}

impl I32x16 {
    /// Transpose four independent 4x4 tiles, one per 128-bit sublane.
    #[inline(always)]
    pub(crate) fn transpose4(rows: [Self; 4]) -> [Self; 4] {
        // SAFETY: private values exist only inside supported ISA kernels.
        unsafe {
            let a = _mm512_unpacklo_epi32(rows[0].0, rows[1].0);
            let b = _mm512_unpackhi_epi32(rows[0].0, rows[1].0);
            let c = _mm512_unpacklo_epi32(rows[2].0, rows[3].0);
            let d = _mm512_unpackhi_epi32(rows[2].0, rows[3].0);
            [
                Self(_mm512_unpacklo_epi64(a, c)),
                Self(_mm512_unpackhi_epi64(a, c)),
                Self(_mm512_unpacklo_epi64(b, d)),
                Self(_mm512_unpackhi_epi64(b, d)),
            ]
        }
    }

    /// Transpose a separate 8x8 tile in each 256-bit half.
    #[inline(always)]
    pub(crate) fn transpose8_pair(rows: &[Self; 8]) -> [Self; 8] {
        let top = Self::transpose4([rows[0], rows[1], rows[2], rows[3]]);
        let bottom = Self::transpose4([rows[4], rows[5], rows[6], rows[7]]);
        // SAFETY: private values exist only inside supported ISA kernels.
        unsafe {
            let left = _mm512_setr_epi64(0, 1, 8, 9, 4, 5, 12, 13);
            let right = _mm512_setr_epi64(2, 3, 10, 11, 6, 7, 14, 15);
            core::array::from_fn(|i| {
                let index = if i < 4 { left } else { right };
                Self(_mm512_permutex2var_epi64(
                    top[i % 4].0,
                    index,
                    bottom[i % 4].0,
                ))
            })
        }
    }

    /// Widen a row from sixteen already validated signed words.
    #[inline(always)]
    pub(crate) unsafe fn load_i16_row(row: *const i16) -> Self {
        // SAFETY: callers validate the sixteen samples and AVX-512F/BW.
        unsafe { Self(_mm512_cvtepi16_epi32(_mm256_loadu_si256(row.cast()))) }
    }

    /// Load one row and repeat it independently in each half.
    #[inline(always)]
    pub(crate) fn repeat_eight(row: &[i32; 8]) -> Self {
        // SAFETY: AVX-512F and AVX2 are enabled and the row holds 32 bytes.
        unsafe {
            Self(_mm512_broadcast_i64x4(_mm256_loadu_si256(
                row.as_ptr().cast(),
            )))
        }
    }

    /// Store eight narrowed levels per half and return all 16 nonzero flags.
    #[inline(always)]
    pub(crate) fn store_two_rows(self, left: &mut [i16; 8], right: &mut [i16; 8]) -> u16 {
        // SAFETY: private values exist only inside supported ISA kernels;
        // each destination holds the eight narrowed lanes.
        unsafe {
            let narrowed = _mm512_cvtsepi32_epi16(self.0);
            _mm_storeu_si128(left.as_mut_ptr().cast(), _mm256_castsi256_si128(narrowed));
            _mm_storeu_si128(
                right.as_mut_ptr().cast(),
                _mm256_extracti128_si256::<1>(narrowed),
            );
            _mm512_cmpneq_epi32_mask(self.0, _mm512_setzero_si512())
        }
    }

    /// Transpose a 4x4 matrix of 128-bit chunks: four block registers to
    /// four row registers (or the inverse, since a transpose is involutive).
    #[inline(always)]
    pub(crate) fn transpose_chunks(rows: [Self; 4]) -> [Self; 4] {
        // SAFETY: private values exist only inside supported ISA kernels.
        unsafe {
            let a = _mm512_shuffle_i32x4::<0x44>(rows[0].0, rows[1].0);
            let b = _mm512_shuffle_i32x4::<0xee>(rows[0].0, rows[1].0);
            let c = _mm512_shuffle_i32x4::<0x44>(rows[2].0, rows[3].0);
            let d = _mm512_shuffle_i32x4::<0xee>(rows[2].0, rows[3].0);
            [
                Self(_mm512_shuffle_i32x4::<0x88>(a, c)),
                Self(_mm512_shuffle_i32x4::<0xdd>(a, c)),
                Self(_mm512_shuffle_i32x4::<0x88>(b, d)),
                Self(_mm512_shuffle_i32x4::<0xdd>(b, d)),
            ]
        }
    }
}
