//! The frame loop: drives a [`CodecBackend`] over every frame and block.
//!
//! Per frame: choose the frame type (a key frame every `intra_period`
//! frames, inter frames in between when the backend supports them) and its
//! place in the temporal structure (`structure.rs`: which reference slot it
//! predicts from, which slots it refreshes), run source analysis (motion
//! search against the reference's *source* frame), walk the partition,
//! decide each leaf's mode, and keep the reconstruction in the slots it
//! refreshes.

use std::cell::{Cell, OnceCell, RefCell};

use nc_analysis::motion::{SbSearch, SearchConfig};
use nc_analysis::preanalysis::PreAnalysis;
use nc_analysis::still::StillMap;
use nc_analysis::{Analyzer, FrameAnalysis, MotionAnalysis, NoTimer};
use nc_common::{ExtendedPicture, Picture, PlaneIndex, PlaneView, RawFrame};
use nc_dsp::Dsp;

use crate::aq::BlockAq;
use crate::backend::{CodecBackend, FramePlan, FrameType};
use crate::config::{EncoderConfig, FrameRate};
use crate::decision::DecisionScratch;
use crate::depth_context::DepthContext;
use crate::effort_class::{Classifier, KeyClassifier, LightOverlay, LightParams};
use crate::encoder_info::EncoderInfo;
use crate::feedback::{LossFeedback, ReferencedFrames};
use crate::filter_effort::{CdefEffort, FilterEffort, FrameActivity};
use crate::filter_outcome::{FilterOutcomeStats, OutcomeRole};
use crate::fine_floor::{self, FineFloorGate};
use crate::frame_role::{EffortOverlay, FrameRole};
use crate::hold::{FrameHold, LastCoded};
use crate::in_frame_rate::{
    FrameStart, InFrameRate, Verdict, superblock_weights, watch_grid, watches_rows,
};
use crate::inheritance::{Inheritance, Tier};
use crate::input::write_raw;
use crate::key_clock::KeyClock;
use crate::key_oracle::with_key_map;
use crate::key_plan::{KeyPlanMode, KeyPlanner};
use crate::labels::Labeller;
use crate::layer::LayerPosition;
use crate::layer_propagation::{LayerFrame, Period};
use crate::ltr::{LongTermReference, LtrAction};
use crate::moving_camera::MovingCamera;
use crate::mv::Mv;
use crate::noise_skip::{NoiseMap, camera_is_still};
use crate::params::{
    AnalysisParams, DecisionParams, EffortParams, FilterParams, PlannerParams, RateParams,
};
use crate::partition::Block;
use crate::partition_plan::{NodeMargins, NoiseTest, Partition, Planner};
use crate::psy::ActivityMap;
use crate::psy_rd::{PsyParams, PsyRd, SourceEnergies};
use crate::qp_cadence::{
    CadenceRole, LayerLadder, MotionHint, QP_UNITS_PER_OCTAVE, QpCadence, nearest_quantizer,
    step_ratio,
};
use crate::quality_cap::residual_sigma;
use crate::random_decisions::RandomDecisions;
use crate::rate_control::{Complexity, ForcedQuantizer, LayerShare, RateController};
use crate::references::ReferencePool;
use crate::refinement_gain::luma_mse;
use crate::refresh::{RefreshSweep, RefreshWindow};
use crate::resolution::ResolutionPolicy;
use crate::resolution_evidence::HalfSizeProbe;
use crate::reuse::{CodedFrame, ReuseFrame, ReuseTerm};
use crate::row_filter::FilterPass;
use crate::scene::{FrameCosts, SceneDetector};
use crate::second_reference::SecondReference;
use crate::source_scale::{SourceScaler, scale_source_picture};
use crate::split_override::SplitOverride;
use crate::startup_lookahead::{StartupLookahead, startup_scene_profile};
use crate::still_plan::StillPlan;
use crate::still_skip::StaticSkipTest;
use crate::structure::{FrameReferences, MotionSignal, TemporalStructure};
use crate::threshold_control::{FrameEvidence, Switch, ThresholdControl, Tool};
use crate::timeline::{FrameTime, Timeline};
use crate::transplant::Transplant;
use decision_replay::{Coding, DecisionReplay};
use leaf_rd::LeafSearch;
use nc_analysis::link::SlotMask;
use rd_split::LeafTally;

mod block_walk;
mod construct;
mod controls;
#[path = "decision_replay.rs"]
mod decision_replay;
#[path = "engine_trial.rs"]
mod engine_trial;
mod inter_leaf;
mod label_coding;
#[path = "leaf_rd.rs"]
mod leaf_rd;
#[path = "rd_split.rs"]
mod rd_split;
mod receiver_reports;
mod reconfigure;
mod reference_choice;
mod search_seeds;
#[path = "spatial_encode.rs"]
mod spatial_encode;
mod static_skip;
use construct::{max_quantizer, min_quantizer};
/// The partition planner seeds its searches the way coding does.
pub(crate) use search_seeds::{MAX_TILING_SQUARES, search_vector, search_vectors};

pub use construct::validate_params;
use spatial_encode::SpatialSession;
pub use spatial_encode::{LayerFrameMetadata, SpatialReferenceStats};

/// Border kept around reconstructions. Prediction clamps reference
/// coordinates itself, so this only needs to cover the codecs' own
/// interpolation reach when they read borders directly.
const RECON_BORDER: usize = 64;
/// 4:2:0 chroma subsampling: visible sizes must be multiples of this.
const CHROMA_SUBSAMPLING: usize = 2;
/// 8x8 luma cells darker than this mean count as dark for the depth model
/// (`structure.depth_model`).
const DARK_CELL_MEAN: u8 = 32;

/// What the encoder knows about a frame it produced, without parsing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameMetadata {
    /// Index in coding (= display) order among coded frames: a frame
    /// dropped from a flat chain does not take an index.
    pub index: u64,
    /// Frame type.
    pub frame_type: FrameType,
    /// Temporal layer (0 = base). Frames of the top layer of a layered
    /// structure are never referenced, so transports may drop them.
    pub temporal_layer: u8,
    /// Capture time in microseconds: as given to an `encode_*_at` method,
    /// otherwise one nominal frame duration after the previous frame.
    pub timestamp_us: i64,
    /// The frame was dropped by rate control
    /// ([`RateControlConfig::frame_drop`]): `data` is empty and nothing
    /// must be sent; the decoder keeps showing the previous frame.
    pub dropped: bool,
    /// The frame would not change the picture and was held (`hold.rs`):
    /// `data` is empty, nothing must be sent, and the decoder keeps showing
    /// the previous frame. It takes no place in the stream: `index` is the
    /// next coded frame's.
    pub held: bool,
    /// Requested frame quantizer in the codec's native scale. Fixed-QP keys
    /// may apply a backend quality boost; under rate control this is actual QP.
    pub quantizer: u32,
    /// The coded frames this one predicts from (none for key frames and
    /// frames that are not coded). A transport carries them as its
    /// dependency signal (as the AV1 RTP Dependency Descriptor's frame
    /// diffs do) so a receiver that lost one of them knows not to decode
    /// this frame: AV1, VP9 and AV2 streams carry no frame numbers that
    /// would tell their decoders.
    pub references: ReferencedFrames,
}

/// One coded frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    /// The bitstream unit (AV1 temporal unit / H.264, HEVC access unit).
    pub data: Vec<u8>,
    /// Per-frame metadata for transports and diagnostics.
    pub metadata: FrameMetadata,
    /// Per-spatial-layer picture metadata when `spatial.layers > 1` (empty for
    /// single-layer streams, held frames, and dropped temporal units).
    pub layers: Vec<LayerFrameMetadata>,
}

/// Engine state that belongs to one coded layer: its picture size, buffers,
/// analysis and rate/quantizer adaptation. A single-layer stream has one;
/// spatial SVC has one per spatial layer, the active one in
/// [`Encoder::layer`] and the other parked in [`SpatialSession`] (swapped
/// whole, never field by field). Everything else on [`Encoder`] is shared
/// by all layers or per frame: a new field goes here only if each layer
/// needs its own.
#[derive(Debug)]
pub(super) struct LayerState {
    /// Size of the pictures the engine codes ([`CodecBackend::frame_size`]):
    /// the stream size, or smaller (AV1 superres).
    pub(super) width: usize,
    pub(super) height: usize,
    /// Coded picture size ([`CodecBackend::coded_size`]); the partition walk
    /// covers this, not just the visible picture.
    pub(super) coded_width: usize,
    pub(super) coded_height: usize,
    /// Reconstructions per reference slot plus the frame being coded;
    /// moved out of `self` while a frame is coded (always present between
    /// frames).
    pub(super) references: Option<ReferencePool>,
    /// Present only when the coded size exceeds the visible size: the source
    /// padded to the coded size, and the visible part of the reconstruction.
    pub(super) padding: Option<Padding>,
    /// Source analysis; `None` when the backend codes intra frames only or
    /// the picture is too small for the analysis pyramid (motion search then
    /// falls back to the zero vector).
    pub(super) analyzer: Option<Analyzer>,
    /// Without an analyzer: the buffer [`Encoder::source_mut`] hands out.
    pub(super) input: Option<Picture>,
    /// Rate control, when enabled ([`Encoder::set_rate_control`]).
    pub(super) rate_control: Option<RateController>,
    /// The last high-quality frame as a second reference (`refs.second`).
    pub(super) second: Option<SecondReference>,
    /// How much of a high-quality frame the frames after it keep
    /// (`inheritance.rs`), when the shape or the depth reads it.
    pub(super) inheritance: Option<Inheritance>,
    /// Variance AQ (`rate.aq_strength`), for backends with block-level QP.
    pub(super) aq: Option<BlockAq>,
    /// The reuse term (`persist.reuse`, `reuse.rs`): per block through
    /// block AQ, or one offset per key frame for codecs without block QP.
    pub(super) reuse: Option<ReuseTerm>,
    /// The last frame the reuse term saw (the reference its state describes).
    pub(super) reuse_last_frame: Option<u64>,
    pub(super) base_mc_aq_qp: f64,
    pub(super) key_aq_qp: f64,
    pub(super) last_camera_motion: f64,
    /// Per-layer quantizer offsets of a layered structure: fixed QP.
    pub(super) ladder: LayerLadder,
    /// The same for rate control (`layers.cbr_*`).
    pub(super) rate_control_ladder: LayerLadder,
    /// Pseudo-layer QP offsets of inter frames.
    pub(super) cadence: QpCadence,
    /// Index of the most recent key frame: the origin of the QP cadence.
    pub(super) last_key_index: u64,
    /// Quantizer of the last key or high-quality frame (`is_high_quality`):
    /// the quality held frames build on.
    pub(super) last_quantizer: u32,
    /// Per-cell temporal noise of the still picture, for the noise skip
    /// (`decision.noise_skip`); updated only while that is on.
    pub(super) noise_map: NoiseMap,
    /// Luma area the noise skip took in the frame being coded, for the
    /// skip-aware budget (`rate.skip_budget`).
    pub(super) noise_skipped_area: usize,
}

/// The encoder: configuration, a codec backend and the reconstructions.
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent switches of the encoder and of the frame being coded"
)]
pub struct Encoder<B: CodecBackend> {
    config: EncoderConfig,
    backend: B,
    /// The settings the encoder information message names
    /// (`encoder_info.rs`).
    info: EncoderInfo,
    /// Engine state of the layer being coded: the stream itself, or one
    /// spatial layer while [`SpatialSession`] parks the other.
    layer: LayerState,
    /// Present when the pictures are coded smaller than the stream: the
    /// stream-size input, resampled to `width` x `height` per frame.
    scaler: Option<SourceScaler>,
    /// Adaptive coded resolution (`resolution.adaptive`), under rate
    /// control with a backend that scales references.
    resolution: Option<ResolutionPolicy>,
    /// The measurements `resolution` decides on; present with it.
    resolution_probe: Option<HalfSizeProbe>,
    /// The last frame's reconstruction, kept when a coded-size switch
    /// (`set_coded_resolution`) resampled the pictures it lived in; cleared
    /// by the next frame.
    switched_recon: Option<Picture>,
    /// The reference/GOP manager.
    structure: TemporalStructure,
    /// The temporal layer count the caller asked for
    /// ([`EncoderConfig::temporal_layers`], not a preset's `layers.count`):
    /// above 1, intra refresh must code them (`fixed_layers_for_refresh`),
    /// never hold them flat; `set_resolution` rebuilds from it.
    caller_temporal_layers: u8,
    /// Pixel kernels for mode decision.
    dsp: Dsp,
    next_index: u64,
    /// Frame timestamps and the intervals rate control budgets.
    timeline: Timeline,
    /// The nominal rate untimed frames are coded at: the configured one until
    /// [`Encoder::set_frame_rate`]. Rate control built later is built at it.
    nominal_rate: FrameRate,
    /// The time of the frame being coded (set before its type is chosen).
    frame_time: FrameTime,
    /// The periodic key schedule, restarted by every unscheduled key
    /// (`key_clock.rs`): the one source of the frames to the next key.
    key_clock: KeyClock,
    /// Quantizer step of every native quantizer, for step-domain QP offsets.
    quantizer_steps: Vec<f64>,
    /// `quantizer_steps` extended past the largest quantizer by
    /// `rate.lambda_headroom_octaves` (see [`FramePlan::lambda_scale`]):
    /// the quantizers rate control may plan.
    rate_steps: Vec<f64>,
    /// `rate.cadence_fixed_qp`: the cadence also applies without rate control.
    cadence_fixed_qp: bool,
    /// The second source frame, handed over before the first is coded
    /// ([`Encoder::look_ahead`]) and consumed by the first frame, unless
    /// `rate.startup_lookahead` turns the lookahead off.
    lookahead: StartupLookahead,
    /// The fixed-QP structure under camera motion (`moving_camera.rs`).
    moving_camera: MovingCamera,
    /// `rate.fixed_qp_key_ln_interval`: QP units finer a fixed-QP key is
    /// planned per unit of the key interval feature (`key_interval.rs`).
    fixed_qp_key_per_ln: f64,
    /// The frame being coded, when it is on the reuse term's chain
    /// ([`on_reuse_chain`]): the term sees only those frames.
    reuse_frame: Option<u64>,
    /// `(expected bits weight, offset in QP units)` of every block coded with AQ this frame:
    /// the realised offsets rate control normalizes its model with.
    block_offsets: Vec<(f64, f64)>,
    /// In-frame rate control (`rate.in_frame`, `in_frame_rate.rs`): the
    /// block offset that steers a frame inside its re-code room.
    in_frame: Option<InFrameRate>,
    /// Area of the leaves coded off the frame quantizer by in-frame rate
    /// control alone, with their offsets in QP units: the realised block
    /// offset rate control learns from when block AQ is off.
    in_frame_offsets: Vec<(f64, f64)>,
    /// The hold of still blocks before a scheduled key (`rate.prekey_quiet`),
    /// for flat single-layer streams with block quantizers and the reuse term.
    still: StillPlan,
    /// Quantizer of the frame being coded (block offsets are relative to it).
    frame_quantizer: u32,
    force_keyframe: bool,
    /// A quantizer imposed on the next frame under rate control
    /// ([`Encoder::force_next_quantizer`]).
    forced_quantizer: Option<ForcedQuantizer>,
    /// QP offsets per 8x8 cell imposed on the next key frame
    /// ([`Encoder::set_next_key_offsets`], `key_oracle.rs`).
    key_offsets: Option<Vec<f64>>,
    /// The partition transplant oracle, when a caller asked for it
    /// (`transplant.rs`).
    transplant: Option<Transplant>,
    /// Long-term reference with feedback (`ltr.interval`), when enabled.
    ltr: Option<LongTermReference>,
    /// Receiver feedback: slot contents and repairs (`feedback.rs`).
    feedback: LossFeedback,
    /// The transport's packet loss hint for loss-aware CBR, kept for rate
    /// controllers created later (`Encoder::set_packet_loss_rate`).
    packet_loss_rate: Option<f64>,
    /// Intra-refresh sweep, when enabled ([`Encoder::set_intra_refresh`]).
    refresh: Option<RefreshSweep>,
    /// The refresh window of the frame being coded.
    window: Option<RefreshWindow>,
    /// Scene-cut detection (`scene.detect`), when enabled.
    scene: Option<SceneDetector>,
    /// Frame hold (`hold.rs`), when enabled.
    hold: Option<FrameHold>,
    /// Whether the frame being coded is a repeat frame (`hold.code_skip`,
    /// `hold.rs` "Repeat frames"): a held frame coded as a copy of its
    /// reference.
    repeating: bool,
    /// Scratch list of candidate vectors, reused for every inter block.
    decision_scratch: DecisionScratch,
    /// The planner's margins of the inter superblock being coded, the RD
    /// partition search's gate (`rd_split.rs`).
    plan_margins: Option<Box<NodeMargins>>,
    /// The coded leaf sizes the RD partition search's context gate reads
    /// (`depth_context.rs`).
    depths: DepthContext,
    /// Leaves the RD partition search coded and kept (a discarded trial's
    /// are undone, `engine_trial.rs`) and how many were skips, for
    /// `planner.rd_split_merge_skipped` (`rd_split.rs`).
    rd_leaf_tally: LeafTally,
    /// Finished nodes' kept-state buffers, reused by the next nodes
    /// (`engine_trial.rs`): one per search depth once warm.
    kept_pool: Vec<engine_trial::EngineKept<B::LeafChoices>>,
    /// The label dump (`labels.rs`), while on.
    labels: Option<Box<Labeller>>,
    /// Whether key leaves are searched as they are coded (`leaf_rd.rs`).
    leaf_search: LeafSearch,
    /// The committed frames' filter-search outcomes (`filter_outcome.rs`).
    filter_outcomes: FilterOutcomeStats,
    /// Tunable partition-planner parameters.
    planner_params: PlannerParams,
    /// The split override of the superblock being coded (its frame's,
    /// light class's planner parameters), for the leaves it opens to the
    /// backend's own partition search (`override_opens_leaf`).
    leaf_split_override: Option<SplitOverride>,
    /// Tunable mode-decision parameters.
    decision_params: DecisionParams,
    /// `decision_params` as adjusted for the frame being coded (cadence).
    frame_decision_params: DecisionParams,
    /// Per-frame spatial-activity λ map (`decision.ssim_rd_strength`).
    activity_map: ActivityMap,
    /// The perceptual tune's strengths (`psy.*`, `psy_rd.rs`).
    psy_params: PsyParams,
    /// The texture-energy term of the frame being coded; `None` while off.
    frame_psy_rd: Option<PsyRd>,
    /// The source tile energies of the block the term last priced.
    psy_source: SourceEnergies,
    /// Cheaper settings for non-base frames (`nonbase.*`, `frame_role.rs`);
    /// `None` without such settings.
    effort_overlay: Option<EffortOverlay>,
    /// Light-superblock settings (`light.*`, `effort_class.rs`); `None`
    /// while `effort.regular_fraction` is 1.
    light_overlay: Option<LightOverlay>,
    /// The light superblocks of the frame being coded and their engine
    /// parameters; `None` when it has none.
    frame_light: Option<FrameLight>,
    /// The benefit proxy's settings (`effort.*`), for the frame-level
    /// filter decision as well as the superblock classes.
    effort_params: EffortParams,
    /// Frame-level loop-filter effort (`filter.*`, `filter_effort.rs`).
    filter_params: FilterParams,
    /// The last coded frame's skipped share of its area, from its backend.
    previous_skip_share: Option<f32>,
    /// The last committed frame's relative quantizer (`0..=1`), for high-rate
    /// gates (`decision.nonbase_min_quantizer`).
    last_relative_quantizer: Option<f32>,
    /// Consecutive frames, up to the last, whose CDEF search the filter
    /// effort skipped.
    cdef_reused: u32,
    /// Adaptive tool thresholds (`adapt.*`, `threshold_control.rs`);
    /// `None` while every tool is off.
    threshold_control: Option<ThresholdControl>,
    /// The stream's analysis settings when its motion exits carry linear
    /// shifts (`analysis.{zero_gate,window_exit}_shift_*`), applied to each
    /// frame's search settings; `None` while every shift term is 0.
    motion_shifts: Option<AnalysisParams>,
    /// `debug.recode_identity`: every frame is coded twice (recode test).
    recode_identity: bool,
    /// `debug.replay_identity`: every frame is coded twice, the second
    /// coding replaying the first (`decision_replay.rs`'s test).
    replay_identity: bool,
    /// `rate.recode_replay`: overflow re-codes replay the previous
    /// coding's decisions (`decision_replay.rs`).
    recode_replay: bool,
    /// `rate.recode_replay_max_octaves`: the largest step jump a re-code
    /// replays across (0: any).
    replay_max_octaves: f64,
    /// `rate.recode_replay_record_room`: a first coding records only when
    /// its re-code room is below this many predicted sizes (0: always).
    replay_record_room: f64,
    /// The decisions of the frame's codings, for a replayed re-code.
    replay: DecisionReplay<B::LeafChoices>,
    /// How a frame's first coding may stop: halfway under
    /// `debug.stop_identity` (the test of stopped codings), else by in-frame
    /// rate control.
    first_stop: StopRule,
    /// `debug.random_decisions`: random legal decisions replace the normal
    /// ones (syntax-coverage stress test). `None` in every real encode.
    random: Option<RandomDecisions>,
    /// Multi-layer spatial scalability session (`spatial.layers == 2`);
    /// `None` on every single-layer stream.
    spatial: Option<Box<SpatialSession>>,
}

/// The light superblocks of one frame (`effort_class.rs`).
#[derive(Debug, Clone)]
struct FrameLight {
    /// The engine parameters light superblocks are coded with.
    params: LightParams,
    /// Whether each superblock, in raster order, is light.
    map: Vec<bool>,
}

/// Buffers needed when the codec codes a padded picture.
#[derive(Debug)]
pub(super) struct Padding {
    source: Option<Picture>,
    visible_recon: OnceCell<Picture>,
    spare_recon: RefCell<Option<Picture>>,
}

impl Padding {
    fn copy_source(&mut self, source: &Picture, (width, height): (usize, usize)) -> &Picture {
        let padded = self.source.get_or_insert_with(|| {
            Picture::new(width, height, 0).expect("the coded dimensions were validated")
        });
        copy_padded(source, padded);
        padded
    }

    /// Bitstream-only callers never need the cropped copy. A caller asking
    /// for reconstruction gets the same picture until the next coded frame.
    fn reconstruction(&self, dsp: &Dsp, coded: &Picture) -> &Picture {
        self.visible_recon.get_or_init(|| {
            let mut visible = self
                .spare_recon
                .take()
                .expect("the crop buffer is available");
            copy_visible(dsp, coded, &mut visible);
            visible
        })
    }

    fn reconstructed(&mut self) {
        if let Some(visible) = self.visible_recon.take() {
            *self.spare_recon.get_mut() = Some(visible);
        }
    }
}

/// The analysis has already replicated its source edges. Expose those
/// samples for coding when they cover the padded area, then restore the
/// original dimensions before that frame can serve as an analysis reference.
enum CodedSource<'a> {
    Picture(&'a Picture),
    Extended(ExtendedPicture<'a, u8>),
}

impl core::ops::Deref for CodedSource<'_> {
    type Target = Picture;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Picture(picture) => picture,
            Self::Extended(picture) => picture,
        }
    }
}

fn coded_source<'a>(
    analyzed: Option<&'a mut Picture>,
    input: Option<&'a Picture>,
    padding: Option<&'a mut Padding>,
    (width, height): (usize, usize),
) -> CodedSource<'a> {
    match (analyzed, padding) {
        (Some(source), Some(_)) if source.can_extend_to(width, height) => {
            CodedSource::Extended(source.extended(width, height))
        }
        (analyzed, padding) => {
            let source = analyzed
                .map(|picture| &*picture)
                .or(input)
                .expect("the encoder owns a source buffer");
            CodedSource::Picture(match padding {
                Some(padding) => padding.copy_source(source, (width, height)),
                None => source,
            })
        }
    }
}

fn analyzed_frame(
    analyzer: Option<&mut Analyzer>,
) -> (Option<&mut Picture>, Option<&FrameAnalysis>) {
    match analyzer {
        Some(analyzer) => {
            let (source, analysis) = analyzer.frame_and_analysis();
            (Some(source), analysis)
        }
        None => (None, None),
    }
}

impl<B: CodecBackend> Encoder<B> {
    /// `motion`: the frame's analysis, whose temporal noise only rate
    /// control reads (measured here, so fixed QP skips it).
    fn frame_plan(
        &mut self,
        index: u64,
        frame_type: FrameType,
        references: FrameReferences,
        pre: Option<&PreAnalysis>,
        motion: Option<&MotionAnalysis>,
        key_reuse_offset: f64,
    ) -> FramePlan {
        self.frame_plan_with_rc_key(
            index,
            frame_type,
            frame_type == FrameType::Key,
            references,
            pre,
            motion,
            key_reuse_offset,
            &LayerShare::WHOLE,
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "build the frame plan in coding order"
    )]
    fn frame_plan_with_rc_key(
        &mut self,
        index: u64,
        frame_type: FrameType,
        rc_key: bool,
        references: FrameReferences,
        pre: Option<&PreAnalysis>,
        motion: Option<&MotionAnalysis>,
        key_reuse_offset: f64,
        share: &LayerShare,
    ) -> FramePlan {
        let cadence_motion = motion
            .and_then(|m| cadence_motion_hint(m, references.reference.distance, self.layer.width));
        if index == 0 {
            self.layer.last_camera_motion = 0.;
        } else if let Some(m) = cadence_motion {
            self.layer.last_camera_motion = m.camera_motion;
        }
        let depth = self.inherited_depth(index, cadence_motion);
        let cadence_base = self.is_cadence_base(index, references.position);
        let quantizer = if let Some(controller) = self.layer.rate_control.as_mut() {
            controller.set_cadence_depth(depth);
            // Reuse this frame's existing8x8 statistics; no lookahead/pixel pass.
            let mut hint = Complexity::from_preanalysis(pre);
            if controller.wants_temporal_noise() {
                hint.residual_sigma = motion.and_then(|m| {
                    residual_sigma(&m.sample.slice(&m.fine, nc_analysis::preanalysis::BLOCK))
                });
            }
            hint.motion = cadence_motion;
            hint.key_reuse_offset = key_reuse_offset;
            if !rc_key
                && index > 2
                && self.forced_quantizer.is_none()
                && self.layer.base_mc_aq_qp > 0.
                && cadence_base
                && let (Some(pre), Some(motion), Some(aq)) = (pre, motion, self.layer.aq.as_mut())
            {
                aq.apply_base_mc_concentration(
                    pre,
                    motion,
                    self.layer.base_mc_aq_qp,
                    hint.motion.map_or(0.0, |m| m.camera_motion),
                );
            }
            if let Some(aq) = self.layer.aq.as_mut().filter(|aq| aq.active()) {
                if aq.reuse_only() {
                    // The cells' bit weights summed (`BlockAq::set_total_weight`).
                    let previous = pre.is_some_and(|p| {
                        p.blocks
                            .cells()
                            .first()
                            .is_some_and(|b| b.sad_prev().is_some())
                    });
                    aq.set_total_weight(if previous {
                        hint.temporal
                    } else {
                        hint.spatial
                    });
                }
                // A frame holding its still blocks is planned as without
                // their offsets: the held blocks are copies.
                if !self.still.without_offsets {
                    hint.block_qp_offset =
                        controller.effective_block_offset(aq.total_weight(), aq.offset_cells());
                }
            }
            let mut quantizer = controller.select(rc_key, index, hint, references.position, share);
            let forced = self.forced_quantizer.take();
            if let Some(forced) = forced {
                quantizer = controller.force(forced);
            }
            if !rc_key
                && forced.is_none()
                && let Some(mut plan) = controller.first_key_mc_block_refine(quantizer)
                && let (Some(pre), Some(motion), Some(aq)) = (pre, motion, self.layer.aq.as_mut())
                && let Some(mean_qp) = {
                    let frame_camera = hint.motion.map_or(0.0, |m| m.camera_motion);
                    plan.camera_motion = plan.camera_motion.max(frame_camera);
                    aq.apply_first_key_mc_refine(pre, motion, &plan)
                }
            {
                quantizer = controller.apply_first_key_mc_frame_shift(mean_qp);
            }
            quantizer
        } else if self.config.quantizer < self.quantizer_bounds().0 {
            // A quantizer below the lossy range (qindex 0: lossless in VP9
            // and AV2) is never offset.
            self.config.quantizer
        } else if frame_type == FrameType::Key {
            // Keys keep the configured (T0) quantizer, coarser under camera
            // motion (`MovingCamera`) and finer by the key interval term;
            // backends apply their own key boost relative to it.
            let offset = self.moving_camera.key_offset() - self.fixed_qp_key_finer();
            if offset == 0. {
                self.config.quantizer
            } else {
                let step =
                    self.quantizer_steps[self.config.quantizer as usize] * step_ratio(offset);
                nearest_quantizer(&self.quantizer_steps, self.quantizer_bounds(), step)
            }
        } else if !references.position.is_flat() {
            let step = self.quantizer_steps[self.config.quantizer as usize]
                * step_ratio(self.layer.ladder.offset(references.position));
            nearest_quantizer(&self.quantizer_steps, self.quantizer_bounds(), step)
        } else if self.cadence_fixed_qp && !self.layer.cadence.is_flat() {
            let strength = self.own_cadence_strength(
                pre.map_or(0., |p| f64::from(p.static_fraction)),
                cadence_motion,
            );
            let step = self.quantizer_steps[self.config.quantizer as usize]
                * step_ratio(
                    self.layer
                        .cadence
                        .offset(index - self.layer.last_key_index, strength),
                );
            nearest_quantizer(&self.quantizer_steps, self.quantizer_bounds(), step)
        } else {
            self.config.quantizer
        };
        let (quantizer, lambda_scale) = self.coded_quantizer(quantizer);
        FramePlan {
            index,
            frame_type,
            quantizer,
            references,
            lambda_scale,
            block_qp: self.random.is_some()
                || self.active_aq().is_some()
                || self.in_frame_at_risk(frame_type == FrameType::Key, quantizer),
        }
    }

    /// Whether in-frame rate control may steer a frame (`key` or inter)
    /// planned at `quantizer`: its block-QP syntax is then coded
    /// (`FramePlan::block_qp`), and only then, as AV1 pays a `delta_q`
    /// symbol per superblock for it.
    fn in_frame_at_risk(&self, key: bool, quantizer: u32) -> bool {
        let (Some(control), Some(controller)) =
            (self.in_frame.as_ref(), self.layer.rate_control.as_ref())
        else {
            return false;
        };
        let bounds = controller.in_frame_bounds();
        let step = self.quantizer_steps[quantizer as usize];
        let sb_log2 = self.backend.superblock_log2();
        let (columns, rows) = watch_grid(self.layer.coded_width, self.layer.coded_height, sb_log2);
        control.steers_watched(key, (bounds.predicted, bounds.room), step, columns * rows)
    }

    /// The coded quantizer and [`FramePlan::lambda_scale`] of a planned
    /// quantizer: one past the codec's largest is coded at the largest,
    /// with λ grown by the squared step ratio.
    fn coded_quantizer(&self, planned: u32) -> (u32, f32) {
        let coded = planned.min(max_quantizer(self.config.codec));
        let step_ratio = self.rate_steps[planned as usize] / self.rate_steps[coded as usize];
        (coded, (step_ratio * step_ratio) as f32)
    }

    /// The codec's lossy quantizer range.
    fn quantizer_bounds(&self) -> (u32, u32) {
        (
            min_quantizer(self.config.codec),
            max_quantizer(self.config.codec),
        )
    }

    /// Frame `index`'s type: a key frame every `intra_period` frames, on
    /// request, or always if the backend has no inter frames.
    fn frame_type(&mut self, index: u64) -> FrameType {
        let forced = std::mem::take(&mut self.force_keyframe);
        if !forced && self.backend.supports_inter() && !self.periodic_key(index) {
            FrameType::Inter
        } else {
            FrameType::Key
        }
    }

    /// Whether frame `index` is a scheduled key frame: every `intra_period`
    /// frames from the last key, or only the first while intra refresh
    /// replaces periodic keys (`key_clock.rs`). A timestamped frame follows
    /// time instead: a live source's skipped captures do not stretch the key
    /// interval; untimed frames keep the frame-count schedule exactly.
    fn periodic_key(&self, index: u64) -> bool {
        self.key_clock
            .is_due(index, self.schedule_time(), self.key_period())
    }

    /// The frame being planned's capture time when it is timestamped (the
    /// key schedule then follows time).
    fn schedule_time(&self) -> Option<i64> {
        self.frame_time
            .timed
            .then_some(self.frame_time.timestamp_us)
    }

    /// Block AQ, when the frame being coded has any non-zero offset: a
    /// frame whose offsets are all zero (most frames with only the reuse
    /// term on) codes, budgets and ranks exactly as without block AQ, and
    /// skips the per-block offset work (`pan_jaad_0117` H.264: 4% of the
    /// instructions).
    fn active_aq(&self) -> Option<&BlockAq> {
        self.layer.aq.as_ref().filter(|aq| aq.active())
    }

    /// The run-up to a scheduled key (`rate.prekey_quiet`) in frames, when
    /// the layer propagation term reads it (0 otherwise: the parameters
    /// are not looked up on every frame).
    fn prekey_window(&self) -> f64 {
        if !self.layer.aq.as_ref().is_some_and(BlockAq::propagates) {
            return 0.;
        }
        f64::from(RateParams::from_overrides(&self.config.params).prekey_quiet) * self.nominal_fps()
    }

    /// Frames from `index` to the next scheduled key frame (`None` when no
    /// later key is scheduled; `key_clock.rs`).
    fn frames_to_next_key(&self, index: u64) -> Option<u64> {
        let period = self.key_period();
        (period != u64::MAX && period > 0).then(|| {
            self.key_clock
                .frames_to_next(index, self.schedule_time(), period)
        })
    }

    /// The sample-unit quantiser step the reuse term's error gate compares
    /// against: the inter level of rate control, or the configured fixed
    /// quantizer (the frame's own is chosen after the block offsets).
    fn reuse_sample_step(&self) -> f64 {
        let level = self
            .layer
            .rate_control
            .as_ref()
            .and_then(RateController::inter_level)
            .unwrap_or(self.config.quantizer);
        self.sample_step(level)
    }

    /// Whether key `index` (buffer share `share`) is bounded by rate
    /// control's allowance (`ReuseFrame::key_bound`): asked only when the
    /// reuse term needs it, and false under fixed QP.
    pub(crate) fn reuse_key_bound(
        &mut self,
        index: u64,
        pre: &PreAnalysis,
        share: &LayerShare,
    ) -> bool {
        if !self
            .layer
            .reuse
            .as_ref()
            .is_some_and(ReuseTerm::wants_key_bound)
        {
            return false;
        }
        let hint = Complexity::from_preanalysis(Some(pre));
        self.layer
            .rate_control
            .as_mut()
            .is_some_and(|c| c.key_bound_by_allowance(index, hint, share))
    }

    /// QP units inter frame `index` is planned coarser than the inter level
    /// by its cadence role at strength `depth`, for the reuse term
    /// (`persist.reuse_level_price`; 0 when off, on keys, on layered frames
    /// and on frames the cadence does not coarsen).
    pub(super) fn reuse_role_offset(
        &self,
        index: u64,
        key: bool,
        references: &FrameReferences,
        depth: Option<f64>,
    ) -> f64 {
        let level_priced = self
            .layer
            .reuse
            .as_ref()
            .is_some_and(ReuseTerm::prices_at_level);
        let (Some(strength), true) = (depth, level_priced && !key) else {
            return 0.;
        };
        let position = references.position;
        let offset = match self.layer.rate_control.as_ref() {
            Some(controller) => controller.role_offset(position, index, strength),
            None if self.cadence_fixed_qp && position.is_flat() => self
                .layer
                .cadence
                .offset(index - self.layer.last_key_index, strength),
            None => 0.,
        };
        offset.max(0.)
    }

    /// The sample-unit step of native `quantizer`.
    fn sample_step(&self, quantizer: u32) -> f64 {
        let quantizer = (quantizer as usize).min(self.quantizer_steps.len() - 1);
        self.quantizer_steps[quantizer] * self.backend.rate_model().sample_step_scale
    }

    /// QP units finer a fixed-QP key is planned by the key interval
    /// (`rate.fixed_qp_key_ln_interval`; none with an explicit key QP
    /// offset, which holds as given).
    fn fixed_qp_key_finer(&self) -> f64 {
        if self.config.key_qp_offset.is_some() {
            return 0.;
        }
        crate::key_interval::finer_qp(0., self.fixed_qp_key_per_ln, self.key_ln_interval())
    }

    /// The key interval feature of key-frame settings (`key_interval.rs`):
    /// every key restarts the schedule (`key_clock.rs`), so each serves the
    /// key period.
    fn key_ln_interval(&self) -> f64 {
        crate::key_interval::ln_interval(self.key_period(), self.nominal_fps())
    }

    /// Frames per second of the nominal rate in force (`nominal_rate`).
    fn nominal_fps(&self) -> f64 {
        f64::from(self.nominal_rate.num) / f64::from(self.nominal_rate.den)
    }

    /// Frames between scheduled key frames (effectively never with intra
    /// refresh, whose sweeps replace them).
    fn key_period(&self) -> u64 {
        if self.refresh.is_some() {
            u64::MAX
        } else {
            u64::from(self.config.intra_period)
        }
    }

    /// Whether frame `index` at `position` is a base frame of SVT's
    /// flat-IPP pseudo-layer cadence: every `base_period`th frame, or with
    /// real temporal layers the T0 frames.
    fn is_cadence_base(&self, index: u64, position: LayerPosition) -> bool {
        let period = (self.decision_params.base_period.round() as u64).max(1);
        if position.layers > 1 {
            position.layer == 0
        } else {
            index.is_multiple_of(period)
        }
    }

    /// The effort role of frame `index` (`frame_role.rs`): key frames and
    /// cadence base frames are base, and with
    /// `decision.nonbase_disposable_only` so is every referenced frame.
    fn frame_role(&self, index: u64, references: &FrameReferences, key: bool) -> FrameRole {
        let disposable = references.refresh == SlotMask::NONE;
        let referenced_nonbase = self.decision_params.nonbase_disposable_only >= 0.5 && !disposable;
        let high_rate_base = self.decision_params.nonbase_min_quantizer > 0.0
            && self
                .last_relative_quantizer
                .is_some_and(|q| q < self.decision_params.nonbase_min_quantizer);
        if key
            || referenced_nonbase
            || high_rate_base
            || self.is_cadence_base(index, references.position)
        {
            FrameRole::Base
        } else {
            FrameRole::NonBase
        }
    }

    /// Before analysing frame `index`, the motion search settings of its
    /// role, when the effort overlay or the adaptive exits (`adapt.motion`)
    /// are on. A scene cut found by this
    /// analysis makes the frame a key frame after its search ran with the
    /// non-base settings; only the cut decision sees that search.
    fn apply_search_role(
        &self,
        analyzer: &mut Analyzer,
        index: u64,
        planned: &FrameReferences,
        key: bool,
    ) {
        let role = self.frame_role(index, planned, key);
        if let Some(search) = self.search_config(role) {
            analyzer.set_search_config(search);
        }
    }

    /// The motion search settings of frames of `role` when they differ from
    /// the stream's: the effort overlay's, with the adapted exits and the
    /// exits' linear shifts on top.
    fn search_config(&self, role: FrameRole) -> Option<SearchConfig> {
        let control = self
            .threshold_control
            .as_ref()
            .filter(|control| control.adapts_motion());
        let record = self.labels.is_some();
        if self.effort_overlay.is_none()
            && control.is_none()
            && self.motion_shifts.is_none()
            && !record
        {
            return None;
        }
        let mut search = match &self.effort_overlay {
            Some(overlay) => overlay.params(role).search,
            None => AnalysisParams::from_overrides(&self.config.params).search_config(),
        };
        if let Some(control) = control {
            control.apply_search(role, &mut search);
        }
        if let Some(shifts) = &self.motion_shifts {
            shifts.with_motion_shifts(
                &mut search,
                role == FrameRole::NonBase,
                self.backend.lambda(),
            );
        }
        if record {
            // The label dump records the zero-gate network's inputs.
            search.gate_net.record_inputs = true;
            search.gate_net.frame = nc_analysis::gate_net::GateFrame {
                lambda: self.backend.lambda(),
                nonbase: role == FrameRole::NonBase,
            };
        }
        Some(search)
    }

    /// Before coding frame `index`, the backend's settings of its `role`
    /// (`key`: a key frame), when the effort overlay is on.
    fn apply_backend_role(&mut self, role: FrameRole, key: bool) {
        if let Some(overlay) = &self.effort_overlay {
            self.backend.set_frame_params(overlay.backend_overrides(
                &self.config.params,
                role,
                key,
            ));
        }
    }

    /// Before coding frame `index` of `role`, the settings of its light
    /// superblocks (`effort_class.rs`): the engine's adjusted as the
    /// frame's own are, and the backend's.
    fn apply_light_role(
        &mut self,
        index: u64,
        references: &FrameReferences,
        (role, key): (FrameRole, bool),
        analysis: Option<&FrameAnalysis>,
    ) {
        self.frame_light = None;
        let Some(overlay) = self.light_overlay.as_ref() else {
            return;
        };
        let step = self.sample_step(self.frame_quantizer) as f32;
        let (width, height) = (self.layer.coded_width, self.layer.coded_height);
        let sb_log2 = self.backend.superblock_log2();
        let map = analysis.and_then(|analysis| {
            if key {
                overlay.applies_to_key().then(|| {
                    KeyClassifier {
                        pre: &analysis.pre,
                        effort: &crate::key_interval::key_effort_params(
                            overlay.effort,
                            self.key_ln_interval(),
                        ),
                        step,
                        width,
                        height,
                    }
                    .light_map(sb_log2)
                })
            } else {
                let motion = analysis.motion.as_ref()?;
                overlay.applies_to(role).then(|| {
                    Classifier {
                        motion,
                        effort: &overlay.effort,
                        step,
                        width,
                        height,
                    }
                    .light_map(sb_log2)
                })
            }
        });
        let Some(map) = map else {
            return;
        };
        let light = overlay.params(role);
        let overrides = overlay.backend_overrides(role).clone();
        let (decision, planner) = self.adjusted_for_frame(
            (light.decision, light.planner),
            index,
            references,
            (role, key, analysis),
        );
        self.frame_light = Some(FrameLight {
            params: LightParams { decision, planner },
            map,
        });
        self.backend.set_light_params(Some(&overrides));
    }

    /// Before coding a frame of `role`, the backend's loop-filter effort
    /// (`filter_effort.rs`): decided from `motion` on inter frames, the
    /// full filters on key frames.
    fn apply_filter_effort(
        &mut self,
        (role, index): (FrameRole, u64),
        inter: bool,
        motion: Option<&MotionAnalysis>,
    ) {
        let mut effort = match motion {
            Some(motion) => {
                let proxy = Classifier {
                    motion,
                    effort: &self.effort_params,
                    step: self.sample_step(self.frame_quantizer) as f32,
                    width: self.layer.coded_width,
                    height: self.layer.coded_height,
                }
                .frame_proxy();
                let activity = FrameActivity {
                    role,
                    proxy: Some(proxy),
                    previous_skip_share: self.previous_skip_share,
                    cdef_reused: self.cdef_reused,
                };
                let mut effort = crate::filter_effort::decide(&self.filter_params, activity);
                if let Some(reuse) = self
                    .threshold_control
                    .as_ref()
                    .and_then(ThresholdControl::cdef_reuse_frames)
                {
                    // The adaptive interval (`adapt.cdef`): base frames search,
                    // and a non-base frame reuses while the frames since the
                    // last search are fewer than the controller allows.
                    effort.cdef = if role == FrameRole::NonBase && self.cdef_reused < reuse {
                        CdefEffort::Reuse
                    } else {
                        CdefEffort::Search
                    };
                }
                effort
            }
            None => FilterEffort::FULL,
        };
        if inter {
            effort.usage = crate::filter_effort::usage_gate(&self.filter_params, role, index);
        }
        self.cdef_reused = match effort.cdef {
            CdefEffort::Reuse => self.cdef_reused + 1,
            CdefEffort::Search => 0,
        };
        self.backend.set_filter_effort(effort);
    }

    /// The decision and planner parameters as adjusted for one frame.
    fn frame_params(
        &self,
        index: u64,
        references: &FrameReferences,
        (role, key): (FrameRole, bool),
        analysis: Option<&FrameAnalysis>,
    ) -> (DecisionParams, PlannerParams) {
        let params = match &self.effort_overlay {
            Some(overlay) => {
                let params = overlay.params(role);
                (params.decision, params.planner)
            }
            None => (self.decision_params, self.planner_params),
        };
        self.adjusted_for_frame(params, index, references, (role, key, analysis))
    }

    /// `decision_params` and `planner_params` with frame `index`'s
    /// adjustments: the cadence base λ, the frame-level content gates, the
    /// thresholds adapted for its `role` and, on a `key` frame, its searches
    /// at the key interval (`key_interval.rs`).
    fn adjusted_for_frame(
        &self,
        (mut decision_params, mut planner_params): (DecisionParams, PlannerParams),
        index: u64,
        references: &FrameReferences,
        (role, key, analysis): (FrameRole, bool, Option<&FrameAnalysis>),
    ) -> (DecisionParams, PlannerParams) {
        if key {
            (decision_params, planner_params) = crate::key_interval::key_search_params(
                decision_params,
                planner_params,
                self.key_ln_interval(),
            );
        }
        if let Some(control) = &self.threshold_control {
            control.apply(role, &mut decision_params, &mut planner_params);
        }
        let noise_sigma = analysis.map(|a| a.noise_sigma);
        decision_params = decision_params
            .with_frame_shift_features(role == FrameRole::NonBase, noise_sigma.unwrap_or(0.0));
        // A cadence base frame may get a lower decision/planner λ.
        if self.is_cadence_base(index, references.position) {
            decision_params.lambda_scale *= decision_params.base_lambda_scale;
            planner_params.lambda_scale *= decision_params.base_lambda_scale;
        }
        // Coding tools of the frame refining the first key (`rate.first_key_refine_frame`:
        // frame 1, frame 2, or both in the split schedule; `rate.first_key_refine_*`).
        if !key
            && let Some((inter_min_3, rd_split, lam_scale)) = self
                .layer
                .rate_control
                .as_ref()
                .and_then(RateController::refine_tool_overrides)
        {
            if inter_min_3 {
                planner_params.inter_min_log2 = 3.0;
            }
            if rd_split {
                planner_params.rd_split = 1.0;
            }
            if lam_scale > 0.0 {
                decision_params.lambda_scale *= lam_scale as f32;
                planner_params.lambda_scale *= lam_scale as f32;
            }
        }
        // A changed search can fit sensor noise rather than real motion.
        // The noise estimate already exists; apply this content gate once per
        // frame, preserving the legacy search when the configured limit wins.
        if noise_sigma.is_some_and(|sigma| sigma > decision_params.subpel_walk_max_noise_sigma) {
            decision_params.subpel_walk = 0.0;
        }
        // A frame motion search predicts well needs no intra (SVT skip_intra).
        let skip_limit = decision_params.intra_frame_skip_me_dist;
        if skip_limit > 0.0
            && analysis
                .and_then(|a| a.motion.as_ref())
                .is_some_and(|m| m.mean_me_dist() <= skip_limit)
        {
            decision_params.intra_gate_variance = f32::INFINITY;
            decision_params.intra_gate_lambdas = f32::INFINITY;
        }
        (decision_params, planner_params)
    }

    /// Encode one frame, timed one nominal frame after the previous one.
    /// `source` must match the configured dimensions.
    pub fn encode(&mut self, source: &Picture) -> EncodedFrame {
        self.encode_picture(source, None)
    }

    /// [`Encoder::encode`] for a frame captured at `timestamp_us`
    /// (microseconds, any origin). Rate control budgets the frame for the
    /// time since the previous frame, so variable-rate input and dropped
    /// camera frames keep the bitrate in time.
    pub fn encode_at(&mut self, source: &Picture, timestamp_us: i64) -> EncodedFrame {
        self.encode_picture(source, Some(timestamp_us))
    }

    fn encode_picture(&mut self, source: &Picture, timestamp_us: Option<i64>) -> EncodedFrame {
        assert_eq!(
            (source.width(), source.height()),
            (self.config.width, self.config.height),
            "source picture does not match the encoder configuration"
        );
        self.encode_frame(Some(source), timestamp_us)
    }

    /// The picture the next source frame can be written into (its visible
    /// area) before [`Encoder::encode_written`]. This saves the copy that
    /// [`Encoder::encode`] makes into the analyzer's bordered buffer (about
    /// 1% of HEVC encode time on the Jetson).
    pub fn source_mut(&mut self) -> &mut Picture {
        if let Some(spatial) = self.spatial.as_mut() {
            return spatial.source_mut();
        }
        if let Some(scaler) = self.scaler.as_mut() {
            return scaler.input_mut();
        }
        match (&mut self.layer.analyzer, &mut self.layer.input) {
            (Some(analyzer), _) => analyzer.next_frame_mut(),
            (None, Some(input)) => input,
            (None, None) => unreachable!("an encoder without an analyzer owns an input buffer"),
        }
    }

    /// Encode a borrowed camera frame (I420, YV12 or NV12, any strides; see
    /// [`RawFrame`]). It is converted straight into the source buffer of
    /// [`Encoder::source_mut`], so this costs no more than [`Encoder::encode`].
    ///
    /// # Errors
    ///
    /// [`nc_common::Error::InvalidDimensions`] if the frame's planes do not
    /// have the configured size; nothing is encoded then.
    pub fn encode_raw(&mut self, frame: &RawFrame<'_>) -> Result<EncodedFrame, nc_common::Error> {
        self.encode_raw_timed(frame, None)
    }

    /// [`Encoder::encode_raw`] for a frame captured at `timestamp_us` (see
    /// [`Encoder::encode_at`]).
    ///
    /// # Errors
    ///
    /// As [`Encoder::encode_raw`].
    pub fn encode_raw_at(
        &mut self,
        frame: &RawFrame<'_>,
        timestamp_us: i64,
    ) -> Result<EncodedFrame, nc_common::Error> {
        self.encode_raw_timed(frame, Some(timestamp_us))
    }

    fn encode_raw_timed(
        &mut self,
        frame: &RawFrame<'_>,
        timestamp_us: Option<i64>,
    ) -> Result<EncodedFrame, nc_common::Error> {
        frame.check(self.config.width, self.config.height)?;
        let dsp = self.dsp;
        write_raw(&dsp, frame, self.source_mut());
        Ok(self.encode_frame(None, timestamp_us))
    }

    /// Before the first frame: hand over the second source frame, which the
    /// caller still encodes in turn. Rate control then sizes the stream's
    /// first key for the camera motion between the two
    /// (`rate.first_key_lookahead`), and a fixed-QP stream offsets it
    /// (`rate.fixed_qp_moving_key`); ignored when the one in force is off,
    /// or after the first frame. The caller waits one frame
    /// longer before the first; the encoder spends one extra source
    /// analysis.
    ///
    /// # Errors
    ///
    /// [`nc_common::Error::InvalidDimensions`] if the frame's planes do not
    /// have the configured size.
    pub fn look_ahead(&mut self, next: &RawFrame<'_>) -> Result<(), nc_common::Error> {
        next.check(self.config.width, self.config.height)?;
        if self.wants_look_ahead() {
            let mut picture = Picture::new(self.config.width, self.config.height, 0)?;
            write_raw(&self.dsp, next, &mut picture);
            if self.scaler.is_some() {
                let mut scaled = Picture::new(self.layer.width, self.layer.height, 0)?;
                scale_source_picture(&self.dsp, &picture, &mut scaled);
                picture = scaled;
            }
            self.lookahead.hold(picture);
        }
        Ok(())
    }

    /// Whether [`Encoder::look_ahead`] would be used: before the first
    /// frame, with rate control and `rate.first_key_lookahead` on, or at
    /// fixed QP with `rate.fixed_qp_moving_key`, unless
    /// `rate.startup_lookahead` is 0. A capture loop holds the first frame
    /// back only then.
    #[must_use]
    pub fn wants_look_ahead(&self) -> bool {
        if !self.lookahead.is_on() {
            return false;
        }
        if let Some(spatial) = self.spatial.as_ref() {
            return spatial.wants_look_ahead(&self.layer);
        }
        self.next_index == 0
            && self.layer.rate_control.as_ref().map_or_else(
                || self.moving_camera.enabled(),
                RateController::wants_startup_motion,
            )
    }

    /// Encode the frame written into [`Encoder::source_mut`].
    pub fn encode_written(&mut self) -> EncodedFrame {
        self.encode_frame(None, None)
    }

    /// [`Encoder::encode_written`] for a frame captured at `timestamp_us`
    /// (see [`Encoder::encode_at`]).
    pub fn encode_written_at(&mut self, timestamp_us: i64) -> EncodedFrame {
        self.encode_frame(None, Some(timestamp_us))
    }

    /// Encode `input`, or the frame written into [`Encoder::source_mut`],
    /// captured at `timestamp_us` if known.
    #[allow(clippy::too_many_lines)]
    fn encode_frame(&mut self, input: Option<&Picture>, timestamp_us: Option<i64>) -> EncodedFrame {
        if self.spatial.is_some() {
            return self.encode_spatial_tu(input, timestamp_us);
        }
        // The input goes into the analyzer's buffer first (resampled when
        // frames are coded smaller than the stream): frame hold decides
        // from its pre-analysis.
        let stream_input = input;
        let input = if self.scaler.is_some() {
            self.scale_source(input);
            None
        } else {
            input
        };
        if let (Some(source), Some(a)) = (input, self.layer.analyzer.as_mut()) {
            a.write_next(source);
        }
        let held = self.hold_due();
        if held && !self.hold.as_ref().is_some_and(FrameHold::emits_repeats) {
            return self.hold_frame(timestamp_us);
        }
        self.switched_recon = None;
        let index = self.next_index;
        let time = self.timeline.next(timestamp_us);
        self.frame_time = time;
        let frames_to_key = self.frames_to_next_key(index);
        if let Some(controller) = self.layer.rate_control.as_mut() {
            controller.set_frame_interval(time.interval);
            controller.set_frames_to_key(frames_to_key);
        }
        if self.drop_due(index) {
            return self.drop_frame(index, time);
        }
        self.next_index += 1;
        let (scheduled, ltr_action) = self.ltr_plan(index);
        let on_schedule = self.periodic_key(index);
        if time.timed {
            self.key_clock.coded(time.timestamp_us, self.key_period());
        }
        // A recovery frame restarts the layer pattern, as a key frame does.
        let recovery = ltr_action == LtrAction::Recover;
        let planned = self.with_ltr(
            ltr_action,
            index,
            self.structure
                .peek(index, scheduled == FrameType::Key || recovery),
        );
        let planned = self.with_second(index, planned, (scheduled == FrameType::Key, None));
        // Shared analysis, when enabled, runs on every frame so that the
        // next frame always has its reference's source to search against.
        // The analyzer is moved out of `self` for the frame so its results
        // can be borrowed while the partition walk mutates the encoder.
        let mut analyzer = self.layer.analyzer.take();
        let own_input = self.layer.input.take();
        if let Some(a) = analyzer.as_mut() {
            self.apply_search_role(a, index, &planned, scheduled == FrameType::Key);
            a.analyze_written_timed(planned.link(), &mut NoTimer);
        }
        // A scene cut turns a scheduled inter frame into a key frame, which
        // refreshes every reference slot (the analyzer's sources too).
        let cut =
            scheduled == FrameType::Inter && self.is_scene_cut(index, &planned, analyzer.as_ref());
        let frame_type = if cut { FrameType::Key } else { scheduled };
        if frame_type == FrameType::Key {
            self.layer.last_key_index = index;
            if !on_schedule {
                self.key_clock
                    .restart(index, time.timed.then_some(time.timestamp_us));
            }
            if let Some(scene) = self.scene.as_mut() {
                scene.reset();
            }
        }
        let key = frame_type == FrameType::Key;
        if let Some(inheritance) = self.layer.inheritance.as_ref() {
            self.structure
                .observe_inheritance(inheritance.loss().map(|loss| loss as f32));
        }
        let references = self.structure.next(index, key || recovery);
        let ltr_action = if key { LtrAction::None } else { ltr_action };
        let references = self.with_ltr(ltr_action, index, references);
        // The motion was measured against the planned reference.
        if let Some(a) = analyzer.as_ref().and_then(Analyzer::analysis)
            && let Some(hint) = a
                .motion
                .as_ref()
                .and_then(|m| cadence_motion_hint(m, planned.reference.distance, self.layer.width))
        {
            self.moving_camera
                .observe(hint.camera_motion, f64::from(a.pre.static_fraction));
        }
        if let Some(second) = self.layer.second.as_mut() {
            second.camera_moving(self.moving_camera.moving());
        }
        self.observe_depth_model_features(analyzer.as_ref(), &planned);
        let depth = analyzer
            .as_ref()
            .and_then(Analyzer::analysis)
            .map(|a| self.cadence_depth(index, a, &references));
        let references = self.with_second(index, references, (key, depth));
        // A held frame is coded as a copy of the frame just before it, the
        // picture the receiver shows (`hold.rs` "Repeat frames").
        self.repeating =
            held && !key && references.reference.distance == 1 && self.refresh.is_none();
        if let Some(ltr) = self.ltr.as_mut() {
            ltr.coded(index, key, ltr_action);
        }
        if let Some(second) = self.layer.second.as_mut() {
            second.coded(index, &references);
        }
        let referenced = self.feedback.coded(index, (key, recovery), &references);
        if let (true, Some(a)) = (cut, analyzer.as_mut()) {
            a.refresh_current(references.refresh);
        }
        let (analyzed, analysis) = analyzed_frame(analyzer.as_mut());
        // The motion was measured against the planned reference.
        if let Some(analysis) = analysis
            && let Some(motion) = &analysis.motion
        {
            let distance = planned.reference.distance;
            self.structure.observe(motion_signal(
                motion,
                Some(analysis),
                distance,
                self.layer.width,
            ));
        }
        let input = input.or(own_input.as_ref());
        let source = analyzed
            .as_deref()
            .or(input)
            .expect("the encoder has an input buffer");
        if let Some(next) = self.lookahead.take()
            && let Some((peak, still)) = startup_scene_profile(
                &self.config,
                (self.layer.width, self.layer.height),
                source,
                &next,
            )
        {
            self.moving_camera.observe_startup(peak, f64::from(still));
            if let Some(controller) = self.layer.rate_control.as_mut() {
                controller.observe_startup_scene(peak, f64::from(still));
            }
        }
        let motion = analysis.and_then(|a| a.motion.as_ref());
        // Static detection compares with the reference's source frame, so it
        // means nothing on the first frame.
        let pre = analysis.filter(|a| a.motion.is_some()).map(|a| &a.pre);
        let still = analysis.filter(|a| a.motion.is_some()).map(|a| &a.still);

        let mut key_reuse_offset = 0.;
        let reuse_frame = on_reuse_chain(key, &references);
        self.reuse_frame = reuse_frame.then_some(index);
        if let Some(analysis) = analysis {
            let key_bound = key && self.reuse_key_bound(index, &analysis.pre, &LayerShare::WHOLE);
            let frame = ReuseFrame {
                still: &analysis.still,
                pre: &analysis.pre,
                key,
                horizon: self.frames_to_next_key(index),
                sample_step: self.reuse_sample_step(),
                role_offset: self.reuse_role_offset(index, key, &references, depth),
                key_bound,
            };
            // The term's state is the frame before, or on a layered stream
            // the previous base frame (the last one it saw).
            let reference_index = index.checked_sub(u64::from(references.reference.distance));
            let follows = references.reference.distance == 1
                || (reference_index.is_some() && reference_index == self.layer.reuse_last_frame);
            self.still.without_offsets = false;
            if let Some(term) = self.layer.reuse.as_mut().filter(|_| reuse_frame) {
                term.plan(&frame);
                term.set_reference(!key && follows);
                let flat = references.position.is_flat() && follows;
                let strength = self
                    .layer
                    .rate_control
                    .as_ref()
                    .map_or(1., RateController::prekey_quiet_strength);
                self.still.plan(term, &frame, flat, strength);
            }
            let offsets = self
                .layer
                .reuse
                .as_ref()
                .filter(|_| reuse_frame)
                .map(ReuseTerm::offsets);
            let cells = analysis.pre.blocks.cells().len();
            let key_map = self.key_offsets.take().filter(|m| key && m.len() == cells);
            let keyed = key_map.as_deref().map(|map| with_key_map(offsets, map));
            let offsets = keyed.as_deref().or(offsets);
            let window = self.prekey_window();
            let before_key = window > 0.
                && self
                    .frames_to_next_key(index)
                    .is_some_and(|frames| frames as f64 <= window);
            let (layer, top_offset) = self.propagation_role(index, &references, depth);
            if self.decision_params.ssim_rd_strength > 0.0 {
                self.activity_map
                    .plan(&analysis.pre, self.decision_params.ssim_rd_strength);
            }
            if let Some(aq) = self.layer.aq.as_mut() {
                aq.plan_layer(&LayerFrame {
                    index,
                    reference: index.saturating_sub(u64::from(references.reference.distance)),
                    key,
                    period: if !references.position.is_flat() {
                        Period::Layered
                    } else if self.layer.cadence.is_flat() {
                        Period::None
                    } else {
                        Period::Cadence
                    },
                    layer,
                    top_offset,
                    before_key,
                    pre: &analysis.pre,
                    motion,
                });
                aq.plan(&analysis.pre, motion, offsets);
                if key && index > 0 && self.forced_quantizer.is_none() && self.layer.key_aq_qp > 0.
                {
                    aq.apply_periodic_key_aq(
                        &analysis.pre,
                        &analysis.still,
                        self.layer.key_aq_qp,
                        self.layer.last_camera_motion,
                    );
                }
            } else if key {
                // Without block quantizers a key carries the reuse term as
                // one frame offset.
                key_reuse_offset = self
                    .layer
                    .reuse
                    .as_ref()
                    .map_or(0., ReuseTerm::frame_offset);
            }
        }
        self.block_offsets.clear();
        self.in_frame_offsets.clear();
        if key
            && !self.repeating
            && let Some(controller) = self.layer.rate_control.as_mut()
            && controller.wants_first_key_picture()
        {
            let q = crate::params::QuantParams::from_overrides(&self.config.params);
            let key_trellis_off = q.trellis < 0.5 || q.trellis_key < 0.5;
            controller
                .observe_first_key_picture(source.plane(PlaneIndex::Y).view(), key_trellis_off);
        }
        let mut plan = if self.repeating {
            self.repeat_plan(index, references)
        } else {
            self.frame_plan(
                index,
                frame_type,
                references,
                analysis.map(|a| &a.pre),
                motion,
                key_reuse_offset,
            )
        };
        self.frame_quantizer = plan.quantizer;
        self.set_in_frame_weights(analysis.map(|a| &a.pre), key, plan.quantizer);

        let mut padding = self.layer.padding.take();
        let source_for_coding = coded_source(
            analyzed,
            input,
            padding.as_mut(),
            (self.layer.coded_width, self.layer.coded_height),
        );
        let coded_source = &*source_for_coding;
        let secondary_ratio = references
            .secondary
            .map(|link| link.distance as f32 / references.reference.distance.max(1) as f32);
        let inter = (frame_type == FrameType::Inter).then_some(FrameInputs {
            motion,
            pre,
            still,
            secondary_ratio,
        });
        let role = self.frame_role(index, &references, key);
        let (decision_params, planner_params) =
            self.frame_params(index, &references, (role, key), analysis);
        self.frame_decision_params = decision_params;
        self.frame_psy_rd = PsyRd::for_frame(&self.psy_params, key, references.position.layer);
        self.backend.set_psy_rd(self.frame_psy_rd);
        self.psy_source.clear();
        self.apply_backend_role(role, key);
        self.apply_light_role(index, &references, (role, key), analysis);
        self.note_label_overrides(role, key);
        let inter_frame = frame_type == FrameType::Inter;
        if self.repeating {
            self.backend.set_filter_effort(FilterEffort::REPEAT);
            // A repeat frame is not the first key's refinement frame, even
            // when it follows one.
            self.backend.set_first_key_refine(false);
        } else {
            self.apply_filter_effort((role, index), inter_frame, motion.filter(|_| inter_frame));
            let r1_active = inter_frame
                && self
                    .layer
                    .rate_control
                    .as_ref()
                    .is_some_and(|rc| rc.refine_tool_overrides().is_some());
            self.backend.set_first_key_refine(r1_active);
        }
        if decision_params.noise_skip > 0.
            && let (Some(pre), Some(motion)) = (pre, motion)
        {
            let still = camera_is_still(
                motion,
                (self.layer.width, self.layer.height),
                decision_params.noise_skip_still_translation >= 0.5,
            );
            self.layer.noise_map.update(pre, &motion.fine, still);
        }

        self.backend
            .set_noise_sigma(analysis.map_or(0.0, |a| a.noise_sigma));
        if let Some(inheritance) = self.layer.inheritance.as_mut() {
            inheritance.set_noise_sigma(f64::from(analysis.map_or(0.0, |a| a.noise_sigma)));
        }
        if let Some(labeller) = self.labels.as_mut() {
            labeller.noise_sigma = analysis.map_or(0.0, |a| a.noise_sigma);
        }
        // The sweep assumes each frame with a window references the
        // previous one: only base-layer frames code one. Upper-layer frames
        // (of a fixed layered structure, or of a layered mini-GOP still in
        // progress when an adaptive structure was held flat) leave the sweep
        // where it is; they predict only from frames of their own mini-GOP
        // and its T0 frame, and no base-layer frame predicts from them, so
        // they are clean once the base layer is.
        let base = references.position.layer == 0;
        self.window = match (self.refresh.as_mut(), frame_type) {
            (Some(sweep), FrameType::Inter) if base => {
                // A recovery frame predicts from the long-term reference,
                // coded earlier in the sweep or before it: a receiver that
                // never lost a frame may hold it partly dirty, so the sweep
                // starts again from the recovery frame.
                if recovery {
                    sweep.restart();
                }
                Some(sweep.next_window())
            }
            (Some(sweep), FrameType::Key) => {
                sweep.restart();
                None
            }
            _ => None,
        };
        self.backend.set_refresh(self.window.as_ref());
        let mut pool = self
            .layer
            .references
            .take()
            .expect("references are present between frames");
        let secondary_slot = references
            .secondary
            .filter(|_| frame_type == FrameType::Inter)
            .map(|link| link.slot);
        let (reference, secondary, recon) = pool.frames(references.reference.slot, secondary_slot);
        let pictures = FramePictures {
            source: coded_source,
            reference,
            secondary,
            recon,
        };
        self.leaf_split_override = SplitOverride::of(&planner_params);
        let data = if self.repeating {
            self.code_repeat_picture(&plan, pictures, inter.as_ref())
        } else {
            let first = self.identity_trial(plan).unwrap_or(plan);
            self.frame_quantizer = first.quantizer;
            self.begin_second_usage();
            let mut coded = self.code_picture(
                &first,
                pictures,
                inter.as_ref(),
                &planner_params,
                (self.first_stop, Coding::First),
            );
            let mut codings = 1;
            loop {
                let (bits, stopped) = match &coded {
                    Ok(data) => (bit_count(data), false),
                    Err(stopped) => (stopped.bits as u64, true),
                };
                let recode = self.recode_plan(plan, (bits, stopped), codings);
                // A re-code replays the last coding's decisions where they
                // are recorded, unless that coding was the recode identity
                // test's throw-away one (`decision_replay.rs`).
                let replays = !(self.recode_identity && codings == 1);
                // A stopped coding has no stream to keep: it is always coded
                // again, at its own plan if rate control would keep it.
                let recode = match recode {
                    Some(recode) => recode,
                    None if stopped => plan,
                    None => break,
                };
                codings += 1;
                let replays = replays && self.replay_spans(self.frame_quantizer, recode.quantizer);
                // The frame would overflow the buffer: code it again,
                // coarser (`RateController::recode_quantizer`).
                plan = recode;
                self.frame_quantizer = plan.quantizer;
                self.block_offsets.clear();
                self.in_frame_offsets.clear();
                let pictures = FramePictures {
                    source: coded_source,
                    reference,
                    secondary,
                    recon: &mut *recon,
                };
                self.begin_second_usage();
                coded = self.code_picture(
                    &plan,
                    pictures,
                    inter.as_ref(),
                    &planner_params,
                    (
                        StopRule::InFrame,
                        if replays {
                            Coding::ReplayedRecode
                        } else {
                            Coding::FullRecode
                        },
                    ),
                );
            }
            let Ok(data) = coded else {
                unreachable!("a stopped coding is always coded again");
            };
            data
        };
        self.backend.commit_frame();
        if let Some(control) = self.in_frame.as_mut() {
            control.commit();
        }
        if let Some(labeller) = self.labels.as_mut() {
            labeller.finish_frame();
        }
        if self.repeating {
            // A repeat frame decided nothing: the adaptive tools and the
            // statistics the next frames read keep the last coded frame's.
            self.depths.hold();
        } else {
            self.observe_coded_decisions((key, role), motion);
            self.observe_hq_quality(index, key, &references, (coded_source, &*recon));
        }
        self.depths.commit();
        self.finish_coded_frame_feedback(
            index,
            key,
            references.position,
            reuse_frame,
            plan.quantizer,
            analysis,
            (coded_source, recon),
            &data,
        );
        if frame_type == FrameType::Inter && !self.repeating {
            self.gather_resolution_evidence(stream_input, coded_source, recon);
        }
        drop(source_for_coding);
        self.layer.analyzer = analyzer;
        self.layer.input = own_input;
        pool.finish(references.refresh, self.backend.row_filter());
        if let Some(p) = padding.as_mut() {
            p.reconstructed();
        }
        self.layer.references = Some(pool);
        self.layer.padding = padding;
        if frame_type == FrameType::Inter && !self.repeating {
            self.adapt_coded_resolution();
        }
        self.repeating = false;
        EncodedFrame {
            data,
            metadata: FrameMetadata {
                index: plan.index,
                frame_type: plan.frame_type,
                temporal_layer: references.position.layer,
                timestamp_us: time.timestamp_us,
                dropped: false,
                held: false,
                quantizer: plan.quantizer,
                references: referenced,
            },
            layers: Vec::new(),
        }
    }

    /// What a coded frame's decisions tell the adaptive tools: the filter
    /// outcomes, the second reference's usage, the skip share the next
    /// frame's filter effort reads, and the evidence of threshold control.
    fn observe_coded_decisions(
        &mut self,
        (key, role): (bool, FrameRole),
        motion: Option<&MotionAnalysis>,
    ) {
        let outcome_role = match (key, role) {
            (true, _) => OutcomeRole::Key,
            (false, FrameRole::Base) => OutcomeRole::Base,
            (false, FrameRole::NonBase) => OutcomeRole::NonBase,
        };
        self.filter_outcomes
            .add(outcome_role, &self.backend.filter_outcomes());
        if let Some(second) = self.layer.second.as_mut().filter(|s| s.watches_usage()) {
            second.finish_usage();
        }
        self.previous_skip_share = crate::filter_effort::reads_skip_share(&self.filter_params)
            .then(|| self.backend.coded_skip_share())
            .flatten();
        let relative_quantizer = self.backend.relative_quantizer();
        self.last_relative_quantizer = Some(relative_quantizer);
        self.structure.observe_quantizer(relative_quantizer);
        if !key
            && let Some(motion) = motion
            && self.decision_scratch.evidence.gathers(Tool::Motion)
        {
            record_motion_evidence(motion, &mut self.decision_scratch.evidence);
        }
        if let (Some(control), false) = (self.threshold_control.as_mut(), key) {
            control.observe(
                role,
                &self.decision_scratch.evidence,
                self.backend.filter_search_evidence(),
            );
        }
    }

    /// The plan of repeat frame `index` (`hold.rs` "Repeat frames"): at the
    /// last coded frame's quantizer, which only its headers carry, without
    /// asking rate control for one (its bits are charged after coding,
    /// [`RateController::repeat_frame`]).
    fn repeat_plan(&self, index: u64, references: FrameReferences) -> FramePlan {
        FramePlan {
            index,
            frame_type: FrameType::Inter,
            quantizer: self.frame_quantizer,
            references,
            lambda_scale: 1.,
            block_qp: false,
        }
    }

    /// Code repeat frame `plan` (`hold.rs` "Repeat frames"): every leaf at
    /// the largest size the picture allows, each the backend's skip at the
    /// zero vector ([`StaticSkipTest::repeat`]); a leaf the backend declines
    /// is decided as usual. Never stopped or re-coded.
    fn code_repeat_picture(
        &mut self,
        plan: &FramePlan,
        pictures: FramePictures<'_>,
        inter: Option<&FrameInputs<'_>>,
    ) -> Vec<u8> {
        let FramePictures {
            source,
            reference,
            secondary,
            recon,
        } = pictures;
        self.replay.begin_coding((false, false), 0);
        self.begin_coding(plan, false);
        let sb_log2 = self.backend.superblock_log2();
        let sb = 1usize << sb_log2;
        let mut filter = FilterPass::new(&self.backend, plan, self.layer.coded_height);
        for y in (0..self.layer.coded_height).step_by(sb) {
            for x in (0..self.layer.coded_width).step_by(sb) {
                self.backend.begin_superblock(x, y);
                let pictures = FramePictures {
                    source,
                    reference,
                    secondary,
                    recon: &mut *recon,
                };
                self.code_node(Block::square(x, y, sb_log2), None, pictures, inter);
            }
            filter.row_coded(&mut self.backend, (source, recon), y);
        }
        filter.finish(&mut self.backend, source, recon);
        self.backend.end_frame()
    }

    pub(super) fn finish_coded_frame_feedback(
        &mut self,
        index: u64,
        key: bool,
        position: LayerPosition,
        reuse_frame: bool,
        quantizer: u32,
        analysis: Option<&nc_analysis::FrameAnalysis>,
        (coded_source, recon): (&Picture, &Picture),
        data: &[u8],
    ) {
        // Frames coded coarser by design (upper layers, cadence) do not
        // set the quality a hold compares with.
        let high_quality = self.is_high_quality(index, position);
        if (key || high_quality) && !self.repeating {
            self.layer.last_quantizer = quantizer;
        }
        let wants_distortion = self.layer.inheritance.is_some()
            || self
                .layer
                .rate_control
                .as_ref()
                .is_some_and(RateController::wants_distortion);
        let mse = wants_distortion.then(|| {
            let (width, height) = (self.layer.coded_width, self.layer.coded_height);
            luma_mse(&self.dsp, coded_source, recon, width, height)
        });
        let realised_offset = self.realised_block_offset();
        let repeating = self.repeating;
        let inheriting = self.layer.inheritance.as_mut().filter(|_| !repeating);
        if let (Some(inheritance), Some(mse)) = (inheriting, mse) {
            let tier = if key {
                Tier::Key
            } else if high_quality {
                Tier::HighQuality
            } else {
                Tier::Other
            };
            let step =
                self.quantizer_steps[(quantizer as usize).min(self.quantizer_steps.len() - 1)];
            // The quantizer the blocks were coded at, not the frame's alone: the
            // block offsets (layer propagation, reuse) move a frame's real
            // quantizer, and the loss per QP unit read against the frame QP alone
            // made the inherited depth follow them (AV2 slow, propagation off,
            // carried no second reference on crowd where medium did, 2026-11-24).
            let qp_units = QP_UNITS_PER_OCTAVE * step.log2() + realised_offset.unwrap_or(0.);
            inheritance.observe(tier, qp_units, mse);
        }
        if let Some(term) = self.layer.reuse.as_mut().filter(|_| reuse_frame) {
            self.layer.reuse_last_frame = Some(index);
            let coded = CodedFrame {
                key,
                sample_step: self.quantizer_steps
                    [(quantizer as usize).min(self.quantizer_steps.len() - 1)]
                    * self.backend.rate_model().sample_step_scale,
                pre: analysis.map(|a| &a.pre),
                still: analysis.map(|a| &a.still),
            };
            let size = (self.layer.width, self.layer.height);
            term.observe(&self.dsp, (coded_source, recon), size, coded);
        }
        if let (Some(controller), true) = (self.layer.rate_control.as_mut(), self.repeating) {
            controller.repeat_frame(bit_count(data));
        } else if let Some(controller) = self.layer.rate_control.as_mut() {
            if let Some(realised) = realised_offset {
                controller.set_realised_block_offset(realised);
            }
            if let Some(hold) = self.hold.as_mut() {
                let budget = controller.inter_frame_budget().max(1.);
                hold.coded(bit_count(data) as f64 / budget, controller.inter_level());
            }
            controller.feedback(bit_count(data));
            let area = (self.layer.width * self.layer.height).max(1);
            controller.observe_noise_skip(self.layer.noise_skipped_area as f64 / area as f64);
            if let Some(mse) = mse.filter(|_| controller.wants_distortion()) {
                controller.observe_distortion(mse);
            }
        }
        self.layer.noise_skipped_area = 0;
    }

    /// Resample `input`, or the frame written into the scaler's stream-size
    /// buffer, into the buffer [`Encoder::encode_written`] codes.
    fn scale_source(&mut self, input: Option<&Picture>) {
        let scaler = self.scaler.as_ref().expect("only with a source scaler");
        let full = input.unwrap_or_else(|| scaler.input());
        let target = match (&mut self.layer.analyzer, &mut self.layer.input) {
            (Some(analyzer), _) => analyzer.next_frame_mut(),
            (None, Some(input)) => input,
            (None, None) => unreachable!("an encoder without an analyzer owns an input buffer"),
        };
        scale_source_picture(&self.dsp, full, target);
    }

    /// Under `debug.recode_identity`, the plan of a throw-away first coding
    /// of the frame: at the other end of the quantizer range, so every
    /// choice it makes and state it touches differs from the real coding,
    /// and any of it leaking into the re-code (state not restored from the
    /// committed copy) changes the stream.
    fn identity_trial(&self, plan: FramePlan) -> Option<FramePlan> {
        if !self.recode_identity || !B::RECODE || self.random.is_some() {
            return None;
        }
        let (lowest, highest) = self.quantizer_bounds();
        let quantizer = if plan.quantizer < highest {
            highest
        } else {
            lowest
        };
        Some(FramePlan { quantizer, ..plan })
    }

    /// The plan to code the current frame at once more, after `codings`
    /// codings, if any: the real `plan` after an `identity_trial`, or a
    /// coarser one when rate control finds that its `bits` (`projected` for
    /// a stopped coding) would overflow the buffer
    /// (`RateController::recode_quantizer` bounds how often).
    /// Only backends that honour the recode contract are re-coded, and
    /// never under random decisions (whose generator has moved on).
    fn recode_plan(
        &mut self,
        plan: FramePlan,
        (bits, projected): (u64, bool),
        codings: u32,
    ) -> Option<FramePlan> {
        if !B::RECODE || self.random.is_some() {
            return None;
        }
        if (self.recode_identity || self.replay_identity) && codings == 1 {
            return Some(plan);
        }
        let controller = self.layer.rate_control.as_mut()?;
        let planned = if projected {
            controller.recode_quantizer_projected(bits)
        } else {
            controller.recode_quantizer(bits)
        }?;
        let (quantizer, lambda_scale) = self.coded_quantizer(planned);
        Some(FramePlan {
            quantizer,
            lambda_scale,
            ..plan
        })
    }

    /// [`Self::code_picture`] of a coding that is never stopped (spatial
    /// layers, which have no in-frame rate control).
    fn code_whole_picture(
        &mut self,
        plan: &FramePlan,
        pictures: FramePictures<'_>,
        inter: Option<&FrameInputs<'_>>,
        planner_params: &PlannerParams,
    ) -> Vec<u8> {
        let FramePictures {
            source,
            reference,
            secondary,
            recon,
        } = pictures;
        let pictures = FramePictures {
            source,
            reference,
            secondary,
            recon: &mut *recon,
        };
        let Ok(data) = self.code_picture(
            plan,
            pictures,
            inter,
            planner_params,
            (StopRule::Never, Coding::First),
        ) else {
            unreachable!("a coding that may not stop always finishes");
        };
        data
    }

    /// Give in-frame rate control (`in_frame_rate.rs`) the superblock
    /// complexities of the frame about to be coded at `quantizer`, from its
    /// analysis `pre` (a `key` reads its spatial detail), when it watches
    /// the frame; a frame it does not watch is spared the pass over its
    /// cells.
    fn set_in_frame_weights(&mut self, pre: Option<&PreAnalysis>, key: bool, quantizer: u32) {
        let (Some(control), Some(controller)) =
            (self.in_frame.as_ref(), self.layer.rate_control.as_ref())
        else {
            return;
        };
        let bounds = controller.in_frame_bounds();
        let step = self.quantizer_steps[quantizer as usize];
        let watched = control.watches(key, (bounds.predicted, bounds.room), step);
        let sb_log2 = self.backend.superblock_log2();
        let grid = watch_grid(self.layer.coded_width, self.layer.coded_height, sb_log2);
        if let Some(control) = self.in_frame.as_mut() {
            if watched {
                control.set_frame_weights(superblock_weights(pre, grid, sb_log2, key));
            } else {
                control.clear_frame_weights();
            }
        }
    }

    /// Start in-frame rate control (`in_frame_rate.rs`) on a coding of the
    /// frame at `plan`, whose superblocks have side `1 << sb_log2`; a coding
    /// that may not be stopped (`may_stop` false) is only steered.
    fn begin_in_frame(&mut self, plan: &FramePlan, sb_log2: u8, may_stop: bool) {
        if self.in_frame.is_none() {
            return;
        }
        let Some(bounds) = self
            .layer
            .rate_control
            .as_ref()
            .map(RateController::in_frame_bounds)
        else {
            return;
        };
        let key = plan.frame_type == FrameType::Key;
        let step = self.quantizer_steps[plan.quantizer as usize];
        let watched = self
            .in_frame
            .as_ref()
            .is_some_and(|control| control.watches(key, (bounds.predicted, bounds.room), step));
        let start = watched.then(|| self.backend.coded_bits()).flatten();
        let Some(start) = start else {
            if let Some(control) = self.in_frame.as_mut() {
                control.skip_frame();
            }
            return;
        };
        let (columns, rows) = watch_grid(self.layer.coded_width, self.layer.coded_height, sb_log2);
        let units = columns * rows;
        let frame = FrameStart {
            key,
            steerable: plan.block_qp,
            units,
            predicted: bounds.predicted,
            room: bounds.room,
            recodable: bounds.recodable && may_stop && B::RECODE && !self.recode_identity,
            step,
            start,
        };
        if let Some(control) = self.in_frame.as_mut() {
            control.begin(&frame);
        }
    }

    /// Superblock `unit` (raster order) is coded: in-frame rate control
    /// reads the bits so far and says what follows (a wind-back only where
    /// the superblock is `undoable`).
    fn end_in_frame_superblock(&mut self, unit: usize, undoable: bool) -> Verdict {
        let Some(control) = self.in_frame.as_mut().filter(|c| c.watching()) else {
            return Verdict::Continue;
        };
        match self.backend.coded_bits() {
            Some(bits) => control.end_superblock(unit, bits, undoable),
            None => Verdict::Continue,
        }
    }

    /// Start a coding of the frame at `plan`: everything a coding gathers
    /// starts empty, so a re-coded frame keeps nothing of a discarded one,
    /// except the decision evidence of a coding it `replays`
    /// (`decision_replay.rs`), whose decisions it keeps.
    fn begin_coding(&mut self, plan: &FramePlan, replays: bool) {
        self.backend.begin_frame(plan);
        if let Some(term) = self.layer.reuse.as_mut() {
            term.begin_coding();
        }
        let control = self
            .threshold_control
            .as_ref()
            .filter(|_| plan.frame_type == FrameType::Inter);
        let role = self.frame_role(plan.index, &plan.references, false);
        // A replayed coding makes none of the decisions the evidence, the
        // noise-skipped area and the leaf-size map count: it keeps the
        // coding's it replays. Any other coding starts them empty (a
        // discarded coding's, or the map's frame before last, would
        // otherwise leak into this one).
        if replays {
            return;
        }
        self.layer.noise_skipped_area = 0;
        self.depths.clear_current();
        let wanted = self
            .threshold_control
            .iter()
            .flat_map(ThresholdControl::adapted_tools);
        self.decision_scratch.evidence.clear(
            self.threshold_control.as_ref().map(ThresholdControl::band),
            wanted,
            control.map_or(Switch::Preset, |control| control.quarter(role)),
        );
    }

    /// Code one picture from `begin_frame` to `end_frame` (the partition
    /// walk, or a picture-owning backend's own pipeline), writing its
    /// reconstruction into `pictures.recon`; returns the unit, not yet
    /// committed (`CodecBackend::commit_frame`), or, when `stop` lets
    /// in-frame rate control stop it and it finds it past its room part-way
    /// (`rate.recode_early`), the size to re-code it from, without
    /// finishing it (`begin_frame` of the next coding starts afresh).
    #[allow(
        clippy::too_many_lines,
        reason = "the frame walk owns per-superblock planning"
    )]
    fn code_picture(
        &mut self,
        plan: &FramePlan,
        pictures: FramePictures<'_>,
        inter: Option<&FrameInputs<'_>>,
        planner_params: &PlannerParams,
        (stop, coding): (StopRule, Coding),
    ) -> Result<Vec<u8>, StoppedCoding> {
        let FramePictures {
            source: coded_source,
            reference,
            secondary,
            recon,
        } = pictures;
        let record = self.records_decisions(coding);
        let replays = coding == Coding::ReplayedRecode;
        let sb_log2 = self.backend.superblock_log2();
        let superblocks = self.layer.coded_width.div_ceil(1 << sb_log2)
            * self.layer.coded_height.div_ceil(1 << sb_log2);
        self.replay
            .begin_coding((record, record && replays), superblocks);
        // The superblocks the previous coding coded, replayed
        // (`decision_replay.rs`); empty unless this coding replays.
        let replayed = self.replay.take_previous();
        self.begin_coding(plan, record && replays);
        self.begin_label_coding(plan, sb_log2);
        self.begin_in_frame(plan, sb_log2, stop == StopRule::InFrame);
        let columns = self.layer.coded_width.div_ceil(1 << sb_log2);
        let units = columns * self.layer.coded_height.div_ceil(1 << sb_log2);
        let halfway = (stop == StopRule::Halfway).then_some(units / 2);
        let mut stopped = None;
        let sb = 1usize << sb_log2;
        let regular_decision = self.frame_decision_params;
        let step = self.sample_step(self.frame_quantizer) as f32;
        // Inter frames choose their partition per superblock first
        // (VLPD0); key frames code the configured fixed size, or with
        // `planner.intra_plan` a planned one (`key_plan`). A superblock that
        // cannot be split (H.264 macroblocks) has nothing to plan.
        let splittable = sb_log2 > self.backend.min_block_log2();
        // Intra refresh constrains leaves by region; rectangular shapes stay
        // out of it (`CodecBackend::partition_shapes`).
        let shapes = self.window.is_none();
        let row_watch = watches_rows(sb_log2);
        // Taken for the frame (and put back for a recode).
        let light = self.frame_light.take();
        // The fine-floor gate's frame features (`fine_floor.rs`).
        let fine_floor_frame = inter.map_or((0.0, 0.0), |frame| {
            (
                frame
                    .motion
                    .map_or(0.0, |m| camera_displacement(m, self.layer.width)),
                frame.pre.map_or(0.0, |p| p.static_fraction),
            )
        });
        let mut light_superblocks = light.iter().flat_map(|l| l.map.iter().copied());
        let mut filter = FilterPass::new(&self.backend, plan, self.layer.coded_height);
        // The class the settings are in: they change only where the class
        // does (H.264 classes every macroblock; copying the decision
        // parameters per superblock cost ~1.5 % there).
        let mut coded_light = false;
        'rows: for y in (0..self.layer.coded_height).step_by(sb) {
            for x in (0..self.layer.coded_width).step_by(sb) {
                self.backend.begin_superblock(x, y);
                let sb = Block::square(x, y, sb_log2);
                let light_params = light
                    .as_ref()
                    .filter(|_| light_superblocks.next() == Some(true))
                    .map(|l| &l.params);
                if light.is_some() && light_params.is_some() != coded_light {
                    coded_light = light_params.is_some();
                    self.frame_decision_params =
                        light_params.map_or(regular_decision, |p| p.decision);
                    self.backend.use_light_params(coded_light);
                }
                let planner_params = light_params.map_or(planner_params, |p| &p.planner);
                // The fine-floor gate (`fine_floor.rs`) raises this
                // superblock's floor one level where it closes.
                let raised_floor;
                let planner_params =
                    match inter.zip(FineFloorGate::of(planner_params, fine_floor_frame, step)) {
                        Some((frame, gate))
                            if !gate.opens(
                                frame.motion,
                                &sb,
                                (self.layer.coded_width, self.layer.coded_height),
                            ) =>
                        {
                            raised_floor = fine_floor::raised(planner_params);
                            &raised_floor
                        }
                        _ => planner_params,
                    };
                self.leaf_split_override = SplitOverride::of(planner_params);
                let decision = &self.frame_decision_params;
                let noise = (planner_params.noise_split >= 0.5 && decision.noise_skip > 0.)
                    .then_some(NoiseTest {
                        map: &self.layer.noise_map,
                        scale: decision.noise_skip,
                        chroma_ratio: decision.noise_skip_chroma_ratio,
                        step,
                    });
                let planner = |motion, pre| Planner {
                    dsp: &self.dsp,
                    backend: &self.backend,
                    source: coded_source,
                    reference,
                    motion,
                    pre,
                    noise,
                    width: self.layer.coded_width,
                    height: self.layer.coded_height,
                    params: planner_params,
                    shapes,
                    lambda_headroom: plan.lambda_scale,
                    step,
                    leaf_bits: OnceCell::new(),
                    margins: RefCell::default(),
                    // The label dump records the value network's inputs; the
                    // stop network reads them.
                    record_inputs: self.labels.is_some()
                        || (planner_params.rd_split >= 0.5
                            && rd_split::stop_reads_inputs(planner_params)),
                    selector_terms: crate::split_selector::selector_terms(planner_params),
                    split_override: self.leaf_split_override,
                    owed: None,
                    survey: Cell::new(None),
                };
                let key_mode = KeyPlanMode::resolve(planner_params.intra_plan, &self.backend);
                let unit_index = (y >> sb_log2) * columns + (x >> sb_log2);
                let replay = replayed
                    .superblock(unit_index)
                    .map(|steps| (steps, &replayed));
                let plan = match inter {
                    // A replayed superblock codes its previous coding's tree.
                    _ if replay.is_some() => None,
                    // Random decisions choose every split themselves.
                    _ if self.random.is_some() => None,
                    Some(frame) if splittable => {
                        let planner = planner(frame.motion, frame.pre);
                        let record_margins = planner_params.rd_split >= 0.5
                            && (planner_params.rd_split_margin > 1.0
                                || rd_split::context_reads_margins(planner_params))
                            && self.rd_split_applies()
                            && !self.replays_partitions();
                        let partition = planner.plan(sb, record_margins);
                        self.plan_margins = planner.take_margins();
                        record_depth_evidence(
                            &planner,
                            &sb,
                            &partition,
                            &mut self.decision_scratch.evidence,
                        );
                        Some(self.replayed(&sb).unwrap_or(partition))
                    }
                    None if splittable && key_mode != KeyPlanMode::Fixed => {
                        Some(self.plan_key_superblock(sb, coded_source, planner_params, key_mode))
                    }
                    _ => None,
                };
                // A superblock in-frame rate control may wind back is coded
                // inside a node trial it can undo.
                let undoable = inter.is_some()
                    && !row_watch
                    && self.rd_split_applies()
                    && sb.is_inside(self.layer.coded_width, self.layer.coded_height)
                    && self.in_frame.as_ref().is_some_and(InFrameRate::winds_back);
                let mark = undoable.then(|| self.engine_mark());
                if undoable {
                    self.backend.begin_node_trial(&sb, recon);
                }
                let pictures = FramePictures {
                    source: coded_source,
                    reference,
                    secondary,
                    recon: &mut *recon,
                };
                let light = light_params.is_some();
                self.replay.begin_superblock(unit_index);
                self.code_or_replay_superblock(
                    sb,
                    (plan.as_ref(), replay),
                    pictures,
                    inter,
                    (planner_params, light),
                );
                let unit = if row_watch {
                    y >> sb_log2
                } else {
                    (y >> sb_log2) * columns + (x >> sb_log2)
                };
                let row_end = x + (1 << sb_log2) >= self.layer.coded_width;
                let mut verdict = if row_watch && !row_end {
                    Verdict::Continue
                } else {
                    self.end_in_frame_superblock(unit, undoable)
                };
                if let (Verdict::WindBack, Some(mark)) = (verdict, mark.as_ref()) {
                    // Coded again from where it began, at the raised offset,
                    // with the same planned partition: nothing of the first
                    // coding stays (`engine_trial.rs`).
                    self.backend.undo_node_trial(recon);
                    self.undo_engine(mark);
                    if let (Some(control), Some(bits)) =
                        (self.in_frame.as_mut(), self.backend.coded_bits())
                    {
                        control.wound_back(bits);
                    }
                    let pictures = FramePictures {
                        source: coded_source,
                        reference,
                        secondary,
                        recon: &mut *recon,
                    };
                    self.replay.begin_superblock(unit_index);
                    self.code_or_replay_superblock(
                        sb,
                        (plan.as_ref(), replay),
                        pictures,
                        inter,
                        (planner_params, light),
                    );
                    verdict = self.end_in_frame_superblock(unit, false);
                }
                if undoable {
                    self.backend.end_node_trial();
                }
                self.replay.end_superblock();
                if halfway == Some(unit_index) {
                    stopped = Some(StoppedCoding { bits: 0. });
                    break 'rows;
                }
                if let Verdict::Recode(bits) = verdict {
                    stopped = Some(StoppedCoding { bits });
                    break 'rows;
                }
                if row_end {
                    filter.row_coded(&mut self.backend, (coded_source, recon), y);
                }
            }
        }
        if let Some(control) = self.in_frame.as_mut() {
            control.finish();
        }
        if light.is_some() {
            self.frame_decision_params = regular_decision;
            self.backend.use_light_params(false);
        }
        self.frame_light = light;
        if let Some(stopped) = stopped {
            return Err(stopped);
        }
        filter.finish(&mut self.backend, coded_source, recon);
        Ok(self.backend.end_frame())
    }

    /// Inter superblock `sb`'s partition from the transplant log, when
    /// replaying one that holds it in a form this encode can code
    /// (`transplant.rs`).
    fn replayed(&self, sb: &Block) -> Option<Partition> {
        let Some(Transplant::Replay(log)) = &self.transplant else {
            return None;
        };
        log.replay(self.next_index.saturating_sub(1), sb, |node| {
            self.legal_shapes(node)
        })
    }

    /// The key plan of superblock `sb` (`key_plan.rs`); its margins are kept
    /// for the key RD search's gate (`planner.key_rd_margin`).
    fn plan_key_superblock(
        &mut self,
        sb: Block,
        source: &Picture,
        params: &PlannerParams,
        mode: KeyPlanMode,
    ) -> Partition {
        let (partition, margins) = KeyPlanner {
            dsp: &self.dsp,
            backend: &mut self.backend,
            source,
            width: self.layer.coded_width,
            height: self.layer.coded_height,
            params,
            mode,
        }
        .plan(sb);
        self.plan_margins = Some(margins);
        partition
    }

    /// Whether inter frame `index` (analysed against `planned`'s reference)
    /// is a scene cut (`scene.rs`).
    fn is_scene_cut(
        &mut self,
        index: u64,
        planned: &FrameReferences,
        analyzer: Option<&Analyzer>,
    ) -> bool {
        let costs = analyzer
            .and_then(Analyzer::analysis)
            .and_then(FrameCosts::of);
        match (self.scene.as_mut(), costs) {
            (Some(scene), Some(costs)) => scene.is_cut(
                costs,
                planned.reference.distance,
                index - self.layer.last_key_index,
            ),
            _ => false,
        }
    }

    /// Frame `index`'s scheduled type and what the long-term reference
    /// policy does to it (`ltr.rs`): a loss without a usable LTR forces a
    /// key frame.
    fn ltr_plan(&mut self, index: u64) -> (FrameType, LtrAction) {
        let scheduled = self.frame_type(index);
        let base = self.structure.peek(index, false).position.layer == 0;
        match (self.ltr.as_ref(), scheduled) {
            (Some(ltr), FrameType::Inter) => match ltr.action(index, base) {
                LtrAction::Key => (FrameType::Key, LtrAction::None),
                action => (FrameType::Inter, action),
            },
            _ => (scheduled, LtrAction::None),
        }
    }

    /// With `refs.second_hold_rearm`: an HQ frame's coded luma error, for
    /// the held reference to follow a still scene's refinement.
    fn observe_hq_quality(
        &mut self,
        index: u64,
        key: bool,
        references: &FrameReferences,
        (source, recon): (&Picture, &Picture),
    ) {
        if !self
            .layer
            .second
            .as_ref()
            .is_some_and(SecondReference::rearms)
            || !(key || self.is_high_quality(index, references.position))
        {
            return;
        }
        let size = (self.layer.width, self.layer.height);
        let sse = self
            .dsp
            .sse(&visible_luma(source, size), &visible_luma(recon, size));
        let error = sse as f64 / (size.0 * size.1) as f64;
        if let Some(second) = self.layer.second.as_mut() {
            second.hq_coded(references, error);
        }
    }

    /// Start counting the coding of a frame's use of the second reference
    /// (`refs.second_hold_min_share`; again when the frame is re-coded).
    fn begin_second_usage(&mut self) {
        if let Some(second) = self.layer.second.as_mut() {
            second.begin_usage();
        }
    }

    /// `references` of frame `index` (a key frame if `key`, at the cadence
    /// strength `depth` if known) with the second reference, when it is on
    /// (`second_reference.rs`).
    /// The block-quantizer offset the frame realised, in QP units, under rate
    /// control: block AQ's offsets weighted as the rate model reads them, or the
    /// in-frame steering's by area (`None` without rate control or offsets).
    fn realised_block_offset(&self) -> Option<f64> {
        let controller = self.layer.rate_control.as_ref()?;
        if self.repeating {
            return None;
        }
        if let Some(aq) = self
            .layer
            .aq
            .as_ref()
            .filter(|aq| aq.active() && !self.still.without_offsets)
        {
            let offsets = self.block_offsets.iter().copied();
            Some(controller.effective_block_offset(aq.total_weight(), offsets))
        } else if !self.in_frame_offsets.is_empty() {
            // Steered without block AQ: the offsets are weighted by area.
            let area = (self.layer.coded_width * self.layer.coded_height) as f64;
            let offsets = self.in_frame_offsets.iter().copied();
            Some(controller.effective_block_offset(area, offsets))
        } else {
            None
        }
    }

    pub(super) fn with_second(
        &self,
        index: u64,
        references: FrameReferences,
        (key, depth): (bool, Option<f64>),
    ) -> FrameReferences {
        match self.layer.second.as_ref() {
            Some(second) => {
                let high_quality = key || self.is_high_quality(index, references.position);
                let applied = second.apply(index, high_quality, references);
                second.planned(applied, high_quality, depth)
            }
            None => references,
        }
    }

    /// The QP cadence's strength (0..1) on the frame `analysis` describes:
    /// how much finer than its neighbours a high-quality frame is coded
    /// here, the depth the unified reference plan reads (`TierPlan`).
    pub(super) fn cadence_depth(
        &self,
        index: u64,
        analysis: &FrameAnalysis,
        references: &FrameReferences,
    ) -> f64 {
        let motion = analysis
            .motion
            .as_ref()
            .and_then(|m| cadence_motion_hint(m, references.reference.distance, self.layer.width));
        let own = self.own_cadence_strength(f64::from(analysis.pre.static_fraction), motion);
        self.inherited_depth(index, motion)
            .map_or(own, |depth| own.max(depth))
    }

    /// The cadence's own strength for a frame's still-block share and
    /// motion: at fixed QP under camera motion it follows the scene
    /// (`MovingCamera`), whatever the fixed-QP profile's scaling.
    fn own_cadence_strength(&self, static_fraction: f64, motion: Option<MotionHint>) -> f64 {
        let cadence = &self.layer.cadence;
        if self.layer.rate_control.is_none() && self.moving_camera.cadence_follows_scene() {
            cadence.scene_strength(static_fraction, motion)
        } else {
            cadence.strength(static_fraction, motion)
        }
    }

    /// Feed the frame's content features to the inheritance's depth model
    /// (`structure.depth_model`): still-block share, camera motion, the share of
    /// dark 8x8 cells and mean luma.
    fn observe_depth_model_features(
        &mut self,
        analyzer: Option<&Analyzer>,
        planned: &FrameReferences,
    ) {
        let width = self.layer.width;
        let Some(inheritance) = self
            .layer
            .inheritance
            .as_mut()
            .filter(|i| i.uses_depth_model())
        else {
            return;
        };
        let Some(analysis) = analyzer.and_then(Analyzer::analysis) else {
            return;
        };
        let camera_motion = analysis
            .motion
            .as_ref()
            .and_then(|m| cadence_motion_hint(m, planned.reference.distance, width))
            .map_or(0.0, |hint| hint.camera_motion);
        let pre = &analysis.pre;
        let sampled = pre.sampled_count();
        let dark_share = if sampled == 0 {
            0.0
        } else {
            pre.sampled_blocks()
                .filter(|cell| cell.mean() < DARK_CELL_MEAN)
                .count() as f64
                / sampled as f64
        };
        inheritance.observe_frame_features(
            f64::from(analysis.pre.static_fraction),
            camera_motion,
            dark_share,
            f64::from(analysis.pre.mean_luma),
        );
    }

    /// The least cadence strength the measured inheritance asks for
    /// (`structure.inherited_depth`), under rate control only: at a fixed
    /// quantizer the tiers never follow content.
    fn inherited_depth(&self, index: u64, motion: Option<MotionHint>) -> Option<f64> {
        let rc = self.layer.rate_control.as_ref()?;
        let inheritance = self.layer.inheritance.as_ref()?;
        let fsk = index.saturating_sub(self.layer.last_key_index);
        let pixels = (self.layer.width * self.layer.height).max(1) as f64;
        let ctx = crate::inheritance::DepthContext {
            key_period: self.key_period(),
            frames_since_key: fsk,
            in_startup: self.layer.cadence.in_startup(fsk),
            bpp: rc.inter_frame_budget() / pixels,
            camera_motion: motion.map(|m| m.camera_motion),
        };
        inheritance.depth_for(ctx)
    }

    /// The layer propagation term's view of frame `index`
    /// (`layer_propagation.rs`): its layer and the room above it, the
    /// ladder's top-layer offset on a layered frame; on a flat one 0 for a
    /// cadence base frame (1 otherwise) and the cadence's base-to-leaf span
    /// at the frame's strength `depth`, under rate control only. At a fixed
    /// quantizer the flat form's offsets only coarsen blocks, with nothing
    /// to spend the saved bits on: fixed-QP A/B (draw fixedqp-2026-11-21,
    /// 24 clips) J +1.3 % AV2 Default, +1.0 % VP9 Fast, +0.6 % HEVC Default,
    /// +0.5 % VVC Default, +0.2 % AV1 Fast, against CBR probe gains
    /// (docs/handoff/temporal-lambda.md).
    fn propagation_role(
        &self,
        index: u64,
        references: &FrameReferences,
        depth: Option<f64>,
    ) -> (u8, f64) {
        let position = references.position;
        if !position.is_flat() {
            let ladder = if self.layer.rate_control.is_some() {
                self.layer.rate_control_ladder
            } else {
                self.layer.ladder
            };
            return (position.layer, ladder.top_offset(position));
        }
        let layer = u8::from(!self.is_high_quality(index, position));
        let strength = depth.unwrap_or(0.);
        let span = self
            .layer
            .rate_control
            .as_ref()
            .map_or(0., |controller| controller.cadence_span(index, strength));
        (layer, span)
    }

    /// Whether inter frame `index` is coded finer than its neighbours: a
    /// base-layer frame of a layered structure, or a base frame of the QP
    /// cadence (`qp_cadence.rs`) in a flat one.
    fn is_high_quality(&self, index: u64, position: LayerPosition) -> bool {
        if position.layers > 1 {
            position.layer == 0
        } else {
            self.layer
                .cadence
                .role(index.saturating_sub(self.layer.last_key_index))
                == CadenceRole::Base
        }
    }

    /// `references` changed by the LTR policy's `action` for frame `index`.
    fn with_ltr(
        &self,
        action: LtrAction,
        index: u64,
        references: FrameReferences,
    ) -> FrameReferences {
        match self.ltr.as_ref() {
            Some(ltr) => ltr.apply(action, index, references),
            None => references,
        }
    }

    /// Whether the next input, written into the analyzer's buffer, is held
    /// (`hold.rs`). Never the first frame, a requested key frame or a loss
    /// recovery, which the receiver needs.
    fn hold_due(&mut self) -> bool {
        let waiting = self.force_keyframe
            || self
                .ltr
                .as_ref()
                .is_some_and(LongTermReference::recovery_pending);
        if self.hold.is_none() || waiting || self.next_index == 0 {
            return false;
        }
        let planned = self.structure.peek(self.next_index, false);
        let link = planned.link();
        let steps = (
            self.reuse_sample_step(),
            self.sample_step(self.layer.last_quantizer),
        );
        let mut analyzer = self.layer.analyzer.take();
        if let Some(a) = analyzer.as_mut() {
            // The search settings of the frame's expected role, so its
            // pre-analysis builds the half-resolution level only when its
            // search will read it (`Analyzer::pre_analyze_next`); the frame's
            // own analysis applies its final role.
            self.apply_search_role(a, self.next_index, &planned, false);
        }
        self.layer.analyzer = analyzer;
        let (Some(hold), Some(analyzer)) = (self.hold.as_mut(), self.layer.analyzer.as_mut())
        else {
            return false;
        };
        if analyzer.analysis().is_none() {
            return false;
        }
        // The frame's analysis reuses this pre-analysis if it is coded.
        analyzer.pre_analyze_next(link);
        let referenced = analyzer.references_last(link);
        let repeat = match (analyzer.next_pre(), analyzer.analysis()) {
            (Some(next), Some(last)) => {
                let last = LastCoded {
                    pre: &last.pre,
                    referenced,
                };
                hold.repeats(next, last, steps)
            }
            _ => false,
        };
        let fullness = self
            .layer
            .rate_control
            .as_ref()
            .map(|rc| rc.stats().buffer_fullness);
        let held = hold.holds(repeat);
        held && !hold.refine_instead(fullness)
    }

    /// Hold the last picture instead of coding a frame: only time passes,
    /// which rate control accounts as an interval without bits.
    fn hold_frame(&mut self, timestamp_us: Option<i64>) -> EncodedFrame {
        let time = self.timeline.next(timestamp_us);
        if let Some(controller) = self.layer.rate_control.as_mut() {
            controller.set_frame_interval(time.interval);
            controller.hold_frame();
        }
        EncodedFrame {
            data: Vec::new(),
            metadata: FrameMetadata {
                index: self.next_index,
                frame_type: FrameType::Inter,
                temporal_layer: 0,
                timestamp_us: time.timestamp_us,
                dropped: false,
                held: true,
                quantizer: 0,
                references: ReferencedFrames::NONE,
            },
            layers: Vec::new(),
        }
    }

    /// Whether rate control drops the next frame (see
    /// [`RateControlConfig::frame_drop`]). Key frames, periodic or
    /// requested, are never dropped, nor are frames other frames reference.
    fn drop_due(&self, index: u64) -> bool {
        let inter = self.backend.supports_inter()
            && !self.force_keyframe
            && !self.periodic_key(index)
            && !self.ltr.as_ref().is_some_and(|l| l.protects(index));
        let protected = self.structure.protected_after_next();
        inter
            && self.structure.next_is_droppable()
            && self
                .layer
                .rate_control
                .as_ref()
                .is_some_and(|rc| rc.should_drop(protected))
    }

    /// Skip frame `index`: nothing is coded and no reference, analysis or
    /// backend state changes. A flat chain's next frame takes the same
    /// index (frame numbers and POCs stay contiguous); in a layered
    /// structure the dropped top-layer frame keeps its place, so the
    /// pattern continues unchanged.
    fn drop_frame(&mut self, index: u64, time: FrameTime) -> EncodedFrame {
        if let Some(controller) = self.layer.rate_control.as_mut() {
            controller.drop_frame();
        }
        // A layered mini-GOP keeps the dropped frame's place; a flat chain
        // gives its index to the next frame.
        let layer = match self.structure.drop_next() {
            Some(layer) => {
                self.next_index += 1;
                layer
            }
            None => 0,
        };
        EncodedFrame {
            data: Vec::new(),
            metadata: FrameMetadata {
                index,
                frame_type: FrameType::Inter,
                temporal_layer: layer,
                timestamp_us: time.timestamp_us,
                dropped: true,
                held: false,
                quantizer: 0,
                references: ReferencedFrames::NONE,
            },
            layers: Vec::new(),
        }
    }

    /// Code leaf `node` of a repeat frame as the backend's skip at the zero
    /// vector ([`StaticSkipTest::repeat`]), unless the backend declines.
    fn code_repeat_leaf(
        &mut self,
        node: &Block,
        (source, reference): (&Picture, &Picture),
        recon: &mut Picture,
    ) -> bool {
        let repeat = StaticSkipTest {
            repeat: true,
            ..StaticSkipTest::default()
        };
        let accepted = self
            .backend
            .try_static_skip(node, source, reference, recon, repeat);
        if accepted {
            self.code_static_skip(node, Mv::ZERO, (source, reference), recon);
        }
        accepted
    }
}

/// The pictures one frame's partition walk reads and writes.
struct FramePictures<'a> {
    /// The coded source (padded to the coded size if needed).
    source: &'a Picture,
    /// The reconstruction of this frame's reference slot (unused on key
    /// frames).
    reference: &'a Picture,
    /// The reconstruction of the secondary reference slot, on inter frames
    /// that have one ([`FrameReferences::secondary`]).
    secondary: Option<&'a Picture>,
    /// The reconstruction being written.
    recon: &'a mut Picture,
}

impl FramePictures<'_> {
    /// The same pictures for one call, the reconstruction reborrowed.
    fn reborrow(&mut self) -> FramePictures<'_> {
        FramePictures {
            source: self.source,
            reference: self.reference,
            secondary: self.secondary,
            recon: &mut *self.recon,
        }
    }
}

fn on_reuse_chain(key: bool, references: &FrameReferences) -> bool {
    key || references.position.layer == 0
}

/// The camera's displacement against the frame's reference (luma samples):
/// the global motion fit's translation plus its zoom at the picture edge.
fn camera_displacement(motion: &MotionAnalysis, width: usize) -> f32 {
    let global = &motion.global;
    global.tx.hypot(global.ty) + global.zoom.abs() * width as f32 / 2.0
}

/// What the adaptive temporal structure reads from one frame's motion:
/// camera motion per frame (global translation plus zoom at the picture
/// edge, over the reference distance), for distance-1 frames the
/// compensable share of the frame difference, the static-block fraction
/// and the motion-compensated residual, and from the frame's analysis (`frame`, when there is one) the
/// still-block fraction and whether the input repeats the previous one.
fn motion_signal(
    motion: &MotionAnalysis,
    frame: Option<&FrameAnalysis>,
    distance: u32,
    width: usize,
) -> MotionSignal {
    let adjacent = distance == 1;
    MotionSignal {
        camera_motion: camera_displacement(motion, width) / distance.max(1) as f32,
        compensable: adjacent.then(|| motion.compensable_share()),
        still_fraction: frame.map_or(0.0, |f| f.still.fraction),
        repeat: frame.and_then(|f| f.repeat),
        static_fraction: frame.filter(|_| adjacent).map(|f| f.pre.static_fraction),
        residual: adjacent.then(|| motion.residual_per_sample()),
    }
}

/// The motion the QP cadence's motion gate reads, when the frame was
/// analysed against its immediate predecessor (the compensable share is
/// not comparable over longer distances).
fn cadence_motion_hint(motion: &MotionAnalysis, distance: u32, width: usize) -> Option<MotionHint> {
    let signal = motion_signal(motion, None, distance, width);
    signal.compensable.map(|compensable| MotionHint {
        camera_motion: f64::from(signal.camera_motion),
        compensable: f64::from(compensable),
    })
}

/// The padding buffers of pictures of `config`'s size coded at
/// `(coded_width, coded_height)`; `None` when the two are equal.
fn padding_buffers(
    config: &EncoderConfig,
    (coded_width, coded_height): (usize, usize),
) -> nc_common::Result<Option<Padding>> {
    if (coded_width, coded_height) == (config.width, config.height) {
        return Ok(None);
    }
    Ok(Some(Padding {
        source: None,
        visible_recon: OnceCell::new(),
        spare_recon: RefCell::new(Some(Picture::new(config.width, config.height, 0)?)),
    }))
}

/// The top-left `width` x `height` luma of `picture` (its visible area).
fn visible_luma(picture: &Picture, (width, height): (usize, usize)) -> PlaneView<'_> {
    picture
        .plane(PlaneIndex::Y)
        .region(0, 0, width, height)
        .expect("the visible area lies inside the picture")
}

/// The motion search's band evidence (`threshold_control.rs`, `adapt.motion`):
/// each superblock that searched past its one-position exit is a run when the
/// zero-vector SAD per sample the gates judged was just above that exit, and a
/// win when its best 64x64 prediction saves at least [`MOTION_WIN_SHARE`] of
/// the zero vector's SAD, which the exit would have kept. The exit is the one
/// the superblock was judged against ([`SbStats::one_position_gate`]): with
/// the zero-gate shifts (H.264, HEVC, VVC) it differs per superblock from the
/// configured one.
///
/// [`SbStats::one_position_gate`]: nc_analysis::motion::SbStats::one_position_gate
fn record_motion_evidence(motion: &MotionAnalysis, evidence: &mut FrameEvidence) {
    for stats in motion.sb.cells() {
        if matches!(stats.search, SbSearch::Static | SbSearch::OnePosition) {
            continue;
        }
        let zero = stats.zz_sad as f32;
        let best = stats.me_dist[ME_DIST_64X64] as f32;
        evidence.record_above(
            Tool::Motion,
            stats.gated_per_pixel,
            stats.one_position_gate,
            best < zero * (1.0 - MOTION_WIN_SHARE),
        );
    }
}

/// Depth removal's band evidence (`threshold_control.rs`, `adapt.depth`):
/// a superblock just above removal's thresholds is a run, and a win when
/// `partition` still plans it below 32x32.
fn record_depth_evidence<B: CodecBackend>(
    planner: &Planner<'_, B>,
    sb: &Block,
    partition: &Partition,
    evidence: &mut FrameEvidence,
) {
    if !evidence.gathers(Tool::Depth) {
        return;
    }
    if let Some(margin) = planner.depth_removal_margin(sb) {
        let small = partition.smallest_side_log2(sb.log2_size()) < DEPTH_REMOVAL_LOG2;
        evidence.record_above(Tool::Depth, margin, DEPTH_MARGIN_THRESHOLD, small);
    }
}

/// Depth removal keeps nothing below 32x32 (log2 5).
const DEPTH_REMOVAL_LOG2: u8 = 5;
/// Depth removal's margin at its thresholds ([`Planner::depth_removal_margin`]
/// is the improvements over them: removal fires below 1).
const DEPTH_MARGIN_THRESHOLD: f32 = 1.0;

/// The share of the zero vector's SAD a searched superblock's best 64x64
/// prediction must save to count as the search changing its prediction.
const MOTION_WIN_SHARE: f32 = 0.125;
/// Index of the 64x64 sum in [`nc_analysis::motion::SbStats::me_dist`].
const ME_DIST_64X64: usize = 3;

/// Whether a coding may stop part-way ([`Encoder::code_picture`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopRule {
    /// It codes the whole picture.
    Never,
    /// In-frame rate control may stop it (`rate.recode_early`).
    InFrame,
    /// It stops after half its superblock rows (`debug.stop_identity`).
    Halfway,
}

/// A coding in-frame rate control stopped part-way (`rate.recode_early`):
/// the frame is re-coded as if it had taken `bits`.
#[derive(Debug, Clone, Copy)]
struct StoppedCoding {
    bits: f64,
}

/// Per-frame inputs to the inter-frame block decision.
#[derive(Debug, Clone, Copy)]
struct FrameInputs<'a> {
    /// Motion search against the reference's source frame (`None` without
    /// an analyzer or on the first frame).
    motion: Option<&'a MotionAnalysis>,
    /// Pre-analysis (static map) against the reference's source frame;
    /// `None` on the first frame or without an analyzer.
    pre: Option<&'a PreAnalysis>,
    /// Reliably static blocks (`nc_analysis::still`); `None` as `pre`.
    still: Option<&'a StillMap>,
    /// The secondary reference's distance over the primary's, when the
    /// frame has one: motion measured against the primary is scaled by it
    /// to seed the secondary's search.
    secondary_ratio: Option<f32>,
}

/// Copy `src` into the larger `dst`, filling the extra columns and rows by
/// repeating the last visible sample (what the padded area should look like
/// to keep its residual small; it is cropped away after decoding).
fn copy_padded(src: &Picture, dst: &mut Picture) {
    for index in PlaneIndex::ALL {
        let from = src.plane(index).view();
        let mut to = dst.plane_mut(index).view_mut();
        let (w, h) = (from.width(), from.height());
        for y in 0..to.height() {
            let row = from.row(y.min(h - 1));
            let out = to.row_mut(y);
            out[..w].copy_from_slice(row);
            let last = row[w - 1];
            out[w..].fill(last);
        }
    }
}

/// Copy the top-left (visible) part of `src` into the smaller `dst`.
fn copy_visible(dsp: &Dsp, src: &Picture, dst: &mut Picture) {
    for index in PlaneIndex::ALL {
        let from = src.plane(index).view();
        let mut to = dst.plane_mut(index).view_mut();
        dsp.copy_plane(&from, &mut to);
    }
}

/// Bits of a coded unit.
fn bit_count(data: &[u8]) -> u64 {
    (data.len() as u64).saturating_mul(8)
}
