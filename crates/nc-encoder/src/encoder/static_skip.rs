//! The skip test: before any search or mode decision, a block is asked
//! whether the codec's skip candidate leaves a residual the frame
//! quantizer codes as nothing, and where it does it is coded as that skip.
//!
//! One test decides an offered block for every codec (`static_test.rs`),
//! at the vector of the codec's cheapest skip syntax
//! (`CodecBackend::skip_vector`), against bounds derived from the codec's
//! dead zones (`CodecBackend::static_sad_limits`). The codec supplies that
//! vector, its prediction where the candidate is not a whole-sample copy
//! (`CodecBackend::predict_at`), its dead zones and its skip syntax
//! (`CodecBackend::arm_skip`), nothing else: the acceptance and the
//! reconstruction are here. The static background is the zero candidate:
//! a block pre-analysis marks static, at the preset's scale
//! (`decision.static_skip`, 0 = off).
//!
//! # The early test
//!
//! With `decision.early_skip` the same test is offered before any
//! other work on a block, as real-time encoders test the skip first: to a
//! whole superblock before its partition plan and mode decision
//! (`settle_superblock`, the settled squares the planner reads), and to a
//! leaf before its decision. The levels, cheapest first:
//!
//! 1. Free, from the analysis: pre-analysis marks every cell static, or
//!    the analysis motion search bypassed the block's superblock on its
//!    zero-vector SAD (`SbSearch::Static`) while the camera is still.
//!    Anything else is not offered and pays nothing.
//! 2. Free where the analysis measured the picture the block predicts
//!    from: a luma cell far over the bounds rejects the block, and luma
//!    cells all within the accept gate pass its luma
//!    (`static_test::cell_rejects`, `cell_accepts`).
//! 3. The frequencies: the block is accepted when the DC and AC of each
//!    cell's residual, downscaled 2:1 and Walsh-Hadamard transformed, are
//!    within `decision.early_skip` dead zones of the quantizer
//!    (`static_test::frequencies_within`), a row of cells per kernel call,
//!    stopping at the first row over it. No SAD decides an early offer;
//!    the static background's own test (`decision.static_skip`, with the
//!    early test off) is the 4x4 SADs of the residual against the codec's
//!    bounds (`static_test::within_limits`).
//!
//! An accepted superblock is settled (`settled_squares.rs`): the planner
//! makes it the codec's largest leaves with nothing measured, and each
//! takes the skip at the candidate, its reconstruction the prediction the
//! test read: no candidate ranking, no second prediction, transform or
//! quantisation.
//!
//! # The candidate
//!
//! The block is tested at the vector of the codec's cheapest skip syntax
//! ([`CodecBackend::skip_vector`]: HEVC and VVC merge candidate 0, AV1,
//! VP9 and AV2 the nearest vector), as openh264 tests `P_Skip` at its
//! predicted vector before its motion search (`WelsMdInterJudgePskip`,
//! `WelsMdPSkipEnc`; BSD-2-Clause, flow only, `THIRD_PARTY.md`): a test of
//! the zero vector where the candidate moves accepted blocks the full
//! decision codes as residual-free skips at the candidate, and those
//! carried nearly all the loss (offline replay, 2026-12-03: on a crowd
//! clip 0.32 % of the frames' J at the zero vector against 0.05 % at the
//! candidate). A whole-sample candidate is read in the reference at its
//! displacement (`static_test::Displacement`); any other is predicted by
//! the codec into the reconstruction ([`CodecBackend::predict_at`]), luma
//! first. The static case is the zero candidate: its free gate is the
//! scene's (static flag, search bypass on a still camera); a moving
//! candidate's is the analysis vector agreeing with it to within a sample.

use super::search_seeds::{square_search_sad, square_search_vector};
use super::{Encoder, FrameInputs};
use crate::backend::{BlockDecision, CodecBackend, PredictionMode, SkipPlanes};
use crate::coded_blocks::{Carry, CarrySource, CodedBlock};
use crate::decision::{PRE_ANALYSIS_BLOCK_LOG2, is_static, leaf_extent};
use crate::mv::{MV_UNITS_PER_SAMPLE, Mv};
use crate::noise_skip::camera_is_still;
use crate::partition::Block;
use crate::refresh::RefreshWindow;
use crate::static_test::{self, Displacement};
use crate::still_skip::{AcceptedSkip, copy_skip_prediction};
use nc_analysis::motion::{SB, SbSearch, SbStats};
use nc_analysis::{Residual, Scene};
use nc_common::{Picture, Source};

/// The scale of the codec's SAD bounds the early test's free levels read:
/// the codec's own bounds (the accept gate is on them).
const EARLY_SAD_SCALE: f32 = 1.0;

/// The scale of the codec's SAD bounds past which a luma cell rejects an
/// early offer unread (`static_test::cell_rejects`: four 4x4 bounds of
/// this scale a cell). Cost only: see [`Encoder::samples_within`].
const EARLY_REJECT_SCALE: f32 = 3.0;

/// What a block is tested against, in multiples of the codec's bounds.
#[derive(Debug, Clone, Copy, PartialEq)]
struct StaticScales {
    /// `[luma, chroma]` scales of the SAD bounds: the SAD form's bounds,
    /// or the frequency form's accept gate.
    sad: [f32; 2],
    /// The frequency form (an early offer): the dead zones the block's
    /// low frequencies must lie within (`decision.early_skip`,
    /// `static_test::frequencies_within`). `None`: the SAD form.
    frequencies: Option<f32>,
}

/// The skip candidate a block is tested at ([`Encoder::skip_candidate`]).
#[derive(Debug, Clone, Copy)]
struct SkipCandidate {
    /// The vector of the codec's cheapest skip syntax for the block.
    vector: Mv,
    /// Where its prediction is read in the reference, for a whole-sample
    /// copy; `None`: the codec predicts it (`CodecBackend::predict_at`).
    at: Option<Displacement>,
    /// Whether the early test's gate offers the block.
    early: bool,
    /// For a moving candidate: the analysis search's luma SAD of the block
    /// at its own vector, which the candidate's must not exceed
    /// ([`Encoder::found_better`]).
    found_sad: Option<u32>,
}

/// The bounds a block is tested against ([`StaticScales`] of the codec's).
#[derive(Debug, Clone, Copy)]
struct StaticBounds {
    /// The SAD bounds (`[luma 4x4, chroma 4x4, chroma DC]`).
    sad: [u32; 3],
    /// The band: the SAD bounds of its reject level and the dead zones
    /// the block's low frequencies are held to.
    band: Option<static_test::Band>,
}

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
    /// The superblock the test declined: the same block as one leaf is
    /// not tested a second time.
    declined: Option<Block>,
    /// The superblock a skip-run join (`skip_run.rs`) declined at a zero
    /// candidate, handed to its walk as [`Self::declined`] by
    /// [`Self::begin_superblock`], which the walk of that superblock
    /// always calls next.
    run_declined: Option<Block>,
    /// The bounds last derived for the SAD form and for the frequency
    /// form, with the scales and frame quantizer they are for: they change with the frame and the settings class, not
    /// with the block (derived per macroblock they were 0.24 M
    /// instructions of an H.264 veryfast base frame, callgrind).
    bounds: [Option<(StaticScales, u32, Option<StaticBounds>)>; 2],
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
        self.bounds = [None; 2];
        self.run_declined = None;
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

    /// Forget the verdict on the previous superblock; keep a skip-run
    /// join's decline of this one.
    fn begin_superblock(&mut self) {
        self.declined = self.run_declined.take();
    }

    /// Whether the analysis motion search bypassed every analysis
    /// superblock `node` lies in, on a frame whose camera is still.
    ///
    /// Asked of every block an early offer reaches (twice for a skip-run
    /// join): a block inside one analysis superblock, the common case
    /// (every H.264 macroblock), is one lookup. Measured (callgrind, H.264
    /// veryfast, 2026-12-04): the range walk was 0.36 M instructions of a
    /// T2 frame of 31 M.
    #[inline]
    fn search_bypassed(&self, node: &Block) -> bool {
        if self.bypassed.is_empty() {
            return false;
        }
        let (first_column, last_column) = (node.x / SB, (node.x + node.width() - 1) / SB);
        let (first_row, last_row) = (node.y / SB, (node.y + node.height() - 1) / SB);
        if last_column >= self.columns {
            return false;
        }
        let bypassed = |row: usize, column: usize| {
            self.bypassed
                .get(row * self.columns + column)
                .copied()
                .unwrap_or(false)
        };
        if first_column == last_column && first_row == last_row {
            return bypassed(first_row, first_column);
        }
        (first_row..=last_row)
            .all(|row| (first_column..=last_column).all(|column| bypassed(row, column)))
    }
}

impl<B: CodecBackend> Encoder<B> {
    /// The skip test of leaf `node`: tested (unless its superblock already
    /// was settled, [`Self::settle_superblock`]), and where it passes armed
    /// in the backend with its reconstruction written. Returns the vector
    /// it is accepted at. `refresh`: the intra-refresh window its vector
    /// must respect. A block a diagnostic caller forces
    /// (`forced_skip.rs`) is not tested: it is the skip at its candidate.
    pub(super) fn try_static_skip(
        &mut self,
        node: &Block,
        frame: &FrameInputs<'_>,
        (source, reference): (&Source<'_>, &Picture),
        recon: &mut Picture,
        (static_block, refresh): (bool, Option<&RefreshWindow>),
    ) -> Option<Mv> {
        let forced = self.forced_skips.wants(node);
        let skip = match self.settled.settled(node) {
            _ if forced => self.forced_skip(node, reference, recon)?,
            Some(skip) => skip,
            None if self.early_static.declined == Some(*node) => return None,
            None => {
                let pictures = (source, reference, Some(&mut *recon));
                self.static_skip_test(node, frame, pictures, (static_block, 0))?
            }
        };
        if refresh.is_some_and(|window| !window.allows(node, skip.vector)) {
            return None;
        }
        let accepted = self.offer_static_skip(node, reference, recon, skip);
        if let Some(vector) = accepted {
            self.note_noise_skip(node, skip);
            if forced {
                self.forced_skips.applied(node, vector);
            }
        }
        accepted
    }

    /// Diagnostic (`forced_skip.rs`): `node` as the codec's skip at its
    /// skip vector, untested; a candidate that is not a whole-sample copy
    /// predicted into `recon` by the codec, as the test would. `None`
    /// where the codec has no skip vector here or does not predict it.
    fn forced_skip(
        &mut self,
        node: &Block,
        reference: &Picture,
        recon: &mut Picture,
    ) -> Option<AcceptedSkip> {
        let vector = self.backend.skip_vector(node, 0)?;
        let predicted = Displacement::of(vector).is_none();
        if predicted {
            for planes in [SkipPlanes::Luma, SkipPlanes::Chroma] {
                if !self
                    .backend
                    .predict_at(node, vector, reference, planes, recon)
                {
                    return None;
                }
            }
        }
        Some(AcceptedSkip {
            vector,
            predicted,
            within_noise: false,
        })
    }

    /// Arm the backend's skip syntax for `node`, which the skip test
    /// accepted as `skip`, and write its reconstruction where the test
    /// has not: the reference at the vector's whole-sample displacement.
    /// Returns the vector, or `None` where the backend does not take the
    /// skip (`CodecBackend::takes_static_skips`, `arm_skip`): the block is
    /// then decided as usual.
    pub(super) fn offer_static_skip(
        &mut self,
        node: &Block,
        reference: &Picture,
        recon: &mut Picture,
        skip: AcceptedSkip,
    ) -> Option<Mv> {
        // A predicted candidate's reconstruction is the prediction the
        // test read; a whole-sample one is copied here, once.
        let copied = if skip.predicted {
            None
        } else {
            Some(Displacement::of(skip.vector)?)
        };
        if !self.backend.takes_static_skips() || !self.backend.arm_skip(node, skip.vector) {
            return None;
        }
        if let Some(at) = copied {
            copy_skip_prediction(&self.dsp, node, at, reference, recon);
        }
        Some(skip.vector)
    }

    /// The skip test of `node`: the skip it is accepted as, or `None`
    /// where it is not offered or does not pass. `after_run`: the
    /// zero-vector skips still to be written right before it in its row
    /// (`CodecBackend::skip_vector`). `recon`: the reconstruction being
    /// written; a candidate that is not a whole-sample copy is predicted
    /// into it by the codec and tested there (`CodecBackend::predict_at`),
    /// so a block the test declines may be left holding that prediction
    /// (the normal path overwrites it). `None` for a member of a skip run
    /// (`skip_run.rs`), which only a zero candidate joins: the run's
    /// reconstruction is one copy of the co-located reference.
    pub(super) fn static_skip_test(
        &mut self,
        node: &Block,
        frame: &FrameInputs<'_>,
        (source, reference, recon): (&Source<'_>, &Picture, Option<&mut Picture>),
        (static_block, after_run): (bool, usize),
    ) -> Option<AcceptedSkip> {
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
        if within_noise {
            // The noise skip is of the zero vector: in a run only where
            // that is the codec's skip vector (elsewhere the syntax
            // decides, `CodecBackend::arm_skip`).
            let joins =
                recon.is_some() || self.backend.skip_vector(node, after_run) == Some(Mv::ZERO);
            return joins.then_some(AcceptedSkip {
                within_noise: true,
                ..AcceptedSkip::default()
            });
        }
        let run_member = recon.is_none();
        let offer = (static_block, after_run, !run_member);
        let candidate = self.skip_candidate(node, frame, offer)?;
        let accepted = self.candidate_passes(
            node,
            frame,
            (source, reference, recon),
            &candidate,
            static_block,
        );
        // Speed heuristic, exact. What it skips: the leaf walk's second test
        // of a superblock whose skip-run join declined it. Why it is safe: a
        // run member's candidate is the zero vector (the one it may join
        // at), the walk's is the same (`CodecBackend::skip_vector` after the
        // run's zero-vector skips are written is the zero vector given
        // `after_run`), and the test of a zero candidate does not read the
        // reconstruction: the walk would decline it again. Measured
        // (callgrind, H.264 veryfast, 30 frames, streams identical,
        // 2026-12-04): -0.52 % instructions a P frame on a 540p crowd clip,
        // -0.17 % on a 720p one, -0.39 % on a static one.
        if run_member && accepted.is_none() {
            self.early_static.run_declined = Some(*node);
        }
        accepted
    }

    /// Whether `node` passes the skip test at `candidate`: the skip it is
    /// accepted as, or `None`.
    fn candidate_passes(
        &mut self,
        node: &Block,
        frame: &FrameInputs<'_>,
        (source, reference, recon): (&Source<'_>, &Picture, Option<&mut Picture>),
        candidate: &SkipCandidate,
        static_block: bool,
    ) -> Option<AcceptedSkip> {
        let scales = self.static_scale(static_block, candidate.early)?;
        let bounds = self.frame_static_bounds(scales)?;
        if !static_test::covers(node) {
            return None;
        }
        let passes = if let Some(at) = candidate.at {
            !self.found_better(node, (source, reference), at, candidate.found_sad)?
                && (self.static_background(
                    node,
                    frame,
                    (source, reference),
                    candidate,
                    static_block,
                ) || self.samples_within(node, frame, (source, reference), at, bounds)?)
        } else {
            self.predicted_within(node, candidate, (source, reference), recon?, bounds)?
        };
        passes.then_some(AcceptedSkip {
            vector: candidate.vector,
            predicted: candidate.at.is_none(),
            within_noise: false,
        })
    }

    /// Whether an early offer at the zero candidate passes the static
    /// background's own test first (`decision.static_skip`: a block
    /// pre-analysis marks static, its 4x4 SADs within the codec's bounds).
    ///
    /// Speed heuristic. What it skips: the frequencies of a block the
    /// cheaper test a preset already ships accepts (one fused SAD kernel a
    /// 16x16 unit, settled from the analysis' cell SADs for most). Why it
    /// is safe: it accepts exactly what that preset accepts with the early
    /// test off. Measured (H.264 veryfast, a static video-call clip, 24
    /// frames, callgrind): with the frequencies in its place the test cost
    /// 3.4 M instructions a frame (`frequencies_within` 1.60 M, the peaks
    /// kernel 1.57 M, its dispatch 0.27 M) against the 1.8 M of the SAD
    /// test it replaced.
    fn static_background(
        &mut self,
        node: &Block,
        frame: &FrameInputs<'_>,
        pictures: (&Source<'_>, &Picture),
        candidate: &SkipCandidate,
        static_block: bool,
    ) -> bool {
        if !candidate.early || candidate.vector != Mv::ZERO {
            return false;
        }
        self.static_scale(static_block, false)
            .and_then(|scales| self.frame_static_bounds(scales))
            .and_then(|bounds| {
                self.samples_within(node, frame, pictures, Displacement::ZERO, bounds)
            })
            == Some(true)
    }

    /// The skip candidate `node` is tested at, or `None` where the test is
    /// not offered: the vector of the codec's cheapest skip syntax
    /// ([`CodecBackend::skip_vector`] given `after_run`; zero where it has
    /// none).
    ///
    /// The free gates, before any sample is read. With the early test off
    /// (`decision.early_skip` 0) the block is one pre-analysis
    /// marks static (`static_block`, `decision.static_skip`), at whatever
    /// vector the candidate is. With it on, the largest blocks a codec
    /// codes are offered: at a zero candidate those marked static or
    /// bypassed by the analysis motion search on a still camera; at a
    /// moving candidate those whose analysis vector is that candidate to
    /// within a sample (the search, which is whole-sample, found nothing
    /// better elsewhere), with analysis on the reconstruction. A candidate
    /// that is not a whole-sample copy in every plane is offered only
    /// where the codec can predict it into the reconstruction
    /// (`predictable`); a member of a skip run (not `predictable`) only
    /// at a zero candidate.
    fn skip_candidate(
        &mut self,
        node: &Block,
        frame: &FrameInputs<'_>,
        (static_block, after_run, predictable): (bool, usize, bool),
    ) -> Option<SkipCandidate> {
        let params = &self.frame_decision_params;
        let early_on = params.early_skip > 0.;
        let late = static_block && params.static_skip > 0.;
        let early = early_on && self.largest_block(node);
        if !late && !early {
            return None;
        }
        // A moving candidate needs the search's SAD against the picture
        // the block predicts from (analysis on the reconstruction).
        let square = early && predictable && node.is_square() && frame.on_reference;
        // Speed heuristic, exact (the same blocks are offered at the same
        // vectors). What it skips: the codec's skip-vector derivation
        // (H.264 `P_Skip`'s neighbours) of a block no vector could offer:
        // a zero candidate needs a still block, a moving one the analysis
        // on the picture it predicts from. Measured (callgrind, H.264
        // veryfast and fast, moving clips, 2026-12-04): a skip-run join
        // derived it for every macroblock, 0.5 M instructions a frame.
        let still = (!late && !square).then(|| self.still_offer(node, early, static_block));
        if still == Some(false) {
            return None;
        }
        let vector = self
            .backend
            .skip_vector(node, after_run)
            .unwrap_or(Mv::ZERO);
        if vector == Mv::ZERO {
            let still = still.unwrap_or_else(|| self.still_offer(node, early, static_block));
            return (late || still).then_some(SkipCandidate {
                vector,
                at: Some(Displacement::ZERO),
                early: still,
                found_sad: None,
            });
        }
        let at = Displacement::of(vector);
        // A candidate that is not a copy is predicted by the codec, one
        // leaf at a time: only a block the codec codes as one leaf.
        let one_leaf = node.log2_width.max(node.log2_height) <= self.backend.max_leaf_log2();
        if !predictable || (at.is_none() && !one_leaf) {
            return None;
        }
        if !early_on {
            return late.then_some(SkipCandidate {
                vector,
                at,
                early: false,
                found_sad: None,
            });
        }
        if !square {
            return None;
        }
        let (x, y, log2) = (node.x, node.y, node.log2_size());
        let found_sad = square_search_sad(frame.motion.zip(frame.pre), x, y, log2)?;
        let found = square_search_vector(frame.motion, x, y, log2);
        within_a_sample(found, vector).then_some(SkipCandidate {
            vector,
            at,
            early: true,
            found_sad: Some(found_sad),
        })
    }

    /// Whether `node` is one of the largest blocks the codec codes, the
    /// only ones the early test is offered: a smaller leaf of a superblock
    /// the test declined would be tested again for a few points of area
    /// (offline replay: 3 points at AV1 veryfast; those repeats were a
    /// third of the test's cost in HEVC faster, callgrind). A rectangle
    /// (VVC `vvc.mtt`, AV1 shapes) is a part of such a block, never one:
    /// its shorter side is below the largest leaf.
    fn largest_block(&self, node: &Block) -> bool {
        let largest = self
            .backend
            .superblock_log2()
            .min(self.backend.max_leaf_log2());
        node.log2_min_side() >= largest
    }

    /// Whether an early offer of `node` at the zero candidate is free: it
    /// is one pre-analysis marks static or the analysis motion search
    /// bypassed on a still camera.
    fn still_offer(&self, node: &Block, early: bool, static_block: bool) -> bool {
        early && (static_block || self.early_static.search_bypassed(node))
    }

    /// What a candidate is tested against. An early offer
    /// ([`Self::skip_candidate`]'s gate, `decision.early_skip`): its low
    /// frequencies within that many dead zones. Otherwise a block
    /// pre-analysis marks static (`decision.static_skip`): its 4x4 SADs
    /// within that scale of the codec's bounds, chroma at the preset's
    /// multiple of it (`decision.static_skip_chroma_scale`). `None` where
    /// neither applies.
    ///
    /// Speed heuristic (the early threshold). What it skips: the plan,
    /// the ranking and the coding of a block whose residual's DC and every
    /// AC, per cell, downscaled 2:1, are within the threshold. Why it is
    /// safe: a SAD cannot tell a block the full path leaves uncoded from
    /// one where it codes a small luma residual (every SAD scale between
    /// one and two bounds traded J for CPU on the front's own slope, the
    /// 2026-12-03 screens); the frequencies can. Offline
    /// (`fit_gate.py --decision static --band 3,1,ac`, 13 clips): at one
    /// dead zone 85-100 % of the area a SAD scale of 2 accepts on
    /// still-camera CCTV at a third to a tenth of its loss; at half a
    /// dead zone nothing over SAD scale 1; at two it loses as SAD scale 2
    /// does. docs/handoff/fast-analysis.md "The band test".
    fn static_scale(&self, static_block: bool, early: bool) -> Option<StaticScales> {
        let params = &self.frame_decision_params;
        if early {
            return Some(StaticScales {
                sad: [EARLY_SAD_SCALE; 2],
                frequencies: Some(params.early_skip),
            });
        }
        let late = if static_block { params.static_skip } else { 0. };
        (late > 0.).then_some(StaticScales {
            sad: [late, late * params.static_skip_chroma_scale],
            frequencies: None,
        })
    }

    /// Whether `node` may be offered a static skip at all: the free level
    /// of the test, asked before anything is computed for the block.
    /// `predictable`: whether a moving candidate may be offered (the codec
    /// can predict into the reconstruction); where it may not (a member of
    /// a skip run), an early offer is the zero candidate, which needs the
    /// analysis search to have bypassed the block ([`Self::skip_candidate`]).
    pub(super) fn may_offer_static(
        &self,
        node: &Block,
        static_block: bool,
        predictable: bool,
    ) -> bool {
        let params = &self.frame_decision_params;
        static_block
            || params.noise_skip > 0.
            || (params.early_skip > 0.
                && self.largest_block(node)
                && (predictable || self.early_static.search_bypassed(node)))
    }

    /// The shared static test's bounds on this frame: the codec's
    /// (`CodecBackend::static_sad_limits`) at `scales` (`[luma, chroma]`),
    /// or `None` where the codec reports no bounds.
    pub(super) fn static_limits(&self, scales: [f32; 2]) -> Option<[u32; 3]> {
        self.backend
            .static_sad_limits()
            .map(|limits| static_test::scaled(limits, scales))
    }

    /// [`Self::static_bounds`] of `scales`, derived once per frame and
    /// settings class.
    fn frame_static_bounds(&mut self, scales: StaticScales) -> Option<StaticBounds> {
        let quantizer = self.frame_quantizer;
        let slot = usize::from(scales.frequencies.is_some());
        if let Some((_, _, bounds)) =
            self.early_static.bounds[slot].filter(|&(of, at, _)| of == scales && at == quantizer)
        {
            return bounds;
        }
        let bounds = self.static_bounds(scales);
        self.early_static.bounds[slot] = Some((scales, quantizer, bounds));
        bounds
    }

    /// The bounds of `scales` on this frame, or `None` where the codec
    /// reports no bounds; the band only where it reports its dead zones.
    fn static_bounds(&self, scales: StaticScales) -> Option<StaticBounds> {
        let sad = self.static_limits(scales.sad)?;
        let band = scales.frequencies.and_then(|threshold| {
            let reject = self.static_limits([EARLY_REJECT_SCALE; 2])?;
            let dead_zones = self.backend.dead_zones()?;
            Some((reject, dead_zones.map(|zone| threshold * zone)))
        });
        Some(StaticBounds { sad, band })
    }

    /// The early test of superblock `sb`, before its partition plan (`frame`:
    /// its inter inputs, `None` where it is not offered at all: a key
    /// frame, a replayed superblock): starts the superblock's settled squares
    /// (`settled_squares.rs`) and settles the whole superblock as the skip
    /// it is accepted as. Returns whether it did. A superblock that is one
    /// leaf (H.264) is tested where it joins a skip run or is decided.
    ///
    /// Speed heuristic. What it skips: the partition plan (the planner
    /// reads a settled node as a leaf with nothing measured), the candidate
    /// ranking and the block coding (prediction, transform, quantisation)
    /// of a superblock whose residual at its skip candidate is within the
    /// early bounds. Why it is safe: the bounds are a multiple of the
    /// codec's dead zones fitted offline on the J a skip loses against the
    /// full decision (`tools/dev/fit_gate.py --decision static --unit
    /// superblock`). Measured effect: docs/handoff/fast-analysis.md, "The
    /// early test before the plan".
    pub(super) fn settle_superblock(
        &mut self,
        sb: &Block,
        frame: Option<&FrameInputs<'_>>,
        (source, reference, recon): (&Source<'_>, &Picture, &mut Picture),
    ) -> bool {
        self.early_static.begin_superblock();
        self.settled.begin(*sb);
        let Some(frame) = frame else {
            return false;
        };
        let walked = self.window.is_some()
            || self.random.is_some()
            || self.spatial.is_some()
            || self.transplant.is_some()
            || self.repeating;
        if self.frame_decision_params.early_skip <= 0.
            || walked
            || !self.backend.takes_static_skips()
            || sb.log2_size() <= self.backend.min_block_log2()
            || !sb.is_inside(self.layer.coded_width, self.layer.coded_height)
        {
            return false;
        }
        let static_block = frame.pre.is_some_and(|pre| is_static::<B>(pre, sb));
        if !self.may_offer_static(sb, static_block, true) {
            return false;
        }
        let pictures = (source, reference, Some(recon));
        if let Some(skip) = self.static_skip_test(sb, frame, pictures, (static_block, 0)) {
            self.settled.settle(sb, skip);
            true
        } else {
            self.early_static.declined = Some(*sb);
            false
        }
    }

    /// The skip test of `node` at `vector`, a candidate that is not a
    /// whole-sample copy: the codec predicts it into `recon` and the same
    /// bounds are tested there, luma first; chroma is predicted and tested
    /// only where luma passes (most blocks that fail, fail in luma, and
    /// the two chroma interpolations are about a third of a prediction).
    /// `None` where the codec does not predict here.
    fn predicted_within(
        &mut self,
        node: &Block,
        candidate: &SkipCandidate,
        (source, reference): (&Source<'_>, &Picture),
        recon: &mut Picture,
        bounds: StaticBounds,
    ) -> Option<bool> {
        for planes in [SkipPlanes::Luma, SkipPlanes::Chroma] {
            let vector = candidate.vector;
            if !self
                .backend
                .predict_at(node, vector, reference, planes, recon)
            {
                return None;
            }
            let predicted = (source, &*recon);
            // The search found a better vector: declined without the
            // plane's own test.
            if planes == SkipPlanes::Luma
                && self.found_better(node, predicted, Displacement::ZERO, candidate.found_sad)?
            {
                return Some(false);
            }
            let dsp = &self.dsp;
            let within = match bounds.band {
                Some((_, dead_zones)) => {
                    let at = Displacement::ZERO;
                    static_test::frequencies_within(
                        dsp, node, source, recon, at, planes, dead_zones,
                    )
                }
                None => static_test::planes_within(dsp, node, source, recon, planes, bounds.sad),
            };
            if !within? {
                return Some(false);
            }
        }
        Some(true)
    }

    /// Whether the analysis search found a better match for `node` than
    /// its skip candidate: the candidate's luma SAD (against `prediction`
    /// at `at`) is over the search's at its own vector (`found_sad`;
    /// `None`, a zero candidate: not asked). `None` where the SAD cannot
    /// be measured.
    ///
    /// Speed heuristic, a reject. What it skips: the rest of the skip test
    /// (and the skip) of a moving candidate. Why it is safe: it only sends
    /// blocks to the full decision. Measured (offline replay, HEVC faster,
    /// 13 clips, 2026-12-03, candidates gated by the analysis vector
    /// alone against this reject added): J lost on a pan clip 1.31 % ->
    /// 0.17 % for 44.5 % -> 26.3 % of the area skipped early, a crowd
    /// clip 0.35 % -> 0.08 % for 37.8 % -> 32.8 %; with a margin of 10 %
    /// in the candidate's favour 0.48 % and 0.16 %. One SAD of the block.
    fn found_better(
        &self,
        node: &Block,
        (source, prediction): (&Source<'_>, &Picture),
        at: Displacement,
        found_sad: Option<u32>,
    ) -> Option<bool> {
        let Some(found) = found_sad else {
            return Some(false);
        };
        Some(static_test::luma_sad(&self.dsp, node, source, prediction, at)? > found)
    }

    /// Whether `node`'s residual at displacement `at` is within `bounds`.
    /// Without a band: its 4x4 SADs within the SAD bounds
    /// ([`Self::sads_within`]). With one: its low frequencies within the
    /// dead zones (`static_test::frequencies_within`), luma then chroma.
    /// `None` where the pictures do not hold the block.
    ///
    /// Speed heuristic (the early test's two free levels, where the analysis
    /// measured the zero vector against the picture the block predicts
    /// from). What it skips: every sample of a block with a luma cell
    /// over four 4x4 bounds at the reject scale, and the luma frequencies
    /// of a block whose luma cells are all within the accept gate. Why it
    /// is safe, measured (offline replay of the records, 13 clips, HEVC
    /// faster, AV1 veryfast and H.264 veryfast, 2026-12-03, against 4x4
    /// SADs first and the frequencies only over them): the reject at scale
    /// 3 moves the accepted area by under 0.05 points of the picture on
    /// every clip (at scale 2 by up to 1.7); with the gate the accepted
    /// area differs from the frequencies alone by at most 0.3 points and
    /// the J lost by at most 0.008 points; and the frequencies without the
    /// 4x4 SADs in front lose no more J on 33 of the 39 clip and codec
    /// pairs (at most +0.010 points on the rest) for at most 1.4 points
    /// less area, without the 4x4 SAD rows (1.06 M instructions of a HEVC
    /// frame against the frequencies' 0.45 M).
    fn samples_within(
        &self,
        node: &Block,
        frame: &FrameInputs<'_>,
        (source, reference): (&Source<'_>, &Picture),
        at: Displacement,
        bounds: StaticBounds,
    ) -> Option<bool> {
        let Some((reject, dead_zones)) = bounds.band else {
            return self.sads_within(node, frame, (source, reference), at, bounds.sad);
        };
        // The pre-analysis measured the zero vector.
        let worst = Self::worst_analysis_cell(frame, node).filter(|_| at.is_zero());
        if worst.is_some_and(|worst| static_test::cell_rejects(worst, reject[0])) {
            return Some(false);
        }
        let luma_known = worst.is_some_and(|worst| static_test::cell_accepts(worst, bounds.sad[0]));
        let within = |planes| {
            let dsp = &self.dsp;
            static_test::frequencies_within(dsp, node, source, reference, at, planes, dead_zones)
        };
        Some((luma_known || within(SkipPlanes::Luma)?) && within(SkipPlanes::Chroma)?)
    }

    /// Whether `node`'s 4x4 SADs at the zero vector are within `limits`
    /// (`static_test::within_limits`); `None` where the pictures do not
    /// hold the block.
    ///
    /// Where the analysis measured the reference the block predicts from,
    /// on every row, its 8x8 SADs settle most blocks before a sample is
    /// read (`static_test::luma_implied`): a cell over four 4x4 bounds
    /// fails the test (exact), and cells all within the accept gate pass
    /// its luma half, leaving the chroma cells' SADs; only blocks between
    /// the two run the 4x4 test.
    fn sads_within(
        &self,
        node: &Block,
        frame: &FrameInputs<'_>,
        (source, reference): (&Source<'_>, &Picture),
        at: Displacement,
        limits: [u32; 3],
    ) -> Option<bool> {
        let test = || static_test::within_limits(&self.dsp, node, source, reference, at, limits);
        // The pre-analysis measured the zero vector.
        let implied = Self::worst_analysis_cell(frame, node)
            .filter(|_| at.is_zero())
            .and_then(|worst| static_test::luma_implied(worst, limits[0]));
        match implied {
            Some(false) => Some(false),
            Some(true) => {
                // Residual: the chroma cells' SADs, where the analysis
                // measured them (it measured this reference: the luma
                // verdict above is from its cells).
                let stored = frame
                    .pre
                    .and_then(|pre| pre.residual().chroma_cells())
                    .and_then(|cells| {
                        static_test::stored_chroma_cells_implied(node, cells, limits)
                    });
                stored
                    .unwrap_or_else(|| {
                        static_test::chroma_cells_implied(
                            &self.dsp, node, source, reference, at, limits,
                        )
                    })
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
        let first = (
            node.x >> PRE_ANALYSIS_BLOCK_LOG2,
            node.y >> PRE_ANALYSIS_BLOCK_LOG2,
        );
        let extent = (
            node.width() >> PRE_ANALYSIS_BLOCK_LOG2,
            node.height() >> PRE_ANALYSIS_BLOCK_LOG2,
        );
        // Residual: the worst zero-vector SAD of the node's blocks.
        pre.residual().worst_zero_sad(first, extent)
    }

    /// Count an accepted static skip of `node` that `test` found within the
    /// camera's noise, for rate control's skip-aware budget.
    pub(super) fn note_noise_skip(&mut self, node: &Block, test: AcceptedSkip) {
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
        // The static skip codes no residual: the block carries its reference.
        let step = self.sample_step(self.frame_quantizer);
        self.note_coded_block(CodedBlock::new(
            (node.x, node.y),
            leaf_extent::<B>(node),
            (skip == Mv::ZERO, step),
            Some(Carry {
                mv: (skip.x, skip.y),
                from: CarrySource::Primary,
                share: 1.,
            }),
        ));
    }
}

/// Whether the analysis vector `found` (whole samples) is the candidate
/// `vector` to within a sample in each direction.
fn within_a_sample(found: Mv, vector: Mv) -> bool {
    let near = |a: i16, b: i16| (i32::from(a) - i32::from(b)).abs() <= MV_UNITS_PER_SAMPLE;
    near(found.x, vector.x) && near(found.y, vector.y)
}
