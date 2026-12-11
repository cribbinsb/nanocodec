//! Whether a block's reference is already as good as this frame would make
//! it: the refined half of coding's static decision (the planner's static
//! node, the static skip's offer, the RD split; `nc_encoder::decision::
//! is_static`), read through [`crate::Residual::block_refined`].
//!
//! **The rule** (owner, 2026-12-03: "static skip should only happen on
//! 'fully refined' BG"; "fully refined means it would not be chosen to be
//! improved at the current QP anyway"). A block is refined when the
//! zero-vector luma SAD of every 8x8 cell of it against the RECONSTRUCTION
//! it is predicted from is within what the frame's quantizer leaves
//! anyway: a fraction of the coding's sample step per sample, and on dark
//! cells a fraction of the cell's mean luma ([`RefinedRule::at`]). The SAD holds both the scene's change and the
//! reference's coding error: a still block whose reference was coded
//! coarser than this frame's step is not refined.
//!
//! **The rest of the static decision.** Refined alone tops out near 86-88 %
//! precision against "main coded a zero-vector copy"; the decision adds
//! the left and top neighbours coded as copies and zero analysis vectors
//! (`is_static`, which cites the whole-pool table). Left out on the
//! evidence: the previous frame's co-located copy (lowers precision), an
//! absolute per-sample limit (worse recall at equal loss), the reference's
//! measured coded error (no recall at 0.99 precision in the AV1 fit).
//!
//! **Not the search's bypass.** The motion search keeps the scene's
//! noise-relative static flag (`motion.rs`). With this rule as its bypass
//! the search had no motion evidence beside the step fraction: at 0.3 x
//! step on noisy low-light content the limit reached the clamp's 10 per
//! sample, moving superblocks bypassed with the zero vector (AV1 medium,
//! `frame_cost`: bypass 3.9 -> 38.3 % on `lowlight_bdd100`, luma MSE +5 %;
//! 16 -> 72 % on a dark video call).
//!
//! **Noise floor.** Sensor noise alone never makes a still block
//! "moving": the step term per luma sample is at least the scene's static
//! limit per level sample (the luma term of a dark cell still holds below
//! it, "Dark and low-light content") (`scene_change.rs`: its margin, clamp and the
//! level noise estimate `sigma_L`), read per luma sample. A correlated
//! change (motion) keeps its size through the 2x2 mean, so this floor
//! admits the same motion the scene's rule does; uncorrelated luma noise
//! (sigma `2 sigma_L`, [`crate::noise::LUMA_SIGMA_PER_LEVEL_SIGMA`]) reads
//! `1.128 x 2 sigma_L` a sample, under the floor's `3 x 1.128 sigma_L` by
//! half (an 8x8 SAD of noise varies by about a tenth). Stated in luma
//! noise (`3 x 1.128 x 2 sigma_L`) the floor admitted a pan of 1.8 a
//! sample under noise of sigma 1.4 as refined, the bypassed superblocks
//! fed the noise estimate the pan, and the estimate rose with its own
//! floor (`tests/synthetic.rs` `a_pans_motion_is_not_read_as_noise`). A
//! frame whose step is not known (an analyzer with no encoder) has the
//! noise floor alone.
//!
//! **Why not the scene's static flag** (`81c79b7a3` made it this
//! decision's input). The scene flag has no quantizer term: on AV1 medium
//! it marked a slow clean drone clip 87.8 % static (41.5 % under this
//! rule's v0.12.0 form) and a dense crowd 3.3 % (19.5 %), moving the
//! static share in opposite directions by content; the scene flag stays
//! for the scene's readers (static share, still map, structure, noise).
//!
//! **Dark and low-light content** (owner, 2026-12-04: "isn't it possible
//! to understand why and e.g. consider making it luma level adaptive?").
//! The rule was first a sum over the whole block at 0.3 x step. Recon
//! diagnosis of that form (093f6729e, `decision.refined_skip` on against
//! off, H.264 veryfast, rung 800, 150 frames): the cells the fast path
//! copied that the full path coded added 5.15 % to the luma SSE of
//! `fit_lowlight_pp22_093`, 3.02 % on `lowlight_bdd100`, 2.77 % on
//! `narrator`, 1.22 % on a dark video call, against 0.38 % and 0.08 % on
//! two static clips whose whole-clip SSE fell 3-4 %. Weighted by the error
//! they kept, the costly copies were textured (sd 19-29) with one hot 4x4
//! (worst 4x4 16-26 a sample under a block mean of 5-6: the block sum hid
//! it), their change mostly a coherent shift (|mean difference| / SAD 0.6
//! to 0.9 against 0.2-0.4 on the static clips: exposure and gain
//! changes), on cells of mean luma 30-60 where a coarse step (QP 34-42)
//! allowed 8-10 a sample: as much as a quarter of the cell's level, which
//! the contrast-normalised metrics (MS-SSIM, VMAF) and PSNR-Y all
//! charge. Not persistence: the costly copies ran 2-3 frames (median),
//! the harmless static ones 8-12. Hence every 8x8 cell is tested (the
//! analysis' own SADs, no sum) and held to at most a fraction of its own
//! mean luma (the analysis' cell sums), [`REFINED_LUMA_FRACTION`].
//!
//! **Coherent drift** (2026-12-04). The SAD alone cannot tell noise from a
//! small coherent change: a smooth gradient panning a sample a frame left
//! every 8x8 cell under the SAD limit (~4.8 a sample at QP 28) while the
//! copies drifted 2-4 a sample from the source (luma SSE 3.1x with the
//! fast path on, `refined_fast_path.rs`), and the costly dark copies were
//! mostly coherent shifts (|mean difference| / SAD 0.6-0.9 against 0.2-0.4
//! on static clips). The pre-analysis measures each cell's signed change
//! (source sum less reference sum) in its SAD pass; a cell is refined only
//! if `|diff|` is also within [`REFINED_DRIFT_FRACTION`] of its limit. A
//! bound relative to the limit, not to the SAD: a ratio `|diff| / SAD`
//! would reject a clean static cell whose small change is mostly a DC
//! offset of the reference's coding, which the full path also leaves.
//!
//! **History.** v0.12.0 had this rule on AV1 fast and medium alone, inside
//! the pre-analysis static flag (`analysis.recon_static_step` 0.15,
//! adopted on a screen: AV1 medium -0.71 [-1.19, -0.22], 2026-12-01). Its
//! measured reference-error correction never entered the static flag (it
//! fed the scene readers), so it has no part here.

use crate::noise::MEAN_ABS_DIFF_PER_SIGMA;
use crate::preanalysis::BLOCK;
use crate::scene_change::{STATIC_MAX_PER_SAMPLE, STATIC_MIN_PER_SAMPLE, STATIC_NOISE_MARGIN};

/// Luma samples of an 8x8 analysis block.
const BLOCK_SAMPLES: f32 = (BLOCK * BLOCK) as f32;

/// The fraction of the frame's sample step a refined block's zero-vector
/// SAD per luma sample may reach, on every frame (`analysis.refined_step`).
/// Whole-pool H.264 skip records (162 clips, medium, rungs 300 and 800,
/// 16x16 blocks; truth: main's full path coded a zero-vector zero-residual
/// copy; `~/nanocodec-data/scratch/static-rule/grid.py`), with the static
/// decision's other tests (codec skip vector zero, analysis vector zero,
/// left and top coded as copies), referenced frames: 0.1 x step calls 22.2 %
/// of the area at J loss 0.002 %, 0.2 x 29.6 % at 0.028 %, 0.3 x 30.8 % at
/// 0.041 % (0.040 / 0.042 % on the two family halves), 0.4 x 30.9 % at
/// 0.044 %: the widest value under the owner's bar (mistakes cost nothing
/// measurable, about 0.05 % J). On unreferenced frames recall stops rising
/// at 0.15 x (J loss under 0.008 % at any value), so one fraction serves
/// every frame. The noise floor does not bind: the level noise estimate is
/// near zero on most of the pool, under the clamp's 1 per sample. A
/// registered parameter, re-fitted by the refit runner.
pub const REFINED_STEP_FRACTION: f32 = 0.3;

/// The fraction of a cell's mean luma its zero-vector SAD per luma sample
/// may reach (`analysis.refined_luma`; 0 = no luma term): the dark half of
/// the refined rule (module docs, "Dark and low-light content").
/// `frame_cost`-style recon diagnosis of 093f6729e, H.264 veryfast and
/// medium, rungs 300 and 800, cells the fast path copied that the full
/// path coded (the luma SSE they add, % of the clip's), with every 8x8 cell
/// held to min(0.3 x step, c x mean): c 0.06 / 0.08 / 0.1 / 0.12 / 0.15 /
/// none: `fit_lowlight_pp22_093` (800, veryfast) +0.02 / +0.05 / +0.11 /
/// +0.20 / +0.39 / +1.34 % (block sum +5.15 %); `lowlight_bdd100` -0.06 /
/// -0.06 / -0.01 / +0.08 / +0.26 / +0.97 % (+3.02 %); the static clips
/// (`otw283`, `meva_hospital`) unchanged from no luma term at c >= 0.08,
/// so bright static background keeps its fast path. 0.1: the widest value
/// that takes the low-light clips' loss under 0.15 % of their luma SSE.
pub const REFINED_LUMA_FRACTION: f32 = 0.1;

/// The fraction of a cell's refined limit its signed zero-vector change
/// (source sum less reference sum, [`crate::PreAnalysis`]'s
/// `reference_sum_diffs`) may reach (`analysis.refined_drift`; 1 = no
/// drift term: `|diff|` never exceeds the SAD). The coherent half of the
/// rule (module docs, "Coherent drift"). A third of the limit: at H.264
/// QP 28 (step 16, a limit of 4.8 a sample) a smooth pan's change of 2-4
/// a sample, `|diff|` at least 15/16 of its SAD, is over it (1.6 a sample),
/// while noise, `|diff|` under a sixteenth of its SAD, passes at any SAD
/// within the limit, and so does a static cell whose change is a third
/// coherent (|mean difference| / SAD 0.2-0.4 on the static clips, "Dark and
/// low-light content"). A registered parameter, re-fitted by the refit
/// runner.
pub const REFINED_DRIFT_FRACTION: f32 = 0.33;

/// A frame's refined rule: the step fraction, the luma fraction and the
/// noise floor, which give a limit at any step ([`RefinedRule::at`]).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RefinedRule {
    /// The fraction of the step a refined block's change per luma sample
    /// may reach.
    fraction: f32,
    /// The fraction of a cell's mean luma its change per luma sample may
    /// reach (0: none).
    luma_fraction: f32,
    /// The noise floor per luma sample: the scene's static limit for the
    /// source's noise (it lifts the step term, never the luma term).
    noise_floor: f32,
    /// The fraction of the cell's limit its signed change may reach.
    drift_fraction: f32,
}

impl RefinedRule {
    /// The rule of a frame whose source's level noise sigma is
    /// `noise_sigma`, `fraction` of the step and `luma_fraction` of the
    /// cell's mean luma per luma sample, the signed change within
    /// `drift_fraction` of that limit.
    #[must_use]
    pub fn new(fraction: f32, luma_fraction: f32, drift_fraction: f32, noise_sigma: f32) -> Self {
        // The scene's static limit per level sample, read per luma sample
        // (module docs, "Noise floor").
        let noise_floor = STATIC_NOISE_MARGIN * MEAN_ABS_DIFF_PER_SIGMA * noise_sigma;
        Self {
            fraction,
            luma_fraction,
            noise_floor,
            drift_fraction,
        }
    }

    /// The limit at sample step `step` (0 when not known: the noise floor
    /// alone). Every term shares the scene rule's clamp per sample: a
    /// textured block moving by a sample must not pass however coarse the
    /// step, and no cell is held under one level a sample.
    #[must_use]
    pub fn at(self, step: f32) -> RefinedLimit {
        let clamp = |per_sample: f32| {
            // At most STATIC_MAX_PER_SAMPLE x 64 = 640: fits u16.
            (per_sample.clamp(STATIC_MIN_PER_SAMPLE, STATIC_MAX_PER_SAMPLE) * BLOCK_SAMPLES) as u16
        };
        // The luma term in the cell's sample sum: 64 x mean x fraction is
        // sum x fraction, in 1/256 steps (0.1 is 26/256 = 0.1016).
        let luma_per_sum = (self.luma_fraction * f32::from(LUMA_ONE)).round() as u16;
        RefinedLimit {
            step: clamp((self.fraction * step).max(self.noise_floor)),
            // The luma term holds below the noise floor: on dark, noisy
            // content (low light) the floor reached 6.8 a sample at
            // sigma_L 2, twice the luma term at mean luma 30, and would
            // have admitted a coherent gain change of 4 a sample (review,
            // 2026-12-04). One level a sample is the least limit.
            floor: clamp(0.0),
            luma_per_sum: if luma_per_sum == 0 {
                LUMA_OFF
            } else {
                luma_per_sum
            },
            drift_per_limit: (self.drift_fraction.clamp(0.0, 1.0) * f32::from(LUMA_ONE)).round()
                as u16,
        }
    }
}

/// One in the luma fraction's fixed point (1/256 steps).
const LUMA_ONE: u16 = 256;
/// The luma fraction's fixed point with no luma term: the cell's sum x
/// this exceeds any step limit.
const LUMA_OFF: u16 = u16::MAX;

/// The largest zero-vector luma SAD of a refined 8x8 cell at one step:
/// `max(one level a sample, min(step and noise floor, luma fraction x the
/// cell's sample sum))`, and the largest signed change: a fraction of that.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RefinedLimit {
    /// The step term (with the noise floor), an 8x8 SAD.
    step: u16,
    /// The least limit, an 8x8 SAD: one level a sample.
    floor: u16,
    /// The luma fraction in 1/256 steps ([`LUMA_OFF`]: none).
    luma_per_sum: u16,
    /// The drift fraction of the limit in 1/256 steps (256: no drift term).
    drift_per_limit: u16,
}

impl RefinedLimit {
    /// Whether an 8x8 cell of zero-vector luma SAD `sad`, source sample
    /// sum `sum` and signed change `diff` (source sum less reference sum)
    /// is refined.
    #[inline]
    #[must_use]
    pub fn admits(self, sad: u16, sum: u16, diff: i16) -> bool {
        // sum <= 16,320 and the fraction <= 65,535: the product fits u32.
        let luma = (u32::from(sum) * u32::from(self.luma_per_sum)) >> LUMA_ONE.trailing_zeros();
        let limit = luma.min(u32::from(self.step)).max(u32::from(self.floor));
        // |diff| <= 16,320 and the limit <= 640 x 256: both products fit u32.
        let drift = u32::from(diff.unsigned_abs()) << LUMA_ONE.trailing_zeros();
        // Both tests always (`&`): branch-free in a row's pass.
        (u32::from(sad) <= limit) & (drift <= limit * u32::from(self.drift_per_limit))
    }

    /// This limit without its drift term: the SAD and luma terms alone,
    /// a necessary condition of [`Self::admits`] (a cell it refuses the
    /// whole limit refuses too), tested before any signed change is
    /// measured.
    #[must_use]
    pub const fn without_drift(self) -> Self {
        Self {
            drift_per_limit: LUMA_ONE,
            ..self
        }
    }

    /// Whether the signed change is bounded below the SAD (a drift
    /// fraction under 1): only then does a cell need it measured.
    #[must_use]
    pub const fn bounds_drift(self) -> bool {
        self.drift_per_limit < LUMA_ONE
    }

    /// The step term, an 8x8 SAD: no cell above it is refined, whatever
    /// its luma.
    #[must_use]
    pub const fn step_sad(self) -> u16 {
        self.step
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_step_term_rules_above_the_noise_floor() {
        // 0.15 x a step of 40 = 6 per sample, over a clean source's floor.
        let limit = RefinedRule::new(0.15, 0.0, 1.0, 0.0).at(40.0);
        assert_eq!(limit.step_sad(), 6 * 64);
        assert!(limit.admits(384, 255 * 64, 0) && !limit.admits(385, 255 * 64, 0));
    }

    #[test]
    fn noise_alone_never_makes_a_still_block_moving() {
        // An unknown step leaves the noise floor: sigma_L 1.0 gives the
        // scene's limit, 3 x 1.128 = 3.384 per sample.
        let limit = RefinedRule::new(0.15, 0.0, 1.0, 1.0).at(0.0);
        assert_eq!(limit.step_sad(), (3.384f32 * 64.0) as u16);
        assert!(limit.admits(216, 100 * 64, 0) && !limit.admits(217, 100 * 64, 0));
        // A black cell is held to one level a sample, not to zero.
        let dark = RefinedRule::new(0.15, 0.1, 1.0, 1.0).at(0.0);
        assert!(dark.admits(64, 0, 0) && !dark.admits(65, 0, 0));
    }

    #[test]
    fn the_clamp_bounds_both_terms() {
        assert_eq!(RefinedRule::new(0.15, 0.0, 1.0, 0.0).at(0.0).step_sad(), 64);
        assert_eq!(
            RefinedRule::new(0.15, 0.0, 1.0, 0.0).at(1000.0).step_sad(),
            640
        );
    }

    #[test]
    fn noise_does_not_lift_a_dark_cell_over_its_luma() {
        // Low light: mean luma 30, level noise sigma 2 (a floor of 6.8 a
        // sample), a coarse step: a coherent gain change of 4 a sample
        // (SAD 256) is over the luma term's 3 a sample (195) and not
        // refined.
        let limit = RefinedRule::new(0.3, 0.1, 1.0, 2.0).at(40.0);
        assert!(!limit.admits(256, 30 * 64, 0));
        assert!(limit.admits(195, 30 * 64, 0));
    }

    #[test]
    fn a_dark_cell_is_held_to_its_luma() {
        // Step term 10 a sample; at mean luma 30 the luma term is 3 a sample
        // (0.1016 x 30 x 64 = 195 of SAD), at mean 200 the step term rules.
        let limit = RefinedRule::new(0.3, 0.1, 1.0, 0.0).at(40.0);
        assert!(limit.admits(195, 30 * 64, 0) && !limit.admits(196, 30 * 64, 0));
        assert!(limit.admits(640, 200 * 64, 0) && !limit.admits(641, 200 * 64, 0));
        // Without the luma term the step term alone.
        let flat = RefinedRule::new(0.3, 0.0, 1.0, 0.0).at(40.0);
        assert!(flat.admits(640, 30 * 64, 0));
    }

    #[test]
    fn a_coherent_drift_is_not_refined() {
        // A smooth pan at QP 28 (step 16, a limit of 4.8 a sample, 307 of
        // SAD): a drift of 2 a sample (SAD 128, |diff| 128) is under the SAD
        // limit but over a third of it (102); noise of the same SAD whose
        // signed sum is small passes; at 1 the drift term is off.
        let limit = RefinedRule::new(0.3, 0.1, 0.33, 0.0).at(16.0);
        assert!(!limit.admits(128, 100 * 64, 128) && !limit.admits(128, 100 * 64, -128));
        assert!(limit.admits(128, 100 * 64, 30) && limit.admits(300, 100 * 64, -100));
        assert!(
            RefinedRule::new(0.3, 0.1, 1.0, 0.0)
                .at(16.0)
                .admits(128, 100 * 64, 128)
        );
        // Only a bound under 1 needs the signed change measured.
        assert!(limit.bounds_drift());
        assert!(!RefinedRule::new(0.3, 0.1, 1.0, 0.0).at(16.0).bounds_drift());
    }
}
