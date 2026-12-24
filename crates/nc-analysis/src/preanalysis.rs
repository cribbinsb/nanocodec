//! Per-block statistics of an input frame, and its change against its
//! reference.
//!
//! For every 8x8 luma block: its mean and variance, its zero-vector SAD
//! against the co-located block of the reference picture (the encoder's
//! reconstruction: the residual a block predicted from it at the zero
//! vector pays), and whether it is *static*. Static blocks are the fast
//! path of the encoder (`docs/ARCHITECTURE.md` §5): they are coded as skip
//! unless a later, codec-level quality check objects.
//!
//! Whether a block is static is a question about the scene, and a SAD
//! against the reconstruction also holds the reference's coding error. So
//! the static flags, the static share and every other reader of the
//! scene's own change read the input's 2x2-mean half level against the
//! half level of the reference's SOURCE (`scene_change.rs`,
//! [`PreAnalysis::scene_sads`]), measured strip by strip in the same pass;
//! the limit scales with the measured noise level (from the caller, see
//! `noise`), so sensor noise on a still scene does not read as motion.
//! Every row of the frame is measured. That is the one static rule: this
//! pass decides no flag of its own, and a frame without a reference has no
//! static block.

use core::ops::Range;
use std::sync::OnceLock;

use nc_common::{Picture, Plane, PlaneIndex, PlaneView, SourceFetch, SourcePart, SourcePlane};
use nc_dsp::{Dsp, Moments};

pub use nc_dsp::AnalysisBlock as BlockStats;

use crate::chroma_cells::{self, ChromaCells};
use crate::grid::Grid;
use crate::pyramid::fill_half;
use crate::refined::RefinedRule;
use crate::row_marks::RowMarks;
use crate::scene_change::{ScenePass, SceneReference};

/// Edge of an analysis block, in luma samples.
pub const BLOCK: usize = 8;
/// `BLOCK` as a power of two.
pub(crate) const BLOCK_LOG2: u8 = 3;

/// One 8x8 luma block's moments: what the input alone says about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockMoments {
    /// Sum of the block's samples.
    pub sum: u16,
    /// Sum of squared deviations from the mean (64 x the variance).
    pub sum_sq_dev: u32,
}

// From the record in place: a loop over the frame's blocks then loads only
// the moments it reads (by value it loaded and split the whole record).
impl From<&BlockStats> for BlockMoments {
    fn from(block: &BlockStats) -> Self {
        Self {
            sum: block.sum,
            sum_sq_dev: block.sum_sq_dev,
        }
    }
}

/// What an analyzer's pre-analysis measures beside its block statistics.
#[derive(Debug, Clone, Copy, Default)]
pub struct PreExtras {
    /// The marks of the frame's marked luma rows ([`PreAnalysis::row_marks`]).
    pub row_marks: bool,
    /// The whole units' chroma cells ([`PrePass::set_chroma_cells`]).
    pub chroma_cells: bool,
}

/// Frame-level results of pre-analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct PreAnalysis {
    /// Per-block statistics, on the 8x8 grid. Private to the crate: a
    /// block's record also holds its SAD against the reconstruction and its
    /// static flag, which a reader takes only through a view (`views.rs`).
    /// The input's own part is read through [`PreAnalysis::block_moments`]
    /// and its siblings.
    pub(crate) blocks: Grid<BlockStats>,
    /// `n · variance` of each whole 16x16 luma block, from its four `blocks`
    /// cells ([`macroblock_energy_row`]), on the 16x16 grid (a partial block
    /// at the right or bottom edge has none): what every H.264 leaf decision
    /// and intra gate reads as the source block's AC energy, one load instead
    /// of four cells' sums and bounds checks per decision.
    pub macroblock_energy: Grid<u32>,
    /// Fraction of blocks that are static: the scene's stillness. The
    /// flags are the scene's ([`PreAnalysis::scene_sads`]); a frame without
    /// a reference has no static block and a share of 0.
    pub(crate) static_fraction: f32,
    /// Each 8x8 block's zero-vector change between the input and the
    /// SOURCE of the frame in its reference slot, raster on the `blocks`
    /// grid: the level SAD of the block's 4x4 at the half level, at most
    /// `16 * 255` (`scene_change.rs`: the level is the unit, nothing
    /// converts it). No coding error is in it and nothing is corrected:
    /// `blocks`' static flags and the static share are read from it.
    /// Filled row by row with `blocks`. `None` only for a frame without a
    /// reference (a first frame, or one whose reference slot holds nothing
    /// yet).
    pub(crate) scene_sads: Option<Vec<u16>>,
    /// The frame's refined rule (`refined.rs`): whether the reference
    /// already holds a block as well as this frame's quantizer would code
    /// it, read through [`crate::Residual::block_refined`].
    pub(crate) refined: RefinedRule,
    /// The marks of the frame's marked luma block rows, where asked for
    /// ([`PrePass::new`]): frame hold's exact-repeat test compares them
    /// with the last coded frame's (`row_marks.rs`). Filled row by row
    /// with `blocks`.
    pub row_marks: Option<RowMarks>,
    /// Each whole 16x16 unit's chroma cells' SADs against the same
    /// reconstruction as `blocks`' (`chroma_cells.rs`), where asked for
    /// ([`PrePass::set_chroma_cells`]) on a frame with a reference: on the
    /// grid of `macroblock_energy`. Filled row by row with `blocks`.
    pub(crate) chroma_cells: Option<ChromaCells>,
    /// Whole-picture sums over the blocks, each made by its first reader
    /// ([`Self::residual_weight_sum`], [`Self::totals`]): several readers
    /// (rate control, the block planner, a plugged controller's facts) ask
    /// for them on the same picture.
    pub(crate) sums: Sums,
}

/// Sums over a finished analysis' blocks, each made once. The blocks never
/// change once the analysis is built (`PrePass::finish` builds a new one,
/// with no sums), so the first sum stands. A cache, not part of the
/// analysis: analyses compare equal whether or not a sum was made.
#[derive(Debug, Clone, Default)]
pub(crate) struct Sums {
    weight: OnceLock<f64>,
    totals: OnceLock<BlockTotals>,
}

impl PartialEq for Sums {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// The picture's per-block measures summed exactly, in integers
/// ([`PreAnalysis::totals`]): a reader of the whole picture takes the
/// total instead of walking the blocks again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BlockTotals {
    /// Every block's `sum_sq_dev`.
    pub(crate) sum_sq_dev: u64,
    /// Every block's zero-vector SAD against the reference picture; `None`
    /// where any block has none.
    pub(crate) reference_sad: Option<u64>,
    /// Every block's scene change ([`PreAnalysis::scene_sads`]); `None`
    /// where the scene's change was not measured.
    pub(crate) scene_sad: Option<u64>,
}

impl PreAnalysis {
    /// Columns of the 8x8 block grid.
    #[must_use]
    pub fn cols(&self) -> usize {
        self.blocks.cols()
    }

    /// Rows of the 8x8 block grid.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.blocks.rows()
    }

    /// Blocks of the 8x8 grid.
    #[must_use]
    pub fn block_count(&self) -> usize {
        self.blocks.cells().len()
    }

    /// Every block's moments, in raster order: a reader's loop over the
    /// frame zips it with its own per-block grids (no index, no bounds
    /// check per block).
    pub fn block_moments(&self) -> impl ExactSizeIterator<Item = BlockMoments> + Clone + '_ {
        self.blocks.cells().iter().map(BlockMoments::from)
    }

    /// Every block's expected-bits weight summed, `1 + sqrt(activity)` with
    /// the activity its zero-vector SAD where it has a reference, else its
    /// sum of squared deviations: block AQ's whole-frame weight (nc-encoder
    /// `aq.rs` `bit_weight`, the same f32 value per block), for a frame
    /// that plans offsets on a few cells and needs only their total. One
    /// pass over the block grid with no per-block allocation; the lanes keep
    /// the square roots and sums independent so they vectorise.
    #[must_use]
    pub fn residual_weight_sum(&self) -> f64 {
        *self.sums.weight.get_or_init(|| self.sum_residual_weights())
    }

    /// The blocks' measures summed ([`BlockTotals`]), made on the first
    /// read.
    pub(crate) fn totals(&self) -> BlockTotals {
        *self.sums.totals.get_or_init(|| self.sum_totals())
    }

    /// Whether the blocks' totals have been summed: a reader's test that
    /// it costs nothing where no total is read (feature `test-fixtures`).
    #[cfg(any(test, feature = "test-fixtures"))]
    #[must_use]
    pub fn totals_made(&self) -> bool {
        self.sums.totals.get().is_some()
    }

    /// [`Self::totals`], summed: integer sums without a per-block branch
    /// (a block without a SAD adds zero and is counted out), so the loops
    /// vectorise; integer addition makes any order exact.
    fn sum_totals(&self) -> BlockTotals {
        let cells = self.blocks.cells();
        let sum_sq_dev = cells.iter().map(|b| u64::from(b.sum_sq_dev)).sum();
        let (sad, measured) = cells.iter().fold((0u64, 0usize), |(sum, measured), b| {
            let sad = b.sad_prev();
            (
                sum + u64::from(sad.unwrap_or(0)),
                measured + usize::from(sad.is_some()),
            )
        });
        BlockTotals {
            sum_sq_dev,
            reference_sad: (measured == cells.len()).then_some(sad),
            scene_sad: self
                .scene_sads
                .as_ref()
                .map(|scene| scene.iter().map(|&sad| u64::from(sad)).sum()),
        }
    }

    /// [`Self::residual_weight_sum`], summed.
    fn sum_residual_weights(&self) -> f64 {
        const LANES: usize = 8;
        let weight = |block: &BlockStats| {
            let activity = block.sad_prev().map_or(block.sum_sq_dev, u32::from) as f32;
            f64::from(1. + activity.sqrt())
        };
        let mut lanes = [0f64; LANES];
        let (chunks, remainder) = self.blocks.cells().as_chunks::<LANES>();
        for chunk in chunks {
            for (lane, block) in lanes.iter_mut().zip(chunk) {
                *lane += weight(block);
            }
        }
        lanes.iter().sum::<f64>() + remainder.iter().map(weight).sum::<f64>()
    }

    /// The moments of the blocks of block rows `rows`, in raster order.
    ///
    /// # Panics
    ///
    /// If `rows` reaches past the grid.
    pub fn row_moments(
        &self,
        rows: Range<usize>,
    ) -> impl ExactSizeIterator<Item = BlockMoments> + Clone + '_ {
        let cols = self.blocks.cols();
        self.blocks.cells()[rows.start * cols..rows.end * cols]
            .iter()
            .map(BlockMoments::from)
    }

    /// Block `cell`'s (raster index) moments; `None` outside the grid.
    #[must_use]
    pub fn moments(&self, cell: usize) -> Option<BlockMoments> {
        self.blocks.cells().get(cell).map(BlockMoments::from)
    }

    /// Block (`col`, `row`)'s moments; `None` outside the grid.
    #[must_use]
    pub fn moments_at(&self, col: isize, row: isize) -> Option<BlockMoments> {
        self.blocks.try_get(col, row).map(BlockMoments::from)
    }

    /// Block `cell`'s (raster index) zero-vector change as the scene has
    /// it, a level SAD ([`PreAnalysis::scene_sads`]): the source's own
    /// change (sensor noise on still content), which the noise estimates
    /// and the reuse term read. `None` without a reference or outside the
    /// grid.
    #[must_use]
    pub(crate) fn scene_change(&self, cell: usize) -> Option<u16> {
        self.scene_sads.as_ref()?.get(cell).copied()
    }

    /// Block `cell`'s zero-vector SAD against the reference picture (raster
    /// index on the `blocks` grid): it holds the reference's coding error,
    /// and is the block's real zero-vector luma residual. `None` without a
    /// reference or outside the grid.
    #[must_use]
    pub(crate) fn reference_sad(&self, cell: usize) -> Option<u16> {
        self.blocks.cells().get(cell)?.sad_prev()
    }

    /// [`PreAnalysis::reference_sad`] summed over the `cells` x `cells`
    /// blocks from block (`col`, `row`) that lie in the grid (0 without a
    /// reference): what a larger block pays at the zero vector.
    #[must_use]
    pub(crate) fn reference_sad_sum(&self, col: usize, row: usize, cells: usize) -> u32 {
        (row..row + cells)
            .flat_map(|r| self.blocks.row_run(col, r, cells))
            .map(|block| u32::from(block.sad_prev().unwrap_or(0)))
            .sum()
    }

    /// The largest [`PreAnalysis::scene_change`] of the blocks of block
    /// rows `rows` measured so far: `None` without a reference.
    #[must_use]
    pub(crate) fn largest_scene_change(&self, rows: Range<usize>) -> Option<u16> {
        let cols = self.blocks.cols();
        let sads = self.scene_sads.as_ref()?;
        let end = (rows.end * cols).min(sads.len());
        let measured = &sads[(rows.start * cols).min(end)..end];
        Some(measured.iter().copied().max().unwrap_or(0))
    }

    /// [`PreAnalysis::scene_change`] summed over the `cells` x `cells` blocks
    /// from block (`col`, `row`) that lie in the grid (a superblock's
    /// change): `None` without a reference.
    #[must_use]
    pub(crate) fn scene_sad_sum(&self, col: usize, row: usize, cells: usize) -> Option<u32> {
        let sads = self.scene_sads.as_ref()?;
        let (cols, rows) = (self.blocks.cols(), self.blocks.rows());
        let mut sum = 0u32;
        for r in row..(row + cells).min(rows) {
            for &sad in &sads[r * cols + col.min(cols)..r * cols + (col + cells).min(cols)] {
                sum += u32::from(sad);
            }
        }
        Some(sum)
    }

    /// `n · variance` of the source luma of the `2^log2_size`-square block
    /// at (`x`, `y`) (multiples of 8), from the 8x8 moments: the same value
    /// as measuring the block with the variance kernel against zero. `None`
    /// for blocks below 8x8 or reaching past the grid.
    /// Cells overhanging the picture edge hold replicated border samples, so
    /// callers use it only for blocks inside the analysed picture.
    #[must_use]
    // Always inlined into mode decision: as a call it cost H.264 ~0.1% of
    // its instructions (callgrind, H.264 Fast crowd 720p).
    #[inline(always)]
    #[allow(
        clippy::inline_always,
        reason = "measured: the call costs more than the body"
    )]
    pub fn luma_energy(&self, x: usize, y: usize, log2_size: u8) -> Option<u64> {
        let cells = 1usize << log2_size.checked_sub(BLOCK_LOG2)?;
        let (col0, row0) = (x / BLOCK, y / BLOCK);
        if cells == 2 {
            return self.luma_energy_16x16(col0, row0);
        }
        let (mut sum, mut sum_sq) = (0u64, 0u64);
        for r in 0..cells {
            let run = self.blocks.row_run(col0, row0 + r, cells);
            if run.len() != cells {
                return None;
            }
            for b in run {
                sum += u64::from(b.sum);
                sum_sq += u64::from(b.sum_sq());
            }
        }
        // `Variance::n_variance`: the squared-sum term divides rounding down
        // (a shift, the area being a power of two).
        Some(sum_sq - ((sum * sum) >> (2 * log2_size)))
    }

    /// [`PreAnalysis::luma_energy`] of the 16x16 block whose top-left 8x8
    /// cell is (`col`, `row`): the macroblock every H.264 leaf decision and
    /// intra gate reads, straight from its four cells (two row runs, no
    /// loop), in `u32` (a 16x16 block's squared sum is at most
    /// 256 * 255^2 < 2^24).
    #[inline(always)]
    #[allow(
        clippy::inline_always,
        reason = "inlined into luma_energy, itself always inlined"
    )]
    fn luma_energy_16x16(&self, col: usize, row: usize) -> Option<u64> {
        if col.is_multiple_of(PAIR) && row.is_multiple_of(PAIR) {
            let (mb_col, mb_row) = (col / PAIR, row / PAIR);
            return self
                .macroblock_energy
                .try_get(mb_col as isize, mb_row as isize)
                .map(|&energy| u64::from(energy));
        }
        let top: &[BlockStats; 2] = self.blocks.row_run(col, row, 2).try_into().ok()?;
        let bottom: &[BlockStats; 2] = self.blocks.row_run(col, row + 1, 2).try_into().ok()?;
        Some(u64::from(quad_energy([
            &top[0], &top[1], &bottom[0], &bottom[1],
        ])))
    }

    /// Mean 8x8 luma variance of the frame (SVT's `pic_avg_variance`).
    #[must_use]
    pub fn mean_variance(&self) -> f32 {
        let total = self.totals().sum_sq_dev;
        (total as f64 / (self.blocks.cells().len().max(1) * BLOCK * BLOCK) as f64) as f32
    }

    /// Whether [`Self::mean_variance`] is below `limit`. Exact, and cheap where
    /// it is not: the blocks' sums of squares are never negative, so once the
    /// rows read reach the limit's own total no later row can bring the mean
    /// under it.
    #[must_use]
    pub fn mean_variance_is_below(&self, limit: f32) -> bool {
        let samples = self.blocks.cells().len() * BLOCK * BLOCK;
        let enough = f64::from(limit) * samples as f64;
        if let Some(totals) = self.sums.totals.get() {
            return (totals.sum_sq_dev as f64) < enough;
        }
        let mut sum = 0_u64;
        for row in self.blocks.cells().chunks(self.cols().max(1)) {
            sum += row.iter().map(|b| u64::from(b.sum_sq_dev)).sum::<u64>();
            if sum as f64 >= enough {
                return false;
            }
        }
        (sum as f64) < enough
    }

    /// `per_sad` of each block's change against the reference's source
    /// ([`PreAnalysis::scene_sads`]), summed over the frame: the scene's
    /// own change, at any reference distance. The blocks' own SADs also
    /// hold the reference's coding error (HEVC medium, meva 360p at
    /// 424 kbps: the sum of `1 + sqrt(SAD)` read 55,000 on every frame
    /// from them, against 10,000 from the scene's change and 36,000 on the
    /// frame where the scene moved). `None` where the scene's change was
    /// not measured (no reference, or a reference without its source's
    /// levels): unknown, not a still scene.
    pub(crate) fn scene_change_sum(&self, per_sad: impl Fn(u16) -> f64) -> Option<f64> {
        self.scene_sads
            .as_ref()
            .map(|scene| scene.iter().map(|&sad| per_sad(sad)).sum())
    }

    /// The raster range of each block row on the `blocks` grid, top to
    /// bottom: a reader of several per-block grids slices each with it and
    /// reads the row as plain slices.
    pub fn block_rows(&self) -> impl Iterator<Item = Range<usize>> + Clone + use<> {
        let cols = self.blocks.cols();
        (0..self.blocks.rows()).map(move |row| row * cols..(row + 1) * cols)
    }
}

/// What a frame's changes are measured against.
#[derive(Debug, Clone, Copy)]
pub enum PreReference<'a> {
    /// Nothing: a first frame.
    None,
    /// The encoder's reconstruction of the reference and, where it is kept,
    /// the half level of the reference's source: the SADs against the
    /// reconstruction also hold its coding error, so the static flags come
    /// from the scene's change against the source level
    /// (`scene_change.rs`). The reconstruction alone suffices for the
    /// residual SADs; without the source level the scene's change is not
    /// measured ([`PreAnalysis::scene_sads`] stays `None`: unknown, not
    /// still).
    Reconstruction {
        /// The reconstruction.
        picture: &'a Picture,
        /// The half level of the reference's source, where it is kept.
        scene: Option<SceneReference<'a>>,
    },
}

impl<'a> PreReference<'a> {
    /// The picture the SADs are measured against.
    pub(crate) fn picture(self) -> Option<&'a Picture> {
        match self {
            Self::None => None,
            Self::Reconstruction { picture, .. } => Some(picture),
        }
    }

    /// The reference's source at the half level, where it is kept.
    fn scene(self) -> Option<SceneReference<'a>> {
        match self {
            Self::None => None,
            Self::Reconstruction { scene, .. } => scene,
        }
    }
}

/// Share of 8x8 blocks whose exact moments must equal the previous frame's
/// for the frame to count as a repeat. Sensor noise makes equal moments
/// rare elsewhere; the slack admits a repeat whose source refreshed a few
/// blocks.
pub const REPEAT_BLOCK_SHARE: f32 = 0.98;

/// Whether `cur` repeats `prev` (the previous input, not the reference): a
/// source that duplicates frames (a camera at half the stream rate, a
/// stalled capture) shows almost every block's sum and spread unchanged.
#[must_use]
pub fn repeats(cur: &PreAnalysis, prev: &PreAnalysis) -> bool {
    let shape = |p: &PreAnalysis| (p.blocks.cols(), p.blocks.rows());
    // A resized picture repeats nothing, even one of the same area.
    if shape(cur) != shape(prev) || cur.blocks.cells().is_empty() {
        return false;
    }
    let count = cur.blocks.cells().len();
    let threshold = REPEAT_BLOCK_SHARE * count as f32;
    let (mut same, mut seen) = (0usize, 0usize);
    for (x, y) in cur.blocks.cells().iter().zip(prev.blocks.cells()) {
        seen += 1;
        if x.sum == y.sum && x.sum_sq_dev == y.sum_sq_dev {
            same += 1;
        } else if ((same + count.saturating_sub(seen)) as f32) < threshold {
            // Exact early exit: even if every block left matched, too few
            // would. A moving picture leaves after about 2 % of its blocks
            // (it ran whole on every frame: +0.7 % of H.264 medium's
            // instructions, callgrind 2026-12-02).
            return false;
        }
    }
    same as f32 >= threshold
}

/// A frame's pre-analysis measured a few block rows at a time
/// ([`PrePass::run_to`]), so a caller can work on the rows just measured
/// while they are in cache (the motion search runs superblock row by
/// superblock row behind it), or stop early when a reader of the rows so
/// far has its answer (frame hold).
///
/// Both pictures must have borders of at least one block, so blocks that
/// overhang the right or bottom edge read replicated samples. One pass in
/// strips of two block rows: a strip is one row of 8x8 blocks at the half
/// level, which the scene pass measures in one call while the rows' luma
/// is still in cache. Each luma block row is also downscaled into the
/// frame's half level right after its moments, while it is in cache: on the
/// Cortex-A78 a separate pass re-read the whole luma plane from memory
/// (Jetson bench, crowd 720p: moments plus downscale 74 -> 47 ns per
/// macroblock).
#[derive(Debug)]
pub struct PrePass {
    /// The grid so far: rows before [`PrePass::done`] hold their
    /// statistics, its frame-level values are set by [`PrePass::finish`].
    analysis: PreAnalysis,
    /// Per-call kernel scratch, a whole row of blocks each.
    moments: Vec<Moments>,
    /// Each block's SAD against the reference: the statistics need only
    /// the total (the scene pass measures its own quadrants).
    sads: Vec<u16>,
    /// Static blocks so far: the scene pass's.
    static_count: usize,
    /// The scene's change against the reference's source, for a frame with
    /// a reference (`scene_change.rs`).
    scene: Option<ScenePass>,
    /// Strips (pairs of block rows) measured so far.
    strips_done: usize,
    /// Whether the pass measures the chroma cells ([`Self::set_chroma_cells`]).
    chroma: bool,
}

impl PrePass {
    /// A pass over a frame of luma `size` `(width, height)`, nothing measured
    /// yet. With `row_marks` the pass marks the frame's marked luma rows
    /// ([`PreAnalysis::row_marks`]). The static limit is the scene's
    /// ([`SceneReference::noise_sigma`]).
    #[must_use]
    pub fn new((width, height): (usize, usize), row_marks: bool) -> Self {
        let cols = width.div_ceil(BLOCK);
        let rows = height.div_ceil(BLOCK);
        let mut analysis = whole_frame(
            Grid::filled(cols, rows, BlockStats::default()),
            Grid::filled(cols / PAIR, rows / PAIR, 0),
            0,
        );
        analysis.row_marks = row_marks.then(RowMarks::default);
        Self {
            analysis,
            moments: vec![Moments::default(); cols],
            sads: vec![0; cols],
            static_count: 0,
            scene: None,
            strips_done: 0,
            chroma: false,
        }
    }

    /// Measure the chroma cells too (`chroma_cells.rs`): for a frame whose
    /// coding asks the static skip's test of its blocks. Set before any row
    /// is measured.
    pub fn set_chroma_cells(&mut self, on: bool) {
        self.chroma = on;
    }

    /// The frame's block rows.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.analysis.blocks.rows()
    }

    /// Block rows measured so far.
    #[must_use]
    pub fn done(&self) -> usize {
        (PAIR * self.strips_done).min(self.rows())
    }

    /// The analysis so far: the blocks of the rows before [`Self::done`]
    /// and, for a frame with a reference, their scene change
    /// ([`PreAnalysis::scene_sads`]); its frame-level values are not yet
    /// the frame's.
    #[must_use]
    pub fn so_far(&self) -> &PreAnalysis {
        &self.analysis
    }

    /// Measure block rows of `cur` against `reference` up to `end` (rounded
    /// up to a whole strip of [`PAIR`] rows, at most the frame's),
    /// downscaling each luma block row into `half_level` (the frame's half
    /// level) while it is in cache.
    pub fn run_to(
        &mut self,
        dsp: &Dsp,
        (cur, reference): (&mut SourceFetch<'_>, PreReference<'_>),
        end: usize,
        half_level: &mut Plane,
    ) {
        let cols = self.analysis.blocks.cols();
        let (prev, scene) = (reference.picture(), reference.scene());
        // NV12 chroma is not split a second time for the cells: its units
        // have none (the grid stays absent) and the static test measures
        // them itself (an empty grid was 32,400 cells a frame at 4K).
        let cells_read = self.chroma && cur.chroma_in_place();
        if let (true, Some(_), None) = (cells_read, prev, &self.analysis.chroma_cells) {
            let energy = &self.analysis.macroblock_energy;
            self.analysis.chroma_cells = Some(ChromaCells::new(energy.cols(), energy.rows()));
        }
        if let (Some(scene), None) = (scene, &self.scene) {
            // The grid lives in the analysis so far: the motion search of
            // the rows already measured judges its gates by it
            // (`PrePass::so_far`).
            let pass = ScenePass::new(cols, &scene);
            self.analysis.scene_sads = Some(vec![0; cols * self.rows()]);
            self.scene = Some(pass);
        }
        let strips = self.rows().div_ceil(PAIR);
        let last = end.div_ceil(PAIR).min(strips);
        for strip in self.strips_done..last {
            let y0 = strip * PAIR * BLOCK;
            let luma_strip = cur.fetch_luma(0..cols * BLOCK, y0..y0 + PAIR * BLOCK);
            self.run_strip_rows(dsp, &luma_strip, prev, strip, half_level);
            if let (Some(cells), Some(prev)) = (self.analysis.chroma_cells.as_mut(), prev) {
                chroma_cells::measure_row(dsp, (cur, prev), strip, cells);
            }
            if let (Some(scene), Some(pass), Some(sads)) = (
                scene,
                self.scene.as_mut(),
                self.analysis.scene_sads.as_deref_mut(),
            ) {
                let levels = (&*half_level, scene.half);
                let grids = (&mut self.analysis.blocks, sads);
                self.static_count += pass.strip(dsp, levels, strip, grids);
            }
            // The strip's two block rows are one row of 16x16 blocks.
            let analysis = &mut self.analysis;
            if strip < analysis.macroblock_energy.rows() {
                macroblock_energy_row(&analysis.blocks, strip, &mut analysis.macroblock_energy);
            }
        }
        self.strips_done = self.strips_done.max(last);
    }

    /// Run the (up to two) luma block rows of `strip` from its 16-row
    /// `luma_strip`, each row in the parts the source lies in (whole
    /// blocks: the kernels' outputs are per block).
    fn run_strip_rows(
        &mut self,
        dsp: &Dsp,
        luma_strip: &SourcePlane<'_>,
        prev: Option<&Picture>,
        strip: usize,
        half_level: &mut Plane,
    ) {
        let cols = self.analysis.blocks.cols();
        let block_rows = self.rows();
        let rows = (PAIR * strip..PAIR * (strip + 1)).take_while(|&r| r < block_rows);
        for row in rows {
            let parts = luma_strip.parts(0..cols * BLOCK, row * BLOCK..(row + 1) * BLOCK);
            for part in parts {
                let blocks = part.x / BLOCK..(part.x + part.view.width()) / BLOCK;
                dsp.moments_8x8_row(&part.view, &mut self.moments[blocks.clone()]);
                downscale_block_row(dsp, &part, half_level);
                // A frame without a reference measures no change: its
                // blocks have no SAD and none is static.
                if let Some(prev) = prev {
                    let prev = luma_row(prev, row, blocks.clone());
                    dsp.sad_8x8_row(&part.view, &prev, &mut self.sads[blocks]);
                }
            }
            if let Some(marks) = self.analysis.row_marks.as_mut()
                && RowMarks::marks_row(row)
            {
                marks.push(parts.as_slice());
            }
            let sads = prev.map(|_| &self.sads[..]);
            let out = self.analysis.blocks.row_mut(row);
            dsp.analysis_stats_row(&self.moments, sads, out);
        }
    }

    /// The frame's refined rule (`refined.rs`), set before its rows are
    /// measured.
    pub fn set_refinement(&mut self, refined: RefinedRule) {
        self.analysis.refined = refined;
    }

    /// The frame's pre-analysis, once every row is measured.
    ///
    /// # Panics
    ///
    /// If rows are left to measure.
    #[must_use]
    pub fn finish(self) -> PreAnalysis {
        assert_eq!(self.done(), self.rows(), "pre-analysis finished early");
        PreAnalysis {
            scene_sads: self.analysis.scene_sads,
            refined: self.analysis.refined,
            row_marks: self.analysis.row_marks,
            chroma_cells: self.analysis.chroma_cells,
            ..whole_frame(
                self.analysis.blocks,
                self.analysis.macroblock_energy,
                self.static_count,
            )
        }
    }
}

/// `n · variance` of the 16x16 block of four 8x8 cells (`Variance::n_variance`:
/// the squared-sum term divides rounding down), in `u32`: a 16x16 block's
/// squared sum is at most 256 * 255^2 < 2^24.
#[inline(always)]
#[allow(
    clippy::inline_always,
    reason = "the macroblock row loop and the unaligned lookup inline it"
)]
fn quad_energy(cells: [&BlockStats; 4]) -> u32 {
    let sum: u32 = cells.iter().map(|c| u32::from(c.sum)).sum();
    let sum_sq: u32 = cells.iter().map(|c| c.sum_sq()).sum();
    sum_sq - ((sum * sum) >> (2 * (BLOCK_LOG2 + 1)))
}

/// Fill row `mb_row` of `energy` (the 16x16 grid of [`PreAnalysis::macroblock_energy`])
/// from block rows `2 mb_row` and `2 mb_row + 1` of `blocks`, once both are measured.
fn macroblock_energy_row(blocks: &Grid<BlockStats>, mb_row: usize, energy: &mut Grid<u32>) {
    let (top, bottom) = (
        blocks.row_run(0, PAIR * mb_row, blocks.cols()),
        blocks.row_run(0, PAIR * mb_row + 1, blocks.cols()),
    );
    for ((out, t), b) in energy
        .row_mut(mb_row)
        .iter_mut()
        .zip(top.as_chunks::<PAIR>().0)
        .zip(bottom.as_chunks::<PAIR>().0)
    {
        *out = quad_energy([&t[0], &t[1], &b[0], &b[1]]);
    }
}

/// [`PreAnalysis::macroblock_energy`] of a whole measured block grid.
#[must_use]
pub fn macroblock_energies(blocks: &Grid<BlockStats>) -> Grid<u32> {
    let mut energy = Grid::filled(blocks.cols() / PAIR, blocks.rows() / PAIR, 0);
    for mb_row in 0..energy.rows() {
        macroblock_energy_row(blocks, mb_row, &mut energy);
    }
    energy
}

/// The pre-analysis of a frame from its block grid and the whole frame's
/// static block count.
fn whole_frame(
    blocks: Grid<BlockStats>,
    macroblock_energy: Grid<u32>,
    static_count: usize,
) -> PreAnalysis {
    let cells = blocks.cells().len();
    PreAnalysis {
        static_fraction: static_count as f32 / cells as f32,
        blocks,
        macroblock_energy,
        scene_sads: None,
        refined: RefinedRule::default(),
        row_marks: None,
        chroma_cells: None,
        sums: Sums::default(),
    }
}

/// Luma block rows (and columns) of a strip: a 16x16 block's, and one 8x8
/// block's at the half level.
const PAIR: usize = 2;

/// The 8-row luma strip holding block row `row`.
fn luma_row(picture: &Picture, row: usize, cols: Range<usize>) -> PlaneView<'_> {
    picture
        .plane(PlaneIndex::Y)
        .region(
            (cols.start * BLOCK) as isize,
            (row * BLOCK) as isize,
            cols.len() * BLOCK,
            BLOCK,
        )
        .expect("block row inside padded plane")
}

/// Downscale `luma`, a part of a luma block row (its 8 rows), into its
/// samples of the half-resolution level `half` (fewer at the level's
/// right and bottom edges).
fn downscale_block_row(dsp: &Dsp, luma: &SourcePart<'_>, half: &mut Plane) {
    let (left, top) = (luma.x / 2, luma.y / 2);
    let width = (luma.view.width() / 2).min(half.width().saturating_sub(left));
    let rows = (BLOCK / 2).min(half.height().saturating_sub(top));
    if width == 0 || rows == 0 {
        return;
    }
    let mut view = half.view_mut();
    let mut out = view
        .sub_view_mut(left, top, width, rows)
        .expect("samples inside the half level");
    fill_half(dsp, &luma.view, &mut out);
}

#[cfg(test)]
mod tests {
    use super::BlockStats;
    use nc_common::{Picture, PlaneIndex, PlaneView, Source, SourceFetch};
    use nc_dsp::{BlockSize, Dsp};

    use super::{BLOCK, PAIR, PreAnalysis, PrePass, PreReference, repeats};
    use crate::grid::Grid;
    use crate::pyramid::Pyramid;
    use crate::scene_change::SceneReference;

    fn textured(width: usize, height: usize, phase: usize) -> Picture {
        let mut p = Picture::new(width, height, 16).unwrap();
        for plane in PlaneIndex::ALL {
            let mut v = p.plane_mut(plane).view_mut();
            for y in 0..v.height() {
                for (x, s) in v.row_mut(y).iter_mut().enumerate() {
                    *s = ((x * 37 + y * 11 + phase) % 251) as u8;
                }
            }
        }
        p.extend_borders();
        p
    }

    /// The levels of `picture`'s luma.
    fn levels(dsp: &Dsp, picture: &Picture) -> Pyramid {
        let mut pyramid = Pyramid::new(picture.width(), picture.height()).unwrap();
        pyramid.build(dsp, picture.plane(PlaneIndex::Y));
        pyramid
    }

    /// The whole-frame pre-analysis of `cur` against `reference`: the
    /// reference picture (standing for a reconstruction) and its source.
    fn analyze(dsp: &Dsp, cur: &Picture, reference: Option<(&Picture, &Picture)>) -> PreAnalysis {
        let size = (cur.width(), cur.height());
        let coded = (
            size.0.next_multiple_of(PAIR * BLOCK),
            size.1.next_multiple_of(PAIR * BLOCK),
        );
        let mut fetch = SourceFetch::whole(Source::from_bordered_picture(cur, coded));
        let source_levels = reference.map(|(_, source)| levels(dsp, source));
        let against = reference.zip(source_levels.as_ref()).map_or(
            PreReference::None,
            |((picture, _), levels)| PreReference::Reconstruction {
                picture,
                scene: Some(SceneReference {
                    half: levels.half(),
                    noise_sigma: 0.0,
                }),
            },
        );
        let mut pass = PrePass::new(size, false);
        let mut half = Pyramid::new(size.0, size.1).unwrap();
        let rows = pass.rows();
        pass.run_to(dsp, (&mut fetch, against), rows, half.half_to_fill());
        pass.finish()
    }

    #[test]
    fn the_variance_bound_agrees_with_the_mean() {
        let dsp = Dsp::new();
        let picture = textured(64, 32, 0);
        let mean = analyze(&dsp, &picture, None).mean_variance();
        for limit in [0., 0.5 * mean, 0.999 * mean, 1.001 * mean, 2. * mean] {
            let pre = analyze(&dsp, &picture, None);
            assert_eq!(pre.mean_variance_is_below(limit), mean < limit);
            assert!(!pre.totals_made(), "it needs no total");
            let _ = pre.mean_variance();
            assert_eq!(pre.mean_variance_is_below(limit), mean < limit);
        }
    }

    #[test]
    fn identical_frames_are_static_and_changes_are_not() {
        let dsp = Dsp::new();
        let a = textured(64, 32, 0);
        let mut b = a.clone();
        // Change the 8x8 block (2, 1) only.
        {
            let mut v = b.plane_mut(PlaneIndex::Y).view_mut();
            for y in 8..16 {
                v.row_mut(y)[16..24].fill(255);
            }
        }
        let first = analyze(&dsp, &a, None);
        assert!(
            first
                .blocks
                .cells()
                .iter()
                .all(|s| s.sad_prev().is_none() && !s.is_static())
        );
        assert!(first.scene_sads.is_none());

        let same = analyze(&dsp, &a, Some((&a, &a)));
        assert!(same.blocks.cells().iter().all(BlockStats::is_static));
        assert!((same.static_fraction - 1.0).abs() < f32::EPSILON);

        let changed = analyze(&dsp, &b, Some((&a, &a)));
        assert!(!changed.blocks.get(2, 1).is_static());
        assert!(changed.blocks.get(3, 1).is_static());
    }

    #[test]
    fn the_static_flag_reads_the_source_and_the_sad_the_reference_picture() {
        // A still scene whose reference picture carries coding error: the
        // blocks' SADs hold the error, the scene's change and the static
        // flags do not.
        let dsp = Dsp::new();
        let source = textured(64, 32, 0);
        let mut coded = source.clone();
        for y in 0..32 {
            for s in coded.plane_mut(PlaneIndex::Y).view_mut().row_mut(y) {
                *s = s.saturating_add(9);
            }
        }
        coded.extend_borders();
        let pre = analyze(&dsp, &source, Some((&coded, &source)));
        assert!(pre.blocks.cells().iter().all(BlockStats::is_static));
        assert!((0..pre.blocks.cells().len()).all(|cell| pre.scene_change(cell) == Some(0)));
        assert!(pre.reference_sad(0).is_some_and(|sad| sad > 0));
        assert_eq!(pre.scene_change_sum(f64::from), Some(0.0));
    }

    #[test]
    fn luma_energy_matches_the_variance_kernel() {
        let dsp = Dsp::new();
        let picture = textured(64, 32, 5);
        let pre = analyze(&dsp, &picture, None);
        let zeros = [0u8; 32 * 32];
        for (x, y, log2_size) in [(0, 0, 3), (8, 16, 3), (16, 0, 4), (8, 8, 4), (32, 0, 5)] {
            let n = 1usize << log2_size;
            let size = BlockSize::new(n, n).unwrap();
            let block = picture
                .plane(PlaneIndex::Y)
                .region(x as isize, y as isize, n, n)
                .unwrap();
            let zeros = PlaneView::new(&zeros, n, n, n).unwrap();
            let expected = dsp
                .variance(size, &block, &zeros)
                .n_variance((n * n) as u32);
            assert_eq!(pre.luma_energy(x, y, log2_size), Some(u64::from(expected)));
        }
        assert_eq!(pre.luma_energy(48, 16, 5), None, "past the grid");
        assert_eq!(pre.luma_energy(0, 0, 2), None, "below 8x8");
    }

    #[test]
    fn a_duplicated_frame_repeats_and_a_moved_one_does_not() {
        let dsp = Dsp::new();
        let first = analyze(&dsp, &textured(64, 48, 0), None);
        let again = analyze(&dsp, &textured(64, 48, 0), None);
        let moved = analyze(&dsp, &textured(64, 48, 1), None);
        assert!(repeats(&again, &first));
        assert!(!repeats(&moved, &first));
    }

    #[test]
    fn a_picture_resized_to_the_same_area_does_not_repeat() {
        let flat = |cols, rows| PreAnalysis {
            macroblock_energy: crate::grid::Grid::filled(0, 0, 0),
            scene_sads: None,
            refined: crate::refined::RefinedRule::default(),
            row_marks: None,
            chroma_cells: None,
            sums: super::Sums::default(),
            blocks: Grid::filled(cols, rows, BlockStats::new(0, 0, None, false)),
            static_fraction: 1.,
        };
        assert!(repeats(&flat(4, 2), &flat(4, 2)));
        assert!(!repeats(&flat(2, 4), &flat(4, 2)));
    }

    /// The scene's change reads the scene grid, never the blocks' own SADs.
    #[test]
    fn the_scene_change_sum_reads_the_scene_grid() {
        // 4 x 4 blocks whose SAD against the reference picture is 100 each.
        let against = |scene_sads| PreAnalysis {
            macroblock_energy: Grid::filled(0, 0, 0),
            scene_sads,
            refined: crate::refined::RefinedRule::default(),
            row_marks: None,
            chroma_cells: None,
            sums: super::Sums::default(),
            blocks: Grid::filled(4, 4, BlockStats::new(0, 0, Some(100), false)),
            static_fraction: 0.,
        };
        let sum = |pre: &PreAnalysis| pre.scene_change_sum(f64::from);
        let scene = (0..16).map(|cell| cell / 4 + 1).collect();
        assert_eq!(sum(&against(Some(scene))), Some(4. * (1. + 2. + 3. + 4.)));
        assert_eq!(against(Some(vec![7; 16])).scene_change(5), Some(7));
        assert_eq!(against(Some(vec![7; 16])).reference_sad(5), Some(100));
        // Without a scene grid the change is unknown and nothing is read.
        assert_eq!(sum(&against(None)), None);
        assert_eq!(against(None).scene_change(5), None);
    }

    /// The kept totals equal the per-block sums they replace, bit for bit.
    #[test]
    fn the_totals_are_the_per_block_sums() {
        let block = |cell: u32| {
            let sad = (!cell.is_multiple_of(5)).then_some((cell * 37 % 4000) as u16);
            BlockStats::new(0, cell * 1013, sad, false)
        };
        let pre = |blocks, scene_sads| PreAnalysis {
            macroblock_energy: Grid::filled(0, 0, 0),
            scene_sads,
            refined: crate::refined::RefinedRule::default(),
            row_marks: None,
            chroma_cells: None,
            sums: super::Sums::default(),
            blocks,
            static_fraction: 0.,
        };
        let scene: Vec<u16> = (0..48).map(|cell| cell * 85).collect();
        let full = pre(
            Grid::from_cells(8, 6, (0..48).map(block).collect()),
            Some(scene.clone()),
        );
        let totals = full.totals();
        let variance: u64 = (0..48u32).map(|cell| u64::from(cell * 1013)).sum();
        assert_eq!(totals.sum_sq_dev, variance);
        // A block without a SAD makes the total unknown.
        assert_eq!(totals.reference_sad, None);
        let level_sum: f64 = scene.iter().map(|&sad| f64::from(sad)).sum();
        assert_eq!(full.scene_change_sum(f64::from), Some(level_sum));
        assert_eq!(totals.scene_sad.map(|sum| sum as f64), Some(level_sum));
        let measured = Grid::filled(8, 6, BlockStats::new(0, 7, Some(4080), false));
        let all = pre(measured, None).totals();
        assert_eq!(all.reference_sad, Some(48 * 4080));
        assert_eq!(all.scene_sad, None);
    }
}
