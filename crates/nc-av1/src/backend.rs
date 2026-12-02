//! The AV1 [`CodecBackend`]: key frames of DC-predicted blocks, and inter
//! frames predicted from the previous frame.
//!
//! Per frame: one temporal unit = temporal delimiter + (key frames only)
//! sequence header + `OBU_FRAME` (frame header + one tile). Per block, the
//! syntax of AV1 §5.11.5 (`decode_block`) with every optional tool off:
//!
//! - key frames (`intra_frame_mode_info`): `skip`, `intra_frame_y_mode`,
//!   `uv_mode`;
//! - inter frames (`inter_frame_mode_info`): `skip`, `is_inter`, then for
//!   inter blocks the reference (`LAST_FRAME`), the inter mode
//!   (`NEARESTMV` / `NEARMV` / `GLOBALMV` / `NEWMV`), `drl_mode` and the
//!   vector difference; for intra blocks `y_mode` and `uv_mode`;
//!
//! then the residual of Y, U, V (one transform block each:
//! `TX_MODE_LARGEST`, square blocks ≤ 16x16).

use crate::cdef::CdefStrengthSets;
use crate::cdef_map::CdefScratch;
use crate::cdf::CdfContext;
use crate::coeff::PlaneType;
use crate::coeff::trellis::TrellisQuantizer;
use crate::grain::{GrainParams, GrainState};
use crate::intra::{LumaIntra, MAX_ANGLE_DELTA};
use crate::loopfilter::{self, LoopFilterParams};
use crate::modeinfo::{Av1Mv, MI_LOG2};
use crate::mvref::MvStack;
use crate::obu::{FrameIdLengths, FrameIds, FrameKind};
use crate::quant::QuantSteps;
use crate::range_coder::SymbolWriter;
use crate::reference_store::ReferenceStore;
use crate::superres::{SUPERRES_DENOM_MAX, SUPERRES_NUM, Superres, downscaled_width};
use crate::tables::{INTRA_MODES, coeff_cdf_q_ctx};
use crate::transform::ForwardPolicy;
use crate::tx_type::IntraLumaTypes;
use delta_q::DeltaQ;
use leaf_choices::LeafChoiceSlots;
use loop_filters::{CdefFrameChoice, CdefPass, RestorationState};
use luma_tx::LumaLeaf;
use nc_common::PlaneIndex;
use nc_dsp::av1_mc::filter::Av1Filter;
use nc_dsp::{Av1TxType, CdefSource, Dsp};
use prediction::CachedLuma;
use references::{BackendSpatial, LayerGrids};
use residual::PlaneResidual;
use segments::SegmentCoding;
use std::rc::Rc;
use stress::RandomSyntax;

use nc_encoder::{
    Block, CodecBackend, ConfigError, EncoderConfig, FilterEffort, FrameReferences, GateParams,
    IntraStage, LevelRateModel, MAX_REFERENCE_SLOTS, Mv, ReferenceChoice, RefreshWindow,
    SearchEvidence, TrellisSettings, WorkGate, ZeroLimits,
};

mod block_coding;
mod codec_backend;
mod delta_q;
mod final_cost;
mod interp_filter;
mod intra_search;
mod key_chroma;
mod leaf_choices;
mod local_warp;
mod loop_filters;
mod luma_tx;
mod mode_syntax;
mod node_trial;
mod p_intra;
mod prediction;
mod quantizer;
mod references;
mod residual;
mod segments;
mod stress;

/// How [`Av1Backend::residual_cost`] prices a block's coefficients.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoefficientRate {
    /// The coefficient syntax's bits under the current CDFs.
    Coded,
    /// [`KEY_LEVEL_RATE`]'s estimate from the level statistics: no
    /// coefficient walk.
    Modelled,
}

/// Luma coefficient bits of key-frame intra blocks from their level
/// statistics, for the speed rungs' key mode ranking
/// (`av1.keyframe_model_candidates`). Least-squares fit (2026-11-19) of the
/// coded bits of every luma mode of every final-coding block, AV1 Faster key
/// frames of six TRAIN clips at qindex 150 / 195 / 235 (1.4 M transform
/// blocks): relative mean absolute error 7.0 % (8x8), 7.0 % (16x16), 7.5 %
/// (32x32), 7.1 % (64x64); the 4x4 row repeats 8x8's (no 4x4 key leaves in
/// the fit). Ranking by this model's RD cost leaves 25 % of DC-only's
/// RD-cost loss against the full transform-costed search on six VAL clips,
/// against 70 % for prediction SATD (`work/av2-pareto/dump/analyze.py`).
const KEY_LEVEL_RATE: LevelRateModel = LevelRateModel::new([
    [0.30, 3.27, 3.45, -3.72],
    [0.30, 3.27, 3.45, -3.72],
    [0.25, 3.80, 3.97, -7.30],
    [0.21, 4.12, 6.60, -21.72],
    [0.15, 4.12, 10.03, -34.61],
]);

/// 64x64 superblocks (`use_128x128_superblock = 0`).
const SUPERBLOCK_LOG2: u8 = 6;
/// Luma samples AV1 in-loop filtering spreads a sample's influence (see
/// `CodecBackend::loop_filter_reach` below).
const AV1_LOOP_FILTER_REACH: usize = 16;
/// Chroma-from-luma mode in the `CfL`-enabled UV alphabet.
const UV_CFL_PRED: usize = 13;
/// Smallest leaf block. 4:2:0 chroma of an 8x8 block is 4x4, the smallest
/// AV1 transform; smaller luma blocks would need chroma merged across blocks.
const MIN_BLOCK_LOG2: u8 = 3;
/// Largest leaf block: a whole 64x64 superblock (64x64 transform, of which
/// the top-left 32x32 coefficients are coded).
const MAX_BLOCK_LOG2: u8 = 6;
/// Largest leaf whose transform codes every frequency: a 64-point transform
/// codes only its 32 lowest (AV1 §5.11.39, coefficients at
/// `Adjusted_Tx_Size`), so the planner confirms larger static leaves
/// (`CodecBackend::full_spectrum_log2`).
const FULL_SPECTRUM_LOG2: u8 = 5;
/// Range of `base_q_idx`; 0 would make frames lossless (a different tool set).
const QINDEX_MIN: u32 = 1;
const QINDEX_MAX: u32 = 255;
/// AV1's rate model: the shared qindex calibration, plus the start-up
/// lookahead's first-key cap (`rate.first_key_lookahead`) of 0.3 buffers
/// under camera motion. `J_real` TRAIN, 150 f, vs off: -0.5% (pan -1.9%,
/// bodycam -0.9%, lowlight -0.8%, texture +0.5%, worst-1% Y -1.2%; crowd
/// and static byte-identical, no guard tripped).
///
/// QP cadence 1.4x the engine's, re-tuned once MS-SSIM was scored on every
/// frame instead of every 4th (mostly base frames). `J_real` (k 0.1) vs 1:
/// TRAIN -1.5%, VAL -0.8%; 1.8 WORSE (worst-1% +6..+9%), 0.5 WORSE (+3%).
/// AV1 Fast TRAIN -1.4% / VAL -0.4%, AV1 Faster -0.2% / -0.7% (k 0.6).
/// Pool L3 (79 clips, native 10-30 fps): J -0.81% [-1.24, -0.39]. The 10 fps
/// clips are neutral (+0.3%), so the held-out 10 fps bodycam loss (+7.6%) is
/// that clip's alone; a cadence shortened to keep its duration at low frame
/// rates did worse there (H.264 10 fps +0.5%). The periodic-key pulse rises
/// +0.29 dB (guard 0.25; a 15 fps lowlight clip +0.8 dB).
const RATE_MODEL: nc_encoder::RateModel = nc_encoder::RateModel {
    // The first key's prior (2026-11-30): 0.03 x the first key's median spend of its plan,
    // 0.93 at R2's 12-frame cap (30 history clips x 4 CBR rates, medium), so it spends
    // about all of it (docs/analysis/key-size-regression-2026-11-30.md section 6).
    first_key_bits_per_pixel: 0.028,
    cadence_scale: 1.4,
    first_key_lookahead: 0.3,
    first_key: Some(nc_encoder::first_key_model::FirstKeyCalibration {
        weights: [
            0.635_606, 0.940_353, 0.14836, 0.841_426, 0.142_821, -1.421_371, 0.475_305, 0.402_741,
            0.694_098,
        ],
        fast_bias: 0.135_586,
    }),
    ..nc_encoder::RateModel::AC_LOOKUP_QINDEX
};
/// Engine vectors are in quarter samples, AV1's in eighths.
const AV1_MV_PER_ENGINE_MV: i32 = 2;
/// log2 of the eighths in a whole sample of an AV1 vector.
const MV_EIGHTHS_LOG2: u32 = 3;
/// Highest list position NEARMV can name (`RefMvIdx` 1 + two `drl_mode` bits).
const MAX_NEAR_INDEX: usize = 3;
const AC_Q_PER_SAMPLE_STEP: f32 = 8.0;
/// Smallest block side the shared zero-residual test takes (its 8x8
/// sub-blocks; `nc_encoder::residual_quantises_to_zero`).
const ZERO_TEST_MIN_SIDE: usize = 8;

/// `limits` raised to an RMS error of `samples` per sample for an
/// `n`-square block: orthonormal coefficients of that size are a block mean
/// of `samples` (DC `samples · n`) and an 8x8 sub-block texture of that RMS
/// (`samples · 8`).
fn floored_zero_limits(limits: ZeroLimits, n: usize, samples: f32) -> ZeroLimits {
    ZeroLimits {
        dc: limits.dc.max(samples * n as f32),
        ac: limits.ac.max(samples * ZERO_TEST_MIN_SIDE as f32),
    }
}
/// One whole quantiser step in the 1/128-step rounding offsets.
const ROUNDING_Q7_ONE: f32 = 128.0;
/// Per-mille representation keeps the default key-step scale exactly equal
/// to the original f64 0.24 when converting the registered f32 parameter.
const KEY_STEP_SCALE_DENOMINATOR: f64 = 1000.0;
/// Range of a coded `delta_q` value (AV1 §5.9.13: `su(1+6)`).
const DELTA_Q_MIN: i32 = -64;
const DELTA_Q_MAX: i32 = 63;
/// `angle_delta_y` symbols: deltas −3..=3.
const ANGLE_DELTA_SYMBOLS: usize = 2 * MAX_ANGLE_DELTA as usize + 1;

/// The reference list of the block currently being decided and coded.
#[derive(Debug, Clone, Copy)]
struct CurrentBlock {
    /// The whole block, not only its corner: a split parent and its first
    /// child share (x, y), and the list depends on the size (§7.10.2).
    block: Block,
    secondary_ref: bool,
    stack: MvStack,
    /// Candidate-independent inter syntax cost, before any block CDF updates.
    /// Caching saves 0.22% P instructions on two legal TRAIN points, exact streams.
    inter_base_bits: f32,
    /// Cached total bits (`inter_base_bits + mode_bits`) for zero-delta modes.
    nearest_total: f32,
    global_total: f32,
    near_total: [f32; MAX_NEAR_INDEX],
    /// Cached `new_mv(0) + drl(0)` bits for `InterMode::New(0)` (added to
    /// `mv.bits` before adding `inter_base_bits` to preserve exact f32 order).
    new0_mode_bits: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuantizerMode {
    Fixed,
    RateControlled,
}

/// The area coded for a `width` x `height` frame: whole 8x8 luma units, as
/// the mode-info grid covers (§7.21). Headers carry the true frame size;
/// decoders output only that.
pub(crate) fn coded_picture_size(width: usize, height: usize) -> (usize, usize) {
    (width.next_multiple_of(8), height.next_multiple_of(8))
}

/// The settings a backend reads per block, swapped between light and
/// regular superblocks (`nc_encoder` `effort_class.rs`).
#[derive(Debug, Clone, Copy)]
struct BlockSettings {
    params: Av1Params,
    trellis: Option<TrellisSettings>,
    gates: GateParams,
}

/// The per-block settings the backend is not coding with: the light ones
/// while it codes a regular superblock, the regular ones while it codes a
/// light one.
#[derive(Debug, Clone, Copy)]
struct Alternate {
    settings: BlockSettings,
    /// Whether the backend's own settings are the light ones.
    light_in_use: bool,
}

/// The AV1 backend.
#[derive(Debug)]
pub struct Av1Backend {
    /// The frame's [`FramePlan::lambda_scale`], applied to every λ.
    lambda_scale: f32,
    /// The frame-size state of the layer being coded (one per spatial
    /// layer under spatial SVC, swapped whole by [`BackendSpatial`]).
    grids: LayerGrids,
    /// The stream size: the sequence header's maximum frame size and every
    /// frame's render size.
    stream_size: (usize, usize),
    /// `av1.superres_denom` above 8: superres state.
    superres: Option<Superres>,
    /// Reference slots whose normative picture is not the engine's
    /// reconstruction (superres, coded-size switches).
    store: ReferenceStore,
    /// One of this inter frame's references (primary or secondary) is held
    /// in `store` (set per frame: the hot paths test one flag).
    reference_held: bool,
    steps: QuantSteps,
    /// Chroma steps (`frame_q_idx + chroma_delta_q`).
    chroma_steps: QuantSteps,
    /// The CDFs of the frame being coded, adapted symbol by symbol. Boxed,
    /// like the saved copies, so the backend stays small to move (a CDF
    /// context is about 16 KiB; unoptimised builds copy it through the stack).
    cdfs: Box<CdfContext>,
    /// The CDFs saved with each reference slot; an inter frame loads its
    /// reference's (`primary_ref_frame` = `LAST_FRAME`). Slots refreshed by
    /// one frame share its saved context.
    slot_cdfs: [Option<Rc<CdfContext>>; MAX_REFERENCE_SLOTS],
    /// The current frame's place in the temporal structure.
    references: FrameReferences,
    /// Frame ids of the next frame and of each slot (`obu.rs`), when the
    /// stream codes them.
    frame_ids: Option<FrameIds>,
    /// Temporal layers of the stream (1: flat, no OBU extension headers).
    temporal_layers: u8,
    /// Colour and timing signalling written in the sequence header.
    signal: nc_encoder::StreamSignal,
    /// Nominal frame rate (the sequence header's timing clock).
    frame_rate: nc_encoder::FrameRate,
    quantizer_mode: QuantizerMode,
    /// `EncoderConfig::key_qp_offset` in `base_q_idx` steps: replaces the
    /// `av1.keyframe_step_permille` step factor for fixed-QP key frames.
    key_qindex_offset: Option<i32>,
    /// The configured `base_q_idx` (inter frames).
    base_q_idx: u32,
    /// `base_q_idx` of the frame being coded.
    frame_q_idx: u32,
    /// `CurrentQIndex` of the block being coded (`frame_q_idx` outside
    /// `encode_block`, so the engine's decisions see the frame λ and scale
    /// it themselves): `steps`, `chroma_steps` and `lambda()` follow it.
    block_q_idx: u32,
    /// Superblock quantizer deltas (`BlockDecision::qp_offset`).
    delta_q: DeltaQ,
    /// Segment-id block quantizers (`av1.segment_qp`), instead of `delta_q`.
    segments: SegmentCoding,
    /// `av1.segment_qp`.
    segment_qp: bool,
    /// One offset shared by chroma quantization and the eventual frame header.
    frame_chroma_delta_q: i32,
    /// Active frame quantisation matrix levels (`[qm_y, qm_u]`, `None` when
    /// both planes are flat level 15).
    frame_qm: Option<[u8; 2]>,
    /// Registered frame-kind rounding, converted once rather than per block.
    rounding_q7: i32,
    /// The same for chroma (`av1.inter_chroma_rounding_q7` on P frames).
    chroma_rounding_q7: i32,
    /// Integer MDS3 controls, converted once at encoder creation.
    shave_min_zero_run: usize,
    chroma_skip_sad_num: u32,
    /// CDEF strengths of the frame being coded.
    cdef: CdefStrengthSets,
    /// Padded input retained across planes; every fill rewrites samples and borders.
    cdef_input: CdefSource,
    /// The line buffers and unit list of CDEF's band driver.
    cdef_scratch: CdefScratch<u8>,
    cdef_frame: CdefFrameChoice,
    /// This frame's CDEF while it runs band by band behind coding
    /// (`loop_filters.rs`), from the first superblock row's filtering to
    /// the last.
    cdef_pass: Option<CdefPass>,
    /// What this frame's per-superblock CDEF search changed against the
    /// choices it could have reused (`filter_search_evidence`).
    cdef_search_evidence: Option<SearchEvidence>,
    /// The per-superblock CDEF choice's outcome per filter block against
    /// the last picture's (`nc_encoder::FilterOutcome`).
    cdef_outcome: nc_encoder::OutcomeTracker<bool>,
    noise_sigma: f32,
    /// The engine chroma policy (`chroma.policy`, 2 by default): the chroma
    /// step ratio and its error-gap shift; `None` codes chroma at luma's qindex.
    chroma_policy: Option<nc_encoder::chroma_policy::ChromaPolicy>,
    kind: FrameKind,
    current: Option<CurrentBlock>,
    writer: SymbolWriter,
    dsp: Dsp,
    scratch: Scratch,
    /// The block `try_static_skip` accepted (`av1.still_skip`): the next
    /// `encode_block` codes it with no residual.
    still_skipped: Option<(usize, usize)>,
    /// The leaf choices a replayed re-code hands back, and those coded.
    leaf_choices: LeafChoiceSlots,
    /// The encoder information metadata OBU payload still to write, after
    /// the next key frame's sequence header (`CodecBackend::set_encoder_info`).
    /// A committed key frame that carried it clears it: it is written once
    /// per setting, since dav1d logs every metadata OBU of a private type
    /// ("Unknown Metadata OBU type 6") and libaom and SVT-AV1 write none.
    encoder_info: Option<Vec<u8>>,
    /// The peak rate under rate control, for the sequence header's level
    /// (`CodecBackend::set_stream_rate`).
    max_bitrate_bps: Option<u64>,
    /// The block [`CodecBackend::encode_block`] last coded as a copy of the
    /// reference's luma (zero motion, no luma residual), by position.
    luma_copy: Option<(usize, usize)>,
    /// This frame's intra-refresh window (`CodecBackend::set_refresh`):
    /// the inter-frame intra search keeps DC on its dirty edge.
    refresh: Option<RefreshWindow>,
    params: Av1Params,
    /// This frame's deblocking levels (`loop_filter_params()`).
    loop_filter: LoopFilterParams,
    /// The loop filter's buffers.
    filter_scratch: loopfilter::FilterScratch,
    /// This frame's `TxMode`: inter frames with `av1.inter_tx_split` signal
    /// transform sizes (inter transform trees, intra `tx_depth`).
    tx_mode: TxMode,
    /// `debug.random_decisions` only (`CodecBackend::enable_random_decisions`):
    /// random syntax choices replace the backend's own.
    random: Option<RandomSyntax>,
    /// This frame's `is_filter_switchable` (`backend/interp_filter.rs`):
    /// the filters its blocks try besides regular, or `None` (every block
    /// regular).
    switchable_filters: Option<&'static [Av1Filter]>,
    /// The frame's texture-energy term (`psy.rd_strength`), which the final
    /// stage's pricing adds to its luma distortion (`final_cost.rs`,
    /// `nc_encoder::PsyRd`); `None` while off.
    psy_rd: Option<nc_encoder::PsyRd>,
    /// The final decision stage's pricing scratch (`final_cost.rs`).
    final_scratch: final_cost::FinalScratch,
    /// `quant.trellis`: trellis quantisation of the coded block.
    trellis: Option<TrellisSettings>,
    /// `quant.rd_trim`: rate-aware trimming of coded luma blocks' plain
    /// levels while the trellis is off.
    rd_trim: Option<nc_encoder::RateTrim>,
    /// `quant.rd_trim_chroma`: the rate check on inter chroma's plain
    /// levels, which no trellis prices while `quant.trellis_chroma` is 0.
    chroma_trim: Option<nc_encoder::RateTrim>,
    /// While the frame has light superblocks (`set_light_params`), the
    /// per-block settings not in use.
    alternate: Option<Alternate>,
    /// The engine's loop-filter decision for this frame (`filter_effort.rs`).
    filter_effort: FilterEffort,
    /// Active first-key refinement frame: disables pre-transform & biased skips.
    first_key_refine: bool,
    /// The engine's quantizer gates on the partial forward transform and
    /// the transform-split trial (`gate.*`).
    gates: GateParams,
    /// The staged intra decision's first cut (`decision.intra_stage_*`).
    intra_stage: IntraStage,
    /// Film grain signalling (`grain.enable`); `None` when off.
    grain: Option<GrainState>,
    /// Reference currently selected by the engine (`Primary` = `LAST_FRAME`,
    /// `Secondary` = `LAST2_FRAME` on enhancement frames).
    active_ref: ReferenceChoice,
    /// Spatial SVC state; `None` on single-layer streams.
    spatial: Option<Box<BackendSpatial>>,
    /// Loop restoration (`restoration.rs`): the sequence header enables
    /// it, the frame searches it, the place each superblock's unit syntax
    /// goes, and the frame's choice.
    restoration: RestorationState,
    /// The partition search's open node trials (`backend/node_trial.rs`).
    node_trials: node_trial::NodeTrials,
    /// The top-left 4x4 unit (row, column) of the block last coded.
    last_coded: Option<(usize, usize)>,
    /// Where local warped motion is signalled (`backend/local_warp.rs`).
    local_warp: local_warp::WarpSignalling,
}

nc_encoder::param_group! {
    /// AV1 backend frame, mode-rate, residual and CDEF heuristics.
    pub struct Av1Params ("av1") {
        /// Initial weight is the old H.264-derived0.135 in sample-SSE/bit
        /// units; SVT stage-specific distortion normalization needs separate
        /// auditing before adopting a different model.
        lambda_per_step_squared: 0.135, [0.01, 1.0],
            "bit cost per squared quantizer sample step: higher favours cheaper modes and residual skipping",
        /// Encoder-side forward approximation (SVT's TX shortcut): 32x32
        /// and 64x64 residuals are transformed to their low 16x16
        /// frequencies only. 1 applies it to the RD-cost trials only (the
        /// coded residual stays exact); 2 also to the coded residual, which
        /// failed the worst-1% guard on AV1 Fast (+6.1% balanced, static and
        /// pan worst; preset agent, 150 f). Default off (byte-identical).
        partial_forward: 0.0, [0.0, 2.0],
            "low-frequency forward of 32x32/64x64 residuals: 1 in RD trials only, 2 also in coding",
        /// The same for 16x16 residuals (low 8x8), from this frame q_idx up,
        /// in the scope `partial_forward` sets; 256 never applies it.
        partial_forward16_min_q: 256.0, [0.0, 256.0],
            "frame q_idx from which 16x16 residuals keep only their low 8x8 frequencies (256: never)",
        /// SVT CQP `cqp_qindex_calc` boosts key references by q · (1 − 0.76).
        keyframe_step_permille: 240.0, [100.0, 500.0],
            "key-frame AC step in per mille of the inter step (SVT 240): lower spends more on the reference key frame",
        keyframe_rounding_q7: 48.0, [16.0, 64.0],
            "key-frame coefficient rounding offset in 1/128 step: higher preserves more small coefficients",
        inter_rounding_q7: 48.0, [16.0, 64.0],
            "P-frame coefficient rounding offset in 1/128 step: higher preserves more small coefficients",
        inter_chroma_rounding_q7: 48.0, [16.0, 64.0],
            "P-frame chroma rounding offset in 1/128 step: higher keeps the colour detail VMAF's chroma feature measures",
        cdef_search_row_step: 4.0, [1.0, 8.0],
            "luma CDEF search row stride: lower samples more distortion rows at extra search cost",
        /// Per-64x64 luma CDEF with the strong candidate (`cdef_local_strong_*`)
        /// is on by default: the QP-model strengths are nearly off at high
        /// quality (Y primary 1, UV 0 at qindex 90), so coding noise built up
        /// over P frames (bodycam_airport/static: -0.5 dB/frame, flat with
        /// strong CDEF, as SVT M12, which drifts the same way with
        /// `--enable-cdef 0`). 6-clip TRAIN screen, PSNR-YUV/VMAF-v1 BD versus
        /// the previous default: -3.52%/-2.43% (homes432 -7.1/-7.4, PP22 low
        /// light -8.2/-7.3; worst bodycam BC1 +0.5/+1.1); callgrind +2.3% to
        /// +5.9%. Evidence `docs/analysis/av1-heldout-gap.md`.
        cdef_per_superblock: 1.0, [0.0, 1.0],
            "CDEF luma off/model selection per 64x64 block: 1 spends filter search and literal bits for local distortion decisions",
        /// Off (0) by default: docs/analysis/av1-key-intra-2026-11-28.md.
        cdef_key_sets: 0.0, [0.0, 8.0],
            "on key frames with per-superblock CDEF, search up to this many strength sets over the shared luma x chroma grid (AV2's multi-set search; 0 or 1: the luma off/model choice): more key-frame filter trials for strengths fitted per 64x64 block",
        cdef_local_search_period: 1.0, [1.0, 16.0],
            "local CDEF search period: higher reuses the previous block choices between searched frames to save work",
        cdef_local_noise_full_search_sigma: 0.0, [0.0, 32.0],
            "noise sigma at which local CDEF searches every frame despite its period; 0 disables adaptation",
        cdef_local_strong_luma: 1.0, [0.0, 1.0],
            "local CDEF high-variance low-noise P-frame search: 1 tests off/the configured primary at its cadence, retaining QP-model UV",
        cdef_local_strong_primary: 15.0, [0.0, 15.0],
            "primary strength for strong local CDEF trials: lower uses a gentler luma candidate; rounded to an integer",
        /// Optional empirical cap, without another filter pass or palette entry.
        /// TRAIN model primaries homes432/PP22/MEVA/body/pan are1/2/4/5/5;
        /// scale3 retains measured body/pan15 while limiting lower-QP filtering.
        /// Fixed TRAIN scale3 vs15: homes432300f LPIPS -8.86%, V1 +0.116
        /// at +2.48% rate; PP22/MEVA V1 -0.225/-0.276 at +1.95/+0.78% rate.
        /// Body241/pan238 packets/recons unchanged. Single-QP, not BD.
        /// No extra filtering passes;0 preserves the fixed-primary policy.
        cdef_local_strong_model_scale: 0.0, [0.0, 16.0],
            "cap strong primary by rounded modeled primary times this scale: 0 retains configured fixed primary; secondary stays0",
        /// Coded secondary strength of the strong candidate (SVT level 7 adds
        /// a secondary pass). Default 2. Staged TRAIN screens, PSNR-YUV/VMAF-v1
        /// BD: 1 vs 0 -1.89%/-1.45% (full 15-clip TRAIN proxy); 2 vs 1
        /// -0.97%/-0.53% (full set). Evidence
        /// `work/av1-heldout/cdefsearch/{sec1,sec2v1}.{txt,json}`.
        cdef_local_strong_secondary: 2.0, [0.0, 3.0],
            "coded secondary strength (0..3, 3 means 4) of the strong local CDEF candidate: 0 keeps primary only; rounded to an integer",
        /// SVT level 7 searches chroma strengths where the QP model is off at
        /// high quality; 0 keeps the QP model.
        cdef_uv_search_primary: 0.0, [0.0, 15.0],
            "on searched per-superblock CDEF frames, choose chroma among off, the QP model and this primary by sampled U+V error: 0 keeps the QP model; rounded",
        /// 0 by default: the former 350 gate excluded clean, low-variance
        /// content (bodycam_airport), exactly where the drift is worst.
        cdef_local_strong_variance_min: 0.0, [0.0, 16384.0],
            "minimum sampled source picture variance for strong local CDEF: higher restricts the strong candidate to more textured frames",
        keyframe_cfl: 0.0, [0.0, 1.0],
            "key-frame chroma from reconstructed luma: 1 searches signed slopes on blocks up to 32; extra key-frame work for chroma quality",
        /// Off by default: docs/analysis/av1-key-intra-2026-11-28.md.
        keyframe_chroma_modes: 0.0, [0.0, 2.0],
            "key frames: chroma by estimated coded cost (prediction, transform, quantisation, coefficient and mode bits) among DC, CfL (with av1.keyframe_cfl) and the luma block's mode: 1 offers the luma mode only where it reads no samples past the block's edges (V, H, the smooth modes, Paeth), 2 every luma mode, with no angle delta and with luma's; 0 codes DC or CfL by CfL's prediction gain; rounded",
        /// 2 vs 0 (transform-RD mode ranking), staged screen, full TRAIN15
        /// 60f: PSNR-YUV/V1 BD −1.28%/−2.19%, 13/15 clips better on both;
        /// +172M instructions per 720p key frame at q200 (key ~1.9x).
        keyframe_intra_modes: 2.0, [0.0, 2.0],
            "key-frame intra set: 0 DC only, 1 smooth/Paeth, 2 adds vertical/horizontal; higher spends more mode-search effort",
        /// The fuller key-frame intra set (SVT M8-M10): the extra candidates
        /// below are ranked by prediction SATD plus √λ · mode bits, and the
        /// best `keyframe_intra_rd_candidates` of them join the
        /// `keyframe_intra_modes` set in the transform-cost ranking.
        keyframe_directional: 0.0, [0.0, 1.0],
            "key-frame oblique directional modes: 1 adds D45/D67/D113/D135/D157/D203 as SATD-ranked candidates (AV1 §7.11.2.4)",
        keyframe_angle_deltas: 0.0, [0.0, 2.0],
            "key-frame angle deltas around the best SATD-ranked direction: 0 off, 1 ±2 then ±1/±3 beside the better side, 2 all six; rounded",
        /// Also sets `enable_filter_intra` in the sequence header, so every
        /// DC intra block up to 32x32 (key or inter frame) codes
        /// `use_filter_intra`.
        keyframe_filter_intra: 0.0, [0.0, 1.0],
            "key-frame filter intra: 1 enables the tool in the sequence header and adds its five modes as SATD-ranked candidates on blocks up to 32x32 (AV1 §7.11.2.3)",
        keyframe_directions: 8.0, [1.0, 8.0],
            "key-frame directions predicted for the SATD ranking: the likeliest this many by gradient orientation (8: all allowed); rounded, lower is faster",
        /// Off by default. libaom's `use_intra_default_tx_only` measured +3.0 %
        /// J against its full type search and DCT-only +2.3 % (one frame,
        /// all-intra cpu 3; docs/analysis/key-frame-rdo-2026-11-21.md
        /// section 2): this is the zero-search end of the type axis.
        keyframe_mode_tx_type: 0.0, [0.0, 1.0],
            "key-frame intra luma transform type: 0 DCT_DCT, 1 the type the luma mode implies (AV1 Mode_To_Txfm) on transforms up to 16x16; the leaf search's transform axis (decision.intra_rd_transforms) tries the others",
        /// Off by default: measured in docs/analysis/key-frame-rdo-2026-11-21.md
        /// section 10.
        /// Off by default: built 2026-11-22, docs/analysis/key-frame-rdo-2026-11-21.md
        /// section 11.
        key_rect_partitions: 0.0, [0.0, 1.0],
            "key frames: 1 lets the RD partition search (planner.key_rd_shapes) code 16x16 to 64x64 nodes as two horizontal or vertical halves (AV1 PARTITION_HORZ / VERT)",
        keyframe_tx_type_search: 0.0, [0.0, 1.0],
            "key-frame intra luma transform type by estimated cost: 1 ranks the types up to 16x16 by a transform-domain RD estimate (forward, quantise, coefficient bits, remaining error) and codes the cheapest; the leaf search's transform axis then tries the next-ranked",
        /// All by default; a cheaper estimate for the speed rungs
        /// (docs/analysis/av1-key-intra-2026-11-28.md section 6).
        keyframe_tx_type_ranked: 0.0, [0.0, 16.0],
            "with `av1.keyframe_tx_type_search`, estimate only the first this many of a block's luma types (the mode's own and DCT first; 0: all), the rest following unranked: lower is faster",
        keyframe_intra_rd_candidates: 3.0, [1.0, 16.0],
            "SATD-ranked extra key-frame intra candidates (directions, deltas, filter intra) that are also transform-costed; rounded, higher searches more",
        /// Off by default. The cheap key search of the speed rungs (instead of
        /// DC only): with `keyframe_intra_modes` 0, DC is no longer the
        /// transform-costed base mode but one of this set's modes, all ranked
        /// with the allowed directions by prediction SATD plus √λ · mode bits
        /// (the engine's `shortlist_intra`); the best
        /// `keyframe_intra_rd_candidates` are transform-costed, and a single
        /// one is coded without any costing.
        keyframe_satd_modes: 0.0, [0.0, 4.0],
            "key-frame modes ranked by prediction SATD (with av1.keyframe_intra_modes 0) beside the allowed directions (av1.keyframe_directional, av1.keyframe_directions: the likeliest by gradient orientation): 0 off, 1 DC, 2 DC/smooth/Paeth, 3 adds vertical/horizontal, 4 DC/smooth/vertical/horizontal; with av1.keyframe_intra_rd_candidates 1 the winner is coded without transform costing; rounded",
        /// 6 (every block) by default. Blocks above 16x16 hold most of a key's
        /// transform work but little of the mode search's gain (AV1 Faster
        /// keys, 6 VAL clips: 12 % of DC-only's RD loss in 45 % of the
        /// area), so the speed rungs rank only the smaller ones.
        keyframe_rank_max_log2: 6.0, [3.0, 6.0],
            "with av1.keyframe_satd_modes: the largest key block (log2 side) whose intra mode is ranked; larger blocks stay DC; rounded, lower is faster",
        /// Off by default. Blocks whose DC prediction leaves less residual
        /// energy per sample than this stay DC ([`nc_encoder::prediction_settles`]):
        /// at qindex 150 / 195 / 235 on 720p keys, 150 searches about the
        /// most active half of the blocks, 600 about 30 %.
        keyframe_flat_gate: 0.0, [0.0, 4096.0],
            "with av1.keyframe_satd_modes: blocks whose DC prediction's luma SSE per sample is below this stay DC without ranking other modes (0: off); higher keeps more blocks DC, faster",
        /// 1 by default (one threshold for every size). Mode choice pays
        /// most on small blocks: a fit of which blocks to search (AV1 Faster
        /// keys, every mode RD-costed, 6 TRAIN clips at three qindex) put the
        /// 16x16 threshold about 3x and the 32x32 one about 9x the 8x8 one,
        /// with no dependence on λ.
        keyframe_flat_gate_size_scale: 1.0, [1.0, 16.0],
            "av1.keyframe_flat_gate's multiplier per doubling of the block side above 8x8: higher searches large blocks less",
        /// 0 by default (SATD alone). The SATD ranking's weakness: it scores
        /// residual energy the quantiser removes, so smooth and Paeth win
        /// where their residual codes worse than DC's.
        keyframe_model_candidates: 0.0, [0.0, 16.0],
            "with av1.keyframe_satd_modes: the best this many by SATD are ranked again by transform, quantisation and modelled coefficient bits (KEY_LEVEL_RATE, no coefficient walk) before av1.keyframe_intra_rd_candidates are kept; 0 ranks by SATD alone; rounded",
        intra_rate_scale: 1.0, [0.25, 4.0],
            "intra mode-bit cost relative to prediction distortion: higher favours cheaper prediction modes",
        inter_intra_search: 0.0, [0.0, 2.0],
            "inter-frame intra luma modes (`p_intra.rs`): 0 DC only, 1 a short SATD-ranked, transform-costed search (and the inter fallback) for blocks the engine's directional estimate sent to intra, 2 the search for every inter-frame intra block; rounded",
        inter_intra_rd_candidates: 2.0, [1.0, 7.0],
            "SATD-ranked inter-frame intra candidates (DC, V, H, D45, D135, smooth, Paeth) that are also transform-costed; rounded, higher searches more",
        /// Off by default (`backend/local_warp.rs`). Read from the stream's
        /// settings for the sequence header; a frame or superblock setting
        /// of 0 only stops the search.
        local_warp: 0.0, [0.0, 1.0],
            "AV1 local warped motion (WARPED_CAUSAL, AV1 §7.11.3.8): 1 fits an affine model to the neighbours' vectors for each single-reference inter block and codes the warped prediction where its estimated RD cost is lower",
        local_warp_gate: 0.0, [0.0, 4096.0],
            "with av1.local_warp: blocks whose translational luma prediction error is below this many λ (bits' worth of distortion) per 8x8 skip the warp trial; higher is faster",
        local_warp_min_log2: 3.0, [3.0, 6.0],
            "with av1.local_warp: the smallest block (log2 side) that tries a local warp; rounded, higher is faster",
        local_warp_min_shift: 0.0, [0.0, 64.0],
            "with av1.local_warp: a fitted model must move the block's corners at least this many 1/8 samples away from its translation to be tried; higher is faster",
        local_warp_saving: 1.0, [0.0, 64.0],
            "with av1.local_warp: the warped prediction must save more luma SSE than this many times λ · the motion_mode symbol's extra bits before its transform cost is estimated; higher is faster",
        local_warp_rd: 1.0, [0.0, 1.0],
            "with av1.local_warp: 1 confirms a warp by a one-transform RD estimate of both predictions, 0 codes it on av1.local_warp_saving's prediction-SSE test alone (faster)",
        transform_rd_skip: 0.0, [0.0, 2.0],
            "reject near-MV luma before inverse using transform gain: 0 off, 1 current CDF rate, 2 SVT EOB proxy",
        transform_rd_skip_chroma: 0.0, [0.0, 1.0],
            "on transform-domain luma rejection, retain UV prediction and bypass UV residual work; ordinary zero luma is unaffected",
        transform_rd_uv_max_noise_sigma: 255.0, [0.0, 255.0],
            "allow transform-RD UV bypass only at or below this analyzed noise sigma; 255 keeps the unrestricted policy",
        transform_rd_gain_scale: 1.0, [0.25, 2.0],
            "estimated spatial distortion gain multiplier before inverse: higher retains more luma residuals",
        transform_rd_rate_scale: 1.0, [0.0, 4.0],
            "coefficient-rate multiplier in pre-inverse luma RD: higher rejects more residuals",
        /// On by default since 2026-11-08 with score 70, energy 15 and RD
        /// 50 (Fast sets SVT's 70/30/100 explicitly). Proxy-6 (TRAIN, 6
        /// clips, 150f) vs off: PSNR-YUV/V1 BD +0.82%/+0.86%, worst clip
        /// bodycam_antare +2.10%/+0.34% (SVT's energy 30 / RD 100 lost
        /// +10.3% PSNR there: low-energy texture on clean video); host P-frame
        /// instructions crowd/bodycam −4.1%/−6.9% (J = dBD + 0.6 dCPU ≈ −2.5).
        pre_tx_skip: 1.0, [0.0, 1.0],
            "enable SVT light-PD1 luma pre-transform skip using prediction SSE and current syntax costs",
        pre_tx_skip_energy: 15.0, [0.0, 100.0],
            "pre-transform energy threshold: 100*SSE < energy*area*qindex; higher skips more",
        pre_tx_skip_score: 70.0, [0.0, 250.0],
            "base/inherited pre-transform skip score (0 disables this score); positive nonbase override takes precedence; lower skips more",
        pre_tx_skip_rd: 50.0, [0.0, 400.0],
            "pre-transform RD threshold: 100*skip_cost < threshold*reference_cost; 0 disables RD signal",
        /// 1 replaces the RD signal's fixed guess at the coded alternative
        /// (distortion 1 per sample, 11.7 bits) with the shared quantiser
        /// test `nc_encoder::residual_quantises_to_zero` (Default since
        /// 2026-11-08; Fast keeps 0). Proxy-6 (TRAIN, 6 clips, 150f), model
        /// 1 at texture scale 8 vs 0: PSNR-YUV/V1 BD +0.54%/+0.61%, worst
        /// bodycam_antare +2.69%/+1.33%; host P-frame instructions
        /// crowd/bodycam −2.3%/−5.2% (J ≈ −1.7). Antare at scale 4/8/16:
        /// PSNR BD +0.90/+2.69/+3.45% for −0.8/−3.8/−6.3% CPU.
        pre_tx_skip_model: 1.0, [0.0, 1.0],
            "pre-transform RD signal: 0 prices coding with a fixed guess (SVT), 1 tests whether the residual would quantise to zero",
        pre_tx_texture_scale: 8.0, [1.0, 16.0],
            "zero-residual test (pre_tx_skip_model 1): AC energy allowance in squared zero limits; higher skips more texture",
        // Static-content Fast lever (static-detect, 2026-11-09; default off,
        // screen in docs/handoff/static-detect.md): see
        // `nc_encoder::still_skip`.
        still_skip: 0.0, [0.0, 1.0],
            "1 codes blocks of at least 16x16 that the stillness detector marks still with the zero vector and no residual, without mode decision or transforms, when every plane's zero-vector residual would quantise to zero",
        still_skip_limit_scale: 1.0, [1.0, 8.0],
            "still_skip's zero-residual test: multiple of the quantiser's zero limits (DC and AC; 1 is nearly a proof that nothing would be coded): higher skips more",
        pre_tx_luma_dominant: 1.0, [0.0, 1.0],
            "conservative low-qindex protection: 1 treats every input as luma-dominant; 0 uses SVT nondominant penalties",
        shave_min_zero_run: 8.0, [0.0, 32.0],
            "minimum zeros before shaving a trailing +/-1 coefficient, rounded to an integer: 0 shaves contiguous ones (including DC), higher preserves more coefficients",
        chroma_skip_sad_num: 5.0, [0.0, 32.0],
            "inter-chroma sampled-SAD threshold numerator over 8, rounded to an integer: 0 disables skipping, higher skips more transforms",
        /// The sampled SAD alone has no quantizer term and averages over
        /// the block, so errors on its unsampled rows or in a corner, and
        /// DC offsets diluted by a large block, stay uncoded frame after
        /// frame on still backgrounds (scene-sanity one-mover V 57 -> 45.8
        /// dB over 10 s). The shared zero-residual test vetoes exactly the
        /// skips whose residual would code something. 4 (with the 1-sample
        /// floor below), nceval.train against bcc9aece3184, draw 2026-11-22,
        /// L3 n=108 / 600-frame final check n=39: Default J -0.46 % / -0.57 %,
        /// Slow -0.70 % / -1.18 %, Slower -0.99 % / -1.28 %, at about +1.7 %
        /// cycles (graviton4 +1.81 %, zen5 +1.64 %); Fast, Faster and
        /// Veryfast pin 0 until screened.
        chroma_skip_zero_scale: 4.0, [0.0, 64.0],
            "with the inter-chroma SAD skip on, a skip is kept only where the residual also passes the shared zero-residual test (its DC below the chroma DC zero limit, each 8x8 and the block gradient below this many squared AC zero limits; blocks under 8x8 keep the SAD test alone) (0: the SAD test alone): higher skips more",
        /// At fine quantizers the zero limits are below camera noise, and
        /// the veto codes chroma noise the skip rightly left (pool lowlight
        /// clip at 400-800 kbps: qindex +20..30 for +1.4 dB chroma, -1.2
        /// dB luma). The drift the veto exists for is larger: DC offsets of
        /// 1.7-2 samples, trails of 4-60. 1 (screened with the scale above).
        chroma_skip_min_error: 1.0, [0.0, 8.0],
            "with the zero-residual veto on, the limits it tests are at least this RMS error per sample (a block mean of that many samples, an 8x8 texture of that RMS): higher keeps more skips where the quantizer is fine, vetoing only visible drift",
        residual_rd_max_mv: 8.0, [0.0, 64.0],
            "luma residual RD check only where |vector| ≤ this (1/8 samples): higher checks more blocks",
        skip_bias_pct: 60.0, [40.0, 100.0],
            "biased skip on low-energy blocks: drop the residual if pct% of the skip distortion is below the coded RD cost (SVT lpd1_blk_skip_luma_rd); lower skips more",
        skip_bias_energy: 0.0625, [0.0, 1.0],
            "biased skip applies when the prediction error per sample is below this × λ: higher applies it to more blocks",
        // Built-in AV1 quantisation matrices (§7.12.3; SVT-AV1/libaom
        // `aom_get_qmlevel`): 15 is flat (off), lower levels quantise high
        // spatial frequencies more coarsely relative to low/mid frequencies.
        qm_min: 15.0, [0.0, 15.0],
            "minimum luma quantisation matrix level (at qindex 0; 15 = flat/off): lower steepens high-frequency quantisation",
        qm_max: 15.0, [0.0, 15.0],
            "maximum luma quantisation matrix level (at qindex 255; 15 = flat/off): interpolated linearly with base_q_idx from qm_min",
        qm_chroma_min: 15.0, [0.0, 15.0],
            "minimum chroma quantisation matrix level (at qindex 0; 15 = flat/off)",
        qm_chroma_max: 15.0, [0.0, 15.0],
            "maximum chroma quantisation matrix level (at qindex 255; 15 = flat/off)",
        // Default 1 with energy 0.25 (quality point, PROCEDURES "Preset
        // roles", k 0.1), after the RD costing fix (b41273d; the first
        // enabling grew homes390 P frames 4.45x). Proxy-6 + homes390 150f:
        // PSNR-YUV / VMAF v1 -1.38% / -0.90%, every clip <= +0.30%; P
        // instructions +10.3% (q180) / +5.0% (q220). AV1 Fast keeps 0.
        inter_tx_split: 1.0, [0.0, 1.0],
            "inter transform split: 1 codes inter frames with TX_MODE_SELECT and splits an inter block's transform into four where an RD estimate prefers it (AV1 §5.11.17)",
        /// See `Av1Backend::choose_tx_split`.
        ceiling_tx_split: 2.0, [0.0, 64.0],
            "code a 64x64 inter block as four 32x32 transforms where rate control plans at least this multiple of the λ at qindex 255 (0 = never): a 64x64 transform cannot quantise coarser; lower splits earlier past the ceiling, fewer stale skipped patches at starved rates",
        inter_tx_split_energy: 0.25, [0.0, 4.0],
            "skip the transform-split trial where the prediction error per sample is below this × λ: higher is faster, splitting fewer weak residuals",
        inter_tx_split_concentration: 0.0, [0.0, 4.0],
            "try the transform split only where the largest quarter's prediction error exceeds this multiple of the quarters' mean (0 tries every block): higher is faster",
        // Default 1 (was 0, rejected on VMAF v1 alone): J_real staged TRAIN
        // (18 clips, real-use CBR, PSNR-YUV / VMAF NEG / MS-SSIM BD) -6.8% /
        // -1.2% / -6.9%, quality -5.1%, 0/18 clips worse, no guard; VMAF v1
        // +0.2% is what rejected it before. Callgrind +4.5% (crowd09) /
        // +10.5% (bodycam_airport) at q200 after the SIMD kernel, so J_real
        // -3.6% at the Default's k 0.2. VAL (11 clips, full gate) -6.6%,
        // 0/11 worse; long-GOP single-key gain holds over 900 frames. Fast
        // pins 0 (+9.0% there, J ≈ 0 at k 0.6). Evidence
        // `docs/handoff/av1.md` (J_real recheck).
        loop_filter: 1.0, [0.0, 1.0],
            "deblocking loop filter: 1 filters block edges at libaom's pick-from-Q level before CDEF (AV1 §7.14)",
        loop_filter_level_scale: 1.0, [0.0, 2.0],
            "multiplier on the pick-from-Q deblocking level: lower smooths block edges less (keeps more texture)",
        loop_filter_sharpness: 0.0, [0.0, 7.0],
            "deblocking sharpness (rounded): higher lowers the inner-edge limit, filtering textured edges less",
        near_count: 3.0, [0.0, 3.0],
            "NEARMV list positions offered to mode decision (SVT near_count; AV1 allows 3): higher tries more vectors",
        /// SVT M11+ sets `disable_cdf_update` on 7 of 8 real-time frames
        /// (`enc_mode_config.c`, `rtc` CDF control); a Fast preset applies it
        /// to non-base frames with `nonbase.av1.cdf_update = 0`.
        /// SVT M11+ prices coefficients in mode decision with a linear
        /// end-of-block model (`coeff_rate_est_lvl` 0); here it replaces the
        /// live-CDF walk of the residual-drop check
        /// (`drop_unprofitable_luma_residual`), the one P-frame decision
        /// that walks the coefficient CDFs in the Fast preset.
        coeff_rate_linear: 0.0, [0.0, 1.0],
            "1 prices the P-frame residual-drop check's coefficients with SVT's linear end-of-block estimate instead of the live CDFs: faster, coarser rate",
        /// SVT M11+ real time prices coefficients with the linear model on
        /// every frame, intra frames included (`rate_est_level` 0,
        /// `enc_mode_config.c`); its `coeff_rate_est_lvl` 2 does so only
        /// below an end-of-block threshold, walking the coefficients of
        /// denser blocks. Here the key frame's intra mode and partition RD
        /// (`residual_rd_cost`), most of a key frame's planning
        /// instructions, prices a transform block linearly when its end of
        /// block is under this share of its coefficients. The linear model
        /// ignores level magnitudes; pricing every key block with it
        /// (share 1) lost 0.23 dB on a static clip's key at equal bytes and
        /// failed the periodic key pulse in CBR (zen5 goal record).
        key_linear_rate_eob_share: 0.0, [0.0, 1.0],
            "key-frame intra and partition trials price a transform block's coefficients with SVT's linear end-of-block estimate when its end of block is below this share of its coefficients, walking the live CDFs above it (0: never, 1: every block short of a full one): higher makes key frames faster, with coarser rates on dense blocks",
        cdf_update: 1.0, [0.0, 1.0],
            "1 adapts every CDF per coded symbol within the frame; 0 codes the frame with disable_cdf_update (AV1 §5.9.2): symbols are priced and coded with the CDFs the frame loaded, which it passes on unchanged (faster encode and decode, less adapted probabilities)",
        /// Frame ids (`obu.rs`): off by default, so streams without loss
        /// resilience pay nothing; [`configured_frame_ids`] also turns them
        /// on with a long-term reference.
        frame_ids: 0.0, [0.0, 1.0],
            "1 codes frame ids (frame_id_numbers_present_flag, AV1 §5.9.2) so a decoder can tell a lost reference from the stream alone (receivers without the RTP dependency descriptor); on anyway with ltr.interval; costs idLen + 7 delta lengths per inter frame (23 bits flat or layered, up to 65 with a long-term reference)",
        segment_qp: 0.0, [0.0, 1.0],
            "1 codes block quantizer offsets as 8x8 segment ids with up to seven quantizers a frame (AV1 §5.9.14, §5.11.9, `backend/segments.rs`) instead of one delta per 64x64 superblock: the reuse term's hold and refinements reach single cells; stream-fixed",
        // 2: a step of 4 qindex (about 1 QP, AV1 §5.9.17 / §5.11.12), so the
        // small superblock deltas code without escape bits (Gemini R6a,
        // 53620f8dd, reverted in 0a0db3584). Re-screen (nceval.quick, draw
        // 2026-11-28, medium): L1 J -0.29 % [-0.54, +0.11] n=24; long-window
        // probe -0.28 % [-0.58, -0.04] n=12 (600 f keys every 150: -0.27 %,
        // 900 f keys every 300: -0.28 %), pulse +0.04 / -0.03 dB. Entropy
        // syntax only: no CPU change.
        // The 11-23 baseline value (2026-11-28): its later adoption is replayed through the front gate.
        delta_q_res: 0.0, [0.0, 3.0],
            "AV1 delta_q_res (0..3, §5.9.17): superblock delta_qindex step is 1 << delta_q_res qindex units (2 = 4 qindex ≈ 1 QP, avoiding escape bits on small deltas)",
        /// Super-resolution (`superres.rs`): fewer coded samples per frame
        /// at starved bitrates, upscaled normatively by the decoder.
        superres_denom: 8.0, [8.0, 16.0],
            "AV1 superres (§7.16): every frame is coded 8/denom as wide as the stream and upscaled horizontally by the decoder; 8 is off, 9..16 code narrower frames (the coded width must come out even)",
        /// Loop restoration (`restoration.rs`): sets `enable_restoration`
        /// at configuration (not with superres); a frame override of 0
        /// skips the search on those frames. Off: on the 2026-11-12 pool
        /// levels (5-tap luma, chroma, 256 units, row step 4, no refine)
        /// J +0.37% [-0.48, +1.25] at L3 (PSNR-YUV better, VMAF v1 and
        /// MS-SSIM worse) for +9% encode and +13% decode instructions
        /// (`docs/handoff/av1.md`, loop restoration).
        restoration: 0.0, [0.0, 2.0],
            "AV1 loop restoration (§7.17): 1 fits a least-squares Wiener filter per restoration unit after CDEF and codes it where its error saving pays for its bits, 2 does so on key frames only (inter frames code no restoration); rounded",
        restoration_luma_taps: 7.0, [3.0, 7.0],
            "Wiener taps of luma restoration filters (3, 5 or 7; chroma at most 5): fewer taps cut the search's statistics roughly quadratically and fit less",
        restoration_chroma: 1.0, [0.0, 1.0],
            "1 also restores the chroma planes (SVT-AV1's fast levels restore luma only)",
        restoration_unit_size: 0.0, [0.0, 256.0],
            "restoration unit size: 64, 128 or 256 luma samples; anything else chooses among them per frame by RD cost",
        restoration_row_step: 2.0, [1.0, 8.0],
            "restoration statistics take every Nth row: higher searches faster on a sparser sample",
        restoration_refine: 1.0, [0.0, 4.0],
            "passes of ±1 refinement of the quantized Wiener taps (libaom finer_tile_search_wiener); 0 keeps the least-squares rounding",
        restoration_lambda_scale: 1.0, [0.25, 4.0],
            "multiplier on the frame λ when restoration units weigh their tap bits against squared error: higher restores fewer units",
        restoration_top_layer: 1.0, [0.0, 1.0],
            "0 skips restoration on the top temporal layer of layered streams (frames nothing predicts from), as SVT-AV1 does",
        /// Compound dual-reference inter prediction on frames with a secondary reference.
        compound: 1.0, [0.0, 1.0],
            "1 enables compound single/dual-reference prediction (reference_select = 1) on inter frames that carry a secondary reference (AV1 §5.9.23, §5.11.25); 0 restricts blocks to single-reference prediction",
        interp_switchable: 0.0, [0.0, 3.0],
            "per-block switchable interpolation filters on inter frames (is_filter_switchable, AV1 §5.9.10, §5.11.30), as av2.interp_switchable: off (0, every block EIGHTTAP regular), each single-reference block picks regular or smooth (1), regular, smooth or sharp (2), or regular or sharp (3) by luma prediction error plus lambda x filter bits (nc_encoder::InterpFilterSearch, gated by gate.interp_search_max_gain); rounded",
    }
}

/// The configured quantizer (qindex) and superblock size are AV1's.
fn check_quantizer_and_block(config: &EncoderConfig) -> Result<(), ConfigError> {
    if !(QINDEX_MIN..=QINDEX_MAX).contains(&config.quantizer) {
        return Err(ConfigError::Quantizer {
            value: config.quantizer,
            min: QINDEX_MIN,
            max: QINDEX_MAX,
        });
    }
    if !(MIN_BLOCK_LOG2..=MAX_BLOCK_LOG2).contains(&config.block_log2) {
        return Err(ConfigError::BlockSize(config.block_log2));
    }
    Ok(())
}

/// The superres `av1.superres_denom` asks for (`superres.rs`, rounded to
/// a whole denominator), if any.
///
/// # Errors
/// [`ConfigError::Resolution`] when the coded width comes out odd (4:2:0
/// coding needs even widths) or with film grain (whose synthesis would run
/// at the upscaled size: not supported yet).
fn configured_superres(
    params: &Av1Params,
    config: &EncoderConfig,
) -> Result<Option<Superres>, ConfigError> {
    let denom = (params.superres_denom.round() as usize).clamp(SUPERRES_NUM, SUPERRES_DENOM_MAX);
    let Some(superres) = Superres::new(denom, config.width, config.height) else {
        return Ok(None);
    };
    if !downscaled_width(config.width, denom).is_multiple_of(2) {
        return Err(ConfigError::Resolution(
            "av1.superres_denom gives an odd coded width for this stream width",
        ));
    }
    if GrainParams::from_overrides(&config.params).enable >= 0.5 {
        return Err(ConfigError::Resolution(
            "av1.superres_denom with film grain is not supported",
        ));
    }
    Ok(Some(superres))
}

/// `av1.frame_ids`: code frame ids without a long-term reference (a
/// receiver that sends loss feedback but has no RTP dependency descriptor).
pub const FRAME_IDS_PARAM: &str = "av1.frame_ids";

/// `av1.segment_qp`: block quantizers as segment ids (fixed for a stream:
/// the engine's block-QP grid follows it).
const SEGMENT_QP_PARAM: &str = "av1.segment_qp";
/// log2 of the 8x8 square one segment id quantizes in the engine's plan.
const SEGMENT_QP_LOG2: u8 = 3;

/// The frame ids of a stream with `config`: when `av1.frame_ids` asks for
/// them or a long-term reference is in use (loss resilience, where a
/// browser receiver must tell a lost reference from the stream), with
/// fields as short as the stream's farthest reference allows. A second
/// reference (`refs.second`) may be as old as AV1 lets it be held
/// (`SECOND_REFERENCE_REACH`).
fn configured_frame_ids(params: &Av1Params, config: &EncoderConfig) -> Option<FrameIds> {
    (params.frame_ids >= 0.5 || nc_encoder::long_term_requested(config)).then(|| {
        let mut reach = nc_encoder::reference_reach(config);
        if nc_encoder::second_reference_enabled(&config.params) {
            reach = reach.max(<Av1Backend as CodecBackend>::SECOND_REFERENCE_REACH);
        }
        FrameIds::new(FrameIdLengths::for_reach(reach))
    })
}

/// Read per block (or re-derived on each switch, `use_light_params`);
/// not the frame header's (`TxMode` from `inter_tx_split` is clamped),
/// the rounding, chroma offsets or filters.
const SUPERBLOCK_PARAMS: &[&str] = &[
    "av1.partial_forward",
    "av1.partial_forward16_min_q",
    "av1.inter_tx_split",
    "av1.inter_tx_split_energy",
    "av1.inter_tx_split_concentration",
    "av1.transform_rd_skip",
    "av1.transform_rd_skip_chroma",
    "av1.transform_rd_gain_scale",
    "av1.transform_rd_rate_scale",
    "av1.transform_rd_uv_max_noise_sigma",
    "av1.residual_rd_max_mv",
    "av1.near_count",
    "av1.coeff_rate_linear",
    "av1.skip_bias_pct",
    "av1.skip_bias_energy",
    "av1.pre_tx_skip",
    "av1.pre_tx_skip_energy",
    "av1.pre_tx_skip_score",
    "av1.pre_tx_skip_rd",
    "av1.pre_tx_skip_model",
    "av1.pre_tx_luma_dominant",
    "av1.pre_tx_texture_scale",
    "av1.chroma_skip_sad_num",
    "av1.chroma_skip_zero_scale",
    "av1.chroma_skip_min_error",
    "av1.shave_min_zero_run",
    "av1.inter_intra_search",
    "quant.trellis",
    "quant.trellis_lambda_scale",
    "gate.partial_transform_min_quantizer",
    "gate.tx_split_skip_min_quantizer",
    // Key-frame intra searches: each only narrows what the encoder
    // tries; the mode, angle-delta and CfL syntax does not depend on
    // them. (`keyframe_filter_intra` is not here: it also sets the
    // sequence header's `enable_filter_intra`.)
    "av1.keyframe_cfl",
    "av1.keyframe_chroma_modes",
    "av1.keyframe_intra_modes",
    "av1.keyframe_directional",
    "av1.keyframe_angle_deltas",
    "av1.keyframe_directions",
    "av1.keyframe_intra_rd_candidates",
    "av1.keyframe_satd_modes",
    "av1.keyframe_model_candidates",
    "av1.keyframe_flat_gate",
    "av1.keyframe_flat_gate_size_scale",
    "av1.keyframe_rank_max_log2",
];

/// AV1's values for shared engine parameters ([`CodecBackend::DEFAULT_PARAMS`]), each with
/// its measured reason. Kept in this file, where the preset tools read them.
const DEFAULT_PARAMS: &[(&str, f32)] = &[
    // The engine chroma policy (`nc_encoder::chroma_policy`, 2: chroma's step
    // 2^`chroma.octaves` times luma's at every rate, moved by the previous
    // frame's luma/chroma error gap) in place of AV1's own -32 qindex offset,
    // its noise fade and its key-frame rescaling, which it retires. Adoption
    // screen, --unify, stage 1 (draw 2026-12-01, 16 clips, both chips): veryfast
    // score -0.58 (upper bound +0.22), medium -1.20 (-0.44), slower -1.12
    // (-0.35), each chip's mean below 0 (docs/analysis/chroma-octaves-2026-12-01.md).
    ("chroma.policy", 2.0),
    // Switchable interpolation filters, regular or sharp per block (`backend/interp_filter.rs`,
    // the engine's shared filter search), its gate at 0.25 (an AV1 value: VP9 keeps the exact
    // shared default 1, unscreened at 0.25). Adoption screens (draw 2026-12-01, both chips):
    // slower IMPROVES (60 clips, dJ -0.42 %, dCPU +1.18 / +1.70 %, score -0.33 / -0.29,
    // upper bound -0.00); medium DOES NOT IMPROVE narrowly (dJ -0.50 %, dCPU +1.40 / +1.90 %,
    // score -0.30 / -0.23, upper bound +0.06); faster DOES NOT IMPROVE (16 clips, dJ -0.30 %,
    // score +0.45 / +0.62 at k 0.427). The screen's nearest monotone assignment: on from
    // medium to the slow end (summed score -0.23 better than the verdicts). The faster rungs
    // and the spatial-layer files pin it off (docs/handoff/av1.md "Switchable interpolation
    // filters").
    ("av1.interp_switchable", 3.0),
    ("gate.interp_search_max_gain", 0.25),
    // 8x8 inter blocks where finer motion pays (`fine_floor.rs`), HEVC's gate with its
    // values (docs/analysis/salvage-review-2026-11-29.md, L1; no AV1 syntax reason to
    // differ): per superblock the floor is 8x8 where the 8x8 motion-search SAD is at least
    // 5 % under the 16x16's, less the camera's motion, else 16x16. Adoption screens on
    // families earlier screens of the gate did not code (both chips): medium (draw
    // 2026-11-29, 61 clips, k 0.141) dJ -0.57 %, dCPU +2.38 / +2.15 %, score -0.24 / -0.27,
    // upper bound -0.00; slower (draw 2026-11-30, 61 clips, k 0.079) dJ -1.09 %, dCPU
    // +5.62 / +4.52 %, score -0.64 / -0.73, upper bound -0.30. Slow takes it unscreened
    // between the two; the faster rungs and the spatial-layer files pin the plain 16x16
    // floor (unscreened).
    ("planner.inter_min_log2", 3.0),
    ("planner.fine_floor_bias", -0.05),
    ("planner.fine_floor_motion_gain", 1.0),
    ("planner.fine_floor_camera", -1.0),
    // Where the winner walk runs (Slow), it also walks a winner at the
    // skip vector (NEARESTMV, `decision.winner_walk_keeps_skip` 0).
    // Codec reason: H.264 P_Skip and
    // HEVC cu_skip_flag tie residual-free coding to the inherited vector,
    // so moving it off costs the skip syntax; in AV1 any vector may skip
    // its residual and a moved NEARESTMV costs only its vector bits.
    // Kept unwalked, fixed QP (draw fixedqp-2026-11-20, quick): AV1 Slow
    // J +0.3 % [+0.0, +0.4], n 23.
    ("decision.winner_walk_keeps_skip", 0.0),
    // A coarser inter rounding offset (48 -> 41, AV1 Fast's value): a CPU
    // cut at equal quality (study av1-default-md-2026-11-13 trial #1,
    // mode-decision levers only). Head 0cdb619d (rate.debit), pool
    // levels of rotation 2026-11-13: L1 -0.14%, L2 (ladder) -0.09%,
    // disjoint L3 (79 clips, single-point) J +0.16% [-0.17, +0.50], no
    // guard; x86 instructions -4.2%, Jetson cycles -3.1%. AV1 L2 Medium and
    // AV1 L3 Medium pin 48.
    ("av1.inter_rounding_q7", 41.0),
    // Each sub-sample seed refined only when its whole-sample distortion
    // is within 1.1x the other's (`decision.seed_refine_ratio`, the
    // engine's seed gate from vvc-default-prune): a CPU cut at equal
    // quality. Head 91c6823e, pool levels of rotation 2026-11-14:
    // disjoint L3 (79 clips, single-point) J +0.07% [-0.23, +0.38],
    // pooled +0.03%, no guard; x86 instructions -2.9%, Jetson cycles
    // -2.4%. The other AV1 presets pin 0 (both seeds refined).
    ("decision.seed_refine_ratio", 1.1),
    // The target as a ceiling over every key period (`rate.period_ceiling`,
    // `period_ledger.rs`; owner, 2026-11-14: steady sizes for still
    // scenes). 600-frame long-window L3 (keys every 10 s, 31 points,
    // draw 2026-11-14): J -1.27% [-2.23, -0.49] BETTER, no guard; static
    // -5.0%, crowd -0.1%, pan and lowlight 0.0%; periodic-key pulse
    // -0.10 dB; achieved/target max 1.033 -> 1.000 (static median 0.993
    // -> 0.977); re-codes on the 22 static and crowd points 6.1 -> 11.0
    // per 1000 frames. Inert within one key period (150-frame levels and
    // single-key streams unchanged). The other AV1 presets pin it off.
    ("rate.period_ceiling", 1.0),
    // Proactive in-frame rate steering under strict CBR (504d4ebfa, Brief 21), replayed
    // 2026-11-29 on the 11-23 baseline: timed dev screen (12 clips, CBR ladder, c8i / c8g,
    // k 0.1412) dJ +0.06 / +0.06 %, dCPU -1.80 / -1.86 %, score -0.20 / -0.21. The other
    // single-layer rungs and the layered Fast files pin rate.in_frame 0 until screened; the
    // layered Medium files follow Medium.
    ("rate.in_frame", 1.0),
    ("rate.in_frame_proactive", 1.0),
    // The stillness-adaptive periodic-key cap (e0b983f17) at 0.7 buffers, replayed 2026-11-29
    // on the 11-23 baseline (timed dev screen, 12 clips, c8i / c8g) under the
    // key-frame exception (kept up to +0.3): alone score +0.07 / +0.06 (at 0.4 buffers
    // +0.33 / +0.32). The first key's setup is the engine's uniform one
    // (docs/handoff/key-frame-size.md).
    ("rate.key_cap_buffer", 0.7),
    ("rate.key_cap_buffer_still", 1.0),
    // Replayed 2026-11-29 on the 11-23 baseline under the monotone-ladder rule (each change
    // screened at both ends of its range and at medium, timed dev screen, c8i / c8g, score
    // dJ + k dCPU; docs/analysis/remediation-2026-11-28.md, AV1 replay chain).
    // Key-frame intra bundle (519034459): fast -0.67 / -0.59, medium -0.45 / -0.41, slower
    // (with its key RD shapes) -0.43 / -0.42; faster +0.27 / +0.52 and veryfast +2.12 / +2.36
    // pin it off. Multi-set key CDEF (c477cd5ac) on it: medium -0.30 / -0.25, slower
    // -0.15 / -0.15; fast takes 2 sets (-0.17 / -0.16; 4 sets -0.15 / -0.07).
    ("av1.keyframe_tx_type_search", 1.0),
    ("av1.keyframe_chroma_modes", 2.0),
    ("av1.restoration", 2.0),
    ("av1.restoration_luma_taps", 5.0),
    ("av1.cdef_key_sets", 4.0),
    // Cadence leaf penalty 2 (6405c86c4): faster -0.83 / -0.87, medium -0.58 / -0.62, slower
    // -0.51 / -0.51; veryfast +0.49 / +0.50 pins 1. delta_q_res 2 (53620f8dd): faster
    // -0.33 / -0.31, fast -0.34 / -0.32, slower -0.26 / -0.25, medium +0.02 / +0.02 (taken
    // for a monotone ladder); veryfast +0.70 / +0.68 pins 0. Cadence depth above 1
    // (60610ba58): medium -1.41 / -1.42, slow -1.67, slower -1.51; inert at fast and faster
    // (dJ 0), veryfast pins it. Medium's three together: -1.54 / -1.57.
    ("rate.cadence_leaf_penalty", 2.0),
    ("av1.delta_q_res", 2.0),
    ("structure.depth_max", 1.35),
    ("structure.depth_deep_max_noise", 0.75),
    // A fixed camera's key coded finer (`rate.key_still_boost`, QP units
    // times how still the scene is): its later frames inherit it. Pool
    // levels, draw 2026-11-14: L1 -0.57% [-1.24, -0.03]; L2 -1.87%
    // [-2.49, -1.25] (worst-1% PSNR-Y -4.3%, VMAF -5.7%, no guard);
    // 600-frame L3 (keys every 10 s) -1.95% [-2.51, -1.41], no guard,
    // static -7.1%, crowd -0.7%, pan and lowlight unchanged;
    // achieved/target max 1.000; re-codes on the 22 static and crowd
    // points 11.0 -> 15.8 per 1000 frames (still scenes only). 10 QP:
    // -2.63% but the periodic-key pulse guard trips (+0.52 dB). The other
    // AV1 presets pin it off.
    ("rate.key_still_boost", 6.0),
    // The unified structure's reference plan (`structure.unified`,
    // `nc-encoder` `second_reference.rs` `TierPlan`): high-quality frames
    // (key, cadence base) also predict from the high-quality frame before
    // them where the cadence strength is 0.75 or more, by the cheap
    // ranking. Head c5738d1f against 5dd01a46, pool levels of draw
    // 2026-11-14: L3 (ladder, 126 clips) J -0.53% [-0.76, -0.27], no
    // guard; 600-frame L3 (keys every 10 s, 31 clips) -0.37% [-0.80,
    // +0.04], no guard; Jetson cycles +2.9% (lowlight +6.6, crowd +2.1,
    // bodycam +0.7), instructions +2.3%; 900 f single key: no drift
    // (+0.00..+0.05 dB). It replaces a separate second-reference gate
    // (owner, 2026-11-14); the full decision on those frames gave -0.61%
    // at +4.0% cycles. Final-check on f151cc10 (with the key still boost
    // above; 600-frame L3, ladder, 31 clips): J -0.58% [-0.82, -0.37]
    // BETTER, no guard. docs/handoff/unified-structure.md section 11. The
    // other AV1 presets pin it off.
    ("structure.unified", 1.0),
    // The QP cadence at least as strong as the frames between measurably
    // inherit the high-quality frame (`structure.inherited_depth`,
    // `nc-encoder` `inheritance.rs`), beside the static share: it adds
    // the cadence on moving content that inherits (pans, crowds) and
    // leaves noise alone. Build 51b0ec30, pool levels of draw 2026-11-15:
    // L1 -1.93% [-3.32, -0.84]; L2 -1.57% [-2.65, -0.66]; L3 (single
    // point, 126 clips) J -1.17% [-2.01, -0.48], no guard (pan -3.0%,
    // crowd -0.6%, static -0.4%, lowlight -0.3%, bodycam +0.4%, texture
    // -4.2% on 4 clips, drone -0.2% on 3); 600-frame final (27 clips,
    // keys every 10 s) J -0.95% [-1.53, -0.46], no guard (lowlight
    // -1.5%, static -1.1%, crowd -0.3%; worst clip +1.0%). Jetson cycles
    // +0.1% (instructions +1.0%). static_recovery passes. The other AV1
    // presets pin it off.
    ("structure.inherited_depth", 1.0),
    // Start-up QP cadence (period 8, base frames 4 QP finer, for the
    // first 100 frames after a key, then the engine's period 4 / -3 / +1)
    // and the cadence motion gate (`qp_cadence.rs`; docs/handoff/vvc.md,
    // qp-cascade). J_real (k 0.1, dCPU 0): boost 6 proxy-4 WORSE (crowd
    // worst-1% +8..+15%); boost 4 TRAIN (18 clips) BETTER -2.6% (static
    // -5.8%, lowlight -6.1%, crowd -3.1%), worst-1% Y -0.4%, pulse -0.12
    // dB; VAL BETTER -6.5% (static_otw_homes390 -25%, crowd -6.9%,
    // bodycam +1.2%), pulse -0.08 dB. Long GOP (900 f, one key, CBR
    // 300): chirla Y 37.46 -> 37.58, pan_bdd 30.96 -> 30.98.
    ("rate.cadence_startup_period", 8.0),
    ("rate.cadence_startup_base_boost", 4.0),
    ("rate.cadence_motion_gate", 1.0),
    ("decision.intra_test_dc", 0.0),
    ("planner.depth_removal_min_quantizer", 0.8),
    // The zero-trial split selector at half its fitted shift (engine
    // `split_selector.rs`, docs/handoff/planner-selector.md). nceval.train
    // against 9ac0fd130 (draw 2026-11-21), L3 / final-check (600 f) J:
    // Default (k 0.1) -1.30% [-1.58, -1.04] / -1.07% [-1.49, -0.71];
    // Faster (k 0.6) -0.98% [-1.24, -0.72] / -1.40% [-1.74, -0.90];
    // Veryfast (k 0.6) -0.93% [-1.23, -0.62] / -1.02% [-1.33, -0.60];
    // Fast (k 0.6) -1.12% [-1.57, -0.68] / -0.80% [-1.07, -0.51];
    // all BETTER, no guard. Cycles zen5 / graviton3 / graviton4: Default
    // -1.6 / -0.8 / -0.2%, Fast -2.1 / -0.2 / +0.1%, Faster -0.5 / +0.4 /
    // +0.6%, Veryfast -0.5 / -0.1 / +0.3%. Slower and the layered presets
    // pin it off.
    ("planner.split_selector", 1.0),
    ("planner.split_selector_scale", 0.5),
    // Trellis quantisation on key frames: nceval.train against 3ebca4466
    // (the 0.6.1 hard buffer with the key search; draw 2026-11-22, k
    // 0.1), L3 J -0.51% [-0.70, -0.33], final check (600 f) -1.06%
    // [-1.37, -0.79], no guard; Zen 5 cycles +0.39% [-0.05, +0.83]. The
    // other rungs pin it off (not screened); Slower had it already.
    ("quant.trellis_key", 1.0),
    // The trellis trades bits at 0.8 of the mode-decision lambda (was
    // 0.6): every top trial of the joint medium study ar-av1-medium
    // (2026-11-23) moved it to 0.74-0.89. nceval.train against bd7aa2af4
    // (draw 2026-11-23, k 0.1277): L3 J -0.66% [-1.13, -0.17], final
    // check (600 f, both key shares) -0.99% [-1.21, -0.78], no guard;
    // cycles 1/150, 1/300: Zen 5 +2.30 / +2.98%, Graviton 3/4 +1.34..1.41
    // / +2.28..2.30%. 1.0 gained less (quick probe -0.30% against -0.99%).
    // A codec value, not the engine's 1.0: each codec's trellis prices
    // levels with its own coefficient-rate model (`coeff_trellis.rs`
    // here), and the value is measured per codec: HEVC, VVC and AV2
    // medium did not gain at 0.8 or 1.2 (quick, 2026-11-23). The
    // presets not yet screened at 0.8 pin 0.6.
    ("quant.trellis_lambda_scale", 0.8),
    ("av1.keyframe_directional", 1.0),
    ("av1.keyframe_angle_deltas", 1.0),
    ("av1.keyframe_filter_intra", 1.0),
    // Directional P-frame intra estimate (`decision.intra_directional`,
    // engine `intra_estimate.rs`) with the inter-frame intra search and
    // fallback for the blocks it sends to intra (`av1.inter_intra_search`
    // 1, `p_intra.rs`): inter frames used to code intra DC only. J_real
    // (k 0.1, dCPU 1.1): TRAIN (18 clips) BETTER -0.2%, quality -0.3%
    // full / -0.3% low (PSNR -0.3%, NEG -0.3%, VMAF v1 -0.3%), 5/18
    // clips worse (at most +0.3%), pulse -0.02 dB; VAL (11 clips)
    // BETTER -0.2%, quality -0.3% / -0.4%, pulse +0.01 dB. Fixed QP 60 f:
    // Riverbed -4.0% PSNR-YUV / -1.4% VMAF. Cost-clip P frames +1.1%,
    // key 0. Single-key 600 f CBR (chirla, crowd_mot20, pan_bdd): no
    // drift. AV1 Fast keeps it off (not screened at k 0.6).
    ("decision.intra_directional", 1.0),
    ("av1.inter_intra_search", 1.0),
    // Adaptive coded resolution (`nc-encoder` `resolution.rs`): half
    // size per dimension, no key frame, while rate control plans past
    // qindex 255. 720p CBR 100 kbps, 300 f, scored at 720p as displayed
    // (PSNR-Y / MS-SSIM): CrowdRun 20.40 / 0.622 -> 20.50 / 0.636,
    // ParkJoy 19.86 / 0.612 -> 20.02 / 0.625 (VMAF v1 5.4 -> 2.3, both
    // near zero), FoodMarket unswitched; at 300 kbps nothing switches
    // (streams identical). docs/handoff/adaptive-resolution.md.
    ("resolution.adaptive", 1.0),
    // Two of AV1 Slow's cheap groups (group ablation of Default against
    // Slow, docs/handoff/light-pipeline.md; the third, no exact-rank
    // margin, is now the engine default): a CDEF search on every row,
    // key-frame CfL. With the margin, fixed-QP lens (12 AOM CTC
    // sequences vs x264 medium) Weighted / J -17.9 / -26.0 -> -18.9 /
    // -26.7 at 2.4 % more c8a time; CBR quality L1 -0.80 % [-1.15,
    // -0.54] (ladder); final-check (600 f, keys every 10 s) J -0.30 %
    // [-0.49, -0.11] BETTER, no guards.
    ("av1.cdef_search_row_step", 1.0),
    ("av1.keyframe_cfl", 1.0),
    // Periodic keys planned 3 QP units finer than the inter level, adopted
    // with the key-frame RD partition search (3ebca4466). The search itself
    // is off at medium (reverted 2026-11-22): on the published front's chart
    // timing (150 f, one key) the head cost Zen 5 cycles AV1 +5.3 %, AV2
    // +9.1 %, VVC +5.9 % against the same head with the search, these finer
    // keys, the AV1 / AV2 key trellis and H.264's key Intra_8x8 off, which
    // outweighs its J (L3 -0.33 to -0.55 %). The finer key adds no search
    // and stays (coordinator decision); a screen of it alone is queued.
    ("rate.key_level_finer", 3.0),
    // Analysis on the reconstruction (`nc_encoder::recon_analysis`): pre-analysis
    // and motion search against the encoder's reconstructed reference, a
    // quarter of the previous input's luma rows kept, static floor 0.15 of
    // the layer's step, reference coding error 0.15 of the high-quality
    // step. Local adoption screen (nceval.quick --local, draw 2026-12-01, 60
    // clips, PC timed + callgrind check): dJ -0.20 %, dCPU -3.61 %, score
    // -0.71 [-1.19, -0.22] at k 0.141: IMPROVES THE FRONT. Fast too (2026-12-02:
    // -0.60 [-1.18, -0.08]); the layered and slow rungs lose and pin it off
    // (presets/av1/*.toml, with the scores).
    ("analysis.recon_reference", 1.0),
    ("analysis.recon_static_step", 0.15),
    ("analysis.recon_error_step", 0.15),
];

/// Buffers reused by every block (no per-block allocation).
#[derive(Debug)]
struct Scratch {
    /// Exact filtered prediction, untouched by forward/inverse transforms.
    luma_prediction: Vec<u8>,
    cached_luma: Option<CachedLuma>,
    /// Luma predictions of the switchable filter search: the candidate
    /// being tried and the best so far.
    filter_trial: Vec<u8>,
    filter_best: Vec<u8>,
    /// Whole-pel primary variance retained from planning, with no pixels.
    planned_luma: Option<(Block, Av1Mv, nc_dsp::Variance)>,
    /// Residual of the plane being coded, row-major.
    residual: Vec<i16>,
    /// Quantised levels of the block, per plane (libaom layout).
    /// Contents are unspecified when eob is zero: coefficient coding/context
    /// return before reading them, and the next forward overwrites its area.
    levels: [Vec<i16>; 3],
    /// Dequantised coefficients of the plane being coded (16-bit, AV1
    /// §7.12.3).
    dequant: Vec<i16>,
    /// Allocated only for enabled transform-domain luma RD and key-frame
    /// transform-based planning or mode search.
    original_coefficients: Vec<i16>,
    /// Constant DC prediction for key-frame partition planning.
    flat_prediction: Vec<u8>,
    /// Quantised luma levels of the intra mode search's winner.
    intra_levels: Vec<i16>,
    /// Their unquantised coefficients, where `CachedIntraLevels::originals`
    /// says they were kept (for the trellis).
    intra_originals: Vec<i16>,
    cached_intra: Option<CachedIntraLevels>,
    /// The key-frame luma candidates of the block last asked about by
    /// [`CodecBackend::intra_alternatives`], cheapest estimate first.
    key_luma_ranking: Option<(Block, Vec<(f32, LumaIntra)>)>,
    /// The key-frame luma transform types of a block and luma mode by
    /// estimated cost ([`Av1Backend::rank_key_tx_types`]), kept while the
    /// leaf search codes that block and mode again.
    key_tx_ranking: Option<(Block, LumaIntra, IntraLumaTypes)>,
    /// The transform type of the intra luma block being coded
    /// (`tx_type.rs`); `DCT_DCT` outside [`Av1Backend::code_block`].
    luma_tx_type: Av1TxType,
    /// The chroma mode (`UVMode`) of the intra block being coded when it
    /// is not `CfL` ([`Av1Backend::choose_key_chroma`]); DC outside
    /// [`Av1Backend::code_block`].
    uv_mode: LumaIntra,
    /// Luma prediction residual of a whole block, for the transform-split
    /// decision.
    tree_residual: Vec<i16>,
    /// Quantised levels of every leaf of a split luma transform tree.
    tree_levels: Vec<i16>,
    /// The block whose one-level split the decision quantised into
    /// `tree_levels`, with each quarter's nonzero count and whether
    /// `tree_originals` holds the quarters' unquantised coefficients.
    tree_trial: Option<(Block, [u32; 4], bool)>,
    /// Unquantised coefficients of the trial's quarters, laid out as
    /// `tree_levels` (for the trellis).
    tree_originals: Vec<i16>,
    /// `quant.trellis` search buffers.
    trellis: TrellisQuantizer,
}

/// `TxMode` of a frame (AV1 §5.9.21 `read_tx_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TxMode {
    /// `TX_MODE_LARGEST`: every transform is its block.
    Largest,
    /// `TX_MODE_SELECT`: blocks signal their transform sizes.
    Select,
}

/// A transform's place in one plane's entropy-context arrays, in 4x4 units
/// of the plane: column in the frame, row within the superblock, width and
/// height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContextSpan {
    x4: usize,
    y4: usize,
    w4: usize,
    h4: usize,
}

/// Luma 4x4 units per superblock side (the left context's extent).
const SB_MI_UNITS: usize = 16;

/// Which block and prediction [`Scratch::intra_levels`] belong to: the
/// winner of the key-frame intra mode search, or (`mode` `None`) the
/// whole-block trial of the inter transform-split decision.
#[derive(Debug, Clone, Copy)]
struct CachedIntraLevels {
    block: Block,
    mode: Option<LumaIntra>,
    nonzero: u32,
    /// `Scratch::intra_originals` holds the levels' unquantised
    /// coefficients ([`Av1Backend::trial_coefficients_reusable`]).
    originals: bool,
}

/// Largest block and largest coded coefficient array.
const MAX_BLOCK_AREA: usize = 64 * 64;
const MAX_CODED_AREA: usize = 32 * 32;

impl Scratch {
    fn new() -> Self {
        Self {
            luma_prediction: vec![0; MAX_BLOCK_AREA],
            filter_trial: vec![0; MAX_BLOCK_AREA],
            filter_best: vec![0; MAX_BLOCK_AREA],
            cached_luma: None,
            planned_luma: None,
            residual: vec![0; MAX_BLOCK_AREA],
            levels: std::array::from_fn(|_| vec![0; MAX_CODED_AREA]),
            dequant: vec![0; MAX_CODED_AREA],
            original_coefficients: Vec::new(),
            flat_prediction: vec![0; MAX_BLOCK_AREA],
            intra_levels: vec![0; MAX_CODED_AREA],
            intra_originals: vec![0; MAX_CODED_AREA],
            cached_intra: None,
            key_luma_ranking: None,
            key_tx_ranking: None,
            luma_tx_type: Av1TxType::DctDct,
            uv_mode: LumaIntra::DC,
            tree_residual: vec![0; MAX_BLOCK_AREA],
            tree_levels: vec![0; MAX_BLOCK_AREA],
            tree_originals: vec![0; MAX_BLOCK_AREA],
            tree_trial: None,
            trellis: TrellisQuantizer::default(),
        }
    }
}

impl Av1Backend {
    /// This frame's forward approximation (`av1.partial_forward`,
    /// `av1.partial_forward16_min_q`) for an RD-cost trial or (`coding`)
    /// the residual that is coded.
    /// Whether a trial's unquantised coefficients can stand in for the
    /// coding transform's, so the trellis can reuse them: the trellis is
    /// configured and trials transform as coding does (exact: same residual,
    /// same forward). Recomputing them cost the trellis path a second
    /// forward transform per coded block.
    fn trial_coefficients_reusable(&self) -> bool {
        self.trellis.is_some() && self.forward_policy(false) == self.forward_policy(true)
    }

    fn forward_policy(&self, coding: bool) -> ForwardPolicy {
        let scope = if coding { 1.5 } else { 0.5 };
        // A block quantised finer than the frame is being refined (the
        // reuse term restoring detail a degraded reference lost), and an
        // enhancement picture coded from the upscaled base only adds the
        // detail the base lacks: the high frequencies the approximation
        // drops are what both are for. Approximated, AV1 L2 Fast's
        // enhancement layer kept the blurred base on still content
        // (static_recovery.rs: 32.3 dB vs 44.5 exact).
        let applies = self.params.partial_forward >= scope
            && !self.refining_block()
            && !self.coding_from_base_only()
            && WorkGate::partial_transform(&self.gates)
                .admits_quantizer(self.block_relative_quantizer());
        ForwardPolicy {
            large: applies,
            medium: applies && self.frame_q_idx as f32 >= self.params.partial_forward16_min_q,
        }
    }

    /// This frame's `TxMode`: inter frames signal transform sizes with
    /// `av1.inter_tx_split`, and always in the syntax stress test. Without
    /// the split search they still do when blocks may be refined
    /// (`delta_q_present`, or segment ids): a refined 64x64 block needs four 32x32
    /// transforms (see [`Self::refined_tx_split`]).
    fn frame_tx_mode(&self) -> TxMode {
        // A frame whose quantizer skips every split trial
        // (`gate.tx_split_skip_min_quantizer`) codes no split: the largest
        // transforms need no transform-size syntax.
        let searched = self.params.inter_tx_split >= 0.5
            && !WorkGate::tx_split_skip(&self.gates)
                .admits_quantizer(self.frame_q_idx as f32 / QINDEX_MAX as f32);
        let select =
            searched || self.random.is_some() || self.delta_q.present() || self.segments.active();
        if self.kind == FrameKind::Inter && select {
            TxMode::Select
        } else {
            TxMode::Largest
        }
    }

    /// Frame-level syntax chosen once per frame besides the quantizer: a
    /// random chroma `delta_q` (random decisions) and the switchable filters.
    fn choose_frame_syntax(&mut self) {
        if let Some(random) = self.random.as_mut() {
            self.frame_chroma_delta_q = random.chroma_delta_q();
        }
        self.switchable_filters = self.frame_switchable_filters();
    }

    /// The frame kind's registered luma and chroma rounding offsets.
    /// Whether this frame's symbols adapt their CDFs (`av1.cdf_update`).
    fn adapts_cdfs(&self) -> bool {
        self.params.cdf_update >= 0.5
    }
}

/// Smallest node (log2 side) that may split into halves on key frames.
const MIN_RECT_NODE_LOG2: u8 = 4;

/// Largest side (log2) of a block that may use chroma from luma.
const CFL_MAX_LOG2: u8 = 5;

/// The position of `block` if it copies the reference's luma: inter (at
/// `mv`) with zero motion and no luma residual (`luma`, transform `leaves`).
fn luma_copy_at(
    block: &Block,
    mv: Option<Av1Mv>,
    luma: &PlaneResidual,
    leaves: &[LumaLeaf],
) -> Option<(usize, usize)> {
    let copy = mv == Some(Av1Mv::default()) && luma.eob == 0 && leaves.is_empty();
    copy.then_some((block.x, block.y))
}

fn to_av1_mv(mv: Mv) -> Av1Mv {
    valid_av1_mv(mv).expect("mode decision chooses only vectors within AV1's range")
}

/// The AV1 vector of an engine vector, or `None` outside AV1's vector range
/// (§6.10.25 `is_mv_valid`), which mode decision prices at infinity.
fn valid_av1_mv(mv: Mv) -> Option<Av1Mv> {
    Av1Mv::checked(
        i32::from(mv.y) * AV1_MV_PER_ENGINE_MV,
        i32::from(mv.x) * AV1_MV_PER_ENGINE_MV,
    )
}

/// An AV1 vector in engine units. List vectors in this encoder are always
/// whole samples, so the division is exact.
fn to_engine_mv(mv: Av1Mv) -> Mv {
    Mv {
        x: (i32::from(mv.col) / AV1_MV_PER_ENGINE_MV) as i16,
        y: (i32::from(mv.row) / AV1_MV_PER_ENGINE_MV) as i16,
    }
}

#[path = "decoder/mod.rs"]
pub(crate) mod decoder;

/// AV1 8-bit quantiser steps over the H.264-normalised sample step
/// (`nc_encoder::chroma_policy::q_of_step`): qindex 255 maps to about QP 51.
const AV1_STEP_SCALE: f64 = 8.0;

#[cfg(test)]
mod parameter_tests {
    use super::*;
    use nc_common::Picture;
    use nc_encoder::{FramePlan, FrameType, ParamOverrides};

    use crate::backend::loop_filters::strong_luma_primary;
    use crate::backend::luma_tx::CEILING_SPLIT_LOG2;
    use crate::backend::prediction::Prediction;
    use crate::backend::quantizer::policy_chroma_delta;
    use crate::inter;
    use crate::transform::TxSize;

    #[test]
    fn strong_model_cap_preserves_default_and_accepts_fractional_scales() {
        assert_eq!(Av1Params::default().cdef_local_strong_model_scale, 0.0);
        for model in 0..=15 {
            assert_eq!(strong_luma_primary(15.0, model, 0.0), 15);
            assert!(strong_luma_primary(9.0, model, 3.0) <= 9);
        }
        assert_eq!(strong_luma_primary(15.0, 1, 3.0), 3);
        assert_eq!(strong_luma_primary(15.0, 2, 3.0), 6);
        assert_eq!(strong_luma_primary(15.0, 4, 3.0), 12);
        assert_eq!(strong_luma_primary(15.0, 5, 3.0), 15);
        assert_eq!(strong_luma_primary(15.0, 1, 2.5), 3);
        assert_eq!(strong_luma_primary(15.0, 0, 3.0), 0);
        for value in [0.0, 0.125, 2.5, 3.0, 16.0] {
            let mut overrides = ParamOverrides::default();
            overrides.set("av1.cdef_local_strong_model_scale", value);
            assert!(overrides.validate(Av1Backend::PARAM_SPECS).is_ok());
        }
        for value in [-0.1, 16.1, f32::NAN, f32::INFINITY] {
            let mut overrides = ParamOverrides::default();
            overrides.set("av1.cdef_local_strong_model_scale", value);
            assert!(overrides.validate(Av1Backend::PARAM_SPECS).is_err());
        }
    }

    #[test]
    fn mds3_threshold_defaults_and_limits_are_registered() {
        let defaults = Av1Params::default();
        assert_eq!(defaults.shave_min_zero_run, 8.0);
        assert_eq!(defaults.chroma_skip_sad_num, 5.0);
        for name in ["av1.shave_min_zero_run", "av1.chroma_skip_sad_num"] {
            for value in [0.0, 8.0, 32.0] {
                let mut overrides = ParamOverrides::default();
                overrides.set(name, value);
                assert!(overrides.validate(Av1Backend::PARAM_SPECS).is_ok());
            }
            for value in [-1.0, 33.0, f32::NAN, f32::INFINITY] {
                let mut overrides = ParamOverrides::default();
                overrides.set(name, value);
                assert!(overrides.validate(Av1Backend::PARAM_SPECS).is_err());
            }
        }
    }

    #[test]
    fn pre_transform_controls_are_optional_and_range_checked() {
        assert_eq!(Av1Params::default().pre_tx_skip, 1.0);
        for (name, low, high) in [
            ("av1.pre_tx_skip", 0.0, 1.0),
            ("av1.pre_tx_skip_energy", 0.0, 100.0),
            ("av1.pre_tx_skip_score", 0.0, 250.0),
            ("av1.pre_tx_skip_rd", 0.0, 400.0),
            ("av1.pre_tx_luma_dominant", 0.0, 1.0),
        ] {
            for value in [low, high] {
                let mut overrides = ParamOverrides::default();
                overrides.set(name, value);
                assert!(overrides.validate(Av1Backend::PARAM_SPECS).is_ok());
            }
            for value in [low - 1.0, high + 1.0, f32::NAN, f32::INFINITY] {
                let mut overrides = ParamOverrides::default();
                overrides.set(name, value);
                assert!(overrides.validate(Av1Backend::PARAM_SPECS).is_err());
            }
        }
    }
    #[test]
    fn policy_chroma_offset_follows_each_frame_and_stays_in_the_header() {
        let mut backend = prediction_backend();
        let policy = nc_encoder::chroma_policy::ChromaPolicy::constant(-0.67);
        backend.chroma_policy = Some(policy);
        for (index, frame_type, quantizer) in [
            (0, FrameType::Key, 100),
            (1, FrameType::Inter, 180),
            (2, FrameType::Inter, 60),
        ] {
            backend.begin_frame(&FramePlan {
                index,
                frame_type,
                quantizer,
                references: nc_encoder::FrameReferences::FLAT,
                lambda_scale: 1.0,
                block_qp: false,
            });
            let delta = policy_chroma_delta(policy, backend.frame_q_idx);
            assert!(delta < 0, "frame {index}: chroma finer than luma");
            assert_eq!(backend.chroma_delta_q(), delta);
            assert_eq!(
                backend.chroma_steps,
                QuantSteps::for_qindex((backend.frame_q_idx as i32 + delta).clamp(0, 255) as u32)
            );
            // Header emission must retain the value used for this frame's pixels.
            backend.set_noise_sigma(100.0);
            assert_eq!(backend.chroma_delta_q(), delta);
            let _ = backend.end_frame();
            backend.commit_frame();
        }
    }

    fn prediction_backend() -> Av1Backend {
        Av1Backend::new(&EncoderConfig {
            codec: nc_encoder::Codec::Av1,
            width: 128,
            height: 128,
            frame_rate: nc_encoder::FrameRate { num: 30, den: 1 },
            quantizer: 100,
            intra_period: 300,
            block_log2: 6,
            key_qp_offset: None,
            temporal_layers: 1,
            signal: nc_encoder::StreamSignal::default(),
            params: ParamOverrides::default(),
        })
        .unwrap()
    }

    /// The levels of the split leaves of one 64x64 inter block coded
    /// at qindex 255 with `lambda_scale`, split from λ scale 1
    /// (`ceiling_tx_split`), and the planned step's smallest kept level.
    fn ceiling_leaf_levels(lambda_scale: f32) -> (Vec<i16>, i32) {
        // A flat reference and a source with two horizontal cosines on top,
        // per 32-sample leaf: at qindex 255 (32x32 steps of ~228 orthonormal
        // units) the first codes a level of 1, the second of 3.
        const FLAT: f32 = 128.0;
        const LEAF: usize = 32;
        const WAVES: [(f32, f32); 2] = [(1.0, 12.0), (3.0, 30.0)];
        let mut backend = prediction_backend();
        backend.params.inter_tx_split = 1.0;
        backend.params.ceiling_tx_split = 1.0;
        let plan = |index, frame_type, quantizer, lambda_scale| FramePlan {
            index,
            frame_type,
            quantizer,
            references: nc_encoder::FrameReferences::FLAT,
            lambda_scale,
            block_qp: false,
        };
        backend.begin_frame(&plan(0, FrameType::Key, 100, 1.0));
        let _ = backend.end_frame();
        backend.commit_frame();
        backend.begin_frame(&plan(1, FrameType::Inter, 255, lambda_scale));
        let mut reference = Picture::new(128, 128, 0).unwrap();
        let mut source = Picture::new(128, 128, 0).unwrap();
        for (picture, waves) in [(&mut reference, false), (&mut source, true)] {
            let mut luma = picture.plane_mut(PlaneIndex::Y).view_mut();
            for y in 0..128 {
                for (x, sample) in luma.row_mut(y)[..128].iter_mut().enumerate() {
                    let phase =
                        core::f32::consts::PI * (2 * (x % LEAF) + 1) as f32 / (2 * LEAF) as f32;
                    let wave: f32 = WAVES
                        .iter()
                        .map(|&(k, amplitude)| amplitude * (k * phase).cos())
                        .sum();
                    *sample = (FLAT + if waves { wave } else { 0.0 }).round() as u8;
                }
            }
        }
        let mut recon = Picture::new(128, 128, 0).unwrap();
        let block = Block::square(0, 0, CEILING_SPLIT_LOG2);
        let prediction = Prediction::Inter {
            reference: &reference,
            mv: Av1Mv::ZERO,
            filter: Av1Filter::Regular,
        };
        let (_, split, leaves) = backend.code_luma(
            &block,
            &prediction,
            true,
            &nc_common::Source::from(&source),
            &mut recon,
        );
        assert!(split.split, "the ceiling split applies");
        let levels = leaves
            .iter()
            .flat_map(|leaf| {
                let area = TxSize::from_log2(leaf.log2).unwrap().coded_area();
                let offset = usize::from(leaf.offset);
                backend.scratch.tree_levels[offset..offset + area].to_vec()
            })
            .collect();
        (levels, backend.planned_min_level(PlaneIndex::Y))
    }

    /// Past qindex 255 the ceiling split's leaves keep the planned step's
    /// dead zone, as a whole block does: the leaves at the coded step keep
    /// levels of 1, those planned at twice the step none below its smallest
    /// kept level. Without it the leaves coded at plain qindex 255, bits rose
    /// with the planned level and starved CBR ran to the top of its headroom
    /// (ideas ledger: av1-inter-tx-split-starved-cbr-level-overrun-open-bug).
    #[test]
    fn split_leaves_past_the_ceiling_keep_the_planned_dead_zone() {
        const PLANNED_LAMBDA_SCALE: f32 = 4.0;
        let nonzero = |levels: &[i16]| {
            levels
                .iter()
                .copied()
                .filter(|&l| l != 0)
                .collect::<Vec<_>>()
        };
        let (coded, _) = ceiling_leaf_levels(1.0);
        assert!(
            coded.iter().any(|&l| l.abs() == 1),
            "the coded step keeps levels of 1: {:?}",
            nonzero(&coded)
        );
        let (planned, min_level) = ceiling_leaf_levels(PLANNED_LAMBDA_SCALE);
        assert!(min_level > 1, "the planned step is coarser than qindex 255");
        assert!(
            planned
                .iter()
                .all(|&l| l == 0 || i32::from(l).abs() >= min_level),
            "a leaf codes a level below {min_level}: {:?}",
            nonzero(&planned)
        );
        assert!(
            planned.iter().any(|&l| l != 0),
            "the planned step still codes the strong wave"
        );
    }

    #[test]
    fn exact_luma_cache_is_keyed_and_invalidated_at_frame_boundary() {
        let mut backend = prediction_backend();
        let block = Block::square(16, 16, 4);
        let mv = Mv { x: -1, y: 3 };
        let reference = Picture::new(128, 128, 0).unwrap();
        let prediction = Prediction::Inter {
            reference: &reference,
            mv: to_av1_mv(mv),
            filter: Av1Filter::Regular,
        };
        let stats = nc_dsp::Variance { sse: 99, sum: -7 };
        backend.cache_exact_luma(&block, mv, nc_dsp::Filter::Av1, &[47; 256], stats);
        assert_eq!(backend.cached_luma_stats(&block, &prediction), Some(stats));
        for other in [Block { x: 32, ..block }, Block::square(block.x, block.y, 5)] {
            assert_eq!(backend.cached_luma_stats(&other, &prediction), None);
        }
        let other_mv = Prediction::Inter {
            reference: &reference,
            mv: to_av1_mv(Mv { x: 1, ..mv }),
            filter: Av1Filter::Regular,
        };
        assert_eq!(backend.cached_luma_stats(&block, &other_mv), None);
        backend.cache_exact_luma(&block, mv, nc_dsp::Filter::HevcLuma, &[47; 256], stats);
        assert_eq!(backend.cached_luma_stats(&block, &prediction), None);
        backend.cache_exact_luma(&block, mv, nc_dsp::Filter::Av1, &[47; 256], stats);
        let whole_pel = Prediction::Inter {
            reference: &reference,
            mv: to_av1_mv(Mv::ZERO),
            filter: Av1Filter::Regular,
        };
        backend.reuse_planned_luma_stats(&block, Mv::ZERO, stats);
        assert_eq!(backend.known_luma_stats(&block, &whole_pel), Some(stats));
        assert_eq!(backend.cached_luma_stats(&block, &whole_pel), None);
        assert_eq!(backend.known_luma_stats(&block, &prediction), Some(stats));
        backend.begin_frame(&FramePlan {
            index: 2,
            frame_type: FrameType::Key,
            quantizer: 100,
            references: nc_encoder::FrameReferences::FLAT,
            lambda_scale: 1.0,
            block_qp: false,
        });
        assert_eq!(backend.cached_luma_stats(&block, &prediction), None);
        assert_eq!(backend.known_luma_stats(&block, &whole_pel), None);
    }

    /// The transform-based key-frame leaf cost keeps flat superblocks whole
    /// and splits detail a 64x64 transform cannot code (its top half of the
    /// frequencies is never coded, AV1 §5.11.39).
    #[test]
    fn intra_leaf_cost_splits_only_uncodable_detail() {
        let mut backend = prediction_backend();
        backend.begin_frame(&FramePlan {
            index: 0,
            frame_type: FrameType::Key,
            quantizer: 100,
            references: nc_encoder::FrameReferences::FLAT,
            lambda_scale: 1.0,
            block_qp: false,
        });
        let mut source = Picture::new(128, 128, 0).unwrap();
        source.plane_mut(PlaneIndex::Y).view_mut().fill(100);
        // Top-left superblock: columns alternating 40/160, Nyquist detail.
        for y in 0..64 {
            for (x, v) in source.plane_mut(PlaneIndex::Y).view_mut().row_mut(y)[..64]
                .iter_mut()
                .enumerate()
            {
                *v = if x % 2 == 0 { 40 } else { 160 };
            }
        }
        let mut split_and_whole = |x: usize, y: usize| {
            let sb = Block::square(x, y, 6);
            let whole = backend
                .intra_leaf_cost(&nc_common::Source::from(&source), &sb)
                .unwrap();
            let split: f32 = sb
                .quadrants()
                .iter()
                .map(|child| {
                    backend
                        .intra_leaf_cost(&nc_common::Source::from(&source), child)
                        .unwrap()
                })
                .sum();
            (split, whole)
        };
        let (split, whole) = split_and_whole(0, 0);
        assert!(split < whole, "detail: split {split} vs whole {whole}");
        let (split, whole) = split_and_whole(64, 64);
        assert!(whole < split, "flat: whole {whole} vs split {split}");
    }

    #[test]
    fn cached_luma_initial_prediction_restore_and_misses_match_canonical_filter() {
        let mut backend = prediction_backend();
        let mut reference = Picture::new(128, 128, 64).unwrap();
        for y in 0..128 {
            for (x, v) in reference
                .plane_mut(PlaneIndex::Y)
                .view_mut()
                .row_mut(y)
                .iter_mut()
                .enumerate()
            {
                *v = ((x * 17 + y * 31 + (x ^ y) * 7) % 256) as u8;
            }
        }
        reference.extend_borders();
        let mut recon = Picture::new(128, 128, 0).unwrap();
        for log2_size in [3, 4, 5, 6] {
            let n = 1 << log2_size;
            for mv in [
                Mv { x: -3, y: 1 },
                Mv { x: 5, y: -7 },
                Mv { x: -300, y: 350 },
            ] {
                let block = Block::square(0, 0, log2_size);
                let prediction = Prediction::Inter {
                    reference: &reference,
                    mv: to_av1_mv(mv),
                    filter: Av1Filter::Regular,
                };
                let mut expected = vec![0; n * n];
                let mut dst = nc_common::PlaneViewMut::new(&mut expected, n, n, n).unwrap();
                inter::predict(
                    &backend.dsp,
                    reference.plane(PlaneIndex::Y),
                    0,
                    0,
                    n,
                    to_av1_mv(mv),
                    false,
                    Av1Filter::Regular,
                    &mut dst,
                );
                backend.cache_exact_luma(
                    &block,
                    mv,
                    nc_dsp::Filter::Av1,
                    &expected,
                    nc_dsp::Variance::default(),
                );
                for _ in 0..2 {
                    recon.plane_mut(PlaneIndex::Y).view_mut().fill(255);
                    backend.predict_plane(&block, PlaneIndex::Y, &prediction, &mut recon);
                    for y in 0..n {
                        assert_eq!(
                            &recon.plane(PlaneIndex::Y).view().row(y)[..n],
                            &expected[y * n..][..n]
                        );
                    }
                }
                // A different vector must follow the unchanged interpolation fallback.
                let miss = Prediction::Inter {
                    reference: &reference,
                    mv: to_av1_mv(Mv { x: mv.x + 1, ..mv }),
                    filter: Av1Filter::Regular,
                };
                backend.predict_plane(&block, PlaneIndex::Y, &miss, &mut recon);
                let actual: Vec<_> = (0..n)
                    .flat_map(|y| recon.plane(PlaneIndex::Y).view().row(y)[..n].to_vec())
                    .collect();
                backend.scratch.cached_luma = None;
                backend.predict_plane(&block, PlaneIndex::Y, &miss, &mut recon);
                for y in 0..n {
                    assert_eq!(
                        &recon.plane(PlaneIndex::Y).view().row(y)[..n],
                        &actual[y * n..][..n]
                    );
                }
            }
        }
    }
}
