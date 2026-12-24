//! The two views every reader of a frame's analysis goes through, and the
//! two SAD types they hand out.
//!
//! A frame is compared with two different pictures, and the two
//! comparisons answer different questions:
//!
//! - [`Scene`]: the input against the SOURCE of its reference (the 2x2-mean
//!   levels of both). What the scene itself did: which blocks changed, how
//!   much of the picture is static or still, the sensor noise, how the
//!   camera moved, how much of the change motion compensation removes. No
//!   coding error is in any of it. Its measurements are half-level
//!   quantities and are handed out as such (owner, 2026-12-03: the level
//!   is the unit, `scene_change.rs`): a level SAD, a level-sample noise
//!   sigma. Nothing here converts one to luma units; a reader that meets a
//!   full-resolution quantity states its factor where it meets it.
//! - [`Residual`]: the input against the RECONSTRUCTION the encoder predicts
//!   from. What is left to code: the motion field's vectors and match SADs
//!   (search seeds), and each block's zero-vector SAD (skip and static
//!   tests).
//!
//! [`SceneSad`] and [`ResidualSad`] do not convert into each other: a scene
//! question cannot be answered from a SAD that holds coding error, nor a
//! coding decision from one that holds none, and the one sums half-level
//! sample differences (16 a block), the other luma ones (64). The views are borrows of the
//! frame's results: building one computes nothing.

use core::ops::Range;

use crate::analyzer::{FrameAnalysis, MotionAnalysis, SceneBlocks};
use crate::chroma_cells::ChromaCells;
use crate::global::GlobalMotion;
use crate::grid::Grid;
use crate::motion::{AggregatedBlock, BLOCK, MotionBlock, SB, SB_LOG2, SbSearch, SbStats};
use crate::motion_analysis::StillEvidence;
use crate::mv::Mv;
use crate::preanalysis::{BLOCK_LOG2, BlockStats, PreAnalysis};
use crate::refined::{RefinedLimit, RefinedRule};
use crate::still::StillMap;

/// log2 of the side of the smallest aggregated field's blocks (16x16).
const AGGREGATED_MIN_LOG2: u8 = BLOCK_LOG2 + 1;

/// A level SAD of the input against its reference's source: a sum of
/// absolute differences of half-level samples, 16 to a luma 8x8 block (at
/// most `16 * 255` a block).
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct SceneSad(u64);

impl SceneSad {
    pub(crate) const fn new(level: u64) -> Self {
        Self(level)
    }

    /// The SAD, in half-level sample differences (64 bits: the width the
    /// readers sum in).
    #[must_use]
    pub const fn level(self) -> u64 {
        self.0
    }
}

/// A luma SAD of the input against the reconstruction it is predicted from.
/// The motion structs store theirs as plain `u32`s (`motion.rs`); the
/// wrapper is the same 32 bits, made only as a reader takes one.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct ResidualSad(u32);

impl ResidualSad {
    pub(crate) const fn new(luma: u32) -> Self {
        Self(luma)
    }

    /// The SAD, in luma sample differences.
    #[must_use]
    pub const fn luma(self) -> u32 {
        self.0
    }
}

// The motion structs' SADs, typed for the readers outside the crate.

impl MotionBlock {
    /// A block matched at `mv` with luma SAD `sad` against the
    /// reconstruction. For readers' unit tests, which need no search.
    #[must_use]
    pub const fn matched(mv: Mv, sad: u32) -> Self {
        Self { mv, sad }
    }

    /// SAD at `mv`.
    #[must_use]
    pub const fn sad(&self) -> ResidualSad {
        ResidualSad::new(self.sad)
    }
}

impl AggregatedBlock {
    /// SAD of the whole block at `mv`.
    #[must_use]
    pub const fn whole_sad(&self) -> ResidualSad {
        ResidualSad::new(self.whole_sad)
    }

    /// Sum of the four children's best SADs: the cost if each child keeps
    /// its own vector. [`Self::whole_sad`] close to it means the area moves
    /// as one.
    #[must_use]
    pub const fn split_sad(&self) -> ResidualSad {
        ResidualSad::new(self.split_sad)
    }
}

impl SbStats {
    /// Zero-vector SAD of the SB (every other row, doubled).
    #[must_use]
    pub const fn zz_sad(&self) -> ResidualSad {
        ResidualSad::new(self.zz_sad)
    }

    /// Best total SAD at each block size [8x8, 16x16, 32x32, 64x64]: the
    /// sum over the SB of each block's own best SAD (SVT's `me_dist`).
    #[must_use]
    pub fn me_dist(&self) -> [ResidualSad; 4] {
        self.me_dist.map(ResidualSad::new)
    }
}

/// What the scene did between the reference's source and this input
/// (module docs). The per-block answers exist as soon as a block row is
/// analysed ([`PreAnalysis::scene`]); the frame-level ones only on a whole
/// frame's analysis ([`FrameAnalysis::scene`]) and are `None` before.
#[derive(Debug, Clone, Copy)]
pub struct Scene<'a> {
    pre: &'a PreAnalysis,
    motion: Option<&'a MotionAnalysis>,
    still: Option<&'a StillMap>,
    noise_sigma: Option<f32>,
}

impl<'a> Scene<'a> {
    /// Block `cell`'s (raster, 8x8 grid) change at the zero vector; `None`
    /// without a reference.
    #[must_use]
    pub fn change(self, cell: usize) -> Option<SceneSad> {
        self.pre
            .scene_change(cell)
            .map(|sad| SceneSad::new(u64::from(sad)))
    }

    /// The largest change of a block in block rows `rows` (those measured
    /// so far); `None` without a reference.
    #[must_use]
    pub fn largest_change(self, rows: Range<usize>) -> Option<SceneSad> {
        self.pre
            .largest_scene_change(rows)
            .map(|sad| SceneSad::new(u64::from(sad)))
    }

    /// The summed change of the `cells` x `cells` blocks from block
    /// (`col`, `row`) that lie in the grid; `None` where it was not
    /// measured.
    #[must_use]
    pub fn change_sum(self, col: usize, row: usize, cells: usize) -> Option<SceneSad> {
        self.pre
            .scene_sad_sum(col, row, cells)
            .map(|sad| SceneSad::new(u64::from(sad)))
    }

    /// Whether block (`col`, `row`) did not change beyond the noise.
    #[must_use]
    pub fn is_static(self, col: usize, row: usize) -> bool {
        self.pre
            .blocks
            .try_get(col as isize, row as isize)
            .is_some_and(BlockStats::is_static)
    }

    /// Whether none of the `cols` x `rows` blocks from block (`col`, `row`)
    /// changed beyond the noise; false where they reach outside the grid.
    /// Whole row runs at a time: mode decision asks it of every leaf (a
    /// per-block `try_get` cost ~47 instructions).
    #[inline]
    #[must_use]
    pub fn all_static(self, col: usize, row: usize, cols: usize, rows: usize) -> bool {
        (0..rows).all(|r| {
            let run = self.pre.blocks.row_run(col, row + r, cols);
            run.len() == cols && run.iter().all(BlockStats::is_static)
        })
    }

    /// The share of the picture's blocks that are static; `None` where the
    /// scene's change was not measured (no reference, or a reference
    /// without its source's levels kept): unknown, not none static.
    #[must_use]
    pub fn static_share(self) -> Option<f32> {
        self.pre
            .scene_sads
            .as_ref()
            .map(|_| self.pre.static_fraction)
    }

    /// `per_sad` of each block's change, summed over the frame: the
    /// temporal complexity rate control weighs against the spatial one;
    /// `None` where the scene's change was not measured.
    #[must_use]
    pub fn temporal_change(self, per_sad: impl Fn(SceneSad) -> f64) -> Option<f64> {
        self.pre
            .scene_change_sum(|sad| per_sad(SceneSad::new(u64::from(sad))))
    }

    /// Every block's change ([`Scene::temporal_change`] at the level SAD
    /// itself), summed exactly once per picture and kept; `None` where the
    /// scene's change was not measured.
    #[must_use]
    pub fn change_total(self) -> Option<u64> {
        self.pre.totals().scene_sad
    }

    /// The blocks that have been static for several frames, with their run
    /// lengths.
    #[must_use]
    pub fn still(self) -> Option<&'a StillMap> {
        self.still
    }

    /// The running estimate of the sensor-noise sigma, of a half-level
    /// sample (`noise.rs`): for sensor noise, half the luma samples'.
    #[must_use]
    pub fn noise_sigma(self) -> Option<f32> {
        self.noise_sigma
    }

    /// The share of the scene's change that motion compensation removes:
    /// near 0 for a still scene, however noisy, towards 1 for moving
    /// content.
    #[must_use]
    pub fn compensable_share(self) -> Option<f32> {
        self.motion.and_then(MotionAnalysis::compensable_share)
    }

    /// The camera's motion against the reference.
    #[must_use]
    pub fn camera_motion(self) -> Option<GlobalMotion> {
        self.motion.map(|motion| motion.global)
    }

    /// What the full-pel search found about whether the scene is still
    /// (`StillEvidence`): `None` where it was not counted (the encoder did
    /// not ask, or the frame was not searched).
    #[must_use]
    pub fn still_evidence(self) -> Option<StillEvidence> {
        self.motion.and_then(|motion| motion.still_evidence)
    }

    /// Every superblock's vector of the quarter-level search, luma samples
    /// (zero where a gate accepted the zero vector): source against source,
    /// the next frame's search seeds.
    #[must_use]
    pub fn hme_field(self) -> Option<&'a Grid<Mv>> {
        self.motion.map(|motion| &motion.hme)
    }

    /// Each 8x8 block's motion as the scene has it (its vector judged
    /// source against source); `None` on a frame whose matches no reader
    /// asked for.
    #[must_use]
    pub fn blocks(self) -> Option<SceneBlocks<'a>> {
        self.motion.and_then(|motion| motion.scene_blocks(self.pre))
    }
}

/// What is left to code against the reconstruction (module docs). The
/// zero-vector SADs exist as soon as a block row is analysed
/// ([`PreAnalysis::residual`]); the motion field on a searched frame
/// ([`FrameAnalysis::residual`], [`MotionAnalysis::residual`]) and is `None`
/// before.
#[derive(Debug, Clone, Copy)]
pub struct Residual<'a> {
    pre: Option<&'a PreAnalysis>,
    motion: Option<&'a MotionAnalysis>,
    slot: Option<usize>,
}

impl<'a> Residual<'a> {
    /// Block `cell`'s (raster, 8x8 grid) SAD at the zero vector; `None`
    /// without a reference or outside the grid.
    #[must_use]
    pub fn zero_sad(self, cell: usize) -> Option<ResidualSad> {
        self.pre?
            .reference_sad(cell)
            .map(|sad| ResidualSad::new(u32::from(sad)))
    }

    /// The largest zero-vector SAD of the `cols` x `rows` blocks from block
    /// (`col`, `row`), a row run at a time ([`Residual::zero_sad`] of each);
    /// `None` where a block lies outside the grid or has no reference.
    #[must_use]
    pub fn worst_zero_sad(
        self,
        (col, row): (usize, usize),
        (cols, rows): (usize, usize),
    ) -> Option<u32> {
        let pre = self.pre?;
        let mut worst = 0;
        for r in row..row + rows {
            let run = pre.blocks.row_run(col, r, cols);
            if run.len() != cols {
                return None;
            }
            for block in run {
                worst = worst.max(block.sad_prev()?);
            }
        }
        Some(u32::from(worst))
    }

    /// Each whole 16x16 unit's `[U, V]` chroma cell SADs against the same
    /// reconstruction as the blocks' (`chroma_cells.rs`), on the unit grid;
    /// `None` where pre-analysis did not measure them.
    #[must_use]
    pub fn chroma_cells(self) -> Option<&'a ChromaCells> {
        self.pre?.chroma_cells.as_ref()
    }

    /// The reference slot whose reconstruction the SADs and vectors were
    /// measured against: a reader reusing them as measurements of its own
    /// prediction checks that it predicts from this slot.
    #[must_use]
    pub fn slot(self) -> Option<usize> {
        self.slot
    }

    /// Every block's SAD at the zero vector (`None` without a reference),
    /// in raster order: a reader's loop over the frame zips it with
    /// [`PreAnalysis::block_moments`] (no index, no bounds check per block).
    /// Empty on a view without block statistics.
    pub fn zero_sads(self) -> impl ExactSizeIterator<Item = Option<ResidualSad>> + Clone + 'a {
        let blocks = self.pre.map_or(&[][..], |pre| pre.blocks.cells());
        blocks
            .iter()
            .map(|block| block.sad_prev().map(|sad| ResidualSad::new(u32::from(sad))))
    }

    /// Every block's [`Residual::zero_sads`] luma SAD, summed exactly once
    /// per picture and kept; `None` where a block has none (no reference),
    /// zero on a view without block statistics.
    #[must_use]
    pub fn zero_sad_total(self) -> Option<u64> {
        self.pre.map_or(Some(0), |pre| pre.totals().reference_sad)
    }

    /// Block (`col`, `row`)'s SAD at the zero vector; `None` without a
    /// reference or outside the grid.
    #[must_use]
    pub fn zero_sad_at(self, col: isize, row: isize) -> Option<ResidualSad> {
        let sad = self.pre?.blocks.try_get(col, row)?.sad_prev()?;
        Some(ResidualSad::new(u32::from(sad)))
    }

    /// The frame's refined limit at sample step `step` (`refined.rs`): the
    /// coding readers' limit at the step their coding uses. The noise floor
    /// alone without block statistics.
    #[must_use]
    pub fn refined_limit_at(self, step: f32) -> RefinedLimit {
        self.pre
            .map_or_else(RefinedRule::default, |pre| pre.refined)
            .at(step)
    }

    /// The refined test of each 8x8 cell at `limit`, read per cell: its
    /// zero-vector SAD within the limit at its own mean luma (the coding
    /// readers' test, `refined.rs`; a sum over a block hid one changed
    /// cell, "Dark and low-light content"). False without a reference and
    /// outside the grid (the analysed picture's, which a coded picture
    /// padded to its block size may exceed); an empty grid on a view
    /// without block statistics. Read per cell, so a reader that rules a
    /// cell out on cheaper evidence first never tests it.
    #[must_use]
    pub fn refined_cells(self, limit: RefinedLimit) -> RefinedCells<'a> {
        RefinedCells {
            pre: self.pre,
            limit,
        }
    }

    /// Whether the best vector of every square block of side `1 << log2`
    /// (16x16 to 64x64) is zero, on that size's grid, as bits: row by row,
    /// `cols.div_ceil(64)` words a row, block `col` at bit `col % 64` of
    /// word `col / 64` (bits past the row's end clear), into `out` (cleared
    /// first; reused across frames, so nothing is allocated): the vector
    /// [`Residual::aggregated_block`] gives (a bypassed superblock's zero
    /// included), without its SADs. A word a row segment lets a reader
    /// rule out 64 moving blocks with one test (`static_evidence.rs`). The
    /// grid's (columns, rows); `None` (and `out` empty) without the field
    /// or at another size.
    pub fn zero_best_into(self, log2: u8, out: &mut Vec<u64>) -> Option<(usize, usize)> {
        out.clear();
        let motion = self.motion?;
        let level = usize::from(log2.checked_sub(AGGREGATED_MIN_LOG2)?);
        let blocks = &motion.aggregated.get(level)?.blocks;
        let (cols, rows) = (blocks.cols(), blocks.rows());
        let words = cols.div_ceil(u64::BITS as usize);
        // One superblock row and one block row at a time: no lookup per
        // block (built per block through `bypassed`, the grid cost an
        // H.264 veryfast frame of a 720p clip about 0.25 M instructions,
        // `frame_cost`).
        let shift = SB_LOG2 - log2;
        let sb_cols = motion.sb.cols();
        let sb_blocks = (1u64 << (1 << shift)) - 1;
        for row in 0..rows {
            let first = out.len();
            for squares in blocks.row_run(0, row, cols).chunks(u64::BITS as usize) {
                let zero = squares.iter().enumerate().fold(0u64, |word, (bit, block)| {
                    word | (u64::from(block.mv == Mv::ZERO) << bit)
                });
                out.push(zero);
            }
            // A bypassed superblock's blocks all read the zero vector.
            for (sb, stats) in motion
                .sb
                .row_run(0, row >> shift, sb_cols)
                .iter()
                .enumerate()
            {
                if stats.search.is_bypass() {
                    let col = sb << shift;
                    if col < cols {
                        let bits = sb_blocks << (col % u64::BITS as usize);
                        out[first + col / u64::BITS as usize] |= bits;
                    }
                }
            }
            if cols % u64::BITS as usize != 0 {
                out[first + words - 1] &= (1u64 << (cols % u64::BITS as usize)) - 1;
            }
        }
        Some((cols, rows))
    }

    /// The 8x8 field's size in blocks, (columns, rows); `None` without a
    /// motion field.
    #[must_use]
    pub fn field_size(self) -> Option<(usize, usize)> {
        self.motion
            .map(|motion| (motion.fine.cols(), motion.fine.rows()))
    }

    /// The best vector of the square block of side `1 << log2` (8x8 to
    /// 64x64) at (`col`, `row`) on that size's grid; `None` without a
    /// motion field, at another size or outside the grid.
    #[must_use]
    pub fn vector(self, log2: u8, col: isize, row: isize) -> Option<Mv> {
        let motion = self.motion?;
        match log2.checked_sub(BLOCK_LOG2)? {
            0 => motion.fine.try_get(col, row).map(|block| block.mv),
            level => {
                let field = motion.aggregated.get(usize::from(level) - 1)?;
                field.blocks.try_get(col, row).map(|block| block.mv)
            }
        }
    }

    /// The vectors of the up to `count` 8x8 blocks from (`col`, `row`)
    /// along its row that lie in the field (none without one).
    pub fn block_vectors(
        self,
        col: usize,
        row: usize,
        count: usize,
    ) -> impl ExactSizeIterator<Item = Mv> + 'a {
        let run = self
            .motion
            .map_or(&[][..], |motion| motion.fine.row_run(col, row, count));
        run.iter().map(|block| block.mv)
    }

    /// `per_vector` of every vector of the field of square blocks of side
    /// `1 << log2` (16x16 to 64x64), on that field's grid; `None` without
    /// a motion field or at another size.
    #[must_use]
    pub fn map_vectors<T>(self, log2: u8, per_vector: impl Fn(Mv) -> T) -> Option<Grid<T>> {
        let level = usize::from(log2.checked_sub(AGGREGATED_MIN_LOG2)?);
        let blocks = &self.motion?.aggregated.get(level)?.blocks;
        let cells = blocks.cells().iter().map(|block| per_vector(block.mv));
        Some(Grid::from_cells(
            blocks.cols(),
            blocks.rows(),
            cells.collect(),
        ))
    }

    /// 8x8 block (`col`, `row`)'s best vector and its match SAD. `None`
    /// outside the field, and on a view without the frame's block
    /// statistics ([`MotionAnalysis::residual`]): a bypassed superblock's
    /// SADs are theirs ([`SbSearch::is_bypass`]).
    #[must_use]
    pub fn block(self, col: isize, row: isize) -> Option<MotionBlock> {
        let (pre, motion) = (self.pre?, self.motion?);
        let block = *motion.fine.try_get(col, row)?;
        if !bypassed(motion, BLOCK_LOG2, col, row) {
            return Some(block);
        }
        let zero = pre.blocks.try_get(col, row)?.sad_prev().unwrap_or(0);
        Some(MotionBlock::matched(Mv::ZERO, u32::from(zero)))
    }

    /// Every 8x8 block's best vector and match SAD, a block row at a time
    /// in raster order; `None` where [`Residual::block`] has none.
    #[must_use]
    pub fn block_rows(
        self,
    ) -> Option<impl Iterator<Item = impl Iterator<Item = MotionBlock> + 'a> + 'a> {
        let (pre, motion) = (self.pre?, self.motion?);
        let (cols, rows) = (motion.fine.cols(), motion.fine.rows());
        if (pre.blocks.cols(), pre.blocks.rows()) != (cols, rows) {
            return None;
        }
        let cells = SB / BLOCK;
        Some((0..rows).map(move |row| {
            // A superblock's part of the row at a time: its path is tested
            // once, not at every block.
            let found = motion.fine.row_run(0, row, cols).chunks(cells);
            let zeros = pre.blocks.row_run(0, row, cols).chunks(cells);
            let paths = motion.sb.row_run(0, row / cells, motion.sb.cols());
            found
                .zip(zeros)
                .zip(paths)
                .flat_map(|((found, zeros), path)| {
                    let bypass = path.search.is_bypass();
                    found.iter().zip(zeros).map(move |(&block, stats)| {
                        if bypass {
                            let zero = stats.sad_prev().unwrap_or(0);
                            MotionBlock::matched(Mv::ZERO, u32::from(zero))
                        } else {
                            block
                        }
                    })
                })
        }))
    }

    /// The best single vector and the whole and split SADs of the square
    /// block of side `1 << log2` (16x16 to 64x64) at (`col`, `row`) on
    /// that size's grid. `None` at another size, outside the field, and
    /// where [`Residual::block`] has none.
    #[must_use]
    pub fn aggregated_block(self, log2: u8, col: isize, row: isize) -> Option<AggregatedBlock> {
        let (pre, motion) = (self.pre?, self.motion?);
        let level = usize::from(log2.checked_sub(AGGREGATED_MIN_LOG2)?);
        let block = *motion.aggregated.get(level)?.blocks.try_get(col, row)?;
        let shift = SB_LOG2 - log2;
        let Some(sb) = motion.sb.try_get(col >> shift, row >> shift) else {
            return Some(block);
        };
        if !sb.search.is_bypass() {
            return Some(block);
        }
        // Every block of a bypassed superblock keeps the zero vector, so
        // the whole block and its four children both pay its 8x8 SADs: for
        // the superblock itself, the total the search took (`zz_sad`, the
        // same sum over the same blocks).
        let zero = if log2 == SB_LOG2 {
            sb.zz_sad
        } else {
            let cells = 1usize << (log2 - BLOCK_LOG2);
            pre.reference_sad_sum(col as usize * cells, row as usize * cells, cells)
        };
        Some(AggregatedBlock {
            mv: Mv::ZERO,
            whole_sad: zero,
            split_sad: zero,
        })
    }

    /// Which search path superblock (`sb_col`, `sb_row`) took (a zero-vector
    /// gate's bypass, or the hierarchical search); `None` without a motion
    /// field or outside the grid.
    #[must_use]
    pub fn search_path(self, sb_col: usize, sb_row: usize) -> Option<SbSearch> {
        self.motion?
            .sb
            .try_get(sb_col as isize, sb_row as isize)
            .map(|stats| stats.search)
    }

    /// Superblock (`sb_col`, `sb_row`)'s HME vector (luma samples, after the
    /// half-level refinement): the full-pel window's centre and the next
    /// frame's temporal seed. `None` without a motion field or outside the
    /// grid (zero where the superblock ran no HME).
    #[must_use]
    pub fn hme_vector(self, sb_col: usize, sb_row: usize) -> Option<Mv> {
        self.motion?
            .hme
            .try_get(sb_col as isize, sb_row as isize)
            .copied()
    }

    /// Per-superblock search statistics.
    #[must_use]
    pub fn superblocks(self) -> Option<&'a Grid<SbStats>> {
        self.motion.map(|motion| &motion.sb)
    }

    /// Every superblock's 8x8 [`SbStats::me_dist`] luma SAD (each 8x8
    /// block's best full-pel SAD; a bypassed superblock's zero-vector SAD)
    /// summed, kept as the search ran; `None` exactly where
    /// [`Residual::superblocks`] is.
    #[must_use]
    pub fn mc_sad_total(self) -> Option<u64> {
        self.motion.map(|motion| motion.mc_sad_total)
    }
}

/// The refined test of each 8x8 cell ([`Residual::refined_cells`]).
#[derive(Debug, Clone, Copy)]
pub struct RefinedCells<'a> {
    pre: Option<&'a PreAnalysis>,
    limit: RefinedLimit,
}

impl<'a> RefinedCells<'a> {
    /// The grid's size in cells, (columns, rows): the analysed picture's.
    #[must_use]
    pub fn size(&self) -> (usize, usize) {
        self.pre
            .map_or((0, 0), |pre| (pre.blocks.cols(), pre.blocks.rows()))
    }

    /// Row `row` of the grid (empty outside it): one lookup for a run of
    /// cells.
    #[must_use]
    pub fn row(&self, row: usize) -> RefinedRow<'a> {
        let blocks = self
            .pre
            .map_or(&[][..], |pre| pre.blocks.row_run(0, row, pre.blocks.cols()));
        RefinedRow {
            blocks,
            limit: self.limit,
        }
    }
}

/// One row of [`RefinedCells`].
#[derive(Debug, Clone, Copy)]
pub struct RefinedRow<'a> {
    blocks: &'a [BlockStats],
    limit: RefinedLimit,
}

impl RefinedRow<'_> {
    /// Whether every cell of `cols` of the row is refined; false without a
    /// reference or if any cell lies outside the grid. One slice of each
    /// array for the run, not a lookup a cell.
    #[inline]
    #[must_use]
    pub fn all(&self, cols: std::ops::Range<usize>) -> bool {
        let Some(blocks) = self.blocks.get(cols.clone()) else {
            return false;
        };
        // The signed change is not stored: the SAD and luma terms decide
        // where the drift bound is off (|diff| <= SAD always holds); with
        // it on no cell is refined here (fail closed; the caller measures
        // the change: `Self::all_with_reference_sums`).
        !self.limit.bounds_drift() && blocks.iter().all(|&block| self.admits(block, 0))
    }

    /// Whether every cell of `cols` of the row is refined given each cell's
    /// reference sample sum in `ref_sums` (one a cell of `cols`, measured
    /// by the caller: `Dsp::sad_quad_max_8x8_row`), the signed change
    /// being the cell's source sum less it; false outside the grid.
    #[inline]
    #[must_use]
    pub fn all_with_reference_sums(&self, cols: std::ops::Range<usize>, ref_sums: &[u16]) -> bool {
        debug_assert_eq!(cols.len(), ref_sums.len(), "one reference sum a cell");
        self.blocks.get(cols).is_some_and(|blocks| {
            blocks.iter().zip(ref_sums).all(|(&block, &reference)| {
                // Both sums are at most 64 x 255 = 16,320: the difference
                // fits i16.
                let diff = block.sum as i16 - reference as i16;
                self.admits(block, diff)
            })
        })
    }

    /// Whether every cell of `cols` of the row has a zero-vector SAD of at
    /// most `bound`; false without a reference or outside the grid.
    #[inline]
    #[must_use]
    pub fn sads_within(&self, cols: std::ops::Range<usize>, bound: u32) -> bool {
        self.blocks.get(cols).is_some_and(|blocks| {
            blocks
                .iter()
                .all(|block| block.sad_prev().is_some_and(|sad| u32::from(sad) <= bound))
        })
    }

    /// The refined test of cells `64 * word` to `64 * word + 63` of the
    /// row, one bit a cell (bit `col % 64`; clear outside the grid): the
    /// cells of a row segment tested together in one branch-free pass
    /// (each cell's bit is [`Self::all`] of that cell), for a segment with
    /// many candidates, where testing them one by one costs more.
    #[must_use]
    pub fn word(&self, word: usize) -> u64 {
        let start = word * CELLS_PER_WORD;
        let Some(blocks) = self.blocks.get(start..) else {
            return 0;
        };
        let blocks = &blocks[..blocks.len().min(CELLS_PER_WORD)];
        // As `all`: a drift bound with no measured change fails closed.
        if self.limit.bounds_drift() {
            return 0;
        }
        let mut passes = [0u8; CELLS_PER_WORD];
        for (pass, block) in passes.iter_mut().zip(blocks) {
            *pass = u8::from(self.admits(*block, 0));
        }
        // Eight 0/1 bytes to eight bits a multiply: byte i lands on bit
        // 56 + i, the products of other bytes on other bits.
        passes
            .as_chunks::<8>()
            .0
            .iter()
            .enumerate()
            .fold(0, |bits, (index, &bytes)| {
                let bytes = u64::from_le_bytes(bytes);
                bits | ((bytes.wrapping_mul(BYTES_TO_BITS) >> 56) << (8 * index))
            })
    }

    /// Whether one cell, of signed change `diff`, is refined; branch-free
    /// (no SAD: not refined).
    #[inline]
    fn admits(&self, block: BlockStats, diff: i16) -> bool {
        let sad = block.sad_prev();
        sad.is_some() & self.limit.admits(sad.unwrap_or(0), block.sum, diff)
    }
}

/// Cells a [`RefinedRow::word`] tests.
const CELLS_PER_WORD: usize = u64::BITS as usize;

/// Multiplies eight 0/1 bytes into eight bits at the top of the word.
const BYTES_TO_BITS: u64 = 0x0102_0408_1020_4080;

/// Whether a zero-vector gate bypassed the search of the superblock that
/// holds the square block of side `1 << log2` at (`col`, `row`) on that
/// size's grid ([`SbSearch::is_bypass`]).
fn bypassed(motion: &MotionAnalysis, log2: u8, col: isize, row: isize) -> bool {
    let shift = SB_LOG2 - log2;
    motion
        .sb
        .try_get(col >> shift, row >> shift)
        .is_some_and(|stats| stats.search.is_bypass())
}

impl PreAnalysis {
    /// A frame's block statistics given as they are, `static_share` of them
    /// static, as a reference coded without loss leaves them: each block's
    /// SAD against the reference picture stands as its scene change, a
    /// level SAD (no scene change where a block has none). No row marks, no macroblock
    /// energies. For readers' unit tests, which need no analyzer: compiled
    /// only into tests (feature `test-fixtures`, a dev-dependency), so no
    /// encoder can read a scene change made from a SAD against the
    /// reconstruction.
    #[cfg(any(test, feature = "test-fixtures"))]
    #[must_use]
    pub fn from_blocks(blocks: Grid<BlockStats>, static_share: f32) -> Self {
        let scene_sads = blocks.cells().iter().map(BlockStats::sad_prev).collect();
        Self {
            blocks,
            macroblock_energy: Grid::filled(0, 0, 0),
            static_fraction: static_share,
            scene_sads,
            refined: crate::refined::RefinedRule::default(),
            row_marks: None,
            chroma_cells: None,
            sums: crate::preanalysis::Sums::default(),
        }
    }

    /// The scene view of the blocks analysed so far (per-block answers
    /// only).
    #[must_use]
    pub fn scene(&self) -> Scene<'_> {
        Scene {
            pre: self,
            motion: None,
            still: None,
            noise_sigma: None,
        }
    }

    /// The residual view of the blocks analysed so far (zero-vector SADs
    /// only).
    #[must_use]
    pub fn residual(&self) -> Residual<'_> {
        Residual {
            pre: Some(self),
            motion: None,
            slot: None,
        }
    }
}

impl FrameAnalysis {
    /// The analysis of a frame with only `pre`'s block statistics: no
    /// motion, still map or reference slot. For readers' unit tests
    /// (feature `test-fixtures`), as [`PreAnalysis::from_blocks`].
    #[cfg(any(test, feature = "test-fixtures"))]
    #[must_use]
    pub fn from_pre(pre: PreAnalysis) -> Self {
        Self {
            pre,
            motion: None,
            noise_sigma: 0.,
            noise_measured: false,
            still: None,
            repeat: None,
            reconstruction_slot: None,
        }
    }

    /// The scene view of the frame.
    #[must_use]
    pub fn scene(&self) -> Scene<'_> {
        Scene {
            pre: &self.pre,
            motion: self.motion.as_ref(),
            still: self.still.as_ref(),
            noise_sigma: Some(self.noise_sigma),
        }
    }

    /// The residual view of the frame.
    #[must_use]
    pub fn residual(&self) -> Residual<'_> {
        Residual {
            pre: Some(&self.pre),
            motion: self.motion.as_ref(),
            slot: self.reconstruction_slot,
        }
    }

    /// The input's own block statistics (moments and energies: no
    /// reference is involved), and the views of a frame without motion.
    #[must_use]
    pub fn pre(&self) -> &PreAnalysis {
        &self.pre
    }

    /// The frame's motion results, when it was searched: an opaque handle,
    /// read through [`MotionAnalysis::scene`] or
    /// [`MotionAnalysis::residual`].
    #[must_use]
    pub fn motion(&self) -> Option<&MotionAnalysis> {
        self.motion.as_ref()
    }
}

impl MotionAnalysis {
    /// The scene view of this motion with the frame's block statistics
    /// `pre` (no still map or noise level: those are the whole frame's,
    /// [`FrameAnalysis::scene`]).
    #[must_use]
    pub fn scene<'a>(&'a self, pre: &'a PreAnalysis) -> Scene<'a> {
        Scene {
            pre,
            motion: Some(self),
            still: None,
            noise_sigma: None,
        }
    }

    /// The residual view of the motion field alone: its vectors, search
    /// paths and superblock statistics. No block SAD: the zero-vector SADs
    /// are the block statistics', and so are a bypassed superblock's
    /// matches ([`MotionAnalysis::residual_with`]).
    #[must_use]
    pub fn residual(&self) -> Residual<'_> {
        Residual {
            pre: None,
            motion: Some(self),
            slot: None,
        }
    }

    /// The residual view of this motion with the frame's block statistics
    /// `pre`: the motion field's SADs as well (no slot: that is the whole
    /// frame's, [`FrameAnalysis::residual`]).
    #[must_use]
    pub fn residual_with<'a>(&'a self, pre: &'a PreAnalysis) -> Residual<'a> {
        Residual {
            pre: Some(pre),
            motion: Some(self),
            slot: None,
        }
    }
}
