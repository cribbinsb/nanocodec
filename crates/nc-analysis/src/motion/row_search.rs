//! The motion search one superblock row at a time ([`RowSearch`]): what
//! [`search`] (and [`search_fetch`], fetching each row of the caller's frame)
//! does in one call, in steps a caller interleaves with the passes that read
//! the same rows (the analyzer runs it right behind pre-analysis).

use nc_common::{SourceFetch, SourcePlane};
use nc_dsp::Dsp;

use super::predict::PositionCounts;
use super::{
    BLOCK, Fields, Level, MotionFields, MotionInputs, SB, SbSearchContext, SbStats, level1_enabled,
};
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
    /// Each searched SB's 64x64 SAD per luma sample (`None`: bypassed),
    /// the predictive search's neighbourhood: made on the first row whose
    /// inputs run the predictive search ([`MotionInputs::predicts`]), its
    /// only reader, and otherwise never made, read or written.
    sad_per_sample: Option<Grid<Option<f32>>>,
    /// [`MotionFields::mc_sad_total`] of the rows searched so far.
    mc_sad_total: u64,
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
            sad_per_sample: None,
            mc_sad_total: 0,
            level1,
            next_row: 0,
        }
    }

    /// Whether every SB row has been searched.
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.next_row == self.sb_stats.rows()
    }

    /// Search the next SB row, whose current luma `cur` holds (at least
    /// that row, extended to `SB`-aligned edges). `inputs` must hold this
    /// frame's pre-analysis and current levels for the rows up to it.
    pub fn search_row(&mut self, dsp: &Dsp, cur: SourcePlane<'_>, inputs: &MotionInputs<'_>) {
        let sb_row = self.next_row;
        let sb_cols = self.sb_stats.cols();
        let full = Level::new(cur, inputs.prev);
        let quarter = Level::from_plane(inputs.cur_quarter, inputs.prev_quarter);
        let half = Level::from_plane(inputs.cur_half, inputs.prev_half);
        let rows = self.sb_stats.rows();
        let mut sads = inputs.predicts().then(|| {
            self.sad_per_sample
                .get_or_insert_with(|| Grid::filled(sb_cols, rows, None))
        });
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
                neighbour_sads: sads
                    .as_deref()
                    .map_or([None; 3], |sads| neighbours_of(sads, sb_col, sb_row)),
                counts: PositionCounts::default(),
                fields: &self.fields,
                temporal: inputs.last_32x32.map_or([None; 4], |f| {
                    [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(dc, dr)| {
                        f.blocks
                            .try_get((2 * sb_col + dc) as isize, (2 * sb_row + dr) as isize)
                            .map(|b| b.mv)
                    })
                }),
            };
            let (stats, centre, grid_best) = sb.run();
            if let Some(sads) = sads.as_deref_mut() {
                let samples = (sb.visible_blocks() * BLOCK * BLOCK).max(1) as f32;
                *sads.get_mut(sb_col, sb_row) =
                    (!stats.search.is_bypass()).then(|| stats.me_dist[3] as f32 / samples);
            }
            if sb_col + 1 < sb_cols {
                full.prefetch_window(sb_col + 1, sb_row, centre, inputs.config);
            }
            self.mc_sad_total += u64::from(stats.me_dist[0]);
            *self.sb_stats.get_mut(sb_col, sb_row) = stats;
            *self.hme.get_mut(sb_col, sb_row) = centre;
            if let Some(best) = &grid_best {
                self.fields.store(sb_col, sb_row, best);
            }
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
            mc_sad_total: self.mc_sad_total,
            field_8x8,
            aggregated,
        }
    }
}

/// The values of `grid` at the left, top and top-right SBs of (`sb_col`,
/// `sb_row`), where present.
fn neighbours_of(grid: &Grid<Option<f32>>, sb_col: usize, sb_row: usize) -> [Option<f32>; 3] {
    let (c, r) = (sb_col as isize, sb_row as isize);
    [(c - 1, r), (c, r - 1), (c + 1, r - 1)].map(|(nc, nr)| grid.try_get(nc, nr).copied().flatten())
}

/// Search every SB of the frame, fetching each SB row's current luma
/// from `cur`.
#[must_use]
pub fn search_fetch(
    dsp: &Dsp,
    cur: &mut SourceFetch<'_>,
    inputs: &MotionInputs<'_>,
) -> MotionFields {
    let (width, height) = inputs.size;
    let coded = (width.next_multiple_of(SB), height.next_multiple_of(SB));
    let mut rows = RowSearch::new(width, height, level1_enabled(inputs));
    let mut sb_row = 0;
    while !rows.is_done() {
        let y0 = sb_row * SB;
        let row = cur.fetch_luma(0..coded.0, y0..y0 + SB);
        rows.search_row(dsp, row, inputs);
        sb_row += 1;
    }
    rows.finish()
}
