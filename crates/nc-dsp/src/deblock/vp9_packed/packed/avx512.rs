//! AVX-512 four-group entry of the VP9 edge-filter schedule.

use crate::{Vp9FilterLimits, Vp9FilterWidth, deblock::bytes::LANES};

#[target_feature(enable = "avx512f,avx512bw,avx512vl,gfni")]
pub(crate) unsafe fn filter(
    data: &mut [u8],
    edge: usize,
    step: usize,
    along: usize,
    lines: usize,
    width: Vp9FilterWidth,
    limits: Vp9FilterLimits,
) {
    // SAFETY: dispatch validated the full footprint and this function enables the ISA.
    unsafe {
        match width {
            Vp9FilterWidth::Four => {
                run::<4>(data, edge, step, along, lines, width, limits);
            }
            Vp9FilterWidth::Eight => {
                run::<8>(data, edge, step, along, lines, width, limits);
            }
            Vp9FilterWidth::Sixteen => {
                run::<16>(data, edge, step, along, lines, width, limits);
            }
        }
    }
}

#[allow(clippy::inline_always)]
#[inline(always)]
unsafe fn run<const WIDTH: usize>(
    data: &mut [u8],
    edge: usize,
    step: usize,
    along: usize,
    lines: usize,
    width: Vp9FilterWidth,
    limits: Vp9FilterLimits,
) {
    // SAFETY: dispatch validates the footprint and the caller enables Ice Lake.
    unsafe {
        if lines >= 4 * LANES {
            super::run_wide::<WIDTH>(data, edge, step, along, lines, width, limits);
        } else {
            super::run_gfni_tail::<WIDTH>(data, edge, step, along, lines, width, limits);
        }
    }
}
