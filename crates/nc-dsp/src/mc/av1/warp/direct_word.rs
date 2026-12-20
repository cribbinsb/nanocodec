//! Full high-depth warp tiles can write the final word rows in the filter.

#![allow(unsafe_code)]

use nc_common::{BitDepth, PlaneView, PlaneViewMut};

use crate::{Dsp, Isa};

use super::super::warp_avx512::{Output, try_word};
use super::{
    Av1Shear, INTER_ROUND1_COMPOUND, WARP_BLOCK, WarpPhases, av1_compound_bias, for_warp_tiles,
    inter_round0, inter_round1_final, store_warp_row,
};

fn eligible(dsp: &Dsp, depth: BitDepth, (w, h): (usize, usize)) -> bool {
    dsp.isa() == Isa::Avx512
        && matches!(depth.bits(), 8 | 10 | 12)
        && w.is_multiple_of(WARP_BLOCK)
        && h.is_multiple_of(WARP_BLOCK)
}

pub(crate) fn put(
    (dsp, depth): (&Dsp, BitDepth),
    reference: &PlaneView<'_, u16>,
    model: (&[i32; 6], Av1Shear),
    position: (usize, usize),
    size: (usize, usize),
    sub: (bool, bool),
    dst: &mut PlaneViewMut<'_, u16>,
) -> bool {
    if !eligible(dsp, depth, size) || dst.width() < size.0 || dst.height() < size.1 {
        return false;
    }
    let rounds = (inter_round0(depth), inter_round1_final(depth));
    let stride = dst.stride();
    for_warp_tiles(
        reference,
        model,
        position,
        size,
        sub,
        |(row, col), source, phases| {
            let dst = &mut dst.data_mut()[row * stride + col..];
            // SAFETY: the selected tier enables the word kernel.
            if !unsafe {
                try_word(
                    source,
                    phases,
                    rounds,
                    Output::Put(dst, stride, depth.max()),
                )
            } {
                fallback(dsp, source, phases, rounds, (dst, stride), |v| {
                    depth.clip_to(v)
                });
            }
        },
    );
    true
}

pub(crate) fn prep(
    (dsp, depth): (&Dsp, BitDepth),
    reference: &PlaneView<'_, u16>,
    model: (&[i32; 6], Av1Shear),
    position: (usize, usize),
    size: (usize, usize),
    sub: (bool, bool),
    (dst, stride): (&mut [i16], usize),
) -> bool {
    let (w, h) = size;
    if !eligible(dsp, depth, size)
        || h == 0
        || stride < w
        || (h - 1)
            .checked_mul(stride)
            .and_then(|n| n.checked_add(w))
            .is_none_or(|span| span > dst.len())
    {
        return false;
    }
    let bias = av1_compound_bias(depth);
    let rounds = (inter_round0(depth), INTER_ROUND1_COMPOUND);
    for_warp_tiles(
        reference,
        model,
        position,
        size,
        sub,
        |(row, col), source, phases| {
            let dst = &mut dst[row * stride + col..];
            // SAFETY: the selected tier enables the word kernel.
            if !unsafe { try_word(source, phases, rounds, Output::Prep(dst, stride, bias)) } {
                fallback(dsp, source, phases, rounds, (dst, stride), |v| {
                    (v - bias) as i16
                });
            }
        },
    );
    true
}

#[cold]
#[inline(never)]
fn fallback<T: Copy>(
    dsp: &Dsp,
    source: (&[u16], usize),
    phases: &WarpPhases,
    rounds: (u32, u32),
    (dst, stride): (&mut [T], usize),
    convert: impl Fn(i32) -> T,
) {
    let mut raw = [0; WARP_BLOCK * WARP_BLOCK];
    // SAFETY: the source is a complete selected tile and the table matches the CPU.
    unsafe { (dsp.high.av1_mc.warp8x8)(source, phases, rounds, &mut raw) };
    for (i, values) in raw.as_chunks::<WARP_BLOCK>().0.iter().enumerate() {
        store_warp_row(&mut dst[i * stride..], values, &convert);
    }
}
