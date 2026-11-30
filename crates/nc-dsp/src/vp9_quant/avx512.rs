//! Ice Lake unsigned magnitude threshold for VP9 transform levels.

use core::arch::x86_64::{
    __m512i, _MM_CMPINT_NLE, _mm256_abs_epi16, _mm256_cmp_epu16_mask, _mm256_loadu_si256,
    _mm256_set1_epi16, _mm512_abs_epi16, _mm512_cmp_epu16_mask, _mm512_loadu_si512,
    _mm512_max_epu16, _mm512_set1_epi16,
};

#[inline]
#[target_feature(enable = "avx512f,avx512bw")]
fn magnitudes(packet: &[i16; 32]) -> __m512i {
    // SAFETY: the array covers a whole unaligned vector load.
    _mm512_abs_epi16(unsafe { _mm512_loadu_si512(packet.as_ptr().cast()) })
}

/// Use a narrow mask for the common 16-level shape. Full groups of four
/// packets keep the maximum reduction and the early-exit test independent.
#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx2")]
pub(super) unsafe fn within_limit(coefficients: &[i16], limit: u16) -> bool {
    if let Ok(packet) = <&[i16; 16]>::try_from(coefficients) {
        // SAFETY: the array covers a whole unaligned vector load.
        let levels = unsafe { _mm256_loadu_si256(packet.as_ptr().cast()) };
        let bound = _mm256_set1_epi16(limit as i16);
        return _mm256_cmp_epu16_mask::<_MM_CMPINT_NLE>(_mm256_abs_epi16(levels), bound) == 0;
    }

    let bound = _mm512_set1_epi16(limit as i16);
    let (packets, tail) = coefficients.as_chunks::<32>();
    if let [a, b] = packets {
        let largest = _mm512_max_epu16(magnitudes(a), magnitudes(b));
        return _mm512_cmp_epu16_mask::<_MM_CMPINT_NLE>(largest, bound) == 0
            && super::within_limit(tail, limit);
    }

    let (groups, remainder) = packets.as_chunks::<4>();
    for [a, b, c, d] in groups {
        let largest = _mm512_max_epu16(
            _mm512_max_epu16(magnitudes(a), magnitudes(b)),
            _mm512_max_epu16(magnitudes(c), magnitudes(d)),
        );
        if _mm512_cmp_epu16_mask::<_MM_CMPINT_NLE>(largest, bound) != 0 {
            return false;
        }
    }
    for packet in remainder {
        if _mm512_cmp_epu16_mask::<_MM_CMPINT_NLE>(magnitudes(packet), bound) != 0 {
            return false;
        }
    }
    super::within_limit(tail, limit)
}
