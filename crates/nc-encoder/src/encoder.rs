//! The frame loop: drives a [`CodecBackend`] over every frame and block.
//!
//! Per frame: choose the frame type (a key frame every `intra_period`
//! frames, inter frames in between when the backend supports them) and its
//! place in the temporal structure (`structure.rs`: which reference slot it
//! predicts from, which slots it refreshes), run source analysis (motion
//! search against the reference's *source* frame), walk the partition,
//! decide each leaf's mode, and keep the reconstruction in the slots it
//! refreshes.

use nc_analysis::preanalysis::PreAnalysis;
use nc_analysis::still::StillMap;
use nc_analysis::{Analyzer, MotionAnalysis, NoTimer};
use nc_common::{Picture, PlaneIndex};
use nc_dsp::Dsp;

use crate::aq::BlockAq;
use crate::backend::{CodecBackend, FrameType};
use crate::config::{EncoderConfig, FrameRate};
use crate::decision::DecisionScratch;
use crate::depth_context::DepthContext;
use crate::effort_class::{LightOverlay, LightParams};
use crate::encoder_info::EncoderInfo;
use crate::feedback::{LossFeedback, ReferencedFrames};
use crate::filter_effort::FilterEffort;
use crate::filter_outcome::FilterOutcomeStats;
use crate::frame_role::{EffortOverlay, FrameRole};
use crate::hold::FrameHold;
use crate::in_frame_rate::InFrameRate;
use crate::inheritance::Inheritance;
use crate::key_clock::KeyClock;
use crate::key_oracle::with_key_map;
use crate::labels::Labeller;
use crate::layer_propagation::{LayerFrame, Period};
use crate::ltr::{LongTermReference, LtrAction};
use crate::moving_camera::MovingCamera;
use crate::noise_skip::{NoiseMap, camera_is_still};
use crate::params::{AnalysisParams, DecisionParams, EffortParams, FilterParams, PlannerParams};
use crate::partition_plan::NodeMargins;
use crate::psy::ActivityMap;
use crate::psy_rd::{PsyParams, PsyRd, SourceEnergies};
use crate::qp_cadence::{LayerLadder, QpCadence};
use crate::random_decisions::RandomDecisions;
use crate::rate_control::{ForcedQuantizer, LayerShare, RateController};
use crate::references::ReferencePool;
use crate::refresh::{RefreshSweep, RefreshWindow};
use crate::resolution::ResolutionPolicy;
use crate::resolution_evidence::HalfSizeProbe;
use crate::reuse::{ReuseFrame, ReuseTerm};
use crate::scene::SceneDetector;
use crate::second_reference::SecondReference;
use crate::source_scale::SourceScaler;
use crate::split_override::SplitOverride;
use crate::startup_lookahead::{StartupLookahead, startup_scene_profile};
use crate::still_plan::StillPlan;
use crate::structure::TemporalStructure;
use crate::threshold_control::ThresholdControl;
use crate::timeline::{FrameTime, Timeline};
use crate::transplant::Transplant;
use decision_replay::{Coding, DecisionReplay};
use leaf_rd::LeafSearch;
use rd_split::LeafTally;

mod block_plan;
mod block_walk;
mod construct;
mod controls;
#[path = "decision_replay.rs"]
mod decision_replay;
#[path = "engine_trial.rs"]
mod engine_trial;
mod frame_end;
mod frame_schedule;
mod frame_tools;
mod held_frames;
mod inter_leaf;
mod label_coding;
#[path = "leaf_rd.rs"]
mod leaf_rd;
mod picture_coding;
mod rate_plan;
#[path = "rd_split.rs"]
mod rd_split;
mod receiver_reports;
mod reconfigure;
mod reference_choice;
mod search_seeds;
#[path = "spatial_encode.rs"]
mod spatial_encode;
mod staging;
mod static_skip;
use block_plan::on_reuse_chain;
use frame_schedule::{cadence_motion_hint, motion_signal};
use picture_coding::bit_count;
/// The partition planner seeds its searches the way coding does.
pub(crate) use search_seeds::{MAX_TILING_SQUARES, search_vector, search_vectors};
use staging::{Padding, analyzed_frame, coded_source};

pub use construct::validate_params;
use spatial_encode::SpatialSession;
pub use spatial_encode::{LayerFrameMetadata, SpatialReferenceStats};

/// Border kept around reconstructions. Prediction clamps reference
/// coordinates itself, so this only needs to cover the codecs' own
/// interpolation reach when they read borders directly.
const RECON_BORDER: usize = 64;
/// 4:2:0 chroma subsampling: visible sizes must be multiples of this.
const CHROMA_SUBSAMPLING: usize = 2;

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

impl<B: CodecBackend> Encoder<B> {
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
