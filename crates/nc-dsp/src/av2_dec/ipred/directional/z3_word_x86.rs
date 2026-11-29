//! AV2 high-depth left-edge IDIF. AVM v1.0.0's height-specific column
//! prediction and transpose from `avm_dsp/x86/intrapred_avx2.c`
//! (BSD-3-Clause-Clear, see `THIRD_PARTY.md`) keep the tiles in registers.

#![allow(unsafe_code)]

use core::arch::x86_64::{_mm_set1_epi16, _mm_setzero_si128, _mm_storel_epi64, _mm_storeu_si128};
use core::mem::MaybeUninit;

use nc_common::{BitDepth, PlaneViewMut};

use super::z2_word_x86::run_from_source;
use super::{Block, POSITION_BITS, shift_of};
use crate::deblock::samples::transpose;
use crate::simd::avx2::I16x8;

const EDGE: usize = 1 + 128 + 15;

pub(super) fn predict(
    dst: &mut Block<'_, u16>,
    left: &[u16],
    dy: i32,
    (width, height): (usize, usize),
    depth: BitDepth,
) {
    let mut view = PlaneViewMut::new(&mut dst.buf[dst.offset..], dst.stride, width, height)
        .expect("AV2 block destination covers the transform");
    // SAFETY: the word entry selects AVX2 and validates both dimensions.
    unsafe {
        match (width == 4, height == 4) {
            (true, true) => tiles::<4, 4>(left, dy as usize, depth, &mut view),
            (true, false) => tiles::<4, 8>(left, dy as usize, depth, &mut view),
            (false, true) => tiles::<8, 4>(left, dy as usize, depth, &mut view),
            (false, false) => tiles::<8, 8>(left, dy as usize, depth, &mut view),
        }
    }
}

#[target_feature(enable = "avx2")]
unsafe fn tiles<const W: usize, const H: usize>(
    left: &[u16],
    derivative: usize,
    depth: BitDepth,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    let size = left.len();
    let last = size - 1;
    let mut line = [MaybeUninit::<u16>::uninit(); EDGE];
    for (to, &value) in line[..size].iter_mut().zip(left.iter().rev()) {
        to.write(value);
    }
    line[size..size + 15].fill(MaybeUninit::new(left[0]));
    let stride = dst.stride();
    let width = dst.width();
    let height = dst.height();
    let target = dst.data_mut().as_mut_ptr();
    let source = line.as_ptr().cast::<u16>();
    let peak = _mm_set1_epi16(depth.max() as i16);
    let zero = I16x8(_mm_setzero_si128());
    // SAFETY: the prepared edge covers the corner and every base up to
    // the clamped far reference. Sixteen-word loads fit its initialized
    // tail, and the destination dimensions are multiples of the tiles.
    unsafe {
        for y in (0..height).step_by(H) {
            let mut position = derivative;
            let start_row = target.add(y * stride);
            for x in (0..width).step_by(W) {
                let mut columns = [zero; 8];
                for column in &mut columns[..W] {
                    let start = ((position >> POSITION_BITS) + y).min(last);
                    let phase = shift_of(position as i32);
                    position += derivative;
                    *column = if H == 4 {
                        run_from_source::<4, false>(source.add(start), phase, peak)
                    } else {
                        run_from_source::<8, true>(source.add(start), phase, peak)
                    };
                }
                let rows = transpose(columns);
                for (dy, row) in rows[..H].iter().enumerate() {
                    let dest = start_row.add(dy * stride + x).cast();
                    if W == 4 {
                        _mm_storel_epi64(dest, row.0);
                    } else {
                        _mm_storeu_si128(dest, row.0);
                    }
                }
            }
        }
    }
}
