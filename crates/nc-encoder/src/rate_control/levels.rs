//! Quantizer levels: the inter level and its steps, per-role and cadence
//! offsets, quality and stillness floors, pre-key quieting, and the noise and
//! distortion signals that move them.

use super::key_budget::ToldToKey;
use super::{
    CAP_STEP_FRAMES, Complexity, INTER_MODEL, KEY_MODEL, LayerShare, RateController,
    STILL_AVERAGE_SECONDS,
};
use crate::layer::LayerPosition;
use crate::qp_cadence::{CadenceRole, QP_UNITS_PER_OCTAVE, step_ratio};
use crate::still_refine::KEY_RUN_UP_FRAMES;

impl RateController {
    /// Count an inter frame's share of unchanged blocks into `still_share`,
    /// and re-plan the first key once a second of it is in.
    pub(super) fn track_stillness(&mut self, static_fraction: f64) {
        self.still_frames = self.still_frames.saturating_add(1);
        let weight = (1. / f64::from(self.still_frames))
            .max(1. / (STILL_AVERAGE_SECONDS * self.frame_fps))
            .min(1.);
        self.still_share += (static_fraction - self.still_share) * weight;
        if self
            .first_key_replan_at
            .is_some_and(|at| self.frames_since_key >= at)
        {
            self.first_key_replan_at = None;
            self.replan_first_key();
        }
    }

    /// Model slot of a frame: one for keys; one per temporal-layer role in
    /// a layered structure; one per cadence role for flat inter frames, or a
    /// single shared one when the cadence is flat.
    pub(super) fn model_slot(&self, key: bool, index: u64, layer: LayerPosition) -> usize {
        if key {
            KEY_MODEL
        } else if !layer.is_flat() {
            INTER_MODEL + CadenceRole::of_layer(layer).index()
        } else if self.cadence.is_flat() {
            INTER_MODEL
        } else {
            INTER_MODEL + self.cadence.role(index - self.last_key_index).index()
        }
    }

    /// Inter level step that spends `budget` per frame on average over one
    /// cadence cycle (or mini-GOP of a layered structure):
    /// `Σ_roles m_r·h·k_r / (s·ratio_r)^e = n·budget`, solved for `s`,
    /// where `k_r` is role `r`'s hint against the planned frame's role's
    /// ([`Self::role_hint_ratio`]). A role not yet observed borrows the mean
    /// of the observed roles. `distance`: frames since the last key (which
    /// cadence cycle applies); `slot`: the planned frame's model slot.
    pub(super) fn inter_level_step(
        &self,
        hint: f64,
        budget: f64,
        strength: f64,
        (layer, slot): (LayerPosition, usize),
        distance: u64,
    ) -> Option<f64> {
        let roles = self.cycle_roles(strength, layer, distance, slot)?;
        let exponent = self.settings.config.rate_exponent;
        let frames = roles.len() as f64;
        let weighted: f64 = roles
            .iter()
            .map(|&(model, ratio)| model * ratio.powf(-exponent))
            .sum();
        let budget = budget.max(1.);
        Some((weighted * hint / (frames * budget)).powf(1. / exponent))
    }

    /// How much role `class`'s frames read in hint against the frames of
    /// `slot` (smoothed, as the models are): each role's model is learnt
    /// against its own frames' hints, so planning with `slot`'s hint scales
    /// it by this. 1 until both have been seen. Without it a role whose
    /// frames read a different hint was mispredicted by that ratio (AV1
    /// medium with analysis on the reconstruction and the coding error taken
    /// out of the hint: refresh frames read 1.8x the quiet frames' hint,
    /// were planned 15-30 % short of their bits, and the debt left the
    /// stream 8 % under its target).
    fn role_hint_ratio(&self, class: usize, slot: usize) -> f64 {
        match (self.role_hint[class], self.role_hint[slot]) {
            (Some(role), Some(planned)) if class != slot => role / planned,
            _ => 1.,
        }
    }

    /// The per-role bits models (each scaled by [`Self::role_hint_ratio`])
    /// and step ratios of the cadence cycle (or
    /// layered mini-GOP) holding the frame `distance` frames after the key;
    /// a role not yet observed borrows the mean of the observed roles.
    fn cycle_roles(
        &self,
        strength: f64,
        layer: LayerPosition,
        distance: u64,
        slot: usize,
    ) -> Option<Vec<(f64, f64)>> {
        if layer.is_flat() && self.cadence.is_flat() {
            return self.model[INTER_MODEL].map(|m| vec![(m, 1.)]);
        }
        let observed: Vec<f64> = self.model[INTER_MODEL..]
            .iter()
            .flatten()
            .copied()
            .collect();
        if observed.is_empty() {
            return None;
        }
        let fallback = observed.iter().sum::<f64>() / observed.len() as f64;
        let role = |role: CadenceRole, offset: f64| {
            let class = INTER_MODEL + role.index();
            let model =
                self.model[class].map_or(fallback, |m| m * self.role_hint_ratio(class, slot));
            (model, step_ratio(offset))
        };
        Some(if layer.is_flat() {
            self.cadence
                .cycle(distance)
                .map(|d| role(self.cadence.role(d), self.cadence.offset(d, strength)))
                .collect()
        } else {
            let positions = layer.cycle();
            if self.ladder.base_cadence() == 0. || self.cadence.is_flat() {
                positions
                    .into_iter()
                    .map(|position| {
                        role(
                            CadenceRole::of_layer(position),
                            self.ladder.offset(position),
                        )
                    })
                    .collect()
            } else {
                // The cadence cycle holding this frame, each frame at its
                // mini-GOP position and, on T0, its cadence share.
                let period = u64::from(layer.period);
                let at = |d: u64| {
                    let position =
                        (u64::from(layer.position) + d + period - distance % period) % period;
                    positions[position as usize]
                };
                let base = self.ladder.base_cadence();
                self.cadence
                    .cycle(distance)
                    .map(|d| {
                        let position = at(d);
                        let cadence = if position.layer == 0 {
                            base * self.cadence.offset(d, strength)
                        } else {
                            0.
                        };
                        role(
                            CadenceRole::of_layer(position),
                            self.ladder.offset(position) + cadence,
                        )
                    })
                    .collect()
            }
        })
    }

    /// While finer inter frames no longer buy quality
    /// (`RefinementGain::exhausted`), keep the inter level from getting
    /// finer than the previous one and coarsen it by one quantizer every
    /// `CAP_STEP_FRAMES` frames; the hold ends as soon as the measured gain
    /// returns. Returns the level and whether the hold raised it.
    pub(super) fn hold_exhausted_refinement(&mut self, key: bool, level: u32) -> (u32, bool) {
        if key {
            self.refinement.reset();
            self.cap_frames = 0;
            return (level, false);
        }
        let Some(previous) = self
            .last_inter_quantizer
            .filter(|_| self.refinement.exhausted())
        else {
            self.cap_frames = 0;
            return (level, false);
        };
        self.cap_frames += 1;
        let climb = u32::from(self.cap_frames.is_multiple_of(CAP_STEP_FRAMES));
        let held = (previous + climb).min(self.settings.max);
        (level.max(held), held > level)
    }

    /// The inter level quantizer of the latest inter frame (`None` before
    /// the first): the quantizer the frames around a key are coded at.
    pub fn inter_level(&self) -> Option<u32> {
        self.last_inter_quantizer
    }

    /// Whether the encoder should measure each frame's temporal noise
    /// ([`Complexity::residual_sigma`]).
    pub fn wants_temporal_noise(&self) -> bool {
        self.settings.config.temporal_noise_stat || self.quality_floor.wants_noise()
    }

    /// The QP cadence's strength on the frame `hint` describes: the
    /// cadence's own, or the structure's depth where that is stronger.
    pub(super) fn cadence_strength(&self, hint: &Complexity) -> f64 {
        let own = self.cadence.strength(hint.static_fraction, hint.motion);
        self.cadence_depth.map_or(own, |depth| own.max(depth))
    }

    /// The least QP cadence strength (0..1) on the frames that follow,
    /// when the structure sets one from the measured inheritance
    /// (`inheritance.rs`, `structure.inherited_depth`); `None` leaves the
    /// strength to the cadence alone (static share and motion gate).
    pub fn set_cadence_depth(&mut self, depth: Option<f64>) {
        self.cadence_depth = depth;
    }

    /// Whether the encoder should report the luma distortion of the frame
    /// just coded (`observe_distortion`): every frame for the refinement
    /// gain and the quiet run-up; else, for `rate.key_quality_match`, keys
    /// and the [`KEY_RUN_UP_FRAMES`] before a scheduled key, all its match
    /// reads. Without that the presets that turn the quiet run-up off
    /// planned their keys at the last inter level alone, which on a still
    /// picture moves with every refinement burst (AV2 Faster's cheaper key
    /// modes, b9c7a6382, `pool_chad_1_093` 298k, keys every 300: the same
    /// inter frames to frame 291, then a burst at 292 of 150 against 74
    /// kbit, level 182 against 174 at the key, key 78 against 108 kbit,
    /// 24.98 against 25.68 dB).
    pub fn wants_distortion(&self) -> bool {
        let run_up = self.key_quality_match > 0.
            && (self.last_key
                || self
                    .key_schedule
                    .frames_to_key
                    .is_some_and(|frames| frames <= KEY_RUN_UP_FRAMES));
        (self.refinement.enabled() && !self.last_key) || self.still.quiets() || run_up
    }

    /// The share (0..=1) of the frame just coded that the noise skip took,
    /// for the skip-aware budget of the next inter frame; a key resets it.
    pub fn observe_noise_skip(&mut self, skipped_share: f64) {
        if self.last_key {
            self.skip_budget.reset();
        } else {
            self.skip_budget.observe(skipped_share);
        }
    }

    /// The luma mean squared error of the frame just coded, for the
    /// refinement-gain measure of the quality cap.
    pub fn observe_distortion(&mut self, mse: f64) {
        self.key_quality.observe(self.last_key, mse);
        if !self.last_key && self.refinement.enabled() {
            let qp_units = QP_UNITS_PER_OCTAVE * self.steps[self.current as usize].log2();
            self.refinement.observe(qp_units, mse);
        }
    }

    /// Finest quantizer a still picture's refinement may take on an inter
    /// frame with `still_share` unchanged blocks (any on a key): the step
    /// whose predicted refinement fits the strict room (`rate.refine_cost`,
    /// `still_refine.rs`); the finest quantizer when off.
    pub(super) fn still_refine_floor(&self, key: bool, still_share: f64) -> u32 {
        let exponent = self.settings.config.rate_exponent;
        match self
            .refine
            .finest_step(self.strict_room(false), still_share, exponent)
            .filter(|_| !key)
        {
            Some(step) => self.quantizer_for(step),
            None => self.settings.min,
        }
    }

    /// Finest quantizer the quality cap allows the next frame
    /// (`quality_cap.rs`).
    pub(super) fn quality_floor(&self) -> u32 {
        self.quantizer_for(self.quality_floor.step(self.bits_per_pixel()))
    }

    /// The QP offset of the next frame from the inter level: its layer's
    /// ladder offset, its cadence offset, or 0 (keys and flat streams).
    pub(super) fn frame_offset(
        &self,
        key: bool,
        layer: LayerPosition,
        index: u64,
        strength: f64,
    ) -> f64 {
        if key || (layer.is_flat() && self.cadence.is_flat()) {
            0.
        } else if !layer.is_flat() {
            self.ladder.offset(layer) + self.base_cadence_offset(layer, index, strength)
        } else {
            self.cadence_offset(index, strength)
        }
    }

    /// The QP cadence's share on a T0 frame of a layered mini-GOP
    /// (`layers.base_cadence`), at its distance from the key: every
    /// cadence-period-th frame's T0 is coded finer, so content the T0 chain
    /// passes on is refined less often but finer, as on flat streams.
    fn base_cadence_offset(&self, layer: LayerPosition, index: u64, strength: f64) -> f64 {
        if layer.layer != 0 || self.ladder.base_cadence() == 0. {
            return 0.;
        }
        self.ladder.base_cadence() * self.cadence_offset(index, strength)
    }

    /// QP offset from the inter level to the mean step of the mini-GOP
    /// holding `layer`, the level a key is planned against (`key_step`). A
    /// flat cadence's level is its middle frames' quantizer (base finer,
    /// leaves coarser: 0 here), but the layer ladder anchors the level at
    /// T0, its finest frame, so a key held to that level was planned like a
    /// T0 frame instead of like its inter frames. AV1 Veryfast with fixed
    /// L1T3 (`pool_crowd_mot_mot17_04`, 97 kbit/s, keys every 2 s): keys at
    /// qindex 180 against 203 unlayered, 1.8x the bytes, 2.8 dB above the P
    /// frames before them; planned against the mean (`rate.key_level_mean`
    /// 1), qindex 216 and 0.64 dB. L1T3 at the CBR ladder (0.35 / 0.7) puts
    /// the mean 6 QP above T0.
    pub(super) fn level_mean_offset(&self, layer: LayerPosition) -> f64 {
        if layer.is_flat() {
            return 0.;
        }
        let cycle = layer.cycle();
        let sum: f64 = cycle.iter().map(|&p| self.ladder.offset(p)).sum();
        sum / cycle.len() as f64
    }

    /// The QP offset inter frame `index` at `layer` gets from the inter
    /// level by its role at cadence `strength` (`frame_offset`), for
    /// planning that precedes [`Self::select`].
    pub fn role_offset(&self, layer: LayerPosition, index: u64, strength: f64) -> f64 {
        self.frame_offset(false, layer, index, strength)
    }

    /// QP units from the base to the leaf frames of the cadence cycle
    /// holding flat inter frame `index` at `strength` ([`QpCadence::span`],
    /// at this controller's scaled cadence).
    pub fn cadence_span(&self, index: u64, strength: f64) -> f64 {
        self.cadence.span(index - self.last_key_index, strength)
    }

    /// The cadence offset of flat inter frame `index` at `strength`, quieted
    /// before a key.
    pub(super) fn cadence_offset(&self, index: u64, strength: f64) -> f64 {
        self.quieted(
            index,
            self.cadence.offset(index - self.last_key_index, strength),
        )
    }

    /// `offset` with no base boost in the last `rate.prekey_quiet` before a
    /// scheduled periodic key: whatever a finer frame refines there the key
    /// codes again (AV1 Default, 600 f still points: 8-20% of the base
    /// bursts' bits fell in the second before a key).
    fn quieted(&self, index: u64, offset: f64) -> f64 {
        self.still.quieted(
            self.to_key(index),
            offset,
            self.key_quality.quiet_strength(),
        )
    }

    /// Frames from frame `index` to the next scheduled key (`None`: none
    /// scheduled): the encoder's schedule when it told us, else counted from
    /// the last key (every key restarts the schedule, `key_clock.rs`).
    pub(super) fn to_key(&self, index: u64) -> Option<u64> {
        if let ToldToKey::Frames(told) = self.key_schedule.told {
            return told;
        }
        let period = u64::from(self.period);
        (period > 0 && self.period != u32::MAX)
            .then(|| period - index.saturating_sub(self.last_key_index) % period)
    }

    /// How far the quiet run-up to a key applies (`KeyQuality::quiet_strength`).
    pub fn prekey_quiet_strength(&self) -> f64 {
        self.key_quality.quiet_strength()
    }

    /// The floor of a frame at `offset` QP from the inter level: the quality
    /// floor `floor`, or with `rate.quality_floor_cadence` the floor moved by
    /// a finer frame's offset, so the cadence's base frames keep their boost
    /// while the floor bounds the level.
    pub(super) fn frame_floor(&self, floor: u32, offset: f64) -> u32 {
        let step = self.quality_floor.step(self.bits_per_pixel());
        if self.quality_floor.keeps_cadence() && offset < 0. && step > 0. {
            self.quantizer_for(step * step_ratio(offset))
        } else {
            floor
        }
    }

    /// Largest change of the inter level from one frame to the next: the
    /// codec's step limit times `rate.level_step_scale`. The level re-solves
    /// every frame from noisy complexity hints, and on steady content that
    /// jitter alone is visible flicker (AV1 `lowlight_pp22_004` at 500 kbps,
    /// cadence off: mean |dPSNR| 0.115 dB with the 20-qindex limit, 0.063
    /// with 2). On the CBR flicker set (3 lowlight, bodycam, crowd, pan; 150
    /// f) 0.5 gave AV1 `J_real` -0.1%, mean |dPSNR| -0.04 dB (bodycam -0.10)
    /// and bodycam worst-1% -31%; 0.25 reacted too slowly (`J_real` +1.1%).
    ///
    /// The limit is scaled down by `rate.still_level_damping` times
    /// the running unchanged-block share. On a still picture an inter
    /// frame's bits barely respond to its level until the level passes the
    /// quality the picture holds, then jump 100-500x (a refinement: H.264
    /// `fit_static_otw283` 150 kbps, 35-byte frames at QP 45-65, then 12-26
    /// kB at QP 32-35). The level, solved from a budget those frames
    /// cannot spend, descends at its full step limit and overshoots that
    /// cliff by however far the last step carried it, so a near-no-op
    /// decision change (0.25 -> 0.26 lambdas of the winner walk) moved the
    /// 150-frame bytes by -6.7 %. Descending slower makes each crossing
    /// shallower and its refinement smaller and more regular.
    pub(super) fn level_step(&self) -> u32 {
        let damped = 1. - self.still_level_damping * self.still_share;
        ((f64::from(self.settings.step) * self.level_step_scale * damped).round() as u32).max(1)
    }

    /// The upward part of the inter-level limit from `previous` towards
    /// `goal`: `step`, or the whole way when the model prices the frame at
    /// the limited level past `rate.level_step_overshoot` times its budget
    /// and the frame is mostly changing and not motion the search predicts
    /// (`rate.level_step_overshoot_max_still`, `_max_compensable`).
    /// The limit exists against flicker from noisy complexity hints; a frame
    /// predicted at several times its budget is a fade or an uncoded cut,
    /// not noise, and holding its level fills the buffer for the frames
    /// after it.
    pub(super) fn upward_level_step(&self, previous: u32, goal: u32, step: u32) -> u32 {
        let limited = previous.saturating_add(step).min(self.settings.max);
        if self.level_step_overshoot <= 0.
            || goal <= limited
            || self.frame_still_share >= self.level_step_overshoot_max_still
            || self.frame_compensable >= self.level_step_overshoot_max_compensable
        {
            return step;
        }
        let overshoot = (self.steps[goal as usize] / self.steps[limited as usize])
            .powf(self.settings.config.rate_exponent);
        if overshoot > self.level_step_overshoot {
            goal - previous
        } else {
            step
        }
    }

    /// `level`, raised to `floor`, within the bounds `share` sets the frame
    /// (an inter frame's finest quantizer, a key's anchor), and whether the
    /// share capped it (its budget scale or its quantizer floor). The frame's
    /// plan caps end here: recode rooms after the plan see only its
    /// reallocated drain.
    pub(super) fn share_bounded_level(
        &mut self,
        key: bool,
        level: u32,
        floor: u32,
        share: &LayerShare,
    ) -> (u32, bool) {
        let (min, max) = (self.settings.min, self.settings.max);
        let min_inter_q = share.min_inter_quantizer.filter(|_| !key);
        let capped =
            !key && (share.budget_scale < 1.0 || min_inter_q.is_some_and(|min_q| level < min_q));
        self.share = LayerShare {
            reallocated_bits: share.reallocated_bits,
            ..LayerShare::WHOLE
        };
        let mut level = level.max(floor);
        if let Some(min_q) = min_inter_q {
            level = level.max(min_q.clamp(min, max));
        }
        if let Some(anchor) = share.key_anchor.filter(|_| key) {
            let lo = anchor.min.clamp(min, max);
            level = level.clamp(lo, anchor.max.clamp(lo, max));
        }
        (level, capped)
    }
}
