//! NEON SAO edge-offset kernels: the generic kernels on I16x8.

use super::{Rect, SaoFns, SaoStats, generic};
use crate::simd::neon::I16x8;

/// The NEON table.
///
/// NEON is always present on `AArch64`.
pub(crate) fn sao_fns() -> SaoFns {
    SaoFns { stats, apply }
}

#[target_feature(enable = "neon")]
unsafe fn stats(
    src: &[u8],
    src_stride: usize,
    rec: &[u8],
    rec_stride: usize,
    offs: (isize, isize),
    rect: Rect,
) -> SaoStats {
    // SAFETY: NEON is enabled for this function (dispatch contract).
    unsafe { generic::stats::<I16x8>(src, src_stride, rec, rec_stride, offs, rect) }
}

#[target_feature(enable = "neon")]
unsafe fn apply(
    input: &[u8],
    in_stride: usize,
    out: &mut [u8],
    out_stride: usize,
    offs: (isize, isize),
    offsets: [i8; 4],
    rect: Rect,
) {
    // SAFETY: NEON is enabled for this function (dispatch contract).
    unsafe { generic::apply::<I16x8>(input, in_stride, out, out_stride, offs, offsets, rect) }
}
