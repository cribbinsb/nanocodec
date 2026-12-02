//! Low-delay frame-level rate control: actual packet feedback and a virtual VBV.
//!
//! The target is a long-term ceiling (`rate.debit`, the default): the debt
//! (bits spent over the target line) beyond a key's scheduled loan is repaid,
//! and keys' loans are repaid within `rate.key_repay_seconds`, so the
//! average over windows longer than that horizon lands at or under the
//! target. Single frames and seconds may exceed it (keys, static refinement
//! bursts) within the strict-CBR buffer's re-code ceiling
//! (`rate.recode_overflow`); `rate.window_seconds` bounds short windows too.
//! The guarantee and its measurements: `docs/handoff/rate-control.md`,
//! "Target as a long-term ceiling".
//!
//! No padding, lookahead or re-encoding is performed. Bounds and scene cuts can
//! make a requested rate unattainable; counters expose that fact. With
//! [`RateControlConfig::frame_drop`] the encoder skips inter frames that would
//! overflow the buffer even at the maximum quantizer ([`RateController::should_drop`]).
//! With `rate.loss_aware` (default off), loss-aware CBR (`loss_rate.rs`) caps
//! frame sizes for arrival over a lossy packet link.
use crate::loss_rate::LossRateControl;
use crate::moving_camera::camera_motion_share;
use crate::params::RateParams;
use crate::period_ledger::fixed_camera;
use crate::qp_cadence::{CadenceRole, LayerLadder, MotionHint, QpCadence};
use crate::quality_cap::QualityFloor;
use crate::rate_window::WindowLedger;
use crate::refinement_gain::RefinementGain;
use crate::skip_budget::SkipBudget;
use crate::still_rate::StillRate;
use crate::still_refine::{KeyQuality, RefineCost};
use crate::{FrameRate, StreamRate};
use key_budget::{KeyCaps, KeyIntervalTerms, KeySchedule, ToldToKey};
use std::fmt;
mod budget;
mod feedback;
mod frame_plan;
mod key_budget;
mod levels;

/// Runtime target and low-delay controller tuning; quantizer bounds are actual QP/qindex.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RateControlConfig {
    /// Long-term encoded packet bitrate, in bits/second.
    pub target_bps: u64,
    /// Peak drain rate; `None` allows twice the target, with VBV headroom for keys.
    pub peak_bps: Option<u64>,
    /// Virtual decoder buffer duration in milliseconds.
    pub buffer_ms: u32,
    /// The decoder buffer's fullness when the stream starts, in
    /// milliseconds at the target rate (`--buffer-initial-ms`): the receiver
    /// waits until this much has arrived before it decodes, so the first
    /// frames may send this much ahead of the drain (x264 `--vbv-init`, SVT,
    /// libvpx and libaom `--buf-initial-sz`). The encoder's buckets start
    /// with the rest of the buffer taken, `buffer_ms` less this, and every
    /// bound on them (the budgets, the re-code ceiling, the first key's cap)
    /// sees it. `None`: the buffer starts full (the buckets empty), as
    /// before this setting, which is `Some(buffer_ms)`.
    pub buffer_initial_ms: Option<u32>,
    /// Minimum actual QP/qindex; `None` uses the codec minimum.
    pub min_quantizer: Option<u32>,
    /// Maximum actual QP/qindex; `None` uses the codec maximum.
    pub max_quantizer: Option<u32>,
    /// Maximum native quantizer change between inter frames; defaults to4QP/20AV1indices.
    /// Keys use their own budget/model directly within the actual QP bounds.
    /// Live explicit bound changes take priority over this movement limit.
    pub max_step: Option<u32>,
    /// Keyframe budget relative to an inter frame, amortized over the GOP.
    pub keyframe_boost: f64,
    /// EWMA weight of normal packet-complexity feedback.
    pub model_smoothing: f64,
    /// Model error ratio that triggers immediate scene/spike adaptation.
    pub scene_change_ratio: f64,
    /// Bitrate model exponent: bits are approximately proportional to step^-exponent.
    pub rate_exponent: f64,
    /// Initial intra/inter complexity ratio, before both have been observed.
    pub initial_key_complexity: f64,
    /// Bootstrap inter-frame bits/pixel at the configured seed quantizer; codec default if None.
    pub initial_bits_per_pixel: Option<f64>,
    /// Skip (emit nothing for) an inter frame whose predicted size at the
    /// maximum quantizer would overflow the buffer: the only way to hold an
    /// unreachable target. Off by default.
    pub frame_drop: bool,
    /// Hold every frame inside one buffer drained at the target, the rule a
    /// hard VBV keeps: the re-code ceiling becomes [`STRICT_RECODE_CEILING`]
    /// for keys and inter frames whatever `rate.recode_overflow` says. Off by
    /// default, where the ceiling tolerates short overflows the way the
    /// reference encoders' worst points do (docs/handoff/rate-control.md,
    /// "Buffer as a hard bound (0.6.1)").
    pub strict_buffer: bool,
    /// Measure each frame's temporal noise (`RateControlStats::residual_sigma`, a
    /// rate-log diagnostic that no decision reads). Off by default: its
    /// median over the frame's 8x8 blocks cost about 1% of an H.264 speed
    /// preset's instructions (x86 callgrind, H.264 Faster 720p).
    pub temporal_noise_stat: bool,
}
/// Default [`RateControlConfig::buffer_ms`].
pub const DEFAULT_BUFFER_MS: u32 = 1000;
impl RateControlConfig {
    /// Construct a low-delay target with a 1 s buffer, the size the browser
    /// panels and every measurement use; all settings remain adjustable.
    /// The earlier 500 ms default had no recorded reason and made CLI and
    /// C API runs differ from measured ones: AV2's inter re-code ceiling
    /// (`rate.recode_overflow_inter` 1.1) re-coded 17-26 of 150 frames on
    /// `crowd_mot20_02` at 600 kbps with 500 ms, none with 1000 ms.
    #[must_use]
    pub const fn new(target_bps: u64) -> Self {
        Self {
            target_bps,
            peak_bps: None,
            buffer_ms: DEFAULT_BUFFER_MS,
            buffer_initial_ms: None,
            min_quantizer: None,
            max_quantizer: None,
            max_step: None,
            keyframe_boost: 8.,
            model_smoothing: 0.25,
            scene_change_ratio: 3.,
            rate_exponent: 1.1,
            initial_key_complexity: 8.,
            initial_bits_per_pixel: None,
            frame_drop: false,
            strict_buffer: false,
            temporal_noise_stat: false,
        }
    }

    /// The peak drain rate: `peak_bps`, else twice the target.
    #[must_use]
    pub const fn peak_rate_bps(&self) -> u64 {
        match self.peak_bps {
            Some(peak) => peak,
            None => self.target_bps.saturating_mul(2),
        }
    }

    /// The peak rate and buffer size the stream's level must allow (the
    /// buffer at the target rate, as rate control sizes it).
    #[must_use]
    pub const fn stream_rate(&self) -> StreamRate {
        StreamRate {
            peak_bps: self.peak_rate_bps(),
            buffer_bits: self.target_bps.saturating_mul(self.buffer_ms as u64) / 1000,
        }
    }
}
/// The re-code ceiling of [`RateControlConfig::strict_buffer`], in buffers.
pub const STRICT_RECODE_CEILING: f64 = 1.;
/// The re-code ceiling a frame is held to: `ceiling` (a `rate.recode_overflow*`
/// value, 0 = never re-code), and at most one buffer under `strict`. A
/// configured ceiling under one buffer stays in force under `strict`: it is
/// the headroom a stream that lands under its target needs to stay within
/// one buffer at the rate it achieves (docs/analysis/first-key-2026-11-25.md).
fn effective_recode_ceiling(ceiling: f64, strict: bool) -> f64 {
    if !strict {
        ceiling
    } else if ceiling > 0. {
        ceiling.min(STRICT_RECODE_CEILING)
    } else {
        STRICT_RECODE_CEILING
    }
}
/// A codec's rate-model calibration, from [`crate::CodecBackend::rate_model`]:
/// its lossy quantizer range, how far the inter quantizer may move per frame
/// and the first-frame bits guess. These depend on how the codec's quantizer
/// maps to a step, so they are the backend's, not the engine's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RateModel {
    /// Smallest lossy quantizer (QP 0; qindex 1, qindex 0 being lossless).
    pub min_quantizer: u32,
    /// Largest quantizer.
    pub max_quantizer: u32,
    /// Default [`RateControlConfig::max_step`], in native quantizer units:
    /// about two thirds of an octave of step (4 QP; 20 qindex of the
    /// AV1/VP9 AC table, 0.44-0.55 octave in its working range).
    pub max_step: u32,
    /// Default [`RateControlConfig::initial_bits_per_pixel`]: the bits per
    /// pixel at the default seed quantizer (`nanocodec --bitrate` without
    /// `--qp`: QP 32, qindex 180) that the bootstrap of a frame without a
    /// model assumes. Codecs whose step at the seed differs need their own
    /// (AV2: `nc-av2` `RATE_MODEL`).
    pub bootstrap_bits_per_pixel: f64,
    /// The first key's own prior, in the same units (0 = `bootstrap_bits_per_pixel`): the
    /// bits per pixel at the seed quantizer that makes the codec's first key spend its
    /// planned budget, measured per codec (`rate.first_key_bits_per_pixel` overrides it).
    pub first_key_bits_per_pixel: f64,
    /// Scale of the QP cadence's offsets for this backend
    /// (`QpCadence::scaled`): codecs whose bits and quality react more
    /// strongly to a step change between consecutive frames need a gentler
    /// cadence for the same frame-to-frame stability.
    pub cadence_scale: f64,
    /// Default `rate.first_key_lookahead`: the buffers of bits the first key
    /// may take when the start-up lookahead sees camera motion (0 = off).
    pub first_key_lookahead: f64,
    /// Quantiser step in sample units (the step of an orthonormal transform
    /// coefficient) per unit of `CodecBackend::rate_control_quantizer_step`:
    /// what the reuse term's distortion model (`reuse.rs`) and the quality
    /// ceiling (`quality_cap.rs`) need.
    pub sample_step_scale: f64,
    /// Per-codec deadzone survival-curve calibration for the first key frame
    /// (`rate.first_key_model`; `None` falls back to `bootstrap_step`).
    pub first_key: Option<crate::first_key_model::FirstKeyCalibration>,
}
impl RateModel {
    /// H.264/HEVC QP scale (step doubles every 6 QP).
    pub const QP: Self = Self {
        min_quantizer: 0,
        max_quantizer: 51,
        max_step: 4,
        bootstrap_bits_per_pixel: 0.08,
        first_key_bits_per_pixel: 0.,
        cadence_scale: 1.,
        first_key_lookahead: 0.,
        sample_step_scale: H26X_SAMPLE_STEP_AT_QP0,
        first_key: None,
    };
    /// AV1 and VP9 qindex: both use the same 8-bit AC step table.
    pub const AC_LOOKUP_QINDEX: Self = Self {
        min_quantizer: 1,
        max_quantizer: 255,
        max_step: 20,
        bootstrap_bits_per_pixel: 0.03,
        first_key_bits_per_pixel: 0.,
        cadence_scale: 1.,
        first_key_lookahead: 0.,
        sample_step_scale: 1. / AC_LOOKUP_PER_SAMPLE_STEP,
        first_key: None,
    };
}
/// H.264/HEVC/VVC quantiser step at QP 0 in sample units (`Qstep(QP) =
/// 0.625 · 2^(QP/6)`, H.264 §8.5.12 scaling: `Qstep(4) = 1`), against the
/// unit-step `2^(QP/6)` of the default rate-control step.
const H26X_SAMPLE_STEP_AT_QP0: f64 = 0.625;
/// AV1 and VP9 AC quantiser values are in eighths of a sample step (their
/// transforms scale coefficients by 8 relative to orthonormal).
const AC_LOOKUP_PER_SAMPLE_STEP: f64 = 8.;
/// The start-up lookahead's first-key cap: `rate.first_key_lookahead` when
/// set, else the backend's (`RateModel::first_key_lookahead`; 0 = off,
/// `rate.first_key_lookahead_off` turns it off), and how it eases in with
/// the camera motion (`rate.first_key_full_motion`,
/// `rate.first_key_fixed_camera`).
#[derive(Debug, Clone, Copy)]
struct FirstKeyLookahead {
    cap: f64,
    full_motion: f64,
    fixed_camera: f64,
}
impl FirstKeyLookahead {
    fn of(params: &RateParams, model: &RateModel) -> Self {
        let explicit = f64::from(params.first_key_lookahead);
        let cap = if params.first_key_lookahead_off >= 0.5 {
            0.
        } else if explicit > 0. {
            explicit
        } else {
            model.first_key_lookahead
        };
        Self {
            cap,
            full_motion: f64::from(params.first_key_full_motion),
            fixed_camera: f64::from(params.first_key_fixed_camera),
        }
    }

    /// The first key's buffer share under start-up motion `peak_displacement`
    /// with `still_share` unchanged blocks (0 = no cap): the cap at full
    /// motion, easing linearly up to `key_cap_buffer` (the key cap in force
    /// without it; one buffer when that is off) as the motion falls to one
    /// sample per frame, and lifted towards it on a fixed camera. The
    /// defaults are the step: the whole cap from one sample per frame.
    fn cap_buffers(&self, peak_displacement: f64, still_share: f64, key_cap_buffer: f64) -> f64 {
        let moving = camera_motion_share(peak_displacement, self.full_motion)
            * (1. - self.fixed_camera * fixed_camera(still_share));
        if moving <= 0. {
            return 0.;
        }
        let uncapped = if key_cap_buffer > 0. {
            key_cap_buffer
        } else {
            ONE_BUFFER
        };
        // Weighted so full motion gives the cap exactly.
        moving * self.cap + (1. - moving) * uncapped
    }
}
/// The QP cadence rate control plans with: the configured one, scaled for
/// the backend's `calibration`.
fn rate_cadence(params: &RateParams, calibration: &RateModel) -> QpCadence {
    QpCadence::from_params(params).scaled(cadence_scale(params, calibration))
}

/// The cadence scale in force: `rate.cadence_scale` when set, else the
/// backend's (`RateModel::cadence_scale`).
pub(crate) fn cadence_scale(params: &RateParams, model: &RateModel) -> f64 {
    let explicit = f64::from(params.cadence_scale);
    if explicit > 0. {
        explicit
    } else {
        model.cadence_scale
    }
}
/// Invalid rate-control settings; rejected without changing the active controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateControlError(pub &'static str);
impl fmt::Display for RateControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for RateControlError {}
/// Actual measured packet totals and best-effort VBV state since RC was enabled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RateControlStats {
    /// Actual frame quantizer, including keys; live bound changes clamp this choice
    /// immediately before the next frame is encoded.
    pub current_quantizer: u32,
    /// Clamped virtual buffer occupancy,0..1; see overflow counter for excursions.
    pub buffer_fullness: f64,
    /// Average packet bitrate since RC was enabled, not a rolling-window estimate.
    pub actual_bps: f64,
    /// Actual packet bits, without synthetic padding.
    pub total_bits: u64,
    /// Frames encoded with this controller.
    pub frames: u64,
    /// Current configured target bitrate.
    pub target_bps: u64,
    /// Physical VBV overflow events (including buffer shrink on reconfiguration).
    pub buffer_overflows: u64,
    /// Largest actual packet observed, in bits.
    pub max_frame_bits: u64,
    /// Frames exceeding their peak-rate-plus-buffer-headroom allowance.
    pub peak_overflows: u64,
    /// Frames at maximum QP that still exceeded their assigned frame budget.
    pub target_unreachable_frames: u64,
    /// Input frames skipped by [`RateControlConfig::frame_drop`] (not in `frames`).
    pub dropped_frames: u64,
    /// Frames coded a second time, coarser, because the first coding would
    /// have overflowed the buffer (`rate.recode_overflow`).
    pub recoded_frames: u64,
    /// Bits of the last periodic key's planned loan not yet repaid by the
    /// following inter frames: `actual_bps` minus this over the elapsed
    /// time is the rate the controller is converging to, so a rate check
    /// on a stream shorter than the repayment horizon can tell the planned
    /// key burst from a real overshoot.
    pub key_loan_bits: f64,
    /// Smoothed temporal residual noise (luma samples), a diagnostic
    /// (`quality_cap::residual_sigma`); 0 unless
    /// [`RateControlConfig::temporal_noise_stat`] is on.
    pub residual_sigma: f64,
    /// How the latest frame was planned, a rate-log diagnostic.
    pub plan: RatePlanTrace,
}
impl RateControlStats {
    /// The statistics of a controller that has coded nothing, at quantizer
    /// `quantizer` and target `target_bps`.
    fn start(quantizer: u32, target_bps: u64) -> Self {
        Self {
            current_quantizer: quantizer,
            buffer_fullness: 0.,
            actual_bps: 0.,
            total_bits: 0,
            frames: 0,
            target_bps,
            buffer_overflows: 0,
            max_frame_bits: 0,
            peak_overflows: 0,
            target_unreachable_frames: 0,
            dropped_frames: 0,
            recoded_frames: 0,
            key_loan_bits: 0.,
            residual_sigma: 0.,
            plan: RatePlanTrace::default(),
        }
    }
}
/// The controller's plan of the latest frame and its state after it: a
/// diagnostic for the rate log (`nanocodec --rate-log`), read by no decision.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RatePlanTrace {
    /// Bits the frame was budgeted, after the debt correction.
    pub budget_bits: f64,
    /// Bits the frame's model predicted at its quantizer.
    pub predicted_bits: f64,
    /// The room before the frame's re-code ceiling at its plan
    /// (`RateController::recode_quantizer`), in bits.
    pub room_bits: f64,
    /// Inter level quantizer (before cadence offsets; the key's own on a key).
    pub level_quantizer: u32,
    /// Cadence offset applied, in QP units (negative is finer).
    pub cadence_offset: f64,
    /// Share of unchanged blocks the frame's analysis saw.
    pub static_fraction: f64,
    /// The frame's spatial complexity hint (`Complexity::spatial`: what a
    /// key is planned from).
    pub spatial_hint: f64,
    /// The frame's temporal complexity hint (`Complexity::temporal`: what
    /// an inter frame is planned from).
    pub temporal_hint: f64,
    /// Camera motion in luma samples per frame (`MotionHint`; 0 without
    /// motion analysis).
    pub camera_motion: f64,
    /// Compensable share of the frame difference (`MotionHint`; 0 without
    /// motion analysis).
    pub compensable: f64,
    /// Debt beyond the scheduled key loan after the frame, in bits.
    pub excess_bits: f64,
    /// The debit term after the frame, in bits.
    pub debit_bits: f64,
    /// The buffer capacity in bits (what the correction divides by).
    pub capacity_bits: f64,
    /// Times the frame was coded: 1, plus its re-codes
    /// (`rate.recode_overflow`, at most `rate.recode_max`).
    pub codings: u32,
    /// Coded bits of the first coding attempt (before any re-code; equals the
    /// committed frame's bits when `codings == 1`).
    pub first_coding_bits: u64,
}
/// A quantizer imposed on the next frame in place of the one rate control
/// planned ([`crate::Encoder::force_next_quantizer`]): an oracle for
/// measuring what a quantizer sequence costs with every other part of the
/// controller (its tools, budgets and buffers) unchanged, e.g. a stream's
/// own logged sequence smoothed (`eval/nceval/rc_oracle.py`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForcedQuantizer {
    /// The frame's quantizer, as `RateControlStats::current_quantizer`
    /// reports it (past the codec's largest within the λ headroom).
    pub quantizer: u32,
    /// The inter level the frame stands for (the level later frames are
    /// smoothed against, and the reuse term's step); the quantizer itself
    /// when `None`. Ignored on keys.
    pub level: Option<u32>,
}
/// How a frame has been coded so far: its re-codes, the (step, bits) of its
/// previous coding (`recode_quantizer`), and whether its quantizer was
/// imposed ([`RateController::force`]: never re-coded, so the oracle's
/// sequence is coded as given).
#[derive(Debug, Clone, Copy, Default)]
struct FrameCoding {
    recodes: u32,
    trial: Option<(f64, f64)>,
    first_bits: Option<u64>,
    forced: bool,
}
/// The complexity hint inter levels are planned from: the
/// running geometric mean of the inter hints with `rate.level_hint_weight`
/// (the frame's own `hint` at weight 1). A frame's hint is its own
/// temporal activity, so planning the level from it alone makes the
/// level follow every frame's noise: AV1 Default on `handheld_mot17_10`
/// (300 kbps) moved its level 5-10 qindex per frame at a steady budget.
/// With the mean the level moves with sustained changes, and a busier
/// single frame costs more bits at the same quantizer, as at fixed QP.
/// (Replaying the logged quantizers with a centred one-second mean of
/// the level instead: AV1 BD-J -1.7% on the natural VAL clips, bodycam
/// -3.4%, pan -3.7%; `docs/analysis/rc-cost-decomposition-2026-11-14.md`.)
#[derive(Debug, Clone, Copy)]
struct LevelHint {
    /// `rate.level_hint_weight`: 1 plans from each frame's own hint.
    weight: f64,
    /// The running geometric mean (`None` before the first inter frame and
    /// after a resolution change).
    mean: Option<f64>,
}
impl LevelHint {
    fn new(weight: f64) -> Self {
        Self { weight, mean: None }
    }
    /// The hint an inter frame of complexity `hint` is planned from.
    fn plan(&mut self, hint: f64) -> f64 {
        if self.weight >= 1. {
            return hint;
        }
        let mean = self.mean.map_or(hint, |mean| {
            (mean.ln() + self.weight * (hint.ln() - mean.ln())).exp()
        });
        self.mean = Some(mean);
        mean
    }
}
#[derive(Debug, Clone, Copy)]
struct Settings {
    config: RateControlConfig,
    min: u32,
    max: u32,
    step: u32,
    peak: f64,
    capacity: f64,
}
impl Settings {
    fn new(config: RateControlConfig, model: &RateModel) -> Result<Self, RateControlError> {
        let (lo, hi, step) = (model.min_quantizer, model.max_quantizer, model.max_step);
        let min = config.min_quantizer.unwrap_or(lo);
        let max = config.max_quantizer.unwrap_or(hi);
        let step = config.max_step.unwrap_or(step);
        if config.target_bps == 0 || config.target_bps > 100_000_000_000 {
            return Err(RateControlError("target bitrate outside1..100Gbps"));
        }
        if config.buffer_ms == 0 || config.buffer_ms > 60_000 {
            return Err(RateControlError("buffer duration outside1..60000ms"));
        }
        if config
            .buffer_initial_ms
            .is_some_and(|ms| ms == 0 || ms > config.buffer_ms)
        {
            return Err(RateControlError(
                "initial buffer fullness outside 1..buffer ms",
            ));
        }
        if min < lo || max > hi || min > max || step == 0 || step > hi {
            return Err(RateControlError("invalid codec quantizer bounds or step"));
        }
        if config
            .initial_bits_per_pixel
            .is_some_and(|b| !b.is_finite() || b <= 0. || b > 32.)
        {
            return Err(RateControlError("invalid bootstrap bits/pixel"));
        }
        let peak = config.peak_rate_bps();
        if peak < config.target_bps || peak > 100_000_000_000 {
            return Err(RateControlError("peak bitrate must cover target"));
        }
        for (v, low, high) in [
            (config.keyframe_boost, 1., 64.),
            (config.model_smoothing, 0.01, 1.),
            (config.scene_change_ratio, 1.1, 100.),
            (config.rate_exponent, 0.25, 3.),
            (config.initial_key_complexity, 1., 64.),
        ] {
            if !v.is_finite() || v < low || v > high {
                return Err(RateControlError("invalid rate-model tuning"));
            }
        }
        Ok(Self {
            config,
            min,
            max,
            step,
            peak: peak as f64,
            capacity: config.target_bps as f64 * f64::from(config.buffer_ms) / 1000.,
        })
    }

    /// Bits the decoder buffer holds when the stream starts
    /// ([`RateControlConfig::buffer_initial_ms`]), if set: what the first
    /// frames may send ahead of the drain.
    fn initial_fullness(&self) -> Option<f64> {
        self.config
            .buffer_initial_ms
            .map(|ms| self.config.target_bps as f64 * f64::from(ms) / 1000.)
    }

    /// The share of the encoder's buckets taken when the stream starts: the
    /// buffer less its initial fullness (0 when that is unset, a full start).
    fn initial_occupancy(&self) -> f64 {
        self.initial_fullness()
            .map_or(0., |full| (self.capacity - full).max(0.))
    }
}
/// Same-frame preanalysis hints. No additional pixel pass is needed.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Complexity {
    pub spatial: f64,
    pub temporal: f64,
    /// Share of 8x8 blocks unchanged since the previous source frame.
    pub static_fraction: f64,
    /// Planned block-level quantizer offsets of the frame, as one effective
    /// offset in QP units (`RateController::effective_block_offset`); 0 when
    /// every block is coded at the frame quantizer.
    pub block_qp_offset: f64,
    /// A key frame's whole-frame reuse offset in QP units (`reuse.rs`), for
    /// codecs that cannot give each block its own; 0 otherwise.
    pub key_reuse_offset: f64,
    /// The frame's temporal residual noise (`quality_cap::residual_sigma`),
    /// or `None` without motion analysis (first frame).
    pub residual_sigma: Option<f64>,
    /// The frame's motion against its predecessor, for the cadence's motion
    /// gate (`None` without it).
    pub motion: Option<MotionHint>,
}
impl Complexity {
    pub fn from_preanalysis(pre: Option<&nc_analysis::preanalysis::PreAnalysis>) -> Self {
        pre.map_or(
            Self {
                spatial: 1.,
                temporal: 1.,
                static_fraction: 0.,
                block_qp_offset: 0.,
                key_reuse_offset: 0.,
                residual_sigma: None,
                motion: None,
            },
            |pre| Self {
                spatial: pre.frame_sum(|b| 1. + f64::from(b.sum_sq_dev).sqrt()),
                temporal: pre.frame_sum(|b| 1. + f64::from(b.sad_prev().unwrap_or(0)).sqrt()),
                static_fraction: f64::from(pre.static_fraction),
                block_qp_offset: 0.,
                key_reuse_offset: 0.,
                residual_sigma: None,
                motion: None,
            },
        )
    }

    fn value(self, key: bool) -> f64 {
        let n = if key { self.spatial } else { self.temporal };
        if n.is_finite() { n.max(1.) } else { 1. }
    }
}
/// Inter frames between one-quantizer climbs while refinement is
/// exhausted: a quarter of the gain window, so the slope can respond to
/// each climb before the next.
const CAP_STEP_FRAMES: u32 = 8;
/// Weight of a frame's residual noise in its running estimate (as the
/// analyzer smooths its sensor-noise estimate): keys, which have no motion
/// analysis of their own, keep the estimate of the frames before them.
const RESIDUAL_SIGMA_SMOOTHING: f64 = 0.25;
/// Peak camera displacement per frame, in luma samples, from which the
/// start-up lookahead treats the scene as moving
/// ([`RateController::observe_startup_scene`]). At frame 1 of the TRAIN and
/// VAL clips, still cameras (static, crowd) read at most 0.5 samples and
/// panning, driving or handheld cameras 1.3-12; a stopped car reads 0.
pub(crate) const STARTUP_CAMERA_MOTION: f64 = 1.0;
/// The first-key cap a near-still start eases up to when
/// `rate.key_cap_buffer` is off: the whole buffer (`FirstKeyLookahead::cap_buffers`).
const ONE_BUFFER: f64 = 1.0;
/// Range of the debt correction of a frame budget (`budget`): a buffer of
/// debt quarters it, a buffer of credit doubles it at most.
const MIN_BUDGET_CORRECTION: f64 = 0.25;
/// Least of a held key's repayment phase, in uniform budgets, left to its
/// inter frames when the key alone takes the whole phase (`boost_repaying`).
const HELD_KEY_MIN_PHASE_SHARE: f64 = 1.;
const MAX_BUDGET_CORRECTION: f64 = 2.;
/// Coded frames over which the time of held frames (`hold.rs`) is spread
/// ([`RateController::hold_frame`]): the smoothing horizon of the held
/// time per coded frame. A single held frame's interval is spent over about
/// this many frames; a steady repeat (every other frame) reaches its two
/// intervals per coded frame within about as many.
const HELD_TIME_FRAMES: f64 = 8.;
/// The current coding's size bounds ([`RateController::in_frame_bounds`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct InFrameBounds {
    pub predicted: f64,
    pub room: f64,
    pub recodable: bool,
}
/// Range of the slope a second re-code measures between two codings.
const RECODE_EXPONENT_RANGE: (f64, f64) = (1., 4.);
/// When a frame is coded again into the buffer, and how: the ceiling
/// (`rate.recode_overflow`, as a multiple of the capacity, 0 = off; inter
/// frames `rate.recode_overflow_inter` when set), the share of the room the
/// re-code aims at (`rate.recode_fill`), the bits-versus-step slope the
/// first re-code assumes (`rate.recode_first_exponent`) and the re-codes
/// one frame may spend (`rate.recode_max`). Under the buffer bound a static
/// refinement burst is re-coded into its room, and every bit it lands short
/// of the room is refinement lost (HEVC fast `fit_static_otw283` 600 kbps
/// frame 8: room about 220 kbit, kept 114 kbit).
#[derive(Debug, Clone, Copy)]
pub(crate) struct RecodeRule {
    ceiling: f64,
    ceiling_inter: f64,
    pub(crate) fill: f64,
    pub(crate) first_exponent: f64,
    pub(crate) max: u32,
}
impl RecodeRule {
    pub(crate) fn of(params: &RateParams) -> Self {
        Self {
            ceiling: f64::from(params.recode_overflow),
            ceiling_inter: f64::from(params.recode_overflow_inter),
            fill: f64::from(params.recode_fill),
            first_exponent: f64::from(params.recode_first_exponent),
            // A count, rounded: the tuner searches it as a real.
            max: params.recode_max.round() as u32,
        }
    }

    /// The re-code ceiling of a key or inter frame (0 = off), one buffer
    /// under `strict` (`effective_recode_ceiling`). Keys are planned loans
    /// whose size the budget already bounds; inter frames overflow through
    /// unplanned static refinement bursts, which a backend may hold to a
    /// tighter ceiling.
    pub(crate) fn ceiling(&self, key: bool, strict: bool) -> f64 {
        let ceiling = if key || self.ceiling_inter <= 0. {
            self.ceiling
        } else {
            self.ceiling_inter
        };
        effective_recode_ceiling(ceiling, strict)
    }
}
/// Largest debit term, in buffers: the bias it can cancel (frames coming in
/// a third over their budgets leave the proportional correction a quarter
/// buffer of excess). Unbounded, the excess of a key's start-up seconds
/// wound it up and static scenes then ran 6% under the target for the next
/// 15 s (`long_static_chirla_s024c2` AV1 400 kbps, 5 s horizon).
const DEBIT_MAX_BUFFERS: f64 = 0.25;
/// Time constant of the running share of unchanged blocks that sets each
/// key's repay horizon (`repay_seconds_for_key`): about a second of history,
/// so one frame's flash or pan does not decide a 10 s phase.
const STILL_AVERAGE_SECONDS: f64 = 1.0;
/// Smallest change of the first key's horizon worth re-planning for.
const REPLAN_MIN_SECONDS: f64 = 1e-6;
/// PSNR change per octave of quantizer step where distortion goes with the
/// step squared (20 log10 2): how far a key's step must move to gain the dB
/// its inter frames stand above the last key (`quality_matched_ratio`).
const DB_PER_STEP_OCTAVE: f64 = 6.02;
/// Model slot of key frames; inter roles follow at `INTER_MODEL + role`.
const KEY_MODEL: usize = 0;
const INTER_MODEL: usize = 1;
const MODEL_CLASSES: usize = INTER_MODEL + CadenceRole::COUNT;

/// One frame's share of a buffer it shares with other frames of the same
/// instant (a spatial layer of a temporal unit), planned by the combined
/// buffer model (`spatial.rs`, [`crate::spatial::CombinedCbrBuffer`]) and
/// applied by [`RateController::select`]. [`LayerShare::WHOLE`] is a
/// stream's whole budget: no change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LayerShare {
    /// Multiplier of the inter budget, `(0, 1]`.
    pub budget_scale: f64,
    /// Bits another layer left unspent this unit: added to this inter
    /// frame's budget and to its drain, so the combined drain is unchanged.
    pub reallocated_bits: f64,
    /// Room left in the combined buffer this unit (`INFINITY`: no limit).
    pub room_bits: f64,
    /// Finest quantizer an inter frame may take.
    pub min_inter_quantizer: Option<u32>,
    /// Quantizer range of a key picture anchored to another layer's.
    pub key_anchor: Option<KeyAnchor>,
    /// Drop the key loan before planning (a key picture predicted from
    /// another layer).
    pub clear_key_loan: bool,
}

impl LayerShare {
    /// The whole budget: nothing shared.
    pub const WHOLE: Self = Self {
        budget_scale: 1.0,
        reallocated_bits: 0.0,
        room_bits: f64::INFINITY,
        min_inter_quantizer: None,
        key_anchor: None,
        clear_key_loan: false,
    };
}

/// Quantizer range of a key picture anchored to another layer's quantizer
/// (spatial SVC `S1` key or repair pictures predicted from `S0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct KeyAnchor {
    /// Finest quantizer.
    pub min: u32,
    /// Coarsest quantizer (at least `min`).
    pub max: u32,
    /// When the layer has no inter quantizer yet, start its inter level this
    /// far above the key's.
    pub seed_inter_offset: Option<u32>,
}

#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the rate controller tracks independent coding decisions"
)]
pub(crate) struct RateController {
    settings: Settings,
    /// The codec's calibration (quantizer range, step limit, bootstrap).
    calibration: RateModel,
    /// Nominal frame rate.
    fps: f64,
    /// Rate of the frame being coded: `fps`, or the inverse of its real
    /// capture interval ([`RateController::set_frame_interval`]). Budgets
    /// and buffer drain follow it, so variable-rate input and dropped
    /// camera frames are budgeted by time, not by frame count.
    frame_fps: f64,
    /// Seconds of input coded so far (for the measured bitrate).
    elapsed: f64,
    period: u32,
    steps: Vec<f64>,
    pixels: f64,
    current: u32,
    /// Inter-frame *level* quantizer (before cadence offsets): what smoothing limits.
    last_inter_quantizer: Option<u32>,
    /// QP offset from that level to the mean step of the mini-GOP it was
    /// planned for (`level_mean_offset`): 0 for flat streams.
    last_level_mean_offset: f64,
    /// The quality ceiling: the finest step any frame may use.
    quality_floor: QualityFloor,
    /// Whether the quality cap raised the current frame's quantizer.
    quality_capped: bool,
    /// The least cadence strength the structure set for the next frame
    /// (`set_cadence_depth`).
    cadence_depth: Option<f64>,
    /// Whether finer inter frames still buy quality (`rate.min_refinement_gain`).
    refinement: RefinementGain,
    /// Consecutive inter frames held by `hold_exhausted_refinement`.
    cap_frames: u32,
    seed: u32,
    /// Complexity hint of each model slot's last update (scene detection).
    model_hint: [f64; MODEL_CLASSES],
    /// Each model slot's hint, smoothed as its model is (`None` before its
    /// first update): a role's frames may read a different hint than the
    /// frame being planned, and its model predicts from its own
    /// ([`RateController::role_hint_ratio`]).
    role_hint: [Option<f64>; MODEL_CLASSES],
    /// `rate.scene_hint_ratio`.
    scene_hint_ratio: f64,
    /// Key-frame bits model, then one inter model per cadence role (or per
    /// temporal layer role in a layered structure).
    model: [Option<f64>; MODEL_CLASSES],
    /// Model slots whose next observation replaces them outright: after a
    /// resolution change bits per unit of the complexity hint differ (a
    /// larger picture is smoother per cell), and smoothing the old value in
    /// kept the first 10 P frames after a 360p -> 720p up-switch 3-5 QP
    /// above their settled level.
    relearn: [bool; MODEL_CLASSES],
    cadence: QpCadence,
    /// Per-layer quantizer offsets of a layered structure.
    ladder: LayerLadder,
    /// Budget of the first key relative to an inter frame
    /// (`rate.first_key_boost_scale` times the configured boost), before any
    /// inter level exists to size it by quality ([`RateController::key_step`]).
    first_key_boost: f64,
    /// Planned boost of the key whose loan is being repaid.
    loan_boost: f64,
    /// Frames coded since the last key (the loan repayment phase).
    frames_since_key: u32,
    /// Inter budget of the frames held since the last coded frame
    /// (`hold_frame`).
    held_pending: f64,
    /// Running mean of the held frames' inter budget per coded frame, over
    /// [`HELD_TIME_FRAMES`]: what inter budgets add (`held_budget`).
    held_per_frame: f64,
    /// The held time's bits in the current frame's budget (`held_budget`).
    held_spent: f64,
    /// Effective step ratio of the frame's block-level offsets (planned at
    /// `select`, replaced by the realised one before `feedback`); 1 without.
    block_ratio: f64,
    /// `rate.key_repay_seconds`: the moving-scene repay horizon and the
    /// debit term's horizon.
    key_repay_seconds: f64,
    /// `rate.key_repay_still_seconds` (0: the same as `key_repay_seconds`),
    /// `rate.key_repay_still_from` and `rate.key_repay_still_full`.
    key_repay_still_seconds: f64,
    key_repay_still_from: f64,
    key_repay_still_full: f64,
    /// Running share of unchanged 8x8 blocks over the inter frames: their
    /// mean until [`STILL_AVERAGE_SECONDS`] of them are in, then an average
    /// with that time constant; 0 before the first one.
    still_share: f64,
    /// Inter frames counted into `still_share` (saturating).
    still_frames: u32,
    /// The current key's repay horizon, chosen when the key is planned
    /// (`repay_seconds_for_key`).
    phase_repay_seconds: f64,
    /// The first key's re-plan, while pending: the inter frame after the
    /// first key at which a second of stillness history exists
    /// (`replan_first_key`).
    first_key_replan_at: Option<u32>,
    /// `rate.key_cap_buffer`, `rate.key_cap_buffer_first` and
    /// `rate.key_cap_frames_first` (`key_bits_cap`).
    key_caps: KeyCaps,
    key_cap_buffer_still: f64,
    /// `rate.key_level_mean`: share of `level_mean_offset` a key takes.
    key_level_mean: f64,
    /// The key settings that follow the key interval (`rate.key_level_finer`,
    /// `rate.key_boost_ln_interval` and their terms).
    key_interval: KeyIntervalTerms,
    /// `rate.key_quality_match`: share of `quality_matched_ratio` a key takes.
    key_quality_match: f64,
    /// Step of the last key frame coded (`quality_matched_ratio`).
    last_key_step: Option<f64>,
    /// `rate.key_reserve`: share of the next key's empty-buffer room the
    /// inter frames before it keep free (`key_reserve_room`).
    key_reserve: f64,
    /// Where the frame being planned stands against the key schedule.
    key_schedule: KeySchedule,
    /// The start-up lookahead's first-key cap, and the buffer share it caps
    /// the first GOP's key at once the lookahead saw camera motion (0 = no
    /// cap; [`RateController::observe_startup_scene`]).
    first_key_lookahead: FirstKeyLookahead,
    first_key_cap_buffer: f64,
    /// `rate.first_key_model` and the frame-0 features it predicts from.
    first_key_model: FirstKeyModel,
    first_key_keep_loan: f64,
    first_key_refine_qp: f64,
    first_key_refine_frame: u64,
    /// `rate.first_key_refine_cap_ref`: the first-key cap, in mean frames,
    /// whose key the refinement is deepened to make up for (0: off).
    first_key_refine_cap_ref: f64,
    /// QP units the first-key cap took from the key below a key of
    /// `first_key_refine_cap_ref` mean frames, added to the refinement's
    /// depth ([`Self::first_key_cut_qp`]).
    first_key_refine_cut_qp: f64,
    startup_max_cam: f64,
    first_key_refine_from: f64,
    first_key_refine_full: f64,
    first_key_refine_mv_shoulder: f64,
    first_key_refine_mv_scale: f64,
    first_key_refine_cam_shoulder: f64,
    first_key_refine_cam_scale: f64,
    first_key_cold_learn_damp: f64,
    first_key_refine_inter_8x8: bool,
    first_key_refine_rd_split: bool,
    first_key_refine_lambda_scale: f64,
    startup_temporal_ref: f64,
    /// `rate.first_key_bits_per_pixel` (0 = the codec's calibration).
    first_key_bits_per_pixel: f64,
    last_refine_applied: bool,
    last_refine_mean_qp: f64,
    frame_min_quantizer: u32,
    first_key_loan_credit: f64,
    key_still_boost: f64,
    startup_still_share: f64,
    key_still_applied: f64,
    /// When and how frames are re-coded into the buffer.
    recode: RecodeRule,
    /// How the current frame has been coded so far (re-codes, forcing).
    coding: FrameCoding,
    last_key_index: u64,
    /// Model slot of the frame awaiting feedback.
    current_slot: usize,
    fullness: f64,
    /// Outstanding key loan (what the last key borrowed), amortized by the
    /// frames after it. Subtracting it from actual target debt keeps a key's
    /// planned burst from a second, unintended penalty on those frames.
    scheduled_key_debt: f64,
    last_index: u64,
    occupancy: f64,
    /// The same leaky bucket drained at the target rather than the peak
    /// rate: what a strict-CBR receiver holds. Only frame dropping reads it.
    target_occupancy: f64,
    /// That bucket replayed as `nceval`'s strict-CBR check does: not
    /// clipped at the capacity, so its peak is the buffer fullness a
    /// receiver sees (`rate.recode_overflow`).
    strict_occupancy: f64,
    last_hint: f64,
    /// Complexity hint of the most recent inter frame (drop prediction).
    last_inter_hint: Option<f64>,
    last_budget: f64,
    /// `rate.level_step_scale`.
    level_step_scale: f64,
    /// Loss-aware CBR state (`rate.loss_aware`, `loss_rate.rs`).
    loss: LossRateControl,
    /// `rate.still_level_damping`.
    still_level_damping: f64,
    /// `rate.level_step_overshoot`.
    level_step_overshoot: f64,
    /// `rate.level_step_overshoot_max_still`.
    level_step_overshoot_max_still: f64,
    /// `rate.level_step_overshoot_max_compensable`.
    level_step_overshoot_max_compensable: f64,
    /// The current frame's compensable share (`MotionHint`; 0 without motion analysis).
    frame_compensable: f64,
    /// The complexity hint inter levels are planned from (`rate.level_hint_weight`).
    level_hint: LevelHint,
    last_peak: f64,
    last_key: bool,
    last_predicted: f64,
    /// The debit term (`rate.debit`): bits of excess (debt beyond the
    /// scheduled key loan) not yet repaid, accumulated over the repay
    /// horizon and never negative; `None` when off ([`Self::debit`]).
    debit: Option<f64>,
    /// `rate.debit_credit`: most undershoot the debt keeps, in buffers (so a reconfigured
    /// buffer scales it).
    debit_credit: f64,
    /// `rate.debit_margin` with the debit term, else 0 (`uniform_budget`).
    debit_margin: f64,
    /// The short-window bound (`rate.window_seconds`; `None`: off), its
    /// tolerance and whether keys are bounded by it.
    window: Option<WindowLedger>,
    window_tolerance: f64,
    window_keys: bool,
    /// The current frame's share of a combined buffer ([`Self::select`]):
    /// its budget scale and room apply to the frame plan only, its
    /// reallocated bits also to the frame's drain ([`Self::feedback`]).
    share: LayerShare,
    /// Net bits transferred across spatial layers (+forfeited to upper layers,
    /// -received via `share.reallocated_bits`) for [`Self::ledger_room`].
    ledger_transferred_bits: f64,
    stats: RateControlStats,
    /// The skip-aware budget (`rate.skip_budget`).
    skip_budget: SkipBudget,
    /// The current frame's skip-aware budget scale (1 for keys and when
    /// off): its budget and what its interval drains from the debt.
    frame_skip_scale: f64,
    /// The current frame's budget without the skip-aware scale: what it
    /// would have been planned, debt repayment included.
    unscaled_budget: f64,
    /// The refinement loan, quiet run-up and held key of still scenes.
    still: StillRate,
    /// The held quality of a still picture and its refinement price
    /// (`rate.refine_cost`).
    refine: RefineCost,
    /// The last key's quality and the inter frames' since (the quiet
    /// run-up's strength).
    key_quality: KeyQuality,
    /// Share of unchanged blocks of the frame being coded.
    frame_still_share: f64,
}
/// `rate.first_key_model` (0 = off, 1 = full budget + room guard, 2 = room
/// overflow guard only), `rate.first_key_room_aim`, and the frame-0 luma energy
/// histograms (with the `fast_key` flag) observed before coding the first key
/// (`None` once a key has been coded or when off).
#[derive(Debug, Clone)]
struct FirstKeyModel {
    mode: u8,
    room_aim: f64,
    trigger: f64,
    features: Option<(crate::first_key_model::FirstKeyFeatures, bool)>,
}

impl FirstKeyModel {
    fn of(params: &RateParams) -> Self {
        Self {
            mode: params.first_key_model.round().clamp(0., 2.) as u8,
            room_aim: f64::from(params.first_key_room_aim),
            trigger: f64::from(params.first_key_trigger),
            features: None,
        }
    }
}

impl RateController {
    #[expect(
        clippy::too_many_lines,
        reason = "initialize the rate controller from one validated configuration"
    )]
    pub fn new(
        config: RateControlConfig,
        calibration: RateModel,
        rate: FrameRate,
        period: u32,
        seed: u32,
        steps: Vec<f64>,
        pixels: usize,
        params: &RateParams,
        ladder: LayerLadder,
    ) -> Result<Self, RateControlError> {
        let s = Settings::new(config, &calibration)?;
        if steps.len() <= s.max as usize || steps.iter().any(|v| !v.is_finite() || *v <= 0.) {
            return Err(RateControlError("invalid backend quantizer steps"));
        }
        let q = seed.clamp(s.min, s.max);
        Ok(Self {
            settings: s,
            calibration,
            fps: f64::from(rate.num) / f64::from(rate.den),
            frame_fps: f64::from(rate.num) / f64::from(rate.den),
            elapsed: 0.,
            period,
            steps,
            pixels: pixels as f64,
            current: q,
            last_inter_quantizer: None,
            last_level_mean_offset: 0.,
            quality_floor: QualityFloor::new(params, calibration.sample_step_scale),
            quality_capped: false,
            cadence_depth: None,
            refinement: RefinementGain::new(f64::from(params.min_refinement_gain)),
            cap_frames: 0,
            seed: q,
            model: [None; MODEL_CLASSES],
            relearn: [false; MODEL_CLASSES],
            model_hint: [1.; MODEL_CLASSES],
            role_hint: [None; MODEL_CLASSES],
            scene_hint_ratio: f64::from(params.scene_hint_ratio),
            cadence: rate_cadence(params, &calibration),
            first_key_boost: config.keyframe_boost * f64::from(params.first_key_boost_scale),
            loan_boost: config.keyframe_boost * f64::from(params.first_key_boost_scale),
            frames_since_key: 0,
            held_pending: 0.,
            held_per_frame: 0.,
            held_spent: 0.,
            block_ratio: 1.,
            key_repay_seconds: f64::from(params.key_repay_seconds),
            key_repay_still_seconds: f64::from(params.key_repay_still_seconds),
            key_repay_still_from: f64::from(params.key_repay_still_from),
            key_repay_still_full: f64::from(params.key_repay_still_full),
            still_share: 0.,
            still_frames: 0,
            phase_repay_seconds: f64::from(params.key_repay_seconds),
            first_key_replan_at: None,
            key_caps: KeyCaps::of(params),
            key_cap_buffer_still: f64::from(params.key_cap_buffer_still),
            key_level_mean: f64::from(params.key_level_mean),
            key_interval: KeyIntervalTerms::of(params),
            key_quality_match: f64::from(params.key_quality_match),
            last_key_step: None,
            key_reserve: f64::from(params.key_reserve),
            key_schedule: KeySchedule::default(),
            first_key_lookahead: FirstKeyLookahead::of(params, &calibration),
            first_key_cap_buffer: 0.,
            first_key_model: FirstKeyModel::of(params),
            first_key_keep_loan: f64::from(params.first_key_keep_loan),
            first_key_refine_qp: f64::from(params.first_key_refine_qp),
            first_key_refine_frame: params.first_key_refine_frame.round().clamp(1., 4.) as u64,
            first_key_refine_cap_ref: f64::from(params.first_key_refine_cap_ref),
            first_key_refine_cut_qp: 0.,
            startup_max_cam: 0.,
            first_key_refine_from: f64::from(params.first_key_refine_from),
            first_key_refine_full: f64::from(params.first_key_refine_full),
            first_key_refine_mv_shoulder: f64::from(params.first_key_refine_mv_shoulder),
            first_key_refine_mv_scale: f64::from(params.first_key_refine_mv_scale),
            first_key_refine_cam_shoulder: f64::from(params.first_key_refine_cam_shoulder),
            first_key_refine_cam_scale: f64::from(params.first_key_refine_cam_scale),
            first_key_cold_learn_damp: f64::from(params.first_key_cold_learn_damp),
            first_key_refine_inter_8x8: params.first_key_refine_inter_8x8 >= 0.5,
            first_key_refine_rd_split: params.first_key_refine_rd_split >= 0.5,
            first_key_refine_lambda_scale: f64::from(params.first_key_refine_lambda_scale),
            startup_temporal_ref: f64::from(params.startup_temporal_ref),
            first_key_bits_per_pixel: f64::from(params.first_key_bits_per_pixel),
            last_refine_applied: false,
            last_refine_mean_qp: 0.,
            frame_min_quantizer: 0,
            first_key_loan_credit: 0.,
            key_still_boost: f64::from(params.key_still_boost),
            startup_still_share: 0.,
            key_still_applied: 0.,
            recode: RecodeRule::of(params),
            coding: FrameCoding::default(),
            ladder,
            last_key_index: 0,
            current_slot: KEY_MODEL,
            fullness: s.capacity / 2.,
            scheduled_key_debt: 0.,
            last_index: 0,
            occupancy: s.initial_occupancy(),
            target_occupancy: s.initial_occupancy(),
            strict_occupancy: s.initial_occupancy(),
            last_hint: 1.,
            last_inter_hint: None,
            last_budget: 1.,
            level_step_scale: f64::from(params.level_step_scale),
            loss: LossRateControl::of(params),
            still_level_damping: f64::from(params.still_level_damping),
            level_step_overshoot: f64::from(params.level_step_overshoot),
            level_step_overshoot_max_still: f64::from(params.level_step_overshoot_max_still),
            level_step_overshoot_max_compensable: f64::from(
                params.level_step_overshoot_max_compensable,
            ),
            frame_compensable: 0.,
            level_hint: LevelHint::new(f64::from(params.level_hint_weight)),
            last_peak: 1.,
            last_key: false,
            last_predicted: 1.,
            debit: (params.debit >= 0.5).then_some(0.),
            debit_credit: f64::from(params.debit_credit),
            debit_margin: if params.debit >= 0.5 {
                f64::from(params.debit_margin)
            } else {
                0.
            },
            window: (params.window_seconds > 0.)
                .then(|| WindowLedger::new(f64::from(params.window_seconds))),
            window_tolerance: f64::from(params.window_tolerance),
            window_keys: params.window_keys >= 0.5,
            share: LayerShare::WHOLE,
            ledger_transferred_bits: 0.,
            stats: RateControlStats::start(q, config.target_bps),
            skip_budget: SkipBudget::new(params),
            frame_skip_scale: 1.,
            unscaled_budget: 0.,
            still: StillRate::new(params, f64::from(rate.num) / f64::from(rate.den)),
            refine: RefineCost::new(f64::from(params.refine_cost)),
            key_quality: KeyQuality::default(),
            frame_still_share: 0.,
        })
    }
    /// Apply a changed target, peak or buffer mid-stream (a transport's
    /// new bandwidth estimate), keeping the models.
    ///
    /// The target debt (and the key loan inside it) scales with the target:
    /// it is kept as time at the target rate. The correction reads debt
    /// relative to the buffer (target × buffer time), so a debt kept in bits
    /// would correct twice as hard after halving the target, repaying bits
    /// the old, faster channel already carried; a changed buffer alone
    /// keeps the debt in bits (a larger buffer corrects it more gently).
    /// Measured (2x down at frame 150 of 300, single key, `crowd_mot20` and
    /// `pan_jaad` 720p, H.264/HEVC/AV1): with the debt kept in bits the first
    /// 1 s window reached ±10% of the new target only after 55–67 frames,
    /// QP overshot its settled level by 3 (H.264) for the first 10 frames
    /// with a 0.7–1.6 dB dip, and the 5 s after the change coded 509–534
    /// kbps for 600; scaled, the first window is within 10%, there is no
    /// overshoot or dip, and they code 562–564 kbps. 2x up is unchanged.
    /// A key coded during a short dip (`static_recovery`: 30 -> 4 -> 30
    /// kbps around a requested key) comes back with its loan scaled up as
    /// well: the frames after it repay more bits than it took, an
    /// undershoot (the target is a ceiling). Keeping a rising target's debt
    /// in bits instead was measured there (AV1 Veryfast, static half at
    /// frame 28 against the undisturbed stream): the earlier key's loan,
    /// scaled down for the dip, never came back, -1.86 dB (-2.62 dB with
    /// the loan carried, `carried_loan_boost`); kept as time with the loan
    /// carried, -0.51 dB.
    pub fn reconfigure(&mut self, config: RateControlConfig) -> Result<(), RateControlError> {
        let s = Settings::new(config, &self.calibration)?;
        if self.steps.len() <= s.max as usize {
            return Err(RateControlError("quantizer table too short"));
        }
        let debt = self.fullness - self.settings.capacity / 2.;
        let scale = config.target_bps as f64 / self.settings.config.target_bps as f64;
        self.fullness = s.capacity / 2. + debt * scale;
        self.scheduled_key_debt *= scale;
        self.debit = self.debit.map(|integral| integral * scale);
        if self.occupancy > s.capacity {
            self.stats.buffer_overflows += 1;
        }
        // A smaller modeled VBV clips excess occupancy after counting overflow;
        // it does not claim to preserve bytes already queued by a transport.
        self.occupancy = self.occupancy.min(s.capacity);
        self.target_occupancy = self.target_occupancy.min(s.capacity);
        self.strict_occupancy = self.strict_occupancy.min(s.capacity);
        if config.rate_exponent.to_bits() != self.settings.config.rate_exponent.to_bits() {
            self.model = [None; MODEL_CLASSES];
            self.role_hint = [None; MODEL_CLASSES];
        }
        // Keep the first key's scale while applying a changed boost.
        let boost_change = config.keyframe_boost / self.settings.config.keyframe_boost;
        self.first_key_boost *= boost_change;
        self.loan_boost *= boost_change;
        self.settings = s;
        // Preserve real accumulated target debt. Only the part of the old
        // key reservation repayable by the remaining Ps is still scheduled;
        // shrinking the target must not forgive an already emitted large key.
        // Increasing it cannot invent credit for a key that was never emitted.
        let remaining = if self.stats.frames == 0 {
            0
        } else {
            u64::from(self.repay_frames().saturating_sub(self.frames_since_key))
        };
        let repayment = (self.uniform_budget() - self.loan_inter_budget()).max(0.);
        self.scheduled_key_debt = self.scheduled_key_debt.min(remaining as f64 * repayment);
        self.current = self.current.clamp(s.min, s.max);
        self.last_inter_quantizer = self.last_inter_quantizer.map(|q| q.clamp(s.min, s.max));
        self.stats.current_quantizer = self.current;
        self.stats.buffer_fullness = (self.occupancy / s.capacity).clamp(0., 1.);
        self.stats.target_bps = config.target_bps;
        Ok(())
    }
    fn quantizer_for(&self, step: f64) -> u32 {
        quantizer_for_step(&self.steps, (self.settings.min, self.settings.max), step)
    }

    /// The picture has `pixels` luma samples from the next frame on (a
    /// resolution change). The models are bits per unit of the complexity
    /// hint, which sums over the picture's cells, so they carry over as a
    /// start, but each is replaced by its first observation at the new
    /// size (`relearn`); the first-frame guess reads the size.
    pub fn set_picture_size(&mut self, pixels: usize) {
        self.pixels = pixels as f64;
        self.relearn = [true; MODEL_CLASSES];
        self.level_hint.mean = None;
    }

    /// Frames from the next frame to the next scheduled key (`None`: none
    /// scheduled), from the encoder's key schedule (`key_clock.rs`), the one
    /// source of it: a timestamped stream's keys follow time, not frame
    /// counts.
    pub(crate) fn set_frames_to_key(&mut self, frames: Option<u64>) {
        self.key_schedule.told = ToldToKey::Frames(frames);
    }

    /// Frames between scheduled key frames from now on (`u32::MAX`: none,
    /// as with intra refresh), for the key budget's amortization.
    pub fn set_key_period(&mut self, period: u32) {
        self.period = period;
    }

    /// Untimed frames from now on are `1 / fps` apart (a camera's new
    /// nominal rate; timestamped frames follow their own intervals).
    pub fn set_nominal_rate(&mut self, fps: f64) {
        self.fps = fps;
    }
    /// Time the next frame covers: the seconds since the previous frame's
    /// capture, or `None` for the nominal `1 / fps` (whose arithmetic is
    /// exactly that of a controller without timestamps).
    pub fn set_frame_interval(&mut self, seconds: Option<f64>) {
        self.frame_fps = seconds.map_or(self.fps, |s| 1. / s);
    }
    /// The nominal frames per second untimed frames are budgeted at.
    #[cfg(test)]
    pub(crate) fn nominal_fps(&self) -> f64 {
        self.fps
    }
}

/// Smallest quantizer in `bounds.0..=bounds.1` whose step in `steps` is at
/// least `step`, or `bounds.1` when `step` exceeds every entry.
pub(crate) fn quantizer_for_step(steps: &[f64], bounds: (u32, u32), step: f64) -> u32 {
    (bounds.0..=bounds.1)
        .find(|&q| steps[q as usize] >= step)
        .unwrap_or(bounds.1)
}

#[cfg(test)]
mod tests;
