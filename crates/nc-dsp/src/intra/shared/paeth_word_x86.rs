//! Grouped word-lane Paeth from the width-specific schedules in dav1d
//! 1.5.4's `src/x86/ipred16_avx2.asm` and `ipred16_avx512.asm`
//! (BSD-2-Clause, see `THIRD_PARTY.md`).

use core::arch::x86_64::{
    __m256i, _mm256_abs_epi16, _mm256_add_epi16, _mm256_blendv_epi8, _mm256_cmpgt_epi16,
    _mm256_min_epi16, _mm256_set1_epi16, _mm256_storeu_si256, _mm256_sub_epi16, _mm512_abs_epi16,
    _mm512_add_epi16, _mm512_cmpgt_epi16_mask, _mm512_mask_blend_epi16, _mm512_min_epi16,
    _mm512_set1_epi16, _mm512_sub_epi16,
};

use nc_common::PlaneViewMut;

use super::av1_block::BlockEdges;

use super::word_rows_x86::{above_avx2, above_icl, left_avx2, left_icl, store_avx2, store_icl};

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
            above_avx2::<16>(top.add(16))
        } else {
            corner
        };
        let top = above_avx2::<WIDTH>(top);
        let top_diff = _mm256_sub_epi16(top, corner);
        let to_left = _mm256_abs_epi16(top_diff);
        let top_right_diff = _mm256_sub_epi16(top_right, corner);
        let to_left_right = _mm256_abs_epi16(top_right_diff);
        let rows = if WIDTH == 32 { 1 } else { 16 / WIDTH };
        for y in (0..height).step_by(rows) {
            let left = left_avx2::<WIDTH>(left.add(y));
            let left_diff = _mm256_sub_epi16(left, corner);
            let to_top = _mm256_abs_epi16(left_diff);
            let left = (left, left_diff, to_top);
            let prediction = select_avx2((top, top_diff, to_left), left, corner);
            let dst = dst.add(y * stride);
            store_avx2::<WIDTH>(dst, stride, prediction);
            if WIDTH == 32 {
                let above_right = (top_right, top_right_diff, to_left_right);
                let prediction = select_avx2(above_right, left, corner);
                _mm256_storeu_si256(dst.add(16).cast(), prediction);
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
        let top = above_icl::<WIDTH>(top);
        let top_diff = _mm512_sub_epi16(top, corner);
        let to_left = _mm512_abs_epi16(top_diff);
        let rows = 32 / WIDTH;
        for y in (0..height).step_by(rows) {
            let left = left_icl::<WIDTH>(left.add(y));
            let left_diff = _mm512_sub_epi16(left, corner);
            let to_top = _mm512_abs_epi16(left_diff);
            let to_corner = _mm512_abs_epi16(_mm512_add_epi16(top_diff, left_diff));
            let mask = _mm512_cmpgt_epi16_mask(to_top, to_corner);
            let top_or_corner = _mm512_mask_blend_epi16(mask, top, corner);
            let mask = _mm512_cmpgt_epi16_mask(to_left, _mm512_min_epi16(to_top, to_corner));
            let prediction = _mm512_mask_blend_epi16(mask, left, top_or_corner);
            let dst = dst.add(y * stride);
            store_icl::<WIDTH>(dst, stride, prediction);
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
