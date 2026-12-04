//! One frame's motion results ([`MotionAnalysis`]) and what the scene
//! readers take from them (through `views.rs`):
//!
//! - the frame scalars (compensable share, motion evidence, the residual on
//!   the stationary support), summed
//!   from what the full-pel search left in each superblock against the
//!   reference it codes from (`motion/evidence.rs`);
//! - the still part of the picture ([`MotionAnalysis::still_changes`]), for
//!   the noise estimates: the scene grid on the superblocks whose zero
//!   vector the search accepted;
//! - [`SceneBlocks`], for the per-block readers of the vector field (layer
//!   propagation, first-key refinement, base MC concentration): each
//!   block at its superblock's quarter-level search, the HME vector and
//!   SAD pair the search already measured source against source, so no
//!   pass of its own and on every searched frame.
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
    /// The frame's change and the share of it motion compensation removes
    /// ([`CompensableChange::of`]), taken once when the frame is analysed:
    /// the structure, the QP cadence and rate planning each ask for it.
    pub(crate) compensable: Option<CompensableChange>,
    /// The still blocks' level SADs counted ([`Self::still_change_counts`]):
    /// by the noise estimate's pass where it ran, else on first use.
    pub(crate) still_counts: OnceCell<Option<StillChangeCounts>>,
}

/// The frame's motion scalars, summed once from what the search left in
/// each superblock (`SbStats`): no pass of their own. Two observations kept
/// apart (`motion/evidence.rs`): the prediction cost (the compensable
/// share) and the motion evidence (coherent moving blocks, stationary
/// support and the residual on it).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CompensableChange {
    /// The share of the zero-vector SAD the search's vectors remove, 0..1.
    share: f32,
    /// The scene grid's total level SAD (`PreAnalysis::scene_sads`).
    change: u64,
    /// Share of the frame's blocks that move coherently.
    moving: f32,
    /// Share of the frame's blocks that are stationary support.
    support: f32,
    /// The scene's level SAD per level sample on the stationary support.
    support_change: f32,
}

/// Least stationary support (share of the frame's blocks) whose residual
/// the noisy-still gate reads: below it the frame holds no evidence of a
/// still scene (homes390 0.65, rva_jaani 0.65, earth_to_space 0.43,
/// neda_manor 0.24, meva_hospital 0.003: its zero vectors were all
/// accepted by the gates, nothing was searched).
const MIN_SUPPORT: f32 = 0.1;

impl CompensableChange {
    /// The frame's scalars from its superblocks' statistics (`sb`) and its
    /// pre-analysis.
    ///
    /// The compensable share is `1 - best / zero` over the whole frame:
    /// each superblock's zero-vector SAD and the sum of its 8x8 blocks'
    /// best SADs (at most the zero one), both full-resolution luma against
    /// the reference the frame is coded from; a superblock a gate kept at
    /// the zero vector removes nothing. This replaced (2026-12-04) a share
    /// from the quarter-level search's two SADs, which a camera moving by
    /// less than a quarter-level sample leaves unchanged: neda_manor
    /// (drone, 2 samples a frame) read 0.01 and lost layering at every
    /// H.264 preset (-1.4 to -2.1 dB).
    ///
    /// `None` where the frame holds no scene grid (the frame after a
    /// resize).
    #[must_use]
    pub(crate) fn of(sb: &Grid<SbStats>, pre: &PreAnalysis) -> Option<Self> {
        let scene = pre.scene_sads.as_deref()?;
        let (mut zero, mut best) = (0u64, 0u64);
        let (mut moving, mut support, mut support_change) = (0u64, 0u64, 0u64);
        for stats in sb.cells() {
            zero += u64::from(stats.zz_sad);
            best += u64::from(stats.me_dist[0].min(stats.zz_sad));
            let evidence = stats.evidence;
            moving += u64::from(evidence.moving);
            support += u64::from(evidence.stationary);
            support_change += u64::from(evidence.stationary_change);
        }
        let blocks = pre.block_count().max(1) as f32;
        let share = if zero == 0 {
            0.0
        } else {
            (zero - best) as f32 / zero as f32
        };
        Some(Self {
            share,
            change: scene.iter().map(|&sad| u64::from(sad)).sum(),
            moving: moving as f32 / blocks,
            support: support as f32 / blocks,
            support_change: support_change as f32
                / (support.max(1) * u64::from(LEVEL_SAMPLES)) as f32,
        })
    }
}

impl MotionAnalysis {
    /// The share of the frame's zero-vector difference that motion
    /// compensation removes ([`CompensableChange::of`]): near 0 for a still
    /// scene, however noisy, towards 1 for moving content; `None` where the
    /// frame holds no evidence.
    #[must_use]
    pub(crate) fn compensable_share(&self) -> Option<f32> {
        self.compensable.map(|compensable| compensable.share)
    }

    /// The scene's change per level sample that motion compensation leaves:
    /// the scene grid's level SAD per level sample less its compensable
    /// share. The scene-cut test reads it.
    #[must_use]
    pub(crate) fn compensated_change(&self, pre: &PreAnalysis) -> Option<f32> {
        let CompensableChange { share, change, .. } = self.compensable?;
        let cells = pre.scene_sads.as_deref()?.len();
        let samples = cells.max(1) as f32 * LEVEL_SAMPLES as f32;
        Some(change as f32 / samples * (1.0 - share))
    }

    /// Share of the frame's blocks the search found moving coherently
    /// (`motion/evidence.rs`): the noisy-still gate's motion evidence.
    #[must_use]
    pub(crate) fn supported_motion(&self) -> Option<f32> {
        self.compensable.map(|compensable| compensable.moving)
    }

    /// The scene's level SAD per level sample on the stationary support
    /// (`motion/evidence.rs`): the temporal noise of a still scene. `None`
    /// where the support is under [`MIN_SUPPORT`]: no evidence, and the
    /// noisy-still gate then does not fire.
    #[must_use]
    pub(crate) fn noisy_still_residual(&self) -> Option<f32> {
        self.compensable
            .filter(|compensable| compensable.support >= MIN_SUPPORT)
            .map(|compensable| compensable.support_change)
    }

    /// Each 8x8 block's motion as the scene has it, at superblock
    /// granularity.
    ///
    /// Against the reconstruction a match also holds the reference's coding
    /// error, and against a low-quality key most blocks' best vectors are a
    /// few samples off zero for no motion (chad 720p, AV1 medium 500 kbps:
    /// 27 % zero vectors against 96 % on the source). So the readers fitted
    /// on source matches (layer propagation, first-key refinement, base MC
    /// concentration) read the superblock's quarter-level search, source
    /// against source ([`HmeSads`](crate::motion::HmeSads)): where its best
    /// vector beat the zero vector, each block of the superblock moves by
    /// the superblock's HME vector and keeps the superblock's share of its
    /// zero term (`PreAnalysis::scene_sads`, the block's level SAD); every
    /// other block is still at its zero term. The search measured both
    /// SADs already, so this costs no pass and exists on every frame with
    /// a scene grid (owner's ruling, 2026-12-03: one central measurement,
    /// re-used; this replaced a per-block match on phase-shifted source
    /// levels, `source_match.rs`). Fast loops on e2120a246, before the
    /// level unit (12 DEV clips, instructions): layer propagation
    /// better on all 8 arms with 0.4-2.3 % CPU saved, base MC
    /// concentration better or flat on 6, first-key refinement mixed
    /// within noise.
    ///
    /// A view: each block is resolved as it is read, nothing is copied.
    #[must_use]
    pub(crate) fn scene_blocks<'a>(&'a self, pre: &'a PreAnalysis) -> Option<SceneBlocks<'a>> {
        let zero = pre.scene_sads.as_deref()?;
        (zero.len() == self.fine.cells().len()).then_some(SceneBlocks {
            zero,
            sb: &self.sb,
            hme: &self.hme,
            cols: self.fine.cols(),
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
/// (module docs), source against source.
#[derive(Debug, Clone, Copy)]
pub struct SceneBlocks<'a> {
    /// Each block's SAD at the zero vector, source against source
    /// (`PreAnalysis::scene_sads`), in raster order on the 8x8 grid.
    zero: &'a [u16],
    /// Each superblock's search, with its quarter-level SAD pair.
    sb: &'a Grid<SbStats>,
    /// Each superblock's HME vector.
    hme: &'a Grid<Mv>,
    /// Columns of the 8x8 grid.
    cols: usize,
}

impl SceneBlocks<'_> {
    /// Blocks in the field.
    #[must_use]
    pub fn len(&self) -> usize {
        self.zero.len()
    }

    /// Whether the field is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.zero.is_empty()
    }

    /// Block `cell` (raster index on the field).
    ///
    /// # Panics
    ///
    /// If `cell` is outside the field.
    #[must_use]
    pub fn get(&self, cell: usize) -> SceneBlock {
        let zero = u32::from(self.zero[cell]);
        let cells = SB / BLOCK;
        let (sb_col, sb_row) = (cell % self.cols / cells, cell / self.cols / cells);
        match self.sb.get(sb_col, sb_row).hme_sads {
            Some(sads) if sads.best < sads.zero => SceneBlock {
                mv: *self.hme.get(sb_col, sb_row),
                // The superblock's share of its zero term that its vector
                // leaves (a ratio of two quarter-level SADs: no unit in it).
                sad: zero * u32::from(sads.best) / u32::from(sads.zero),
            },
            _ => SceneBlock {
                mv: Mv::ZERO,
                sad: zero,
            },
        }
    }

    /// Every block, in raster order.
    pub fn iter(&self) -> impl Iterator<Item = SceneBlock> + '_ {
        (0..self.zero.len()).map(|cell| self.get(cell))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::HmeSads;

    #[test]
    fn a_block_moves_with_its_superblock_only_where_the_vector_beats_zero() {
        // Two superblocks side by side, one block row: the
        // first's search beat the zero vector (SAD pair 100 / 25), the
        // second's did not (40 / 40).
        let cells = SB / BLOCK;
        let mut sb = Grid::filled(2, 1, SbStats::default());
        sb.get_mut(0, 0).hme_sads = Some(HmeSads {
            zero: 100,
            best: 25,
        });
        sb.get_mut(1, 0).hme_sads = Some(HmeSads { zero: 40, best: 40 });
        let hme = Grid::filled(2, 1, Mv::new(6, -2));
        let zero = vec![80u16; 2 * cells];
        let scene = SceneBlocks {
            zero: &zero,
            sb: &sb,
            hme: &hme,
            cols: 2 * cells,
        };
        let moved = SceneBlock {
            mv: Mv::new(6, -2),
            sad: 20,
        };
        let still = SceneBlock {
            mv: Mv::ZERO,
            sad: 80,
        };
        assert_eq!(scene.get(0), moved);
        assert_eq!(scene.get(cells - 1), moved);
        assert_eq!(scene.get(cells), still);
        assert_eq!((scene.len(), scene.is_empty()), (2 * cells, false));
    }
}
