//! Measuring a coded reference's error for analysis on the reconstruction
//! (`nc_analysis::reference_error`): the 8x8 SADs between the filtered
//! reconstruction and the coded source, taken strip by strip as the
//! reconstruction's lines settle in the coding pass (`row_filter.rs`), while
//! both are in cache. No pass over the picture after coding, and nothing of
//! the source kept: the grid alone follows the reconstruction into its
//! reference slots.

use nc_analysis::preanalysis::{BLOCK, StatRows};
use nc_analysis::reference_error::{ReferenceError, STRIP_ROWS};
use nc_common::{Picture, PlaneIndex, SourceFetch};
use nc_dsp::Dsp;

/// One coding's measurement of its [`ReferenceError`]. A re-coded frame
/// starts a new one (every line is reconstructed again).
pub(crate) struct ErrorPass {
    error: ReferenceError,
    /// The rows pre-analysis reads, which the measurement follows.
    stat_rows: StatRows,
    /// Whole blocks of the grid inside the coded picture, per row and rows:
    /// the cells measured. A cell hanging over the coded picture's edge
    /// stays 0, the conservative side (`nc_analysis::reference_error`).
    cols: usize,
    rows: usize,
    /// Block rows measured so far (whole strips, but for the last).
    measured: usize,
}

impl ErrorPass {
    /// A measurement into `error` (cleared) of a picture coded at `coded`
    /// luma samples `(width, height)`, for a pre-analysis reading
    /// `stat_rows`.
    pub(crate) fn new(
        mut error: ReferenceError,
        coded: (usize, usize),
        stat_rows: StatRows,
    ) -> Self {
        error.clear();
        Self {
            cols: error.cols().min(coded.0 / BLOCK),
            rows: error.rows().min(coded.1 / BLOCK),
            error,
            stat_rows,
            measured: 0,
        }
    }

    /// Measure the strips wholly above luma line `end` not measured yet
    /// (the last strip may be a single block row).
    pub(crate) fn measure_to(
        &mut self,
        dsp: &Dsp,
        (source, recon): (&mut SourceFetch<'_>, &Picture),
        end: usize,
    ) {
        let width = self.cols * BLOCK;
        while self.measured < self.rows && width > 0 {
            let rows = STRIP_ROWS.min(self.rows - self.measured);
            let (top, lines) = (self.measured * BLOCK, rows * BLOCK);
            if top + lines > end {
                break;
            }
            let source = source.fetch_luma(0..width, top..top + lines);
            let recon = recon
                .plane(PlaneIndex::Y)
                .region(0, top as isize, width, lines)
                .expect("inside the reconstruction");
            self.error
                .measure(dsp, self.stat_rows, (&source, &recon), self.measured);
            self.measured += rows;
        }
    }

    /// The grid once every line has settled.
    pub(crate) fn finish(
        mut self,
        dsp: &Dsp,
        pictures: (&mut SourceFetch<'_>, &Picture),
    ) -> ReferenceError {
        self.measure_to(dsp, pictures, usize::MAX);
        self.error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_common::Source;

    fn picture(width: usize, height: usize, value: impl Fn(usize, usize) -> u8) -> Picture {
        let mut picture = Picture::new(width, height, 16).unwrap();
        let mut luma = picture.plane_mut(PlaneIndex::Y).view_mut();
        for y in 0..height {
            for x in 0..width {
                luma.row_mut(y)[x] = value(x, y);
            }
        }
        picture
    }

    #[test]
    fn strips_measured_as_they_settle_equal_one_measurement() {
        let (width, height) = (40, 24);
        let source = picture(width, height, |x, y| (x * 3 + y * 5) as u8);
        let recon = picture(width, height, |x, y| {
            (x * 3 + y * 5 + (x / 8 + y / 8) % 4) as u8
        });
        let dsp = Dsp::new();
        let measure = |ends: &[usize], stat_rows| {
            let mut fetch = SourceFetch::whole(Source::from_picture(&source));
            let grid = ReferenceError::new(width, height);
            let mut pass = ErrorPass::new(grid, (width, height), stat_rows);
            for &end in ends {
                pass.measure_to(&dsp, (&mut fetch, &recon), end);
            }
            pass.finish(&dsp, (&mut fetch, &recon))
        };
        for stat_rows in [StatRows::All, StatRows::Even] {
            let whole = measure(&[], stat_rows);
            assert_eq!(measure(&[3, 8, 15, 17, 23], stat_rows), whole);
            // Cell (col, row) differs by (col + row) % 4 on each of its 64
            // samples; the even-row estimate of a uniform cell is the same.
            for row in 0..3 {
                for col in 0..5 {
                    assert_eq!(whole.block(row * 5 + col), 64 * ((col + row) % 4) as u32);
                }
            }
        }
    }

    #[test]
    fn cells_past_the_coded_picture_stay_zero() {
        let source = picture(32, 16, |_, _| 10);
        let recon = picture(32, 16, |_, _| 12);
        let mut fetch = SourceFetch::whole(Source::from_picture(&source));
        // A 36x20 analysed picture coded at 32x16: the fifth column and
        // third row are not whole blocks of the coded picture.
        let pass = ErrorPass::new(ReferenceError::new(36, 20), (32, 16), StatRows::All);
        let error = pass.finish(&Dsp::new(), (&mut fetch, &recon));
        assert_eq!(error.block(0), 128);
        assert_eq!(error.block(4), 0);
        assert_eq!(error.block(10), 0);
    }
}
