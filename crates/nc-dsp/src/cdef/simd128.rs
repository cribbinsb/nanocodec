//! WebAssembly SIMD128 CDEF kernels: the generic filter on 8 (luma) or 4 (chroma) lanes.

use super::{CdefArgs, CdefFns, generic};
use crate::simd::simd128::{I16x4, I16x8};

/// The SIMD128 table (the build enables `simd128`).
pub(crate) fn cdef_fns() -> CdefFns {
    CdefFns { block8, block4 }
}

#[target_feature(enable = "simd128")]
unsafe fn block8(
    src: &[i16],
    stride: usize,
    origin: usize,
    args: &CdefArgs,
    dst: &mut [u8],
    dst_stride: usize,
) {
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe { generic::filter::<I16x8>(src, stride, origin, args, dst, dst_stride) }
}

#[target_feature(enable = "simd128")]
unsafe fn block4(
    src: &[i16],
    stride: usize,
    origin: usize,
    args: &CdefArgs,
    dst: &mut [u8],
    dst_stride: usize,
) {
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe { generic::filter::<I16x4>(src, stride, origin, args, dst, dst_stride) }
}
