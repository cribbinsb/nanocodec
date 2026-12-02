//! The source's own frame-to-frame change while analysis matches against the
//! encoder's reconstruction ([`crate::preanalysis::SourceChange`] measures
//! it inside pre-analysis; this keeps its state between inputs). Frame
//! hold's repeat test reads the same kept rows on either path
//! ([`SourceChangeRows::repeats_input`]).
//!
//! Each input measures a rotating share of the block rows against the same
//! rows of the input before, and keeps its own rows of the next phase for
//! the next input. Its bookkeeping follows the *inputs*, not the analysed
//! frames: an input pre-analysed and then held (or dropped) still measured
//! and kept rows, so the next input measures the phase it kept; an input
//! pre-analysed twice (another reference) measures once, and its second
//! analysis reads the rows of the first (its kept rows already replaced the
//! ones it measured against). Pre-analysis may measure a turn in steps
//! (frame hold reads rows as they come): each step takes a fresh view of it
//! ([`SourceChangeRows::change`]). Without that, every frame after a held one
//! lost its fresh rows, and the frame-level readers fell back to the
//! reconstruction's SADs.

use nc_common::Plane;

use crate::preanalysis::{self, PreAnalysis, SampledRows, SourceChange, UNMEASURED};

/// Every this many inputs each block row's source change is measured again:
/// a quarter of the previous input's luma is read per input. A picture of
/// fewer block rows measures each row every that many inputs, so every
/// input measures a row: a phase past the last row would measure none, and
/// an empty sample would publish a still picture as all moving (review
/// 2026-12-02: 128x16 AV1 Medium read static shares 1, 0, 0, 1, ...).
const PERIOD: usize = 4;

/// The source change state of one picture size.
#[derive(Debug)]
pub(crate) struct SourceChangeRows {
    /// Each block's last measured source change, raster order
    /// ([`PreAnalysis::source_sads`]); [`UNMEASURED`] until its row is.
    sads: Vec<u16>,
    /// The input rows the next input measures ([`SourceChange::kept`]).
    kept: Plane,
    /// The phase of the rows `kept` holds (`None` until an input kept them).
    serves: Option<usize>,
    /// The input that last measured and kept rows, and the rows it measured.
    last: Option<(u64, Option<SampledRows>)>,
    cols: usize,
    rows: usize,
    /// [`PERIOD`], at most the block rows.
    period: usize,
}

/// One input's turn of the sample ([`SourceChangeRows::begin`]): the rows
/// from `phase`, measured against the input before when `measure` (the
/// kept rows hold them; the first input only keeps).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ChangeTurn {
    phase: usize,
    measure: bool,
}

impl SourceChangeRows {
    /// The state for a grid of `cols` x `rows` blocks, nothing measured;
    /// `None` if the kept rows cannot be allocated.
    pub(crate) fn new(cols: usize, rows: usize) -> Option<Self> {
        let period = PERIOD.min(rows).max(1);
        Some(Self {
            sads: vec![UNMEASURED; cols * rows],
            kept: preanalysis::kept_rows(cols, rows, period).ok()?,
            serves: None,
            last: None,
            cols,
            rows,
            period,
        })
    }

    /// Whether this state belongs to a grid of `cols` x `rows` blocks.
    pub(crate) fn fits(&self, cols: usize, rows: usize) -> bool {
        (self.cols, self.rows) == (cols, rows)
    }

    /// Start input `input`'s pre-analysis: its turn, or `None` when the
    /// input was measured before ([`Self::finish`] then reads that
    /// measurement).
    pub(crate) fn begin(&mut self, input: u64) -> Option<ChangeTurn> {
        if self.last.as_ref().is_some_and(|(by, _)| *by == input) {
            return None;
        }
        let phase = self.serves.unwrap_or(0);
        let measure = self.serves.is_some();
        self.serves = Some((phase + 1) % self.period);
        self.last = Some((input, None));
        Some(ChangeTurn { phase, measure })
    }

    /// The measurement of `turn` for pre-analysis to run (it may run it in
    /// steps, a fresh view each).
    pub(crate) fn change(&mut self, turn: ChangeTurn) -> SourceChange<'_> {
        SourceChange {
            kept: &mut self.kept,
            sads: &mut self.sads,
            period: self.period,
            phase: turn.phase,
            measure: turn.measure,
        }
    }

    /// After the pre-analysis of `turn` ([`Self::begin`]): keep the rows
    /// the input freshly measured, for [`Self::publish`] and
    /// [`Self::repeats_input`].
    pub(crate) fn record(&mut self, turn: Option<ChangeTurn>) {
        let measured = turn.filter(|t| t.measure).map(|t| t.phase);
        if let (Some(phase), Some((_, rows))) = (measured, self.last.as_mut()) {
            *rows = Some(SampledRows::from_grid(
                &self.sads,
                self.cols,
                self.period,
                phase,
            ));
        }
    }

    /// Whether input `input` measured its rows ([`Self::record`]) and every
    /// block of them equals the same block of the input before (SAD 0):
    /// frame hold's repeat test (`Analyzer::next_repeats_last`).
    pub(crate) fn repeats_input(&self, input: u64) -> bool {
        self.last.as_ref().is_some_and(|(by, rows)| {
            *by == input
                && rows
                    .as_ref()
                    .is_some_and(|rows| rows.sads.iter().all(|&sad| sad == 0))
        })
    }

    /// Give `pre` the input's freshly measured rows ([`Self::record`];
    /// `sampled`, with the static share they give at noise `noise_sigma`,
    /// for a reference `distance` inputs back) and every block's last
    /// measured change (`source_sads`).
    pub(crate) fn publish(&self, pre: &mut PreAnalysis, (noise_sigma, distance): (f32, u32)) {
        if let Some(sampled) = self.last.as_ref().and_then(|(_, rows)| rows.clone()) {
            pre.static_fraction = if distance > 1 {
                sampled.static_fraction_over(noise_sigma, pre.blocks.cells())
            } else {
                sampled.static_fraction(noise_sigma)
            };
            pre.sampled = Some(sampled);
        }
        if self.sads.iter().any(|&sad| sad != UNMEASURED) {
            pre.source_sads = Some(self.sads.clone());
        }
    }
}
