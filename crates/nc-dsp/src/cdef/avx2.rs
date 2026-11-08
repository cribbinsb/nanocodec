//! AVX2 CDEF kernels: the generic filter with two block rows per vector
//! (16 lanes for 8x8 luma blocks, 8 for 4x4 chroma).

use super::{CDEF_PADDING, CdefArgs, CdefFns, direction, generic, interior_window};
use crate::simd::avx2::{I16x8, I16x16};

/// The AVX2 table.
///
/// # Safety
///
/// The CPU must support AVX2 (`Isa::Avx2.is_supported()`).
pub(crate) unsafe fn cdef_fns() -> CdefFns {
    CdefFns {
        find_dir,
        block8,
        block4,
        // Until 8-bit kernels exist: the 16-bit kernel on a window.
        block8_interior,
        block4_interior,
    }
}

#[target_feature(enable = "avx2")]
unsafe fn find_dir(src: &[u8], stride: usize) -> (u8, i32) {
    // SAFETY: AVX2 is enabled for this function (dispatch contract).
    unsafe { direction::find_dir::<I16x8>(src, stride) }
}

#[target_feature(enable = "avx2")]
unsafe fn block8(
    src: &[i16],
    stride: usize,
    origin: usize,
    args: &CdefArgs,
    dst: &mut [u8],
    dst_stride: usize,
) {
    // SAFETY: AVX2 is enabled for this function (dispatch contract).
    unsafe { generic::filter_any_dir::<I16x16, 2, 12>(src, stride, origin, args, dst, dst_stride) }
}

#[target_feature(enable = "avx2")]
unsafe fn block4(
    src: &[i16],
    stride: usize,
    origin: usize,
    args: &CdefArgs,
    dst: &mut [u8],
    dst_stride: usize,
) {
    // SAFETY: AVX2 is enabled for this function (dispatch contract).
    unsafe { generic::filter_any_dir::<I16x8, 2, 8>(src, stride, origin, args, dst, dst_stride) }
}

#[target_feature(enable = "avx2")]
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
        generic::filter_any_dir::<I16x16, 2, 12>(
            &window[..side * side],
            side,
            CDEF_PADDING * side + CDEF_PADDING,
            args,
            dst,
            dst_stride,
        );
    }
}

#[target_feature(enable = "avx2")]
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
