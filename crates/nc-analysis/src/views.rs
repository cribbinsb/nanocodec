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
//!   coding error is in any of it.
//! - [`Residual`]: the input against the RECONSTRUCTION the encoder predicts
//!   from. What is left to code: the motion field's vectors and match SADs
//!   (search seeds), and each block's zero-vector SAD (skip and static
//!   tests).
//!
//! [`SceneSad`] and [`ResidualSad`] do not convert into each other: a scene
//! question cannot be answered from a SAD that holds coding error, nor a
//! coding decision from one that holds none. The views are borrows of the
//! frame's results: building one computes nothing.

use crate::analyzer::{FrameAnalysis, MotionAnalysis, SceneBlocks};
use crate::global::GlobalMotion;
use crate::grid::Grid;
use crate::motion::{AggregatedBlock, AggregatedField, MotionBlock, SbSearch, SbStats};
use crate::mv::Mv;
use crate::preanalysis::{BlockStats, PreAnalysis};
use crate::scene_change::LevelSad;
use crate::still::StillMap;

/// A luma SAD of the input against its reference's source.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct SceneSad(u64);

impl SceneSad {
    pub(crate) const fn new(luma: u64) -> Self {
        Self(luma)
    }

    /// The SAD, in luma sample differences (64 bits: a frame's sum passes
    /// 32 above 4K).
    #[must_use]
    pub const fn luma(self) -> u64 {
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

    /// The summed change of the `cells` x `cells` blocks from block
    /// (`col`, `row`) that lie in the grid; `None` where it was not
    /// measured.
    #[must_use]
    pub fn change_sum(self, col: usize, row: usize, cells: usize) -> Option<SceneSad> {
        self.pre
            .scene_sad_sum(col, row, cells)
            .map(|sad| SceneSad::new(u64::from(sad)))
    }

    /// Whether `block` (one of the frame's block statistics, read in place
    /// by a loop over them) did not change beyond the noise.
    #[must_use]
    pub fn block_is_static(block: &BlockStats) -> bool {
        block.is_static()
    }

    /// Whether block (`col`, `row`) did not change beyond the noise.
    #[must_use]
    pub fn is_static(self, col: usize, row: usize) -> bool {
        self.pre
            .blocks
            .try_get(col as isize, row as isize)
            .is_some_and(BlockStats::is_static)
    }

    /// The share of the picture's blocks that are static.
    #[must_use]
    pub fn static_share(self) -> f32 {
        self.pre.static_fraction
    }

    /// `per_sad` of each block's change, summed over the frame: the
    /// temporal complexity rate control weighs against the spatial one.
    #[must_use]
    pub fn temporal_change(self, per_sad: impl Fn(u16) -> f64) -> f64 {
        self.pre.scene_change_sum(per_sad)
    }

    /// The blocks that have been static for several frames, with their run
    /// lengths.
    #[must_use]
    pub fn still(self) -> Option<&'a StillMap> {
        self.still
    }

    /// The running estimate of the sensor-noise sigma, in luma samples.
    #[must_use]
    pub fn noise_sigma(self) -> Option<f32> {
        self.noise_sigma
    }

    /// The share of the scene's change that motion compensation removes:
    /// near 0 for a still scene, however noisy, towards 1 for moving
    /// content.
    #[must_use]
    pub fn compensable_share(self) -> Option<f32> {
        self.motion
            .and_then(|motion| motion.compensable_share(self.pre))
    }

    /// The camera's motion against the reference.
    #[must_use]
    pub fn camera_motion(self) -> Option<GlobalMotion> {
        self.motion.map(|motion| motion.global)
    }

    /// The change per luma sample that motion compensation leaves: the
    /// temporal noise of a still scene.
    #[must_use]
    pub fn noisy_still_residual(self) -> Option<f32> {
        self.motion
            .and_then(|motion| motion.noisy_still_residual(self.pre))
    }

    /// Every block's change at the zero vector as luma 8x8 SADs, raster on
    /// the 8x8 grid, with how the frame read a level SAD as a luma SAD;
    /// `None` where it was not measured against the reference's source.
    #[must_use]
    pub fn change_grid(self) -> Option<(&'a [u16], LevelSad)> {
        self.pre.scene_sads.as_deref().zip(self.pre.scene_scale)
    }

    /// The change at the zero vector of every block in a superblock whose
    /// zero vector the search accepted, as luma 8x8 SADs (the still part of
    /// the picture, whose change is temporal noise), and the frame's block
    /// count; `None` without a motion field or a scene grid.
    #[must_use]
    pub fn still_changes(self) -> Option<(impl Iterator<Item = u32> + 'a, usize)> {
        let runs = self.motion?.still_changes(self.pre)?;
        let blocks = self.pre.blocks.cells().len();
        Some((runs.flat_map(|run| run.map(|(_, sad)| sad)), blocks))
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

    /// The reference slot whose reconstruction the SADs and vectors were
    /// measured against: a reader reusing them as measurements of its own
    /// prediction checks that it predicts from this slot.
    #[must_use]
    pub fn slot(self) -> Option<usize> {
        self.slot
    }

    /// The zero-vector SAD of `block` (one of the frame's block statistics,
    /// read in place by a loop over them); `None` without a reference.
    #[must_use]
    pub fn zero_sad_of(block: &BlockStats) -> Option<ResidualSad> {
        block.sad_prev().map(|sad| ResidualSad::new(u32::from(sad)))
    }

    /// Block (`col`, `row`)'s SAD at the zero vector; `None` without a
    /// reference or outside the grid.
    #[must_use]
    pub fn zero_sad_at(self, col: isize, row: isize) -> Option<ResidualSad> {
        let sad = self.pre?.blocks.try_get(col, row)?.sad_prev()?;
        Some(ResidualSad::new(u32::from(sad)))
    }

    /// The 8x8 field: each block's best vector and its match SAD.
    #[must_use]
    pub fn fine(self) -> Option<&'a Grid<MotionBlock>> {
        self.motion.map(|motion| &motion.fine)
    }

    /// The 16x16, 32x32 and 64x64 fields.
    #[must_use]
    pub fn aggregated(self) -> Option<&'a [AggregatedField; 3]> {
        self.motion.map(|motion| &motion.aggregated)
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

    /// Per-superblock search statistics.
    #[must_use]
    pub fn superblocks(self) -> Option<&'a Grid<SbStats>> {
        self.motion.map(|motion| &motion.sb)
    }
}

impl PreAnalysis {
    /// A frame's block statistics given as they are, `static_share` of them
    /// static, as a reference coded without loss leaves them: the scene
    /// changed by each block's SAD against the reference picture (no scene
    /// change where a block has none). No row marks, no macroblock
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
            scene_scale: None,
            row_marks: None,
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
    /// The scene view of the frame.
    #[must_use]
    pub fn scene(&self) -> Scene<'_> {
        Scene {
            pre: &self.pre,
            motion: self.motion.as_ref(),
            still: Some(&self.still),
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

    /// The residual view of the motion field alone (no zero-vector SADs:
    /// those are the block statistics', [`PreAnalysis::residual`]).
    #[must_use]
    pub fn residual(&self) -> Residual<'_> {
        Residual {
            pre: None,
            motion: Some(self),
            slot: None,
        }
    }
}
