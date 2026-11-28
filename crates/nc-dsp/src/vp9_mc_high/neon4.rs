//! Four-wide high-depth VP9 interpolation. The four-row schedules and
//! lane MACs follow libvpx's `highbd_vpx_convolve8_neon.c` (BSD-3-Clause).

#![allow(clippy::inline_always)]

use core::arch::aarch64::{
    int16x4_t, int16x8_t, uint16x4_t, vdup_n_s16, vdup_n_u16, vld1_s16, vld1_u16, vld1q_s16,
    vmin_u16, vmlal_laneq_s16, vmull_laneq_s16, vqrshrun_n_s32, vreinterpret_s16_u16, vrhadd_u16,
    vst1_u16,
};

use nc_common::BitDepth;

use super::{FILTER_BITS, VP9_TAPS, VP9_TAPS_BEFORE, tap_pair_count};

#[inline(always)]
unsafe fn filter<const N: usize>(s: [int16x4_t; 8], c: int16x8_t, max: uint16x4_t) -> uint16x4_t {
    // SAFETY: the caller enables NEON. The signed products fit in i32.
    unsafe {
        let sum = if N == 4 {
            let sum = vmull_laneq_s16::<2>(s[0], c);
            let sum = vmlal_laneq_s16::<3>(sum, s[1], c);
            let sum = vmlal_laneq_s16::<4>(sum, s[2], c);
            vmlal_laneq_s16::<5>(sum, s[3], c)
        } else {
            let sum = vmull_laneq_s16::<0>(s[0], c);
            let sum = vmlal_laneq_s16::<1>(sum, s[1], c);
            let sum = vmlal_laneq_s16::<2>(sum, s[2], c);
            let sum = vmlal_laneq_s16::<3>(sum, s[3], c);
            let sum = vmlal_laneq_s16::<4>(sum, s[4], c);
            let sum = vmlal_laneq_s16::<5>(sum, s[5], c);
            let sum = vmlal_laneq_s16::<6>(sum, s[6], c);
            vmlal_laneq_s16::<7>(sum, s[7], c)
        };
        vmin_u16(vqrshrun_n_s32::<{ FILTER_BITS as i32 }>(sum), max)
    }
}

#[inline(always)]
unsafe fn store<const AVG: bool>(dst: *mut u16, value: uint16x4_t) {
    // SAFETY: the caller enables NEON and checked four destination words.
    unsafe {
        let value = if AVG {
            vrhadd_u16(value, vld1_u16(dst))
        } else {
            value
        };
        vst1_u16(dst, value);
    }
}

#[target_feature(enable = "neon")]
#[inline]
unsafe fn rows<const N: usize, const AVG: bool>(
    (src, ss): (*const u16, usize),
    (dst, ds): (*mut u16, usize),
    h: usize,
    taps: int16x8_t,
    max: uint16x4_t,
    horizontal: bool,
) {
    let first = (VP9_TAPS - N) / 2;
    // SAFETY: h is a multiple of four and the caller checked both
    // footprints. N is four or eight and starts at tap two or zero.
    unsafe {
        let zero = vdup_n_s16(0);
        if horizontal {
            let src = src.add(VP9_TAPS_BEFORE * ss + first);
            for y in (0..h).step_by(4) {
                for row in [0, 1, 2, 3] {
                    let input = src.add((y + row) * ss);
                    let s = core::array::from_fn(|tap| {
                        if tap < N {
                            vld1_s16(input.add(tap).cast())
                        } else {
                            zero
                        }
                    });
                    let pred = filter::<N>(s, taps, max);
                    store::<AVG>(dst.add((y + row) * ds), pred);
                }
            }
        } else {
            let src = src.add(first * ss + VP9_TAPS_BEFORE);
            roll::<N, AVG>((dst, ds), h, taps, max, |row| {
                vld1_s16(src.add(row * ss).cast())
            });
        }
    }
}

/// Roll four output rows over the four- or eight-tap window.
/// The input function supplies samples or clipped horizontal predictions.
#[inline(always)]
unsafe fn roll<const N: usize, const AVG: bool>(
    (dst, ds): (*mut u16, usize),
    h: usize,
    taps: int16x8_t,
    max: uint16x4_t,
    mut input_row: impl FnMut(usize) -> int16x4_t,
) {
    // SAFETY: the caller enables NEON and covers h+N-1 input rows
    // and h output rows. Each row contains at least four samples.
    unsafe {
        let zero = vdup_n_s16(0);
        let mut kept: [int16x4_t; 7] =
            core::array::from_fn(|row| if row < N - 1 { input_row(row) } else { zero });
        for y in (0..h).step_by(4) {
            let [row0, row1, row2, row3] = core::array::from_fn(|row| input_row(y + N - 1 + row));
            let [s0, s1, s2, s3, s4, s5, s6] = kept;
            let input = if N == 4 {
                [s0, s1, s2, row0, row1, row2, row3, zero, zero, zero, zero]
            } else {
                [s0, s1, s2, s3, s4, s5, s6, row0, row1, row2, row3]
            };
            for row in [0, 1, 2, 3] {
                let s = core::array::from_fn(|tap| input[row + tap]);
                let pred = filter::<N>(s, taps, max);
                store::<AVG>(dst.add((y + row) * ds), pred);
            }
            kept = if N == 4 {
                [row1, row2, row3, zero, zero, zero, zero]
            } else {
                [s4, s5, s6, row0, row1, row2, row3]
            };
        }
    }
}

/// Eight-tap two-axis schedule from libvpx. Each clipped horizontal
/// row is kept in the vertical window until its last contribution.
///
/// # Safety
/// The caller enables NEON and validates a positive, four-row-aligned
/// height, an eight-tap source window, the destination, and depth <= 12.
#[target_feature(enable = "neon")]
#[inline(never)]
pub(super) unsafe fn both<const AVG: bool>(
    (src, ss): (*const u16, usize),
    dst: (*mut u16, usize),
    h: usize,
    (fx, fy): (&[i16; VP9_TAPS], &[i16; VP9_TAPS]),
    depth: BitDepth,
) {
    // SAFETY: every horizontal filter covers offsets 0..10 in a
    // checked source row. The roll uses h+7 such rows.
    unsafe {
        let x = vld1q_s16(fx.as_ptr());
        let y = vld1q_s16(fy.as_ptr());
        let max = vdup_n_u16(depth.max() as u16);
        roll::<VP9_TAPS, AVG>(dst, h, y, max, |row| {
            let input = src.add(row * ss);
            let s = core::array::from_fn(|tap| vld1_s16(input.add(tap).cast()));
            vreinterpret_s16_u16(filter::<VP9_TAPS>(s, x, max))
        });
    }
}

/// Predict a four-wide block with exactly one filtered axis.
///
/// # Safety
/// The caller enables NEON and validates a positive, four-row-aligned
/// height, an eight-tap source window, the destination, and depth <= 12.
#[target_feature(enable = "neon")]
#[inline(never)]
pub(super) unsafe fn mono(
    src: (*const u16, usize),
    dst: (*mut u16, usize),
    h: usize,
    taps: &[i16; VP9_TAPS],
    horizontal: bool,
    average: bool,
    depth: BitDepth,
) {
    let short = tap_pair_count(taps) <= 2;
    // SAFETY: the caller checked the shape, sample range and footprint.
    unsafe {
        let coefficients = vld1q_s16(taps.as_ptr());
        let max = vdup_n_u16(depth.max() as u16);
        match (short, average) {
            (true, false) => rows::<4, false>(src, dst, h, coefficients, max, horizontal),
            (true, true) => rows::<4, true>(src, dst, h, coefficients, max, horizontal),
            (false, false) => rows::<8, false>(src, dst, h, coefficients, max, horizontal),
            (false, true) => rows::<8, true>(src, dst, h, coefficients, max, horizontal),
        }
    }
}
