//! AVX2 dense AV1 coefficient contexts. Keep three capped columns in
//! registers so context calculation does not reload the padded level map.

use super::Av1DenseLevels;
use core::arch::x86_64::{
    __m128i, _mm_abs_epi16, _mm_add_epi8, _mm_and_si128, _mm_avg_epu8, _mm_bsrli_si128,
    _mm_cmpeq_epi16, _mm_loadu_si128, _mm_min_epu8, _mm_min_epu16, _mm_packus_epi16, _mm_set1_epi8,
    _mm_set1_epi16, _mm_setzero_si128, _mm_storel_epi64, _mm_storeu_si128, _mm256_abs_epi16,
    _mm256_and_si256, _mm256_castsi256_si128, _mm256_cmpeq_epi16, _mm256_extracti128_si256,
    _mm256_loadu_si256, _mm256_min_epu16, _mm256_set1_epi16,
};

#[target_feature(enable = "avx2")]
#[inline]
unsafe fn capped<const SIDE: usize>(levels: *const i16, scan: *const u16, eob: u16) -> __m128i {
    let cap = i16::from(Av1DenseLevels::CAP);
    // SAFETY: the caller supplies one full column in each input slice.
    unsafe {
        if SIDE == 8 {
            let level = _mm_loadu_si128(levels.cast());
            let order = _mm_loadu_si128(scan.cast());
            let coded = _mm_cmpeq_epi16(_mm_min_epu16(order, _mm_set1_epi16(eob as i16)), order);
            let magnitude = _mm_min_epu16(_mm_abs_epi16(level), _mm_set1_epi16(cap));
            _mm_packus_epi16(_mm_and_si128(magnitude, coded), _mm_setzero_si128())
        } else {
            let level = _mm256_loadu_si256(levels.cast());
            let order = _mm256_loadu_si256(scan.cast());
            let coded = _mm256_cmpeq_epi16(
                _mm256_min_epu16(order, _mm256_set1_epi16(eob as i16)),
                order,
            );
            let magnitude = _mm256_min_epu16(_mm256_abs_epi16(level), _mm256_set1_epi16(cap));
            let coded = _mm256_and_si256(magnitude, coded);
            _mm_packus_epi16(
                _mm256_castsi256_si128(coded),
                _mm256_extracti128_si256::<1>(coded),
            )
        }
    }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn prepare<const SIDE: usize>(
    (levels, scan, eob): (*const i16, *const u16, u16),
    (magnitudes, contexts): (*mut u8, *mut u8),
) {
    const { assert!(SIDE == 8 || SIDE == 16) };
    let stride = SIDE + Av1DenseLevels::REACH;
    let zero = _mm_setzero_si128();
    // SAFETY: the checked input buffers and outputs cover the full square,
    // including the two columns of zero padding in the magnitude map.
    unsafe {
        let load = |x: usize| capped::<SIDE>(levels.add(x * SIDE), scan.add(x * SIDE), eob);
        let store = |dest: *mut u8, row| {
            if SIDE == 8 {
                _mm_storel_epi64(dest.cast(), row);
            } else {
                _mm_storeu_si128(dest.cast(), row);
            }
        };
        let (mut current, mut next) = (load(0), load(1));
        for x in 0..SIDE {
            let far = if x + 2 < SIDE { load(x + 2) } else { zero };
            store(magnitudes.add(x * stride), current);
            let a = _mm_add_epi8(_mm_bsrli_si128::<1>(current), _mm_bsrli_si128::<2>(current));
            let b = _mm_add_epi8(next, _mm_bsrli_si128::<1>(next));
            let sum = _mm_add_epi8(_mm_add_epi8(a, b), far);
            let context = _mm_min_epu8(_mm_avg_epu8(sum, zero), _mm_set1_epi8(4));
            store(contexts.add(x * SIDE), context);
            (current, next) = (next, far);
        }
    }
}
