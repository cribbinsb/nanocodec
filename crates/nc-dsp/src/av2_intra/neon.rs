//! NEON AV2 intra kernels. Smooth is the generic code on 8 lanes (4 for
//! 4×4 blocks). The interpolation runs are byte kernels, 16 outputs per
//! step: every 2-tap product sum fits u16 (`255 · 32`), and the 4-tap
//! filter's taps have fixed signs (`−, +, +, −`, `FOUR_TAP`), so its
//! positive and negative halves are separate u16 sums (`255 · 152` at
//! most); their saturating difference clips at zero and the saturating
//! rounding narrow clips at 255, which is `Clip1(Round2(sum, 7))` exactly.
//! The generic 32-bit-accumulator runs measured 0.3–0.9× of the
//! auto-vectorised scalar runs on the Jetson.

#![allow(clippy::inline_always)]

use core::arch::aarch64::{
    int8x8_t, int32x4_t, uint8x8_t, uint8x16_t, uint16x8_t, vcombine_u8, vcreate_s8, vcreate_u8,
    vdupq_n_s32, vdupq_n_u8, vext_u8, vget_lane_u32, vget_low_u8, vld1_u8, vld1q_u8, vmlal_high_u8,
    vmlal_u8, vmull_high_u8, vmull_u8, vqmovn_high_s32, vqmovn_s32, vqrshrn_high_n_u16,
    vqrshrn_n_u16, vqrshrun_n_s16, vqsubq_u16, vqtbl1q_u8, vreinterpret_u32_u8, vst1_u8, vst1q_u8,
};

use crate::av2_intra::Av2IntraFns;
use crate::intra_prediction::av2::{self as reference, FOUR_TAP};
use crate::mc::neon_dotprod::unsigned_dot_lane;
use crate::simd::neon::{I16x4, I16x8};

/// Outputs per step.
const STEP: usize = 16;

/// This ISA's AV2 intra table.
pub(crate) fn av2_intra_fns() -> Av2IntraFns {
    Av2IntraFns {
        run4: if std::arch::is_aarch64_feature_detected!("i8mm") {
            run4_i8mm
        } else {
            run4
        },
        run2: crate::intra_runs::run2,
        smooth,
    }
}

/// Four consecutive tap windows per gather, at three offsets in the
/// first load and one in the load that starts three samples later.
const DOT_GATHERS: [[u8; 16]; 4] = {
    let mut result = [[0; 16]; 4];
    let starts = [0, 4, 8, 9];
    let mut group = 0;
    while group < starts.len() {
        let mut lane = 0;
        while lane < 16 {
            result[group][lane] = (starts[group] + lane / 4 + lane % 4) as u8;
            lane += 1;
        }
        group += 1;
    }
    result
};

/// The checked I8MM caller supplies the pixels and coefficients.
#[inline(always)]
unsafe fn dot4(pixels: uint8x16_t, gather: uint8x16_t, taps: int8x8_t) -> int32x4_t {
    // SAFETY: the selector verified I8MM and both operands are registers.
    unsafe { unsigned_dot_lane::<0>(vdupq_n_s32(0), vqtbl1q_u8(pixels, gather), taps) }
}

#[inline]
#[target_feature(enable = "neon")]
fn pack8(low: int32x4_t, high: int32x4_t) -> uint8x8_t {
    // Signed-word saturation affects only values that clip to byte 255
    // or zero after the seven-bit rounding.
    vqrshrun_n_s16::<7>(vqmovn_high_s32(vqmovn_s32(low), high))
}

#[target_feature(enable = "neon,i8mm")]
unsafe fn run4_i8mm(window: &[u8], shift: usize, out: &mut [u8]) {
    if out.is_empty() {
        return;
    }
    let window = &window[..out.len() + 3];
    if shift == 0 {
        out.copy_from_slice(&window[1..=out.len()]);
        return;
    }
    // Every nonzero phase has signed-byte taps. The coefficient 128 of
    // phase zero was handled by the copy.
    let taps = FOUR_TAP[shift].map(|tap| tap as u8);
    let taps = vcreate_s8(u64::from(u32::from_le_bytes(taps)));
    let (blocks, mut tail) = out.as_chunks_mut::<STEP>();
    let mut done = blocks.len() * STEP;
    // SAFETY: the stride-one windows above cover all complete vectors and
    // up to three samples after each group of output pixels.
    unsafe {
        let gather = [
            vld1q_u8(DOT_GATHERS[0].as_ptr()),
            vld1q_u8(DOT_GATHERS[1].as_ptr()),
            vld1q_u8(DOT_GATHERS[2].as_ptr()),
            vld1q_u8(DOT_GATHERS[3].as_ptr()),
        ];
        for (i, dst) in blocks.iter_mut().enumerate() {
            let src = window.as_ptr().add(i * STEP);
            let first = vld1q_u8(src);
            let last = vld1q_u8(src.add(3));
            let low = pack8(dot4(first, gather[0], taps), dot4(first, gather[1], taps));
            let high = pack8(dot4(first, gather[2], taps), dot4(last, gather[3], taps));
            vst1q_u8(dst.as_mut_ptr(), vcombine_u8(low, high));
        }
        if tail.len() >= 8 {
            let src = window.as_ptr().add(done);
            let high = vld1_u8(src.add(3));
            let pixels = vcombine_u8(vld1_u8(src), vext_u8::<5>(high, high));
            let value = pack8(dot4(pixels, gather[0], taps), dot4(pixels, gather[1], taps));
            vst1_u8(tail.as_mut_ptr(), value);
            tail = &mut tail[8..];
            done += 8;
        }
        if tail.len() >= 4 {
            let src = window.as_ptr().add(done);
            let low = u64::from(src.cast::<u32>().read_unaligned().to_le());
            let high = u64::from(src.add(3).cast::<u32>().read_unaligned().to_le());
            let pixels = vcombine_u8(vcreate_u8(low | (high << 24)), vcreate_u8(0));
            let sum = dot4(pixels, gather[0], taps);
            let bytes = vreinterpret_u32_u8(pack8(sum, sum));
            tail.as_mut_ptr()
                .cast::<u32>()
                .write_unaligned(vget_lane_u32::<0>(bytes).to_le());
            tail = &mut tail[4..];
            done += 4;
        }
    }
    reference::run4(&window[done..], shift, tail);
}

/// Keep the positive and negative sums separate until saturating subtraction.
#[inline]
#[target_feature(enable = "neon")]
fn difference8(
    [s0, s1, s2, s3]: [uint8x8_t; 4],
    [outer0, inner1, inner2, outer3]: [uint8x8_t; 4],
) -> uint16x8_t {
    let positive = vmlal_u8(vmull_u8(s1, inner1), s2, inner2);
    let negative = vmlal_u8(vmull_u8(s0, outer0), s3, outer3);
    vqsubq_u16(positive, negative)
}

#[inline]
#[target_feature(enable = "neon")]
unsafe fn load4(src: *const u8) -> uint8x8_t {
    // SAFETY: the caller provides exactly four readable bytes.
    vcreate_u8(u64::from(
        unsafe { src.cast::<u32>().read_unaligned() }.to_le(),
    ))
}

#[target_feature(enable = "neon")]
unsafe fn run4(window: &[u8], shift: usize, out: &mut [u8]) {
    let window = &window[..out.len() + 3];
    if shift == 0 {
        out.copy_from_slice(&window[1..=out.len()]);
        return;
    }
    let taps = FOUR_TAP[shift];
    debug_assert!(taps[0] <= 0 && taps[1] >= 0 && taps[2] >= 0 && taps[3] <= 0);
    let magnitude = |tap: i32| vdupq_n_u8(tap.unsigned_abs() as u8);
    let (outer0, inner1, inner2, outer3) = (
        magnitude(taps[0]),
        magnitude(taps[1]),
        magnitude(taps[2]),
        magnitude(taps[3]),
    );
    let low_taps = [
        vget_low_u8(outer0),
        vget_low_u8(inner1),
        vget_low_u8(inner2),
        vget_low_u8(outer3),
    ];
    let scalar_len = out.len() % 4;
    let (blocks, mut tail) = out.as_chunks_mut::<STEP>();
    let mut done = blocks.len() * STEP;
    // SAFETY: the window check covers one extra byte per tap offset, so
    // each vector or short load ends inside it. Output chunks cover each store.
    unsafe {
        for (index, dst) in blocks.iter_mut().enumerate() {
            let src = window.as_ptr().add(index * STEP);
            let [a, b, c, d] = [
                vld1q_u8(src),
                vld1q_u8(src.add(1)),
                vld1q_u8(src.add(2)),
                vld1q_u8(src.add(3)),
            ];
            let low = difference8(
                [
                    vget_low_u8(a),
                    vget_low_u8(b),
                    vget_low_u8(c),
                    vget_low_u8(d),
                ],
                low_taps,
            );
            let positive = vmlal_high_u8(vmull_high_u8(b, inner1), c, inner2);
            let negative = vmlal_high_u8(vmull_high_u8(a, outer0), d, outer3);
            let packed =
                vqrshrn_high_n_u16::<7>(vqrshrn_n_u16::<7>(low), vqsubq_u16(positive, negative));
            vst1q_u8(dst.as_mut_ptr(), packed);
        }
        if tail.len() >= 8 {
            let src = window.as_ptr().add(done);
            let sum = difference8(
                [
                    vld1_u8(src),
                    vld1_u8(src.add(1)),
                    vld1_u8(src.add(2)),
                    vld1_u8(src.add(3)),
                ],
                low_taps,
            );
            vst1_u8(tail.as_mut_ptr(), vqrshrn_n_u16::<7>(sum));
            tail = &mut tail[8..];
            done += 8;
        }
        if tail.len() >= 4 {
            let src = window.as_ptr().add(done);
            let sum = difference8(
                [
                    load4(src),
                    load4(src.add(1)),
                    load4(src.add(2)),
                    load4(src.add(3)),
                ],
                low_taps,
            );
            let bytes = vreinterpret_u32_u8(vqrshrn_n_u16::<7>(sum));
            tail.as_mut_ptr()
                .cast::<u32>()
                .write_unaligned(vget_lane_u32::<0>(bytes).to_le());
            tail = &mut tail[4..];
            done += 4;
        }
    }
    // Only one to three outputs reach the scalar loop after both short vectors.
    reference::run4(&window[done..], shift, &mut tail[..scalar_len]);
}

super::generic::av2_smooth_kernel!(#[target_feature(enable = "neon")]; I16x4, I16x4, I16x8);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i8mm_run4_matches_scalar_on_exact_windows() {
        if !std::arch::is_aarch64_feature_detected!("i8mm") {
            return;
        }
        let mut state = 991_333_u32;
        for pattern in 0..5 {
            let input: [u8; 67] = core::array::from_fn(|i| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                match pattern {
                    0 => (state >> 16) as u8,
                    1 => 255 * (i % 2) as u8,
                    2 => 255 * u8::from(i % 4 == 1 || i % 4 == 2),
                    3 => 255,
                    _ => 0,
                }
            });
            for shift in 0..FOUR_TAP.len() {
                for width in 0..=64 {
                    let src = &input[..width + 3];
                    let mut actual = [73_u8; 72];
                    let mut expected = actual;
                    reference::run4(src, shift, &mut expected[3..3 + width]);
                    // SAFETY: I8MM is available and src includes all taps.
                    unsafe { run4_i8mm(src, shift, &mut actual[3..3 + width]) };
                    assert_eq!(
                        actual, expected,
                        "pattern {pattern}, shift {shift}, width {width}"
                    );
                }
            }
        }
    }
}
