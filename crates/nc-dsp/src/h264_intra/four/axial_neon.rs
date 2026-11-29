//! Shared source Hadamard for three H.264 4×4 predictions.
//!
//! Adapted from `OpenH264` 2.7.0 (Cisco Systems, Inc., BSD-2-Clause),
//! `HDM_TRANSFORM_4X4_L0` and `WelsIntra4x4Combined3Satd_AArch64_neon`.

use core::arch::aarch64::{
    int16x4_t, int16x8_t, uint16x4_t, vabs_s16, vadd_s16, vadd_u16, vaddl_u8, vaddlv_u8,
    vaddlv_u16, vaddq_s16, vdup_n_s16, vdup_n_s32, vget_high_s16, vget_low_s16,
    vreinterpret_s16_s32, vreinterpret_s32_s16, vreinterpret_u8_s32, vreinterpret_u16_s16,
    vreinterpretq_s16_s32, vreinterpretq_s16_s64, vreinterpretq_s16_u16, vreinterpretq_s32_s16,
    vreinterpretq_s64_u16, vset_lane_s16, vset_lane_s32, vshll_n_u8, vsub_s16, vsubl_u8, vsubq_s16,
    vtrn1_s16, vtrn1_s32, vtrn1q_s16, vtrn1q_s32, vtrn1q_s64, vtrn2_s16, vtrn2_s32, vtrn2q_s16,
    vtrn2q_s32, vtrn2q_s64,
};

#[inline]
#[target_feature(enable = "neon")]
fn transpose_words(a: int16x8_t, b: int16x8_t) -> (int16x8_t, int16x8_t) {
    let a = vreinterpretq_s32_s16(a);
    let b = vreinterpretq_s32_s16(b);
    (
        vreinterpretq_s16_s32(vtrn1q_s32(a, b)),
        vreinterpretq_s16_s32(vtrn2q_s32(a, b)),
    )
}

#[inline]
#[target_feature(enable = "neon")]
fn transpose_half_rows(a: int16x4_t, b: int16x4_t) -> (int16x4_t, int16x4_t) {
    let a = vreinterpret_s32_s16(a);
    let b = vreinterpret_s32_s16(b);
    (
        vreinterpret_s16_s32(vtrn1_s32(a, b)),
        vreinterpret_s16_s32(vtrn2_s32(a, b)),
    )
}

#[inline]
#[target_feature(enable = "neon")]
fn abs_sum(row: int16x4_t, common: uint16x4_t) -> u32 {
    let row = vreinterpret_u16_s16(vabs_s16(row));
    vaddlv_u16(vadd_u16(row, common)) >> 1
}

#[target_feature(enable = "neon")]
#[inline(never)]
pub(super) unsafe fn axis_satd(
    src: *const u8,
    stride: usize,
    top: [u8; 4],
    left: [u8; 4],
) -> [u32; 3] {
    let top_word = i32::from_le_bytes(top);
    let left_word = i32::from_le_bytes(left);
    let border = vreinterpret_u8_s32(vset_lane_s32::<1>(left_word, vdup_n_s32(top_word)));
    let dc = ((vaddlv_u8(border) + 4) >> 3) as i16;
    let scaled = vreinterpretq_s16_u16(vshll_n_u8::<2>(border));
    let (even, odd) = transpose_half_rows(vget_low_s16(scaled), vget_high_s16(scaled));
    let sum = vadd_s16(even, odd);
    let diff = vsub_s16(even, odd);
    let even = vtrn1_s16(sum, diff);
    let odd = vtrn2_s16(sum, diff);
    let (top_transform, left_transform) =
        transpose_half_rows(vadd_s16(even, odd), vsub_s16(even, odd));

    // SAFETY: each of the four rows has four readable bytes.
    let (first, last) = unsafe {
        let first = vdup_n_s32(src.cast::<i32>().read_unaligned());
        let first = vset_lane_s32::<1>(src.add(stride).cast::<i32>().read_unaligned(), first);
        let last = vdup_n_s32(src.add(2 * stride).cast::<i32>().read_unaligned());
        let last = vset_lane_s32::<1>(src.add(3 * stride).cast::<i32>().read_unaligned(), last);
        (vreinterpret_u8_s32(first), vreinterpret_u8_s32(last))
    };
    let sum = vreinterpretq_s64_u16(vaddl_u8(first, last));
    let diff = vreinterpretq_s64_u16(vsubl_u8(first, last));
    let even = vreinterpretq_s16_s64(vtrn1q_s64(sum, diff));
    let odd = vreinterpretq_s16_s64(vtrn2q_s64(sum, diff));
    let (even, odd) = transpose_words(vaddq_s16(even, odd), vsubq_s16(even, odd));
    let sum = vaddq_s16(even, odd);
    let diff = vsubq_s16(even, odd);
    let even = vtrn1q_s16(sum, diff);
    let odd = vtrn2q_s16(sum, diff);
    let sum = vaddq_s16(even, odd);
    let diff = vsubq_s16(even, odd);
    let (top_plane, top_rest) = transpose_half_rows(vget_low_s16(sum), vget_low_s16(diff));
    let left_plane = vtrn1_s16(vget_low_s16(sum), vget_high_s16(sum));
    let left_rest = vtrn2_s16(vget_low_s16(sum), vget_high_s16(sum));
    let high = vreinterpret_u16_s16(vabs_s16(vget_high_s16(diff)));
    let top_rest = vreinterpret_u16_s16(vabs_s16(top_rest));
    let top_rest = vadd_u16(top_rest, vreinterpret_u16_s16(vabs_s16(vget_high_s16(sum))));
    let left_rest = vreinterpret_u16_s16(vabs_s16(left_rest));
    let left_rest = vadd_u16(
        left_rest,
        vreinterpret_u16_s16(vabs_s16(vget_low_s16(diff))),
    );
    let dc_transform = vset_lane_s16::<0>(dc << 4, vdup_n_s16(0));
    // The sixteen transformed magnitudes have the same parity.
    [
        abs_sum(vsub_s16(top_plane, top_transform), vadd_u16(top_rest, high)),
        abs_sum(
            vsub_s16(left_plane, left_transform),
            vadd_u16(left_rest, high),
        ),
        abs_sum(
            vsub_s16(left_plane, dc_transform),
            vadd_u16(left_rest, high),
        ),
    ]
}
