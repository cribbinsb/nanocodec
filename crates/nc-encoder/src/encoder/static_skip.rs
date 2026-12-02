//! The static skip of a superblock node: a node pre-analysis marks static
//! (or the noise skip finds within the camera's noise) is offered to the
//! backend's skip before the partition walk descends into it.

use super::{Encoder, FrameInputs};
use crate::backend::{BlockDecision, CodecBackend, PredictionMode};
use crate::decision::{is_still, leaf_extent};
use crate::mv::Mv;
use crate::partition::Block;
use crate::still_skip::StaticSkipTest;
use nc_common::{Picture, Source};

impl<B: CodecBackend> Encoder<B> {
    /// Offer `node` to the backend's static skip when pre-analysis marks it
    /// static, when the noise skip (`noise_skip.rs`, while on) finds its
    /// zero-vector residual within the camera's noise. Returns the skip
    /// vector the backend accepted it at.
    pub(super) fn try_static_skip(
        &mut self,
        node: &Block,
        frame: &FrameInputs<'_>,
        (source, reference): (&Source<'_>, &Picture),
        recon: &mut Picture,
        static_block: bool,
    ) -> Option<Mv> {
        let params = &self.frame_decision_params;
        let within_noise = params.noise_skip > 0.
            && self.layer.noise_map.explains(
                &self.dsp,
                node,
                (source, reference),
                params.noise_skip,
                params.noise_skip_chroma_ratio,
                self.sample_step(self.frame_quantizer) as f32,
            );
        if !within_noise && !static_block {
            return None;
        }
        let still = frame.still.is_some_and(|still| is_still::<B>(still, node));
        let accepted = self.backend.try_static_skip(
            node,
            source,
            reference,
            recon,
            StaticSkipTest {
                still,
                within_noise,
                repeat: false,
            },
        );
        if accepted.is_some() && within_noise {
            self.layer.noise_skipped_area += node.width() * node.height();
        }
        accepted
    }

    /// Code the static skip of `node` at vector `skip`, and report it to the
    /// reuse term (a copy of the reference at the zero vector).
    pub(super) fn code_static_skip(
        &mut self,
        node: &Block,
        skip: Mv,
        (source, reference): (&Source<'_>, &Picture),
        recon: &mut Picture,
    ) {
        self.backend.encode_block(
            node,
            &BlockDecision::new(PredictionMode::Inter(skip)),
            source,
            Some(reference),
            recon,
        );
        let reuse_frame = self.reuse_frame.is_some();
        let step = self.sample_step(self.frame_quantizer);
        if let Some(term) = self.layer.reuse.as_mut().filter(|_| reuse_frame) {
            term.coded_block(
                (node.x, node.y),
                leaf_extent::<B>(node),
                (skip == Mv::ZERO, step),
            );
        }
    }
}
