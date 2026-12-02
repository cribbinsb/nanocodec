//! Frames nobody sees: a frame no slot keeps whose reconstruction the caller
//! does not read (`Encoder::set_reconstruction_read`). Its in-loop filters
//! are only signalled where the backend can (`row_filter.rs`,
//! `CodecBackend::signals_unseen_filters`), and skip runs defer their copies
//! to the intra readers (`skip_run.rs`).

use super::Encoder;
use crate::backend::{CodecBackend, FramePlan, FrameType};
use crate::rate_control::RateController;
use crate::reference_error::ErrorPass;
use crate::resolution::ResolutionPolicy;

impl<B: CodecBackend> Encoder<B> {
    /// Whether anything in the engine reads the reconstruction of a
    /// `frame_type` frame no later frame references, once it is coded: the
    /// adaptive resolution's evidence, the label dump, or partition trials.
    /// (Rate control and inheritance observe no such frame's distortion,
    /// [`Self::observes_frame_distortion`]; its reuse term, second-reference
    /// quality and analysis on the reconstruction read reference pictures
    /// only.)
    pub(super) fn reads_frame_reconstruction(&self, frame_type: FrameType) -> bool {
        B::NODE_TRIALS
            || self.repeating
            || self.labels.is_some()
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
            plan.references.refresh,
            (
                (self.layer.width, self.layer.height),
                (self.layer.coded_width, self.layer.coded_height),
            ),
        )
    }

    /// Whether the luma distortion of the frame being coded feeds
    /// inheritance or rate control (its key-quality and refinement models).
    /// A disposable frame (no slot keeps it) feeds neither, whether or not
    /// the caller reads the reconstruction: the models learn from the frames
    /// later frames predict from, so a disposable frame's filters and
    /// reconstruction may be left out unread without moving the stream.
    /// Measuring it costs a whole-frame luma SSE (1 % of H.264 faster's
    /// instructions, jaad 720p, every frame).
    pub(super) fn observes_frame_distortion(&self) -> bool {
        !self.frame_disposable
            && (self.layer.inheritance.is_some()
                || self
                    .layer
                    .rate_control
                    .as_ref()
                    .is_some_and(RateController::wants_distortion))
    }
}
