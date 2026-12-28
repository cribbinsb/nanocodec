//! What the controller learns after coding: the rate model update from each
//! frame's bits, loss and acknowledgement feedback, the start-up and first-key
//! observations, and the first key's refinement overrides.

use super::size_model::{PictureFacts, PlannedInputs, RoleInputs};
use super::{KEY_MODEL, LevelEngine, RateControlStats};
use crate::config::Codec;
use crate::qp_cadence::CadenceRole;
use crate::qp_cadence::{QP_UNITS_PER_OCTAVE, nearest_quantizer, step_ratio};
use crate::rate_control::block_terms::first_key::FirstKeyRefine;
use crate::reference_refinement::RefineTools;
use crate::skip_budget;
use nc_common::detmath::DetMath;

/// The least weight of the stream's first key's forecast error in the keys'
/// correction (`rate.first_key_error_damp` 1 still carries this much): the
/// first key's error says something of the content's intra cost.
const MIN_FIRST_KEY_WEIGHT: f64 = 0.05;

impl LevelEngine {
    /// A coding of the picture took `bits` at `step`, the step the encoder
    /// signalled (`Attempt::step`, sample levels): the learned model's
    /// correction learns from the first, once per picture, as the model
    /// was fitted (export6: first codings at their signalled step). Called
    /// with the first trial, and with the kept coding when no trial came
    /// first, so a picture the encoder re-coded under a tighter hard room
    /// still teaches its first coding, and one planned past the codec's
    /// coarsest quantizer (lambda headroom: H.264 planned QP 57, step
    /// 452.5, signalled QP 51, 226.3) teaches the step it was coded at. A
    /// key teaches the keys' correction at `effective_step`, the step its
    /// blocks realised, as the key model plans it
    /// (`LearnedSizeModel::learn_key`). A first-key refinement (a deliberate
    /// investment far finer than its reference, where the network
    /// extrapolates: AV1 medium `meva_hospital_g301`, a refined picture
    /// forecast at 1.8M bits cost 1.7k once that forecast steered it)
    /// teaches nothing.
    pub(crate) fn observe_coding(&mut self, step: f64, effective_step: f64, bits: u64) {
        if std::mem::replace(&mut self.coding.first_coding_observed, true)
            || self.last_refine_applied
        {
            return;
        }
        let planned = self.sample_step(self.current);
        let first_key_weight = (1. - self.first_key_error_damp).max(MIN_FIRST_KEY_WEIGHT) as f32;
        if self.current_slot == KEY_MODEL {
            self.learned
                .learn_key(effective_step, bits, first_key_weight);
        } else {
            self.learned.learn(step, planned, bits);
        }
    }

    /// The picture was kept, taking `bits` with skip share `skip_share`:
    /// the learned model's drop floor and its second stage's last picture. Not a
    /// key's nor a first-key refinement's, which [`Self::observe_coding`]
    /// skips.
    pub(crate) fn observe_kept_coding(&mut self, bits: u64, skip_share: Option<f64>) {
        if self.current_slot == KEY_MODEL || self.last_refine_applied {
            return;
        }
        self.learned
            .kept(bits, skip_share.map(|share| share as f32));
    }

    /// The ln margin the current picture's learned plan was made with
    /// (`LearnedSizeModel::margin`), for the rate log.
    pub(crate) fn learned_margin(&self) -> f64 {
        self.learned_margin
    }

    /// Plan an inter picture with the learned size model: its pre-coding
    /// `facts`, each cadence role's structural inputs and
    /// the picture's own (`picture`).
    pub(crate) fn plan_learned(
        &mut self,
        facts: &PictureFacts,
        roles: &[RoleInputs; CadenceRole::COUNT],
        picture: RoleInputs,
    ) {
        self.learned.keep_kinds_apart(self.in_reordered_pattern());
        self.learned.plan(facts, roles, picture);
    }

    /// Plan a key with the learned size model: its mean 8x8 luma cell sd
    /// (`LearnedSizeModel::plan_key`).
    pub(crate) fn plan_learned_key(&mut self, cell_sd: f32) {
        self.learned.plan_key(cell_sd);
    }

    /// The learned size model's inputs of the inter picture last planned.
    pub(crate) fn learned_inputs(&self) -> PlannedInputs {
        self.learned.planned_inputs()
    }

    /// The coarsest step the encoder signals, sample levels: the learned
    /// size model forecasts a planned step past it as lambda headroom.
    pub(crate) fn set_max_signalled_step(&mut self, step: f64) {
        self.learned.set_max_signalled_step(step);
    }

    /// The coarsest step the learned size model treats as signalled.
    pub(crate) fn learned_signalled_step(&self) -> f64 {
        self.learned.max_signalled_step()
    }

    /// The stream's codec, an input of the learned size model.
    pub(crate) fn set_codec(&mut self, codec: Codec) {
        self.learned.set_codec(codec);
    }

    pub fn feedback(&mut self, bits: u64) {
        let refined = std::mem::take(&mut self.last_refine_applied);
        self.last_refine_mean_qp = 0.;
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
            self.key_schedule.last_key_elapsed = self.elapsed;
            if self.key_schedule.interval_changed {
                self.key_schedule.ledger_start = self.elapsed;
            }
            self.still.observe_key(bits as f64);
            if self.key_still_applied > 0. {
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
        self.charge_strict(bits as f64, drain);
        if bonus > 0.0 {
            self.target_occupancy = (self.target_occupancy - bonus).max(0.);
            self.strict_occupancy = (self.strict_occupancy - bonus).max(0.);
        }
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
        self.stats.plan.debit_bits = self.debit;
        self.record_loss_coded(bits, uniform, refined);
    }

    /// Add a kept packet of `bits` to the strict buffer, judged before the
    /// interval's `drain` (when the packet arrives, as a receiver and
    /// `nceval.cbr_stats.replay_buffer` see it), then drain. A packet past
    /// the buffer is a strict overrun: re-codes avoid it up to the maximum
    /// quantizer (`recodes_left`), so one that still overruns could not fit
    /// at all. With [`RateControlConfig::frame_drop`] an inter frame that
    /// cannot fit is skipped beforehand; a key (the first one is required)
    /// cannot be, and without frame drop no frame is: the encoder's contract
    /// is then to keep it and report it (`RateControlStats::strict_overruns`,
    /// the CLI's warning). Spatial units are not judged here. An interval
    /// that sends nothing (a dropped or held input) is never an overrun: after
    /// a rate cut the queue carried into the smaller buffer can exceed it, and
    /// such an interval only drains it.
    pub(super) fn charge_strict(&mut self, bits: f64, drain: f64) {
        let room = self.settings.capacity - self.strict_occupancy;
        let overrun = self.settings.config.strict_buffer && bits > 0. && bits > room;
        self.stats.strict_overruns += u64::from(overrun);
        self.stats.plan.strict_room_bits = room;
        self.strict_occupancy = (self.strict_occupancy + bits - drain).max(0.);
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

    /// The frame (counted from the stream's start) from which the first-key
    /// refinement is due (`rate.first_key_refine_frame`), or `None` once it
    /// was taken or expired.
    fn next_first_key_refine(&self) -> Option<u64> {
        (!self.first_key_refine_settled).then_some(self.first_key_refine_frame)
    }

    /// Whether the refinement is due on the frame just planned. The due
    /// frame counts frames shown: in pairs the default, frame 2,
    /// is the first anchor, coded before frame 1, so the refinement is shown
    /// when it is on a stream coded in order and every later picture still
    /// predicts from it.
    fn due_first_key_refine(&self) -> bool {
        self.next_first_key_refine()
            .is_some_and(|due| due <= self.stats.frames + self.reordered.owed())
    }

    /// Settle the refinement after the frame just coded: a frame that
    /// refreshes the base prediction chain takes it when it is due on it; a
    /// later key expires it if already due (the refinement belongs to the
    /// first key's picture chain, as before: a key at the due frame left
    /// nothing to refine), while one not yet due stays scheduled.
    fn settle_first_key_refine(&mut self) {
        if self.due_first_key_refine() && (self.last_key || self.current_inherited) {
            self.first_key_refine_settled = true;
        }
    }

    /// Whether the inter frame being planned refines the first key; false
    /// where it does not
    /// (`rate.first_key_refine_*`). The due refinement goes to the first frame that
    /// refreshes the base prediction chain
    /// ([`crate::layer::LayerPosition::refreshes_base_chain`]): a refinement on a frame
    /// only its own mini-GOP predicts from is lost after it. (Under L1T3 from the first key, the
    /// default frame 2 is a T1 frame only frame 3 references: H.264 Medium,
    /// 7 pool clips x 2 rates, 150 frames, -0.46 dB PSNR-YUV over the clip
    /// and -0.93 dB over frames 0-39 against the same stream with the key's
    /// mini-GOP flat, HEVC Faster -0.51 / -0.99 dB; with the pass on the T0
    /// frame 4 both are level.) A flat stream refines at the configured
    /// frames, as before.
    pub(crate) fn first_key_refine_offered(&self) -> bool {
        // The refinement spends a budget's surplus: a quality-led stream has none.
        self.settings.config.quality_quantizer.is_none()
            && self.first_key_refine_qp > 0.
            && self.current_inherited
            && self.due_first_key_refine()
    }

    /// Whether the first-key refinement is still to be offered: the
    /// start-up camera motion it reads is gathered until then.
    pub(super) fn first_key_refine_due(&self) -> bool {
        self.next_first_key_refine().is_some()
    }

    /// The first-key refinement of the inter frame being planned at
    /// `quantizer` (`rate.first_key_refine_*`), or `None` when this frame
    /// does not refine. Its target is `rate.first_key_refine_qp` finer than
    /// the key.
    pub(crate) fn first_key_mc_block_refine(&self, quantizer: u32) -> Option<FirstKeyRefine> {
        if self.last_key || !self.first_key_refine_offered() {
            return None;
        }
        if quantizer <= self.frame_min_quantizer {
            return None;
        }
        let key_step = self.last_key_step?;
        let frame_step = self.steps[quantizer as usize];
        let min_step = self.steps[self.frame_min_quantizer as usize];
        let depth = self.first_key_refine_qp;
        let target_step = (key_step * step_ratio(-depth)).max(min_step);
        let delta_qp = (QP_UNITS_PER_OCTAVE * (frame_step / target_step).det_log2()).max(0.);
        (delta_qp > 0.).then_some(FirstKeyRefine {
            refine_qp: delta_qp,
            from: self.first_key_refine_from,
            full: self.first_key_refine_full,
            mv_shoulder: self.first_key_refine_mv_shoulder,
            mv_scale: self.first_key_refine_mv_scale,
            cam_shoulder: self.first_key_refine_cam_shoulder,
            cam_scale: self.first_key_refine_cam_scale,
            camera_motion: self.startup_max_cam,
        })
    }

    /// Shift the refining picture's step finer by its map's mean
    /// `mean_refine_qp` (QP units) and return the quantizer it is coded at.
    ///
    /// With `rate.first_key_refine_priced`, the shifted step is fitted to the
    /// picture's room by the size model's forecast at that step
    /// ([`Self::fit_to_room`], never coarser than the unrefined step): the
    /// plan was fitted at the unrefined step, and the shift alone took AV1,
    /// AV2 and VVC medium refinements to a median 1.0-1.3x the key's bits
    /// where the room forecast 0.07x, re-coding 10 of 43 (rc-ceiling,
    /// 2026-12-20). The forecast handed on (`last_predicted`: in-frame
    /// steering's pace and the rate log) stays the plan's: paced against
    /// the refined step's forecast, which still misses by x0.55-x4.2, steering
    /// coarsened refinements that would have fitted (AV1 medium vcd2 300k,
    /// 198 -> 167 kbit; fast loop 2026-12-20, AV1 medium score -0.10 handing
    /// it on against -0.32 not, faster +0.03 against -0.12). The fit alone
    /// leaves steering the room bound it had (docs/handoff/rate-control.md
    /// "Pricing the first-key refinement").
    pub(crate) fn apply_first_key_mc_frame_shift(&mut self, mean_refine_qp: f64) -> u32 {
        self.last_refine_applied = true;
        self.last_refine_mean_qp = mean_refine_qp.max(0.);
        if mean_refine_qp <= 0. {
            return self.current;
        }
        let shifted = self.steps[self.current as usize] * step_ratio(-mean_refine_qp);
        let mut q = nearest_quantizer(&self.steps, (self.settings.min, self.settings.max), shifted)
            .max(self.frame_min_quantizer);
        if self.first_key_refine_priced {
            q = self.fit_to_room(q).min(self.current);
        }
        if q < self.current {
            self.current = q;
        }
        self.current
    }

    pub(crate) fn refine_tool_overrides(&self) -> Option<RefineTools> {
        self.first_key_refine_tools
            .filter(|_| self.last_refine_applied && self.last_refine_mean_qp >= 0.5)
    }
}
