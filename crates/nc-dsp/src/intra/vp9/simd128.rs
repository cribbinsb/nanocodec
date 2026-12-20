//! The border-and-rows VP9 intra predictors compiled for SIMD128 (the
//! whole build enables it).
//!
//! The 8-bit entry takes the side at run time, over a border sized for the
//! largest side, instead of `rows::predict`'s per-side constants (which the
//! other ISAs use): `JavaScriptCore`'s optimizing WebAssembly tier (OMG,
//! `WebKit` 26.4) miscompiles the 32x32 constant-side body, and `WebKit` decoded
//! about 40 % of the libvpx VP9 vectors wrong (bisected with
//! `JSC_wasmFunctionIndexRangeToCompile`; exact with `JSC_useOMGJIT=0`, with
//! the scalar build and in every other engine). This run-time form is what
//! SIMD128 compiled before 3bbe46cf7, exact in `WebKit`.

use nc_common::BitDepth;

use super::rows::{BORDER_STRIPS, predict_rows};
use super::{MAX_SIDE, Vp9IntraEdges, Vp9IntraMode};

pub(super) unsafe fn predict(
    mode: Vp9IntraMode,
    side: usize,
    edges: &Vp9IntraEdges,
    out: &mut [u8],
) {
    predict_rows::<u8, { BORDER_STRIPS * MAX_SIDE }>(mode, side, edges, out, BitDepth::EIGHT);
}

pub(super) unsafe fn predict_high(
    mode: Vp9IntraMode,
    side: usize,
    edges: &Vp9IntraEdges<u16>,
    out: &mut [u16],
    depth: BitDepth,
) {
    super::rows::predict_high(mode, side, edges, out, depth);
}
