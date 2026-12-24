//! The `--rate-log` and loud warnings of a rate-controlled stream, whatever
//! its controller (`rate.controller`): written from the encoder's rate
//! trace (`nc_encoder::rate_trace`), whose columns the stability checker
//! (`tools/dev/rc_stability.py`) reads by name.
//!
//! After the trace's own columns come the encoder's facts of each input
//! after it was encoded, which no controller owns ([`ENCODER_COLUMNS`]):
//! - the coded picture size (smaller than the stream while adaptive
//!   resolution codes at half size: the scorer reads it,
//!   `eval/nceval/point.py` `coded_format`);
//! - the key loan the controller reports as outstanding
//!   ([`KEY_LOAN_STATE`]; empty for a controller that keeps none: the
//!   benchmark's loan-adjusted rate error reads it, `eval/nceval/cbr.py`
//!   `final_key_loan_bits`);
//! - the encoder's overflow count and the quantizer as `--qp-replay` takes
//!   it (`RateControlStats::buffer_overflows`, `current_quantizer`), the wall
//!   time of reading and encoding the input, and the controller's state
//!   after the input (`state_after`, `name=value;...`; the trace's
//!   `controller_state` is read before the input is decided): what
//!   `eval/nceval/rc_oracle.py` reads.

use crate::rate_warning::RATE_WARNING_MARKER;
use nc_encoder::rate_trace::{self, TraceCounts};
use nc_encoder::{CodecBackend, Encoder, FrameKind, KEY_LOAN_STATE, UNREFINED_STEP_STATE};
use std::collections::VecDeque;
use std::io::Write;

/// The encoder's columns closing each line, after the trace's.
const ENCODER_COLUMNS: &str = "width,height,key_loan_bits,buffer_overflows,replay_qp,encode_us,state_after,planned_refinement";

/// The encoder's facts of one input after it was encoded, for its line.
#[derive(Clone, Debug)]
pub(super) struct InputFacts {
    /// The coded picture size.
    size: (usize, usize),
    /// The encoder's overflow count and the quantizer as `--qp-replay`
    /// takes it (`RateControlStats`).
    overflows: u64,
    replay_qp: u32,
    /// Wall time of reading and encoding it, microseconds.
    encode_us: u128,
    /// The controller's state (`Encoder::rate_controller_state`).
    state: Vec<(&'static str, f64)>,
}

impl InputFacts {
    /// The facts of the input just encoded in `encode_us` at `size`.
    pub(super) fn of<B: CodecBackend>(
        encoder: &Encoder<B>,
        size: (usize, usize),
        encode_us: u128,
    ) -> Self {
        // The loan comes with the controller's state, read once below.
        let stats = encoder.rate_buffer_stats();
        Self {
            size,
            overflows: stats.map_or(0, |s| s.buffer_overflows),
            replay_qp: stats.map_or(0, |s| s.current_quantizer),
            encode_us,
            state: encoder.rate_controller_state(),
        }
    }
}

/// Print one warning line to stderr in a single write, so lines of
/// encodes sharing a log (parallel runs appending to one file) never
/// interleave.
fn shout(line: &str) {
    // A failed write to stderr has nowhere to be reported.
    let _ = std::io::stderr().write_all(format!("{RATE_WARNING_MARKER} {line}\n").as_bytes());
}

/// Warning lines printed before the rest are left to the summary.
const MAX_WARNING_LINES: u32 = 50;

/// Writes the traced rate log and prints the trace's warnings.
pub(super) struct TracedRateLog {
    lines: u32,
    /// The facts of inputs whose trace rows have not completed yet (a row
    /// completes at the next input's `advance`).
    pending: VecDeque<InputFacts>,
    /// The trace's number of the first of them (`InputRow::input`): it counts
    /// inputs in coding order, as they are noted.
    first_pending: u64,
}

impl TracedRateLog {
    /// Start, writing the header into `log` when one is given.
    pub(super) fn start(log: Option<&mut impl Write>) -> Result<Self, String> {
        if let Some(log) = log {
            writeln!(log, "{},{ENCODER_COLUMNS}", rate_trace::CSV_HEADER)
                .map_err(|e| e.to_string())?;
        }
        Ok(Self {
            lines: 0,
            pending: VecDeque::new(),
            first_pending: 0,
        })
    }

    /// Note the encoder's facts of the input just encoded, for its line.
    pub(super) fn note_input(&mut self, facts: InputFacts) {
        self.pending.push_back(facts);
    }

    /// The noted facts of the input the trace numbers `input`, dropping any
    /// older ones.
    fn facts_of(&mut self, input: u64) -> Option<InputFacts> {
        while self.first_pending < input && self.pending.pop_front().is_some() {
            self.first_pending += 1;
        }
        if self.first_pending != input {
            return None;
        }
        let facts = self.pending.pop_front()?;
        self.first_pending += 1;
        Some(facts)
    }

    /// Write every completed input to `log` and print every new warning.
    pub(super) fn drain<B: CodecBackend>(
        &mut self,
        encoder: &mut Encoder<B>,
        mut log: Option<&mut impl Write>,
    ) -> Result<(), String> {
        while let Some(row) = encoder.take_rate_trace_row() {
            if let Some(log) = log.as_mut() {
                let facts = self.facts_of(row.input);
                write_line(log, &row, facts.as_ref()).map_err(|e| e.to_string())?;
            }
        }
        while let Some(warning) = encoder.take_rate_trace_warning() {
            self.lines += 1;
            if self.lines <= MAX_WARNING_LINES {
                shout(&warning.to_string());
            }
        }
        Ok(())
    }

    /// Complete the last input, write it, and print the warning counts.
    pub(super) fn finish<B: CodecBackend>(
        mut self,
        encoder: &mut Encoder<B>,
        log: Option<&mut impl Write>,
    ) -> Result<(), String> {
        encoder.finish_rate_trace();
        self.drain(encoder, log)?;
        let counts = encoder.rate_trace_counts().unwrap_or_default();
        if counts != TraceCounts::default() {
            shout(&format!(
                "TRACE SUMMARY: forecast_miss={} buffer_overrun={} \
                 oversized_picture={} rate_off_target={} retries={} no_forecast_pictures={}",
                counts.forecast_miss,
                counts.buffer_overrun,
                counts.oversized_picture,
                counts.rate_off_target,
                counts.retries,
                counts.no_forecast,
            ));
        }
        Ok(())
    }
}

/// One input's line: the trace's columns, then [`ENCODER_COLUMNS`] (empty
/// where the input's facts were not noted).
fn write_line(
    log: &mut impl Write,
    row: &rate_trace::InputRow,
    facts: Option<&InputFacts>,
) -> std::io::Result<()> {
    let mut line = Vec::new();
    rate_trace::write_csv_row(&mut line, row)?;
    if line.last() == Some(&b'\n') {
        line.pop();
    }
    log.write_all(&line)?;
    let Some(facts) = facts else {
        return writeln!(log, "{}", ",".repeat(ENCODER_COLUMNS.split(',').count()));
    };
    let (width, height) = facts.size;
    let loan = facts
        .state
        .iter()
        .find_map(|&(name, bits)| (name == KEY_LOAN_STATE).then(|| format!("{bits:.0}")))
        .unwrap_or_default();
    // One controller's last picture cannot establish why a whole spatial unit was large.
    let planned_refinement = match &row.pictures[..] {
        [picture]
            if picture.params.kind == FrameKind::Inter
                && !picture.params.repeat
                && !picture.step_overridden =>
        {
            picture.kept.is_some_and(|kept| {
                facts.state.iter().any(|&(name, step)| {
                    name == UNREFINED_STEP_STATE && step.is_finite() && kept.step < step
                })
            })
        }
        _ => false,
    };
    let state = facts
        .state
        .iter()
        .map(|(name, value)| format!("{name}={value:.3}"))
        .collect::<Vec<_>>()
        .join(";");
    writeln!(
        log,
        ",{width},{height},{loan},{},{},{},{state},{}",
        facts.overflows,
        facts.replay_qp,
        facts.encode_us,
        u8::from(planned_refinement)
    )
}
