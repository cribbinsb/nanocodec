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
//! - **Target.** A cell's long-run quality is the better of what it has
//!   achieved since its content last changed (`best`: the lowest error since
//!   the source moved by more than that error) and what coding it at the
//!   inter level would deliver: the error of its last coding scaled by the
//!   squared ratio of the steps (distortion grows with the squared step).
//!   The first restores content a later frame degraded; the second lifts
//!   content that never was coded well (a starved first key).
//! - **Gate.** An inter frame refines a quantizer square while its still
//!   cells together are worse than their targets, beyond their source's own
//!   frame-to-frame change (sensor noise: a copy holds an earlier frame's).
//!   Once refined the gate closes and the cells are copied for free, so the
//!   term costs nothing where nothing degraded.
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
//!   its target (the inter level's step where the target is the level's),
//!   no finer than its price.
//!
//! Measured: `crates/nc-cli/tests/static_recovery.rs`; the looped waterfall
//! in `docs/handoff/rate-control.md`.

use nc_analysis::preanalysis::PreAnalysis;
use nc_analysis::still::StillMap;
use nc_common::{Picture, PlaneIndex, PlaneView};
use nc_dsp::{BlockSize, Dsp};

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
/// Spread allowed above a cell's best error before it counts as degraded:
/// three standard deviations of a mean squared error over a cell's 64
/// samples (a Gaussian error's square has relative deviation `sqrt(2)`, so
/// the mean of 64 has `sqrt(2/64)`). Copies of an unchanged reconstruction
/// fluctuate within it with the source's noise; a degraded re-coding (the
/// looped waterfall's periodic key: 3.5x) is far outside it.
const BEST_TOLERANCE: f64 = 1. + TOLERANCE_SIGMAS * std::f64::consts::SQRT_2 / CELL as f64;
/// Standard deviations of [`BEST_TOLERANCE`].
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
    /// log2 of the side, in cells, of a square sharing one quantizer;
    /// `None` for codecs with one quantizer per frame.
    square_log2: Option<u8>,
    cols: usize,
    /// Mean squared luma error of every cell's reconstruction against its
    /// source after the last coded frame; empty before the first.
    error: Vec<f64>,
    /// The lowest such error since the cell's source last changed by more.
    best: Vec<f64>,
    /// Error and sample step of every cell's last coding (key frames and
    /// refinements; other inter frames copy still cells).
    coded_error: Vec<f64>,
    coded_step: Vec<f64>,
    /// Mean squared frame-to-frame change of every cell's source in the
    /// frame being coded.
    change: Vec<f64>,
    /// Offset of every cell in the frame being coded, QP units.
    offsets: Vec<f64>,
}

impl ReuseTerm {
    /// A term for a codec coding one quantizer per aligned square of
    /// `1 << block_qp_log2` luma samples (`CodecBackend::BLOCK_QP_LOG2`),
    /// or (`None`) one per frame.
    pub fn new(block_qp_log2: Option<u8>) -> Self {
        Self {
            square_log2: block_qp_log2.map(|log2| log2.saturating_sub(CELL_LOG2)),
            cols: 0,
            error: Vec::new(),
            best: Vec::new(),
            coded_error: Vec::new(),
            coded_step: Vec::new(),
            change: Vec::new(),
            offsets: Vec::new(),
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
        let target = |cell: usize| self.best[cell].min(at_level(cell));
        // Both are noisy measurements (the best is a minimum of them): a
        // copy is worse than its target only beyond their spread.
        let degraded_from = |cell: usize| target(cell) * BEST_TOLERANCE;
        // A still cell's price: its reuse-weighted offset, never finer than
        // the step whose quantisation noise is its source's own noise.
        let price = |cell: usize| {
            let reuse = frame.reuse(runs[cell]);
            let noise_step = step_for_distortion(self.change[cell] / NOISE_REALISATIONS);
            let offset = reuse_offset(reuse as f64).max(offset_to(noise_step, frame.sample_step));
            (reuse > 0 && offset < 0.).then_some(offset)
        };
        let rows = runs.len() / cols;
        let side = 1usize << self.square_log2.unwrap_or(0);
        for row0 in (0..rows).step_by(side) {
            for col0 in (0..cols).step_by(side) {
                let cells: Vec<(usize, f64)> = (row0..(row0 + side).min(rows))
                    .flat_map(|row| {
                        (col0..(col0 + side).min(cols)).map(move |col| row * cols + col)
                    })
                    .filter_map(|cell| price(cell).map(|p| (cell, p)))
                    .collect();
                if frame.key {
                    // Keep each cell's target, at no more than its price: the
                    // step of its last coding scaled to the target error.
                    for (cell, price) in cells {
                        let keep_step = self.coded_step[cell]
                            * (target(cell) / self.coded_error[cell].max(f64::MIN_POSITIVE)).sqrt();
                        let keep = offset_to(keep_step, frame.sample_step);
                        self.offsets[cell] = price.max(keep.min(0.));
                    }
                    continue;
                }
                let excess: f64 = cells
                    .iter()
                    .map(|&(cell, _)| self.error[cell] - degraded_from(cell) - self.change[cell])
                    .sum();
                if excess > 0. {
                    for (cell, price) in cells {
                        self.offsets[cell] = price;
                    }
                }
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
        let size = BlockSize::new(CELL, CELL).expect("8x8 is a block size");
        let (source, recon) = (
            source.plane(PlaneIndex::Y).view(),
            recon.plane(PlaneIndex::Y).view(),
        );
        let (cols, rows) = (width.div_ceil(CELL), height.div_ceil(CELL));
        let fresh = self.cols != cols || self.best.len() != cols * rows;
        self.cols = cols;
        self.error.clear();
        for row in 0..rows {
            for col in 0..cols {
                let (x, y) = (col * CELL, row * CELL);
                let sse = dsp
                    .variance(size, &cell(&source, x, y), &cell(&recon, x, y))
                    .sse;
                self.error.push(f64::from(sse) / CELL_SAMPLES);
            }
        }
        if fresh {
            self.best.clone_from(&self.error);
            self.coded_error.clone_from(&self.error);
            self.coded_step.clear();
            self.coded_step.resize(self.error.len(), coded.sample_step);
            return;
        }
        let per_block = self.square_log2.is_some() && self.offsets.len() == self.error.len();
        for cell in 0..self.error.len() {
            let offset = if per_block { self.offsets[cell] } else { 0. };
            if coded.key || offset < 0. {
                self.coded_error[cell] = self.error[cell];
                self.coded_step[cell] = coded.sample_step * step_ratio(offset);
            }
        }
        for (cell, (best, &error)) in self.best.iter_mut().zip(&self.error).enumerate() {
            // A source that moved by more than the best error makes that
            // reconstruction history meaningless: start again from now.
            let moved = self.change.get(cell).is_none_or(|&c| c > *best);
            *best = if moved { error } else { best.min(error) };
        }
    }
}

/// The cell at `(x, y)` of a coded picture's plane.
fn cell<'a>(view: &PlaneView<'a>, x: usize, y: usize) -> PlaneView<'a> {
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

    /// A term over `error.len()` cells that has seen `best`, last coded
    /// every cell at step 16 with error [`LEVEL`], and now measures `error`.
    fn term(best: Vec<f64>, error: Vec<f64>) -> ReuseTerm {
        let cells = error.len();
        ReuseTerm {
            cols: cells,
            change: vec![0.; cells],
            coded_error: vec![LEVEL; cells],
            coded_step: vec![16.; cells],
            error,
            best,
            ..ReuseTerm::new(Some(0))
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
        // Degraded from its best (5 -> 9), worse than the level (50), at
        // its best (5), and degraded but not still.
        let mut t = term(vec![5., 50., 5., 5.], vec![9., 50., 5., 50.]);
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
        // Best 21.3/4 needs half the step (-6, the price at reuse 3); best
        // 21.3/64 would need an eighth, more than the price allows.
        let mut t = term(vec![LEVEL / 4., LEVEL / 64., 1.], vec![1.; 3]);
        t.plan(&frame);
        let offsets = t.offsets();
        assert!((offsets[0] + QP_UNITS_PER_OCTAVE).abs() < 1e-9);
        assert!((offsets[1] + QP_UNITS_PER_OCTAVE).abs() < 1e-9);
        assert_eq!(offsets[2], 0.);
    }

    #[test]
    fn the_best_error_restarts_when_the_source_moves() {
        let dsp = Dsp::new();
        let source = Picture::new(8, 8, 0).unwrap();
        let mut recon = Picture::new(8, 8, 0).unwrap();
        let mut t = ReuseTerm::new(Some(0));
        let mut code = |t: &mut ReuseTerm, value: u8, change: f64| {
            recon.plane_mut(PlaneIndex::Y).view_mut().fill(value);
            t.change = vec![change];
            let coded = CodedFrame {
                key: false,
                sample_step: 16.,
            };
            t.observe(&dsp, (&source, &recon), (8, 8), coded);
        };
        // Error 4, then a better 1: the best follows the minimum...
        code(&mut t, 2, 0.);
        code(&mut t, 1, 0.);
        code(&mut t, 2, 0.);
        assert_eq!((t.error[0], t.best[0]), (4., 1.));
        // ...until the source moves by more than it.
        code(&mut t, 2, 9.);
        assert_eq!(t.best[0], 4.);
    }
}
