//! The engine's side of the static copy (`crate::static_copy`): where a
//! coding offers it, and how a leaf it covers is coded (the
//! codec's zero-vector copy, `CodecBackend::arm_zero_copy`, its
//! reconstruction the co-located reference).

use super::{Encoder, FrameInputs};
use crate::backend::CodecBackend;
use crate::mv::Mv;
use crate::partition::Block;
use crate::static_copy::CopyCoding;
use crate::static_test::Displacement;
use crate::still_skip::copy_skip_prediction;
use nc_common::{Picture, Source};

impl<B: CodecBackend> Encoder<B> {
    /// Start the static copy's coding at sample step `step`
    /// (`inter`: an inter frame's inputs). Offered except where another tool
    /// decides or walks the blocks (intra refresh, random decisions, spatial
    /// layers, a transplant, a repeat frame), the coding is `special` (a
    /// second reference, a replayed re-code), or the analysis measured
    /// another reference than the one it predicts from.
    pub(super) fn begin_static_copy(
        &mut self,
        inter: Option<&FrameInputs<'_>>,
        step: f32,
        special: bool,
    ) {
        let offered = self.spatial.is_none()
            && self.transplant.is_none()
            && !self.repeating
            && inter.is_some_and(|frame| frame.on_reference)
            && !special
            && self.window.is_none()
            && self.random.is_none()
            && self.backend.takes_static_skips();
        let coding = CopyCoding {
            step_scale: self.frame_decision_params.static_copy,
            step,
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
