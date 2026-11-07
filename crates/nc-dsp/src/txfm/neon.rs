//! NEON transform kernels: the generic 2-D DCT drivers on 4 lanes, and
//! quantisation by exact reciprocal multiplication.
//!
//! Kernel contract: see the `txfm` module docs.

use core::arch::aarch64::{
    vabsq_s32, vaddq_s64, vaddq_u32, vaddvq_s64, vaddvq_u32, vceqzq_s32, vcombine_u32, vdupq_n_s32,
    vdupq_n_s64, vdupq_n_u32, veorq_s32, vget_low_s32, vget_low_u32, vld1q_s32, vmaxvq_u32,
    vminq_u32, vmlal_high_s32, vmlal_s32, vmovn_u64, vmull_high_u32, vmull_u32,
    vreinterpretq_s32_u32, vreinterpretq_u32_s32, vshlq_n_s32, vshlq_u32, vshlq_u64, vshrq_n_s32,
    vshrq_n_u32, vst1q_s32, vsubq_s32,
};

use super::{Av1Quantizer, Reciprocal, TxfmFns, generic, quant_terms, quantize_one};
use crate::simd::neon::I32x4;

/// The NEON transform table (NEON is always present on `AArch64`).
pub(crate) fn txfm_fns() -> TxfmFns {
    TxfmFns {
        forward_dct: [
            forward_4,
            forward_8,
            forward_16,
            super::neon_forward::forward_32,
        ],
        inverse_dct_add: [inverse_4, inverse_8, inverse_16, inverse_32],
        forward_dct_64: super::neon_forward::forward_64,
        inverse_dct_add_64: inverse_64,
        inverse_dct_add_sparse: [inverse_32_sparse, inverse_64_sparse],
        coefficient_gain,
        quantize,
        dequantize,
    }
}

macro_rules! neon_sizes {
    ($($forward:ident, $inverse:ident);*) => {$(
        #[target_feature(enable = "neon")]
        unsafe fn $forward(residual: &[i16], stride: usize, out: &mut [i32]) {
            // SAFETY: NEON is enabled for this function.
            unsafe { generic::$forward::<I32x4>(residual, stride, out) }
        }

        #[target_feature(enable = "neon")]
        unsafe fn $inverse(coeffs: &[i32], dst: &mut [u8], dst_stride: usize) {
            // SAFETY: NEON is enabled for this function.
            unsafe { generic::$inverse::<I32x4>(coeffs, dst, dst_stride) }
        }
    )*};
}

neon_sizes!(forward_4, inverse_4; forward_8, inverse_8; forward_16, inverse_16);

#[target_feature(enable = "neon")]
unsafe fn inverse_32(coeffs: &[i32], dst: &mut [u8], stride: usize) {
    // SAFETY: NEON is enabled by this entry point.
    unsafe { generic::inverse_32::<I32x4>(coeffs, dst, stride) }
}

#[target_feature(enable = "neon")]
unsafe fn inverse_64(coeffs: &[i32], dst: &mut [u8], stride: usize) {
    // SAFETY: NEON is enabled by this entry point.
    unsafe { generic::inverse_64::<I32x4>(coeffs, dst, stride) }
}

/// Quantise: the reference division on coefficient 0 and on ragged tails,
/// and an exact multiply-and-shift division (`Reciprocal`) on 4 AC
/// coefficients at a time.
#[target_feature(enable = "neon")]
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
    let input_shift = vdupq_n_s32(7 + q.log_scale as i32);
    let result_shift = vdupq_n_s64(-i64::from(reciprocal.shift));
    let multiplier = vdupq_n_u32(reciprocal.multiplier);
    let offset = vdupq_n_u32(offset);
    let max_level = vdupq_n_u32(q.max_level as u32);
    let done = 1 + (coeffs.len() - 1) / 4 * 4;
    for chunk in coeffs[1..done].as_chunks_mut::<4>().0 {
        // SAFETY: `chunk` holds 4 values.
        let c = unsafe { vld1q_s32(chunk.as_ptr()) };
        let numerator = vaddq_u32(
            vshlq_u32(vreinterpretq_u32_s32(vabsq_s32(c)), input_shift),
            offset,
        );
        // A vector below one quantizer divisor produces four zero levels.
        // Avoid both widening reciprocal products and nonzero counting;
        // the scalar reference still defines the exact threshold and rounding.
        // Isolated native AV1 CPU falls2.14% bodycam/2.92% crowd with
        // identical streams; combined sparse-transform gains are timed separately.
        if vmaxvq_u32(numerator) < divisor {
            // SAFETY: `chunk` holds four writable values.
            unsafe { vst1q_s32(chunk.as_mut_ptr(), vdupq_n_s32(0)) };
            continue;
        }
        let low = vshlq_u64(
            vmull_u32(vget_low_u32(numerator), vget_low_u32(multiplier)),
            result_shift,
        );
        let high = vshlq_u64(vmull_high_u32(numerator, multiplier), result_shift);
        let level = vreinterpretq_s32_u32(vminq_u32(
            vcombine_u32(vmovn_u64(low), vmovn_u64(high)),
            max_level,
        ));
        // Negate where c < 0: (level ^ m) - m with m = c >> 31.
        let sign = vshrq_n_s32::<31>(c);
        let signed = vsubq_s32(veorq_s32(level, sign), sign);
        // SAFETY: as above.
        unsafe { vst1q_s32(chunk.as_mut_ptr(), signed) };
        nonzero += 4 - vaddvq_u32(vshrq_n_u32::<31>(vceqzq_s32(signed)));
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

#[target_feature(enable = "neon")]
unsafe fn dequantize(levels: &[i32], q: &Av1Quantizer, out: &mut [i32]) {
    // SAFETY: NEON is enabled for this function.
    unsafe { generic::dequantize::<I32x4>(levels, q, out) }
}

#[target_feature(enable = "neon")]
unsafe fn inverse_32_sparse(coeffs: &[i32], dst: &mut [u8], stride: usize, limit: usize) {
    // SAFETY: this table is installed only when its ISA is supported.
    unsafe { generic::inverse_32_sparse::<I32x4>(coeffs, dst, stride, limit) }
}

#[target_feature(enable = "neon")]
unsafe fn inverse_64_sparse(coeffs: &[i32], dst: &mut [u8], stride: usize, limit: usize) {
    // SAFETY: this table is installed only when its ISA is supported.
    unsafe { generic::inverse_64_sparse::<I32x4>(coeffs, dst, stride, limit) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_vector_threshold_matches_scalar_on_both_sides() {
        for ac_step in [5, 7, 11, 129, 255, 1828] {
            for rounding_q7 in [0, 64, 127] {
                for log_scale in [0, 1, 2] {
                    let q = Av1Quantizer {
                        dc_step: 4,
                        ac_step,
                        rounding_q7,
                        log_scale,
                        max_level: 8191,
                    };
                    let (offset, divisor) = quant_terms(&q, ac_step);
                    let bound = ((divisor - offset - 1) >> (7 + log_scale)) as i32;
                    let input = [9, bound, -bound, 0, bound, bound + 1, -bound - 1, 1, 0];
                    let expected: Vec<_> = input
                        .iter()
                        .enumerate()
                        .map(|(i, &v)| quantize_one(v, i, &q))
                        .collect();
                    let mut actual = input;
                    // SAFETY: NEON is mandatory on AArch64; all buffers are valid.
                    let nonzero = unsafe { quantize(&mut actual, &q) };
                    assert_eq!(actual.as_slice(), expected, "{q:?}");
                    assert_eq!(
                        nonzero as usize,
                        expected.iter().filter(|&&v| v != 0).count()
                    );
                }
            }
        }
    }
}

/// `|c| < 2^22`, `d` is signed16-bit: `|2c-d| < 2^24`; the1024-term
/// sum magnitude is below `2^49`. Widen only the multiply, not its inputs.
#[target_feature(enable = "neon")]
unsafe fn coefficient_gain(original: &[i32], dequantized: &[i32]) -> i64 {
    // SAFETY: NEON table installed only with ISA support; complete groups
    // are checked before loads. Remaining coefficients use the scalar oracle.
    unsafe {
        let n = original.len().min(dequantized.len());
        let end = n / 4 * 4;
        let mut low = vdupq_n_s64(0);
        let mut high = vdupq_n_s64(0);
        for i in (0..end).step_by(4) {
            let c = vld1q_s32(original.as_ptr().add(i));
            let d = vld1q_s32(dequantized.as_ptr().add(i));
            let t = vsubq_s32(vshlq_n_s32::<1>(c), d);
            low = vmlal_s32(low, vget_low_s32(t), vget_low_s32(d));
            high = vmlal_high_s32(high, t, d);
        }
        vaddvq_s64(vaddq_s64(low, high))
            + super::scalar::coefficient_gain(&original[end..], &dequantized[end..])
    }
}
