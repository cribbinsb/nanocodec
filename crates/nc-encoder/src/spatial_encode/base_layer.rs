//! Coding the base spatial layer (`S0`): downscaled sources, its analysis and
//! commit, the planned second reference, and its start-up look-ahead.

use super::{LayerFrameMetadata, lower_source_mut, operating_point_mask};
use crate::backend::CodecBackend;
use crate::encoder::Encoder;
use crate::encoder::frame_schedule::motion_signal;
use crate::encoder::picture_coding::bit_count;
use crate::encoder::recon_analysis::slot_pictures;
use crate::encoder::staging::{with_analysis_fetch, with_frame_fetch};
use crate::rate_control::RateController;
use crate::second_reference::SecondReference;
use crate::spatial::{EnhancementClock, SpatialLayerPlan, TemporalUnitPlan};
use crate::startup_lookahead::startup_scene_profile;
use nc_analysis::{Analyzer, NoTimer};
use nc_common::{Picture, RawFrame, SourceFetch};

impl<B: CodecBackend> Encoder<B> {
    /// Downscale the caller's frame `full_src`, read where it lies, through
    /// each spatial step, top down (`S2 -> S1 -> S0`), into every lower
    /// layer's source picture, leaving `S0` active; every layer's analysis
    /// starts a new input. A lower layer's picture is its own, at its
    /// smaller size: nothing here holds the frame at the stream size.
    pub(super) fn downscale_lower_sources(&mut self, full_src: RawFrame<'_>) {
        let dsp = self.dsp;
        let spatial = self.spatial.as_mut().expect("spatial mode");
        let top = usize::from(spatial.config.layers) - 1;
        for sid in 0..=top {
            if let Some(analyzer) = spatial
                .layer_mut(&mut self.layer, sid as u8)
                .analyzer
                .as_mut()
            {
                analyzer.begin_input();
            }
        }
        for s in (0..top).rev() {
            spatial.activate(&mut self.layer, s as u8);
            let dst = lower_source_mut(&mut self.layer);
            let resampler = &mut spatial.down_resamplers[s];
            if s + 1 == top {
                with_frame_fetch(&dsp, &mut self.source_buffers, full_src, |fetch| {
                    resampler.scale(&dsp, fetch, dst);
                });
            } else {
                let upper = spatial.parked[s + 1]
                    .as_ref()
                    .and_then(|layer| layer.input.as_ref())
                    .expect("the parked layer above owns its source picture");
                resampler.scale(&dsp, &mut SourceFetch::whole(upper.into()), dst);
            }
        }
    }

    /// Swap `S0` into `self`, run base-layer analysis and scene-cut detection,
    /// and commit the temporal unit schedule.
    pub(super) fn analyze_and_commit_s0(
        &mut self,
        tu_index: u64,
        scheduled_key: bool,
        mut kept_layers: u8,
    ) -> (Picture, Option<Analyzer>, TemporalUnitPlan, Option<f64>) {
        let (s0_recon_buf, planned_base, base_coded_idx, num_layers) = {
            let spatial = self.spatial.as_mut().expect("spatial mode");
            let planned = spatial.structure.peek_base(scheduled_key);
            let idx = spatial.structure.layer_coded_count(0);
            let nl = spatial.config.layers;
            (self.activate_spatial_layer(0), planned, idx, nl)
        };

        let mut s0_analyzer = self.layer.analyzer.take();
        if let Some(a) = s0_analyzer.as_mut() {
            self.apply_search_role(a, base_coded_idx, &planned_base, scheduled_key);
            let refs = slot_pictures(self.layer.references.as_ref());
            let source = self
                .layer
                .input
                .as_ref()
                .expect("a lower layer owns its source picture");
            let frame = RawFrame::from_picture(source);
            with_analysis_fetch(&self.dsp, &mut self.source_buffers, frame, |fetch| {
                a.analyze_source_against(fetch, planned_base.link(), &refs, &mut NoTimer);
            });
        }
        let cut = !scheduled_key
            && self.is_scene_cut(base_coded_idx, &planned_base, s0_analyzer.as_ref());
        let key_unit = scheduled_key || cut;
        if key_unit {
            kept_layers = num_layers;
            if let Some(scene) = self.scene.as_mut() {
                scene.reset();
            }
        }
        if cut {
            // A scene-cut key restarts the periodic schedule, as for a single
            // layer (`key_clock.rs`); spatial units count frames, untimed.
            self.key_clock.restart(tu_index, None);
        }
        if let Some(analysis) = s0_analyzer.as_ref().and_then(Analyzer::analysis)
            && let Some(sig) =
                motion_signal(analysis, planned_base.reference.distance, self.layer.width)
        {
            self.spatial
                .as_mut()
                .expect("spatial mode")
                .structure
                .observe_motion(sig);
        }

        let (tu_plan, s1_interval_for_code) = {
            let spatial = self.spatial.as_mut().expect("spatial mode");
            for sid in 0..num_layers {
                let loss = spatial
                    .layer(&self.layer, sid)
                    .inheritance
                    .as_ref()
                    .and_then(|inh| inh.loss().map(|l| l as f32));
                spatial.structure.observe_layer_inheritance(sid, loss);
            }
            let s1_due_final = spatial.structure.layer_due(1, key_unit);
            let s1_interval = if !s1_due_final {
                None
            } else if tu_index == 0 {
                spatial.s1_clock = EnhancementClock::default();
                None
            } else {
                spatial.s1_clock.take(spatial.config.enhancement_interval)
            };
            let plan = spatial
                .structure
                .next_temporal_unit_layers(key_unit, kept_layers);
            // Notify rate controllers of any upper layers dropped on this TU.
            if s1_due_final
                && plan.upper[0].is_none()
                && let Some(rc) = spatial.layer_mut(&mut self.layer, 1).rate_control.as_mut()
            {
                rc.set_frame_interval(s1_interval);
                rc.drop_frame();
            }
            // Layers above `S1` are due every unit, their frame interval
            // already set for this one (`plan_unit_drop`).
            for sid in 2..num_layers {
                if plan.layer(sid).is_none()
                    && let Some(rc) = spatial
                        .layer_mut(&mut self.layer, sid)
                        .rate_control
                        .as_mut()
                {
                    rc.drop_frame();
                }
            }
            (plan, s1_interval)
        };
        self.next_index = self
            .spatial
            .as_ref()
            .expect("spatial mode")
            .structure
            .next_tu_index();
        (s0_recon_buf, s0_analyzer, tu_plan, s1_interval_for_code)
    }

    /// Apply `structure.unified` (`SecondReference::is_planned`) to the active
    /// spatial layer's `layer_plan` after analysis, updating `last_key_index`,
    /// `SpatialStructure`, and the layer `Analyzer`'s slot map.
    pub(super) fn apply_planned_spatial_second(
        &mut self,
        reset: bool,
        layer_plan: &mut SpatialLayerPlan,
        analyzer: Option<&Analyzer>,
    ) {
        let index = layer_plan.layer_frame_index;
        if reset {
            self.layer.last_key_index = index;
        }
        if !self
            .layer
            .second
            .as_ref()
            .is_some_and(SecondReference::is_planned)
        {
            return;
        }
        let refs = if reset {
            self.layer
                .second
                .as_mut()
                .expect("planned second")
                .reset(index, layer_plan.references)
        } else {
            let analysis = analyzer.and_then(Analyzer::analysis);
            let depth = analysis.map(|a| self.cadence_depth(a, &layer_plan.references));
            let references = self.with_second(index, layer_plan.references, (false, depth));
            if let Some(second) = self.layer.second.as_mut() {
                second.coded(index, &references);
            }
            references
        };
        self.spatial
            .as_mut()
            .expect("spatial mode")
            .structure
            .update_layer_references(layer_plan, refs);
    }

    /// Encode `S0` (the active layer), and commit its reference.
    pub(super) fn encode_s0_layer(
        &mut self,
        tu_plan: &mut TemporalUnitPlan,
        s0_analyzer: Option<Analyzer>,
        mut s0_recon_buf: Picture,
        (full_src, full_lookahead): (RawFrame<'_>, Option<&Picture>),
        interval: Option<f64>,
    ) -> (Vec<u8>, u32, LayerFrameMetadata) {
        if let Some(next_full) = full_lookahead {
            self.observe_s0_startup_lookahead(next_full);
        }
        self.apply_planned_spatial_second(
            tu_plan.key_unit,
            &mut tu_plan.base,
            s0_analyzer.as_ref(),
        );
        {
            let spatial = self.spatial.as_mut().expect("spatial mode");
            spatial.coding_inter_layer_step = None;
            spatial.current_layer_has_coded_upper = tu_plan.upper[0].is_some();
            spatial.current_tu_spent_bits = 0;
            spatial.current_tu_reallocated_bits = 0.0;
            spatial.current_tu_carry_to_s2 = 0.0;
            spatial.current_tu_interval = interval;
        }
        let s0_nominal_inter_budget = (!tu_plan.key_unit)
            .then(|| {
                self.layer
                    .rate_control
                    .as_ref()
                    .map(RateController::inter_frame_budget)
            })
            .flatten()
            .unwrap_or(0.0);
        let (s0_bytes, s0_quantizer) = self.code_spatial_layer(
            tu_plan.key_unit,
            &tu_plan.base,
            s0_analyzer,
            (full_src, &mut s0_recon_buf),
        );
        let s0_bits = bit_count(&s0_bytes);
        self.backend.commit_spatial_reference(
            0,
            &s0_recon_buf,
            (self.layer.width, self.layer.height),
            tu_plan.base.references.refresh,
            tu_plan.key_unit,
        );
        self.store_visible_recon(s0_recon_buf);
        let ((base_w, base_h), op_mask) = {
            let spatial = self.spatial.as_mut().expect("spatial mode");
            spatial.current_tu_spent_bits = s0_bits;
            spatial.last_layer_quantizer[0] = s0_quantizer;
            if !tu_plan.key_unit
                && tu_plan.upper[0].is_some()
                && spatial.config.inter_layer.active_on_key_unit()
                && spatial.config.enhancement_interval == 1
                && let (Some(cbr), Some(s0_rc)) = (
                    spatial.combined_cbr.as_ref(),
                    self.layer.rate_control.as_mut(),
                )
            {
                let u0 =
                    cbr.reallocate_unspent_lower_bits(0, s0_nominal_inter_budget, 0.0, s0_bits);
                s0_rc.forfeit_unspent_inter_bits(u0);
                spatial.current_tu_reallocated_bits = u0;
            }
            (
                spatial.config.base_size,
                operating_point_mask(&spatial.config, 0, tu_plan.base.temporal_id),
            )
        };
        let meta = LayerFrameMetadata {
            spatial_id: 0,
            temporal_layer: tu_plan.base.temporal_id,
            picture_index: tu_plan.base.picture_index,
            frame_type: tu_plan.base.frame_type,
            enhancement_repair: false,
            width: base_w,
            height: base_h,
            byte_offset: 0,
            byte_len: s0_bytes.len(),
            quantizer: s0_quantizer,
            references: tu_plan.base.referenced_pictures,
            inter_layer_ref: false,
            droppable: tu_plan.base.references.refresh.is_empty(),
            operating_point_mask: op_mask,
        };
        (s0_bytes, s0_quantizer, meta)
    }

    fn observe_s0_startup_lookahead(&mut self, next_full: &Picture) {
        if self.layer.rate_control.is_none() {
            return;
        }
        let (next_base, scale_x) = {
            let spatial = self.spatial.as_mut().expect("spatial mode");
            // The base layer's look-ahead picture, through the same steps as
            // its source (`downscale_lower_sources`).
            let mut next: Option<Picture> = None;
            for s in (0..usize::from(spatial.config.layers) - 1).rev() {
                let (w, h) = spatial.config.layer_sizes[s];
                let mut dst = Picture::new(w, h, 0).expect("valid layer dimensions");
                let src = next.as_ref().unwrap_or(next_full);
                let mut fetch = SourceFetch::whole(src.into());
                spatial.down_resamplers[s].scale(&self.dsp, &mut fetch, &mut dst);
                next = Some(dst);
            }
            (
                next.expect("at least two spatial layers"),
                spatial.config.full_size.0 as f64 / spatial.config.base_size.0.max(1) as f64,
            )
        };
        let s0_src = self
            .layer
            .input
            .as_ref()
            .expect("a lower layer owns its source picture");
        if let Some((peak, static_fraction)) = startup_scene_profile(
            &self.config,
            (self.layer.width, self.layer.height),
            s0_src,
            &next_base,
        ) {
            if let Some(rc) = self.layer.rate_control.as_mut() {
                rc.observe_startup_scene(peak, f64::from(static_fraction));
            }
            self.spatial.as_mut().expect("spatial mode").startup_profile =
                Some((peak * scale_x, static_fraction));
        }
    }
}
