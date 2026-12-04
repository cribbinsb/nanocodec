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
//!   block at its superblock's quarter-level search, the HME vector and
//!   SAD pair the search already measured source against source, so no
//!   pass of its own and on every searched frame.
//!
//! Split from `analyzer.rs`, which produces them.

use std::cell::OnceCell;

use crate::global::GlobalMotion;
use crate::grid::Grid;
use crate::motion::{AggregatedField, BLOCK, EvidenceLattice, MotionBlock, SB, SbSearch, SbStats};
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
    /// The full-pel search's evidence about a still scene
    /// ([`StillEvidence::of`]), where the encoder asked for it
    /// (`SearchConfig::motion_evidence`) and the lattice labelled a block.
    pub(crate) still_evidence: Option<StillEvidence>,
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

/// What the full-pel search's results say about whether the scene is
/// still (`motion/evidence.rs`), summed over the frame's superblocks: the
/// noisy-still gate's observation. Kept apart from the prediction cost
/// ([`CompensableChange`]): a low gain has two explanations, stationary
/// noise or motion the search did not resolve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StillEvidence {
    /// Share of the frame's 8x8 blocks that move coherently.
    pub moving: f32,
    /// Share of the frame's 8x8 blocks that are stationary support.
    pub support: f32,
}

/// Least stationary support (share of the frame's blocks) for the frame to
/// count as evidence of a still scene: below it the zero-vector gates
/// bypassed nearly every superblock, or nearly everything moves or
/// abstains.
const MIN_SUPPORT: f32 = 0.1;

impl StillEvidence {
    /// The frame's evidence from its superblocks' counts (`sb`) on a
    /// picture of `blocks` (columns, rows) 8x8 blocks: shares of all the
    /// visible blocks of the superblocks `lattice` samples, bypassed,
    /// abstaining or voting (external review 2026-12-04: dividing by the
    /// picture would cap the support at the lattice's share, by the searched
    /// blocks would bias it up). `None` where the lattice labels no visible
    /// block: an empty sample is no observation, unlike a labelled frame
    /// without stationary support, which [`StillEvidence::supported_motion`]
    /// reports as unknown.
    #[must_use]
    pub(crate) fn of(
        sb: &Grid<SbStats>,
        blocks: (usize, usize),
        lattice: EvidenceLattice,
    ) -> Option<Self> {
        let cells = SB / BLOCK;
        let size = (sb.cols(), sb.rows());
        let (mut moving, mut support, mut labelled) = (0u64, 0u64, 0u64);
        for row in 0..sb.rows() {
            for col in (0..sb.cols()).filter(|&col| lattice.contains((col, row), size)) {
                let evidence = sb.get(col, row).evidence;
                moving += u64::from(evidence.moving);
                support += u64::from(evidence.stationary);
                let visible = |at: usize, of: usize| cells.min(of.saturating_sub(at * cells));
                labelled += (visible(col, blocks.0) * visible(row, blocks.1)) as u64;
            }
        }
        let blocks = (labelled > 0).then_some(labelled as f32)?;
        Some(Self {
            moving: moving as f32 / blocks,
            support: support as f32 / blocks,
        })
    }

    /// The coherently moving share, where the stationary support is broad
    /// enough for the frame to be evidence ([`MIN_SUPPORT`]); `None`:
    /// unknown.
    #[must_use]
    pub fn supported_motion(&self) -> Option<f32> {
        (self.support >= MIN_SUPPORT).then_some(self.moving)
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

    /// A grid of `size` superblocks, each with `stationary` supporting
    /// blocks, and its size in 8x8 blocks.
    fn evidence_grid(size: (usize, usize), stationary: u8) -> (Grid<SbStats>, (usize, usize)) {
        let mut stats = SbStats::default();
        stats.evidence.stationary = stationary;
        let cells = SB / BLOCK;
        (
            Grid::filled(size.0, size.1, stats),
            (size.0 * cells, size.1 * cells),
        )
    }

    #[test]
    fn every_phase_samples_a_one_column_grid() {
        // One superblock column of 16 rows (external review 2026-12-04):
        // the row shift reaches only two phases of a sparse lattice.
        let (sb, blocks) = evidence_grid((1, 16), 64);
        for sample in 0..4 {
            let evidence = StillEvidence::of(&sb, blocks, EvidenceLattice::new(sample))
                .expect("the phase labels blocks");
            assert_eq!(evidence.supported_motion(), Some(0.0), "phase {sample}");
        }
    }

    #[test]
    fn an_empty_sample_is_no_observation_unlike_an_unsupported_one() {
        let lattice = EvidenceLattice::new(0);
        let (empty, blocks) = evidence_grid((0, 0), 64);
        assert_eq!(StillEvidence::of(&empty, blocks, lattice), None);
        let (unsupported, blocks) = evidence_grid((1, 16), 0);
        let evidence = StillEvidence::of(&unsupported, blocks, lattice).expect("labelled");
        assert_eq!(evidence.supported_motion(), None);
    }
}
