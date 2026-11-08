//! Per-picture state of already coded blocks, at 8x8 luma granularity (the
//! minimum CU): what later blocks need for contexts, motion vector
//! prediction (HEVC §8.5.3.2) and the deblocking filter (§8.7.2).
//!
//! Every CU is at least 8x8 and every transform block of luma is at least
//! 8x8, so one cell never straddles two CUs or two luma transform blocks.

use nc_encoder::Mv;

use crate::headers::{LOG2_CTB, LOG2_MIN_CB};

/// log2 of the minimum transform block (4x4), the unit of the z-scan order.
const LOG2_MIN_TB: usize = 2;

/// `v` with its bits spread to the even bit positions (bit `i` → bit `2i`),
/// for the 4-bit block coordinates inside a 64x64 CTB.
const SPREAD_BITS: [usize; 16] = [0, 1, 4, 5, 16, 17, 20, 21, 64, 65, 68, 69, 80, 81, 84, 85];

/// What is known about one 8x8 cell of the current picture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cell {
    /// The CU covering the cell is intra coded.
    pub intra: bool,
    /// Luma intra prediction mode of an intra CU (for `MPM` derivation).
    pub intra_mode: u8,
    /// The CU covering the cell is skipped (`cu_skip_flag`).
    pub skip: bool,
    /// Motion vector of the (single) prediction unit, inter CUs only.
    pub mv: Mv,
    /// `CtDepth` of the covering CU.
    pub depth: u8,
    /// The luma transform block covering the cell has coefficients.
    pub luma_coded: bool,
    /// Identifier of the covering CU (unique within the picture).
    pub cu: u32,
    /// Identifier of the covering luma transform block.
    pub tu: u32,
}

/// The cell grid of one picture.
#[derive(Debug, Clone)]
pub struct Grid {
    cells: Vec<Cell>,
    cols: usize,
    rows: usize,
    width: usize,
    height: usize,
    ctb_cols: usize,
}

impl Grid {
    /// A grid for a `width` x `height` picture.
    #[must_use]
    pub fn new(width: usize, height: usize) -> Self {
        let cols = width >> LOG2_MIN_CB;
        let rows = height >> LOG2_MIN_CB;
        Self {
            cells: vec![Cell::default(); cols * rows],
            cols,
            rows,
            width,
            height,
            ctb_cols: width.div_ceil(1 << LOG2_CTB),
        }
    }

    /// Forget the previous picture.
    pub fn reset(&mut self) {
        self.cells.fill(Cell::default());
    }

    /// The cell containing luma sample `(x, y)` (which must be inside the
    /// picture).
    #[must_use]
    pub fn at(&self, x: usize, y: usize) -> &Cell {
        &self.cells[(y >> LOG2_MIN_CB) * self.cols + (x >> LOG2_MIN_CB)]
    }

    /// Cells per row.
    #[must_use]
    pub fn cols(&self) -> usize {
        self.cols
    }

    /// Rows of cells.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// The cells of row `row`, left to right.
    #[must_use]
    pub fn row(&self, row: usize) -> &[Cell] {
        &self.cells[row * self.cols..(row + 1) * self.cols]
    }

    /// Picture width in luma samples.
    #[must_use]
    pub fn width(&self) -> usize {
        self.width
    }

    /// Picture height in luma samples.
    #[must_use]
    pub fn height(&self) -> usize {
        self.height
    }

    /// Set every cell of the square block at `(x, y)` of side `size`.
    pub fn fill(&mut self, x: usize, y: usize, size: usize, cell: Cell) {
        let side = size >> LOG2_MIN_CB;
        let (col0, row0) = (x >> LOG2_MIN_CB, y >> LOG2_MIN_CB);
        for row in row0..(row0 + side).min(self.rows) {
            let start = row * self.cols + col0;
            let end = start + side.min(self.cols - col0);
            self.cells[start..end].fill(cell);
        }
    }

    /// Update the luma-coded flag and transform id of a transform block.
    pub fn set_transform(&mut self, x: usize, y: usize, size: usize, tu: u32, coded: bool) {
        let side = size >> LOG2_MIN_CB;
        let (col0, row0) = (x >> LOG2_MIN_CB, y >> LOG2_MIN_CB);
        for row in row0..row0 + side {
            for cell in &mut self.cells[row * self.cols + col0..row * self.cols + col0 + side] {
                cell.tu = tu;
                cell.luma_coded = coded;
            }
        }
    }

    /// The neighbouring cell at `(xn, yn)` if it is available to the block
    /// whose top-left sample is `(x, y)`: inside the picture and before the
    /// block in decoding (z-scan) order (HEVC §6.4.1; one slice, no tiles).
    #[must_use]
    pub fn available(&self, x: usize, y: usize, xn: isize, yn: isize) -> Option<&Cell> {
        if xn < 0 || yn < 0 || xn as usize >= self.width || yn as usize >= self.height {
            return None;
        }
        let (xn, yn) = (xn as usize, yn as usize);
        (self.zscan(xn, yn) < self.zscan(x, y)).then(|| self.at(xn, yn))
    }

    /// `MinTbAddrZs` of the 4x4 block containing `(x, y)` (HEVC §6.5.2):
    /// CTBs in raster order, 4x4 blocks in z-order within each CTB.
    fn zscan(&self, x: usize, y: usize) -> usize {
        let ctb = (y >> LOG2_CTB) * self.ctb_cols + (x >> LOG2_CTB);
        let mask = (1 << (LOG2_CTB as usize - LOG2_MIN_TB)) - 1;
        let (bx, by) = ((x >> LOG2_MIN_TB) & mask, (y >> LOG2_MIN_TB) & mask);
        let morton = SPREAD_BITS[bx] | (SPREAD_BITS[by] << 1);
        (ctb << (2 * (LOG2_CTB as usize - LOG2_MIN_TB))) | morton
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn availability_follows_z_order() {
        let g = Grid::new(128, 64);
        // Above-right of the second 8x8 block in a CTB is not yet decoded…
        assert!(g.available(8, 8, 16, 7).is_none());
        // …but above-right of the first is.
        assert!(g.available(0, 8, 8, 7).is_some());
        // Below-left: decoded for the last quadrant of a 32x32, not for the
        // second 8x8 of a CTB.
        assert!(g.available(16, 16, 15, 24).is_some());
        assert!(g.available(8, 0, 7, 8).is_none());
        assert!(g.available(8, 8, 7, 16).is_none());
        // Outside the picture.
        assert!(g.available(0, 0, -1, 0).is_none());
        // The previous CTB is fully available, the next one is not.
        assert!(g.available(64, 32, 63, 63).is_some());
        assert!(g.available(0, 32, 64, 31).is_none());
    }
}
