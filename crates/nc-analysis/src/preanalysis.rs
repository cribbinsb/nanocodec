//! Per-block source statistics against the previous source frame.
//!
//! For every 8x8 luma block: its mean and variance, its SAD against the
//! co-located block of the previous frame, and whether it is *static*.
//! Static blocks are the fast path of the encoder (`docs/ARCHITECTURE.md` §5): they
//! are coded as skip unless a later, codec-level quality check objects.
//!
//! A block is static when, against the previous frame at zero motion:
//!
//! 1. the 8x8 luma SAD is small,
//! 2. no 4x4 quarter of it changed much on its own (catches a small object
//!    moving inside an otherwise still block), and
//! 3. neither 4x4 chroma block changed much (catches colour-only changes).
//!
//! "Small" scales with the measured noise level, so sensor noise on a still
//! scene does not read as motion. All thresholds are provisional: they are
//! named here so tuning (`docs/PROCEDURES.md` "Tunable parameters and
//! tuning") has one place to change them.
//!
//! The noise level comes from the caller (see `noise`).
//!
//! **Even rows.** With [`StatRows::Even`] every statistic reads even rows
//! only: the pass is memory-bound on the Cortex-A78 (each frame stream
//! ~55 cycles per macroblock), and rows are separate cache lines. Moments
//! come from each block's four even rows, doubled (so mean and variance keep
//! their scale). The luma change is one quadrant-SAD call on the even rows
//! of a two-block-row strip, which gives each block's left and right
//! 4-column halves over its four even rows; doubled, their sum estimates
//! the block SAD and their larger one a fully changed 4x4 quarter (8 of its
//! 16 samples, so twice the half's SAD). Chroma likewise, a call per two
//! chroma strips: each chroma column half over both quadrants' even rows
//! (16 samples, doubled) stands for the quadrant. The estimates are
//! unbiased, but noisier, so the quarter limit is widened
//! ([`EVEN_ROW_SUB_BLOCK_RATIO`]) to keep the static share.
//!
//! **Mean luma.** The frame's mean luma is reported so the encoder can spot
//! global lighting or exposure jumps (IR day/night switching, auto-exposure)
//! by comparing consecutive frames. Live camera input has no scene cuts.

use core::ops::Range;

use nc_common::{Picture, Plane, PlaneIndex, PlaneView, Source, SourceFetch};
use nc_dsp::{AnalysisChanges, Dsp, Moments};

pub use nc_dsp::AnalysisBlock as BlockStats;

use crate::pyramid::Downsample;

use crate::grid::Grid;
use crate::noise::MEAN_ABS_DIFF_PER_SIGMA;
use crate::row_marks::RowMarks;
use crate::row_sample::RowSample;
use crate::scene_change::{LevelSad, ScenePass, SceneReference};

/// Edge of an analysis block, in luma samples.
pub const BLOCK: usize = 8;
/// `BLOCK` as a power of two.
const BLOCK_LOG2: u8 = 3;
const BLOCK_PIXELS: u32 = (BLOCK * BLOCK) as u32;
const SUB_BLOCK: usize = 4;
const SUB_BLOCK_PIXELS: u32 = (SUB_BLOCK * SUB_BLOCK) as u32;

/// Minimum static SAD per pixel, for noise-free (e.g. already compressed)
/// sources. Provisional.
const STATIC_MIN_SAD_PER_PIXEL: f32 = 1.0;
/// Static blocks may differ from the previous frame by this multiple of the
/// mean difference noise alone produces. Provisional.
const STATIC_NOISE_MARGIN: f32 = 1.5;
/// Maximum static SAD per pixel, however noisy the estimate says the source
/// is (noise of sigma ~6): beyond this, a textured block moving by a sample
/// would also pass. The estimate comes from flat blocks only (`noise`), so
/// texture does not inflate it. Provisional.
const STATIC_MAX_SAD_PER_PIXEL: f32 = 10.0;
/// A 4x4 quarter (or chroma block) may be this much busier per pixel than
/// the 8x8 limit before the block stops being static. Provisional.
const STATIC_SUB_BLOCK_FACTOR: f32 = 2.0;

/// Which rows pre-analysis' statistics read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatRows {
    /// Every row.
    #[default]
    All,
    /// Even rows only, scaled to every row's (module docs).
    Even,
}

/// Statistics read on every other row count each sample twice.
const EVEN_ROW_SCALE: u32 = 2;
/// [`EVEN_ROW_SCALE`] for the u16 quadrant SADs: a doubled even-row 4x4
/// half is at most `2 * 8 * 255`, and their block sum an 8x8 SAD.
const EVEN_ROW_SAD_SCALE: u16 = EVEN_ROW_SCALE as u16;
/// The quarter (4x4 luma, chroma quadrant) static limit on even-row
/// statistics relative to every row's. Calibrated so the static share
/// matches every-row detection (60 frames each of six TRAIN clips: crowd,
/// static, lowlight, bodycam, pan, noisy crowd: within -0.7..+0.4 points;
/// 1.0 made 1-15 points fewer blocks static, the noisy crowd most). SADs
/// and variances are unbiased (ratio 0.98-1.00).
const EVEN_ROW_SUB_BLOCK_RATIO: f32 = 1.5;

/// Frame-level results of pre-analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct PreAnalysis {
    /// Per-block statistics, on the 8x8 grid.
    pub blocks: Grid<BlockStats>,
    /// `n · variance` of each whole 16x16 luma block, from its four `blocks`
    /// cells ([`macroblock_energy_row`]), on the 16x16 grid (a partial block
    /// at the right or bottom edge has none): what every H.264 leaf decision
    /// and intra gate reads as the source block's AC energy, one load instead
    /// of four cells' sums and bounds checks per decision.
    pub macroblock_energy: Grid<u32>,
    /// Fraction of blocks that are static: the scene's stillness (over the
    /// sampled rows). Against a reconstruction the flags are the scene's
    /// ([`PreAnalysis::scene_sads`]); where that was not measured no block
    /// is static and the share is 0.
    pub static_fraction: f32,
    /// The superblock rows the frame-level values (`static_fraction`,
    /// [`PreAnalysis::mean_variance`] and the encoder's frame scalars) read
    /// ([`RowSample`]).
    pub sample: RowSample,
    /// Against a reconstruction whose slot also holds the half level of its
    /// own SOURCE: each 8x8 block's zero-vector change between the input
    /// and that source, raster on the `blocks` grid, as a luma 8x8 SAD
    /// (`scene_scale` of the block's 4x4 at the half level). No coding
    /// error is in it and nothing is corrected: `blocks`' static flags and
    /// the static share are read from it (`scene_change.rs`). Filled row by
    /// row with `blocks`; `None` against a source frame, or where the
    /// slot's level is not its frame's input's (after a resize): no block
    /// is static then ([`PreReference::Reconstruction`]).
    pub scene_sads: Option<Vec<u16>>,
    /// With `scene_sads`: how this frame reads a level SAD as a luma SAD,
    /// for a reader that measures a match on the same levels itself.
    pub scene_scale: Option<LevelSad>,
    /// The marks of the frame's marked luma block rows, where asked for
    /// ([`PrePass::new`]): frame hold's exact-repeat test compares them
    /// with the last coded frame's (`row_marks.rs`). Filled row by row
    /// with `blocks`.
    pub row_marks: Option<RowMarks>,
}

impl PreAnalysis {
    /// Block `cell`'s (raster index) zero-vector change as the scene has
    /// it, a luma 8x8 SAD: the source's own change (sensor noise on still
    /// content), which the noise estimates and the reuse term read. Against
    /// a source frame the block's SAD; against a reconstruction the change
    /// against the reference's source ([`PreAnalysis::scene_sads`]), and
    /// where that was not measured (the frame after a resize) the block's
    /// SAD, coding error and all: no block is static in such a frame, so
    /// it reads as changed. `None` without a reference.
    #[must_use]
    pub fn scene_change(&self, cell: usize) -> Option<u16> {
        match &self.scene_sads {
            Some(sads) => sads.get(cell).copied(),
            None => self.blocks.cells()[cell].sad_prev(),
        }
    }

    /// Block `cell`'s zero-vector SAD against the reference as it was
    /// measured (raster index on the `blocks` grid): against a
    /// reconstruction it holds the reference's coding error, and is the
    /// block's real zero-vector luma residual (even rows doubled under
    /// [`StatRows::Even`]). `None` without a reference or outside the grid.
    #[must_use]
    pub fn reference_sad(&self, cell: usize) -> Option<u16> {
        self.blocks.cells().get(cell)?.sad_prev()
    }

    /// Block `cell`'s zero-vector change against its reference's source,
    /// as a luma 8x8 SAD ([`PreAnalysis::scene_sads`]): `None` where that
    /// was not measured or outside the grid.
    #[must_use]
    pub fn scene_sad(&self, cell: usize) -> Option<u16> {
        self.scene_sads.as_ref()?.get(cell).copied()
    }

    /// [`PreAnalysis::scene_sad`] summed over the `cells` x `cells` blocks
    /// from block (`col`, `row`) that lie in the grid (a superblock's
    /// change): `None` where it was not measured.
    #[must_use]
    pub fn scene_sad_sum(&self, col: usize, row: usize, cells: usize) -> Option<u32> {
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
        if col.is_multiple_of(CHROMA_PAIR) && row.is_multiple_of(CHROMA_PAIR) {
            let (mb_col, mb_row) = (col / CHROMA_PAIR, row / CHROMA_PAIR);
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

    /// Mean 8x8 luma variance of the frame (SVT's `pic_avg_variance`), over
    /// the sampled rows.
    #[must_use]
    pub fn mean_variance(&self) -> f32 {
        let total: u64 = self.sampled_blocks().map(|b| u64::from(b.sum_sq_dev)).sum();
        (total as f64 / (self.sampled_count().max(1) * BLOCK * BLOCK) as f64) as f32
    }

    /// The blocks of the sampled rows ([`PreAnalysis::sample`]), in raster
    /// order.
    pub fn sampled_blocks(&self) -> impl Iterator<Item = &BlockStats> {
        self.sample.cells(&self.blocks, BLOCK)
    }

    /// `per_block` summed over the sampled blocks and scaled to the whole
    /// frame (a frame total read from the sampled rows).
    pub fn frame_sum(&self, per_block: impl Fn(&BlockStats) -> f64) -> f64 {
        let sum: f64 = self.sampled_blocks().map(per_block).sum();
        sum * self.sample.scale(&self.blocks, BLOCK)
    }

    /// `per_sad` of each block's change against the reference, summed over
    /// the sampled rows and scaled to the whole frame: the scene's own
    /// change, at any reference distance. Against a reconstruction
    /// `blocks`' SADs also hold the reference's coding error (HEVC medium,
    /// meva 360p at 424 kbps: the sum of `1 + sqrt(SAD)` read 55,000 on
    /// every frame, against 10,000 on the source and 36,000 on the frame
    /// where the scene moved), so the sum reads the change against the
    /// reference's own source ([`PreAnalysis::scene_sads`]). Against a
    /// source frame, and where that change was not measured (the frame
    /// after a resize), the blocks' own SADs. A block without a reference
    /// counts as 0.
    pub fn scene_change_sum(&self, per_sad: impl Fn(u16) -> f64) -> f64 {
        let Some(scene) = self.scene_sads.as_ref() else {
            return self.frame_sum(|b| per_sad(b.sad_prev().unwrap_or(0)));
        };
        let sum: f64 = self
            .sampled_rows()
            .map(|row| scene[row].iter().map(|&sad| per_sad(sad)).sum::<f64>())
            .sum();
        sum * self.sample.scale(&self.blocks, BLOCK)
    }

    /// The raster range of each sampled block row ([`PreAnalysis::sample`])
    /// on the `blocks` grid, top to bottom: a reader of several per-block
    /// grids slices each with it and reads the row as plain slices.
    pub fn sampled_rows(&self) -> impl Iterator<Item = Range<usize>> + Clone + use<> {
        let (cols, sample) = (self.blocks.cols(), self.sample);
        (0..self.blocks.rows())
            .filter(move |&row| sample.keeps(row, BLOCK))
            .map(move |row| row * cols..(row + 1) * cols)
    }

    /// How many blocks the sampled rows hold.
    #[must_use]
    pub fn sampled_count(&self) -> usize {
        self.sample.count(&self.blocks, BLOCK)
    }

    /// This analysis with its frame-level values read from `sample`'s rows
    /// (the per-block statistics are unchanged).
    #[must_use]
    pub fn with_sample(mut self, sample: RowSample) -> Self {
        self.sample = sample;
        if sample.is_all() {
            return self;
        }
        let (mut statics, mut count) = (0usize, 0usize);
        for block in self.sampled_blocks() {
            statics += usize::from(block.is_static());
            count += 1;
        }
        self.static_fraction = statics as f32 / count.max(1) as f32;
        self
    }
}

/// Thresholds for one frame, as SAD totals.
#[derive(Debug, Clone, Copy)]
struct StaticLimits {
    block: u32,
    sub_block: u32,
}

impl StaticLimits {
    /// The limits for statistics read on even rows (module docs): the
    /// quarter estimates sum half the samples, so noise spreads them wider
    /// and the quarter limit widens to keep the static share.
    fn for_even_rows(self) -> Self {
        Self {
            block: self.block,
            sub_block: (self.sub_block as f32 * EVEN_ROW_SUB_BLOCK_RATIO) as u32,
        }
    }

    fn for_noise(noise_sigma: f32) -> Self {
        let per_pixel = (STATIC_NOISE_MARGIN * MEAN_ABS_DIFF_PER_SIGMA * noise_sigma)
            .clamp(STATIC_MIN_SAD_PER_PIXEL, STATIC_MAX_SAD_PER_PIXEL);
        Self {
            block: (per_pixel * BLOCK_PIXELS as f32) as u32,
            sub_block: (STATIC_SUB_BLOCK_FACTOR * per_pixel * SUB_BLOCK_PIXELS as f32) as u32,
        }
    }
}

/// What a frame's changes are measured against.
#[derive(Debug, Clone, Copy)]
pub enum PreReference<'a> {
    /// Nothing: a first frame.
    None,
    /// The reference's source frame: the SADs against it are the scene's
    /// own change, and the static flags come from them.
    Source(&'a Picture),
    /// The encoder's reconstruction of the reference: the SADs against it
    /// also hold its coding error, so the static flags come from the
    /// scene's change against the reference's source at the half level
    /// (`scene`, `scene_change.rs`). Without it, or where the pass fills no
    /// half level, no block is static: a change that was not measured
    /// counts as a change.
    Reconstruction {
        /// The reconstruction.
        picture: &'a Picture,
        /// The half level of the reference's source, where its slot holds
        /// one.
        scene: Option<SceneReference<'a>>,
    },
}

impl<'a> PreReference<'a> {
    /// The picture the SADs are measured against.
    pub(crate) fn picture(self) -> Option<&'a Picture> {
        match self {
            Self::None => None,
            Self::Source(picture) | Self::Reconstruction { picture, .. } => Some(picture),
        }
    }

    /// The reference's source at the half level, against a reconstruction
    /// whose slot holds it.
    fn scene(self) -> Option<SceneReference<'a>> {
        match self {
            Self::Reconstruction { scene, .. } => scene,
            Self::None | Self::Source(_) => None,
        }
    }

    /// Whether the static flags are the scene pass' to set (or, without
    /// one, to clear).
    fn is_reconstruction(self) -> bool {
        matches!(self, Self::Reconstruction { .. })
    }
}

/// The 8x8 SAD at or under which a block whose source noise is
/// `noise_sigma` counts as static ([`analyze`]'s block test).
#[must_use]
pub fn static_block_limit(noise_sigma: f32) -> u32 {
    StaticLimits::for_noise(noise_sigma).block
}

/// Share of 8x8 blocks whose exact moments must equal the previous frame's
/// for the frame to count as a repeat. Sensor noise makes equal moments
/// rare elsewhere; the slack admits a repeat whose source refreshed a few
/// blocks.
pub const REPEAT_BLOCK_SHARE: f32 = 0.98;

/// Whether `cur` repeats `prev` (the previous input, not the reference): a
/// source that duplicates frames (a camera at half the stream rate, a
/// stalled capture) shows almost every block's sum and spread unchanged
/// (over `cur`'s sampled rows).
#[must_use]
pub fn repeats(cur: &PreAnalysis, prev: &PreAnalysis) -> bool {
    let shape = |p: &PreAnalysis| (p.blocks.cols(), p.blocks.rows());
    // A resized picture repeats nothing, even one of the same area.
    if shape(cur) != shape(prev) || cur.blocks.cells().is_empty() {
        return false;
    }
    let count = cur.sampled_count();
    let threshold = REPEAT_BLOCK_SHARE * count as f32;
    let (mut same, mut seen) = (0usize, 0usize);
    for (x, y) in cur.sampled_blocks().zip(prev.sampled_blocks()) {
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

/// Analyse `cur` against `prev` (the previous source frame, if any).
/// `noise_sigma` (the running estimate from `noise`) sets the static
/// thresholds; `stat_rows` which rows the statistics read. With
/// `half_level` (the frame's half-resolution pyramid level and how it is
/// made), each luma block row is also downscaled into it right after its
/// moments, while it is in cache: on the Cortex-A78 a separate pass re-read the
/// whole luma plane from memory (Jetson bench, crowd 720p: moments plus
/// downscale 74 -> 47 ns per macroblock).
///
/// Both pictures must have borders of at least one block, so blocks that
/// overhang the right or bottom edge read replicated samples.
///
/// One pass in strips of two block rows: each 8-row chroma strip holds the
/// chroma of two luma block rows, so its 4x4 SADs are measured once and read
/// straight into both rows' statistics (no per-frame chroma grid), while the
/// rows' luma is still in cache. The output grid is filled in place, row by
/// row.
#[must_use]
pub fn analyze(
    dsp: &Dsp,
    cur: &Picture,
    prev: Option<&Picture>,
    noise_sigma: f32,
    mut half_level: Option<(&mut Plane, Downsample)>,
    stat_rows: StatRows,
) -> PreAnalysis {
    let size = (cur.width(), cur.height());
    let coded = (
        size.0.next_multiple_of(CHROMA_PAIR * BLOCK),
        size.1.next_multiple_of(CHROMA_PAIR * BLOCK),
    );
    let mut fetch = SourceFetch::whole(Source::from_bordered_picture(cur, coded));
    let mut pass = PrePass::new(size, noise_sigma, stat_rows, false);
    let rows = pass.rows();
    let half = half_level.as_mut().map(|(plane, d)| (&mut **plane, *d));
    let reference = prev.map_or(PreReference::None, PreReference::Source);
    pass.run_to(dsp, (&mut fetch, reference, None), rows, half);
    pass.finish()
}

/// [`analyze`] in steps: a frame's pre-analysis measured a few block rows
/// at a time ([`PrePass::run_to`]), so a caller can work on the rows just
/// measured while they are in cache (the motion search runs superblock row
/// by superblock row behind it). The steps measure exactly what one call of
/// [`analyze`] does, given the same pictures at each, or stop early when a reader of the rows so far has its answer (frame
/// hold).
#[derive(Debug)]
pub struct PrePass {
    stat_rows: StatRows,
    limits: StaticLimits,
    /// The grid so far: rows before [`PrePass::done`] hold their
    /// statistics, its frame-level values are set by [`PrePass::finish`].
    analysis: PreAnalysis,
    /// Per-call kernel scratch, a whole row of blocks each.
    moments: Vec<Moments>,
    quads: Vec<[u16; 4]>,
    chroma: [Vec<[u16; 4]>; 2],
    /// Even rows: a strip's luma halves, and the chroma halves of a strip
    /// pair (U, V), measured on its first strip.
    luma_halves: Vec<[u16; 4]>,
    chroma_halves: [Vec<[u16; 4]>; 2],
    static_count: usize,
    /// The scene's change against the reference's source, where the frame
    /// measures it (`scene_change.rs`).
    scene: Option<ScenePass>,
    /// Strips (pairs of block rows) measured so far.
    strips_done: usize,
    /// Strips copied into the retained reference buffer so far.
    strips_copied: usize,
}

impl PrePass {
    /// A pass over a frame of luma `size` `(width, height)`, nothing measured
    /// yet; with `row_marks` it marks the frame's marked luma rows
    /// ([`PreAnalysis::row_marks`]; other arguments as [`analyze`]).
    #[must_use]
    pub fn new(
        (width, height): (usize, usize),
        noise_sigma: f32,
        stat_rows: StatRows,
        row_marks: bool,
    ) -> Self {
        let cols = width.div_ceil(BLOCK);
        let rows = height.div_ceil(BLOCK);
        let limits = match stat_rows {
            StatRows::All => StaticLimits::for_noise(noise_sigma),
            StatRows::Even => StaticLimits::for_noise(noise_sigma).for_even_rows(),
        };
        let chroma_cols = cols.div_ceil(CHROMA_PAIR);
        let mut analysis = whole_frame(
            Grid::filled(cols, rows, BlockStats::default()),
            Grid::filled(cols / CHROMA_PAIR, rows / CHROMA_PAIR, 0),
            0,
        );
        analysis.row_marks = row_marks.then(RowMarks::default);
        Self {
            stat_rows,
            limits,
            analysis,
            moments: vec![Moments::default(); cols],
            quads: vec![[0u16; 4]; cols],
            chroma: [vec![[0u16; 4]; chroma_cols], vec![[0u16; 4]; chroma_cols]],
            luma_halves: vec![[0u16; 4]; cols],
            chroma_halves: [vec![[0u16; 4]; chroma_cols], vec![[0u16; 4]; chroma_cols]],
            static_count: 0,
            scene: None,
            strips_done: 0,
            strips_copied: 0,
        }
    }

    /// The frame's block rows.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.analysis.blocks.rows()
    }

    /// Block rows measured so far.
    #[must_use]
    pub fn done(&self) -> usize {
        (CHROMA_PAIR * self.strips_done).min(self.rows())
    }

    /// The analysis so far: the blocks of the rows before [`Self::done`]
    /// and, where the frame measures it, their scene change
    /// ([`PreAnalysis::scene_sads`]); its frame-level values are not yet
    /// the frame's.
    #[must_use]
    pub fn so_far(&self) -> &PreAnalysis {
        &self.analysis
    }

    /// Measure block rows of `cur` against `reference` up to `end` (rounded
    /// up to a whole strip of [`CHROMA_PAIR`] rows, at most the frame's),
    /// downscaling each luma block row into `half_level` while it is in cache
    /// (as [`analyze`]). When `copy_into` is `Some`, each strip's visible
    /// samples are copied into it while they are hot in cache (for the
    /// retained reference on the source-analysis path).
    pub fn run_to(
        &mut self,
        dsp: &Dsp,
        (cur, reference, mut copy_into): (
            &mut SourceFetch<'_>,
            PreReference<'_>,
            Option<&mut Picture>,
        ),
        end: usize,
        mut half_level: Option<(&mut Plane, Downsample)>,
    ) {
        let cols = self.analysis.blocks.cols();
        let (prev, scene) = (reference.picture(), reference.scene());
        if let (Some(scene), Some((_, downsample)), None) = (scene, &half_level, &self.scene) {
            // The grid lives in the analysis so far: the motion search of
            // the rows already measured judges its gates by it
            // (`PrePass::so_far`).
            let pass = ScenePass::new(cols, *downsample, &scene);
            self.analysis.scene_sads = Some(vec![0; cols * self.rows()]);
            self.analysis.scene_scale = Some(pass.scale);
            self.scene = Some(pass);
        }
        let strips = self.rows().div_ceil(CHROMA_PAIR);
        let last = end.div_ceil(CHROMA_PAIR).min(strips);
        if let Some(dst) = copy_into.as_deref_mut()
            && self.strips_copied < self.strips_done
        {
            let width = self.chroma[0].len() * CHROMA_PAIR * BLOCK;
            for strip in self.strips_copied..self.strips_done {
                let y0 = strip * CHROMA_PAIR * BLOCK;
                let source = cur.fetch(0..width, y0..y0 + CHROMA_PAIR * BLOCK);
                copy_strip_into(dsp, &source, dst, strip);
            }
            self.strips_copied = self.strips_done;
        }
        let chroma_fetch_w = self.chroma[0].len() * CHROMA_PAIR * BLOCK;
        for strip in self.strips_done..last {
            let y0 = strip * CHROMA_PAIR * BLOCK;
            let need_chroma = prev.is_some() || copy_into.is_some();
            let pair_even = prev.is_some()
                && self.stat_rows == StatRows::Even
                && strip.is_multiple_of(CHROMA_PAIR)
                && strip + 1 < strips;
            let fetch_rows = if pair_even {
                2 * CHROMA_PAIR * BLOCK
            } else {
                CHROMA_PAIR * BLOCK
            };
            if need_chroma {
                let source = cur.fetch(0..chroma_fetch_w, y0..y0 + fetch_rows);
                if let Some(dst) = copy_into.as_deref_mut() {
                    copy_strip_into(dsp, &source, dst, strip);
                }
                self.strip_changes(dsp, (&source, prev), strip, strips);
                self.run_strip_rows(
                    dsp,
                    &source
                        .plane(PlaneIndex::Y)
                        .block(0, y0, cols * BLOCK, CHROMA_PAIR * BLOCK),
                    prev,
                    strip,
                    half_level.as_mut(),
                );
            } else {
                let luma_strip = cur.fetch_luma(0..cols * BLOCK, y0..y0 + CHROMA_PAIR * BLOCK);
                self.run_strip_rows(dsp, &luma_strip, prev, strip, half_level.as_mut());
            }
            if let (Some(scene), Some((level, _)), Some(pass), Some(sads)) = (
                scene,
                half_level.as_ref(),
                self.scene.as_mut(),
                self.analysis.scene_sads.as_deref_mut(),
            ) {
                let levels = (&**level, scene.half);
                let grids = (&mut self.analysis.blocks, sads);
                let (gained, lost) = pass.strip(dsp, levels, strip, grids);
                self.static_count = self.static_count + gained - lost;
            } else if reference.is_reconstruction() {
                self.clear_static(strip);
            }
            // The strip's two block rows are one row of 16x16 blocks.
            let analysis = &mut self.analysis;
            if strip < analysis.macroblock_energy.rows() {
                macroblock_energy_row(&analysis.blocks, strip, &mut analysis.macroblock_energy);
            }
        }
        self.strips_done = self.strips_done.max(last);
        if copy_into.is_some() {
            self.strips_copied = self.strips_copied.max(last);
        }
    }

    /// Against a reconstruction whose scene change is not measured: no
    /// block of `strip`'s rows is static ([`PreReference::Reconstruction`]).
    fn clear_static(&mut self, strip: usize) {
        let rows = self.rows();
        for row in (CHROMA_PAIR * strip..CHROMA_PAIR * (strip + 1)).take_while(|&r| r < rows) {
            for block in self.analysis.blocks.row_mut(row) {
                self.static_count -= usize::from(block.is_static());
                *block = block.with_static(false);
            }
        }
    }

    /// Run the (up to two) luma block rows of `strip` from its 16-row `luma_strip`.
    fn run_strip_rows(
        &mut self,
        dsp: &Dsp,
        luma_strip: &PlaneView<'_>,
        prev: Option<&Picture>,
        strip: usize,
        mut half_level: Option<&mut (&mut Plane, Downsample)>,
    ) {
        let cols = self.analysis.blocks.cols();
        let block_rows = self.rows();
        let rows = (CHROMA_PAIR * strip..CHROMA_PAIR * (strip + 1)).take_while(|&r| r < block_rows);
        for (half, row) in rows.enumerate() {
            let luma = luma_strip
                .sub_view(0, half * BLOCK, cols * BLOCK, BLOCK)
                .expect("strip holds its block row");
            match self.stat_rows {
                StatRows::All => dsp.moments_8x8_row(&luma, &mut self.moments),
                StatRows::Even => {
                    let even =
                        PlaneView::new(luma.data(), 2 * luma.stride(), luma.width(), BLOCK / 2)
                            .expect("a block row holds its even rows");
                    dsp.moments_8x4_row(&even, &mut self.moments);
                    for m in &mut self.moments {
                        m.sum *= EVEN_ROW_SCALE;
                        m.sum_sq *= EVEN_ROW_SCALE;
                    }
                }
            }
            if let Some((level, downsample)) = half_level.as_deref_mut() {
                downscale_block_row(dsp, &luma, row, level, *downsample);
            }
            if let Some(marks) = self.analysis.row_marks.as_mut()
                && RowMarks::marks_row(row)
            {
                marks.push(&luma);
            }
            let out = self.analysis.blocks.row_mut(row);
            let Some(prev) = prev else {
                // A frame without a previous one measures no change, so its
                // row totals (static blocks) are not read.
                let _ = dsp.analysis_stats_row(&self.moments, None, out);
                continue;
            };
            match self.stat_rows {
                StatRows::All => {
                    dsp.sad_quads_8x8_row(&luma, &luma_row(prev, row, cols), &mut self.quads);
                }
                StatRows::Even => spread_luma_halves(&self.luma_halves, half, &mut self.quads),
            }
            let totals = dsp.analysis_stats_row(
                &self.moments,
                Some(AnalysisChanges {
                    luma: &self.quads,
                    chroma: [&self.chroma[0], &self.chroma[1]],
                    bottom: half != 0,
                    block_limit: self.limits.block,
                    quarter_limit: self.limits.sub_block,
                }),
                out,
            );
            self.static_count += totals.static_blocks;
        }
    }

    /// The chroma (and, on even rows, luma) changes of strip `strip` of
    /// `strips`, measured once for both its block rows.
    fn strip_changes(
        &mut self,
        dsp: &Dsp,
        (cur, prev): (&Source<'_>, Option<&Picture>),
        strip: usize,
        strips: usize,
    ) {
        let Some(prev) = prev else {
            return;
        };
        match self.stat_rows {
            StatRows::All => chroma_strip_sads(dsp, cur, prev, strip, &mut self.chroma),
            StatRows::Even => {
                if strip + 1 == strips && strip.is_multiple_of(CHROMA_PAIR) {
                    // A last strip without a partner: its even rows would
                    // read past the chroma border, so all rows.
                    chroma_strip_sads(dsp, cur, prev, strip, &mut self.chroma);
                } else {
                    if strip.is_multiple_of(CHROMA_PAIR) {
                        chroma_pair_halves(dsp, cur, prev, strip, &mut self.chroma_halves);
                    }
                    spread_chroma_halves(
                        &self.chroma_halves,
                        strip % CHROMA_PAIR,
                        &mut self.chroma,
                    );
                }
                let width = self.analysis.blocks.cols() * BLOCK;
                dsp.sad_quads_8x8_row(
                    &even_rows_source(cur, PlaneIndex::Y, strip, width),
                    &even_rows(prev, PlaneIndex::Y, strip, width),
                    &mut self.luma_halves,
                );
            }
        }
    }

    /// Whether every strip of this pass has been copied into a retained
    /// reference buffer.
    #[must_use]
    pub fn copied_all(&self) -> bool {
        self.strips_copied == self.rows().div_ceil(CHROMA_PAIR)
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
            scene_scale: self.analysis.scene_scale,
            row_marks: self.analysis.row_marks,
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
        blocks.row_run(0, CHROMA_PAIR * mb_row, blocks.cols()),
        blocks.row_run(0, CHROMA_PAIR * mb_row + 1, blocks.cols()),
    );
    for ((out, t), b) in energy
        .row_mut(mb_row)
        .iter_mut()
        .zip(top.as_chunks::<CHROMA_PAIR>().0)
        .zip(bottom.as_chunks::<CHROMA_PAIR>().0)
    {
        *out = quad_energy([&t[0], &t[1], &b[0], &b[1]]);
    }
}

/// [`PreAnalysis::macroblock_energy`] of a whole measured block grid.
#[must_use]
pub fn macroblock_energies(blocks: &Grid<BlockStats>) -> Grid<u32> {
    let mut energy = Grid::filled(blocks.cols() / CHROMA_PAIR, blocks.rows() / CHROMA_PAIR, 0);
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
        sample: RowSample::ALL,
        scene_sads: None,
        scene_scale: None,
        row_marks: None,
    }
}

/// Luma block rows (and columns) per 8x8 chroma block in 4:2:0.
const CHROMA_PAIR: usize = 2;

/// The 8-row luma strip holding block row `row`.
fn luma_row(picture: &Picture, row: usize, cols: usize) -> PlaneView<'_> {
    picture
        .plane(PlaneIndex::Y)
        .region(0, (row * BLOCK) as isize, cols * BLOCK, BLOCK)
        .expect("block row inside padded plane")
}

/// Downscale luma block row `row` (`luma`, its 8 rows) into its 4 rows of
/// the half-resolution level `half` (fewer at the level's bottom edge).
fn downscale_block_row(
    dsp: &Dsp,
    luma: &PlaneView<'_>,
    row: usize,
    half: &mut Plane,
    downsample: Downsample,
) {
    let top = row * BLOCK / 2;
    let rows = (BLOCK / 2).min(half.height().saturating_sub(top));
    if rows == 0 {
        return;
    }
    let width = half.width();
    let mut view = half.view_mut();
    let mut out = view
        .sub_view_mut(0, top, width, rows)
        .expect("rows inside the half level");
    downsample.fill(dsp, luma, &mut out);
}

/// Copy the visible rows of `strip` from `source` into `dst` (all three planes).
fn copy_strip_into(dsp: &Dsp, source: &Source<'_>, dst: &mut Picture, strip: usize) {
    let y0 = strip * CHROMA_PAIR * BLOCK;
    for index in PlaneIndex::ALL {
        let shift = usize::from(index.is_subsampled());
        let row0 = y0 >> shift;
        let max_rows = (CHROMA_PAIR * BLOCK) >> shift;
        let plane = dst.plane_mut(index);
        let height = plane.height();
        let rows = max_rows.min(height.saturating_sub(row0));
        if rows == 0 {
            continue;
        }
        let width = plane.width();
        let src = source.plane(index).block(0, row0, width, rows);
        let mut view = plane.view_mut();
        let mut out = view
            .sub_view_mut(0, row0, width, rows)
            .expect("strip lies inside destination plane");
        dsp.copy_plane(&src, &mut out);
    }
}

/// The even rows of `plane`'s rows `16 * strip ..` (luma: a two-block-row
/// strip; chroma: a pair of chroma strips) as an 8-row view of `width`.
fn even_rows(picture: &Picture, plane: PlaneIndex, strip: usize, width: usize) -> PlaneView<'_> {
    let rows = picture
        .plane(plane)
        .region(0, (strip * 2 * BLOCK) as isize, width, 2 * BLOCK)
        .expect("strip inside padded plane");
    PlaneView::new(rows.data(), 2 * rows.stride(), width, BLOCK).expect("even rows of the strip")
}

/// [`even_rows`] on a fetched [`Source`].
fn even_rows_source<'a>(
    source: &'a Source<'a>,
    plane: PlaneIndex,
    strip: usize,
    width: usize,
) -> PlaneView<'a> {
    let rows = source
        .plane(plane)
        .block(0, strip * 2 * BLOCK, width, 2 * BLOCK);
    PlaneView::new(rows.data(), 2 * rows.stride(), width, BLOCK).expect("even rows of the strip")
}

/// Luma row `half` of a strip as quadrant inputs from its even-row halves
/// (`[left, right]` of the first block row, then of the second): each half
/// doubled as two quadrants, the other two empty, so their sum is the block
/// SAD estimate and their maximum the quarter estimate (module docs).
fn spread_luma_halves(halves: &[[u16; 4]], half: usize, quads: &mut [[u16; 4]]) {
    for (out, h) in quads.iter_mut().zip(halves) {
        let (left, right) = (h[CHROMA_PAIR * half], h[CHROMA_PAIR * half + 1]);
        *out = [EVEN_ROW_SAD_SCALE * left, EVEN_ROW_SAD_SCALE * right, 0, 0];
    }
}

/// The even-row chroma halves of chroma strips `strip` and `strip + 1`
/// (U into `out[0]`, V into `out[1]`): per 8x8 chroma block `[left, right]`
/// of the first strip, then of the second.
fn chroma_pair_halves(
    dsp: &Dsp,
    cur: &Source<'_>,
    prev: &Picture,
    strip: usize,
    out: &mut [Vec<[u16; 4]>; 2],
) {
    // The pair's first strip index in units of strip pairs.
    let pair = strip / CHROMA_PAIR;
    for (plane, halves) in [PlaneIndex::U, PlaneIndex::V].into_iter().zip(out) {
        let width = halves.len() * BLOCK;
        dsp.sad_quads_8x8_row(
            &even_rows_source(cur, plane, pair, width),
            &even_rows(prev, plane, pair, width),
            halves,
        );
    }
}

/// Chroma strip `which` (0 or 1) of a pair as quadrant SADs from its
/// even-row halves: each column half, doubled, stands for both quadrants
/// it covers (module docs).
fn spread_chroma_halves(halves: &[Vec<[u16; 4]>; 2], which: usize, out: &mut [Vec<[u16; 4]>; 2]) {
    for (halves, quads) in halves.iter().zip(out.iter_mut()) {
        for (h, q) in halves.iter().zip(quads.iter_mut()) {
            let (left, right) = (
                EVEN_ROW_SAD_SCALE * h[CHROMA_PAIR * which],
                EVEN_ROW_SAD_SCALE * h[CHROMA_PAIR * which + 1],
            );
            *q = [left, right, left, right];
        }
    }
}

/// The 4x4 quadrant SADs (U into `out[0]`, V into `out[1]`) of every 8x8
/// chroma block of chroma strip `strip` against the previous frame: each
/// chroma 8x8 block's four quadrants are the chroma of a 2x2 group of luma
/// blocks. Measuring the whole strip with the quadrant kernel is cheaper
/// than checking each block's chroma on its own, even though blocks whose
/// luma already moved do not need it.
fn chroma_strip_sads(
    dsp: &Dsp,
    cur: &Source<'_>,
    prev: &Picture,
    strip: usize,
    out: &mut [Vec<[u16; 4]>; 2],
) {
    let y = strip * BLOCK;
    for (plane, quads) in [PlaneIndex::U, PlaneIndex::V].into_iter().zip(out) {
        let width = quads.len() * BLOCK;
        let a = cur.plane(plane).block(0, y, width, BLOCK);
        let b = prev
            .plane(plane)
            .region(0, y as isize, width, BLOCK)
            .expect("chroma block row inside padded plane");
        dsp.sad_quads_8x8_row(&a, &b, quads);
    }
}

#[cfg(test)]
mod tests {
    use super::BlockStats;
    use nc_common::{Picture, PlaneIndex, PlaneView};
    use nc_dsp::{BlockSize, Dsp};

    use super::{PreAnalysis, StatRows, analyze, repeats};
    use crate::grid::Grid;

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

    #[test]
    fn identical_frames_are_static_and_changes_are_not() {
        let dsp = Dsp::new();
        let a = textured(64, 32, 0);
        let mut b = a.clone();
        // Change one 4x4 corner of block (2, 1) only.
        {
            let mut v = b.plane_mut(PlaneIndex::Y).view_mut();
            for y in 8..12 {
                v.row_mut(y)[16..20].fill(255);
            }
        }
        let first = analyze(&dsp, &a, None, 0.0, None, StatRows::All);
        assert!(
            first
                .blocks
                .cells()
                .iter()
                .all(|s| s.sad_prev().is_none() && !s.is_static())
        );

        let same = analyze(&dsp, &a, Some(&a), 0.0, None, StatRows::All);
        assert!(same.blocks.cells().iter().all(BlockStats::is_static));
        assert!((same.static_fraction - 1.0).abs() < f32::EPSILON);

        let changed = analyze(&dsp, &b, Some(&a), 0.0, None, StatRows::All);
        assert!(!changed.blocks.get(2, 1).is_static());
        assert!(changed.blocks.get(3, 1).is_static());
    }

    #[test]
    fn even_rows_keep_static_decisions_and_scale() {
        let dsp = Dsp::new();
        let a = textured(64, 32, 0);
        let mut b = a.clone();
        // Change one 4x4 corner of block (2, 1) only.
        {
            let mut v = b.plane_mut(PlaneIndex::Y).view_mut();
            for y in 8..12 {
                v.row_mut(y)[16..20].fill(255);
            }
        }
        let same = analyze(&dsp, &a, Some(&a), 0.0, None, StatRows::Even);
        assert!(same.blocks.cells().iter().all(BlockStats::is_static));
        // An odd number of chroma strips (the last has no partner).
        let odd = textured(64, 40, 0);
        let odd_same = analyze(&dsp, &odd, Some(&odd), 0.0, None, StatRows::Even);
        assert!(odd_same.blocks.cells().iter().all(BlockStats::is_static));
        let changed = analyze(&dsp, &b, Some(&a), 0.0, None, StatRows::Even);
        assert!(!changed.blocks.get(2, 1).is_static());
        assert!(changed.blocks.get(3, 1).is_static());
        // A vertically constant picture has the same moments either way.
        let mut flat_rows = a.clone();
        {
            let mut v = flat_rows.plane_mut(PlaneIndex::Y).view_mut();
            let first = v.row_mut(0).to_vec();
            for y in 1..32 {
                v.row_mut(y).copy_from_slice(&first);
            }
        }
        flat_rows.extend_borders();
        let all = analyze(&dsp, &flat_rows, None, 0.0, None, StatRows::All);
        let even = analyze(&dsp, &flat_rows, None, 0.0, None, StatRows::Even);
        assert_eq!(all.blocks, even.blocks);
    }

    #[test]
    fn luma_energy_matches_the_variance_kernel() {
        let dsp = Dsp::new();
        let picture = textured(64, 32, 5);
        let pre = analyze(&dsp, &picture, None, 0.0, None, StatRows::All);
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
        let first = analyze(&dsp, &textured(64, 48, 0), None, 0.0, None, StatRows::All);
        let again = analyze(&dsp, &textured(64, 48, 0), None, 0.0, None, StatRows::All);
        let moved = analyze(&dsp, &textured(64, 48, 1), None, 0.0, None, StatRows::All);
        assert!(repeats(&again, &first));
        assert!(!repeats(&moved, &first));
    }

    #[test]
    fn a_picture_resized_to_the_same_area_does_not_repeat() {
        let flat = |cols, rows| PreAnalysis {
            macroblock_energy: crate::grid::Grid::filled(0, 0, 0),
            scene_sads: None,
            scene_scale: None,
            row_marks: None,
            blocks: Grid::filled(cols, rows, BlockStats::new(0, 0, None, false)),
            static_fraction: 1.,
            sample: crate::row_sample::RowSample::ALL,
        };
        assert!(repeats(&flat(4, 2), &flat(4, 2)));
        assert!(!repeats(&flat(2, 4), &flat(4, 2)));
    }

    /// The scene's change reads the scene grid over the sampled rows, and
    /// without one (as against a source frame) the blocks' own SADs.
    #[test]
    fn the_scene_change_sum_reads_the_scene_grid_where_measured() {
        // 4 x 4 blocks whose SAD against the reference is 100 each.
        let against = |scene_sads| PreAnalysis {
            macroblock_energy: Grid::filled(0, 0, 0),
            scene_sads,
            scene_scale: None,
            row_marks: None,
            blocks: Grid::filled(4, 4, BlockStats::new(0, 0, Some(100), false)),
            static_fraction: 0.,
            sample: crate::row_sample::RowSample::ALL,
        };
        let sum = |pre: &PreAnalysis| pre.scene_change_sum(f64::from);
        assert_eq!(sum(&against(None)), 1600.);
        let scene = (0..16).map(|cell| cell / 4 + 1).collect();
        assert_eq!(sum(&against(Some(scene))), 4. * (1. + 2. + 3. + 4.));
        assert_eq!(against(Some(vec![7; 16])).scene_change(5), Some(7));
        assert_eq!(against(None).scene_change(5), Some(100));
    }
}
