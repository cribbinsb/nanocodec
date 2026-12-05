//! Loud stderr warnings when rate control is grossly wrong: a frame coded far
//! from the controller's own prediction (`nc_encoder::RateMisprediction`),
//! and a stream whose rate, its unpaid key loan excluded, lands far from the
//! target. Streams with these must not be judged or used as training data
//! unknowingly, so every line starts with the same marker that the
//! evaluation tools search for (`RATE_WARNING_MARKER`), and
//! `rate.fail_on_misprediction=1` turns any misprediction into a failed run.

use nc_encoder::{EncodedFrame, FrameType, MispredictionSummary, RateControlStats};

/// The prefix of every warning line; evaluation tools match it verbatim
/// (`eval/nceval/rate_warnings.py`).
pub(super) const RATE_WARNING_MARKER: &str = "nanocodec: RATE CONTROL";
/// Per-frame lines printed before the rest are left to the summary.
const MAX_FRAME_LINES: u32 = 20;
/// A stream spending more than this share of its target (key loan still
/// owed excluded) overshoots its ceiling.
const RATE_OVERSHOOT: f64 = 1.05;
/// A stream spending less than this share of its target undershoots it
/// beyond the controller's deliberate margin (`rate.debit_margin`) and the
/// quality cap's usual savings.
const RATE_UNDERSHOOT: f64 = 0.90;

/// The per-frame warnings of one encode.
pub(super) struct RateWarnings {
    lines: u32,
    fullness_before: f64,
    /// The target in force summed over the input frames, and their count:
    /// the stream's mean target when the rate changed mid-stream.
    target_sum: f64,
    frames: u32,
}

impl RateWarnings {
    pub(super) const fn new() -> Self {
        Self {
            lines: 0,
            fullness_before: 0.,
            target_sum: 0.,
            frames: 0,
        }
    }

    /// Warn about input frame `index` (just encoded; `coded` when it was
    /// sent) when rate control mispredicted it; `stats` is the controller's
    /// state after it.
    pub(super) fn frame(
        &mut self,
        (index, coded): (u32, bool),
        frame: &EncodedFrame,
        stats: Option<&RateControlStats>,
    ) {
        if let Some(stats) = stats {
            self.target_sum += stats.target_bps as f64;
            self.frames += 1;
        }
        if !coded {
            return;
        }
        let fullness = stats.map_or(0., |s| s.buffer_fullness);
        let before = std::mem::replace(&mut self.fullness_before, fullness);
        let Some(miss) = frame.metadata.rate_misprediction else {
            return;
        };
        self.lines += 1;
        if self.lines > MAX_FRAME_LINES {
            return;
        }
        let role = match frame.metadata.frame_type {
            FrameType::Key => "key".to_string(),
            FrameType::Inter => format!("T{}", frame.metadata.temporal_layer),
        };
        eprintln!(
            "{RATE_WARNING_MARKER} MISPREDICTION frame {index} role {role}: predicted {} bits, \
             first coding {} bits (x{:.2}), kept {} bits, buffer {before:.2} -> {fullness:.2}{}",
            miss.predicted_bits,
            miss.coded_bits,
            miss.ratio(),
            miss.kept_bits,
            if self.lines == MAX_FRAME_LINES {
                " (further frames: see the summary)"
            } else {
                ""
            },
        );
    }

    /// The end-of-encode summary lines; an error when the run must fail
    /// (`rate.fail_on_misprediction`).
    pub(super) fn finish(
        &self,
        summary: Option<&MispredictionSummary>,
        stats: Option<&RateControlStats>,
    ) -> Result<(), String> {
        if let Some(stats) = stats
            && self.frames > 0
        {
            warn_rate_hit(stats, self.target_sum / f64::from(self.frames));
        }
        let Some(summary) = summary.filter(|s| s.count > 0) else {
            return Ok(());
        };
        let frames: Vec<String> = summary.frames.iter().map(u64::to_string).collect();
        eprintln!(
            "{RATE_WARNING_MARKER} MISPREDICTION SUMMARY: count={} worst=x{:.2} coded_frames=[{}]",
            summary.count,
            summary.worst_factor,
            frames.join(","),
        );
        if summary.fail_requested {
            return Err(format!(
                "rate control mispredicted {} frame(s) (rate.fail_on_misprediction=1)",
                summary.count
            ));
        }
        Ok(())
    }
}

/// The stream's spend over its mean target `target_bps`, the unpaid loan of
/// its last key excluded (`RateControlStats::key_loan_bits`): `None` before
/// a second.
fn rate_hit(stats: &RateControlStats, target_bps: f64) -> Option<f64> {
    let seconds = stats.total_bits as f64 / stats.actual_bps.max(1.);
    (stats.actual_bps > 0. && seconds >= 1. && target_bps > 0.)
        .then(|| (stats.total_bits as f64 - stats.key_loan_bits) / (target_bps * seconds))
}

/// Warn when the stream's rate is far off its mean target `target_bps`.
fn warn_rate_hit(stats: &RateControlStats, target_bps: f64) {
    let Some(hit) = rate_hit(stats, target_bps) else {
        return;
    };
    let verdict = if hit > RATE_OVERSHOOT {
        "OVERSHOOT"
    } else if hit < RATE_UNDERSHOOT {
        "UNDERSHOOT"
    } else {
        return;
    };
    eprintln!(
        "{RATE_WARNING_MARKER} RATE {verdict}: coded {:.0} bps over {} frames against a mean target of {:.0} bps ({:.1} % with the key loan excluded)",
        stats.actual_bps,
        stats.frames,
        target_bps,
        hit * 100.,
    );
}
