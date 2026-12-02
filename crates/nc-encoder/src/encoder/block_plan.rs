//! Per-block analysis for a frame: the reuse term's chain and offsets, the
//! propagation role and cadence depth AQ plans with, and the features the
//! depth model reads.

use super::Encoder;
use super::frame_schedule::cadence_motion_hint;
use super::{BlockPlan, FrameDecision};
use crate::backend::CodecBackend;
use crate::key_oracle::with_key_map;
use crate::layer_propagation::{LayerFrame, Period};
use crate::qp_cadence::MotionHint;
use crate::rate_control::{Complexity, LayerShare, RateController};
use crate::reuse::ReuseFrame;
use crate::reuse::ReuseTerm;
use crate::structure::FrameReferences;
use nc_analysis::preanalysis::PreAnalysis;
use nc_analysis::{Analyzer, FrameAnalysis};

impl<B: CodecBackend> Encoder<B> {
    /// Per-block analysis of the decided frame: the reuse term's plan (and
    /// the prekey hold of still blocks), the activity map, and the block AQ
    /// plan from the propagation role; a key without block quantizers takes
    /// the reuse term as one frame offset instead.
    pub(super) fn plan_blocks(
        &mut self,
        index: u64,
        decision: &FrameDecision,
        analysis: Option<&FrameAnalysis>,
    ) -> BlockPlan {
        let FrameDecision {
            key,
            references,
            depth,
            ..
        } = *decision;
        let motion = analysis.and_then(|a| a.motion.as_ref());
        let mut key_reuse_offset = 0.;
        let reuse_frame = on_reuse_chain(key, &references);
        self.reuse_frame = reuse_frame.then_some(index);
        if let Some(analysis) = analysis {
            let key_bound = key && self.reuse_key_bound(index, &analysis.pre, &LayerShare::WHOLE);
            let frame = ReuseFrame {
                still: &analysis.still,
                pre: &analysis.pre,
                key,
                horizon: self.frames_to_next_key(index),
                sample_step: self.reuse_sample_step(),
                role_offset: self.reuse_role_offset(index, key, &references, depth),
                key_bound,
            };
            // The term's state is the frame before, or on a layered stream
            // the previous base frame (the last one it saw).
            let reference_index = index.checked_sub(u64::from(references.reference.distance));
            let follows = references.reference.distance == 1
                || (reference_index.is_some() && reference_index == self.layer.reuse_last_frame);
            self.still.without_offsets = false;
            if let Some(term) = self.layer.reuse.as_mut().filter(|_| reuse_frame) {
                term.plan(&frame);
                term.set_reference(!key && follows);
                let flat = references.position.is_flat() && follows;
                let strength = self
                    .layer
                    .rate_control
                    .as_ref()
                    .map_or(1., RateController::prekey_quiet_strength);
                self.still.plan(term, &frame, flat, strength);
            }
            let offsets = self
                .layer
                .reuse
                .as_ref()
                .filter(|_| reuse_frame)
                .map(ReuseTerm::offsets);
            let cells = analysis.pre.blocks.cells().len();
            let key_map = self.key_offsets.take().filter(|m| key && m.len() == cells);
            let keyed = key_map.as_deref().map(|map| with_key_map(offsets, map));
            let offsets = keyed.as_deref().or(offsets);
            let window = self.prekey_window();
            let before_key = window > 0.
                && self
                    .frames_to_next_key(index)
                    .is_some_and(|frames| frames as f64 <= window);
            let (layer, top_offset) = self.propagation_role(index, &references, depth);
            if self.decision_params.ssim_rd_strength > 0.0 {
                self.activity_map
                    .plan(&analysis.pre, self.decision_params.ssim_rd_strength);
            }
            if let Some(aq) = self.layer.aq.as_mut() {
                aq.plan_layer(&LayerFrame {
                    index,
                    reference: index.saturating_sub(u64::from(references.reference.distance)),
                    key,
                    period: if !references.position.is_flat() {
                        Period::Layered
                    } else if self.layer.cadence.is_flat() {
                        Period::None
                    } else {
                        Period::Cadence
                    },
                    layer,
                    top_offset,
                    before_key,
                    pre: &analysis.pre,
                    motion,
                });
                aq.plan(&analysis.pre, motion, offsets);
                if key && index > 0 && self.forced_quantizer.is_none() && self.layer.key_aq_qp > 0.
                {
                    aq.apply_periodic_key_aq(
                        &analysis.pre,
                        &analysis.still,
                        self.layer.key_aq_qp,
                        self.layer.last_camera_motion,
                    );
                }
            } else if key {
                // Without block quantizers a key carries the reuse term as
                // one frame offset.
                key_reuse_offset = self
                    .layer
                    .reuse
                    .as_ref()
                    .map_or(0., ReuseTerm::frame_offset);
            }
        }
        BlockPlan {
            reuse_frame,
            key_reuse_offset,
        }
    }

    /// The sample-unit quantiser step the reuse term's error gate compares
    /// against: the inter level of rate control, or the configured fixed
    /// quantizer (the frame's own is chosen after the block offsets).
    pub(super) fn reuse_sample_step(&self) -> f64 {
        let level = self
            .layer
            .rate_control
            .as_ref()
            .and_then(RateController::inter_level)
            .unwrap_or(self.config.quantizer);
        self.sample_step(level)
    }

    /// Whether key `index` (buffer share `share`) is bounded by rate
    /// control's allowance (`ReuseFrame::key_bound`): asked only when the
    /// reuse term needs it, and false under fixed QP.
    pub(crate) fn reuse_key_bound(
        &mut self,
        index: u64,
        pre: &PreAnalysis,
        share: &LayerShare,
    ) -> bool {
        if !self
            .layer
            .reuse
            .as_ref()
            .is_some_and(ReuseTerm::wants_key_bound)
        {
            return false;
        }
        // A key reads the spatial hint alone.
        let hint = Complexity::from_preanalysis(Some(pre), true);
        self.layer
            .rate_control
            .as_mut()
            .is_some_and(|c| c.key_bound_by_allowance(index, hint, share))
    }

    /// QP units inter frame `index` is planned coarser than the inter level
    /// by its cadence role at strength `depth`, for the reuse term
    /// (`persist.reuse_level_price`; 0 when off, on keys, on layered frames
    /// and on frames the cadence does not coarsen).
    pub(crate) fn reuse_role_offset(
        &self,
        index: u64,
        key: bool,
        references: &FrameReferences,
        depth: Option<f64>,
    ) -> f64 {
        let level_priced = self
            .layer
            .reuse
            .as_ref()
            .is_some_and(ReuseTerm::prices_at_level);
        let (Some(strength), true) = (depth, level_priced && !key) else {
            return 0.;
        };
        let position = references.position;
        let offset = match self.layer.rate_control.as_ref() {
            Some(controller) => controller.role_offset(position, index, strength),
            None if self.cadence_fixed_qp && position.is_flat() => self
                .layer
                .cadence
                .offset(index - self.layer.last_key_index, strength),
            None => 0.,
        };
        offset.max(0.)
    }

    /// The QP cadence's strength (0..1) on the frame `analysis` describes:
    /// how much finer than its neighbours a high-quality frame is coded
    /// here, the depth the unified reference plan reads (`TierPlan`).
    pub(crate) fn cadence_depth(
        &self,
        index: u64,
        analysis: &FrameAnalysis,
        references: &FrameReferences,
    ) -> f64 {
        let motion = analysis
            .motion
            .as_ref()
            .and_then(|m| cadence_motion_hint(m, references.reference.distance, self.layer.width));
        let own = self.own_cadence_strength(f64::from(analysis.pre.static_fraction), motion);
        self.inherited_depth(index, motion)
            .map_or(own, |depth| own.max(depth))
    }

    /// The cadence's own strength for a frame's still-block share and
    /// motion: at fixed QP under camera motion it follows the scene
    /// (`MovingCamera`), whatever the fixed-QP profile's scaling.
    pub(super) fn own_cadence_strength(
        &self,
        static_fraction: f64,
        motion: Option<MotionHint>,
    ) -> f64 {
        let cadence = &self.layer.cadence;
        if self.layer.rate_control.is_none() && self.moving_camera.cadence_follows_scene() {
            cadence.scene_strength(static_fraction, motion)
        } else {
            cadence.strength(static_fraction, motion)
        }
    }

    /// Feed the frame's content features to the inheritance's depth model
    /// (`structure.depth_model`): still-block share, camera motion, the share of
    /// dark 8x8 cells and mean luma.
    pub(super) fn observe_depth_model_features(
        &mut self,
        analyzer: Option<&Analyzer>,
        planned: &FrameReferences,
    ) {
        let width = self.layer.width;
        let Some(inheritance) = self
            .layer
            .inheritance
            .as_mut()
            .filter(|i| i.uses_depth_model())
        else {
            return;
        };
        let Some(analysis) = analyzer.and_then(Analyzer::analysis) else {
            return;
        };
        let camera_motion = analysis
            .motion
            .as_ref()
            .and_then(|m| cadence_motion_hint(m, planned.reference.distance, width))
            .map_or(0.0, |hint| hint.camera_motion);
        let pre = &analysis.pre;
        let sampled = pre.sampled_count();
        let dark_share = if sampled == 0 {
            0.0
        } else {
            pre.sampled_blocks()
                .filter(|cell| cell.mean() < DARK_CELL_MEAN)
                .count() as f64
                / sampled as f64
        };
        inheritance.observe_frame_features(
            f64::from(analysis.pre.static_fraction),
            camera_motion,
            dark_share,
            f64::from(analysis.pre.mean_luma),
        );
    }

    /// The least cadence strength the measured inheritance asks for
    /// (`structure.inherited_depth`), under rate control only: at a fixed
    /// quantizer the tiers never follow content.
    pub(super) fn inherited_depth(&self, index: u64, motion: Option<MotionHint>) -> Option<f64> {
        let rc = self.layer.rate_control.as_ref()?;
        let inheritance = self.layer.inheritance.as_ref()?;
        let fsk = index.saturating_sub(self.layer.last_key_index);
        let pixels = (self.layer.width * self.layer.height).max(1) as f64;
        let ctx = crate::inheritance::DepthContext {
            key_period: self.key_period(),
            frames_since_key: fsk,
            in_startup: self.layer.cadence.in_startup(fsk),
            bpp: rc.inter_frame_budget() / pixels,
            camera_motion: motion.map(|m| m.camera_motion),
        };
        inheritance.depth_for(ctx)
    }

    /// The layer propagation term's view of frame `index`
    /// (`layer_propagation.rs`): its layer and the room above it, the
    /// ladder's top-layer offset on a layered frame; on a flat one 0 for a
    /// cadence base frame (1 otherwise) and the cadence's base-to-leaf span
    /// at the frame's strength `depth`, under rate control only. At a fixed
    /// quantizer the flat form's offsets only coarsen blocks, with nothing
    /// to spend the saved bits on: fixed-QP A/B (draw fixedqp-2026-11-21,
    /// 24 clips) J +1.3 % AV2 Default, +1.0 % VP9 Fast, +0.6 % HEVC Default,
    /// +0.5 % VVC Default, +0.2 % AV1 Fast, against CBR probe gains
    /// (docs/handoff/temporal-lambda.md).
    pub(super) fn propagation_role(
        &self,
        index: u64,
        references: &FrameReferences,
        depth: Option<f64>,
    ) -> (u8, f64) {
        let position = references.position;
        if !position.is_flat() {
            let ladder = if self.layer.rate_control.is_some() {
                self.layer.rate_control_ladder
            } else {
                self.layer.ladder
            };
            return (position.layer, ladder.top_offset(position));
        }
        let layer = u8::from(!self.is_high_quality(index, position));
        let strength = depth.unwrap_or(0.);
        let span = self
            .layer
            .rate_control
            .as_ref()
            .map_or(0., |controller| controller.cadence_span(index, strength));
        (layer, span)
    }
}

pub(super) fn on_reuse_chain(key: bool, references: &FrameReferences) -> bool {
    key || references.position.layer == 0
}

/// 8x8 luma cells darker than this mean count as dark for the depth model
/// (`structure.depth_model`).
pub(super) const DARK_CELL_MEAN: u8 = 32;
