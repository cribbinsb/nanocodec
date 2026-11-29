//! Row-wide byte nonseparable Wiener, using the four-block coefficient
//! layout and bounded signed byte dot products from dav2d (BSD-2-Clause).

use core::arch::x86_64::{
    __m128i, __m256i, _mm_add_epi64, _mm_cvtsi128_si32, _mm_loadu_si128, _mm_packus_epi16,
    _mm_sad_epu8, _mm_set_epi64x, _mm_set1_epi8, _mm_set1_epi32, _mm_setzero_si128, _mm_srli_si128,
    _mm_storeu_si128, _mm_unpackhi_epi8, _mm_unpackhi_epi16, _mm_unpacklo_epi8, _mm_unpacklo_epi16,
    _mm_xor_si128, _mm256_add_epi16, _mm256_add_epi32, _mm256_castsi256_si128,
    _mm256_cvtepi16_epi32, _mm256_cvtepu8_epi32, _mm256_extracti128_si256, _mm256_maddubs_epi16,
    _mm256_mullo_epi32, _mm256_packs_epi32, _mm256_permute4x64_epi64, _mm256_set_m128i,
    _mm256_set1_epi32, _mm256_shuffle_epi8, _mm256_srai_epi32,
};

use super::{LUMA_PAIRS, LUMA_TAPS, TAP_BITS};

/// Reorder the four filters so one dword holds the four class taps for
/// one offset. The row kernel replicates each byte over its 4x4 block.
#[target_feature(enable = "avx2")]
fn reorder([a, b, c, d]: [__m128i; 4]) -> [i32; LUMA_TAPS] {
    let mut packed = [0_i32; LUMA_TAPS];
    // SAFETY: the four disjoint stores cover all 16 output dwords.
    unsafe {
        let ab_lo = _mm_unpacklo_epi8(a, b);
        let ab_hi = _mm_unpackhi_epi8(a, b);
        let cd_lo = _mm_unpacklo_epi8(c, d);
        let cd_hi = _mm_unpackhi_epi8(c, d);
        let groups = [
            _mm_unpacklo_epi16(ab_lo, cd_lo),
            _mm_unpackhi_epi16(ab_lo, cd_lo),
            _mm_unpacklo_epi16(ab_hi, cd_hi),
            _mm_unpackhi_epi16(ab_hi, cd_hi),
        ];
        for (i, value) in groups.into_iter().enumerate() {
            _mm_storeu_si128(packed.as_mut_ptr().add(i * 4).cast(), value);
        }
    }
    packed
}

#[target_feature(enable = "avx2")]
fn centre_weight(taps: __m128i) -> i32 {
    let biased = _mm_xor_si128(taps, _mm_set1_epi8(i8::MIN));
    let sums = _mm_sad_epu8(biased, _mm_setzero_si128());
    let sum = _mm_cvtsi128_si32(_mm_add_epi64(sums, _mm_srli_si128::<8>(sums)));
    (1 << TAP_BITS) + 2 * LUMA_TAPS as i32 * 128 - 2 * sum
}

#[target_feature(enable = "avx2")]
unsafe fn tap<const I: usize>(
    p: *const u8,
    stride: isize,
    weights: &[i32; LUMA_TAPS],
    shuffle: __m256i,
) -> __m256i {
    let (dy, dx) = LUMA_PAIRS[I];
    let offset = dy * stride + dx;
    let weight = _mm256_shuffle_epi8(_mm256_set1_epi32(weights[I]), shuffle);
    // SAFETY: both unaligned 16-byte reads are covered by the checked
    // patch and its four-sample border.
    unsafe {
        let a = _mm_loadu_si128(p.offset(offset).cast());
        let b = _mm_loadu_si128(p.offset(-offset).cast());
        let pair = _mm256_set_m128i(_mm_unpackhi_epi8(a, b), _mm_unpacklo_epi8(a, b));
        _mm256_maddubs_epi16(pair, weight)
    }
}

#[target_feature(enable = "avx2")]
fn add_group(lo: &mut __m256i, hi: &mut __m256i, group: __m256i) {
    *lo = _mm256_add_epi32(*lo, _mm256_cvtepi16_epi32(_mm256_castsi256_si128(group)));
    *hi = _mm256_add_epi32(
        *hi,
        _mm256_cvtepi16_epi32(_mm256_extracti128_si256::<1>(group)),
    );
}

#[target_feature(enable = "avx2")]
#[inline(never)]
pub(super) unsafe fn luma_quad(
    src: *const u8,
    src_stride: isize,
    dst: *mut u8,
    dst_stride: usize,
    taps: [&[i8; LUMA_TAPS]; 4],
) {
    // SAFETY: every tap array contains exactly sixteen initialized bytes.
    let taps = unsafe {
        [
            _mm_loadu_si128(taps[0].as_ptr().cast()),
            _mm_loadu_si128(taps[1].as_ptr().cast()),
            _mm_loadu_si128(taps[2].as_ptr().cast()),
            _mm_loadu_si128(taps[3].as_ptr().cast()),
        ]
    };
    let weights = reorder(taps);
    let centres = |a, b| _mm256_set_m128i(_mm_set1_epi32(b), _mm_set1_epi32(a));
    let centre_lo = centres(centre_weight(taps[0]), centre_weight(taps[1]));
    let centre_hi = centres(centre_weight(taps[2]), centre_weight(taps[3]));
    let half = _mm256_set1_epi32(1 << (TAP_BITS - 1));
    let shuffle = _mm256_set_m128i(
        _mm_set_epi64x(0x0303_0303_0303_0303, 0x0202_0202_0202_0202),
        _mm_set_epi64x(0x0101_0101_0101_0101, 0),
    );
    for y in 0..4 {
        // SAFETY: the caller supplies 16 valid samples in every output
        // row, and a four-sample border in all input directions.
        unsafe {
            let p = src.offset(y as isize * src_stride);
            let mid = _mm_loadu_si128(p.cast());
            let mut lo = _mm256_add_epi32(
                half,
                _mm256_mullo_epi32(centre_lo, _mm256_cvtepu8_epi32(mid)),
            );
            let mut hi = _mm256_add_epi32(
                half,
                _mm256_mullo_epi32(centre_hi, _mm256_cvtepu8_epi32(_mm_srli_si128::<8>(mid))),
            );
            // The group sums fit signed words for every legal 8-bit
            // input and nonseparable filter. Widen before mixing groups.
            macro_rules! group {
                ($first:literal, $($other:literal),+ $(,)?) => {{
                    let mut sum = tap::<$first>(p, src_stride, &weights, shuffle);
                    $(sum = _mm256_add_epi16(sum, tap::<$other>(p, src_stride, &weights, shuffle));)+
                    add_group(&mut lo, &mut hi, sum);
                }};
            }
            group!(0, 2);
            group!(1, 3);
            group!(4, 5, 6, 7, 8, 9);
            group!(10, 11, 12, 13, 14, 15);
            let lo = _mm256_srai_epi32::<{ TAP_BITS as i32 }>(lo);
            let hi = _mm256_srai_epi32::<{ TAP_BITS as i32 }>(hi);
            let words = _mm256_permute4x64_epi64::<0xd8>(_mm256_packs_epi32(lo, hi));
            let bytes = _mm_packus_epi16(
                _mm256_castsi256_si128(words),
                _mm256_extracti128_si256::<1>(words),
            );
            _mm_storeu_si128(dst.add(y * dst_stride).cast(), bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{LumaFilter, WINDOW_BORDER, Window, luma_block};
    use super::*;
    use nc_common::BitDepth;

    #[test]
    fn wide_byte_matches_four_scalar_blocks() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }
        let mut state = 3_621_741_u32;
        let mut random = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 16) as u8
        };
        let min = [
            -24, -24, -14, -14, -16, -16, -8, -8, -8, -8, -8, -8, -8, -8, -8, -8,
        ];
        let bits = [6, 6, 5, 5, 5, 5, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4];
        let max = std::array::from_fn::<_, LUMA_TAPS, _>(|i| min[i] + (1 << bits[i]) - 1);
        let depth = BitDepth::EIGHT;
        for case in 0_usize..512 {
            let stride = 27 + case % 13;
            let (x, y) = (case % 4, case % 6);
            let out_stride = 23 + case % 7;
            let samples: Vec<u8> = (0..stride * 18)
                .map(|i| match case % 4 {
                    0 => {
                        if (i / stride + i % stride).is_multiple_of(2) {
                            0
                        } else {
                            255
                        }
                    }
                    1 => {
                        if i % stride < stride / 2 {
                            0
                        } else {
                            255
                        }
                    }
                    2 => 255,
                    _ => random(),
                })
                .collect();
            let taps = std::array::from_fn::<_, 4, _>(|i| match case % 6 {
                0 => min,
                1 => max,
                2 => [min, max][i % 2],
                _ => std::array::from_fn(|t| min[t] + (random() & ((1 << bits[t]) - 1)) as i8),
            });
            let initial = vec![93; 4 * out_stride];
            let mut expected = initial.clone();
            let window = Window {
                samples: &samples,
                stride,
            };
            for (i, weights) in taps.iter().enumerate() {
                luma_block(
                    &window,
                    LumaFilter::NonSeparable(weights),
                    (x + 4 * i, y),
                    &mut expected[4 * i..],
                    out_stride,
                    depth,
                );
            }
            let mut actual = initial;
            let origin = (y + WINDOW_BORDER) * stride + x + WINDOW_BORDER;
            // SAFETY: the geometry leaves four samples of border and
            // covers every 16-wide output row.
            unsafe {
                luma_quad(
                    samples.as_ptr().add(origin),
                    stride as isize,
                    actual.as_mut_ptr(),
                    out_stride,
                    [&taps[0], &taps[1], &taps[2], &taps[3]],
                );
            }
            assert_eq!(actual, expected, "wide byte fixture {case}");
        }
    }
}
