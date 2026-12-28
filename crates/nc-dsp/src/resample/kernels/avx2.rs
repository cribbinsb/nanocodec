//! AVX2 instantiation of Lanczos-3 polyphase plane resampling.

#![allow(unsafe_code)]

use nc_common::{PlaneView, PlaneViewMut};

use super::generic;
use crate::resample::PlaneResampler;
use crate::simd::avx2::{I16x4, I16x8, I16x16};

#[target_feature(enable = "avx2")]
pub(super) unsafe fn rows(
    plan: &mut PlaneResampler,
    band: &PlaneView<'_>,
    first_row: usize,
    dst: &mut PlaneViewMut<'_>,
) {
    // SAFETY: AVX2 is enabled by this wrapper.
    unsafe { generic::rows::<I16x8>(plan, band, first_row, dst) }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn finish(plan: &PlaneResampler, dst: &mut PlaneViewMut<'_>) {
    // SAFETY: AVX2 is enabled by this wrapper.
    unsafe { generic::finish::<I16x4, I16x8, I16x16>(plan, dst) }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn vertical_first(
    plan: &mut PlaneResampler,
    src: &PlaneView<'_>,
    dst: &mut PlaneViewMut<'_>,
) {
    // SAFETY: AVX2 is enabled by this wrapper.
    unsafe { generic::vertical_first::<I16x4, I16x8, I16x16>(plan, src, dst) }
}
