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
//! Where the refined fast path reads them (`ChromaCells::with_quad_maxima`),
//! each cell's largest 4x4 SAD is stored beside its SAD, from the same
//! loads (`Dsp::sad_quad_max_8x8_row`): with it the static test's chroma
//! 4x4 bound is decided exactly with no sample read.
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
    /// Per plane, as `sads`: each unit's largest 4x4 SAD, where asked for
    /// ([`ChromaCells::with_quad_maxima`]).
    quad_maxima: Option<[Vec<u16>; 2]>,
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
            quad_maxima: None,
            measured: vec![0; rows],
        }
    }

    /// [`ChromaCells::new`] that also stores each cell's largest 4x4 SAD
    /// ([`ChromaCells::quad_max_run`]).
    #[must_use]
    pub fn with_quad_maxima(cols: usize, rows: usize) -> Self {
        Self {
            quad_maxima: Some([vec![0; cols * rows], vec![0; cols * rows]]),
            ..Self::new(cols, rows)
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

    /// Store unit row `row`'s largest 4x4 SADs (`[U, V]`, from the left,
    /// as [`ChromaCells::set_row`] stores its SADs) in a grid made
    /// [`ChromaCells::with_quad_maxima`]; ignored in one made without.
    pub fn set_quad_max_row(&mut self, row: usize, [u, v]: [&[u16]; 2]) {
        let start = row * self.cols;
        if let Some(planes) = self.quad_maxima.as_mut() {
            for (plane, maxima) in planes.iter_mut().zip([u, v]) {
                let measured = maxima.len().min(self.cols);
                plane[start..start + measured].copy_from_slice(&maxima[..measured]);
            }
        }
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

    /// As [`ChromaCells::run`], each unit's largest 4x4 SAD in `plane`;
    /// `None` where they are not stored.
    #[inline]
    #[must_use]
    pub fn quad_max_run(
        &self,
        plane: usize,
        col: usize,
        row: usize,
        cols: usize,
    ) -> Option<&[u16]> {
        let start = row * self.cols + col;
        Some(&self.quad_maxima.as_ref()?[plane][start..start + cols])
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
    for (index, (plane, sads)) in PLANES.into_iter().zip(&mut cells.sads).enumerate() {
        let y = row * UNIT;
        let source = cur.fetch_plane(plane, 0..units * UNIT, y..y + UNIT);
        let rows = row * CELL..(row + 1) * CELL;
        // Only the input's own samples are measured (the first part,
        // from column 0). A source whose chroma edge blocks do not hold
        // the row's last cell (a spatial layer's resampled picture,
        // 2026-12-04: `parts` panicked there) is read in place up to its
        // last whole cell instead.
        let last = (units * CELL).saturating_sub(CELL);
        let part = if source.region(last, rows.start, CELL, CELL).is_some() {
            source
                .parts(0..units * CELL, rows)
                .as_slice()
                .first()
                .copied()
        } else {
            let width = source.real_size().0.min(units * CELL) / CELL * CELL;
            source
                .region(0, rows.start, width, CELL)
                .map(|view| nc_common::SourcePart {
                    x: 0,
                    y: rows.start,
                    view,
                })
        };
        // The input's own samples: the first part, from column 0.
        let Some(part) = part.filter(|part| part.x == 0) else {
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
        let sads = &mut sads[start..start + measured];
        match cells.quad_maxima.as_mut() {
            Some(maxima) => {
                let maxima = &mut maxima[index][start..start + measured];
                dsp.sad_quad_max_8x8_row(&src, &from, sads, maxima, None);
            }
            None => dsp.sad_8x8_row(&src, &from, sads),
        }
    }
    cells.measured[row] = measured;
}

#[cfg(test)]
mod tests {
    use nc_common::{Picture, PlaneIndex, Source, SourceFetch};
    use nc_dsp::Dsp;

    use super::{ChromaCells, measure_row};

    /// A picture whose every sample of `plane` is `value` (the rest 0).
    fn flat(width: usize, height: usize, plane: PlaneIndex, value: u8) -> Picture {
        let mut p = Picture::new(width, height, 16).unwrap();
        let mut v = p.plane_mut(plane).view_mut();
        for y in 0..v.height() {
            v.row_mut(y).fill(value);
        }
        p
    }

    /// A source read whole, narrower than the unit grid and with no edge
    /// blocks (a spatial layer's resampled picture: 2026-12-04, AV1 and VP9
    /// spatial SVC at 330x186 panicked here) is measured up to its last
    /// whole chroma cell; the units past it hold none.
    #[test]
    fn a_source_narrower_than_the_grid_is_measured_to_its_last_whole_cell() {
        let dsp = Dsp::new();
        // Luma 40 wide: chroma 20, two whole cells of a three-unit row.
        let cur = flat(40, 16, PlaneIndex::U, 3);
        let reference = flat(48, 16, PlaneIndex::U, 0);
        let mut fetch = SourceFetch::whole(Source::from_picture(&cur));
        let mut cells = ChromaCells::new(3, 1);
        measure_row(&dsp, (&mut fetch, &reference), 0, &mut cells);
        assert!(cells.holds(0, 0, 2, 1));
        assert!(!cells.holds(0, 0, 3, 1));
        assert_eq!(cells.run(0, 0, 0, 2), &[3 * 64, 3 * 64]);
        assert_eq!(cells.run(1, 0, 0, 2), &[0, 0]);
    }
}
