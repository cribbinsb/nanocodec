//! The temporal-reuse term of block AQ: a still block whose reconstruction
//! has become worse than its long-run quality is refined back, at the price
//! its reuse by later frames warrants.
//!
//! A still block is coded once and then copied, so a poor copy stays poor:
//! a starved key, a scene cut, a loss recovery, an intra refresh, a looping
//! source or a rate dip all leave still content worse than the stream can
//! afford, and nothing in ordinary mode decision notices (the residual of a
//! copy sits under the frame quantizer's dead zone). This term measures
//! every 8x8 cell's reconstruction error after every frame and makes the
//! long-run quality a fixed point the encoder returns to:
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
//! - **Gate.** An inter frame refines a still cell once when it is worse
//!   than its target beyond the measurement spread and its source's own
//!   frame-to-frame change (sensor noise: a copy holds an earlier frame's),
//!   and its price step can still lower its error. What that one
//!   refinement buys is what the cell is owed, so the cells are then
//!   copied for free: the term costs nothing where nothing degraded.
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

use nc_analysis::preanalysis::PreAnalysis;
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
pub(crate) struct CodedFrame {
    /// Whether every block was coded again (a key frame).
    pub key: bool,
    /// The frame quantizer's step in sample units.
    pub sample_step: f64,
}

/// Per-cell reconstruction history of one stream.
#[derive(Debug)]
pub(crate) struct ReuseTerm {
    /// Whether the codec codes the offsets per block (else one per frame).
    per_block: bool,
    cols: usize,
    /// Mean squared luma error of every cell's reconstruction against its
    /// source after the last coded frame; empty before the first.
    error: Vec<f64>,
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
    /// Mean squared frame-to-frame change of every cell's source in the
    /// frame being coded.
    change: Vec<f64>,
    /// Offset of every cell in the frame being coded, QP units.
    offsets: Vec<f64>,
    /// Whether each cell is still in the frame being coded: inter frames
    /// measure only those (an unmeasured cell's error is infinite).
    watch: Vec<bool>,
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
            restore: Vec::new(),
            attempt: Vec::new(),
            coded_error: Vec::new(),
            coded_step: Vec::new(),
            change: Vec::new(),
            offsets: Vec::new(),
            watch: Vec::new(),
            row_scratch: Vec::new(),
        }
    }

    /// Every cell's offset in the planned frame, in QP units relative to
    /// the inter level (negative is finer), on the pre-analysis grid.
    pub fn offsets(&self) -> &[f64] {
        &self.offsets
    }

    /// The planned offsets as one offset for the whole frame (their mean),
    /// for codecs without block quantizers.
    pub fn frame_offset(&self) -> f64 {
        if self.offsets.is_empty() {
            return 0.;
        }
        self.offsets.iter().sum::<f64>() / self.offsets.len() as f64
    }

    /// Plan the offsets of `frame`.
    pub fn plan(&mut self, frame: &ReuseFrame<'_>) {
        let cols = frame.still.blocks.cols();
        let runs = frame.still.runs.cells();
        self.change.clear();
        self.change.extend(
            frame
                .pre
                .blocks
                .cells()
                .iter()
                .map(|b| source_change(b.sad_prev)),
        );
        self.watch.clear();
        self.watch.extend(runs.iter().map(|&run| run > 0));
        self.offsets.clear();
        self.offsets.resize(runs.len(), 0.);
        let measured = self.cols == cols && self.error.len() == runs.len();
        if !measured || self.change.len() != runs.len() || cols == 0 {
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
        let price = |cell: usize| {
            let reuse = frame.reuse(runs[cell]);
            let noise_step = step_for_distortion(self.change[cell] / NOISE_REALISATIONS);
            let offset = reuse_offset(reuse as f64).max(offset_to(noise_step, frame.sample_step));
            (reuse > 0 && offset < 0.).then_some(offset)
        };
        for cell in (0..runs.len()).filter(|&cell| runs[cell] > 0) {
            let Some(price) = price(cell) else { continue };
            if frame.key {
                // Keep the cell no worse than it is (or at its target), at
                // no more than its price: the step of its last coding
                // scaled to that error.
                let keep = self.error[cell].min(target(cell));
                let keep_step = self.coded_step[cell]
                    * (keep / self.coded_error[cell].max(f64::MIN_POSITIVE)).sqrt();
                self.offsets[cell] = price.max(offset_to(keep_step, frame.sample_step).min(0.));
                continue;
            }
            // Refine a degraded cell, and only where its price step can
            // still lower its error (a residual whose error is below that
            // step's quantisation noise codes to nothing).
            let error = self.error[cell];
            // Not measured last frame (newly still): nothing to compare.
            let measured = error.is_finite();
            let refinable =
                measured && error > expected_distortion(frame.sample_step * step_ratio(price));
            let finer = price < self.attempt[cell] - REUSE_QP_PER_OCTAVE;
            if refinable && finer && error > degraded_from(cell) + self.change[cell] {
                self.offsets[cell] = price;
            }
        }
    }

    /// Measure every cell's reconstruction error after coding the planned
    /// frame (`coded`): the cells of the pre-analysis grid over `width` x
    /// `height` visible luma samples. `source` and `recon` are the coded
    /// pictures, which cover whole cells (the coded size is a multiple of
    /// the smallest block), so an edge cell is measured over its padding.
    pub fn observe(
        &mut self,
        dsp: &Dsp,
        (source, recon): (&Picture, &Picture),
        (width, height): (usize, usize),
        coded: CodedFrame,
    ) {
        let (source, recon) = (
            source.plane(PlaneIndex::Y).view(),
            recon.plane(PlaneIndex::Y).view(),
        );
        let (cols, rows) = (width.div_ceil(CELL), height.div_ceil(CELL));
        let fresh = self.cols != cols || self.restore.len() != cols * rows;
        self.cols = cols;
        let previous = std::mem::take(&mut self.error);
        if fresh || coded.key || self.watch.len() != cols * rows {
            // A key's error is every cell's coding history.
            self.row_scratch.resize(cols, Variance::default());
            for row in 0..rows {
                let (y, width) = (row * CELL, cols * CELL);
                dsp.variance_8x8_row(
                    &cell_row(&source, y, width),
                    &cell_row(&recon, y, width),
                    &mut self.row_scratch,
                );
                self.error.extend(
                    self.row_scratch
                        .iter()
                        .map(|v| f64::from(v.sse) / CELL_SAMPLES),
                );
            }
        } else {
            // Inter frames only need the still cells (on moving content
            // the term then costs almost nothing).
            let size = BlockSize::new(CELL, CELL).expect("8x8 is a block size");
            self.error
                .extend(self.watch.iter().enumerate().map(|(cell, &watch)| {
                    if !watch {
                        return f64::INFINITY;
                    }
                    let (x, y) = ((cell % cols) * CELL, (cell / cols) * CELL);
                    let sse = dsp
                        .variance(size, &cell_at(&source, x, y), &cell_at(&recon, x, y))
                        .sse;
                    f64::from(sse) / CELL_SAMPLES
                }));
        }
        if fresh {
            self.restore.clear();
            self.restore.resize(self.error.len(), f64::INFINITY);
            self.attempt.clear();
            self.attempt.resize(self.error.len(), f64::INFINITY);
            self.coded_error.clone_from(&self.error);
            self.coded_step.clear();
            self.coded_step.resize(self.error.len(), coded.sample_step);
            return;
        }
        let per_block = self.per_block && self.offsets.len() == self.error.len();
        for cell in 0..self.error.len() {
            let offset = if per_block { self.offsets[cell] } else { 0. };
            if coded.key || offset < 0. {
                self.coded_error[cell] = self.error[cell];
                self.coded_step[cell] = coded.sample_step * step_ratio(offset);
            }
        }
        for (cell, &before) in previous.iter().enumerate() {
            let error = self.error[cell];
            let change = self.change.get(cell).copied().unwrap_or(f64::INFINITY);
            if per_block && !coded.key && self.offsets[cell] < 0. {
                self.attempt[cell] = self.offsets[cell];
            }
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
}

/// The cell at `(x, y)` of a coded plane.
fn cell_at<'a>(view: &PlaneView<'a>, x: usize, y: usize) -> PlaneView<'a> {
    view.sub_view(x, y, CELL, CELL)
        .expect("the coded picture covers whole cells")
}

/// The `width` samples by one cell of rows from row `y` of a coded plane.
fn cell_row<'a>(view: &PlaneView<'a>, y: usize, width: usize) -> PlaneView<'a> {
    view.sub_view(0, y, width, CELL)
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

    /// A one-row pre-analysis whose cells changed by `sad_prev` each.
    fn pre(sad_prev: &[u32]) -> PreAnalysis {
        let cells = sad_prev
            .iter()
            .map(|&sad| BlockStats {
                sad_prev: Some(sad),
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
            change: vec![0.; cells],
            coded_error: vec![LEVEL; cells],
            coded_step: vec![16.; cells],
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
        let mut code = |t: &mut ReuseTerm, value: u8, change: f64| {
            recon.plane_mut(PlaneIndex::Y).view_mut().fill(value);
            t.change = vec![change];
            let coded = CodedFrame {
                key: false,
                sample_step: 16.,
            };
            t.observe(&dsp, (&source, &recon), (8, 8), coded);
            t.restore[0]
        };
        assert_eq!(code(&mut t, 1, 0.), f64::INFINITY);
        // Error 1 -> 1.21 is within the spread, 1 -> 9 a jump...
        assert_eq!(code(&mut t, 1, 0.), f64::INFINITY);
        assert_eq!(code(&mut t, 3, 0.), 1.);
        // ...owed while it lasts, cleared once restored...
        assert_eq!(code(&mut t, 3, 0.), 1.);
        assert_eq!(code(&mut t, 1, 0.), f64::INFINITY);
        // ...or once the source moves by more than the old error.
        assert_eq!(code(&mut t, 3, 0.), 1.);
        assert_eq!(code(&mut t, 3, 20.), f64::INFINITY);
    }
}
