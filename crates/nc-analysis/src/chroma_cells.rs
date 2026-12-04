//! Each whole 16x16 luma unit's two 8x8 chroma cells (4:2:0), their
//! zero-vector SADs against the reconstruction the frame is measured
//! against, taken once in the pre-analysis pass beside the luma cells'
//! (`preanalysis.rs`).
//!
//! The reader is the static skip's test (`nc_encoder::static_test`): a
//! block whose luma cells already pass it settles its chroma half from these
//! cells where they decide it, as it did from SADs it measured itself, one
//! dispatched 8x8 kernel call per cell and plane. Measured once a row of
//! units, the same SADs cost a fraction of that (`frame_cost`, H.264
//! veryfast, a static clip: the static test's chroma half was about 1.3 M
//! instructions of a disposable frame).
//!
//! A unit is measured only where both of its chroma cells lie wholly
//! inside the caller's input (no edge padding read), and only where the
//! input's chroma is read in place (`SourceFetch::chroma_in_place`: NV12
//! chroma is split into planes once, by the coding pass, a band at a time,
//! after the frame's pre-analysis): elsewhere it has none and its reader
//! measures it as before.

use nc_common::{Picture, PlaneIndex, SourceFetch};
use nc_dsp::Dsp;

/// Side of a chroma cell (4:2:0: a 16x16 luma unit's chroma).
const CELL: usize = 8;
/// Side of the luma unit a chroma cell belongs to.
const UNIT: usize = 2 * CELL;
/// The planes measured, in the order of [`ChromaCells`]' SADs.
const PLANES: [PlaneIndex; 2] = [PlaneIndex::U, PlaneIndex::V];

/// The `[U, V]` cell SADs of the whole units of a frame, on the unit grid.
///
/// Stored plane by plane so the row kernel writes them in place (one
/// `Option` per unit written from a scratch row cost about as much as the
/// SADs: `frame_cost`, H.264 veryfast, 98 k of 197 k instructions a
/// frame). A unit row is measured from the left: a unit holds SADs where it
/// lies within its row's measured count, and none elsewhere (its reader
/// then measures it itself).
#[derive(Debug, Clone, PartialEq)]
pub struct ChromaCells {
    cols: usize,
    /// Per plane (U, V): each unit's SAD, `row * cols + col`.
    sads: [Vec<u16>; 2],
    /// Per unit row: how many units from the left hold SADs.
    measured: Vec<usize>,
}

impl ChromaCells {
    /// A grid of `cols` x `rows` units, none measured.
    #[must_use]
    pub fn new(cols: usize, rows: usize) -> Self {
        Self {
            cols,
            sads: [vec![0; cols * rows], vec![0; cols * rows]],
            measured: vec![0; rows],
        }
    }

    /// Unit rows of the grid.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.measured.len()
    }

    /// Set unit row `row`'s SADs (`[U, V]`, from the left): its units
    /// before the shorter of the two hold SADs, the rest none.
    pub fn set_row(&mut self, row: usize, [u, v]: [&[u16]; 2]) {
        let measured = u.len().min(v.len()).min(self.cols);
        let start = row * self.cols;
        for (plane, sads) in self.sads.iter_mut().zip([u, v]) {
            plane[start..start + measured].copy_from_slice(&sads[..measured]);
        }
        self.measured[row] = measured;
    }

    /// Whether the `cols` units from column `col` of each of the `rows` unit
    /// rows from `row` all hold SADs.
    #[inline]
    #[must_use]
    pub fn holds(&self, col: usize, row: usize, cols: usize, rows: usize) -> bool {
        let end = col + cols;
        self.measured
            .get(row..row + rows)
            .is_some_and(|measured| measured.iter().all(|&measured| end <= measured))
    }

    /// Plane `plane`'s SADs (0: U, 1: V) of the `cols` units from (`col`,
    /// `row`), units that [`Self::holds`]. Inlined: the static test reads
    /// them per block, from another crate.
    #[inline]
    #[must_use]
    pub fn run(&self, plane: usize, col: usize, row: usize, cols: usize) -> &[u16] {
        let start = row * self.cols + col;
        &self.sads[plane][start..start + cols]
    }
}

/// Measure unit row `row` of `cells`: `cur`'s chroma against
/// `reference`'s at the zero vector, written in place.
pub(crate) fn measure_row(
    dsp: &Dsp,
    (cur, reference): (&mut SourceFetch<'_>, &Picture),
    row: usize,
    cells: &mut ChromaCells,
) {
    let units = cells.cols;
    if row >= cells.rows() || units == 0 {
        return;
    }
    let start = row * units;
    let mut measured = units;
    for (plane, sads) in PLANES.into_iter().zip(&mut cells.sads) {
        let y = row * UNIT;
        let source = cur.fetch_plane(plane, 0..units * UNIT, y..y + UNIT);
        let parts = source.parts(0..units * CELL, row * CELL..(row + 1) * CELL);
        // The input's own samples: the first part, from column 0.
        let Some(part) = parts.as_slice().first().filter(|part| part.x == 0) else {
            return;
        };
        measured = measured.min(part.view.width() / CELL);
        let from = reference
            .plane(plane)
            .region(0, (row * CELL) as isize, measured * CELL, CELL);
        let src = part.view.sub_view(0, 0, measured * CELL, CELL);
        let (Some(from), Some(src)) = (from, src) else {
            return;
        };
        dsp.sad_8x8_row(&src, &from, &mut sads[start..start + measured]);
    }
    cells.measured[row] = measured;
}
