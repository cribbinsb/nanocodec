//! The temporal-reuse term of block AQ: still blocks are quantised as finely
//! as the number of later frames that will copy them warrants, and refined
//! again whenever their measured reconstruction error is worse than that.
//!
//! A block that later frames copy carries its distortion into each of them,
//! while its bits are paid once. Minimising `D·(1 + R) + λ·bits` for a block
//! reused by `R` later frames is the frame's problem at `λ / (1 + R)`, and
//! since λ grows with the squared quantiser step in every codec, its step is
//! the frame's divided by `sqrt(1 + R)`: [`REUSE_QP_PER_OCTAVE`] QP units
//! finer per octave of `1 + R` (x264's mb-tree and libaom's TPL derive the
//! same weight from a lookahead; this term measures it from the past).
//!
//! - `R` is measured, not set: a block still for `r` consecutive frames is
//!   expected to stay still for `r` more (the only scale-free estimate from a
//!   run length alone), and never past the next scheduled key, which codes
//!   every block again.
//! - The term is a fixed point, not a boost. Every frame the encoder
//!   measures each block's reconstruction error against its source; an
//!   inter frame refines a still block only while that error exceeds the
//!   distortion its reuse-weighted step delivers ([`expected_distortion`]),
//!   plus its source's own frame-to-frame change, which no reconstruction
//!   can remove (sensor noise: a copy holds an earlier frame's). A starved key, a
//!   scene cut, a loss recovery or a rate dip all leave still blocks above
//!   that level, so they are refined back whatever caused it; once refined,
//!   the gate closes and the blocks are copied for free.
//! - A key frame codes every block again, so every still block gets its
//!   reuse-weighted step there, ungated.

use nc_analysis::preanalysis::PreAnalysis;
use nc_analysis::still::StillMap;
use nc_common::{Picture, PlaneIndex, PlaneView};
use nc_dsp::{BlockSize, Dsp};

use crate::qp_cadence::{QP_UNITS_PER_OCTAVE, step_ratio};

/// QP units finer per octave of `1 + R` (reuse count): the step scales with
/// `(1 + R)^(-1/2)` because λ is proportional to the squared step.
const REUSE_QP_PER_OCTAVE: f64 = QP_UNITS_PER_OCTAVE / 2.;
/// Side of a measurement cell (the pre-analysis 8x8 grid).
const CELL: usize = 8;
/// Samples per cell.
const CELL_SAMPLES: f64 = (CELL * CELL) as f64;
/// Mean squared error of a uniform quantiser per squared step (`Δ²/12`):
/// the distortion of a block whose residual is coded at step `Δ`.
const UNIFORM_NOISE_PER_SQUARED_STEP: f64 = 1. / 12.;
/// Mean squared value per squared mean absolute value of a zero-mean
/// Gaussian (`π/2`): turns a cell's frame-to-frame SAD into the mean
/// squared change of its source.
const GAUSSIAN_SQUARE_PER_SQUARED_ABS: f64 = std::f64::consts::FRAC_PI_2;

/// What the reuse term needs to know about the frame being planned.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReuseFrame<'a> {
    /// The analysis' stillness of this frame (also on key frames).
    pub still: &'a StillMap,
    /// The frame's pre-analysis (each cell's change since the previous
    /// source frame).
    pub pre: &'a PreAnalysis,
    /// Whether every block is coded again (a key frame): the term is then
    /// applied without the error gate.
    pub key: bool,
    /// Frames until the next scheduled key frame, which ends every reuse
    /// (`None`: no key is scheduled).
    pub horizon: Option<u64>,
    /// Quantiser step of the frame in sample units (an orthonormal
    /// transform coefficient's step), for the error gate.
    pub sample_step: f64,
}

impl ReuseFrame<'_> {
    /// The reuse term of a key frame as one offset for the whole frame,
    /// for codecs without block quantizers: one step for every block
    /// minimises `Σ (1 + R_b)·D(Δ) + λ·bits` at `λ / mean(1 + R_b)`, so
    /// the frame takes the reuse offset of the mean weight.
    pub fn frame_offset(&self) -> f64 {
        let runs = self.still.runs.cells();
        if runs.is_empty() {
            return 0.;
        }
        let weight: f64 = runs
            .iter()
            .map(|&run| 1. + self.reuse(run) as f64)
            .sum::<f64>()
            / runs.len() as f64;
        reuse_offset(weight - 1.)
    }

    /// Later frames expected to reuse a block still for `run` frames.
    fn reuse(&self, run: u8) -> u64 {
        self.horizon
            .map_or(u64::from(run), |h| h.min(u64::from(run)))
    }
}

/// Per-cell reconstruction error of one stream.
#[derive(Debug, Default)]
pub(crate) struct ReuseTerm {
    cols: usize,
    /// Mean squared luma error of every cell's reconstruction against its
    /// source after the last coded frame; empty before the first.
    error: Vec<f64>,
}

impl ReuseTerm {
    /// Add every cell's reuse offset, in QP units (negative is finer), to
    /// `offsets`, a `cols`-wide grid of the same cells, for a codec that
    /// codes one quantizer per aligned square of `1 << square_log2` cells.
    ///
    /// The error gate decides per square, since the square shares one
    /// quantizer: when its still cells together are worse than their
    /// reuse-weighted steps deliver, all of them get their offset (the ones
    /// already good enough quantise to nearly nothing more at a finer
    /// step); a gate per cell left most of a 64x64 AV1 superblock at the
    /// frame quantizer once the pooled mean diluted the few open cells
    /// (synthetic static texture, qindex 140: no refinement in 60 frames).
    pub fn add_offsets(
        &self,
        frame: &ReuseFrame<'_>,
        cols: usize,
        square_log2: u8,
        offsets: &mut [f64],
    ) {
        let runs = frame.still.runs.cells();
        if frame.still.blocks.cols() != cols || runs.len() != offsets.len() || cols == 0 {
            return;
        }
        let measured = self.cols == cols && self.error.len() == offsets.len();
        if !frame.key && !measured {
            return;
        }
        let blocks = frame.pre.blocks.cells();
        let finer = |cell: usize| {
            let reuse = frame.reuse(runs[cell]);
            (reuse > 0).then(|| reuse_offset(reuse as f64))
        };
        // How far a still cell's error is above what it should be.
        let excess = |cell: usize, finer: f64| {
            self.error[cell]
                - expected_distortion(frame.sample_step * step_ratio(finer))
                - source_change(blocks.get(cell).and_then(|b| b.sad_prev))
        };
        let rows = offsets.len() / cols;
        let side = 1usize << square_log2;
        for row0 in (0..rows).step_by(side) {
            for col0 in (0..cols).step_by(side) {
                let cells: Vec<(usize, f64)> = (row0..(row0 + side).min(rows))
                    .flat_map(|row| {
                        (col0..(col0 + side).min(cols)).map(move |col| row * cols + col)
                    })
                    .filter_map(|cell| finer(cell).map(|f| (cell, f)))
                    .collect();
                let needed =
                    frame.key || cells.iter().map(|&(c, f)| excess(c, f)).sum::<f64>() > 0.;
                if needed {
                    for (cell, f) in cells {
                        offsets[cell] += f;
                    }
                }
            }
        }
    }

    /// Measure every cell's reconstruction error after coding a frame:
    /// the cells of the pre-analysis grid over `width` x `height` visible
    /// luma samples. `source` and `recon` are the coded pictures, which
    /// cover whole cells (the coded size is a multiple of the smallest
    /// block), so an edge cell is measured over its coded padding too.
    pub fn observe(
        &mut self,
        dsp: &Dsp,
        source: &Picture,
        recon: &Picture,
        width: usize,
        height: usize,
    ) {
        let size = BlockSize::new(CELL, CELL).expect("8x8 is a block size");
        let (source, recon) = (
            source.plane(PlaneIndex::Y).view(),
            recon.plane(PlaneIndex::Y).view(),
        );
        let (cols, rows) = (width.div_ceil(CELL), height.div_ceil(CELL));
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

    #[test]
    fn reuse_weight_follows_lambda_over_one_plus_reuse() {
        // Reused by 3 later frames: λ/4, so half the step (6 QP units).
        assert!((reuse_offset(3.) + QP_UNITS_PER_OCTAVE).abs() < 1e-12);
    }

    #[test]
    fn inter_frames_refine_only_cells_worse_than_their_reuse_step() {
        let map = still(vec![3, 3, 0]);
        let unchanged = pre(&[0; 3]);
        let term = ReuseTerm {
            cols: 3,
            // Step 16 at reuse 3 is step 8: expected error 64/12.
            error: vec![50., 1., 50.],
        };
        let frame = ReuseFrame {
            still: &map,
            pre: &unchanged,
            key: false,
            horizon: None,
            sample_step: 16.,
        };
        let mut offsets = [0.; 3];
        term.add_offsets(&frame, 3, 0, &mut offsets);
        assert_eq!(offsets, [-QP_UNITS_PER_OCTAVE, 0., 0.]);
        // Source noise no coding removes (a mean change of 6 per sample:
        // 56.5 squared) keeps the gate shut.
        let noisy_source = pre(&[6 * 64; 3]);
        let noisy = ReuseFrame {
            pre: &noisy_source,
            ..frame
        };
        let mut offsets = [0.; 3];
        term.add_offsets(&noisy, 3, 0, &mut offsets);
        assert_eq!(offsets, [0.; 3]);
    }

    #[test]
    fn keys_refine_every_still_cell_up_to_the_next_key() {
        let map = still(vec![200, 0]);
        let unchanged = pre(&[0; 2]);
        let frame = ReuseFrame {
            still: &map,
            pre: &unchanged,
            key: true,
            horizon: Some(3),
            sample_step: 16.,
        };
        let mut offsets = [0.; 2];
        ReuseTerm::default().add_offsets(&frame, 2, 0, &mut offsets);
        assert_eq!(offsets, [-QP_UNITS_PER_OCTAVE, 0.]);
        // As one frame offset: mean weight (4 + 1) / 2.
        assert!((frame.frame_offset() - reuse_offset(1.5)).abs() < 1e-12);
    }
}
