//! The level searches of one superblock ([`LevelSearch`]): the
//! quarter-resolution search (HME) and its half-resolution refinement
//! (level 1). They read only the two frames' 2x2-mean levels, source
//! against source, so they also run where no full-resolution picture is at
//! hand: [`search_levels`] is the search of a whole frame at its levels
//! alone (the start-up look-ahead, which keeps only levels of its second
//! frame).

use nc_common::PlaneView;
use nc_dsp::{Dsp, ScanBest};

use super::predict::PositionCounts;
use super::{
    HALF_BLOCK, HME_BLOCK, HME_LIMIT, HME_ROW_POSITIONS, HME_SCALE, HmeSads, HmeSeed, HmeTrace,
    L1_RANGE_X, L1_RANGE_Y, L1_REGION_HEIGHT, L1_REGION_WIDTH, L1_ROW_POSITIONS, L1_ROWS, Level,
    MAX_HME_SCALED_RANGE, SB, SEED_CANDIDATES, SearchConfig, to_quarter,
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
    /// The diagnostic's position counts (`predict.rs`).
    pub(super) counts: &'a PositionCounts,
}

/// The coarse walk's first window: x in -4..=4, y in -1..=1 quarter
/// samples around its start (the owner's 9x3; `coarse_walk.py` on the
/// whole pool: the wide answer lies inside it on about 95 % of
/// superblocks).
const WALK_HALF_WIDTH: i16 = 4;
const WALK_HALF_HEIGHT: i16 = 1;
/// Positions of the first window.
const WALK_FIRST: usize = (2 * WALK_HALF_WIDTH as usize + 1) * (2 * WALK_HALF_HEIGHT as usize + 1);
/// A left or right extension of the walk: a whole first window's width.
const WALK_BLOCK_WIDTH: i16 = 2 * WALK_HALF_WIDTH + 1;
/// Repetitive texture: a second minimum of the first window, at least
/// [`TEXTURE_MIN_DISTANCE`] positions from the first, within 1/2^this of
/// it (at least one SAD unit). Hypothesis of the design hand-over (texture
/// leads the walk away ~60 % of the time on the whole pool, and its first
/// windows have near-equal minima); measured by the diagnostic.
const TEXTURE_TOLERANCE_SHIFT: u32 = 5;
const TEXTURE_MIN_DISTANCE: i16 = 2;

/// The coarse walk's result (`LevelSearch::walk`).
#[derive(Debug, Clone, Copy)]
pub(super) struct Walk {
    /// The best quarter-level vector, in quarter samples.
    pub(super) quarter: Mv,
    /// Its SAD and the zero vector's (even rows of the 16x16 quarter block).
    pub(super) sad: u32,
    pub(super) zero: u32,
    /// The first window looked like repetitive texture and the whole
    /// coarse window was searched instead of walking.
    pub(super) widened: bool,
}

/// The walk's best so far: the smallest SAD, then the nearest to the start
/// (city-block), then the first measured.
#[derive(Debug, Clone, Copy)]
struct WalkBest {
    sad: u32,
    distance: u32,
    offset: Mv,
}

impl WalkBest {
    fn offer(&mut self, sad: u32, offset: Mv) {
        let distance = offset.l1_distance(Mv::ZERO);
        if (sad, distance) < (self.sad, self.distance) {
            *self = Self {
                sad,
                distance,
                offset,
            };
        }
    }
}

/// The rectangle of offsets the walk has measured, inclusive.
#[derive(Debug, Clone, Copy)]
struct Region {
    x0: i16,
    x1: i16,
    y0: i16,
    y1: i16,
}

impl LevelSearch<'_, '_> {
    /// Quarter-resolution search: the best vector (in luma samples) over
    /// the window around the best of zero and the seed candidates, with the
    /// SADs it measured at zero and at that vector, and its centre and
    /// quarter-level vector.
    pub(super) fn hme(&self) -> (Mv, HmeSads, HmeTrace) {
        let q = self.quarter;
        let (x, y) = self.quarter_origin();
        let src = q.source(x, y, HME_BLOCK);
        let (seed, centre, cost, zero) = self.hme_centre(&src, x, y);
        let (range_x, range_y) = self.config.hme_window();
        let mut positions = [0u32; HME_ROW_POSITIONS];
        let row = &mut positions[..=2 * range_x as usize];
        let rows = 2 * range_y as usize + 1;
        // The seed's SAD is already known: it competes from its own
        // position, so an equal cost replaces it only at an earlier raster
        // position, matching the full scan. `hme_centre` keeps the centre
        // far enough inside the border.
        let start = ScanBest {
            sad: cost,
            column: range_x as usize,
            row: range_y as usize,
        };
        let left = Mv::new(centre.x - range_x, centre.y - range_y);
        let (best, scanned) = self.dsp.sad_scan_best_16x16_at(
            &src,
            &q.reference,
            q.position(x, y, left),
            row,
            rows,
            start,
        );
        self.counts.add_coarse(scanned * row.len());
        let ScanBest {
            sad: best_sad,
            column: ix,
            row: iy,
        } = best;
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
    pub(super) fn hme_level1(&self, quarter: Mv) -> Mv {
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

    /// The quarter-level block's top-left sample. A superblock overhanging
    /// the picture edge would match its padding too; the block slides back
    /// inside the picture instead (it then also covers part of the
    /// neighbouring SB, which moves alike).
    fn quarter_origin(&self) -> (isize, isize) {
        let q = self.quarter;
        let inside =
            |sb: usize, extent: usize| (sb * HME_BLOCK).min(extent.saturating_sub(HME_BLOCK));
        (
            inside(self.sb_col, q.cur.width()) as isize,
            inside(self.sb_row, q.cur.height()) as isize,
        )
    }

    /// The quarter-level SADs at the vectors `mvs` (quarter samples, held
    /// within [`HME_LIMIT`]).
    pub(super) fn quarter_sads<const N: usize>(&self, mvs: [Mv; N]) -> [u32; N] {
        let q = self.quarter;
        let (x, y) = self.quarter_origin();
        let src = q.source(x, y, HME_BLOCK);
        self.counts.add_coarse(N);
        mvs.map(|mv| {
            let mut sad = [0u32; 1];
            let position = q.position(x, y, mv.clamped(HME_LIMIT));
            self.dsp
                .sad_scan_16x16_even_rows_at(&src, &q.reference, position, &mut sad);
            sad[0]
        })
    }

    /// The zero vector's quarter-level SAD and the smallest over the walk's
    /// first window around `start` (quarter samples): the quarter-level
    /// statistics ([`HmeSads`]) of a superblock the predictive search did
    /// not walk, measured over a window as the hierarchical search's are,
    /// so the frame's compensable share (`motion_analysis.rs`) keeps its
    /// meaning.
    pub(super) fn first_window_sads(&self, start: Mv) -> (u32, u32) {
        let q = self.quarter;
        let (x, y) = self.quarter_origin();
        let src = q.source(x, y, HME_BLOCK);
        let start = start.clamped(HME_LIMIT - WALK_HALF_WIDTH);
        let [zero] = self.quarter_sads([Mv::ZERO]);
        let mut row = [0u32; 2 * WALK_HALF_WIDTH as usize + 1];
        let mut best = zero;
        for dy in -WALK_HALF_HEIGHT..=WALK_HALF_HEIGHT {
            let left = Mv::new(start.x - WALK_HALF_WIDTH, start.y + dy);
            let position = q.position(x, y, left);
            self.dsp
                .sad_scan_bounded_16x16_at(&src, &q.reference, position, &mut row, best);
            best = row.iter().copied().fold(best, u32::min);
        }
        self.counts.add_coarse(WALK_FIRST);
        (zero, best)
    }

    /// The owner's coarse walk from quarter-level vector `start`: the 9x3
    /// first window, then, while its best is on the measured region's edge,
    /// a whole window's width of columns on that side (left, right) and a
    /// row on that side (top, bottom), until the best is inside, the reach
    /// ([`HME_LIMIT`]) is met or the hierarchical window's position count
    /// is spent (`budget_scale` times it). A first window with a second, distant near-equal minimum
    /// (repetitive texture, where the walk is led away) searches the
    /// hierarchical window around `start` instead. Ties go to the vector
    /// nearest `start`: no raster-order bias toward the top left.
    pub(super) fn walk(&self, start: Mv, budget_scale: usize) -> Walk {
        let q = self.quarter;
        let (x, y) = self.quarter_origin();
        let src = q.source(x, y, HME_BLOCK);
        let start = Mv::new(
            start
                .x
                .clamp(-HME_LIMIT + WALK_HALF_WIDTH, HME_LIMIT - WALK_HALF_WIDTH),
            start
                .y
                .clamp(-HME_LIMIT + WALK_HALF_HEIGHT, HME_LIMIT - WALK_HALF_HEIGHT),
        );
        let reach = Region {
            x0: -HME_LIMIT - start.x,
            x1: HME_LIMIT - start.x,
            y0: -HME_LIMIT - start.y,
            y1: HME_LIMIT - start.y,
        };
        let [zero] = self.quarter_sads([Mv::ZERO]);
        // The first window in full: the texture test reads every SAD.
        let mut first =
            [[0u32; 2 * WALK_HALF_WIDTH as usize + 1]; 2 * WALK_HALF_HEIGHT as usize + 1];
        let mut best = WalkBest {
            sad: u32::MAX,
            distance: u32::MAX,
            offset: Mv::ZERO,
        };
        for (iy, row) in first.iter_mut().enumerate() {
            let dy = iy as i16 - WALK_HALF_HEIGHT;
            let left = Mv::new(start.x - WALK_HALF_WIDTH, start.y + dy);
            self.dsp
                .sad_scan_16x16_even_rows_at(&src, &q.reference, q.position(x, y, left), row);
            for (ix, &sad) in row.iter().enumerate() {
                best.offer(sad, Mv::new(ix as i16 - WALK_HALF_WIDTH, dy));
            }
        }
        self.counts.add_coarse(WALK_FIRST);
        let region = Region {
            x0: -WALK_HALF_WIDTH,
            x1: WALK_HALF_WIDTH,
            y0: -WALK_HALF_HEIGHT,
            y1: WALK_HALF_HEIGHT,
        };
        let widened = repeated_minimum(&first, best);
        let (range_x, range_y) = self.config.hme_window();
        let scan = |region: Region, best: &mut WalkBest| {
            self.scan_region(&src, (x, y), start, region, best)
        };
        if widened {
            let whole = Region {
                x0: (-range_x).max(reach.x0).min(region.x0),
                x1: range_x.min(reach.x1).max(region.x1),
                y0: (-range_y).max(reach.y0).min(region.y0),
                y1: range_y.min(reach.y1).max(region.y1),
            };
            for part in whole.around(region) {
                scan(part, &mut best);
            }
        } else {
            let budget = (2 * range_x as usize + 1) * (2 * range_y as usize + 1) * budget_scale;
            grow(region, reach, budget, &mut best, scan);
        }
        let walked = Mv::new(start.x + best.offset.x, start.y + best.offset.y);
        // Zero was measured above: with `corrections.walk_keeps_zero` it
        // wins where the walk found nothing better (a strictly smaller SAD;
        // ties keep the walk's vector), so the recovery never centres on a
        // worse match than no motion. One comparison, no extra SAD.
        let (quarter, sad) = if self.config.corrections.walk_keeps_zero && zero < best.sad {
            (Mv::ZERO, zero)
        } else {
            (walked, best.sad)
        };
        Walk {
            quarter,
            sad,
            zero,
            widened,
        }
    }

    /// Offer every position of `region` (offsets from `start`) to `best`,
    /// one bounded scan per row (in parts of at most a hierarchical row);
    /// the positions measured.
    fn scan_region(
        &self,
        src: &PlaneView<'_>,
        (x, y): (isize, isize),
        start: Mv,
        region: Region,
        best: &mut WalkBest,
    ) -> usize {
        let q = self.quarter;
        let mut row = [0u32; HME_ROW_POSITIONS];
        let mut positions = 0;
        for dy in region.y0..=region.y1 {
            let mut dx = region.x0;
            while dx <= region.x1 {
                let n = ((region.x1 - dx + 1) as usize).min(HME_ROW_POSITIONS);
                let out = &mut row[..n];
                // One above the best: an equal SAD is measured exactly, so
                // the tie rule sees it.
                let bound = best.sad.saturating_add(1);
                let left = Mv::new(start.x + dx, start.y + dy);
                self.dsp.sad_scan_bounded_16x16_at(
                    src,
                    &q.reference,
                    q.position(x, y, left),
                    out,
                    bound,
                );
                for (i, &sad) in out.iter().enumerate() {
                    if sad < bound {
                        best.offer(sad, Mv::new(dx + i as i16, dy));
                    }
                }
                positions += n;
                dx += n as i16;
            }
        }
        self.counts.add_coarse(positions);
        positions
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
        // A centre is held far enough inside the level borders for this
        // frame's window (its reach, centre plus window, is at most
        // `HME_LIMIT`): per axis by that axis' window
        // (`corrections.centre_per_axis`), else both axes by the widest
        // window, which cuts an accurate vertical seed at 64 luma under the
        // 9-row window.
        let (range_x, range_y) = if self.config.corrections.centre_per_axis {
            self.config.hme_window()
        } else {
            (MAX_HME_SCALED_RANGE, MAX_HME_SCALED_RANGE)
        };
        let hold = |mv: Mv| {
            Mv::new(
                mv.x.clamp(range_x - HME_LIMIT, HME_LIMIT - range_x),
                mv.y.clamp(range_y - HME_LIMIT, HME_LIMIT - range_y),
            )
        };
        let kinds = [HmeSeed::Temporal, HmeSeed::Global];
        let candidates = seeds
            .into_iter()
            .zip(kinds)
            .filter_map(|(mv, kind)| mv.map(|mv| (to_quarter(mv), kind)));
        for (mv, kind) in std::iter::once((Mv::ZERO, HmeSeed::Zero)).chain(candidates) {
            let mv = hold(mv);
            if tried > 0 && mv == Mv::ZERO {
                continue;
            }
            let mut sad = [0u32; 1];
            self.dsp
                .sad_scan_16x16_even_rows_at(src, &q.reference, q.position(x, y, mv), &mut sad);
            self.counts.add_coarse(1);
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

impl Region {
    /// The parts of `self` outside `inner` (which it contains): the rows
    /// above and below it, then the columns left and right of it.
    fn around(self, inner: Region) -> impl Iterator<Item = Region> {
        [
            Region {
                y1: inner.y0 - 1,
                ..self
            },
            Region {
                y0: inner.y1 + 1,
                ..self
            },
            Region {
                x1: inner.x0 - 1,
                y0: inner.y0,
                y1: inner.y1,
                ..self
            },
            Region {
                x0: inner.x1 + 1,
                y0: inner.y0,
                y1: inner.y1,
                ..self
            },
        ]
        .into_iter()
        .filter(|r| r.x0 <= r.x1 && r.y0 <= r.y1)
    }
}

/// The owner's grow rule from the measured `region` (offsets inside
/// `reach`): while `best` lies on its edge, a whole first window's width
/// of columns on that side (left, right) and a row on that side (top,
/// bottom), each measured by `scan`, until `best` is inside, the reach is
/// met or `budget` positions are spent.
fn grow(
    mut region: Region,
    reach: Region,
    budget: usize,
    best: &mut WalkBest,
    mut scan: impl FnMut(Region, &mut WalkBest) -> usize,
) {
    let mut positions = WALK_FIRST;
    while positions < budget {
        let at = best.offset;
        let mut grew = false;
        if at.x == region.x0 && region.x0 > reach.x0 {
            let x0 = (region.x0 - WALK_BLOCK_WIDTH).max(reach.x0);
            positions += scan(
                Region {
                    x0,
                    x1: region.x0 - 1,
                    ..region
                },
                best,
            );
            region.x0 = x0;
            grew = true;
        } else if at.x == region.x1 && region.x1 < reach.x1 {
            let x1 = (region.x1 + WALK_BLOCK_WIDTH).min(reach.x1);
            positions += scan(
                Region {
                    x0: region.x1 + 1,
                    x1,
                    ..region
                },
                best,
            );
            region.x1 = x1;
            grew = true;
        }
        if at.y == region.y0 && region.y0 > reach.y0 {
            let y0 = region.y0 - 1;
            positions += scan(
                Region {
                    y0,
                    y1: y0,
                    ..region
                },
                best,
            );
            region.y0 = y0;
            grew = true;
        } else if at.y == region.y1 && region.y1 < reach.y1 {
            let y1 = region.y1 + 1;
            positions += scan(
                Region {
                    y0: y1,
                    y1,
                    ..region
                },
                best,
            );
            region.y1 = y1;
            grew = true;
        }
        if !grew {
            break;
        }
    }
}

/// Whether the walk's first window has a second minimum within the texture
/// tolerance of `best`, at least [`TEXTURE_MIN_DISTANCE`] positions from it
/// (Chebyshev): the surface of repetitive texture.
fn repeated_minimum<const W: usize, const H: usize>(first: &[[u32; W]; H], best: WalkBest) -> bool {
    let tolerance = (best.sad >> TEXTURE_TOLERANCE_SHIFT).max(1);
    first.iter().enumerate().any(|(iy, row)| {
        row.iter().enumerate().any(|(ix, &sad)| {
            let offset = Mv::new(ix as i16 - WALK_HALF_WIDTH, iy as i16 - WALK_HALF_HEIGHT);
            let apart = (offset.x - best.offset.x)
                .abs()
                .max((offset.y - best.offset.y).abs());
            apart >= TEXTURE_MIN_DISTANCE && sad <= best.sad.saturating_add(tolerance)
        })
    })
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
    let counts = PositionCounts::default();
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
            counts: &counts,
        };
        *vectors.get_mut(sb_col, sb_row) = search.hme().0;
    }
    vectors
}
