//! Early skip (`early_skip.*`): code an inter leaf in the codec's skip mode
//! before any mode decision when the skip candidate already predicts it.
//!
//! Most blocks of a low-rate inter frame end up coded as skip, yet each
//! one first pays for candidate ranking, sub-sample refinement and the
//! intra test (H.264 Fastest on the Jetson: 559 cycles per macroblock in
//! the decision against x264 ultrafast's 9, `docs/handoff/h264-fastest.md`).
//! Real-time encoders test the skip candidate first (x264's
//! `x264_macroblock_probe_pskip`, openh264's `WelsMdInterJudgePskip`, Thor's
//! early skip): if its residual would quantise to nothing, the block is
//! coded as skip and nothing else is tried.
//!
//! Here the engine offers every inter leaf up to `early_skip.max_log2` to
//! [`CodecBackend::try_early_skip`], which predicts the block with the
//! codec's own skip candidate (H.264 `P_Skip` with its predicted vector;
//! HEVC merge candidate 0), applies the pre-transform zero test
//! (`zero_residual.rs`) to every plane with its quantisers' zero limits
//! times `early_skip.bound_scale`, and on success writes the reconstruction.
//!
//! What it skips, and why it is not free: an accepted block skips
//! candidate ranking, sub-sample refinement, the intra test and (H.264) the
//! partition search. Its residual would quantise to (nearly) nothing, but
//! at coarse quantisers that does not mean the full decision would choose
//! skip: a better vector costs a few bits and predicts clearly better.
//! [`EarlySkipTest::agrees`] therefore requires the skip vector to lie
//! within `early_skip.max_search_deviation` samples of the motion search's
//! vector. Tried only after the static skip declines; never for blocks
//! coded finer than the frame quantizer (they may code a residual the frame
//! quantizer would not, and the reuse term refines static blocks that way),
//! under intra refresh (the skip vector must respect the clean window) or
//! with random decisions on.
//!
//! Measured (2026-11-11, x86 callgrind, 30 f CBR 600 crowd / bodycam /
//! lowlight 720p; 900 f single-key CBR 600 PSNR-YUV per third; pool L1):
//! H.264 Fastest, defaults: instructions -7.5 / -4.9 / -4.2%, long runs
//! `crowd_mot20_02` -0.23 / -0.14 / -0.08 dB, `pan_bdd` -0.18 / -0.15 /
//! -0.24 dB, chirla ±0.1 (no creep); L1 `J_real` +0.60% at k 0.6 (quality
//! about +3.9%, crowd +8.8%, lowlight +6.4%: guards). Without the vector
//! check -12% instructions but `pan_bdd` -0.6 to -0.9 dB; bound scale 0.5
//! or deviation 0 keep quality and lose the speed (the test costs about
//! what the few accepted blocks save). H.264 Faster -5 / -11 / -14%,
//! Default -2 / -8 / -4% without the vector check. HEVC Faster +3 to +7%
//! instructions (merge list, interpolation and zero test per attempt cost
//! more than the already cheap merge path saves), HEVC Default ±0.5%. So
//! H.264 now accepts only proven or exactly-zero residuals (two stages,
//! `early_skip.filter_scale`): Fastest / Faster -3..+3% instructions at
//! filter 1, slower above (the exact transform costs 5.5k instructions a
//! macroblock); Default filter 2 -2.3 / -6.3 / -4.0% but L1 `J_real`
//! +0.79% [+0.08, +1.64] at k 0.1 (crowd +4.0%: the skip vector, not the
//! residual, costs the quality). So it ships off in every preset
//! (`docs/handoff/early-skip.md`).

use crate::mv::{MV_UNITS_PER_SAMPLE, Mv};
use crate::params::{EarlySkipParams, ParamOverrides};
use crate::partition::Block;

/// The early-skip settings of an encoder, when the test is on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct EarlySkip {
    /// Multiple of the zero limits the skip residual must stay within.
    bound_scale: f32,
    /// Exact-test backends' filter bound ([`EarlySkipTest::filter_scale`]).
    filter_scale: f32,
    /// log2 of the largest leaf side offered the test.
    max_log2: u8,
    /// Largest per-component distance of the skip vector from the motion
    /// search's vector, in vector units.
    max_deviation: i32,
}

/// What a backend's early-skip test ([`crate::CodecBackend::try_early_skip`])
/// checks its skip candidate against.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EarlySkipTest {
    /// Multiple of the codec's zero limits the residual must stay within
    /// (backends whose test is a bound, HEVC).
    pub limit_scale: f32,
    /// Multiple of the codec's zero-proof bounds above which a cheap filter
    /// rejects the candidate before an exact test (H.264): it only sets how
    /// many candidates reach the exact test, never what is accepted.
    pub filter_scale: f32,
    /// The motion search's whole-sample vector for the block.
    search_mv: Mv,
    /// Largest per-component distance of the skip vector from `search_mv`.
    max_deviation: i32,
}

impl EarlySkipTest {
    /// Whether skip vector `skip` agrees with the motion search: a skip
    /// vector far from the search's vector predicts within the zero limits
    /// only because the coarse quantiser hides the difference, and the full
    /// decision would find the better vector (H.264 Fastest, `pan_bdd` 900
    /// frames CBR 600: -0.6 to -0.9 dB PSNR-YUV without this check). Test it
    /// first: it costs no prediction.
    #[must_use]
    pub fn agrees(&self, skip: Mv) -> bool {
        let dx = (i32::from(skip.x) - i32::from(self.search_mv.x)).abs();
        let dy = (i32::from(skip.y) - i32::from(self.search_mv.y)).abs();
        dx.max(dy) <= self.max_deviation
    }
}

impl EarlySkip {
    /// The settings `params` select, or `None` when early skip is off.
    pub(crate) fn new(params: &ParamOverrides) -> Option<Self> {
        let p = EarlySkipParams::from_overrides(params);
        (p.enable >= 0.5).then(|| Self {
            bound_scale: p.bound_scale,
            filter_scale: p.filter_scale,
            max_log2: p.max_log2.round() as u8,
            max_deviation: (p.max_search_deviation * MV_UNITS_PER_SAMPLE as f32).round() as i32,
        })
    }

    /// Whether leaf `node` is offered the test.
    pub(crate) fn offers(&self, node: &Block) -> bool {
        node.log2_size() <= self.max_log2
    }

    /// The test of a block whose motion-search vector is `search_mv`.
    pub(crate) fn test(&self, search_mv: Mv) -> EarlySkipTest {
        EarlySkipTest {
            limit_scale: self.bound_scale,
            filter_scale: self.filter_scale,
            search_mv,
            max_deviation: self.max_deviation,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default_and_capped_by_size() {
        assert!(EarlySkip::new(&ParamOverrides::default()).is_none());
        let mut params = ParamOverrides::default();
        params.set("early_skip.enable", 1.0);
        params.set("early_skip.max_log2", 4.0);
        let early = EarlySkip::new(&params).expect("enabled");
        assert!(early.offers(&Block::square(0, 0, 4)));
        assert!(!early.offers(&Block::square(0, 0, 5)));
        let test = early.test(Mv::from_full_pel(2, 0));
        assert!(test.agrees(Mv::from_full_pel(3, -1)));
        assert!(!test.agrees(Mv::from_full_pel(4, 0)));
    }
}
