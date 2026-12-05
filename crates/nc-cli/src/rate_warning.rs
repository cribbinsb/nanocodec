//! Loud stderr warnings when rate control is grossly wrong: a frame coded far
//! from the controller's own prediction (`nc_encoder::RateMisprediction`).
//! (The stream's rate against its target is the stability checker's,
//! `tools/dev/rc_stability.py`.) Streams with these must not be judged or used as training data
//! unknowingly, so every line starts with the same marker that the
//! evaluation tools search for (`RATE_WARNING_MARKER`), and
//! `rate.fail_on_misprediction=1` turns any misprediction into a failed run.

use nc_encoder::{EncodedFrame, FrameType, MispredictionSummary, RateControlStats};

/// The prefix of every warning line; evaluation tools match it verbatim
/// (`eval/nceval/rate_warnings.py`).
pub(super) const RATE_WARNING_MARKER: &str = "nanocodec: RATE CONTROL";
/// Per-frame lines printed before the rest are left to the summary.
const MAX_FRAME_LINES: u32 = 20;

/// The per-frame warnings of one encode.
pub(super) struct RateWarnings {
    lines: u32,
    fullness_before: f64,
}

impl RateWarnings {
    pub(super) const fn new() -> Self {
        Self {
            lines: 0,
            fullness_before: 0.,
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
    pub(super) fn finish(summary: Option<&MispredictionSummary>) -> Result<(), String> {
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
