//! Loud stderr warnings when rate control is grossly wrong: a frame coded far
//! from the controller's own prediction (`nc_encoder::RateMisprediction`).
//! (The stream's rate against its target is the stability checker's,
//! `tools/dev/rc_stability.py`.) Streams with these must not be judged or used as training data
//! unknowingly, so every line starts with the same marker that the
//! evaluation tools search for (`RATE_WARNING_MARKER`), and
//! `rate.fail_on_misprediction=1` turns any misprediction into a failed run.

use nc_encoder::{
    EncodedFrame, FrameType, MispredictionSummary, RateControlConfig, RateControlStats,
};

/// The prefix of every warning line; evaluation tools match it verbatim
/// (`eval/nceval/rate_warnings.py`).
pub(super) const RATE_WARNING_MARKER: &str = "nanocodec: RATE CONTROL";
/// Per-frame lines printed before the rest are left to the summary.
const MAX_FRAME_LINES: u32 = 20;

/// Delivered over target rate from which an encode whose quantizer had no
/// room left is reported as over an unreachable target.
const UNREACHABLE_RATIO: f64 = 1.1;

/// What to tell a user whose target could not be met: most frames were at the
/// largest quantizer allowed (`--max-qp`, else the codec's) and still
/// over their budget, and the stream came out over the target. Not a
/// [`RATE_WARNING_MARKER`] line: rate control did all it was allowed to, so
/// the stream is valid data.
fn unreachable_target(stats: &RateControlStats, config: &RateControlConfig) -> Option<String> {
    let target = stats.target_bps as f64;
    if stats.actual_bps <= target * UNREACHABLE_RATIO
        || stats.target_unreachable_frames * 2 <= stats.frames
    {
        return None;
    }
    let (limit, raise) = config.max_quantizer.map_or_else(
        || ("the codec's highest quantiser".to_string(), ""),
        |q| (format!("--max-qp {q}"), "raise --max-qp, "),
    );
    let drop = if config.frame_drop {
        ""
    } else {
        "add --frame-drop, "
    };
    Some(format!(
        "nanocodec: warning: the target was not reachable: {:.0} kbit/s sent for {:.0} kbit/s. \
         {} of {} frames were over budget at {limit}. To get closer, {raise}{drop}or lower the \
         resolution or frame rate.",
        stats.actual_bps / 1000.,
        target / 1000.,
        stats.target_unreachable_frames,
        stats.frames,
    ))
}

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

    /// Warn about input frame `index` (just encoded; `sent` when it has a
    /// packet) when rate control mispredicted it; `stats` is the controller's
    /// state after it.
    pub(super) fn frame(
        &mut self,
        (index, sent): (u32, bool),
        frame: &EncodedFrame,
        stats: Option<&RateControlStats>,
    ) {
        if !sent {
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
        let coded = if frame.metadata.stands_in {
            "in a dropped picture's place".to_string()
        } else {
            format!("at quantizer {}", frame.metadata.quantizer)
        };
        eprintln!(
            "{RATE_WARNING_MARKER} STRICT BUFFER OVERRUN frame {index}: kept {} bits, room {:.0} bits, {coded}",
            frame.data.len() * 8,
            stats.plan.strict_room_bits,
        );
    }

    /// The end-of-encode summary lines (`config`: the settings in force
    /// throughout, for the unreachable target's line); an error when the run must fail
    /// (`rate.fail_on_misprediction`: a misprediction or a strict overrun).
    pub(super) fn finish(
        summary: Option<&MispredictionSummary>,
        stats: Option<&RateControlStats>,
        config: Option<RateControlConfig>,
    ) -> Result<(), String> {
        if let Some(line) = stats
            .zip(config)
            .and_then(|(stats, config)| unreachable_target(stats, &config))
        {
            eprintln!("{line}");
        }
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
