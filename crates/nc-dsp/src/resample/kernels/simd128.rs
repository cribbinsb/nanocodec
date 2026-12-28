//! WebAssembly SIMD128 instantiation of Lanczos-3 polyphase plane resampling.

#![allow(unsafe_code)]

use nc_common::{PlaneView, PlaneViewMut};

use super::generic;
use crate::resample::PlaneResampler;
use crate::simd::simd128::{I16x4, I16x8};

pub(super) unsafe fn rows(
    plan: &mut PlaneResampler,
    band: &PlaneView<'_>,
    first_row: usize,
    dst: &mut PlaneViewMut<'_>,
) {
    // SAFETY: SIMD128 is enabled for the whole module when `wasm` is compiled.
    unsafe { generic::rows::<I16x8>(plan, band, first_row, dst) }
}

pub(super) unsafe fn finish(plan: &PlaneResampler, dst: &mut PlaneViewMut<'_>) {
    // SAFETY: SIMD128 is enabled for the whole module when `wasm` is compiled.
    unsafe { generic::finish::<I16x4, I16x8, I16x8>(plan, dst) }
}

pub(super) unsafe fn vertical_first(
    plan: &mut PlaneResampler,
    src: &PlaneView<'_>,
    dst: &mut PlaneViewMut<'_>,
) {
    // SAFETY: SIMD128 is enabled for the whole module when `wasm` is compiled.
    unsafe { generic::vertical_first::<I16x4, I16x8, I16x8>(plan, src, dst) }
}
