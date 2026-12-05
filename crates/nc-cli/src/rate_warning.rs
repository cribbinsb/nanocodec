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
    /// The target in force times each frame interval, summed, and the
    /// intervals' total (microseconds): the stream's time-weighted mean
    /// target when the rate changed mid-stream.
    target_bit_us: f64,
    span_us: f64,
    last_timestamp_us: Option<i64>,
}

impl RateWarnings {
    pub(super) const fn new() -> Self {
        Self {
            lines: 0,
            fullness_before: 0.,
            target_bit_us: 0.,
            span_us: 0.,
            last_timestamp_us: None,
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
        let now = frame.metadata.timestamp_us;
        if let (Some(stats), Some(previous)) = (stats, self.last_timestamp_us) {
            let interval = (now - previous).max(0) as f64;
            self.target_bit_us += stats.target_bps as f64 * interval;
            self.span_us += interval;
        }
        self.last_timestamp_us = Some(now);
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
            && self.span_us > 0.
        {
            warn_rate_hit(stats, self.target_bit_us / self.span_us);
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

#[cfg(test)]
mod tests {
    use super::*;
    use nc_encoder::{FrameMetadata, ReferencedFrames};

    fn frame_at(timestamp_us: i64) -> EncodedFrame {
        EncodedFrame {
            data: Vec::new(),
            metadata: FrameMetadata {
                index: 0,
                frame_type: FrameType::Inter,
                temporal_layer: 0,
                timestamp_us,
                dropped: false,
                held: false,
                quantizer: 30,
                references: ReferencedFrames::NONE,
                rate_misprediction: None,
            },
            layers: Vec::new(),
        }
    }

    #[test]
    fn mean_target_weights_each_rate_by_its_time() {
        let mut w = RateWarnings::new();
        let mut stats = RateControlStats {
            current_quantizer: 30,
            buffer_fullness: 0.5,
            actual_bps: 0.,
            total_bits: 0,
            frames: 0,
            target_bps: 300_000,
            buffer_overflows: 0,
            max_frame_bits: 0,
            peak_overflows: 0,
            target_unreachable_frames: 0,
            dropped_frames: 0,
            recoded_frames: 0,
            mispredicted_frames: 0,
            key_loan_bits: 0.,
            plan: nc_encoder::RatePlanTrace::default(),
        };
        // 300 kbps for 1 s of 10 ms frames, then 600 kbps for 3 s of 30 ms frames.
        for i in 0..=100 {
            w.frame((i, true), &frame_at(i64::from(i) * 10_000), Some(&stats));
        }
        stats.target_bps = 600_000;
        for i in 1..=100 {
            w.frame(
                (100 + i, true),
                &frame_at(1_000_000 + i64::from(i) * 30_000),
                Some(&stats),
            );
        }
        assert!((w.target_bit_us / w.span_us - 525_000.).abs() < 1.);
    }
}
