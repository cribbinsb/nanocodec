//! The lighter search of the picture between two anchors
//! (`structure.delay_frames`, `decision.between_light`), one rule for every codec
//! and preset.
//!
//! **What it skips.** The sub-sample refinement of the best predicted vector, the
//! whole-sample probe around it, the exact prediction of candidates the bilinear
//! ranking already places behind, the refinement of vectors whose residual is
//! small, and 8x8 blocks except where the four quarters of a 16x16 move apart and
//! predict clearly better so. Also the walk around the ranking's winner. A preset
//! that is already lighter keeps its value.
//!
//! A preset's fine-floor gate (`fine_floor.rs`) stays on and raises this floor in
//! turn, so where it closes (a moving camera) the smallest block is 32x32, not
//! 16x16. That is part of the measured effect below, and of much of the saving on
//! moving clips: with the gate off in these pictures, three of them took 4 to 20 %
//! more instructions (the J of that variant was not measured).
//!
//! **Why it is safe.** Nothing predicts from the picture, so an error stays in it.
//! It is coded at a coarse quantizer from two references one interval away, and
//! its pair candidates (merged and searched) average two vectors, which hides
//! part of either's error. They, and the following reference, are all still
//! tried: leaving the following reference out lost 2 % (HEVC) and 4 % (AV1), and
//! accepting a good merged pair with no other trial lost more than it saved.
//! Refining the following reference's vector only where it already leads lost 0.3 to
//! 1.1 % J for 1.1 to 2.3 % of the instructions: worse or level in each of six codecs.
//! A flat ban on 8x8 blocks lost 3 % where people move close to the camera.
//!
//! **Effect** (medium, strict CBR, 24 unused clips at 4 rates, first 31 frames
//! left out; instructions of the inter pictures over 12 of them): HEVC
//! instructions -7.5 %, J +0.60 % +- 0.52; AV1 -6.2 %, J +0.48 % +- 0.46
//! (docs/handoff/reordered-pairs.md "Cost of the pictures").
//!
//! No winner walk, measured later (medium, 16 unused clips, whole streams): H.264
//! instructions -1.5 %, J -0.05 % +- 0.59; VP9 -0.2 %, -0.08 % +- 0.19. The other
//! codecs do not walk at medium. Not measured in the slower presets it also changes:
//! H.264 slow, VP9 slow and slower, AV1, AV2 and HEVC slower, HEVC and VVC veryslow.
//!
//! SVT-AV1 also searches its top-layer pictures more lightly
//! (`enc_mode_config.c`); the choice of cuts here is our own measurement.

use crate::params::{DecisionParams, PlannerParams};

/// A candidate's exact prediction is made only where its bilinear cost is within
/// this multiple of the best (`decision.exact_rank_margin`).
const RANK_MARGIN: f32 = 1.1;

/// Vectors are refined to sub-sample precision only above this residual variance
/// per sample, in λ (`decision.codec_subpel_seed_lambdas`).
const REFINE_GATE_LAMBDAS: f32 = 0.1;

/// The smallest block, 16x16, below which only parted motion opens 8x8
/// (`planner.inter_min_log2`).
const FLOOR_LOG2: f32 = 4.0;

/// Whole samples two quarters' vectors differ by to open the floor
/// (`planner.inter_floor_motion_gate`).
const FLOOR_MOTION_GATE: f32 = 1.0;

/// The quarters' own match against the block's that opens the floor
/// (`planner.inter_floor_sad_ratio`).
const FLOOR_SAD_RATIO: f32 = 0.9;

/// Set the lighter search in the picture's `decision` and `planner` parameters
/// (module docs).
pub(crate) fn lighten(decision: &mut DecisionParams, planner: &mut PlannerParams) {
    if decision.between_light < 0.5 {
        return;
    }
    decision.refine_cheap_vector = 0.0;
    decision.codec_fullpel_probe = 0.0;
    decision.winner_walk_steps = 0.0;
    decision.codec_subpel_seed_lambdas =
        decision.codec_subpel_seed_lambdas.max(REFINE_GATE_LAMBDAS);
    // 0: no pruning.
    if decision.exact_rank_margin <= 0.0 || decision.exact_rank_margin > RANK_MARGIN {
        decision.exact_rank_margin = RANK_MARGIN;
    }
    if planner.inter_min_log2 < FLOOR_LOG2 {
        planner.inter_min_log2 = FLOOR_LOG2;
        planner.inter_floor_motion_gate = FLOOR_MOTION_GATE;
        planner.inter_floor_sad_ratio = FLOOR_SAD_RATIO;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::ParamOverrides;

    fn lightened(set: &[(&str, f32)]) -> (DecisionParams, PlannerParams) {
        let mut overrides = ParamOverrides::default();
        for &(name, value) in set {
            overrides.set(name, value);
        }
        let mut decision = DecisionParams::from_overrides(&overrides);
        let mut planner = PlannerParams::from_overrides(&overrides);
        lighten(&mut decision, &mut planner);
        (decision, planner)
    }

    #[test]
    fn a_lighter_preset_keeps_its_values() {
        let (decision, planner) = lightened(&[
            ("decision.exact_rank_margin", 1.0),
            ("decision.codec_subpel_seed_lambdas", 0.5),
            ("planner.inter_min_log2", 5.0),
        ]);
        assert_eq!(decision.exact_rank_margin, 1.0);
        assert_eq!(decision.codec_subpel_seed_lambdas, 0.5);
        assert_eq!(planner.inter_min_log2, 5.0);
        assert_eq!(planner.inter_floor_motion_gate, 0.0);
    }

    #[test]
    fn it_is_off_at_zero() {
        let (decision, planner) = lightened(&[
            ("decision.between_light", 0.0),
            ("planner.inter_min_log2", 3.0),
        ]);
        assert_eq!(decision.exact_rank_margin, 0.0);
        assert_eq!(planner.inter_min_log2, 3.0);
        let (decision, planner) = lightened(&[
            ("planner.inter_min_log2", 3.0),
            ("decision.winner_walk_steps", 2.0),
        ]);
        assert_eq!(decision.exact_rank_margin, RANK_MARGIN);
        assert_eq!(decision.winner_walk_steps, 0.0);
        assert_eq!(planner.inter_min_log2, FLOOR_LOG2);
    }
}
