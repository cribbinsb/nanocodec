//! The per-frame analysis pipeline: ingest, pyramid, pre-analysis, motion
//! search (zero-vector gates, quarter-resolution HME, full-pel window),
//! global motion, noise, stillness.
//!
//! [`Analyzer`] keeps everything carried between frames (the source frame
//! and pyramid of each reference slot, the previous motion fields, the
//! noise level), so callers just feed frames in order, naming each frame's
//! reference ([`FrameLink`]; the previous frame by default).
//!
//! **Against the reconstruction** ([`ReferenceSource::Reconstruction`]):
//! the encoder's reconstructed reference replaces the reference slot's
//! source frame in pre-analysis and motion search, so every SAD and vector
//! is measured on what the encoder predicts from (a low-delay, single
//! threaded encoder has it before the next frame is analysed). The analyzer
//! then keeps no source ring: only the input being analysed and the one
//! before it, whose luma gives the source's own frame-to-frame change
//! ([`PreAnalysis::source_change`]), which the sensor-noise estimates need
//! (a reconstruction's difference also holds the coding error). The
//! reconstruction's pyramid is built once per refreshed slot.

use core::ops::Range;

use nc_common::{Picture, Plane, PlaneIndex, Result};
use nc_dsp::Dsp;
use nc_dsp::resample::resample_plane;

use crate::effort::MotionEffort;
use crate::global::{self, GlobalMotion};
use crate::grid::Grid;
use crate::link::{self, DistanceRatio, FrameLink, MAX_REFERENCE_SLOTS, SlotMask};
use crate::motion::{
    self, AggregatedField, BLOCK, MotionFields, MotionInputs, RowSearch, SB, SearchConfig,
    SeedField,
};
pub use crate::motion_analysis::{MotionAnalysis, SceneBlocks};
use crate::mv::Mv;
use crate::noise;
use crate::preanalysis::{self, PreAnalysis};
use crate::pyramid::{Downsample, Pyramid};
use crate::row_sample::RowSample;
use crate::still::{StillConfig, StillMap, StillTracker};

/// Luma border of the internal frame copies: one SB, which an SB overhanging
/// the picture's right or bottom edge reads. Search candidates reaching
/// further out (up to `FINE_LIMIT`) are gathered (`motion::Level::gathered`).
const LUMA_BORDER: usize = SB;

/// Chroma border of the analysed pictures: only pre-analysis reads chroma,
/// in 8x8 chroma blocks covering the plane, whose last row and column reach
/// at most 7 samples past it. (Half the luma border, the [`Picture::new`]
/// default, made the border extension write ~0.5 MB more per 720p frame.)
const CHROMA_BORDER: usize = 8;

/// Against the reconstruction, every this many frames each block row's
/// source change is measured again ([`preanalysis::SourceChange`]): a
/// quarter of the previous input's luma is read per frame. A picture of
/// fewer block rows measures each row every that many frames
/// ([`source_change_period`]).
const SOURCE_CHANGE_PERIOD: usize = 4;

/// The source-change period of a picture of `rows` block rows:
/// [`SOURCE_CHANGE_PERIOD`], at most one frame per row, so every frame
/// measures a row. A phase past the last row would measure none, and an
/// empty sample would publish a static picture as all moving (review
/// 2026-12-02: 128x16 AV1 Medium read static shares 1, 0, 0, 1, ...).
fn source_change_period(rows: usize) -> usize {
    SOURCE_CHANGE_PERIOD.min(rows).max(1)
}

/// Source frames kept when matching against the reconstruction: the input
/// being analysed and the one before (its source change,
/// [`PreAnalysis::source_change`]).
const INPUT_FRAMES: usize = 2;

/// What each frame is matched against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReferenceSource {
    /// The reference slot's source frame, kept in the analyzer's own ring of
    /// bordered frames with its pyramid.
    #[default]
    Source,
    /// The encoder's reconstruction in the reference slot, passed in with
    /// each frame ([`ReferencePictures`]; module docs).
    Reconstruction,
}

/// The encoder's picture in each reference slot (`None` past the slots in
/// use), for [`ReferenceSource::Reconstruction`]. A picture may be larger
/// than the analysed size (coded at a padded size); its borders must be
/// extended, at least the luma border an SB overhanging the picture's edge
/// reads (`SB`) and one chroma block.
pub type ReferencePictures<'a> = [Option<&'a Picture>; MAX_REFERENCE_SLOTS];

/// No reference pictures: matching against the analyzer's own sources.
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

/// Everything known about one source frame.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameAnalysis {
    /// Per-block statistics.
    pub pre: PreAnalysis,
    /// Motion against the reference frame (`None` when there is none yet).
    pub motion: Option<MotionAnalysis>,
    /// Running estimate of the sensor-noise sigma after this frame, in luma
    /// sample units (see `noise`). Already-compressed sources read close to
    /// zero.
    pub noise_sigma: f32,
    /// Blocks that are reliably static (see `still`): static for several
    /// frames, with a static neighbourhood.
    pub still: StillMap,
    /// Whether this input repeats the previous input frame (whatever the
    /// reference), when detected ([`Analyzer::set_repeat_detection`]).
    pub repeat: Option<bool>,
    /// The reference slot whose *reconstruction* `pre`'s changes and
    /// `motion` were measured against (`None` against a source frame, or
    /// without a reference). A consumer reusing them as measurements of its
    /// own prediction checks that it predicts from this slot's picture.
    pub reconstruction_slot: Option<usize>,
}

/// One retained source frame: full-resolution picture and its pyramid.
#[derive(Debug)]
struct SourceFrame {
    picture: Picture,
    /// `picture`'s levels, once built: a frame nothing references whose
    /// search reuses the previous HME vectors (`SearchConfig::hme_from_seed`)
    /// skips them.
    pyramid: Pyramid,
}

impl SourceFrame {
    fn new(width: usize, height: usize) -> Result<Self> {
        Ok(Self {
            picture: Picture::with_borders(width, height, LUMA_BORDER, CHROMA_BORDER)?,
            pyramid: Pyramid::new(width, height)?,
        })
    }

    fn build_pyramid(&mut self, dsp: &Dsp) {
        self.pyramid.build(dsp, self.picture.plane(PlaneIndex::Y));
    }
}

/// The half/quarter levels of each slot's reconstruction
/// ([`ReferenceSource::Reconstruction`]), built from the encoder's picture
/// the first time a frame searches against it.
#[derive(Debug)]
struct ReconLevels {
    /// One per slot, plus one for the next refresh.
    pyramids: Vec<Pyramid>,
    /// The pyramid of each slot's reconstruction (`None` until a coded frame
    /// refreshes the slot).
    slots: [Option<usize>; MAX_REFERENCE_SLOTS],
    /// The analysed frame (its serial) whose reconstruction each pyramid
    /// stands for.
    frames: Vec<u64>,
}

impl ReconLevels {
    fn new(width: usize, height: usize, slots: usize, downsample: Downsample) -> Result<Self> {
        let pyramids = (0..=slots)
            .map(|_| {
                let mut pyramid = Pyramid::new(width, height)?;
                pyramid.set_downsample(downsample);
                Ok(pyramid)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            frames: vec![0; pyramids.len()],
            pyramids,
            slots: [None; MAX_REFERENCE_SLOTS],
        })
    }

    /// The reconstruction of frame `frame` now fills every slot in
    /// `refresh`: the index of their (invalidated) pyramid, if any.
    fn refresh(&mut self, refresh: SlotMask, frame: u64) -> Option<usize> {
        if refresh.is_empty() {
            return None;
        }
        let index = (0..self.pyramids.len())
            .find(|i| !self.slots.contains(&Some(*i)))
            .expect("one pyramid more than slots, so one is always free");
        self.pyramids[index].invalidate();
        self.frames[index] = frame;
        // Slots past the ones in use are never read (a key's mask names
        // them all).
        let slot_count = self.pyramids.len() - 1;
        for (slot, held) in self.slots.iter_mut().enumerate().take(slot_count) {
            if refresh.contains(slot) {
                *held = Some(index);
            }
        }
        Some(index)
    }

    /// The frame whose reconstruction `slot` holds, if any.
    fn frame_of(&self, slot: usize) -> Option<u64> {
        self.slots[slot].map(|i| self.frames[i])
    }

    /// Build the levels of `slot`'s reconstruction `picture` (its visible
    /// `width` x `height`) if they do not hold it yet, and the half level's
    /// border when `half_border`.
    fn ensure_built(
        &mut self,
        dsp: &Dsp,
        slot: usize,
        picture: &Picture,
        (width, height): (usize, usize),
        half_border: bool,
    ) {
        let Some(index) = self.slots[slot] else {
            return;
        };
        let pyramid = &mut self.pyramids[index];
        if !pyramid.is_built() {
            let luma = picture
                .plane(PlaneIndex::Y)
                .region(0, 0, width, height)
                .expect("the reconstruction covers the analysed picture");
            pyramid.build_view(dsp, &luma);
        }
        if half_border {
            pyramid.ensure_half_border();
        }
    }
}

/// Runs the analysis pipeline over a sequence of frames.
#[derive(Debug)]
pub struct Analyzer {
    dsp: Dsp,
    /// Matched against [`ReferenceSource::Source`]: one frame per reference
    /// slot, plus the one being analysed. Against
    /// [`ReferenceSource::Reconstruction`]: the frame being analysed and the
    /// one before.
    frames: Vec<SourceFrame>,
    /// The frame each reference slot holds (`None` until one refreshes it;
    /// always `None` against the reconstruction).
    slots: [Option<usize>; MAX_REFERENCE_SLOTS],
    /// The reconstructions' levels, when matching against them.
    recon: Option<ReconLevels>,
    /// Reference slots served (1 to [`MAX_REFERENCE_SLOTS`]).
    slots_kept: usize,
    /// Frames analysed so far: the serial of the most recent one.
    serial: u64,
    /// Against the reconstruction: each block's last measured source change
    /// ([`PreAnalysis::source_sads`]).
    source_change: Vec<u16>,
    /// Against the reconstruction: the input rows the next frame's source
    /// change measures ([`preanalysis::SourceChange::kept`]), and the phase
    /// they serve (`None` until a frame kept them).
    kept_rows: Option<(Plane, Option<usize>)>,
    /// Frames whose source change was measured since the grid was made:
    /// every row has been measured once after its period
    /// ([`source_change_period`]).
    source_frames: usize,
    /// Against the reconstruction: the reference's expected coding error,
    /// SAD per pixel ([`Analyzer::set_reference_error`]).
    reference_error: f32,
    /// Against the reconstruction: the least static limit, as SAD per pixel
    /// ([`Analyzer::set_static_floor`]).
    static_floor: f32,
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
    /// Which rows pre-analysis' statistics read.
    stat_rows: preanalysis::StatRows,
    /// Which superblock rows the frame-level values read.
    frame_sample: RowSample,
    /// Detect [`FrameAnalysis::repeat`].
    detect_repeats: bool,
    /// Keep the most recently analysed input while the next is written, so
    /// the two can be compared ([`Analyzer::set_last_input_kept`]).
    keep_last_input: bool,
    /// Normal inter frames receive external HME centres (`analyze_written_spatial`),
    /// so [`Analyzer::pre_analyze_next`] and frame 0 skip building pyramid levels.
    external_hme_seeded: bool,
    /// Pre-analysis of the written next frame, computed ahead of its
    /// analysis ([`Analyzer::pre_analyze_next`]), which reuses it.
    pending: Option<PendingPre>,
}

/// A next frame's pre-analysis, against the reference in `reference_slot`:
/// measured, or measured as far as frame hold needed
/// ([`Analyzer::pre_analyze_next_while`]).
#[derive(Debug)]
struct PendingPre {
    reference_slot: usize,
    state: PreState,
}

#[derive(Debug)]
enum PreState {
    Measuring(Box<PreRun>),
    Done(PreAnalysis),
}

/// A frame's turn of the source-change sample ([`SourceChange`]): every
/// `period`-th block row from `phase` is measured, against the input before
/// when `measure` (its kept rows hold it).
#[derive(Debug, Clone, Copy)]
struct ChangeTurn {
    period: usize,
    phase: usize,
    measure: bool,
}

/// A frame's pre-analysis being measured.
#[derive(Debug)]
struct PreRun {
    pass: preanalysis::PrePass,
    /// Whether the pass fills the frame's half level.
    half: bool,
    /// Against the reconstruction: this frame's turn of [`SourceChange`].
    change: Option<ChangeTurn>,
    /// The last frame's noise estimate.
    source_noise: f32,
}

impl Analyzer {
    /// An analyzer for `width` x `height` frames, each searched against the
    /// previous one ([`FrameLink::PREVIOUS`]).
    ///
    /// # Errors
    ///
    /// If the dimensions are invalid for a picture or too small for the
    /// pyramid.
    pub fn new(width: usize, height: usize, dsp: Dsp) -> Result<Self> {
        Self::with_reference_slots(width, height, dsp, 1)
    }

    /// An analyzer keeping the source of `slots` reference frames (1 to
    /// [`MAX_REFERENCE_SLOTS`]), for [`Analyzer::analyze_linked`].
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
        let frames = (0..=slots)
            .map(|_| SourceFrame::new(width, height))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            dsp,
            frames,
            slots: [None; MAX_REFERENCE_SLOTS],
            recon: None,
            slots_kept: slots,
            serial: 0,
            static_floor: 0.0,
            source_change: Vec::new(),
            kept_rows: None,
            source_frames: 0,
            reference_error: 0.0,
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
            stat_rows: preanalysis::StatRows::All,
            frame_sample: RowSample::ALL,
            detect_repeats: false,
            keep_last_input: false,
            external_hme_seeded: false,
            pending: None,
        })
    }

    /// Continue at `width` x `height`, for an encoder that changes its
    /// coded picture size without a key frame: the source of every
    /// reference slot (and the most recent frame) is resampled to the new
    /// size (`nc_dsp::resample`, once per switch) and its levels rebuilt, so
    /// the next frame searches against it as usual. The previous frame's
    /// vectors no longer seed the search, and the stillness history and
    /// the source-change measurement restart; the noise estimate carries
    /// over.
    ///
    /// # Errors
    ///
    /// As [`Analyzer::new`].
    pub fn resize(&mut self, width: usize, height: usize) -> Result<()> {
        let mut frames = (0..self.frames.len())
            .map(|_| SourceFrame::new(width, height))
            .collect::<Result<Vec<_>>>()?;
        let downsample = self.frames[0].pyramid.downsample();
        if self.recon.is_some() {
            // Each slot's levels are rebuilt from the encoder's resampled
            // reconstruction when a frame next searches against it.
            let mut levels = ReconLevels::new(width, height, self.slots_kept, downsample)?;
            if let Some(old) = self.recon.as_ref() {
                levels.slots = old.slots;
                levels.frames.clone_from(&old.frames);
            }
            self.recon = Some(levels);
        }
        for (index, (old, new)) in self.frames.iter().zip(&mut frames).enumerate() {
            new.pyramid.set_downsample(downsample);
            if index != self.current && !self.slots.contains(&Some(index)) {
                continue;
            }
            for plane in PlaneIndex::ALL {
                resample_plane(
                    &old.picture.plane(plane).view(),
                    &mut new.picture.plane_mut(plane).view_mut(),
                );
            }
            new.picture.extend_borders();
            new.build_pyramid(&self.dsp);
        }
        self.frames = frames;
        self.pending = None;
        if let Some(last) = self.last.as_mut() {
            last.motion = None;
        }
        // The source-change rows and SADs are laid out on the old grid:
        // another shape of the same area (128x256 and 256x128) would read
        // them at the wrong places, and the kept rows have the old width.
        // Measuring restarts, warm-up included.
        self.source_change = Vec::new();
        self.kept_rows = None;
        self.source_frames = 0;
        self.still = StillTracker::new(
            width.div_ceil(preanalysis::BLOCK),
            height.div_ceil(preanalysis::BLOCK),
        );
        Ok(())
    }

    /// Match against `source` from the next frame on (default
    /// [`ReferenceSource::Source`]). Against the reconstruction the source
    /// ring shrinks to the input being analysed and the one before; the
    /// encoder then passes its reference pictures with each frame
    /// ([`Analyzer::analyze_written_against`]) and reports each coded
    /// frame's refreshes ([`Analyzer::reconstruction_refreshed`]).
    ///
    /// # Errors
    ///
    /// As [`Analyzer::new`].
    ///
    /// # Panics
    ///
    /// If a frame has been analysed already.
    pub fn set_reference_source(&mut self, source: ReferenceSource) -> Result<()> {
        assert!(
            self.last.is_none(),
            "the reference source is set before the first frame"
        );
        let (width, height) = (
            self.frames[0].picture.width(),
            self.frames[0].picture.height(),
        );
        let downsample = self.frames[0].pyramid.downsample();
        let slots = self.slots_kept;
        match source {
            ReferenceSource::Source => {
                self.recon = None;
                self.frames.resize_with(self.source_ring_len(), || {
                    SourceFrame::new(width, height).expect("the size was valid for the first frame")
                });
            }
            ReferenceSource::Reconstruction => {
                self.recon = Some(ReconLevels::new(width, height, slots, downsample)?);
                self.frames.truncate(INPUT_FRAMES);
            }
        }
        Ok(())
    }

    /// Against the reconstruction, count a block static while its change
    /// is under `per_pixel` SAD per pixel even where the noise estimate
    /// asks for less (`preanalysis::noise_with_static_floor`); the encoder
    /// sets it from its quantizer step. Ignored against the source.
    pub fn set_static_floor(&mut self, per_pixel: f32) {
        self.static_floor = per_pixel;
    }

    /// Against the reconstruction, the coding error a reference is expected
    /// to carry, SAD per pixel: the per-block readers that were fitted on
    /// source matches (first-key refinement, base MC concentration,
    /// persistence) read the motion against the reconstruction with this
    /// taken out ([`MotionAnalysis::scene_blocks`]). The
    /// encoder sets it from its quantizer step. Ignored against the source.
    pub fn set_reference_error(&mut self, per_pixel: f32) {
        self.reference_error = per_pixel;
    }

    /// [`MotionAnalysis::reference_error`] of the next frame's motion.
    fn motion_reference_error(&self) -> f32 {
        if self.recon.is_some() {
            self.reference_error
        } else {
            0.0
        }
    }

    /// What each frame is matched against.
    #[must_use]
    pub fn reference_source(&self) -> ReferenceSource {
        if self.recon.is_some() {
            ReferenceSource::Reconstruction
        } else {
            ReferenceSource::Source
        }
    }

    /// The frame analysed last has been coded and its reconstruction now
    /// fills every slot in `refresh` (the encoder's actual refreshes, a
    /// scene cut's included). Nothing to do against the source, whose slots
    /// follow each frame's [`FrameLink`].
    pub fn reconstruction_refreshed(&mut self, refresh: SlotMask) {
        let serial = self.serial;
        let Some(recon) = self.recon.as_mut() else {
            return;
        };
        // The coded frame's own levels, built from its input in its
        // pre-analysis pass, become the slot's coarse levels: no pass reads
        // the reconstruction to build them. Levels the frame did not build
        // are built from the reconstruction if a search needs them.
        if let Some(index) = recon.refresh(refresh, serial) {
            std::mem::swap(
                &mut recon.pyramids[index],
                &mut self.frames[self.current].pyramid,
            );
        }
    }

    /// Set how much the motion search does (default: SVT M12's search).
    /// Out-of-range window sizes are clamped.
    pub fn set_search_config(&mut self, config: SearchConfig) {
        self.search = config.clamped();
    }

    /// Which rows pre-analysis' statistics read and how the pyramid's half
    /// level is made (default: every row, filtered).
    pub fn set_sampling(&mut self, stat_rows: preanalysis::StatRows, downsample: Downsample) {
        self.stat_rows = stat_rows;
        for frame in &mut self.frames {
            frame.pyramid.set_downsample(downsample);
        }
        if let Some(recon) = self.recon.as_mut() {
            for pyramid in &mut recon.pyramids {
                pyramid.set_downsample(downsample);
            }
        }
    }

    /// Which superblock rows the frame-level values (static share, mean
    /// luma, noise estimate, global motion, motion shares, stillness share,
    /// repeat detection) read (default: every row).
    pub fn set_frame_sample(&mut self, sample: RowSample) {
        self.frame_sample = sample;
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

    /// Keep the most recently analysed input whole while the next one is
    /// written and pre-analysed, so [`Analyzer::next_repeats_last`] can
    /// compare them (frame hold does). Against the reconstruction it always
    /// is (the source ring holds both); against the source a frame no slot
    /// keeps (a top-layer frame) would otherwise take the next input, so
    /// the ring keeps one frame more.
    ///
    /// # Panics
    ///
    /// If a frame has been analysed already.
    pub fn set_last_input_kept(&mut self, keep: bool) {
        assert!(
            self.last.is_none(),
            "the input ring is sized before the first frame"
        );
        self.keep_last_input = keep;
        if self.recon.is_none() {
            let (width, height) = (
                self.frames[0].picture.width(),
                self.frames[0].picture.height(),
            );
            let downsample = self.frames[0].pyramid.downsample();
            self.frames.resize_with(self.source_ring_len(), || {
                let mut frame = SourceFrame::new(width, height)
                    .expect("the size was valid for the first frame");
                frame.pyramid.set_downsample(downsample);
                frame
            });
        }
    }

    /// Source frames kept when matching against the source: one per slot,
    /// the one being written, and the last analysed one if it is kept.
    fn source_ring_len(&self) -> usize {
        self.slots_kept + 1 + usize::from(self.keep_last_input)
    }

    /// Whether the written next input equals the most recently analysed one
    /// sample for sample, on every plane: the exact test behind frame hold's
    /// block statistics, which a permutation within a block keeps. False
    /// when that input is no longer kept (written over by this one, without
    /// [`Analyzer::set_last_input_kept`]) or the sizes differ.
    #[must_use]
    pub fn next_repeats_last(&self) -> bool {
        if self.last.is_none() || self.next == self.current {
            return false;
        }
        let (next, last) = (
            &self.frames[self.next].picture,
            &self.frames[self.current].picture,
        );
        PlaneIndex::ALL.into_iter().all(|plane| {
            let (a, b) = (next.plane(plane).view(), last.plane(plane).view());
            (a.width(), a.height()) == (b.width(), b.height()) && a.rows().eq(b.rows())
        })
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

    /// Analyse the next frame against the previous one.
    pub fn analyze(&mut self, input: &Picture) -> &FrameAnalysis {
        self.analyze_linked(input, FrameLink::PREVIOUS)
    }

    /// Analyse the next frame against the reference `link` names.
    pub fn analyze_linked(&mut self, input: &Picture, link: FrameLink) -> &FrameAnalysis {
        self.analyze_timed(input, link, &mut NoTimer)
    }

    /// [`Analyzer::analyze_linked`], reporting stage boundaries to `timer`.
    ///
    /// # Panics
    ///
    /// If `input` is not the size this analyzer was created for.
    pub fn analyze_timed(
        &mut self,
        input: &Picture,
        link: FrameLink,
        timer: &mut impl StageTimer,
    ) -> &FrameAnalysis {
        timed(timer, Stage::Ingest, || self.write_next(input));
        self.analyze_written_timed(link, timer)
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
    /// area), saving [`Analyzer::analyze`]'s copy; then call
    /// [`Analyzer::analyze_written`]. Its border is the analyzer's business.
    pub fn next_frame_mut(&mut self) -> &mut Picture {
        // A new frame: any pre-analysis or levels of the one before are
        // stale.
        self.pending = None;
        let frame = &mut self.frames[self.next];
        frame.pyramid.invalidate();
        &mut frame.picture
    }

    /// Pre-analyse the written next frame against the reference `link`
    /// names, before the rest of its analysis (frame hold decides from it
    /// whether to analyse and code the frame at all; [`Analyzer::next_pre`]).
    /// The frame's analysis against the same reference reuses it, so this
    /// costs nothing extra. It also fills the frame's half-resolution level
    /// unless the current search settings reuse HME seeds for `link`, so
    /// set the frame's search settings first.
    pub fn pre_analyze_next(&mut self, link: FrameLink) {
        self.pre_analyze_next_against(link, &NO_REFERENCE_PICTURES);
    }

    /// [`Analyzer::pre_analyze_next`] with the encoder's reference pictures
    /// (read only when matching against the reconstruction).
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
    /// then is [`Analyzer::next_pre`] the frame's. Against the
    /// reconstruction every row is measured (the pass keeps rows of the
    /// input for the next frame), though the answer is the same.
    pub fn pre_analyze_next_while(
        &mut self,
        link: FrameLink,
        refs: &ReferencePictures<'_>,
        mut keep_going: impl FnMut(&PreAnalysis, Option<&PreAnalysis>, Range<usize>) -> bool,
    ) -> bool {
        self.pending = None;
        let builds_pyramid = !(self.reuses_hme_seeds(link) || self.external_hme_seeded);
        let source_noise = self.last.as_ref().map_or(0.0, |l| l.noise_sigma);
        let slot = link.reference.slot;
        let mut run = self.start_pre(builds_pyramid, source_noise, &mut NoTimer);
        let rows = run.pass.rows();
        let stops = self.recon.is_none();
        let mut kept = true;
        while run.pass.done() < rows {
            let before = run.pass.done();
            self.measure_pre(&mut run, (slot, refs), before + 1, None);
            kept = kept
                && keep_going(
                    run.pass.so_far(),
                    self.last.as_ref().map(|l| &l.pre),
                    before..run.pass.done(),
                );
            if !kept && stops {
                self.pending = Some(PendingPre {
                    reference_slot: slot,
                    state: PreState::Measuring(Box::new(run)),
                });
                return false;
            }
        }
        let pre = self.finish_pre(run);
        self.pending = Some(PendingPre {
            reference_slot: slot,
            state: PreState::Done(pre),
        });
        kept
    }

    /// The written next frame's pre-analysis against the reference `link`
    /// names, its border extended: the one [`Analyzer::pre_analyze_next`]
    /// left (continued where frame hold stopped it), or measured now.
    ///
    /// With `motion` (`source_noise` is the last frame's noise estimate),
    /// the motion search runs superblock row by superblock row right behind
    /// the rows pre-analysis measures, and the current frame's levels are
    /// built band by band between them, while the rows they all read are in
    /// cache: pre-analysis, levels and search each read the same source and
    /// reference rows. The caller has built the reference's levels and the
    /// search must not read frame-level pre-analysis values
    /// ([`SearchConfig::reads_frame_preanalysis`]). The fields are exactly
    /// the separate passes' (each row reads only rows above it). Where the
    /// pass does not fill the half level (a pass frame hold began without
    /// it) the search is left to the caller (`motion` holds no fields).
    fn next_frame_pre(
        &mut self,
        link: FrameLink,
        refs: &ReferencePictures<'_>,
        skip_pyramid: bool,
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
                PreState::Done(pre) => return pre,
                PreState::Measuring(run) => *run,
            },
            _ => self.start_pre(!skip_pyramid, source_noise, timer),
        };
        let rows = run.pass.rows();
        let motion = motion.filter(|_| run.half);
        timed(timer, Stage::PreAnalysis, || {
            self.measure_pre(&mut run, (slot, refs), rows, motion);
        });
        self.finish_pre(run)
    }

    /// Begin the written next frame's pre-analysis: its border extended,
    /// the static limits from `source_noise`, and against the
    /// reconstruction this frame's turn of [`SourceChange`].
    fn start_pre(
        &mut self,
        builds_pyramid: bool,
        source_noise: f32,
        timer: &mut impl StageTimer,
    ) -> PreRun {
        let mut noise_hint = source_noise;
        if self.recon.is_some() {
            noise_hint = preanalysis::noise_with_static_floor(noise_hint, self.static_floor);
        }
        let against_recon = self.recon.is_some();
        let next = &mut self.frames[self.next];
        timed(timer, Stage::Ingest, || {
            if against_recon {
                replicate_edges(&mut next.picture);
            } else {
                next.picture.extend_borders();
            }
        });
        let (cols, rows) = (
            next.picture.width().div_ceil(preanalysis::BLOCK),
            next.picture.height().div_ceil(preanalysis::BLOCK),
        );
        let pass =
            preanalysis::PrePass::new(&next.picture, noise_hint, self.stat_rows, against_recon);
        let period = source_change_period(rows);
        let phase = (self.serial % period as u64) as usize;
        if against_recon && self.source_change.len() != cols * rows {
            // A new grid: nothing kept fits it.
            self.source_change = vec![0; cols * rows];
            self.source_frames = 0;
            self.kept_rows = preanalysis::kept_rows(cols, rows, period)
                .ok()
                .map(|plane| (plane, None));
        }
        let change = self
            .kept_rows
            .as_mut()
            .filter(|_| against_recon)
            .map(|(_, serves)| {
                let measure = *serves == Some(phase);
                *serves = Some((phase + 1) % period);
                ChangeTurn {
                    period,
                    phase,
                    measure,
                }
            });
        PreRun {
            pass,
            half: builds_pyramid,
            change,
            source_noise,
        }
    }

    /// Measure `run`'s rows up to block row `end` against the reference in
    /// `slot`, with `motion` the whole frame's search behind them
    /// ([`Analyzer::next_frame_pre`]).
    fn measure_pre(
        &mut self,
        run: &mut PreRun,
        (slot, refs): (usize, &ReferencePictures<'_>),
        end: usize,
        motion: Option<&mut RowMotion<'_>>,
    ) {
        let dsp = &self.dsp;
        let search = self.search;
        let (next, prev, prev_levels) = match self.recon.as_ref() {
            Some(recon) => (
                &mut self.frames[self.next],
                recon.slots[slot].and(refs[slot]),
                recon.slots[slot].map(|i| &recon.pyramids[i]),
            ),
            // The reference is never the frame being written (`next` is free).
            None => match self.slots[slot] {
                Some(i) => {
                    let [next, prev] = self
                        .frames
                        .get_disjoint_mut([self.next, i])
                        .expect("the next frame is not a reference");
                    (next, Some(&prev.picture), Some(&prev.pyramid))
                }
                None => (&mut self.frames[self.next], None, None),
            },
        };
        let mut change = source_change(&mut self.kept_rows, &mut self.source_change, run.change);
        let SourceFrame { picture, pyramid } = next;
        let downsample = pyramid.downsample();
        let frame = (&*picture, prev, change.as_mut());
        if let (Some(motion), Some(reference)) = (motion, prev.zip(prev_levels)) {
            motion.search_by_rows(
                dsp,
                (picture, pyramid),
                reference,
                (&mut run.pass, frame),
                search,
            );
        } else {
            let half = run.half.then(|| (pyramid.half_to_fill(), downsample));
            run.pass.run_to(dsp, frame, end, half);
        }
    }

    /// The frame's pre-analysis once `run` has measured every row: its frame-level values from the sampled
    /// rows, and against the reconstruction the source's own change.
    fn finish_pre(&mut self, run: PreRun) -> PreAnalysis {
        let PreRun {
            pass,
            change: turn,
            source_noise,
            ..
        } = run;
        let mut pre = pass
            .finish(
                &self.frames[self.next].picture,
                source_change(&mut self.kept_rows, &mut self.source_change, turn).as_mut(),
            )
            .with_sample(self.frame_sample);
        if let Some(ChangeTurn {
            period,
            phase,
            measure: true,
        }) = turn
        {
            self.source_frames += 1;
            let cols = pre.blocks.cols();
            let sampled =
                preanalysis::SampledRows::from_grid(&self.source_change, cols, period, phase);
            pre.static_fraction = sampled.static_fraction(source_noise);
            pre.sampled = Some(sampled);
        }
        if turn.is_some_and(|t| self.source_frames >= t.period) {
            pre.source_sads = Some(self.source_change.clone());
        }
        pre
    }

    /// Whether `slot` holds a reference to match against.
    fn has_reference(&self, slot: usize, refs: &ReferencePictures<'_>) -> bool {
        match self.recon.as_ref() {
            Some(recon) => recon.slots[slot].is_some() && refs[slot].is_some(),
            None => self.slots[slot].is_some(),
        }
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
    /// [`Analyzer::pre_analyze_next`].
    #[must_use]
    pub fn next_pre(&self) -> Option<&PreAnalysis> {
        match &self.pending.as_ref()?.state {
            PreState::Done(pre) => Some(pre),
            PreState::Measuring(_) => None,
        }
    }

    /// Whether the reference `link` names holds the most recently analysed
    /// frame (so a next frame's `sad_prev` is its change from that frame).
    #[must_use]
    pub fn references_last(&self, link: FrameLink) -> bool {
        let slot = link.reference.slot;
        self.last.is_some()
            && match self.recon.as_ref() {
                Some(recon) => recon.frame_of(slot) == Some(self.serial),
                None => self.slots[slot] == Some(self.current),
            }
    }

    /// Make the most recently analysed frame the reference source of every
    /// slot in `refresh` as well: a frame analysed as an inter frame and then
    /// coded as a key frame (a scene cut) refreshes every slot.
    pub fn refresh_current(&mut self, refresh: SlotMask) {
        // Against the reconstruction the coded frame's refreshes arrive
        // through `reconstruction_refreshed`.
        if self.recon.is_some() {
            return;
        }
        // A reference needs its levels: later frames search against them.
        self.frames[self.current].build_pyramid(&self.dsp);
        for (slot, held) in self.slots.iter_mut().enumerate().take(self.slots_kept) {
            if refresh.contains(slot) {
                *held = Some(self.current);
            }
        }
        self.next = self.free_frame();
    }

    /// Against the source, the frame the next input is written into: one no
    /// slot holds, other than the most recently analysed one while a free
    /// frame is left ([`Analyzer::set_last_input_kept`] keeps one).
    fn free_frame(&self) -> usize {
        let free = |i: &usize| !self.slots.contains(&Some(*i));
        (0..self.frames.len())
            .filter(free)
            .find(|&i| i != self.current)
            .or_else(|| (0..self.frames.len()).find(free))
            .expect("one frame more than slots, so one is always free")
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
    /// the previous one.
    pub fn analyze_written(&mut self) -> &FrameAnalysis {
        self.analyze_written_timed(FrameLink::PREVIOUS, &mut NoTimer)
    }

    /// Analyse the frame written into [`Analyzer::next_frame_mut`] against
    /// the reference `link` names, reporting stage boundaries to `timer`.
    ///
    /// # Panics
    ///
    /// If `link` names a slot this analyzer does not keep.
    pub fn analyze_written_timed(
        &mut self,
        link: FrameLink,
        timer: &mut impl StageTimer,
    ) -> &FrameAnalysis {
        self.analyze_written_with(link, &NO_REFERENCE_PICTURES, None, true, timer)
    }

    /// [`Analyzer::analyze_written_timed`] with the encoder's reference
    /// pictures, which the frame is matched against when the reference
    /// source is the reconstruction ([`Analyzer::set_reference_source`]).
    pub fn analyze_written_against(
        &mut self,
        link: FrameLink,
        refs: &ReferencePictures<'_>,
        timer: &mut impl StageTimer,
    ) -> &FrameAnalysis {
        self.analyze_written_with(link, refs, None, true, timer)
    }

    /// Build missing HME pyramids (and half-resolution borders when level 1 is
    /// active) for `index` and its reference `slot`.
    fn ensure_hme_pyramids(
        &mut self,
        index: usize,
        slot: usize,
        refs: &ReferencePictures<'_>,
        timer: &mut impl StageTimer,
    ) {
        self.ensure_reference_levels(slot, refs, timer);
        self.ensure_frame_levels(index, timer);
    }

    /// The levels of the reference in `slot` (its reconstruction's, or its
    /// source frame's), built and bordered for the search.
    fn ensure_reference_levels(
        &mut self,
        slot: usize,
        refs: &ReferencePictures<'_>,
        timer: &mut impl StageTimer,
    ) {
        let dsp = self.dsp;
        let half_border = self.search.hme_level1;
        let size = (
            self.frames[self.next].picture.width(),
            self.frames[self.next].picture.height(),
        );
        if let (Some(recon), Some(picture)) = (self.recon.as_mut(), refs[slot]) {
            timed(timer, Stage::Pyramid, || {
                recon.ensure_built(&dsp, slot, picture, size, half_border);
            });
        }
        if let Some(prev) = self.slots[slot] {
            self.ensure_frame_levels(prev, timer);
        }
    }

    /// The levels of source frame `index`, built and bordered for the
    /// search.
    fn ensure_frame_levels(&mut self, index: usize, timer: &mut impl StageTimer) {
        let dsp = self.dsp;
        let frame = &mut self.frames[index];
        if !frame.pyramid.is_built() {
            timed(timer, Stage::Pyramid, || frame.build_pyramid(&dsp));
        }
        if self.search.hme_level1 {
            frame.pyramid.ensure_half_border();
        }
    }

    /// [`Analyzer::analyze_written_timed`] with optional external per-SB HME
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
    /// never take either path (identical streams).
    pub fn analyze_written_spatial(
        &mut self,
        link: FrameLink,
        external_hme: Option<&Grid<Mv>>,
        run_motion: bool,
        timer: &mut impl StageTimer,
    ) -> &FrameAnalysis {
        self.analyze_written_with(
            link,
            &NO_REFERENCE_PICTURES,
            external_hme,
            run_motion,
            timer,
        )
    }

    /// Frame `index` has been analysed: it becomes the current frame, and
    /// against the source the source of every slot in `refresh`.
    fn advance(&mut self, index: usize, refresh: SlotMask) {
        self.serial += 1;
        self.current = index;
        if self.recon.is_some() {
            self.next = (index + 1) % INPUT_FRAMES;
            return;
        }
        for (slot, held) in self.slots.iter_mut().enumerate().take(self.slots_kept) {
            if refresh.contains(slot) {
                *held = Some(index);
            }
        }
        self.next = self.free_frame();
    }

    /// The search of a frame against `slot` run right behind its
    /// pre-analysis ([`RowMotion`]), unless pre-analysis is already wholly
    /// measured ([`Analyzer::pre_analyze_next`]; a pass frame hold stopped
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
        (!pre_measured && !self.search.reads_frame_preanalysis()).then(|| RowMotion {
            seeds,
            noise_sigma,
            effort: MotionEffort::default(),
            fields: None,
        })
    }

    /// The analysis behind every `analyze_written_*` entry point.
    fn analyze_written_with(
        &mut self,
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
        let (sb_cols, sb_rows) = {
            let pic = &self.frames[self.next].picture;
            (pic.width().div_ceil(SB), pic.height().div_ceil(SB))
        };
        let external_hme = external_hme.filter(|g| g.cols() >= sb_cols && g.rows() >= sb_rows);
        let seeded = self.reuses_hme_seeds(link) || external_hme.is_some();
        let slot = link.reference.slot;
        let has_reference = self.has_reference(slot, refs);
        let skip_pyramid = seeded || !run_motion || (self.external_hme_seeded && !has_reference);
        let builds_levels = run_motion && !seeded && (!self.external_hme_seeded || has_reference);
        let last = self.last.take();
        let noise_hint = last.as_ref().map_or(0.0, |l| l.noise_sigma);
        let ratio = DistanceRatio::new(link.reference.distance, self.last_distance);
        let seeds = TemporalSeeds::of(last.as_ref().filter(|_| run_motion), ratio);
        let mut row_motion = (builds_levels && has_reference)
            .then(|| self.row_motion(slot, seeds.as_ref().map(TemporalSeeds::view), noise_hint))
            .flatten();
        if row_motion.is_some() {
            self.ensure_reference_levels(slot, refs, timer);
        }
        let pre = self.next_frame_pre(
            link,
            refs,
            skip_pyramid,
            (noise_hint, row_motion.as_mut()),
            timer,
        );
        let index = self.next;
        if builds_levels && row_motion.as_ref().is_none_or(|r| r.fields.is_none()) {
            self.ensure_hme_pyramids(index, slot, refs, timer);
        }
        let cur = &self.frames[index];
        let prev: Option<(&Picture, &Pyramid)> = match self.recon.as_ref() {
            Some(recon) => recon.slots[slot]
                .zip(refs[slot])
                .map(|(i, picture)| (picture, &recon.pyramids[i])),
            None => self.slots[slot].map(|i| (&self.frames[i].picture, &self.frames[i].pyramid)),
        };
        let repeat = self.repeat_of(&pre, last.as_ref());
        let searched = row_motion.and_then(|r| r.fields.map(|fields| (fields, r.effort)));
        let motion = prev.filter(|_| run_motion).map(|(prev, prev_levels)| {
            let dsp = &self.dsp;
            let (fields, effort) = searched.unwrap_or_else(|| {
                let inputs = motion_inputs(
                    (&cur.picture, &cur.pyramid),
                    (prev, prev_levels),
                    &pre,
                    (seeds.as_ref().map(TemporalSeeds::view), external_hme),
                    (self.search, noise_hint),
                );
                let mut effort = MotionEffort::default();
                let fields = timed(timer, Stage::Motion, || {
                    motion::search(dsp, &inputs, &mut effort)
                });
                (fields, effort)
            });
            let global = timed(timer, Stage::GlobalMotion, || {
                global::fit(
                    &fields.aggregated[2],
                    &pre.blocks,
                    cur.picture.width(),
                    cur.picture.height(),
                    self.frame_sample,
                )
            });
            MotionAnalysis {
                sb: fields.sb,
                hme: fields.hme,
                fine: fields.field_8x8,
                aggregated: fields.aggregated,
                global,
                effort,
                sample: self.frame_sample,
                reference_error: self.motion_reference_error(),
            }
        });
        let noise_sigma = frame_noise(
            noise_hint,
            &pre,
            motion.as_ref().filter(|_| link.reference.distance == 1),
            (prev.is_some(), self.recon.is_some()),
        );
        let still = self.still.update(&pre, self.still_config);
        let reconstruction_slot = (self.recon.is_some() && prev.is_some()).then_some(slot);
        self.advance(index, link.refresh);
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

/// This frame's [`SourceChange`] in its `turn`, when matching against the
/// reconstruction.
fn source_change<'a>(
    kept_rows: &'a mut Option<(Plane, Option<usize>)>,
    sads: &'a mut [u16],
    turn: Option<ChangeTurn>,
) -> Option<preanalysis::SourceChange<'a>> {
    let ChangeTurn {
        period,
        phase,
        measure,
    } = turn?;
    let (kept, _) = kept_rows.as_mut()?;
    Some(preanalysis::SourceChange {
        kept,
        sads,
        period,
        phase,
        measure,
    })
}

/// The motion search of a frame run superblock row by superblock row right
/// behind its pre-analysis ([`Analyzer::next_frame_pre`]).
struct RowMotion<'a> {
    seeds: Option<SeedView<'a>>,
    noise_sigma: f32,
    effort: MotionEffort,
    /// The frame's fields, once searched.
    fields: Option<MotionFields>,
}

impl RowMotion<'_> {
    /// Search `cur` against `reference` (both picture and levels), each
    /// superblock row once `pass` has measured its rows and the current
    /// levels hold them (`cur`'s half level is filled by `pass`, the
    /// quarter level built band by band behind it).
    fn search_by_rows(
        &mut self,
        dsp: &Dsp,
        (picture, pyramid): (&Picture, &mut Pyramid),
        reference: (&Picture, &Pyramid),
        (pass, (cur, prev, mut change)): (
            &mut preanalysis::PrePass,
            (
                &Picture,
                Option<&Picture>,
                Option<&mut preanalysis::SourceChange<'_>>,
            ),
        ),
        config: SearchConfig,
    ) {
        let height = picture.height();
        let downsample = pyramid.downsample();
        let mut search = RowSearch::new(picture.width(), height, config.hme_level1);
        let mut sb_rows = 0;
        while !search.is_done() {
            sb_rows += 1;
            pass.run_to(
                dsp,
                (cur, prev, change.as_deref_mut()),
                sb_rows * SB / preanalysis::BLOCK,
                Some((pyramid.half_to_fill(), downsample)),
            );
            pyramid.build_band(dsp, (sb_rows * SB).min(height), config.hme_level1);
            let inputs = motion_inputs(
                (picture, pyramid),
                reference,
                pass.so_far(),
                (self.seeds, None),
                (config, self.noise_sigma),
            );
            search.search_row(dsp, &inputs, &mut self.effort);
        }
        self.fields = Some(search.finish());
    }
}

/// What the motion search of `cur` against `reference` reads.
fn motion_inputs<'a>(
    (cur, cur_levels): (&'a Picture, &'a Pyramid),
    (reference, reference_levels): (&'a Picture, &'a Pyramid),
    pre: &'a PreAnalysis,
    (seeds, external_hme): (Option<SeedView<'a>>, Option<&'a Grid<Mv>>),
    (config, noise_sigma): (SearchConfig, f32),
) -> MotionInputs<'a> {
    MotionInputs {
        cur: cur.plane(PlaneIndex::Y),
        prev: reference.plane(PlaneIndex::Y),
        cur_quarter: cur_levels.quarter(),
        prev_quarter: reference_levels.quarter(),
        cur_half: cur_levels.half(),
        prev_half: reference_levels.half(),
        pre,
        last_hme: seeds.map(|s| s.hme),
        external_hme,
        last_32x32: seeds.map(|s| s.field_32x32),
        last_16x16: seeds.map(|s| s.field_16x16),
        last_global: seeds.map_or(GlobalMotion::NONE, |s| s.global),
        config,
        noise_sigma,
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

/// The running noise estimate after a frame with pre-analysis `pre`, from
/// its sampled rows. The noise model reads flat blocks' best-match SADs as
/// sensor noise; over a longer distance real change adds to them, so only a
/// frame matched against its immediate predecessor (`adjacent_motion`)
/// updates it; a first frame (no reference) starts it. Against the
/// reconstruction (`against_recon`) the source change of every block
/// (`pre.source_sads`) is read instead, once every row has been measured.
fn frame_noise(
    noise_hint: f32,
    pre: &PreAnalysis,
    adjacent_motion: Option<&MotionAnalysis>,
    (has_reference, against_recon): (bool, bool),
) -> f32 {
    match (&pre.source_sads, adjacent_motion, has_reference) {
        // Against the reconstruction every block's source change at the
        // zero vector against the input before is the measurement (on a
        // flat block motion cannot explain a difference).
        (Some(sads), _, _) => noise::update_from(
            noise_hint,
            pre.blocks.cells(),
            sads.iter().map(|&sad| u32::from(sad)),
        ),
        // Against the reconstruction best matches also hold the coding
        // error: until every row's source change is measured the estimate
        // stays.
        (None, Some(m), _) if !against_recon => noise::update(
            noise_hint,
            &pre.sample.slice(&pre.blocks, BLOCK),
            &pre.sample.slice(&m.fine, BLOCK),
        ),
        (None, _, true) => noise_hint,
        (None, _, false) => noise::first_frame(&pre.sample.slice(&pre.blocks, BLOCK)),
    }
}

fn timed<T>(timer: &mut impl StageTimer, stage: Stage, f: impl FnOnce() -> T) -> T {
    timer.begin(stage);
    let result = f();
    timer.end(stage);
    result
}
