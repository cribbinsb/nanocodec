//! AV2 Main10/Main12 left-edge IDIF. The height-specific column layout
//! and transpose follow AVM v1.0.0 `avm_dsp/x86/intrapred_avx2.c`
//! (BSD-3-Clause-Clear, see `THIRD_PARTY.md`).

#![allow(unsafe_code)]

use core::arch::aarch64::{vdupq_n_u16, vreinterpretq_u16_s16};
use core::mem::MaybeUninit;

use nc_common::{BitDepth, PlaneViewMut};

use super::z2_word_neon::{run_from_source, store_row};
use super::{Block, POSITION_BITS, shift_of};
use crate::deblock::samples::transpose;
use crate::simd::{I16Lanes, neon::I16x8};

const EDGE: usize = 1 + 128 + 15;

pub(super) fn predict(
    dst: &mut Block<'_, u16>,
    left: &[u16],
    derivative: i32,
    (width, height): (usize, usize),
    depth: BitDepth,
) {
    let mut view = PlaneViewMut::new(&mut dst.buf[dst.offset..], dst.stride, width, height)
        .expect("AV2 block destination covers the transform");
    // SAFETY: the dispatcher validates NEON, depth and dimensions. The
    // prepared left edge holds the corner and all valid projected positions.
    unsafe {
        if height == 4 {
            tiles::<4>(left, derivative as usize, depth, &mut view);
        } else {
            tiles::<8>(left, derivative as usize, depth, &mut view);
        }
    }
}

#[target_feature(enable = "neon")]
unsafe fn tiles<const H: usize>(
    left: &[u16],
    derivative: usize,
    depth: BitDepth,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    let mut line = [MaybeUninit::<u16>::uninit(); EDGE];
    let size = left.len();
    let last = size - 1;
    for (to, &value) in line[..size].iter_mut().zip(left.iter().rev()) {
        to.write(value);
    }
    line[size..size + 15].fill(MaybeUninit::new(left[0]));
    let source = line.as_ptr().cast::<u16>();
    let stride = dst.stride();
    let width = dst.width();
    let height = if H == 4 { 4 } else { dst.height() };
    let target = dst.data_mut().as_mut_ptr();
    let peak = vdupq_n_u16(depth.max() as u16);
    let zero = I16x8::splat(0);

    for y in (0..height).step_by(H) {
        let mut position = derivative;
        for x in (0..width).step_by(4) {
            let mut column = || {
                let start = ((position >> POSITION_BITS) + y).min(last);
                let phase = shift_of(position as i32);
                position += derivative;
                // SAFETY: the clamped reference and padded tail cover both
                // loads at this filtered phase.
                unsafe { run_from_source::<H>(source.add(start), phase, peak) }
            };
            let rows = transpose([
                column(),
                column(),
                column(),
                column(),
                zero,
                zero,
                zero,
                zero,
            ]);
            // SAFETY: the checked destination covers every addressed tile.
            unsafe {
                let first = target.add(y * stride + x);
                for (row, values) in rows.into_iter().take(H).enumerate() {
                    store_row::<4>(first.add(row * stride), vreinterpretq_u16_s16(values.0));
                }
            }
        }
    }
}
