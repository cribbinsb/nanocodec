//! The level searches of one superblock ([`LevelSearch`]): the
//! quarter-resolution search (HME) and its half-resolution refinement
//! (level 1). They read only the two frames' 2x2-mean levels, source
//! against source, so they also run where no full-resolution picture is at
//! hand: [`search_levels`] is the search of a whole frame at its levels
//! alone (the start-up look-ahead, which keeps only levels of its second
//! frame).

use nc_common::PlaneView;
use nc_dsp::Dsp;

use super::{
    HALF_BLOCK, HME_BLOCK, HME_LIMIT, HME_RANGE_X, HME_RANGE_Y, HME_ROW_POSITIONS, HME_SCALE,
    HmeSads, HmeSeed, HmeTrace, L1_RANGE_X, L1_RANGE_Y, L1_REGION_HEIGHT, L1_REGION_WIDTH,
    L1_ROW_POSITIONS, L1_ROWS, Level, SB, SEED_CANDIDATES, SearchConfig, to_quarter,
};
use crate::global::GlobalMotion;
use crate::grid::Grid;
use crate::mv::Mv;
use crate::pyramid::Pyramid;

/// What the level searches of superblock (`sb_col`, `sb_row`) read.
pub(super) struct LevelSearch<'a, 'b> {
    pub(super) dsp: &'a Dsp,
    pub(super) config: &'a SearchConfig,
    /// Whether the quarter-level vector is refined at half resolution.
    pub(super) level1: bool,
    pub(super) half: &'a Level<'b>,
    pub(super) quarter: &'a Level<'b>,
    /// Last frame's HME vectors, if any (the temporal seed).
    pub(super) last_hme: Option<&'a Grid<Mv>>,
    /// Last frame's camera motion (the global seed).
    pub(super) last_global: GlobalMotion,
    pub(super) sb_col: usize,
    pub(super) sb_row: usize,
}

impl LevelSearch<'_, '_> {
    /// Quarter-resolution search: the best vector (in luma samples) over
    /// the window around the best of zero and the seed candidates, with the
    /// SADs it measured at zero and at that vector, and its centre and
    /// quarter-level vector.
    pub(super) fn hme(&self) -> (Mv, HmeSads, HmeTrace) {
        let q = self.quarter;
        // A superblock overhanging the picture edge would match its padding
        // too; the HME block slides back inside the picture instead (it
        // then also covers part of the neighbouring SB, which moves alike).
        let inside =
            |sb: usize, extent: usize| (sb * HME_BLOCK).min(extent.saturating_sub(HME_BLOCK));
        let (x, y) = (
            inside(self.sb_col, q.cur.width()) as isize,
            inside(self.sb_row, q.cur.height()) as isize,
        );
        let src = q.source(x, y, HME_BLOCK);
        let (seed, centre, cost, zero) = self.hme_centre(&src, x, y);
        let config = self.config;
        let (range_x, range_y) = (config.hme_range_x, config.hme_range_y);
        let mut positions = [0u32; HME_ROW_POSITIONS];
        let row = &mut positions[..=2 * range_x as usize];
        let rows = 2 * range_y as usize + 1;
        let mut best = (cost, range_x as usize, range_y as usize);
        for iy in 0..rows {
            // The seed's SAD is already known. An equal cost can replace it
            // only at an earlier raster position, matching the full scan.
            let bound = best.0 + u32::from(iy <= best.2);
            if bound == 0 {
                break;
            }
            // `hme_centre` keeps the centre far enough inside the border.
            let left = Mv::new(centre.x - range_x, centre.y - range_y + iy as i16);
            self.dsp.sad_scan_bounded_16x16_at(
                &src,
                &q.reference,
                q.position(x, y, left),
                row,
                bound,
            );
            let row_min = row.iter().copied().min().unwrap_or(u32::MAX);
            if row_min < bound {
                let ix = row.iter().position(|&sad| sad == row_min).unwrap_or(0);
                best = (row_min, ix, iy);
            }
        }
        let (best_sad, ix, iy) = best;
        let quarter = Mv::new(
            centre.x - range_x + ix as i16,
            centre.y - range_y + iy as i16,
        );
        // Even rows of a 16x16 block: 16 bits hold either SAD.
        let sads = HmeSads {
            zero: zero as u16,
            best: best_sad as u16,
        };
        let quarter_luma = Mv::new(quarter.x * HME_SCALE, quarter.y * HME_SCALE);
        let mv = if self.level1 {
            self.hme_level1(quarter)
        } else {
            quarter_luma
        };
        let trace = HmeTrace {
            seed,
            quarter: quarter_luma,
        };
        (mv, sads, trace)
    }

    /// Half-resolution refinement of a quarter-resolution vector over an
    /// 8x3 window (SVT's HME level 1). One quarter-resolution sample is four
    /// luma samples, more than the full-pel window's ±1 rows can bridge;
    /// after this step the full-pel window starts within a luma sample of
    /// the best vector. Returns the vector in luma samples.
    ///
    /// SVT M12 runs level 1 only on low-variance frames; it is on by default
    /// here (`SearchConfig::hme_level1`) because without it about half of the
    /// 8x8 blocks of a synthetic (-60, 30) translation missed their exact
    /// vector.
    fn hme_level1(&self, quarter: Mv) -> Mv {
        let h = self.half;
        let (x, y) = (
            (self.sb_col * HALF_BLOCK) as isize,
            (self.sb_row * HALF_BLOCK) as isize,
        );
        let centre = quarter.scaled(2);
        let mut sums = [[0u32; L1_ROW_POSITIONS]; L1_ROWS];
        let mut row = [0u32; L1_ROW_POSITIONS];
        // Every window position's block lies in one region; past the half
        // level's border it is gathered (`Level::gathered`).
        let corner = (
            x + isize::from(centre.x - L1_RANGE_X),
            y + isize::from(centre.y - L1_RANGE_Y),
        );
        let mut gathered = [0u8; L1_REGION_WIDTH * L1_REGION_HEIGHT];
        let mut reference = (h.reference, (0, 0));
        if let Some(position) = h.region_position(corner, L1_REGION_WIDTH, L1_REGION_HEIGHT) {
            reference.1 = position;
        } else {
            h.gathered(corner, L1_REGION_WIDTH, &mut gathered);
            reference.0 = PlaneView::new(
                &gathered,
                L1_REGION_WIDTH,
                L1_REGION_WIDTH,
                L1_REGION_HEIGHT,
            )
            .expect("the region's samples");
        }
        let (reference, (px, py)) = reference;
        // The 32x32 half-resolution SB as four 16x16 scans per window row.
        for (dqx, dqy) in [(0, 0), (16, 0), (0, 16), (16, 16)] {
            let src = h.source(x + dqx, y + dqy, 16);
            for (iy, total) in sums.iter_mut().enumerate() {
                self.dsp.sad_scan_16x16_even_rows_at(
                    &src,
                    &reference,
                    (px + dqx as usize, py + dqy as usize + iy),
                    &mut row,
                );
                for (t, &sad) in total.iter_mut().zip(&row) {
                    *t += sad;
                }
            }
        }
        let mut best = (u32::MAX, centre);
        for (iy, total) in sums.iter().enumerate() {
            for (ix, &sad) in total.iter().enumerate() {
                if sad < best.0 {
                    let mv = Mv::new(
                        centre.x - L1_RANGE_X + ix as i16,
                        centre.y - L1_RANGE_Y + iy as i16,
                    );
                    best = (sad, mv);
                }
            }
        }
        best.1.scaled(2)
    }

    /// The HME window centre: zero, or a seed candidate if it matches better
    /// (which, and its quarter-resolution vector), its SAD and the zero
    /// vector's.
    fn hme_centre(&self, src: &PlaneView<'_>, x: isize, y: isize) -> (HmeSeed, Mv, u32, u32) {
        let q = self.quarter;
        let mut seeds = [None; 2];
        if SEED_CANDIDATES.temporal {
            seeds[0] = self.last_hme.map(|f| *f.get(self.sb_col, self.sb_row));
        }
        if SEED_CANDIDATES.global {
            let centre = (
                (self.sb_col * SB + SB / 2) as f32,
                (self.sb_row * SB + SB / 2) as f32,
            );
            seeds[1] = Some(self.last_global.mv_at(centre.0, centre.1));
        }
        let mut best = (u32::MAX, Mv::ZERO, HmeSeed::Zero);
        let mut zero = 0;
        let mut tried = 0;
        let kinds = [HmeSeed::Temporal, HmeSeed::Global];
        let candidates = seeds
            .into_iter()
            .zip(kinds)
            .filter_map(|(mv, kind)| mv.map(|mv| (to_quarter(mv), kind)));
        for (mv, kind) in std::iter::once((Mv::ZERO, HmeSeed::Zero)).chain(candidates) {
            let mv = mv.clamped(HME_LIMIT - HME_RANGE_X.max(HME_RANGE_Y));
            if tried > 0 && mv == Mv::ZERO {
                continue;
            }
            let mut sad = [0u32; 1];
            self.dsp
                .sad_scan_16x16_even_rows_at(src, &q.reference, q.position(x, y, mv), &mut sad);
            if tried == 0 {
                zero = sad[0];
            }
            tried += 1;
            if sad[0] < best.0 {
                best = (sad[0], mv, kind);
            }
        }
        (best.2, best.1, best.0, zero)
    }
}

/// The level searches alone over a `size` (luma) frame whose levels are
/// `current`, against the levels of `reference`: each superblock's vector
/// in luma samples, zero where `is_still(sb_col, sb_row)` (a superblock the
/// caller already knows unchanged is not searched, as in the full search).
/// Both pyramids hold both levels, and their half levels' borders when
/// `level1`. No seeds: for two frames with no analysed frame before them.
pub(crate) fn search_levels(
    dsp: &Dsp,
    (config, level1): (&SearchConfig, bool),
    (width, height): (usize, usize),
    (current, reference): (&Pyramid, &Pyramid),
    is_still: impl Fn(usize, usize) -> bool,
) -> Grid<Mv> {
    let quarter = Level::from_plane(current.quarter(), reference.quarter());
    let half = Level::from_plane(current.half(), reference.half());
    let mut vectors = Grid::filled(width.div_ceil(SB), height.div_ceil(SB), Mv::ZERO);
    for (sb_col, sb_row) in vectors.positions() {
        if is_still(sb_col, sb_row) {
            continue;
        }
        let search = LevelSearch {
            dsp,
            config,
            level1,
            half: &half,
            quarter: &quarter,
            last_hme: None,
            last_global: GlobalMotion::NONE,
            sb_col,
            sb_row,
        };
        *vectors.get_mut(sb_col, sb_row) = search.hme().0;
    }
    vectors
}
