//! AVX2 forward colour conversion: sixteen pixels as planar bytes, then
//! bounded unsigned 16-bit matrix sums, as in the NEON version.
use super::{bt601_forward as matrix, scalar};
use core::arch::x86_64::{
    __m128i, _mm_add_epi16, _mm_maddubs_epi16, _mm_mullo_epi16, _mm_packus_epi16, _mm_set1_epi8,
    _mm_set1_epi16, _mm_srli_epi16, _mm_srli_si128, _mm_storel_epi64, _mm_storeu_si128,
    _mm256_add_epi16, _mm256_castsi256_si128, _mm256_cvtepu8_epi16, _mm256_extracti128_si256,
    _mm256_loadu_si256, _mm256_mullo_epi16, _mm256_permutevar8x32_epi32, _mm256_set1_epi16,
    _mm256_setr_epi8, _mm256_setr_epi32, _mm256_shuffle_epi8, _mm256_srli_epi16,
    _mm256_unpackhi_epi64, _mm256_unpacklo_epi64,
};

#[inline]
#[target_feature(enable = "avx2")]
unsafe fn channels(p: *const u8) -> [__m128i; 3] {
    let order = _mm256_setr_epi8(
        0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15, 0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10,
        14, 3, 7, 11, 15,
    );
    let groups = _mm256_setr_epi32(0, 4, 1, 5, 2, 6, 3, 7);
    // SAFETY: caller guarantees sixteen packed pixels (64 readable bytes).
    let (a, b) = unsafe {
        (
            _mm256_loadu_si256(p.cast()),
            _mm256_loadu_si256(p.add(32).cast()),
        )
    };
    let a = _mm256_permutevar8x32_epi32(_mm256_shuffle_epi8(a, order), groups);
    let b = _mm256_permutevar8x32_epi32(_mm256_shuffle_epi8(b, order), groups);
    let rb = _mm256_unpacklo_epi64(a, b);
    let ga = _mm256_unpackhi_epi64(a, b);
    [
        _mm256_castsi256_si128(rb),
        _mm256_castsi256_si128(ga),
        _mm256_extracti128_si256::<1>(rb),
    ]
}
#[inline]
#[target_feature(enable = "avx2")]
fn luma16([r, g, b]: [__m128i; 3]) -> __m128i {
    let [wr, wg, wb] = matrix::Y;
    let sum = _mm256_add_epi16(
        _mm256_mullo_epi16(_mm256_cvtepu8_epi16(r), _mm256_set1_epi16(wr as i16)),
        _mm256_add_epi16(
            _mm256_mullo_epi16(_mm256_cvtepu8_epi16(g), _mm256_set1_epi16(wg as i16)),
            _mm256_mullo_epi16(_mm256_cvtepu8_epi16(b), _mm256_set1_epi16(wb as i16)),
        ),
    );
    let sum = _mm256_srli_epi16::<8>(_mm256_add_epi16(
        sum,
        _mm256_set1_epi16((matrix::ROUND + (matrix::LUMA_OFFSET << matrix::SHIFT)) as i16),
    ));
    _mm_packus_epi16(
        _mm256_castsi256_si128(sum),
        _mm256_extracti128_si256::<1>(sum),
    )
}
#[inline]
#[target_feature(enable = "avx2")]
fn mean(a: __m128i, b: __m128i) -> __m128i {
    let ones = _mm_set1_epi8(1);
    _mm_srli_epi16::<2>(_mm_add_epi16(
        _mm_add_epi16(_mm_maddubs_epi16(a, ones), _mm_maddubs_epi16(b, ones)),
        _mm_set1_epi16(2),
    ))
}
#[inline]
#[target_feature(enable = "avx2")]
fn weighted([r, g, b]: [__m128i; 3], weights: [i32; 3]) -> __m128i {
    let sum = _mm_add_epi16(
        _mm_mullo_epi16(r, _mm_set1_epi16(weights[0] as i16)),
        _mm_add_epi16(
            _mm_mullo_epi16(g, _mm_set1_epi16(weights[1] as i16)),
            _mm_mullo_epi16(b, _mm_set1_epi16(weights[2] as i16)),
        ),
    );
    _mm_srli_epi16::<8>(_mm_add_epi16(
        sum,
        _mm_set1_epi16((matrix::ROUND + (matrix::CHROMA_OFFSET << matrix::SHIFT)) as i16),
    ))
}
#[target_feature(enable = "avx2")]
pub(super) unsafe fn rgba_to_i420(
    rgba: &[u8],
    luma: &mut [u8],
    luma_stride: usize,
    cb: &mut [u8],
    cr: &mut [u8],
    chroma_stride: usize,
    width: usize,
    height: usize,
) {
    let vector_width = width / 16 * 16;
    for row in 0..height / 2 {
        let rows = &rgba[8 * width * row..][..8 * width];
        for x in (0..vector_width).step_by(16) {
            // SAFETY: sixteen input pixels and luma outputs per row, eight
            // chroma outputs, all within the validated image windows.
            unsafe {
                let upper = channels(rows.as_ptr().add(4 * x));
                let lower = channels(rows.as_ptr().add(4 * width + 4 * x));
                _mm_storeu_si128(
                    luma.as_mut_ptr().add(2 * row * luma_stride + x).cast(),
                    luma16(upper),
                );
                _mm_storeu_si128(
                    luma.as_mut_ptr()
                        .add((2 * row + 1) * luma_stride + x)
                        .cast(),
                    luma16(lower),
                );
                let means = [
                    mean(upper[0], lower[0]),
                    mean(upper[1], lower[1]),
                    mean(upper[2], lower[2]),
                ];
                let uv = _mm_packus_epi16(weighted(means, matrix::CB), weighted(means, matrix::CR));
                _mm_storel_epi64(cb.as_mut_ptr().add(row * chroma_stride + x / 2).cast(), uv);
                _mm_storel_epi64(
                    cr.as_mut_ptr().add(row * chroma_stride + x / 2).cast(),
                    _mm_srli_si128::<8>(uv),
                );
            }
        }
        scalar::rgba_to_luma_row(
            &rows[4 * vector_width..4 * width],
            &mut luma[2 * row * luma_stride + vector_width..2 * row * luma_stride + width],
        );
        scalar::rgba_to_luma_row(
            &rows[4 * width + 4 * vector_width..],
            &mut luma
                [(2 * row + 1) * luma_stride + vector_width..(2 * row + 1) * luma_stride + width],
        );
        scalar::rgba_to_chroma_row(
            rows,
            vector_width / 2,
            &mut cb[row * chroma_stride + vector_width / 2..row * chroma_stride + width / 2],
            &mut cr[row * chroma_stride + vector_width / 2..row * chroma_stride + width / 2],
        );
    }
    if height % 2 == 1 {
        scalar::rgba_to_luma_row(
            &rgba[4 * width * (height - 1)..],
            &mut luma[(height - 1) * luma_stride..(height - 1) * luma_stride + width],
        );
    }
}
