//! VP9 byte-clipped separable interpolation, with ISA-specific row kernels.
//! The unchanged `vp9_mc::vp9_convolve` is the numerical oracle. Unlike AV1,
//! every pass rounds by seven bits and clips to bytes, including intermediates.

#![allow(
    clippy::inline_always,
    reason = "row operations must inline into ISA entry points"
)]

use crate::Isa;
use crate::vp9_mc::Vp9Filter;

#[cfg(target_arch = "aarch64")]
mod neon;

pub(crate) const MAX_SIDE: usize = 64;

pub(crate) type ConvolveFn =
    unsafe fn(Vp9Filter, &[u8], usize, (usize, usize), (usize, usize), &mut [u8]);

pub(crate) fn kernel(isa: Isa) -> ConvolveFn {
    match isa {
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => neon::convolve,
        _ => crate::vp9_mc::vp9_convolve,
    }
}

#[cfg(target_arch = "aarch64")]
mod driver;
