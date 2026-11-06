//! AV1 quantiser settings. The arithmetic (quantise, and the normative
//! dequantise of AV1 §7.12.3) runs on nc-dsp's kernels; this module chooses
//! their parameters.

use nc_dsp::Av1Quantizer;

use crate::tables::{AC_QLOOKUP, DC_QLOOKUP};
use crate::transform::TxSize;

/// Encoder rounding offset, in 1/128 of the step: values within
/// `(1 - 48/128)` of the step below a level round down. A deadzone below
/// one half removes small noisy coefficients cheaply. Provisional: to be
/// tuned with the rate–distortion loop (`ENCODER_PLAN.md` §2.5).
const ROUNDING_Q7: i32 = 48;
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

    /// Kernel parameters for a transform of size `tx` (its `dqDenom`).
    #[must_use]
    pub fn quantizer(self, tx: TxSize) -> Av1Quantizer {
        Av1Quantizer {
            dc_step: self.dc,
            ac_step: self.ac,
            rounding_q7: ROUNDING_Q7,
            max_level: MAX_LEVEL,
            log_scale: tx.dequant_shift(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_dsp::Dsp;

    #[test]
    fn quantize_then_dequantize_is_close() {
        let q = QuantSteps { dc: 40, ac: 50 }.quantizer(TxSize::Tx4x4);
        let mut levels = [400, -230, 24, -26, 0, 51];
        Dsp::new().av1_quantize(&mut levels, &q);
        assert_eq!(levels, [10, -4, 0, 0, 0, 1]);
        let mut dq = [0; 6];
        Dsp::new().av1_dequantize(&levels, &q, &mut dq);
        assert_eq!(dq, [400, -200, 0, 0, 0, 50]);
    }

    #[test]
    fn steps_grow_with_qindex() {
        let low = QuantSteps::for_qindex(10);
        let high = QuantSteps::for_qindex(200);
        assert!(high.dc > low.dc && high.ac > low.ac);
    }
}
