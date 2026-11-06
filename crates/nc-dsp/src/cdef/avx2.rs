//! AVX2 CDEF kernels: the generic filter on 8 (luma) or 4 (chroma) lanes.

use super::{CdefArgs, CdefFns, generic};
use crate::simd::avx2::{I16x4, I16x8};

/// The AVX2 table.
///
/// # Safety
///
/// The CPU must support AVX2 (`Isa::Avx2.is_supported()`).
pub(crate) unsafe fn cdef_fns() -> CdefFns {
    CdefFns { block8, block4 }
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
    unsafe { generic::filter::<I16x8>(src, stride, origin, args, dst, dst_stride) }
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
    unsafe { generic::filter::<I16x4>(src, stride, origin, args, dst, dst_stride) }
}
