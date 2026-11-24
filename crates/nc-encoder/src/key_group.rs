//! The key and refinement group (`rate.key_group*`): a moderate first key,
//! then a few P frames above the mean rate while the scene is still, with the
//! key's loan repaid only after them.
//!
//! Today a first key takes 15-19 mean frames and its loan is repaid from the
//! very next frame, so the P frames after it run at 0.1-0.7 of the mean; on
//! static and texture clips they stand 1.3-1.7 dB PSNR-Y below the stream's
//! steady state at frame 30 (fair-cbr procedure 2026-11-25, sections 13-14).
//! The references code a key of 2.5-4.5 mean frames; libaom then runs seven
//! P frames at 1.3-1.6 of the mean and is steady by frame 8. A key's size is
//! a blind bet at frame 0, while after frame 1 the encoder knows whether the
//! scene is still; so the group:
//!
//! - caps the first key at `rate.key_group_key_frames` mean frames (0 = the
//!   key as today), through `RateController::key_bits_cap`, so its loan and
//!   repayment follow the smaller key;
//! - gives the next `rate.key_group_frames` P frames a budget of
//!   `rate.key_group_boost` mean frames, declining linearly to one mean frame
//!   by the group's end (boost 1: the mean rate, no starving), their spend
//!   above the mean added to the key's loan rather than read as debt;
//! - ends the group at the first P frame whose camera moves at least
//!   `rate.key_group_camera_from` luma samples per frame, or whose share of
//!   unchanged blocks is below `rate.key_group_still_from` (0: neither),
//!   handing the frame back to the normal budget;
//! - repays the key and the group's extra over what is left of the key's
//!   repayment phase after the group.
//!
//! Per block, the group adds nothing: in its frames the frame quantizer is
//! finer, and the reuse term (`reuse.rs`) refines the still cells a moderate
//! key left below what the inter level delivers. Only the first key forms a
//! group; periodic keys are planned as today.

use crate::params::RateParams;

/// The settings of the group (`rate.key_group*`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct KeyGroupSettings {
    /// Largest first key, in mean frames (0 = uncapped).
    pub key_frames: f64,
    /// P frames in the group.
    frames: u32,
    /// Budget of the group's first P frame, in mean frames.
    boost: f64,
    /// Share of unchanged blocks a P frame needs to stay in the group.
    still_from: f64,
    /// Camera motion, in luma samples per frame, that ends the group (0:
    /// none does).
    camera_from: f64,
    /// QP units finer than the key at which the group's P frames are coded
    /// (`rate.key_group_level_offset`; `None`: by budget).
    level_offset: Option<f64>,
    /// Whether the offset applies to the still cells the reuse term picks
    /// rather than to whole frames (`rate.key_group_blocks`).
    blocks: bool,
    /// Share of the bits the capped key saved that the group's refinement
    /// may spend (`rate.key_group_allowance`).
    allowance: f64,
}

impl KeyGroupSettings {
    /// The group `params` configure, or `None` when `rate.key_group` is off.
    pub(crate) fn of(params: &RateParams) -> Option<Self> {
        (params.key_group >= 0.5).then(|| Self {
            key_frames: f64::from(params.key_group_key_frames),
            // A count, rounded: the tuner searches it as a real.
            frames: params.key_group_frames.round().max(0.) as u32,
            boost: f64::from(params.key_group_boost),
            still_from: f64::from(params.key_group_still_from),
            camera_from: f64::from(params.key_group_camera_from),
            level_offset: (params.key_group_level >= 0.5)
                .then_some(f64::from(params.key_group_level_offset)),
            blocks: params.key_group_blocks >= 0.5,
            allowance: f64::from(params.key_group_allowance),
        })
    }
}

/// The group of one encoder: its settings until the first key takes them,
/// then the group under way after it.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct KeyGroups {
    settings: Option<KeyGroupSettings>,
    group: Option<KeyGroup>,
    /// The scheduled budget the key being planned would have had without
    /// the group's cap.
    ungrouped_key_bits: f64,
}

impl KeyGroups {
    /// The groups `params` configure (none with `rate.key_group` off).
    pub(crate) fn of(params: &RateParams) -> Self {
        Self {
            settings: KeyGroupSettings::of(params),
            group: None,
            ungrouped_key_bits: 0.,
        }
    }

    /// The cap on the key about to be planned, in mean frames: the first
    /// key's `rate.key_group_key_frames` (0: none, and for every later key).
    pub(crate) fn key_frames(&self, first: bool) -> f64 {
        self.settings
            .filter(|_| first)
            .map_or(0., |settings| settings.key_frames)
    }

    /// A key is planned whose budget without the group's cap would be
    /// `ungrouped_bits`.
    pub(crate) fn plan_key(&mut self, ungrouped_bits: f64) {
        self.ungrouped_key_bits = ungrouped_bits;
    }

    /// A key of `bits` was coded: the first opens the group, with a
    /// refinement allowance of `rate.key_group_allowance` of what it saved
    /// against its uncapped budget; a later key ends any group under way.
    pub(crate) fn key_coded(&mut self, bits: f64) {
        let saved = (self.ungrouped_key_bits - bits).max(0.);
        self.group = self
            .settings
            .take()
            .map(|settings| KeyGroup::start(settings).with_allowance(settings.allowance * saved));
    }

    /// The group's P frame `frames_since_key` after the key spent
    /// `above_normal` bits over its budget without the group:
    /// [`KeyGroup::spend`].
    pub(crate) fn spend(&mut self, frames_since_key: u32, above_normal: f64) {
        if let Some(group) = self.group.as_mut() {
            group.spend(frames_since_key, above_normal);
        }
    }

    /// The group after the first key, while one exists.
    pub(crate) fn group(&self) -> Option<&KeyGroup> {
        self.group.as_ref()
    }

    /// [`KeyGroup::block_offset`] of the group under way, if any.
    pub(crate) fn block_offset(&self, frames_since_key: u32) -> Option<f64> {
        self.group
            .and_then(|group| group.block_offset(frames_since_key))
    }

    /// [`KeyGroup::level_offset`] of the group under way, if any.
    pub(crate) fn level_offset(&self, frames_since_key: u32) -> Option<f64> {
        self.group
            .and_then(|group| group.level_offset(frames_since_key))
    }

    /// [`KeyGroup::observe`] of the group under way, if any.
    pub(crate) fn observe(&mut self, frame: GroupFrame) {
        if let Some(group) = self.group.as_mut() {
            group.observe(frame);
        }
    }
}

/// A key group's refinement of one P frame (`rate.key_group_blocks`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct GroupRefine {
    /// QP units finer than the frame its refined cells are coded at.
    pub offset: f64,
    /// Frames since the key (1-based): a refined cell is unchanged for
    /// that many frames.
    pub frames_since_key: u32,
}

/// What the group reads of a P frame's analysis.
#[derive(Debug, Clone, Copy)]
pub(crate) struct GroupFrame {
    /// Frames since the key (1-based).
    pub frames_since_key: u32,
    /// Share of the frame's blocks unchanged.
    pub static_fraction: f64,
    /// Camera motion, in luma samples per frame (0 without motion analysis).
    pub camera_motion: f64,
}

/// A group under way after the first key.
#[derive(Debug, Clone, Copy)]
pub(crate) struct KeyGroup {
    settings: KeyGroupSettings,
    /// Whether its P frames still take the group's budget.
    active: bool,
    /// Bits the refinement may still spend above the frames' normal
    /// budgets (infinite until [`Self::with_allowance`]).
    allowance: f64,
}

impl KeyGroup {
    pub(crate) fn start(settings: KeyGroupSettings) -> Self {
        Self {
            settings,
            active: settings.frames > 0,
            allowance: f64::INFINITY,
        }
    }

    /// The group with a refinement allowance of `bits`.
    pub(crate) fn with_allowance(self, bits: f64) -> Self {
        Self {
            allowance: bits,
            ..self
        }
    }

    /// The group's P frame `frames_since_key` after the key spent
    /// `above_normal` bits over its normal budget, charged to the
    /// refinement allowance. Once the allowance is spent, refinement stops
    /// for the rest of the group, so a wrong gate or block test costs at
    /// most what the capped key saved: whole-frame refinement on a slow pan
    /// took 61 mean frames in frames 1-8 against a 13-16-frame key today
    /// (AV1 medium, `uvg_winter`, 2026-11-25). Refinement is stopped between
    /// frames, so the frame that spends the allowance may overrun it.
    pub(crate) fn spend(&mut self, frames_since_key: u32, above_normal: f64) {
        if self.multiplier(frames_since_key).is_some() {
            self.allowance -= above_normal.max(0.);
        }
    }

    /// Whether the refinement allowance is left.
    fn refining(&self) -> bool {
        self.allowance > 0.
    }

    /// A P frame is planned: the group ends at the first one that moves or
    /// once its frames are spent. The unchanged-block share alone shut out
    /// still, detailed scenes: a noisy still hospital ward (camera motion
    /// 0.5-2.3) and a waterfall (0.1) held 0.17-0.45 of their blocks
    /// unchanged, under moving bodycam (0.30-0.40, camera 5-20), while the
    /// camera separated them (bodycam, pan and videocall 5-27 from frame 1;
    /// AV1 medium, benchmark conditions, 2026-11-25).
    pub(crate) fn observe(&mut self, frame: GroupFrame) {
        let settings = &self.settings;
        let moving = settings.camera_from > 0. && frame.camera_motion >= settings.camera_from;
        if frame.frames_since_key > settings.frames
            || frame.static_fraction < settings.still_from
            || moving
        {
            self.active = false;
        }
    }

    /// The QP units finer than the key at which the group's P frame
    /// `frames_since_key` after the key is coded (`rate.key_group_level`),
    /// while the group is active. On still content a P frame costs what
    /// refining its reference costs, which neither the budget nor the rate
    /// model predicts: after a 6-mean-frame key, budgets of 2 mean frames
    /// coded frames 1-7 at 0.1-0.5 of them with the level's step limit (5
    /// qindex AV1, 1 QP H.264), and without it the model's level overshot
    /// tenfold and was re-coded (AV1 and H.264 medium, `static_cevo_ukof`,
    /// 2026-11-25).
    pub(crate) fn level_offset(&self, frames_since_key: u32) -> Option<f64> {
        self.multiplier(frames_since_key)
            .and(self.settings.level_offset)
            .filter(|_| !self.settings.blocks && self.refining())
    }

    /// QP units finer than the frame at which the group's P frame
    /// `frames_since_key` after the key codes its unchanged, detailed cells,
    /// under `rate.key_group_blocks`. A per-cell test instead of a scene
    /// gate: whole-frame refinement, gated on camera motion, refined slow
    /// pans (camera 3.4-3.8 luma samples per frame) and video calls moving
    /// from frame 3, and lost 0.6-1.0 dB PSNR-Y on them (AV1 medium, L1
    /// windows, 2026-11-25).
    pub(crate) fn block_offset(&self, frames_since_key: u32) -> Option<f64> {
        self.multiplier(frames_since_key)
            .and(self.settings.level_offset)
            .filter(|_| self.settings.blocks && self.refining())
    }

    /// The budget multiple of the mean frame of the group's P frame
    /// `frames_since_key` after the key (1-based), while the group is active:
    /// `boost` for the first, declining linearly to 1 at the group's end.
    pub(crate) fn multiplier(&self, frames_since_key: u32) -> Option<f64> {
        let frames = self.settings.frames;
        if !self.active || frames_since_key == 0 || frames_since_key > frames {
            return None;
        }
        let done = f64::from(frames_since_key - 1) / f64::from(frames);
        Some(self.settings.boost + (1. - self.settings.boost) * done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::ParamOverrides;

    fn settings(options: &[(&str, f32)]) -> KeyGroupSettings {
        let mut o = ParamOverrides::default();
        o.set("rate.key_group", 1.);
        for &(name, value) in options {
            o.set(name, value);
        }
        KeyGroupSettings::of(&RateParams::from_overrides(&o)).unwrap()
    }

    #[test]
    fn the_budget_declines_from_the_boost_to_the_mean() {
        let g = KeyGroup::start(settings(&[
            ("rate.key_group_frames", 4.),
            ("rate.key_group_boost", 2.),
        ]));
        assert_eq!(g.multiplier(1), Some(2.));
        assert_eq!(g.multiplier(3), Some(1.5));
        assert_eq!(g.multiplier(5), None);
    }

    #[test]
    fn a_moving_frame_ends_the_group() {
        let mut g = KeyGroup::start(settings(&[("rate.key_group_still_from", 0.6)]));
        g.observe(frame(1, 0.9, 0.));
        assert!(g.multiplier(1).is_some());
        g.observe(frame(2, 0.3, 0.));
        assert_eq!(g.multiplier(2), None);
        // Once ended it stays ended.
        g.observe(frame(3, 0.9, 0.));
        assert_eq!(g.multiplier(3), None);
    }

    #[test]
    fn a_moving_camera_ends_the_group() {
        let mut g = KeyGroup::start(settings(&[
            ("rate.key_group_still_from", 0.),
            ("rate.key_group_camera_from", 4.),
        ]));
        g.observe(frame(1, 0.2, 2.));
        assert!(g.multiplier(1).is_some());
        g.observe(frame(2, 0.2, 5.));
        assert_eq!(g.multiplier(2), None);
    }

    fn frame(frames_since_key: u32, static_fraction: f64, camera_motion: f64) -> GroupFrame {
        GroupFrame {
            frames_since_key,
            static_fraction,
            camera_motion,
        }
    }

    #[test]
    fn refinement_stops_once_the_allowance_is_spent() {
        let mut g = KeyGroup::start(settings(&[
            ("rate.key_group_level", 1.),
            ("rate.key_group_blocks", 1.),
        ]))
        .with_allowance(100.);
        assert!(g.block_offset(1).is_some());
        g.spend(1, 60.);
        assert!(g.block_offset(2).is_some());
        g.spend(2, 60.);
        assert_eq!(g.block_offset(3), None);
    }

    #[test]
    fn off_by_default() {
        assert!(KeyGroupSettings::of(&RateParams::default()).is_none());
    }
}
