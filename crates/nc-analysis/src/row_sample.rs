//! The superblock rows a frame's frame-level scalars are measured on.
//!
//! The decisions made once per frame before coding (scene cut, the rate
//! controller's complexity, the noise estimate, the temporal structure's
//! motion signals, hold and repeat detection, the cadence depth, the
//! skip-intra gate) each read a frame-wide mean, share or median of the
//! per-block analysis. A [`RowSample`] has them read every `step`-th
//! superblock row instead, so that they can come from a small up-front pass
//! over those rows while the rest of the analysis runs row by row beside
//! coding. Per-block results are not affected: only the frame-level
//! aggregates read the sample.
//!
//! The sampled rows are `0, step, 2·step, …` (row 0 is always kept, so any
//! picture has a sample). Sums that callers read as frame totals are scaled
//! by [`RowSample::scale`] to the whole frame.

use std::borrow::Cow;

use crate::grid::Grid;
use crate::motion::SB;

/// Every `step`-th superblock row; a step of 1 is every row (the whole
/// frame).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowSample {
    step: usize,
}

impl Default for RowSample {
    fn default() -> Self {
        Self::ALL
    }
}

impl RowSample {
    /// Every superblock row.
    pub const ALL: Self = Self { step: 1 };

    /// Every `step`-th superblock row (0 reads as 1).
    #[must_use]
    pub fn every(step: usize) -> Self {
        Self { step: step.max(1) }
    }

    /// Whether this sample is the whole frame.
    #[must_use]
    pub fn is_all(self) -> bool {
        self.step == 1
    }

    /// Whether grid row `row` of a grid whose cells are `cell` luma samples
    /// high lies in a sampled superblock row.
    #[must_use]
    pub fn keeps(self, row: usize, cell: usize) -> bool {
        (row * cell / SB).is_multiple_of(self.step)
    }

    /// The sampled cells of `grid` (cells `cell` luma samples high), in
    /// raster order.
    pub fn cells<T>(self, grid: &Grid<T>, cell: usize) -> impl Iterator<Item = &T> {
        let cols = grid.cols().max(1);
        grid.cells()
            .chunks(cols)
            .enumerate()
            .filter(move |&(row, _)| self.keeps(row, cell))
            .flat_map(|(_, run)| run)
    }

    /// The sampled cells of `grid` as one slice: borrowed for the whole
    /// frame, gathered otherwise.
    #[must_use]
    pub fn slice<T: Clone>(self, grid: &Grid<T>, cell: usize) -> Cow<'_, [T]> {
        if self.is_all() {
            Cow::Borrowed(grid.cells())
        } else {
            Cow::Owned(self.cells(grid, cell).cloned().collect())
        }
    }

    /// How many cells of `grid` (cells `cell` luma samples high) are
    /// sampled.
    #[must_use]
    pub fn count<T>(self, grid: &Grid<T>, cell: usize) -> usize {
        let rows = (0..grid.rows())
            .filter(|&row| self.keeps(row, cell))
            .count();
        rows * grid.cols()
    }

    /// The factor that scales a sum over the sampled cells of `grid` to the
    /// whole grid.
    #[must_use]
    pub fn scale<T>(self, grid: &Grid<T>, cell: usize) -> f64 {
        let sampled = self.count(grid, cell);
        if sampled == 0 {
            1.0
        } else {
            grid.cells().len() as f64 / sampled as f64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preanalysis::BLOCK;

    /// A grid of 8x8 cells whose value is its row.
    fn rows_grid(cols: usize, rows: usize) -> Grid<usize> {
        Grid::from_cells(cols, rows, (0..rows).flat_map(|r| vec![r; cols]).collect())
    }

    #[test]
    fn every_row_is_the_whole_grid() {
        let grid = rows_grid(3, 20);
        let all = RowSample::ALL;
        assert_eq!(all.cells(&grid, BLOCK).count(), 60);
        assert!(matches!(all.slice(&grid, BLOCK), Cow::Borrowed(_)));
        assert!((all.scale(&grid, BLOCK) - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn every_fourth_superblock_row_of_8x8_cells() {
        // 40 cell rows = 5 superblock rows; rows 0 and 4 are sampled.
        let grid = rows_grid(2, 40);
        let sample = RowSample::every(4);
        let rows: Vec<usize> = sample.cells(&grid, BLOCK).copied().collect();
        let expected: Vec<usize> = (0..8).chain(32..40).flat_map(|r| [r, r]).collect();
        assert_eq!(rows, expected);
        assert_eq!(sample.count(&grid, BLOCK), 32);
        assert!((sample.scale(&grid, BLOCK) - 2.5).abs() < 1e-12);
    }

    #[test]
    fn superblock_cells_sample_their_own_rows() {
        let grid = rows_grid(1, 9);
        let rows: Vec<usize> = RowSample::every(4).cells(&grid, SB).copied().collect();
        assert_eq!(rows, [0, 4, 8]);
    }
}
