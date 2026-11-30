//! AV2 Main10 and Main12 mixed-edge prediction on NEON. The two
//! projected tiles, transpose and selection follow AVM v1.0.0
//! `avm_dsp/x86/intrapred_avx2.c` (BSD-3-Clause-Clear, see `THIRD_PARTY.md`).

#![allow(unsafe_code, clippy::inline_always)]

use core::arch::aarch64::{
    int16x8_t, uint16x8_t, vaddq_s16, vbslq_u16, vcltq_s16, vcombine_u16, vdup_n_u16, vdupq_n_s16,
    vdupq_n_u16, vget_low_u16, vld1q_s16, vminq_u16, vqrshrun_high_n_s32, vqrshrun_n_s32,
    vreinterpretq_s16_u16, vreinterpretq_u16_s16, vst1_u16, vst1q_u16,
};

use nc_common::{BitDepth, PlaneViewMut};

use super::mixed_word_edges::{EDGE, LEAD, TILE, padded};
use super::{Block, POSITION_BITS, shift_of};
use crate::deblock::samples::transpose;
use crate::intra_prediction::av2::{FOUR_TAP, FOUR_TAP_BITS};
use crate::simd::I16Lanes;
use crate::simd::neon::{I16x8, I16x8Kernel};

const fn word_taps() -> [[i16; 4]; FOUR_TAP.len()] {
    let mut result = [[0; 4]; FOUR_TAP.len()];
    let mut phase = 0;
    while phase < result.len() {
        let [a, b, c, d] = FOUR_TAP[phase];
        result[phase] = [a as i16, b as i16, c as i16, d as i16];
        phase += 1;
    }
    result
}

static TAPS: [[i16; 4]; FOUR_TAP.len()] = word_taps();

pub(super) fn predict(
    dst: &mut Block<'_, u16>,
    above: &[u16],
    left: &[u16],
    (corner, dx, dy): (u16, i32, i32),
    (width, height): (usize, usize),
    depth: BitDepth,
) {
    let top = padded::<false>(above, corner);
    let left = padded::<true>(left, corner);
    let mut view = PlaneViewMut::new(&mut dst.buf[dst.offset..], dst.stride, width, height)
        .expect("AV2 block destination covers the transform");
    // SAFETY: the dispatcher validates NEON, Main10 or Main12, and power-of-two
    // dimensions from 4 through 64. The prepared sides include the repeated taps.
    unsafe {
        match (width == 4, height == 4) {
            (true, true) => tiles::<4, 4>(&top, &left, (dx, dy), depth, &mut view),
            (true, false) => tiles::<4, 8>(&top, &left, (dx, dy), depth, &mut view),
            (false, true) => tiles::<8, 4>(&top, &left, (dx, dy), depth, &mut view),
            (false, false) => tiles::<8, 8>(&top, &left, (dx, dy), depth, &mut view),
        }
    }
}

#[inline(always)]
unsafe fn run<const N: usize>(line: &[u16; EDGE], position: i32, peak: uint16x8_t) -> I16x8 {
    let base = (position >> POSITION_BITS).max(-(TILE as i32));
    // SAFETY: the least index is zero after clamping. The largest forward load
    // fits the shared tail. Lanes before the corner will be replaced at selection.
    unsafe {
        let source = line.as_ptr().offset(LEAD + base as isize - 1);
        run_from_source::<N>(source, shift_of(position), peak)
    }
}

/// Interpolate four or eight consecutive output samples at one phase.
///
/// # Safety
/// NEON is available. The source covers eleven words, and phase indexes TAPS.
#[inline(always)]
pub(super) unsafe fn run_from_source<const N: usize>(
    source: *const u16,
    phase: usize,
    peak: uint16x8_t,
) -> I16x8 {
    let taps = &TAPS[phase];
    // SAFETY: the caller validates both overlapping source loads.
    unsafe {
        let first = I16x8::load_u16_at(source);
        let last = I16x8::load_u16_at(source.add(3));
        let [lo, hi] = I16x8::horiz_taps_acc(first, last, false, taps);
        let lo = vqrshrun_n_s32::<{ FOUR_TAP_BITS as i32 }>(lo);
        let words = if N == 4 {
            vcombine_u16(lo, vdup_n_u16(0))
        } else {
            vqrshrun_high_n_s32::<{ FOUR_TAP_BITS as i32 }>(lo, hi)
        };
        I16x8Kernel(vreinterpretq_s16_u16(vminq_u16(words, peak)))
    }
}

#[inline(always)]
pub(super) unsafe fn store_row<const W: usize>(dst: *mut u16, words: uint16x8_t) {
    // SAFETY: the caller provides W writable words.
    unsafe {
        if W == 4 {
            vst1_u16(dst, vget_low_u16(words));
        } else {
            vst1q_u16(dst, words);
        }
    }
}

#[inline(always)]
unsafe fn write_row<const W: usize>(
    top: &[u16; EDGE],
    position: i32,
    left: I16x8,
    columns: int16x8_t,
    peak: uint16x8_t,
    dest: *mut u16,
) {
    // SAFETY: the source is padded and the checked row covers W samples.
    unsafe {
        let upper = run::<W>(top, position, peak);
        let bases = vaddq_s16(vdupq_n_s16((position >> POSITION_BITS) as i16), columns);
        let words = vbslq_u16(
            vcltq_s16(bases, vdupq_n_s16(-1)),
            vreinterpretq_u16_s16(left.0),
            vreinterpretq_u16_s16(upper.0),
        );
        store_row::<W>(dest, words);
    }
}

#[target_feature(enable = "neon")]
#[inline(never)]
unsafe fn tiles<const W: usize, const H: usize>(
    top: &[u16; EDGE],
    left: &[u16; EDGE],
    (dx, dy): (i32, i32),
    depth: BitDepth,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    const COLUMNS: [i16; TILE] = [0, 1, 2, 3, 4, 5, 6, 7];
    const POSITION_ONE: i32 = 1 << POSITION_BITS;
    // A four-lane dimension always describes the entire side. Keep that
    // bound constant so the narrow leaves do not emit an outer tile loop.
    let width = if W == 4 { W } else { dst.width() };
    let height = if H == 4 { H } else { dst.height() };
    let stride = dst.stride();
    let out = dst.data_mut().as_mut_ptr();
    // SAFETY: W and H divide the validated block, the output view covers its rows,
    // and both edges cover the fixed forward loads.
    unsafe {
        let peak = vdupq_n_u16(depth.max() as u16);
        let columns = vld1q_s16(COLUMNS.as_ptr());
        let zero = I16x8::splat(0);
        for y in (0..height).step_by(H) {
            for x in (0..width).step_by(W) {
                let x_pos = ((x as i32) << POSITION_BITS) - (y as i32 + 1) * dx;
                let dest = out.add(y * stride + x);
                // The slope decreases the upper-edge position down the tile.
                // If its bottom-left sample uses the top, the entire tile does.
                if x_pos - (H as i32 - 1) * dx >= -POSITION_ONE {
                    for row in 0..H {
                        let upper = run::<W>(top, x_pos - row as i32 * dx, peak);
                        store_row::<W>(dest.add(row * stride), vreinterpretq_u16_s16(upper.0));
                    }
                    continue;
                }
                let y_pos = ((y as i32) << POSITION_BITS) - (x as i32 + 1) * dy;
                let [c4, c5, c6, c7] = if W == TILE {
                    [
                        run::<H>(left, y_pos - 4 * dy, peak),
                        run::<H>(left, y_pos - 5 * dy, peak),
                        run::<H>(left, y_pos - 6 * dy, peak),
                        run::<H>(left, y_pos - 7 * dy, peak),
                    ]
                } else {
                    [zero; 4]
                };
                // Fixed register inputs let LLVM fuse the transpose and
                // row stores without materializing either tile on the stack.
                let [r0, r1, r2, r3, r4, r5, r6, r7] = transpose([
                    run::<H>(left, y_pos, peak),
                    run::<H>(left, y_pos - dy, peak),
                    run::<H>(left, y_pos - 2 * dy, peak),
                    run::<H>(left, y_pos - 3 * dy, peak),
                    c4,
                    c5,
                    c6,
                    c7,
                ]);
                // If the top-right sample uses the left, every row uses it.
                if x_pos < -(W as i32) * POSITION_ONE {
                    let rows = [r0, r1, r2, r3, r4, r5, r6, r7];
                    for (row, values) in rows.into_iter().take(H).enumerate() {
                        store_row::<W>(dest.add(row * stride), vreinterpretq_u16_s16(values.0));
                    }
                    continue;
                }
                write_row::<W>(top, x_pos, r0, columns, peak, dest);
                write_row::<W>(top, x_pos - dx, r1, columns, peak, dest.add(stride));
                write_row::<W>(top, x_pos - 2 * dx, r2, columns, peak, dest.add(2 * stride));
                write_row::<W>(top, x_pos - 3 * dx, r3, columns, peak, dest.add(3 * stride));
                if H == TILE {
                    write_row::<W>(top, x_pos - 4 * dx, r4, columns, peak, dest.add(4 * stride));
                    write_row::<W>(top, x_pos - 5 * dx, r5, columns, peak, dest.add(5 * stride));
                    write_row::<W>(top, x_pos - 6 * dx, r6, columns, peak, dest.add(6 * stride));
                    write_row::<W>(top, x_pos - 7 * dx, r7, columns, peak, dest.add(7 * stride));
                }
            }
        }
    }
}
