//! The coding tools of a frame from its role: the motion search settings,
//! the backend's role and light-superblock settings, the loop-filter effort,
//! and the frame's decision and planner parameters.

use super::recon_analysis::slot_pictures;
use super::{Encoder, FrameLight};
use super::{FrameDecision, FrameSchedule, FrameTools};
use crate::backend::CodecBackend;
use crate::backend::FrameType;
use crate::effort_class::{Classifier, KeyClassifier, LightParams};
use crate::filter_effort::{CdefEffort, FilterEffort, FrameActivity};
use crate::frame_role::FrameRole;
use crate::intra_map::{self, IntraMap};
use crate::noise_skip::camera_is_still;
use crate::params::{AnalysisParams, DecisionParams, PlannerParams};
use crate::psy_rd::PsyRd;
use crate::rate_control::RateController;
use crate::structure::FrameReferences;
use crate::threshold_control::ThresholdControl;
use nc_analysis::NoTimer;
use nc_analysis::link::SlotMask;
use nc_analysis::motion::SearchConfig;
use nc_analysis::{Analyzer, FrameAnalysis, MotionAnalysis};

impl<B: CodecBackend> Encoder<B> {
    /// The frame-level pre-pass: the source analysis (motion search against
    /// the planned references' sources) at the frame role's search settings.
    /// It runs on every frame, so that the next frame always has its
    /// reference's source to search against.
    pub(super) fn pre_pass(
        &self,
        analyzer: Option<&mut Analyzer>,
        raw_fetch: Option<&mut nc_common::SourceFetch<'_>>,
        index: u64,
        schedule: &FrameSchedule,
    ) {
        if let Some(a) = analyzer {
            self.apply_search_role(
                a,
                index,
                &schedule.planned,
                schedule.scheduled == FrameType::Key,
            );
            let refs = slot_pictures(self.layer.references.as_ref());
            match raw_fetch {
                Some(fetch) => {
                    a.analyze_source_against(fetch, schedule.planned.link(), &refs, &mut NoTimer);
                }
                None => {
                    a.analyze_written_against(schedule.planned.link(), &refs, &mut NoTimer);
                }
            }
        }
    }

    /// The coding tools of the decided frame: its role's decision and planner
    /// parameters, the texture-energy term, the backend's role, light and
    /// filter settings, the noise skip's map, and the intra-refresh window.
    pub(super) fn configure_frame_tools(
        &mut self,
        index: u64,
        decision: &FrameDecision,
        analysis: Option<&FrameAnalysis>,
    ) -> FrameTools {
        let FrameDecision {
            frame_type,
            key,
            recovery,
            references,
            ..
        } = *decision;
        let motion = analysis.and_then(|a| a.motion.as_ref());
        // Static detection compares with the reference's source frame, so it
        // means nothing on the first frame.
        let pre = analysis.filter(|a| a.motion.is_some()).map(|a| &a.pre);
        let role = self.frame_role(index, &references, key);
        let (decision_params, planner_params) =
            self.frame_params(index, &references, (role, key), analysis);
        self.frame_decision_params = decision_params;
        self.intra_map = (decision_params.intra_map_lambdas > 0.0
            && frame_type == FrameType::Inter
            && references.refresh.is_empty()
            && !self.repeating)
            .then(|| {
                let cells = (
                    self.layer.coded_width.div_ceil(intra_map::CELL),
                    self.layer.coded_height.div_ceil(intra_map::CELL),
                );
                IntraMap::from_motion(motion?, cells)
            })
            .flatten();
        self.frame_disposable = references.refresh.is_empty();
        self.frame_reconstruction_unread = self.unseen_frames()
            && references.refresh.is_empty()
            && !self.reads_frame_reconstruction(frame_type);
        self.frame_psy_rd = PsyRd::for_frame(&self.psy_params, key, references.position.layer);
        self.backend.set_psy_rd(self.frame_psy_rd);
        self.psy_source.clear();
        self.apply_backend_role(role, key);
        self.apply_light_role(index, &references, (role, key), analysis);
        self.note_label_overrides(role, key);
        let inter_frame = frame_type == FrameType::Inter;
        if self.repeating {
            self.backend.set_filter_effort(FilterEffort::REPEAT);
            // A repeat frame is not the first key's refinement frame, even
            // when it follows one.
            self.backend.set_first_key_refine(false);
        } else {
            self.apply_filter_effort((role, index), inter_frame, motion.filter(|_| inter_frame));
            let r1_active = inter_frame
                && self
                    .layer
                    .rate_control
                    .as_ref()
                    .is_some_and(|rc| rc.refine_tool_overrides().is_some());
            self.backend.set_first_key_refine(r1_active);
        }
        if decision_params.noise_skip > 0.
            && let (Some(pre), Some(motion)) = (pre, motion)
        {
            let still = camera_is_still(
                motion,
                (self.layer.width, self.layer.height),
                decision_params.noise_skip_still_translation >= 0.5,
            );
            self.layer.noise_map.update(pre, &motion.fine, still);
        }

        self.backend
            .set_noise_sigma(analysis.map_or(0.0, |a| a.noise_sigma));
        if let Some(inheritance) = self.layer.inheritance.as_mut() {
            inheritance.set_noise_sigma(f64::from(analysis.map_or(0.0, |a| a.noise_sigma)));
        }
        if let Some(labeller) = self.labels.as_mut() {
            labeller.noise_sigma = analysis.map_or(0.0, |a| a.noise_sigma);
        }
        // The sweep assumes each frame with a window references the
        // previous one: only base-layer frames code one. Upper-layer frames
        // (of a fixed layered structure, or of a layered mini-GOP still in
        // progress when an adaptive structure was held flat) leave the sweep
        // where it is; they predict only from frames of their own mini-GOP
        // and its T0 frame, and no base-layer frame predicts from them, so
        // they are clean once the base layer is.
        let base = references.position.layer == 0;
        self.window = match (self.refresh.as_mut(), frame_type) {
            (Some(sweep), FrameType::Inter) if base => {
                // A recovery frame predicts from the long-term reference,
                // coded earlier in the sweep or before it: a receiver that
                // never lost a frame may hold it partly dirty, so the sweep
                // starts again from the recovery frame.
                if recovery {
                    sweep.restart();
                }
                Some(sweep.next_window())
            }
            (Some(sweep), FrameType::Key) => {
                sweep.restart();
                None
            }
            _ => None,
        };
        self.backend.set_refresh(self.window.as_ref());
        FrameTools {
            role,
            planner_params,
        }
    }

    /// The effort role of frame `index` (`frame_role.rs`): key frames and
    /// cadence base frames are base, and with
    /// `decision.nonbase_disposable_only` so is every referenced frame.
    pub(super) fn frame_role(
        &self,
        index: u64,
        references: &FrameReferences,
        key: bool,
    ) -> FrameRole {
        let disposable = references.refresh == SlotMask::NONE;
        let referenced_nonbase = self.decision_params.nonbase_disposable_only >= 0.5 && !disposable;
        let high_rate_base = self.decision_params.nonbase_min_quantizer > 0.0
            && self
                .last_relative_quantizer
                .is_some_and(|q| q < self.decision_params.nonbase_min_quantizer);
        if key
            || referenced_nonbase
            || high_rate_base
            || self.is_cadence_base(index, references.position)
        {
            FrameRole::Base
        } else {
            FrameRole::NonBase
        }
    }

    /// Before analysing frame `index`, the motion search settings of its
    /// role, when the effort overlay or the adaptive exits (`adapt.motion`)
    /// are on. A scene cut found by this
    /// analysis makes the frame a key frame after its search ran with the
    /// non-base settings; only the cut decision sees that search.
    pub(super) fn apply_search_role(
        &self,
        analyzer: &mut Analyzer,
        index: u64,
        planned: &FrameReferences,
        key: bool,
    ) {
        let role = self.frame_role(index, planned, key);
        if let Some(search) = self.search_config(role) {
            analyzer.set_search_config(search);
        }
        let at = (
            planned.position.layer,
            planned.reference.slot,
            self.layer.last_quantizer,
        );
        self.recon.apply(analyzer, at, |q| self.sample_step(q));
    }

    /// The motion search settings of frames of `role` when they differ from
    /// the stream's: the effort overlay's, with the adapted exits and the
    /// exits' linear shifts on top.
    pub(super) fn search_config(&self, role: FrameRole) -> Option<SearchConfig> {
        let control = self
            .threshold_control
            .as_ref()
            .filter(|control| control.adapts_motion());
        let record = self.labels.is_some();
        if self.effort_overlay.is_none()
            && control.is_none()
            && self.motion_shifts.is_none()
            && !record
        {
            return None;
        }
        let mut search = match &self.effort_overlay {
            Some(overlay) => overlay.params(role).search,
            None => AnalysisParams::from_overrides(&self.config.params).search_config(),
        };
        if let Some(control) = control {
            control.apply_search(role, &mut search);
        }
        if let Some(shifts) = &self.motion_shifts {
            shifts.with_motion_shifts(
                &mut search,
                role == FrameRole::NonBase,
                self.backend.lambda(),
            );
        }
        if record {
            // The label dump records the zero-gate network's inputs.
            search.gate_net.record_inputs = true;
            search.gate_net.frame = nc_analysis::gate_net::GateFrame {
                lambda: self.backend.lambda(),
                nonbase: role == FrameRole::NonBase,
            };
        }
        Some(search)
    }

    /// Before coding frame `index`, the backend's settings of its `role`
    /// (`key`: a key frame), when the effort overlay is on.
    pub(super) fn apply_backend_role(&mut self, role: FrameRole, key: bool) {
        if let Some(overlay) = &self.effort_overlay {
            self.backend.set_frame_params(overlay.backend_overrides(
                &self.config.params,
                role,
                key,
            ));
        }
    }

    /// Before coding frame `index` of `role`, the settings of its light
    /// superblocks (`effort_class.rs`): the engine's adjusted as the
    /// frame's own are, and the backend's.
    pub(super) fn apply_light_role(
        &mut self,
        index: u64,
        references: &FrameReferences,
        (role, key): (FrameRole, bool),
        analysis: Option<&FrameAnalysis>,
    ) {
        self.frame_light = None;
        let Some(overlay) = self.light_overlay.as_ref() else {
            return;
        };
        let step = self.sample_step(self.frame_quantizer) as f32;
        let (width, height) = (self.layer.coded_width, self.layer.coded_height);
        let sb_log2 = self.backend.superblock_log2();
        let map = analysis.and_then(|analysis| {
            if key {
                overlay.applies_to_key().then(|| {
                    KeyClassifier {
                        pre: &analysis.pre,
                        effort: &crate::key_interval::key_effort_params(
                            overlay.effort,
                            self.key_ln_interval(),
                        ),
                        step,
                        width,
                        height,
                    }
                    .light_map(sb_log2)
                })
            } else {
                let motion = analysis.motion.as_ref()?;
                overlay.applies_to(role).then(|| {
                    Classifier {
                        motion,
                        effort: &overlay.effort,
                        step,
                        width,
                        height,
                    }
                    .light_map(sb_log2)
                })
            }
        });
        let Some(map) = map else {
            return;
        };
        let light = overlay.params(role);
        let overrides = overlay.backend_overrides(role).clone();
        let (decision, planner) = self.adjusted_for_frame(
            (light.decision, light.planner),
            index,
            references,
            (role, key, analysis),
        );
        self.frame_light = Some(FrameLight {
            params: LightParams { decision, planner },
            map,
        });
        self.backend.set_light_params(Some(&overrides));
    }

    /// Before coding a frame of `role`, the backend's loop-filter effort
    /// (`filter_effort.rs`): decided from `motion` on inter frames, the
    /// full filters on key frames.
    pub(super) fn apply_filter_effort(
        &mut self,
        (role, index): (FrameRole, u64),
        inter: bool,
        motion: Option<&MotionAnalysis>,
    ) {
        let mut effort = match motion {
            Some(motion) => {
                let proxy = Classifier {
                    motion,
                    effort: &self.effort_params,
                    step: self.sample_step(self.frame_quantizer) as f32,
                    width: self.layer.coded_width,
                    height: self.layer.coded_height,
                }
                .frame_proxy();
                let activity = FrameActivity {
                    role,
                    proxy: Some(proxy),
                    previous_skip_share: self.previous_skip_share,
                    cdef_reused: self.cdef_reused,
                };
                let mut effort = crate::filter_effort::decide(&self.filter_params, activity);
                if let Some(reuse) = self
                    .threshold_control
                    .as_ref()
                    .and_then(ThresholdControl::cdef_reuse_frames)
                {
                    // The adaptive interval (`adapt.cdef`): base frames search,
                    // and a non-base frame reuses while the frames since the
                    // last search are fewer than the controller allows.
                    effort.cdef = if role == FrameRole::NonBase && self.cdef_reused < reuse {
                        CdefEffort::Reuse
                    } else {
                        CdefEffort::Search
                    };
                }
                effort
            }
            None => FilterEffort::FULL,
        };
        if inter {
            effort.usage = crate::filter_effort::usage_gate(&self.filter_params, role, index);
        }
        self.cdef_reused = match effort.cdef {
            CdefEffort::Reuse => self.cdef_reused + 1,
            CdefEffort::Search => 0,
        };
        self.backend.set_filter_effort(effort);
    }

    /// The decision and planner parameters as adjusted for one frame.
    pub(super) fn frame_params(
        &self,
        index: u64,
        references: &FrameReferences,
        (role, key): (FrameRole, bool),
        analysis: Option<&FrameAnalysis>,
    ) -> (DecisionParams, PlannerParams) {
        let params = match &self.effort_overlay {
            Some(overlay) => {
                let params = overlay.params(role);
                (params.decision, params.planner)
            }
            None => (self.decision_params, self.planner_params),
        };
        self.adjusted_for_frame(params, index, references, (role, key, analysis))
    }

    /// `decision_params` and `planner_params` with frame `index`'s
    /// adjustments: the cadence base λ, the frame-level content gates, the
    /// thresholds adapted for its `role` and, on a `key` frame, its searches
    /// at the key interval (`key_interval.rs`).
    pub(super) fn adjusted_for_frame(
        &self,
        (mut decision_params, mut planner_params): (DecisionParams, PlannerParams),
        index: u64,
        references: &FrameReferences,
        (role, key, analysis): (FrameRole, bool, Option<&FrameAnalysis>),
    ) -> (DecisionParams, PlannerParams) {
        if key {
            (decision_params, planner_params) = crate::key_interval::key_search_params(
                decision_params,
                planner_params,
                self.key_ln_interval(),
            );
        }
        if let Some(control) = &self.threshold_control {
            control.apply(role, &mut decision_params, &mut planner_params);
        }
        let noise_sigma = analysis.map(|a| a.noise_sigma);
        decision_params = decision_params
            .with_frame_shift_features(role == FrameRole::NonBase, noise_sigma.unwrap_or(0.0));
        // A cadence base frame may get a lower decision/planner λ.
        if self.is_cadence_base(index, references.position) {
            decision_params.lambda_scale *= decision_params.base_lambda_scale;
            planner_params.lambda_scale *= decision_params.base_lambda_scale;
        }
        // Coding tools of the frame refining the first key (`rate.first_key_refine_frame`:
        // frame 1, frame 2, or both in the split schedule; `rate.first_key_refine_*`).
        if !key
            && let Some((inter_min_3, rd_split, lam_scale)) = self
                .layer
                .rate_control
                .as_ref()
                .and_then(RateController::refine_tool_overrides)
        {
            if inter_min_3 {
                planner_params.inter_min_log2 = 3.0;
            }
            if rd_split {
                planner_params.rd_split = 1.0;
            }
            if lam_scale > 0.0 {
                decision_params.lambda_scale *= lam_scale as f32;
                planner_params.lambda_scale *= lam_scale as f32;
            }
        }
        // A changed search can fit sensor noise rather than real motion.
        // The noise estimate already exists; apply this content gate once per
        // frame, preserving the legacy search when the configured limit wins.
        if noise_sigma.is_some_and(|sigma| sigma > decision_params.subpel_walk_max_noise_sigma) {
            decision_params.subpel_walk = 0.0;
        }
        // A frame motion search predicts well needs no intra (SVT skip_intra).
        let skip_limit = decision_params.intra_frame_skip_me_dist;
        if skip_limit > 0.0
            && analysis
                .and_then(|a| a.motion.as_ref())
                .is_some_and(|m| m.mean_me_dist() <= skip_limit)
        {
            decision_params.intra_gate_variance = f32::INFINITY;
            decision_params.intra_gate_lambdas = f32::INFINITY;
        }
        (decision_params, planner_params)
    }
}
