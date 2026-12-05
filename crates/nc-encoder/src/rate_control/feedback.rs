//! What the controller learns after coding: the rate model update from each
//! frame's bits, loss and acknowledgement feedback, the start-up and first-key
//! observations, and the first key's refinement overrides.

use super::{
    Complexity, KEY_MODEL, MispredictionSummary, RateControlStats, RateController,
    RateMisprediction,
};
use crate::aq::FirstKeyRefine;
use crate::qp_cadence::{QP_UNITS_PER_OCTAVE, nearest_quantizer, step_ratio};
use crate::skip_budget;

/// The `rate.first_key_refine_frame` value that splits the refinement over
/// the two frames after the key.
const SPLIT_REFINE: u64 = 3;
/// The split schedule: each pass ([`FirstKeyRefine::pass`]) and the frame
/// after the key it falls due on, in order.
const SPLIT_PASSES: [RefinePass; 2] = [
    RefinePass { due: 1, pass: 1 },
    RefinePass { due: 2, pass: 2 },
];

/// One pass of the first-key refinement schedule: due from frame `due` (frames
/// coded since the stream's start), as [`FirstKeyRefine::pass`] `pass`.
#[derive(Debug, Clone, Copy)]
pub(super) struct RefinePass {
    due: u64,
    pass: u8,
}

impl RateController {
    /// Whether the controller wants the frame-0 luma plane to predict the
    /// first key's size (`rate.first_key_model`).
    pub fn wants_first_key_picture(&self) -> bool {
        self.first_key_model.mode > 0
            && self.model[KEY_MODEL].is_none()
            && self.calibration.first_key.is_some()
    }

    /// Observe the frame-0 luma plane before planning the first key frame.
    pub fn observe_first_key_picture(&mut self, y: nc_common::PlaneView<'_, u8>, fast_key: bool) {
        if self.wants_first_key_picture() {
            self.first_key_model.features =
                crate::first_key_model::FirstKeyFeatures::extract(y).map(|f| (f, fast_key));
        }
    }

    /// Step for a frame with no observed model of its kind: a bits/pixel
    /// guess at the seed quantizer, scaled by spatial activity, or the
    /// calibrated deadzone survival model on the first key when enabled (`=1`).
    pub(super) fn bootstrap_step(&self, key: bool, hint: Complexity, budget: f64) -> f64 {
        if key
            && self.first_key_model.mode == 1
            && let (Some(cal), Some((features, fast_key))) = (
                self.calibration.first_key.as_ref(),
                self.first_key_model.features.as_ref(),
            )
        {
            return features.step_for_bits(
                cal,
                self.calibration.sample_step_scale,
                &self.steps,
                (self.settings.min, self.settings.max),
                budget,
                *fast_key,
            );
        }
        let exponent = self.settings.config.rate_exponent;
        let activity = (hint.spatial() / (self.pixels / 64.).max(1.) / 128.).clamp(0.25, 4.);
        let calibrated = if !key {
            self.calibration.bootstrap_bits_per_pixel
        } else if self.first_key_bits_per_pixel > 0. {
            self.first_key_bits_per_pixel
        } else if self.calibration.first_key_bits_per_pixel > 0. {
            self.calibration.first_key_bits_per_pixel
        } else {
            self.calibration.bootstrap_bits_per_pixel
        };
        let bpp = self
            .settings
            .config
            .initial_bits_per_pixel
            .unwrap_or(calibrated);
        let reference_bits = self.pixels
            * bpp
            * activity
            * if key {
                self.settings.config.initial_key_complexity
            } else {
                1.
            };
        self.steps[self.seed as usize] * (reference_bits / budget).powf(1. / exponent)
    }

    /// Whether the start-up lookahead is wanted (`rate.first_key_lookahead`).
    pub fn wants_startup_motion(&self) -> bool {
        self.first_key_lookahead.cap > 0.
    }

    /// Before the first frame: the peak camera displacement (luma samples)
    /// from the first to the second source frame, and their share of
    /// unchanged blocks (how still the scene is before any inter frame,
    /// `key_still_offset`). Camera motion caps the first GOP's key at
    /// `rate.first_key_lookahead` buffers, through `key_bits_cap`, so the
    /// loan and its repayment follow the capped key. The first key's 2.5x
    /// boost (`rate.first_key_boost_scale`) pays where the picture persists:
    /// static and crowd scenes (a still camera) keep it. Under camera motion
    /// the picture is replaced within seconds and a smaller key (cap
    /// 0.2-0.3) won pan by 12-15% in a blanket screen, which lost crowd by
    /// 2-11% (`rate.key_cap_buffer`).
    pub fn observe_startup_scene(&mut self, peak_displacement: f64, still_share: f64) {
        self.startup_still_share = still_share;
        if self.stats.frames == 0 {
            self.first_key_cap_buffer = self.first_key_lookahead.cap_buffers(peak_displacement);
        }
    }

    /// Update the current frame's model slot with `bits` coded at the
    /// current quantizer.
    pub(super) fn learn(&mut self, bits: u64) {
        // A frame planned from a borrowed hint has no complexity to divide
        // its bits by.
        if self.last_refine_applied || !self.last_hint_measured {
            return;
        }
        let class = self.current_slot;
        let content = (bits as f64).max(1.);
        let value = content
            * (self.steps[self.current as usize] * self.block_ratio)
                .powf(self.settings.config.rate_exponent)
            / self.last_hint;
        let ratio = (bits as f64 / self.last_predicted.max(1.))
            .max(self.last_predicted / bits.max(1) as f64);
        // A large miss restarts the model only when the content changed too.
        // On static content each frame's bits depend on how finely its
        // reference was coded, so misses of 5x and more alternate frame to
        // frame on unchanged content; restarting the model on each of them
        // made the quantizer bang between its step limits and overspend
        // (H.264 static_otw_homes390: +16..+19% over target, +2..+5% without).
        let hint_ratio =
            (self.last_hint / self.model_hint[class]).max(self.model_hint[class] / self.last_hint);
        let relearn = std::mem::take(&mut self.relearn[class]);
        let mut weight = if relearn
            || (ratio > self.settings.config.scene_change_ratio
                && hint_ratio >= self.scene_hint_ratio)
        {
            1.
        } else {
            self.settings.config.model_smoothing
        };
        if !self.last_key
            && self.key_caps.first_frames > 0.
            && self.first_key_cold_learn_damp > 0.
            && (2..=4).contains(&self.stats.frames)
            && (bits as f64) > self.last_predicted
            && self.model[class].is_some()
        {
            weight *= (1. - self.first_key_cold_learn_damp).max(0.05);
        }
        self.model[class] =
            Some(self.model[class].map_or(value, |old| old * (1. - weight) + value * weight));
        self.model_hint[class] = self.last_hint;
    }

    pub fn feedback(&mut self, bits: u64) {
        let refined = std::mem::take(&mut self.last_refine_applied);
        self.last_refine_mean_qp = 0.;
        self.watch_prediction(bits);
        if !refined {
            self.learn(bits);
        }
        let uniform = self.uniform_budget();
        let bonus = std::mem::take(&mut self.share.reallocated_bits);
        let p = self.inter_budget();
        self.fullness += bits as f64 - uniform - std::mem::take(&mut self.held_spent)
            + skip_budget::forgiven(bits as f64, self.unscaled_budget, self.frame_skip_scale);
        if bonus > 0.0 {
            self.fullness -= bonus;
            self.ledger_transferred_bits -= bonus;
        }
        // Every key, periodic or requested, borrows its planned budget and
        // the frames after it repay that on schedule; what it took beyond
        // (or short of) the plan, and what is left of an earlier key's loan,
        // the debt correction repays as ordinary debt. (Scheduling the
        // actual size instead cost J_real +0.8% AV1 / +0.3% H.264 on the
        // TRAIN proxy: an undershooting first key no longer handed its
        // unspent budget to the frames after it.)
        let mut reschedule = false;
        if self.last_key {
            let carried = self.scheduled_key_debt;
            self.last_key_step = Some(self.steps[self.current as usize]);
            self.frames_since_key = 0;
            self.still.observe_key(bits as f64);
            if self.holds_still_key() {
                self.loan_boost = self.boost_repaying(bits as f64);
            } else if self.key_still_applied > 0. {
                // A boosted key costs more than its plan: its whole size is
                // scheduled, so the frames of its phase repay it rather than
                // the proportional correction (an undershoot keeps the plan).
                self.loan_boost = self.loan_boost.max(self.boost_repaying(bits as f64));
            }
            self.key_still_applied = 0.;
            if carried > 0. {
                // The last key's loan not yet repaid stays a loan: this
                // key's phase repays it with its own (`carried_loan_boost`).
                self.loan_boost = self.carried_loan_boost(carried);
            }
            self.scheduled_key_debt =
                (self.loan_inter_budget() * self.loan_boost - uniform).max(0.);
            self.first_key_loan_credit = if self.stats.frames == 0 && self.first_key_keep_loan > 0.
            {
                (self.scheduled_key_debt - (bits as f64 - uniform).max(0.)).max(0.)
            } else {
                0.
            };
        } else if refined {
            let extra = (bits as f64 - uniform).max(0.);
            let net_extra = (extra - std::mem::take(&mut self.first_key_loan_credit)).max(0.);
            self.scheduled_key_debt = (self.scheduled_key_debt + net_extra - (uniform - p)).max(0.);
            reschedule = net_extra > 0.;
        } else {
            self.scheduled_key_debt = (self.scheduled_key_debt - (uniform - p)).max(0.);
        }
        self.frames_since_key = self.frames_since_key.saturating_add(1);
        if reschedule {
            // Over the frames after this one (counted, as `record_loss_coded` does): this
            // frame's own repayment is taken above.
            self.reschedule_key_loan(uniform);
        }
        if self.quality_capped {
            // The target is a ceiling: bits a capped frame left unspent are
            // banked only up to the correction's full response (one buffer
            // below the half-full level), never for a later burst.
            let credit_limit =
                self.settings.capacity / 2. + self.scheduled_key_debt - self.settings.capacity;
            self.fullness = self.fullness.max(credit_limit);
        }
        self.occupancy += bits as f64 - self.settings.peak / self.frame_fps;
        if self.occupancy > self.settings.capacity {
            self.stats.buffer_overflows += 1;
        }
        if bits as f64 > self.last_peak {
            self.stats.peak_overflows += 1;
        }
        if self.current == self.settings.max && bits as f64 > self.last_budget {
            self.stats.target_unreachable_frames += 1;
        }
        self.occupancy = self.occupancy.clamp(0., self.settings.capacity);
        let drain = self.channel_drain();
        self.target_occupancy =
            (self.target_occupancy + bits as f64 - drain).clamp(0., self.settings.capacity);
        self.strict_occupancy = (self.strict_occupancy + bits as f64 - drain).max(0.);
        if bonus > 0.0 {
            self.target_occupancy = (self.target_occupancy - bonus).max(0.);
            self.strict_occupancy = (self.strict_occupancy - bonus).max(0.);
        }
        self.record_window(bits as f64 - bonus.max(0.), self.last_key);
        self.debit();
        // Keep actual target debt even when it exceeds the physical buffer.
        // Clipping it independently of a large scheduled key loan invents
        // negative excess (and undeserved extra P budget). Response is already
        // bounded by budget()'s correction clamp; physical VBV is separate.
        self.settle_first_key_refine();
        self.stats.frames += 1;
        self.stats.total_bits = self.stats.total_bits.saturating_add(bits);
        self.stats.current_quantizer = self.current;
        self.stats.buffer_fullness = (self.occupancy / self.settings.capacity).clamp(0., 1.);
        self.elapsed += 1. / self.frame_fps;
        self.stats.actual_bps = self.stats.total_bits as f64 / self.elapsed;
        self.stats.max_frame_bits = self.stats.max_frame_bits.max(bits);
        self.stats.key_loan_bits = self.scheduled_key_debt;
        self.stats.plan.excess_bits = self.excess();
        self.stats.plan.debit_bits = self.debit.unwrap_or(0.);
        self.stats.plan.capacity_bits = self.settings.capacity;
        self.stats.plan.codings = 1 + self.coding.recodes;
        self.stats.plan.first_coding_bits = self.coding.first_bits.unwrap_or(bits);
        if self.last_key {
            self.first_key_model.features = None;
        }
        self.record_loss_coded(bits, uniform, refined);
    }

    /// Judge the frame's first coding against the forecast that priced it
    /// (a re-code corrects a miss, it does not undo it); `bits` is the kept
    /// coding's (diagnostic only).
    fn watch_prediction(&mut self, bits: u64) {
        let first = self.coding.first_bits.unwrap_or(bits);
        let (frame, predicted) = (self.stats.frames, self.first_forecast);
        let drain = self.channel_drain();
        self.misprediction
            .observe(frame, (predicted, first), bits, drain);
        let flagged = self.misprediction.latest().is_some();
        self.stats.mispredicted_frames += u64::from(flagged);
        self.stats.plan.mispredicted = flagged;
        self.stats.plan.misprediction_ratio = first as f64 / predicted.max(1.);
        self.stats.plan.forecast_first_bits = predicted;
    }

    /// Forget the latest frame's misprediction (flag and rate-log fields):
    /// the frame now passing (held, dropped or a coded repeat) had no
    /// forecast.
    pub(super) fn clear_misprediction(&mut self) {
        self.misprediction.clear_latest();
        self.stats.plan.mispredicted = false;
        self.stats.plan.misprediction_ratio = 0.;
        self.stats.plan.forecast_first_bits = 0.;
    }

    /// The latest frame's misprediction flag (`None` within the band).
    pub const fn last_misprediction(&self) -> Option<RateMisprediction> {
        self.misprediction.latest()
    }

    /// The misprediction watch's verdict over the stream so far.
    pub fn misprediction_summary(&self) -> &MispredictionSummary {
        self.misprediction.summary()
    }

    /// Loss-aware CBR's view of the coded frame: refinement bits it spent
    /// from a capped key's savings join that key's loan, repaid on schedule.
    /// A first-key refinement frame (`refined`) has already scheduled all
    /// its bits beyond uniform, so they are not counted twice.
    fn record_loss_coded(&mut self, bits: u64, uniform: f64, refined: bool) {
        let spent = self
            .loss
            .on_coded(self.last_index, self.last_key, bits, uniform);
        if spent > 0. && !refined {
            self.scheduled_key_debt += spent;
            self.reschedule_key_loan(uniform);
        }
    }

    /// Update the explicit transport packet-loss rate hint (`0.0..=0.5`) for
    /// loss-aware CBR (`rate.loss_aware`).
    pub(crate) fn set_packet_loss_rate(&mut self, loss_rate: f64) {
        self.loss.set_hinted_loss_rate(loss_rate);
    }

    /// Record that the receiver decoded frame `index`, for loss-aware CBR.
    pub(crate) fn acknowledge_frame(&mut self, index: u64) {
        self.loss.acknowledge(index);
    }

    /// Record that the receiver reported frame `index` lost, for loss-aware CBR.
    pub(crate) fn report_frame_loss(&mut self, index: u64) {
        self.loss.report_loss(index);
    }

    /// Record a bare key-frame request (PLI), for loss-aware CBR backoff.
    pub(crate) fn note_keyframe_requested(&mut self) {
        self.loss.note_keyframe_requested();
    }

    pub const fn stats(&self) -> RateControlStats {
        self.stats
    }

    /// The first-key refinement's next outstanding pass
    /// (`rate.first_key_refine_frame`), or `None` once every pass was taken
    /// or expired.
    fn next_first_key_refine(&self) -> Option<RefinePass> {
        let settled = self.first_key_refine_settled;
        if self.first_key_refine_frame == SPLIT_REFINE {
            SPLIT_PASSES.get(settled).copied()
        } else {
            (settled == 0).then_some(RefinePass {
                due: self.first_key_refine_frame,
                pass: 0,
            })
        }
    }

    /// The next pass if it is due on the frame just planned.
    fn due_first_key_refine(&self) -> Option<RefinePass> {
        self.next_first_key_refine()
            .filter(|next| next.due <= self.stats.frames)
    }

    /// Settle the schedule after the frame just coded: a frame that
    /// refreshes the base prediction chain takes the pass due on it; a
    /// later key expires every pass already due (the refinement belongs to
    /// the first key's picture chain, as before: a key at the due frame
    /// left nothing to refine), while passes not yet due stay scheduled.
    fn settle_first_key_refine(&mut self) {
        if self.last_key {
            while self.due_first_key_refine().is_some() {
                self.first_key_refine_settled += 1;
            }
        } else if self.current_inherited && self.due_first_key_refine().is_some() {
            self.first_key_refine_settled += 1;
        }
    }

    /// The first-key refinement pass ([`FirstKeyRefine::pass`]) of the
    /// inter frame being planned; `None` where it does not refine
    /// (`rate.first_key_refine_*`). A due pass goes to the first frame that
    /// refreshes the base prediction chain
    /// ([`crate::layer::LayerPosition::refreshes_base_chain`]): a refinement on a frame
    /// only its own mini-GOP predicts from is lost after it. (Under L1T3 from the first key, the
    /// default frame 2 is a T1 frame only frame 3 references: H.264 Medium,
    /// 7 pool clips x 2 rates, 150 frames, -0.46 dB PSNR-YUV over the clip
    /// and -0.93 dB over frames 0-39 against the same stream with the key's
    /// mini-GOP flat, HEVC Faster -0.51 / -0.99 dB; with the pass on the T0
    /// frame 4 both are level.) A flat stream refines at the configured
    /// frames, as before.
    pub(crate) fn first_key_refine_pass(&self) -> Option<u8> {
        if self.first_key_refine_qp <= 0. || !self.current_inherited {
            return None;
        }
        self.due_first_key_refine().map(|due| due.pass)
    }

    /// Whether the first-key refinement still has a pass to offer: the
    /// start-up camera motion it reads is gathered until then.
    pub(super) fn first_key_refine_due(&self) -> bool {
        self.next_first_key_refine().is_some()
    }

    /// The first-key refinement of the inter frame being planned at
    /// `quantizer` (`rate.first_key_refine_*`), or `None` when this frame
    /// does not refine. Its target is `rate.first_key_refine_qp` finer than
    /// the key.
    pub(crate) fn first_key_mc_block_refine(&self, quantizer: u32) -> Option<FirstKeyRefine> {
        let pass = self.first_key_refine_pass().filter(|_| !self.last_key)?;
        if quantizer <= self.frame_min_quantizer {
            return None;
        }
        let key_step = self.last_key_step?;
        let frame_step = self.steps[quantizer as usize];
        let min_step = self.steps[self.frame_min_quantizer as usize];
        let depth = self.first_key_refine_qp;
        let target_step = (key_step * step_ratio(-depth)).max(min_step);
        let delta_qp = (QP_UNITS_PER_OCTAVE * (frame_step / target_step).log2()).max(0.);
        (delta_qp > 0.).then_some(FirstKeyRefine {
            refine_qp: delta_qp,
            from: self.first_key_refine_from,
            full: self.first_key_refine_full,
            mv_shoulder: self.first_key_refine_mv_shoulder,
            mv_scale: self.first_key_refine_mv_scale,
            cam_shoulder: self.first_key_refine_cam_shoulder,
            cam_scale: self.first_key_refine_cam_scale,
            camera_motion: self.startup_max_cam,
            pass,
        })
    }

    pub(crate) fn apply_first_key_mc_frame_shift(&mut self, mean_refine_qp: f64) -> u32 {
        self.last_refine_applied = true;
        self.last_refine_mean_qp = mean_refine_qp.max(0.);
        if mean_refine_qp <= 0. {
            return self.current;
        }
        let shifted = self.steps[self.current as usize] * step_ratio(-mean_refine_qp);
        let q = nearest_quantizer(&self.steps, (self.settings.min, self.settings.max), shifted)
            .max(self.frame_min_quantizer);
        if q < self.current {
            self.current = q;
        }
        // The diagnostic forecast of the first coding is at the quantizer
        // the refinement shifted to; the plan's own (`last_predicted`) is
        // left as it was, so streams do not depend on the diagnostic.
        self.first_forecast = self.predicted_bits(self.current, self.last_budget);
        self.current
    }

    pub(crate) fn refine_tool_overrides(&self) -> Option<(bool, bool, f64)> {
        if self.last_refine_applied
            && self.last_refine_mean_qp >= 0.5
            && (self.first_key_refine_inter_8x8
                || self.first_key_refine_rd_split
                || self.first_key_refine_lambda_scale > 0.)
        {
            Some((
                self.first_key_refine_inter_8x8,
                self.first_key_refine_rd_split,
                self.first_key_refine_lambda_scale,
            ))
        } else {
            None
        }
    }
}
