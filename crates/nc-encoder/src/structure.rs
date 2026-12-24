//! The reference/GOP manager: which earlier frame each frame predicts from,
//! which reference slots it replaces, and its temporal layer.
//!
//! Structures (`docs/ARCHITECTURE.md` §6.1; SVT-AV1 real-time `--hierarchical-levels`,
//! `docs/reference/svt-av1-m12-rtc.md` §1 "Reference structure"):
//!
//! ```text
//! flat (1 layer)   T0 <- T0 <- T0 <- T0 ...           every frame refreshes slot 0
//! L1T2 (2 layers)  T0 <- T1   T0 <- T1 ...            period 2
//!                  pos 0: T0, refs slot 0 (previous T0), refreshes slot 0
//!                  pos 1: T1, refs slot 0, non-reference
//! L1T3 (3 layers)  period 4
//!                  pos 0: T0, refs slot 0 (previous T0), refreshes slot 0
//!                  pos 1: T2, refs slot 0, non-reference
//!                  pos 2: T1, refs slot 0, refreshes slot 1
//!                  pos 3: T2, refs slot 1, non-reference
//! ```
//!
//! With a frame of delay (`structure.delay_frames`, `delay.rs`) also the B
//! patterns, whose anchors are coded before the picture shown just before them
//! (the numbers are display places in the mini-GOP):
//!
//! ```text
//! pairs            period 2
//!                  pos 0: 2, T0, refs base, becomes the new base
//!                  pos 1: 1, top, refs the old base and the new one, non-reference
//! layered pairs    period 4
//!                  pos 0: 2, T1, refs base, refreshes spare
//!                  pos 1: 1, top, refs base and spare, non-reference
//!                  pos 2: 4, T0, refs base, refreshes base
//!                  pos 3: 3, top, refs spare and base, non-reference
//! ```
//!
//! **Any pattern can follow any other.** The structure keeps two slots. The
//! *base* slot holds the newest T0 picture; the other, the *spare*, a
//! picture only the mini-GOP in progress reads. Every pattern's first picture
//! reads the base slot alone and every mini-GOP leaves its newest T0 there. A
//! new base written to the spare slot swaps the two, which only the B patterns
//! do: a stream coded without delay has its base in slot 0 throughout.
//!
//! **A cut.** A picture whose partner is not coded before it (a key follows, or
//! a repeat, or nothing) is coded in order as a flat one and ends its mini-GOP.
//!
//! An adaptive structure (`TemporalStructure::adaptive`) chooses flat,
//! L1T2 or (in a three-layer stream, under stricter limits) L1T3 per
//! mini-GOP from the camera and scene motion the analysis measures,
//! switching at T0 frames only. Every mini-GOP keeps the stream's
//! signalling: an L1T2 mini-GOP of a three-layer stream labels its leaf T2.
//!
//! Without delay every frame references exactly one earlier frame, so coding
//! order is display order. T0 frames reference only T0 frames,
//! and top-layer frames are never referenced, so a decoder can drop the top
//! layer (or keep T0 alone) and still decode what is left. A key frame
//! refreshes every slot and restarts the pattern at position 0.

use nc_analysis::grid::Grid;
use nc_analysis::link::{FrameLink, MAX_REFERENCE_SLOTS, ReferenceLink, SlotMask};
use nc_analysis::mv::Mv;

use crate::block_motion::BlockMotion;
use crate::layer::LayerPosition;
use crate::params::LayerParams;
use crate::rate_control::api::{
    CodingPlace, Complexity, PatternSet, ReorderedPicture, TemporalPattern,
};

/// Most temporal layers supported.
pub const MAX_TEMPORAL_LAYERS: u8 = 3;

/// Everything the structure decides for one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameReferences {
    /// Temporal layer and mini-GOP position.
    pub position: LayerPosition,
    /// The slot inter prediction reads, and how many frames back it is.
    /// Key frames carry the reference their position would use, for
    /// the analysis only.
    pub reference: ReferenceLink,
    /// Slots this frame's reconstruction replaces (empty: non-reference).
    pub refresh: SlotMask,
    /// A second slot inter blocks may predict from, holding an older frame
    /// than `reference` (`second_reference.rs`); `None` in a
    /// single-reference stream.
    pub secondary: Option<ReferenceLink>,
    /// What the frame is in its B pattern; `None` in a pattern coded in
    /// order.
    pub reordered: Option<ReorderedPicture>,
    /// The structure's slots that frames after this one still read, besides
    /// those it refreshes.
    pub kept: SlotMask,
    /// Where the frame's adapted entropy context comes from and goes, when
    /// that is not its primary reference (`context_chain.rs`): never a
    /// picture any frame predicts from.
    pub context: ContextLink,
}

/// A frame's entropy-context chain beside its pixel references
/// (`context_chain.rs`): the slot whose saved coding context the frame
/// starts from instead of its primary reference's, and the slot it saves
/// its own in. Neither slot is predicted from, so neither changes which
/// frames a layer drop removes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContextLink {
    /// The slot (and the frame it holds, by distance) whose context this
    /// frame loads; `None`: its primary reference's.
    pub load: Option<ReferenceLink>,
    /// The slot this frame saves its context in (with its picture, which
    /// nothing predicts from); `None`: only its `refresh` slots.
    pub save: Option<usize>,
}

impl ContextLink {
    /// The context follows the pixel references: load the primary's, save
    /// with `refresh`.
    pub const PRIMARY: ContextLink = ContextLink {
        load: None,
        save: None,
    };
}

impl FrameReferences {
    /// An inter frame of a flat chain: references the previous frame in
    /// slot 0 and replaces it.
    pub const FLAT: FrameReferences = FrameReferences {
        position: LayerPosition::FLAT,
        reference: FrameLink::PREVIOUS.reference,
        refresh: FrameLink::PREVIOUS.refresh,
        secondary: None,
        reordered: None,
        kept: SlotMask::only(0),
        context: ContextLink::PRIMARY,
    };

    /// Whether `secondary` holds a frame shown after this one, coded before
    /// it: its distance counts forwards.
    #[must_use]
    pub fn secondary_follows(&self) -> bool {
        self.place() == CodingPlace::Between
    }

    /// The slot of the picture temporal motion candidates come from: the
    /// reference's, or the secondary's where it follows the frame, whose vectors
    /// cross it.
    #[must_use]
    pub fn collocated_slot(&self) -> usize {
        self.secondary
            .filter(|_| self.secondary_follows())
            .unwrap_or(self.reference)
            .slot
    }

    /// Whether the frame is shown after the one coded next.
    #[must_use]
    pub fn shown_later(&self) -> bool {
        self.place() == CodingPlace::Anchor
    }

    /// Whether the frame repairs a loss from the long-term reference (`ltr.rs`):
    /// no other frame's first reference is outside the structure's slots.
    #[must_use]
    pub fn is_recovery(&self) -> bool {
        self.reference.slot >= STRUCTURE_SLOTS
    }

    fn place(&self) -> CodingPlace {
        self.reordered
            .map_or(CodingPlace::InOrder, |picture| picture.place)
    }

    /// Whether the frame ends its B pattern's mini-GOP early.
    fn is_cut(&self) -> bool {
        self.reordered
            .is_some_and(|picture| picture.place == CodingPlace::InOrder)
    }

    /// The pattern of the frame's mini-GOP.
    #[must_use]
    pub fn pattern(&self) -> TemporalPattern {
        self.reordered.map_or_else(
            || {
                TemporalPattern::of_layers(self.position.pattern_layers())
                    .unwrap_or(TemporalPattern::Flat)
            },
            |picture| picture.pattern,
        )
    }

    /// The frame's layer in its pattern, whether or not the stream signals it:
    /// 0 for the frames later mini-GOPs predict from.
    #[must_use]
    pub fn layer(&self) -> u8 {
        self.reordered
            .map_or(self.position.layer, |picture| picture.layer)
    }

    /// The temporal id the frame is signalled with.
    #[must_use]
    pub fn temporal_id(&self) -> u8 {
        self.reordered
            .map_or(self.position.layer, |picture| picture.temporal_id)
    }

    /// Whether no frame predicts from this frame's picture (the top temporal
    /// layer): the one definition every "disposable" test reads. A context
    /// chain's save slot ([`ContextLink::save`]) does not count: its
    /// picture is never a prediction source.
    #[must_use]
    pub fn is_disposable(&self) -> bool {
        self.refresh.is_empty()
    }

    /// The slots the coded frame replaces in the bitstream: its `refresh`
    /// slots and the slot its context chain saves in
    /// ([`ContextLink::save`]), whose picture nothing predicts from.
    #[must_use]
    pub fn coded_refresh(&self) -> SlotMask {
        match self.context.save {
            Some(slot) => SlotMask(self.refresh.0 | SlotMask::only(slot).0),
            None => self.refresh,
        }
    }

    /// The secondary reference's distance over the primary's, when the
    /// frame has one: motion measured against the primary is scaled by it
    /// to seed the secondary's search. Negative where the secondary follows
    /// the frame: motion towards it points the other way.
    #[must_use]
    pub fn secondary_ratio(&self) -> Option<f32> {
        let primary = self.reference.distance.max(1) as f32;
        let direction = if self.secondary_follows() { -1.0 } else { 1.0 };
        self.secondary
            .map(|link| direction * link.distance as f32 / primary)
    }

    /// The analysis link of this frame.
    #[must_use]
    pub fn link(&self) -> FrameLink {
        FrameLink {
            reference: self.reference,
            refresh: self.refresh,
        }
    }
}

/// Slots a structure reads from: the base and the spare.
pub(crate) const STRUCTURE_SLOTS: usize = 2;

/// One of the structure's two slots, by what it holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// The newest T0 frame.
    Base,
    /// A frame the mini-GOP in progress reads.
    Spare,
}

/// What a frame's reconstruction replaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Replaces {
    /// Nothing: no frame predicts from it.
    Nothing,
    /// The frame in this slot.
    In(Slot),
    /// The spare slot's frame, and the slot becomes the base; the old base
    /// can still be read, as the spare.
    NewBase,
}

/// One position of a mini-GOP pattern, in coding order.
#[derive(Debug, Clone, Copy)]
struct PatternEntry {
    place: CodingPlace,
    layer: u8,
    reads: Slot,
    /// The anchor shown after the frame, which it reads too.
    following: Option<Slot>,
    replaces: Replaces,
}

const fn in_order(layer: u8, reads: Slot, replaces: Replaces) -> PatternEntry {
    PatternEntry {
        place: CodingPlace::InOrder,
        layer,
        reads,
        following: None,
        replaces,
    }
}

const fn anchor(layer: u8, replaces: Replaces) -> PatternEntry {
    PatternEntry {
        place: CodingPlace::Anchor,
        ..in_order(layer, Slot::Base, replaces)
    }
}

const fn between(layer: u8, reads: Slot, following: Slot) -> PatternEntry {
    PatternEntry {
        place: CodingPlace::Between,
        following: Some(following),
        ..in_order(layer, reads, Replaces::Nothing)
    }
}

/// A frame of a flat chain, and one that cuts a B pattern's mini-GOP.
const FLAT_ENTRY: PatternEntry = in_order(0, Slot::Base, Replaces::In(Slot::Base));

const TWO_LAYER: [PatternEntry; 2] = [FLAT_ENTRY, in_order(1, Slot::Base, Replaces::Nothing)];

const THREE_LAYER: [PatternEntry; 4] = [
    FLAT_ENTRY,
    in_order(2, Slot::Base, Replaces::Nothing),
    in_order(1, Slot::Base, Replaces::In(Slot::Spare)),
    in_order(2, Slot::Spare, Replaces::Nothing),
];

const PAIRS: [PatternEntry; 2] = [
    anchor(0, Replaces::NewBase),
    between(1, Slot::Spare, Slot::Base),
];

const LAYERED_PAIRS: [PatternEntry; 4] = [
    anchor(1, Replaces::In(Slot::Spare)),
    between(2, Slot::Base, Slot::Spare),
    anchor(0, Replaces::In(Slot::Base)),
    between(2, Slot::Spare, Slot::Base),
];

/// The positions of `pattern`'s mini-GOP.
const fn entries(pattern: TemporalPattern) -> &'static [PatternEntry] {
    match pattern {
        TemporalPattern::Flat => &[FLAT_ENTRY],
        TemporalPattern::TwoLayer => &TWO_LAYER,
        TemporalPattern::ThreeLayer => &THREE_LAYER,
        TemporalPattern::Pairs => &PAIRS,
        TemporalPattern::LayeredPairs => &LAYERED_PAIRS,
    }
}

impl TemporalPattern {
    /// Pictures in one mini-GOP of the pattern.
    #[must_use]
    pub const fn period(self) -> u32 {
        entries(self).len() as u32
    }

    /// The highest layer of its pictures.
    pub(crate) fn top_layer(self) -> u8 {
        entries(self).iter().map(|e| e.layer).max().unwrap_or(0)
    }

    /// The place on the QP cadence of the picture its mini-GOPs show first: 0
    /// for one coded in order, 1 for a B pattern, so that the anchors take the
    /// finer places.
    pub(crate) const fn first_cadence_place(self) -> u64 {
        self.reorders() as u64
    }

    /// The layer of its picture on cadence place `place`.
    pub(crate) fn layer_on_cadence(self, place: u64) -> u8 {
        let period = u64::from(self.period());
        let shown = (place + period - self.first_cadence_place()) % period;
        let entry = match entries(self)[shown as usize].place {
            CodingPlace::InOrder => shown,
            // An anchor's entry is where its partner is shown, and the reverse.
            CodingPlace::Anchor => shown + 1,
            CodingPlace::Between => shown - 1,
        };
        entries(self)[entry as usize].layer
    }
}

/// Whether a frame after `position` of `pattern`'s mini-GOP reads the spare
/// slot as `position` leaves it.
fn spare_is_read_after(pattern: TemporalPattern, position: usize) -> bool {
    entries(pattern)[position + 1..]
        .iter()
        .find_map(|entry| {
            if entry.reads == Slot::Spare || entry.following == Some(Slot::Spare) {
                Some(true)
            } else {
                matches!(
                    entry.replaces,
                    Replaces::In(Slot::Spare) | Replaces::NewBase
                )
                .then_some(false)
            }
        })
        .unwrap_or(false)
}

/// The B patterns in a structure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BPatterns {
    /// Not offered: the stream has no frame of delay.
    Refused,
    /// Offered, every frame of them signalled in T0.
    BaseLayer,
    /// Offered, their frames signalled in the layers of the pattern.
    Layered,
}

/// The temporal id of layer `layer` of `pattern` in a stream of
/// `stream_layers` layers: a pattern's top layer is the stream's, so that
/// every top-layer frame stays droppable.
///
/// The halfway anchor of layered pairs has the base's id in every stream. The
/// next base frame, coded before the last frame that reads it, must list it to
/// keep it. With an id of its own the base layer alone would list a picture that
/// was removed: H.266 allows that (§8.3.2 NOTE 4), but `VVdeC` and ffmpeg fail
/// on it, ffmpeg in HEVC too. So a frame keeps none of a higher id.
fn stream_layer(pattern: TemporalPattern, layer: u8, stream_layers: u8) -> u8 {
    if layer > 0 && layer == pattern.top_layer() {
        stream_layers - 1
    } else if pattern.reorders() {
        0
    } else {
        layer
    }
}

/// The pattern coded in order with `layers` layers.
///
/// # Panics
///
/// If `layers` is out of range (the configuration is validated first).
fn layered_pattern(layers: u8) -> TemporalPattern {
    TemporalPattern::of_layers(layers).expect("1 to MAX_TEMPORAL_LAYERS layers")
}

/// Reference slots a structure of `temporal_layers` layers coded in order
/// keeps (codecs size their reference buffers from it).
#[must_use]
pub fn reference_slots(temporal_layers: u8) -> usize {
    TemporalStructure::new(temporal_layers).slot_count()
}

/// Farthest back, in frames, any frame of a structure of `temporal_layers`
/// layers coded in order references: its period, the distance from one T0
/// frame to the next (an adaptive structure switches patterns at T0 frames
/// only, and a restart refreshes every slot).
#[must_use]
pub fn longest_reference_distance(temporal_layers: u8) -> u64 {
    u64::from(layered_pattern(temporal_layers).period())
}

/// `layers.adaptive`: whether a multi-layer stream's mini-GOP patterns are
/// chosen (by its rate controller) rather than fixed.
impl LayerParams {
    /// Whether the structure is chosen per mini-GOP.
    #[must_use]
    pub fn chooses(&self) -> bool {
        self.adaptive >= 0.5
    }
}

/// One frame's motion, as the structure's facts read it
/// ([`TemporalStructure::stretch_facts`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionSignal {
    /// Camera motion in luma samples per frame.
    pub camera_motion: f32,
    /// `MotionAnalysis::compensable_share` of a frame analysed against its
    /// immediate predecessor (`None` over longer distances, where it is not
    /// comparable).
    pub compensable: Option<f32>,
    /// Fraction of the frame's blocks that are still (`None` where the
    /// frame's still map is unknown).
    pub still_fraction: Option<f32>,
    /// Whether the input repeats the previous input frame, when detected.
    pub repeat: Option<bool>,
    /// Static-block fraction of a frame analysed against its immediate
    /// predecessor (`None` over longer distances, where fewer blocks pass
    /// as static).
    pub static_fraction: Option<f32>,
}

impl MotionSignal {
    /// A held input coded as a repeat frame (`hold.rs` "Repeat frames"),
    /// which is not analysed: what it is, a repeat with every block static
    /// and no camera motion, where its analysis read the same. It keeps its
    /// structure place, so the structure's facts see it as the still frame
    /// it is.
    pub const REPEAT_FRAME: Self = Self {
        camera_motion: 0.,
        compensable: None,
        still_fraction: None,
        repeat: Some(true),
        static_fraction: Some(1.),
    };
}

/// A running average of one signal ([`TREND_WEIGHT`]), started by its first value: each
/// signal starts on its own, since a frame may carry only some of them.
#[derive(Debug, Clone, Copy, Default)]
struct Average(Option<f32>);

impl Average {
    fn add(&mut self, value: f32) {
        self.0 = Some(
            self.0
                .map_or(value, |old| old + TREND_WEIGHT * (value - old)),
        );
    }

    /// The average, `None` before any value.
    fn known(self) -> Option<f32> {
        self.0
    }
}

/// Where the frame last analysed lies in its scene.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Scene {
    /// Its reference shows the same scene.
    #[default]
    Continues,
    /// It starts one.
    Starts,
    /// It is the picture between, coded after the anchor that starts one.
    ShownBefore,
}

/// Running averages of the motion signal.
#[derive(Debug, Clone, Copy, Default)]
struct MotionTrend {
    camera_motion: Average,
    compensable: Average,
    still_fraction: Average,
    repeat_share: Average,
    static_fraction: Average,
    /// `None` until two distance-1 frames two apart have been seen.
    camera_jitter: Option<f32>,
    /// Camera motion of the last two distance-1 frames, newest first.
    adjacent_camera: [Option<f32>; 2],
}

/// Weight of the newest frame in the motion trend. A slow average (about a
/// 10-frame time constant) separates scene classes better than the
/// per-frame values: the global-motion fit of noisy still scenes jumps to
/// 3 px/frame on single frames (`static_meva_hospital`).
const TREND_WEIGHT: f32 = 0.1;

/// The reference/GOP manager for one stream.
#[derive(Debug, Clone)]
pub struct TemporalStructure {
    /// Layers of the stream (its signalling and layer ids).
    layers: u8,
    /// The current mini-GOP's pattern.
    pattern: TemporalPattern,
    /// Position of the next frame in the current mini-GOP.
    position: usize,
    /// Whether each mini-GOP's pattern is chosen (by the stream's rate
    /// controller, [`Self::choose_next_pattern`]); otherwise one pattern
    /// throughout.
    adaptive: bool,
    /// The one pattern of a structure that is not adaptive.
    fixed: TemporalPattern,
    /// Whether the B patterns are offered (`structure.delay_frames`).
    b_patterns: BPatterns,
    /// The next frame is coded in order, whatever its pattern
    /// ([`Self::set_in_order`]).
    in_order: bool,
    /// The slot holding the newest T0 frame; the spare is the other of the
    /// [`STRUCTURE_SLOTS`].
    base_slot: usize,
    /// An adaptive structure held flat from its next mini-GOP on (a feature
    /// that needs every frame to reference the previous one, intra refresh).
    hold_flat: bool,
    trend: MotionTrend,
    /// The superblocks' motion, observed in a stream with a frame of delay.
    block_motion: BlockMotion,
    /// The motion-compensated error a sample of the last frame analysed that is
    /// not a picture between, and where the last frame lies in its scene
    /// ([`Self::observe_prediction`]).
    last_error: Option<f32>,
    scene: Scene,
    /// The stream's compensable share, across cuts ([`Self::compensable_share`]).
    compensable: Average,
    /// The inheritance loss last reported (`observe_inheritance`).
    inheritance_loss: Option<f32>,
    /// Index of the frame each slot holds (valid once a key frame has been
    /// coded, which refreshes all of them).
    slot_frame: [u64; MAX_REFERENCE_SLOTS],
    /// The pattern of the next mini-GOP, chosen at its first frame by the
    /// rate controller ([`Self::choose_next_pattern`]); `None`: the
    /// configured one ([`Self::configured_pattern`]).
    chosen_pattern: Option<TemporalPattern>,
}

impl TemporalStructure {
    /// A structure with `layers` temporal layers (1..=[`MAX_TEMPORAL_LAYERS`]).
    ///
    /// # Panics
    ///
    /// If `layers` is out of range (the configuration is validated first).
    #[must_use]
    pub fn new(layers: u8) -> Self {
        Self {
            layers,
            pattern: layered_pattern(layers),
            position: 0,
            adaptive: false,
            fixed: layered_pattern(layers),
            b_patterns: BPatterns::Refused,
            in_order: true,
            base_slot: 0,
            hold_flat: false,
            trend: MotionTrend::default(),
            block_motion: BlockMotion::default(),
            last_error: None,
            scene: Scene::default(),
            compensable: Average::default(),
            inheritance_loss: None,
            slot_frame: [0; MAX_REFERENCE_SLOTS],
            chosen_pattern: None,
        }
    }

    /// The structure where frames may leave one input late
    /// (`structure.delay_frames`): the B patterns join those offered, or
    /// every mini-GOP has the pattern `fixed`. `reordered_layers`: the
    /// B patterns' pictures have temporal ids (`CodecBackend::REORDERED_LAYERS`).
    #[must_use]
    pub fn with_delay(self, fixed: Option<TemporalPattern>, reordered_layers: bool) -> Self {
        let mut delayed = Self {
            adaptive: fixed.is_none(),
            fixed: fixed.unwrap_or(self.fixed),
            b_patterns: if reordered_layers {
                BPatterns::Layered
            } else {
                BPatterns::BaseLayer
            },
            ..self
        };
        delayed.pattern = delayed.configured_pattern();
        delayed
    }

    /// Whether frames may be coded before the one shown just before them.
    pub(crate) fn is_delayed(&self) -> bool {
        self.b_patterns != BPatterns::Refused
    }

    /// Whether the next frame is coded in order though its pattern would code
    /// it after its successor. It then ends its mini-GOP. No effect in a pattern
    /// coded in order.
    pub(crate) fn set_in_order(&mut self, in_order: bool) {
        self.in_order = in_order;
    }

    /// The pattern of the mini-GOP the next frame starts, in a structure with a
    /// frame of delay; `None` where it continues one, and for a frame that cuts a
    /// B pattern, which starts none.
    pub(crate) fn pattern_started(&self) -> Option<TemporalPattern> {
        let pattern = self.next_pattern();
        let starts = self.is_delayed()
            && self.at_mini_gop_start(false)
            && !(pattern.reorders() && self.in_order);
        starts.then_some(pattern)
    }

    /// Whether the next mini-GOP position is an anchor's: the frame after
    /// the next one shown is coded first.
    pub(crate) fn next_is_anchor(&self) -> bool {
        entries(self.next_pattern())[self.position].place == CodingPlace::Anchor
    }

    /// A stream signalled with `layers` layers whose mini-GOPs are flat,
    /// L1T2 or fully layered as its rate controller chooses
    /// (`RateControl::plan_structure`). Switching happens only at T0 frames,
    /// which always reference the previous T0, so every codec's signalling
    /// stays the `layers`-layer one.
    #[must_use]
    pub fn adaptive(layers: u8) -> Self {
        Self {
            adaptive: true,
            pattern: TemporalPattern::Flat,
            ..Self::new(layers)
        }
    }

    /// Reference slots this structure uses (the encoder keeps one
    /// reconstruction per slot).
    #[must_use]
    pub fn slot_count(&self) -> usize {
        let reads_spare = |entry: &PatternEntry| entry.reads == Slot::Spare;
        if self.is_delayed()
            || entries(layered_pattern(self.layers))
                .iter()
                .any(reads_spare)
        {
            STRUCTURE_SLOTS
        } else {
            1
        }
    }

    /// Whether mini-GOPs are chosen adaptively ([`TemporalStructure::adaptive`]).
    #[must_use]
    pub fn is_adaptive(&self) -> bool {
        self.adaptive
    }

    /// Hold an adaptive structure flat from its next mini-GOP on, or release
    /// it; the mini-GOP in progress finishes as chosen. No effect on a fixed
    /// structure.
    pub fn set_hold_flat(&mut self, hold: bool) {
        self.hold_flat = hold;
    }

    /// Whether the analysis detects repeated inputs (`MotionSignal::repeat`):
    /// for a chosen structure's facts (`StretchFacts::repeat_share`).
    #[must_use]
    pub fn reads_repeats(&self) -> bool {
        self.adaptive
    }

    /// The stream's inheritance loss so far (`Inheritance::loss`), a fact of
    /// a chosen structure.
    pub fn observe_inheritance(&mut self, loss: Option<f32>) {
        self.inheritance_loss = loss;
    }

    /// The running compensable share of the frames analysed against their
    /// immediate predecessor (`MotionSignal::compensable`).
    #[must_use]
    pub fn compensable_share(&self) -> Option<f32> {
        self.compensable.known()
    }

    /// Feed the motion of the frame just analysed (adaptive structures).
    pub fn observe(&mut self, signal: MotionSignal) {
        let trend = &mut self.trend;
        trend.camera_motion.add(signal.camera_motion);
        if let Some(fraction) = signal.still_fraction {
            trend.still_fraction.add(fraction);
        }
        if let Some(share) = signal.compensable {
            trend.compensable.add(share);
            self.compensable.add(share);
            // Only distance-1 frames carry a compensable share.
            if let Some(older) = trend.adjacent_camera[1] {
                let jitter = (signal.camera_motion - older).abs();
                trend.camera_jitter = Some(
                    trend
                        .camera_jitter
                        .map_or(jitter, |old| old + TREND_WEIGHT * (jitter - old)),
                );
            }
            trend.adjacent_camera = [Some(signal.camera_motion), trend.adjacent_camera[0]];
        }
        if let Some(fraction) = signal.static_fraction {
            trend.static_fraction.add(fraction);
        }
        if let Some(repeat) = signal.repeat {
            trend.repeat_share.add(if repeat { 1.0 } else { 0.0 });
        }
    }

    /// Look for a scene cut in the frame just analysed at `place`, given as
    /// `facts` (`None`: a frame not analysed, a key or a repeat): its reference
    /// has lost the scene ([`Complexity::has_lost_scene`]). What was learned of
    /// the old scene ends there. A picture between two anchors starts none: the
    /// anchor shown after it is coded first, and tells of the cut. Read only
    /// where the B patterns are offered.
    pub(crate) fn observe_prediction(
        &mut self,
        facts: Option<&Complexity<'_>>,
        place: CodingPlace,
    ) {
        if !self.is_delayed() || !self.adaptive {
            return;
        }
        let after_cut = std::mem::take(&mut self.scene) == Scene::Starts;
        if place == CodingPlace::Between {
            if after_cut {
                self.scene = Scene::ShownBefore;
            }
            return;
        }
        let Some((facts, error)) = facts.and_then(|f| Some((f, f.unclamped_mc_sad()?))) else {
            return;
        };
        let usual = self.last_error.replace(error);
        if usual.is_some_and(|usual| facts.has_lost_scene(usual)) {
            self.scene = Scene::Starts;
            self.trend = MotionTrend::default();
            self.block_motion = BlockMotion::default();
        }
    }

    /// Whether the frame last analysed starts a scene
    /// ([`Self::observe_prediction`]).
    pub(crate) fn scene_starts(&self) -> bool {
        self.scene == Scene::Starts
    }

    /// Whether the frame last analysed is matched across a cut, so that its
    /// motion tells nothing of the new scene: its first frame, or the picture
    /// shown before that and coded after it.
    pub(crate) fn is_matched_across_cut(&self) -> bool {
        self.scene != Scene::Continues
    }

    /// Feed the superblocks' vectors `field` of the frame just analysed, at
    /// `place` against a reference `distance` frames before it (`None`: the
    /// frame has none, or repeats the one before). Read only where the B patterns
    /// are offered.
    pub(crate) fn observe_blocks(
        &mut self,
        field: Option<&Grid<Mv>>,
        place: CodingPlace,
        distance: u32,
    ) {
        if !self.is_delayed() || !self.adaptive {
            return;
        }
        match field {
            Some(field) => self.block_motion.observe(field, place, distance),
            None => self.block_motion.interrupt(),
        }
    }

    /// Whether frame `index`'s structure is decided at it: it starts a
    /// mini-GOP (a `restart` always does).
    #[must_use]
    pub fn at_mini_gop_start(&self, restart: bool) -> bool {
        restart || self.position == 0
    }

    /// The patterns a mini-GOP starting now may take: a fixed structure's own,
    /// flat while held flat, else any up to the stream's layers (an adaptive
    /// structure keeps its signalling whichever it codes), and with a frame of
    /// delay the B patterns.
    #[must_use]
    pub fn legal_patterns(&self) -> PatternSet {
        if !self.adaptive {
            return PatternSet::of([self.fixed]);
        }
        if self.hold_flat {
            return PatternSet::of([TemporalPattern::Flat]);
        }
        PatternSet::of(TemporalPattern::ALL.into_iter().filter(|p| {
            if p.reorders() {
                self.is_delayed()
            } else {
                p.layers() <= self.layers
            }
        }))
    }

    /// The pattern of the mini-GOP last committed (`next`).
    #[must_use]
    pub fn current_pattern(&self) -> TemporalPattern {
        self.pattern
    }

    /// Layers of the stream (its signalling and temporal ids).
    #[must_use]
    pub fn stream_layers(&self) -> u8 {
        self.layers
    }

    /// The pattern the next mini-GOP takes: `pattern` (one of
    /// [`Self::legal_patterns`]) for the next mini-GOP only, or the
    /// configured one (`None`). Set before its first frame's
    /// [`Self::peek`], so that its plan and its commit agree.
    pub fn choose_next_pattern(&mut self, pattern: Option<TemporalPattern>) {
        debug_assert!(pattern.is_none_or(|p| self.legal_patterns().contains(p)));
        self.chosen_pattern = pattern;
    }

    /// The stretch so far, as plain facts for the rate controller that
    /// chooses the structure (`RateControl::plan_structure`).
    #[must_use]
    pub fn stretch_facts(&self) -> crate::rate_control::api::StretchFacts {
        let trend = &self.trend;
        let blocks = self.block_motion.facts();
        crate::rate_control::api::StretchFacts {
            camera_motion: trend.camera_motion.known(),
            compensable_share: trend.compensable.known(),
            static_share: trend.static_fraction.known(),
            still_share: trend.still_fraction.known(),
            repeat_share: trend.repeat_share.known(),
            camera_jitter: trend.camera_jitter,
            inheritance_loss: self.inheritance_loss,
            block_motion: blocks.motion,
            motion_change: blocks.change,
            uneven_motion_share: blocks.uneven_share,
        }
    }

    /// The pattern of the next mini-GOP: the one chosen for it, else the
    /// configured one.
    fn choose_pattern(&self) -> TemporalPattern {
        self.chosen_pattern
            .unwrap_or_else(|| self.configured_pattern())
    }

    /// The pattern a mini-GOP takes where nothing chooses it, a stream
    /// without rate control: flat (with its cadence) for a chosen structure,
    /// pairs where it has a frame of delay, a fixed structure's own.
    /// Without a rate controller there is no budget, forecast or kept-bit
    /// history for a choice to read, and fixed L1T3 measured worse than flat.
    #[must_use]
    pub fn configured_pattern(&self) -> TemporalPattern {
        if !self.adaptive {
            self.fixed
        } else if self.is_delayed() && !self.hold_flat {
            TemporalPattern::Pairs
        } else {
            TemporalPattern::Flat
        }
    }

    /// The pattern a stream under rate control codes where its controller
    /// leaves the choice to the encoder (not a decision point, or an answer
    /// outside the options): the current pattern while it stays legal, the
    /// configured one from a restart (the key's own section: a layered key
    /// section raised the start-up quantizer,
    /// docs/handoff/layer-decision-model.md "Closed loop").
    #[must_use]
    pub fn continued_pattern(&self, restart: bool) -> TemporalPattern {
        if restart || !self.legal_patterns().contains(self.pattern) {
            self.configured_pattern()
        } else {
            self.pattern
        }
    }

    /// The pattern the next frame codes in: at a mini-GOP start the one
    /// chosen for it (staged by the rate controller), else the current one.
    pub(crate) fn next_pattern(&self) -> TemporalPattern {
        if self.position == 0 {
            self.choose_pattern()
        } else {
            self.pattern
        }
    }

    fn period(&self) -> usize {
        entries(self.next_pattern()).len()
    }

    /// Whether the next inter frame may be skipped without disturbing the
    /// structure: any frame of a flat mini-GOP (the chain simply continues
    /// from the last coded frame), or a top-layer frame of a layered one,
    /// which no frame references (skipping it is partial sub-stream
    /// extraction): in a B pattern the picture between
    /// (`CodecBackend::drop_between`).
    #[must_use]
    pub fn next_is_droppable(&self) -> bool {
        self.droppable_at(self.position)
    }

    /// Whether the next frame is the picture between two anchors.
    pub(crate) fn next_is_between(&self) -> bool {
        self.position > 0 && entries(self.pattern)[self.position].place == CodingPlace::Between
    }

    /// Frames after the next one that cannot be dropped before the next
    /// droppable one: 0 in a flat chain, the lower-layer frames between
    /// two top-layer frames otherwise.
    #[must_use]
    pub fn protected_after_next(&self) -> u32 {
        (1..self.period())
            .take_while(|&ahead| !self.droppable_at((self.position + ahead) % self.period()))
            .count() as u32
    }

    /// Whether the frame at `position` of the next frame's pattern is
    /// droppable: the staged pattern's at a mini-GOP start, so the drop
    /// controller and the coding agree across a switch.
    fn droppable_at(&self, position: usize) -> bool {
        let pattern = self.next_pattern();
        let entry = entries(pattern)[position % self.period()];
        match entry.replaces {
            Replaces::Nothing => true,
            _ => pattern == TemporalPattern::Flat,
        }
    }

    /// Skip the next frame without coding it. A layered mini-GOP keeps the
    /// skipped top-layer frame's place and returns its layer; a flat one
    /// returns `None`, and its next frame takes the skipped frame's index.
    pub fn drop_next(&mut self) -> Option<u8> {
        // The staged pattern's at a mini-GOP start, as `droppable_at` judged it.
        if self.next_pattern() == TemporalPattern::Flat {
            return None;
        }
        let entry = entries(self.pattern)[self.position];
        let layer = self.temporal_id(self.pattern, entry.layer);
        self.advance();
        Some(layer)
    }

    /// The temporal id the stream gives `pattern`'s pictures of `layer`.
    fn temporal_id(&self, pattern: TemporalPattern, layer: u8) -> u8 {
        if pattern.reorders() && self.b_patterns != BPatterns::Layered {
            0
        } else {
            stream_layer(pattern, layer, self.layers)
        }
    }

    fn advance(&mut self) {
        self.position += 1;
        if self.position == self.period() {
            self.position = 0;
        }
    }

    /// The references frame `index` (coding order) would have when it
    /// `restart`s the pattern (a key frame, or a long-term-reference
    /// recovery frame, `ltr.rs`) or continues it, without committing to
    /// either: the encoder may analyse a frame as inter and then code it as
    /// a key (scene cut). A restart refreshes every slot.
    #[must_use]
    pub fn peek(&self, index: u64, restart: bool) -> FrameReferences {
        let position = if restart { 0 } else { self.position };
        let pattern = if position == 0 {
            self.choose_pattern()
        } else {
            self.pattern
        };
        let cut = pattern.reorders() && (restart || self.in_order);
        let entry = if cut {
            FLAT_ENTRY
        } else {
            entries(pattern)[position]
        };
        let link = |slot: Slot| {
            let slot = self.physical(slot);
            ReferenceLink {
                slot,
                distance: u32::try_from(index.abs_diff(self.slot_frame[slot]))
                    .unwrap_or(u32::MAX)
                    .max(1),
            }
        };
        let temporal_id = self.temporal_id(pattern, entry.layer);
        let kept = SlotMask::only(self.physical(Slot::Base));
        let kept = if !cut && spare_is_read_after(pattern, position) {
            SlotMask(kept.0 | SlotMask::only(self.physical(Slot::Spare)).0)
        } else {
            kept
        };
        FrameReferences {
            position: if pattern.layers() == 1 {
                // A flat mini-GOP of an adaptive stream is coded as a flat
                // stream (QP cadence, rate model, decision base cadence);
                // only its signalling keeps the stream's layers. Reporting
                // the stream's layers made every such frame a T0 "base":
                // HEVC Fast on crowd, flat throughout, lost 4-8% J_real
                // against a flat stream (static-detect, 2026-11-09). A B
                // pattern's frames are a flat stream's too, on the cadence
                // places the pattern puts them on (`Encoder::align_cadence`).
                LayerPosition::FLAT
            } else {
                LayerPosition {
                    layer: temporal_id,
                    layers: self.layers,
                    position: position as u8,
                    period: pattern.period() as u8,
                }
            },
            reference: link(entry.reads),
            refresh: if restart {
                SlotMask::ALL
            } else {
                match entry.replaces {
                    Replaces::Nothing => SlotMask::NONE,
                    Replaces::In(slot) => SlotMask::only(self.physical(slot)),
                    Replaces::NewBase => SlotMask::only(self.physical(Slot::Spare)),
                }
            },
            secondary: entry.following.map(link),
            reordered: pattern.reorders().then_some(ReorderedPicture {
                pattern,
                place: entry.place,
                layer: entry.layer,
                temporal_id,
            }),
            kept,
            context: ContextLink::PRIMARY,
        }
    }

    /// The slot that holds `slot`'s frame.
    fn physical(&self, slot: Slot) -> usize {
        match slot {
            Slot::Base => self.base_slot,
            Slot::Spare => STRUCTURE_SLOTS - 1 - self.base_slot,
        }
    }

    /// The references of frame `index` (coding order), which restarts the
    /// pattern if `restart` ([`TemporalStructure::peek`]). Must be called
    /// once per coded frame, in order.
    pub fn next(&mut self, index: u64, restart: bool) -> FrameReferences {
        let references = self.peek(index, restart);
        if restart {
            self.position = 0;
            self.base_slot = 0;
        }
        if self.position == 0 {
            self.pattern = self.choose_pattern();
            self.chosen_pattern = None;
        }
        for (slot, frame) in self.slot_frame.iter_mut().enumerate() {
            if references.refresh.contains(slot) {
                *frame = index;
            }
        }
        if references.is_cut() {
            self.position = 0;
            return references;
        }
        if entries(self.pattern)[self.position].replaces == Replaces::NewBase {
            self.base_slot = STRUCTURE_SLOTS - 1 - self.base_slot;
        }
        self.advance();
        references
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::rate_control::api::ComplexityValues;

    /// A cut ends what was learned of the scene before it, and the picture
    /// between, coded after it, tells nothing of either; not a small error's
    /// rise, nor frames that nothing predicts, nor a repeat.
    #[test]
    fn a_scene_starts_where_the_reference_loses_it() {
        use CodingPlace::{Anchor, Between};
        // Blocks of deviation 16: the way from error 1 to none is halved at 4.
        let facts = |mc_sad| {
            Complexity::from_values(ComplexityValues {
                mc_sad: Some(mc_sad),
                intra_variance: 256.,
                ..ComplexityValues::default()
            })
        };
        let delayed = |fixed| TemporalStructure::new(1).with_delay(fixed, false);
        let mut structure = delayed(None);
        structure.observe(MotionSignal {
            camera_motion: 3.,
            compensable: Some(0.5),
            ..MotionSignal::REPEAT_FRAME
        });
        for (error, place) in [(1., Anchor), (12., Between), (3.9, Anchor), (1., Anchor)] {
            structure.observe_prediction(Some(&facts(error)), place);
            assert!(!structure.is_matched_across_cut(), "{error}");
        }
        assert!(structure.stretch_facts().camera_motion.is_some());
        structure.observe_prediction(Some(&facts(4.1)), Anchor);
        assert!(structure.scene_starts());
        assert_eq!(structure.stretch_facts().camera_motion, None);
        assert_eq!(structure.stretch_facts().compensable_share, None);
        assert_eq!(structure.compensable_share(), Some(0.5), "the stream's");
        structure.observe_prediction(Some(&facts(12.)), Between);
        assert!(!structure.scene_starts() && structure.is_matched_across_cut());
        for error in [None, Some(4.5), Some(5.), Some(1.)] {
            structure.observe_prediction(error.map(facts).as_ref(), Anchor);
            assert!(!structure.is_matched_across_cut());
        }
        let mut fixed = delayed(Some(TemporalPattern::Flat));
        for error in [1., 12.] {
            fixed.observe_prediction(Some(&facts(error)), Anchor);
            assert!(!fixed.scene_starts(), "no choice, nothing to end");
        }
    }

    #[test]
    fn only_top_layer_frames_are_droppable() {
        for (layers, droppable, protected) in [
            (1u8, [true; 4], [0u32; 4]),
            // A top-layer frame is followed by one lower-layer frame.
            (2, [false, true, false, true], [0, 1, 0, 1]),
            (3, [false, true, false, true], [0, 1, 0, 1]),
        ] {
            let mut s = TemporalStructure::new(layers);
            for frame in 0..4u64 {
                assert_eq!(
                    s.next_is_droppable(),
                    droppable[frame as usize],
                    "{layers} {frame}"
                );
                assert_eq!(s.protected_after_next(), protected[frame as usize]);
                s.next(frame, frame == 0);
            }
        }
    }

    fn run(layers: u8, keys: &[u64], frames: u64) -> Vec<FrameReferences> {
        let mut s = TemporalStructure::new(layers);
        (0..frames).map(|i| s.next(i, keys.contains(&i))).collect()
    }

    #[test]
    fn flat_references_the_previous_frame() {
        let refs = run(1, &[0], 5);
        assert!(refs[1..].iter().all(|r| r.link() == FrameLink::PREVIOUS));
        assert_eq!(TemporalStructure::new(1).slot_count(), 1);
    }

    #[test]
    fn three_layers_follow_the_dyadic_pattern() {
        let refs = run(3, &[0], 9);
        let layers: Vec<u8> = refs.iter().map(|r| r.position.layer).collect();
        assert_eq!(layers, [0, 2, 1, 2, 0, 2, 1, 2, 0]);
        let distances: Vec<u32> = refs[1..].iter().map(|r| r.reference.distance).collect();
        assert_eq!(distances, [1, 2, 1, 4, 1, 2, 1, 4]);
        assert_eq!(refs[3].reference.slot, 1);
        assert!(refs[1].refresh.is_empty() && refs[3].refresh.is_empty());
        assert!(refs[3].position.is_top_layer() && !refs[2].position.is_top_layer());
        assert_eq!(TemporalStructure::new(3).slot_count(), 2);
    }

    #[test]
    fn no_reference_reaches_past_the_longest_distance() {
        for layers in 1..=MAX_TEMPORAL_LAYERS {
            let longest = run(layers, &[0, 7], 20)[1..]
                .iter()
                .map(|r| u64::from(r.reference.distance))
                .max();
            assert_eq!(longest, Some(longest_reference_distance(layers)));
        }
    }

    #[test]
    fn base_layer_references_only_base_layer() {
        for layers in 1..=MAX_TEMPORAL_LAYERS {
            let refs = run(layers, &[0, 7], 20);
            let mut slot_layer = [0u8; MAX_REFERENCE_SLOTS];
            for r in &refs {
                if r.position.layer == 0 && r.refresh != SlotMask::ALL {
                    assert_eq!(slot_layer[r.reference.slot], 0);
                }
                assert!(
                    slot_layer[r.reference.slot] <= r.position.layer || r.refresh == SlotMask::ALL
                );
                for (slot, layer) in slot_layer.iter_mut().enumerate() {
                    if r.refresh.contains(slot) {
                        *layer = r.position.layer;
                    }
                }
            }
        }
    }

    #[test]
    fn patterns_match_the_shared_layer_cycle() {
        for layers in 1..=MAX_TEMPORAL_LAYERS {
            let refs = run(layers, &[0], 8);
            let cycle = refs[0].position.cycle();
            for r in &refs {
                assert_eq!(r.position, cycle[usize::from(r.position.position)]);
            }
        }
    }

    /// Codes `frames` frames of an adaptive three-layer stream (a key at 0),
    /// choosing `chosen(index)` at each mini-GOP start; each frame's layer.
    fn chosen_layers(
        frames: u64,
        chosen: impl Fn(u64) -> TemporalPattern,
        hold: impl Fn(u64) -> bool,
    ) -> Vec<u8> {
        let mut s = TemporalStructure::adaptive(3);
        (0..frames)
            .map(|i| {
                s.set_hold_flat(hold(i));
                if s.at_mini_gop_start(i == 0) {
                    let pattern = Some(chosen(i)).filter(|&p| s.legal_patterns().contains(p));
                    s.choose_next_pattern(pattern);
                }
                let r = s.next(i, i == 0);
                assert!(r.reference.distance >= 1);
                r.position.layer
            })
            .collect()
    }

    #[test]
    fn a_chosen_structure_switches_only_at_t0() {
        // L1T3 asked from frame 1 on, flat from frame 10: a layered
        // mini-GOP finishes before the next pattern starts.
        let layers = chosen_layers(
            16,
            |i| layered_pattern(if (1..10).contains(&i) { 3 } else { 1 }),
            |_| false,
        );
        assert_eq!(layers[..9], [0, 0, 2, 1, 2, 0, 2, 1, 2]);
        assert_eq!(layers[9..13], [0, 2, 1, 2]);
        assert!(layers[13..].iter().all(|&l| l == 0));
    }

    #[test]
    fn a_held_structure_turns_flat_after_its_mini_gop() {
        // Held from the middle of the second mini-GOP (frames 5-8).
        let layers = chosen_layers(
            16,
            |i| layered_pattern(if i == 0 { 1 } else { 3 }),
            |i| i >= 6,
        );
        assert_eq!(layers[..9], [0, 0, 2, 1, 2, 0, 2, 1, 2]);
        assert!(layers[9..].iter().all(|&l| l == 0));
    }

    #[test]
    fn without_a_choice_an_adaptive_stream_codes_flat_and_a_fixed_one_its_layers() {
        let mut adaptive = TemporalStructure::adaptive(3);
        let mut fixed = TemporalStructure::new(3);
        let flat: Vec<u8> = (0..8)
            .map(|i| adaptive.next(i, i == 0).position.layer)
            .collect();
        let layered: Vec<u8> = (0..8)
            .map(|i| fixed.next(i, i == 0).position.layer)
            .collect();
        assert!(flat.iter().all(|&l| l == 0));
        assert_eq!(layered, [0, 2, 1, 2, 0, 2, 1, 2]);
    }

    #[test]
    fn key_frames_restart_the_pattern() {
        let refs = run(2, &[0, 3], 6);
        let positions: Vec<u8> = refs.iter().map(|r| r.position.position).collect();
        assert_eq!(positions, [0, 1, 0, 0, 1, 0]);
        assert_eq!(refs[3].refresh, SlotMask::ALL);
        assert_eq!(refs[5].reference.distance, 2);
    }

    #[test]
    fn a_signal_missing_from_the_first_frame_starts_at_its_first_value() {
        // A held first frame (distance 2): no compensable share.
        let far = MotionSignal {
            camera_motion: 0.0,
            compensable: None,
            still_fraction: Some(0.5),
            repeat: None,
            static_fraction: None,
        };
        let near = MotionSignal {
            compensable: Some(0.8),
            static_fraction: Some(0.6),
            ..far
        };
        let mut s = TemporalStructure::new(1);
        s.observe(far);
        s.observe(near);
        assert_eq!(s.trend.compensable.known(), Some(0.8));
        assert_eq!(s.trend.static_fraction.known(), Some(0.6));
    }

    /// A decoder's view of the two slots: the display place and temporal id of
    /// the frame each holds.
    #[derive(Default)]
    struct Receiver {
        slots: [Option<(u64, u8)>; STRUCTURE_SLOTS],
        newest_base: u64,
    }

    impl Receiver {
        /// Frame `index` arrives with `references`: it finds what it names, and
        /// the slots it does not keep are released.
        fn take(&mut self, index: u64, references: &FrameReferences) {
            let id = references.temporal_id();
            for (link, follows) in std::iter::once((references.reference, false))
                .chain(references.secondary.map(|link| (link, true)))
                .filter(|_| references.refresh != SlotMask::ALL)
            {
                let (held, held_id) = self.slots[link.slot].expect("a kept frame");
                assert_eq!(held > index, follows, "{index} {references:?}");
                assert_eq!(u64::from(link.distance), held.abs_diff(index));
                assert!(held_id <= id, "{index} {references:?}");
            }
            for (slot, held) in self.slots.iter_mut().enumerate() {
                if references.refresh.contains(slot) {
                    *held = Some((index, id));
                } else if !references.kept.contains(slot) {
                    *held = None;
                }
                let kept_id = held.map_or(0, |(_, kept_id)| kept_id);
                assert!(
                    kept_id <= id,
                    "keeps a higher layer: {index} {references:?}"
                );
            }
            if references.layer() == 0 {
                self.newest_base = index;
            }
        }
    }

    /// Any pattern follows any other, cut at any place by frames coded in
    /// order and by keys: each frame finds its references in slots the frames
    /// before it kept, at the distance it names, in its own layer or a lower
    /// one, and every mini-GOP starts from the newest T0 frame.
    #[test]
    fn any_pattern_follows_any_other() {
        let mut rng = nc_common::SplitMix64::new(1);
        let mut below = |n: u64| rng.next_u64() % n;
        for layers in 1..=MAX_TEMPORAL_LAYERS {
            let mut s = TemporalStructure::adaptive(layers).with_delay(None, true);
            let mut receiver = Receiver::default();
            let mut follows = std::collections::BTreeSet::new();
            let mut next = 0;
            while next < 6000 {
                let restart = next == 0 || below(23) == 0;
                let before = s.current_pattern();
                let starts = s.at_mini_gop_start(restart);
                if starts {
                    let legal: Vec<_> = s.legal_patterns().iter().collect();
                    assert_eq!(legal.len(), usize::from(layers) + 2);
                    s.choose_next_pattern(Some(legal[below(legal.len() as u64) as usize]));
                }
                let paired = !restart && s.next_is_anchor() && below(7) > 0;
                s.set_in_order(!paired);
                let first = next + u64::from(paired);
                let references = s.next(first, restart);
                if starts && !restart {
                    let base = receiver.slots[references.reference.slot].map(|(held, _)| held);
                    assert_eq!(base, Some(receiver.newest_base));
                    follows.insert((before as u8, s.current_pattern() as u8));
                }
                assert_eq!(references.shown_later(), paired);
                receiver.take(first, &references);
                if paired {
                    s.set_in_order(false);
                    let between = s.next(next, false);
                    assert!(between.secondary_follows() && between.refresh.is_empty());
                    receiver.take(next, &between);
                }
                next += 1 + u64::from(paired);
            }
            assert_eq!(follows.len(), usize::from(layers + 2).pow(2), "{layers}");
        }
    }

    #[test]
    fn layered_pairs_halve_the_anchors_that_later_frames_need() {
        let mut s = TemporalStructure::new(3).with_delay(Some(TemporalPattern::LayeredPairs), true);
        s.next(0, true);
        s.set_in_order(false);
        let coded: Vec<_> = [2, 1, 4, 3, 6]
            .into_iter()
            .map(|i| {
                let r = s.next(i, false);
                (r.reference.distance, r.temporal_id(), r.refresh.is_empty())
            })
            .collect();
        let expected = [
            (2, 0, false),
            (1, 2, true),
            (4, 0, false),
            (1, 2, true),
            (2, 0, false),
        ];
        assert_eq!(coded, expected);
    }
}
