//! Per-ISA SIMD dispatch for Lanczos-3 polyphase plane resampling.

#![allow(unsafe_code)]

use nc_common::{PlaneView, PlaneViewMut};

use super::{PlaneResampler, finish_scalar, rows_scalar};
use crate::Isa;

#[cfg(target_arch = "x86_64")]
mod avx2;
#[cfg(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
mod generic;
#[cfg(target_arch = "aarch64")]
mod neon;
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod simd128;

/// The horizontal pass over the input rows `first_row..` held by `band`.
/// Kernel contract: [`PlaneResampler::check_rows`] holds and the ISA is
/// supported on the current CPU.
pub(crate) type RowsFn = unsafe fn(
    plan: &mut PlaneResampler,
    band: &PlaneView<'_>,
    first_row: usize,
    dst: &mut PlaneViewMut<'_>,
);

/// The vertical pass over the rows the horizontal pass kept. Kernel
/// contract: [`PlaneResampler::check_output`] holds, every input row went
/// through the horizontal pass, and the ISA is supported on the current CPU.
pub(crate) type FinishFn = unsafe fn(plan: &PlaneResampler, dst: &mut PlaneViewMut<'_>);

/// Both passes of a plan whose vertical one goes first, over all of `src`.
/// Kernel contract: `src` is [`PlaneResampler::in_size`],
/// [`PlaneResampler::check_output`] holds and the ISA is supported on the
/// current CPU.
pub(crate) type VerticalFirstFn =
    unsafe fn(plan: &mut PlaneResampler, src: &PlaneView<'_>, dst: &mut PlaneViewMut<'_>);

/// The passes of one ISA.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Kernels {
    pub(crate) rows: RowsFn,
    pub(crate) finish: FinishFn,
    pub(crate) vertical_first: VerticalFirstFn,
}

pub(crate) fn kernels(isa: Isa) -> Kernels {
    match isa {
        #[cfg(target_arch = "x86_64")]
        Isa::Avx2 => Kernels {
            rows: avx2::rows,
            finish: avx2::finish,
            vertical_first: avx2::vertical_first,
        },
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => Kernels {
            rows: neon::rows,
            finish: neon::finish,
            vertical_first: neon::vertical_first,
        },
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Simd128 => Kernels {
            rows: simd128::rows,
            finish: simd128::finish,
            vertical_first: simd128::vertical_first,
        },
        _ => Kernels {
            rows: rows_scalar,
            finish: finish_scalar,
            vertical_first: PlaneResampler::scalar_vertical_first,
        },
    }
}
