//! AV2 high-depth upper-edge IDIF. Width-specific rows and 32-bit
//! accumulation follow AVM v1.0.0 `avm_dsp/x86/intrapred_avx2.c`
//! (BSD-3-Clause-Clear, see `THIRD_PARTY.md`). Tap arithmetic is shared
//! with the mixed-edge predictor.

#![allow(unsafe_code)]

use core::arch::x86_64::{
    _mm_loadl_epi64, _mm_loadu_si128, _mm_min_epu16, _mm_set1_epi16, _mm_storel_epi64,
    _mm_storeu_si128,
};
use core::mem::MaybeUninit;

use nc_common::{BitDepth, PlaneViewMut};

use super::z2_word_x86::run_from_source;
use super::{Block, POSITION_BITS, shift_of};

// One corner, the longest prepared side including its extension, and
// the largest rounded SIMD tail.
const EDGE: usize = 1 + 128 + 15;

pub(super) fn predict(
    dst: &mut Block<'_, u16>,
    above: &[u16],
    dx: i32,
    (width, height): (usize, usize),
    depth: BitDepth,
) {
    let mut view = PlaneViewMut::new(&mut dst.buf[dst.offset..], dst.stride, width, height)
        .expect("AV2 block destination covers the transform");
    // SAFETY: the selected word entry validates the ISA, power-of-two
    // dimensions and prepared upper side.
    unsafe {
        match width {
            4 => rows::<4>(above, dx as usize, depth, &mut view),
            8 => rows::<8>(above, dx as usize, depth, &mut view),
            16 => rows::<16>(above, dx as usize, depth, &mut view),
            32 => rows::<32>(above, dx as usize, depth, &mut view),
            64 => rows::<64>(above, dx as usize, depth, &mut view),
            _ => unreachable!("validated AV2 transform width"),
        }
    };
}

#[target_feature(enable = "avx2")]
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
    let peak = _mm_set1_epi16(depth.max() as i16);
    if derivative == 1 << POSITION_BITS {
        // Phase zero is the unweighted center tap. At a one-sample
        // step, the last row ends on the final prepared sample.
        // SAFETY: each shifted source row and destination row covers W.
        unsafe {
            let mut source = above.as_ptr().add(2);
            for _ in 0..height {
                if W == 4 {
                    let words = _mm_min_epu16(_mm_loadl_epi64(source.cast()), peak);
                    _mm_storel_epi64(row.cast(), words);
                } else {
                    for x in (0..W).step_by(8) {
                        let words = _mm_min_epu16(_mm_loadu_si128(source.add(x).cast()), peak);
                        _mm_storeu_si128(row.add(x).cast(), words);
                    }
                }
                source = source.add(1);
                row = row.wrapping_add(stride);
            }
        }
        return;
    }

    let furthest = (height * derivative) >> POSITION_BITS;
    let lookahead = if W == 4 { 3 } else { 7 };
    let mut padded = [MaybeUninit::<u16>::uninit(); EDGE];
    // SAFETY: the slice starts with the corner. When the final vector
    // would cross the end, copy the line and initialize exactly the
    // extra words needed by the largest sixteen-word load.
    unsafe {
        let source = if furthest + W + lookahead < above.len() {
            above.as_ptr()
        } else {
            let data = padded.as_mut_ptr().cast::<u16>();
            core::ptr::copy_nonoverlapping(above.as_ptr(), data, above.len());
            padded[above.len()..above.len() + 15].fill(MaybeUninit::new(above[last]));
            data
        };
        let mut position = derivative;
        for _ in 0..height {
            let base = position >> POSITION_BITS;
            let phase = shift_of(position as i32);
            if W == 4 {
                let word = run_from_source::<4, false>(source.add(base.min(last)), phase, peak);
                _mm_storel_epi64(row.cast(), word.0);
            } else {
                for x in (0..W).step_by(8) {
                    let start = source.add((base + x).min(last));
                    let word = run_from_source::<8, true>(start, phase, peak);
                    _mm_storeu_si128(row.add(x).cast(), word.0);
                }
            }
            position += derivative;
            row = row.wrapping_add(stride);
        }
    }
}
