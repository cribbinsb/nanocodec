//! The per-frame analysis pipeline: ingest, pyramid, pre-analysis, seed and
//! coarse motion, global motion, fine motion, aggregation.
//!
//! [`Analyzer`] keeps everything carried between frames (the previous
//! source frame and its pyramid, the previous motion fields, the noise
//! level), so callers just feed frames in order.

use nc_common::{Picture, PlaneIndex, Result};
use nc_dsp::Dsp;

use crate::aggregate::{AggregatedField, aggregate};
use crate::global::{self, GlobalMotion};
use crate::grid::Grid;
use crate::motion::{
    COARSE_SCALE, FINE_LIMIT, MotionBlock, coarse_search, full_res_search, seed_search,
};
use crate::preanalysis::{self, PreAnalysis};
use crate::pyramid::Pyramid;

/// Luma border of the internal frame copies: the fine search reach plus the
/// largest aggregated block.
const LUMA_BORDER: usize = FINE_LIMIT as usize + 64;

/// SAD per sample above which a block counts as unexplained by motion, for
/// the scene-cut score. Provisional.
const SCENE_CUT_SAD_PER_PIXEL: u32 = 12;

/// A stage of the pipeline, for optional timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    /// Copying the input into padded internal buffers.
    Ingest,
    /// Building the half/quarter resolution levels.
    Pyramid,
    /// Per-block statistics and static detection.
    PreAnalysis,
    /// Eighth-resolution exhaustive motion search.
    SeedMotion,
    /// Quarter-resolution motion search.
    CoarseMotion,
    /// Fitting the camera motion model.
    GlobalMotion,
    /// Full-resolution 16x16 and 8x8 motion search.
    FullResMotion,
    /// 32/64 cost aggregation.
    Aggregation,
}

impl Stage {
    /// Every stage, in pipeline order.
    pub const ALL: [Stage; 8] = [
        Stage::Ingest,
        Stage::Pyramid,
        Stage::PreAnalysis,
        Stage::SeedMotion,
        Stage::CoarseMotion,
        Stage::GlobalMotion,
        Stage::FullResMotion,
        Stage::Aggregation,
    ];
}

/// Receives stage boundaries. The library itself never reads a clock (wasm32
/// has none), so timing is the caller's business.
pub trait StageTimer {
    /// `stage` is about to run.
    fn begin(&mut self, stage: Stage);
    /// `stage` has finished.
    fn end(&mut self, stage: Stage);
}

/// A timer that records nothing.
#[derive(Debug, Default)]
pub struct NoTimer;

impl StageTimer for NoTimer {
    fn begin(&mut self, _: Stage) {}
    fn end(&mut self, _: Stage) {}
}

/// Motion results for a frame that has a predecessor.
#[derive(Debug, Clone, PartialEq)]
pub struct MotionAnalysis {
    /// Quarter-resolution field (vectors in quarter-resolution samples).
    pub coarse: Grid<MotionBlock>,
    /// Full-resolution 8x8 field (vectors in luma samples).
    pub fine: Grid<MotionBlock>,
    /// 16x16 (from the full-resolution search), 32x32 and 64x64 levels.
    pub aggregated: [AggregatedField; 3],
    /// Camera motion model.
    pub global: GlobalMotion,
    /// Fraction of 8x8 blocks that motion does not explain (high SAD even
    /// at the best vector): near 1 at a scene cut.
    pub scene_cut_score: f32,
}

/// Everything known about one source frame.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameAnalysis {
    /// Per-block statistics.
    pub pre: PreAnalysis,
    /// Motion against the previous frame (`None` for the first frame).
    pub motion: Option<MotionAnalysis>,
}

/// Runs the analysis pipeline over a sequence of frames.
#[derive(Debug)]
pub struct Analyzer {
    dsp: Dsp,
    cur: Picture,
    prev: Picture,
    cur_pyramid: Pyramid,
    prev_pyramid: Pyramid,
    frames_seen: u64,
    last: Option<FrameAnalysis>,
}

impl Analyzer {
    /// An analyzer for `width` x `height` frames.
    ///
    /// # Errors
    ///
    /// If the dimensions are invalid for a picture or too small for the
    /// pyramid.
    pub fn new(width: usize, height: usize, dsp: Dsp) -> Result<Self> {
        Ok(Self {
            dsp,
            cur: Picture::new(width, height, LUMA_BORDER)?,
            prev: Picture::new(width, height, LUMA_BORDER)?,
            cur_pyramid: Pyramid::new(width, height)?,
            prev_pyramid: Pyramid::new(width, height)?,
            frames_seen: 0,
            last: None,
        })
    }

    /// Analyse the next frame.
    pub fn analyze(&mut self, input: &Picture) -> &FrameAnalysis {
        self.analyze_timed(input, &mut NoTimer)
    }

    /// [`Analyzer::analyze`], reporting stage boundaries to `timer`.
    ///
    /// # Panics
    ///
    /// If `input` is not the size this analyzer was created for.
    pub fn analyze_timed(
        &mut self,
        input: &Picture,
        timer: &mut impl StageTimer,
    ) -> &FrameAnalysis {
        assert_eq!(
            (input.width(), input.height()),
            (self.cur.width(), self.cur.height()),
            "frame size changed"
        );
        std::mem::swap(&mut self.cur, &mut self.prev);
        std::mem::swap(&mut self.cur_pyramid, &mut self.prev_pyramid);
        let has_prev = self.frames_seen > 0;
        self.frames_seen += 1;

        timed(timer, Stage::Ingest, || {
            for plane in PlaneIndex::ALL {
                self.cur
                    .plane_mut(plane)
                    .view_mut()
                    .copy_from(&input.plane(plane).view());
            }
            self.cur.extend_borders();
        });
        let (dsp, cur) = (&self.dsp, &self.cur);
        timed(timer, Stage::Pyramid, || {
            self.cur_pyramid.build(dsp, cur.plane(PlaneIndex::Y));
        });

        let prev = has_prev.then_some(&self.prev);
        let last = self.last.take();
        let noise_hint = last.as_ref().map_or(0.0, |l| l.pre.noise_sigma);
        let pre = timed(timer, Stage::PreAnalysis, || {
            preanalysis::analyze(dsp, cur, prev, noise_hint)
        });

        let motion = prev.map(|prev| {
            let last_motion = last.as_ref().and_then(|l| l.motion.as_ref());
            let (cur_luma, prev_luma) = (cur.plane(PlaneIndex::Y), prev.plane(PlaneIndex::Y));
            let previous_global = last_motion.map_or(GlobalMotion::NONE, |m| m.global);
            let hint = previous_global.mv_at(cur.width() as f32 / 2.0, cur.height() as f32 / 2.0);
            let seed = timed(timer, Stage::SeedMotion, || {
                seed_search(dsp, self.cur_pyramid.eighth(), self.prev_pyramid.eighth())
            });
            let coarse = timed(timer, Stage::CoarseMotion, || {
                coarse_search(
                    dsp,
                    self.cur_pyramid.quarter(),
                    self.prev_pyramid.quarter(),
                    &seed,
                    last_motion.map(|m| &m.coarse),
                    // Quarter-resolution units, rounded towards zero.
                    crate::mv::Mv::new(hint.x / COARSE_SCALE, hint.y / COARSE_SCALE),
                )
            });
            let global = timed(timer, Stage::GlobalMotion, || {
                global::fit(&coarse, &pre.blocks, cur.width(), cur.height())
            });
            let full = timed(timer, Stage::FullResMotion, || {
                full_res_search(
                    dsp,
                    cur_luma,
                    prev_luma,
                    &pre,
                    &coarse,
                    last_motion.map(|m| &m.aggregated[0]),
                    &global,
                )
            });
            let [level_32, level_64] = timed(timer, Stage::Aggregation, || {
                aggregate(dsp, cur_luma, prev_luma, &full.field_16x16)
            });
            let fine = full.field_8x8;
            let aggregated = [full.field_16x16, level_32, level_64];
            let unexplained = fine
                .cells()
                .iter()
                .filter(|b| b.sad > SCENE_CUT_SAD_PER_PIXEL * 64)
                .count();
            MotionAnalysis {
                scene_cut_score: unexplained as f32 / fine.cells().len() as f32,
                coarse,
                fine,
                aggregated,
                global,
            }
        });
        self.last.insert(FrameAnalysis { pre, motion })
    }
}

fn timed<T>(timer: &mut impl StageTimer, stage: Stage, f: impl FnOnce() -> T) -> T {
    timer.begin(stage);
    let result = f();
    timer.end(stage);
    result
}
