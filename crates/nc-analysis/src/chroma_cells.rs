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

use crate::grid::Grid;

/// Side of a chroma cell (4:2:0: a 16x16 luma unit's chroma).
const CELL: usize = 8;
/// Side of the luma unit a chroma cell belongs to.
const UNIT: usize = 2 * CELL;

/// The `[U, V]` SADs of one unit's chroma cells; `None` where it was not
/// measured.
pub type ChromaCellSads = Option<[u16; 2]>;

/// Measure unit row `row` of `cells` (on the whole-unit grid): `cur`'s
/// chroma against `reference`'s at the zero vector. `scratch`: the row's
/// SADs, U then V.
pub(crate) fn measure_row(
    dsp: &Dsp,
    (cur, reference): (&mut SourceFetch<'_>, &Picture),
    row: usize,
    cells: &mut Grid<ChromaCellSads>,
    scratch: &mut Vec<u16>,
) {
    let units = cells.cols();
    if row >= cells.rows() {
        return;
    }
    let measured = plane_sads(dsp, (cur, reference), row, units, scratch);
    let (u, v) = scratch.split_at(units);
    for (unit, cell) in cells.row_mut(row).iter_mut().enumerate() {
        *cell = (unit < measured).then(|| [u[unit], v[unit]]);
    }
}

/// The U and V cell SADs of unit row `row` into `sads` (`units` each, U
/// first), and how many units from the left were measured in both planes.
fn plane_sads(
    dsp: &Dsp,
    (cur, reference): (&mut SourceFetch<'_>, &Picture),
    row: usize,
    units: usize,
    sads: &mut Vec<u16>,
) -> usize {
    sads.clear();
    sads.resize(2 * units, 0);
    let mut measured = units;
    for (plane, out) in [PlaneIndex::U, PlaneIndex::V]
        .into_iter()
        .zip(sads.chunks_exact_mut(units.max(1)))
    {
        if units == 0 {
            return 0;
        }
        let y = row * UNIT;
        let source = cur.fetch_plane(plane, 0..units * UNIT, y..y + UNIT);
        let parts = source.parts(0..units * CELL, row * CELL..(row + 1) * CELL);
        // The input's own samples: the first part, from column 0.
        let Some(part) = parts.as_slice().first().filter(|part| part.x == 0) else {
            return 0;
        };
        measured = measured.min(part.view.width() / CELL);
        let from = reference
            .plane(plane)
            .region(0, (row * CELL) as isize, measured * CELL, CELL);
        let src = part.view.sub_view(0, 0, measured * CELL, CELL);
        let (Some(from), Some(src)) = (from, src) else {
            return 0;
        };
        dsp.sad_8x8_row(&src, &from, &mut out[..measured]);
    }
    measured
}
