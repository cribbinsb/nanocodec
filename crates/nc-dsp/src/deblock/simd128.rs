//! SIMD128 deblocking kernels: H.264 on sixteen byte lanes (`h264_bytes`;
//! single-plane chroma on I16x8); HEVC on I16x8.

use super::{DeblockFns, Edge, HevcEdge, generic, hevc};
use crate::simd::simd128::I16x8;

/// The SIMD128 table.
///
/// The build enables `simd128`.
pub(crate) fn deblock_fns() -> DeblockFns {
    DeblockFns {
        luma_pair: super::h264_runs::pair_simd128,
        h264_luma_runs: super::h264_runs::simd128,
        luma,
        chroma,
        chroma_pair,
        hevc_luma,
        hevc_chroma,
        av2_ramps,
        av1_edge,
        av1_line: super::av1_line::simd128,
        av1_grid: super::av1_grid::simd128,
        av1_runs: super::runs::simd128::av1,
        av1_lanes: None,
        hevc_luma_runs: super::runs::simd128::luma,
        hevc_chroma_runs: super::runs::simd128::chroma,
        vvc_luma_runs: super::runs::simd128::vvc,
        av2_chunk,
    }
}

pub(super) unsafe fn av1_edge(
    plane: &mut [u8],
    q0: usize,
    across: usize,
    along: usize,
    lines: usize,
    filter: super::av1::Av1EdgeFilter,
) {
    // SAFETY: the ISA is enabled for this function (dispatch contract).
    unsafe {
        super::av1_packed::filter_edge::<crate::deblock::bytes::simd128::B>(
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

/// Both chroma planes of an edge, one after the other on [`chroma`], not
/// `h264_bytes::chroma::chroma_pair` (both planes in one pass, as the AVX2 and NEON
/// tables use): `WebKit`'s optimizing WebAssembly tier (`JavaScriptCore` OMG,
/// Playwright `WebKit` 26.4, x86-64) miscompiled that function, so H.264
/// streams decoded with wrong chroma once it tiered up (51 of 110 official
/// streams, nondeterministically; the function was found by bisecting
/// `JSC_wasmFunctionIndexRangeToCompile`; docs/handoff/browser-demo.md).
#[target_feature(enable = "simd128")]
unsafe fn chroma_pair(u: &mut [u8], v: &mut [u8], edge: &Edge) {
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe {
        chroma(u, edge);
        chroma(v, edge);
    }
}

#[target_feature(enable = "simd128")]
pub(super) unsafe fn hevc_luma(plane: &mut [u8], edge: &HevcEdge) {
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe { hevc::luma::<I16x8>(plane, edge) }
}

#[target_feature(enable = "simd128")]
pub(super) unsafe fn hevc_chroma(plane: &mut [u8], edge: &HevcEdge) {
    // SAFETY: SIMD128 is enabled for this function (dispatch contract).
    unsafe { super::hevc_chroma::filter::<crate::deblock::bytes::simd128::B>(plane, edge) }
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
unsafe fn av2_chunk(plane: &mut [u8], segments: &super::av2::Av2Segments) {
    use crate::deblock::bytes::simd128::B;
    // SAFETY: the ISA is enabled for this function (dispatch contract).
    unsafe {
        if segments.along == 1 {
            super::av2_decide::horizontal::<B>(plane, segments);
        } else {
            super::av2_decide::vertical::<B>(plane, segments);
        }
    }
}
