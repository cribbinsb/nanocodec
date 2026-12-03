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
//!
//! # The early test
//!
//! With `decision.static_skip_early` the same test is offered before any
//! other work on a block, as real-time encoders test the skip first: to a
//! whole superblock before its partition plan and mode decision
//! (`early_static_superblock`), and to a leaf before its decision. The
//! levels, cheapest first:
//!
//! 1. Free, from the analysis: pre-analysis marks every cell static, or
//!    the analysis motion search bypassed the block's superblock on its
//!    zero-vector SAD (`SbSearch::Static`) while the camera is still.
//!    Anything else is not offered and pays nothing.
//! 2. The 4x4 SADs of the zero-vector residual against the reference the
//!    block predicts from, a row of cells per kernel call, stopping at the
//!    first row over the bounds (`static_test::within_limits`).
//!
//! An accepted superblock is coded as the codec's largest zero-vector
//! skips with a copy of the reference: no plan, no candidate ranking, no
//! prediction, transform or quantisation.

use super::FramePictures;
use super::{Encoder, FrameInputs};
use crate::backend::{BlockDecision, CodecBackend, PredictionMode};
use crate::decision::{PRE_ANALYSIS_BLOCK_LOG2, is_static, leaf_extent};
use crate::mv::Mv;
use crate::noise_skip::camera_is_still;
use crate::partition::Block;
use crate::partition_plan::Partition;
use crate::static_test;
use crate::still_skip::{StaticSkipTest, copy_zero_vector_prediction};
use nc_analysis::motion::{SB, SbSearch, SbStats};
use nc_analysis::{Residual, Scene};
use nc_common::{Picture, Source};

/// The early static test's state over one coding: the free level of the
/// frame, and the verdict on the superblock being coded.
#[derive(Debug, Default)]
pub(super) struct EarlyStatic {
    /// Per analysis superblock, raster order: whether the analysis motion
    /// search bypassed it on its zero-vector SAD (no search: the zero
    /// vector). Empty on a frame with no motion analysis or a moving
    /// camera.
    bypassed: Vec<bool>,
    /// Analysis superblock columns of `bypassed`.
    columns: usize,
    /// The superblock the test accepted, with its verdict: its leaves take
    /// the skip without being tested again.
    accepted: Option<(Block, StaticSkipTest)>,
    /// The superblock the test declined: the same block as one leaf is
    /// not tested a second time.
    declined: Option<Block>,
}

impl EarlyStatic {
    /// Read the free level of a frame from its motion analysis (pictures
    /// of `dimensions`), once: asked per macroblock it cost H.264 veryfast
    /// 0.33 M instructions a frame (callgrind). A moving camera offers
    /// nothing: a flat area passes the zero-vector SAD gate while it
    /// moves, and a skip there keeps stale content (the noise skip's pan,
    /// `noise_skip::camera_is_still`).
    pub(super) fn begin_frame(
        &mut self,
        frame: Option<(Scene<'_>, Residual<'_>)>,
        dimensions: (usize, usize),
    ) {
        self.bypassed.clear();
        self.columns = 0;
        let Some((scene, residual)) = frame else {
            return;
        };
        // Scene: is the camera still?
        if !scene
            .camera_motion()
            .is_some_and(|camera| camera_is_still(camera, dimensions, true))
        {
            return;
        }
        // Residual: which superblocks did the search itself leave at the zero
        // vector (its path, whatever evidence its gate judged)?
        let Some(sb) = residual.superblocks() else {
            return;
        };
        self.columns = sb.cols();
        let bypassed = |stats: &SbStats| stats.search == SbSearch::Static;
        self.bypassed.extend(sb.cells().iter().map(bypassed));
    }

    /// Forget the verdict on the previous superblock.
    fn begin_superblock(&mut self) {
        self.accepted = None;
        self.declined = None;
    }

    /// Whether the analysis motion search bypassed every analysis
    /// superblock `node` lies in, on a frame whose camera is still.
    fn search_bypassed(&self, node: &Block) -> bool {
        let columns = node.x / SB..(node.x + node.width()).div_ceil(SB);
        let mut rows = node.y / SB..(node.y + node.height()).div_ceil(SB);
        columns.end <= self.columns
            && rows.all(|row| {
                let cells = row * self.columns + columns.start..row * self.columns + columns.end;
                self.bypassed
                    .get(cells)
                    .is_some_and(|cells| cells.iter().all(|&bypassed| bypassed))
            })
    }
}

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
        let early = self
            .early_static
            .accepted
            .filter(|(sb, _)| sb.contains(node));
        let test = match early {
            Some((_, test)) => test,
            None if self.early_static.declined == Some(*node) => return None,
            None => self.static_skip_test(node, frame, (source, reference), (static_block, 0))?,
        };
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
        let scale = self.static_scale(node, static_block);
        if !within_noise && !static_block && scale.is_none() {
            return None;
        }
        let limits = scale.and_then(|scale| self.static_limits(scale));
        let zero_residual = limits.filter(|_| !within_noise).and_then(|limits| {
            let offer = (limits, after_run, !static_block);
            self.zero_residual_verdict(node, frame, (source, reference), offer)
        });
        // An early offer is the shared test's alone: a block it does not
        // pass is not handed to a codec's own test of another vector.
        if !within_noise && !static_block && zero_residual != Some(true) {
            return None;
        }
        Some(StaticSkipTest {
            zero_residual,
            limits,
            within_noise,
            repeat: false,
        })
    }

    /// The multiple of the codec's bounds `node` is tested at, or `None`
    /// where the shared test is not offered. The late test
    /// (`decision.static_skip`) takes any block pre-analysis marks static
    /// (`static_block`); the early test (`decision.static_skip_early`) the
    /// largest blocks a codec codes that are marked static or that the
    /// analysis motion search bypassed. A block both take is tested at
    /// the larger scale.
    fn static_scale(&self, node: &Block, static_block: bool) -> Option<f32> {
        let params = &self.frame_decision_params;
        let late = if static_block { params.static_skip } else { 0. };
        // Only the largest blocks: a smaller leaf of a superblock the test
        // declined would be tested again for a few points of area
        // (offline replay: 3 points at AV1 veryfast; those repeats were a
        // third of the test's cost in HEVC faster, callgrind).
        let largest = self
            .backend
            .superblock_log2()
            .min(self.backend.max_leaf_log2());
        let early = if params.static_skip_early > 0.
            && node.log2_size() >= largest
            && (static_block || self.early_static.search_bypassed(node))
        {
            params.static_skip_early
        } else {
            0.
        };
        let scale = late.max(early);
        (scale > 0.).then_some(scale)
    }

    /// Whether `node` may be offered a static skip at all: the free level
    /// of the test, asked before anything is computed for the block.
    pub(super) fn may_offer_static(&self, node: &Block, static_block: bool) -> bool {
        static_block
            || self.frame_decision_params.noise_skip > 0.
            || self.static_scale(node, false).is_some()
    }

    /// The shared static test's bounds on this frame at `scale` times the
    /// codec's (`CodecBackend::static_sad_limits`), chroma at the preset's
    /// chroma scale beside it, or `None` where the codec reports no bounds.
    pub(super) fn static_limits(&self, scale: f32) -> Option<[u32; 3]> {
        let chroma = scale * self.frame_decision_params.static_skip_chroma_scale;
        self.backend
            .static_sad_limits()
            .map(|limits| static_test::scaled(limits, [scale, chroma]))
    }

    /// The late test's bounds (`decision.static_skip`), `None` while it is
    /// off.
    pub(super) fn late_static_limits(&self) -> Option<[u32; 3]> {
        let scale = self.frame_decision_params.static_skip;
        (scale > 0.).then(|| self.static_limits(scale)).flatten()
    }

    /// The early test of superblock `sb`, before its partition plan (`frame`:
    /// its inter inputs, `None` where it is not offered at all: a key
    /// frame, a replayed superblock): the verdict it is accepted with, or
    /// `None` where it is not offered or declined. For codecs whose static skip is the engine's
    /// zero-vector copy; a superblock that is one leaf (H.264) is tested
    /// where it joins a skip run or is decided.
    ///
    /// Speed heuristic. What it skips: the partition plan, the candidate
    /// ranking and the block coding (prediction, transform, quantisation)
    /// of a superblock whose zero-vector residual is within the early
    /// bounds. Why it is safe: the bounds are a multiple of the codec's
    /// dead zones fitted offline on the J a skip loses against the full
    /// decision (`tools/dev/fit_gate.py --decision static --unit
    /// superblock`). Measured effect: docs/handoff/fast-analysis.md, "The
    /// early test before the plan".
    pub(super) fn early_static_superblock(
        &mut self,
        sb: &Block,
        frame: Option<&FrameInputs<'_>>,
        (source, reference): (&Source<'_>, &Picture),
    ) -> Option<StaticSkipTest> {
        self.early_static.begin_superblock();
        let frame = frame?;
        let walked = self.window.is_some()
            || self.random.is_some()
            || self.spatial.is_some()
            || self.transplant.is_some()
            || self.repeating;
        if self.frame_decision_params.static_skip_early <= 0.
            || walked
            || !B::ZERO_STATIC_SKIP
            || !self.backend.takes_static_skips()
            || sb.log2_size() <= self.backend.min_block_log2()
            || !sb.is_inside(self.layer.coded_width, self.layer.coded_height)
        {
            return None;
        }
        let static_block = frame.pre.is_some_and(|pre| is_static::<B>(pre, sb));
        if !self.may_offer_static(sb, static_block) {
            return None;
        }
        let test = self
            .static_skip_test(sb, frame, (source, reference), (static_block, 0))
            .filter(StaticSkipTest::accepts_zero_skip);
        if test.is_none() {
            self.early_static.declined = Some(*sb);
        }
        test
    }

    /// Code superblock `sb`, which the early test accepted with `test`, as
    /// the codec's largest leaves, each taking the static skip
    /// (`try_static_skip`; a leaf coded finer than the frame is decided as
    /// usual). The label dump records it as a superblock nothing was
    /// searched or priced in.
    pub(super) fn code_early_static_superblock(
        &mut self,
        sb: Block,
        test: StaticSkipTest,
        pictures: FramePictures<'_>,
        frame: &FrameInputs<'_>,
    ) {
        let FramePictures {
            source,
            reference,
            secondary,
            recon,
        } = pictures;
        let labelled = self.open_superblock_label(&sb, (source, reference, secondary), Some(frame));
        let started = labelled.map(|_| self.start_superblock_label(&sb, false, recon));
        let plan = largest_leaves(sb.log2_size(), self.backend.max_leaf_log2());
        let pictures = FramePictures {
            source,
            reference,
            secondary,
            recon: &mut *recon,
        };
        self.early_static.accepted = Some((sb, test));
        self.code_node(sb, Some(&plan), pictures, Some(frame));
        self.early_static.accepted = None;
        if let Some(started) = started {
            self.close_superblock_label((started, false), source, recon);
        }
    }

    /// The shared static test of `node` at the zero vector against `limits`
    /// ([`Self::samples_within`]), or `None` where it does not apply: a
    /// block the test does not cover, a block whose skip would not code
    /// the zero vector (H.264 predicts the vector from the neighbours).
    /// `early`: an offer that only counts when it passes, so the samples
    /// are tested first and a block that fails never has its skip vector
    /// predicted (H.264: about 300 instructions a macroblock, callgrind).
    fn zero_residual_verdict(
        &mut self,
        node: &Block,
        frame: &FrameInputs<'_>,
        pictures: (&Source<'_>, &Picture),
        (limits, after_run, early): ([u32; 3], usize, bool),
    ) -> Option<bool> {
        if !static_test::covers(node) {
            return None;
        }
        if early {
            let passes = self.samples_within(node, frame, pictures, limits) == Some(true);
            return (passes && self.backend.zero_skip_vector(node, after_run)).then_some(true);
        }
        if !self.backend.zero_skip_vector(node, after_run) {
            return None;
        }
        self.samples_within(node, frame, pictures, limits)
    }

    /// Whether `node`'s zero-vector residual is within `limits`
    /// (`static_test::within_limits`); `None` where the pictures do not
    /// hold the block.
    ///
    /// Where the analysis measured the reference the block predicts from,
    /// on every row, its 8x8 SADs settle most blocks before a sample is
    /// read (`static_test::luma_implied`): a cell over four 4x4 bounds
    /// fails the test (exact), and cells all within the accept gate pass
    /// its luma half, leaving the chroma cells' SADs; only blocks between
    /// the two run the 4x4 test.
    fn samples_within(
        &self,
        node: &Block,
        frame: &FrameInputs<'_>,
        (source, reference): (&Source<'_>, &Picture),
        limits: [u32; 3],
    ) -> Option<bool> {
        let test = || static_test::within_limits(&self.dsp, node, source, reference, limits);
        let implied = Self::worst_analysis_cell(frame, node)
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
    /// picture, for every cell of the node.
    fn worst_analysis_cell(frame: &FrameInputs<'_>, node: &Block) -> Option<u32> {
        let pre = frame.pre.filter(|_| frame.on_reference)?;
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
        // Residual: the worst zero-vector SAD of the node's blocks.
        let zeros = pre.residual();
        let mut worst = 0;
        for row in row0..row0 + rows {
            for col in col0..col0 + columns {
                worst = worst.max(zeros.zero_sad(row * grid_columns + col)?.luma());
            }
        }
        Some(worst)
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

/// A node of side `1 << log2` as the largest leaves a codec codes
/// (`max_leaf_log2`), none with planner statistics.
fn largest_leaves(log2: u8, max_leaf_log2: u8) -> Partition {
    if log2 <= max_leaf_log2 {
        Partition::Leaf(None)
    } else {
        let quadrant = || largest_leaves(log2 - 1, max_leaf_log2);
        Partition::Split(Box::new([quadrant(), quadrant(), quadrant(), quadrant()]))
    }
}
