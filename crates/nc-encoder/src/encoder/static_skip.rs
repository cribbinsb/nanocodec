//! The static skip of a superblock node: a node pre-analysis marks static
//! (or the noise skip finds within the camera's noise) is offered to the
//! backend's skip before the partition walk descends into it.
//!
//! One test decides an offered block for every codec (`static_test.rs`):
//! the static skip test of the zero-vector residual, against the bounds
//! the codec derives from its frame quantizer
//! (`CodecBackend::static_sad_limits`) at the preset's scale
//! (`decision.static_skip`, 0 = off). The codec supplies its dead zones
//! and its skip syntax (`CodecBackend::arm_static_skip`), nothing else: the
//! acceptance and the reconstruction are here (`offer_static_skip`). Where
//! its skip vector is predicted, not zero (H.264 `P_Skip`), the block is
//! left to the codec's own test of that vector's prediction.

use super::{Encoder, FrameInputs};
use crate::backend::{BlockDecision, CodecBackend, PredictionMode};
use crate::decision::{PRE_ANALYSIS_BLOCK_LOG2, leaf_extent};
use crate::mv::Mv;
use crate::partition::Block;
use crate::static_test;
use crate::still_skip::{StaticSkipTest, copy_zero_vector_prediction};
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
        let test = self.static_skip_test(node, frame, (source, reference), (static_block, 0))?;
        let accepted = self.offer_static_skip(node, (source, reference), recon, test);
        if accepted.is_some() {
            self.note_noise_skip(node, test);
        }
        accepted
    }

    /// Decide the static skip of `node` under `test`, returning the vector
    /// it is accepted at with its reconstruction written. A codec whose
    /// static skip codes the zero vector (`CodecBackend::ZERO_STATIC_SKIP`)
    /// only arms its skip syntax: the acceptance and the copy of the
    /// co-located reference are the engine's. Any other codec (H.264, whose
    /// `P_Skip` vector is predicted) tests that vector's prediction itself.
    pub(super) fn offer_static_skip(
        &mut self,
        node: &Block,
        (source, reference): (&Source<'_>, &Picture),
        recon: &mut Picture,
        test: StaticSkipTest,
    ) -> Option<Mv> {
        if !B::ZERO_STATIC_SKIP {
            return self
                .backend
                .try_static_skip(node, source, reference, recon, test);
        }
        let accepted = test.accepts_zero_skip() && self.backend.takes_static_skips();
        if accepted {
            copy_zero_vector_prediction(&self.dsp, node, reference, recon);
            self.backend.arm_static_skip(node);
        }
        accepted.then_some(Mv::ZERO)
    }

    /// The static-skip test `node` is offered with, or `None` where it is
    /// not offered (neither static nor within the camera's noise).
    /// `after_run`: the zero-vector skips still to be written right
    /// before it in its row (`CodecBackend::zero_skip_vector`).
    pub(super) fn static_skip_test(
        &mut self,
        node: &Block,
        frame: &FrameInputs<'_>,
        (source, reference): (&Source<'_>, &Picture),
        (static_block, after_run): (bool, usize),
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
        if !within_noise && !static_block {
            return None;
        }
        let limits = self.static_limits();
        let zero_residual = limits
            .filter(|_| static_block && !within_noise)
            .and_then(|limits| {
                self.zero_residual_verdict(node, frame, (source, reference), (limits, after_run))
            });
        Some(StaticSkipTest {
            zero_residual,
            limits,
            within_noise,
            repeat: false,
        })
    }

    /// The shared static test's bounds on this frame: the codec's
    /// (`CodecBackend::static_sad_limits`) at the preset's scales, or
    /// `None` where the test is off (`decision.static_skip` 0) or the codec
    /// reports no bounds.
    pub(super) fn static_limits(&self) -> Option<[u32; 3]> {
        let params = &self.frame_decision_params;
        if params.static_skip <= 0. {
            return None;
        }
        let scales = [
            params.static_skip,
            params.static_skip * params.static_skip_chroma_scale,
        ];
        self.backend
            .static_sad_limits()
            .map(|limits| static_test::scaled(limits, scales))
    }

    /// The shared static test of `node` at the zero vector
    /// (`static_test::within_limits`) against `limits`, or `None` where it
    /// does not apply: a block the test does not cover, a block whose skip
    /// would not code the zero vector (asked last: H.264 predicts the
    /// vector from the neighbours).
    ///
    /// Where the analysis measured the reference the block predicts from,
    /// on every row, its 8x8 SADs settle most blocks before a sample is
    /// read (`static_test::luma_implied`): a cell over four 4x4 bounds
    /// fails the test (exact), and cells all within the accept gate pass
    /// its luma half, leaving the chroma cells' SADs; only blocks between
    /// the two run the 4x4 test.
    fn zero_residual_verdict(
        &mut self,
        node: &Block,
        frame: &FrameInputs<'_>,
        (source, reference): (&Source<'_>, &Picture),
        (limits, after_run): ([u32; 3], usize),
    ) -> Option<bool> {
        if !static_test::covers(node) || !self.backend.zero_skip_vector(node, after_run) {
            return None;
        }
        let test = || static_test::within_limits(&self.dsp, node, source, reference, limits);
        let implied = self
            .worst_analysis_cell(frame, node)
            .and_then(|worst| static_test::luma_implied(worst, limits[0]));
        match implied {
            Some(false) => Some(false),
            Some(true) => {
                static_test::chroma_cells_implied(&self.dsp, node, source, reference, limits)
                    .or_else(test)
            }
            None => test(),
        }
    }

    /// The largest zero-vector SAD of `node`'s 8x8 luma cells against the
    /// reference it predicts from, as pre-analysis measured them
    /// (`PreAnalysis::reference_sad`); `None` unless it measured that
    /// picture, on every row, for every cell of the node.
    fn worst_analysis_cell(&self, frame: &FrameInputs<'_>, node: &Block) -> Option<u32> {
        let pre = frame
            .pre
            .filter(|_| frame.on_reference && self.recon.exact_sads())?;
        let grid_columns = pre.blocks.cols();
        let (col0, row0) = (
            node.x >> PRE_ANALYSIS_BLOCK_LOG2,
            node.y >> PRE_ANALYSIS_BLOCK_LOG2,
        );
        let (columns, rows) = (
            node.width() >> PRE_ANALYSIS_BLOCK_LOG2,
            node.height() >> PRE_ANALYSIS_BLOCK_LOG2,
        );
        if col0 + columns > grid_columns {
            return None;
        }
        let mut worst = 0;
        for row in row0..row0 + rows {
            for col in col0..col0 + columns {
                worst = worst.max(pre.reference_sad(row * grid_columns + col)?);
            }
        }
        Some(u32::from(worst))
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
