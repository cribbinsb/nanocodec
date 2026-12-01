//! Frame decisions on structure: the frame type (periodic, requested or
//! scene-cut keys), its place in the key schedule, long-term and second
//! references, and the motion signals the temporal structure adapts to.

use super::Encoder;
use crate::backend::{CodecBackend, FrameType};
use crate::layer::LayerPosition;
use crate::ltr::LtrAction;
use crate::qp_cadence::{CadenceRole, MotionHint};
use crate::scene::FrameCosts;
use crate::structure::{FrameReferences, MotionSignal};
use nc_analysis::{Analyzer, FrameAnalysis, MotionAnalysis};

impl<B: CodecBackend> Encoder<B> {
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
        let costs = analyzer
            .and_then(Analyzer::analysis)
            .and_then(FrameCosts::of);
        match (self.scene.as_mut(), costs) {
            (Some(scene), Some(costs)) => scene.is_cut(
                costs,
                planned.reference.distance,
                index - self.layer.last_key_index,
            ),
            _ => false,
        }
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
        residual: adjacent.then(|| motion.residual_per_sample()),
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
