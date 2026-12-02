//! The coding error of a reconstructed reference, per 8x8 block
//! ([`ReferenceError`]): what analysis on the reconstruction
//! ([`crate::ReferenceSource::Reconstruction`]) must take out of a match
//! to read the scene's own change.
//!
//! A frame analysed against a reconstruction measures
//! `SAD(input, reconstruction)`. The reconstruction is the reference's own
//! source plus its coding error, so by the triangle inequality
//! `SAD(input, reference source) >= SAD(input, reconstruction) - E`, with
//! `E = SAD(reconstruction, reference source)` over the same samples: the
//! match less `E` is a lower bound of the source's change, exact where the
//! block did not change at all. `E` is measured once, by the encoder, as
//! the reference's reconstructed lines settle (it has both pictures in
//! cache then), and follows the reconstruction into its reference slots
//! ([`crate::Analyzer::reconstruction_refreshed_with`]); nothing of the
//! reference's source is kept for it.
//!
//! The grid has pre-analysis' layout ([`crate::preanalysis::BLOCK`] cells,
//! the four 4x4 quarter SADs of each, as `nc_dsp::Dsp::sad_quads_8x8_row`
//! gives them), so the static test's quarter limits read it too. It is
//! measured over the rows pre-analysis reads ([`StatRows`]) with the same
//! scaling, so the subtraction is like for like: an even-row SAD estimate
//! less an all-row error would be biased by the rows it did not read.
//!
//! A cell the encoder could not measure (hanging over the coded picture's
//! edge) holds 0. That is the conservative side: nothing is taken out, so
//! the block reads as changed by its reference's coding error, never as
//! still when it moved.

use nc_common::PlaneView;
use nc_dsp::Dsp;

use crate::preanalysis::{BLOCK, StatRows, spread_luma_halves};

/// Block rows in a strip: the unit pre-analysis measures in
/// (`preanalysis::CHROMA_PAIR`), and with it the even-row estimate.
pub const STRIP_ROWS: usize = 2;

/// The four 4x4 quarter SADs of one 8x8 block: top-left, top-right,
/// bottom-left, bottom-right.
pub type Quads = [u16; 4];

/// `SAD(reconstruction, its own source)` of every 8x8 block of a coded
/// frame (module docs). A cell the encoder did not measure (outside the
/// coded picture) holds 0: nothing is taken out there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceError {
    cols: usize,
    quads: Vec<Quads>,
    /// Scratch of [`ReferenceError::measure`]'s even-row estimate.
    halves: Vec<Quads>,
}

impl ReferenceError {
    /// A grid for a picture of `width` x `height` luma samples, all 0.
    #[must_use]
    pub fn new(width: usize, height: usize) -> Self {
        let (cols, rows) = (width.div_ceil(BLOCK), height.div_ceil(BLOCK));
        Self {
            cols,
            quads: vec![[0; 4]; cols * rows],
            halves: Vec::new(),
        }
    }

    /// Whether this is the grid of a `width` x `height` picture.
    #[must_use]
    pub fn fits(&self, width: usize, height: usize) -> bool {
        self.cols == width.div_ceil(BLOCK) && self.quads.len() == self.cols * height.div_ceil(BLOCK)
    }

    /// Blocks per row.
    #[must_use]
    pub fn cols(&self) -> usize {
        self.cols
    }

    /// Block rows.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.quads.len().checked_div(self.cols).unwrap_or(0)
    }

    /// Forget every measurement (all 0 again).
    pub fn clear(&mut self) {
        self.quads.fill([0; 4]);
    }

    /// Block row `row`.
    ///
    /// # Panics
    ///
    /// If `row` is outside the grid.
    #[must_use]
    pub fn row(&self, row: usize) -> &[Quads] {
        &self.quads[row * self.cols..(row + 1) * self.cols]
    }

    /// Measure block rows `row..` from the same lines of the coded `source`
    /// and its `reconstruction`: views of the row's 8 lines, or of a whole
    /// strip's 16 ([`STRIP_ROWS`] rows from an even `row`), `8 * cells`
    /// samples wide. A whole strip under [`StatRows::Even`] takes
    /// pre-analysis' even-row estimate of both rows (one quadrant-SAD call
    /// on the strip's even rows, each 4-column half doubled); a single row
    /// reads every line, as pre-analysis' unpaired last strip has no
    /// like-for-like estimate.
    ///
    /// # Panics
    ///
    /// If the views differ in size, are not 8 or 16 lines of whole blocks,
    /// or reach outside the grid.
    pub fn measure(
        &mut self,
        dsp: &Dsp,
        stat_rows: StatRows,
        (source, reconstruction): (&PlaneView<'_>, &PlaneView<'_>),
        row: usize,
    ) {
        let (width, lines) = (source.width(), source.height());
        assert_eq!(
            (width, lines),
            (reconstruction.width(), reconstruction.height())
        );
        assert!(width.is_multiple_of(BLOCK) && (lines == BLOCK || lines == STRIP_ROWS * BLOCK));
        let cells = width / BLOCK;
        if lines == STRIP_ROWS * BLOCK && stat_rows == StatRows::Even {
            self.halves.resize(cells, [0; 4]);
            dsp.sad_quads_8x8_row(
                &even_rows(source),
                &even_rows(reconstruction),
                &mut self.halves,
            );
            for half in 0..STRIP_ROWS {
                let start = (row + half) * self.cols;
                spread_luma_halves(&self.halves, half, &mut self.quads[start..start + cells]);
            }
            return;
        }
        for band in 0..lines / BLOCK {
            let start = (row + band) * self.cols;
            dsp.sad_quads_8x8_row(
                &block_row(source, band),
                &block_row(reconstruction, band),
                &mut self.quads[start..start + cells],
            );
        }
    }

    /// The error of block `cell` (raster index), 0 outside the grid.
    #[must_use]
    pub fn block(&self, cell: usize) -> u32 {
        self.quads
            .get(cell)
            .map_or(0, |quads| quads.iter().map(|&q| u32::from(q)).sum())
    }
}

/// The even lines of a strip's 16, as an 8-line view.
fn even_rows<'a>(strip: &PlaneView<'a>) -> PlaneView<'a> {
    PlaneView::new(strip.data(), 2 * strip.stride(), strip.width(), BLOCK)
        .expect("even rows of the strip")
}

/// Block row `band` of `lines`.
fn block_row<'a>(lines: &PlaneView<'a>, band: usize) -> PlaneView<'a> {
    lines
        .sub_view(0, band * BLOCK, lines.width(), BLOCK)
        .expect("the view holds its block row")
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_common::Plane;

    #[test]
    fn a_grid_covers_partial_blocks_and_sums_its_quarters() {
        let mut error = ReferenceError::new(20, 9);
        assert_eq!((error.cols(), error.rows()), (3, 2));
        assert!(error.fits(24, 16) && !error.fits(24, 17) && !error.fits(25, 16));
        error.quads[5] = [1, 2, 3, 4];
        assert_eq!(error.block(5), 10);
        assert_eq!(error.row(1)[2], [1, 2, 3, 4]);
        assert_eq!(error.block(6), 0);
        error.clear();
        assert_eq!(error.block(5), 0);
    }

    fn plane(width: usize, height: usize, value: impl Fn(usize, usize) -> u8) -> Plane {
        let mut plane = Plane::new(width, height, 0).unwrap();
        let mut view = plane.view_mut();
        for y in 0..height {
            for x in 0..width {
                view.row_mut(y)[x] = value(x, y);
            }
        }
        plane
    }

    #[test]
    fn a_strip_is_measured_over_the_rows_pre_analysis_reads() {
        // Odd lines differ by 3 a sample, even lines by 1.
        let source = plane(16, 16, |x, y| (x + y) as u8);
        let recon = plane(16, 16, |x, y| {
            (x + y) as u8 + if y % 2 == 1 { 3 } else { 1 }
        });
        let dsp = Dsp::new();
        let views = (&source.view(), &recon.view());
        let mut all = ReferenceError::new(16, 16);
        all.measure(&dsp, StatRows::All, views, 0);
        // 32 even-line samples at 1 and 32 odd-line samples at 3.
        assert!((0..4).all(|cell| all.block(cell) == 32 + 96));
        assert_eq!(all.row(1)[0], [32; 4]);
        let mut even = ReferenceError::new(16, 16);
        even.measure(&dsp, StatRows::Even, views, 0);
        // The even lines alone, doubled: each 4-column half 16 samples.
        assert!((0..4).all(|cell| even.block(cell) == 64));
        assert_eq!(even.row(1)[1], [32, 32, 0, 0]);
        // A single row has no even-row estimate: every line.
        let top = (
            &source.view().sub_view(0, 0, 16, 8).unwrap(),
            &recon.view().sub_view(0, 0, 16, 8).unwrap(),
        );
        even.measure(&dsp, StatRows::Even, top, 0);
        assert_eq!((even.block(0), even.block(2)), (128, 64));
    }
}
