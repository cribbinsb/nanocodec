//! Encoder-only coefficient rate-distortion trimming ("trellis-lite").
//!
//! After deadzone quantization, a transform often ends in isolated ±1 levels:
//! each costs its sign, its last-position base symbol, the zero symbols
//! between it and the previous nonzero level and the longer end-of-block
//! code, but removes little distortion. [`Trim::apply`] drops such trailing
//! levels, last first, while the distortion they would add costs less than
//! λ times an estimate of the bits they save. The estimate is a static model
//! (no entropy contexts), so the block-level rate-distortion choices that
//! follow, which price the real syntax, remain the final judge: a transform
//! trimmed to nothing still has to beat the skipped block.
//!
//! Distortion is measured exactly in coefficient units and converted to
//! squared pixel error with [`transform::coefficient_error_scale`].
//!
//! Measured (640×360, 60 frames, q100..210, PSNR-YUV BD vs no trimming):
//! pan −3.18%, crowd −0.48%, at about +3..8% CPU. Chroma trimming at the
//! luma rate scale beats none (crowd, Y BD −1.04% vs −0.17%). `J_real`
//! proxy-6: −3.4% (NEG −4.5%, PSNR −2.1%, key pulse −0.41 dB) but VMAF v1
//! +1.7%, +9.3% on `crowd_pp22` and +5.2% on `pan_jaad_0223`, so it is off by
//! default (`av2.coeff_trim`) until a gated variant keeps texture.

use crate::coeff;
use crate::transform;
use crate::tx_size::TxSize;

/// Estimated bits of a trailing level of one: its bypass sign bit plus the
/// last-position base symbol (whose alphabet omits zero; level one is its
/// most likely symbol).
const LEVEL_ONE_BITS: f64 = 2.0;
/// Estimated bits of one zero level between the trailing level and the
/// previous nonzero one (high-frequency zeros are cheap).
const ZERO_BITS: f64 = 0.3;
/// Estimated bits an all-zero transform saves beyond its last level: the
/// end-of-block class symbol, against a cheaper all-zero flag.
const EMPTY_BITS: f64 = 2.0;

/// The tuning of trimming (encoder parameters).
#[derive(Debug, Clone, Copy)]
pub(crate) struct TrimOptions {
    /// Scale of the luma rate estimate (one is the model above).
    pub luma_rate_scale: f64,
    /// Scale of the chroma rate estimate (zero: chroma is never trimmed).
    pub chroma_rate_scale: f64,
    /// Only transforms with at most this many nonzero levels are trimmed:
    /// dense transforms carry texture, whose loss costs VMAF more than
    /// PSNR (`J_real` proxy-6 without the gate: VMAF v1 +9.3% on `crowd_pp22`).
    pub max_nonzero: usize,
}

/// The trimming model of one frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Trim {
    /// Squared pixel error per bit.
    pub lambda: f64,
    pub options: TrimOptions,
}

/// Approximate bits of end-of-block `eob` beyond the first positions: the
/// offset bits of its class (AVM `av2_eob_offset_bits`), about `log2(eob)`.
fn eob_offset_bits(eob: usize) -> f64 {
    (eob as f64).log2()
}

impl Trim {
    /// Drop trailing ±1 `levels` of a luma or chroma transform of size `tx`
    /// (quantized at `qindex` from `coefficients`, both raster at the coded
    /// side) while that lowers the estimated rate-distortion cost.
    pub(crate) fn apply(
        self,
        luma: bool,
        tx: TxSize,
        qindex: u8,
        coefficients: &[i32],
        levels: &mut [i32],
    ) {
        let rate_scale = if luma {
            self.options.luma_rate_scale
        } else {
            self.options.chroma_rate_scale
        };
        let nonzero = levels.iter().filter(|&&level| level != 0).count();
        if nonzero > self.options.max_nonzero {
            return;
        }
        let scan = coeff::scan(tx);
        let one = i64::from(transform::level_one_magnitude(tx, qindex));
        let error_scale = transform::coefficient_error_scale(tx);
        let Some(mut last) = scan.iter().rposition(|&pos| levels[usize::from(pos)] != 0) else {
            return;
        };
        loop {
            let pos = usize::from(scan[last]);
            if levels[pos].abs() != 1 {
                return;
            }
            let previous = scan[..last]
                .iter()
                .rposition(|&p| levels[usize::from(p)] != 0);
            let zeros = last - previous.map_or(0, |p| p + 1);
            let bits = LEVEL_ONE_BITS
                + ZERO_BITS * zeros as f64
                + match previous {
                    Some(p) => eob_offset_bits(last + 1) - eob_offset_bits(p + 1),
                    None => EMPTY_BITS + eob_offset_bits(last + 1),
                };
            // Zeroing moves the reconstruction from `one` to zero:
            // c² − (|c| − one)² = one · (2|c| − one).
            let magnitude = i64::from(coefficients[pos].unsigned_abs());
            let added = (one * (2 * magnitude - one)) as f64 * error_scale;
            if added >= self.lambda * rate_scale * bits {
                return;
            }
            levels[pos] = 0;
            match previous {
                Some(p) => last = p,
                None => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QINDEX: u8 = 120;

    fn trim() -> Trim {
        let step = f64::from(transform::quantizer_step_q3(QINDEX)) / 64.0;
        Trim {
            lambda: 0.135 * step * step,
            options: TrimOptions {
                luma_rate_scale: 1.0,
                chroma_rate_scale: 0.0,
                max_nonzero: usize::MAX,
            },
        }
    }

    #[test]
    fn drops_isolated_trailing_ones_and_keeps_strong_levels() {
        let tx = TxSize::Tx8;
        let one = transform::level_one_magnitude(tx, QINDEX);
        let (mut coefficients, mut levels) = ([0; 64], [0; 64]);
        // DC level three, then a weak isolated one at the end of the scan.
        coefficients[0] = 3 * one;
        levels[0] = 3;
        coefficients[63] = one * 3 / 4;
        levels[63] = 1;
        trim().apply(true, tx, QINDEX, &coefficients, &mut levels);
        assert_eq!((levels[0], levels[63]), (3, 0));
        // Chroma is not trimmed at a zero rate scale.
        levels[63] = 1;
        trim().apply(false, tx, QINDEX, &coefficients, &mut levels);
        assert_eq!(levels[63], 1);
        // A trailing level above one stops the trimming.
        levels[63] = -2;
        coefficients[63] = -2 * one;
        trim().apply(true, tx, QINDEX, &coefficients, &mut levels);
        assert_eq!(levels[63], -2);
    }
}
