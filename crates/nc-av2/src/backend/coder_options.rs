//! What the current frame's settings ask of its block coder.

use super::{Av2Backend, SMOOTH_CANDIDATE, cfl_search, flex_mv_search, frame_qm_levels};
use crate::block_coder::{CoderOptions, EstimateModels, FilterSearch, SplitPolicy};
use crate::pre_tx_skip::PreTxSkip;

impl Av2Backend {
    /// The block coder's options for the frame `begin_frame` set up.
    pub(super) fn coder_options(&self) -> CoderOptions {
        let policy = |value: f32| match value.round() as u8 {
            0 => SplitPolicy::Never,
            1 => SplitPolicy::RateDistortion,
            _ => SplitPolicy::Always,
        };
        let (split, intra_split, intra_type_retry) = if self.key {
            let split = policy(self.params.tx_split);
            (split, split, true)
        } else {
            (
                policy(self.params.p_tx_split),
                policy(self.params.p_intra_tx_split),
                self.params.p_intra_type_retry >= 0.5,
            )
        };
        let qm_levels = frame_qm_levels(self.qindex, &self.params);
        CoderOptions {
            adaptive_cdf: self.params.cdf_adaptation >= 0.5,
            split,
            intra_split,
            intra_type_retry,
            cfl: cfl_search(&self.params),
            estimates: if self.params.coeff_rate_model >= 0.5 {
                EstimateModels::Modelled
            } else {
                EstimateModels::Frozen
            },
            // Planned past qindex 255 (`FramePlan::lambda_scale`): λ follows
            // the planned step, and residual is thinned and proven zero
            // against it (√ of the λ scale times the coded step), as HEVC.
            lambda_per_step_squared: f64::from(self.params.lambda_per_step_squared)
                * f64::from(self.lambda_scale),
            headroom_step: self.lambda_scale.sqrt(),
            rounding: self.rounding(),
            quant_deltas: self.quant_deltas,
            qm_levels,
            delta_q: self.frame_delta_q().is_some(),
            filter: self.frame_filter,
            skip_mode: self
                .skip_mode_enabled()
                .then(|| self.params.skip_mode_candidates.round() as usize),
            compound: self.averages_references(),
            filter_search: FilterSearch {
                candidates: self.switchable_candidates().unwrap_or(&SMOOTH_CANDIDATE),
                max_gain: f64::from(self.gates.interp_search_max_gain),
                psy_strength: self.psy_strength,
            },
            intra: self.intra_search(),
            inter_split_min_nonzero: self.params.inter_split_min_nonzero.round() as usize,
            cdef: self.cdef_mode(),
            ccso: self.sequence.ccso,
            intra_tools: self.sequence.intra_tools,
            tx_set: self.tx_set,
            levels: self.level_coding(),
            tcq_prune_bits: (self.params.tcq_prune_bits > 0.0)
                .then_some(self.params.tcq_prune_bits),
            trim: self.trim_options(),
            trellis: self.trellis.filter(|t| t.covers(self.key)).map(|mut t| {
                t.lambda_scale = t.lambda_scale_for(self.key);
                t
            }),
            pre_tx_skip: (self.params.pre_tx_skip >= 0.5).then_some(PreTxSkip {
                energy: self.params.pre_tx_skip_energy,
                score: self.params.pre_tx_skip_score,
                texture_scale: self.params.pre_tx_texture_scale,
                luma_dominant: self.params.pre_tx_luma_dominant >= 0.5,
            }),
            skip_estimate: (self.params.skip_estimate > 0.0).then_some(self.params.skip_estimate),
            chroma_weight: self.chroma_weight(),
            zero_test_texture_scale: (self.params.zero_test_texture_scale > 0.0)
                .then_some(self.params.zero_test_texture_scale),
            reference_lists: self.sequence.reference_lists,
            flex_mv: flex_mv_search(&self.params, self.sequence.flexible_mv_resolution),
        }
    }
}
