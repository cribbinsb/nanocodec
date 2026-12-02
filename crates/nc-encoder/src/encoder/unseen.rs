//! Frames nobody sees: a frame no slot keeps whose reconstruction the caller
//! does not read (`Encoder::set_reconstruction_read`). Its in-loop filters
//! are only signalled where the backend can (`row_filter.rs`,
//! `CodecBackend::signals_unseen_filters`), and with a possible-intra map
//! (`decision.intra_map_lambdas`, `intra_map.rs`) the macroblocks no
//! intra-possible neighbour reads skip their reconstruction
//! (`CodecBackend::set_block_reconstruction_unread`).

use super::Encoder;
use crate::backend::{CodecBackend, FramePlan, FrameType};
use crate::intra_map;
use crate::params::DecisionParams;
use crate::partition::Block;
use crate::rate_control::RateController;
use crate::reference_error::ErrorPass;
use crate::resolution::ResolutionPolicy;

impl<B: CodecBackend> Encoder<B> {
    /// The possible-intra map's verdict on inter leaf `node`, applied: the
    /// backend learns whether the leaf's reconstruction is unread (a 16x16
    /// leaf no intra-possible neighbour reads, on an unread frame), and a
    /// leaf no cell of which may try intra gets every intra gate shut (the
    /// gates it had are returned, to be restored after its decision).
    pub(super) fn apply_intra_map(&mut self, node: &Block) -> Option<IntraGates> {
        self.mark_reconstruction_unread(node);
        let map = self.intra_map.as_ref()?;
        let size = 1usize << node.log2_size();
        let (col, row) = (node.x / intra_map::CELL, node.y / intra_map::CELL);
        let last = (
            (node.x + size - 1) / intra_map::CELL,
            (node.y + size - 1) / intra_map::CELL,
        );
        let possible = (row..=last.1).any(|r| (col..=last.0).any(|c| map.allows(c, r)));
        (!possible).then(|| IntraGates::shut(&mut self.frame_decision_params))
    }

    /// Tell the backend whether inter leaf `node`'s reconstruction is
    /// unread: a 16x16 leaf no intra-possible neighbour reads, on an unread
    /// frame with a possible-intra map. Every inter leaf coded sets it, a
    /// replayed one too (`decision_replay.rs`): the flag left by the leaf
    /// before would otherwise skip a reconstruction an intra neighbour reads.
    pub(super) fn mark_reconstruction_unread(&mut self, node: &Block) {
        let Some(map) = self.intra_map.as_ref() else {
            return;
        };
        let (col, row) = (node.x / intra_map::CELL, node.y / intra_map::CELL);
        let unread = self.frame_reconstruction_unread
            && 1usize << node.log2_size() == intra_map::CELL
            && node.x.is_multiple_of(intra_map::CELL)
            && node.y.is_multiple_of(intra_map::CELL)
            && !map.read_by_neighbours(col, row);
        self.backend.set_block_reconstruction_unread(unread);
    }

    /// Whether anything in the engine reads the reconstruction of a
    /// `frame_type` frame no later frame references, once it is coded: the
    /// frame distortion rate control or inheritance observe (not on a frame
    /// with a possible-intra map, [`Self::observes_frame_distortion`]), the
    /// adaptive resolution's evidence, the label dump, or partition trials.
    /// (Its reuse term, second-reference quality and analysis on the
    /// reconstruction read reference pictures only.)
    pub(super) fn reads_frame_reconstruction(&self, frame_type: FrameType) -> bool {
        B::NODE_TRIALS
            || self.repeating
            || self.labels.is_some()
            || self.observes_frame_distortion()
            || (frame_type == FrameType::Inter
                && self
                    .resolution
                    .as_ref()
                    .is_some_and(ResolutionPolicy::wants_evidence))
    }

    /// The measurement of the coded frame's error for an analyzer matching
    /// against reconstructions (`recon_analysis::ReferenceErrors`): `None`
    /// for a frame no slot takes, and against the source.
    pub(super) fn reference_error_pass(&mut self, plan: &FramePlan) -> Option<ErrorPass> {
        self.reference_errors.begin(
            self.layer.analyzer.as_ref(),
            plan.references.refresh,
            (
                (self.layer.width, self.layer.height),
                (self.layer.coded_width, self.layer.coded_height),
            ),
        )
    }

    /// Whether the luma distortion of the frame being coded feeds
    /// inheritance or rate control (its key-quality and refinement models).
    /// A frame with a possible-intra map (`decision.intra_map_lambdas`, the
    /// frames nothing references) feeds neither: its reconstruction may be
    /// left out, and the models then learn from the frames later frames
    /// predict from. Measuring it costs a whole-frame luma SSE (1 % of
    /// H.264 faster's instructions, jaad 720p, every frame).
    pub(super) fn observes_frame_distortion(&self) -> bool {
        self.intra_map.is_none()
            && (self.layer.inheritance.is_some()
                || self
                    .layer
                    .rate_control
                    .as_ref()
                    .is_some_and(RateController::wants_distortion))
    }
}

/// The intra gates of a leaf's decision, kept while the possible-intra map
/// shuts them (`Encoder::apply_intra_map`).
pub(super) struct IntraGates {
    variance: f32,
    lambdas: f32,
    final_lambdas: f32,
}

impl IntraGates {
    /// Shut every intra gate of `params`, returning the ones it had.
    fn shut(params: &mut DecisionParams) -> Self {
        let kept = Self {
            variance: params.intra_gate_variance,
            lambdas: params.intra_gate_lambdas,
            final_lambdas: params.final_intra_gate_lambdas,
        };
        params.intra_gate_variance = f32::INFINITY;
        params.intra_gate_lambdas = f32::INFINITY;
        params.final_intra_gate_lambdas = f32::INFINITY;
        kept
    }

    pub(super) fn restore(self, params: &mut DecisionParams) {
        params.intra_gate_variance = self.variance;
        params.intra_gate_lambdas = self.lambdas;
        params.final_intra_gate_lambdas = self.final_lambdas;
    }
}
