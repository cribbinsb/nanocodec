//! The AV2 CDEF strength search's scoring ([`unit_errors`]): the squared
//! error against the source of the sampled units filtered at each candidate
//! strength, per error-table row, for [`super::search_and_filter`] and the
//! probe [`super::choose_and_filter`].
//!
//! Chroma is scored one source band at a time, every plane and candidate of
//! a band before the next, as AV1's search does (`nc-av1` `cdef.rs`
//! `set_errors`). The two are separate copies of one pattern because their
//! units, strength types and filter drivers differ: AV2 batches a
//! candidate's unit blocks into one `cdef_filter_blocks` call over the
//! plane-wide unfiltered copies it keeps for the final filter; AV1 filters
//! through its `CdefParams` from a band-filled `CdefSource`.

use nc_common::{
    Picture, PlaneIndex, PlaneView, PlaneViewMut, SOURCE_BAND, SourceFetch, SourcePlane,
};
use nc_dsp::{BlockSize, Dsp};

use super::{CdefScratch, Strength, UNIT, Unit, trial_block};

/// Squared error against the source of `units` of `planes` filtered with
/// each candidate strength, summed per row of the error table: row
/// `row(unit)` of `rows`, `candidates.len()` values per row.
///
/// Chroma is scored one source band ([`SOURCE_BAND`] luma rows) at a time,
/// every plane and candidate of a band before the next: NV12 chroma is
/// split into the fetch's one band buffer (U and V together), so scoring a
/// plane's candidates one after another over the whole plane split every
/// row again per candidate and per plane (AV2 fast, 1280x720: 6.48
/// conversions per chroma sample a frame here). Luma is
/// read in place in every layout, so it is scored over the whole plane:
/// the longest filter batches. The integer sums do not depend on the order.
pub(super) fn unit_errors(
    (source, picture): (&mut SourceFetch<'_>, &Picture),
    units: &[Unit],
    damping: u8,
    candidates: &[Strength],
    planes: &[PlaneIndex],
    (rows, row): (usize, impl Fn(&Unit) -> usize),
    dsp: &Dsp,
    scratch: &mut CdefScratch,
) -> Vec<u64> {
    let mut errors = vec![0; rows * candidates.len()];
    let error_rows: Vec<_> = units.iter().map(row).collect();
    let luma_only = planes == [PlaneIndex::Y];
    let groups: Vec<&[Unit]> = if luma_only {
        vec![units]
    } else {
        units
            .chunk_by(|left, right| left.y / SOURCE_BAND == right.y / SOURCE_BAND)
            .collect()
    };
    let mut first = 0;
    for group in groups {
        let group_rows = &error_rows[first..][..group.len()];
        first += group.len();
        for &plane in planes {
            let table = (&mut errors[..], candidates.len());
            plane_errors(
                (&mut *source, picture, plane),
                (group, group_rows, luma_only),
                damping,
                candidates,
                dsp,
                scratch,
                table,
            );
        }
    }
    errors
}

/// [`unit_errors`] of `units` (error-table rows `rows`) of one `plane`, for
/// every candidate, added to `errors` (`stride` values per row); luma
/// contiguous runs are scored together when `luma_runs`.
fn plane_errors(
    (source, picture, plane): (&mut SourceFetch<'_>, &Picture, PlaneIndex),
    (units, error_rows, luma_runs): (&[Unit], &[usize], bool),
    damping: u8,
    candidates: &[Strength],
    dsp: &Dsp,
    scratch: &mut CdefScratch,
    (errors, stride): (&mut [u64], usize),
) {
    let mut first = 0;
    let luma_runs: Vec<_> = if luma_runs {
        units
            .chunk_by(|left, right| left.y == right.y && left.x + UNIT == right.x)
            .map(|run| {
                let offset = first;
                first += run.len();
                (offset, run)
            })
            .collect()
    } else {
        Vec::new()
    };
    let CdefScratch {
        unfiltered: unfiltered_planes,
        trial,
        trial_blocks,
        ..
    } = scratch;
    let unfiltered = picture.plane(plane).view();
    let (width, height) = (unfiltered.width(), unfiltered.height());
    let storage = unfiltered_planes.plane(picture, plane);
    let side = UNIT >> usize::from(plane != PlaneIndex::Y);
    // Scoring reads only the measured blocks.
    if trial.len() < width * height {
        trial.resize(width * height, 0);
    }
    let filtered = &mut trial[..width * height];
    let min_luma_contrast = if plane == PlaneIndex::Y {
        units.iter().map(|unit| unit.var as u32).min()
    } else {
        None
    };
    let mut measured_rows = None;
    for (index, &candidate) in candidates.iter().enumerate() {
        let measured = if candidate.is_off() {
            unfiltered
        } else {
            // Only primary-only luma can leave a measured block
            // untouched. Attenuation is monotonic in contrast, so
            // test the weakest block once for the whole candidate.
            if candidate.secondary == 0
                && min_luma_contrast.is_some_and(|min| {
                    nc_dsp::cdef_adjust_strength(candidate.primary, min as i32) == 0
                })
            {
                let rows = measured_rows.get_or_insert_with(|| unit_rows(units, plane, side));
                for &y in rows.iter() {
                    filtered[y * width..(y + 1) * width].copy_from_slice(unfiltered.row(y));
                }
            }
            let mut out =
                PlaneViewMut::new(filtered, width, width, height).expect("a plane-sized buffer");
            let chroma = plane != PlaneIndex::Y;
            trial_blocks.clear();
            trial_blocks.extend(
                units
                    .iter()
                    .filter_map(|unit| trial_block(unit, candidate, chroma)),
            );
            if !trial_blocks.is_empty() {
                dsp.cdef_filter_blocks(
                    side,
                    storage,
                    trial_blocks,
                    candidate.secondary_value(),
                    damping - u8::from(chroma),
                    &mut out,
                );
            }
            PlaneView::new(filtered, width, width, height).expect("a plane-sized buffer")
        };
        let measured = (plane, &measured);
        let table = (&mut *errors, stride, index);
        if luma_runs.is_empty() {
            add_unit_errors(
                dsp,
                (&mut *source, measured),
                (units, error_rows),
                side,
                table,
            );
        } else {
            add_run_errors(
                dsp,
                (&mut *source, measured),
                (&luma_runs, error_rows),
                table,
            );
        }
    }
}

/// Add each of `units`' squared error between `measured` and the source
/// (fetched a row of units at a time) to its row `rows[i]` of the error
/// table, at column `index` of `stride`.
fn add_unit_errors(
    dsp: &Dsp,
    (source, (plane, measured)): (&mut SourceFetch<'_>, (PlaneIndex, &PlaneView<'_>)),
    (units, rows): (&[Unit], &[usize]),
    side: usize,
    (errors, stride, index): (&mut [u64], usize, usize),
) {
    let mut first = 0;
    for row_units in units.chunk_by(|left, right| left.y == right.y) {
        let original = &source.fetch_plane_rows(plane, row_units[0].y..row_units[0].y + UNIT);
        let unit_rows = &rows[first..][..row_units.len()];
        first += row_units.len();
        for (unit, &row) in row_units.iter().zip(unit_rows) {
            errors[row * stride + index] += unit_sse(dsp, (original, measured), unit, side, plane);
        }
    }
}

/// [`add_unit_errors`] for luma `runs` (first unit's index, units), scored
/// by [`add_luma_run_errors`], the source fetched a row of units at a time.
fn add_run_errors(
    dsp: &Dsp,
    (source, (plane, measured)): (&mut SourceFetch<'_>, (PlaneIndex, &PlaneView<'_>)),
    (runs, rows): (&[(usize, &[Unit])], &[usize]),
    (errors, stride, index): (&mut [u64], usize, usize),
) {
    for row_runs in runs.chunk_by(|left, right| left.1[0].y == right.1[0].y) {
        let top = row_runs[0].1[0].y;
        let original = source.fetch_plane_rows(plane, top..top + UNIT);
        for &(first, run) in row_runs {
            let run_rows = &rows[first..][..run.len()];
            add_luma_run_errors(
                dsp,
                (&original, measured),
                (run, run_rows),
                (&mut *errors, stride, index),
            );
        }
    }
}

/// Score a contiguous luma run with the shared row kernel, keeping
/// each 8x8 score in its own filter block's error row.
fn add_luma_run_errors(
    dsp: &Dsp,
    (original, measured): (&SourcePlane<'_>, &PlaneView<'_>),
    (run, rows): (&[Unit], &[usize]),
    (errors, stride, index): (&mut [u64], usize, usize),
) {
    const CELLS_PER_VECTOR: usize = 4;
    const CELLS_PER_CALL: usize = 32;
    if run.len() < CELLS_PER_VECTOR {
        for (unit, &row) in run.iter().zip(rows) {
            errors[row * stride + index] +=
                unit_sse(dsp, (original, measured), unit, UNIT, PlaneIndex::Y);
        }
        return;
    }
    let mut scores = [0u32; CELLS_PER_CALL];
    for (run, rows) in run.chunks(CELLS_PER_CALL).zip(rows.chunks(CELLS_PER_CALL)) {
        let (x, y) = (run[0].x, run[0].y);
        let width = run.len() * UNIT;
        let inside = "CDEF units lie inside the plane";
        // The run in the parts the source lies in (whole units each).
        for part in original.parts(x..x + width, y..y + UNIT) {
            let columns = part.view.width();
            let measured = measured.sub_view(part.x, y, columns, UNIT).expect(inside);
            let first = (part.x - x) / UNIT;
            dsp.sse_8x8_row(
                &part.view,
                &measured,
                &mut scores[first..first + columns / UNIT],
            );
        }
        for (&score, &row) in scores.iter().zip(rows) {
            errors[row * stride + index] += u64::from(score);
        }
    }
}

/// The rows of `plane` that the blocks of `units` (raster order, `side`
/// samples square in that plane) cover, ascending.
fn unit_rows(units: &[Unit], plane: PlaneIndex, side: usize) -> Vec<usize> {
    let shift = usize::from(plane != PlaneIndex::Y);
    let mut rows: Vec<usize> = Vec::new();
    for unit in units {
        let top = unit.y >> shift;
        if rows.last().is_none_or(|&last| last < top) {
            rows.extend(top..top + side);
        }
    }
    rows
}

/// Squared error of one unit of `plane` (`side` samples square) between
/// `original` and `measured`.
fn unit_sse(
    dsp: &Dsp,
    (original, measured): (&SourcePlane<'_>, &PlaneView<'_>),
    unit: &Unit,
    side: usize,
    plane: PlaneIndex,
) -> u64 {
    let shift = usize::from(plane != PlaneIndex::Y);
    let (x, y) = (unit.x >> shift, unit.y >> shift);
    let size = BlockSize::new(side, side).expect("CDEF units are 8x8 or 4x4");
    let inside = "units lie inside the plane";
    let original = original.block(x, y, side, side);
    let measured = measured.sub_view(x, y, side, side).expect(inside);
    u64::from(dsp.variance(size, &original, &measured).sse)
}
