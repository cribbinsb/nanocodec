//! Each frame's plan: the quantizer selection at frame start, forced and
//! traced plans, in-frame bounds and recodes, frame drops and holds, and the
//! bit predictions they rest on.

use super::{
    Complexity, ForcedQuantizer, FrameCoding, HELD_TIME_FRAMES, INTER_MODEL, InFrameBounds,
    KEY_MODEL, LayerShare, RECODE_EXPONENT_RANGE, RESIDUAL_SIGMA_SMOOTHING, RateController,
    RatePlanTrace,
};
use crate::layer::LayerPosition;
use crate::qp_cadence::{MotionHint, QP_UNITS_PER_OCTAVE, nearest_quantizer, step_ratio};

impl RateController {
    /// Sync `last_inter_quantizer` to `current` after an inter-frame recode so
    /// subsequent inter frames step from the post-recode quantizer rather than
    /// the discarded trial's.
    pub(crate) fn sync_inter_level_after_recode(&mut self) {
        if !self.last_key {
            self.last_inter_quantizer = Some(self.current);
        }
    }

    /// Record a recode triggered by the combined temporal-unit CBR buffer
    /// (`CombinedCbrBuffer`) so the layer controller learns from the discarded
    /// trial at `self.current` and updates its active quantizer to `new_q`.
    pub(crate) fn record_external_recode(&mut self, new_q: u32, discarded_bits: u64) {
        let current_step = self.steps[self.current as usize];
        let size = discarded_bits as f64;
        self.learn(discarded_bits);
        if self.coding.recodes == 0 {
            self.stats.recoded_frames += 1;
            self.coding.first_bits = Some(discarded_bits);
        }
        self.coding.recodes += 1;
        self.coding.trial = Some((current_step, size));
        self.current = new_q.clamp(self.settings.min, self.settings.max);
        if !self.last_key {
            self.last_inter_quantizer = Some(self.current);
        }
    }

    /// Start planning a frame with its `share` of a combined buffer: a
    /// share may drop the key loan, and the key-period ledger counts the
    /// frames left in its period.
    pub(super) fn begin_frame(&mut self, index: u64, share: &LayerShare) {
        if share.clear_key_loan {
            self.clear_key_loan();
        }
        let period = u64::from(self.period);
        let to_key = self.to_key(index);
        let periodic = period > 0 && self.period != u32::MAX;
        self.still
            .set_loan_spans_period(periodic && self.repay_frames() >= self.period);
        self.still
            .plan_period(self.elapsed, self.ledger_seconds(), self.frame_fps, to_key);
        self.key_schedule.frames_to_key = to_key;
        self.share = *share;
    }

    /// Choose the quantizer of the next frame, at temporal-layer position
    /// `layer` (layered structures apply the per-layer ladder offsets around
    /// the level quantizer, like the flat pseudo-layer cadence).
    /// `share` is the frame's share of a buffer it shares with other frames
    /// of the same instant ([`LayerShare::WHOLE`]: none).
    #[expect(
        clippy::too_many_lines,
        reason = "the quantizer decision follows coding order"
    )]
    pub(crate) fn select(
        &mut self,
        key: bool,
        index: u64,
        hint: Complexity,
        layer: LayerPosition,
        share: &LayerShare,
    ) -> u32 {
        self.begin_frame(index, share);
        if key {
            self.begin_key(index);
        } else {
            self.track_stillness(hint.static_fraction);
        }
        let h = hint.value(key);
        self.frame_still_share = hint.static_fraction;
        self.frame_compensable = hint.motion.map_or(0., |m| m.compensable);
        let held = std::mem::take(&mut self.held_pending);
        self.held_per_frame += (held - self.held_per_frame) / HELD_TIME_FRAMES;
        self.held_spent = if key { 0. } else { self.held_budget() };
        self.frame_skip_scale = self.skip_scale(key);
        let budget = self.budget(key);
        self.unscaled_budget = self.budget_at(key, 1.);
        let slot = self.model_slot(key, index, layer);
        let strength = self.cadence_strength(&hint);
        let exponent = self.settings.config.rate_exponent;
        let level_step = if key {
            self.model[KEY_MODEL].map(|m| (m * h / budget).powf(1. / exponent))
        } else {
            let distance = index - self.last_key_index;
            let planned = self.level_hint.plan(h);
            self.inter_level_step(planned, budget, strength, (layer, slot), distance)
        }
        .unwrap_or_else(|| self.bootstrap_step(key, hint, budget));
        // Block-level offsets change the frame's effective step: the frame
        // quantizer is chosen so that the effective step meets the budget,
        // and the bits of finer blocks are budgeted, not read as complexity.
        self.block_ratio = step_ratio(hint.block_qp_offset);
        let level_step = level_step / self.block_ratio;
        let goal = self.quantizer_for(if key {
            self.key_step(level_step, hint.key_reuse_offset, h)
        } else {
            level_step
        });
        // Smooth comparable frames, not the deliberately different I/P budget.
        // Cross-class limits otherwise force a low-QP key's following P frames
        // to overspend for several frames and then visibly over-correct.
        // `limited`: the step-limited level a lifted frame leaves for the next.
        let (level, limited) = if let Some(previous) = self.last_inter_quantizer.filter(|_| !key) {
            let step = self.level_step();
            let up = self.upward_level_step(previous, goal, step);
            let limited = (up > step).then(|| {
                goal.clamp(previous.saturating_sub(step), previous.saturating_add(step))
                    .clamp(self.settings.min, self.settings.max)
            });
            (
                goal.clamp(previous.saturating_sub(step), previous.saturating_add(up)),
                limited,
            )
        } else {
            (goal, None)
        };
        let level = level.clamp(self.settings.min, self.settings.max);
        if let Some(sigma) = hint.residual_sigma {
            self.stats.residual_sigma +=
                RESIDUAL_SIGMA_SMOOTHING * (sigma - self.stats.residual_sigma);
        }
        self.quality_floor.observe(key, hint.residual_sigma);
        let floor = self.quality_floor();
        let (level, share_capped) = self.share_bounded_level(key, level, floor, share);
        let (level, held) = self.hold_exhausted_refinement(key, level);
        let offset = self.frame_offset(key, layer, index, strength);
        let q = if offset == 0. {
            level
        } else {
            let step = self.steps[level as usize] * step_ratio(offset);
            nearest_quantizer(&self.steps, (self.settings.min, self.settings.max), step)
        };
        self.quality_capped = q < floor || goal < floor || held || share_capped;
        let mut frame_min_q = self.frame_floor(floor, offset);
        frame_min_q = frame_min_q.max(self.still_refine_floor(key, hint.static_fraction));
        if let Some(min_q) = share.min_inter_quantizer.filter(|_| !key) {
            frame_min_q = frame_min_q.max(min_q.clamp(self.settings.min, self.settings.max));
        }
        self.frame_min_quantizer = frame_min_q;
        let q = q.max(frame_min_q);
        self.last_refine_applied = false;
        self.last_refine_mean_qp = 0.;
        if self.loss.is_enabled() {
            let uncapped_key_bits = key.then(|| self.uncapped_key_plan()).flatten();
            self.loss.on_plan(key, uncapped_key_bits);
        }
        if key {
            self.startup_max_cam = 0.;
            if self.stats.frames == 0 {
                self.first_key_refine_cut_qp = self.first_key_cut_qp();
            }
            let base_boost = self.key_boost();
            self.loan_boost = if self.stats.frames == 0 && self.first_key_keep_loan > 0. {
                let uncapped_cap = self.key_bits_cap_with(self.key_caps.buffer(false), 0., 0.);
                let uncapped_boost = self.key_boost_for_cap(uncapped_cap).max(base_boost);
                base_boost + (uncapped_boost - base_boost) * self.first_key_keep_loan
            } else {
                base_boost
            };
            self.key_still_applied = self.key_still_offset();
            if let Some(seed_offset) = share.key_anchor.and_then(|a| a.seed_inter_offset)
                && self.last_inter_quantizer.is_none()
            {
                self.last_inter_quantizer =
                    Some(q.saturating_add(seed_offset).min(self.settings.max));
            }
        } else {
            if self.stats.frames <= self.first_key_refine_frame {
                self.startup_max_cam = self
                    .startup_max_cam
                    .max(hint.motion.map_or(0., |m| m.camera_motion));
            }
            // A lifted level (`upward_level_step`) codes this frame only: the
            // next frame steps from the limited level, so one overshooting
            // frame does not hold its successors coarse while the level
            // descends at the step limit.
            self.last_inter_quantizer = Some(limited.unwrap_or(level));
            self.last_level_mean_offset = self.level_mean_offset(layer);
            self.last_inter_hint = Some(h);
        }
        self.current = q;
        self.coding = FrameCoding::default();
        self.current_slot = slot;
        self.last_hint = h;
        self.last_index = index;
        self.last_key = key;
        self.last_peak =
            self.settings.peak / self.frame_fps + (self.settings.capacity - self.occupancy);
        self.last_predicted = self.predicted_bits(q, budget);
        self.last_budget = budget;
        let cadence_offset = if key || !layer.is_flat() {
            0.
        } else {
            self.cadence_offset(index, strength)
        };
        self.trace_plan(level, cadence_offset, &hint);
        q
    }

    /// Record the plan of the frame just selected in the rate-log trace.
    fn trace_plan(&mut self, level: u32, cadence_offset: f64, hint: &Complexity) {
        let motion = hint.motion.unwrap_or(MotionHint {
            camera_motion: 0.,
            compensable: 0.,
        });
        self.stats.plan = RatePlanTrace {
            budget_bits: self.last_budget,
            predicted_bits: self.last_predicted,
            room_bits: self.strict_room(self.last_key),
            level_quantizer: level,
            cadence_offset,
            static_fraction: hint.static_fraction,
            spatial_hint: hint.spatial,
            temporal_hint: hint.temporal,
            camera_motion: motion.camera_motion,
            compensable: motion.compensable,
            ..self.stats.plan
        };
    }

    /// Code the frame just selected at `forced` instead of its plan, and
    /// return the quantizer: the budget, buffers and models carry on as
    /// planned, so only the quantizer sequence differs from the
    /// controller's own.
    pub(crate) fn force(&mut self, forced: ForcedQuantizer) -> u32 {
        let (min, max) = (self.settings.min, self.settings.max);
        let q = forced.quantizer.clamp(min, max);
        if !self.last_key {
            self.last_inter_quantizer = Some(forced.level.unwrap_or(q).clamp(min, max));
        }
        self.current = q;
        self.coding.forced = true;
        self.last_predicted = self.predicted_bits(q, self.last_budget);
        self.stats.plan.predicted_bits = self.last_predicted;
        q
    }

    /// What in-frame rate control (`in_frame_rate.rs`) watches the current
    /// coding against: its predicted bits, the room before its re-code
    /// ceiling (infinite with no ceiling, and for a forced quantizer, which is
    /// coded as given), and whether a re-code of it would be granted
    /// ([`Self::recode_quantizer`] on a frame past its room).
    pub(crate) fn in_frame_bounds(&self) -> InFrameBounds {
        let room = if self.coding.forced {
            f64::INFINITY
        } else {
            self.strict_room(self.last_key)
        };
        InFrameBounds {
            predicted: self.last_predicted,
            room,
            recodable: room.is_finite()
                && self.current < self.settings.max
                && self.coding.recodes < self.recode.max,
        }
    }

    /// With `rate.recode_overflow`, the coarser quantizer to code the
    /// current frame again at when its `bits` would overflow the buffer
    /// drained at the target rate (what a strict-CBR receiver holds), or
    /// `None` to keep it. On static content a frame finer than its
    /// predecessors refines everything they left and can cost 30-100x its
    /// prediction (VP9 `static_chirla_s000c3_360p`: qindex 177 -> 92, 74 ->
    /// 12075 bytes); no model saw those bursts coming, and they caused most
    /// strict-CBR overruns, but they also buy real quality, so the frame is
    /// re-coded only when the buffer cannot absorb it, and only as much
    /// coarser as it needs: the first re-code assumes the steep slope of
    /// such bursts (`rate.recode_first_exponent`), a later one (rare) the slope
    /// measured between the last two codings. At most `rate.recode_max` per frame.
    pub fn recode_quantizer(&mut self, bits: u64) -> Option<u32> {
        self.overflow_recode(bits, true)
    }

    /// [`Self::recode_quantizer`] of a coding stopped part-way, as if it had
    /// taken the `bits` projected for it (`rate.recode_early`). A projection
    /// is not an observation, so the models do not learn from it. (With
    /// learning, AV1 fast `pool_fit_static_meva_bus506_536p` at 194 kbps: its
    /// first key, stopped on a projection from equal superblock shares, was
    /// re-coded at 94 kbit against 201, and the next periodic key was coded
    /// 25 qindex coarser than without early re-codes.)
    pub(crate) fn recode_quantizer_projected(&mut self, bits: u64) -> Option<u32> {
        self.overflow_recode(bits, false)
    }

    /// The re-code of a frame that would overflow the strict buffer
    /// ([`Self::recode_quantizer`]).
    fn overflow_recode(&mut self, bits: u64, observed: bool) -> Option<u32> {
        let room = self.strict_room(self.last_key);
        let size = bits as f64;
        if self.coding.forced
            || size <= room
            || self.current >= self.settings.max
            || self.coding.recodes >= self.recode.max
        {
            return None;
        }
        let current_step = self.steps[self.current as usize];
        // The slope measured between the last two codings, where they measure one: two codings
        // of equal size at equal steps (a step table with repeated entries) measure none, and
        // their 0/0 slope would send the frame to the largest quantizer.
        let exponent = self
            .coding
            .trial
            .map(|(step, trial_bits)| (trial_bits / size).ln() / (current_step / step).ln())
            .filter(|slope| !slope.is_nan())
            .map_or(self.recode.first_exponent, |slope| {
                slope.clamp(RECODE_EXPONENT_RANGE.0, RECODE_EXPONENT_RANGE.1)
            });
        let goal = self.recode.fill * room.max(1.);
        let step = current_step * (size / goal).powf(1. / exponent);
        let quantizer = self.quantizer_for(step).max(self.current + 1);
        // The discarded coding is a real observation at its quantizer:
        // without it the models saw only the cheap re-codes and kept
        // planning frames that overflow (static_london_bus H.264 150 kbps
        // re-coded every frame from 37 on).
        if observed {
            self.learn(bits);
        }
        if self.coding.recodes == 0 {
            self.stats.recoded_frames += 1;
            self.coding.first_bits = Some(bits);
        }
        self.coding.recodes += 1;
        self.coding.trial = Some((current_step, size));
        self.current = quantizer;
        self.last_predicted = goal;
        Some(quantizer)
    }

    /// Whether the next inter frame should be skipped: frame dropping is on
    /// and, even at the maximum quantizer, the frame plus the `protected`
    /// frames that must follow it before the next droppable one (lower
    /// temporal layers) would overflow the buffer after their drain, in
    /// either the peak-rate bucket or the target-rate one (the tighter
    /// bound: with the default peak of twice the target, a sustained
    /// overshoot would otherwise stall a strict-CBR receiver long before
    /// the peak bucket fills). Each
    /// is predicted with the costliest observed inter model and the last
    /// inter frame's complexity: underestimating would let a frame through
    /// that overflows, and an overflow forgets bits, so the stream would
    /// exceed the target. Below the maximum quantizer rate control itself
    /// can still shrink frames, so nothing is dropped there.
    pub fn should_drop(&self, protected: u32) -> bool {
        if !self.settings.config.frame_drop {
            return false;
        }
        let Some(smallest) = self.smallest_inter_bits() else {
            return false;
        };
        let s = self.settings;
        let frames = f64::from(protected + 1);
        let overflows = |occupancy: f64, drain_bps: f64| {
            occupancy + frames * (smallest - drain_bps / self.frame_fps) > s.capacity
        };
        overflows(self.occupancy, s.peak)
            || overflows(self.target_occupancy, s.config.target_bps as f64)
    }

    /// Whether [`RateControlConfig::frame_drop`] is on.
    pub(crate) fn frame_drop_enabled(&self) -> bool {
        self.settings.config.frame_drop
    }

    /// The bits of the next inter frame at the maximum quantizer, predicted
    /// with the costliest observed inter model and the last inter frame's
    /// complexity (the floor [`Self::should_drop`] tests); `None` before
    /// any inter frame has been observed.
    pub(crate) fn smallest_inter_bits(&self) -> Option<f64> {
        let costliest = self.model[INTER_MODEL..]
            .iter()
            .flatten()
            .copied()
            .reduce(f64::max);
        let (Some(model), Some(hint)) = (costliest, self.last_inter_hint) else {
            return None;
        };
        let s = self.settings;
        Some(model * hint / self.steps[s.max as usize].powf(s.config.rate_exponent))
    }

    /// The bits the current frame's model slot predicts at quantizer `q`
    /// for its complexity hint (`fallback` before the slot has a model).
    fn predicted_bits(&self, q: u32, fallback: f64) -> f64 {
        let exponent = self.settings.config.rate_exponent;
        let content = self.model[self.current_slot].map_or_else(
            || {
                if self.last_key
                    && let (Some(cal), Some((features, fast_key))) = (
                        self.calibration.first_key.as_ref(),
                        self.first_key_model.features.as_ref(),
                    )
                {
                    let sample_step = self.steps[q as usize]
                        * self.block_ratio
                        * self.calibration.sample_step_scale;
                    features.predict_bits(cal, sample_step, *fast_key)
                } else {
                    fallback
                }
            },
            |m| m * self.last_hint / (self.steps[q as usize] * self.block_ratio).powf(exponent),
        );
        content + self.refinement_price(q)
    }

    /// Predicted bits of the still picture's refinement at quantizer `q` on
    /// the frame being coded (`rate.refine_cost`; 0 for keys): the role
    /// models predict the rest.
    fn refinement_price(&self, q: u32) -> f64 {
        if self.last_key {
            return 0.;
        }
        self.refine.price(
            self.steps[q as usize],
            self.frame_still_share,
            self.settings.config.rate_exponent,
        )
    }

    /// The single offset, in QP units, whose step gives a frame the same
    /// bits as its blocks' `(weight, offset)` mix, `weight` being each
    /// block's expected share of the bits: bits scale as step^-exponent,
    /// so the weighted mean of `ratio^-exponent` is what matters.
    /// `total_weight` covers every block; `offsets` lists those with a
    /// non-zero offset (the others' ratio is exactly 1, so a frame with a
    /// few refined blocks costs a few terms).
    pub fn effective_block_offset(
        &self,
        total_weight: f64,
        offsets: impl Iterator<Item = (f64, f64)>,
    ) -> f64 {
        let exponent = self.settings.config.rate_exponent;
        let mut weighted = total_weight;
        // Neighbouring cells mostly share their quantizer square's offset,
        // so the last term is reused while the offset repeats: the same
        // value, without a `powf` per cell (it was 1.9 % of HEVC Faster's
        // instructions on bodycam, x86 callgrind).
        let mut last: Option<(f64, f64)> = None;
        for (weight, offset) in offsets.filter(|&(_, offset)| offset != 0.) {
            let term = match last {
                Some((previous, term)) if previous.to_bits() == offset.to_bits() => term,
                _ => {
                    let term = step_ratio(offset).powf(-exponent) - 1.;
                    last = Some((offset, term));
                    term
                }
            };
            weighted += weight * term;
        }
        if total_weight <= 0. || weighted <= 0. {
            return 0.;
        }
        -QP_UNITS_PER_OCTAVE / exponent * (weighted / total_weight).log2()
    }

    /// Replace the planned block offset with the one the frame realised
    /// (what the blocks were actually coded with), before `feedback`.
    pub fn set_realised_block_offset(&mut self, offset_qp: f64) {
        self.block_ratio = step_ratio(offset_qp);
    }

    /// Account for a dropped frame: its interval passes with no bits, so the
    /// buffer drains and the target debt falls by an under-spent inter
    /// budget. The models are untouched (nothing was coded).
    pub fn drop_frame(&mut self) {
        self.pass_interval();
        self.stats.dropped_frames += 1;
    }

    /// Account for a held frame (`hold.rs`): as for a dropped one, its
    /// interval passes with no bits, drains the buffers and repays its share
    /// of a key's loan. Its own inter budget is not credited to the debt at
    /// once (the correction would then spend it on top of everything): the
    /// inter frames that follow spend it over [`HELD_TIME_FRAMES`]
    /// (`held_budget`), each counting what it took against the debt
    /// (`held_spent`), instead of the next frame alone (whose interval
    /// covered the held frame's at first: on
    /// `bodycam_antare_0815`, an exact repeat after the first key coded the
    /// next frame at QP 27 instead of 30, `J_real` +2.5% H.264, +4.4% AV1).
    pub fn hold_frame(&mut self) {
        self.held_interval(0.);
    }

    /// Account for a repeat frame (`hold.rs` "Repeat frames"): a held
    /// frame's interval ([`Self::hold_frame`]) that also sends `bits`,
    /// charged to every buffer and to the debt as any coded frame's are.
    /// The models learn nothing from it: its bits measure the codec's skip
    /// syntax, not what the content costs.
    pub fn repeat_frame(&mut self, bits: u64) {
        self.held_interval(bits as f64);
        self.stats.total_bits = self.stats.total_bits.saturating_add(bits);
        self.stats.max_frame_bits = self.stats.max_frame_bits.max(bits);
        self.stats.actual_bps = self.stats.total_bits as f64 / self.elapsed;
    }
}
