//! The engine's side of the static copy (`crate::static_copy`): where a
//! coding offers it, and how a leaf it covers is coded (the
//! codec's zero-vector copy, `CodecBackend::arm_zero_copy`, its
//! reconstruction the co-located reference).

use super::{Encoder, FrameInputs};
use crate::backend::{CodecBackend, FramePlan};
use crate::mv::Mv;
use crate::partition::Block;
use crate::static_copy::CopyCoding;
use crate::static_test::Displacement;
use crate::still_skip::copy_skip_prediction;
use nc_common::{Picture, Source};

impl<B: CodecBackend> Encoder<B> {
    /// Start the static copy's coding of `plan` at sample step `step`
    /// (`inter`: an inter frame's inputs). Offered only on a still camera
    /// (the frame's camera motion, `EarlyStatic::still_camera`: a moving
    /// camera's flat areas pass the static test while they move), and not
    /// where another tool decides or walks the blocks (intra refresh, random
    /// decisions, spatial layers, a transplant, a repeat frame) or the
    /// coding is `special` (a second reference, a replayed re-code): those
    /// codings forget the state of the slots they replace.
    pub(super) fn begin_static_copy(
        &mut self,
        plan: &FramePlan,
        inter: Option<&FrameInputs<'_>>,
        step: f32,
        special: bool,
    ) {
        let offered = inter.is_some()
            && !special
            && self.early_static.still_camera()
            && self.window.is_none()
            && self.random.is_none()
            && self.spatial.is_none()
            && self.transplant.is_none()
            && !self.repeating
            && self.backend.takes_static_skips();
        let params = &self.frame_decision_params;
        let coding = CopyCoding {
            refined_scale: params.static_copy,
            change_scale: params.static_copy_change,
            step,
            reference: plan.references.reference,
            offered,
        };
        let size = (self.layer.coded_width, self.layer.coded_height);
        self.static_copy
            .begin_coding(coding, inter.and_then(|frame| frame.pre), size);
    }

    /// Code leaf `node` as the static copy where every 16x16 unit under it
    /// is one: the codec's zero-vector copy with no residual, its
    /// reconstruction the co-located `reference`. Returns whether it did
    /// (`false`: the codec cannot code it so here; decided as usual).
    pub(super) fn code_static_copy(
        &mut self,
        node: &Block,
        (source, reference): (&Source<'_>, &Picture),
        recon: &mut Picture,
    ) -> bool {
        if !self.static_copy.covers(node) || !self.backend.arm_zero_copy(node) {
            return false;
        }
        copy_skip_prediction(&self.dsp, node, Displacement::ZERO, reference, recon);
        self.code_static_skip(node, Mv::ZERO, (source, reference), recon);
        true
    }
}
