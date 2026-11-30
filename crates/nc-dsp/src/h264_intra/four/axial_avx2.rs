//! Shared source Hadamard for H.264 vertical, horizontal and DC ranking.
//!
//! Uses the decomposition from `OpenH264` 2.7.0's BSD-2-Clause
//! `WelsIntra4x4Combined3Satd_AArch64_neon` (Cisco Systems, Inc.).
//! The caller applies its signalling prices and chooses the prediction.

use core::arch::x86_64::{
    __m128i, __m256i, _mm_add_epi16, _mm_cvtsi32_si128, _mm_cvtsi128_si32, _mm_extract_epi16,
    _mm_hadd_epi16, _mm_sad_epu8, _mm_setr_epi32, _mm_setzero_si128, _mm_srli_epi16,
    _mm_unpacklo_epi64, _mm256_abs_epi16, _mm256_add_epi16, _mm256_blend_epi16, _mm256_blend_epi32,
    _mm256_broadcastsi128_si256, _mm256_castsi256_si128, _mm256_cvtepu8_epi16,
    _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_permute2x128_si256, _mm256_shuffle_epi8,
    _mm256_shuffle_epi32, _mm256_slli_epi16, _mm256_sub_epi16, _mm256_zextsi128_si256,
};

#[target_feature(enable = "avx2")]
#[inline]
fn shuffle(value: __m256i, mask: &[u8; 32]) -> __m256i {
    // SAFETY: mask contains one complete vector.
    _mm256_shuffle_epi8(value, unsafe { _mm256_loadu_si256(mask.as_ptr().cast()) })
}

const fn swap_samples(bit: u8) -> [u8; 32] {
    let mut mask = [0; 32];
    let mut i = 0;
    while i < 32 {
        mask[i] = (i as u8 ^ (2 * bit)) & 15;
        i += 1;
    }
    mask
}

#[target_feature(enable = "avx2")]
#[inline]
fn rows(values: __m256i) -> __m256i {
    let swapped = shuffle(values, &swap_samples(1));
    let pairs = _mm256_blend_epi16::<0xaa>(
        _mm256_add_epi16(values, swapped),
        _mm256_sub_epi16(values, swapped),
    );
    let swapped = shuffle(pairs, &swap_samples(2));
    _mm256_blend_epi16::<0xcc>(
        _mm256_add_epi16(pairs, swapped),
        _mm256_sub_epi16(pairs, swapped),
    )
}

#[target_feature(enable = "avx2")]
#[inline]
fn columns(values: __m256i) -> __m256i {
    let swapped = _mm256_shuffle_epi32::<0x4e>(values);
    let pairs = _mm256_blend_epi16::<0xf0>(
        _mm256_add_epi16(values, swapped),
        _mm256_sub_epi16(values, swapped),
    );
    let swapped = _mm256_permute2x128_si256::<1>(pairs, pairs);
    _mm256_blend_epi32::<0xf0>(
        _mm256_add_epi16(pairs, swapped),
        _mm256_sub_epi16(pairs, swapped),
    )
}

#[target_feature(enable = "avx2")]
#[inline]
fn abs_halves(values: __m256i) -> __m128i {
    let mag = _mm256_abs_epi16(values);
    _mm_add_epi16(
        _mm256_castsi256_si128(mag),
        _mm256_extracti128_si256::<1>(mag),
    )
}

#[target_feature(enable = "avx2")]
#[inline]
fn absolute_sum_three(vertical: __m256i, horizontal: __m256i, dc: __m256i) -> [u32; 3] {
    // Each coefficient has magnitude at most 16 * 255. Adding all
    // sixteen in unsigned words fits, and their sum is even.
    let vh = _mm_hadd_epi16(abs_halves(vertical), abs_halves(horizontal));
    let dc = abs_halves(dc);
    let dc = _mm_hadd_epi16(dc, dc);
    let all = _mm_hadd_epi16(vh, dc);
    let all = _mm_srli_epi16::<1>(_mm_hadd_epi16(all, all));
    [
        _mm_extract_epi16::<0>(all) as u32,
        _mm_extract_epi16::<1>(all) as u32,
        _mm_extract_epi16::<2>(all) as u32,
    ]
}

const LEFT_MASK: [u8; 32] = [
    8, 9, 128, 128, 128, 128, 128, 128, 10, 11, 128, 128, 128, 128, 128, 128, 12, 13, 128, 128,
    128, 128, 128, 128, 14, 15, 128, 128, 128, 128, 128, 128,
];

/// Returns vertical, horizontal and DC costs in that order.
/// The source must have four rows of four readable samples and support AVX2.
#[target_feature(enable = "avx2")]
#[inline(never)]
pub(super) unsafe fn axis_satd(
    src: *const u8,
    stride: usize,
    top: [u8; 4],
    left: [u8; 4],
) -> [u32; 3] {
    // SAFETY: the caller supplies four complete source rows.
    let pixels = unsafe {
        _mm_setr_epi32(
            src.cast::<i32>().read_unaligned(),
            src.add(stride).cast::<i32>().read_unaligned(),
            src.add(2 * stride).cast::<i32>().read_unaligned(),
            src.add(3 * stride).cast::<i32>().read_unaligned(),
        )
    };
    // A repeated row contributes only to the first transformed row. A
    // repeated column contributes only to the first transformed column.
    // The constant predictor contributes only to the DC coefficient.
    let source = columns(rows(_mm256_cvtepu8_epi16(pixels)));
    let edge_bytes = _mm_setr_epi32(i32::from_le_bytes(top), i32::from_le_bytes(left), 0, 0);
    let edge_sum = _mm_sad_epu8(edge_bytes, _mm_setzero_si128());
    let dc = ((_mm_cvtsi128_si32(edge_sum) + 4) >> 3) << 4;
    let axes = _mm256_slli_epi16::<2>(rows(_mm256_cvtepu8_epi16(edge_bytes)));
    let axes = _mm256_castsi256_si128(axes);
    let top_transform = _mm256_zextsi128_si256(_mm_unpacklo_epi64(axes, _mm_setzero_si128()));
    let left_transform = shuffle(_mm256_broadcastsi128_si256(axes), &LEFT_MASK);
    let dc_transform = _mm256_zextsi128_si256(_mm_cvtsi32_si128(dc));
    // All 16 lane magnitudes have the same parity, so their sum is even.
    absolute_sum_three(
        _mm256_sub_epi16(source, top_transform),
        _mm256_sub_epi16(source, left_transform),
        _mm256_sub_epi16(source, dc_transform),
    )
}
