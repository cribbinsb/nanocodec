//! NEON CDEF kernels: the generic filter on 8 (luma) or 4 (chroma) lanes.

use super::{CdefArgs, CdefFns, generic};
use crate::simd::neon::{I16x4, I16x8};

/// The NEON table (NEON is always present on `AArch64`).
pub(crate) fn cdef_fns() -> CdefFns {
    CdefFns { block8, block4 }
}

#[target_feature(enable = "neon")]
unsafe fn block8(
    src: &[i16],
    stride: usize,
    origin: usize,
    args: &CdefArgs,
    dst: &mut [u8],
    dst_stride: usize,
) {
    // SAFETY: NEON is enabled for this function (dispatch contract).
    unsafe { generic::filter::<I16x8>(src, stride, origin, args, dst, dst_stride) }
}

#[target_feature(enable = "neon")]
unsafe fn block4(
    src: &[i16],
    stride: usize,
    origin: usize,
    args: &CdefArgs,
    dst: &mut [u8],
    dst_stride: usize,
) {
    // SAFETY: NEON is enabled for this function (dispatch contract).
    unsafe { generic::filter::<I16x4>(src, stride, origin, args, dst, dst_stride) }
}
