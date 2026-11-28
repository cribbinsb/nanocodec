//! Eight-wide two-row horizontal VP9 high-depth filter.
//!
//! Lane packing follows libvpx v1.16.0's
//! `vpx_dsp/x86/highbd_convolve_avx2.c` (BSD-3-Clause).

#![allow(clippy::inline_always)]

use core::arch::x86_64::{
    __m128i, __m256i, _mm_loadu_si128, _mm_storeu_si128, _mm256_add_epi32, _mm256_avg_epu16,
    _mm256_castsi128_si256, _mm256_castsi256_si128, _mm256_extracti128_si256,
    _mm256_inserti128_si256, _mm256_loadu_si256, _mm256_madd_epi16, _mm256_min_epu16,
    _mm256_packus_epi32, _mm256_permute2x128_si256, _mm256_permute4x64_epi64, _mm256_set1_epi16,
    _mm256_set1_epi32, _mm256_shuffle_epi8, _mm256_srai_epi32, _mm256_storeu_si256,
};

use super::{FILTER_BITS, ROUND, VP9_TAPS, VP9_TAPS_BEFORE};
use nc_common::BitDepth;

const WIDTH: usize = 8;

/// Duplicate consecutive word pairs for four output columns in each half.
const fn shuffle_indices(first_byte: u8) -> [u8; 32] {
    let mut mask = [0; 32];
    let mut lane = 0;
    while lane < mask.len() {
        let offset = lane % 16;
        mask[lane] = first_byte + (2 * (offset / 4) + offset % 4) as u8;
        lane += 1;
    }
    mask
}

const OUTER_PAIR: [u8; 32] = shuffle_indices(0);
const INNER_PAIR: [u8; 32] = shuffle_indices(4);

#[inline(always)]
unsafe fn sample_pairs(samples: __m256i, outer: __m256i, inner: __m256i) -> [__m256i; 4] {
    // SAFETY: the horizontal kernel enables AVX2.
    unsafe {
        // Keep the four pixels on either side of the lane boundary together.
        let center = _mm256_permute4x64_epi64::<0x99>(samples);
        [
            _mm256_shuffle_epi8(samples, outer),
            _mm256_shuffle_epi8(samples, inner),
            _mm256_shuffle_epi8(center, outer),
            _mm256_shuffle_epi8(center, inner),
        ]
    }
}

#[inline(always)]
unsafe fn filter(pairs: [__m256i; 4], coefficients: [__m256i; 4]) -> __m256i {
    // SAFETY: the horizontal kernel enables AVX2.
    unsafe {
        let first = _mm256_madd_epi16(pairs[0], coefficients[0]);
        let second = _mm256_madd_epi16(pairs[1], coefficients[1]);
        let third = _mm256_madd_epi16(pairs[2], coefficients[2]);
        let fourth = _mm256_madd_epi16(pairs[3], coefficients[3]);
        let sum = _mm256_add_epi32(
            _mm256_add_epi32(first, second),
            _mm256_add_epi32(third, fourth),
        );
        _mm256_srai_epi32::<{ FILTER_BITS as i32 }>(_mm256_add_epi32(sum, _mm256_set1_epi32(ROUND)))
    }
}

/// # Safety
/// The caller enables AVX2, validates the destination for both rows and
/// guarantees even height and at least 16 readable samples at each used
/// row origin. The final lane is read as padding and does not contribute.
#[target_feature(enable = "avx2")]
#[inline]
pub(super) unsafe fn horizontal<const AVG: bool>(
    (src, ss): (*const u16, usize),
    (dst, ds): (*mut u16, usize),
    height: usize,
    taps: &[i16; VP9_TAPS],
    depth: BitDepth,
) {
    // SAFETY: the caller validates these complete source and destination rows.
    unsafe {
        let outer = _mm256_loadu_si256(OUTER_PAIR.as_ptr().cast());
        let inner = _mm256_loadu_si256(INNER_PAIR.as_ptr().cast());
        let maximum = _mm256_set1_epi16(depth.max() as i16);
        let coefficients = core::array::from_fn(|pair| {
            let first = i32::from(taps[2 * pair] as u16);
            let second = i32::from(taps[2 * pair + 1]) << 16;
            _mm256_set1_epi32(first | second)
        });
        for row in (0..height).step_by(2) {
            let top_src = src.add((row + VP9_TAPS_BEFORE) * ss);
            let bottom_src = top_src.add(ss);
            let top = sample_pairs(_mm256_loadu_si256(top_src.cast()), outer, inner);
            let bottom = sample_pairs(_mm256_loadu_si256(bottom_src.cast()), outer, inner);

            let first = _mm256_permute2x128_si256::<0x20>(top[2], bottom[2]);
            let second = _mm256_permute2x128_si256::<0x20>(top[3], bottom[3]);
            let low = filter(
                [
                    _mm256_permute2x128_si256::<0x20>(top[0], bottom[0]),
                    _mm256_permute2x128_si256::<0x20>(top[1], bottom[1]),
                    first,
                    second,
                ],
                coefficients,
            );
            let high = filter(
                [
                    first,
                    second,
                    _mm256_permute2x128_si256::<0x31>(top[0], bottom[0]),
                    _mm256_permute2x128_si256::<0x31>(top[1], bottom[1]),
                ],
                coefficients,
            );
            let prediction = _mm256_min_epu16(_mm256_packus_epi32(low, high), maximum);
            let top_dst = dst.add(row * ds);
            let prediction = if AVG {
                let prior = if ds == WIDTH {
                    _mm256_loadu_si256(top_dst.cast())
                } else {
                    let top = _mm_loadu_si128(top_dst.cast::<__m128i>());
                    let bottom = _mm_loadu_si128(top_dst.add(ds).cast::<__m128i>());
                    _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(top), bottom)
                };
                _mm256_avg_epu16(prediction, prior)
            } else {
                prediction
            };
            if ds == WIDTH {
                _mm256_storeu_si256(top_dst.cast(), prediction);
            } else {
                _mm_storeu_si128(top_dst.cast(), _mm256_castsi256_si128(prediction));
                _mm_storeu_si128(
                    top_dst.add(ds).cast(),
                    _mm256_extracti128_si256::<1>(prediction),
                );
            }
        }
    }
}
