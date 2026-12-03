//! The encoder's side of the analysis: every frame is analysed against
//! the reconstruction in its reference slot, and every reader of the
//! scene's change reads it source against source (no model of a
//! reference's coding error is kept and nothing is relative to a quantizer
//! step). Here: which frames ask the analyzer for their blocks'
//! source-level matches, the frame-level scalars read from the scene's own
//! matches, and the analysis SADs mode decision may reuse when they were
//! measured against the very reference a block predicts from.
//!
//! - **Scene matches** (`Encoder::reads_scene_blocks`): whether a frame's
//!   blocks are matched source against source for the per-block readers
//!   fitted on source matches (`MotionAnalysis::scene_blocks`).
//! - **Temporal noise** ([`temporal_noise`]): the scene's change on the
//!   still part of the picture, on every frame.

use nc_analysis::preanalysis::PreAnalysis;
use nc_analysis::{FrameAnalysis, MotionAnalysis, NO_REFERENCE_PICTURES, ReferencePictures};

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
    /// (`MotionAnalysis::scene_blocks`), known before its analysis: the
    /// analyzer then matches the frame's blocks source against source (`Analyzer::set_scene_matches`, a pass no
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
/// search SAD is the motion field's at the block's size. The search SAD is
/// an estimate (the full-pel grid reads every other row, doubled), fit for
/// ranking and gating, not as a coded cost. `None` elsewhere:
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
    // Residual: the block's zero-vector and best-match SADs against the
    // reconstruction it is predicted from.
    let (zeros, field) = (frame.pre?.residual(), frame.motion?.residual());
    let log2 = leaf_log2_min_side::<B>(block);
    let (col, row) = ((block.x >> log2) as isize, (block.y >> log2) as isize);
    let search = match log2 {
        3 => field.fine()?.try_get(col, row)?.sad,
        4..=6 => {
            field.aggregated()?[usize::from(log2 - 4)]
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
            zero += zeros.zero_sad_at(c, r)?.luma();
        }
    }
    Some(AnalysisSads { zero, search })
}

/// The reconstruction in each slot of `pool`, for an analyzer matching
/// against them (none while a frame is being coded).
pub(crate) fn slot_pictures(pool: Option<&ReferencePool>) -> ReferencePictures<'_> {
    pool.map_or(NO_REFERENCE_PICTURES, ReferencePool::slot_pictures)
}

/// The temporal noise of a frame for rate control
/// (`quality_cap::residual_sigma`), from the still part of the picture.
pub(crate) fn temporal_noise(
    motion: Option<&MotionAnalysis>,
    pre: Option<&PreAnalysis>,
) -> Option<f64> {
    let motion = motion?;
    // Scene: how much do the still blocks change (their temporal noise)?
    let (still, blocks) = motion.scene(pre?).still_changes()?;
    residual_sigma(still, blocks)
}

/// Whether `analysis`' SADs and vectors were measured against the picture
/// in reference `slot`: a frame predicting from that slot reuses them as
/// measurements of its own prediction, any other frame may not.
pub(crate) fn measured_against(analysis: Option<&FrameAnalysis>, slot: usize) -> bool {
    // Residual: which slot's reconstruction were the SADs measured against?
    analysis.and_then(|a| a.residual().slot()) == Some(slot)
}
