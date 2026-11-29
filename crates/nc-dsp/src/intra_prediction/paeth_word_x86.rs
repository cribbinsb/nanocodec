//! Grouped word-lane Paeth from the width-specific schedules in dav1d
//! 1.5.4's `src/x86/ipred16_avx2.asm` and `ipred16_avx512.asm`
//! (BSD-2-Clause, see `THIRD_PARTY.md`).

use core::arch::x86_64::{
    __m256i, _mm_loadu_si128, _mm_srli_si128, _mm_storel_epi64, _mm_storeu_si128, _mm256_abs_epi16,
    _mm256_add_epi16, _mm256_blendv_epi8, _mm256_broadcastsi128_si256, _mm256_castsi256_si128,
    _mm256_cmpgt_epi16, _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_min_epi16,
    _mm256_set1_epi16, _mm256_set1_epi32, _mm256_set1_epi64x, _mm256_shuffle_epi8,
    _mm256_storeu_si256, _mm256_sub_epi16, _mm512_abs_epi16, _mm512_add_epi16,
    _mm512_broadcast_i32x4, _mm512_broadcast_i64x4, _mm512_castsi512_si256,
    _mm512_cmpgt_epi16_mask, _mm512_extracti32x4_epi32, _mm512_extracti64x4_epi64,
    _mm512_loadu_si512, _mm512_mask_blend_epi16, _mm512_min_epi16, _mm512_set1_epi16,
    _mm512_set1_epi32, _mm512_set1_epi64, _mm512_shuffle_epi8, _mm512_storeu_si512,
    _mm512_sub_epi16,
};

use nc_common::PlaneViewMut;

use super::av1_block::BlockEdges;

/// Each pair of bytes belongs to the same word. A lane repeats left
/// words to match the width of one complete output row.
const fn left_order<const WIDTH: usize, const BYTES: usize>() -> [u8; BYTES] {
    let mut order = [0; BYTES];
    let mut byte = 0;
    while byte < BYTES {
        order[byte] = ((byte / (2 * WIDTH)) * 2 + byte % 2) as u8;
        byte += 1;
    }
    order
}

#[target_feature(enable = "avx2")]
#[inline]
fn select_avx2(
    (top, top_diff, to_left): (__m256i, __m256i, __m256i),
    (left, left_diff, to_top): (__m256i, __m256i, __m256i),
    corner: __m256i,
) -> __m256i {
    let to_corner = _mm256_abs_epi16(_mm256_add_epi16(top_diff, left_diff));
    let top_or_corner = _mm256_blendv_epi8(top, corner, _mm256_cmpgt_epi16(to_top, to_corner));
    let mask = _mm256_cmpgt_epi16(to_left, _mm256_min_epi16(to_top, to_corner));
    _mm256_blendv_epi8(left, top_or_corner, mask)
}

#[target_feature(enable = "avx2")]
#[inline(never)]
unsafe fn avx2_rows<const WIDTH: usize>(
    dst: *mut u16,
    stride: usize,
    height: usize,
    top: *const u16,
    left: *const u16,
    corner: u16,
) {
    // SAFETY: the prepared edges and output cover WIDTH by height,
    // with a height divisible by the row group.
    unsafe {
        let corner = _mm256_set1_epi16(corner as i16);
        let top_right = if WIDTH == 32 {
            _mm256_loadu_si256(top.add(16).cast())
        } else {
            corner
        };
        let top = match WIDTH {
            4 => _mm256_set1_epi64x(top.cast::<i64>().read_unaligned()),
            8 => _mm256_broadcastsi128_si256(_mm_loadu_si128(top.cast())),
            _ => _mm256_loadu_si256(top.cast()),
        };
        let top_diff = _mm256_sub_epi16(top, corner);
        let to_left = _mm256_abs_epi16(top_diff);
        let top_right_diff = _mm256_sub_epi16(top_right, corner);
        let to_left_right = _mm256_abs_epi16(top_right_diff);
        let order = const { left_order::<WIDTH, 32>() };
        let order = _mm256_loadu_si256(order.as_ptr().cast());
        let rows = if WIDTH == 32 { 1 } else { 16 / WIDTH };
        for y in (0..height).step_by(rows) {
            let left = left.add(y);
            let left = match WIDTH {
                4 => _mm256_shuffle_epi8(
                    _mm256_set1_epi64x(left.cast::<i64>().read_unaligned()),
                    order,
                ),
                8 => _mm256_shuffle_epi8(
                    _mm256_set1_epi32(left.cast::<i32>().read_unaligned()),
                    order,
                ),
                _ => _mm256_set1_epi16(*left as i16),
            };
            let left_diff = _mm256_sub_epi16(left, corner);
            let to_top = _mm256_abs_epi16(left_diff);
            let left = (left, left_diff, to_top);
            let prediction = select_avx2((top, top_diff, to_left), left, corner);
            let dst = dst.add(y * stride);
            match WIDTH {
                4 => {
                    let lo = _mm256_castsi256_si128(prediction);
                    let hi = _mm256_extracti128_si256::<1>(prediction);
                    _mm_storel_epi64(dst.cast(), lo);
                    _mm_storel_epi64(dst.add(stride).cast(), _mm_srli_si128::<8>(lo));
                    _mm_storel_epi64(dst.add(2 * stride).cast(), hi);
                    _mm_storel_epi64(dst.add(3 * stride).cast(), _mm_srli_si128::<8>(hi));
                }
                8 => {
                    _mm_storeu_si128(dst.cast(), _mm256_castsi256_si128(prediction));
                    _mm_storeu_si128(
                        dst.add(stride).cast(),
                        _mm256_extracti128_si256::<1>(prediction),
                    );
                }
                _ => {
                    _mm256_storeu_si256(dst.cast(), prediction);
                    if WIDTH == 32 {
                        let above_right = (top_right, top_right_diff, to_left_right);
                        let prediction = select_avx2(above_right, left, corner);
                        _mm256_storeu_si256(dst.add(16).cast(), prediction);
                    }
                }
            }
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw")]
#[inline(never)]
unsafe fn icl_rows<const WIDTH: usize>(
    dst: *mut u16,
    stride: usize,
    height: usize,
    top: *const u16,
    left: *const u16,
    corner: u16,
) {
    // SAFETY: the prepared edges and output cover WIDTH by height,
    // with a height divisible by the row group.
    unsafe {
        let corner = _mm512_set1_epi16(corner as i16);
        let top = match WIDTH {
            4 => _mm512_set1_epi64(top.cast::<i64>().read_unaligned()),
            8 => _mm512_broadcast_i32x4(_mm_loadu_si128(top.cast())),
            16 => _mm512_broadcast_i64x4(_mm256_loadu_si256(top.cast())),
            _ => _mm512_loadu_si512(top.cast()),
        };
        let top_diff = _mm512_sub_epi16(top, corner);
        let to_left = _mm512_abs_epi16(top_diff);
        let order = const { left_order::<WIDTH, 64>() };
        let order = _mm512_loadu_si512(order.as_ptr().cast());
        let rows = 32 / WIDTH;
        for y in (0..height).step_by(rows) {
            let left = left.add(y);
            let left = match WIDTH {
                4 => _mm512_broadcast_i32x4(_mm_loadu_si128(left.cast())),
                8 => _mm512_set1_epi64(left.cast::<i64>().read_unaligned()),
                16 => _mm512_set1_epi32(left.cast::<i32>().read_unaligned()),
                _ => _mm512_set1_epi16(*left as i16),
            };
            let left = if WIDTH == 32 {
                left
            } else {
                _mm512_shuffle_epi8(left, order)
            };
            let left_diff = _mm512_sub_epi16(left, corner);
            let to_top = _mm512_abs_epi16(left_diff);
            let to_corner = _mm512_abs_epi16(_mm512_add_epi16(top_diff, left_diff));
            let mask = _mm512_cmpgt_epi16_mask(to_top, to_corner);
            let top_or_corner = _mm512_mask_blend_epi16(mask, top, corner);
            let mask = _mm512_cmpgt_epi16_mask(to_left, _mm512_min_epi16(to_top, to_corner));
            let prediction = _mm512_mask_blend_epi16(mask, left, top_or_corner);
            let dst = dst.add(y * stride);
            match WIDTH {
                4 => {
                    let a = _mm512_extracti32x4_epi32::<0>(prediction);
                    let b = _mm512_extracti32x4_epi32::<1>(prediction);
                    let c = _mm512_extracti32x4_epi32::<2>(prediction);
                    let d = _mm512_extracti32x4_epi32::<3>(prediction);
                    _mm_storel_epi64(dst.cast(), a);
                    _mm_storel_epi64(dst.add(stride).cast(), _mm_srli_si128::<8>(a));
                    _mm_storel_epi64(dst.add(2 * stride).cast(), b);
                    _mm_storel_epi64(dst.add(3 * stride).cast(), _mm_srli_si128::<8>(b));
                    _mm_storel_epi64(dst.add(4 * stride).cast(), c);
                    _mm_storel_epi64(dst.add(5 * stride).cast(), _mm_srli_si128::<8>(c));
                    _mm_storel_epi64(dst.add(6 * stride).cast(), d);
                    _mm_storel_epi64(dst.add(7 * stride).cast(), _mm_srli_si128::<8>(d));
                }
                8 => {
                    _mm_storeu_si128(dst.cast(), _mm512_extracti32x4_epi32::<0>(prediction));
                    _mm_storeu_si128(
                        dst.add(stride).cast(),
                        _mm512_extracti32x4_epi32::<1>(prediction),
                    );
                    _mm_storeu_si128(
                        dst.add(2 * stride).cast(),
                        _mm512_extracti32x4_epi32::<2>(prediction),
                    );
                    _mm_storeu_si128(
                        dst.add(3 * stride).cast(),
                        _mm512_extracti32x4_epi32::<3>(prediction),
                    );
                }
                16 => {
                    _mm256_storeu_si256(dst.cast(), _mm512_castsi512_si256(prediction));
                    _mm256_storeu_si256(
                        dst.add(stride).cast(),
                        _mm512_extracti64x4_epi64::<1>(prediction),
                    );
                }
                _ => _mm512_storeu_si512(dst.cast(), prediction),
            }
        }
    }
}

/// Returns whether this kernel covered the prepared block.
///
/// # Safety
/// The CPU supports AVX2, and supports the AVX-512 Ice Lake tier if
/// `ICL` is true.
#[inline]
pub(crate) unsafe fn try_block<const ICL: bool>(
    edges: &BlockEdges<u16>,
    dst: &mut PlaneViewMut<'_, u16>,
) -> bool {
    let (w, h) = edges.shape();
    if w > 32 || edges.depth().bits() > 12 {
        return false;
    }
    let (above, left, corner) = edges.edges();
    if corner > 4095 {
        return false;
    }
    assert!(dst.width() == w && dst.height() == h);
    let stride = dst.stride();
    let dst = dst.data_mut().as_mut_ptr();
    let (above, left) = (above.as_ptr(), left.as_ptr());
    // SAFETY: AV1 shapes are powers of two with sides at least four.
    // Both prepared edges and every destination row have their extent.
    // Legal 12-bit differences and sums are exact in signed word lanes.
    unsafe {
        match (w, ICL) {
            (4, true) if h >= 8 => icl_rows::<4>(dst, stride, h, above, left, corner),
            (8, true) => icl_rows::<8>(dst, stride, h, above, left, corner),
            (16, true) => icl_rows::<16>(dst, stride, h, above, left, corner),
            (32, true) => icl_rows::<32>(dst, stride, h, above, left, corner),
            (4, _) => avx2_rows::<4>(dst, stride, h, above, left, corner),
            (8, _) => avx2_rows::<8>(dst, stride, h, above, left, corner),
            (16, _) => avx2_rows::<16>(dst, stride, h, above, left, corner),
            (32, _) => avx2_rows::<32>(dst, stride, h, above, left, corner),
            _ => unreachable!("AV1 Paeth width"),
        }
    }
    true
}
