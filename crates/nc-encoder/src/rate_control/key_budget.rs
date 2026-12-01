//! Key-frame budgets: the key's bit cap and boost, its allowance and quality
//! step, the loan the following inter frames repay, still-scene keys, and the
//! first key's planning.

use super::{
    Complexity, DB_PER_STEP_OCTAVE, HELD_KEY_MIN_PHASE_SHARE, KEY_MODEL, LayerShare,
    MIN_BUDGET_CORRECTION, REPLAN_MIN_SECONDS, RateController, STILL_AVERAGE_SECONDS,
};
use crate::params::RateParams;
use crate::period_ledger::fixed_camera;
use crate::qp_cadence::{QP_UNITS_PER_OCTAVE, step_ratio};

impl RateController {
    /// Frames over which a key's loan is repaid: the key period,
    /// capped at `rate.key_repay_seconds` so very long or infinite periods
    /// (single-key streams, intra refresh) still repay the first key.
    pub(super) fn repay_frames(&self) -> u32 {
        let horizon = (self.phase_repay_seconds * self.frame_fps).ceil().max(1.);
        self.period.max(1).min(horizon as u32)
    }

    /// The repay horizon of a key planned now: `rate.key_repay_seconds`,
    /// blended linearly towards `rate.key_repay_still_seconds` as the running
    /// share of unchanged blocks rises from `rate.key_repay_still_from` to
    /// `rate.key_repay_still_full`. Chosen once per key, so a phase's loan
    /// and repayment stay consistent; the first key has no history, takes
    /// the moving-scene horizon and is re-planned once a second of history
    /// exists (`replan_first_key`). Safe for the rate: the loan is repaid in
    /// full either way, only more slowly, and the debit term keeps the
    /// moving-scene horizon, so the long-run rate holds.
    fn repay_seconds_for_key(&self) -> f64 {
        let still = if self.key_repay_still_seconds > 0. {
            self.key_repay_still_seconds
        } else {
            self.key_repay_seconds
        };
        let span = self.key_repay_still_full - self.key_repay_still_from;
        let weight = if span > 0. {
            ((self.still_share - self.key_repay_still_from) / span).clamp(0., 1.)
        } else if self.still_share >= self.key_repay_still_full {
            1.
        } else {
            0.
        };
        self.key_repay_seconds + weight * (still - self.key_repay_seconds)
    }

    /// Re-plan the first key's repayment once [`STILL_AVERAGE_SECONDS`] of
    /// inter frames show how still the scene is: single-key and long-GOP
    /// streams have no history at their first key, which is the key a still
    /// scene keeps referencing longest. The remaining loan is spread over the
    /// rest of the new horizon by choosing the boost whose repayment phase
    /// repays exactly that loan in exactly those frames (with uniform budget
    /// U and per-frame repayment r = debt / remaining frames, the phase's
    /// inter budget U·F/(F-1+b) repays U-r when b = (U + r(F-1)) / (U - r)),
    /// so no loan is forgiven or double-counted. A horizon the loan cannot
    /// be spread over (the phase already over, or r >= U) is left alone.
    pub(super) fn replan_first_key(&mut self) {
        let horizon = self.repay_seconds_for_key();
        if (horizon - self.phase_repay_seconds).abs() < REPLAN_MIN_SECONDS {
            return;
        }
        let frames = (horizon * self.frame_fps)
            .ceil()
            .max(1.)
            .min(f64::from(self.period.max(1)));
        let remaining = frames - f64::from(self.frames_since_key);
        let uniform = self.uniform_budget();
        let repayment = self.scheduled_key_debt / remaining.max(1.);
        if remaining < 1. || repayment >= uniform {
            return;
        }
        self.phase_repay_seconds = horizon;
        self.loan_boost = (uniform + repayment * (frames - 1.)) / (uniform - repayment);
    }

    /// The key interval feature of the key being planned
    /// (`key_interval.rs`): every key restarts the schedule, so each serves
    /// the key period.
    fn key_ln_interval(&self) -> f64 {
        crate::key_interval::ln_interval(u64::from(self.period), self.fps)
    }

    /// The buffer share the key being planned may take: the first key's
    /// (`rate.key_cap_buffer_first`) before any frame, every later key's
    /// (`rate.key_cap_buffer`) after.
    pub(super) fn key_cap_buffer(&self) -> f64 {
        if self.stats.frames == 0 {
            self.key_caps.buffer(true)
        } else {
            let base = self.key_caps.buffer(false);
            if base > 0. && self.key_cap_buffer_still > base && self.still_frames > 0 {
                base + (self.key_cap_buffer_still - base) * fixed_camera(self.still_share)
            } else {
                base
            }
        }
    }

    /// Most bits a key may take (`rate.key_cap_buffer`: a share of the
    /// buffer; the first key's `rate.key_cap_buffer_first` and
    /// `rate.key_cap_frames_first`); unbounded when they are off; within loss-aware CBR's key cap
    /// (`rate.loss_aware`). Keys plan within it (`key_boost`), and
    /// the key-level floor may not push a key past it (`key_step_floor`).
    pub(super) fn key_bits_cap(&self) -> f64 {
        self.key_bits_cap_with(
            self.key_cap_buffer(),
            self.first_key_cap_buffer,
            self.first_frames_cap(),
        )
        .min(self.loss.budget_cap(true, self.uniform_budget()))
    }

    /// The first-key cap in mean frames (`rate.key_cap_frames_first`) of
    /// the key being planned: 0 (none) after the stream's first key.
    fn first_frames_cap(&self) -> f64 {
        if self.stats.frames == 0 {
            self.key_caps.first_frames
        } else {
            0.
        }
    }

    /// Most bits a key may take within `cap_buffer` (a buffer share), the
    /// lookahead's cap and `first_frames` mean frames (each 0: none).
    pub(super) fn key_bits_cap_with(
        &self,
        cap_buffer: f64,
        lookahead_cap: f64,
        first_frames: f64,
    ) -> f64 {
        // The stream's first key is planned within the decoder buffer's
        // initial fullness (`RateControlConfig::buffer_initial_ms`), all
        // that a receiver holds before it drains anything: the loan and its
        // repayment then follow the key it can send.
        let initial = self
            .settings
            .initial_fullness()
            .filter(|_| self.stats.frames == 0)
            .map_or((0., 0.), |full| (1., full));
        let first_frames = (first_frames, self.uniform_budget());
        [
            (cap_buffer, self.settings.capacity),
            (lookahead_cap, self.settings.capacity),
            first_frames,
            initial,
        ]
        .into_iter()
        .filter(|&(share, _)| share > 0.)
        .map(|(share, whole)| share * whole)
        .fold(self.share.room_bits, f64::min)
    }

    pub(super) fn key_boost(&self) -> f64 {
        self.key_boost_for_cap(self.key_bits_cap())
    }

    pub(super) fn key_boost_for_cap(&self, cap: f64) -> f64 {
        let phase_frames = f64::from(self.repay_frames());
        let phase = phase_frames * self.uniform_budget();
        let boost = self.key_interval.boost(
            if self.stats.frames == 0 {
                self.first_key_boost
            } else {
                self.settings.config.keyframe_boost
            },
            self.key_ln_interval(),
        );
        if cap >= phase {
            return boost;
        }
        boost.min(cap * (phase_frames - 1.) / (phase - cap)).max(1.)
    }

    /// The step of a key frame: the finer of what its budget affords (the
    /// configured key boost, repaid on schedule) and what the quality
    /// around it requires, coarsened only where its bits would not fit
    /// `key_allowance`. The quality requirement is the inter level's step
    /// (moved `rate.key_level_mean` of the way to its mini-GOP's mean,
    /// `level_mean_offset`, and with `rate.key_quality_match` toward the
    /// step that matches the inter frames' measured quality,
    /// `quality_matched_ratio`), the λ of the
    /// frames that will predict from the key, made finer
    /// where later frames reuse it by the reuse term (`reuse.rs`: per block
    /// where the codec codes block quantizers, else `reuse_offset` for the
    /// whole frame), so a key never re-codes persistent content coarser
    /// than the frames before it held it. The first key has no level, so
    /// its budget (the first-key boost) alone sizes it. Requested,
    /// periodic and resolution-change keys all take this one path.
    ///
    /// Ignoring the budget (the level alone) lost 0.14 dB AV1 / 0.03 dB
    /// H.264 whole-frame PSNR-Y on the looped waterfall (360p15, 300 kbps,
    /// key every 100 f) against this rule: a budget-sized key's finer
    /// moving content pays off in the frames that predict from it. This
    /// rule replaces the former `rate.key_level_offset` floor (inter level
    /// minus 6 QP times the static share) and per-codec periodic boosts.
    pub(super) fn key_step(&self, budget_step: f64, reuse_offset: f64, hint: f64) -> f64 {
        let finer = step_ratio(-self.key_still_offset());
        let Some(level_step) = self.key_quality_step(reuse_offset) else {
            let boosted = budget_step * finer;
            let allowance_step = self.first_key_allowance_step(boosted) / self.block_ratio;
            return boosted.max(allowance_step);
        };
        let allowance_step = self.key_allowance_step(hint) / self.block_ratio;
        if self.holds_still_key() {
            // The held quality, within the buffers alone: the frames after
            // the key repay what it borrows.
            return level_step.max(allowance_step);
        }
        (level_step.min(budget_step) * finer).max(allowance_step)
    }

    /// The finest step the first key may take under `rate.first_key_model`
    /// while staying within `first_key_room_aim * strict_room(true)` (0 when
    /// off, unconstrained, below `first_key_trigger * strict_room` in mode 2,
    /// or without frame-0 features).
    fn first_key_allowance_step(&self, boosted_step: f64) -> f64 {
        let (Some(cal), Some((features, fast_key))) = (
            self.calibration.first_key.as_ref(),
            self.first_key_model.features.as_ref(),
        ) else {
            return 0.;
        };
        let room = self.strict_room(true);
        if !room.is_finite() {
            return 0.;
        }
        if self.first_key_model.mode == 2 {
            let sample_step = boosted_step * self.block_ratio * self.calibration.sample_step_scale;
            if features.predict_bits(cal, sample_step, *fast_key)
                <= self.first_key_model.trigger * room
            {
                return 0.;
            }
        }
        let aim = (self.first_key_model.room_aim * room).max(1.);
        features.step_for_bits(
            cal,
            self.calibration.sample_step_scale,
            &self.steps,
            (self.settings.min, self.settings.max),
            aim,
            *fast_key,
        )
    }

    /// The step at which the key being planned codes as well as the inter
    /// frames before it: the last inter level's, moved by the quality match
    /// (`None` before any inter frame).
    fn key_quality_step(&self, reuse_offset: f64) -> Option<f64> {
        let level = self.last_inter_quantizer?;
        let level_step = self.steps[level as usize]
            * step_ratio(
                self.key_level_mean * self.last_level_mean_offset + reuse_offset
                    - self.key_interval.finer(self.key_ln_interval()),
            );
        Some(
            level_step
                * self
                    .quality_matched_ratio(level_step)
                    .powf(self.key_quality_match),
        )
    }

    /// The finest step a key of complexity `hint` may take within
    /// `key_allowance`, with no block offsets (0 without a key model).
    fn key_allowance_step(&self, hint: f64) -> f64 {
        self.model[KEY_MODEL].map_or(0., |m| {
            (m * hint / self.key_allowance()).powf(1. / self.settings.config.rate_exponent)
        })
    }

    /// Whether key `index` (complexity `hint`, buffer share `share`), coded
    /// at one quantizer, would be bounded by what the buffers allow
    /// (`key_allowance`) rather than planned at the quality its inter
    /// frames hold. Such a key's bits are fixed: block offsets only move
    /// them between blocks, and the frame quantizer rises to pay for finer
    /// ones (`ReuseFrame::key_offsets`).
    pub(crate) fn key_bound_by_allowance(
        &mut self,
        index: u64,
        hint: Complexity,
        share: &LayerShare,
    ) -> bool {
        self.begin_frame(index, share);
        self.begin_key(index);
        let Some(level_step) = self.key_quality_step(hint.key_reuse_offset) else {
            return false;
        };
        let quality_step = if self.holds_still_key() {
            level_step
        } else {
            level_step * step_ratio(-self.key_still_offset())
        };
        self.key_allowance_step(hint.value(true)) > quality_step
    }

    /// Start planning key `index`: the first key's buffer cap ends with the
    /// first frame, and the key's repayment phase starts. Called twice for
    /// one key (`key_bound_by_allowance`, then `select`), it sets the same
    /// state.
    pub(super) fn begin_key(&mut self, index: u64) {
        if self.stats.frames > 0 {
            self.first_key_cap_buffer = 0.;
        }
        self.last_key_index = index;
        self.phase_repay_seconds = self.repay_seconds_for_key();
        self.first_key_replan_at = (self.stats.frames == 0 && self.key_repay_still_seconds > 0.)
            .then(|| (STILL_AVERAGE_SECONDS * self.frame_fps).ceil() as u32);
    }

    /// Ratio (at most 1) from `level_step` to the step at which the key
    /// being planned would code as well as the inter frames before it: the
    /// last key's step moved by the dB they stand above (or below) it, at
    /// [`DB_PER_STEP_OCTAVE`] (the last key calibrates the content's intra
    /// quality per step). Never coarser than the level. The match is taken
    /// in the running unchanged-block share (`still_share`), log-linearly:
    /// - Unchanged blocks are not coded at the level: they hold the quality
    ///   of the frame that last refined them, and a key re-codes them. On a
    ///   still picture the level is only where the debt correction stands
    ///   after the last refinement burst, so a key planned from it moved
    ///   with every small upstream change: HEVC Fast,
    ///   `pool_otw_homes_00004` 150 kbps, keys every 2 s, frame 540: level
    ///   43 against 49 under `hevc.tu16_chroma_concentration` 0.5 / 0 (the
    ///   inter frames at 29.36 / 29.37 dB in both), key 94 / 33 kbit, 26.8
    ///   / 24.7 dB; HEVC Default `pool_chad_3_086` 1200k, keys every 300,
    ///   `rate.still_level_damping` 0 / 0.5: key q41 / q37, 24.7 / 27.5 dB
    ///   with the inter frames at 32.3 / 32.4 dB.
    /// - Changed blocks are coded at the level, where the match is bounded
    ///   to move by the gain itself and only finer: a last key coded far
    ///   from the level (the first key's start-up boost) calibrates badly,
    ///   since real PSNR falls well under 6 dB per octave at low rates
    ///   (H.264 Default, `external_uvg_volleyball_720p` 300k, keys every
    ///   2 s: the first key q38 33.65 dB, the second at q50 28.77 dB, 2.4 dB
    ///   per octave; unbounded, a key at q40 with its P frames at 27.9 dB).
    ///
    /// 1 before a key and its inter frames are measured (every frame with
    /// the quiet run-up, else the keys and the run-up to a scheduled key,
    /// `wants_distortion`). AV1 Faster base-only,
    /// `pool_static_london_bus_540p` 389k, 600 f: the first key q154 32.48
    /// dB, the inter frames 34.76 dB, so q139 against the inter level's
    /// q153 (Faster: 145 against 146, its key at 146 coded 33.71 against
    /// 33.88 aimed).
    pub(super) fn quality_matched_ratio(&self, level_step: f64) -> f64 {
        let (Some(key_step), Some(gain)) = (self.last_key_step, self.key_quality.inter_gain_db())
        else {
            return 1.;
        };
        let move_ratio = (-gain / DB_PER_STEP_OCTAVE).exp2();
        let matched = (key_step * move_ratio / level_step).min(1.);
        let coded = if gain > 0. {
            matched.max(move_ratio)
        } else {
            1.
        };
        let held = self.still_share.clamp(0., 1.);
        coded.powf(1. - held) * matched.powf(held)
    }

    /// QP units finer the key being planned is coded on a fixed camera
    /// (`rate.key_still_boost` times `period_ledger::fixed_camera` of the
    /// running unchanged-block share, or the start-up lookahead's before
    /// any inter frame). A still scene's later frames inherit the key: at
    /// 150 frames with one key, replaying CBR with fixed QP's key-to-level
    /// ratio (much finer) instead of CBR's own key gained AV1 static clips
    /// 65% BD-J and cost pan 4% (`docs/analysis/rc-cost-decomposition-2026-11-14.md`).
    pub(super) fn key_still_offset(&self) -> f64 {
        if self.key_still_boost <= 0. {
            return 0.;
        }
        let share = if self.still_frames == 0 {
            self.startup_still_share
        } else {
            self.still_share
        };
        self.key_still_boost * fixed_camera(share)
    }

    /// The repayment-phase boost whose phase repays a key of `bits`: a held
    /// still key (`rate.key_hold_still`) is sized by the quality it holds,
    /// not by its plan, so its whole size is scheduled as its loan and the
    /// inter frames of its phase (within the key period) repay it, rather
    /// than the excess falling to the proportional correction, which on
    /// still scenes left it partly unpaid at the next key (AV1 chirla
    /// 187 kbps, 600 f, N 1.5: 1.053 of target). With F phase frames at
    /// uniform budget U, the key at boost b and F - 1 frames at
    /// U·F/(F-1+b) spend F·U when b = bits·(F-1)/(F·U - bits); a key of a
    /// whole phase or more leaves the phase's frames almost nothing.
    pub(super) fn boost_repaying(&self, bits: f64) -> f64 {
        let frames = f64::from(self.repay_frames());
        let phase = frames * self.uniform_budget();
        let left = (phase - bits).max(self.uniform_budget() * HELD_KEY_MIN_PHASE_SHARE);
        bits * (frames - 1.) / left
    }

    /// The repayment-phase boost of a key just coded whose phase also
    /// repays `carried` bits of the previous key's loan: the key's planned
    /// bits and the carried loan are scheduled together, as if the key had
    /// taken both (`boost_repaying`; a phase too short to hold them leaves
    /// the rest to the debt correction).
    ///
    /// Why: a periodic key's phase ends before the next periodic key, so
    /// only keys that come early (requested, scene cuts) find a loan
    /// unpaid. Turning that remainder into ordinary debt made it due at
    /// once: in `static_recovery` the first key's still-scene loan had 0.79 s
    /// of channel left at the requested key, its excess went from -0.66 to
    /// +0.56 buffers after the refinement that followed, and AV1
    /// Veryfast's inter level climbed to qindex 126 and was still 43-66
    /// at frame 39, against 9-19 undisturbed (the static half 2.55 dB
    /// short at frame 28; carried, 0.51 dB, the level at 31-41 by frame
    /// 39 and the excess at -0.64 buffers, undisturbed -0.84).
    pub(super) fn carried_loan_boost(&self, carried: f64) -> f64 {
        let planned = self.loan_inter_budget() * self.loan_boost;
        self.boost_repaying(planned + carried)
    }

    /// Whether the key being planned is a periodic key of a still scene
    /// planned at the quality its inter frames hold (`rate.key_hold_still`).
    pub(super) fn holds_still_key(&self) -> bool {
        self.still.key_hold_buffers > 0.
            && self.stats.frames > 0
            && self.still_share >= self.key_repay_still_from
    }

    /// Most bits a key may take: what the peak channel and the physical
    /// buffer can hold, the re-code ceiling's room, `key_bits_cap`, and the
    /// largest loan its repayment phase can repay while leaving its inter
    /// frames the debt correction's floor ([`MIN_BUDGET_CORRECTION`] of the
    /// uniform budget): without the last, a static scene's key at the fine inter
    /// level took a whole 1 s GOP's bits (VP9 `static_chirla_s000c3_360p`
    /// 150 kbps, key every 30 frames: keys of 141-150 kbit against a budget
    /// of 32 kbit, every GOP 13-23% over).
    ///
    /// A still scene's key with `rate.key_hold_still` is bounded by the
    /// strict buffer's room alone (at least that many buffers): its loan is
    /// repaid by the frames after it.
    fn key_allowance(&self) -> f64 {
        if self.holds_still_key() {
            return self.strict_room(true).max(1.);
        }
        (self.settings.peak / self.frame_fps + (self.settings.capacity - self.occupancy))
            .min(self.strict_room(true))
            .min(self.key_bits_cap())
            .min(self.repayable_key_bits())
            .max(1.)
    }

    /// The largest loan a key's repayment phase can repay while leaving its
    /// inter frames the debt correction's floor (`key_allowance`).
    fn repayable_key_bits(&self) -> f64 {
        let frames = f64::from(self.repay_frames());
        self.uniform_budget() * (frames - (frames - 1.) * MIN_BUDGET_CORRECTION)
    }

    /// [`Self::key_allowance`] with both buckets empty: the room a key
    /// planned now would have if nothing before it were still in the
    /// buffers (`key_reserve_room` keeps a share of it free).
    pub(super) fn empty_key_allowance(&self) -> f64 {
        let s = self.settings;
        let ceiling = self.recode_ceiling(true);
        let strict = if ceiling <= 0. {
            f64::INFINITY
        } else if self.holds_still_key() {
            (ceiling * s.capacity).max(s.capacity * self.still.key_hold_buffers)
        } else {
            ceiling * s.capacity
        };
        if self.holds_still_key() {
            return strict;
        }
        (s.peak / self.frame_fps + s.capacity)
            .min(strict)
            .min(self.key_bits_cap())
            .min(self.repayable_key_bits())
    }

    /// Start without the initial keyframe loan: a layer whose first picture
    /// predicts from another layer (spatial SVC `S1` with
    /// `spatial.inter_layer = 1`) codes no intra key to repay.
    pub(crate) fn clear_key_loan(&mut self) {
        self.loan_boost = 1.0;
        self.scheduled_key_debt = 0.0;
    }

    /// Spread the key loan left (`scheduled_key_debt`) over the rest of the
    /// key's repayment phase, when its frames can still repay it.
    pub(super) fn reschedule_key_loan(&mut self, uniform: f64) {
        let frames = f64::from(self.repay_frames());
        let remaining = (frames - f64::from(self.frames_since_key)).max(1.);
        let repayment = self.scheduled_key_debt / remaining;
        if repayment < uniform {
            self.loan_boost = (uniform + repayment * (frames - 1.)) / (uniform - repayment);
        }
    }

    /// The key budget the loss cap took from the key being planned, or
    /// `None` when no loss cap applies: what loss-aware CBR reinvests.
    pub(super) fn uncapped_key_plan(&self) -> Option<f64> {
        self.loss.key_cap_bits(self.uniform_budget())?;
        let cap = self.key_bits_cap_with(
            self.key_cap_buffer(),
            self.first_key_cap_buffer,
            self.first_frames_cap(),
        );
        Some(self.key_plan_for_cap(cap))
    }

    /// The bits a key is planned at within `cap` bits.
    fn key_plan_for_cap(&self, cap: f64) -> f64 {
        let boost = self.key_boost_for_cap(cap);
        (self.phase_inter_budget(boost) * boost).min(self.settings.capacity)
    }

    /// QP units the first-key cap takes from the key being planned below
    /// a key capped at `rate.first_key_refine_cap_ref` mean frames: the
    /// octaves between the two plans' bits, one octave of bits taken as one
    /// octave of step. 0 when the reference is off or no larger, or when
    /// neither cap binds.
    pub(super) fn first_key_cut_qp(&self) -> f64 {
        let frames = self.first_frames_cap();
        if frames <= 0. || self.first_key_refine_cap_ref <= frames {
            return 0.;
        }
        let cap_of = |frames| {
            self.key_bits_cap_with(self.key_cap_buffer(), self.first_key_cap_buffer, frames)
        };
        let reference = self.key_plan_for_cap(cap_of(self.first_key_refine_cap_ref));
        let capped = self.key_plan_for_cap(cap_of(frames));
        QP_UNITS_PER_OCTAVE * (reference / capped).log2().max(0.)
    }
}

/// The caps on a key's bits (`key_bits_cap`).
#[derive(Debug, Clone, Copy)]
pub(super) struct KeyCaps {
    /// `rate.key_cap_buffer`: most buffers any key may take (0 = none).
    buffer: f64,
    /// `rate.key_cap_buffer_first`: the first key's (0 = `buffer`).
    first: f64,
    /// `rate.key_cap_frames_first`: first key cap in mean frames (0 = none).
    pub(super) first_frames: f64,
}

impl KeyCaps {
    pub(super) fn of(params: &RateParams) -> Self {
        Self {
            buffer: f64::from(params.key_cap_buffer),
            first: f64::from(params.key_cap_buffer_first),
            first_frames: f64::from(params.key_cap_frames_first),
        }
    }

    /// The buffer cap of the stream's first key (`first`) or a later one.
    pub(super) fn buffer(self, first: bool) -> f64 {
        if first && self.first > 0. {
            self.first
        } else {
            self.buffer
        }
    }
}

/// Where the frame being planned stands against the key schedule.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct KeySchedule {
    /// The encoder's frames to the next scheduled key for the next frame
    /// (`RateController::set_frames_to_key`).
    pub(super) told: ToldToKey,
    /// Frames from the frame being planned to the next scheduled periodic
    /// key (1: the next frame is the key); `None` without periodic keys.
    pub(super) frames_to_key: Option<u64>,
}

/// What the encoder told rate control of its key schedule.
#[derive(Debug, Clone, Copy, Default)]
pub(super) enum ToldToKey {
    /// Nothing (rate control on its own, as in its unit tests, and spatial
    /// layers): frames are counted from the last key.
    #[default]
    Nothing,
    /// Frames from the next frame to the next scheduled key (`None`: none
    /// scheduled).
    Frames(Option<u64>),
}

/// Rate control's key settings that follow the key interval
/// (`key_interval.rs`; every weight 0: the constant settings).
#[derive(Debug, Clone, Copy)]
pub(super) struct KeyIntervalTerms {
    /// `rate.key_level_finer`: QP units a key's quality requirement is
    /// finer than the inter level.
    finer: f64,
    /// `rate.key_level_finer_ln_interval`: its change per unit of the
    /// key interval feature.
    finer_per_ln: f64,
    /// `rate.key_boost_ln_interval`: the key budget's boost is multiplied
    /// by (key period / 300 frames) to this power.
    boost_per_ln: f64,
}

impl KeyIntervalTerms {
    pub(super) fn of(params: &RateParams) -> Self {
        Self {
            finer: f64::from(params.key_level_finer),
            finer_per_ln: f64::from(params.key_level_finer_ln_interval),
            boost_per_ln: f64::from(params.key_boost_ln_interval),
        }
    }

    /// QP units a key is planned finer than its inter level at key
    /// interval feature `ln`.
    fn finer(self, ln: f64) -> f64 {
        crate::key_interval::finer_qp(self.finer, self.finer_per_ln, ln)
    }

    /// Key budget boost `boost` at key interval feature `ln` (at least 1
    /// where the term moves it).
    fn boost(self, boost: f64, ln: f64) -> f64 {
        if self.boost_per_ln == 0.0 {
            boost
        } else {
            (boost * (self.boost_per_ln * ln).exp()).max(1.)
        }
    }
}
