//! The static skip of a superblock node: a node pre-analysis marks static
//! (or the noise skip finds within the camera's noise, or, with
//! `decision.static_skip_bypassed`, one whose superblocks the analysis motion
//! search bypassed as static) is offered to the backend's skip before the
//! partition walk descends into it.

use super::{Encoder, FrameInputs};
use crate::backend::{BlockDecision, CodecBackend, PredictionMode};
use crate::decision::{is_still, leaf_extent};
use crate::mv::Mv;
use crate::partition::Block;
use crate::still_skip::StaticSkipTest;
use nc_analysis::motion::{SB, SbSearch};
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
        let test = self.static_skip_test(node, frame, (source, reference), static_block)?;
        let accepted = self
            .backend
            .try_static_skip(node, source, reference, recon, test);
        if accepted.is_some() {
            self.note_noise_skip(node, test);
        }
        accepted
    }

    /// The static-skip test `node` is offered with, or `None` where it is
    /// not offered (neither static nor within the camera's noise).
    pub(super) fn static_skip_test(
        &self,
        node: &Block,
        frame: &FrameInputs<'_>,
        (source, reference): (&Source<'_>, &Picture),
        static_block: bool,
    ) -> Option<StaticSkipTest> {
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
        let offered = static_block
            || (params.static_skip_bypassed >= 0.5 && in_bypassed_superblocks(frame, node));
        if !within_noise && !offered {
            return None;
        }
        Some(StaticSkipTest {
            still: (offered && params.static_skip_static >= 0.5)
                || frame.still.is_some_and(|still| is_still::<B>(still, node)),
            within_noise,
            repeat: false,
        })
    }

    /// Count an accepted static skip of `node` that `test` found within the
    /// camera's noise, for rate control's skip-aware budget.
    pub(super) fn note_noise_skip(&mut self, node: &Block, test: StaticSkipTest) {
        if test.within_noise {
            self.layer.noise_skipped_area += node.width() * node.height();
        }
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

/// Whether the analysis motion search bypassed every superblock `node`
/// covers as static (`SbSearch::Static`: its zero-vector SAD under the
/// static gate, or all its 8x8 blocks static), which
/// `decision.static_skip_bypassed` takes as an offer of the static skip.
fn in_bypassed_superblocks(frame: &FrameInputs<'_>, node: &Block) -> bool {
    let Some(motion) = frame.motion else {
        return false;
    };
    let (cols, rows) = (
        node.x / SB..(node.x + node.width()).div_ceil(SB),
        node.y / SB..(node.y + node.height()).div_ceil(SB),
    );
    rows.flat_map(|r| cols.clone().map(move |c| (c, r)))
        .all(|(c, r)| {
            motion
                .sb
                .try_get(c as isize, r as isize)
                .is_some_and(|stats| stats.search == SbSearch::Static)
        })
}
