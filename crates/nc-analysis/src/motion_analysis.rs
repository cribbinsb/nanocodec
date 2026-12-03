//! One frame's motion results ([`MotionAnalysis`]) and the readers that
//! turn them into the scene's own change: against the reconstruction a match
//! also holds the reference's coding error, so two readers take it out,
//! each for its own need:
//!
//! - [`SceneRow`] (`scene_match`), for the frame-level scalars (noise
//!   estimate, scene-cut cost, structure residual, temporal noise): the
//!   smaller of a block's best match against the reconstruction and its
//!   scene change at the zero vector. Two loads a block from grids every
//!   frame has, so it is read on every frame; it keeps the best match's
//!   vector and bounds its SAD, which is all a frame sum or median needs.
//! - [`SceneBlocks`], for the per-block readers of the vector field (layer
//!   propagation, first-key refinement, base MC concentration): each
//!   block source against source, its match measured at its vector on the
//!   reference's source half level (`source_match.rs`), so the vector
//!   itself is judged (still unless it beats the zero term). A match per
//!   moving block, so only on frames whose reader asked
//!   ([`crate::Analyzer::set_scene_matches`]).
//!
//! Split from `analyzer.rs`, which produces them.

use crate::global::GlobalMotion;
use crate::grid::Grid;
use crate::motion::{AggregatedField, BLOCK, MotionBlock, SB, SbStats};
use crate::mv::Mv;
use crate::preanalysis::{BlockStats, PreAnalysis};
use crate::row_sample::RowSample;

/// Motion results for a frame that has a predecessor.
#[derive(Debug, Clone, PartialEq)]
pub struct MotionAnalysis {
    /// Per-superblock statistics (zz SAD, search path, `me_dist`, 8x8 cost
    /// variance).
    pub sb: Grid<SbStats>,
    /// Per-superblock HME vector (luma samples): the next frame's search seed,
    /// read only inside this crate.
    pub(crate) hme: Grid<Mv>,
    /// 8x8 field (vectors in luma samples).
    pub fine: Grid<MotionBlock>,
    /// 16x16, 32x32 and 64x64 fields.
    pub aggregated: [AggregatedField; 3],
    /// Camera motion model.
    pub global: GlobalMotion,
    /// The superblock rows the frame-level values below read.
    pub sample: RowSample,
    /// Each 8x8 block's match at its vector measured source against source
    /// (`source_match.rs`), as a luma SAD in `fine`'s order: the match where
    /// it is under the block's zero term (`PreAnalysis::scene_sads`), else
    /// that term. Only against a reconstruction whose slot keeps the half
    /// level of its own source, on a frame a reader asked for
    /// ([`crate::Analyzer::set_scene_matches`]); `None` otherwise.
    pub scene_matches: Option<Vec<u16>>,
}

impl MotionAnalysis {
    /// The share of the zero-vector difference that motion compensation
    /// removes: `Σ (zz SAD − best 8x8 SAD) / Σ zz SAD` over superblocks.
    /// Near 0 for a still scene (even a noisy one: noise is not
    /// compensable), towards 1 for moving content. Hierarchical-P structure
    /// choice reads it: compensable motion grows with reference distance,
    /// noise does not.
    #[must_use]
    pub fn compensable_share(&self) -> f32 {
        let (mut zero, mut best) = (0u64, 0u64);
        for stats in self.sample.cells(&self.sb, SB) {
            zero += u64::from(stats.zz_sad);
            best += u64::from(stats.me_dist[0].min(stats.zz_sad));
        }
        if zero == 0 {
            0.0
        } else {
            (zero - best) as f32 / zero as f32
        }
    }

    /// Mean best-match SAD per luma sample over the 8x8 field: the frame
    /// difference that motion compensation leaves (temporal noise in a
    /// still scene). Hierarchical-P structure choice reads it.
    #[must_use]
    pub fn residual_per_sample(&self) -> f32 {
        let total: u64 = self.sampled_fine().map(|block| u64::from(block.sad)).sum();
        let count = self.sample.count(&self.fine, BLOCK);
        total as f32 / (count.max(1) * BLOCK * BLOCK) as f32
    }

    /// The 8x8 field's blocks in the sampled rows, in raster order.
    pub fn sampled_fine(&self) -> impl Iterator<Item = &MotionBlock> {
        self.sample.cells(&self.fine, BLOCK)
    }

    /// Each 8x8 block's motion as the scene has it, on the `fine` grid.
    ///
    /// Against the reconstruction a match also holds the reference's coding
    /// error, and against a low-quality key most blocks' best vectors are a
    /// few samples off zero for no motion (chad 720p, AV1 medium 500 kbps:
    /// 27 % zero vectors against 96 % on the source). So each block is
    /// read source against source at the half level: its zero term from
    /// `pre`'s `scene_sads`, its match at its vector from `scene_matches`;
    /// the smaller is the block's SAD, and a block whose vector does not
    /// beat the zero term is still. The per-block readers fitted on source
    /// matches (layer propagation, first-key refinement, base MC
    /// concentration) read these.
    ///
    /// Without both grids the field as it is. Against a source frame that
    /// is the scene's own match. Against a reconstruction it still holds
    /// the coding error (no model of that error is assumed): the reference
    /// slot's level was not made from its frame's input, the frame built no
    /// half level, or no reader asked for the matches
    /// ([`crate::Analyzer::set_scene_matches`]).
    ///
    /// A view: each block is resolved as it is read, nothing is copied.
    #[must_use]
    pub fn scene_blocks<'a>(&'a self, pre: &'a PreAnalysis) -> SceneBlocks<'a> {
        let fine = self.fine.cells();
        let scene = pre
            .scene_sads
            .as_deref()
            .zip(self.scene_matches.as_deref())
            .filter(|(zero, matched)| zero.len() == fine.len() && matched.len() == fine.len());
        SceneBlocks { fine, scene }
    }

    /// The frame-level sample of the scene's own matches against a
    /// reconstruction: the sampled block rows (`pre.sample`), each as plain
    /// slices ([`SceneRow`]). `None` where pre-analysis measured no scene
    /// change (`pre.scene_sads`: against a source frame, or the frame after
    /// a resize): the frame-level scalars that mean the scene's change
    /// (noise estimate, structure residual, scene-cut cost, temporal noise)
    /// then read the field's sampled rows as they are.
    #[must_use]
    pub fn scene_rows<'a>(
        &'a self,
        pre: &'a PreAnalysis,
    ) -> Option<impl Iterator<Item = SceneRow<'a>> + Clone> {
        let scene = pre.scene_sads.as_deref()?;
        let (stats, matches) = (pre.blocks.cells(), self.fine.cells());
        let same_grid = self.fine.cols() == pre.blocks.cols()
            && matches.len() == stats.len()
            && scene.len() == stats.len();
        same_grid.then(|| {
            pre.sampled_rows().map(move |row| SceneRow {
                stats: &stats[row.clone()],
                matches: &matches[row.clone()],
                scene: &scene[row],
            })
        })
    }

    /// The summed motion-compensated residual of the sampled rows as the
    /// scene has it: over [`MotionAnalysis::scene_rows`] against a
    /// reconstruction, else the field's best-match SADs. Summed as integers:
    /// 8x8 SADs are 16-bit, so the sum stays far below 2^53 over any
    /// picture and converts exactly, and the integer loop vectorises.
    #[must_use]
    pub fn scene_residual_sum(&self, pre: &PreAnalysis) -> u64 {
        match self.scene_rows(pre) {
            Some(rows) => rows.map(SceneRow::sad).sum(),
            None => self.sampled_fine().map(|block| u64::from(block.sad)).sum(),
        }
    }

    /// The motion-compensated residual per sample of the scene
    /// ([`MotionAnalysis::scene_residual_sum`];
    /// [`MotionAnalysis::residual_per_sample`] against a source frame). The
    /// structure's noisy-still gate reads it.
    #[must_use]
    pub fn scene_residual_per_sample(&self, pre: &PreAnalysis) -> f32 {
        let count = self.sample.count(&self.fine, BLOCK);
        self.scene_residual_sum(pre) as f32 / (count.max(1) * BLOCK * BLOCK) as f32
    }

    /// Mean over superblocks of the summed best 8x8 SADs (SVT's
    /// `norm_me_dist`, `initial_rc_process.c`): how well motion search
    /// predicts the frame.
    #[must_use]
    pub fn mean_me_dist(&self) -> f32 {
        let total: u64 = self
            .sample
            .cells(&self.sb, SB)
            .map(|stats| u64::from(stats.me_dist[0]))
            .sum();
        total as f32 / self.sample.count(&self.sb, SB).max(1) as f32
    }
}

/// The scene's match of a block against a reconstruction: its best match's
/// vector, and the smaller of that match's SAD and the block's scene change
/// at the zero vector (`scene`, [`PreAnalysis::scene_sads`]). The best
/// match also holds the reference's coding error; the scene change holds
/// none, but the scene's motion: on a still block it is the temporal noise
/// alone, on a moving one the match takes the motion out. The one
/// definition every frame-level reader of the scene's matches shares
/// (module docs): it reads grids every frame has, and a frame sum or median
/// needs no more. It does not judge the vector; the per-block readers of
/// the field read [`SceneBlocks`] for that.
#[inline]
fn scene_match(best: MotionBlock, scene: u16) -> MotionBlock {
    MotionBlock {
        mv: best.mv,
        sad: best.sad.min(u32::from(scene)),
    }
}

/// One sampled block row of a frame matched against a reconstruction
/// ([`MotionAnalysis::scene_rows`]): equally long slices of the row's
/// blocks.
#[derive(Debug, Clone, Copy)]
pub struct SceneRow<'a> {
    /// The blocks' statistics.
    pub stats: &'a [BlockStats],
    /// Their best matches against the reconstruction.
    matches: &'a [MotionBlock],
    /// Their scene changes at the zero vector.
    scene: &'a [u16],
}

impl<'a> SceneRow<'a> {
    /// Each block's match as the scene has it (`scene_match`), in order.
    pub fn matches(self) -> impl ExactSizeIterator<Item = MotionBlock> + Clone + 'a {
        self.matches
            .iter()
            .zip(self.scene)
            .map(|(&best, &scene)| scene_match(best, scene))
    }

    /// The row's summed SAD as the scene has it.
    #[must_use]
    pub fn sad(self) -> u64 {
        self.matches().map(|block| u64::from(block.sad)).sum()
    }
}

/// The 8x8 field as the scene has it ([`MotionAnalysis::scene_blocks`]),
/// read block by block: for the readers of each block's vector and SAD
/// (module docs), which need the match itself source against source, on
/// the frames that asked for it. The frame-level scalars read
/// [`SceneRow`] instead, on every frame.
#[derive(Debug, Clone, Copy)]
pub struct SceneBlocks<'a> {
    fine: &'a [MotionBlock],
    /// Each block's SAD at the zero vector and at its own, source against
    /// source (`PreAnalysis::scene_sads`, `MotionAnalysis::scene_matches`),
    /// both as long as `fine`; `None` where the field is read as it is.
    scene: Option<(&'a [u16], &'a [u16])>,
}

impl SceneBlocks<'_> {
    /// Blocks in the field.
    #[must_use]
    pub fn len(&self) -> usize {
        self.fine.len()
    }

    /// Whether the field is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.fine.is_empty()
    }

    /// Block `cell` (raster index on the field).
    ///
    /// # Panics
    ///
    /// If `cell` is outside the field.
    #[must_use]
    pub fn get(&self, cell: usize) -> MotionBlock {
        let block = self.fine[cell];
        let Some((zero, matched)) = self.scene else {
            return block;
        };
        let (zero, matched) = (zero[cell], matched[cell]);
        if matched < zero {
            MotionBlock {
                mv: block.mv,
                sad: u32::from(matched),
            }
        } else {
            MotionBlock {
                mv: Mv::ZERO,
                sad: u32::from(zero),
            }
        }
    }

    /// Every block, in raster order.
    pub fn iter(&self) -> impl Iterator<Item = MotionBlock> + '_ {
        (0..self.fine.len()).map(|cell| self.get(cell))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A field of three blocks, each matched at (2, -1) with SAD 500
    /// against the reconstruction.
    const FINE: [MotionBlock; 3] = [MotionBlock {
        mv: Mv::new(2, -1),
        sad: 500,
    }; 3];

    #[test]
    fn a_block_is_still_unless_its_vector_beats_the_zero_term() {
        // Zero terms and matches, source against source: the first block's
        // vector matches better, the second's no better (a still textured
        // block whose vector the coding error made up), the third's worse.
        let (zero, matched) = ([300u16, 12, 0], [40u16, 12, 0]);
        let scene = SceneBlocks {
            fine: &FINE,
            scene: Some((&zero, &matched)),
        };
        let still = |sad| MotionBlock { mv: Mv::ZERO, sad };
        let moved = MotionBlock {
            mv: FINE[0].mv,
            sad: 40,
        };
        assert_eq!(
            scene.iter().collect::<Vec<_>>(),
            [moved, still(12), still(0)]
        );
        assert_eq!((scene.len(), scene.is_empty()), (3, false));
    }

    #[test]
    fn without_the_source_grids_the_field_is_read_as_it_is() {
        let scene = SceneBlocks {
            fine: &FINE,
            scene: None,
        };
        assert_eq!(scene.iter().collect::<Vec<_>>(), FINE);
    }
}
