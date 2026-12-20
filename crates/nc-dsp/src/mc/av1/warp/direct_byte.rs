//! Write complete AV1 byte-warp tiles through the shared affine kernel.

#![allow(unsafe_code)]

use nc_common::{BitDepth, PlaneView, PlaneViewMut};

use crate::{Dsp, Isa};

use super::super::warp_avx2::{Target, try_av1};
use super::super::warp_avx512::try_byte;
use super::{
    Av1Shear, INTER_ROUND1_COMPOUND, WARP_BLOCK, WarpPhases, for_warp_tiles, inter_round1_final,
    store_warp_row,
};

fn eligible(dsp: &Dsp, (w, h): (usize, usize)) -> bool {
    matches!(dsp.isa(), Isa::Avx2 | Isa::Avx512)
        && w.is_multiple_of(WARP_BLOCK)
        && h.is_multiple_of(WARP_BLOCK)
}

pub(super) fn put(
    dsp: &Dsp,
    reference: &PlaneView<'_>,
    model: (&[i32; 6], Av1Shear),
    position: (usize, usize),
    size: (usize, usize),
    sub: (bool, bool),
    dst: &mut PlaneViewMut<'_>,
) -> bool {
    if !eligible(dsp, size) || dst.width() < size.0 || dst.height() < size.1 {
        return false;
    }
    if dsp.isa() == Isa::Avx512 {
        put_tiles::<true>(dsp, reference, model, position, size, sub, dst);
    } else {
        put_tiles::<false>(dsp, reference, model, position, size, sub, dst);
    }
    true
}

fn put_tiles<const ICE_LAKE: bool>(
    dsp: &Dsp,
    reference: &PlaneView<'_>,
    model: (&[i32; 6], Av1Shear),
    position: (usize, usize),
    size: (usize, usize),
    sub: (bool, bool),
    dst: &mut PlaneViewMut<'_>,
) {
    let stride = dst.stride();
    let round = inter_round1_final(BitDepth::EIGHT);
    for_warp_tiles(
        reference,
        model,
        position,
        size,
        sub,
        |(row, col), window, phases| {
            let dst = &mut dst.data_mut()[row * stride + col..];
            // SAFETY: the selected ISA enables AVX2. The shared entry validates
            // both spans and the phase range before filtering.
            if !unsafe {
                (ICE_LAKE && try_byte::<false, _>(window, phases, (dst, stride)))
                    || try_av1(window, phases, round, Target::Pixels(dst, stride))
            } {
                fallback(dsp, window, phases, round, (dst, stride), |v| {
                    BitDepth::EIGHT.clip_to(v)
                });
            }
        },
    );
}

pub(super) fn prep(
    dsp: &Dsp,
    reference: &PlaneView<'_>,
    model: (&[i32; 6], Av1Shear),
    position: (usize, usize),
    size: (usize, usize),
    sub: (bool, bool),
    (dst, stride): (&mut [i16], usize),
) -> bool {
    let (w, h) = size;
    if !eligible(dsp, size)
        || h == 0
        || stride < w
        || (h - 1)
            .checked_mul(stride)
            .and_then(|n| n.checked_add(w))
            .is_none_or(|n| n > dst.len())
    {
        return false;
    }
    if dsp.isa() == Isa::Avx512 {
        prep_tiles::<true>(dsp, reference, model, position, size, sub, (dst, stride));
    } else {
        prep_tiles::<false>(dsp, reference, model, position, size, sub, (dst, stride));
    }
    true
}

fn prep_tiles<const ICE_LAKE: bool>(
    dsp: &Dsp,
    reference: &PlaneView<'_>,
    model: (&[i32; 6], Av1Shear),
    position: (usize, usize),
    size: (usize, usize),
    sub: (bool, bool),
    (dst, stride): (&mut [i16], usize),
) {
    let round = INTER_ROUND1_COMPOUND;
    for_warp_tiles(
        reference,
        model,
        position,
        size,
        sub,
        |(row, col), window, phases| {
            let dst = &mut dst[row * stride + col..];
            // SAFETY: the selected ISA enables AVX2 and the shared entry checks
            // the complete source and output spans and the phase indices.
            if !unsafe {
                (ICE_LAKE && try_byte::<true, _>(window, phases, (dst, stride)))
                    || try_av1(window, phases, round, Target::Compound(dst, stride))
            } {
                fallback(dsp, window, phases, round, (dst, stride), |v| v as i16);
            }
        },
    );
}

#[cold]
#[inline(never)]
fn fallback<T: Copy>(
    dsp: &Dsp,
    window: (&[u8], usize),
    phases: &WarpPhases,
    round: u32,
    (dst, stride): (&mut [T], usize),
    convert: impl Fn(i32) -> T,
) {
    let mut raw = [0; WARP_BLOCK * WARP_BLOCK];
    dsp.av1_warp8x8(window, phases, round, &mut raw);
    for (i, values) in raw.as_chunks::<WARP_BLOCK>().0.iter().enumerate() {
        store_warp_row(&mut dst[i * stride..], values, &convert);
    }
}
