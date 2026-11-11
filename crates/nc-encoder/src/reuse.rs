//! The temporal-reuse term of block AQ: a still block whose reconstruction
//! has become worse than its long-run quality is refined back, at the price
//! its reuse by later frames warrants.
//!
//! A still block is coded once and then copied, so a poor copy stays poor:
//! a starved key, a scene cut, a loss recovery, an intra refresh, a looping
//! source or a rate dip all leave still content worse than the stream can
//! afford, and nothing in ordinary mode decision notices (the residual of a
//! copy sits under the frame quantizer's dead zone). This term tracks the
//! reconstruction error of the 8x8 cells and makes the long-run quality a
//! fixed point the encoder returns to:
//!
//! - **Measurement.** A key measures every cell. An inter frame measures
//!   only the static cells whose reconstruction it may have changed: a
//!   cell the engine copied from the previous frame at the zero vector (a
//!   static skip) keeps its last error, and a cell whose source moved has
//!   no history. Measuring every row with a still cell on every frame cost
//!   H.264 `h264-faster` ~10% of its instructions; on still content most
//!   cells are copies, so the term now costs little (`block-aq.md`).
//!
//! - **Target.** A cell's long-run quality is the better of what it had
//!   before a coding made it markedly worse (`restore`: the error before a
//!   jump beyond the measurement spread, kept until the cell is back or its
//!   source moves) and what coding it at the inter level would deliver: the
//!   error of its last coding scaled by the squared ratio of the steps
//!   (distortion grows with the squared step). The first restores content
//!   a later frame degraded; the second lifts content that never was coded
//!   well (a starved first key). Slow drift is not a jump and is left
//!   alone: refining it on `crowd_pp22_027` re-refined a fifth of the still
//!   cells every frame (H.264 600 kbps: -0.55 dB at equal rate).
//! - **Gate.** An inter frame refines a still cell when it is worse than
//!   its target beyond the measurement spread and its source's own
//!   frame-to-frame change (sensor noise: a copy holds an earlier frame's),
//!   when its price step can still lower its error, and at most once per
//!   doubling of its reuse. Only the degraded cells get an offset (block AQ
//!   averages them over the codec's quantizer square), so the term costs
//!   nothing where nothing degraded.
//! - **Price.** A block reused by `R` later frames carries its distortion
//!   into each of them while its bits are paid once: minimising
//!   `D·(1 + R) + λ·bits` is the frame's problem at `λ / (1 + R)`, and since
//!   λ grows with the squared step in every codec, its step may be the
//!   frame's over `sqrt(1 + R)` ([`REUSE_QP_PER_OCTAVE`] per octave of
//!   `1 + R`; x264's mb-tree and libaom's TPL derive the same weight from a
//!   lookahead). `R` is measured: a block still for `r` frames is expected
//!   to stay still `r` more (the only scale-free estimate from a run
//!   length), never past the next scheduled key. The step never goes below
//!   the cell's noise, which the next frame replaces.
//! - **Keys** code every block again: a still cell gets the step that keeps
//!   it no worse than it is (or its target, if better), no finer than its
//!   price.
//!
//! Measured: `crates/nc-cli/tests/static_recovery.rs`; the looped waterfall
//! in `docs/handoff/rate-control.md`.

use nc_analysis::preanalysis::{BlockStats, PreAnalysis};
use nc_analysis::still::StillMap;
use nc_common::{Picture, PlaneIndex, PlaneView};
use nc_dsp::{BlockSize, Dsp, Variance};

use crate::qp_cadence::{QP_UNITS_PER_OCTAVE, step_ratio};

/// QP units finer per octave of `1 + R` (reuse count): the step scales with
/// `(1 + R)^(-1/2)` because λ is proportional to the squared step.
const REUSE_QP_PER_OCTAVE: f64 = QP_UNITS_PER_OCTAVE / 2.;
/// log2 of the side of a measurement cell (the pre-analysis 8x8 grid).
const CELL_LOG2: u8 = 3;
/// Side of a measurement cell.
const CELL: usize = 1 << CELL_LOG2;
/// Samples per cell.
const CELL_SAMPLES: f64 = (CELL * CELL) as f64;
/// Mean squared error of a uniform quantiser per squared step (`Δ²/12`):
/// how fine a step stays above a cell's noise.
const UNIFORM_NOISE_PER_SQUARED_STEP: f64 = 1. / 12.;
/// Mean squared value per squared mean absolute value of a zero-mean
/// Gaussian (`π/2`): turns a cell's frame-to-frame SAD into the mean
/// squared change of its source.
const GAUSSIAN_SQUARE_PER_SQUARED_ABS: f64 = std::f64::consts::FRAC_PI_2;
/// Spread of a cell's error measurement: three standard deviations of a
/// mean squared error over a cell's 64 samples (a Gaussian error's square
/// has relative deviation `sqrt(2)`, so the mean of 64 has `sqrt(2/64)`).
/// Copies of an unchanged reconstruction fluctuate within it with the
/// source's noise; a degraded re-coding (the looped waterfall's periodic
/// key: 3.5x) is far outside it.
const SPREAD: f64 = 1. + TOLERANCE_SIGMAS * std::f64::consts::SQRT_2 / CELL as f64;
/// Standard deviations of [`SPREAD`].
const TOLERANCE_SIGMAS: f64 = 3.;
/// How much looser [`ReuseTerm::plan`]'s prefilter is than the test it
/// guards: it computes the level's error in another order, which may round
/// differently in the last bits.
const PREFILTER_MARGIN: f64 = 1. - 1e-9;
/// Independent noise realisations in a cell's frame-to-frame change (its
/// source's noise variance is half the change).
const NOISE_REALISATIONS: f64 = 2.;

/// What the reuse term needs to know about the frame being planned.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReuseFrame<'a> {
    /// The analysis' stillness of this frame (also on key frames).
    pub still: &'a StillMap,
    /// The frame's pre-analysis (each cell's change since the previous
    /// source frame).
    pub pre: &'a PreAnalysis,
    /// Whether every block is coded again (a key frame).
    pub key: bool,
    /// Frames until the next scheduled key frame, which ends every reuse
    /// (`None`: no key is scheduled).
    pub horizon: Option<u64>,
    /// The inter level's quantiser step in sample units (an orthonormal
    /// transform coefficient's step).
    pub sample_step: f64,
}

impl ReuseFrame<'_> {
    /// Later frames expected to reuse a block still for `run` frames.
    fn reuse(&self, run: u8) -> u64 {
        self.horizon
            .map_or(u64::from(run), |h| h.min(u64::from(run)))
    }
}

/// The coding of the frame just coded, for [`ReuseTerm::observe`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct CodedFrame<'a> {
    /// Whether every block was coded again (a key frame).
    pub key: bool,
    /// The frame quantizer's step in sample units.
    pub sample_step: f64,
    /// The frame's pre-analysis (each cell's source change and whether it
    /// is static), if the frame was analysed.
    pub pre: Option<&'a PreAnalysis>,
    /// The reconstruction of the frame coded just before, when this inter
    /// frame predicted from it: a cell equal to it there was copied, so its
    /// error is the one last tracked.
    pub previous: Option<&'a Picture>,
}

/// The offsets being planned, and which cells have one.
struct PlannedOffsets {
    offsets: Vec<f64>,
    cells: Vec<usize>,
}

impl PlannedOffsets {
    /// Plan `cell` at `offset` (QP units).
    fn set(&mut self, cell: usize, offset: f64) {
        if offset != 0. {
            self.offsets[cell] = offset;
            self.cells.push(cell);
        }
    }
}

/// Per-cell reconstruction history of one stream.
#[derive(Debug)]
pub(crate) struct ReuseTerm {
    /// Whether the codec codes the offsets per block (else one per frame).
    per_block: bool,
    cols: usize,
    /// Mean squared luma error of every cell's reconstruction against its
    /// source after the last coded frame (infinite: unknown); empty before
    /// the first.
    error: Vec<f64>,
    /// [`Self::error`] after the frame before (scratch of `observe`).
    previous: Vec<f64>,
    /// The error to restore every cell to: what it had before a coding
    /// made it worse beyond [`SPREAD`]; infinite when nothing is owed.
    restore: Vec<f64>,
    /// The offset of each cell's last refinement since its source last
    /// moved or it was restored (infinite: none). A further refinement at
    /// the same price buys no more, so the next waits until the cell's
    /// reuse, and with it the price, has doubled: without this,
    /// `crowd_pp22_027` H.264 refined a sixth of its still cells every
    /// frame, cells some decision keeps degrading again.
    attempt: Vec<f64>,
    /// Error and sample step of every cell's last coding (key frames and
    /// refinements; other inter frames copy still cells).
    coded_error: Vec<f64>,
    coded_step: Vec<f64>,
    /// Offset of every cell in the frame being coded, QP units.
    offsets: Vec<f64>,
    /// The cells of [`Self::offsets`] that are not zero.
    offset_cells: Vec<usize>,
    /// Whether any cell of the frame being coded has an offset.
    any_offset: bool,
    /// `coded_error / coded_step²` of every cell: its error at the inter
    /// level per squared step, for the planner's cheap prefilter.
    level_error: Vec<f64>,
    /// Per cell of the frame just coded, zero where its reconstruction
    /// equals the previous frame's (scratch of `observe`).
    difference: Vec<u64>,
    /// Cells `plan` looks at (scratch).
    candidates: Vec<usize>,
    /// Cells `observe` measures or records a refinement of (scratch).
    pending: Vec<usize>,
    /// One row of cells' error statistics (scratch).
    row_scratch: Vec<Variance>,
}

impl ReuseTerm {
    /// A term for a codec with (`per_block`) or without block quantizers.
    /// Offsets are per cell: block AQ averages them over the codec's
    /// quantizer squares, so a few degraded cells refine their square only
    /// a little (applying a degraded cell's price to every still cell of
    /// its square refined 10-25x as many AV1 cells as were degraded).
    pub fn new(per_block: bool) -> Self {
        Self {
            per_block,
            cols: 0,
            error: Vec::new(),
            previous: Vec::new(),
            restore: Vec::new(),
            attempt: Vec::new(),
            coded_error: Vec::new(),
            coded_step: Vec::new(),
            offsets: Vec::new(),
            offset_cells: Vec::new(),
            any_offset: false,
            level_error: Vec::new(),
            difference: Vec::new(),
            candidates: Vec::new(),
            pending: Vec::new(),
            row_scratch: Vec::new(),
        }
    }

    /// Every cell's offset in the planned frame, in QP units relative to
    /// the inter level (negative is finer), on the pre-analysis grid; empty
    /// when no cell has one.
    pub fn offsets(&self) -> &[f64] {
        if self.any_offset { &self.offsets } else { &[] }
    }

    /// The planned offsets as one offset for the whole frame (their mean),
    /// for codecs without block quantizers.
    pub fn frame_offset(&self) -> f64 {
        if !self.any_offset || self.offsets.is_empty() {
            return 0.;
        }
        self.offsets.iter().sum::<f64>() / self.offsets.len() as f64
    }

    /// Plan the offsets of `frame`. Only still cells can carry one, so the
    /// work is a byte scan of the still runs plus a few operations per
    /// still cell.
    pub fn plan(&mut self, frame: &ReuseFrame<'_>) {
        let cols = frame.still.blocks.cols();
        let runs = frame.still.runs.cells();
        let pre = frame.pre.blocks.cells();
        if self.offsets.len() == runs.len() {
            for &cell in &self.offset_cells {
                self.offsets[cell] = 0.;
            }
        } else {
            self.offsets.clear();
            self.offsets.resize(runs.len(), 0.);
        }
        self.offset_cells.clear();
        self.any_offset = false;
        let measured = self.cols == cols && self.error.len() == runs.len();
        if !measured || pre.len() != runs.len() || cols == 0 {
            return;
        }
        // What coding the cell at the inter level would deliver.
        let at_level = |cell: usize| {
            self.coded_error[cell] * (frame.sample_step / self.coded_step[cell]).powi(2)
        };
        let target = |cell: usize| self.restore[cell].min(at_level(cell));
        // A copy is worse than its target only beyond the measurements'
        // spread.
        let degraded_from = |cell: usize| target(cell) * SPREAD;
        // A still cell's price: its reuse-weighted offset, never finer than
        // the step whose quantisation noise is its source's own noise.
        let price = |cell: usize, change: f64| {
            let reuse = frame.reuse(runs[cell]);
            let noise_step = step_for_distortion(change / NOISE_REALISATIONS);
            let offset = reuse_offset(reuse as f64).max(offset_to(noise_step, frame.sample_step));
            (reuse > 0 && offset < 0.).then_some(offset)
        };
        // The cells to look at: on a key every still cell; on an inter
        // frame those passing a necessary condition for `degraded_from`
        // below, without the source change (never negative) and a little
        // looser than its rounding. One branch-light pass over the grid
        // rules out nearly every still cell without reading its
        // pre-analysis.
        let squared_step = frame.sample_step * frame.sample_step;
        let threshold = |(restore, level): (&f64, &f64)| {
            restore.min(level * squared_step) * SPREAD * PREFILTER_MARGIN
        };
        let mut candidates = std::mem::take(&mut self.candidates);
        candidates.clear();
        let cells = runs
            .iter()
            .zip(&self.error)
            .zip(self.restore.iter().zip(&self.level_error));
        for (cell, ((&run, &error), history)) in cells.enumerate() {
            if run > 0 && (frame.key || error > threshold(history)) {
                candidates.push(cell);
            }
        }
        let mut planned = PlannedOffsets {
            offsets: std::mem::take(&mut self.offsets),
            cells: std::mem::take(&mut self.offset_cells),
        };
        for &cell in &candidates {
            let change = source_change(pre[cell].sad_prev);
            if frame.key {
                let Some(price) = price(cell, change) else {
                    continue;
                };
                // Keep the cell no worse than it is (or at its target), at
                // no more than its price: the step of its last coding
                // scaled to that error.
                let keep = self.error[cell].min(target(cell));
                let keep_step = self.coded_step[cell]
                    * (keep / self.coded_error[cell].max(f64::MIN_POSITIVE)).sqrt();
                planned.set(
                    cell,
                    price.max(offset_to(keep_step, frame.sample_step).min(0.)),
                );
                continue;
            }
            // Refine a degraded cell, and only where its price step can
            // still lower its error (a residual whose error is below that
            // step's quantisation noise codes to nothing).
            // (An unmeasured cell, newly still, has an infinite error and
            // nothing to compare: it is skipped.)
            let error = self.error[cell];
            if !error.is_finite() || error <= degraded_from(cell) + change {
                continue;
            }
            let Some(price) = price(cell, change) else {
                continue;
            };
            let refinable = error > expected_distortion(frame.sample_step * step_ratio(price));
            let finer = price < self.attempt[cell] - REUSE_QP_PER_OCTAVE;
            if refinable && finer {
                planned.set(cell, price);
            }
        }
        self.any_offset = !planned.cells.is_empty();
        (self.offsets, self.offset_cells) = (planned.offsets, planned.cells);
        self.candidates = candidates;
    }

    /// Track every cell's reconstruction error after coding the planned
    /// frame (`coded`): the cells of the pre-analysis grid over `width` x
    /// `height` visible luma samples. `source` and `recon` are the coded
    /// pictures, which cover whole cells (the coded size is a multiple of
    /// the smallest block), so an edge cell is measured over its padding.
    pub fn observe(
        &mut self,
        dsp: &Dsp,
        (source, recon): (&Picture, &Picture),
        (width, height): (usize, usize),
        coded: CodedFrame<'_>,
    ) {
        let (source, recon) = (
            source.plane(PlaneIndex::Y).view(),
            recon.plane(PlaneIndex::Y).view(),
        );
        let (cols, rows) = (width.div_ceil(CELL), height.div_ceil(CELL));
        let cells = cols * rows;
        let fresh = self.cols != cols || self.restore.len() != cells;
        self.cols = cols;
        let pre = coded
            .pre
            .map(|pre| pre.blocks.cells())
            .filter(|pre| pre.len() == cells);
        match pre.filter(|_| !fresh && !coded.key) {
            Some(pre) => self.observe_inter(dsp, (&source, &recon), pre, coded),
            None => self.observe_all(dsp, (&source, &recon), rows, pre, coded, fresh),
        }
    }

    /// Measure every cell (a key, the first frame, or a frame without
    /// pre-analysis).
    fn observe_all(
        &mut self,
        dsp: &Dsp,
        (source, recon): (&PlaneView<'_>, &PlaneView<'_>),
        rows: usize,
        pre: Option<&[BlockStats]>,
        coded: CodedFrame<'_>,
        fresh: bool,
    ) {
        let cols = self.cols;
        std::mem::swap(&mut self.previous, &mut self.error);
        self.error.clear();
        self.row_scratch.resize(cols, Variance::default());
        for row in 0..rows {
            let (y, width) = (row * CELL, cols * CELL);
            dsp.variance_8x8_row(
                &cell_row(source, y, width),
                &cell_row(recon, y, width),
                &mut self.row_scratch,
            );
            self.error.extend(
                self.row_scratch
                    .iter()
                    .map(|v| f64::from(v.sse) / CELL_SAMPLES),
            );
        }
        let cells = self.error.len();
        if fresh {
            self.restore.clear();
            self.restore.resize(cells, f64::INFINITY);
            self.attempt.clear();
            self.attempt.resize(cells, f64::INFINITY);
            self.coded_error.clone_from(&self.error);
            self.coded_step.clear();
            self.coded_step.resize(cells, coded.sample_step);
            self.level_error.clear();
            self.level_error.extend(
                self.coded_error
                    .iter()
                    .map(|&error| level_error(error, coded.sample_step)),
            );
            return;
        }
        for cell in 0..cells {
            self.coded(cell, self.coded_offset(cell), coded);
            let change = pre.map_or(f64::INFINITY, |pre| source_change(pre[cell].sad_prev));
            self.follow(cell, self.previous[cell], change);
        }
    }

    /// Track the cells of an inter frame. A cell whose source moved has no
    /// history; one whose reconstruction equals the frame before's (a copy)
    /// keeps its error; the others are measured. On still content nearly
    /// every cell is a copy, so this costs a comparison and a few
    /// operations per cell: one pass settles moved and copied cells, a
    /// second the few that are measured or refined.
    fn observe_inter(
        &mut self,
        dsp: &Dsp,
        (source, recon): (&PlaneView<'_>, &PlaneView<'_>),
        pre: &[BlockStats],
        coded: CodedFrame<'_>,
    ) {
        let cols = self.cols;
        let previous = coded.previous.map(|p| p.plane(PlaneIndex::Y).view());
        self.difference.clear();
        match previous {
            Some(previous) => cell_differences(recon, &previous, cols, &mut self.difference),
            None => self.difference.resize(pre.len(), u64::MAX),
        }
        // Only refined cells (a negative offset) record a coding.
        let refined = self.per_block && self.any_offset && self.offsets.len() == pre.len();
        let offsets = &self.offsets;
        let is_refined = |cell: usize| refined && offsets[cell] < 0.;
        self.pending.clear();
        let cells = pre.iter().zip(&self.difference).zip(
            self.error
                .iter_mut()
                .zip(&mut self.restore)
                .zip(&mut self.attempt),
        );
        for (cell, ((block, &difference), ((error, restore), attempt))) in cells.enumerate() {
            if !block.is_static {
                *error = f64::INFINITY;
                *restore = f64::INFINITY;
                *attempt = f64::INFINITY;
            } else if difference != 0 || !error.is_finite() || is_refined(cell) {
                self.pending.push(cell);
            } else if (restore.is_finite() || attempt.is_finite())
                && source_change(block.sad_prev) > *error
            {
                // A copy neither jumped nor recovered: only a change of its
                // source can end what it owes.
                *restore = f64::INFINITY;
                *attempt = f64::INFINITY;
            }
        }
        let cell_size = BlockSize::new(CELL, CELL).expect("8x8 is a block size");
        let pending = std::mem::take(&mut self.pending);
        for &cell in &pending {
            let before = self.error[cell];
            let copy = self.difference[cell] == 0 && before.is_finite();
            if !copy {
                let (x, y) = ((cell % cols) * CELL, (cell / cols) * CELL);
                let (source, recon) = (cell_view(source, x, y), cell_view(recon, x, y));
                self.error[cell] =
                    f64::from(dsp.variance(cell_size, &source, &recon).sse) / CELL_SAMPLES;
            }
            if refined && self.offsets[cell] < 0. {
                self.coded(cell, self.offsets[cell], coded);
            }
            self.follow(cell, before, source_change(pre[cell].sad_prev));
        }
        self.pending = pending;
    }

    /// The offset `cell` was coded at (0 for codecs without block
    /// quantizers).
    fn coded_offset(&self, cell: usize) -> f64 {
        let per_block = self.per_block && self.any_offset && self.offsets.len() == self.error.len();
        if per_block { self.offsets[cell] } else { 0. }
    }

    /// Record the coding of a `cell` refined at `offset` (and of every
    /// cell on a key).
    fn coded(&mut self, cell: usize, offset: f64, coded: CodedFrame<'_>) {
        if coded.key || offset < 0. {
            self.coded_error[cell] = self.error[cell];
            self.coded_step[cell] = coded.sample_step * step_ratio(offset);
            self.level_error[cell] = level_error(self.coded_error[cell], self.coded_step[cell]);
        }
        if !coded.key && offset < 0. {
            self.attempt[cell] = offset;
        }
    }

    /// Follow `cell`'s error from `before` to its new one, its source
    /// having changed by `change` (mean squared).
    fn follow(&mut self, cell: usize, before: f64, change: f64) {
        let error = self.error[cell];
        if change > before {
            // The source moved by more than the old reconstruction's
            // error: that history means nothing for the new content.
            self.restore[cell] = f64::INFINITY;
            self.attempt[cell] = f64::INFINITY;
        } else if error > before * SPREAD + change {
            // A coding made the cell markedly worse.
            self.restore[cell] = self.restore[cell].min(before);
        } else if error <= self.restore[cell] * SPREAD {
            self.restore[cell] = f64::INFINITY;
            self.attempt[cell] = f64::INFINITY;
        }
    }
}

/// The `width` samples by one cell of rows from row `y` of a coded plane.
fn cell_row<'a>(view: &PlaneView<'a>, y: usize, width: usize) -> PlaneView<'a> {
    view.sub_view(0, y, width, CELL)
        .expect("the coded picture covers whole cells")
}

/// For every cell of the `cols`-wide grid over `a`, a value that is zero
/// exactly where `a` and `b` hold the same samples (the OR of the XORs of
/// its eight-sample rows; written so that it vectorises).
fn cell_differences(a: &PlaneView<'_>, b: &PlaneView<'_>, cols: usize, out: &mut Vec<u64>) {
    let width = cols * CELL;
    let rows = a.height() / CELL;
    out.resize(cols * rows, 0);
    for (row, cells) in out.chunks_exact_mut(cols).enumerate() {
        cells.fill(0);
        for y in row * CELL..(row + 1) * CELL {
            let (a, b) = (&a.row(y)[..width], &b.row(y)[..width]);
            let (a, b) = (a.as_chunks::<CELL>().0, b.as_chunks::<CELL>().0);
            for (cell, (a, b)) in cells.iter_mut().zip(a.iter().zip(b)) {
                *cell |= u64::from_ne_bytes(*a) ^ u64::from_ne_bytes(*b);
            }
        }
    }
}

/// The cell at (`x`, `y`) of a coded plane.
fn cell_view<'a>(view: &PlaneView<'a>, x: usize, y: usize) -> PlaneView<'a> {
    view.sub_view(x, y, CELL, CELL)
        .expect("the coded picture covers whole cells")
}

/// Offset of a block reused by `reuse` later frames, in QP units.
fn reuse_offset(reuse: f64) -> f64 {
    -REUSE_QP_PER_OCTAVE * (1. + reuse).log2()
}

/// QP-unit offset from step `from` to step `to`.
fn offset_to(to: f64, from: f64) -> f64 {
    QP_UNITS_PER_OCTAVE * (to / from).log2()
}

/// Mean squared frame-to-frame change of a cell's source, from its SAD
/// against the previous source frame (0 without one).
fn source_change(sad_prev: Option<u32>) -> f64 {
    let mean_abs = f64::from(sad_prev.unwrap_or(0)) / CELL_SAMPLES;
    GAUSSIAN_SQUARE_PER_SQUARED_ABS * mean_abs * mean_abs
}

/// A cell's error per squared step after a coding at `sample_step` with
/// error `error`.
fn level_error(error: f64, sample_step: f64) -> f64 {
    error / (sample_step * sample_step)
}

/// Mean squared error of a block coded at `sample_step`.
fn expected_distortion(sample_step: f64) -> f64 {
    UNIFORM_NOISE_PER_SQUARED_STEP * sample_step * sample_step
}

/// The step whose expected distortion is `distortion`.
fn step_for_distortion(distortion: f64) -> f64 {
    (distortion / UNIFORM_NOISE_PER_SQUARED_STEP).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_analysis::grid::Grid;
    use nc_analysis::preanalysis::BlockStats;

    fn still(runs: Vec<u8>) -> StillMap {
        let cols = runs.len();
        StillMap {
            blocks: Grid::from_cells(cols, 1, runs.iter().map(|&r| r > 0).collect()),
            runs: Grid::from_cells(cols, 1, runs),
            fraction: 0.,
        }
    }

    /// A one-row pre-analysis whose static cells changed by `sad_prev`
    /// each.
    fn pre(sad_prev: &[u32]) -> PreAnalysis {
        let cells = sad_prev
            .iter()
            .map(|&sad| BlockStats {
                sad_prev: Some(sad),
                is_static: true,
                ..BlockStats::default()
            })
            .collect();
        PreAnalysis {
            blocks: Grid::from_cells(sad_prev.len(), 1, cells),
            static_fraction: 0.,
            mean_luma: 0.,
        }
    }

    /// What coding at step 16 delivers in these tests (`Δ²/12`).
    const LEVEL: f64 = 256. / 12.;

    /// A term over `error.len()` cells owed `restore`, that last coded
    /// every cell at step 16 with error [`LEVEL`] and now measures `error`.
    fn term(restore: Vec<f64>, error: Vec<f64>) -> ReuseTerm {
        let cells = error.len();
        ReuseTerm {
            cols: cells,
            coded_error: vec![LEVEL; cells],
            coded_step: vec![16.; cells],
            level_error: vec![LEVEL / 256.; cells],
            attempt: vec![f64::INFINITY; cells],
            error,
            restore,
            ..ReuseTerm::new(true)
        }
    }

    #[test]
    fn reuse_weight_follows_lambda_over_one_plus_reuse() {
        // Reused by 3 later frames: λ/4, so half the step (6 QP units).
        assert!((reuse_offset(3.) + QP_UNITS_PER_OCTAVE).abs() < 1e-12);
    }

    #[test]
    fn inter_frames_refine_still_cells_worse_than_their_target() {
        // At step 16 the level delivers 21.3 (32.6 with the tolerance).
        let map = still(vec![3, 3, 3, 0]);
        let unchanged = pre(&[0; 4]);
        let frame = ReuseFrame {
            still: &map,
            pre: &unchanged,
            key: false,
            horizon: None,
            sample_step: 16.,
        };
        // Owed 5 at 9, worse than the level (50), owed 5 at 5, and owed 5 at
        // 50 but not still.
        let inf = f64::INFINITY;
        let mut t = term(vec![5., inf, 5., 5.], vec![9., 50., 5., 50.]);
        t.plan(&frame);
        let price = reuse_offset(3.);
        assert_eq!(t.offsets(), &[price, price, 0., 0.]);
        assert!((t.frame_offset() - price / 2.).abs() < 1e-12);
        // Source noise no coding removes (a mean change of 3 per sample,
        // 14 squared) keeps the gate shut on the first cell, and bounds how
        // fine the second may go.
        let noisy_source = pre(&[3 * 64; 4]);
        let noisy = ReuseFrame {
            pre: &noisy_source,
            ..frame
        };
        t.plan(&noisy);
        let noise_floor = offset_to(step_for_distortion(source_change(Some(192)) / 2.), 16.);
        assert_eq!(t.offsets(), &[0., noise_floor.max(price), 0., 0.]);
    }

    #[test]
    fn keys_keep_each_still_cells_target_within_its_price() {
        let map = still(vec![200, 200, 0]);
        let unchanged = pre(&[0; 3]);
        let frame = ReuseFrame {
            still: &map,
            pre: &unchanged,
            key: true,
            horizon: Some(3),
            sample_step: 16.,
        };
        // Error 21.3/4 needs half the step to keep (-6, the price at reuse
        // 3); 21.3/64 would need an eighth, more than the price allows.
        let inf = f64::INFINITY;
        let mut t = term(vec![inf; 3], vec![LEVEL / 4., LEVEL / 64., 1.]);
        t.plan(&frame);
        let offsets = t.offsets();
        assert!((offsets[0] + QP_UNITS_PER_OCTAVE).abs() < 1e-9);
        assert!((offsets[1] + QP_UNITS_PER_OCTAVE).abs() < 1e-9);
        assert_eq!(offsets[2], 0.);
    }

    #[test]
    fn a_jump_is_owed_until_restored_or_the_source_moves() {
        let dsp = Dsp::new();
        let source = Picture::new(8, 8, 0).unwrap();
        let mut recon = Picture::new(8, 8, 0).unwrap();
        let mut t = ReuseTerm::new(true);
        let mut code = |t: &mut ReuseTerm, value: u8, sad: u32| {
            recon.plane_mut(PlaneIndex::Y).view_mut().fill(value);
            let analysis = pre(&[sad]);
            let coded = CodedFrame {
                key: false,
                sample_step: 16.,
                pre: Some(&analysis),
                previous: None,
            };
            t.observe(&dsp, (&source, &recon), (8, 8), coded);
            t.restore[0]
        };
        assert_eq!(code(&mut t, 1, 0), f64::INFINITY);
        // Error 1 -> 1.21 is within the spread, 1 -> 9 a jump...
        assert_eq!(code(&mut t, 1, 0), f64::INFINITY);
        assert_eq!(code(&mut t, 3, 0), 1.);
        // ...owed while it lasts, cleared once restored...
        assert_eq!(code(&mut t, 3, 0), 1.);
        assert_eq!(code(&mut t, 1, 0), f64::INFINITY);
        // ...or once the source moves by more than the old error (a mean
        // change of 4 per sample, 25 squared).
        assert_eq!(code(&mut t, 3, 0), 1.);
        assert_eq!(code(&mut t, 3, 4 * 64), f64::INFINITY);
    }

    #[test]
    fn inter_frames_keep_copied_cells_and_forget_moved_ones() {
        let dsp = Dsp::new();
        let mut source = Picture::new(16, 8, 0).unwrap();
        let mut recon = Picture::new(16, 8, 0).unwrap();
        let mut t = ReuseTerm::new(true);
        // Code the left cell at `left`, the right one at `right`, moved or
        // not, and return both errors.
        let mut code =
            |t: &mut ReuseTerm, source: &Picture, (left, right): (u8, u8), moved: bool| {
                let previous = recon.clone();
                let mut plane = recon.plane_mut(PlaneIndex::Y).view_mut();
                for y in 0..8 {
                    plane.row_mut(y)[..8].fill(left);
                    plane.row_mut(y)[8..].fill(right);
                }
                let mut analysis = pre(&[0, 0]);
                analysis.blocks.get_mut(1, 0).is_static = !moved;
                let coded = CodedFrame {
                    key: false,
                    sample_step: 16.,
                    pre: Some(&analysis),
                    previous: Some(&previous),
                };
                t.observe(&dsp, (source, &recon), (16, 8), coded);
                (t.error[0], t.error[1])
            };
        assert_eq!(code(&mut t, &source, (1, 1), false), (1., 1.));
        // A changed cell is measured; a moved one has no error.
        assert_eq!(code(&mut t, &source, (2, 2), true), (4., f64::INFINITY));
        // A static cell without an error is measured, copy or not.
        assert_eq!(code(&mut t, &source, (2, 2), false), (4., 4.));
        // A copy keeps its error (its source's noise aside).
        source.plane_mut(PlaneIndex::Y).view_mut().fill(1);
        assert_eq!(code(&mut t, &source, (2, 3), false), (4., 4.));
    }
}
