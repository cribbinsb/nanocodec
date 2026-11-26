//! H.264 8x8 pixel subtraction and four 4x4 forward transforms.
//! The packed low-bit-depth schedule follows `OpenH264`
//! `WelsDctFourT4_avx2` (BSD-2-Clause, see `THIRD_PARTY.md`).

use super::H264Quantizer;
use crate::simd::avx2::I32x8;
use core::arch::x86_64::{
    __m256i, _mm_loadl_epi64, _mm_storeu_si128, _mm256_add_epi16, _mm256_blend_epi32,
    _mm256_broadcastq_epi64, _mm256_castsi128_si256, _mm256_castsi256_si128,
    _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_mullo_epi16, _mm256_set1_epi32,
    _mm256_setr_epi16, _mm256_shuffle_epi8, _mm256_shuffle_epi32, _mm256_sign_epi16,
    _mm256_slli_epi16, _mm256_sub_epi16, _mm256_unpackhi_epi64, _mm256_unpacklo_epi64,
};
use nc_common::PlaneView;

/// Transform the four 4x4 blocks of an 8x8 pixel difference.
///
/// # Safety
/// AVX2 is enabled and both views cover 8x8.
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn h264_forward_chroma_pixels(
    src: &PlaneView<'_>,
    pred: &PlaneView<'_>,
    out: &mut [[i16; 16]; 4],
) {
    let [top, bottom] = <&mut [_; 2]>::try_from(out.as_chunks_mut::<2>().0).expect("four blocks");
    // SAFETY: both views cover 8x8 and AVX2 is enabled.
    unsafe {
        forward_four_pixels(
            (src.data().as_ptr(), src.stride()),
            (pred.data().as_ptr(), pred.stride()),
            [top, bottom],
        );
    }
}

/// Subtract and transform the luma macroblock's sixteen 4x4 blocks.
///
/// # Safety
/// Both views cover 16x16 and AVX2 is enabled.
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn h264_forward_luma_pixels(
    src: &PlaneView<'_>,
    pred: &PlaneView<'_>,
    out: &mut [[i16; 16]; 16],
) {
    // SAFETY: forwarded ISA and view contracts.
    unsafe { super::generic::h264_forward_luma_pixels(src, pred, out, forward_four_pixels) };
}

#[inline]
#[target_feature(enable = "avx2")]
unsafe fn forward_four_pixels(
    (s, ss): (*const u8, usize),
    (p, ps): (*const u8, usize),
    [top, bottom]: [&mut [[i16; 16]; 2]; 2],
) {
    // Expand bytes to words in butterfly order (0, 3, 1, 2) for each block.
    const EXTEND: [i8; 32] = [
        0, -128, 3, -128, 1, -128, 2, -128, 4, -128, 7, -128, 5, -128, 6, -128, 0, -128, 3, -128,
        1, -128, 2, -128, 4, -128, 7, -128, 5, -128, 6, -128,
    ];
    const SWAP_PAIRS: [i8; 32] = [
        2, 3, 0, 1, 6, 7, 4, 5, 10, 11, 8, 9, 14, 15, 12, 13, 2, 3, 0, 1, 6, 7, 4, 5, 10, 11, 8, 9,
        14, 15, 12, 13,
    ];
    // SAFETY: each constant contains one full vector.
    let extend = unsafe { _mm256_loadu_si256(EXTEND.as_ptr().cast()) };
    // SAFETY: likewise for the swap indices.
    let swap = unsafe { _mm256_loadu_si256(SWAP_PAIRS.as_ptr().cast()) };
    let signs = _mm256_set1_epi32(-65_535); // Repeated words (1, -1).
    let factors = _mm256_setr_epi16(1, 2, -1, -2, 1, 2, -1, -2, 1, 2, -1, -2, 1, 2, -1, -2);
    // SAFETY: the two views contain all eight rows. Each load reads eight bytes.
    let rows = core::array::from_fn(|r| unsafe {
        _mm256_sub_epi16(
            load_paired_rows(s, ss, r, extend),
            load_paired_rows(p, ps, r, extend),
        )
    });
    // The vertical butterfly operates on rows r and r+4 in separate halves.
    // The horizontal butterfly pairs neighbours in each reordered group.
    let coeffs = vertical(rows).map(|row| {
        let a = _mm256_sign_epi16(row, signs);
        let b = _mm256_add_epi16(a, _mm256_shuffle_epi8(row, swap));
        _mm256_add_epi16(
            _mm256_shuffle_epi32::<0xb1>(b),
            _mm256_mullo_epi16(b, factors),
        )
    });
    for (i, [a, b]) in coeffs.as_chunks::<2>().0.iter().enumerate() {
        let left = _mm256_unpacklo_epi64(*a, *b);
        let right = _mm256_unpackhi_epi64(*a, *b);
        // SAFETY: each store fills eight coefficients of a complete block.
        unsafe {
            _mm_storeu_si128(
                top[0].as_mut_ptr().add(8 * i).cast(),
                _mm256_castsi256_si128(left),
            );
            _mm_storeu_si128(
                top[1].as_mut_ptr().add(8 * i).cast(),
                _mm256_castsi256_si128(right),
            );
            _mm_storeu_si128(
                bottom[0].as_mut_ptr().add(8 * i).cast(),
                _mm256_extracti128_si256::<1>(left),
            );
            _mm_storeu_si128(
                bottom[1].as_mut_ptr().add(8 * i).cast(),
                _mm256_extracti128_si256::<1>(right),
            );
        }
    }
}

#[inline]
#[target_feature(enable = "avx2")]
unsafe fn load_paired_rows(base: *const u8, stride: usize, r: usize, mask: __m256i) -> __m256i {
    // SAFETY: the caller validated all eight rows. The loads are unaligned.
    let top = unsafe { _mm_loadl_epi64(base.add(r * stride).cast()) };
    // SAFETY: the same footprint in the lower four rows.
    let bottom =
        _mm256_broadcastq_epi64(unsafe { _mm_loadl_epi64(base.add((r + 4) * stride).cast()) });
    _mm256_shuffle_epi8(
        _mm256_blend_epi32::<0xf0>(_mm256_castsi128_si256(top), bottom),
        mask,
    )
}

#[inline]
#[target_feature(enable = "avx2")]
fn vertical([a, b, c, d]: [__m256i; 4]) -> [__m256i; 4] {
    let (s03, d03) = (_mm256_add_epi16(a, d), _mm256_sub_epi16(a, d));
    let (s12, d12) = (_mm256_add_epi16(b, c), _mm256_sub_epi16(b, c));
    [
        _mm256_add_epi16(s03, s12),
        _mm256_add_epi16(_mm256_slli_epi16::<1>(d03), d12),
        _mm256_sub_epi16(s03, s12),
        _mm256_sub_epi16(d03, _mm256_slli_epi16::<1>(d12)),
    ]
}

/// Transform and quantise the 8x8 pixel difference for chroma coding.
///
/// # Safety
/// As for [`h264_forward_chroma_pixels`].
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn h264_forward_quantize_chroma_pixels(
    src: &PlaneView<'_>,
    pred: &PlaneView<'_>,
    q: &H264Quantizer,
    ac: &mut [[i16; 16]; 4],
) -> ([i16; 4], u32) {
    // SAFETY: forwarded view and ISA contract.
    unsafe {
        h264_forward_chroma_pixels(src, pred, ac);
        super::generic::h264_quantize_chroma::<I32x8>(q, ac)
    }
}
