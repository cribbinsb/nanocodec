//! Frame decisions on rate: the frame plan (quantizer, λ scale and key
//! offsets, under rate control or fixed QP), the in-frame rate control's
//! weights, the identity-test and overflow re-code plans, and the realised
//! block offset rate control learns from.

use super::Encoder;
use super::FrameDecision;
use super::construct::{max_quantizer, min_quantizer};
use super::frame_schedule::cadence_motion_hint;
use super::recon_analysis::temporal_noise;
use crate::aq::BlockAq;
use crate::backend::{CodecBackend, FramePlan, FrameType};
use crate::in_frame_rate::{superblock_weights, watch_grid};
use crate::params::RateParams;
use crate::qp_cadence::{nearest_quantizer, step_ratio};
use crate::rate_control::{Complexity, LayerShare};
use crate::structure::FrameReferences;
use nc_analysis::FrameAnalysis;
use nc_analysis::MotionAnalysis;
use nc_analysis::preanalysis::PreAnalysis;
use nc_common::PlaneView;

/// The last frame without base MC concentration (`rate.base_mc_aq_qp`):
/// the key and the two frames after it, which refine it.
pub(super) const BASE_MC_FIRST_FRAME: u64 = 2;

impl<B: CodecBackend> Encoder<B> {
    /// The decided frame's quantizer and rate plan (a repeat frame's own
    /// plan), with the first key's picture shown to rate control and the
    /// in-frame rate control's weights set. `luma` is the input's visible
    /// luma, as the caller holds it (planar in every input layout).
    pub(super) fn plan_rate(
        &mut self,
        index: u64,
        decision: &FrameDecision,
        analysis: Option<&FrameAnalysis>,
        luma: PlaneView<'_>,
        key_reuse_offset: f64,
    ) -> FramePlan {
        let FrameDecision {
            frame_type,
            key,
            references,
            ..
        } = *decision;
        let motion = analysis.and_then(|a| a.motion());
        self.block_offsets.clear();
        self.in_frame_offsets.clear();
        if key
            && !self.repeating
            && let Some(controller) = self.layer.rate_control.as_mut()
            && controller.wants_first_key_picture()
        {
            let q = crate::params::QuantParams::from_overrides(&self.config.params);
            let key_trellis_off = q.trellis < 0.5 || q.trellis_key < 0.5;
            controller.observe_first_key_picture(luma, key_trellis_off);
        }
        let plan = if self.repeating {
            self.repeat_plan(index, references)
        } else {
            self.frame_plan(
                index,
                frame_type,
                references,
                analysis.map(FrameAnalysis::pre),
                motion,
                key_reuse_offset,
            )
        };
        self.frame_quantizer = plan.quantizer;
        self.set_in_frame_weights(analysis.map(FrameAnalysis::pre), key, plan.quantizer);
        plan
    }

    /// `motion`: the frame's analysis, whose temporal noise only rate
    /// control reads (measured here, so fixed QP skips it).
    pub(super) fn frame_plan(
        &mut self,
        index: u64,
        frame_type: FrameType,
        references: FrameReferences,
        pre: Option<&PreAnalysis>,
        motion: Option<&MotionAnalysis>,
        key_reuse_offset: f64,
    ) -> FramePlan {
        self.frame_plan_with_rc_key(
            index,
            frame_type,
            frame_type == FrameType::Key,
            references,
            pre,
            motion,
            key_reuse_offset,
            &LayerShare::WHOLE,
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "build the frame plan in coding order"
    )]
    pub(super) fn frame_plan_with_rc_key(
        &mut self,
        index: u64,
        frame_type: FrameType,
        rc_key: bool,
        references: FrameReferences,
        pre: Option<&PreAnalysis>,
        motion: Option<&MotionAnalysis>,
        key_reuse_offset: f64,
        share: &LayerShare,
    ) -> FramePlan {
        // Scene: how does the picture move (the QP cadence's motion gate)?
        let cadence_motion = motion.zip(pre).and_then(|(motion, pre)| {
            let scene = motion.scene(pre);
            cadence_motion_hint(scene, references.reference.distance, self.layer.width)
        });
        if index == 0 {
            self.layer.last_camera_motion = 0.;
        } else if let Some(m) = cadence_motion {
            self.layer.last_camera_motion = m.camera_motion;
        }
        let depth = self.inherited_depth(cadence_motion);
        let cadence_base = self.is_cadence_base(index, references.position);
        let quantizer = if let Some(controller) = self.layer.rate_control.as_mut() {
            controller.set_cadence_depth(depth);
            // Reuse this frame's existing8x8 statistics; no lookahead/pixel pass.
            let mut hint = Complexity::from_preanalysis(pre);
            if controller.wants_temporal_noise() {
                hint.residual_sigma = temporal_noise(motion, pre);
            }
            hint.motion = cadence_motion;
            hint.key_reuse_offset = key_reuse_offset;
            if !rc_key
                && index > BASE_MC_FIRST_FRAME
                && self.forced_quantizer.is_none()
                && self.layer.base_mc_aq_qp > 0.
                && cadence_base
                && let (Some(pre), Some(motion), Some(aq)) = (pre, motion, self.layer.aq.as_mut())
            {
                aq.apply_base_mc_concentration(
                    pre,
                    motion,
                    self.layer.base_mc_aq_qp,
                    hint.motion.map_or(0.0, |m| m.camera_motion),
                );
            }
            if let Some(aq) = self.layer.aq.as_mut().filter(|aq| aq.active()) {
                if aq.reuse_only() {
                    // The cells' bit weights summed (`BlockAq::set_total_weight`).
                    // Asked of the residual with periodic-key AQ's test
                    // (`BlockAq::apply_periodic_key_aq`): moved to the scene
                    // together they ranked no better (2026-12-03).
                    // Residual: does the frame have a reference at all?
                    let previous = pre.is_some_and(|p| p.residual().zero_sad(0).is_some());
                    aq.set_total_weight(if previous {
                        hint.temporal
                    } else {
                        hint.spatial
                    });
                }
                // A frame holding its still blocks is planned as without
                // their offsets: the held blocks are copies.
                if !self.still.without_offsets {
                    hint.block_qp_offset =
                        controller.effective_block_offset(aq.total_weight(), aq.offset_cells());
                }
            }
            let mut quantizer = controller.select(rc_key, index, hint, references.position, share);
            let forced = self.forced_quantizer.take();
            if let Some(forced) = forced {
                quantizer = controller.force(forced);
            }
            if !rc_key
                && forced.is_none()
                && let Some(mut plan) = controller.first_key_mc_block_refine(quantizer)
                && let (Some(pre), Some(motion), Some(aq)) = (pre, motion, self.layer.aq.as_mut())
                && let Some(mean_qp) = {
                    let frame_camera = hint.motion.map_or(0.0, |m| m.camera_motion);
                    plan.camera_motion = plan.camera_motion.max(frame_camera);
                    aq.apply_first_key_mc_refine(pre, motion, &plan)
                }
            {
                quantizer = controller.apply_first_key_mc_frame_shift(mean_qp);
            }
            quantizer
        } else if self.config.quantizer < self.quantizer_bounds().0 {
            // A quantizer below the lossy range (qindex 0: lossless in VP9
            // and AV2) is never offset.
            self.config.quantizer
        } else if frame_type == FrameType::Key {
            // Keys keep the configured (T0) quantizer, coarser under camera
            // motion (`MovingCamera`) and finer by the key interval term;
            // backends apply their own key boost relative to it.
            let offset = self.moving_camera.key_offset() - self.fixed_qp_key_finer();
            if offset == 0. {
                self.config.quantizer
            } else {
                let step =
                    self.quantizer_steps[self.config.quantizer as usize] * step_ratio(offset);
                nearest_quantizer(&self.quantizer_steps, self.quantizer_bounds(), step)
            }
        } else if !references.position.is_flat() {
            let step = self.quantizer_steps[self.config.quantizer as usize]
                * step_ratio(self.layer.ladder.offset(references.position));
            nearest_quantizer(&self.quantizer_steps, self.quantizer_bounds(), step)
        } else if self.cadence_fixed_qp && !self.layer.cadence.is_flat() {
            let strength = self.layer.cadence.strength(
                // Scene: how much of the picture is static?
                pre.map_or(0., |p| f64::from(p.scene().static_share())),
                cadence_motion,
            );
            let step = self.quantizer_steps[self.config.quantizer as usize]
                * step_ratio(
                    self.layer
                        .cadence
                        .offset(index - self.layer.last_key_index, strength),
                );
            nearest_quantizer(&self.quantizer_steps, self.quantizer_bounds(), step)
        } else {
            self.config.quantizer
        };
        let (quantizer, lambda_scale) = self.coded_quantizer(quantizer);
        FramePlan {
            index,
            frame_type,
            quantizer,
            references,
            lambda_scale,
            block_qp: self.random.is_some()
                || self.active_aq().is_some()
                || self.in_frame_at_risk(frame_type == FrameType::Key, quantizer),
        }
    }

    /// Whether in-frame rate control may steer a frame (`key` or inter)
    /// planned at `quantizer`: its block-QP syntax is then coded
    /// (`FramePlan::block_qp`), and only then, as AV1 pays a `delta_q`
    /// symbol per superblock for it.
    pub(super) fn in_frame_at_risk(&self, key: bool, quantizer: u32) -> bool {
        let (Some(control), Some(controller)) =
            (self.in_frame.as_ref(), self.layer.rate_control.as_ref())
        else {
            return false;
        };
        let bounds = controller.in_frame_bounds();
        let step = self.quantizer_steps[quantizer as usize];
        let sb_log2 = self.backend.superblock_log2();
        let (columns, rows) = watch_grid(self.layer.coded_width, self.layer.coded_height, sb_log2);
        control.steers_watched(key, (bounds.predicted, bounds.room), step, columns * rows)
    }

    /// The coded quantizer and [`FramePlan::lambda_scale`] of a planned
    /// quantizer: one past the codec's largest is coded at the largest,
    /// with λ grown by the squared step ratio.
    pub(super) fn coded_quantizer(&self, planned: u32) -> (u32, f32) {
        let coded = planned.min(max_quantizer(self.config.codec));
        let step_ratio = self.rate_steps[planned as usize] / self.rate_steps[coded as usize];
        (coded, (step_ratio * step_ratio) as f32)
    }

    /// The codec's lossy quantizer range.
    pub(super) fn quantizer_bounds(&self) -> (u32, u32) {
        (
            min_quantizer(self.config.codec),
            max_quantizer(self.config.codec),
        )
    }

    /// The sample-unit step of native `quantizer`.
    pub(super) fn sample_step(&self, quantizer: u32) -> f64 {
        let quantizer = (quantizer as usize).min(self.quantizer_steps.len() - 1);
        self.quantizer_steps[quantizer] * self.backend.rate_model().sample_step_scale
    }

    /// QP units finer a fixed-QP key is planned by the key interval
    /// (`rate.fixed_qp_key_ln_interval`; none with an explicit key QP
    /// offset, which holds as given).
    pub(super) fn fixed_qp_key_finer(&self) -> f64 {
        if self.config.key_qp_offset.is_some() {
            return 0.;
        }
        crate::key_interval::finer_qp(0., self.fixed_qp_key_per_ln, self.key_ln_interval())
    }

    /// Block AQ, when the frame being coded has any non-zero offset: a
    /// frame whose offsets are all zero (most frames with only the reuse
    /// term on) codes, budgets and ranks exactly as without block AQ, and
    /// skips the per-block offset work (`pan_jaad_0117` H.264: 4% of the
    /// instructions).
    pub(super) fn active_aq(&self) -> Option<&BlockAq> {
        self.layer.aq.as_ref().filter(|aq| aq.active())
    }

    /// The run-up to a scheduled key (`rate.prekey_quiet`) in frames, when
    /// the layer propagation term reads it (0 otherwise: the parameters
    /// are not looked up on every frame).
    pub(super) fn prekey_window(&self) -> f64 {
        if !self.layer.aq.as_ref().is_some_and(BlockAq::propagates) {
            return 0.;
        }
        f64::from(RateParams::from_overrides(&self.config.params).prekey_quiet) * self.nominal_fps()
    }

    /// Under `debug.recode_identity`, the plan of a throw-away first coding
    /// of the frame: at the other end of the quantizer range, so every
    /// choice it makes and state it touches differs from the real coding,
    /// and any of it leaking into the re-code (state not restored from the
    /// committed copy) changes the stream.
    pub(super) fn identity_trial(&self, plan: FramePlan) -> Option<FramePlan> {
        if !self.recode_identity || !B::RECODE || self.random.is_some() {
            return None;
        }
        let (lowest, highest) = self.quantizer_bounds();
        let quantizer = if plan.quantizer < highest {
            highest
        } else {
            lowest
        };
        Some(FramePlan { quantizer, ..plan })
    }

    /// The plan to code the current frame at once more, after `codings`
    /// codings, if any: the real `plan` after an `identity_trial`, or a
    /// coarser one when rate control finds that its `bits` (`projected` for
    /// a stopped coding) would overflow the buffer
    /// (`RateController::recode_quantizer` bounds how often).
    /// Only backends that honour the recode contract are re-coded, and
    /// never under random decisions (whose generator has moved on).
    pub(super) fn recode_plan(
        &mut self,
        plan: FramePlan,
        (bits, projected): (u64, bool),
        codings: u32,
    ) -> Option<FramePlan> {
        if !B::RECODE || self.random.is_some() {
            return None;
        }
        if (self.recode_identity || self.replay_identity) && codings == 1 {
            return Some(plan);
        }
        let controller = self.layer.rate_control.as_mut()?;
        let planned = if projected {
            controller.recode_quantizer_projected(bits)
        } else {
            controller.recode_quantizer(bits)
        }?;
        let (quantizer, lambda_scale) = self.coded_quantizer(planned);
        Some(FramePlan {
            quantizer,
            lambda_scale,
            ..plan
        })
    }

    /// `references` of frame `index` (a key frame if `key`, at the cadence
    /// strength `depth` if known) with the second reference, when it is on
    /// (`second_reference.rs`).
    /// The block-quantizer offset the frame realised, in QP units, under rate
    /// control: block AQ's offsets weighted as the rate model reads them, or the
    /// in-frame steering's by area (`None` without rate control or offsets).
    pub(super) fn realised_block_offset(&self) -> Option<f64> {
        let controller = self.layer.rate_control.as_ref()?;
        if self.repeating {
            return None;
        }
        if let Some(aq) = self
            .layer
            .aq
            .as_ref()
            .filter(|aq| aq.active() && !self.still.without_offsets)
        {
            let offsets = self.block_offsets.iter().copied();
            Some(controller.effective_block_offset(aq.total_weight(), offsets))
        } else if !self.in_frame_offsets.is_empty() {
            // Steered without block AQ: the offsets are weighted by area.
            let area = (self.layer.coded_width * self.layer.coded_height) as f64;
            let offsets = self.in_frame_offsets.iter().copied();
            Some(controller.effective_block_offset(area, offsets))
        } else {
            None
        }
    }

    /// Give in-frame rate control (`in_frame_rate.rs`) the superblock
    /// complexities of the frame about to be coded at `quantizer`, from its
    /// analysis `pre` (a `key` reads its spatial detail), when it watches
    /// the frame; a frame it does not watch is spared the pass over its
    /// cells.
    pub(super) fn set_in_frame_weights(
        &mut self,
        pre: Option<&PreAnalysis>,
        key: bool,
        quantizer: u32,
    ) {
        let (Some(control), Some(controller)) =
            (self.in_frame.as_ref(), self.layer.rate_control.as_ref())
        else {
            return;
        };
        let bounds = controller.in_frame_bounds();
        let step = self.quantizer_steps[quantizer as usize];
        let watched = control.watches(key, (bounds.predicted, bounds.room), step);
        let sb_log2 = self.backend.superblock_log2();
        let grid = watch_grid(self.layer.coded_width, self.layer.coded_height, sb_log2);
        if let Some(control) = self.in_frame.as_mut() {
            if watched {
                control.set_frame_weights(superblock_weights(pre, grid, sb_log2, key));
            } else {
                control.clear_frame_weights();
            }
        }
    }
}
