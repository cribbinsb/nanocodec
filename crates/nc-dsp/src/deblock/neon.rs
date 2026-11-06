//! NEON H.264 deblocking kernels: luma on I16x8, chroma on I16x8.

use super::{DeblockFns, Edge, generic};
use crate::simd::neon::I16x8;

/// The NEON table.
///
/// NEON is always present on `AArch64`.
pub(crate) fn deblock_fns() -> DeblockFns {
    DeblockFns { luma, chroma }
}

#[target_feature(enable = "neon")]
unsafe fn luma(plane: &mut [u8], edge: &Edge) {
    // SAFETY: NEON is enabled for this function (dispatch contract).
    unsafe { generic::luma::<I16x8>(plane, edge) }
}

#[target_feature(enable = "neon")]
unsafe fn chroma(plane: &mut [u8], edge: &Edge) {
    // SAFETY: NEON is enabled for this function (dispatch contract).
    unsafe { generic::chroma::<I16x8>(plane, edge) }
}
