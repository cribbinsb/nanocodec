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
use crate::aq::FirstKeyRefine;
use crate::layer::LayerPosition;
use crate::loss_rate::LossRateControl;
use crate::moving_camera::camera_motion_share;
use crate::params::RateParams;
use crate::period_ledger::fixed_camera;
use crate::qp_cadence::{
    CadenceRole, LayerLadder, MotionHint, QP_UNITS_PER_OCTAVE, QpCadence, nearest_quantizer,
    step_ratio,
};
use crate::quality_cap::QualityFloor;
use crate::rate_window::WindowLedger;
use crate::refinement_gain::RefinementGain;
use crate::skip_budget::{self, SkipBudget};
use crate::still_rate::StillRate;
use crate::still_refine::{KEY_RUN_UP_FRAMES, KeyQuality, RefineCost};
use crate::{FrameRate, StreamRate};
use std::fmt;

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
            |pre| {
                pre.blocks.cells().iter().fold(
                    Self {
                        spatial: 0.,
                        temporal: 0.,
                        static_fraction: f64::from(pre.static_fraction),
                        block_qp_offset: 0.,
                        key_reuse_offset: 0.,
                        residual_sigma: None,
                        motion: None,
                    },
                    |mut sum, b| {
                        sum.spatial += 1. + f64::from(b.sum_sq_dev).sqrt();
                        sum.temporal += 1. + f64::from(b.sad_prev().unwrap_or(0)).sqrt();
                        sum
                    },
                )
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
    /// The frame budget the stream aims at on average: the target's bits
    /// per frame, less `rate.debit_margin` with the debit term. Budgets,
    /// key loans and the debt all read it, so the stream converges to it.
    fn uniform_budget(&self) -> f64 {
        self.channel_drain() * (1. - self.debit_margin)
    }
    /// The target's bits per frame interval: what a strict-CBR channel
    /// drains from a receiver's buffer.
    fn channel_drain(&self) -> f64 {
        self.settings.config.target_bps as f64 / self.frame_fps
    }
    /// The skip-aware budget scale of the next frame: 1 for keys.
    fn skip_scale(&self, key: bool) -> f64 {
        if key {
            1.
        } else {
            self.skip_budget.scale(self.bits_per_pixel())
        }
    }
    /// The target's bits per frame per luma sample (`bpp_curve.rs`).
    fn bits_per_pixel(&self) -> f64 {
        self.channel_drain() / self.pixels.max(1.)
    }
    /// Frames over which a key's loan is repaid: the key period,
    /// capped at `rate.key_repay_seconds` so very long or infinite periods
    /// (single-key streams, intra refresh) still repay the first key.
    fn repay_frames(&self) -> u32 {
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
    /// Count an inter frame's share of unchanged blocks into `still_share`,
    /// and re-plan the first key once a second of it is in.
    fn track_stillness(&mut self, static_fraction: f64) {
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
    fn replan_first_key(&mut self) {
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
    /// Inter-frame budget of the repayment phase of a key at `boost` times
    /// it: the key plus `repay_frames - 1` inter frames at it spend exactly
    /// the uniform budget over the phase.
    fn phase_inter_budget(&self, boost: f64) -> f64 {
        let frames = f64::from(self.repay_frames());
        self.uniform_budget() * frames / (frames - 1. + boost)
    }
    /// Inter-frame budget of the current key's repayment phase.
    fn loan_inter_budget(&self) -> f64 {
        self.phase_inter_budget(self.loan_boost)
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
    fn key_cap_buffer(&self) -> f64 {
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
    fn key_bits_cap(&self) -> f64 {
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
    fn key_bits_cap_with(&self, cap_buffer: f64, lookahead_cap: f64, first_frames: f64) -> f64 {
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
    fn key_boost(&self) -> f64 {
        self.key_boost_for_cap(self.key_bits_cap())
    }
    fn key_boost_for_cap(&self, cap: f64) -> f64 {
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
    /// The held frames' budget each coded inter frame spends.
    fn held_budget(&self) -> f64 {
        self.held_per_frame
    }

    /// Budget of the next inter frame: the repayment-phase budget, then the
    /// uniform budget once the phase is over.
    fn inter_budget(&self) -> f64 {
        if self.frames_since_key >= self.repay_frames() {
            self.uniform_budget()
        } else {
            self.loan_inter_budget()
        }
    }
    fn budget(&self, key: bool) -> f64 {
        self.budget_at(key, self.frame_skip_scale)
    }
    /// [`Self::budget`] at skip-budget scale `skip_scale`.
    fn budget_at(&self, key: bool, skip_scale: f64) -> f64 {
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
    fn excess(&self) -> f64 {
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
    fn debit(&mut self) {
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
    fn record_window(&mut self, bits: f64, key: bool) {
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
    fn strict_room(&self, key: bool) -> f64 {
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
    fn ledger_seconds(&self) -> f64 {
        if self.period == 0 || self.period == u32::MAX {
            self.key_repay_seconds
        } else {
            f64::from(self.period) / self.frame_fps
        }
    }
    /// The key-period ledger's room for an inter frame (`rate.period_ceiling`;
    /// unbounded for keys and when off): what the rest of the key period can
    /// repay of the spend above the target line.
    fn ledger_room(&self, key: bool) -> f64 {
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
    fn recode_ceiling(&self, key: bool) -> f64 {
        self.recode.ceiling(key, self.settings.config.strict_buffer)
    }
    /// Model slot of a frame: one for keys; one per temporal-layer role in
    /// a layered structure; one per cadence role for flat inter frames, or a
    /// single shared one when the cadence is flat.
    fn model_slot(&self, key: bool, index: u64, layer: LayerPosition) -> usize {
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
    /// `Σ_roles m_r·h / (s·ratio_r)^e = n·budget`, solved for `s`.
    /// A role not yet observed borrows the mean of the observed roles.
    /// `distance`: frames since the last key (which cadence cycle applies).
    fn inter_level_step(
        &self,
        hint: f64,
        budget: f64,
        strength: f64,
        layer: LayerPosition,
        distance: u64,
    ) -> Option<f64> {
        let roles = self.cycle_roles(strength, layer, distance)?;
        let exponent = self.settings.config.rate_exponent;
        let frames = roles.len() as f64;
        let weighted: f64 = roles
            .iter()
            .map(|&(model, ratio)| model * ratio.powf(-exponent))
            .sum();
        let budget = budget.max(1.);
        Some((weighted * hint / (frames * budget)).powf(1. / exponent))
    }

    /// The per-role bits models and step ratios of the cadence cycle (or
    /// layered mini-GOP) holding the frame `distance` frames after the key;
    /// a role not yet observed borrows the mean of the observed roles.
    fn cycle_roles(
        &self,
        strength: f64,
        layer: LayerPosition,
        distance: u64,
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
            let model = self.model[INTER_MODEL + role.index()].unwrap_or(fallback);
            (model, step_ratio(offset))
        };
        Some(if layer.is_flat() {
            self.cadence
                .cycle(distance)
                .map(|d| role(self.cadence.role(d), self.cadence.offset(d, strength)))
                .collect()
        } else {
            layer
                .cycle()
                .into_iter()
                .map(|position| {
                    role(
                        CadenceRole::of_layer(position),
                        self.ladder.offset(position),
                    )
                })
                .collect()
        })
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
    fn key_step(&self, budget_step: f64, reuse_offset: f64, hint: f64) -> f64 {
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
    fn begin_key(&mut self, index: u64) {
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
    fn quality_matched_ratio(&self, level_step: f64) -> f64 {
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
    fn key_still_offset(&self) -> f64 {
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
    fn boost_repaying(&self, bits: f64) -> f64 {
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
    fn carried_loan_boost(&self, carried: f64) -> f64 {
        let planned = self.loan_inter_budget() * self.loan_boost;
        self.boost_repaying(planned + carried)
    }

    /// Whether the key being planned is a periodic key of a still scene
    /// planned at the quality its inter frames hold (`rate.key_hold_still`).
    fn holds_still_key(&self) -> bool {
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
    fn empty_key_allowance(&self) -> f64 {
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

    /// While finer inter frames no longer buy quality
    /// (`RefinementGain::exhausted`), keep the inter level from getting
    /// finer than the previous one and coarsen it by one quantizer every
    /// `CAP_STEP_FRAMES` frames; the hold ends as soon as the measured gain
    /// returns. Returns the level and whether the hold raised it.
    fn hold_exhausted_refinement(&mut self, key: bool, level: u32) -> (u32, bool) {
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
    fn cadence_strength(&self, hint: &Complexity) -> f64 {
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
    fn still_refine_floor(&self, key: bool, still_share: f64) -> u32 {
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
    fn quality_floor(&self) -> u32 {
        self.quantizer_for(self.quality_floor.step(self.bits_per_pixel()))
    }

    /// The QP offset of the next frame from the inter level: its layer's
    /// ladder offset, its cadence offset, or 0 (keys and flat streams).
    fn frame_offset(&self, key: bool, layer: LayerPosition, index: u64, strength: f64) -> f64 {
        if key || (layer.is_flat() && self.cadence.is_flat()) {
            0.
        } else if !layer.is_flat() {
            self.ladder.offset(layer)
        } else {
            self.cadence_offset(index, strength)
        }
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
    fn level_mean_offset(&self, layer: LayerPosition) -> f64 {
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
    fn cadence_offset(&self, index: u64, strength: f64) -> f64 {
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
    fn to_key(&self, index: u64) -> Option<u64> {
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
    fn frame_floor(&self, floor: u32, offset: f64) -> u32 {
        let step = self.quality_floor.step(self.bits_per_pixel());
        if self.quality_floor.keeps_cadence() && offset < 0. && step > 0. {
            self.quantizer_for(step * step_ratio(offset))
        } else {
            floor
        }
    }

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
    fn bootstrap_step(&self, key: bool, hint: Complexity, budget: f64) -> f64 {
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
        let activity = (hint.spatial / (self.pixels / 64.).max(1.) / 128.).clamp(0.25, 4.);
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
        let temporal_scale = if !key && self.startup_temporal_ref > 0. {
            (hint.temporal / hint.spatial.max(1.) / self.startup_temporal_ref).clamp(1., 4.)
        } else {
            1.
        };
        let reference_bits = self.pixels
            * bpp
            * activity
            * temporal_scale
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
    ///
    /// The cap eases in with the motion (`FirstKeyLookahead::cap_buffers`) instead of
    /// switching at one sample per frame: a near-still dark clip whose
    /// motion fit read 1.06 samples had its first key halved (HEVC
    /// `pp22_dark`, 82 kbps).
    pub fn observe_startup_scene(&mut self, peak_displacement: f64, still_share: f64) {
        self.startup_still_share = still_share;
        if self.stats.frames == 0 {
            self.first_key_cap_buffer = self.first_key_lookahead.cap_buffers(
                peak_displacement,
                still_share,
                self.key_cap_buffer(),
            );
        }
    }

    /// Start without the initial keyframe loan: a layer whose first picture
    /// predicts from another layer (spatial SVC `S1` with
    /// `spatial.inter_layer = 1`) codes no intra key to repay.
    pub(crate) fn clear_key_loan(&mut self) {
        self.loan_boost = 1.0;
        self.scheduled_key_debt = 0.0;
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
    fn level_step(&self) -> u32 {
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
    fn upward_level_step(&self, previous: u32, goal: u32, step: u32) -> u32 {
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
    fn share_bounded_level(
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

    /// Start planning a frame with its `share` of a combined buffer: a
    /// share may drop the key loan, and the key-period ledger counts the
    /// frames left in its period.
    fn begin_frame(&mut self, index: u64, share: &LayerShare) {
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
            self.inter_level_step(planned, budget, strength, layer, distance)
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

    /// A held frame's interval that sends `bits` (0: nothing).
    fn held_interval(&mut self, bits: f64) {
        let budget = self.inter_budget();
        self.held_pending += budget;
        self.fullness += bits - (self.uniform_budget() - budget);
        self.drain_interval(bits);
        self.debit();
    }

    /// The current frame's interval passes with no bits coded.
    fn pass_interval(&mut self) {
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
    /// Update the current frame's model slot with `bits` coded at the
    /// current quantizer.
    fn learn(&mut self, bits: u64) {
        if self.last_refine_applied {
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
        if !refined {
            self.learn(bits);
        }
        self.refine.observe(
            self.last_key,
            self.steps[self.current as usize],
            bits as f64,
            self.settings.config.rate_exponent,
        );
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
    /// Spread the key loan left (`scheduled_key_debt`) over the rest of the
    /// key's repayment phase, when its frames can still repay it.
    fn reschedule_key_loan(&mut self, uniform: f64) {
        let frames = f64::from(self.repay_frames());
        let remaining = (frames - f64::from(self.frames_since_key)).max(1.);
        let repayment = self.scheduled_key_debt / remaining;
        if repayment < uniform {
            self.loan_boost = (uniform + repayment * (frames - 1.)) / (uniform - repayment);
        }
    }
    /// The key budget the loss cap took from the key being planned, or
    /// `None` when no loss cap applies: what loss-aware CBR reinvests.
    fn uncapped_key_plan(&self) -> Option<f64> {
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
    fn first_key_cut_qp(&self) -> f64 {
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

    /// The first-key refinement of the inter frame being planned at
    /// `quantizer` (`rate.first_key_refine_*`), or `None` when this frame
    /// does not refine. Its target is `rate.first_key_refine_qp` finer than
    /// the key, and deeper by what the first-key cap took from the key
    /// (`rate.first_key_refine_cap_ref`).
    pub(crate) fn first_key_mc_block_refine(&self, quantizer: u32) -> Option<FirstKeyRefine> {
        if self.last_key || self.first_key_refine_qp <= 0. {
            return None;
        }
        let pass = if self.first_key_refine_frame == 3 {
            match self.stats.frames {
                1 => 1,
                2 => 2,
                _ => return None,
            }
        } else if self.stats.frames == self.first_key_refine_frame {
            0
        } else {
            return None;
        };
        if quantizer <= self.frame_min_quantizer {
            return None;
        }
        let key_step = self.last_key_step?;
        let frame_step = self.steps[quantizer as usize];
        let min_step = self.steps[self.frame_min_quantizer as usize];
        let depth = self.first_key_refine_qp + self.first_key_refine_cut_qp;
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

/// Smallest quantizer in `bounds.0..=bounds.1` whose step in `steps` is at
/// least `step`, or `bounds.1` when `step` exceeds every entry.
pub(crate) fn quantizer_for_step(steps: &[f64], bounds: (u32, u32), step: f64) -> u32 {
    (bounds.0..=bounds.1)
        .find(|&q| steps[q as usize] >= step)
        .unwrap_or(bounds.1)
}

/// The caps on a key's bits (`key_bits_cap`).
#[derive(Debug, Clone, Copy)]
struct KeyCaps {
    /// `rate.key_cap_buffer`: most buffers any key may take (0 = none).
    buffer: f64,
    /// `rate.key_cap_buffer_first`: the first key's (0 = `buffer`).
    first: f64,
    /// `rate.key_cap_frames_first`: first key cap in mean frames (0 = none).
    first_frames: f64,
}

impl KeyCaps {
    fn of(params: &RateParams) -> Self {
        Self {
            buffer: f64::from(params.key_cap_buffer),
            first: f64::from(params.key_cap_buffer_first),
            first_frames: f64::from(params.key_cap_frames_first),
        }
    }

    /// The buffer cap of the stream's first key (`first`) or a later one.
    fn buffer(self, first: bool) -> f64 {
        if first && self.first > 0. {
            self.first
        } else {
            self.buffer
        }
    }
}

/// Where the frame being planned stands against the key schedule.
#[derive(Debug, Clone, Copy, Default)]
struct KeySchedule {
    /// The encoder's frames to the next scheduled key for the next frame
    /// (`RateController::set_frames_to_key`).
    told: ToldToKey,
    /// Frames from the frame being planned to the next scheduled periodic
    /// key (1: the next frame is the key); `None` without periodic keys.
    frames_to_key: Option<u64>,
}

/// What the encoder told rate control of its key schedule.
#[derive(Debug, Clone, Copy, Default)]
enum ToldToKey {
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
struct KeyIntervalTerms {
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
    fn of(params: &RateParams) -> Self {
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

#[cfg(test)]
mod tests {
    use super::*;
    /// A controller whose first key gets the normal key budget, so the
    /// key-loan tests see one boost (`rate.first_key_boost_scale` 1), and
    /// whose budgets are not bounded by the strict-buffer ceiling
    /// (`rate.recode_overflow` 0) or the key cap (`rate.key_cap_buffer` 0,
    /// the engine's 0.8 since 0.6.1) or steered by the debit term
    /// (`rate.debit` 0), so they test the loan and the proportional
    /// debt correction alone.
    fn controller(target: u64) -> RateController {
        controller_with(target, &[])
    }
    /// `controller` with extra parameter overrides.
    fn controller_with(target: u64, overrides: &[(&str, f32)]) -> RateController {
        let mut params = crate::ParamOverrides::default();
        params.set("rate.first_key_boost_scale", 1.);
        params.set("rate.recode_overflow", 0.);
        params.set("rate.key_cap_buffer", 0.);
        params.set("rate.key_cap_buffer_first", 0.);
        params.set("rate.debit", 0.);
        for &(name, value) in overrides {
            params.set(name, value);
        }
        RateController::new(
            RateControlConfig::new(target),
            RateModel::QP,
            FrameRate { num: 30, den: 1 },
            30,
            32,
            (0..=51).map(|q| 2f64.powf(f64::from(q) / 6.)).collect(),
            640 * 360,
            &RateParams::from_overrides(&params),
            crate::LayerParams::default().rate_control_ladder(1),
        )
        .unwrap()
    }
    /// A controller with the engine's default parameters for `config`.
    fn controller_for(config: RateControlConfig) -> Result<RateController, RateControlError> {
        RateController::new(
            config,
            RateModel::QP,
            FrameRate { num: 30, den: 1 },
            30,
            32,
            (0..=51).map(|q| 2f64.powf(f64::from(q) / 6.)).collect(),
            640 * 360,
            &RateParams::from_overrides(&crate::ParamOverrides::default()),
            crate::LayerParams::default().rate_control_ladder(1),
        )
    }
    #[test]
    fn a_strict_buffer_holds_one_buffer_or_a_tighter_configured_ceiling() {
        assert_eq!(effective_recode_ceiling(1.15, false), 1.15);
        assert_eq!(effective_recode_ceiling(1.15, true), STRICT_RECODE_CEILING);
        assert_eq!(effective_recode_ceiling(0., true), STRICT_RECODE_CEILING);
        assert_eq!(effective_recode_ceiling(0.9, true), 0.9);
    }
    #[test]
    fn initial_fullness_starts_the_buckets_with_the_rest_of_the_buffer_taken() {
        let mut config = RateControlConfig::new(500_000);
        config.strict_buffer = true;
        let full = controller_for(config).unwrap();
        assert_eq!(full.strict_occupancy, 0., "unset: the buffer starts full");
        config.buffer_initial_ms = Some(200);
        let r = controller_for(config).unwrap();
        let capacity = r.settings.capacity;
        for occupancy in [r.occupancy, r.target_occupancy, r.strict_occupancy] {
            assert!((occupancy - 0.8 * capacity).abs() < 1e-6);
        }
        // The first key is planned within the initial fullness, and the
        // budget a strict buffer allows it is no more.
        assert!(r.key_bits_cap() <= 0.2 * capacity + 1e-6);
        assert!(r.budget(true) <= 0.2 * capacity + 1e-6);
        assert!(full.key_bits_cap() > 0.2 * capacity);
    }
    #[test]
    fn initial_fullness_must_lie_within_the_buffer() {
        let mut config = RateControlConfig::new(500_000);
        for (ms, valid) in [(0, false), (1, true), (1000, true), (1001, false)] {
            config.buffer_initial_ms = Some(ms);
            assert_eq!(controller_for(config).is_ok(), valid, "{ms} ms");
        }
    }
    const HINT: Complexity = Complexity {
        spatial: 460_800.,
        temporal: 460_800.,
        static_fraction: 0.,
        block_qp_offset: 0.,
        key_reuse_offset: 0.,
        residual_sigma: None,
        motion: None,
    };
    #[test]
    fn rate_log_plan_reports_the_frame_and_the_state_after_it() {
        // Without the quiet run-up: frame 4 falls inside the second before
        // the test's next key, where the base boost is quieted.
        let mut r = controller_with(200_000, &[("rate.prekey_quiet", 0.)]);
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(40_000);
        let still = Complexity {
            static_fraction: 1.,
            ..HINT
        };
        let q = r.select(false, 4, still, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(5_000);
        let plan = r.stats().plan;
        assert_eq!(plan.budget_bits, r.last_budget);
        assert!(plan.predicted_bits > 0.);
        // Frame 4 is a base frame of the default four-frame cadence: its
        // quantizer is finer than the level by the full boost.
        assert!(plan.cadence_offset < 0. && q < plan.level_quantizer);
        assert_eq!(plan.static_fraction, 1.);
        assert_eq!(plan.excess_bits, r.excess());
        assert_eq!(plan.capacity_bits, r.settings.capacity);
    }
    #[test]
    fn tiny_buffer_large_key_loan_does_not_invent_credit() {
        let mut r = controller(200_000);
        let mut cfg = RateControlConfig::new(200_000);
        cfg.buffer_ms = 1;
        cfg.keyframe_boost = 64.;
        r.period = 300;
        r.reconfigure(cfg).unwrap();
        let key = r.inter_budget() * 64.;
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(key.round() as u64);
        assert!(r.scheduled_key_debt > r.settings.capacity * 100.);
        // A nominally sized key has no excess: it must not double P budgets
        // just because its actual target debt exceeds the buffer-size clamp.
        assert!((r.budget(false) / r.inter_budget() - 1.).abs() < 0.01);
        for i in 1..900 {
            r.select(
                i % 300 == 0,
                i,
                HINT,
                LayerPosition::FLAT,
                &LayerShare::WHOLE,
            );
            r.feedback(r.last_budget.round() as u64);
            let expected = r.stats.total_bits as f64 - r.uniform_budget() * (i + 1) as f64;
            assert!((r.fullness - r.settings.capacity / 2. - expected).abs() < 0.001);
        }
        assert!(r.stats.actual_bps / 200_000. < 1.01);
        let before = r.fullness - r.settings.capacity / 2.;
        cfg.target_bps = 100_000;
        r.reconfigure(cfg).unwrap();
        // The debt follows the halved target.
        assert!((r.fullness - r.settings.capacity / 2. - before / 2.).abs() < 0.001);
    }

    #[test]
    fn reserved_key_cycle_does_not_penalize_following_frames() {
        let mut r = controller(500_000);
        for i in 0..90 {
            let key = i % 30 == 0;
            let nominal = if key {
                r.loan_inter_budget() * 8.
            } else {
                r.inter_budget()
            };
            // Rounded packet lengths accumulate less than one bit per frame.
            assert!((r.budget(key) / nominal - 1.).abs() < 0.001, "frame{i}");
            r.select(key, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.feedback(nominal.round() as u64);
            if key {
                assert!(r.scheduled_key_debt > r.uniform_budget() * 5.);
            }
        }
        assert!(r.scheduled_key_debt < 0.001);
    }

    #[test]
    fn every_key_borrows_its_plan_and_a_new_key_carries_the_rest() {
        let mut r = controller(500_000);
        let p = r.inter_budget();
        let planned = p * 8.;
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        let overspend = 10_000.;
        r.feedback((planned + overspend).round() as u64);
        // The plan is the loan; the overspend is corrected as debt.
        assert!((r.scheduled_key_debt - (planned - r.uniform_budget())).abs() < 1.);
        let corrected = 1. - overspend / r.settings.capacity;
        assert!((r.budget(false) / p - corrected).abs() < 0.001);
        r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(p.round() as u64);
        let unpaid = r.scheduled_key_debt;
        let before = r.fullness - r.settings.capacity / 2. - unpaid;
        // A requested key borrows its plan too, and its phase repays what
        // was left of the old loan with it: the excess moves by the key's
        // own overspend only (none here).
        r.select(true, 2, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        let planned = r.loan_inter_budget() * r.loan_boost;
        r.feedback(planned.round() as u64);
        let loan = r.loan_inter_budget() * r.loan_boost - r.uniform_budget();
        assert!((r.scheduled_key_debt - loan).abs() < 1.);
        assert!((r.scheduled_key_debt - (planned + unpaid - r.uniform_budget())).abs() < 1.);
        let after = r.fullness - r.settings.capacity / 2. - r.scheduled_key_debt;
        assert!((after - before).abs() < 1.);
    }

    #[test]
    fn period_one_has_no_key_loan_or_phase_correction() {
        let mut r = controller(500_000);
        r.period = 1;
        for i in 0..12 {
            let nominal = r.uniform_budget();
            assert!((r.budget(true) / nominal - 1.).abs() < 0.001);
            r.select(true, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.feedback(nominal.round() as u64);
            assert!(r.scheduled_key_debt < 0.001);
        }
    }

    #[test]
    fn live_target_change_scales_the_debt_with_the_target() {
        let mut r = controller(500_000);
        let p = r.inter_budget();
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback((p * 8.).round() as u64);
        for i in 1..5 {
            r.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.feedback(p.round() as u64);
        }
        let share = |r: &RateController| {
            let s = r.settings;
            (r.fullness - s.capacity / 2. - r.scheduled_key_debt) / s.capacity
        };
        let (debt_share, correction) = (share(&r), r.budget(false) / r.inter_budget());
        let actual_debt = r.fullness - r.settings.capacity / 2.;
        r.reconfigure(RateControlConfig::new(250_000)).unwrap();
        assert!((r.fullness - r.settings.capacity / 2. - actual_debt / 2.).abs() < 0.001);
        assert!((share(&r) - debt_share).abs() < 1e-9);
        // The same relative correction, not a doubled one.
        assert!((r.budget(false) / r.inter_budget() - correction).abs() < 1e-6);
        assert!(r.budget(false) < r.inter_budget());
        r.reconfigure(RateControlConfig::new(1_000_000)).unwrap();
        // No fabricated key credit: the excess keeps its share.
        assert!((share(&r) - debt_share).abs() < 1e-9);
    }

    #[test]
    fn enabling_mid_gop_does_not_invent_a_previous_key_reservation() {
        let mut r = controller(500_000);
        r.select(false, 15, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(r.inter_budget().round() as u64);
        assert_eq!(r.scheduled_key_debt, 0.);
    }

    #[test]
    fn first_key_responds_to_target_and_current_complexity() {
        let mut low = controller(100_000);
        let mut high = controller(2_000_000);
        assert!(
            low.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE)
                > high.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE)
        );
        let mut flat = controller(500_000);
        let mut busy = controller(500_000);
        assert!(
            busy.select(
                true,
                0,
                Complexity {
                    spatial: HINT.spatial * 4.,
                    ..HINT
                },
                LayerPosition::FLAT,
                &LayerShare::WHOLE,
            ) > flat.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE)
        );
    }
    #[test]
    fn first_key_prior_replaces_the_calibration_for_the_first_key_only() {
        let first_two = |overrides: &[(&str, f32)]| {
            let mut r = controller_with(500_000, overrides);
            let key = r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            (key, r.bootstrap_step(false, HINT, 1e5))
        };
        let (calibrated_key, calibrated_inter) = first_two(&[]);
        let calibration = RateModel::QP.bootstrap_bits_per_pixel as f32;
        // The calibration's own value as the parameter plans the same key.
        assert_eq!(
            first_two(&[("rate.first_key_bits_per_pixel", calibration)]).0,
            calibrated_key
        );
        // A lower prior (a codec whose keys code in fewer bits) plans a finer first key
        // and leaves the first inter frame's bootstrap alone.
        let (lower_key, lower_inter) =
            first_two(&[("rate.first_key_bits_per_pixel", calibration * 0.6)]);
        assert!(lower_key < calibrated_key);
        assert_eq!(lower_inter, calibrated_inter);
    }
    #[test]
    fn tracks_budget_scene_spikes_and_bounded_quantizer_changes() {
        let mut r = controller(500_000);
        let mut previous = [None, None];
        let mut bits = 0u64;
        for i in 0..300 {
            let key = i % 30 == 0;
            let multiplier = if i >= 150 { 3. } else { 1. };
            let hint = Complexity {
                spatial: HINT.spatial * multiplier,
                temporal: HINT.temporal * multiplier,
                ..HINT
            };
            let q = r.select(key, i, hint, LayerPosition::FLAT, &LayerShare::WHOLE);
            let class = usize::from(key);
            if !key && let Some(old) = previous[class] {
                assert!(q.abs_diff(old) <= 4);
            }
            previous[class] = Some(q);
            let step = 2f64.powf(f64::from(q) / 6.);
            let reference = 2f64.powf(32. / 6.);
            let actual = (500_000. / 30.
                * (reference / step).powf(1.1)
                * multiplier
                * if key { 4. } else { 1. }) as u64;
            r.feedback(actual);
            if i >= 210 {
                bits += actual;
            }
        }
        let rate = bits as f64 / 3.;
        assert!((rate / 500_000. - 1.).abs() < 0.12, "{rate}");
        assert!(r.stats().buffer_fullness.is_finite());
    }
    /// Inter levels of 120 frames whose hint alternates by `swing` around
    /// HINT, each frame coding exactly as busy as its hint says.
    fn levels_under_alternating_hints(weight: f32, swing: f64) -> Vec<u32> {
        let mut r = controller_with(500_000, &[("rate.level_hint_weight", weight)]);
        (0..120)
            .map(|i| {
                let multiplier = if i % 2 == 0 { swing } else { 1. / swing };
                let hint = Complexity {
                    temporal: HINT.temporal * multiplier,
                    ..HINT
                };
                let q = r.select(i == 0, i, hint, LayerPosition::FLAT, &LayerShare::WHOLE);
                let step = 2f64.powf(f64::from(q) / 6.) / 2f64.powf(32. / 6.);
                r.feedback((500_000. / 30. * multiplier / step.powf(1.1)) as u64);
                q
            })
            .collect()
    }
    #[test]
    fn the_level_follows_the_mean_hint_not_each_frames_noise() {
        let spread = |levels: &[u32]| {
            let tail = &levels[60..];
            tail.iter().max().unwrap() - tail.iter().min().unwrap()
        };
        let own = levels_under_alternating_hints(1., 1.5);
        let mean = levels_under_alternating_hints(0.2, 1.5);
        assert!(spread(&own) >= 2, "{own:?}");
        assert!(spread(&mean) < spread(&own), "{mean:?} vs {own:?}");
    }
    /// The quantizer of the periodic key after 59 inter frames whose
    /// unchanged-block share is `still`, at `rate.key_still_boost` `boost`.
    fn periodic_key_quantizer(boost: f32, still: f64) -> u32 {
        let mut r = controller_with(500_000, &[("rate.key_still_boost", boost)]);
        let hint = Complexity {
            static_fraction: still,
            ..HINT
        };
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(100_000);
        for i in 1..30 {
            r.select(false, i, hint, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.feedback(16_000);
        }
        r.select(true, 30, HINT, LayerPosition::FLAT, &LayerShare::WHOLE)
    }
    #[test]
    fn a_still_scenes_key_is_coded_finer_with_the_still_boost() {
        let plain = periodic_key_quantizer(0., 1.);
        assert!(periodic_key_quantizer(6., 1.) < plain);
        // Moving content (a third of the blocks unchanged) keeps its key.
        assert_eq!(
            periodic_key_quantizer(6., 0.3),
            periodic_key_quantizer(0., 0.3)
        );
    }
    #[test]
    fn a_forced_quantizer_is_coded_as_given_and_never_recoded() {
        let mut r = controller_with(200_000, &[("rate.recode_overflow", 1.)]);
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(40_000);
        r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        let forced = ForcedQuantizer {
            quantizer: 20,
            level: Some(22),
        };
        assert_eq!(r.force(forced), 20);
        assert_eq!(r.recode_quantizer(10_000_000), None);
        assert_eq!(r.inter_level(), Some(22));
        r.feedback(10_000_000);
        r.select(false, 2, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        assert!(r.recode_quantizer(10_000_000).is_some());
    }
    #[test]
    fn peak_headroom_is_physical_and_live_reconfigure_keeps_history() {
        let mut r = controller(500_000);
        r.fullness = -r.settings.capacity;
        r.occupancy = 0.;
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        assert!(r.last_peak <= r.settings.capacity + r.settings.peak / r.fps);
        r.feedback(20_000);
        let old = r.stats();
        r.model[0] = Some(12.);
        let mut cfg = RateControlConfig::new(250_000);
        cfg.buffer_ms = 200;
        r.reconfigure(cfg).unwrap();
        assert_eq!(r.stats().total_bits, old.total_bits);
        assert_eq!(r.stats().frames, old.frames);
        assert_eq!(r.model[0], Some(12.));
        assert_eq!(r.stats().target_bps, 250_000);
        let before = r.stats();
        cfg.target_bps = 0;
        assert!(r.reconfigure(cfg).is_err());
        assert_eq!(r.stats(), before);
    }
    #[test]
    fn key_budget_does_not_drag_following_inter_quantizer() {
        let mut r = controller(500_000);
        r.last_inter_quantizer = Some(40);
        r.current = 20;
        r.model[INTER_MODEL] = Some(
            r.steps[40].powf(r.settings.config.rate_exponent) * r.budget(false) / HINT.temporal,
        );
        let inter = r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        assert!(inter >= 36);
        r.model[KEY_MODEL] =
            Some(r.steps[10].powf(r.settings.config.rate_exponent) * r.budget(true) / HINT.spatial);
        assert!(
            r.select(true, 30, HINT, LayerPosition::FLAT, &LayerShare::WHOLE) <= 11,
            "key budget must not wait for inter-QP ramps"
        );
        assert_eq!(r.last_inter_quantizer, Some(inter));
    }

    /// An inter frame the model prices far past its budget (a fade) codes at
    /// the level it solved for under `rate.level_step_overshoot`, but leaves
    /// the step-limited level for the next frame; without the parameter the
    /// step limit holds.
    #[test]
    fn overshooting_inter_frame_lifts_the_step_limit_for_itself_only() {
        let frame_at_goal = |overrides: &[(&str, f32)]| {
            let mut r = controller_with(500_000, overrides);
            r.last_inter_quantizer = Some(20);
            r.current = 20;
            // A model that, on budget alone, codes the frame at QP 44.
            r.model[INTER_MODEL] = Some(
                r.steps[44].powf(r.settings.config.rate_exponent) * r.budget(false) / HINT.temporal,
            );
            let limited = 20 + r.level_step();
            let q = r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            (q, limited, r.last_inter_quantizer)
        };
        let (held, limited, memory) = frame_at_goal(&[]);
        assert!(
            held <= limited + 1,
            "step limit holds by default: {held} vs {limited}"
        );
        assert_eq!(memory, Some(limited));
        let (lifted, limited, memory) = frame_at_goal(&[("rate.level_step_overshoot", 4.)]);
        assert!(
            lifted >= 40,
            "an overshoot past 4x lifts the limit: {lifted}"
        );
        assert_eq!(
            memory,
            Some(limited),
            "the next frame steps from the limited level"
        );
    }

    #[test]
    fn keys_are_never_coarser_than_the_inter_level_and_its_reuse() {
        // A deep buffer, so the physical allowance does not bind.
        let mut config = RateControlConfig::new(500_000);
        config.buffer_ms = 10_000;
        let mut r = controller(500_000);
        r.reconfigure(config).unwrap();
        // A long repayment phase, so the repayable loan does not bind either.
        r.period = 300;
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(100_000);
        r.last_inter_quantizer = Some(34);
        // A key model that, on budget alone, would code the key at `q`.
        let budget_at = |r: &mut RateController, q: usize| {
            r.model[KEY_MODEL] = Some(
                r.steps[q].powf(r.settings.config.rate_exponent) * r.budget(true) / HINT.spatial,
            );
        };
        budget_at(&mut r, 40);
        assert_eq!(
            r.select(true, 30, HINT, LayerPosition::FLAT, &LayerShare::WHOLE),
            34
        );
        let reused = Complexity {
            key_reuse_offset: -6.,
            ..HINT
        };
        assert_eq!(
            r.select(true, 60, reused, LayerPosition::FLAT, &LayerShare::WHOLE),
            28
        );
        // A budget finer than the level is spent (QP 20, give or take the
        // rounding of the model's step).
        budget_at(&mut r, 20);
        assert!(r.select(true, 90, HINT, LayerPosition::FLAT, &LayerShare::WHOLE) <= 21);
    }

    #[test]
    fn misses_on_unchanged_content_do_not_restart_the_model() {
        let mut r = controller(500_000);
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(100_000);
        // Frames 1, 3 and 5 share a cadence role, so one model slot.
        r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(10_000);
        let settled = r.model[r.current_slot].unwrap();
        // Same hint, a 10x miss: smoothed, not replaced.
        r.select(false, 3, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        let slot = r.current_slot;
        r.feedback(100_000);
        let after = r.model[slot].unwrap();
        assert!(after < settled * 4., "{settled} -> {after}");
        // A changed hint with a large miss is a scene change: replaced.
        let busy = Complexity {
            temporal: HINT.temporal * 3.,
            ..HINT
        };
        r.select(false, 5, busy, LayerPosition::FLAT, &LayerShare::WHOLE);
        let slot = r.current_slot;
        let before = r.model[slot];
        r.feedback(1_000_000);
        assert!(r.model[slot] > before.map(|m| m * 4.));
    }

    #[test]
    fn a_still_scene_key_repays_over_the_still_horizon() {
        let still = Complexity {
            static_fraction: 0.95,
            ..HINT
        };
        let half = Complexity {
            static_fraction: 0.7,
            ..HINT
        };
        let plan = |overrides: &[(&str, f32)], hint: Complexity| {
            let mut r = controller_with(500_000, overrides);
            r.period = 600;
            r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.feedback(10_000);
            for i in 1..300 {
                r.select(false, i, hint, LayerPosition::FLAT, &LayerShare::WHOLE);
                r.feedback(1_000);
            }
            r.select(true, 300, hint, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.repay_frames()
        };
        // Default (still horizon 0): every key repays over rate.key_repay_seconds.
        assert_eq!(plan(&[], still), 150);
        let longer = [("rate.key_repay_still_seconds", 10.)];
        // The first key has no history: the moving-scene horizon until a
        // second of inter frames is in.
        let mut first = controller_with(500_000, &longer);
        first.period = 600;
        first.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        assert_eq!(first.repay_frames(), 150);
        // A still scene's later key takes the still horizon; half-way between
        // `still_from` (0.5) and `still_full` (0.9), half of the extra time.
        assert_eq!(plan(&longer, still), 300);
        assert!((224..=226).contains(&plan(&longer, half))); // 225 up to rounding
        assert_eq!(plan(&longer, HINT), 150);
    }

    #[test]
    fn a_still_scene_replans_its_first_key_and_repays_it_in_full() {
        let still = Complexity {
            static_fraction: 0.95,
            ..HINT
        };
        let run = |overrides: &[(&str, f32)], hint: Complexity| {
            let mut r = controller_with(500_000, overrides);
            r.period = 900;
            let key = r.loan_inter_budget() * 8.;
            r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.feedback(key.round() as u64);
            let mut debts = Vec::new();
            for i in 1..400 {
                r.select(false, i, hint, LayerPosition::FLAT, &LayerShare::WHOLE);
                r.feedback(r.inter_budget().round() as u64);
                debts.push(r.scheduled_key_debt);
            }
            (r.repay_frames(), debts)
        };
        let (moving, _) = run(&[("rate.key_repay_still_seconds", 10.)], HINT);
        assert_eq!(moving, 150);
        let (frames, debts) = run(&[("rate.key_repay_still_seconds", 10.)], still);
        assert_eq!(frames, 300);
        // Still owed half-way through the longer phase, repaid at its end.
        assert!(debts[200] > 0.);
        assert!(debts[310] < 1.);
        // Without a still horizon the first key is never re-planned.
        assert_eq!(run(&[], still).0, 150);
    }

    #[test]
    fn an_infinite_key_period_repays_the_key_within_the_horizon() {
        let mut r = controller(500_000);
        r.period = u32::MAX;
        let horizon = r.repay_frames();
        assert_eq!(horizon, 150); // rate.key_repay_seconds 5 at 30 fps
        let key = r.loan_inter_budget() * 8.;
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(key.round() as u64);
        assert!(r.scheduled_key_debt > r.uniform_budget() * 5.);
        for i in 1..u64::from(horizon) {
            let p = r.inter_budget();
            r.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.feedback(p.round() as u64);
        }
        assert!(r.scheduled_key_debt < 1.);
        // After the phase, inter frames get the uniform budget again.
        assert!((r.inter_budget() / r.uniform_budget() - 1.).abs() < 1e-9);
    }

    #[test]
    fn the_first_key_gets_a_larger_budget_by_default() {
        let r = RateController::new(
            RateControlConfig::new(500_000),
            RateModel::QP,
            FrameRate { num: 30, den: 1 },
            30,
            32,
            (0..=51).map(|q| 2f64.powf(f64::from(q) / 6.)).collect(),
            640 * 360,
            &RateParams::default(),
            crate::LayerParams::default().rate_control_ladder(1),
        )
        .unwrap();
        assert!((r.first_key_boost / r.settings.config.keyframe_boost - 2.5).abs() < 1e-9);
    }

    #[test]
    fn startup_camera_motion_caps_only_the_first_key() {
        // A binary fraction, exact as the f32 param.
        let cap = 0.25;
        let mut still = controller_with(
            500_000,
            &[
                ("rate.first_key_lookahead", cap as f32),
                ("rate.key_cap_frames_first", 0.),
            ],
        );
        let mut moving = controller_with(
            500_000,
            &[
                ("rate.first_key_lookahead", cap as f32),
                ("rate.key_cap_frames_first", 0.),
            ],
        );
        assert!(still.wants_startup_motion());
        still.observe_startup_scene(STARTUP_CAMERA_MOTION / 2., 0.);
        moving.observe_startup_scene(STARTUP_CAMERA_MOTION * 2., 0.);
        assert!(still.key_bits_cap().is_infinite());
        assert!((moving.key_bits_cap() - cap * moving.settings.capacity).abs() < 1e-6);
        // A later scheduled key starts a GOP of its own, uncapped.
        moving.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        moving.feedback(10_000);
        moving.select(true, 30, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        assert!(moving.key_bits_cap().is_infinite());
    }

    #[test]
    fn a_smaller_first_key_cap_deepens_the_refinement_by_what_it_took() {
        let cut = |cap: f32, reference: f32| {
            controller_with(
                500_000,
                &[
                    ("rate.key_cap_frames_first", cap),
                    ("rate.first_key_refine_cap_ref", reference),
                ],
            )
            .first_key_cut_qp()
        };
        // Off, or a reference no larger than the cap: no extra depth.
        assert_eq!(cut(7., 0.), 0.);
        assert_eq!(cut(12., 12.), 0.);
        // Both caps bind: one QP octave per octave of the key's planned bits.
        let deeper = cut(6., 12.);
        assert!(
            deeper > 0. && deeper <= QP_UNITS_PER_OCTAVE + 1e-9,
            "{deeper}"
        );
        assert!(cut(9., 12.) < deeper);
    }

    #[test]
    fn first_key_cap_eases_in_with_camera_motion() {
        let settings = [
            ("rate.first_key_lookahead", 0.25),
            ("rate.key_cap_buffer", 0.75),
            ("rate.first_key_full_motion", 3.),
            ("rate.first_key_fixed_camera", 1.),
        ];
        let cap_at = |motion: f64, still: f64| {
            let mut c = controller_with(500_000, &settings);
            c.observe_startup_scene(motion, still);
            c.first_key_cap_buffer
        };
        assert_eq!(cap_at(STARTUP_CAMERA_MOTION / 2., 0.), 0.);
        // Halfway from 1 to 3 samples: halfway from 0.75 to 0.25 buffers.
        assert!((cap_at(2., 0.) - 0.5).abs() < 1e-9);
        assert_eq!(cap_at(4., 0.), 0.25);
        // Half a fixed camera lifts it halfway back to the key cap; a wholly
        // unchanged picture leaves only the key cap itself.
        assert!((cap_at(4., 0.9) - 0.5).abs() < 1e-9);
        assert_eq!(cap_at(4., 1.), 0.);
    }

    #[test]
    fn saturation_is_reported_instead_of_fake_padding_or_dropping() {
        let mut cfg = RateControlConfig::new(1000);
        cfg.min_quantizer = Some(51);
        cfg.max_quantizer = Some(51);
        let mut r = RateController::new(
            cfg,
            RateModel::QP,
            FrameRate { num: 30, den: 1 },
            30,
            51,
            (0..=51).map(|q| 2f64.powf(f64::from(q) / 6.)).collect(),
            640 * 360,
            &RateParams::default(),
            crate::LayerParams::default().rate_control_ladder(1),
        )
        .unwrap();
        for i in 0..5 {
            assert_eq!(
                r.select(i == 0, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE),
                51
            );
            r.feedback(100_000);
        }
        assert_eq!(r.stats().frames, 5);
        assert_eq!(r.stats().total_bits, 500_000);
        assert!(r.stats().buffer_overflows > 0);
        assert!(r.stats().target_unreachable_frames > 0);
    }

    #[test]
    fn layered_structure_gives_base_frames_finer_quantizers() {
        let mut r = controller(3_000_000);
        r.ladder = crate::LayerParams::default().rate_control_ladder(3);
        let structure = LayerPosition {
            layer: 0,
            layers: 3,
            position: 0,
            period: 4,
        };
        let positions = structure.cycle();
        r.select(true, 0, HINT, structure, &LayerShare::WHOLE);
        r.feedback(60_000);
        let mut last = Vec::new();
        for i in 1..=40u64 {
            let position = positions[(i % 4) as usize];
            let q = r.select(false, i, HINT, position, &LayerShare::WHOLE);
            r.feedback(if position.layer == 0 { 20_000 } else { 8_000 });
            last.push((position.layer, q));
        }
        let mean = |layer| {
            let qs: Vec<u32> = last[20..]
                .iter()
                .filter(|e| e.0 == layer)
                .map(|e| e.1)
                .collect();
            f64::from(qs.iter().sum::<u32>()) / qs.len() as f64
        };
        assert!(mean(0) < mean(1) && mean(1) < mean(2), "{last:?}");
        assert!(r.model[INTER_MODEL + CadenceRole::Middle.index()].is_some());
    }

    #[test]
    fn a_layered_key_is_planned_against_its_mini_gops_mean_not_t0() {
        let mut r = controller(3_000_000);
        r.ladder = crate::LayerParams::default().rate_control_ladder(3);
        let structure = LayerPosition {
            layer: 0,
            layers: 3,
            position: 0,
            period: 4,
        };
        // T0 0, T1 +6, T2 +9.09 QP (0.35 / 0.7 / 1): a mean of 6.05 over T0 T2 T1 T2.
        let mean = r.level_mean_offset(structure);
        assert!((mean - 6.05).abs() < 0.01, "{mean}");
        assert_eq!(r.level_mean_offset(LayerPosition::FLAT), 0.);
        r.last_inter_quantizer = Some(30);
        let coarse_budget = r.steps[51];
        let flat = r.key_step(coarse_budget, 0., 1.);
        r.last_level_mean_offset = mean;
        assert_eq!(r.key_step(coarse_budget, 0., 1.), flat);
        r.key_level_mean = 1.;
        let layered = r.key_step(coarse_budget, 0., 1.);
        assert!(
            (layered / flat - step_ratio(mean)).abs() < 1e-9,
            "{flat} {layered}"
        );
    }

    #[test]
    fn key_quality_match_plans_a_key_at_its_inter_frames_quality() {
        let mut r = controller(300_000);
        let level = r.steps[40];
        assert_eq!(r.quality_matched_ratio(level), 1., "nothing measured");
        // The last key at step 20 coded MSE 64; its inter frames since
        // reach a quarter of that (6.02 dB): a key at step 10 would match.
        r.last_key_step = Some(20.);
        r.key_quality.observe(true, 64.);
        r.key_quality.observe(false, 16.);
        let bound = (-10. * 4f64.log10() / DB_PER_STEP_OCTAVE).exp2();
        let matched = 20. * bound;
        assert!((r.quality_matched_ratio(18.) - matched / 18.).abs() < 1e-9);
        // Only ever finer: an inter level already finer is kept.
        assert_eq!(r.quality_matched_ratio(5.), 1.);
        // Never further from the level than the gain: a level far coarser
        // than the last key moves by the gain alone.
        assert!((r.quality_matched_ratio(400.) - bound).abs() < 1e-9);
        // Inter frames below the key: no move.
        r.key_quality.observe(true, 16.);
        r.key_quality.observe(false, 64.);
        assert_eq!(r.quality_matched_ratio(18.), 1.);
        // On a still picture the unchanged blocks hold the inter frames'
        // quality whatever the level: their share of the key matches it in
        // full, also where it stands below the last key (step 20 made
        // 6.02 dB coarser: 40).
        r.still_share = 0.5;
        assert!((r.quality_matched_ratio(160.) - (40f64 / 160.).sqrt()).abs() < 1e-3);
        assert_eq!(r.quality_matched_ratio(30.), 1.);
        r.key_quality.observe(true, 64.);
        r.key_quality.observe(false, 16.);
        let coded = bound;
        assert!((r.quality_matched_ratio(400.) - (coded * 10. / 400.).sqrt()).abs() < 1e-3);
        r.still_share = 0.;
        r.key_quality.observe(true, 64.);
        r.key_quality.observe(false, 16.);
        // Off, the key's level step is the inter level's.
        r.last_key_step = Some(r.steps[40]);
        r.last_inter_quantizer = Some(40);
        let coarse_budget = r.steps[51];
        r.key_quality_match = 0.;
        let off = r.key_step(coarse_budget, 0., 1.);
        r.key_quality_match = 1.;
        let on = r.key_step(coarse_budget, 0., 1.);
        assert!(on < off, "{on} {off}");
    }

    #[test]
    fn frame_intervals_budget_by_time() {
        let mut r = controller(300_000);
        let nominal = r.uniform_budget();
        assert!((nominal - 10_000.).abs() < 1e-9);
        // A frame covering two nominal intervals (half rate, or one dropped
        // camera frame) gets twice the budget and drains twice the buffer.
        r.set_frame_interval(Some(2. / 30.));
        assert!((r.uniform_budget() - 2. * nominal).abs() < 1e-6);
        r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(20_000);
        assert!((r.stats().actual_bps - 300_000.).abs() < 1e-6);
        r.set_frame_interval(None);
        assert_eq!(r.uniform_budget().to_bits(), nominal.to_bits());
    }

    #[test]
    fn drops_only_when_the_maximum_quantizer_overflows() {
        let mut cfg = RateControlConfig::new(30_000);
        cfg.peak_bps = Some(30_000);
        let mut r = controller(30_000);
        r.reconfigure(cfg).unwrap();
        r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(200_000); // far above the 1000-bit drain, even at max QP
        assert!(!r.should_drop(0), "frame dropping is off by default");
        cfg.frame_drop = true;
        r.reconfigure(cfg).unwrap();
        assert!(r.should_drop(0));
        let occupancy = r.occupancy;
        r.drop_frame();
        assert!((occupancy - r.occupancy - 1_000.).abs() < 1e-6);
        assert_eq!((r.stats().dropped_frames, r.stats().frames), (1, 1));
    }

    #[test]
    fn drops_hold_the_target_rate_bucket_under_a_higher_peak() {
        let mut cfg = RateControlConfig::new(30_000);
        cfg.frame_drop = true; // default peak: twice the target
        let mut r = controller(30_000);
        r.reconfigure(cfg).unwrap();
        r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(1_500); // 1.5x the target per frame, under the peak
        let mut index = 2;
        while !r.should_drop(0) {
            r.select(false, index, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.feedback(1_500);
            index += 1;
            assert!(index < 100, "never dropped");
        }
        assert_eq!(
            r.stats().buffer_overflows,
            0,
            "the peak bucket never filled"
        );
    }

    #[test]
    fn the_inter_ceiling_recodes_bursts_but_not_the_key() {
        let mut r = controller_with(
            300_000,
            &[
                ("rate.recode_overflow", 1.4),
                ("rate.recode_overflow_inter", 1.1),
                ("rate.startup_temporal_ref", 0.),
            ],
        );
        // A long repayment phase, so the key's loan leaves the inter frames
        // most of their budget.
        r.period = 300;
        let capacity = r.settings.capacity;
        // A key at 1.2 buffers stays (only the 1.4 ceiling applies to keys).
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        assert_eq!(r.recode_quantizer((1.2 * capacity) as u64), None);
        r.feedback((1.2 * capacity) as u64);
        // The next inter frame may still take its drain, above the ceiling.
        r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        assert!(r.strict_room(false) >= r.uniform_budget());
        assert_eq!(r.recode_quantizer(r.uniform_budget() as u64), None);
        // A burst past 1.1 buffers is re-coded coarser.
        let q = r.current;
        let recoded = r.recode_quantizer((0.5 * capacity) as u64);
        assert!(recoded.is_some_and(|coarser| coarser > q));
    }
    #[test]
    fn a_second_recode_at_a_repeated_step_is_not_sent_to_the_largest_quantizer() {
        let mut r = controller_with(
            300_000,
            &[
                ("rate.recode_overflow", 1.4),
                ("rate.recode_overflow_inter", 1.1),
                ("rate.startup_temporal_ref", 0.),
            ],
        );
        r.period = 300;
        let capacity = r.settings.capacity;
        // A key at 1.2 buffers; then a burst half again past the inter frame's room.
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback((1.2 * capacity) as u64);
        r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        // Planned mid-range, so that both re-codes have coarser quantizers to go to.
        r.current = 20;
        let burst = (1.5 * r.strict_room(false)) as u64;
        let first = r.recode_quantizer(burst).expect("a burst is re-coded");
        // A step table that repeats the first re-code's step (as AV1's DC table does at low
        // qindex), and a second coding of the same size: no slope is measured.
        let (_, trial_bits) = r.coding.trial.expect("the first coding is the trial");
        let repeated = r.steps[first as usize - 1];
        for step in &mut r.steps[first as usize..=first as usize + 1] {
            *step = repeated;
        }
        r.coding.trial = Some((repeated, trial_bits));
        let second = r
            .recode_quantizer(burst)
            .expect("still over: re-coded again");
        assert!(second < r.settings.max, "{second}");
    }
    #[test]
    fn a_burst_just_before_a_key_is_recoded_to_keep_the_keys_room() {
        let mut r = controller_with(
            300_000,
            &[("rate.key_reserve", 1.), ("rate.startup_temporal_ref", 0.)],
        );
        r.period = 30;
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(r.uniform_budget() as u64);
        // Far from the key the reserve leaves a burst alone.
        r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        assert_eq!(r.recode_quantizer((0.9 * r.settings.capacity) as u64), None);
        r.feedback(r.uniform_budget() as u64);
        for index in 2..26 {
            r.select(false, index, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.feedback(r.uniform_budget() as u64);
        }
        // Four frames before the key, 0.9 buffers would leave the key less
        // than its empty-buffer room: re-coded. The room is the peak
        // bucket's now plus four drains, less the key's empty-buffer room.
        r.select(false, 26, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        let room = r.strict_room(false);
        let drain = r.settings.peak / r.frame_fps;
        let peak_room = drain + r.settings.capacity - r.occupancy;
        let expected = peak_room + 4. * drain - r.empty_key_allowance();
        assert!((room - expected.max(r.channel_drain())).abs() < 1.);
        assert!(room < 0.9 * r.settings.capacity);
        let q = r.current;
        let recoded = r.recode_quantizer((0.9 * r.settings.capacity) as u64);
        assert!(recoded.is_some_and(|coarser| coarser > q));
        // Off, the same burst stays.
        r.key_reserve = 0.;
        r.current = q;
        r.coding = FrameCoding::default();
        assert_eq!(r.recode_quantizer((0.9 * r.settings.capacity) as u64), None);
    }
    #[test]
    fn exhausted_refinement_stops_the_level_getting_finer() {
        let mut r = controller_with(
            300_000,
            &[
                ("rate.min_refinement_gain", 0.1),
                ("rate.level_step_scale", 1.),
            ],
        );
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(20_000);
        let mut previous = None;
        for i in 1..120 {
            r.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            // Nearly free inter frames whose quality never changes.
            r.feedback(50);
            r.observe_distortion(10.);
            let level = r.last_inter_quantizer;
            if r.refinement.exhausted() {
                assert!(level >= previous, "frame {i}: {level:?} < {previous:?}");
            }
            previous = level;
        }
        assert!(r.refinement.exhausted());
    }

    #[test]
    fn capped_underspend_is_banked_for_at_most_one_buffer() {
        let mut r = controller_with(300_000, &[("rate.max_quality_qp", 30.)]);
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(20_000);
        for i in 1..300 {
            r.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.feedback(50);
        }
        let limit = r.settings.capacity / 2. + r.scheduled_key_debt - r.settings.capacity;
        assert!(r.fullness >= limit - 1e-6, "{} < {limit}", r.fullness);
    }

    #[test]
    fn no_frame_is_finer_than_the_max_quality_qp() {
        // HEVC steps: H.264 QP 24 is quantizer 24 here.
        let mut r = controller_with(3_000_000, &[("rate.max_quality_qp", 24.)]);
        assert!(r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE) >= 24);
        r.feedback(1_000);
        for i in 1..30 {
            assert!(r.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE) >= 24);
            r.feedback(100);
        }
    }

    #[test]
    fn debit_term_repays_a_lasting_overshoot() {
        // Every inter frame comes in 10% over its budget: the proportional
        // correction alone settles at a positive debt (the stream stays
        // above the target line); with the debit term the excess returns
        // to about zero.
        let run = |debit: f32| {
            let mut r = controller_with(300_000, &[("rate.debit", debit)]);
            r.period = 300;
            r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.feedback((r.loan_inter_budget() * r.loan_boost).round() as u64);
            for i in 1..900 {
                r.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
                r.feedback((r.last_budget * 1.1).round() as u64);
            }
            r.excess() / r.settings.capacity
        };
        let proportional = run(0.);
        let debit = run(1.);
        assert!(proportional > 0.05, "{proportional}");
        assert!(debit.abs() < 0.01, "{debit}");
    }

    #[test]
    fn debit_term_banks_little_undershoot() {
        let mut r = controller_with(300_000, &[("rate.debit", 1.), ("rate.debit_credit", 0.25)]);
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(20_000);
        for i in 1..300 {
            r.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.feedback(50);
        }
        assert!(r.excess() >= -0.25 * r.settings.capacity - 1e-6);
        assert!(r.budget(false) <= r.inter_budget() * 1.25 + 1e-6);
    }

    #[test]
    fn debit_credit_follows_a_reconfigured_buffer() {
        let mut r = controller_with(300_000, &[("rate.debit", 1.), ("rate.debit_credit", 0.25)]);
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(20_000);
        r.reconfigure(RateControlConfig::new(100_000)).unwrap();
        for i in 1..300 {
            r.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.feedback(50);
        }
        // A quarter of the new (smaller) buffer, not of the old one.
        assert!(r.excess() >= -0.25 * r.settings.capacity - 1e-6);
    }

    #[test]
    fn a_refined_frames_extra_is_repaid_by_the_frames_after_it() {
        let mut r = controller_with(300_000, &[("rate.startup_temporal_ref", 0.)]);
        r.period = 30;
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(r.uniform_budget() as u64 * 4);
        r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.last_refine_applied = true;
        r.feedback(r.uniform_budget() as u64 * 6);
        // The loan left, spread evenly over the phase's frames still to code.
        let frames = f64::from(r.repay_frames() - r.frames_since_key);
        let repayment = r.uniform_budget() - r.loan_inter_budget();
        assert!(
            (repayment * frames - r.scheduled_key_debt).abs() < 1e-6 * r.scheduled_key_debt,
            "{repayment} x {frames} against {}",
            r.scheduled_key_debt
        );
    }

    #[test]
    fn short_window_bounds_inter_frames_and_exempts_keys() {
        let mut r = controller_with(
            300_000,
            &[("rate.window_seconds", 1.), ("rate.window_tolerance", 0.1)],
        );
        r.period = 300;
        let drain = r.uniform_budget();
        // A key of most of a buffer leaves the frames after it their whole
        // window: its excess is a loan, not window spend.
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        assert!(r.recode_quantizer(250_000).is_none());
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(250_000);
        let room = r.strict_room(false);
        assert!((room - (330_000. - drain)).abs() < 1., "{room}");
        // An inter frame of half a buffer then leaves the next ones the
        // rest of the window's allowance.
        r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        assert!(r.budget(false) <= room);
        assert!(r.current == r.settings.max || r.recode_quantizer(340_000).is_some());
        r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(150_000);
        let room = r.strict_room(false);
        assert!((room - (330_000. - drain - 150_000.)).abs() < 1., "{room}");
    }

    #[test]
    fn cross_layer_reallocated_bits_preserve_period_ledger_room() {
        let mut lower = controller_with(100_000, &[("rate.period_ceiling", 1.)]);
        let mut upper = controller_with(400_000, &[("rate.period_ceiling", 1.)]);
        lower.period = 60;
        upper.period = 60;
        lower.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        lower.feedback(3_000);
        upper.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        upper.feedback(12_000);
        for i in 1..59 {
            lower.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            lower.feedback(333);
            lower.forfeit_unspent_inter_bits(3_000.);
            let share = LayerShare {
                reallocated_bits: 3_000.,
                ..LayerShare::WHOLE
            };
            upper.select(false, i, HINT, LayerPosition::FLAT, &share);
            upper.feedback(13_333 + 3_000);
        }
        // On frame 59 (1 frame left in the 2 s period), upper spent its exact
        // 400 kbps target plus the 3 kbit/frame forfeited by lower, so its
        // cross-layer-adjusted ledger debt is ~0 rather than +174 kbit.
        let share = LayerShare {
            reallocated_bits: 3_000.,
            ..LayerShare::WHOLE
        };
        upper.select(false, 59, HINT, LayerPosition::FLAT, &share);
        let room = upper.ledger_room(false);
        assert!(room > 12_000., "expected uncrushed ledger room, got {room}");
    }

    /// The first-key cap and causal R2 refinement on (their defaults are off at the
    /// 11-23 baseline).
    const R2_ON: &[(&str, f32)] = &[
        ("rate.key_cap_frames_first", 12.0),
        ("rate.first_key_keep_loan", 1.0),
        ("rate.first_key_refine_qp", 9.0),
        ("rate.first_key_refine_frame", 2.0),
        ("rate.first_key_refine_mv_shoulder", 1.0),
        ("rate.first_key_refine_cam_shoulder", 1.0),
        ("rate.first_key_refine_cam_scale", 2.0),
        ("rate.first_key_cold_learn_damp", 0.7),
        ("rate.first_key_refine_inter_8x8", 1.0),
        ("rate.first_key_refine_rd_split", 1.0),
        ("rate.first_key_refine_lambda_scale", 0.7),
    ];

    #[test]
    fn r2_respects_spatial_min_inter_quantizer_and_skips_recode_learning() {
        let mut r = controller_with(500_000, R2_ON);
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(120_000);
        r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(15_000);
        let model_before_r2 = r.model;

        // Spatial layer floor above the refined target must not be bypassed.
        let share = LayerShare {
            min_inter_quantizer: Some(36),
            ..LayerShare::WHOLE
        };
        let q2 = r.select(false, 2, HINT, LayerPosition::FLAT, &share);
        assert!(q2 >= 36);
        if r.first_key_mc_block_refine(q2).is_some() {
            let shifted = r.apply_first_key_mc_frame_shift(9.0);
            assert!(shifted >= 36, "R2 bypassed min_inter_quantizer: {shifted}");
        }

        // Discarded overflow recode of an R2 frame must not train the inter model.
        let mut r2 = controller_with(500_000, R2_ON);
        r2.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r2.feedback(120_000);
        r2.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r2.feedback(15_000);
        let model_before = r2.model;
        let q = r2.select(false, 2, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        assert!(r2.first_key_mc_block_refine(q).is_some());
        r2.apply_first_key_mc_frame_shift(6.0);
        r2.record_external_recode(q + 4, 400_000);
        assert_eq!(r2.model, model_before, "R2 recode polluted inter model");
        r2.feedback(100_000);
        assert_eq!(r2.model, model_before, "R2 feedback polluted inter model");
        let _ = model_before_r2;
    }

    #[test]
    fn startup_temporal_ref_scales_high_motion_f1_upward_only() {
        let low = Complexity {
            spatial: 400_000.,
            temporal: 40_000., // t/s = 0.10 <= 0.18
            ..HINT
        };
        let high = Complexity {
            spatial: 400_000.,
            temporal: 200_000., // t/s = 0.50 > 0.18
            ..HINT
        };
        let mut base_low = controller_with(500_000, &[("rate.startup_temporal_ref", 0.)]);
        let mut tref_low = controller_with(500_000, &[("rate.startup_temporal_ref", 0.18)]);
        for r in [&mut base_low, &mut tref_low] {
            r.select(true, 0, low, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.feedback(120_000);
        }
        assert_eq!(
            base_low.select(false, 1, low, LayerPosition::FLAT, &LayerShare::WHOLE),
            tref_low.select(false, 1, low, LayerPosition::FLAT, &LayerShare::WHOLE),
            "low t/s must be unchanged"
        );

        let mut base_hi = controller_with(500_000, &[("rate.startup_temporal_ref", 0.)]);
        let mut tref_hi = controller_with(500_000, &[("rate.startup_temporal_ref", 0.18)]);
        for r in [&mut base_hi, &mut tref_hi] {
            r.select(true, 0, high, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.feedback(120_000);
        }
        let q_base = base_hi.select(false, 1, high, LayerPosition::FLAT, &LayerShare::WHOLE);
        let q_tref = tref_hi.select(false, 1, high, LayerPosition::FLAT, &LayerShare::WHOLE);
        assert!(
            q_tref > q_base,
            "high t/s must start coarser: {q_tref} vs {q_base}"
        );
    }

    #[test]
    fn periodic_key_cap_lifts_on_fixed_camera() {
        let mut r = controller_with(
            500_000,
            &[
                ("rate.key_cap_buffer", 0.4),
                ("rate.key_cap_buffer_first", 1.0),
                ("rate.key_cap_buffer_still", 1.0),
            ],
        );
        // Frame 0 uses key_cap_buffer_first (1.0), unaffected by periodic cap.
        assert!((r.key_cap_buffer() - 1.0).abs() < 1e-6);
        r.stats.frames = 100;
        r.still_frames = 100;
        // Moving / crowd scene (still_share <= 0.80) keeps the tight 0.40 cap.
        r.still_share = 0.50;
        assert!((r.key_cap_buffer() - 0.4).abs() < 1e-6);
        r.still_share = 0.80;
        assert!((r.key_cap_buffer() - 0.4).abs() < 1e-6);
        // Seated talking head (still_share = 0.85 -> fixed_camera = 0.25) lifts to 0.55.
        r.still_share = 0.85;
        assert!((r.key_cap_buffer() - 0.55).abs() < 1e-6);
        // Frozen static camera (still_share = 1.0 -> fixed_camera = 1.0) lifts to 1.0.
        r.still_share = 1.0;
        assert!((r.key_cap_buffer() - 1.0).abs() < 1e-6);
    }

    /// A controller with the engine's defaults and `overrides`, at `target`.
    fn engine_controller(target: u64, overrides: &[(&str, f32)]) -> RateController {
        let mut params = crate::ParamOverrides::default();
        for &(name, value) in overrides {
            params.set(name, value);
        }
        RateController::new(
            RateControlConfig::new(target),
            RateModel::QP,
            FrameRate { num: 30, den: 1 },
            30,
            32,
            (0..=51).map(|q| 2f64.powf(f64::from(q) / 6.)).collect(),
            640 * 360,
            &RateParams::from_overrides(&params),
            crate::LayerParams::default().rate_control_ladder(1),
        )
        .unwrap()
    }
    /// Code `frames` frames of a synthetic source (bits inversely
    /// proportional to the quantizer step, keys eight times an inter frame)
    /// with keys at `keys`, acknowledging each frame; per frame, the
    /// quantizer, the planned budget and the bits.
    fn synthetic_run(r: &mut RateController, frames: u64, keys: &[u64]) -> Vec<(u32, f64, u64)> {
        const INTER_BITS_AT_UNIT_STEP: f64 = 1.0e6;
        const KEY_TO_INTER: f64 = 8.;
        (0..frames)
            .map(|i| {
                let key = keys.contains(&i);
                let q = r.select(key, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
                let planned = r.last_budget;
                let scale = if key { KEY_TO_INTER } else { 1. };
                let bits = (INTER_BITS_AT_UNIT_STEP * scale / r.steps[q as usize]).round() as u64;
                r.feedback(bits);
                r.acknowledge_frame(i);
                (q, planned, bits)
            })
            .collect()
    }
    #[test]
    fn loss_aware_without_loss_codes_as_off() {
        let keys = [0, 300, 301, 450];
        let off = synthetic_run(&mut engine_controller(1_000_000, &[]), 600, &keys);
        let mut on = engine_controller(1_000_000, &[("rate.loss_aware", 1.)]);
        let on = synthetic_run(&mut on, 600, &keys);
        assert_eq!(off, on);
    }
    #[test]
    fn loss_aware_caps_keys_and_holds_the_rate_over_a_long_run() {
        const TARGET: u64 = 1_000_000;
        const FRAMES: u64 = 900;
        let keys = [0, 450];
        let mut off = engine_controller(TARGET, &[]);
        let off_bits: u64 = synthetic_run(&mut off, FRAMES, &keys)
            .iter()
            .map(|f| f.2)
            .sum();
        let mut on = engine_controller(TARGET, &[("rate.loss_aware", 1.), ("rate.loss_rate", 0.1)]);
        let run = synthetic_run(&mut on, FRAMES, &keys);
        let cap = on
            .loss
            .key_cap_bits(on.uniform_budget())
            .expect("capped at 10% loss");
        for &k in &keys {
            assert!(
                run[k as usize].1 <= cap + 1.,
                "key {k} planned {} over {cap}",
                run[k as usize].1
            );
        }
        let on_bits: u64 = run.iter().map(|f| f.2).sum();
        let seconds = FRAMES as f64 / 30.;
        let on_kbps = on_bits as f64 / seconds / 1000.;
        let off_kbps = off_bits as f64 / seconds / 1000.;
        // The capped keys' savings are spent, not lost; nothing is overspent.
        assert!(on_kbps <= TARGET as f64 / 1000. * 1.02, "{on_kbps} kbps");
        assert!(
            (on_kbps / off_kbps - 1.).abs() < 0.03,
            "{on_kbps} vs {off_kbps} kbps"
        );
        // The key loans are repaid by the end of the run.
        assert!(
            on.scheduled_key_debt < on.uniform_budget(),
            "{}",
            on.scheduled_key_debt
        );
    }
}
