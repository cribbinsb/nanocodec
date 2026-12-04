//! Rate control of spatial streams: per-layer and combined rate-control
//! statistics, reference statistics, each layer's share, the upper layers'
//! budget reallocation and the recode plan.

use super::{SpatialReferenceStats, UpperLayerDone, operating_point_mask};
use crate::backend::{CodecBackend, FramePlan};
use crate::encoder::Encoder;
use crate::encoder::construct::max_quantizer;
use crate::params::RateParams;
use crate::rate_control::{
    LayerShare, RateControlConfig, RateControlError, RateControlStats, RateController, RateModel,
};
use crate::spatial::{CombinedCbrBuffer, ShareRequest, SpatialLayerPlan, split_rate_control};
use nc_analysis::Analyzer;

impl<B: CodecBackend> Encoder<B> {
    /// Per-layer rate-control statistics for `spatial_id` (`0..layers`) when
    /// spatial scalability and CBR rate control are both active.
    #[must_use]
    pub fn layer_rate_control_stats(&self, spatial_id: u8) -> Option<RateControlStats> {
        self.spatial
            .as_ref()
            .and_then(|s| s.layer_rate_control_stats(&self.layer, spatial_id))
    }

    /// Cumulative reference-selection counts summed across all enhancement
    /// spatial layers (`S1`, plus `S2` in 3-layer mode; `None` in single-layer).
    #[must_use]
    pub fn spatial_reference_stats(&self) -> Option<SpatialReferenceStats> {
        let spatial = self.spatial.as_ref()?;
        let steps = usize::from(spatial.config.layers) - 1;
        Some(
            spatial.step_ref_stats[..steps]
                .iter()
                .fold(SpatialReferenceStats::default(), |sum, &step| sum.add(step)),
        )
    }

    /// Cumulative reference-selection counts for enhancement `spatial_id`
    /// (`1` = `S1` from `S0`, `2` = `S2` from `S1`).
    #[must_use]
    pub fn layer_reference_stats(&self, spatial_id: u8) -> Option<SpatialReferenceStats> {
        let spatial = self.spatial.as_ref()?;
        if spatial_id == 0 || spatial_id >= spatial.config.layers {
            return None;
        }
        Some(spatial.step_ref_stats[usize::from(spatial_id - 1)])
    }

    pub(in crate::encoder) fn set_spatial_rate_control(
        &mut self,
        config: RateControlConfig,
    ) -> Result<(), RateControlError> {
        let spatial = self.spatial.as_mut().expect("spatial mode checked");
        let num_layers = spatial.config.layers;
        let budgets = split_rate_control(
            config,
            &spatial.config.layer_rate_shares,
            self.nominal_rate,
            self.config.intra_period,
            spatial.config.enhancement_interval,
            spatial.config.inter_layer,
        )?;
        let rate_params = RateParams::from_overrides(&self.config.params);
        let model = self.backend.rate_model();
        let headroom = (self.rate_steps.len() - self.quantizer_steps.len()) as u32;
        let model = RateModel {
            max_quantizer: model.max_quantizer + headroom,
            ..model
        };
        let clear_enh_loan = spatial.config.inter_layer.active_on_inter_unit()
            && spatial.config.enhancement_interval > 1;
        for (sid, budget) in (0..num_layers).zip(budgets) {
            let clear_loan = sid == 1 && clear_enh_loan;
            let layer = spatial.layer_mut(&mut self.layer, sid);
            if let Some(rc) = layer.rate_control.as_mut() {
                rc.reconfigure(budget.config)?;
            } else {
                let mut rc = RateController::new(
                    budget.config,
                    model,
                    budget.frame_rate,
                    budget.intra_period,
                    self.config.quantizer,
                    self.rate_steps.clone(),
                    layer.width * layer.height,
                    &rate_params,
                    layer.rate_control_ladder,
                )?;
                if clear_loan {
                    rc.clear_key_loan();
                }
                layer.rate_control = Some(rc);
            }
        }
        if let Some(cbr) = spatial.combined_cbr.as_mut() {
            cbr.reconfigure(config);
        } else {
            spatial.combined_cbr = Some(
                CombinedCbrBuffer::with_share_caps(
                    config,
                    self.nominal_rate,
                    &spatial.config.layer_rate_shares,
                )
                .with_inter_layer(spatial.config.inter_layer),
            );
        }
        spatial.rate_config = Some(config);
        self.backend.set_rate_control_enabled(true);
        Ok(())
    }

    pub(in crate::encoder) fn disable_spatial_rate_control(&mut self) {
        if let Some(spatial) = self.spatial.as_mut() {
            for sid in 0..spatial.config.layers {
                spatial.layer_mut(&mut self.layer, sid).rate_control = None;
            }
            spatial.combined_cbr = None;
            spatial.rate_config = None;
        }
        self.backend.set_rate_control_enabled(false);
    }

    /// Budget an enhancement layer before coding it: returns its step's
    /// previous reference statistics, its nominal inter budget (when a layer
    /// above codes in this inter unit) and the bits reallocated to it so far.
    ///
    /// In 3-layer mode when S1 (`sid == 1`) codes with S2 (`has_coded_upper`)
    /// on an inter TU, incoming unspent S0 bits `u0` are split between S1
    /// (`r1`) and a direct carry to S2 (`u0 - r1`) before S1 selects its
    /// quantizer.
    pub(super) fn prepare_upper_layer_budget(
        &mut self,
        layer_plan: &SpatialLayerPlan,
        layer_reset: bool,
        has_coded_upper: bool,
        analyzer: Option<&Analyzer>,
    ) -> (SpatialReferenceStats, f64, f64) {
        let sid = layer_plan.spatial_id;
        let step = usize::from(sid - 1);
        let s1_static = analyzer
            .and_then(Analyzer::analysis)
            // Scene: how much of the lower layer's picture is static?
            .and_then(|a| a.scene().static_share())
            .unwrap_or(0.0);
        let prev_ref_stats = {
            let spatial = self.spatial.as_mut().expect("spatial mode");
            spatial.current_layer_has_coded_upper = has_coded_upper;
            if sid == 1
                && has_coded_upper
                && !layer_reset
                && spatial.current_tu_reallocated_bits > 0.0
            {
                let s2_inter = spatial
                    .layer(&self.layer, 2)
                    .rate_control
                    .as_ref()
                    .and_then(RateController::inter_level);
                if let Some(cbr) = spatial.combined_cbr.as_ref() {
                    let (r1, carry_s2) = cbr.split_s0_reallocation_for_s1(
                        spatial.current_tu_reallocated_bits,
                        s1_static,
                        self.layer.width * self.layer.height,
                        s2_inter,
                    );
                    spatial.current_tu_reallocated_bits = r1;
                    spatial.current_tu_carry_to_s2 = carry_s2;
                }
            }
            spatial.coding_inter_layer_step = (layer_plan.predicts_from_lower
                && layer_plan.references.secondary.is_some())
            .then_some(step);
            spatial.step_ref_stats[step]
        };
        let nominal_inter_budget = (!layer_reset && has_coded_upper)
            .then(|| {
                self.layer
                    .rate_control
                    .as_ref()
                    .map(RateController::inter_frame_budget)
            })
            .flatten()
            .unwrap_or(0.0);
        let incoming_reallocated = self
            .spatial
            .as_ref()
            .map_or(0.0, |s| s.current_tu_reallocated_bits);
        (prev_ref_stats, nominal_inter_budget, incoming_reallocated)
    }

    pub(super) fn finish_upper_layer_reallocation(
        &mut self,
        done: UpperLayerDone,
    ) -> ((usize, usize), u32) {
        let spatial = self.spatial.as_mut().expect("spatial mode");
        if spatial.coding_inter_layer_step == Some(done.step)
            && let Some(cbr) = spatial.combined_cbr.as_mut()
        {
            let cur = spatial.step_ref_stats[done.step];
            let d_il = cur.inter_layer_area - done.prev_ref_stats.inter_layer_area;
            let d_t = cur.temporal_area - done.prev_ref_stats.temporal_area;
            let d_intra = cur.intra_area - done.prev_ref_stats.intra_area;
            cbr.observe_step_inter_layer_hit_rate(done.step, d_il, d_il + d_t + d_intra);
        }
        spatial.coding_inter_layer_step = None;
        spatial.current_tu_spent_bits = spatial
            .current_tu_spent_bits
            .saturating_add(done.layer_bits);
        spatial.last_layer_quantizer[usize::from(done.sid)] = done.layer_quantizer;
        if done.has_coded_upper
            && !done.layer_reset
            && spatial.config.inter_layer.active_on_key_unit()
            && let (Some(cbr), Some(rc)) = (
                spatial.combined_cbr.as_ref(),
                self.layer.rate_control.as_mut(),
            )
        {
            let f1 = cbr.reallocate_unspent_lower_bits(
                done.sid,
                done.nominal_inter_budget,
                done.incoming_reallocated,
                done.layer_bits,
            );
            rc.forfeit_unspent_inter_bits(f1);
            spatial.current_tu_reallocated_bits = spatial.current_tu_carry_to_s2 + f1;
            spatial.current_tu_carry_to_s2 = 0.0;
        } else {
            spatial.current_tu_reallocated_bits = 0.0;
        }
        (
            spatial.config.layer_sizes[usize::from(done.sid)],
            operating_point_mask(&spatial.config, done.sid, done.temporal_id),
        )
    }

    /// The active layer's share of this temporal unit, from the combined
    /// buffer ([`CombinedCbrBuffer::plan_share`]); the whole budget without
    /// rate control.
    pub(super) fn layer_share(
        &self,
        layer_index: u64,
        rc_key: bool,
        from_lower_key: bool,
        pre: Option<&nc_analysis::preanalysis::PreAnalysis>,
    ) -> LayerShare {
        let spatial = self.spatial.as_ref().expect("spatial mode");
        let Some(cbr) = spatial.combined_cbr.as_ref() else {
            return LayerShare::WHOLE;
        };
        if self.layer.rate_control.is_none() {
            return LayerShare::WHOLE;
        }
        let sid = spatial.active_spatial_id;
        let ceiling = spatial.recode_ceiling();
        let upper_inter_level = (sid + 1 < spatial.config.layers)
            .then(|| {
                spatial
                    .layer(&self.layer, sid + 1)
                    .rate_control
                    .as_ref()
                    .and_then(RateController::inter_level)
            })
            .flatten();
        let lower_quantizer = if from_lower_key {
            spatial.last_layer_quantizer[usize::from(sid - 1)]
        } else {
            spatial.last_layer_quantizer[usize::from(sid)]
        };
        let (w, h) = spatial.config.layer_sizes[usize::from(sid)];
        cbr.plan_share(&ShareRequest {
            spatial_id: sid,
            key: rc_key,
            from_lower_key,
            has_coded_upper_layer: spatial.current_layer_has_coded_upper,
            layer_index,
            inter_layer: spatial.config.inter_layer,
            enhancement_interval: spatial.config.enhancement_interval,
            interval: spatial.current_tu_interval,
            ceiling,
            prior_layer_bits: spatial.current_tu_spent_bits,
            lower_quantizer,
            reallocated_bits: spatial.current_tu_reallocated_bits,
            // Scene: how much of the picture is static?
            static_fraction: pre.and_then(|p| p.scene().static_share()).unwrap_or(0.0),
            layer_pixels: w * h,
            upper_inter_level,
            startup_profile: spatial.startup_profile,
        })
    }

    pub(super) fn spatial_recode_plan(
        &mut self,
        plan: FramePlan,
        bits: u64,
        codings: u32,
    ) -> Option<FramePlan> {
        if let Some(next) = self.recode_plan(plan, (bits, false), codings) {
            if let Some(rc) = self.layer.rate_control.as_mut() {
                rc.sync_inter_level_after_recode();
            }
            return Some(next);
        }
        if !B::RECODE || self.random.is_some() {
            return None;
        }
        let max_q = max_quantizer(self.config.codec);
        let planned = self.spatial.as_ref()?.combined_recode_step(
            plan,
            bits,
            codings,
            &self.rate_steps,
            max_q,
        )?;
        let (quantizer, lambda_scale) = self.coded_quantizer(planned);
        if quantizer <= plan.quantizer {
            return None;
        }
        if let Some(rc) = self.layer.rate_control.as_mut() {
            rc.record_external_recode(planned, bits);
        }
        Some(FramePlan {
            quantizer,
            lambda_scale,
            ..plan
        })
    }
}
