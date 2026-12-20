//! AVX-512 quantisation through the existing exact reciprocal proofs and
//! scalar DC rule. Steps whose certified 16-bit reciprocal holds
//! (`WordQuant`) quantise 32 coefficients per vector in word lanes, the
//! AVX2 tier's schedule (`avx2::quantize_words`, after libaom's
//! `av1_quantize_avx2.c`) at twice the width; the others take sixteen
//! 32-bit lanes. Masked final groups avoid reading padding. Widened
//! products preserve the same signed coefficient gains.

#![allow(
    clippy::inline_always,
    reason = "the storage loads and stores must inline into the ISA kernels"
)]
use super::avx2::Lanes8;
use super::scalar::{fix_dc, quantize_tail};
use super::{Av1Quantizer, QuantTerms, Reciprocal, TxfmFns, WordQuant};
use core::arch::x86_64::{
    __m512i, _mm_cvtsi32_si128, _mm256_maskz_loadu_epi16, _mm256_max_epu16, _mm256_setzero_si256,
    _mm512_abs_epi16, _mm512_abs_epi32, _mm512_add_epi16, _mm512_add_epi32, _mm512_add_epi64,
    _mm512_castsi512_si256, _mm512_cmpge_epu32_mask, _mm512_cmplt_epi32_mask,
    _mm512_cmpneq_epi32_mask, _mm512_cvtepi16_epi32, _mm512_extracti64x4_epi64,
    _mm512_mask_add_epi32, _mm512_mask_blend_epi32, _mm512_mask_cvtepi32_storeu_epi16,
    _mm512_mask_storeu_epi16, _mm512_mask_storeu_epi32, _mm512_mask_sub_epi16,
    _mm512_mask_sub_epi32, _mm512_maskz_loadu_epi16, _mm512_maskz_loadu_epi32, _mm512_min_epi32,
    _mm512_min_epu16, _mm512_movepi16_mask, _mm512_mul_epi32, _mm512_mul_epu32,
    _mm512_reduce_add_epi32, _mm512_reduce_add_epi64, _mm512_set1_epi16, _mm512_set1_epi32,
    _mm512_set1_epi64, _mm512_setzero_si512, _mm512_sll_epi32, _mm512_slli_epi32,
    _mm512_slli_epi64, _mm512_srl_epi16, _mm512_srl_epi64, _mm512_srli_epi64, _mm512_sub_epi32,
    _mm512_test_epi16_mask,
};

pub(super) fn install(table: &mut TxfmFns) {
    table.quantize = quantize;
    table.quantize_from = quantize_from_words::<i16>;
    table.quantize_from_wide = quantize_from::<i32, i32>;
    table.quantize_from_widening = quantize_from_words::<i32>;
    table.dequantize = dequantize;
    table.coefficient_gain = gain;
}

/// Quantiser storage loaded and stored sixteen 32-bit lanes at a time,
/// masked.
trait Lanes16: Lanes8 {
    /// The `mask` lanes of the sixteen values at `src`, sign-extended (the
    /// others zero).
    ///
    /// # Safety
    ///
    /// AVX-512 is enabled; `src` holds the masked values.
    unsafe fn load16(mask: u16, src: *const Self) -> __m512i;
    /// Store the `mask` lanes (each fitting `Self`) at `dst`.
    ///
    /// # Safety
    ///
    /// AVX-512 is enabled; `dst` holds the masked values.
    unsafe fn store16(dst: *mut Self, mask: u16, lanes: __m512i);
}

impl Lanes16 for i32 {
    #[inline(always)]
    unsafe fn load16(mask: u16, src: *const Self) -> __m512i {
        // SAFETY: caller contract.
        unsafe { _mm512_maskz_loadu_epi32(mask, src.cast()) }
    }
    #[inline(always)]
    unsafe fn store16(dst: *mut Self, mask: u16, lanes: __m512i) {
        // SAFETY: caller contract.
        unsafe { _mm512_mask_storeu_epi32(dst.cast(), mask, lanes) }
    }
}

impl Lanes16 for i16 {
    #[inline(always)]
    unsafe fn load16(mask: u16, src: *const Self) -> __m512i {
        // SAFETY: caller contract.
        unsafe { _mm512_cvtepi16_epi32(_mm256_maskz_loadu_epi16(mask, src)) }
    }
    #[inline(always)]
    unsafe fn store16(dst: *mut Self, mask: u16, lanes: __m512i) {
        // Truncating narrow: every lane fits 16 bits.
        // SAFETY: caller contract.
        unsafe { _mm512_mask_cvtepi32_storeu_epi16(dst.cast(), mask, lanes) }
    }
}

/// Level storage written 32 word lanes at a time, masked.
trait Words32: Lanes16 {
    /// Store the `mask` lanes of the 32 signed words `words` at `dst`,
    /// widening only when the storage requires it.
    ///
    /// # Safety
    ///
    /// AVX-512 is enabled; `dst` holds the masked values.
    unsafe fn store32_words(dst: *mut Self, mask: u32, words: __m512i);
}

impl Words32 for i16 {
    #[inline(always)]
    unsafe fn store32_words(dst: *mut Self, mask: u32, words: __m512i) {
        // SAFETY: caller contract.
        unsafe { _mm512_mask_storeu_epi16(dst, mask, words) }
    }
}

impl Words32 for i32 {
    #[inline(always)]
    unsafe fn store32_words(dst: *mut Self, mask: u32, words: __m512i) {
        // SAFETY: caller contract; each half's mask bounds its sixteen dwords.
        unsafe {
            let low = _mm512_cvtepi16_epi32(_mm512_castsi512_si256(words));
            let high = _mm512_cvtepi16_epi32(_mm512_extracti64x4_epi64::<1>(words));
            _mm512_mask_storeu_epi32(dst, mask as u16, low);
            _mm512_mask_storeu_epi32(dst.add(16), (mask >> 16) as u16, high);
        }
    }
}

/// Quantise in word lanes, 32 coefficients a vector, when every possible
/// magnitude fits the certified reciprocal (`WordQuant`), else in 32-bit
/// lanes ([`levels`]). The arithmetic is `avx2::quantize_words`'s; masked
/// lanes load as zero, which quantises to zero (the rounding offset is
/// below the divisor), so they never count as nonzero.
///
/// # Safety
///
/// AVX-512 is enabled; the source and destination hold `len` values and
/// are disjoint or equal.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn quantize_words<D: Words32>(
    src: *const i16,
    dst: *mut D,
    len: usize,
    q: &QuantTerms,
) -> u32 {
    let Some(terms) = WordQuant::new(len, q) else {
        // SAFETY: forwarded contract.
        return unsafe { levels::<i16, D, false>(src, dst, len, q, &[]) };
    };
    // SAFETY: the certificate requires at least sixteen coefficients.
    let dc = i32::from(unsafe { *src });
    let offset = _mm512_set1_epi16(terms.rounding as i16);
    let reciprocal = _mm512_set1_epi16(terms.reciprocal as i16);
    let shift = _mm_cvtsi32_si128(terms.shift as i32);
    let cap = _mm512_set1_epi16(q.ac.cap as i16);
    let zero = _mm512_setzero_si512();
    let packet = |i, mask| {
        // SAFETY: only valid lanes are read; input and output may alias,
        // and each vector is read before its levels are stored.
        let c = unsafe { _mm512_maskz_loadu_epi16(mask, src.add(i)) };
        let numerator = _mm512_add_epi16(_mm512_abs_epi16(c), offset);
        // LLVM splits the unsigned intrinsic into two widened halves
        // in this loop. Keep one multiply across all 32 word lanes.
        let high: __m512i;
        // SAFETY: AVX-512BW enables the registers and unsigned word product.
        unsafe {
            core::arch::asm!(
                "vpmulhuw {high}, {numerator}, {reciprocal}",
                high = lateout(zmm_reg) high,
                numerator = in(zmm_reg) numerator,
                reciprocal = in(zmm_reg) reciprocal,
                options(pure, nomem, nostack, preserves_flags),
            );
        }
        let quotient = _mm512_srl_epi16(high, shift);
        let magnitude = _mm512_min_epu16(quotient, cap);
        let signed = _mm512_mask_sub_epi16(magnitude, _mm512_movepi16_mask(c), zero, magnitude);
        // SAFETY: the same mask bounds the store to the valid output lanes.
        unsafe { D::store32_words(dst.add(i), mask, signed) };
        _mm512_test_epi16_mask(signed, signed).count_ones()
    };
    let full = len / 32 * 32;
    let mut nonzero = 0;
    for i in (0..full).step_by(32) {
        nonzero += packet(i, u32::MAX);
    }
    if full != len {
        nonzero += packet(full, u32::MAX >> (32 - (len - full)));
    }
    // SAFETY: the vector pass wrote `dst[0]`.
    unsafe { fix_dc(dst, dc, nonzero, q) }
}

/// Masked vectors of 16 from coefficient 0 at the AC step, then the DC
/// fix-up (`fix_dc`). Source and destination hold len values and are equal
/// or disjoint. In scan mode len is a multiple of sixteen and scan maps
/// every coefficient to its end position, with DC at one.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn levels<S: Lanes16, D: Lanes16, const FIND_END: bool>(
    src: *const S,
    dst: *mut D,
    len: usize,
    q: &QuantTerms,
    scan: &[u16],
) -> u32 {
    let Some(reciprocal) = Reciprocal::new(q.ac.divisor) else {
        // SAFETY: forwarded contract.
        let count = unsafe { quantize_tail(src, dst, 0, len, q) };
        return if FIND_END {
            scan.iter()
                .enumerate()
                // SAFETY: the tail wrote every level described by the scan.
                .filter(|&(i, _)| unsafe { (*dst.add(i)).widen() } != 0)
                .map(|(_, &end)| u32::from(end))
                .max()
                .unwrap_or(0)
        } else {
            count
        };
    };
    if len == 0 {
        return 0;
    }
    // SAFETY: len is nonzero; read before the vector pass overwrites it.
    let dc = unsafe { (*src).widen() };
    let zero = _mm512_setzero_si512();
    let mut counts = zero;
    let mut largest = _mm256_setzero_si256();
    let divisor = _mm512_set1_epi32(q.ac.divisor as i32);
    let input_shift = _mm_cvtsi32_si128(q.input_shift as i32);
    let result_shift = _mm_cvtsi32_si128(reciprocal.shift as i32);
    let multiplier = _mm512_set1_epi64(i64::from(reciprocal.multiplier));
    for i in (0..len).step_by(16) {
        let mask = if FIND_END {
            u16::MAX
        } else {
            (u32::MAX >> (32 - (len - i).min(16))) as u16
        };
        // SAFETY: only valid lanes are read; input and output may alias.
        let c = unsafe { S::load16(mask, src.add(i)) };
        let numerator = _mm512_add_epi32(
            _mm512_sll_epi32(_mm512_abs_epi32(c), input_shift),
            _mm512_set1_epi32(q.ac.offset as i32),
        );
        // An AC group below one step divides to zero. Coefficient zero
        // still receives its independent DC rule after the vector loop.
        let active = _mm512_cmpge_epu32_mask(numerator, divisor) & mask;
        if active == 0 {
            // SAFETY: the same mask bounds the store as on the nonzero path.
            unsafe { D::store16(dst.add(i), mask, zero) };
            continue;
        }
        let even = _mm512_srl_epi64(_mm512_mul_epu32(numerator, multiplier), result_shift);
        let odd = _mm512_srl_epi64(
            _mm512_mul_epu32(_mm512_srli_epi64::<32>(numerator), multiplier),
            result_shift,
        );
        let quotient = _mm512_mask_blend_epi32(0xaaaa, even, _mm512_slli_epi64::<32>(odd));
        let magnitude = _mm512_min_epi32(quotient, _mm512_set1_epi32(q.ac.cap));
        let signed =
            _mm512_mask_sub_epi32(magnitude, _mm512_cmplt_epi32_mask(c, zero), zero, magnitude);
        // SAFETY: the same mask bounds the store to the valid output lanes.
        unsafe {
            D::store16(dst.add(i), mask, signed);
        }
        if FIND_END {
            // A positive cap preserves the nonzero predicate of exact
            // division. Keep the predicate already used to skip zero packets.
            // DC is handled with its own quantizer after the loop.
            let coded = active & !u16::from(i == 0);
            // SAFETY: the scan contains the same complete packets as the levels.
            let ends = unsafe { _mm256_maskz_loadu_epi16(coded, scan.as_ptr().add(i).cast()) };
            largest = _mm256_max_epu16(largest, ends);
        } else {
            let coded = _mm512_cmpneq_epi32_mask(signed, zero) & mask;
            counts = _mm512_mask_add_epi32(counts, coded, counts, _mm512_set1_epi32(1));
        }
    }
    // SAFETY: the vector pass wrote `dst[0]` (len >= 1).
    unsafe {
        if FIND_END {
            let dc_level = q.level(dc, 0);
            *dst = D::narrow(dc_level);
            u32::from(crate::txfm::end_of_block::horizontal_max(largest))
                .max(u32::from(dc_level != 0))
        } else {
            fix_dc(dst, dc, _mm512_reduce_add_epi32(counts) as u32, q)
        }
    }
}
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn quantize(coeffs: &mut [i16], q: &QuantTerms) -> u32 {
    // Hardware timing favours AVX2 for these small coefficient blocks.
    if coeffs.len() <= 16 {
        // SAFETY: same validated slices; AVX2 is required by this tier.
        return unsafe { super::avx2::quantize(coeffs, q) };
    }
    // SAFETY: same complete slice for input/output, each load precedes store.
    unsafe { quantize_words(coeffs.as_ptr(), coeffs.as_mut_ptr(), coeffs.len(), q) }
}
/// [`quantize_words`] from 16-bit coefficients into `out`, which keeps
/// `coeffs`.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn quantize_from_words<D: Words32>(coeffs: &[i16], q: &QuantTerms, out: &mut [D]) -> u32 {
    // Hardware timing favours AVX2 for these small coefficient blocks; its
    // word lanes take the same certified steps.
    if coeffs.len() <= 16 {
        // SAFETY: same validated slices; AVX2 is required by this tier.
        return unsafe { super::avx2::quantize_from_words(coeffs, q, out) };
    }
    let out = &mut out[..coeffs.len()];
    // SAFETY: equal-sized disjoint slices and this ISA is available.
    unsafe { quantize_words(coeffs.as_ptr(), out.as_mut_ptr(), coeffs.len(), q) }
}
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn quantize_from<S: Lanes16, D: Lanes16>(
    coeffs: &[S],
    q: &QuantTerms,
    out: &mut [D],
) -> u32 {
    // Hardware timing favours AVX2 for these small coefficient blocks.
    if coeffs.len() <= 16 {
        // SAFETY: same validated slices; AVX2 is required by this tier.
        return unsafe { super::avx2::quantize_from(coeffs, q, out) };
    }
    let out = &mut out[..coeffs.len()];
    // SAFETY: equal-sized disjoint slices and this ISA is available.
    unsafe { levels::<S, D, false>(coeffs.as_ptr(), out.as_mut_ptr(), coeffs.len(), q, &[]) }
}

/// Quantize wide coefficients and use the same nonzero mask to track EOB.
/// # Safety
/// The Ice Lake tier is available. All slices cover the same whole
/// sixteen-coefficient packets and the scan starts with DC at one.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
pub(crate) unsafe fn quantize_wide_eob(
    coeffs: &[i32],
    q: &QuantTerms,
    out: &mut [i32],
    scan: &[u16],
) -> usize {
    if q.ac.cap <= 0 {
        return super::scalar::quantize_wide_eob(coeffs, q, out, scan);
    }
    // SAFETY: the dispatch validates all slice lengths and the ISA.
    unsafe {
        levels::<i32, i32, true>(coeffs.as_ptr(), out.as_mut_ptr(), coeffs.len(), q, scan) as usize
    }
}
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn dequantize(levels: &[i16], q: &Av1Quantizer, out: &mut [i16]) {
    // Hardware timing favours AVX2 for these small coefficient blocks.
    if levels.len() <= 64 {
        // SAFETY: same validated slices; AVX2 is required by this tier.
        return unsafe { super::avx2::dequantize(levels, q, out) };
    }
    // SAFETY: forward the same validated slices and ISA to the wide body.
    unsafe { dequantize_wide(levels, q, out) }
}

// Avoid saving the wide body's registers before taking the small-block fallback.
#[inline(never)]
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn dequantize_wide(levels: &[i16], q: &Av1Quantizer, out: &mut [i16]) {
    // SAFETY: the dispatcher validates the slices and ISA.
    unsafe {
        super::generic::dequantize::<crate::simd::avx512::I32x16>(levels, q, out);
    }
}
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn gain(original: &[i16], dequantized: &[i16]) -> i64 {
    let len = original.len().min(dequantized.len());
    let mut sum = _mm512_setzero_si512();
    for i in (0..len).step_by(16) {
        let mask = (u32::MAX >> (32 - (len - i).min(16))) as u16;
        // SAFETY: masks cover only the common prefix of both slices.
        let (a, b) = unsafe {
            (
                _mm512_cvtepi16_epi32(_mm256_maskz_loadu_epi16(mask, original.as_ptr().add(i))),
                _mm512_cvtepi16_epi32(_mm256_maskz_loadu_epi16(mask, dequantized.as_ptr().add(i))),
            )
        };
        let term = _mm512_sub_epi32(_mm512_slli_epi32::<1>(a), b);
        let even = _mm512_mul_epi32(term, b);
        let odd = _mm512_mul_epi32(_mm512_srli_epi64::<32>(term), _mm512_srli_epi64::<32>(b));
        sum = _mm512_add_epi64(sum, _mm512_add_epi64(even, odd));
    }
    _mm512_reduce_add_epi64(sum)
}
