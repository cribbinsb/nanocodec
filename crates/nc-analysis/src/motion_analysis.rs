//! One frame's motion results ([`MotionAnalysis`]) and the readers that
//! turn them into the scene's own change: against the reconstruction a match
//! also holds the reference's coding error, which [`SceneBlocks`] and the
//! frame sample take out. Split from `analyzer.rs`, which produces them.

use crate::effort::MotionEffort;
use crate::global::GlobalMotion;
use crate::grid::Grid;
use crate::motion::{AggregatedField, BLOCK, MotionBlock, SB, SbStats};
use crate::mv::Mv;
use crate::preanalysis::{self, PreAnalysis};
use crate::row_sample::RowSample;

/// Motion results for a frame that has a predecessor.
#[derive(Debug, Clone, PartialEq)]
pub struct MotionAnalysis {
    /// Per-superblock statistics (zz SAD, search path, `me_dist`, 8x8 cost
    /// variance).
    pub sb: Grid<SbStats>,
    /// Per-superblock HME vector (luma samples).
    pub hme: Grid<Mv>,
    /// 8x8 field (vectors in luma samples).
    pub fine: Grid<MotionBlock>,
    /// 16x16, 32x32 and 64x64 fields.
    pub aggregated: [AggregatedField; 3],
    /// Camera motion model.
    pub global: GlobalMotion,
    /// How much searching this frame took.
    pub effort: MotionEffort,
    /// The superblock rows the frame-level values below read.
    pub sample: RowSample,
    /// The coding error the reference is expected to carry, SAD per pixel
    /// ([`crate::Analyzer::set_reference_error`]; 0 against a source frame).
    pub reference_error: f32,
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

    /// Each 8x8 block's motion as the scene has it, on the `fine` grid:
    /// against the reconstruction a match also holds the coding error the
    /// reference is expected to carry (`reference_error` per pixel), so a
    /// block whose zero vector (`pre`'s `sad_prev`, against the same
    /// reconstruction) is within that error of its best match is still,
    /// and every SAD is less that error. Against a low-quality key most
    /// blocks' best vectors are a few samples off zero for no motion (chad
    /// 720p, AV1 medium 500 kbps: 27 % zero vectors against 96 % on the
    /// source). The per-block readers fitted on source matches (first-key
    /// refinement, base MC concentration, persistence) read these.
    /// Against a source frame, the field as it is. A view: each block is
    /// corrected as it is read, nothing is copied.
    #[must_use]
    pub fn scene_blocks<'a>(&'a self, pre: &'a PreAnalysis) -> SceneBlocks<'a> {
        SceneBlocks {
            fine: self.fine.cells(),
            zero: pre.blocks.cells(),
            allowance: (self.reference_error * (BLOCK * BLOCK) as f32) as u32,
        }
    }

    /// [`MotionAnalysis::frame_sample`] as it is read, without collecting
    /// it.
    #[must_use]
    pub fn frame_sample_blocks<'a>(
        &'a self,
        pre: &'a PreAnalysis,
    ) -> Option<impl Iterator<Item = (usize, MotionBlock)> + 'a> {
        let sampled = pre
            .sampled
            .as_ref()
            .filter(|s| s.cols == self.fine.cols())?;
        let (cells, cols) = (self.fine.cells(), sampled.cols);
        Some(
            sampled
                .sads
                .chunks_exact(cols)
                .enumerate()
                .map_while(move |(k, sources)| {
                    let start = (sampled.phase + k * sampled.period) * cols;
                    cells
                        .get(start..start + cols)
                        .map(|row| (start, row, sources))
                })
                .flat_map(|(start, row, sources)| {
                    row.iter()
                        .zip(sources)
                        .enumerate()
                        .map(move |(i, (block, &source))| {
                            let sad = block.sad.min(u32::from(source));
                            (start + i, MotionBlock { mv: block.mv, sad })
                        })
                }),
        )
    }

    /// The frame-level sample of the scene's own matches against the
    /// reconstruction: each block of this frame's freshly measured
    /// source-change rows (`pre.sampled`) with its raster index on `fine`,
    /// its vector and the smaller of its best match and its source change at
    /// the zero vector (on a still block that change is the temporal noise
    /// alone; the best match also holds the reference's coding error).
    /// `None` without sampled rows (against a source frame, or before any
    /// row was measured): the frame-level scalars that mean the scene's
    /// change (structure residual, scene-cut cost, temporal noise) then read
    /// the field's sampled rows (`sample`) as they are.
    #[must_use]
    pub fn frame_sample(&self, pre: &PreAnalysis) -> Option<Vec<(usize, MotionBlock)>> {
        self.frame_sample_blocks(pre).map(Iterator::collect)
    }

    /// The motion-compensated residual per sample of the scene: over
    /// [`MotionAnalysis::frame_sample`] against the reconstruction, else
    /// [`MotionAnalysis::residual_per_sample`]. The structure's noisy-still
    /// gate reads it.
    #[must_use]
    pub fn scene_residual_per_sample(&self, pre: &PreAnalysis) -> f32 {
        let Some(sample) = self.frame_sample_blocks(pre) else {
            return self.residual_per_sample();
        };
        let (total, count) = sample.fold((0u64, 0usize), |(total, count), (_, block)| {
            (total + u64::from(block.sad), count + 1)
        });
        total as f32 / (count.max(1) * BLOCK * BLOCK) as f32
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

/// The 8x8 field as the scene has it ([`MotionAnalysis::scene_blocks`]),
/// read block by block.
#[derive(Debug, Clone, Copy)]
pub struct SceneBlocks<'a> {
    fine: &'a [MotionBlock],
    zero: &'a [preanalysis::BlockStats],
    /// The reference's expected coding error per block (0 against a source
    /// frame: the field is read as it is).
    allowance: u32,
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
        if self.allowance == 0 {
            return block;
        }
        let allowance = self.allowance;
        let zero = self
            .zero
            .get(cell)
            .and_then(nc_dsp::AnalysisBlock::sad_prev)
            .map(u32::from);
        match zero {
            Some(zero) if zero <= block.sad + allowance => MotionBlock {
                mv: Mv::ZERO,
                sad: zero.saturating_sub(allowance),
            },
            _ => MotionBlock {
                mv: block.mv,
                sad: block.sad.saturating_sub(allowance),
            },
        }
    }

    /// Every block, in raster order.
    pub fn iter(&self) -> impl Iterator<Item = MotionBlock> + '_ {
        (0..self.fine.len()).map(|cell| self.get(cell))
    }
}
