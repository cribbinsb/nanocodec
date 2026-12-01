//! AV1 byte filter intra using two dot groups and the direct row-pair
//! schedule of libaom v3.15.3 (BSD-2-Clause,
//! `av1/common/arm/reconintra_neon_i8mm.c`).

use core::arch::aarch64::{
    int8x16_t, uint8x8_t, uint8x16_t, uint8x16x2_t, vcombine_s16, vcombine_u8, vdupq_n_s32,
    vdupq_n_u8, vdupq_n_u32, veorq_u8, vget_lane_u32, vld1q_s8, vmovn_s32, vqrshrun_n_s16,
    vqtbl2q_u8, vreinterpret_u32_u8, vreinterpretq_u8_u32,
};
use nc_common::PlaneViewMut;

use crate::intra_prediction::filter::FILTER_TAPS;

const PATCH_WIDTH: usize = 4;
const PATCH_HEIGHT: usize = 2;

const fn packed_weights() -> [[[i8; 16]; 4]; 5] {
    let mut weights = [[[0; 16]; 4]; 5];
    let mut mode = 0;
    while mode < weights.len() {
        let mut output = 0;
        while output < 8 {
            let mut tap = 0;
            while tap < 7 {
                let vector = 2 * (output / 4) + tap / 4;
                let lane = 4 * (output % 4) + tap % 4;
                weights[mode][vector][lane] = FILTER_TAPS[mode][output][tap] as i8;
                tap += 1;
            }
            output += 1;
        }
        mode += 1;
    }
    weights
}

static WEIGHTS: [[[i8; 16]; 4]; 5] = packed_weights();

#[inline]
#[target_feature(enable = "neon")]
unsafe fn patch<const I8MM: bool>(
    mut low: uint8x16_t,
    mut high: uint8x16_t,
    taps: [int8x16_t; 4],
) -> uint8x8_t {
    // Every filter row sums to 16. Signed dot inputs are biased by 128.
    let bias = vdupq_n_s32(if I8MM { 0 } else { 128 * 16 });
    let (mut first, mut second) = (bias, bias);
    macro_rules! dot_pair {
        ($extension:literal, $dot:literal) => {
            core::arch::asm!(
                concat!(".arch_extension ", $extension),
                concat!($dot, " {first:v}.4s, {low:v}.16b, {f0:v}.16b"),
                concat!($dot, " {second:v}.4s, {low:v}.16b, {f2:v}.16b"),
                concat!($dot, " {first:v}.4s, {high:v}.16b, {f1:v}.16b"),
                concat!($dot, " {second:v}.4s, {high:v}.16b, {f3:v}.16b"),
                first = inout(vreg) first, second = inout(vreg) second,
                low = in(vreg) low, high = in(vreg) high,
                f0 = in(vreg) taps[0], f1 = in(vreg) taps[1],
                f2 = in(vreg) taps[2], f3 = in(vreg) taps[3],
                options(pure, nomem, nostack, preserves_flags),
            );
        };
    }
    // SAFETY: the selector verifies the instruction used by this instance.
    unsafe {
        if I8MM {
            dot_pair!("i8mm", "usdot");
        } else {
            let sign = vdupq_n_u8(128);
            low = veorq_u8(low, sign);
            high = veorq_u8(high, sign);
            dot_pair!("dotprod", "sdot");
        }
    }
    vqrshrun_n_s16::<4>(vcombine_s16(vmovn_s32(first), vmovn_s32(second)))
}

#[inline]
#[target_feature(enable = "neon")]
unsafe fn store_rows(block: uint8x8_t, dst: *mut u8, stride: usize) {
    let words = vreinterpret_u32_u8(block);
    // SAFETY: both rows cover four writable bytes at dst.
    unsafe {
        dst.cast::<u32>().write_unaligned(vget_lane_u32::<0>(words));
        dst.add(stride)
            .cast::<u32>()
            .write_unaligned(vget_lane_u32::<1>(words));
    }
}

/// Predict directly into a verified destination.
pub(crate) fn try_predict(
    edges: (&[u8], &[u8], u8),
    shape: (usize, usize),
    mode: usize,
    dst: &mut PlaneViewMut<'_>,
) -> bool {
    // SAFETY: each arm checks the instructions its instance uses.
    unsafe {
        if std::arch::is_aarch64_feature_detected!("i8mm") {
            predict::<true>(edges, shape, mode, dst)
        } else if std::arch::is_aarch64_feature_detected!("dotprod") {
            predict::<false>(edges, shape, mode, dst)
        } else {
            false
        }
    }
}

/// Predict directly after the caller selects the available dot instruction.
///
/// # Safety
///
/// I8MM or dotprod must be available as selected by `I8MM`.
#[target_feature(enable = "neon")]
unsafe fn predict<const I8MM: bool>(
    (above, left, corner): (&[u8], &[u8], u8),
    (width, height): (usize, usize),
    mode: usize,
    dst: &mut PlaneViewMut<'_>,
) -> bool {
    if !matches!(width, 4 | 8 | 16 | 32)
        || height == 0
        || height > 32
        || !height.is_multiple_of(PATCH_HEIGHT)
        || dst.width() != width
        || dst.height() != height
        || above.len() < width
        || left.len() < height
    {
        return false;
    }
    let weights = &WEIGHTS[mode];
    let stride = dst.stride();
    let dst = dst.data_mut().as_mut_ptr();
    let pick_high = vreinterpretq_u8_u32(vdupq_n_u32(0xff17_1300));
    // SAFETY: each patch writes four bytes in two checked rows. The first
    // row pair reads the above edge and later pairs read the preceding
    // completed output row. Noninitial patches read exactly five bytes
    // starting one column to the left.
    unsafe {
        let taps = [
            vld1q_s8(weights[0].as_ptr()),
            vld1q_s8(weights[1].as_ptr()),
            vld1q_s8(weights[2].as_ptr()),
            vld1q_s8(weights[3].as_ptr()),
        ];
        let mut upper = above.as_ptr();
        let mut top_left = corner;
        for y in (0..height).step_by(PATCH_HEIGHT) {
            let row = dst.add(y * stride);
            let upper_word = u32::from_le(upper.cast::<u32>().read_unaligned());
            let left_pair = u32::from(u16::from_le(
                left.as_ptr().add(y).cast::<u16>().read_unaligned(),
            ));
            let low = vreinterpretq_u8_u32(vdupq_n_u32((upper_word << 8) | u32::from(top_left)));
            let high = vreinterpretq_u8_u32(vdupq_n_u32((upper_word >> 24) | (left_pair << 8)));
            let mut result = patch::<I8MM>(low, high, taps);
            store_rows(result, row, stride);
            for x in (PATCH_WIDTH..width).step_by(PATCH_WIDTH) {
                let prev = upper.add(x - 1);
                let edge = u32::from_le(prev.cast::<u32>().read_unaligned());
                let low = vreinterpretq_u8_u32(vdupq_n_u32(edge));
                let side = uint8x16x2_t(vdupq_n_u8(*prev.add(4)), vcombine_u8(result, result));
                result = patch::<I8MM>(low, vqtbl2q_u8(side, pick_high), taps);
                store_rows(result, row.add(x), stride);
            }
            upper = row.add(stride).cast_const();
            top_left = (left_pair >> 8) as u8;
        }
    }
    true
}
