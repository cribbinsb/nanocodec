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
    /// Strict-buffer overruns reported so far.
    overruns: u64,
}

impl RateWarnings {
    pub(super) const fn new() -> Self {
        Self {
            lines: 0,
            fullness_before: 0.,
            overruns: 0,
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
        if let Some(stats) = stats {
            self.strict_overrun(index, frame, stats);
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

    /// Warn when the frame's packet overran a strict buffer: it could not
    /// fit even at the maximum quantizer (`RateControlStats::strict_overruns`).
    fn strict_overrun(&mut self, index: u32, frame: &EncodedFrame, stats: &RateControlStats) {
        if stats.strict_overruns <= self.overruns {
            return;
        }
        self.overruns = stats.strict_overruns;
        eprintln!(
            "{RATE_WARNING_MARKER} STRICT BUFFER OVERRUN frame {index}: kept {} bits, room {:.0} bits, at quantizer {}",
            frame.data.len() * 8,
            stats.plan.strict_room_bits,
            frame.metadata.quantizer,
        );
    }

    /// The end-of-encode summary lines; an error when the run must fail
    /// (`rate.fail_on_misprediction`: a misprediction or a strict overrun).
    pub(super) fn finish(
        summary: Option<&MispredictionSummary>,
        stats: Option<&RateControlStats>,
    ) -> Result<(), String> {
        let overruns = stats.map_or(0, |s| s.strict_overruns);
        let fail = summary.is_some_and(|s| s.fail_requested);
        if overruns > 0 {
            eprintln!("{RATE_WARNING_MARKER} STRICT BUFFER OVERRUN SUMMARY: count={overruns}");
            if fail {
                return Err(format!(
                    "{overruns} packet(s) overran the strict buffer (rate.fail_on_misprediction=1)"
                ));
            }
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
