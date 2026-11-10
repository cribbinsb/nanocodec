//! Spatial adaptive quantization: a per-block quantizer offset from the
//! block's luma variance.
//!
//! Detailed (high-variance) blocks mask quantization noise, flat blocks show
//! it, so moving bits from the first to the second at equal rate improves
//! perceived quality (x264's and libvpx's variance AQ; the idea, not their
//! code). The offset of a block is
//! `strength * (log2(variance) - mean log2 variance of the frame)` in QP
//! units, clamped to `±rate.aq_max_offset`; finer where flatter than average.
//!
//! The analysis already has every 8x8 block's sum of squared deviations
//! (`PreAnalysis`), so no pixel pass is added. Offsets are converted to the
//! codec's native quantizer through its step table, so a QP unit means the
//! same step ratio in every codec. Only backends with block-level QP syntax
//! (`CodecBackend::SUPPORTS_BLOCK_QP`) receive non-zero offsets. Cells are
//! pooled per aligned square of the codec's quantizer granularity
//! (`CodecBackend::BLOCK_QP_LOG2`), so every leaf inside one shares its
//! offset, and rate control budgets the offsets the codec can code.

use nc_analysis::preanalysis::PreAnalysis;

use crate::params::RateParams;
use crate::partition::Block;
use crate::qp_cadence::{nearest_quantizer, step_ratio};

/// Side of a pre-analysis cell (8x8 luma).
const CELL_LOG2: u8 = 3;
/// Samples per cell, the divisor of `sum_sq_dev` for the variance.
const CELL_SAMPLES: f64 = 64.;
/// Variance floor, so flat blocks do not dominate the log mean.
const MIN_VARIANCE: f64 = 1.;

/// Per-frame variance AQ state of one encoder.
#[derive(Debug)]
pub(crate) struct VarianceAq {
    strength: f64,
    /// Largest offset either way, in QP units (`rate.aq_max_offset`).
    max_offset: f64,
    /// log2 of the side of the square sharing one offset
    /// (`CodecBackend::BLOCK_QP_LOG2`).
    unit_log2: u8,
    cols: usize,
    /// log2 variance of every cell of the current frame.
    log_variance: Vec<f64>,
    /// Expected share of the frame's bits of every cell (rate control's
    /// block-offset weight): its residual activity, temporal where the
    /// pre-analysis has a previous frame, spatial otherwise.
    bit_weight: Vec<f64>,
    mean: f64,
}

impl VarianceAq {
    /// `None` when `rate.aq_strength` is 0 (AQ off). Offsets are planned
    /// per aligned `1 << unit_log2` square (cells of 8x8 at 3 or below).
    pub fn new(params: &RateParams, unit_log2: u8) -> Option<Self> {
        (params.aq_strength > 0.).then(|| Self {
            strength: f64::from(params.aq_strength),
            max_offset: f64::from(params.aq_max_offset),
            unit_log2,
            cols: 0,
            log_variance: Vec::new(),
            bit_weight: Vec::new(),
            mean: 0.,
        })
    }

    /// Measure the frame from its pre-analysis.
    pub fn plan(&mut self, pre: &PreAnalysis) {
        self.cols = pre.blocks.cols();
        self.log_variance.clear();
        self.log_variance.extend(pre.blocks.cells().iter().map(|b| {
            (f64::from(b.sum_sq_dev) / CELL_SAMPLES)
                .max(MIN_VARIANCE)
                .log2()
        }));
        self.bit_weight.clear();
        self.bit_weight.extend(
            pre.blocks
                .cells()
                .iter()
                .map(|b| 1. + f64::from(b.sad_prev.unwrap_or(b.sum_sq_dev)).sqrt()),
        );
        let count = self.log_variance.len().max(1) as f64;
        self.mean = self.log_variance.iter().sum::<f64>() / count;
        if self.unit_log2 > CELL_LOG2 {
            self.pool_units();
        }
    }

    /// Give every cell the mean log variance of its quantizer square (the
    /// cells of it inside the picture), so each leaf and each cell of rate
    /// control's estimate carries the offset the codec can code there.
    fn pool_units(&mut self) {
        let rows = self.log_variance.len() / self.cols;
        let side = 1usize << (self.unit_log2 - CELL_LOG2);
        for row0 in (0..rows).step_by(side) {
            for col0 in (0..self.cols).step_by(side) {
                let (row1, col1) = ((row0 + side).min(rows), (col0 + side).min(self.cols));
                let index = |row: usize, col: usize| row * self.cols + col;
                let sum: f64 = (row0..row1)
                    .flat_map(|row| (col0..col1).map(move |col| (row, col)))
                    .map(|(row, col)| self.log_variance[index(row, col)])
                    .sum();
                let mean = sum / ((row1 - row0) * (col1 - col0)) as f64;
                for row in row0..row1 {
                    self.log_variance[index(row, col0)..index(row, col1)].fill(mean);
                }
            }
        }
    }

    /// `(expected bits weight, offset in QP units)` of every cell: the
    /// frame's planned block offsets, for rate control's budgeting. Bits
    /// concentrate in active cells, so an area weight would let the many
    /// cheap flat cells that AQ refines dominate the estimate.
    pub fn cells(&self) -> impl Iterator<Item = (f64, f64)> + '_ {
        self.bit_weight
            .iter()
            .zip(&self.log_variance)
            .map(|(&w, lv)| {
                (
                    w,
                    (self.strength * (lv - self.mean)).clamp(-self.max_offset, self.max_offset),
                )
            })
    }

    /// Expected bits weight of `block`: the sum over the cells it covers.
    pub fn block_weight(&self, block: &Block) -> f64 {
        if self.cols == 0 {
            return 0.;
        }
        let rows = self.bit_weight.len() / self.cols;
        let (width, height) = cell_extent(block);
        let (col0, row0) = (block.x >> CELL_LOG2, block.y >> CELL_LOG2);
        (row0..(row0 + height).min(rows))
            .flat_map(|row| (col0..(col0 + width).min(self.cols)).map(move |col| (row, col)))
            .map(|(row, col)| self.bit_weight[row * self.cols + col])
            .sum()
    }

    /// Offset of `block` in QP units: from the mean log variance of the
    /// cells it covers inside the picture.
    pub fn offset_qp(&self, block: &Block) -> f64 {
        if self.cols == 0 {
            return 0.;
        }
        let rows = self.log_variance.len() / self.cols;
        let (width, height) = cell_extent(block);
        let (col0, row0) = (block.x >> CELL_LOG2, block.y >> CELL_LOG2);
        let (mut sum, mut count) = (0., 0.);
        for row in row0..(row0 + height).min(rows) {
            for col in col0..(col0 + width).min(self.cols) {
                sum += self.log_variance[row * self.cols + col];
                count += 1.;
            }
        }
        if count == 0. {
            return 0.;
        }
        (self.strength * (sum / count - self.mean)).clamp(-self.max_offset, self.max_offset)
    }
}

/// `(width, height)` of `block` in cells (at least one each).
fn cell_extent(block: &Block) -> (usize, usize) {
    let cells = |log2: u8| (1usize << log2 >> CELL_LOG2).max(1);
    (cells(block.log2_width), cells(block.log2_height))
}

/// A QP-unit offset as a native quantizer offset from `quantizer`, within
/// `bounds`, through the codec's step table.
pub(crate) fn native_offset(steps: &[f64], bounds: (u32, u32), quantizer: u32, offset: f64) -> i16 {
    if offset == 0. {
        return 0;
    }
    let target = steps[quantizer as usize] * step_ratio(offset);
    (i64::from(nearest_quantizer(steps, bounds, target)) - i64::from(quantizer)) as i16
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::ParamOverrides;
    use nc_analysis::grid::Grid;
    use nc_analysis::preanalysis::BlockStats;

    #[test]
    fn flat_blocks_get_finer_and_busy_blocks_coarser() {
        let mut o = ParamOverrides::default();
        o.set("rate.aq_strength", 1.);
        let mut aq = VarianceAq::new(&RateParams::from_overrides(&o), 0).unwrap();
        // Left half flat (variance 4), right half busy (variance 256).
        let cells = (0..4)
            .map(|i| BlockStats {
                sum_sq_dev: if i % 2 == 0 { 4 * 64 } else { 256 * 64 },
                ..BlockStats::default()
            })
            .collect();
        aq.plan(&PreAnalysis {
            blocks: Grid::from_cells(2, 2, cells),
            static_fraction: 0.,
            mean_luma: 0.,
        });
        let block = |x| Block::square(x, 0, 3);
        assert!((aq.offset_qp(&block(0)) + 3.).abs() < 1e-9);
        assert!((aq.offset_qp(&block(8)) - 3.).abs() < 1e-9);
        let steps: Vec<f64> = (0..52).map(|q| step_ratio(f64::from(q))).collect();
        assert_eq!(native_offset(&steps, (0, 51), 30, -3.), -3);
        assert_eq!(native_offset(&steps, (0, 51), 50, 3.), 1);
        assert!(VarianceAq::new(&RateParams::default(), 0).is_none());
    }

    #[test]
    fn leaves_share_the_offset_of_their_quantizer_square() {
        let mut o = ParamOverrides::default();
        o.set("rate.aq_strength", 1.);
        let mut aq = VarianceAq::new(&RateParams::from_overrides(&o), 4).unwrap();
        // One 16x16 square: a flat and a busy column; a busy square beside it.
        let cells = (0..8)
            .map(|i| BlockStats {
                sum_sq_dev: if i % 4 == 0 { 4 * 64 } else { 256 * 64 },
                ..BlockStats::default()
            })
            .collect();
        aq.plan(&PreAnalysis {
            blocks: Grid::from_cells(4, 2, cells),
            static_fraction: 0.,
            mean_luma: 0.,
        });
        let leaf = |x, y| aq.offset_qp(&Block::square(x, y, 3));
        let square = aq.offset_qp(&Block::square(0, 0, 4));
        for (x, y) in [(0, 0), (8, 0), (0, 8), (8, 8)] {
            assert!((leaf(x, y) - square).abs() < 1e-9);
        }
        assert!(leaf(0, 0) < leaf(16, 0));
    }
}
