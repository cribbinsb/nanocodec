//! Low-delay frame-level rate control: actual packet feedback and a virtual VBV.
//!
//! No padding, frame dropping, lookahead or re-encoding is performed. Bounds and
//! scene cuts can make a requested rate unattainable; counters expose that fact.
use crate::{Codec, FrameRate};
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
}
impl RateControlConfig {
    /// Construct a practical500ms low-delay target; all settings remain adjustable.
    #[must_use]
    pub const fn new(target_bps: u64) -> Self {
        Self {
            target_bps,
            peak_bps: None,
            buffer_ms: 500,
            min_quantizer: None,
            max_quantizer: None,
            max_step: None,
            keyframe_boost: 8.,
            model_smoothing: 0.25,
            scene_change_ratio: 3.,
            rate_exponent: 1.1,
            initial_key_complexity: 8.,
            initial_bits_per_pixel: None,
        }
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
    fn new(config: RateControlConfig, codec: Codec) -> Result<Self, RateControlError> {
        let (lo, hi, step) = match codec {
            Codec::Av1 => (1, 255, 20),
            _ => (0, 51, 4),
        };
        let min = config.min_quantizer.unwrap_or(lo);
        let max = config.max_quantizer.unwrap_or(hi);
        let step = config.max_step.unwrap_or(step);
        if config.target_bps == 0 || config.target_bps > 100_000_000_000 {
            return Err(RateControlError("target bitrate outside1..100Gbps"));
        }
        if config.buffer_ms == 0 || config.buffer_ms > 60_000 {
            return Err(RateControlError("buffer duration outside1..60000ms"));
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
        let peak = config
            .peak_bps
            .unwrap_or(config.target_bps.saturating_mul(2));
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
}
/// Same-frame preanalysis hints. No additional pixel pass is needed.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Complexity {
    pub spatial: f64,
    pub temporal: f64,
}
impl Complexity {
    pub fn from_preanalysis(pre: Option<&nc_analysis::preanalysis::PreAnalysis>) -> Self {
        pre.map_or(
            Self {
                spatial: 1.,
                temporal: 1.,
            },
            |pre| {
                pre.blocks.cells().iter().fold(
                    Self {
                        spatial: 0.,
                        temporal: 0.,
                    },
                    |mut sum, b| {
                        sum.spatial += 1. + f64::from(b.sum_sq_dev).sqrt();
                        sum.temporal += 1. + f64::from(b.sad_prev.unwrap_or(0)).sqrt();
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
#[derive(Debug)]
pub(crate) struct RateController {
    settings: Settings,
    codec: Codec,
    fps: f64,
    period: u32,
    steps: Vec<f64>,
    pixels: f64,
    current: u32,
    last_inter_quantizer: Option<u32>,
    seed: u32,
    model: [Option<f64>; 2],
    fullness: f64,
    occupancy: f64,
    last_hint: f64,
    last_budget: f64,
    last_peak: f64,
    last_key: bool,
    last_predicted: f64,
    stats: RateControlStats,
}
impl RateController {
    pub fn new(
        config: RateControlConfig,
        codec: Codec,
        rate: FrameRate,
        period: u32,
        seed: u32,
        steps: Vec<f64>,
        pixels: usize,
    ) -> Result<Self, RateControlError> {
        let s = Settings::new(config, codec)?;
        if steps.len() <= s.max as usize || steps.iter().any(|v| !v.is_finite() || *v <= 0.) {
            return Err(RateControlError("invalid backend quantizer steps"));
        }
        let q = seed.clamp(s.min, s.max);
        Ok(Self {
            settings: s,
            codec,
            fps: f64::from(rate.num) / f64::from(rate.den),
            period,
            steps,
            pixels: pixels as f64,
            current: q,
            last_inter_quantizer: None,
            seed: q,
            model: [None, None],
            fullness: s.capacity / 2.,
            occupancy: 0.,
            last_hint: 1.,
            last_budget: 1.,
            last_peak: 1.,
            last_key: false,
            last_predicted: 1.,
            stats: RateControlStats {
                current_quantizer: q,
                buffer_fullness: 0.,
                actual_bps: 0.,
                total_bits: 0,
                frames: 0,
                target_bps: config.target_bps,
                buffer_overflows: 0,
                max_frame_bits: 0,
                peak_overflows: 0,
                target_unreachable_frames: 0,
            },
        })
    }
    pub fn reconfigure(&mut self, config: RateControlConfig) -> Result<(), RateControlError> {
        let s = Settings::new(config, self.codec)?;
        if self.steps.len() <= s.max as usize {
            return Err(RateControlError("quantizer table too short"));
        }
        let debt = self.fullness - self.settings.capacity / 2.;
        self.fullness = (s.capacity / 2. + debt).clamp(-s.capacity, 2. * s.capacity);
        if self.occupancy > s.capacity {
            self.stats.buffer_overflows += 1;
        }
        // A smaller modeled VBV clips excess occupancy after counting overflow;
        // it does not claim to preserve bytes already queued by a transport.
        self.occupancy = self.occupancy.min(s.capacity);
        if config.rate_exponent.to_bits() != self.settings.config.rate_exponent.to_bits() {
            self.model = [None, None];
        }
        self.settings = s;
        self.current = self.current.clamp(s.min, s.max);
        self.last_inter_quantizer = self.last_inter_quantizer.map(|q| q.clamp(s.min, s.max));
        self.stats.current_quantizer = self.current;
        self.stats.buffer_fullness = (self.occupancy / s.capacity).clamp(0., 1.);
        self.stats.target_bps = config.target_bps;
        Ok(())
    }
    fn quantizer_for(&self, step: f64) -> u32 {
        (self.settings.min..=self.settings.max)
            .find(|&q| self.steps[q as usize] >= step)
            .unwrap_or(self.settings.max)
    }
    fn budget(&self, key: bool) -> f64 {
        let s = self.settings;
        let frames = f64::from(self.period.max(1));
        let p = s.config.target_bps as f64 / self.fps * frames
            / (frames - 1. + s.config.keyframe_boost);
        let scheduled = if key { p * s.config.keyframe_boost } else { p };
        let correction = (1. - (self.fullness - s.capacity / 2.) / s.capacity).clamp(0.25, 2.);
        (scheduled * correction)
            .min(s.peak / self.fps + (s.capacity - self.occupancy))
            .max(1.)
    }
    pub fn select(&mut self, key: bool, _index: u64, hint: Complexity) -> u32 {
        let h = hint.value(key);
        let budget = self.budget(key);
        let class = usize::from(key);
        let exponent = self.settings.config.rate_exponent;
        let step = if let Some(model) = self.model[class] {
            (model * h / budget).powf(1. / exponent)
        } else {
            let activity = (hint.spatial / (self.pixels / 64.).max(1.) / 128.).clamp(0.25, 4.);
            let bpp = self
                .settings
                .config
                .initial_bits_per_pixel
                .unwrap_or(if self.codec == Codec::Av1 { 0.03 } else { 0.08 });
            let reference_bits = self.pixels
                * bpp
                * activity
                * if key {
                    self.settings.config.initial_key_complexity
                } else {
                    1.
                };
            self.steps[self.seed as usize] * (reference_bits / budget).powf(1. / exponent)
        };
        let goal = self.quantizer_for(step);
        // Smooth comparable frames, not the deliberately different I/P budget.
        // Cross-class limits otherwise force a low-QP key's following P frames
        // to overspend for several frames and then visibly over-correct.
        let q = if let Some(previous) = self.last_inter_quantizer.filter(|_| !key) {
            goal.clamp(
                previous.saturating_sub(self.settings.step),
                previous.saturating_add(self.settings.step),
            )
        } else {
            goal
        }
        .clamp(self.settings.min, self.settings.max);
        if !key {
            self.last_inter_quantizer = Some(q);
        }
        self.current = q;
        self.last_hint = h;
        self.last_key = key;
        self.last_budget = budget;
        self.last_peak = self.settings.peak / self.fps + (self.settings.capacity - self.occupancy);
        self.last_predicted =
            self.model[class].map_or(budget, |m| m * h / self.steps[q as usize].powf(exponent));
        q
    }
    pub fn feedback(&mut self, bits: u64) {
        let class = usize::from(self.last_key);
        let value = bits as f64
            * self.steps[self.current as usize].powf(self.settings.config.rate_exponent)
            / self.last_hint;
        let ratio = (bits as f64 / self.last_predicted.max(1.))
            .max(self.last_predicted / bits.max(1) as f64);
        let weight = if ratio > self.settings.config.scene_change_ratio {
            1.
        } else {
            self.settings.config.model_smoothing
        };
        self.model[class] =
            Some(self.model[class].map_or(value, |old| old * (1. - weight) + value * weight));
        self.fullness += bits as f64 - self.settings.config.target_bps as f64 / self.fps;
        self.occupancy += bits as f64 - self.settings.peak / self.fps;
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
        self.fullness = self
            .fullness
            .clamp(-self.settings.capacity, 2. * self.settings.capacity);
        self.stats.frames += 1;
        self.stats.total_bits = self.stats.total_bits.saturating_add(bits);
        self.stats.current_quantizer = self.current;
        self.stats.buffer_fullness = (self.occupancy / self.settings.capacity).clamp(0., 1.);
        self.stats.actual_bps = self.stats.total_bits as f64 * self.fps / self.stats.frames as f64;
        self.stats.max_frame_bits = self.stats.max_frame_bits.max(bits);
    }
    pub const fn stats(&self) -> RateControlStats {
        self.stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn controller(target: u64) -> RateController {
        RateController::new(
            RateControlConfig::new(target),
            Codec::Hevc,
            FrameRate { num: 30, den: 1 },
            30,
            32,
            (0..=51).map(|q| 2f64.powf(f64::from(q) / 6.)).collect(),
            640 * 360,
        )
        .unwrap()
    }
    const HINT: Complexity = Complexity {
        spatial: 460_800.,
        temporal: 460_800.,
    };
    #[test]
    fn first_key_responds_to_target_and_current_complexity() {
        let mut low = controller(100_000);
        let mut high = controller(2_000_000);
        assert!(low.select(true, 0, HINT) > high.select(true, 0, HINT));
        let mut flat = controller(500_000);
        let mut busy = controller(500_000);
        assert!(
            busy.select(
                true,
                0,
                Complexity {
                    spatial: HINT.spatial * 4.,
                    ..HINT
                }
            ) > flat.select(true, 0, HINT)
        );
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
            };
            let q = r.select(key, i, hint);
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
    #[test]
    fn peak_headroom_is_physical_and_live_reconfigure_keeps_history() {
        let mut r = controller(500_000);
        r.fullness = -r.settings.capacity;
        r.occupancy = 0.;
        r.select(true, 0, HINT);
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
        r.model[0] = Some(
            r.steps[40].powf(r.settings.config.rate_exponent) * r.budget(false) / HINT.temporal,
        );
        let inter = r.select(false, 1, HINT);
        assert!(inter >= 36);
        r.model[1] =
            Some(r.steps[10].powf(r.settings.config.rate_exponent) * r.budget(true) / HINT.spatial);
        assert!(
            r.select(true, 30, HINT) <= 11,
            "key budget must not wait for inter-QP ramps"
        );
        assert_eq!(r.last_inter_quantizer, Some(inter));
    }

    #[test]
    fn saturation_is_reported_instead_of_fake_padding_or_dropping() {
        let mut cfg = RateControlConfig::new(1000);
        cfg.min_quantizer = Some(51);
        cfg.max_quantizer = Some(51);
        let mut r = RateController::new(
            cfg,
            Codec::Hevc,
            FrameRate { num: 30, den: 1 },
            30,
            51,
            (0..=51).map(|q| 2f64.powf(f64::from(q) / 6.)).collect(),
            640 * 360,
        )
        .unwrap();
        for i in 0..5 {
            assert_eq!(r.select(i == 0, i, HINT), 51);
            r.feedback(100_000);
        }
        assert_eq!(r.stats().frames, 5);
        assert_eq!(r.stats().total_bits, 500_000);
        assert!(r.stats().buffer_overflows > 0);
        assert!(r.stats().target_unreachable_frames > 0);
    }
}
