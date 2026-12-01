//! Frame budgets and buffer room: the uniform and phased inter budgets, the
//! channel drain, debt and debit, the strict, window and ledger rooms, and the
//! recode ceiling.

use super::{DEBIT_MAX_BUFFERS, MAX_BUDGET_CORRECTION, MIN_BUDGET_CORRECTION, RateController};

impl RateController {
    /// The frame budget the stream aims at on average: the target's bits
    /// per frame, less `rate.debit_margin` with the debit term. Budgets,
    /// key loans and the debt all read it, so the stream converges to it.
    pub(super) fn uniform_budget(&self) -> f64 {
        self.channel_drain() * (1. - self.debit_margin)
    }

    /// The target's bits per frame interval: what a strict-CBR channel
    /// drains from a receiver's buffer.
    pub(super) fn channel_drain(&self) -> f64 {
        self.settings.config.target_bps as f64 / self.frame_fps
    }

    /// The skip-aware budget scale of the next frame: 1 for keys.
    pub(super) fn skip_scale(&self, key: bool) -> f64 {
        if key {
            1.
        } else {
            self.skip_budget.scale(self.bits_per_pixel())
        }
    }

    /// The target's bits per frame per luma sample (`bpp_curve.rs`).
    pub(super) fn bits_per_pixel(&self) -> f64 {
        self.channel_drain() / self.pixels.max(1.)
    }

    /// Inter-frame budget of the repayment phase of a key at `boost` times
    /// it: the key plus `repay_frames - 1` inter frames at it spend exactly
    /// the uniform budget over the phase.
    pub(super) fn phase_inter_budget(&self, boost: f64) -> f64 {
        let frames = f64::from(self.repay_frames());
        self.uniform_budget() * frames / (frames - 1. + boost)
    }

    /// Inter-frame budget of the current key's repayment phase.
    pub(super) fn loan_inter_budget(&self) -> f64 {
        self.phase_inter_budget(self.loan_boost)
    }

    /// The held frames' budget each coded inter frame spends.
    pub(super) fn held_budget(&self) -> f64 {
        self.held_per_frame
    }

    /// Budget of the next inter frame: the repayment-phase budget, then the
    /// uniform budget once the phase is over.
    pub(super) fn inter_budget(&self) -> f64 {
        if self.frames_since_key >= self.repay_frames() {
            self.uniform_budget()
        } else {
            self.loan_inter_budget()
        }
    }

    pub(super) fn budget(&self, key: bool) -> f64 {
        self.budget_at(key, self.frame_skip_scale)
    }

    /// [`Self::budget`] at skip-budget scale `skip_scale`.
    pub(super) fn budget_at(&self, key: bool, skip_scale: f64) -> f64 {
        let s = self.settings;
        let mut scheduled = if key {
            let boost = self.key_boost();
            self.phase_inter_budget(boost) * boost
        } else {
            self.inter_budget() * self.share.budget_scale * skip_scale + self.held_budget()
        };
        if !key && self.share.reallocated_bits > 0. {
            scheduled += self.share.reallocated_bits;
        }
        if !key {
            scheduled += self.loss.inter_refine_bonus();
        }
        let excess = self.excess() + self.debit.unwrap_or(0.);
        let correction =
            (1. - excess / s.capacity).clamp(MIN_BUDGET_CORRECTION, MAX_BUDGET_CORRECTION);
        let external_cap = if key {
            self.share.room_bits
        } else {
            self.share
                .room_bits
                .max(self.uniform_budget() + self.share.reallocated_bits)
        };
        (scheduled * correction)
            .min(s.peak / self.frame_fps + (s.capacity - self.occupancy))
            .min(self.strict_room(key))
            .min(external_cap)
            .min(self.loss.budget_cap(key, self.uniform_budget()))
            .max(1.)
    }

    /// Debt beyond the scheduled key loan: what the correction repays.
    pub(super) fn excess(&self) -> f64 {
        self.fullness - self.settings.capacity / 2. - self.scheduled_debt()
    }

    /// Debt repaid on schedule: the key's loan.
    fn scheduled_debt(&self) -> f64 {
        self.scheduled_key_debt
    }

    /// The debit term, after a frame interval: the debt correction alone
    /// is proportional, and on content whose bits come in one-sided bursts
    /// (static refinement: 0.5-1.1 buffers every 1-3 s, each repaid over
    /// about 1 s) its excess settles at a positive mean, so the stream runs
    /// above the target line (`long_static_chirla_s024c2` AV1 400 kbps:
    /// +0.4 buffer on average over 30 s). The term integrates the excess
    /// over the repay horizon and adds it to the correction (never below
    /// 0: undershoot is not credit; at most [`DEBIT_MAX_BUFFERS`]), so a
    /// lasting excess is repaid; and the debt keeps at most
    /// `rate.debit_credit` buffers of undershoot, so cheap stretches do not
    /// fund unbounded later bursts. With the 1% `rate.debit_margin` and a
    /// 5 s horizon, 600-frame long-clip runs (keys every 10 s) land at a
    /// median 0.99-1.00 of the target instead of 1.009-1.013, at AV1 J
    /// +0.12% (static -0.05%).
    pub(super) fn debit(&mut self) {
        let Some(integral) = self.debit else {
            return;
        };
        let floor = self.settings.capacity / 2. + self.scheduled_debt()
            - self.debit_credit * self.settings.capacity;
        self.fullness = self.fullness.max(floor);
        let horizon = (self.key_repay_seconds * self.frame_fps).max(1.);
        let most = DEBIT_MAX_BUFFERS * self.settings.capacity;
        self.debit = Some((integral + self.excess() / horizon).clamp(0., most));
    }

    /// Count `bits` of the frame interval just passed in the short window.
    /// A key outside the window bound counts as one uniform frame: its
    /// excess is the loan its repayment phase repays.
    pub(super) fn record_window(&mut self, bits: f64, key: bool) {
        let uniform = self.uniform_budget();
        let seconds = 1. / self.frame_fps;
        let exempt = key && !self.window_keys;
        if let Some(window) = &mut self.window {
            window.record(seconds, if exempt { uniform.min(bits) } else { bits });
        }
    }

    /// Bits the next frame may take, with `rate.recode_overflow`, before the
    /// buffer drained at the target rate (what a strict-CBR receiver holds)
    /// would pass the frame's ceiling (`recode_ceiling`) times its capacity,
    /// and with `rate.window_seconds` before the short window would pass the
    /// target plus its tolerance; unbounded otherwise. The frame budget
    /// stays within it too, so a planned frame never aims past the room that
    /// a re-code would enforce.
    ///
    /// An inter frame may always take the drain of its interval: one that
    /// small does not raise the bucket, so a buffer a planned key left above
    /// the inter ceiling drains at the key's repayment pace instead of
    /// starving the frames after it (AV2 `static_cam22` at 300 kbps, key at
    /// 1.18 buffers, inter ceiling 1.1: worst-1% PSNR-Y BD +22%).
    pub(super) fn strict_room(&self, key: bool) -> f64 {
        let ceiling = self.recode_ceiling(key);
        let buffer = if ceiling <= 0. {
            f64::INFINITY
        } else {
            let room = ceiling * self.settings.capacity - self.strict_occupancy;
            if key && self.holds_still_key() {
                // A still scene's key may take `rate.key_hold_still` buffers whatever the
                // debt: the frames after it repay it.
                room.max(self.settings.capacity * self.still.key_hold_buffers)
            } else if key {
                room
            } else {
                room.max(self.channel_drain())
            }
        };
        buffer
            .min(self.window_room(key))
            .min(self.ledger_room(key))
            .min(self.key_reserve_room(key))
            .min(self.loss.recode_room(key, self.uniform_budget()))
    }

    /// The room an inter frame leaves the next scheduled key
    /// (`rate.key_reserve`; unbounded for keys, without periodic keys and
    /// when off): the most it may take so that, after the frames up to the
    /// key drain at their channel rates (and take nothing), the key still
    /// has `rate.key_reserve` of the room it would have with empty buffers
    /// in both the peak bucket (`occupancy`) and the strict one
    /// (`strict_occupancy`). A frame `k` frames before the key leaves the
    /// key a bucket's room less what it adds beyond `k` drains, so its room
    /// is the bucket's room now plus `k` drains less the reserve.
    ///
    /// Why: a key's quantizer is capped by `key_allowance`, which reads the
    /// buckets' occupancy at the key; a burst in the second before it (a
    /// still scene refining, an event) cannot be drained in time, and the
    /// key the next period inherits is starved (AV1 Fast base-only,
    /// `pool_external_meva_admin_720p_536p` 194k: a 125 kbit inter frame
    /// four frames before the key left the peak bucket 131 kbit of the
    /// key's 207 kbit, key 93 kbit and 2.6 dB below Fast's). The key may
    /// not borrow past the physical buffer instead, so the frames before
    /// it keep its room. At least the interval's drain, like any inter
    /// frame: a frame that small does not raise the buckets.
    fn key_reserve_room(&self, key: bool) -> f64 {
        let Some(frames) = self
            .key_schedule
            .frames_to_key
            .filter(|_| !key && self.key_reserve > 0.)
        else {
            return f64::INFINITY;
        };
        let frames = frames as f64;
        let s = self.settings;
        let reserve = self.key_reserve * self.empty_key_allowance();
        if !reserve.is_finite() {
            return f64::INFINITY;
        }
        let peak_drain = s.peak / self.frame_fps;
        let peak = peak_drain + s.capacity - self.occupancy + peak_drain * frames;
        let ceiling = self.recode_ceiling(true);
        let strict = if ceiling > 0. {
            ceiling * s.capacity - self.strict_occupancy + self.channel_drain() * frames
        } else {
            f64::INFINITY
        };
        (peak.min(strict) - reserve).max(self.channel_drain())
    }

    /// Length of a key-period ledger period: the key period's duration, or
    /// the key repay horizon without periodic keys.
    pub(super) fn ledger_seconds(&self) -> f64 {
        if self.period == 0 || self.period == u32::MAX {
            self.key_repay_seconds
        } else {
            f64::from(self.period) / self.frame_fps
        }
    }

    /// The key-period ledger's room for an inter frame (`rate.period_ceiling`;
    /// unbounded for keys and when off): what the rest of the key period can
    /// repay of the spend above the target line.
    pub(super) fn ledger_room(&self, key: bool) -> f64 {
        if key {
            return f64::INFINITY;
        }
        let target = self.settings.config.target_bps as f64;
        let mut debt = self.stats.total_bits as f64 - target * self.elapsed;
        let bonus = self.share.reallocated_bits.max(0.);
        if self.ledger_transferred_bits != 0. || bonus > 0. {
            debt += self.ledger_transferred_bits - bonus;
        }
        let ceiling = self.recode_ceiling(true);
        let strict = if ceiling > 0. {
            let mut s = ceiling * self.settings.capacity - self.strict_occupancy;
            if bonus > 0. {
                s += bonus;
            }
            s
        } else {
            f64::INFINITY
        };
        let room = (strict, self.still_share);
        self.still.ledger_room(target / self.frame_fps, debt, room)
    }

    /// The short window's room for the next frame (unbounded when off, and
    /// for a key the window exempts).
    fn window_room(&self, key: bool) -> f64 {
        match &self.window {
            Some(window) if !key || self.window_keys => {
                let allowed = self.settings.config.target_bps as f64
                    * window.seconds()
                    * (1. + self.window_tolerance);
                window.room(allowed, 1. / self.frame_fps)
            }
            _ => f64::INFINITY,
        }
    }

    /// The re-code ceiling of a key or inter frame (0 = off). Keys are
    /// planned loans whose size the budget already bounds; inter frames
    /// overflow through unplanned static refinement bursts, which a backend
    /// may hold to a tighter ceiling (`rate.recode_overflow_inter`).
    pub(super) fn recode_ceiling(&self, key: bool) -> f64 {
        self.recode.ceiling(key, self.settings.config.strict_buffer)
    }

    /// Nominal scheduled inter-frame budget (before any layer share).
    pub(crate) fn inter_frame_budget(&self) -> f64 {
        self.inter_budget()
    }

    /// Forfeit `unspent_bits` that `S0` handed to `S1` on an inter temporal
    /// unit so `S0` does not bank them as negative debt credit to force a
    /// finer `S0` quantizer on subsequent frames.
    pub(crate) fn forfeit_unspent_inter_bits(&mut self, unspent_bits: f64) {
        if unspent_bits <= 0.0 {
            return;
        }
        self.fullness += unspent_bits;
        self.ledger_transferred_bits += unspent_bits;
        self.target_occupancy =
            (self.target_occupancy + unspent_bits).clamp(0.0, self.settings.capacity);
        self.strict_occupancy = (self.strict_occupancy + unspent_bits).max(0.0);
        if let Some(window) = &mut self.window {
            window.adjust_latest(unspent_bits);
        }
    }

    /// A held frame's interval that sends `bits` (0: nothing).
    pub(super) fn held_interval(&mut self, bits: f64) {
        let budget = self.inter_budget();
        self.held_pending += budget;
        self.fullness += bits - (self.uniform_budget() - budget);
        self.drain_interval(bits);
        self.debit();
    }

    /// The current frame's interval passes with no bits coded.
    pub(super) fn pass_interval(&mut self) {
        self.fullness -= self.uniform_budget();
        self.drain_interval(0.);
        self.debit();
    }

    /// The current frame's interval, carrying `bits`, drains the buffers
    /// and the key's loan schedule (`pass_interval` without the debt
    /// credit).
    fn drain_interval(&mut self, bits: f64) {
        let uniform = self.uniform_budget();
        let drain = self.channel_drain();
        let capacity = self.settings.capacity;
        self.scheduled_key_debt =
            (self.scheduled_key_debt - (uniform - self.inter_budget())).max(0.);
        self.frames_since_key = self.frames_since_key.saturating_add(1);
        self.occupancy =
            (self.occupancy + bits - self.settings.peak / self.frame_fps).clamp(0., capacity);
        self.target_occupancy = (self.target_occupancy + bits - drain).clamp(0., capacity);
        self.strict_occupancy = (self.strict_occupancy + bits - drain).max(0.);
        self.record_window(bits, false);
        self.elapsed += 1. / self.frame_fps;
        self.stats.key_loan_bits = self.scheduled_key_debt;
        self.stats.buffer_fullness = (self.occupancy / self.settings.capacity).clamp(0., 1.);
        self.stats.actual_bps = self.stats.total_bits as f64 / self.elapsed;
    }
}
