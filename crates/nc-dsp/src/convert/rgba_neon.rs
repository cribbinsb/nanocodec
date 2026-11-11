//! NEON forward colour conversion with bounded unsigned 16-bit arithmetic.
//! ld4 deinterleaves one sixteen-pixel row; pairwise widening sums form exact
//! rounded 2x2 means. See the convert module for matrix bounds and contracts.
use super::{bt601_forward as matrix, scalar};
use core::arch::aarch64::{
    uint8x16_t, uint8x16x4_t, uint16x8_t, vaddq_u16, vcombine_u8, vdupq_n_u16, vget_high_u8,
    vget_low_u8, vld4q_u8, vmlaq_n_u16, vmovl_u8, vmovn_u16, vmulq_n_u16, vpaddlq_u8, vshrq_n_u16,
    vst1_u8, vst1q_u8,
};

#[inline]
#[target_feature(enable = "neon")]
fn weighted([r, g, b]: [uint16x8_t; 3], weights: [i32; 3], offset: i32) -> uint16x8_t {
    let sum = vmlaq_n_u16(
        vmlaq_n_u16(vmulq_n_u16(r, weights[0] as u16), g, weights[1] as u16),
        b,
        weights[2] as u16,
    );
    vshrq_n_u16::<8>(vaddq_u16(
        sum,
        vdupq_n_u16((matrix::ROUND + (offset << matrix::SHIFT)) as u16),
    ))
}
#[inline]
#[target_feature(enable = "neon")]
fn luma16(p: uint8x16x4_t) -> uint8x16_t {
    let low = weighted(
        [
            vmovl_u8(vget_low_u8(p.0)),
            vmovl_u8(vget_low_u8(p.1)),
            vmovl_u8(vget_low_u8(p.2)),
        ],
        matrix::Y,
        matrix::LUMA_OFFSET,
    );
    let high = weighted(
        [
            vmovl_u8(vget_high_u8(p.0)),
            vmovl_u8(vget_high_u8(p.1)),
            vmovl_u8(vget_high_u8(p.2)),
        ],
        matrix::Y,
        matrix::LUMA_OFFSET,
    );
    vcombine_u8(vmovn_u16(low), vmovn_u16(high))
}
#[inline]
#[target_feature(enable = "neon")]
fn mean(a: uint8x16_t, b: uint8x16_t) -> uint16x8_t {
    vshrq_n_u16::<2>(vaddq_u16(
        vaddq_u16(vpaddlq_u8(a), vpaddlq_u8(b)),
        vdupq_n_u16(2),
    ))
}
#[target_feature(enable = "neon")]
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
            // SAFETY: this full sixteen-pixel group lies in both input rows and
            // both luma rows; its eight chroma outputs lie inside the chroma row.
            unsafe {
                let upper = vld4q_u8(rows.as_ptr().add(4 * x));
                let lower = vld4q_u8(rows.as_ptr().add(4 * width + 4 * x));
                vst1q_u8(
                    luma.as_mut_ptr().add(2 * row * luma_stride + x),
                    luma16(upper),
                );
                vst1q_u8(
                    luma.as_mut_ptr().add((2 * row + 1) * luma_stride + x),
                    luma16(lower),
                );
                let means = [
                    mean(upper.0, lower.0),
                    mean(upper.1, lower.1),
                    mean(upper.2, lower.2),
                ];
                vst1_u8(
                    cb.as_mut_ptr().add(row * chroma_stride + x / 2),
                    vmovn_u16(weighted(means, matrix::CB, matrix::CHROMA_OFFSET)),
                );
                vst1_u8(
                    cr.as_mut_ptr().add(row * chroma_stride + x / 2),
                    vmovn_u16(weighted(means, matrix::CR, matrix::CHROMA_OFFSET)),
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
