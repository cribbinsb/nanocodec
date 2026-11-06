//! AV1 quantisation (encoder) and dequantisation (bit-exact, AV1 §7.12.3).

use crate::tables::{AC_QLOOKUP, DC_QLOOKUP};

/// Encoder rounding offset, in 1/128 of the step: values within
/// `(1 - 48/128)` of the step below a level round down. A deadzone below
/// one half removes small noisy coefficients cheaply. Provisional: to be
/// tuned with the rate–distortion loop (`ENCODER_PLAN.md` §2.5).
const ROUNDING_Q7: i64 = 48;
/// Dequantised coefficient magnitudes wrap at 24 bits (AV1 §7.12.3).
const DEQUANT_MASK: i64 = 0xff_ffff;
/// Dequantised coefficients are clamped to `bitdepth + 8` signed bits.
const DEQUANT_MAX: i32 = (1 << 15) - 1;
/// Largest level we emit: keeps `level * step` far below the 24-bit wrap.
const MAX_LEVEL: i32 = (1 << 13) - 1;

/// Quantiser steps for one frame (no delta-q, no quantisation matrices).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuantSteps {
    /// DC (coefficient 0) step.
    pub dc: i32,
    /// AC step.
    pub ac: i32,
}

impl QuantSteps {
    /// Steps for `base_q_idx` at 8-bit depth (AV1 §7.12.2 `dc_q`, `ac_q`).
    #[must_use]
    pub fn for_qindex(base_q_idx: u32) -> Self {
        let q = (base_q_idx as usize).min(DC_QLOOKUP.len() - 1);
        Self {
            dc: i32::from(DC_QLOOKUP[q]),
            ac: i32::from(AC_QLOOKUP[q]),
        }
    }

    fn step(self, index: usize) -> i32 {
        if index == 0 { self.dc } else { self.ac }
    }
}

/// Quantise transform coefficients in place into signed levels.
///
/// `shift` is the transform's dequantisation shift (`dqDenom` = `1 << shift`):
/// large transforms produce coefficients scaled down by it, so the effective
/// step is `step >> shift`.
pub fn quantize(coeffs: &mut [i32], steps: QuantSteps, shift: u32) {
    for (i, c) in coeffs.iter_mut().enumerate() {
        let step = i64::from(steps.step(i));
        let scaled = i64::from(c.unsigned_abs()) << shift;
        let magnitude = ((scaled * 128 + step * ROUNDING_Q7) / (step * 128)) as i32;
        let level = magnitude.min(MAX_LEVEL);
        *c = if *c < 0 { -level } else { level };
    }
}

/// Dequantise signed levels into transform-input coefficients, exactly as a
/// decoder does (AV1 §7.12.3, with `dqDenom` = `1 << shift`: the 24-bit wrap
/// is applied before the division).
pub fn dequantize(levels: &[i32], steps: QuantSteps, shift: u32, out: &mut [i32]) {
    for (i, (&level, dq)) in levels.iter().zip(out.iter_mut()).enumerate() {
        let magnitude = (((i64::from(level.unsigned_abs()) * i64::from(steps.step(i)))
            & DEQUANT_MASK)
            >> shift) as i32;
        let signed = if level < 0 { -magnitude } else { magnitude };
        *dq = signed.clamp(-DEQUANT_MAX - 1, DEQUANT_MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantize_then_dequantize_is_close() {
        let steps = QuantSteps { dc: 40, ac: 50 };
        let original = [400, -230, 24, -26, 0, 51];
        let mut levels = original;
        quantize(&mut levels, steps, 0);
        assert_eq!(levels, [10, -4, 0, 0, 0, 1]);
        let mut dq = [0; 6];
        dequantize(&levels, steps, 0, &mut dq);
        assert_eq!(dq, [400, -200, 0, 0, 0, 50]);
    }

    #[test]
    fn steps_grow_with_qindex() {
        let low = QuantSteps::for_qindex(10);
        let high = QuantSteps::for_qindex(200);
        assert!(high.dc > low.dc && high.ac > low.ac);
    }
}
