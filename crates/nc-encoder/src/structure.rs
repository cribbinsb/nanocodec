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
//! An adaptive structure (`TemporalStructure::adaptive`) chooses flat,
//! L1T2 or (in a three-layer stream, under stricter limits) L1T3 per
//! mini-GOP from the camera and scene motion the analysis measures,
//! switching at T0 frames only. Every mini-GOP keeps the stream's
//! signalling: an L1T2 mini-GOP of a three-layer stream labels its leaf T2.
//!
//! Every frame references exactly one earlier frame, so coding order is
//! display order (no reorder delay). T0 frames reference only T0 frames,
//! and top-layer frames are never referenced, so a decoder can drop the top
//! layer (or keep T0 alone) and still decode what is left. A key frame
//! refreshes every slot and restarts the pattern at position 0.

use nc_analysis::StillEvidence;
use nc_analysis::link::{FrameLink, MAX_REFERENCE_SLOTS, ReferenceLink, SlotMask};

use crate::layer::LayerPosition;
use crate::layer_model::LayerModel;
use crate::params::LayerParams;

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
}

impl FrameReferences {
    /// An inter frame of a flat chain: references the previous frame in
    /// slot 0 and replaces it.
    pub const FLAT: FrameReferences = FrameReferences {
        position: LayerPosition::FLAT,
        reference: FrameLink::PREVIOUS.reference,
        refresh: FrameLink::PREVIOUS.refresh,
        secondary: None,
    };

    /// The secondary reference's distance over the primary's, when the
    /// frame has one: motion measured against the primary is scaled by it
    /// to seed the secondary's search.
    #[must_use]
    pub fn secondary_ratio(&self) -> Option<f32> {
        let primary = self.reference.distance.max(1) as f32;
        self.secondary.map(|link| link.distance as f32 / primary)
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

/// One position of a mini-GOP pattern.
#[derive(Debug, Clone, Copy)]
struct PatternEntry {
    layer: u8,
    reference_slot: usize,
    refresh: SlotMask,
}

const fn entry(layer: u8, reference_slot: usize, refresh: SlotMask) -> PatternEntry {
    PatternEntry {
        layer,
        reference_slot,
        refresh,
    }
}

/// The patterns, indexed by `layers - 1`.
const PATTERNS: [&[PatternEntry]; MAX_TEMPORAL_LAYERS as usize] = [
    &[entry(0, 0, SlotMask::only(0))],
    &[entry(0, 0, SlotMask::only(0)), entry(1, 0, SlotMask::NONE)],
    &[
        entry(0, 0, SlotMask::only(0)),
        entry(2, 0, SlotMask::NONE),
        entry(1, 0, SlotMask::only(1)),
        entry(2, 1, SlotMask::NONE),
    ],
];

/// Entry `position` of the `pattern_layers`-layer pattern in a stream of
/// `stream_layers` layers, its top layer labelled as the stream's top layer.
fn pattern_entry(pattern_layers: u8, stream_layers: u8, position: usize) -> PatternEntry {
    let mut entry = PATTERNS[usize::from(pattern_layers - 1)][position];
    if pattern_layers > 1 && entry.layer + 1 == pattern_layers {
        entry.layer = stream_layers - 1;
    }
    entry
}

/// Reference slots a structure of `temporal_layers` layers keeps (codecs
/// size their reference buffers from it).
#[must_use]
pub fn reference_slots(temporal_layers: u8) -> usize {
    TemporalStructure::new(temporal_layers).slot_count()
}

/// Farthest back, in frames, any frame of a structure of `temporal_layers`
/// layers references: its period, the distance from one T0 frame to the
/// next (an adaptive structure switches patterns at T0 frames only, and a
/// restart refreshes every slot).
#[must_use]
pub fn longest_reference_distance(temporal_layers: u8) -> u64 {
    PATTERNS[usize::from(temporal_layers - 1)].len() as u64
}

/// When an adaptive structure layers a mini-GOP (`LayerParams::adaptive*`).
///
/// Layering pays where the longer reference distance costs little: a still
/// camera. It loses on camera motion and on scenes whose difference is
/// mostly compensable motion, which grows with distance (measured: static
/// TRAIN clips gain 7-11% BD-rate with L1T3, moving ones lose 2-12%;
/// `docs/handoff/hierarchical-p.md`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdaptiveRule {
    /// Largest camera motion (luma samples per frame: global translation
    /// plus zoom at the picture edge) of a layered mini-GOP.
    pub max_camera_motion: f32,
    /// Largest compensable share of the frame difference
    /// (`MotionAnalysis::compensable_share`) of a layered mini-GOP.
    pub max_compensable: f32,
    /// Smallest still-block fraction (`nc_analysis::still`) of a layered
    /// mini-GOP; 0 disables the gate.
    pub min_still: f32,
    /// Largest share of repeated input frames (`FrameAnalysis::repeat`) of
    /// a layered mini-GOP; 1 disables the gate. A source that duplicates
    /// frames codes its repeats almost free in a flat chain, while a
    /// layer pattern out of step with the repeats predicts real changes
    /// over longer distances: on the layer-gate fitting clips the two
    /// sources repeating every other frame lost 18% and 46% `J_real` with
    /// L1T3, every other clip had none (`docs/handoff/hierarchical-p.md`
    /// "Layer gate").
    pub max_repeat_share: f32,
    /// Largest static-block fraction (`PreAnalysis::static_fraction`,
    /// distance-1 frames) of a layered mini-GOP; 1 disables the gate.
    /// Mostly unchanged scenes already code cheaply flat (static skip, the
    /// flat QP cadence's static scaling); on the layer-gate fitting clips
    /// layering gained on handheld, pan and busy scenes and lost on the
    /// most static ones (fixed cameras over quiet scenes, conference).
    pub max_static: f32,
    /// Largest camera jitter of a layered mini-GOP: the change in camera
    /// motion (luma samples per frame) between distance-1 frames two frames
    /// apart, so that flat and layered streams (whose distance-1 frames
    /// are two apart) measure it alike; at or above
    /// [`CAMERA_JITTER_OFF`] the gate is off. A shaking camera (bodycam)
    /// defeats the longer-distance prediction of the base layer: on the
    /// layer-gate fitting clips layered bodycam footage gained on average
    /// but its worst 1% of windows lost 11%; up to a jitter of 2 the gain
    /// stayed (-6.8%) and the worst windows held (+0.6%).
    pub max_camera_jitter: f32,
    /// Largest inheritance loss (`inheritance.rs`: luma dB the other frames
    /// of a mini-GOP lose against its high-quality frame per QP unit
    /// coarser) of a layered mini-GOP; at or above
    /// [`INHERITANCE_LOSS_OFF`] the gate is off. A layered mini-GOP funds
    /// its base frame much better than the frames above it, which pays
    /// only where they inherit it: forced L1T3 against flat on the 31
    /// long-window clips of draw 2026-11-14 (AV1 Default, 600 frames,
    /// PSNR-YUV rate) won on 13 of 18 clips below 0.16 (mean -3.2%) and on
    /// 3 of 13 at or above (mean +6.8%). A scene not yet measured stays
    /// flat: a flat mini-GOP with a cadence measures it.
    pub max_inheritance_loss: f32,
    /// Share of blocks moving coherently ([`StillObservation::Measured`],
    /// running average) below which a layered mini-GOP is a noisy still
    /// scene and stays flat; 0 switches the gate off. A still scene's frame
    /// difference is temporal noise that no reference predicts, so the
    /// better-funded base layer passes nothing on to the frames above it,
    /// which only lose: `static_otw_homes390` lost 1-10% `J_real` with L1T3
    /// in every gated preset (`docs/handoff/hierarchical-p.md` "Layer gate
    /// re-fit"). The observation exists only where the search found broad
    /// stationary support, so the gate needs no residual limit of its own: a
    /// residual limit (`layers.adaptive_max_noise_residual`) was below every
    /// measured frame against the reconstructed reference and decided
    /// nothing (`docs/handoff/noisy-still-evidence.md`). While the
    /// observation is unavailable ([`StillObservation::Unavailable`]) the
    /// gate does not veto.
    pub noise_max_motion: f32,
    /// A flat stream switches to layering only below this fraction of both
    /// motion limits, and above the still minimum divided by it (hysteresis): the averages of borderline scenes hover around
    /// a single threshold and would otherwise flip structure every few
    /// mini-GOPs (`crowd_mot17_09`, compensable share 0.51–0.80).
    pub enter_ratio: f32,
    /// Minimum relative quantizer (`0..=1`) for layering; 0 disables the gate.
    /// Below this (high bitrates), distance-1 flat P frames replace layered
    /// mini-GOPs (`layers.adaptive_min_quantizer`).
    pub min_quantizer: f32,
    /// Largest camera motion (luma samples per frame, running average) of
    /// an L1T3 mini-GOP; a layered mini-GOP of a three-layer stream above it
    /// is L1T2. At or above [`CAMERA_MOTION_OFF`] the gate is off (the full
    /// pattern wherever layering is allowed).
    ///
    /// L1T3's base frame predicts from four frames back and its leaves from
    /// up to two, against two and one in L1T2: camera motion grows with that
    /// distance, and the extra distance pays only where the camera holds
    /// still. CBR, H.264 Veryfast, 18 clips x 2 rates x 150 frames, forced
    /// L1T2 against L1T3 where the gate layered (PSNR-YUV BD-rate): the
    /// moving cameras (mean 1.1 to 3.0 samples/frame: bodycam, driving,
    /// pans) gained 0.7 to 4.5 % with L1T2 apart from two pans (2 and 6 %
    /// worse); the still cameras (0.04 to 0.5) lost 0.7 to 12.6 % with it,
    /// apart from two talking heads (0.2 and 0.5 % better).
    pub deep_max_camera_motion: f32,
}

/// The `layers.adaptive*` rule (the parameters live in `params.rs`).
impl LayerParams {
    /// The adaptive structure rule, if enabled.
    #[must_use]
    pub fn adaptive_rule(&self) -> Option<AdaptiveRule> {
        (self.adaptive >= 0.5).then_some(AdaptiveRule {
            max_camera_motion: self.adaptive_max_camera_motion,
            max_compensable: self.adaptive_max_compensable,
            min_still: self.adaptive_min_still,
            max_repeat_share: self.adaptive_max_repeat_share,
            max_static: self.adaptive_max_static,
            max_camera_jitter: self.adaptive_max_camera_jitter,
            max_inheritance_loss: self.adaptive_max_inheritance_loss,
            noise_max_motion: if self.retired_noise_gate_off() {
                0.0
            } else {
                self.adaptive_noise_max_motion
            },
            enter_ratio: self.adaptive_enter_ratio,
            min_quantizer: self.adaptive_min_quantizer,
            deep_max_camera_motion: self.adaptive_deep_max_camera_motion,
        })
    }

    /// The debug override of the adaptive choice, if set (`layers.debug_force_*`).
    #[must_use]
    pub fn structure_force(&self) -> Option<StructureForce> {
        // Parameters are validated to small non-negative integers' range first.
        (self.debug_force_layers >= 0.5).then(|| {
            let from = self.debug_force_from.round() as u64;
            StructureForce {
                layers: self.debug_force_layers.round() as u8,
                from,
                until: if self.debug_force_frames >= 0.5 {
                    from + self.debug_force_frames.round() as u64
                } else {
                    u64::MAX
                },
            }
        })
    }

    /// Whether a deprecated v0.12.0 limit is set to the value that switched
    /// that release's noisy-still gate off
    /// ([`crate::params::RETIRED_NOISE_GATE`]): it switches today's off too.
    fn retired_noise_gate_off(&self) -> bool {
        let [residual, compensable] = crate::params::RETIRED_NOISE_GATE;
        residual.switches_off(self.adaptive_max_noise_residual)
            || compensable.switches_off(self.adaptive_noise_compensable)
    }
}

/// A debug override of an adaptive structure's choice (`layers.debug_force_*`): every
/// mini-GOP starting in frames `from..until` takes the `layers`-layer pattern (capped at the
/// stream's), whatever the rule says. It measures what a decision is worth (two encodes
/// differing only in the forced span, `docs/handoff/layer-decision-model.md`); it is never a
/// control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StructureForce {
    /// Pattern layers of a forced mini-GOP (1 = flat).
    pub layers: u8,
    /// First frame index whose mini-GOP is forced.
    pub from: u64,
    /// First frame index past the forced span.
    pub until: u64,
}

/// What the adaptive rule reads (its running averages and the stream's inheritance loss and
/// quantizer trend) and the last frame's raw signal, for the structure log
/// (`nanocodec encode --structure-log`) and offline fitting of the decision.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StructureTrace {
    /// Layers of the current mini-GOP's pattern.
    pub pattern_layers: u8,
    /// Running average camera motion (luma samples per frame).
    pub camera_motion: f32,
    /// Running average compensable share (distance-1 frames).
    pub compensable: f32,
    /// Running average still-block fraction.
    pub still_fraction: f32,
    /// Running average share of repeated input frames.
    pub repeat_share: f32,
    /// Running average static-block fraction (distance-1 frames).
    pub static_fraction: f32,
    /// Running average coherently moving share of the noisy-still evidence, if measured.
    pub still_motion: Option<f32>,
    /// Running average camera jitter, once measured.
    pub camera_jitter: Option<f32>,
    /// The stream's inheritance loss, when reported.
    pub inheritance_loss: Option<f32>,
    /// Running average relative quantizer of the committed frames.
    pub quantizer: Option<f32>,
    /// The last frame's signal, if it had one.
    pub last: Option<MotionSignal>,
}

/// One frame's motion, as the adaptive rule reads it.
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
    /// The noisy-still gate's joint observation of a frame analysed against
    /// its immediate predecessor ([`StillObservation`]); `None` over longer
    /// distances, which are deliberately not sampled and leave the gate's
    /// last adjacent decision as it was.
    pub still: Option<StillObservation>,
    /// The search's raw still evidence behind `still` (adjacent frames the
    /// gate sampled), for the structure log only: the rule reads `still`.
    pub evidence: Option<StillEvidence>,
}

/// What one adjacent frame tells the noisy-still gate: its two readings
/// come from one measurement (`nc_analysis::StillEvidence`) and are kept
/// together, so that missing evidence never leaves one stale beside a
/// fresh other.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StillObservation {
    /// Too little stationary support to call the scene still: the gate is
    /// unavailable (does not veto) until a measured frame arrives.
    Unavailable,
    /// The share of blocks moving coherently, read on a frame with broad
    /// stationary support.
    Measured {
        /// The coherently moving share.
        motion: f32,
    },
}

/// An L1T3 camera-motion limit at or above this switches that gate off.
pub const CAMERA_MOTION_OFF: f32 = 64.0;

/// A camera-jitter limit at or above this switches the jitter gate off.
pub const CAMERA_JITTER_OFF: f32 = 64.0;

/// An inheritance-loss limit at or above this switches the inheritance gate
/// off.
pub const INHERITANCE_LOSS_OFF: f32 = 4.0;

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

    /// The average (0 before any value).
    fn value(self) -> f32 {
        self.0.unwrap_or(0.0)
    }

    /// The average, `None` before any value.
    fn known(self) -> Option<f32> {
        self.0
    }
}

/// Running averages of the motion signal.
#[derive(Debug, Clone, Copy, Default)]
struct MotionTrend {
    camera_motion: Average,
    compensable: Average,
    still_fraction: Average,
    repeat_share: Average,
    static_fraction: Average,
    /// The noisy-still gate's moving share, started by the first measured
    /// frame after the gate was last unavailable (none: unavailable).
    still_motion: Average,
    /// Frames still to pass before the next noisy-still sample
    /// ([`STILL_SAMPLE_PERIOD`]).
    still_wait: u32,
    /// Noisy-still observations delivered so far (they rotate the sampled
    /// superblocks, `nc_analysis::motion::EvidenceLattice`).
    still_samples: u32,
    /// `None` until two distance-1 frames two apart have been seen (the
    /// jitter gate keeps the stream flat until then).
    camera_jitter: Option<f32>,
    /// Camera motion of the last two distance-1 frames, newest first.
    adjacent_camera: [Option<f32>; 2],
    seen: bool,
}

/// Weight of the newest frame in the motion trend. A slow average (about a
/// 10-frame time constant) separates scene classes better than the
/// per-frame values: the global-motion fit of noisy still scenes jumps to
/// 3 px/frame on single frames (`static_meva_hospital`).
const TREND_WEIGHT: f32 = 0.1;

/// The noisy-still observation is sampled on at most one frame in this many
/// (the first distance-1 frame once that many frames have passed; flat and
/// layered streams alike, one per L1T3 mini-GOP), at a quarter of the work
/// of every distance-1 frame (which cost 1.6-3.2 % of H.264 Veryfast's
/// instructions, 2026-12-04). Each sample takes the trend's usual weight
/// ([`TREND_WEIGHT`]), so the average moves about four times slower in
/// frames than a dense one: a veto sets in later and lifts as soon as a
/// sample's moving share reaches ten times the limit (the moving clips
/// read 0.13-0.43). Against every distance-1 frame sampled, on the nine
/// acceptance clips (H.264 Veryfast, Medium, Slower, both rates), the layer
/// decisions were identical except `rva_jaani`, whose veto came 4-12 frames
/// later (54 top-layer frames against 45-54); compounding the weight to keep
/// the time constant in frames (`1 - 0.9^4`) set that veto 24 frames earlier
/// and broke `neda_manor`'s layering for six frames at Medium and Slower.
const STILL_SAMPLE_PERIOD: u32 = 4;

/// The reference/GOP manager for one stream.
#[derive(Debug, Clone)]
pub struct TemporalStructure {
    /// Layers of the stream (its signalling and layer ids).
    layers: u8,
    /// Layers of the current mini-GOP's pattern (`layers` unless adaptive).
    pattern_layers: u8,
    /// Position of the next frame in the current mini-GOP.
    position: usize,
    /// Per-mini-GOP structure choice; `None` keeps `layers` throughout.
    adaptive: Option<AdaptiveRule>,
    /// An adaptive structure held flat from its next mini-GOP on (a feature
    /// that needs every frame to reference the previous one, intra refresh).
    hold_flat: bool,
    trend: MotionTrend,
    /// The inheritance loss last reported (`observe_inheritance`).
    inheritance_loss: Option<f32>,
    /// Moving average of the committed frames' relative quantizer (`observe_quantizer`).
    quantizer_trend: Option<f32>,
    /// Index of the frame each slot holds (valid once a key frame has been
    /// coded, which refreshes all of them).
    slot_frame: [u64; MAX_REFERENCE_SLOTS],
    /// A debug override of the adaptive choice ([`StructureForce`]).
    force: Option<StructureForce>,
    /// The last observed frame's signal (for [`StructureTrace`] and the
    /// learned decision).
    last_signal: Option<MotionSignal>,
    /// The learned decision replacing the rule's limits
    /// (`layers.adaptive_model`), once rate control gives it a target.
    model: Option<Box<LayerModel>>,
    /// The last key frame's index (the learned decision's averages start
    /// after it).
    key_index: Option<u64>,
}

impl TemporalStructure {
    /// A structure with `layers` temporal layers (1..=[`MAX_TEMPORAL_LAYERS`]).
    ///
    /// # Panics
    ///
    /// If `layers` is out of range (the configuration is validated first).
    #[must_use]
    pub fn new(layers: u8) -> Self {
        assert!((1..=MAX_TEMPORAL_LAYERS).contains(&layers));
        Self {
            layers,
            pattern_layers: layers,
            position: 0,
            adaptive: None,
            hold_flat: false,
            trend: MotionTrend::default(),
            inheritance_loss: None,
            quantizer_trend: None,
            slot_frame: [0; MAX_REFERENCE_SLOTS],
            force: None,
            last_signal: None,
            model: None,
            key_index: None,
        }
    }

    /// A stream signalled with `layers` layers whose mini-GOPs are flat,
    /// L1T2 or fully layered as `rule` decides from the motion trend. Switching
    /// happens only at T0 frames, which always reference the previous T0,
    /// so every codec's signalling stays the `layers`-layer one.
    #[must_use]
    pub fn adaptive(layers: u8, rule: AdaptiveRule) -> Self {
        Self {
            adaptive: Some(rule),
            pattern_layers: 1,
            ..Self::new(layers)
        }
    }

    /// The structure with a debug override of its adaptive choice ([`StructureForce`]); no
    /// effect on a fixed structure.
    #[must_use]
    pub fn with_force(self, force: Option<StructureForce>) -> Self {
        Self { force, ..self }
    }

    /// The structure with the learned decision (`layers.adaptive_model`) in
    /// place of its rule's limits; no effect on a fixed structure.
    #[must_use]
    pub(crate) fn with_model(self, model: Option<LayerModel>) -> Self {
        // Boxed: the model holds its own kernel table, and spatial streams keep
        // several structures in one array.
        Self {
            model: model.map(Box::new),
            ..self
        }
    }

    /// Rate control's target (bits per second of a `width` x `height`
    /// stream): the learned decision decides only with one.
    pub fn set_rate_target(&mut self, bits_per_second: f32, width: usize, height: usize) {
        if let Some(model) = self.model.as_mut() {
            model.set_target(bits_per_second, width, height);
        }
    }

    /// Whether the state now (after frame `index - 1`) is an inter frame's
    /// that the learned decision has not yet added to its averages.
    fn pending_inter(&self, index: u64) -> bool {
        self.key_index.is_some_and(|key| index > key + 1)
    }

    /// What the adaptive rule reads now ([`StructureTrace`]).
    #[must_use]
    pub fn trace(&self) -> StructureTrace {
        let t = &self.trend;
        StructureTrace {
            pattern_layers: self.pattern_layers,
            camera_motion: t.camera_motion.value(),
            compensable: t.compensable.value(),
            still_fraction: t.still_fraction.value(),
            repeat_share: t.repeat_share.value(),
            static_fraction: t.static_fraction.value(),
            still_motion: t.still_motion.known(),
            camera_jitter: t.camera_jitter,
            inheritance_loss: self.inheritance_loss,
            quantizer: self.quantizer_trend,
            last: self.last_signal,
        }
    }

    /// Reference slots this structure uses (the encoder keeps one
    /// reconstruction per slot).
    #[must_use]
    pub fn slot_count(&self) -> usize {
        PATTERNS[usize::from(self.layers - 1)]
            .iter()
            .flat_map(|e| (0..MAX_REFERENCE_SLOTS).filter(move |&s| e.refresh.contains(s)))
            .max()
            .map_or(1, |s| s + 1)
    }

    /// Whether mini-GOPs are chosen adaptively ([`TemporalStructure::adaptive`]).
    #[must_use]
    pub fn is_adaptive(&self) -> bool {
        self.adaptive.is_some()
    }

    /// Hold an adaptive structure flat from its next mini-GOP on, or release
    /// it; the mini-GOP in progress finishes as chosen. No effect on a fixed
    /// structure.
    pub fn set_hold_flat(&mut self, hold: bool) {
        self.hold_flat = hold;
    }

    /// Whether the adaptive rule reads `MotionSignal::repeat` (the analysis
    /// detects repeats only then).
    #[must_use]
    pub fn reads_repeats(&self) -> bool {
        self.adaptive
            .is_some_and(|rule| rule.max_repeat_share < 1.0)
    }

    /// The index of the noisy-still observation the next frame samples, if
    /// it is analysed against its immediate predecessor
    /// ([`MotionSignal::still`]; the analysis counts it only then): the gate
    /// is on and [`STILL_SAMPLE_PERIOD`] frames have passed since the last
    /// sample. `None`: the frame is not sampled.
    #[must_use]
    pub fn still_sample(&self) -> Option<u32> {
        (self.trend.still_wait == 0
            && self
                .adaptive
                .is_some_and(|rule| rule.noise_max_motion > 0.0))
        .then_some(self.trend.still_samples)
    }

    /// The stream's inheritance loss so far (`Inheritance::loss`), for the
    /// inheritance gate of an adaptive structure.
    pub fn observe_inheritance(&mut self, loss: Option<f32>) {
        self.inheritance_loss = loss;
    }

    /// Feed the motion of the frame just analysed (adaptive structures).
    pub fn observe(&mut self, signal: MotionSignal) {
        self.last_signal = Some(signal);
        if let Some(model) = self.model.as_mut() {
            model.observe_evidence(signal.evidence);
        }
        let trend = &mut self.trend;
        trend.camera_motion.add(signal.camera_motion);
        if let Some(fraction) = signal.still_fraction {
            trend.still_fraction.add(fraction);
        }
        if let Some(share) = signal.compensable {
            trend.compensable.add(share);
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
        match signal.still {
            None => trend.still_wait = trend.still_wait.saturating_sub(1),
            Some(still) => {
                match still {
                    StillObservation::Unavailable => trend.still_motion = Average::default(),
                    StillObservation::Measured { motion } => {
                        trend.still_motion.add(motion);
                    }
                }
                trend.still_wait = STILL_SAMPLE_PERIOD - 1;
                trend.still_samples = trend.still_samples.wrapping_add(1);
            }
        }
        if let Some(repeat) = signal.repeat {
            trend.repeat_share.add(if repeat { 1.0 } else { 0.0 });
        }
        trend.seen = true;
    }

    /// Record a committed frame's relative quantizer (`0..=1`) for the
    /// high-rate layer gate (`AdaptiveRule::min_quantizer`).
    pub fn observe_quantizer(&mut self, relative_quantizer: f32) {
        self.quantizer_trend = Some(self.quantizer_trend.map_or(relative_quantizer, |old| {
            old + TREND_WEIGHT * (relative_quantizer - old)
        }));
    }

    /// The pattern of the mini-GOP starting at frame `index`.
    fn choose_pattern(&self, index: u64) -> u8 {
        let forced = self
            .force
            .filter(|f| (f.from..f.until).contains(&index))
            .map(|f| f.layers.clamp(1, self.layers));
        match self.adaptive {
            None => self.layers,
            Some(_) if self.hold_flat => 1,
            Some(_) if forced.is_some() => forced.unwrap_or(1),
            // As the rule, nothing is layered before the first observation (the
            // key's own mini-GOP: no input measured, and no such decision in the
            // training data).
            Some(_) if self.trend.seen && self.model.as_ref().is_some_and(|m| m.ready()) => {
                let pending = self.pending_inter(index);
                match &self.model {
                    Some(model) if model.decide(&self.trace(), pending).layered => self.layers,
                    _ => 1,
                }
            }
            Some(rule) => {
                // Staying layered uses the limits; switching to it needs
                // margin (`enter_ratio`).
                let scale = if self.pattern_layers > 1 {
                    1.0
                } else {
                    rule.enter_ratio
                };
                // A limit of 1 on a fraction is off (no margin either).
                let below = |value: f32, limit: f32| limit >= 1.0 || value <= limit * scale;
                let noisy_still = self
                    .trend
                    .still_motion
                    .known()
                    .is_some_and(|motion| motion < rule.noise_max_motion);
                let layered = self.trend.seen
                    && self.trend.camera_motion.value() <= rule.max_camera_motion * scale
                    && self.trend.compensable.value() <= rule.max_compensable * scale
                    && self.trend.still_fraction.value() * scale >= rule.min_still
                    && below(self.trend.repeat_share.value(), rule.max_repeat_share)
                    && below(self.trend.static_fraction.value(), rule.max_static)
                    && (rule.max_camera_jitter >= CAMERA_JITTER_OFF
                        || self
                            .trend
                            .camera_jitter
                            .is_some_and(|jitter| jitter <= rule.max_camera_jitter * scale))
                    && !noisy_still
                    && (rule.max_inheritance_loss >= INHERITANCE_LOSS_OFF
                        || self
                            .inheritance_loss
                            .is_some_and(|loss| loss <= rule.max_inheritance_loss * scale))
                    && (rule.min_quantizer <= 0.0
                        || self
                            .quantizer_trend
                            .is_none_or(|q| q * scale >= rule.min_quantizer));
                if !layered {
                    1
                } else if self.layers < MAX_TEMPORAL_LAYERS || self.deep_allowed(rule) {
                    self.layers
                } else {
                    2
                }
            }
        }
    }

    /// Whether a layered mini-GOP takes the full three-layer pattern:
    /// staying L1T3 uses the limit, switching to it needs the entry margin
    /// (`AdaptiveRule::enter_ratio`).
    fn deep_allowed(&self, rule: AdaptiveRule) -> bool {
        let scale = if self.pattern_layers < MAX_TEMPORAL_LAYERS {
            rule.enter_ratio
        } else {
            1.0
        };
        rule.deep_max_camera_motion >= CAMERA_MOTION_OFF
            || self.trend.camera_motion.value() <= rule.deep_max_camera_motion * scale
    }

    /// Entry `position` of the current pattern, with its top layer labelled
    /// as the stream's top layer (an L1T2 mini-GOP of a three-layer stream
    /// codes its leaf as T2, keeping every top-layer frame droppable).
    fn entry(&self, position: usize) -> PatternEntry {
        pattern_entry(self.pattern_layers, self.layers, position)
    }

    fn period(&self) -> usize {
        PATTERNS[usize::from(self.pattern_layers - 1)].len()
    }

    /// Whether the next inter frame may be skipped without disturbing the
    /// structure: any frame of a flat mini-GOP (the chain simply continues
    /// from the last coded frame), or a top-layer frame of a layered one,
    /// which no frame references (skipping it is partial sub-stream
    /// extraction).
    #[must_use]
    pub fn next_is_droppable(&self) -> bool {
        self.droppable_at(self.position)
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

    fn droppable_at(&self, position: usize) -> bool {
        let entry = PATTERNS[usize::from(self.pattern_layers - 1)][position % self.period()];
        self.pattern_layers == 1 || entry.layer + 1 == self.pattern_layers
    }

    /// Skip the next frame without coding it. A layered mini-GOP keeps the
    /// skipped top-layer frame's place and returns its layer; a flat one
    /// returns `None`, and its next frame takes the skipped frame's index.
    pub fn drop_next(&mut self) -> Option<u8> {
        if self.pattern_layers == 1 {
            return None;
        }
        let layer = self.entry(self.position).layer;
        self.advance();
        Some(layer)
    }

    /// The learned decision's running state after it chose the mini-GOP
    /// starting at `index` from the state `before`.
    fn commit_model_decision(&mut self, index: u64, before: &StructureTrace) {
        if !self.trend.seen {
            return;
        }
        let pending = self.pending_inter(index);
        if let Some(model) = self.model.as_mut().filter(|model| model.ready()) {
            let decision = model.decide(before, pending);
            model.commit(decision, before.pattern_layers > 1, self.pattern_layers > 1);
        }
    }

    /// The learned decision's averages: the state after frame `index - 1`
    /// joins them once frame `index` is decided (a key restarts them).
    fn accumulate_for_model(&mut self, index: u64, restart: bool) {
        if self.model.is_none() {
            return;
        }
        let pending = self.pending_inter(index).then(|| self.trace());
        if let Some(model) = self.model.as_mut() {
            if restart {
                model.restart();
            } else if let Some(trace) = pending {
                model.accumulate(&trace);
            }
        }
        if restart {
            self.key_index = Some(index);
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
        let pattern_layers = if position == 0 {
            self.choose_pattern(index)
        } else {
            self.pattern_layers
        };
        let entry = pattern_entry(pattern_layers, self.layers, position);
        let reference = ReferenceLink {
            slot: entry.reference_slot,
            distance: u32::try_from(index - self.slot_frame[entry.reference_slot])
                .unwrap_or(u32::MAX)
                .max(1),
        };
        FrameReferences {
            position: LayerPosition {
                layer: entry.layer,
                // A flat mini-GOP of an adaptive stream is coded as a flat
                // stream (QP cadence, rate model, decision base cadence);
                // only its signalling keeps the stream's layers. Reporting
                // the stream's layers made every such frame a T0 "base":
                // HEVC Fast on crowd, flat throughout, lost 4-8% J_real
                // against a flat stream (static-detect, 2026-11-09).
                layers: if pattern_layers == 1 { 1 } else { self.layers },
                position: position as u8,
                period: PATTERNS[usize::from(pattern_layers - 1)].len() as u8,
            },
            reference,
            refresh: if restart {
                SlotMask::ALL
            } else {
                entry.refresh
            },
            secondary: None,
        }
    }

    /// The references of frame `index` (coding order), which restarts the
    /// pattern if `restart` ([`TemporalStructure::peek`]). Must be called
    /// once per coded frame, in order.
    pub fn next(&mut self, index: u64, restart: bool) -> FrameReferences {
        let references = self.peek(index, restart);
        if restart {
            self.position = 0;
        }
        if self.position == 0 {
            let before = self.trace();
            self.pattern_layers = self.choose_pattern(index);
            self.commit_model_decision(index, &before);
        }
        self.accumulate_for_model(index, restart);
        for (slot, frame) in self.slot_frame.iter_mut().enumerate() {
            if references.refresh.contains(slot) {
                *frame = index;
            }
        }
        self.advance();
        references
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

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

    #[test]
    fn adaptive_structure_switches_only_at_t0() {
        let rule = AdaptiveRule {
            max_camera_motion: 1.0,
            max_compensable: 0.5,
            min_still: 0.0,
            max_repeat_share: 1.0,
            max_static: 1.0,
            max_camera_jitter: CAMERA_JITTER_OFF,
            max_inheritance_loss: INHERITANCE_LOSS_OFF,
            noise_max_motion: 0.0,
            enter_ratio: 0.9,
            min_quantizer: 0.0,
            deep_max_camera_motion: CAMERA_MOTION_OFF,
        };
        let still = MotionSignal {
            camera_motion: 0.0,
            compensable: Some(0.1),
            still_fraction: Some(0.0),
            repeat: None,
            static_fraction: None,
            still: None,
            evidence: None,
        };
        let panning = MotionSignal {
            camera_motion: 8.0,
            compensable: Some(0.9),
            still_fraction: Some(0.0),
            repeat: None,
            static_fraction: None,
            still: None,
            evidence: None,
        };
        let mut s = TemporalStructure::adaptive(3, rule);
        let mut layers = Vec::new();
        for i in 0..24u64 {
            let r = s.next(i, i == 0);
            layers.push(r.position.layer);
            // A frame never references a later-refreshed slot's frame.
            assert!(r.reference.distance >= 1);
            s.observe(if i < 10 { still } else { panning });
        }
        // The key is flat (no trend yet); layered from the next T0 while
        // still, flat again once the pan has moved the trend; changes
        // happen at T0 frames only.
        assert_eq!(layers[..9], [0, 0, 2, 1, 2, 0, 2, 1, 2]);
        assert!(layers[20..].iter().all(|&l| l == 0));
    }

    #[test]
    fn moving_cameras_take_l1t2_and_still_ones_l1t3() {
        let rule = AdaptiveRule {
            max_camera_motion: 16.0,
            max_compensable: 1.0,
            min_still: 0.0,
            max_repeat_share: 1.0,
            max_static: 1.0,
            max_camera_jitter: CAMERA_JITTER_OFF,
            max_inheritance_loss: INHERITANCE_LOSS_OFF,
            noise_max_motion: 0.0,
            enter_ratio: 0.9,
            min_quantizer: 0.0,
            deep_max_camera_motion: 1.0,
        };
        let layers_with_camera = |camera_motion: f32| {
            let mut s = TemporalStructure::adaptive(3, rule);
            let mut layers = Vec::new();
            for i in 0..13u64 {
                let r = s.next(i, i == 0);
                layers.push(r.position.layer);
                s.observe(MotionSignal {
                    camera_motion,
                    compensable: Some(0.3),
                    still_fraction: Some(0.0),
                    repeat: None,
                    static_fraction: None,
                    still: None,
                    evidence: None,
                });
            }
            layers
        };
        // A still camera: the full pattern; a panning one: L1T2, its leaf
        // labelled as the stream's top layer.
        assert_eq!(layers_with_camera(0.2)[1..9], [0, 2, 1, 2, 0, 2, 1, 2]);
        assert_eq!(layers_with_camera(4.0)[1..9], [0, 2, 0, 2, 0, 2, 0, 2]);
    }

    #[test]
    fn high_rates_keep_still_scenes_flat() {
        let rule = AdaptiveRule {
            max_camera_motion: 1.0,
            max_compensable: 0.5,
            min_still: 0.0,
            max_repeat_share: 1.0,
            max_static: 1.0,
            max_camera_jitter: CAMERA_JITTER_OFF,
            max_inheritance_loss: INHERITANCE_LOSS_OFF,
            noise_max_motion: 0.0,
            enter_ratio: 0.9,
            min_quantizer: 0.5,
            deep_max_camera_motion: CAMERA_MOTION_OFF,
        };
        let still = MotionSignal {
            camera_motion: 0.0,
            compensable: Some(0.1),
            still_fraction: Some(0.0),
            repeat: None,
            static_fraction: None,
            still: None,
            evidence: None,
        };
        // A still scene layers at a coarse quantizer and stays flat at a fine one.
        for (quantizer, layered) in [(0.8, true), (0.2, false)] {
            let mut s = TemporalStructure::adaptive(3, rule);
            let mut layers = Vec::new();
            for i in 0..12u64 {
                layers.push(s.next(i, i == 0).position.layer);
                s.observe(still);
                s.observe_quantizer(quantizer);
            }
            assert_eq!(
                layers.iter().any(|&l| l > 0),
                layered,
                "quantizer {quantizer}"
            );
        }
    }

    #[test]
    fn noisy_still_scenes_stay_flat() {
        let rule = AdaptiveRule {
            max_camera_motion: 16.0,
            max_compensable: 1.0,
            min_still: 0.0,
            max_repeat_share: 1.0,
            max_static: 1.0,
            max_camera_jitter: CAMERA_JITTER_OFF,
            max_inheritance_loss: INHERITANCE_LOSS_OFF,
            noise_max_motion: 0.01,
            enter_ratio: 0.9,
            min_quantizer: 0.0,
            deep_max_camera_motion: CAMERA_MOTION_OFF,
        };
        let layered_after = |motion: f32| {
            let mut s = TemporalStructure::adaptive(3, rule);
            let mut layers = Vec::new();
            for i in 0..12u64 {
                layers.push(s.next(i, i == 0).position.layer);
                s.observe(MotionSignal {
                    camera_motion: 0.0,
                    compensable: Some(0.05),
                    still_fraction: Some(0.0),
                    repeat: None,
                    static_fraction: Some(0.3),
                    still: Some(StillObservation::Measured { motion }),
                    evidence: None,
                });
            }
            layers[8..].iter().any(|&l| l > 0)
        };
        // Broad stationary support and no coherent motion: kept flat.
        assert!(!layered_after(0.001));
        // Content the search finds moving layers.
        assert!(layered_after(0.1));
    }

    #[test]
    fn scenes_that_do_not_inherit_or_are_unmeasured_stay_flat() {
        let rule = AdaptiveRule {
            max_camera_motion: 1.0,
            max_compensable: 0.5,
            min_still: 0.0,
            max_repeat_share: 1.0,
            max_static: 1.0,
            max_camera_jitter: CAMERA_JITTER_OFF,
            max_inheritance_loss: 0.16,
            noise_max_motion: 0.0,
            enter_ratio: 0.9,
            min_quantizer: 0.0,
            deep_max_camera_motion: CAMERA_MOTION_OFF,
        };
        let still = MotionSignal {
            camera_motion: 0.0,
            compensable: Some(0.0),
            still_fraction: Some(1.0),
            static_fraction: None,
            repeat: None,
            still: None,
            evidence: None,
        };
        let mut s = TemporalStructure::adaptive(3, rule);
        let mut index = 0;
        let mut mini_gop = |s: &mut TemporalStructure| {
            let layers = s.next(index, index == 0).position.layers;
            s.observe(still);
            index += 1;
            for _ in 1..s.period() {
                s.next(index, false);
                s.observe(still);
                index += 1;
            }
            layers
        };
        // Still, but nothing measured yet: flat.
        assert_eq!(mini_gop(&mut s), 1);
        assert_eq!(mini_gop(&mut s), 1);
        // The frames inherit: layered from the next mini-GOP on.
        s.observe_inheritance(Some(0.05));
        assert_eq!(mini_gop(&mut s), 3);
        // Inside the limit but not inside the entry margin: stays layered.
        s.observe_inheritance(Some(0.15));
        assert_eq!(mini_gop(&mut s), 3);
        // They stop inheriting (noise): flat again, and 0.15 no longer enters.
        s.observe_inheritance(Some(0.4));
        assert_eq!(mini_gop(&mut s), 1);
        s.observe_inheritance(Some(0.15));
        assert_eq!(mini_gop(&mut s), 1);
    }

    #[test]
    fn held_adaptive_structure_turns_flat_after_its_mini_gop() {
        let rule = AdaptiveRule {
            max_camera_motion: 1.0,
            max_compensable: 0.5,
            min_still: 0.0,
            max_repeat_share: 1.0,
            max_static: 1.0,
            max_camera_jitter: CAMERA_JITTER_OFF,
            max_inheritance_loss: INHERITANCE_LOSS_OFF,
            noise_max_motion: 0.0,
            enter_ratio: 0.9,
            min_quantizer: 0.0,
            deep_max_camera_motion: CAMERA_MOTION_OFF,
        };
        let still = MotionSignal {
            camera_motion: 0.0,
            compensable: Some(0.1),
            still_fraction: Some(0.0),
            repeat: None,
            static_fraction: None,
            still: None,
            evidence: None,
        };
        let mut s = TemporalStructure::adaptive(3, rule);
        let mut flat = Vec::new();
        for i in 0..16u64 {
            // Held from the middle of the second mini-GOP (frames 5-8).
            s.set_hold_flat(i >= 6);
            let r = s.next(i, i == 0);
            flat.push(r.position.layers == 1);
            s.observe(still);
        }
        // The layered mini-GOP in progress finishes; flat from the next T0.
        assert_eq!(
            flat[..9],
            [true, false, false, false, false, false, false, false, false]
        );
        assert!(flat[9..].iter().all(|&f| f));
    }

    #[test]
    fn adaptive_hysteresis_holds_borderline_scenes() {
        let rule = AdaptiveRule {
            max_camera_motion: 2.0,
            max_compensable: 0.68,
            min_still: 0.0,
            max_repeat_share: 1.0,
            max_static: 1.0,
            max_camera_jitter: CAMERA_JITTER_OFF,
            max_inheritance_loss: INHERITANCE_LOSS_OFF,
            noise_max_motion: 0.0,
            enter_ratio: 0.9,
            min_quantizer: 0.0,
            deep_max_camera_motion: CAMERA_MOTION_OFF,
        };
        let signal = |compensable| MotionSignal {
            camera_motion: 0.0,
            compensable: Some(compensable),
            still_fraction: Some(0.0),
            repeat: None,
            static_fraction: None,
            still: None,
            evidence: None,
        };
        // Between the enter (0.612) and stay (0.68) limits: a flat stream
        // stays flat, a layered one stays layered.
        let mut flat = TemporalStructure::adaptive(3, rule);
        flat.observe(signal(0.65));
        assert_eq!(flat.choose_pattern(0), 1);
        let mut layered = TemporalStructure::adaptive(3, rule);
        layered.observe(signal(0.3));
        layered.next(0, true);
        layered.next(1, false);
        assert_eq!(layered.pattern_layers, 3);
        for _ in 0..40 {
            layered.observe(signal(0.65));
        }
        assert_eq!(layered.choose_pattern(0), 3);
    }

    #[test]
    fn adaptive_layers_only_still_scenes_when_gated() {
        let rule = AdaptiveRule {
            max_camera_motion: 2.0,
            max_compensable: 0.68,
            min_still: 0.5,
            max_repeat_share: 1.0,
            max_static: 1.0,
            max_camera_jitter: CAMERA_JITTER_OFF,
            max_inheritance_loss: INHERITANCE_LOSS_OFF,
            noise_max_motion: 0.0,
            enter_ratio: 0.9,
            min_quantizer: 0.0,
            deep_max_camera_motion: CAMERA_MOTION_OFF,
        };
        // A fixed camera over a crowd: little compensable motion on
        // average, but few still blocks.
        let crowd = MotionSignal {
            camera_motion: 0.0,
            compensable: Some(0.3),
            still_fraction: Some(0.3),
            repeat: None,
            static_fraction: None,
            still: None,
            evidence: None,
        };
        let mut s = TemporalStructure::adaptive(2, rule);
        s.observe(crowd);
        assert_eq!(s.choose_pattern(0), 1);
        s.observe(MotionSignal {
            still_fraction: Some(0.9),
            ..crowd
        });
        // The running average (0.36) is still below the minimum.
        assert_eq!(s.choose_pattern(0), 1);
        for _ in 0..40 {
            s.observe(MotionSignal {
                still_fraction: Some(0.9),
                ..crowd
            });
        }
        assert_eq!(s.choose_pattern(0), 2);
        // A frame whose still map is unknown leaves the still trend as it was.
        let still = s.trend.still_fraction.value();
        s.observe(MotionSignal {
            still_fraction: None,
            ..crowd
        });
        assert_eq!(s.trend.still_fraction.value(), still);
        assert_eq!(s.choose_pattern(0), 2);
    }

    #[test]
    fn adaptive_keeps_repeating_static_and_shaking_sources_flat() {
        let rule = AdaptiveRule {
            max_camera_motion: f32::INFINITY,
            max_compensable: 1.0,
            min_still: 0.0,
            max_repeat_share: 0.25,
            max_static: 0.7,
            max_camera_jitter: 2.0,
            max_inheritance_loss: INHERITANCE_LOSS_OFF,
            noise_max_motion: 0.0,
            enter_ratio: 0.9,
            min_quantizer: 0.0,
            deep_max_camera_motion: CAMERA_MOTION_OFF,
        };
        // A handheld camera: much compensable motion, few still blocks.
        let handheld = MotionSignal {
            camera_motion: 10.0,
            compensable: Some(0.85),
            still_fraction: Some(0.05),
            repeat: Some(false),
            static_fraction: Some(0.2),
            still: None,
            evidence: None,
        };
        let mut s = TemporalStructure::adaptive(3, rule);
        s.observe(handheld);
        // No jitter measured yet: flat until two distance-1 frames two
        // apart have been seen.
        assert_eq!(s.choose_pattern(0), 1);
        s.observe(handheld);
        s.observe(handheld);
        assert_eq!(s.choose_pattern(0), 3);
        // Every other input repeated: the trend settles near one half.
        for frame in 0..40 {
            s.observe(MotionSignal {
                repeat: Some(frame % 2 == 0),
                ..handheld
            });
        }
        assert_eq!(s.choose_pattern(0), 1);
        // A mostly static scene stays flat too.
        let mut s = TemporalStructure::adaptive(3, rule);
        for _ in 0..3 {
            s.observe(MotionSignal {
                static_fraction: Some(0.9),
                ..handheld
            });
        }
        assert_eq!(s.choose_pattern(0), 1);
        // A shaking camera stays flat: camera motion alternating 4 and 10
        // samples per frame between distance-1 frames two apart.
        let mut s = TemporalStructure::adaptive(3, rule);
        for frame in 0..40 {
            s.observe(MotionSignal {
                camera_motion: if frame % 4 < 2 { 4.0 } else { 10.0 },
                ..handheld
            });
        }
        assert_eq!(s.choose_pattern(0), 1);
        // Undetected (None) leaves the trend as it is.
        s.observe(MotionSignal {
            repeat: None,
            static_fraction: None,
            ..handheld
        });
        assert_eq!(s.choose_pattern(0), 1);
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
            still: None,
            evidence: None,
        };
        let near = MotionSignal {
            compensable: Some(0.8),
            static_fraction: Some(0.6),
            still: Some(StillObservation::Measured { motion: 0.02 }),
            ..far
        };
        let mut s = TemporalStructure::new(1);
        s.observe(far);
        s.observe(near);
        assert_eq!(s.trend.compensable.value(), 0.8);
        assert_eq!(s.trend.static_fraction.value(), 0.6);
        assert_eq!(s.trend.still_motion.known(), Some(0.02));
    }

    /// The noisy-still gate's rule alone (every other gate off).
    pub(crate) fn noise_rule() -> AdaptiveRule {
        AdaptiveRule {
            max_camera_motion: 16.0,
            max_compensable: 1.0,
            min_still: 0.0,
            max_repeat_share: 1.0,
            max_static: 1.0,
            max_camera_jitter: CAMERA_JITTER_OFF,
            max_inheritance_loss: INHERITANCE_LOSS_OFF,
            noise_max_motion: 0.01,
            enter_ratio: 0.9,
            min_quantizer: 0.0,
            deep_max_camera_motion: CAMERA_MOTION_OFF,
        }
    }

    /// A still frame's signal carrying the noisy-still observation `still`
    /// (`None`: a longer-distance frame, not sampled).
    pub(crate) fn still_signal(still: Option<StillObservation>) -> MotionSignal {
        MotionSignal {
            camera_motion: 0.0,
            compensable: Some(0.05),
            still_fraction: Some(0.0),
            repeat: None,
            static_fraction: Some(0.3),
            still,
            evidence: None,
        }
    }

    pub(crate) const NOISY: StillObservation = StillObservation::Measured { motion: 0.0 };

    /// Codes 12 frames from index `from` (a key at `key`), observing `still`
    /// after each; whether any of the last eight layered (the first mini-GOP
    /// was chosen before them).
    fn layered_over(
        s: &mut TemporalStructure,
        from: u64,
        key: Option<u64>,
        still: Option<StillObservation>,
    ) -> bool {
        let mut layers = Vec::new();
        for i in from..from + 12 {
            layers.push(s.next(i, Some(i) == key).position.layer);
            s.observe(still_signal(still));
        }
        layers[4..].iter().any(|&layer| layer > 0)
    }

    #[test]
    fn a_noisy_still_veto_lapses_when_its_evidence_does_and_returns_with_it() {
        let mut s = TemporalStructure::adaptive(3, noise_rule());
        // Measured noisy still: flat.
        assert!(!layered_over(&mut s, 0, Some(0), Some(NOISY)));
        // Adjacent frames without stationary support (every superblock
        // bypassed): the stale veto does not hold, the other gates decide.
        assert!(layered_over(
            &mut s,
            12,
            None,
            Some(StillObservation::Unavailable)
        ));
        // After a key, measured noisy still again: the veto returns.
        assert!(!layered_over(&mut s, 24, Some(24), Some(NOISY)));
    }

    #[test]
    fn retired_noise_gate_limits_switch_the_gate_off_or_leave_it() {
        // Whether a measured noisy still layers with `settings` loaded as a
        // configuration's (the noisy-still gate's limit from them, every
        // other gate off).
        let layers_noisy_still = |settings: &[(&str, f32)]| {
            let mut overrides = crate::params::ParamOverrides::default();
            overrides.set("layers.adaptive", 1.0);
            for &(name, value) in settings {
                overrides.set(name, value);
            }
            overrides
                .validate(&crate::params::engine_specs())
                .expect("loads");
            let loaded = LayerParams::from_overrides(&overrides)
                .adaptive_rule()
                .expect("adaptive");
            let rule = AdaptiveRule {
                noise_max_motion: loaded.noise_max_motion,
                ..noise_rule()
            };
            let mut s = TemporalStructure::adaptive(3, rule);
            layered_over(&mut s, 0, Some(0), Some(NOISY))
        };
        // v0.12.0's off spellings: the gate is off.
        assert!(layers_noisy_still(&[(
            "layers.adaptive_max_noise_residual",
            64.0
        )]));
        assert!(layers_noisy_still(&[(
            "layers.adaptive_noise_compensable",
            0.0
        )]));
        // Its former defaults: no effect, the veto holds.
        assert!(!layers_noisy_still(&[]));
        assert!(!layers_noisy_still(&[
            ("layers.adaptive_max_noise_residual", 1.8),
            ("layers.adaptive_noise_compensable", 0.2),
        ]));
        assert!(!layers_noisy_still(&[
            ("layers.adaptive_max_noise_residual", 1.3),
            ("layers.adaptive_noise_compensable", 0.03),
        ]));
    }

    #[test]
    fn longer_distance_frames_leave_the_last_adjacent_decision() {
        let mut s = TemporalStructure::adaptive(3, noise_rule());
        assert!(!layered_over(&mut s, 0, Some(0), Some(NOISY)));
        // Unsampled frames (no observation) keep the veto.
        assert!(!layered_over(&mut s, 12, None, None));
    }

    #[test]
    fn a_bypassed_scene_decides_alike_with_or_without_old_history() {
        let fresh = {
            let mut s = TemporalStructure::adaptive(3, noise_rule());
            layered_over(&mut s, 0, Some(0), Some(StillObservation::Unavailable))
        };
        let after_noise = {
            let mut s = TemporalStructure::adaptive(3, noise_rule());
            layered_over(&mut s, 0, Some(0), Some(NOISY));
            layered_over(&mut s, 12, None, Some(StillObservation::Unavailable))
        };
        assert_eq!(fresh, after_noise);
    }
}
