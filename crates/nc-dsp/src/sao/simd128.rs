//! SIMD128 SAO edge-offset kernels: the generic kernels on I16x8.

use super::{Rect, SaoFns, SaoStats, generic};
use crate::simd::simd128::I16x8;

/// The SIMD128 table.
///
/// The build enables `simd128`.
pub(crate) fn sao_fns() -> SaoFns {
    SaoFns { stats, apply }
}

#[target_feature(enable = "simd128")]
unsafe fn stats(
    src: &[u8],
    src_stride: usize,
    rec: &[u8],
    rec_stride: usize,
    offs: (isize, isize),
    rect: Rect,
) -> SaoStats {
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe { generic::stats::<I16x8>(src, src_stride, rec, rec_stride, offs, rect) }
}

#[target_feature(enable = "simd128")]
unsafe fn apply(
    input: &[u8],
    in_stride: usize,
    out: &mut [u8],
    out_stride: usize,
    offs: (isize, isize),
    offsets: [i8; 4],
    rect: Rect,
) {
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe { generic::apply::<I16x8>(input, in_stride, out, out_stride, offs, offsets, rect) }
}
