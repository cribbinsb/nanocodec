//! Scheduling spatial temporal units: when keys are due, held and dropped
//! units, and the unit-drop plan.

use crate::backend::{CodecBackend, FrameType};
use crate::encoder::recon_analysis::slot_pictures;
use crate::encoder::staging::with_analysis_fetch;
use crate::encoder::{EncodedFrame, Encoder, FrameMetadata};
use crate::feedback::ReferencedFrames;
use crate::hold;
use crate::rate_control::RateController;
use crate::spatial::{
    EnhancementClock, LayerDropFacts, MAX_SPATIAL_LAYERS, SpatialUnitDrop, decide_unit_drop_layers,
};
use crate::timeline::FrameTime;
use nc_analysis::NoTimer;
use nc_common::RawFrame;

impl<B: CodecBackend> Encoder<B> {
    /// Whether temporal unit `tu_index` is a key unit: scheduled, requested,
    /// or every unit of an intra-only backend. A requested key restarts the
    /// schedule (`key_clock.rs`).
    pub(super) fn spatial_key_due(&mut self, tu_index: u64) -> bool {
        let periodic = self.periodic_key(tu_index);
        let key = self.force_keyframe || !self.backend.supports_inter() || periodic;
        if key && !periodic {
            self.key_clock.restart(tu_index, None);
        }
        key
    }

    pub(super) fn spatial_frames_to_next_key(&self, spatial_id: u8) -> Option<u64> {
        let spatial = self.spatial.as_ref()?;
        let tu = spatial.structure.next_tu_index().saturating_sub(1);
        let rem_tus = self.frames_to_next_key(tu)?;
        if spatial_id == 1 && spatial.config.layers == 2 {
            let interval = u64::from(spatial.config.enhancement_interval.max(1));
            Some(rem_tus.div_ceil(interval).max(1))
        } else {
            Some(rem_tus)
        }
    }

    pub(super) fn spatial_hold_due(
        &mut self,
        tu_index: u64,
        scheduled_key: bool,
        full_src: RawFrame<'_>,
    ) -> bool {
        let enh_repair = self
            .spatial
            .as_ref()
            .is_some_and(|s| s.structure.enhancement_repair_pending());
        if self.hold.is_none() || scheduled_key || enh_repair || tu_index == 0 {
            return false;
        }
        let (top_sid, top_due, output_is_top) = {
            let spatial = self.spatial.as_ref().expect("spatial mode");
            let top = spatial.config.layers - 1;
            let due = spatial.structure.layer_due(top, false);
            (top, due, spatial.output_spatial_id == top)
        };
        if top_due && !output_is_top {
            return false;
        }
        let layer_id = if top_due { top_sid } else { 0 };
        let link = {
            let spatial = self.spatial.as_ref().expect("spatial mode");
            if top_due {
                spatial.structure.peek_layer_temporal(top_sid).link()
            } else {
                spatial.structure.peek_base(false).link()
            }
        };
        let steps = {
            let layer = self
                .spatial
                .as_ref()
                .expect("spatial mode")
                .layer(&self.layer, layer_id);
            let inter_level = layer
                .rate_control
                .as_ref()
                .and_then(RateController::inter_level)
                .unwrap_or(self.config.quantizer);
            (
                self.sample_step(inter_level),
                self.sample_step(layer.last_quantizer),
            )
        };
        // The stream's buffer as a receiver of every layer sees it.
        let fullness = self
            .spatial
            .as_ref()
            .and_then(|s| s.combined_rate_control_stats(&self.layer))
            .map(|stats| stats.buffer_fullness);
        let (Some(hold), Some(spatial)) = (self.hold.as_mut(), self.spatial.as_mut()) else {
            return false;
        };
        let layer = spatial.layer_mut(&mut self.layer, layer_id);
        let Some(analyzer) = layer.analyzer.as_mut() else {
            return false;
        };
        if analyzer.analysis().is_none() {
            return false;
        }
        // The top layer reads the caller's frame in place.
        let frame = layer
            .input
            .as_ref()
            .map_or(full_src, RawFrame::from_picture);
        let refs = slot_pictures(layer.references.as_ref());
        with_analysis_fetch(&self.dsp, &mut self.source_buffers, frame, |fetch| {
            analyzer.pre_analyze_source_against(fetch, link, &refs, &mut NoTimer);
        });
        let luma = match (analyzer.next_pre(), analyzer.analysis()) {
            (Some(next), Some(last)) => hold.luma_repeats(next, last.pre(), steps),
            _ => false,
        };
        // A held repeat may be coded as a refinement (`hold.rs`,
        // "Spare-budget refinement"), as for a single layer.
        hold::decide(hold, analyzer, frame, luma, fullness)
    }

    pub(super) fn hold_spatial_tu(
        &mut self,
        tu_index: u64,
        timestamp_us: Option<i64>,
    ) -> EncodedFrame {
        let time = self.timeline.next(timestamp_us);
        let spatial = self.spatial.as_mut().expect("spatial mode");
        let num_layers = spatial.config.layers;
        let enhancement_interval = spatial.config.enhancement_interval;
        if let Some(rc) = spatial.layer_mut(&mut self.layer, 0).rate_control.as_mut() {
            rc.set_frame_interval(time.interval);
            rc.hold_frame();
        }
        if enhancement_interval == 1 {
            for sid in 1..num_layers {
                if let Some(rc) = spatial
                    .layer_mut(&mut self.layer, sid)
                    .rate_control
                    .as_mut()
                {
                    rc.set_frame_interval(time.interval);
                    rc.hold_frame();
                }
            }
        } else {
            spatial
                .s1_clock
                .advance(time.interval, spatial.nominal_tu_dt);
        }
        if let Some(cbr) = spatial.combined_cbr.as_mut() {
            cbr.observe_tu(0, time.interval, false);
        }
        EncodedFrame {
            data: Vec::new(),
            metadata: FrameMetadata {
                index: tu_index,
                frame_type: FrameType::Inter,
                temporal_layer: 0,
                timestamp_us: time.timestamp_us,
                dropped: false,
                held: true,
                quantizer: 0,
                references: ReferencedFrames::NONE,
                rate_misprediction: None,
            },
            layers: Vec::new(),
        }
    }

    /// Advance `S1`'s clock by this unit and decide what rate control drops
    /// from the top down (`S2 -> S1 -> Unit`, [`decide_unit_drop_layers`]).
    pub(super) fn plan_unit_drop(
        &mut self,
        tu_index: u64,
        scheduled_key: bool,
        interval: Option<f64>,
    ) -> (bool, SpatialUnitDrop) {
        let spatial = self.spatial.as_mut().expect("spatial mode");
        let num_layers = usize::from(spatial.config.layers);
        if tu_index > 0 {
            spatial.s1_clock.advance(interval, spatial.nominal_tu_dt);
        }
        let s1_due = spatial.structure.layer_due(1, scheduled_key);
        let s1_interval = (tu_index > 0)
            .then(|| {
                spatial
                    .s1_clock
                    .interval(spatial.config.enhancement_interval)
            })
            .flatten();
        if let Some(rc) = spatial.layer_mut(&mut self.layer, 0).rate_control.as_mut() {
            rc.set_frame_interval(interval);
        }
        if let (true, Some(rc)) = (
            s1_due,
            spatial.layer_mut(&mut self.layer, 1).rate_control.as_mut(),
        ) {
            rc.set_frame_interval(s1_interval);
        }
        for sid in 2..spatial.config.layers {
            if let Some(rc) = spatial
                .layer_mut(&mut self.layer, sid)
                .rate_control
                .as_mut()
            {
                rc.set_frame_interval(interval);
            }
        }

        let mut due = [false; MAX_SPATIAL_LAYERS];
        let mut drop_facts = [LayerDropFacts {
            droppable: false,
            controller_drop: false,
            floor_bits: None,
        }; MAX_SPATIAL_LAYERS];
        for s in 0..num_layers {
            let sid = s as u8;
            due[s] = spatial.structure.layer_due(sid, scheduled_key);
            let droppable = spatial.structure.layer_is_droppable(sid, false);
            let protected = spatial.structure.layer_protected_after_next(sid);
            let rc = spatial.layer(&self.layer, sid).rate_control.as_ref();
            drop_facts[s] = LayerDropFacts {
                droppable,
                controller_drop: rc.is_some_and(|rc| rc.should_drop(protected)),
                floor_bits: rc.and_then(RateController::smallest_inter_bits),
            };
        }
        let frame_drop = spatial
            .layer(&self.layer, 0)
            .rate_control
            .as_ref()
            .is_some_and(RateController::frame_drop_enabled);
        let cbr = spatial.combined_cbr.as_ref();
        let drop = decide_unit_drop_layers(
            frame_drop,
            scheduled_key,
            &due[..num_layers],
            &drop_facts[..num_layers],
            |bits| cbr.is_some_and(|c| c.would_overflow(bits, interval)),
        );
        (s1_due, drop)
    }

    /// Skip a whole temporal unit (all upper layers absent or dropped first).
    pub(super) fn drop_spatial_tu(
        &mut self,
        tu_index: u64,
        time: FrameTime,
        s1_due: bool,
    ) -> EncodedFrame {
        let spatial = self.spatial.as_mut().expect("spatial mode");
        let num_layers = spatial.config.layers;
        if s1_due && spatial.config.enhancement_interval == 1 {
            for sid in 1..num_layers {
                if let Some(rc) = spatial
                    .layer_mut(&mut self.layer, sid)
                    .rate_control
                    .as_mut()
                {
                    rc.set_frame_interval(time.interval);
                    rc.drop_frame();
                }
            }
            spatial.s1_clock = EnhancementClock::default();
        }
        if let Some(rc) = spatial.layer_mut(&mut self.layer, 0).rate_control.as_mut() {
            rc.drop_frame();
        }
        if let Some(cbr) = spatial.combined_cbr.as_mut() {
            cbr.observe_tu(0, time.interval, false);
        }
        let layer = spatial.structure.drop_temporal_unit();
        self.next_index = spatial.structure.next_tu_index();
        EncodedFrame {
            data: Vec::new(),
            metadata: FrameMetadata {
                index: tu_index,
                frame_type: FrameType::Inter,
                temporal_layer: layer,
                timestamp_us: time.timestamp_us,
                dropped: true,
                held: false,
                quantizer: 0,
                references: ReferencedFrames::NONE,
                rate_misprediction: None,
            },
            layers: Vec::new(),
        }
    }
}
