//! AVX2 deblocking kernels: H.264 luma on I16x16, chroma on I16x8; HEVC on I16x8.

use super::{DeblockFns, Edge, HevcEdge, generic, hevc};
use crate::simd::avx2::{I16x8, I16x16};

/// The AVX2 table.
///
/// # Safety
///
/// The CPU must support AVX2 (`Isa::Avx2.is_supported()`).
pub(crate) unsafe fn deblock_fns() -> DeblockFns {
    DeblockFns {
        luma,
        chroma,
        hevc_luma,
        hevc_chroma,
    }
}

#[target_feature(enable = "avx2")]
unsafe fn luma(plane: &mut [u8], edge: &Edge) {
    // SAFETY: AVX2 is enabled for this function (dispatch contract).
    unsafe { generic::luma::<I16x16, I16x8>(plane, edge) }
}

#[target_feature(enable = "avx2")]
unsafe fn chroma(plane: &mut [u8], edge: &Edge) {
    // SAFETY: AVX2 is enabled for this function (dispatch contract).
    unsafe { generic::chroma::<I16x8, I16x8>(plane, edge) }
}

#[target_feature(enable = "avx2")]
unsafe fn hevc_luma(plane: &mut [u8], edge: &HevcEdge) {
    // SAFETY: AVX2 is enabled for this function (dispatch contract).
    unsafe { hevc::luma::<I16x8>(plane, edge) }
}

#[target_feature(enable = "avx2")]
unsafe fn hevc_chroma(plane: &mut [u8], edge: &HevcEdge) {
    // SAFETY: AVX2 is enabled for this function (dispatch contract).
    unsafe { hevc::chroma::<I16x8>(plane, edge) }
}
