//! SIMD128 H.264 deblocking kernels: luma on I16x8, chroma on I16x8.

use super::{DeblockFns, Edge, generic};
use crate::simd::simd128::I16x8;

/// The SIMD128 table.
///
/// The build enables `simd128`.
pub(crate) fn deblock_fns() -> DeblockFns {
    DeblockFns { luma, chroma }
}

#[target_feature(enable = "simd128")]
unsafe fn luma(plane: &mut [u8], edge: &Edge) {
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe { generic::luma::<I16x8>(plane, edge) }
}

#[target_feature(enable = "simd128")]
unsafe fn chroma(plane: &mut [u8], edge: &Edge) {
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe { generic::chroma::<I16x8>(plane, edge) }
}
