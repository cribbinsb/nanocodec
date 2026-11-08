//! WebAssembly SIMD128 CDEF kernels: the generic filter on 8 lanes, one row of an 8x8
//! luma block or two rows of a 4x4 chroma block per vector.

use super::{CDEF_PADDING, CdefArgs, CdefFns, direction, generic, interior_window};
use crate::simd::simd128::I16x8;

/// The SIMD128 table (the build enables `simd128`).
pub(crate) fn cdef_fns() -> CdefFns {
    CdefFns {
        find_dir,
        block8,
        block4,
        // Until 8-bit kernels exist: the 16-bit kernel on a window.
        block8_interior,
        block4_interior,
    }
}

#[target_feature(enable = "simd128")]
unsafe fn find_dir(src: &[u8], stride: usize) -> (u8, i32) {
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe { direction::find_dir::<I16x8>(src, stride) }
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
    unsafe { generic::filter_any_dir::<I16x8, 1, 12>(src, stride, origin, args, dst, dst_stride) }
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
    unsafe { generic::filter_any_dir::<I16x8, 2, 8>(src, stride, origin, args, dst, dst_stride) }
}

#[target_feature(enable = "simd128")]
unsafe fn block8_interior(
    src: &[u8],
    stride: usize,
    origin: usize,
    args: &CdefArgs,
    dst: &mut [u8],
    dst_stride: usize,
) {
    let window = interior_window(src, stride, origin, 8);
    let side = 8 + 2 * CDEF_PADDING;
    // SAFETY: the ISA is enabled for this function (dispatch contract); the
    // window holds the block and its margin.
    unsafe {
        generic::filter_any_dir::<I16x8, 1, 12>(
            &window[..side * side],
            side,
            CDEF_PADDING * side + CDEF_PADDING,
            args,
            dst,
            dst_stride,
        );
    }
}

#[target_feature(enable = "simd128")]
unsafe fn block4_interior(
    src: &[u8],
    stride: usize,
    origin: usize,
    args: &CdefArgs,
    dst: &mut [u8],
    dst_stride: usize,
) {
    let window = interior_window(src, stride, origin, 4);
    let side = 4 + 2 * CDEF_PADDING;
    // SAFETY: the ISA is enabled for this function (dispatch contract); the
    // window holds the block and its margin.
    unsafe {
        generic::filter_any_dir::<I16x8, 2, 8>(
            &window[..side * side],
            side,
            CDEF_PADDING * side + CDEF_PADDING,
            args,
            dst,
            dst_stride,
        );
    }
}
