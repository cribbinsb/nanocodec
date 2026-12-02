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
//!   reference is expected to carry, a fraction of the step the referenced
//!   frame was coded at (the last key or high-quality step until a slot's
//!   frame is known); the per-block readers fitted on source matches take
//!   it out (`MotionAnalysis::scene_blocks`).
//! - **Measured reference error** ([`ReferenceErrors`]): each reference's
//!   coding error per 8x8 block, measured as it is coded
//!   (`reference_error.rs`) and handed to the analyzer with the slots it
//!   refreshes, which gives every block's zero-vector change with its
//!   reference's error taken out (`PreAnalysis::corrected_sad`).

use nc_analysis::link::MAX_REFERENCE_SLOTS;
use nc_analysis::preanalysis::{PreAnalysis, StatRows};
use nc_analysis::reference_error::ReferenceError;
use nc_analysis::{
    Analyzer, FrameAnalysis, FrameLink, MotionAnalysis, NO_REFERENCE_PICTURES, ReferencePictures,
    ReferenceSource, SlotMask,
};

use super::FrameInputs;
use crate::backend::CodecBackend;
use crate::decision::{AnalysisSads, PRE_ANALYSIS_BLOCK_LOG2, is_square_leaf, leaf_log2_min_side};
use crate::params::{AnalysisParams, DecisionParams};
use crate::partition::Block;
use crate::quality_cap::residual_sigma;
use crate::reference_error::ErrorPass;
use crate::references::ReferencePool;
use crate::structure::MAX_TEMPORAL_LAYERS;

/// The quantizer-relative analysis settings against the reconstruction.
#[derive(Debug, Clone)]
pub(crate) struct ReconSettings {
    /// `analysis.recon_static_step`.
    static_step: f64,
    /// `analysis.recon_error_step`.
    error_step: f64,
    /// Whether pre-analysis reads every row (`analysis.preanalysis_rows`
    /// 0): its 8x8 SADs are then the samples' own, not an even-row
    /// estimate.
    exact_sads: bool,
    /// Quantizer of the last coded frame of each temporal layer (a key sets
    /// them all): the step a frame of that layer is likely coded at.
    layer_quantizers: [u32; MAX_TEMPORAL_LAYERS as usize],
    /// Quantizer of the last coded frame ([`Self::coded`]), and of the frame
    /// each reference slot holds ([`Self::refreshed`]).
    last_quantizer: Option<u32>,
    slot_quantizers: [Option<u32>; MAX_REFERENCE_SLOTS],
}

impl ReconSettings {
    pub(crate) fn new(params: &AnalysisParams) -> Self {
        Self {
            static_step: f64::from(params.recon_static_step),
            error_step: f64::from(params.recon_error_step),
            exact_sads: params.stat_rows() == nc_analysis::preanalysis::StatRows::All,
            layer_quantizers: [0; MAX_TEMPORAL_LAYERS as usize],
            last_quantizer: None,
            slot_quantizers: [None; MAX_REFERENCE_SLOTS],
        }
    }

    /// Whether the pre-analysis' 8x8 SADs are exact (every row read).
    pub(crate) fn exact_sads(&self) -> bool {
        self.exact_sads
    }

    /// A frame of temporal layer `layer` was coded at `quantizer`.
    pub(crate) fn coded(&mut self, key: bool, layer: u8, quantizer: u32) {
        self.last_quantizer = Some(quantizer);
        if key {
            self.layer_quantizers.fill(quantizer);
        } else if let Some(held) = self.layer_quantizers.get_mut(usize::from(layer)) {
            *held = quantizer;
        }
    }

    /// The last coded frame went into the slots of `refresh`.
    pub(crate) fn refreshed(&mut self, refresh: SlotMask) {
        for (slot, held) in self.slot_quantizers.iter_mut().enumerate() {
            if refresh.contains(slot) {
                *held = self.last_quantizer;
            }
        }
    }

    /// Before analysing a frame of temporal layer `layer` against reference
    /// slot `slot`: the static floor from that layer's last step (the base
    /// layer's finer step marked too little static on upper-layer frames),
    /// the reference error from the step the slot's frame was coded at, or
    /// `high_quality`'s (the last key or high-quality frame's quantizer)
    /// before it is known. On layered streams a leaf predicting from an
    /// upper-layer frame read the base layer's finer step, half its
    /// reference's error. `step` gives a quantizer's sample step.
    pub(crate) fn apply(
        &self,
        analyzer: &mut Analyzer,
        (layer, slot, high_quality): (u8, usize, u32),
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
            let referenced = self
                .slot_quantizers
                .get(slot)
                .copied()
                .flatten()
                .unwrap_or(high_quality);
            analyzer.set_reference_error((self.error_step * step(referenced)) as f32);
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
    match pre.and_then(|pre| motion.frame_sample_blocks(pre)) {
        Some(sample) => residual_sigma(sample.map(|(_, block)| block)),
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
/// coded frame (`hold::LastCoded::referenced`): against the reconstruction
/// a block's SAD also holds that frame's coding error, so only an exact
/// repeat (equal block statistics, no previous pixels needed) is held.
pub(crate) fn hold_compares_sads(analyzer: &Analyzer, link: FrameLink) -> bool {
    analyzer.references_last(link) && analyzer.reference_source() == ReferenceSource::Source
}

/// The measured coding error of the frame being coded, on its way to the
/// analyzer, and a grid to measure the next into (no allocation per frame).
#[derive(Debug)]
pub(crate) struct ReferenceErrors {
    /// The rows the stream's pre-analysis reads, when it matches against
    /// reconstructions (`None`: nothing is measured). Kept here because the
    /// analyzer is out of the encoder while a frame is coded
    /// (`Encoder::encode` moves it out to borrow its results): asking it
    /// then measured nothing (a16f6825a).
    rows: Option<StatRows>,
    /// The last coding's grid, until the reference update takes it.
    measured: Option<ReferenceError>,
    /// A grid no reconstruction needs any more.
    spare: Option<ReferenceError>,
}

impl ReferenceErrors {
    /// The measurements of a stream analysed by `analyzer`.
    pub(crate) fn new(analyzer: Option<&Analyzer>) -> Self {
        Self {
            rows: analyzer
                .filter(|a| a.reference_source() == ReferenceSource::Reconstruction)
                .map(Analyzer::stat_rows),
            measured: None,
            spare: None,
        }
    }

    /// The measurement of a frame about to be coded into the slots of
    /// `refresh` at `coded` luma samples, of a stream analysed at `size`
    /// against its reconstructions; `None` for a frame no slot takes
    /// (nothing is analysed against it) and against the source.
    pub(crate) fn begin(
        &mut self,
        refresh: SlotMask,
        (size, coded): ((usize, usize), (usize, usize)),
    ) -> Option<ErrorPass> {
        self.measured = None;
        let rows = self.rows.filter(|_| !refresh.is_empty())?;
        let grid = self
            .spare
            .take()
            .filter(|grid| grid.fits(size.0, size.1))
            .unwrap_or_else(|| ReferenceError::new(size.0, size.1));
        Some(ErrorPass::new(grid, coded, rows))
    }

    /// The coding finished with `measured` (`None`: nothing was asked for).
    pub(crate) fn coded(&mut self, measured: Option<ReferenceError>) {
        self.measured = measured;
    }

    /// Tell `analyzer` the pool refreshed the slots in `refresh` with the
    /// frame just coded: its reconstruction's pyramid and measured error
    /// follow them.
    pub(crate) fn refreshed(&mut self, analyzer: Option<&mut Analyzer>, refresh: SlotMask) {
        let measured = self.measured.take();
        if let Some(analyzer) = analyzer {
            let spare = analyzer.reconstruction_refreshed_with(refresh, measured);
            self.spare = spare.or(self.spare.take());
        }
    }
}
