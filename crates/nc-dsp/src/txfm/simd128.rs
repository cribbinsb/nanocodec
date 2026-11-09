//! WebAssembly SIMD128 transform kernels: the generic 2-D DCT drivers on 4
//! lanes, and quantisation by exact reciprocal multiplication.
//!
//! Kernel contract: see the `txfm` module docs. This module only exists in
//! builds with SIMD128 enabled, so its kernels need no run-time check.

use core::arch::wasm32::{
    i32x4_abs, i32x4_add, i32x4_bitmask, i32x4_eq, i32x4_shl, i32x4_shr, i32x4_shuffle,
    i32x4_splat, i32x4_sub, u32x4_min, u32x4_splat, u64x2_extmul_high_u32x4,
    u64x2_extmul_low_u32x4, u64x2_shr, v128_load, v128_store, v128_xor,
};

use super::{Av1Quantizer, Reciprocal, TxfmFns, generic, quant_terms, quantize_one};
use crate::simd::simd128::I32x4;

/// The SIMD128 transform table.
pub(crate) fn txfm_fns() -> TxfmFns {
    TxfmFns {
        forward_dct: [forward_4, forward_8, forward_16, forward_32],
        inverse_dct_add: [inverse_4, inverse_8, inverse_16, inverse_32],
        forward_dct_64: forward_64,
        inverse_dct_add_64: inverse_64,
        inverse_dct_add_sparse: [inverse_32_sparse, inverse_64_sparse],
        coefficient_gain: super::scalar::coefficient_gain,
        quantize,
        dequantize,
        // A single 4x4 tile is slower in vectors than scalar (measured).
        transpose: [
            super::scalar::transpose::<4>,
            transpose::<8>,
            transpose::<16>,
            transpose::<32>,
        ],
        forward_dct_raster: [
            None,
            Some(forward_8_raster),
            Some(forward_16_raster),
            Some(forward_32_raster),
        ],
        forward_dct_low: [None; 3],
    }
}

unsafe fn transpose<const N: usize>(src: &[i32], dst: &mut [i32]) {
    generic::transpose::<I32x4, N>(src, dst);
}

macro_rules! simd128_sizes {
    ($($forward:ident, $inverse:ident);*) => {$(
        unsafe fn $forward(residual: &[i16], stride: usize, out: &mut [i32]) {
            // SAFETY: SIMD128 is enabled for the whole build.
            unsafe { generic::$forward::<I32x4>(residual, stride, out) }
        }

        unsafe fn $inverse(coeffs: &[i32], dst: &mut [u8], dst_stride: usize) {
            // SAFETY: SIMD128 is enabled for the whole build.
            unsafe { generic::$inverse::<I32x4>(coeffs, dst, dst_stride) }
        }
    )*};
}

/// Raster-storing forward DCTs (VP9's layout, no scratch or transpose).
macro_rules! simd128_raster {
    ($($name:ident, $layout:ident);*) => {$(
        unsafe fn $name(residual: &[i16], stride: usize, out: &mut [i32]) {
            // SAFETY: SIMD128 is enabled for the whole build.
            unsafe { generic::$layout::<I32x4, true>(residual, stride, out) }
        }
    )*};
}

simd128_raster!(forward_8_raster, forward_8_layout; forward_16_raster, forward_16_layout;
                forward_32_raster, forward_32_layout);

simd128_sizes!(forward_4, inverse_4; forward_8, inverse_8; forward_16, inverse_16;
               forward_32, inverse_32);

unsafe fn forward_64(residual: &[i16], stride: usize, out: &mut [i32]) {
    // SAFETY: SIMD128 is enabled for the whole build.
    unsafe { generic::forward_64_pruned::<I32x4>(residual, stride, out) }
}

unsafe fn inverse_64(coeffs: &[i32], dst: &mut [u8], dst_stride: usize) {
    // SAFETY: SIMD128 is enabled for the whole build.
    unsafe { generic::inverse_64::<I32x4>(coeffs, dst, dst_stride) }
}

/// Quantise: the reference division on coefficient 0 and on ragged tails,
/// and an exact multiply-and-shift division (`Reciprocal`) on 4 AC
/// coefficients at a time.
unsafe fn quantize(coeffs: &mut [i32], q: &Av1Quantizer) -> u32 {
    if coeffs.is_empty() {
        return 0;
    }
    let mut nonzero = 0;
    coeffs[0] = quantize_one(coeffs[0], 0, q);
    nonzero += u32::from(coeffs[0] != 0);
    let (offset, divisor) = quant_terms(q, q.ac_step);
    let Some(reciprocal) = Reciprocal::new(divisor) else {
        return nonzero + quantize_tail(coeffs, 1, q);
    };
    let input_shift = 7 + q.log_scale;
    let multiplier = u32x4_splat(reciprocal.multiplier);
    let offset = u32x4_splat(offset);
    let max_level = u32x4_splat(q.max_level as u32);
    let done = 1 + (coeffs.len() - 1) / 4 * 4;
    for chunk in coeffs[1..done].as_chunks_mut::<4>().0 {
        // SAFETY: `chunk` holds 4 values (16 bytes).
        let c = unsafe { v128_load(chunk.as_ptr().cast()) };
        let numerator = i32x4_add(i32x4_shl(i32x4_abs(c), input_shift), offset);
        let low = u64x2_shr(
            u64x2_extmul_low_u32x4(numerator, multiplier),
            reciprocal.shift,
        );
        let high = u64x2_shr(
            u64x2_extmul_high_u32x4(numerator, multiplier),
            reciprocal.shift,
        );
        let level = u32x4_min(i32x4_shuffle::<0, 2, 4, 6>(low, high), max_level);
        // Negate where c < 0: (level ^ m) - m with m = c >> 31.
        let sign = i32x4_shr(c, 31);
        let signed = i32x4_sub(v128_xor(level, sign), sign);
        // SAFETY: as above.
        unsafe { v128_store(chunk.as_mut_ptr().cast(), signed) };
        nonzero += 4 - u32::from(i32x4_bitmask(i32x4_eq(signed, i32x4_splat(0)))).count_ones();
    }
    nonzero + quantize_tail(coeffs, done, q)
}

/// The reference quantiser on `coeffs[first..]`; returns the non-zero count.
fn quantize_tail(coeffs: &mut [i32], first: usize, q: &Av1Quantizer) -> u32 {
    let mut nonzero = 0;
    for (i, c) in coeffs.iter_mut().enumerate().skip(first) {
        *c = quantize_one(*c, i, q);
        nonzero += u32::from(*c != 0);
    }
    nonzero
}

#[target_feature(enable = "simd128")]
unsafe fn dequantize(levels: &[i32], q: &Av1Quantizer, out: &mut [i32]) {
    // SAFETY: SIMD128 is enabled for this function.
    unsafe { generic::dequantize::<I32x4>(levels, q, out) }
}

unsafe fn inverse_32_sparse(coeffs: &[i32], dst: &mut [u8], stride: usize, limit: usize) {
    // SAFETY: this table is installed only when its ISA is supported.
    unsafe { generic::inverse_32_sparse::<I32x4>(coeffs, dst, stride, limit) }
}

unsafe fn inverse_64_sparse(coeffs: &[i32], dst: &mut [u8], stride: usize, limit: usize) {
    // SAFETY: this table is installed only when its ISA is supported.
    unsafe { generic::inverse_64_sparse::<I32x4>(coeffs, dst, stride, limit) }
}
