//! The encoder's side of analysis on the reconstruction
//! (`analysis.recon_reference`, `nc_analysis::ReferenceSource`): the
//! quantizer-relative settings it hands the analyzer before each frame,
//! and the analysis SADs mode decision may reuse when they were measured
//! against the very reference a block predicts from.
//!
//! - **Static floor** (`analysis.recon_static_step`): a block whose change
//!   against the reconstruction is under a fraction of the step its frame's
//!   temporal layer was last coded at counts as static: coding it again
//!   would change nothing.
//! - **Reference error** (`analysis.recon_error_step`): the coding error a
//!   reference is expected to carry, a fraction of the last key or
//!   high-quality step; the per-block readers fitted on source matches take
//!   it out (`MotionAnalysis::scene_blocks`).

use nc_analysis::preanalysis::{BLOCK, PreAnalysis};
use nc_analysis::{
    Analyzer, FrameAnalysis, FrameLink, MotionAnalysis, NO_REFERENCE_PICTURES, ReferencePictures,
    ReferenceSource,
};

use super::FrameInputs;
use crate::backend::CodecBackend;
use crate::decision::{AnalysisSads, PRE_ANALYSIS_BLOCK_LOG2, is_square_leaf, leaf_log2_min_side};
use crate::params::{AnalysisParams, DecisionParams};
use crate::partition::Block;
use crate::quality_cap::residual_sigma;
use crate::references::ReferencePool;
use crate::structure::MAX_TEMPORAL_LAYERS;

/// The quantizer-relative analysis settings against the reconstruction.
#[derive(Debug, Clone)]
pub(crate) struct ReconSettings {
    /// `analysis.recon_static_step`.
    static_step: f64,
    /// `analysis.recon_error_step`.
    error_step: f64,
    /// Quantizer of the last coded frame of each temporal layer (a key sets
    /// them all): the step a frame of that layer is likely coded at.
    layer_quantizers: [u32; MAX_TEMPORAL_LAYERS as usize],
}

impl ReconSettings {
    pub(crate) fn new(params: &AnalysisParams) -> Self {
        Self {
            static_step: f64::from(params.recon_static_step),
            error_step: f64::from(params.recon_error_step),
            layer_quantizers: [0; MAX_TEMPORAL_LAYERS as usize],
        }
    }

    /// A frame of temporal layer `layer` was coded at `quantizer`.
    pub(crate) fn coded(&mut self, key: bool, layer: u8, quantizer: u32) {
        if key {
            self.layer_quantizers.fill(quantizer);
        } else if let Some(held) = self.layer_quantizers.get_mut(usize::from(layer)) {
            *held = quantizer;
        }
    }

    /// Before analysing a frame of temporal layer `layer`: the static floor
    /// from that layer's last step (the base layer's finer step marked too
    /// little static on upper-layer frames), the reference error from
    /// `high_quality`'s (the last key or high-quality frame's quantizer:
    /// still content was last coded at it). `step` gives a quantizer's
    /// sample step.
    pub(crate) fn apply(
        &self,
        analyzer: &mut Analyzer,
        (layer, high_quality): (u8, u32),
        step: impl Fn(u32) -> f64,
    ) {
        if self.static_step > 0. {
            let quantizer = self
                .layer_quantizers
                .get(usize::from(layer))
                .copied()
                .unwrap_or(high_quality);
            analyzer.set_static_floor((self.static_step * step(quantizer)) as f32);
        }
        if self.error_step > 0. {
            analyzer.set_reference_error((self.error_step * step(high_quality)) as f32);
        }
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
/// from the scene's own matches over the frame's sample against the
/// reconstruction (`MotionAnalysis::frame_sample`), else from the field's
/// sampled rows.
pub(crate) fn temporal_noise(
    motion: Option<&MotionAnalysis>,
    pre: Option<&PreAnalysis>,
) -> Option<f64> {
    let motion = motion?;
    match pre.and_then(|pre| motion.frame_sample(pre)) {
        Some(sample) => residual_sigma(&sample.into_iter().map(|(_, b)| b).collect::<Vec<_>>()),
        None => residual_sigma(&motion.sample.slice(&motion.fine, BLOCK)),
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
/// coded frame (`hold::LastCoded::referenced`): against the reconstruction
/// a block's SAD also holds that frame's coding error, so only an exact
/// repeat (equal block statistics, no previous pixels needed) is held.
pub(crate) fn hold_compares_sads(analyzer: &Analyzer, link: FrameLink) -> bool {
    analyzer.references_last(link) && analyzer.reference_source() == ReferenceSource::Source
}

/// Tell `analyzer` the pool refreshed the slots in `refresh` with the frame
/// just coded (its reconstruction pyramids follow them).
pub(crate) fn reconstruction_refreshed(
    analyzer: Option<&mut Analyzer>,
    refresh: nc_analysis::SlotMask,
) {
    if let Some(analyzer) = analyzer {
        analyzer.reconstruction_refreshed(refresh);
    }
}
