//! The encoder's side of analysis on the reconstruction
//! (`analysis.recon_reference`, `nc_analysis::ReferenceSource`): which
//! frames ask the analyzer for their blocks' source-level matches, the
//! frame-level scalars read from the scene's own matches, and the analysis
//! SADs mode decision may reuse when they were measured against the very
//! reference a block predicts from. No model of a reference's coding error
//! is kept and nothing is relative to a quantizer step: every reader of
//! the scene's change reads it source against source.
//!
//! - **Scene matches** (`Encoder::reads_scene_blocks`): whether a frame's
//!   blocks are matched source against source for the per-block readers
//!   fitted on source matches (`MotionAnalysis::scene_blocks`).
//! - **Frame-level scalars** ([`temporal_noise`], [`scene_residual`]): the
//!   smaller of each block's best match and its scene change
//!   (`MotionAnalysis::scene_rows`), on every frame.

use nc_analysis::preanalysis::PreAnalysis;
use nc_analysis::{
    Analyzer, FrameAnalysis, FrameLink, MotionAnalysis, NO_REFERENCE_PICTURES, ReferencePictures,
    ReferenceSource, SceneRow,
};

use super::FrameInputs;
use super::rate_plan::BASE_MC_FIRST_FRAME;
use crate::backend::CodecBackend;
use crate::decision::{AnalysisSads, PRE_ANALYSIS_BLOCK_LOG2, is_square_leaf, leaf_log2_min_side};
use crate::params::DecisionParams;
use crate::partition::Block;
use crate::quality_cap::residual_sigma;
use crate::references::ReferencePool;
use crate::structure::FrameReferences;

impl<B: CodecBackend> super::Encoder<B> {
    /// Whether planning frame `index` (`planned` its references, `key`
    /// whether it is scheduled a key) may read its motion block by block
    /// (`MotionAnalysis::scene_blocks`), known before its analysis: against
    /// the reconstruction the analyzer then matches the frame's blocks
    /// source against source (`Analyzer::set_scene_matches`, a pass no
    /// other frame pays). The readers and their switches:
    ///
    /// - layer propagation (`layers.propagation`): every inter frame of a
    ///   period (`BlockAq::reads_scene_blocks`);
    /// - base MC concentration (`rate.base_mc_aq_qp`, rate control only):
    ///   cadence base frames after the third;
    /// - first-key refinement (`rate.first_key_refine_qp`, rate control
    ///   only): the frame or two after the first key that refine it.
    ///
    /// Each test is the reader's own, less what only the frame's plan knows
    /// (a forced quantizer, the camera's motion, a scene cut): a frame that
    /// then does not read costs its matches, no reader goes without.
    pub(super) fn reads_scene_blocks(
        &self,
        index: u64,
        planned: &FrameReferences,
        key: bool,
    ) -> bool {
        let Some(aq) = self.layer.aq.as_ref().filter(|_| !key) else {
            return false;
        };
        let position = planned.position;
        let rate_controlled = self.layer.rate_control.as_ref().is_some_and(|controller| {
            let concentrates = self.layer.base_mc_aq_qp > 0.
                && index > BASE_MC_FIRST_FRAME
                && self.is_cadence_base(index, position);
            concentrates || controller.first_key_refine_pass().is_some()
        });
        rate_controlled || aq.reads_scene_blocks(self.propagation_period(position))
    }
}

/// The analysis SADs of square leaf `block` at the zero vector and at its
/// search vector (`search_vector`), where the frame's analysis measured
/// the reference this block predicts from (`FrameInputs::on_reference`):
/// the zero SAD sums pre-analysis' 8x8 SADs against the reference, the
/// search SAD is the motion field's at the block's size. Both are estimates
/// (pre-analysis and the full-pel grid may read every other row, doubled),
/// fit for ranking and gating, not as a coded cost. `None` elsewhere:
/// rectangles, sizes the search does not report, cells outside the grids
/// or the picture (`inside` false), and while nothing reads them
/// (`decision.analysis_zero_prune` off).
pub(crate) fn analysis_sads<B: CodecBackend>(
    frame: &FrameInputs<'_>,
    block: &Block,
    inside: bool,
    params: &DecisionParams,
) -> Option<AnalysisSads> {
    if !inside
        || params.analysis_zero_prune <= 0.
        || !frame.on_reference
        || !is_square_leaf::<B>(block)
        || !block.is_square()
    {
        return None;
    }
    let (pre, motion) = (frame.pre?, frame.motion?);
    let log2 = leaf_log2_min_side::<B>(block);
    let (col, row) = ((block.x >> log2) as isize, (block.y >> log2) as isize);
    let search = match log2 {
        3 => motion.fine.try_get(col, row)?.sad,
        4..=6 => {
            motion.aggregated[usize::from(log2 - 4)]
                .blocks
                .try_get(col, row)?
                .whole_sad
        }
        _ => return None,
    };
    let cells = 1isize << (log2 - PRE_ANALYSIS_BLOCK_LOG2);
    let (col0, row0) = (
        (block.x >> PRE_ANALYSIS_BLOCK_LOG2) as isize,
        (block.y >> PRE_ANALYSIS_BLOCK_LOG2) as isize,
    );
    let mut zero = 0;
    for r in row0..row0 + cells {
        for c in col0..col0 + cells {
            zero += u32::from(pre.blocks.try_get(c, r)?.sad_prev()?);
        }
    }
    Some(AnalysisSads { zero, search })
}

/// The reconstruction in each slot of `pool`, for an analyzer matching
/// against them (none while a frame is being coded).
pub(crate) fn slot_pictures(pool: Option<&ReferencePool>) -> ReferencePictures<'_> {
    pool.map_or(NO_REFERENCE_PICTURES, ReferencePool::slot_pictures)
}

/// The temporal noise of a frame for rate control (`quality_cap::residual_sigma`):
/// from the scene's own matches over the sampled rows against the
/// reconstruction (`MotionAnalysis::scene_rows`), else from the field's
/// sampled rows.
pub(crate) fn temporal_noise(
    motion: Option<&MotionAnalysis>,
    pre: Option<&PreAnalysis>,
) -> Option<f64> {
    let motion = motion?;
    match pre.and_then(|pre| motion.scene_rows(pre)) {
        Some(rows) => residual_sigma(rows.flat_map(SceneRow::matches)),
        None => residual_sigma(motion.sampled_fine().copied()),
    }
}

/// The motion-compensated residual per sample the temporal structure
/// reads: the scene's own (`MotionAnalysis::scene_residual_per_sample`)
/// where the frame's analysis is known.
pub(crate) fn scene_residual(motion: &MotionAnalysis, frame: Option<&FrameAnalysis>) -> f32 {
    frame.map_or_else(
        || motion.residual_per_sample(),
        |f| motion.scene_residual_per_sample(&f.pre),
    )
}

/// Whether frame hold compares the next input's SADs against the last
/// coded frame (`hold::FrameHold::rows_repeat`'s `referenced`): against
/// the reconstruction a block's SAD also holds that frame's coding error,
/// so only an exact repeat (equal block statistics and row marks, no
/// previous pixels needed) is held.
pub(crate) fn hold_compares_sads(analyzer: &Analyzer, link: FrameLink) -> bool {
    analyzer.references_last(link) && analyzer.reference_source() == ReferenceSource::Source
}
