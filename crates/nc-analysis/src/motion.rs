//! Motion estimation on source frames (`ENCODER_PLAN.md` §2.4).
//!
//! Four steps, coarse to fine:
//!
//! 1. **Seed**, at eighth resolution on 16x16 blocks (each covers 128x128
//!    luma): an exhaustive search over a small window. It needs no
//!    predictors, so it catches fast or sudden motion (the first moving
//!    frame, a drone turning) that candidate-based searches would miss by
//!    settling in a local minimum. Cheap because the level is tiny.
//! 2. **Coarse**, at quarter resolution on 8x8 blocks (32x32 luma).
//!    Candidates: zero, the covering seed vector, the spatial neighbours
//!    already searched this frame, the co-located block of the previous
//!    coarse field, and the previous frame's global motion; the best is
//!    refined with a diamond walk.
//! 3. **Full resolution, 16x16**, EPZS style. Candidates: zero, the
//!    left/top/top-right vectors of this frame, the co-located, right and
//!    below vectors of the previous frame's 16x16 field, this frame's
//!    global motion, and the covering coarse vector. If the best candidate is
//!    already as good as its neighbours achieved (the openh264 "predicted
//!    SAD" test), the diamond refinement is skipped.
//! 4. **Full resolution, 8x8**: the 16x16 search measures every vector it
//!    tries per 8x8 quarter (one quarter-SAD kernel call per four vectors),
//!    so each 8x8 block starts from the best of its parent's vectors for
//!    free. Only blocks that still match much worse than their share of the
//!    parent (motion boundaries) search further, over their left/top
//!    neighbours' vectors and a short diamond.
//!
//! Blocks pre-analysis marked static take the zero vector without any
//! search. Vectors are whole samples of the level they live on; sub-pel
//! refinement is a codec concern and happens later, against reconstructed
//! references.

use nc_common::Plane;
use nc_dsp::{BlockSize, Dsp};

use crate::aggregate::{AggregatedBlock, AggregatedField};
use crate::global::GlobalMotion;
use crate::grid::Grid;
use crate::mv::Mv;
use crate::preanalysis::{BlockStats, PreAnalysis};
use crate::search::{Candidates, Match, Search, SearchArea, Window};

/// Block edge of the seed level.
pub const SEED_BLOCK: usize = 16;
/// Block edge of the coarse level and of the finest full-resolution field.
pub const BLOCK: usize = 8;
/// Block edge of the first full-resolution field.
pub const BLOCK_16: usize = 16;
/// Pyramid scale of the coarse level relative to full resolution.
pub const COARSE_SCALE: i16 = 4;
/// Pyramid scale of the seed level relative to the coarse level.
pub const SEED_TO_COARSE: i16 = 2;
/// Half-width of the exhaustive seed window, in eighth-resolution samples
/// (64 luma samples). Must stay below the pyramid border minus a block.
pub const SEED_RANGE: i16 = 8;
/// Largest coarse vector component, in quarter-resolution samples (128
/// luma samples). Must stay below the pyramid border minus a block.
pub const COARSE_LIMIT: i16 = 32;
/// Largest full-resolution vector component, in luma samples: the coarse
/// reach plus room for refinement.
pub const FINE_LIMIT: i16 = 144;

/// Coarse blocks along each edge of one seed block.
const COARSE_PER_SEED: usize = SEED_BLOCK / BLOCK * SEED_TO_COARSE as usize;
/// 16x16 blocks along each edge of one coarse block (32x32 luma).
const BLOCKS_16_PER_COARSE: usize = BLOCK * COARSE_SCALE as usize / BLOCK_16;

/// Diamond moves allowed per block. Provisional.
const COARSE_MAX_STEPS: usize = 16;
const FULL_MAX_STEPS: usize = 8;
const REFINE_8X8_MAX_STEPS: usize = 2;
/// Rate weight of a vector difference, in SAD units per sample. Provisional.
const MV_COST_PER_PEL: u32 = 4;
/// Seed-level weight of vector length: just enough to prefer the shorter of
/// two equal matches on flat areas.
const SEED_MV_COST_PER_PEL: u32 = 1;
/// Skip 16x16 refinement when the best candidate's SAD is at most this
/// fraction of the median of the neighbours' final SADs (openh264 uses
/// ~0.9)...
const EARLY_EXIT_FRACTION_NUM: u32 = 9;
const EARLY_EXIT_FRACTION_DEN: u32 = 10;
/// ... or at most one unit per sample outright. A noise-adaptive floor would
/// skip more refinements on noisy video, but the spatial noise estimate
/// reads fine texture as noise and then accepts wrong vectors; revisit with
/// a temporal noise estimate.
const EARLY_EXIT_SAD_PER_PIXEL: u32 = 1;
/// An 8x8 block searches on its own only if its best inherited SAD exceeds
/// this multiple of its share (a quarter) of the parent's SAD, and one unit
/// per sample: a sign it lies on a motion boundary. Provisional.
const REFINE_8X8_FACTOR_NUM: u32 = 3;
const REFINE_8X8_FACTOR_DEN: u32 = 2;

/// Result of searching one block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MotionBlock {
    /// Best vector, in samples of the level it was found on.
    pub mv: Mv,
    /// SAD at `mv`.
    pub sad: u32,
    /// SAD of the best other vector tried (`u32::MAX` if none): close to
    /// `sad` means the match is ambiguous (flat or repetitive content).
    pub second_best_sad: u32,
}

/// Full-resolution motion: the 8x8 field and the 16x16 field it was
/// derived from.
#[derive(Debug, Clone, PartialEq)]
pub struct FullResMotion {
    /// 8x8 vectors, in luma samples.
    pub field_8x8: Grid<MotionBlock>,
    /// 16x16 vectors with whole- and split-block SADs (split = the four
    /// 8x8 SADs).
    pub field_16x16: AggregatedField,
}

/// Exhaustively search the seed (eighth-resolution) level over
/// `±SEED_RANGE`. Ties go to the shorter vector.
#[must_use]
pub fn seed_search(dsp: &Dsp, cur: &Plane, prev: &Plane) -> Grid<MotionBlock> {
    let cols = cur.width().div_ceil(SEED_BLOCK);
    let rows = cur.height().div_ceil(SEED_BLOCK);
    let size = square(SEED_BLOCK);
    let window = Window::new(prev);
    let mut field = Grid::filled(cols, rows, MotionBlock::default());
    for (col, row) in field.positions() {
        let (x, y) = ((col * SEED_BLOCK) as isize, (row * SEED_BLOCK) as isize);
        let src = cur
            .region(x, y, SEED_BLOCK, SEED_BLOCK)
            .expect("block inside padded plane");
        let mut best = (u32::MAX, MotionBlock::default());
        let mut second_best_sad = u32::MAX;
        for dy in -SEED_RANGE..=SEED_RANGE {
            for group_start in seed_group_starts() {
                let mvs = [0, 1, 2, 3].map(|i| Mv::new(group_start + i, dy));
                let positions = mvs.map(|mv| window.position(x, y, mv));
                let sads = dsp.sad_x4_at(size, &src, &window.view, positions);
                for (mv, sad) in mvs.into_iter().zip(sads) {
                    let cost = sad + SEED_MV_COST_PER_PEL * mv.l1_distance(Mv::ZERO);
                    if cost < best.0 {
                        second_best_sad = second_best_sad.min(best.1.sad);
                        best = (
                            cost,
                            MotionBlock {
                                mv,
                                sad,
                                second_best_sad: u32::MAX,
                            },
                        );
                    } else if mv != best.1.mv {
                        second_best_sad = second_best_sad.min(sad);
                    }
                }
            }
        }
        *field.get_mut(col, row) = MotionBlock {
            second_best_sad,
            ..best.1
        };
    }
    field
}

/// Starts of the groups of four horizontally adjacent positions (one
/// `sad_x4` call each) covering `-SEED_RANGE..=SEED_RANGE`. The window is
/// `2 * SEED_RANGE + 1` wide, an odd number, so whole groups never tile it
/// exactly: the last group is pulled back to end at the window edge and
/// overlaps its neighbour.
fn seed_group_starts() -> impl Iterator<Item = i16> {
    let last = SEED_RANGE - 3;
    (-SEED_RANGE..last).step_by(4).chain([last])
}

/// Search the coarse (quarter-resolution) level.
#[must_use]
pub fn coarse_search(
    dsp: &Dsp,
    cur: &Plane,
    prev: &Plane,
    seed: &Grid<MotionBlock>,
    prev_field: Option<&Grid<MotionBlock>>,
    global_hint: Mv,
) -> Grid<MotionBlock> {
    let cols = cur.width().div_ceil(BLOCK);
    let rows = cur.height().div_ceil(BLOCK);
    let mut field = Grid::filled(cols, rows, MotionBlock::default());
    for (col, row) in field.positions() {
        let (c, r) = (col as isize, row as isize);
        let left = field.try_get(c - 1, r).map(|b| b.mv);
        let top = field.try_get(c, r - 1).map(|b| b.mv);
        let top_right = field.try_get(c + 1, r - 1).map(|b| b.mv);
        let temporal = prev_field.and_then(|f| f.try_get(c, r)).map(|b| b.mv);
        let seeded = seed
            .try_get(
                (col / COARSE_PER_SEED) as isize,
                (row / COARSE_PER_SEED) as isize,
            )
            .map(|b| b.mv.scaled(SEED_TO_COARSE));
        let pred = spatial_predictor(left, top, top_right);

        let mut candidates = Candidates::new();
        for mv in [
            Some(Mv::ZERO),
            Some(pred),
            Some(global_hint),
            seeded,
            left,
            top,
            top_right,
            temporal,
        ] {
            candidates.push(mv);
        }
        let area = area(cur, prev, col, row, BLOCK, COARSE_LIMIT, pred);
        *field.get_mut(col, row) = run_search(dsp, area, candidates.as_slice(), |s| {
            s.refine_diamond(COARSE_MAX_STEPS);
        });
    }
    field
}

/// Search full resolution: 16x16 blocks, then 8x8 blocks from their
/// parents. `pre` is this frame's pre-analysis (static blocks skip the
/// search); `prev_16x16` is the previous frame's 16x16 field.
#[must_use]
pub fn full_res_search(
    dsp: &Dsp,
    cur: &Plane,
    prev: &Plane,
    pre: &PreAnalysis,
    coarse: &Grid<MotionBlock>,
    prev_16x16: Option<&AggregatedField>,
    global: &GlobalMotion,
) -> FullResMotion {
    let (field_16x16, quarters) = search_16x16(dsp, cur, prev, pre, coarse, prev_16x16, global);
    let field_8x8 = search_8x8(dsp, cur, prev, pre, &field_16x16, &quarters);
    let with_split = Grid::from_cells(
        field_16x16.cols(),
        field_16x16.rows(),
        field_16x16
            .positions()
            .map(|(col, row)| {
                let parent = field_16x16.get(col, row);
                AggregatedBlock {
                    mv: parent.mv,
                    whole_sad: parent.sad,
                    split_sad: children(&field_8x8, col, row).map(|b| b.sad).sum(),
                }
            })
            .collect(),
    );
    FullResMotion {
        field_8x8,
        field_16x16: AggregatedField {
            size: BLOCK_16,
            blocks: with_split,
        },
    }
}

/// The 16x16 field, plus each block's best match per 8x8 quarter (`None`
/// for blocks skipped as static).
fn search_16x16(
    dsp: &Dsp,
    cur: &Plane,
    prev: &Plane,
    pre: &PreAnalysis,
    coarse: &Grid<MotionBlock>,
    prev_field: Option<&AggregatedField>,
    global: &GlobalMotion,
) -> (Grid<MotionBlock>, Grid<Option<[Match; 4]>>) {
    let cols = cur.width().div_ceil(BLOCK_16);
    let rows = cur.height().div_ceil(BLOCK_16);
    let early_exit_min = EARLY_EXIT_SAD_PER_PIXEL * (BLOCK_16 * BLOCK_16) as u32;
    let mut field = Grid::filled(cols, rows, MotionBlock::default());
    let mut quarters = Grid::filled(cols, rows, None);
    for (col, row) in field.positions() {
        if let Some(block) = static_parent(&pre.blocks, col, row) {
            *field.get_mut(col, row) = block;
            continue;
        }
        let (c, r) = (col as isize, row as isize);
        let left = field.try_get(c - 1, r).copied();
        let top = field.try_get(c, r - 1).copied();
        let top_right = field.try_get(c + 1, r - 1).copied();
        let pred = spatial_predictor(
            left.map(|b| b.mv),
            top.map(|b| b.mv),
            top_right.map(|b| b.mv),
        );
        let coarse_mv = coarse
            .try_get(
                (col / BLOCKS_16_PER_COARSE) as isize,
                (row / BLOCKS_16_PER_COARSE) as isize,
            )
            .map(|b| b.mv.scaled(COARSE_SCALE));
        let temporal = |dc: isize, dr: isize| {
            prev_field
                .and_then(|f| f.blocks.try_get(c + dc, r + dr))
                .map(|b| b.mv)
        };
        let centre_x = (col * BLOCK_16 + BLOCK_16 / 2) as f32;
        let centre_y = (row * BLOCK_16 + BLOCK_16 / 2) as f32;

        let mut candidates = Candidates::new();
        for mv in [
            Some(Mv::ZERO),
            Some(pred),
            Some(global.mv_at(centre_x, centre_y)),
            left.map(|b| b.mv),
            top.map(|b| b.mv),
            top_right.map(|b| b.mv),
            temporal(0, 0),
            temporal(1, 0),
            temporal(0, 1),
            coarse_mv,
        ] {
            candidates.push(mv);
        }
        let neighbour_sad = median_sad(left, top, top_right);
        let early_exit_sad = early_exit_min.max(
            neighbour_sad.map_or(0, |m| m * EARLY_EXIT_FRACTION_NUM / EARLY_EXIT_FRACTION_DEN),
        );
        let mut search =
            Search::with_quarters(dsp, area(cur, prev, col, row, BLOCK_16, FINE_LIMIT, pred));
        search.evaluate(candidates.as_slice());
        if search.best().sad > early_exit_sad {
            search.refine_diamond(FULL_MAX_STEPS);
        }
        *field.get_mut(col, row) = result(&search);
        *quarters.get_mut(col, row) = search.quarter_matches();
    }
    (field, quarters)
}

fn search_8x8(
    dsp: &Dsp,
    cur: &Plane,
    prev: &Plane,
    pre: &PreAnalysis,
    parents: &Grid<MotionBlock>,
    quarters: &Grid<Option<[Match; 4]>>,
) -> Grid<MotionBlock> {
    let cols = cur.width().div_ceil(BLOCK);
    let rows = cur.height().div_ceil(BLOCK);
    let mut field = Grid::filled(cols, rows, MotionBlock::default());
    for (col, row) in field.positions() {
        if let Some(block) = static_block(pre.blocks.get(col, row)) {
            *field.get_mut(col, row) = block;
            continue;
        }
        let parent = *parents.get(col / 2, row / 2);
        let inherited = quarters
            .get(col / 2, row / 2)
            .map(|q| q[(row % 2) * 2 + col % 2]);
        let refine_above = (EARLY_EXIT_SAD_PER_PIXEL * (BLOCK * BLOCK) as u32)
            .max(parent.sad / 4 * REFINE_8X8_FACTOR_NUM / REFINE_8X8_FACTOR_DEN);
        if let Some(m) = inherited.filter(|m| m.sad <= refine_above) {
            *field.get_mut(col, row) = MotionBlock {
                mv: m.mv,
                sad: m.sad,
                second_best_sad: u32::MAX,
            };
            continue;
        }
        // Likely a motion boundary: search this block on its own.
        let (c, r) = (col as isize, row as isize);
        let left = field.try_get(c - 1, r).map(|b| b.mv);
        let top = field.try_get(c, r - 1).map(|b| b.mv);
        let pred = spatial_predictor(left, top, field.try_get(c + 1, r - 1).map(|b| b.mv));
        let mut candidates = Candidates::new();
        for mv in [inherited.map(|m| m.mv), Some(parent.mv), left, top] {
            candidates.push(mv);
        }
        let mut search = Search::new(dsp, area(cur, prev, col, row, BLOCK, FINE_LIMIT, pred));
        search.evaluate(candidates.as_slice());
        search.refine_diamond(REFINE_8X8_MAX_STEPS);
        *field.get_mut(col, row) = result(&search);
    }
    field
}

/// The search area of block (`col`, `row`) of edge `size`.
fn area<'a>(
    cur: &'a Plane,
    prev: &'a Plane,
    col: usize,
    row: usize,
    size: usize,
    limit: i16,
    pred: Mv,
) -> SearchArea<'a> {
    let (x, y) = ((col * size) as isize, (row * size) as isize);
    SearchArea {
        src: cur
            .region(x, y, size, size)
            .expect("block inside padded plane"),
        reference: Window::new(prev),
        x,
        y,
        size: square(size),
        limit,
        pred,
        mv_cost_per_pel: MV_COST_PER_PEL,
    }
}

/// Evaluate `candidates`, then run `refine` on the search.
fn run_search(
    dsp: &Dsp,
    area: SearchArea<'_>,
    candidates: &[Mv],
    refine: impl FnOnce(&mut Search<'_>),
) -> MotionBlock {
    let mut search = Search::new(dsp, area);
    search.evaluate(candidates);
    refine(&mut search);
    result(&search)
}

fn result(search: &Search<'_>) -> MotionBlock {
    let best = search.best();
    MotionBlock {
        mv: best.mv,
        sad: best.sad,
        second_best_sad: search.second_best_sad(),
    }
}

/// The result for an 8x8 block pre-analysis found static: zero motion, at
/// the SAD pre-analysis already measured. No second-best is known.
fn static_block(stats: &BlockStats) -> Option<MotionBlock> {
    stats.is_static.then(|| MotionBlock {
        mv: Mv::ZERO,
        sad: stats.sad_prev.expect("static blocks have a previous frame"),
        second_best_sad: u32::MAX,
    })
}

/// The result for a 16x16 block whose 8x8 children (those inside the
/// picture) are all static.
fn static_parent(stats: &Grid<BlockStats>, col: usize, row: usize) -> Option<MotionBlock> {
    let mut sad = 0;
    for kid in children(stats, col, row) {
        sad += static_block(kid)?.sad;
    }
    Some(MotionBlock {
        mv: Mv::ZERO,
        sad,
        second_best_sad: u32::MAX,
    })
}

/// The (up to four) cells of a finer grid covered by cell (`col`, `row`)
/// of the grid one level up.
fn children<T>(grid: &Grid<T>, col: usize, row: usize) -> impl Iterator<Item = &T> {
    [(0, 0), (1, 0), (0, 1), (1, 1)]
        .into_iter()
        .filter_map(move |(dc, dr)| grid.try_get((2 * col + dc) as isize, (2 * row + dr) as isize))
}

fn square(edge: usize) -> BlockSize {
    BlockSize::new(edge, edge).expect("motion block sizes are valid")
}

/// Median of the available neighbour vectors (missing ones count as zero,
/// as in H.264 at picture edges).
fn spatial_predictor(left: Option<Mv>, top: Option<Mv>, top_right: Option<Mv>) -> Mv {
    match (left, top, top_right) {
        (Some(l), None, None) => l,
        (l, t, tr) => Mv::median3(
            l.unwrap_or(Mv::ZERO),
            t.unwrap_or(Mv::ZERO),
            tr.unwrap_or(Mv::ZERO),
        ),
    }
}

/// Median of the neighbours' final SADs, if all three exist.
fn median_sad(
    left: Option<MotionBlock>,
    top: Option<MotionBlock>,
    top_right: Option<MotionBlock>,
) -> Option<u32> {
    let (a, b, c) = (left?.sad, top?.sad, top_right?.sad);
    Some(a.max(b).min(a.min(b).max(c)))
}
