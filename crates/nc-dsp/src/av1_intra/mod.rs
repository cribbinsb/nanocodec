//! AV1 intra prediction kernels with SIMD versions: the patches of filter
//! intra (AV1 §7.11.2.3). Directional prediction has none: its scalar
//! interpolation runs auto-vectorise, and AV2's explicit 2-tap run kernels
//! measured 0.3–0.9x of them on the Jetson.
//!
//! The codec-side logic (edges, grid) and the scalar reference live in
//! [`crate::intra_prediction::filter`]; [`crate::Dsp::av1_intra_predict_filter`]
//! calls this ISA's kernel through it.
//!
//! # Kernel contract
//!
//! Every SIMD kernel is an `unsafe fn` that executes its ISA's
//! instructions, so it may only be called through a table built after
//! [`crate::Isa::is_supported`]. Grid accesses index arrays, so a wrong
//! side panics rather than reading out of bounds.

use crate::cpu::Isa;
use crate::intra_prediction::filter::{self, FilterGrid, FilterIntraMode};

pub(crate) mod generic;

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
pub(crate) mod avx2;

#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)]
pub(crate) mod neon;

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[allow(unsafe_code)]
pub(crate) mod simd128;

/// The patches of a `width`x`height` filter intra block
/// (`filter::predict_patches`).
pub(crate) type FilterPatchesFn =
    unsafe fn(grid: &mut FilterGrid, width: usize, height: usize, mode: FilterIntraMode);

/// The safe scalar reference as a table entry.
#[allow(unsafe_code)]
unsafe fn scalar_patches(
    grid: &mut FilterGrid,
    width: usize,
    height: usize,
    mode: FilterIntraMode,
) {
    filter::predict_patches(grid, width, height, mode);
}

/// The kernel of `isa`. Calling it needs `isa`'s support, which
/// `Dsp::with_isa` checks before building a table.
pub(crate) fn filter_patches(isa: Isa) -> FilterPatchesFn {
    match isa {
        Isa::Scalar => scalar_patches,
        #[cfg(target_arch = "x86_64")]
        Isa::Avx2 => avx2::filter_patches,
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => neon::filter_patches,
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Simd128 => simd128::filter_patches,
        #[allow(unreachable_patterns)]
        _ => unreachable!("is_supported() is false for ISAs not compiled in"),
    }
}
