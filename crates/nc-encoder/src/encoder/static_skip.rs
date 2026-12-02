//! The static skip of a superblock node: a node pre-analysis marks static
//! (or the noise skip finds within the camera's noise, or, with
//! `decision.static_skip_bypassed`, one whose superblocks the analysis motion
//! search bypassed as static) is offered to the backend's skip before the
//! partition walk descends into it.
//!
//! One test decides an offered block for every codec (`static_test.rs`):
//! H.264's static skip test of the zero-vector residual, against the bounds
//! the codec derives from its frame quantizer
//! (`CodecBackend::static_sad_limits`). The codec supplies those bounds and
//! its skip syntax, nothing else. Where its skip vector is not zero (H.264
//! `P_Skip` beside motion) the block is left to the codec's own test of
//! that vector's prediction.

use super::{Encoder, FrameInputs};
use crate::backend::{BlockDecision, CodecBackend, PredictionMode};
use crate::decision::{PRE_ANALYSIS_BLOCK_LOG2, leaf_extent};
use crate::mv::Mv;
use crate::partition::Block;
use crate::static_test;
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
        let test = self.static_skip_test(node, frame, (source, reference), (static_block, 0))?;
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
        let offered = static_block
            || (params.static_skip_bypassed >= 0.5 && in_bypassed_superblocks(frame, node));
        if !within_noise && !offered {
            return None;
        }
        let zero_residual = (offered && !within_noise)
            .then(|| self.zero_residual_verdict(node, frame, (source, reference), after_run))
            .flatten();
        Some(StaticSkipTest {
            zero_residual,
            within_noise,
            repeat: false,
        })
    }

    /// The shared static test of `node` at the zero vector
    /// (`static_test::within_limits`), or `None` where it does not apply:
    /// a codec without bounds, a block the test does not cover, a block
    /// whose skip would not code the zero vector (asked last: H.264
    /// predicts the vector from the neighbours).
    ///
    /// Where the analysis measured the reference the block predicts from,
    /// on every row, its 8x8 SADs settle most blocks before a sample is
    /// read (`static_test::luma_implied`): a cell over four 4x4 bounds
    /// fails the test, and cells all within one bound pass its luma half,
    /// leaving the chroma cells' SADs. Exact: the verdict is the test's
    /// own; only blocks between the bounds run it.
    fn zero_residual_verdict(
        &mut self,
        node: &Block,
        frame: &FrameInputs<'_>,
        (source, reference): (&Source<'_>, &Picture),
        after_run: usize,
    ) -> Option<bool> {
        let limits = self.backend.static_sad_limits()?;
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
