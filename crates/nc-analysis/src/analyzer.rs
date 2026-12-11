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
use crate::motion::{AggregatedField, AuditState, EvidenceLattice, SB, SearchConfig, SeedField};
use crate::motion_analysis::{CompensableChange, StillEvidence};
pub use crate::motion_analysis::{MotionAnalysis, SceneBlocks};
use crate::mv::Mv;
use crate::noise;
use crate::preanalysis::{self, PreAnalysis, PreExtras};
use crate::pyramid::Pyramid;
use crate::refined::{
    REFINED_DRIFT_FRACTION, REFINED_LUMA_FRACTION, REFINED_STEP_FRACTION, RefinedRule,
};
use crate::still::{StillConfig, StillMap, StillTracker};

mod frame_motion;
mod pre_rows;
mod startup_profile;
#[cfg(test)]
mod tests;
use frame_motion::search_frame_motion;
use pre_rows::{PendingPre, PreState, RowMotion};
pub use startup_profile::StartupProfile;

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
    /// Building the half/quarter resolution levels, where it runs on its own.
    Pyramid,
    /// Per-block statistics and static detection (with the input's half
    /// level, which the pass fills as it reads the rows), alone: frame
    /// hold's probe ([`Analyzer::pre_analyze_source_while`]) and frames
    /// whose search runs after it.
    PreAnalysis,
    /// Zero-vector gates, quarter-resolution HME and full-pel search, where
    /// they run as a pass of their own.
    Motion,
    /// Pre-analysis with the motion search and the input's quarter-level
    /// bands run superblock row by superblock row behind it, while the rows
    /// are in cache ([`Analyzer::analyze_source_against`]): one fused pass,
    /// whose parts are not timed apart (a stage boundary per superblock row
    /// would cost more than it measures). A frame analysed this way has no
    /// [`Stage::Motion`] time and only its probe's [`Stage::PreAnalysis`].
    FusedSearch,
    /// Fitting the camera motion model.
    GlobalMotion,
}

impl Stage {
    /// Every stage, in pipeline order.
    pub const ALL: [Stage; 5] = [
        Stage::Pyramid,
        Stage::PreAnalysis,
        Stage::Motion,
        Stage::FusedSearch,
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
    /// Running estimate of the sensor-noise sigma after this frame, in
    /// half-level sample units (see `noise`). Already-compressed sources
    /// read close to zero.
    pub(crate) noise_sigma: f32,
    /// Whether a frame of this run has measured `noise_sigma` (until one
    /// has, it is the first frame's spatial guess, decaying).
    pub(crate) noise_measured: bool,
    /// Blocks that are reliably static (see `still`): static for several
    /// frames, with a static neighbourhood. `None` on a frame with a
    /// reference whose scene's change was not measured (no source levels):
    /// nothing was observed, so nothing is published.
    pub(crate) still: Option<StillMap>,
    /// Whether this input repeats the previous input frame (whatever the
    /// reference), when detected ([`Analyzer::set_repeat_detection`]).
    pub repeat: Option<bool>,
    /// The reference slot whose reconstruction `pre`'s SADs and `motion`
    /// were measured against (`None` without a reference). A consumer
    /// reusing them as measurements of its own prediction checks that it
    /// predicts from this slot's picture.
    pub(crate) reconstruction_slot: Option<usize>,
}

/// The half/quarter levels of the SOURCE of the frame each reference slot
/// holds: a coded frame's own levels, filled from its input, move here when
/// its reconstruction refreshes a slot. A slot whose reconstruction is
/// there without them is still a reference: its search reads levels built
/// from the reconstruction instead ([`SlotLevels::searchable`]), the only
/// levels here built from one.
#[derive(Debug)]
struct SlotLevels {
    /// One per slot, plus one for the next refresh.
    pyramids: Vec<Pyramid>,
    /// The levels of the frame each slot holds (`None` until a coded frame
    /// refreshes the slot).
    slots: [Option<usize>; MAX_REFERENCE_SLOTS],
    /// The analysed frame (its serial) each pyramid belongs to.
    frames: Vec<u64>,
    /// The levels of the reconstruction searched this frame, where its slot
    /// holds no source levels ([`Analyzer::ensure_reconstruction_levels`]);
    /// allocated the first time one is needed, never on a stream whose
    /// slots all hold their source's levels.
    reconstruction: Option<Pyramid>,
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
            reconstruction: None,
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

    /// Every slot in `refresh` now holds the levels `from` holds: the
    /// refreshing frame's picture is a copy of that slot's (a repeat frame),
    /// so its source is that slot's source.
    fn copy(&mut self, refresh: SlotMask, from: usize) {
        let held = self.slots[from];
        let slot_count = self.pyramids.len() - 1;
        for (slot, levels) in self.slots.iter_mut().enumerate().take(slot_count) {
            if refresh.contains(slot) {
                *levels = held;
            }
        }
    }

    /// Whether `slot` holds the source levels of analysed frame `frame`.
    fn holds_frame(&self, slot: usize, frame: u64) -> bool {
        self.of(slot).is_some() && self.slots[slot].is_some_and(|i| self.frames[i] == frame)
    }

    /// The levels of the frame `slot` holds, where they hold its source's
    /// half level: the test of whether the scene's change can be measured
    /// against the slot.
    fn of(&self, slot: usize) -> Option<&Pyramid> {
        let levels = &self.pyramids[self.slots[slot]?];
        levels.holds_half().then_some(levels)
    }

    /// The picture in `refs` for `slot` where a coded frame has refreshed the
    /// slot ([`Analyzer::reconstruction_refreshed`]): the one test of whether
    /// a slot holds a reference. The encoder's buffer for a slot no coded
    /// frame has filled yet (a first frame's) is no reference.
    fn committed_picture<'a>(
        &self,
        slot: usize,
        refs: &ReferencePictures<'a>,
    ) -> Option<&'a Picture> {
        refs[slot].filter(|_| self.slots[slot].is_some())
    }

    /// The levels a search of `slot` reads: its source's
    /// ([`SlotLevels::of`]), else its reconstruction's where this frame built
    /// them ([`Analyzer::ensure_reconstruction_levels`]).
    fn searchable(&self, slot: usize) -> Option<&Pyramid> {
        self.of(slot).or_else(|| {
            self.reconstruction
                .as_ref()
                .filter(|levels| levels.holds_half())
        })
    }

    /// Build levels of `picture`, the reconstruction a slot without source
    /// levels holds, for its search this frame: both levels of its `width`
    /// x `height` visible area, the half level bordered when `half_border`.
    fn build_reconstruction(
        &mut self,
        dsp: &Dsp,
        picture: &Picture,
        (width, height): (usize, usize),
        half_border: bool,
    ) {
        let levels = self.reconstruction.get_or_insert_with(|| {
            Pyramid::new(width, height).expect("the slots' levels have this size")
        });
        levels.invalidate();
        let luma = picture.plane(PlaneIndex::Y).view();
        let visible = luma
            .sub_view(0, 0, width, height)
            .expect("a reference picture covers the analysed size");
        levels.build_view(dsp, &visible);
        if half_border {
            levels.ensure_half_border();
        }
    }

    /// Forget the reconstruction levels an earlier frame built.
    fn forget_reconstruction(&mut self) {
        if let Some(levels) = self.reconstruction.as_mut() {
            levels.invalidate();
        }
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
        // A resized slot's reconstruction levels are built again when read.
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
    /// The frame size analysed (luma samples).
    size: (usize, usize),
    /// The levels of the input being analysed, all that is kept of it: the
    /// half level filled by pre-analysis, the quarter level built where a
    /// search or a later frame needs it. They move to the reference slots
    /// the frame's reconstruction refreshes
    /// ([`Analyzer::reconstruction_refreshed`]).
    input_levels: Pyramid,
    /// The source-built levels of the frame each reference slot holds.
    levels: SlotLevels,
    /// Reference slots served (1 to [`MAX_REFERENCE_SLOTS`]).
    slots_kept: usize,
    /// Frames analysed so far: the serial of the most recent one.
    serial: u64,
    /// The serial of the last frame coded from its own input, whose source
    /// is the picture a decoder shows until the next such frame (a repeat
    /// frame shows its reference's: [`Analyzer::repeat_refreshed`]).
    shown: Option<u64>,
    last: Option<FrameAnalysis>,
    /// Reference distance the last frame's motion was measured over.
    last_distance: u32,
    search: SearchConfig,
    /// The predictive search's audit share, learned over the stream
    /// (`motion::AuditState`).
    audit: AuditState,
    still: StillTracker,
    still_config: StillConfig,
    /// Detect [`FrameAnalysis::repeat`].
    detect_repeats: bool,
    /// What pre-analysis measures beside its statistics
    /// ([`Analyzer::set_row_marks`], [`Analyzer::set_chroma_cells`]).
    pre_extras: PreExtras,
    /// Normal inter frames receive external HME centres (`analyze_written_spatial`),
    /// so [`Analyzer::pre_analyze_next`] and frame 0 skip building pyramid levels.
    external_hme_seeded: bool,
    /// The fractions of the coding's sample step and of a cell's mean
    /// luma a refined cell's change may reach, and of that limit its
    /// signed change may reach (`refined.rs`).
    refined_fractions: (f32, f32, f32),
    /// Pre-analysis of the written next frame, computed ahead of its
    /// analysis ([`Analyzer::pre_analyze_next`]), which reuses it.
    pending: Option<PendingPre>,
    /// With [`Analyzer::set_keeps_undo`], the state the most recent
    /// analysis replaced, which [`Analyzer::undo_analysis`] restores.
    undo: Option<Undo>,
    keeps_undo: bool,
}

/// The analyzer's state from before the most recent analysis: what the next
/// frame's analysis reads (its seeds, noise and repeat test, the audit, the
/// still runs). The reference levels built on the way are caches of the
/// reference pictures and stay valid.
#[derive(Debug)]
struct Undo {
    last: Option<FrameAnalysis>,
    last_distance: u32,
    audit: AuditState,
    still: StillTracker,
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
        Ok(Self {
            dsp,
            size: (width, height),
            input_levels: Pyramid::new(width, height)?,
            levels: SlotLevels::new(width, height, slots)?,
            slots_kept: slots,
            serial: 0,
            shown: None,
            last: None,
            last_distance: 1,
            search: SearchConfig::default(),
            audit: AuditState::default(),
            still: StillTracker::new(
                width.div_ceil(preanalysis::BLOCK),
                height.div_ceil(preanalysis::BLOCK),
            ),
            still_config: StillConfig::default(),
            detect_repeats: false,
            pre_extras: PreExtras::default(),
            external_hme_seeded: false,
            refined_fractions: (
                REFINED_STEP_FRACTION,
                REFINED_LUMA_FRACTION,
                REFINED_DRIFT_FRACTION,
            ),
            pending: None,
            undo: None,
            keeps_undo: false,
        })
    }

    /// Continue at `width` x `height`, for an encoder that changes its
    /// coded picture size without a key frame: the source half level of
    /// every reference slot is resampled to the new size
    /// (`nc_dsp::resample`, once per switch), so the next frame is matched
    /// against them as usual. The previous frame's vectors no
    /// longer seed the search, and the stillness history restarts; the
    /// noise estimate carries over.
    ///
    /// # Errors
    ///
    /// As [`Analyzer::new`].
    pub fn resize(&mut self, width: usize, height: usize) -> Result<()> {
        let input_levels = Pyramid::new(width, height)?;
        self.levels = self.levels.resized(width, height)?;
        self.input_levels = input_levels;
        self.size = (width, height);
        self.pending = None;
        self.undo = None;
        if let Some(last) = self.last.as_mut() {
            last.motion = None;
        }
        self.still = StillTracker::new(
            width.div_ceil(preanalysis::BLOCK),
            height.div_ceil(preanalysis::BLOCK),
        );
        Ok(())
    }

    /// Whether the next analysis keeps the state it replaces, so that
    /// [`Analyzer::undo_analysis`] can restore it (an input that may still be
    /// dropped after its analysis). Off by default: keeping it copies the
    /// still runs.
    pub fn set_keeps_undo(&mut self, keeps: bool) {
        self.keeps_undo = keeps;
    }

    /// The state the next analysis replaces, with `set_keeps_undo` on
    /// (its `last` is filled in once the analysis has read it).
    fn undo_point(&self) -> Option<Undo> {
        self.keeps_undo.then(|| Undo {
            last: None,
            last_distance: self.last_distance,
            audit: self.audit,
            still: self.still.clone(),
        })
    }

    /// Forget the most recent analysis (its input was not coded): the next
    /// frame is analysed as if that input had never been, as an input
    /// dropped before its analysis. Only after an analysis made with
    /// [`Analyzer::set_keeps_undo`] on.
    ///
    /// # Panics
    ///
    /// Without such an analysis to undo.
    pub fn undo_analysis(&mut self) {
        let undo = self.undo.take().expect("an analysis kept for undo");
        self.last = undo.last;
        self.last_distance = undo.last_distance;
        self.audit = undo.audit;
        self.still = undo.still;
        self.serial -= 1;
    }

    /// The reconstruction of the most recently analysed frame now fills
    /// every slot in `refresh` (the encoder's actual refreshes, a scene
    /// cut's included): the frame's own levels, filled from its input,
    /// become those slots', and the frames predicted from them measure the
    /// scene's change and search their levels against them.
    pub fn reconstruction_refreshed(&mut self, refresh: SlotMask) {
        self.levels
            .refresh(refresh, self.serial, &mut self.input_levels);
        self.shown = Some(self.serial);
    }

    /// The last analysed frame was coded as a repeat frame, a copy of the
    /// reconstruction in slot `from`, and refreshed every slot in `refresh`
    /// with it: those slots take `from`'s source levels, and the picture
    /// shown is still that source (frame hold compares the next input with
    /// it, so a run of near-repeats cannot drift: `nc-encoder` `hold.rs`).
    pub fn repeat_refreshed(&mut self, refresh: SlotMask, from: usize) {
        self.levels.copy(refresh, from);
    }

    /// Whether `slot` holds the source levels of the picture shown (the last
    /// frame coded from its own input): the scene's change the input's
    /// pre-analysis measures against that slot is then its change from the
    /// picture shown.
    #[must_use]
    pub fn slot_holds_shown_source(&self, slot: usize) -> bool {
        self.shown
            .is_some_and(|shown| self.levels.holds_frame(slot, shown))
    }

    /// Heap bytes of every sample buffer the analyzer keeps between
    /// frames, all of them downscaled levels: the input's half and quarter
    /// level, one pair per reference slot and one for the next refresh, and
    /// a reconstruction's pair where one was searched without its source's.
    /// No input is kept at its own resolution.
    #[must_use]
    pub fn level_bytes(&self) -> usize {
        let slots = self
            .levels
            .pyramids
            .iter()
            .chain(&self.levels.reconstruction);
        self.input_levels.allocated_bytes() + slots.map(Pyramid::allocated_bytes).sum::<usize>()
    }

    /// Set how much the motion search does (default: SVT M12's search).
    /// Out-of-range window sizes are clamped.
    pub fn set_search_config(&mut self, config: SearchConfig) {
        let (per_bit, audit_frame) = (self.search.mv_cost_per_bit, self.search.predict.audit.frame);
        let motion_evidence = self.search.motion_evidence;
        self.search = config.clamped();
        self.search.mv_cost_per_bit = per_bit;
        self.search.predict.audit.frame = audit_frame;
        self.search.motion_evidence = motion_evidence;
    }

    /// The lattice on which the next frame's search counts its motion
    /// evidence ([`SearchConfig::motion_evidence`]; `None`: not counted).
    pub fn set_motion_evidence(&mut self, lattice: Option<EvidenceLattice>) {
        self.search.motion_evidence = lattice;
    }

    /// Whether the next frame is one the predictive search audits (a base
    /// frame: `motion::AuditConfig::frame`).
    pub fn set_audit_frame(&mut self, audited: bool) {
        self.search.predict.audit.frame = audited;
    }

    /// Set the motion search's price of a vector bit in SAD units
    /// ([`SearchConfig::mv_cost_per_bit`]), the frame's own.
    pub fn set_mv_cost_per_bit(&mut self, per_bit: f32) {
        self.search.mv_cost_per_bit = per_bit;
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
        self.pre_extras.row_marks = enabled;
    }

    /// Whether pre-analysis measures each whole 16x16 unit's chroma cells
    /// against the reconstruction (`chroma_cells.rs`): for a coding that
    /// asks the static skip's test of its blocks.
    pub fn set_chroma_cells(&mut self, enabled: bool) {
        self.pre_extras.chroma_cells = enabled;
    }

    /// Whether normal inter frames receive external HME centres
    /// ([`Analyzer::analyze_written_spatial`]), so [`Analyzer::pre_analyze_next`]
    /// and unreferenced initial frames skip building pyramid levels up front.
    pub fn set_external_hme_seeded(&mut self, seeded: bool) {
        self.external_hme_seeded = seeded;
    }

    /// The fractions of the frame's sample step (`step`) and of a cell's
    /// mean luma (`luma`, 0 = none) under which a cell's zero-vector change
    /// against the reconstruction leaves it refined, and of that limit its
    /// signed change may reach (`drift`, 1 = none) (`refined.rs`; defaults
    /// [`REFINED_STEP_FRACTION`], [`REFINED_LUMA_FRACTION`],
    /// [`REFINED_DRIFT_FRACTION`]).
    pub fn set_refined_fractions(&mut self, step: f32, luma: f32, drift: f32) {
        self.refined_fractions = (step, luma, drift);
    }

    /// The next frame's refined rule with the source's level noise
    /// `noise_sigma`.
    pub(crate) fn refinement(&self, noise_sigma: f32) -> RefinedRule {
        RefinedRule::new(
            self.refined_fractions.0,
            self.refined_fractions.1,
            self.refined_fractions.2,
            noise_sigma,
        )
    }

    /// [`FrameAnalysis::repeat`] of a frame with pre-analysis `pre`, the
    /// previous input's analysis being `last`.
    fn repeat_of(&self, pre: &PreAnalysis, last: Option<&FrameAnalysis>) -> Option<bool> {
        self.detect_repeats
            .then(|| last.is_some_and(|l| preanalysis::repeats(pre, &l.pre)))
    }

    /// A new input: any pre-analysis or levels of the one before are
    /// stale. Call it once per input, before the first pass over it
    /// ([`Analyzer::pre_analyze_source_while`] or
    /// [`Analyzer::analyze_source_against`]): the input itself is never
    /// kept, every pass reads it in place from the caller's frame.
    pub fn begin_input(&mut self) {
        self.pending = None;
        self.input_levels.invalidate();
    }

    /// Pre-analyse the input (begun by [`Analyzer::begin_input`], read in
    /// place from `cur`) against the reference `link` names, before the
    /// rest of its analysis (frame hold decides from it whether to analyse
    /// and code the frame at all; [`Analyzer::next_pre`]). The frame's
    /// analysis against the same reference reuses it, so this costs nothing
    /// extra. It also fills the frame's half-resolution level (the scene's
    /// change is measured on it). `refs` are the encoder's reference
    /// pictures, the ones the frame's analysis will be given.
    pub fn pre_analyze_source_against(
        &mut self,
        cur: &mut SourceFetch<'_>,
        link: FrameLink,
        refs: &ReferencePictures<'_>,
        timer: &mut impl StageTimer,
    ) {
        self.pre_analyze_source_while(cur, (link, refs), timer, |_, _, _| true);
    }

    /// [`Analyzer::pre_analyze_source_against`] for a reader that may know
    /// its answer before every row is measured (frame hold, whose repeat
    /// test fails at the first changed block): after each strip of rows,
    /// `keep_going` sees the analysis so far, the last frame's, and the rows
    /// just measured, and the pass stops where it returns `false`. The
    /// frame's analysis then measures the rest (its search right behind it).
    /// Returns whether every row was measured with `keep_going` true; only
    /// then is [`Analyzer::next_pre`] the frame's.
    pub fn pre_analyze_source_while(
        &mut self,
        cur: &mut SourceFetch<'_>,
        (link, refs): (FrameLink, &ReferencePictures<'_>),
        timer: &mut impl StageTimer,
        mut keep_going: impl FnMut(&PreAnalysis, Option<&PreAnalysis>, Range<usize>) -> bool,
    ) -> bool {
        self.pending = None;
        let source_noise = self.last.as_ref().map_or(0.0, |l| l.noise_sigma);
        let slot = link.reference.slot;
        let mut run = self.start_pre(source_noise);
        let rows = run.pass.rows();
        let mut kept = true;
        while run.pass.done() < rows {
            let before = run.pass.done();
            // The probe's rows are pre-analysis the frame's analysis does
            // not measure again: timed as such.
            timed(timer, Stage::PreAnalysis, || {
                self.measure_pre(cur, &mut run, (slot, refs), before + 1, None);
            });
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

    /// The input's pre-analysis against the reference `link` names: the one
    /// [`Analyzer::pre_analyze_source_against`] left (continued where frame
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
        cur: &mut SourceFetch<'_>,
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
                PreState::Done(pre) => {
                    // Measured ahead (frame hold) before this frame's step
                    // was set.
                    let mut pre = *pre;
                    pre.refined = self.refinement(source_noise);
                    return pre;
                }
                PreState::Measuring(run) => *run,
            },
            _ => self.start_pre(source_noise),
        };
        let rows = run.pass.rows();
        let stage = if motion.is_some() {
            Stage::FusedSearch
        } else {
            Stage::PreAnalysis
        };
        timed(timer, stage, || {
            self.measure_pre(cur, &mut run, (slot, refs), rows, motion);
        });
        run.pass.finish()
    }

    /// The begun input's pre-analysis, after
    /// [`Analyzer::pre_analyze_source_against`].
    #[must_use]
    pub fn next_pre(&self) -> Option<&PreAnalysis> {
        match &self.pending.as_ref()?.state {
            PreState::Done(pre) => Some(pre),
            PreState::Measuring(_) => None,
        }
    }

    /// The analysis of the most recently analysed frame, if any.
    #[must_use]
    pub fn analysis(&self) -> Option<&FrameAnalysis> {
        self.last.as_ref()
    }

    /// Analyse the input (begun by [`Analyzer::begin_input`], read in place
    /// from `cur`) against the reference `link` names: `refs` are the
    /// encoder's reference pictures, which the frame is matched against (a
    /// frame whose slot holds no picture is analysed without a reference;
    /// one whose slot keeps no source levels, without the scene's change).
    /// Stage boundaries are reported to `timer`.
    ///
    /// # Panics
    ///
    /// If `link` names a slot this analyzer does not keep.
    pub fn analyze_source_against(
        &mut self,
        cur: &mut SourceFetch<'_>,
        link: FrameLink,
        refs: &ReferencePictures<'_>,
        timer: &mut impl StageTimer,
    ) -> &FrameAnalysis {
        self.analyze_source_spatial(cur, link, refs, None, true, timer)
    }

    /// Build missing HME pyramids (and half-resolution borders when level 1 is
    /// active) for the input and its reference `slot`.
    fn ensure_hme_pyramids(
        &mut self,
        cur: &mut SourceFetch<'_>,
        slot: usize,
        timer: &mut impl StageTimer,
    ) {
        self.ensure_reference_levels(slot, timer);
        self.ensure_input_levels(cur, timer);
    }

    /// Levels for the search of `picture`, the reconstruction in `slot`,
    /// where the slot keeps no source levels
    /// ([`SlotLevels::build_reconstruction`]): nothing on a frame whose slot
    /// keeps them.
    fn ensure_reconstruction_levels(
        &mut self,
        (slot, picture): (usize, Option<&Picture>),
        timer: &mut impl StageTimer,
    ) {
        // The dispatch table is borrowed, not copied (it is kilobytes, and
        // this runs on every frame).
        let (dsp, size, half_border) = (&self.dsp, self.size, self.search.hme_level1);
        let levels = &mut self.levels;
        match picture.filter(|_| levels.of(slot).is_none()) {
            Some(picture) => timed(timer, Stage::Pyramid, || {
                levels.build_reconstruction(dsp, picture, size, half_border);
            }),
            None => levels.forget_reconstruction(),
        }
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

    /// The input's levels, built and bordered for the search.
    fn ensure_input_levels(&mut self, cur: &mut SourceFetch<'_>, timer: &mut impl StageTimer) {
        let dsp = self.dsp;
        let (width, height) = self.size;
        let levels = &mut self.input_levels;
        if !levels.is_built() {
            timed(timer, Stage::Pyramid, || {
                let luma = cur.fetch_luma(0..width, 0..height);
                levels.build_view(&dsp, &luma.block(0, 0, width, height));
            });
        }
        if self.search.hme_level1 {
            levels.ensure_half_border();
        }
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

    /// [`Analyzer::analyze_source_against`] with optional external per-SB HME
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
    pub fn analyze_source_spatial(
        &mut self,
        cur: &mut SourceFetch<'_>,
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
        let size = self.size;
        let (sb_cols, sb_rows) = (size.0.div_ceil(SB), size.1.div_ceil(SB));
        let external_hme = external_hme.filter(|g| g.cols() >= sb_cols && g.rows() >= sb_rows);
        let seeded = external_hme.is_some();
        let slot = link.reference.slot;
        // A slot is a reference when it holds a reconstruction, whether or
        // not its source's levels are kept: they add the scene's evidence,
        // which is otherwise unknown.
        let reference = self.levels.committed_picture(slot, refs);
        let has_reference = reference.is_some();
        self.ensure_reconstruction_levels((slot, reference.filter(|_| run_motion)), timer);
        let builds_levels = run_motion && !seeded && (!self.external_hme_seeded || has_reference);
        let last = self.last.take();
        let undo = self.undo_point();
        let noise_hint = last.as_ref().map_or(0.0, |l| l.noise_sigma);
        let ratio = DistanceRatio::new(link.reference.distance, self.last_distance);
        // The predictive search's frame-dependent settings.
        self.search.distance = link.reference.distance;
        self.search.predict.audit.share = self.audit.share();
        self.search.predict.audit.phase = self.serial as u32;
        let seeds = TemporalSeeds::of(last.as_ref().filter(|_| run_motion), ratio);
        let mut row_motion = (builds_levels && has_reference)
            .then(|| self.row_motion(slot, seeds.as_ref().map(TemporalSeeds::view), noise_hint))
            .flatten();
        if row_motion.is_some() {
            self.ensure_reference_levels(slot, timer);
        }
        let pre = self.next_frame_pre(cur, link, refs, (noise_hint, row_motion.as_mut()), timer);
        if builds_levels && row_motion.as_ref().is_none_or(|r| r.fields.is_none()) {
            self.ensure_hme_pyramids(cur, slot, timer);
        }
        // The search reads the reference's source levels, or its
        // reconstruction's where those are not kept; where pre-analysis has
        // no scene grid its gates read the scene's change as unknown and
        // search.
        let prev: Option<(&Picture, &Pyramid)> = reference.zip(self.levels.searchable(slot));
        let repeat = self.repeat_of(&pre, last.as_ref());
        let searched = row_motion.and_then(|r| r.fields);
        let motion = prev.filter(|_| run_motion).map(|(prev, prev_levels)| {
            let fields = searched.unwrap_or_else(|| {
                search_frame_motion(
                    &self.dsp,
                    cur,
                    (size, &self.input_levels),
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
            let compensable = CompensableChange::of(&fields.sb, &pre);
            let still_evidence = self.search.motion_evidence.and_then(|lattice| {
                StillEvidence::of(&fields.sb, (pre.blocks.cols(), pre.blocks.rows()), lattice)
            });
            MotionAnalysis {
                sb: fields.sb,
                mc_sad_total: fields.mc_sad_total,
                hme: fields.hme,
                fine: fields.field_8x8,
                aggregated: fields.aggregated,
                global,
                compensable,
                still_evidence,
            }
        });
        if let Some(motion) = motion.as_ref().filter(|_| self.search.predict.audit.frame) {
            self.audit
                .update(motion.sb.cells().iter().map(|stats| stats.audit));
        }
        let noise_measured = last.as_ref().is_some_and(|l| l.noise_measured);
        let (noise_sigma, noise_measured) = frame_noise(
            (noise_hint, noise_measured),
            &pre,
            motion.as_ref().filter(|_| link.reference.distance == 1),
            has_reference,
        );
        // A frame matched against a reference without the scene's change
        // observed no block as static or moving: its map is unknown, and
        // the runs it would have continued break (their continuity was not
        // observed). A frame without a reference starts every run as before.
        let still = if has_reference && pre.scene_sads.is_none() {
            self.still.break_runs();
            None
        } else {
            Some(self.still.update(&pre, self.still_config))
        };
        let reconstruction_slot = has_reference.then_some(slot);
        self.serial += 1;
        self.undo = undo.map(|undo| Undo { last, ..undo });
        self.last_distance = link.reference.distance;
        self.last.insert(FrameAnalysis {
            pre,
            motion,
            noise_sigma,
            noise_measured,
            still,
            repeat,
            reconstruction_slot,
        })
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
    (noise_hint, measured_before): (f32, bool),
    pre: &PreAnalysis,
    adjacent_motion: Option<&MotionAnalysis>,
    has_reference: bool,
) -> (f32, bool) {
    if !has_reference {
        return (noise::first_frame(pre.blocks.cells()), false);
    }
    let Some(runs) = adjacent_motion.and_then(|m| m.still_changes(pre)) else {
        return (noise_hint, measured_before);
    };
    let measured = noise::frame_sigma(runs);
    let sigma = noise::update(noise_hint, measured, measured_before);
    (sigma, measured_before || measured.is_some())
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
