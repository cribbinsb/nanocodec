//! The per-frame analysis pipeline: ingest, pyramid, pre-analysis, motion
//! search (zero-vector gates, quarter-resolution HME, full-pel window),
//! global motion, noise.
//!
//! [`Analyzer`] keeps everything carried between frames (the previous
//! source frame and its pyramid, the previous motion fields, the noise
//! level), so callers just feed frames in order.

use nc_common::{Picture, PlaneIndex, Result};
use nc_dsp::Dsp;

use crate::effort::MotionEffort;
use crate::global::{self, GlobalMotion};
use crate::grid::Grid;
use crate::motion::{
    self, AggregatedField, FINE_LIMIT, MotionBlock, MotionInputs, SB, SbStats, SearchConfig,
};
use crate::mv::Mv;
use crate::noise;
use crate::preanalysis::{self, PreAnalysis};
use crate::pyramid::Pyramid;

/// Luma border of the internal frame copies: the fine search reach plus the
/// largest aggregated block.
const LUMA_BORDER: usize = FINE_LIMIT as usize + SB;

/// A stage of the pipeline, for optional timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    /// Copying the input into padded internal buffers (unless it was
    /// written there directly) and filling their borders.
    Ingest,
    /// Building the half/quarter resolution levels.
    Pyramid,
    /// Per-block statistics and static detection.
    PreAnalysis,
    /// Zero-vector gates, quarter-resolution HME and full-pel search.
    Motion,
    /// Fitting the camera motion model.
    GlobalMotion,
}

impl Stage {
    /// Every stage, in pipeline order.
    pub const ALL: [Stage; 5] = [
        Stage::Ingest,
        Stage::Pyramid,
        Stage::PreAnalysis,
        Stage::Motion,
        Stage::GlobalMotion,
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
    /// Per-superblock statistics (zz SAD, search path, `me_dist`, 8x8 cost
    /// variance).
    pub sb: Grid<SbStats>,
    /// Per-superblock HME vector (luma samples).
    pub hme: Grid<Mv>,
    /// 8x8 field (vectors in luma samples).
    pub fine: Grid<MotionBlock>,
    /// 16x16, 32x32 and 64x64 fields.
    pub aggregated: [AggregatedField; 3],
    /// Camera motion model.
    pub global: GlobalMotion,
    /// How much searching this frame took.
    pub effort: MotionEffort,
}

/// Everything known about one source frame.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameAnalysis {
    /// Per-block statistics.
    pub pre: PreAnalysis,
    /// Motion against the previous frame (`None` for the first frame).
    pub motion: Option<MotionAnalysis>,
    /// Running estimate of the sensor-noise sigma after this frame, in luma
    /// sample units (see `noise`). Already-compressed sources read close to
    /// zero.
    pub noise_sigma: f32,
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
    search: SearchConfig,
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
            search: SearchConfig::default(),
        })
    }

    /// Set how much the motion search does (default: SVT M12's search).
    /// Out-of-range window sizes are clamped.
    pub fn set_search_config(&mut self, config: SearchConfig) {
        self.search = config.clamped();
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
            (self.prev.width(), self.prev.height()),
            "frame size changed"
        );
        timed(timer, Stage::Ingest, || {
            for plane in PlaneIndex::ALL {
                self.prev
                    .plane_mut(plane)
                    .view_mut()
                    .copy_from(&input.plane(plane).view());
            }
        });
        self.analyze_written_timed(timer)
    }

    /// The buffer the next frame can be written into directly (its visible
    /// area), saving [`Analyzer::analyze`]'s copy; then call
    /// [`Analyzer::analyze_written`]. Its border is the analyzer's business.
    pub fn next_frame_mut(&mut self) -> &mut Picture {
        // `prev` is the oldest buffer: it becomes `cur` at the next swap.
        &mut self.prev
    }

    /// The most recently analysed frame (its border extended).
    #[must_use]
    pub fn frame(&self) -> &Picture {
        &self.cur
    }

    /// The analysis of the most recently analysed frame, if any.
    #[must_use]
    pub fn analysis(&self) -> Option<&FrameAnalysis> {
        self.last.as_ref()
    }

    /// Analyse the frame written into [`Analyzer::next_frame_mut`].
    pub fn analyze_written(&mut self) -> &FrameAnalysis {
        self.analyze_written_timed(&mut NoTimer)
    }

    /// [`Analyzer::analyze_written`], reporting stage boundaries to `timer`.
    pub fn analyze_written_timed(&mut self, timer: &mut impl StageTimer) -> &FrameAnalysis {
        std::mem::swap(&mut self.cur, &mut self.prev);
        std::mem::swap(&mut self.cur_pyramid, &mut self.prev_pyramid);
        let has_prev = self.frames_seen > 0;
        self.frames_seen += 1;

        timed(timer, Stage::Ingest, || self.cur.extend_borders());
        let (dsp, cur) = (&self.dsp, &self.cur);
        timed(timer, Stage::Pyramid, || {
            self.cur_pyramid.build(dsp, cur.plane(PlaneIndex::Y));
        });

        let prev = has_prev.then_some(&self.prev);
        let last = self.last.take();
        let noise_hint = last.as_ref().map_or(0.0, |l| l.noise_sigma);
        let pre = timed(timer, Stage::PreAnalysis, || {
            preanalysis::analyze(dsp, cur, prev, noise_hint)
        });

        let motion = prev.map(|prev| {
            let last_motion = last.as_ref().and_then(|l| l.motion.as_ref());
            let inputs = MotionInputs {
                cur: cur.plane(PlaneIndex::Y),
                prev: prev.plane(PlaneIndex::Y),
                cur_quarter: self.cur_pyramid.quarter(),
                prev_quarter: self.prev_pyramid.quarter(),
                cur_half: self.cur_pyramid.half(),
                prev_half: self.prev_pyramid.half(),
                pre: &pre,
                last_hme: last_motion.map(|m| &m.hme),
                last_32x32: last_motion.map(|m| &m.aggregated[1]),
                last_16x16: last_motion.map(|m| &m.aggregated[0]),
                last_global: last_motion.map_or(GlobalMotion::NONE, |m| m.global),
                config: self.search,
            };
            let mut effort = MotionEffort::default();
            let fields = timed(timer, Stage::Motion, || {
                motion::search(dsp, &inputs, &mut effort)
            });
            let global = timed(timer, Stage::GlobalMotion, || {
                global::fit(
                    &fields.aggregated[2],
                    &pre.blocks,
                    cur.width(),
                    cur.height(),
                )
            });
            MotionAnalysis {
                sb: fields.sb,
                hme: fields.hme,
                fine: fields.field_8x8,
                aggregated: fields.aggregated,
                global,
                effort,
            }
        });
        let noise_sigma = match &motion {
            Some(m) => noise::update(noise_hint, &pre.blocks, &m.fine),
            None => noise::first_frame(&pre.blocks),
        };
        self.last.insert(FrameAnalysis {
            pre,
            motion,
            noise_sigma,
        })
    }
}

fn timed<T>(timer: &mut impl StageTimer, stage: Stage, f: impl FnOnce() -> T) -> T {
    timer.begin(stage);
    let result = f();
    timer.end(stage);
    result
}
