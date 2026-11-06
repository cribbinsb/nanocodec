//! AVX2 H.264 deblocking kernels: luma on I16x16, chroma on I16x8.

use super::{DeblockFns, Edge, generic};
use crate::simd::avx2::{I16x8, I16x16};

/// The AVX2 table.
///
/// # Safety
///
/// The CPU must support AVX2 (`Isa::Avx2.is_supported()`).
pub(crate) unsafe fn deblock_fns() -> DeblockFns {
    DeblockFns { luma, chroma }
}

#[target_feature(enable = "avx2")]
unsafe fn luma(plane: &mut [u8], edge: &Edge) {
    // SAFETY: AVX2 is enabled for this function (dispatch contract).
    unsafe { generic::luma::<I16x16>(plane, edge) }
}

#[target_feature(enable = "avx2")]
unsafe fn chroma(plane: &mut [u8], edge: &Edge) {
    // SAFETY: AVX2 is enabled for this function (dispatch contract).
    unsafe { generic::chroma::<I16x8>(plane, edge) }
}
