//! NEON CDEF kernels: the generic filter on 8 lanes, one row of an 8x8
//! luma block or two rows of a 4x4 chroma block per vector.

use super::{CdefArgs, CdefFns, direction, generic, scalar};
use crate::simd::neon::I16x8;

/// The NEON table (NEON is always present on `AArch64`).
pub(crate) fn cdef_fns() -> CdefFns {
    CdefFns {
        find_dir,
        block8,
        block4,
        // 8-bit SIMD kernels to come; the scalar reference meanwhile.
        block8_interior: scalar::block8_interior,
        block4_interior: scalar::block4_interior,
    }
}

#[target_feature(enable = "neon")]
unsafe fn find_dir(src: &[u8], stride: usize) -> (u8, i32) {
    // SAFETY: NEON is enabled for this function (dispatch contract).
    unsafe { direction::find_dir::<I16x8>(src, stride) }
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
    unsafe { generic::filter_any_dir::<I16x8, 1, 12>(src, stride, origin, args, dst, dst_stride) }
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
    unsafe { generic::filter_any_dir::<I16x8, 2, 8>(src, stride, origin, args, dst, dst_stride) }
}
