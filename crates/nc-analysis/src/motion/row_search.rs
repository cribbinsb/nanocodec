//! The motion search one superblock row at a time ([`RowSearch`]): what
//! [`search`] (and [`search_fetch`], fetching each row of the caller's frame)
//! does in one call, in steps a caller interleaves with the passes that read
//! the same rows (the analyzer runs it right behind pre-analysis).

use nc_common::{SourceFetch, SourcePlane};
use nc_dsp::Dsp;

use super::{
    Fields, Level, MotionFields, MotionInputs, SB, SbSearchContext, SbStats, level1_enabled,
};
use crate::effort::MotionEffort;
use crate::grid::Grid;
use crate::mv::Mv;

/// [`super::search`] one SB row at a time, so a caller can run each row while the
/// rows it reads are in cache (the analyzer runs it right behind
/// pre-analysis). Row `r` reads this frame's results of rows up to `r` only
/// (its own pre-analysis blocks and the neighbours above and left), so the
/// rows searched in order give exactly [`super::search`]'s fields.
#[derive(Debug)]
pub struct RowSearch {
    fields: Fields,
    sb_stats: Grid<SbStats>,
    hme: Grid<Mv>,
    level1: bool,
    /// The next SB row to search.
    next_row: usize,
}

impl RowSearch {
    /// A search of a `width` x `height` frame, nothing searched yet, with
    /// HME level 1 on or off for the whole frame ([`level1_enabled`]).
    #[must_use]
    pub fn new(width: usize, height: usize, level1: bool) -> Self {
        let (sb_cols, sb_rows) = (width.div_ceil(SB), height.div_ceil(SB));
        Self {
            fields: Fields::new(width, height),
            sb_stats: Grid::filled(sb_cols, sb_rows, SbStats::default()),
            hme: Grid::filled(sb_cols, sb_rows, Mv::ZERO),
            level1,
            next_row: 0,
        }
    }

    /// Whether every SB row has been searched.
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.next_row == self.sb_stats.rows()
    }

    /// Search the next SB row. `inputs` must hold this frame's pre-analysis
    /// and current levels for the rows up to it.
    pub fn search_row(&mut self, dsp: &Dsp, inputs: &MotionInputs<'_>, effort: &mut MotionEffort) {
        let sb_row = self.next_row;
        let sb_cols = self.sb_stats.cols();
        let full = Level::new(inputs.cur, inputs.prev);
        let quarter = Level::from_plane(inputs.cur_quarter, inputs.prev_quarter);
        let half = Level::from_plane(inputs.cur_half, inputs.prev_half);
        for sb_col in 0..sb_cols {
            let sb = SbSearchContext {
                dsp,
                inputs,
                level1: self.level1,
                full: &full,
                half: &half,
                quarter: &quarter,
                sb_col,
                sb_row,
                neighbours: self.fields.neighbour_vectors(sb_col, sb_row),
                fields: &self.fields,
                temporal: inputs.last_32x32.map_or([None; 4], |f| {
                    [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(dc, dr)| {
                        f.blocks
                            .try_get((2 * sb_col + dc) as isize, (2 * sb_row + dr) as isize)
                            .map(|b| b.mv)
                    })
                }),
            };
            let (stats, centre, grid_best) = sb.run(effort);
            if sb_col + 1 < sb_cols {
                full.prefetch_window(sb_col + 1, sb_row, centre, inputs.config);
            }
            *self.sb_stats.get_mut(sb_col, sb_row) = stats;
            *self.hme.get_mut(sb_col, sb_row) = centre;
            self.fields.store(sb_col, sb_row, &grid_best);
        }
        self.next_row += 1;
    }

    /// The frame's fields, once every row is searched.
    ///
    /// # Panics
    ///
    /// If rows are left to search.
    #[must_use]
    pub fn finish(self) -> MotionFields {
        assert!(self.is_done(), "motion search finished early");
        let (field_8x8, aggregated) = self.fields.finish();
        MotionFields {
            sb: self.sb_stats,
            hme: self.hme,
            field_8x8,
            aggregated,
        }
    }
}

/// Search every SB of the frame.
#[must_use]
pub fn search(dsp: &Dsp, inputs: &MotionInputs<'_>, effort: &mut MotionEffort) -> MotionFields {
    let mut rows = RowSearch::new(inputs.size.0, inputs.size.1, level1_enabled(inputs));
    while !rows.is_done() {
        rows.search_row(dsp, inputs, effort);
    }
    rows.finish()
}

/// [`search`] fetching each SB row's current luma from `cur`.
#[must_use]
pub fn search_fetch(
    dsp: &Dsp,
    cur: &mut SourceFetch<'_>,
    inputs: &MotionInputs<'_>,
    effort: &mut MotionEffort,
) -> MotionFields {
    let (width, height) = inputs.size;
    let coded = (width.next_multiple_of(SB), height.next_multiple_of(SB));
    let mut rows = RowSearch::new(width, height, level1_enabled(inputs));
    let mut sb_row = 0;
    while !rows.is_done() {
        let y0 = sb_row * SB;
        let luma = cur.fetch_luma(0..coded.0, y0..y0 + SB);
        let row_inputs = MotionInputs {
            cur: SourcePlane::from_area(luma, (0, y0), coded.0, coded.1),
            ..*inputs
        };
        rows.search_row(dsp, &row_inputs, effort);
        sb_row += 1;
    }
    rows.finish()
}
