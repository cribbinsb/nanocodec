//! Horizontal-only high-depth put and prep with SVE2 halfword dots.
//! Coefficients and shuffle indices are shared by all rows of the block.

use core::arch::aarch64::{
    vdupq_n_s16, vdupq_n_s64, vminq_u16, vqrshrun_high_n_s32, vqrshrun_n_s32,
    vreinterpretq_u16_s16, vrshrn_high_n_s32, vrshrn_n_s32, vst1q_u16, vsubq_s16,
};

use crate::mc::av1::filter::AV1_FILTER_BEFORE;
use crate::simd::sve2::Horizontal8Tap;

/// # Safety
/// SVE2 must be enabled. The caller validates the padded source and output
/// for a width that is a positive multiple of eight. `WIDTH8` requires
/// the caller to pass width eight.
#[inline(never)]
pub(super) unsafe fn filter<const WIDTH8: bool, const PUT: bool, const SHIFT: i32>(
    (src, ss): (&[u16], usize),
    (dst, ds): (*mut u16, usize),
    (width, height): (usize, usize),
    taps: &[i16; 8],
    limit_or_bias: i16,
    extra_rounding: i64,
) {
    // SAFETY: each iteration reads the 15-word window at its eight-wide
    // group and writes exactly eight words to the validated output row.
    unsafe {
        let filter = Horizontal8Tap::new::<true>(taps);
        let limit_or_bias_vec = vdupq_n_s16(limit_or_bias);
        let seed = vdupq_n_s64(if PUT {
            extra_rounding
        } else if WIDTH8 {
            // Moving the integer bias into the rounding shift saves a
            // vector subtraction. The wider loop runs better with a zero seed.
            -(i64::from(limit_or_bias) << SHIFT)
        } else {
            0
        });
        let width = if WIDTH8 { 8 } else { width };
        for y in 0..height {
            let src = src.as_ptr().add((y + AV1_FILTER_BEFORE) * ss).cast::<i16>();
            let dst = dst.add(y * ds);
            for x in (0..width).step_by(8) {
                let (lo, hi) = filter.dot(src.add(x), seed);
                let output = if PUT {
                    let rounded = vqrshrun_high_n_s32::<SHIFT>(vqrshrun_n_s32::<SHIFT>(lo), hi);
                    vminq_u16(rounded, vreinterpretq_u16_s16(limit_or_bias_vec))
                } else {
                    let rounded = vrshrn_high_n_s32::<SHIFT>(vrshrn_n_s32::<SHIFT>(lo), hi);
                    vreinterpretq_u16_s16(if WIDTH8 {
                        rounded
                    } else {
                        vsubq_s16(rounded, limit_or_bias_vec)
                    })
                };
                vst1q_u16(dst.add(x), output);
            }
        }
    }
}
