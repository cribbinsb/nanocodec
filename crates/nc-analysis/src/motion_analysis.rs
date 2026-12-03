//! One frame's motion results ([`MotionAnalysis`]) and what the scene
//! readers take from them (through `views.rs`), source against source:
//!
//! - the frame scalars (compensable share, noisy-still residual), from the
//!   two SADs the quarter-level search measures on each superblock it
//!   searches ([`HmeSads`](crate::motion::HmeSads)) and the scene grid;
//! - the still part of the picture ([`MotionAnalysis::still_changes`]), for
//!   the noise estimates: the scene grid on the superblocks whose zero
//!   vector the search accepted;
//! - [`SceneBlocks`], for the per-block readers of the vector field (layer
//!   propagation, first-key refinement, base MC concentration): each
//!   block's match measured at its vector on the reference's source half
//!   level (`source_match.rs`), so the vector itself is judged (still
//!   unless it beats the zero term). A match per moving block, so only on
//!   frames whose reader asked ([`crate::Analyzer::set_scene_matches`]).
//!
//! Split from `analyzer.rs`, which produces them.

use std::cell::OnceCell;

use crate::global::GlobalMotion;
use crate::grid::Grid;
use crate::motion::{AggregatedField, BLOCK, MotionBlock, SB, SbSearch, SbStats};
use crate::mv::Mv;
use crate::preanalysis::PreAnalysis;
use crate::scene_change::LEVEL_SAMPLES;
use crate::still_change::StillChangeCounts;
use crate::views::SceneSad;

/// Motion results for a frame that has a predecessor.
#[derive(Debug, Clone, PartialEq)]
pub struct MotionAnalysis {
    /// Per-superblock statistics (zz SAD, search path, `me_dist`, 8x8 cost
    /// variance).
    pub(crate) sb: Grid<SbStats>,
    /// Per-superblock HME vector (luma samples): the next frame's search seed,
    /// read only inside this crate.
    pub(crate) hme: Grid<Mv>,
    /// 8x8 field (vectors in luma samples).
    pub(crate) fine: Grid<MotionBlock>,
    /// 16x16, 32x32 and 64x64 fields.
    pub(crate) aggregated: [AggregatedField; 3],
    /// Camera motion model.
    pub(crate) global: GlobalMotion,
    /// Each 8x8 block's match at its vector measured source against source
    /// (`source_match.rs`), as a level SAD in `fine`'s order: the match where
    /// it is under the block's zero term (`PreAnalysis::scene_sads`), else
    /// that term. Only on a frame a reader asked for
    /// ([`crate::Analyzer::set_scene_matches`]); `None` otherwise.
    pub(crate) scene_matches: Option<Vec<u16>>,
    /// The frame's change and the share of it motion compensation removes
    /// ([`CompensableChange::of`]), taken once when the frame is analysed:
    /// the structure, the QP cadence and rate planning each ask for it.
    pub(crate) compensable: Option<CompensableChange>,
    /// The still blocks' level SADs counted ([`Self::still_change_counts`]):
    /// by the noise estimate's pass where it ran, else on first use.
    pub(crate) still_counts: OnceCell<Option<StillChangeCounts>>,
}

/// The scene's change over the frame and the share of it that motion
/// compensation removes, source against source.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CompensableChange {
    /// The share removed, 0..1.
    share: f32,
    /// The scene grid's total level SAD (`PreAnalysis::scene_sads`).
    change: u64,
}

impl CompensableChange {
    /// The frame's change and its compensable share, from statistics the
    /// search already has: over the superblocks the quarter-level search
    /// ran on (`sb`), the share of their zero-vector SAD its best vector
    /// removed ([`HmeSads`](crate::motion::HmeSads)), times those
    /// superblocks' share of the frame's change on the scene grid
    /// (`PreAnalysis::scene_sads`). A superblock whose zero vector a gate
    /// accepted removes nothing. Near 0 for a still scene (even a noisy
    /// one: noise is not compensable), towards 1 for moving content. Two
    /// ratios, each of SADs of one kind: no unit is in it. The superblocks
    /// tile the block grid, so the change summed over them is the grid's.
    ///
    /// `None` where the frame holds no evidence: no scene grid, or
    /// superblocks that searched from a lower spatial layer's vectors
    /// (`MotionInputs::external_hme`) without a quarter-level search of
    /// their own.
    #[must_use]
    pub(crate) fn of(sb: &Grid<SbStats>, pre: &PreAnalysis) -> Option<Self> {
        let cells = SB / BLOCK;
        let (mut zero, mut best) = (0u64, 0u64);
        let (mut searched, mut frame) = (0u64, 0u64);
        for (col, row) in sb.positions() {
            let stats = sb.get(col, row);
            let change = u64::from(pre.scene_sad_sum(col * cells, row * cells, cells)?);
            frame += change;
            match (stats.search, stats.hme_sads) {
                (SbSearch::Hierarchical, Some(sads)) => {
                    zero += u64::from(sads.zero);
                    best += u64::from(sads.best.min(sads.zero));
                    searched += change;
                }
                (SbSearch::Hierarchical, None) => return None,
                _ => {}
            }
        }
        let share = if zero == 0 || frame == 0 {
            0.0
        } else {
            let removed = (zero - best) as f32 / zero as f32;
            removed * (searched as f32 / frame as f32)
        };
        Some(Self {
            share,
            change: frame,
        })
    }
}

impl MotionAnalysis {
    /// The share of the scene's change that motion compensation removes
    /// ([`CompensableChange::of`]); `None` where the frame holds no
    /// evidence.
    #[must_use]
    pub(crate) fn compensable_share(&self) -> Option<f32> {
        self.compensable.map(|compensable| compensable.share)
    }

    /// The scene's change per level sample that motion compensation leaves
    /// (temporal noise in a still scene): the scene grid's level SAD per
    /// level sample less its compensable share
    /// ([`MotionAnalysis::compensable_share`]; `None` where that is). The
    /// structure's noisy-still gate reads it.
    #[must_use]
    pub(crate) fn noisy_still_residual(&self, pre: &PreAnalysis) -> Option<f32> {
        let CompensableChange { share, change } = self.compensable?;
        let cells = pre.scene_sads.as_deref()?.len();
        let samples = cells.max(1) as f32 * LEVEL_SAMPLES as f32;
        Some(change as f32 / samples * (1.0 - share))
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
    /// The matches are measured only on a frame a reader asked for
    /// ([`crate::Analyzer::set_scene_matches`]: a pass over every moving
    /// block). On any other frame there is no scene answer and the view is
    /// `None`, never the field against the reconstruction: the encoder
    /// asks for every frame a reader of this view reads
    /// (`Encoder::reads_scene_blocks`).
    ///
    /// A view: each block is resolved as it is read, nothing is copied.
    #[must_use]
    pub(crate) fn scene_blocks<'a>(&'a self, pre: &'a PreAnalysis) -> Option<SceneBlocks<'a>> {
        let fine = self.fine.cells();
        let (zero, matched) = (pre.scene_sads.as_deref()?, self.scene_matches.as_deref()?);
        (zero.len() == fine.len() && matched.len() == fine.len()).then_some(SceneBlocks {
            fine,
            zero,
            matched,
        })
    }

    /// The level SADs of [`Self::still_changes`] counted
    /// (`still_change.rs`): those the noise estimate counted on this frame,
    /// else counted now, once. `None` where the scene's change was not
    /// measured.
    #[must_use]
    pub fn still_change_counts(&self, pre: &PreAnalysis) -> Option<&StillChangeCounts> {
        self.still_counts
            .get_or_init(|| {
                let runs = self.still_changes(pre)?;
                Some(StillChangeCounts::of(runs.flatten().map(|(_, sad)| sad)))
            })
            .as_ref()
    }

    /// The scene's zero-vector change of every block in a superblock whose
    /// zero vector the search accepted, with the block's `n · variance`,
    /// as runs of blocks (a superblock's part of a block row): the still
    /// part of the picture, whose change is temporal noise. `None` where
    /// the scene's change was not measured.
    #[must_use]
    pub fn still_changes<'a>(
        &'a self,
        pre: &'a PreAnalysis,
    ) -> Option<impl Iterator<Item = impl ExactSizeIterator<Item = (u32, u32)> + 'a> + Clone + 'a>
    {
        let scene = pre.scene_sads.as_deref()?;
        let cells = SB / BLOCK;
        let cols = pre.blocks.cols();
        let stats = pre.blocks.cells();
        Some((0..pre.blocks.rows()).flat_map(move |row| {
            let blocks = row * cols..(row + 1) * cols;
            let sb_row = row / cells;
            stats[blocks.clone()]
                .chunks(cells)
                .zip(scene[blocks].chunks(cells))
                .enumerate()
                .filter(move |&(sb_col, _)| {
                    self.sb.get(sb_col, sb_row).search != SbSearch::Hierarchical
                })
                .map(|(_, (stats, scene))| {
                    stats
                        .iter()
                        .map(|block| block.sum_sq_dev)
                        .zip(scene.iter().map(|&sad| u32::from(sad)))
                })
        }))
    }
}

/// One block of [`SceneBlocks`]: its vector and its SAD as the scene has
/// them. Its own type, so that a scene SAD is never read as the search's
/// SAD against the reconstruction ([`MotionBlock`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SceneBlock {
    /// Vector, in luma samples; zero where it does not beat the zero term.
    pub mv: Mv,
    /// Level SAD at `mv` (`scene_change.rs`; at most 16 * 255).
    sad: u32,
}

impl SceneBlock {
    /// SAD at `mv`.
    #[must_use]
    pub fn sad(&self) -> SceneSad {
        SceneSad::new(u64::from(self.sad))
    }
}

/// The 8x8 field as the scene has it ([`MotionAnalysis::scene_blocks`]),
/// read block by block: for the readers of each block's vector and SAD
/// (module docs), which need the match itself source against source, on
/// the frames that asked for it.
#[derive(Debug, Clone, Copy)]
pub struct SceneBlocks<'a> {
    /// The search's blocks: only their vectors are read.
    fine: &'a [MotionBlock],
    /// Each block's SAD at the zero vector, source against source
    /// (`PreAnalysis::scene_sads`), as long as `fine`.
    zero: &'a [u16],
    /// Each block's SAD at its own vector, source against source
    /// (`MotionAnalysis::scene_matches`), as long as `fine`.
    matched: &'a [u16],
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
    pub fn get(&self, cell: usize) -> SceneBlock {
        let (zero, matched) = (self.zero[cell], self.matched[cell]);
        if matched < zero {
            SceneBlock {
                mv: self.fine[cell].mv,
                sad: u32::from(matched),
            }
        } else {
            SceneBlock {
                mv: Mv::ZERO,
                sad: u32::from(zero),
            }
        }
    }

    /// Every block, in raster order.
    pub fn iter(&self) -> impl Iterator<Item = SceneBlock> + '_ {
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
            zero: &zero,
            matched: &matched,
        };
        let still = |sad| SceneBlock { mv: Mv::ZERO, sad };
        let moved = SceneBlock {
            mv: FINE[0].mv,
            sad: 40,
        };
        assert_eq!(
            scene.iter().collect::<Vec<_>>(),
            [moved, still(12), still(0)]
        );
        assert_eq!((scene.len(), scene.is_empty()), (3, false));
    }
}
