//! The per-frame analysis pipeline: ingest, pyramid, pre-analysis, motion
//! search (zero-vector gates, quarter-resolution HME, full-pel window),
//! global motion, noise, stillness.
//!
//! [`Analyzer`] keeps everything carried between frames (the source-built
//! levels of each reference slot, the previous motion fields, the noise
//! level), so callers just feed frames in order, naming each frame's
//! reference ([`FrameLink`]; the previous frame by default).
//!
//! Every frame is analysed against two pictures. Pre-analysis' zero-vector
//! SADs and the full-pel motion search read the encoder's RECONSTRUCTION in
//! the reference slot, so they are measured on what the encoder predicts
//! from (a low-delay, single threaded encoder has it before the next frame
//! is analysed). The scene's own change (`scene_change.rs`: the static
//! flags, the noise estimates, the frame-level readers) and the level
//! searches read the 2x2-mean levels of the reference's SOURCE, which hold
//! no coding error: each frame's pre-analysis fills its half level from its
//! input, and a coded frame leaves its levels in the slots it refreshes
//! (`SlotLevels`). No source picture is kept.

use core::ops::Range;

use nc_common::{Picture, PlaneIndex, Result, SourceFetch};
use nc_dsp::Dsp;
use nc_dsp::resample::resample_plane;

use crate::global::{self, GlobalMotion};
use crate::grid::Grid;
use crate::link::{self, DistanceRatio, FrameLink, MAX_REFERENCE_SLOTS, SlotMask};
use crate::motion::{AggregatedField, SB, SearchConfig, SeedField};
pub use crate::motion_analysis::{MotionAnalysis, SceneBlocks};
use crate::mv::Mv;
use crate::noise;
use crate::preanalysis::{self, PreAnalysis};
use crate::pyramid::Pyramid;
use crate::source_match::{PhaseLevels, SceneMatching};
use crate::still::{StillConfig, StillMap, StillTracker};

mod frame_motion;
mod pre_rows;
mod scene_matches;
#[cfg(test)]
mod tests;
use frame_motion::search_frame_motion;
use pre_rows::{PendingPre, PreState, RowMotion};

/// Luma border of the internal frame copies: one SB, which an SB overhanging
/// the picture's right or bottom edge reads. Search candidates reaching
/// further out (up to `FINE_LIMIT`) are gathered (`motion::Level::gathered`).
const LUMA_BORDER: usize = SB;

/// Chroma border of the analysed pictures: only pre-analysis reads chroma,
/// in 8x8 chroma blocks covering the plane, whose last row and column reach
/// at most 7 samples past it. (Half the luma border, the [`Picture::new`]
/// default, made the border extension write ~0.5 MB more per 720p frame.)
const CHROMA_BORDER: usize = 8;

/// Input buffers: the one the next input is written into and the last
/// analysed frame's, which the encoder reads while it codes
/// ([`Analyzer::frame`]).
const INPUT_FRAMES: usize = 2;

/// The encoder's picture in each reference slot (`None` past the slots in
/// use), which every frame is matched against. A picture may be larger
/// than the analysed size (coded at a padded size); its borders must be
/// extended, at least the luma border an SB overhanging the picture's edge
/// reads (`SB`) and one chroma block.
pub type ReferencePictures<'a> = [Option<&'a Picture>; MAX_REFERENCE_SLOTS];

/// No reference pictures: such a frame is analysed without a reference.
pub const NO_REFERENCE_PICTURES: ReferencePictures<'static> = [None; MAX_REFERENCE_SLOTS];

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

/// Everything known about one input frame.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameAnalysis {
    /// Per-block statistics.
    pub(crate) pre: PreAnalysis,
    /// Motion against the reference frame (`None` when there is none yet).
    pub(crate) motion: Option<MotionAnalysis>,
    /// Running estimate of the sensor-noise sigma after this frame, in luma
    /// sample units (see `noise`). Already-compressed sources read close to
    /// zero.
    pub(crate) noise_sigma: f32,
    /// Blocks that are reliably static (see `still`): static for several
    /// frames, with a static neighbourhood.
    pub(crate) still: StillMap,
    /// Whether this input repeats the previous input frame (whatever the
    /// reference), when detected ([`Analyzer::set_repeat_detection`]).
    pub repeat: Option<bool>,
    /// The reference slot whose reconstruction `pre`'s SADs and `motion`
    /// were measured against (`None` without a reference). A consumer
    /// reusing them as measurements of its own prediction checks that it
    /// predicts from this slot's picture.
    pub(crate) reconstruction_slot: Option<usize>,
}

/// One input frame: full-resolution picture and its levels.
#[derive(Debug)]
struct InputFrame {
    picture: Picture,
    /// `picture`'s levels: the half level filled by pre-analysis, the
    /// quarter level built where a search or a later frame needs it.
    pyramid: Pyramid,
}

impl InputFrame {
    fn new(width: usize, height: usize) -> Result<Self> {
        Ok(Self {
            picture: Picture::with_borders(width, height, LUMA_BORDER, CHROMA_BORDER)?,
            pyramid: Pyramid::new(width, height)?,
        })
    }
}

/// The half/quarter levels of the SOURCE of the frame each reference slot
/// holds: a coded frame's own levels, filled from its input, move here when
/// its reconstruction refreshes a slot. Nothing here is ever built from a
/// reconstruction.
#[derive(Debug)]
struct SlotLevels {
    /// One per slot, plus one for the next refresh.
    pyramids: Vec<Pyramid>,
    /// The levels of the frame each slot holds (`None` until a coded frame
    /// refreshes the slot).
    slots: [Option<usize>; MAX_REFERENCE_SLOTS],
    /// The analysed frame (its serial) each pyramid belongs to.
    frames: Vec<u64>,
}

impl SlotLevels {
    fn new(width: usize, height: usize, slots: usize) -> Result<Self> {
        let pyramids = (0..=slots)
            .map(|_| Pyramid::new(width, height))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            frames: vec![0; pyramids.len()],
            pyramids,
            slots: [None; MAX_REFERENCE_SLOTS],
        })
    }

    /// Frame `frame`, whose levels are `levels`, now fills every slot in
    /// `refresh`: its levels move here (the pyramid handed back in
    /// `levels` is stale). A second refresh by the same frame (a scene cut
    /// widening its mask) names the levels already here.
    fn refresh(&mut self, refresh: SlotMask, frame: u64, levels: &mut Pyramid) {
        if refresh.is_empty() {
            return;
        }
        let held = |levels: &Self, i: usize| levels.slots.contains(&Some(i));
        let already = (0..self.pyramids.len()).find(|&i| held(self, i) && self.frames[i] == frame);
        let index = already.unwrap_or_else(|| {
            let free = (0..self.pyramids.len())
                .find(|&i| !held(self, i))
                .expect("one pyramid more than slots, so one is always free");
            std::mem::swap(&mut self.pyramids[free], levels);
            levels.invalidate();
            self.frames[free] = frame;
            free
        });
        // Slots past the ones in use are never read (a key's mask names
        // them all).
        let slot_count = self.pyramids.len() - 1;
        for (slot, held) in self.slots.iter_mut().enumerate().take(slot_count) {
            if refresh.contains(slot) {
                *held = Some(index);
            }
        }
    }

    /// The levels of the frame `slot` holds, where they hold its source's
    /// half level: the one test of whether a slot can be matched against.
    fn of(&self, slot: usize) -> Option<&Pyramid> {
        let levels = &self.pyramids[self.slots[slot]?];
        levels.holds_half().then_some(levels)
    }

    /// Make `slot`'s levels ready for a search: the quarter level built
    /// from the half level if its frame did not build it, and the half
    /// level's border when `half_border`.
    fn ensure_searchable(&mut self, dsp: &Dsp, slot: usize, half_border: bool) {
        let Some(index) = self.slots[slot] else {
            return;
        };
        let pyramid = &mut self.pyramids[index];
        if !pyramid.holds_half() {
            return;
        }
        pyramid.build_quarter(dsp);
        if half_border {
            pyramid.ensure_half_border();
        }
    }

    /// These levels resampled for `width` x `height` frames: each slot's
    /// source half level resampled once (`nc_dsp::resample`), as the
    /// encoder resamples its reconstructions, so the first frame at the new
    /// size is matched source against source like any other.
    fn resized(&self, width: usize, height: usize) -> Result<Self> {
        let mut levels = Self::new(width, height, self.pyramids.len() - 1)?;
        levels.slots = self.slots;
        levels.frames.clone_from(&self.frames);
        for (old, new) in self.pyramids.iter().zip(&mut levels.pyramids) {
            if old.holds_half() {
                resample_plane(&old.half().view(), &mut new.half_to_fill().view_mut());
            }
        }
        Ok(levels)
    }
}

/// Runs the analysis pipeline over a sequence of frames.
#[derive(Debug)]
pub struct Analyzer {
    dsp: Dsp,
    /// The frame being analysed and the one before ([`INPUT_FRAMES`]).
    frames: Vec<InputFrame>,
    /// The source-built levels of the frame each reference slot holds.
    levels: SlotLevels,
    /// Reference slots served (1 to [`MAX_REFERENCE_SLOTS`]).
    slots_kept: usize,
    /// Frames analysed so far: the serial of the most recent one.
    serial: u64,
    /// The frame the next input is written into; no slot holds it.
    next: usize,
    /// The most recently analysed frame.
    current: usize,
    last: Option<FrameAnalysis>,
    /// Reference distance the last frame's motion was measured over.
    last_distance: u32,
    search: SearchConfig,
    still: StillTracker,
    still_config: StillConfig,
    /// Detect [`FrameAnalysis::repeat`].
    detect_repeats: bool,
    /// [`Analyzer::set_scene_matches`].
    scene_matches: SceneMatching,
    /// The scene matches' scratch (`source_match.rs`).
    phase_levels: PhaseLevels,
    /// Whether pre-analysis marks its luma rows ([`Analyzer::set_row_marks`]).
    row_marks: bool,
    /// Normal inter frames receive external HME centres (`analyze_written_spatial`),
    /// so [`Analyzer::pre_analyze_next`] and frame 0 skip building pyramid levels.
    external_hme_seeded: bool,
    /// Pre-analysis of the written next frame, computed ahead of its
    /// analysis ([`Analyzer::pre_analyze_next`]), which reuses it.
    pending: Option<PendingPre>,
}

impl Analyzer {
    /// An analyzer for `width` x `height` frames serving one reference slot
    /// (a flat chain, [`FrameLink::PREVIOUS`]).
    ///
    /// # Errors
    ///
    /// If the dimensions are invalid for a picture or too small for the
    /// pyramid.
    pub fn new(width: usize, height: usize, dsp: Dsp) -> Result<Self> {
        Self::with_reference_slots(width, height, dsp, 1)
    }

    /// An analyzer keeping the source levels of `slots` reference frames (1 to
    /// [`MAX_REFERENCE_SLOTS`]).
    ///
    /// # Errors
    ///
    /// As [`Analyzer::new`].
    ///
    /// # Panics
    ///
    /// If `slots` is outside 1..=[`MAX_REFERENCE_SLOTS`].
    pub fn with_reference_slots(
        width: usize,
        height: usize,
        dsp: Dsp,
        slots: usize,
    ) -> Result<Self> {
        assert!(
            (1..=MAX_REFERENCE_SLOTS).contains(&slots),
            "unsupported reference slot count {slots}"
        );
        let frames = (0..INPUT_FRAMES)
            .map(|_| InputFrame::new(width, height))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            dsp,
            frames,
            levels: SlotLevels::new(width, height, slots)?,
            slots_kept: slots,
            serial: 0,
            scene_matches: SceneMatching::Off,
            phase_levels: PhaseLevels::default(),
            next: 0,
            current: 0,
            last: None,
            last_distance: 1,
            search: SearchConfig::default(),
            still: StillTracker::new(
                width.div_ceil(preanalysis::BLOCK),
                height.div_ceil(preanalysis::BLOCK),
            ),
            still_config: StillConfig::default(),
            detect_repeats: false,
            row_marks: false,
            external_hme_seeded: false,
            pending: None,
        })
    }

    /// Continue at `width` x `height`, for an encoder that changes its
    /// coded picture size without a key frame: the source half level of
    /// every reference slot and the most recent input are resampled to the
    /// new size (`nc_dsp::resample`, once per switch), so the next frame is
    /// matched against them as usual. The previous frame's vectors no
    /// longer seed the search, and the stillness history restarts; the
    /// noise estimate carries over.
    ///
    /// # Errors
    ///
    /// As [`Analyzer::new`].
    pub fn resize(&mut self, width: usize, height: usize) -> Result<()> {
        let mut frames = (0..self.frames.len())
            .map(|_| InputFrame::new(width, height))
            .collect::<Result<Vec<_>>>()?;
        self.levels = self.levels.resized(width, height)?;
        // The encoder still reads the last analysed input ([`Analyzer::frame`]).
        let (old, new) = (&self.frames[self.current], &mut frames[self.current]);
        for plane in PlaneIndex::ALL {
            resample_plane(
                &old.picture.plane(plane).view(),
                &mut new.picture.plane_mut(plane).view_mut(),
            );
        }
        new.picture.extend_borders();
        self.frames = frames;
        self.pending = None;
        if let Some(last) = self.last.as_mut() {
            last.motion = None;
        }
        self.still = StillTracker::new(
            width.div_ceil(preanalysis::BLOCK),
            height.div_ceil(preanalysis::BLOCK),
        );
        Ok(())
    }

    /// The reconstruction of the most recently analysed frame now fills
    /// every slot in `refresh` (the encoder's actual refreshes, a scene
    /// cut's included): the frame's own levels, filled from its input,
    /// become those slots', and the frames predicted from them measure the
    /// scene's change and search their levels against them.
    pub fn reconstruction_refreshed(&mut self, refresh: SlotMask) {
        let levels = &mut self.frames[self.current].pyramid;
        self.levels.refresh(refresh, self.serial, levels);
    }

    /// Set how much the motion search does (default: SVT M12's search).
    /// Out-of-range window sizes are clamped.
    pub fn set_search_config(&mut self, config: SearchConfig) {
        self.search = config.clamped();
    }

    /// Set how strict the stillness test is (default
    /// [`StillConfig::default`]).
    pub fn set_still_config(&mut self, config: StillConfig) {
        self.still_config = config;
    }

    /// Whether to detect repeated input frames ([`FrameAnalysis::repeat`];
    /// off by default: only the temporal-layer gate reads it).
    pub fn set_repeat_detection(&mut self, detect: bool) {
        self.detect_repeats = detect;
    }

    /// Whether pre-analysis marks the luma of its marked block rows
    /// ([`PreAnalysis::row_marks`]; off by default: only frame hold's exact
    /// repeat test reads them).
    pub fn set_row_marks(&mut self, enabled: bool) {
        self.row_marks = enabled;
    }

    /// Whether normal inter frames receive external HME centres
    /// ([`Analyzer::analyze_written_spatial`]), so [`Analyzer::pre_analyze_next`]
    /// and unreferenced initial frames skip building pyramid levels up front.
    pub fn set_external_hme_seeded(&mut self, seeded: bool) {
        self.external_hme_seeded = seeded;
    }

    /// [`FrameAnalysis::repeat`] of a frame with pre-analysis `pre`, the
    /// previous input's analysis being `last`.
    fn repeat_of(&self, pre: &PreAnalysis, last: Option<&FrameAnalysis>) -> Option<bool> {
        self.detect_repeats
            .then(|| last.is_some_and(|l| preanalysis::repeats(pre, &l.pre)))
    }

    /// Copy `input` into the next frame's buffer ([`Analyzer::next_frame_mut`]).
    ///
    /// # Panics
    ///
    /// If `input` is not the size this analyzer was created for.
    pub fn write_next(&mut self, input: &Picture) {
        let dsp = self.dsp;
        let next = self.next_frame_mut();
        assert_eq!(
            (input.width(), input.height()),
            (next.width(), next.height()),
            "frame size changed"
        );
        for plane in PlaneIndex::ALL {
            dsp.copy_plane(
                &input.plane(plane).view(),
                &mut next.plane_mut(plane).view_mut(),
            );
        }
    }

    /// The buffer the next frame can be written into directly (its visible
    /// area), saving [`Analyzer::write_next`]'s copy; then call
    /// [`Analyzer::analyze_written_against`]. Its border is the analyzer's
    /// business.
    pub fn next_frame_mut(&mut self) -> &mut Picture {
        self.begin_input();
        &mut self.frames[self.next].picture
    }

    /// A new input: any pre-analysis or levels of the one before are stale.
    /// [`Analyzer::next_frame_mut`] begins one; an input read from the
    /// caller's frame ([`Analyzer::analyze_source_against`]) is begun by
    /// this call instead.
    pub fn begin_input(&mut self) {
        self.pending = None;
        self.frames[self.next].pyramid.invalidate();
    }

    /// Pre-analyse the written next frame against the reference `link`
    /// names, before the rest of its analysis (frame hold decides from it
    /// whether to analyse and code the frame at all; [`Analyzer::next_pre`]).
    /// The frame's analysis against the same reference reuses it, so this
    /// costs nothing extra. It also fills the frame's half-resolution level
    /// (the scene's change is measured on it). `refs` are the encoder's
    /// reference pictures, the ones the frame's analysis will be given.
    pub fn pre_analyze_next_against(&mut self, link: FrameLink, refs: &ReferencePictures<'_>) {
        self.pre_analyze_next_while(link, refs, |_, _, _| true);
    }

    /// [`Analyzer::pre_analyze_next_against`] for a reader that may know its
    /// answer before every row is measured (frame hold, whose repeat test
    /// fails at the first changed block): after each strip of rows,
    /// `keep_going` sees the analysis so far, the last frame's, and the rows
    /// just measured, and the pass stops where it returns `false`. The
    /// frame's analysis then measures the rest (its search right behind it).
    /// Returns whether every row was measured with `keep_going` true; only
    /// then is [`Analyzer::next_pre`] the frame's.
    pub fn pre_analyze_next_while(
        &mut self,
        link: FrameLink,
        refs: &ReferencePictures<'_>,
        keep_going: impl FnMut(&PreAnalysis, Option<&PreAnalysis>, Range<usize>) -> bool,
    ) -> bool {
        self.pre_analyze_inner(None, link, refs, keep_going)
    }

    /// [`Analyzer::pre_analyze_next_while`] reading the current frame from
    /// `cur` instead of the analyzer's own buffer (zero-copy input).
    pub fn pre_analyze_source_while(
        &mut self,
        cur: &mut SourceFetch<'_>,
        link: FrameLink,
        refs: &ReferencePictures<'_>,
        keep_going: impl FnMut(&PreAnalysis, Option<&PreAnalysis>, Range<usize>) -> bool,
    ) -> bool {
        self.pre_analyze_inner(Some(cur), link, refs, keep_going)
    }

    fn pre_analyze_inner(
        &mut self,
        mut cur: Option<&mut SourceFetch<'_>>,
        link: FrameLink,
        refs: &ReferencePictures<'_>,
        mut keep_going: impl FnMut(&PreAnalysis, Option<&PreAnalysis>, Range<usize>) -> bool,
    ) -> bool {
        self.pending = None;
        let source_noise = self.last.as_ref().map_or(0.0, |l| l.noise_sigma);
        let slot = link.reference.slot;
        let mut run = self.start_pre(source_noise, cur.is_some(), &mut NoTimer);
        let rows = run.pass.rows();
        let mut kept = true;
        while run.pass.done() < rows {
            let before = run.pass.done();
            self.measure_pre(cur.as_deref_mut(), &mut run, (slot, refs), before + 1, None);
            kept = kept
                && keep_going(
                    run.pass.so_far(),
                    self.last.as_ref().map(|l| &l.pre),
                    before..run.pass.done(),
                );
            if !kept {
                self.pending = Some(PendingPre {
                    reference_slot: slot,
                    state: PreState::Measuring(Box::new(run)),
                });
                return false;
            }
        }
        let pre = run.pass.finish();
        self.pending = Some(PendingPre {
            reference_slot: slot,
            state: PreState::Done(Box::new(pre)),
        });
        kept
    }

    /// The written next frame's pre-analysis against the reference `link`
    /// names, its border extended: the one
    /// [`Analyzer::pre_analyze_next_against`] left (continued where frame
    /// hold stopped it), or measured now.
    ///
    /// With `motion` (`source_noise` is the last frame's noise estimate),
    /// the motion search runs superblock row by superblock row right behind
    /// the rows pre-analysis measures, and the current frame's levels are
    /// built band by band between them, while the rows they all read are in
    /// cache: pre-analysis, levels and search each read the same source and
    /// reference rows. The caller has built the reference's levels and the
    /// search must not read frame-level pre-analysis values
    /// ([`SearchConfig::reads_frame_preanalysis`]). The fields are exactly
    /// the separate passes' (each row reads only rows above it).
    fn next_frame_pre(
        &mut self,
        cur: Option<&mut SourceFetch<'_>>,
        link: FrameLink,
        refs: &ReferencePictures<'_>,
        (source_noise, motion): (f32, Option<&mut RowMotion<'_>>),
        timer: &mut impl StageTimer,
    ) -> PreAnalysis {
        let slot = link.reference.slot;
        let pending = self.pending.take();
        let mut run = match pending {
            Some(PendingPre {
                reference_slot,
                state,
            }) if reference_slot == slot => match state {
                PreState::Done(pre) => return *pre,
                PreState::Measuring(run) => *run,
            },
            _ => self.start_pre(source_noise, cur.is_some(), timer),
        };
        let rows = run.pass.rows();
        timed(timer, Stage::PreAnalysis, || {
            self.measure_pre(cur, &mut run, (slot, refs), rows, motion);
        });
        run.pass.finish()
    }

    /// Whether `slot` holds a reference to match against: the encoder's
    /// reconstruction and the levels of its source.
    fn has_reference(&self, slot: usize, refs: &ReferencePictures<'_>) -> bool {
        self.levels.of(slot).is_some() && refs[slot].is_some()
    }

    /// Whether a frame analysed against `link` centres its search on the
    /// previous frame's HME vectors instead of searching its own levels
    /// (`SearchConfig::hme_from_seed`), so builds no pyramid.
    fn reuses_hme_seeds(&self, link: FrameLink) -> bool {
        self.search.hme_from_seed
            && link.refresh == SlotMask::NONE
            && self.last.as_ref().is_some_and(|l| l.motion.is_some())
    }

    /// The written next frame's pre-analysis, after
    /// [`Analyzer::pre_analyze_next_against`].
    #[must_use]
    pub fn next_pre(&self) -> Option<&PreAnalysis> {
        match &self.pending.as_ref()?.state {
            PreState::Done(pre) => Some(pre),
            PreState::Measuring(_) => None,
        }
    }

    /// The most recently analysed frame (its border extended).
    #[must_use]
    pub fn frame(&self) -> &Picture {
        &self.frames[self.current].picture
    }

    /// Borrow the last analysed source and its independent analysis. The
    /// encoder may expose the source's existing border as coding samples
    /// while consuming the analysis of its original visible area.
    pub fn frame_and_analysis(&mut self) -> (&mut Picture, Option<&FrameAnalysis>) {
        (&mut self.frames[self.current].picture, self.last.as_ref())
    }

    /// The analysis of the most recently analysed frame, if any.
    #[must_use]
    pub fn analysis(&self) -> Option<&FrameAnalysis> {
        self.last.as_ref()
    }

    /// Analyse the frame written into [`Analyzer::next_frame_mut`] against
    /// the reference `link` names: `refs` are the encoder's reference
    /// pictures, which the frame is matched against (a frame whose slot
    /// holds no picture, or no levels yet, is analysed without a
    /// reference). Stage boundaries are reported to `timer`.
    ///
    /// # Panics
    ///
    /// If `link` names a slot this analyzer does not keep.
    pub fn analyze_written_against(
        &mut self,
        link: FrameLink,
        refs: &ReferencePictures<'_>,
        timer: &mut impl StageTimer,
    ) -> &FrameAnalysis {
        self.analyze_with(None, link, refs, None, true, timer)
    }

    /// [`Analyzer::analyze_written_against`] reading the current frame from
    /// `cur` instead of the analyzer's own buffer (zero-copy input).
    pub fn analyze_source_against(
        &mut self,
        cur: &mut SourceFetch<'_>,
        link: FrameLink,
        refs: &ReferencePictures<'_>,
        timer: &mut impl StageTimer,
    ) -> &FrameAnalysis {
        self.analyze_with(Some(cur), link, refs, None, true, timer)
    }

    /// Build missing HME pyramids (and half-resolution borders when level 1 is
    /// active) for `index` and its reference `slot`.
    fn ensure_hme_pyramids(
        &mut self,
        cur: Option<&mut SourceFetch<'_>>,
        index: usize,
        slot: usize,
        timer: &mut impl StageTimer,
    ) {
        self.ensure_reference_levels(slot, timer);
        self.ensure_frame_levels(cur, index, timer);
    }

    /// The source levels of the reference in `slot`, built and bordered for
    /// the search.
    fn ensure_reference_levels(&mut self, slot: usize, timer: &mut impl StageTimer) {
        let dsp = self.dsp;
        let half_border = self.search.hme_level1;
        timed(timer, Stage::Pyramid, || {
            self.levels.ensure_searchable(&dsp, slot, half_border);
        });
    }

    /// The levels of input frame `index`, built and bordered for the
    /// search.
    fn ensure_frame_levels(
        &mut self,
        cur: Option<&mut SourceFetch<'_>>,
        index: usize,
        timer: &mut impl StageTimer,
    ) {
        let dsp = self.dsp;
        let frame = &mut self.frames[index];
        if !frame.pyramid.is_built() {
            timed(timer, Stage::Pyramid, || {
                let (w, h) = (frame.picture.width(), frame.picture.height());
                if let Some(fetch) = cur {
                    frame
                        .pyramid
                        .build_view(&dsp, &fetch.fetch_luma(0..w, 0..h));
                } else {
                    let luma = frame.picture.plane(PlaneIndex::Y).view();
                    frame.pyramid.build_view(&dsp, &luma);
                }
            });
        }
        if self.search.hme_level1 {
            frame.pyramid.ensure_half_border();
        }
    }

    /// [`Analyzer::analyze_written_against`] with optional external per-SB HME
    /// centres (`external_hme`) and optional motion-search skip (`run_motion`).
    ///
    /// In exact 2:1 spatial SVC (`S_{k-1} -> S_k`), `S_{k-1}`'s 32x32 motion
    /// field (scaled by 2) is already a full-pel search at `S_k`'s half
    /// resolution, so `S_k` skips building its half/quarter pyramid levels and
    /// skips `hme` + `hme_level1`. When `run_motion` is `false` (key/repair
    /// enhancement frames coded solely from the upscaled lower layer), only
    /// pre-analysis and stillness run. If an unseeded motion search ever runs
    /// later (e.g. non-2:1 scaling or after a dropped/intra-only lower layer),
    /// any missing current or reference pyramid is built lazily on demand.
    ///
    /// Measured (svc-next merge review, 2026-11-14, with the SVC presets'
    /// inherited Default levers in the same change): `L3T1_KEY` encode
    /// instructions -6.9% AV1 / -10.0% VP9 (callgrind, the SVC chart's three
    /// timing clips), Jetson cycles -6.4% / -8.1%; the 720p view's BD-J moved
    /// +0.6 pp AV1 / +1.0 pp VP9 (`svc_chart`, 11 clips). Single-layer streams
    /// take neither shortcut (identical streams).
    pub fn analyze_written_spatial(
        &mut self,
        link: FrameLink,
        refs: &ReferencePictures<'_>,
        external_hme: Option<&Grid<Mv>>,
        run_motion: bool,
        timer: &mut impl StageTimer,
    ) -> &FrameAnalysis {
        self.analyze_with(None, link, refs, external_hme, run_motion, timer)
    }

    /// Frame `index` has been analysed: it becomes the current frame.
    fn advance(&mut self, index: usize) {
        self.serial += 1;
        self.current = index;
        self.next = (index + 1) % INPUT_FRAMES;
    }

    /// The search of a frame against `slot` run right behind its
    /// pre-analysis ([`RowMotion`]), unless pre-analysis is already wholly
    /// measured ([`Analyzer::pre_analyze_next_against`]; a pass frame hold stopped
    /// part-way goes on with the search behind it) or the search reads its frame-level
    /// values ([`SearchConfig::reads_frame_preanalysis`]).
    fn row_motion<'a>(
        &self,
        slot: usize,
        seeds: Option<SeedView<'a>>,
        noise_sigma: f32,
    ) -> Option<RowMotion<'a>> {
        let pre_measured = self
            .pending
            .as_ref()
            .is_some_and(|p| p.reference_slot == slot && matches!(p.state, PreState::Done(_)));
        (!pre_measured && !self.search.reads_frame_preanalysis()).then_some(RowMotion {
            seeds,
            noise_sigma,
            fields: None,
        })
    }

    /// The analysis behind every `analyze_*` entry point.
    fn analyze_with(
        &mut self,
        mut cur_fetch: Option<&mut SourceFetch<'_>>,
        link: FrameLink,
        refs: &ReferencePictures<'_>,
        external_hme: Option<&Grid<Mv>>,
        run_motion: bool,
        timer: &mut impl StageTimer,
    ) -> &FrameAnalysis {
        let slot_count = self.slots_kept;
        assert!(
            link.reference.slot < slot_count,
            "reference slot {} not kept",
            link.reference.slot
        );
        let next = &self.frames[self.next].picture;
        let size = (next.width(), next.height());
        let (sb_cols, sb_rows) = (size.0.div_ceil(SB), size.1.div_ceil(SB));
        let external_hme = external_hme.filter(|g| g.cols() >= sb_cols && g.rows() >= sb_rows);
        let seeded = self.reuses_hme_seeds(link) || external_hme.is_some();
        let slot = link.reference.slot;
        let has_reference = self.has_reference(slot, refs);
        let builds_levels = run_motion && !seeded && (!self.external_hme_seeded || has_reference);
        let last = self.last.take();
        let noise_hint = last.as_ref().map_or(0.0, |l| l.noise_sigma);
        let ratio = DistanceRatio::new(link.reference.distance, self.last_distance);
        let seeds = TemporalSeeds::of(last.as_ref().filter(|_| run_motion), ratio);
        let mut row_motion = (builds_levels && has_reference)
            .then(|| self.row_motion(slot, seeds.as_ref().map(TemporalSeeds::view), noise_hint))
            .flatten();
        if row_motion.is_some() {
            self.ensure_reference_levels(slot, timer);
        }
        let pre = self.next_frame_pre(
            cur_fetch.as_deref_mut(),
            link,
            refs,
            (noise_hint, row_motion.as_mut()),
            timer,
        );
        let index = self.next;
        if builds_levels && row_motion.as_ref().is_none_or(|r| r.fields.is_none()) {
            self.ensure_hme_pyramids(cur_fetch.as_deref_mut(), index, slot, timer);
        }
        let cur = &self.frames[index];
        // A frame is searched only where its pre-analysis measured the
        // scene's change against this reference: the search's gates and
        // every frame-level reader of the motion read it.
        let prev: Option<(&Picture, &Pyramid)> = refs[slot]
            .zip(self.levels.of(slot))
            .filter(|_| pre.scene_sads.is_some());
        let has_reference = prev.is_some();
        let repeat = self.repeat_of(&pre, last.as_ref());
        let searched = row_motion.and_then(|r| r.fields);
        let mut motion = prev.filter(|_| run_motion).map(|(prev, prev_levels)| {
            let fields = searched.unwrap_or_else(|| {
                search_frame_motion(
                    &self.dsp,
                    cur_fetch.as_deref_mut(),
                    (size, cur),
                    (prev, prev_levels),
                    &pre,
                    (seeds.as_ref().map(TemporalSeeds::view), external_hme),
                    (self.search, noise_hint),
                    timer,
                )
            });
            let global = timed(timer, Stage::GlobalMotion, || {
                camera_fit(&fields.hme, &pre, size)
            });
            MotionAnalysis {
                sb: fields.sb,
                hme: fields.hme,
                fine: fields.field_8x8,
                aggregated: fields.aggregated,
                global,
                scene_matches: None,
            }
        });
        self.measure_scene_matches(motion.as_mut(), &pre, (index, slot), cur_fetch, timer);
        let noise_sigma = frame_noise(
            noise_hint,
            &pre,
            motion.as_ref().filter(|_| link.reference.distance == 1),
            has_reference,
        );
        let still = self.still.update(&pre, self.still_config);
        let reconstruction_slot = has_reference.then_some(slot);
        self.advance(index);
        self.last_distance = link.reference.distance;
        self.last.insert(FrameAnalysis {
            pre,
            motion,
            noise_sigma,
            still,
            repeat,
            reconstruction_slot,
        })
    }
}

/// Replicate the right and bottom edges of `picture` out to whole
/// superblocks (luma) and whole 8x8 blocks (chroma): the only samples past
/// the picture that the analysis of the current frame reads (an SB or a
/// block overhanging its edge; searches read past the *reference's* edge,
/// never the current frame's), and the coded area of every codec (coded
/// sizes round up to at most an SB). Against the reconstruction this
/// replaces the full border extension, about half a frame of stores at 720p.
fn replicate_edges(picture: &mut Picture) {
    for plane in PlaneIndex::ALL {
        let block = if plane == PlaneIndex::Y {
            SB
        } else {
            CHROMA_BORDER
        };
        let plane = picture.plane_mut(plane);
        let (width, height) = (plane.width(), plane.height());
        let (to_width, to_height) = (
            width.next_multiple_of(block),
            height.next_multiple_of(block),
        );
        if (to_width, to_height) == (width, height) {
            continue;
        }
        let mut view = plane
            .region_mut(0, 0, to_width, to_height)
            .expect("the border holds a whole block");
        for y in 0..height {
            let row = view.row_mut(y);
            let edge = row[width - 1];
            row[width..].fill(edge);
        }
        let last = view.row_mut(height - 1).to_vec();
        for y in height..to_height {
            view.row_mut(y).copy_from_slice(&last);
        }
    }
}

/// Last frame's motion used to seed this frame's search: borrowed as is
/// when the reference distance is unchanged, rescaled otherwise (the 16x16
/// field where the search reads it, [`SeedField`]).
enum TemporalSeeds<'a> {
    Borrowed(&'a MotionAnalysis),
    Rescaled {
        hme: Grid<Mv>,
        field_32x32: AggregatedField,
        field_16x16: SeedField<'a>,
        global: GlobalMotion,
    },
}

/// Borrowed views of [`TemporalSeeds`].
#[derive(Clone, Copy)]
struct SeedView<'a> {
    hme: &'a Grid<Mv>,
    field_32x32: &'a AggregatedField,
    field_16x16: SeedField<'a>,
    global: GlobalMotion,
}

impl<'a> TemporalSeeds<'a> {
    /// The seeds `last`'s motion gives, if it has any.
    fn of(last: Option<&'a FrameAnalysis>, ratio: DistanceRatio) -> Option<Self> {
        last.and_then(|l| l.motion.as_ref())
            .map(|m| Self::rescaled(m, ratio))
    }

    fn rescaled(motion: &'a MotionAnalysis, ratio: DistanceRatio) -> Self {
        if ratio.is_identity() {
            return Self::Borrowed(motion);
        }
        Self::Rescaled {
            hme: link::scale_mv_grid(&motion.hme, ratio),
            field_32x32: link::scale_field(&motion.aggregated[1], ratio),
            field_16x16: SeedField {
                field: &motion.aggregated[0],
                ratio,
            },
            global: link::scale_global(motion.global, ratio),
        }
    }

    fn view(&self) -> SeedView<'_> {
        match self {
            Self::Borrowed(m) => SeedView {
                hme: &m.hme,
                field_32x32: &m.aggregated[1],
                field_16x16: SeedField {
                    field: &m.aggregated[0],
                    ratio: DistanceRatio::new(1, 1),
                },
                global: m.global,
            },
            Self::Rescaled {
                hme,
                field_32x32,
                field_16x16,
                global,
            } => SeedView {
                hme,
                field_32x32,
                field_16x16: *field_16x16,
                global: *global,
            },
        }
    }
}

/// The running noise estimate after a frame with pre-analysis `pre`. The
/// noise model reads flat blocks' best-match SADs as
/// sensor noise; over a longer distance real change adds to them, so only a
/// frame matched against its immediate predecessor (`adjacent_motion`)
/// updates it; a first frame (no reference) starts it.
///
/// A best match against the reconstruction also holds the reference's
/// coding error, so the measurement is the scene's own change at the zero
/// vector, on the superblocks whose zero vector the search accepted
/// ([`MotionAnalysis::still_changes`]): there the change is the temporal
/// noise alone. A searched superblock's change also holds its motion (the
/// zero-vector change of every block read a moving camera's motion as
/// noise: HEVC medium, 2026-12-02, mean sigma against the source and with
/// it, `pool_lowlight_bdd100` 0.30 and 0.56, `pool_ducks_take_off` 2.51 and
/// 3.99), so it is left out.
fn frame_noise(
    noise_hint: f32,
    pre: &PreAnalysis,
    adjacent_motion: Option<&MotionAnalysis>,
    has_reference: bool,
) -> f32 {
    if let Some(runs) = adjacent_motion.and_then(|m| m.still_changes(pre)) {
        return noise::update_rows(noise_hint, runs);
    }
    if has_reference {
        noise_hint
    } else {
        noise::first_frame(pre.blocks.cells())
    }
}

fn timed<T>(timer: &mut impl StageTimer, stage: Stage, f: impl FnOnce() -> T) -> T {
    timer.begin(stage);
    let result = f();
    timer.end(stage);
    result
}

/// The camera's motion from the quarter-level search's vectors (`hme`,
/// zero where a gate accepted the zero vector): source against source.
fn camera_fit(hme: &Grid<Mv>, pre: &PreAnalysis, size: (usize, usize)) -> GlobalMotion {
    global::fit(hme, SB, &pre.blocks, size.0, size.1)
}
