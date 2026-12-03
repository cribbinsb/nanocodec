//! Frame decisions on structure: the frame type (periodic, requested or
//! scene-cut keys), its place in the key schedule, long-term and second
//! references, and the motion signals the temporal structure adapts to.

use super::Encoder;
use super::recon_analysis::scene_residual;
use super::{FrameDecision, FrameSchedule, FrameStart};
use crate::backend::{CodecBackend, FrameType};
use crate::layer::LayerPosition;
use crate::ltr::LtrAction;
use crate::qp_cadence::{CadenceRole, MotionHint};
use crate::scene::FrameCosts;
use crate::structure::{FrameReferences, MotionSignal};
use nc_analysis::{Analyzer, FrameAnalysis, MotionAnalysis};

impl<B: CodecBackend> Encoder<B> {
    /// The structure planned before analysis: the scheduled type, the
    /// long-term reference's action, and the references the motion search
    /// measures against.
    pub(super) fn schedule_frame(&mut self, start: &FrameStart) -> FrameSchedule {
        let (index, time) = (start.index, start.time);
        let (scheduled, ltr_action) = self.ltr_plan(index);
        let on_schedule = self.periodic_key(index);
        if time.timed {
            self.key_clock.coded(time.timestamp_us, self.key_period());
        }
        // A recovery frame restarts the layer pattern, as a key frame does.
        let recovery = ltr_action == LtrAction::Recover;
        let planned = self.with_ltr(
            ltr_action,
            index,
            self.structure
                .peek(index, scheduled == FrameType::Key || recovery),
        );
        let planned = self.with_second(index, planned, (scheduled == FrameType::Key, None));
        FrameSchedule {
            scheduled,
            ltr_action,
            on_schedule,
            recovery,
            planned,
        }
    }

    /// The frame's structure once analysed: a scene cut makes it a key, the
    /// temporal structure gives its references, and the long-term and second
    /// references and receiver feedback record it as coded.
    pub(super) fn decide_structure(
        &mut self,
        start: &FrameStart,
        schedule: &FrameSchedule,
        analyzer: Option<&mut Analyzer>,
        raw_direct: Option<nc_common::RawFrame<'_>>,
    ) -> FrameDecision {
        let (index, time, held) = (start.index, start.time, start.held);
        let FrameSchedule {
            scheduled,
            ltr_action,
            on_schedule,
            recovery,
            planned,
        } = *schedule;
        // A scene cut turns a scheduled inter frame into a key frame, which
        // refreshes every reference slot (the analyzer's sources too).
        let cut = scheduled == FrameType::Inter
            && self.is_scene_cut(index, &planned, analyzer.as_deref());
        let frame_type = if cut { FrameType::Key } else { scheduled };
        if frame_type == FrameType::Key {
            self.layer.last_key_index = index;
            if !on_schedule {
                self.key_clock
                    .restart(index, time.timed.then_some(time.timestamp_us));
            }
            if let Some(scene) = self.scene.as_mut() {
                scene.reset();
            }
        }
        let key = frame_type == FrameType::Key;
        if let Some(inheritance) = self.layer.inheritance.as_ref() {
            self.structure
                .observe_inheritance(inheritance.loss().map(|loss| loss as f32));
        }
        let references = self.structure.next(index, key || recovery);
        let ltr_action = if key { LtrAction::None } else { ltr_action };
        let references = self.with_ltr(ltr_action, index, references);
        // The motion was measured against the planned reference.
        if let Some(a) = analyzer.as_deref().and_then(Analyzer::analysis)
            && let Some(hint) = a
                .motion
                .as_ref()
                .and_then(|m| cadence_motion_hint(m, planned.reference.distance, self.layer.width))
        {
            self.moving_camera
                .observe(hint.camera_motion, f64::from(a.pre.static_fraction));
        }
        if let Some(second) = self.layer.second.as_mut() {
            second.camera_moving(self.moving_camera.moving());
        }
        let depth = analyzer
            .as_deref()
            .and_then(Analyzer::analysis)
            .map(|a| self.cadence_depth(a, &references));
        let references = self.with_second(index, references, (key, depth));
        // A held frame is coded as a copy of the frame just before it, the
        // picture the receiver shows (`hold.rs` "Repeat frames").
        self.repeating =
            held && !key && references.reference.distance == 1 && self.refresh.is_none();
        if let Some(ltr) = self.ltr.as_mut() {
            ltr.coded(index, key, ltr_action);
        }
        if let Some(second) = self.layer.second.as_mut() {
            second.coded(index, &references);
        }
        let referenced = self.feedback.coded(index, (key, recovery), &references);
        if let (true, Some(a)) = (cut, analyzer) {
            // A frame read in place whose input the analyzer did not keep
            // (planned as disposable) becomes a reference searched against:
            // copy it now. Against the reconstruction nothing is searched.
            if let Some(frame) = raw_direct
                && a.reference_source() == nc_analysis::ReferenceSource::Source
                && !a.retains_input(schedule.planned.link())
            {
                crate::input::write_raw(&self.dsp, &frame, a.current_frame_mut());
            }
            a.refresh_current(references.refresh);
        }
        FrameDecision {
            frame_type,
            key,
            recovery,
            references,
            depth,
            referenced,
        }
    }

    /// The temporal structure adapts to the motion the analysis measured
    /// against the `planned` reference.
    pub(super) fn observe_planned_motion(
        &mut self,
        analysis: Option<&FrameAnalysis>,
        planned: &FrameReferences,
    ) {
        if let Some(analysis) = analysis
            && let Some(motion) = &analysis.motion
        {
            let distance = planned.reference.distance;
            self.structure.observe(motion_signal(
                motion,
                Some(analysis),
                distance,
                self.layer.width,
            ));
        }
    }

    /// Frame `index`'s type: a key frame every `intra_period` frames, on
    /// request, or always if the backend has no inter frames.
    pub(super) fn frame_type(&mut self, index: u64) -> FrameType {
        let forced = std::mem::take(&mut self.force_keyframe);
        if !forced && self.backend.supports_inter() && !self.periodic_key(index) {
            FrameType::Inter
        } else {
            FrameType::Key
        }
    }

    /// Whether frame `index` is a scheduled key frame: every `intra_period`
    /// frames from the last key, or only the first while intra refresh
    /// replaces periodic keys (`key_clock.rs`). A timestamped frame follows
    /// time instead: a live source's skipped captures do not stretch the key
    /// interval; untimed frames keep the frame-count schedule exactly.
    pub(super) fn periodic_key(&self, index: u64) -> bool {
        self.key_clock
            .is_due(index, self.schedule_time(), self.key_period())
    }

    /// The frame being planned's capture time when it is timestamped (the
    /// key schedule then follows time).
    pub(super) fn schedule_time(&self) -> Option<i64> {
        self.frame_time
            .timed
            .then_some(self.frame_time.timestamp_us)
    }

    /// Frames from `index` to the next scheduled key frame (`None` when no
    /// later key is scheduled; `key_clock.rs`).
    pub(super) fn frames_to_next_key(&self, index: u64) -> Option<u64> {
        let period = self.key_period();
        (period != u64::MAX && period > 0).then(|| {
            self.key_clock
                .frames_to_next(index, self.schedule_time(), period)
        })
    }

    /// The key interval feature of key-frame settings (`key_interval.rs`):
    /// every key restarts the schedule (`key_clock.rs`), so each serves the
    /// key period.
    pub(super) fn key_ln_interval(&self) -> f64 {
        crate::key_interval::ln_interval(self.key_period(), self.nominal_fps())
    }

    /// Frames per second of the nominal rate in force (`nominal_rate`).
    pub(super) fn nominal_fps(&self) -> f64 {
        f64::from(self.nominal_rate.num) / f64::from(self.nominal_rate.den)
    }

    /// Frames between scheduled key frames (effectively never with intra
    /// refresh, whose sweeps replace them).
    pub(super) fn key_period(&self) -> u64 {
        if self.refresh.is_some() {
            u64::MAX
        } else {
            u64::from(self.config.intra_period)
        }
    }

    /// Whether frame `index` at `position` is a base frame of SVT's
    /// flat-IPP pseudo-layer cadence: every `base_period`th frame, or with
    /// real temporal layers the T0 frames.
    pub(super) fn is_cadence_base(&self, index: u64, position: LayerPosition) -> bool {
        let period = (self.decision_params.base_period.round() as u64).max(1);
        if position.layers > 1 {
            position.layer == 0
        } else {
            index.is_multiple_of(period)
        }
    }

    /// Whether inter frame `index` (analysed against `planned`'s reference)
    /// is a scene cut (`scene.rs`).
    pub(super) fn is_scene_cut(
        &mut self,
        index: u64,
        planned: &FrameReferences,
        analyzer: Option<&Analyzer>,
    ) -> bool {
        // The costs are summed over the frame's blocks: only for a detector
        // that reads them (`scene.detect`; +104,000 instructions a 720p frame
        // against the reconstruction with it off, H.264 veryfast, 2026-12-02).
        let Some(scene) = self.scene.as_mut() else {
            return false;
        };
        let costs = analyzer
            .and_then(Analyzer::analysis)
            .and_then(FrameCosts::of);
        costs.is_some_and(|costs| {
            scene.is_cut(
                costs,
                planned.reference.distance,
                index - self.layer.last_key_index,
            )
        })
    }

    /// Frame `index`'s scheduled type and what the long-term reference
    /// policy does to it (`ltr.rs`): a loss without a usable LTR forces a
    /// key frame.
    pub(super) fn ltr_plan(&mut self, index: u64) -> (FrameType, LtrAction) {
        let scheduled = self.frame_type(index);
        let base = self.structure.peek(index, false).position.layer == 0;
        match (self.ltr.as_ref(), scheduled) {
            (Some(ltr), FrameType::Inter) => match ltr.action(index, base) {
                LtrAction::Key => (FrameType::Key, LtrAction::None),
                action => (FrameType::Inter, action),
            },
            _ => (scheduled, LtrAction::None),
        }
    }

    /// `references` changed by the LTR policy's `action` for frame `index`.
    pub(super) fn with_ltr(
        &self,
        action: LtrAction,
        index: u64,
        references: FrameReferences,
    ) -> FrameReferences {
        match self.ltr.as_ref() {
            Some(ltr) => ltr.apply(action, index, references),
            None => references,
        }
    }

    pub(crate) fn with_second(
        &self,
        index: u64,
        references: FrameReferences,
        (key, depth): (bool, Option<f64>),
    ) -> FrameReferences {
        match self.layer.second.as_ref() {
            Some(second) => {
                let high_quality = key || self.is_high_quality(index, references.position);
                let applied = second.apply(index, high_quality, references);
                second.planned(applied, high_quality, depth)
            }
            None => references,
        }
    }

    /// Whether inter frame `index` is coded finer than its neighbours: a
    /// base-layer frame of a layered structure, or a base frame of the QP
    /// cadence (`qp_cadence.rs`) in a flat one.
    pub(super) fn is_high_quality(&self, index: u64, position: LayerPosition) -> bool {
        if position.layers > 1 {
            position.layer == 0
        } else {
            self.layer
                .cadence
                .role(index.saturating_sub(self.layer.last_key_index))
                == CadenceRole::Base
        }
    }
}

/// The camera's displacement against the frame's reference (luma samples):
/// the global motion fit's translation plus its zoom at the picture edge.
pub(super) fn camera_displacement(motion: &MotionAnalysis, width: usize) -> f32 {
    let global = &motion.global;
    global.tx.hypot(global.ty) + global.zoom.abs() * width as f32 / 2.0
}

/// What the adaptive temporal structure reads from one frame's motion:
/// camera motion per frame (global translation plus zoom at the picture
/// edge, over the reference distance), for distance-1 frames the
/// compensable share of the frame difference, the static-block fraction
/// and the motion-compensated residual, and from the frame's analysis (`frame`, when there is one) the
/// still-block fraction and whether the input repeats the previous one.
pub(super) fn motion_signal(
    motion: &MotionAnalysis,
    frame: Option<&FrameAnalysis>,
    distance: u32,
    width: usize,
) -> MotionSignal {
    let adjacent = distance == 1;
    MotionSignal {
        camera_motion: camera_displacement(motion, width) / distance.max(1) as f32,
        compensable: adjacent.then(|| motion.compensable_share()),
        still_fraction: frame.map_or(0.0, |f| f.still.fraction),
        repeat: frame.and_then(|f| f.repeat),
        static_fraction: frame.filter(|_| adjacent).map(|f| f.pre.static_fraction),
        residual: adjacent.then(|| scene_residual(motion, frame)),
    }
}

/// The motion the QP cadence's motion gate reads, when the frame was
/// analysed against its immediate predecessor (the compensable share is
/// not comparable over longer distances).
pub(super) fn cadence_motion_hint(
    motion: &MotionAnalysis,
    distance: u32,
    width: usize,
) -> Option<MotionHint> {
    let signal = motion_signal(motion, None, distance, width);
    signal.compensable.map(|compensable| MotionHint {
        camera_motion: f64::from(signal.camera_motion),
        compensable: f64::from(compensable),
    })
}
