//! SIMD128 deblocking kernels: H.264 on sixteen byte lanes (`h264_bytes`;
//! single-plane chroma on I16x8); HEVC on I16x8.

use super::{DeblockFns, Edge, HevcEdge, generic, hevc};
use crate::simd::simd128::I16x8;

/// The SIMD128 table.
///
/// The build enables `simd128`.
pub(crate) fn deblock_fns() -> DeblockFns {
    DeblockFns {
        luma,
        chroma,
        chroma_pair,
        hevc_luma,
        hevc_chroma,
        av2_ramps,
        av2_chunk_ramps,
        av1_edge,
        av2_decide,
    }
}

unsafe fn av1_edge(
    plane: &mut [u8],
    q0: usize,
    across: usize,
    along: usize,
    lines: usize,
    filter: super::av1::Av1EdgeFilter,
) {
    // SAFETY: the ISA is enabled for this function (dispatch contract).
    unsafe {
        super::av1_packed::filter_edge::<crate::lpf_bytes::simd128::B>(
            plane, q0, across, along, lines, filter,
        );
    }
}

#[target_feature(enable = "simd128")]
unsafe fn luma(plane: &mut [u8], edge: &Edge) {
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe { super::h264_bytes::luma::<super::h264_bytes::simd128::B>(plane, edge) }
}

#[target_feature(enable = "simd128")]
unsafe fn chroma(plane: &mut [u8], edge: &Edge) {
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe { generic::chroma::<I16x8, I16x8>(plane, edge) }
}

#[target_feature(enable = "simd128")]
unsafe fn chroma_pair(u: &mut [u8], v: &mut [u8], edge: &Edge) {
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe { super::h264_bytes::chroma_pair::<super::h264_bytes::simd128::B>(u, v, edge) }
}

#[target_feature(enable = "simd128")]
unsafe fn hevc_luma(plane: &mut [u8], edge: &HevcEdge) {
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe { hevc::luma::<I16x8>(plane, edge) }
}

#[target_feature(enable = "simd128")]
unsafe fn hevc_chroma(plane: &mut [u8], edge: &HevcEdge) {
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe { hevc::chroma::<I16x8>(plane, edge) }
}

#[target_feature(enable = "simd128")]
unsafe fn av2_ramps(plane: &mut [u8], ramps: &super::av2::Av2Ramps) {
    use crate::simd::simd128::I32x4;
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe {
        if ramps.along == 1 {
            super::av2_ramp::horizontal::<I32x4>(plane, ramps);
        } else {
            super::av2_ramp::vertical::<I32x4>(plane, ramps);
        }
    }
}

#[target_feature(enable = "simd128")]
unsafe fn av2_decide(plane: &[u8], segments: &super::av2::Av2Segments) -> super::av2::Av2Decisions {
    use crate::simd::simd128::I32x4;
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe {
        if segments.along == 1 {
            super::av2_decide::horizontal::<I32x4>(plane, segments)
        } else {
            super::av2_decide::vertical::<I32x4>(plane, segments)
        }
    }
}

unsafe fn av2_chunk_ramps(plane: &mut [u8], ramps: &super::av2::Av2ChunkRamps) {
    use crate::simd::simd128::I16x8;
    // SAFETY: the ISA is enabled for this function (dispatch contract).
    unsafe {
        if ramps.along == 1 {
            super::av2_ramp::chunk_horizontal::<I16x8>(plane, ramps);
        } else {
            super::av2_ramp::chunk_vertical::<I16x8>(plane, ramps);
        }
    }
}
