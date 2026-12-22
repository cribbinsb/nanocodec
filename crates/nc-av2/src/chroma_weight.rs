//! How the encoder weighs chroma squared error against luma: in inter block
//! decisions (skip or coded, layouts), chroma trimming and the chroma
//! trellis λ.
//!
//! Two sources set the weight. The chroma step: a chroma qindex offset
//! finer than luma is undone if chroma error is priced at the luma λ, so
//! the weight grows by the squared luma/chroma step ratio, as x264's and
//! HM's chroma λ do. Or the content: under PSNR-YUV (6:1:1) the marginal
//! value of chroma SSE relative to luma SSE is about (4/6)·`MSE_Y / MSE_C`, so
//! chroma that is already much cleaner than luma (crowd, pan: 12..18 dB)
//! is cheap to improve, while chroma close to luma's error (bodycam) is
//! not. The adaptive weight follows the previous frame's plane errors.
//!
//! The same error ratio can move the chroma quantizer itself
//! (`nc_encoder::error_gap_offset`, measured by
//! `nc_encoder::FrameContext::chroma_error_ratio`): a weight only reshuffles decisions at
//! a fixed chroma step, while the step sets what chroma costs. Pan clips (chroma
//! 17 dB cleaner than luma) gain from a finer chroma step, `bodycam_airport`
//! (4 dB) from a coarser one.

use crate::block_coder::pixel_step;
use crate::transform::PlaneQindex;
use nc_common::detmath::DetMath;

/// The weight's controls (registered parameters).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ChromaWeight {
    /// Multiplier on the weight (`av2.chroma_distortion_weight`).
    pub scale: f32,
    /// The weight follows the chroma step (`av2.chroma_rd_by_step`).
    pub by_step: bool,
    /// The weight follows the previous frame's luma/chroma error ratio
    /// times this gain, in place of the step (`av2.chroma_weight_adapt`; 0
    /// off), once a ratio has been measured.
    pub adapt_gain: f32,
}

impl ChromaWeight {
    /// The squared luma/chroma step ratio alone: the engine chroma policy's
    /// weight (`nc_encoder::chroma_policy`) before its adaptive gain.
    pub(crate) const BY_STEP: Self = Self {
        scale: 1.0,
        by_step: true,
        adapt_gain: 0.0,
    };

    /// The weight in a frame quantized at `qindex` whose last measured
    /// luma/chroma error ratio is `error_ratio`, times `scale`. Without
    /// feedback it is the fixed weight: the squared step ratio with
    /// `by_step`, else 1. With feedback the adaptive weight never falls
    /// below that fixed weight ([`nc_encoder::floored_adaptive_error_weight`]).
    pub(crate) fn of(self, qindex: PlaneQindex, error_ratio: Option<f64>) -> f64 {
        let fixed = if self.by_step {
            chroma_step_ratio(qindex).det_powi(-2)
        } else {
            1.0
        };
        let weight = match error_ratio.filter(|_| self.adapt_gain > 0.0) {
            Some(ratio) => nc_encoder::floored_adaptive_error_weight(self.adapt_gain, ratio, fixed),
            None => fixed,
        };
        f64::from(self.scale) * weight
    }
}

/// The chroma AC step over the luma AC step.
pub(crate) fn chroma_step_ratio(qindex: PlaneQindex) -> f64 {
    pixel_step(qindex.chroma.ac) / pixel_step(qindex.luma.ac)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transform::QuantDeltas;

    /// A luma/chroma error ratio far below any floor: chroma error that
    /// the encoder left uncoded on still luma.
    const FROZEN_CHROMA_RATIO: f64 = 0.01;

    fn weight(by_step: bool) -> ChromaWeight {
        ChromaWeight {
            scale: 2.0,
            by_step,
            adapt_gain: nc_encoder::PSNR_YUV_CHROMA_GAIN,
        }
    }

    #[test]
    fn feedback_never_lowers_the_weight_below_the_one_without_it() {
        let qindex = PlaneQindex::new(140, QuantDeltas::NONE);
        for by_step in [false, true] {
            let first_frame = weight(by_step).of(qindex, None);
            let frozen = weight(by_step).of(qindex, Some(FROZEN_CHROMA_RATIO));
            assert_eq!(frozen, first_frame, "by_step {by_step}");
        }
        assert_eq!(weight(false).of(qindex, None), 2.0);
    }
}
