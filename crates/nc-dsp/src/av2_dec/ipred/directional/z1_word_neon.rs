//! AV2 Main10/Main12 upper-edge IDIF. Width-specific rows follow AVM v1.0.0
//! `avm_dsp/x86/intrapred_avx2.c` (BSD-3-Clause-Clear, see `THIRD_PARTY.md`).

#![allow(unsafe_code)]

use core::arch::aarch64::{
    vdupq_n_u16, vget_low_u16, vld1_u16, vld1q_u16, vmin_u16, vminq_u16, vreinterpretq_u16_s16,
    vst1_u16, vst1q_u16,
};
use core::mem::MaybeUninit;

use nc_common::{BitDepth, PlaneViewMut};

use super::z2_word_neon::{run_from_source, store_row};
use super::{Block, POSITION_BITS, shift_of};

const EDGE: usize = 1 + 128 + 15;

pub(super) fn predict(
    dst: &mut Block<'_, u16>,
    above: &[u16],
    derivative: i32,
    (width, height): (usize, usize),
    depth: BitDepth,
) {
    let mut view = PlaneViewMut::new(&mut dst.buf[dst.offset..], dst.stride, width, height)
        .expect("AV2 block destination covers the transform");
    // SAFETY: the dispatcher validates NEON, depth and the prepared edge.
    unsafe {
        match width {
            4 => rows::<4>(above, derivative as usize, depth, &mut view),
            8 => rows::<8>(above, derivative as usize, depth, &mut view),
            16 => rows::<16>(above, derivative as usize, depth, &mut view),
            32 => rows::<32>(above, derivative as usize, depth, &mut view),
            64 => rows::<64>(above, derivative as usize, depth, &mut view),
            _ => unreachable!("validated AV2 transform width"),
        }
    }
}

#[target_feature(enable = "neon")]
unsafe fn rows<const W: usize>(
    above: &[u16],
    derivative: usize,
    depth: BitDepth,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    let height = dst.height();
    let last = above.len() - 1;
    let stride = dst.stride();
    let mut row = dst.data_mut().as_mut_ptr();
    let peak = vdupq_n_u16(depth.max() as u16);
    if derivative == 1 << POSITION_BITS {
        // SAFETY: phase zero picks the center word, and the last shifted row
        // ends at the final prepared sample.
        unsafe {
            let mut source = above.as_ptr().add(2);
            for _ in 0..height {
                if W == 4 {
                    vst1_u16(row, vmin_u16(vld1_u16(source), vget_low_u16(peak)));
                } else {
                    for x in (0..W).step_by(8) {
                        vst1q_u16(row.add(x), vminq_u16(vld1q_u16(source.add(x)), peak));
                    }
                }
                source = source.add(1);
                row = row.wrapping_add(stride);
            }
        }
        return;
    }

    let furthest = (height * derivative) >> POSITION_BITS;
    let last_start = if W == 4 { furthest } else { furthest + W - 8 };
    let mut padded = [MaybeUninit::<u16>::uninit(); EDGE];
    // SAFETY: each source kernel covers eleven words. An uncovered view
    // copies the prepared line and initializes the repeated tail. Every
    // output row belongs to the validated destination.
    unsafe {
        let source = if last_start + 10 <= last {
            above.as_ptr()
        } else {
            let data = padded.as_mut_ptr().cast::<u16>();
            core::ptr::copy_nonoverlapping(above.as_ptr(), data, above.len());
            padded[above.len()..above.len() + 15].fill(MaybeUninit::new(above[last]));
            data
        };
        let mut position = derivative;
        for _ in 0..height {
            let start = position >> POSITION_BITS;
            let phase = shift_of(position as i32);
            if W == 4 {
                let words = run_from_source::<4>(source.add(start.min(last)), phase, peak);
                store_row::<4>(row, vreinterpretq_u16_s16(words.0));
            } else {
                for x in (0..W).step_by(8) {
                    let words =
                        run_from_source::<8>(source.add((start + x).min(last)), phase, peak);
                    store_row::<8>(row.add(x), vreinterpretq_u16_s16(words.0));
                }
            }
            position += derivative;
            row = row.wrapping_add(stride);
        }
    }
}
