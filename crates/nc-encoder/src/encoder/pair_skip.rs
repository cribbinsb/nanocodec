//! The skip test of a picture between two references: before any decision, a
//! block is asked whether the codec's skip that averages both
//! (`CodecBackend::code_pair_skip`) leaves a residual the frame quantizer codes
//! as nothing, and where it does it is coded as that skip. The test and its
//! bounds are the static background's (`static_skip.rs`,
//! `decision.static_skip` times the codec's zero-residual bounds), on the
//! prediction the skip shows.
//!
//! Speed heuristic. What it skips: the decision against each reference and
//! the pairs, and the residual, of a block it accepts. Why it is safe: within
//! the bounds the quantizer leaves nothing of the residual, the skip is the
//! cheapest syntax, and most later pictures predict from no picture between.
//! Only blocks the scene analysis finds static are asked, as in the static
//! background's own test: at a coarse quantizer the bounds also pass a
//! moving block whose searched prediction would be far better (asked of every
//! block, moving clips lost 14 to 26 % J). And only where the picture before
//! does not predict the block better alone: a picture that repeats it, with the
//! picture after changed, is within the bounds of the average at a coarse
//! quantizer, yet the decision finds it in list 0 without an error. Measured effect: docs/handoff/reordered-pairs.md
//! "H.264".

use nc_common::{Picture, PlaneIndex, PlaneView, Source};
use nc_dsp::Dsp;

use super::static_skip::SceneStatic;
use super::{Encoder, FrameInputs};
use crate::backend::CodecBackend;
use crate::coded_blocks::{Carry, CarrySource, CodedBlock, Survival};
use crate::decision::{codes_alone, leaf_extent};
use crate::partition::Block;
use crate::static_test::{self, Displacement};

/// Whether `node`, of a picture between two references, is asked for the skip:
/// the codec has one, the leaf codes its own residual, and the scene analysis
/// finds the block static.
#[inline]
pub(super) fn asks<B: CodecBackend>(
    scene: &mut SceneStatic,
    frame: &FrameInputs<'_>,
    node: &Block,
) -> bool {
    B::PAIR_SKIP.provided() && codes_alone::<B>(node) && scene.of::<B>(frame, node)
}

/// Whether the luma of `node` is at least as close to `averaged` as to the same
/// place in the picture `before`.
fn averaging_helps(
    dsp: &Dsp,
    node: &Block,
    source: &Source<'_>,
    before: &Picture,
    averaged: &PlaneView<'_>,
) -> bool {
    let alone = static_test::luma_sad(dsp, node, source, before, Displacement::ZERO);
    let both = static_test::luma_sad_of(dsp, node, source, averaged);
    alone.zip(both).is_some_and(|(alone, both)| both <= alone)
}

impl<B: CodecBackend> Encoder<B> {
    /// Whether `node` was coded as the skip averaging `references`, the
    /// pictures before and after the one being coded. Only where
    /// [`asks`] holds.
    pub(super) fn code_pair_skip(
        &mut self,
        node: &Block,
        source: &Source<'_>,
        references: [&Picture; 2],
        recon: &mut Picture,
    ) -> bool {
        let params = &self.frame_decision_params;
        let scale = params.static_skip;
        if scale <= 0. || !static_test::covers(node) {
            return false;
        }
        let scales = [scale, scale * params.static_skip_chroma_scale];
        let Some(limits) = self.static_limits(scales) else {
            return false;
        };
        let dsp = &self.dsp;
        let mut accepts = |plane: PlaneIndex, predicted: &PlaneView<'_>| {
            static_test::plane_within(dsp, node, source, (plane, predicted), limits) == Some(true)
                && (plane != PlaneIndex::Y
                    || averaging_helps(dsp, node, source, references[0], predicted))
        };
        let coded = self
            .backend
            .code_pair_skip(node, references, recon, &mut accepts);
        let Some([before, after]) = coded else {
            return false;
        };
        let step = self.sample_step(self.frame_quantizer);
        self.note_coded_block(CodedBlock::new(
            (node.x, node.y),
            leaf_extent::<B>(node),
            (false, step),
            Some(Carry {
                mv: (before.x, before.y),
                from: CarrySource::Compound((after.x, after.y)),
                share: 1.,
                survival: Survival::NoResidual,
            }),
        ));
        true
    }
}
