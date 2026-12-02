//! The HEVC [`CodecBackend`]: IDR pictures and P pictures of 2Nx2N CUs
//! (and optionally `PART_NxN` 8x8 intra CUs).
//!
//! Per frame: one access unit holding one slice segment that covers the
//! picture — an IRAP I slice (preceded by VPS, SPS and PPS: `IDR_W_RADL`
//! for the first key frame and any that changes the SPS, otherwise `CRA_NUT`,
//! see `headers::irap_slice_header`) or a
//! `TRAIL_R` P slice predicted from the previous picture. Per CTU,
//! `coding_quadtree()` (HEVC §7.3.8.4); per CU, `coding_unit()` (§7.3.8.5)
//! with a single 2Nx2N prediction unit:
//! - intra: planar, DC or angular luma (SATD shortlist), chroma in DM mode,
//!   optionally four 4x4 prediction units and split transform trees
//!   (`backend/intra.rs`);
//! - inter: skip (merge, no residual), merge with residual, or AMVP with a
//!   motion vector difference, one reference picture.
//!
//! Transform units equal the CU up to the configured16x16 or32x32 maximum;
//! larger CUs split implicitly. An optional inter heuristic further splits
//! diffuse chroma residuals to16x16 luma TUs (§7.3.8.8), and optional
//! rate-distortion trees split any inter TU down to 8x8
//! (`backend/inter_tree.rs`).
//!
//! Decisions and reconstruction happen during the engine's partition walk;
//! the syntax is only recorded ([`crate::syntax`]). After the last CU the
//! deblocking filter and SAO run, and then the slice data is entropy coded
//! with each CTU's SAO parameters in front of it.

use crate::collocated::MotionStore;
use crate::contexts::{Contexts, SliceKind};
use crate::grid::{Cell, Grid};
use crate::predict::{Refs, most_probable};
use crate::rate::BinCosts;
use crate::sao::{self, CtbTypes, PictureSao};
use crate::scan::Scans;
use crate::transform::MAX_COEFFS;
use block_qp::BlockQp;
use inter_coding::EarlyMergeHint;
use nc_common::{Picture, PlaneIndex};
use nc_encoder::chroma_policy::ChromaPolicy;
use nc_encoder::{ChromaRamp, IntraGate};
use quantization::{DefaultScaling, FrameQuantization};
use references::{BSchedule, L1Amvp, PredictorCache};
use residual::TrellisQuant;
use std::cell::RefCell;
use std::rc::Rc;
use stress::RandomSyntax;

use nc_dsp::{Dsp, HevcForwardMode, HevcForwardStaging};
use nc_encoder::{
    Block, EncoderConfig, FrameReferences, MAX_REFERENCE_SLOTS, QuantParams, RefreshWindow,
    holds_second_reference, luma_level, uses_long_term_slot,
};

use crate::headers::{
    KeptSlot, LOG2_CTB, LOG2_MAX_TB, LOG2_MIN_CB, LONG_POC_LSB_BITS, POC_LSB_BITS, SliceDeblocking,
    StreamInfo,
};
use crate::mvpred::{DEFAULT_MERGE_CANDIDATES, MAX_MERGE_CANDIDATES, Motion, ReferenceDistances};
use crate::quant::{INTER_ROUNDING_512THS, INTRA_ROUNDING_512THS};
use crate::syntax::{CuKind, CuRecord, Item, LevelStore, TransformUnit, TuRange};

mod block_qp;
mod codec_backend;
mod coded_snapshot;
mod cu_trial;
mod final_cost;
mod inter_coding;
mod inter_tree;
mod intra;
mod key_cost;
mod leaf_alternatives;
mod loop_filter;
mod node_trial;
mod quantization;
mod rd;
mod references;
mod residual;
mod stress;

/// Side of the minimum (4x4) luma transform block: the unit of z-scan
/// availability (§6.4.1).
/// `max_transform_hierarchy_depth_inter` when inter CUs may split their
/// transforms: two levels keep every CU within `syntax::MAX_TUS` units.
const MAX_INTER_TRANSFORM_DEPTH: u8 = 2;
/// Luma samples of the largest CU (the CTU).
const CTU_SAMPLES: usize = 1 << (2 * LOG2_CTB);
/// Largest leaf CU: the CTU.
const MAX_BLOCK_LOG2: u8 = LOG2_CTB as u8;
/// HEVC's rate model: the shared QP calibration, plus the start-up
/// lookahead's first-key cap (`rate.first_key_lookahead`) of 0.5 buffers
/// under camera motion, looser than H.264's 0.3. `J_real` TRAIN, 150 f, vs
/// off: 0.5 -0.1% (pan -0.6%, worst-1% Y -0.5%, no clip worse); 0.3 -0.1%
/// with 5 of 18 clips worse at low rate (texture +0.2%).
///
/// QP cadence 1.2x the engine's, re-tuned once MS-SSIM was scored on every
/// frame instead of every 4th (which saw mostly base frames). `J_real`
/// (k 0.1) vs 1.0: TRAIN 18 clips -1.9%, VAL 11 clips -1.1%, held-out
/// (`broad_independent_v1`, 13 clips, every class) -0.3%, no guard; 1.4
/// gains more on the mean but trips worst-1% VMAF (+8% proxy-6:
/// `static_cam22` +27%), 0.5 WORSE (+6%). HEVC Fast (k 0.6): TRAIN -1.3%,
/// VAL -1.1%; the old hevc-better preset: TRAIN -0.1%, VAL -0.6%. Both VALs sit on the
/// worst-1% VMAF guard (+2.0 / +2.1%): the stronger cadence's coarser leaf
/// windows (`lowlight_pp22_049`, `pan_bdd_00cef86b` +7%), with 8 of 11 clips
/// better on the mean and no flicker or pulse change; adopted. Long GOP
/// (900 f, one key): chirla, crowd and pan within -0.01..+0.21 dB Y per
/// third.
const RATE_MODEL: nc_encoder::RateModel = nc_encoder::RateModel {
    // The first key's prior (2026-11-30): 0.08 x the first key's median spend of its plan,
    // 0.78 at R2's 12-frame cap (30 history clips x 4 CBR rates, medium), so it spends
    // about all of it (docs/analysis/key-size-regression-2026-11-30.md section 6).
    first_key_bits_per_pixel: 0.062,
    cadence_scale: 1.2,
    first_key_lookahead: 0.5,
    first_key: Some(nc_encoder::first_key_model::FirstKeyCalibration {
        weights: [
            0.640_684, 0.926_629, 0.12901, 0.476_181, 0.152_473, -0.77976, 0.420_794, 0.455_062,
            0.398_692,
        ],
        fast_bias: 0.000_763,
    }),
    ..nc_encoder::RateModel::QP
};
/// QP range of 8-bit HEVC.
const QP_MIN: u32 = 0;
const QP_MAX: u32 = 51;
/// Lagrange multiplier at QP 12 in squared-error units per bit; it doubles
/// every 3 QP (the HM model, λ = 0.57 · 2^((QP − 12) / 3)).
const LAMBDA_AT_QP12: f32 = 0.57;
/// Quantiser rounding offsets are in 512ths of a step.
const ROUNDING_UNITS_PER_STEP: f32 = 512.0;
/// Fixed-QP key-frame QP offset at the 60-frame reference period
/// (`nc_encoder::fixed_qp_key_offset`). Fitted to the quick clips with SAO
/// on: 12 is best at 60 frames (2 s), 15 at 300 frames (10 s).
const KEY_QP_OFFSET_AT_REFERENCE: f64 = 12.0;
/// Approximate signalling cost of the CU-level syntax, in bits, for mode
/// ranking only.
mod cost {
    /// `cu_skip_flag` (P slices).
    pub const SKIP_FLAG: f32 = 1.0;
    /// `pred_mode_flag` + `part_mode`.
    pub const MODE_AND_PART: f32 = 2.0;
    /// `merge_flag` or `mvp_l0_flag`.
    pub const FLAG: f32 = 1.0;
    /// DC intra: MPM flag and index, chroma mode.
    pub const INTRA_DC: f32 = 4.0;
    /// `inter_pred_idc` of a B-slice AMVP unit: one bin for `PRED_BI`, two
    /// for `PRED_L0` (§9.3.4.2.2).
    pub const INTER_PRED_IDC_BI: f32 = 1.0;
    pub const INTER_PRED_IDC_UNI: f32 = 2.0;
    /// `ref_idx_l0` of a slice with two references (§9.3.3.2 truncated
    /// rice, cMax 1): one context-coded bin.
    pub const REF_IDX: f32 = 1.0;
    /// `merge_idx` (§9.3.3.2 truncated rice, cMax `candidates` − 1): one
    /// bin per index step, the last index needing no terminating bin.
    pub fn merge_idx(idx: usize, candidates: usize) -> f32 {
        (idx + 1).min(candidates - 1) as f32
    }
}

/// The SAO components and their decision settings (`hevc.sao_*`).
fn sao_components_of(params: &HevcParams) -> sao::Components {
    sao::Components {
        luma: params.sao_luma >= 0.5,
        chroma: params.sao_chroma >= 0.5,
        luma_lambda_scale: f64::from(params.sao_luma_lambda_scale),
        stats_row_step: params.sao_stats_row_step.round() as usize,
        skip_unchanged: params.sao_skip_unchanged >= 0.5,
        search: sao::TypeSearch {
            band: params.sao_band >= 0.5,
            interval: params.sao_search_interval.round().max(1.0) as u64,
        },
    }
}

/// The `hevc.*` settings of non-base frames: the stream's, overlaid with
/// its `nonbase.hevc.*` values (`frame_role.rs`).
fn nonbase_params(config: &EncoderConfig) -> HevcParams {
    let (nonbase, ordinary) = config.params.split_prefix(nc_encoder::NONBASE_PREFIX);
    HevcParams::from_overrides(&ordinary.overlaid_with(&nonbase))
}

/// `hevc.still_skip_limit_scale` while `hevc.still_skip` is on, else 0.
/// How inter pictures are coded: generalised B slices when the engine tries
/// low-delay bi-prediction (`decision.bi_pair`), else P slices.
fn inter_slice_of(params: &nc_encoder::ParamOverrides) -> SliceKind {
    if nc_encoder::DecisionParams::from_overrides(params).bi_pair >= 0.5 {
        SliceKind::Bi
    } else {
        SliceKind::Predicted
    }
}

fn still_skip_limit_scale(params: &HevcParams) -> f32 {
    if params.still_skip >= 0.5 {
        params.still_skip_limit_scale
    } else {
        0.0
    }
}

/// The staged (AV1-butterfly) passes of the 16- and 32-point forwards:
/// rows (`hevc.fast_forward16`, `hevc.fast_forward32`) and, on top of the
/// 32-point rows, columns (`hevc.fast_forward32_columns`); and whether the
/// exact column pass skips proven-zero column groups
/// (`hevc.forward_zero_columns`, [`HevcForwardMode::zero_columns`]); and
/// which sizes keep only their low frequencies on inter residuals
/// (`hevc.partial_forward`, [`HevcForwardMode::low_frequencies`]).
#[derive(Debug, Clone, Copy)]
struct FastForward {
    mode16: HevcForwardMode,
    mode32: HevcForwardMode,
    partial16: bool,
    partial32: bool,
}

impl FastForward {
    fn new(params: &HevcParams) -> Self {
        let zero_columns = params.forward_zero_columns >= 0.5;
        let mode = |staging| HevcForwardMode {
            staging,
            zero_columns,
            low_frequencies: false,
        };
        Self {
            // No 16-point column lever: see `fast_forward32_columns`.
            mode16: mode(Self::staging_of(params.fast_forward16, 0.0)),
            mode32: mode(Self::staging_of(
                params.fast_forward32,
                params.fast_forward32_columns,
            )),
            partial16: params.partial_forward >= 1.5,
            partial32: params.partial_forward >= 0.5,
        }
    }

    /// From the rows and columns levers of one size.
    fn staging_of(rows: f32, columns: f32) -> HevcForwardStaging {
        match (rows >= 0.5, columns >= 0.5) {
            (false, _) => HevcForwardStaging::Exact,
            (true, false) => HevcForwardStaging::Rows,
            (true, true) => HevcForwardStaging::RowsAndColumns,
        }
    }

    /// The mode of an `n`-point forward; `partial` allows the low-frequency
    /// one.
    fn mode(self, n: usize, partial: bool) -> HevcForwardMode {
        let (mode, sized_partial) = match n {
            16 => (self.mode16, self.partial16),
            32 => (self.mode32, self.partial32),
            _ => return HevcForwardMode::EXACT,
        };
        HevcForwardMode {
            low_frequencies: partial && sized_partial,
            ..mode
        }
    }
}

/// Exact engine prediction stored directly in the reusable luma CU buffer.
#[derive(Debug, Clone, Copy)]
struct CachedLuma {
    block: Block,
    motion: Motion,
    filter: nc_dsp::Filter,
    frame_index: u64,
}

/// The coded picture size for a visible `width` x `height`: whole minimum
/// coding blocks (`pic_width_in_luma_samples` must be a multiple of
/// `MinCbSizeY`, §7.4.3.2.1).
fn coded_picture_size(width: usize, height: usize) -> (usize, usize) {
    let min_cb = 1usize << LOG2_MIN_CB;
    (
        width.next_multiple_of(min_cb),
        height.next_multiple_of(min_cb),
    )
}

/// The HEVC backend.
#[derive(Debug)]
pub struct HevcBackend {
    info: StreamInfo,
    slice: SliceKind,
    /// QP of the current slice.
    qp: i32,
    /// Picture order count of the current picture (0 at each IDR; CRA
    /// pictures keep counting).
    poc: u32,
    /// Frame index of the most recent IDR picture (POC origin).
    key_index: u64,
    /// The VPS and SPS of the coded video sequence (the last IDR's); a key
    /// frame with the same ones is a CRA picture.
    sequence_sets: Option<Vec<u8>>,
    /// Whether the current key frame is an IDR picture.
    idr: bool,
    frame_index: u64,
    /// Intra-refresh window of the current frame (`CodecBackend::set_refresh`).
    refresh: Option<RefreshWindow>,
    scans: Scans,
    /// Context states used for rate estimates during decisions (the slice's
    /// initial states; the real coding pass starts from these too).
    contexts: Contexts,
    /// The slice data recorded so far.
    items: Vec<Item>,
    /// In-frame rate control's running estimate of `items`
    /// (`CodecBackend::coded_bits`), priced once each.
    item_pricing: Option<ItemPricing>,
    /// SAO decision of the current picture (made behind coding,
    /// `loop_filter.rs`).
    sao: Option<PictureSao>,
    /// Per-CTB SAO types of the last committed SAO search frame, for reuse.
    sao_classes: Vec<CtbTypes>,
    /// This picture's searched types, which become `sao_classes` in
    /// `commit_frame` (the recode contract: a re-coded or discarded coding
    /// must not change what later pictures reuse).
    pending_sao_classes: Option<Vec<CtbTypes>>,
    /// The SAO search's outcome per CTB against the last picture's types
    /// (`nc_encoder::FilterOutcome`).
    sao_outcome: nc_encoder::OutcomeTracker<CtbTypes>,
    /// The SAO decision and filtering of the picture being coded, rows
    /// behind coding (`loop_filter.rs`).
    sao_rows: Option<loop_filter::SaoRows>,
    /// SAO's filter, its buffers kept from picture to picture.
    sao_filter: sao::RowApply,
    /// The engine's usage gate for this frame's SAO statistics
    /// (`filter.usage_*`, `nc_encoder::UsageGate`).
    sao_usage: Option<nc_encoder::UsageGate>,
    grid: Grid,
    /// Each reference slot's motion: the collocated motion for TMVP.
    motion: MotionStore,
    /// The current picture's place in the temporal structure.
    references: FrameReferences,
    /// The slice's reference list (`refs.second` adds a second entry).
    reference_list: ReferenceDistances,
    /// `ref_idx_l0` the engine is deciding or coding the current CU with
    /// (`CodecBackend::select_reference`).
    active_ref: u8,
    /// How inter pictures are coded: P slices, or with `decision.bi_pair`
    /// generalised B slices (both lists the same past pictures), so the
    /// engine may code low-delay bi-prediction
    /// ([`ReferenceChoice::PrimaryPair`], and [`ReferenceChoice::Compound`]
    /// with a second reference).
    inter_slice: SliceKind,
    /// When inter pictures fall back to P slices (`hevc.b_slice_*`).
    b_schedule: BSchedule,
    /// List 1's AMVP list of the block last priced for bi-prediction,
    /// dropped whenever the coded grid changes (`record_cu`,
    /// `restore_coded`): the list derives from the neighbours' motion.
    l1_amvp: Option<L1Amvp>,
    /// List 0's centred 14-bit prediction of a bi-predicted CU (reused).
    bi_first: Vec<i16>,
    /// POC of the picture each reference slot holds (checks the SPS
    /// reference picture sets against the engine's structure).
    slot_poc: [u32; MAX_REFERENCE_SLOTS],
    /// The slot of the long-term reference, when one is kept.
    long_term_slot: usize,
    /// POC of the picture the stream names as a long-term picture
    /// (`long_term_ref_pics_present_flag`), once a picture has.
    long_term_poc: Option<u32>,
    next_cu: u32,
    next_tu: u32,
    current: PredictorCache,
    /// Key frames are coded this many QP finer than P frames.
    rate_control_enabled: bool,
    key_qp_offset: i32,
    /// Forward quantiser rounding offsets (1/512 step), intra and inter,
    /// for luma and for chroma.
    rounding: [(i32, i32); 2],
    /// Multiple of HM's λ (`hevc.lambda_scale`).
    lambda_scale: f32,
    /// Boxed: a block QP swaps it with a parked one per CU
    /// (`block_qp.rs`), and by value each swap moved its 792 bytes.
    frame_quantization: Box<FrameQuantization>,
    /// The default scaling lists' steps while `hevc.scaling_list` is on.
    default_scaling: Option<Rc<DefaultScaling>>,
    /// Per-CU QPs (`cu_qp_delta`), once the engine enables block QP.
    block_qp: Option<BlockQp>,
    column_zero_scale: f32,
    fast_forward: FastForward,
    pre_transform_zero_scale: f32,
    tu16_chroma_concentration_q16: u32,
    /// Minimum scan gap before a trailing ±1 level is dropped (0: never).
    shave_gap: usize,
    /// SAO components and luma λ multiple (`hevc.sao_*`).
    sao_components: sao::Components,
    /// Pixel kernels (motion compensation), chosen for this CPU.
    dsp: Dsp,
    /// Inter prediction of the current CU, per plane (allocated once).
    inter_pred: [Vec<u8>; 3],
    cached_luma: Option<CachedLuma>,
    /// The luma modes of the key-frame CU last asked about by
    /// [`CodecBackend::intra_alternatives`], the mode search's choice first.
    key_luma_ranking: Option<(Block, Vec<(u8, f32)>)>,
    early_merge_lambdas: f32,
    /// How P-frame intra CUs choose their luma mode
    /// (`hevc.coarse_inter_intra`, `hevc.inter_intra_dc_only`).
    inter_intra: InterIntraSearch,
    /// How key-frame intra CUs choose their luma mode: `Full`, or `Coarse`
    /// (`hevc.key_intra_coarse`).
    key_intra: InterIntraSearch,
    early_merge: Option<EarlyMergeHint>,
    /// `hevc.still_skip` and its limit scale (0 = off).
    still_skip_limit_scale: f32,
    /// The CU `try_static_skip` accepted: the next `encode_block` codes it
    /// with no residual.
    still_skipped: Option<(usize, usize)>,
    /// The encoder information SEI RBSP written after every IRAP
    /// picture's parameter sets (`CodecBackend::set_encoder_info`).
    encoder_info: Option<Vec<u8>>,
    /// Transform-block scratch (allocated once; only the `n * n` prefix a
    /// block uses is touched, so no per-block clearing of 32x32 buffers).
    scratch: RefCell<Scratch>,
    /// Levels of every coded transform block of the picture.
    level_store: RefCell<LevelStore>,
    /// Transform units of every recorded CU of the picture, in coding order
    /// (each CU's [`TuRange`] points here; cleared per picture).
    tu_store: Vec<TransformUnit>,
    /// The current slice's deblocking control ([`SliceDeblocking::Fixed`]
    /// unless `hevc.deblock_inter` is 0 or in the syntax stress test).
    deblocking: SliceDeblocking,
    /// `hevc.deblock_inter`: P slices are deblocked.
    deblock_inter: bool,
    /// `debug.random_decisions` only (`CodecBackend::enable_random_decisions`):
    /// random syntax choices replace the backend's own.
    random: Option<RandomSyntax>,
    /// The frame's texture-energy term (`psy.rd_strength`), which the final
    /// stage's pricing adds to its luma distortion (`final_cost.rs`,
    /// `nc_encoder::PsyRd`); `None` while off.
    psy_rd: Option<nc_encoder::PsyRd>,
    /// The final decision stage's pricing scratch (`final_cost.rs`).
    final_scratch: final_cost::FinalScratch,
    /// Bin costs of the CABAC rate estimates (`crate::rate`).
    bin_costs: BinCosts,
    /// The optional intra/inter coding tools.
    tools: CodingTools,
    /// `quant.trellis`: trellis quantisation of every coded transform block.
    trellis: Option<TrellisQuant>,
    /// `quant.rd_trim`: rate-aware trimming of the coded (winning) blocks'
    /// plain luma levels, where the trellis would run, while it is off.
    rd_trim: Option<nc_encoder::RateTrim>,
    /// While the frame has light superblocks (`set_light_params`), the
    /// per-block settings not in use.
    alternate: Option<Alternate>,
    /// The engine's whole-CU pricing trial in progress (`cu_trial.rs`).
    cu_trial: cu_trial::CuTrial,
    /// The partition search's open node trials (`backend/node_trial.rs`).
    node_trials: node_trial::NodeTrials,
    /// The luma mode search of intra CUs coded in a pricing trial
    /// (`hevc.trial_full_intra`: the full one), or `None` to keep the
    /// P-frame search.
    trial_intra_search: Option<InterIntraSearch>,
    /// `hevc.intra_rd_candidates`: luma modes of the full intra search
    /// priced by transform cost (1: the SATD-best is taken).
    intra_rd_candidates: usize,
    /// The staged intra decision's first cut (`decision.intra_stage_*`):
    /// where on, it replaces `intra_rd_candidates`.
    intra_stage: nc_encoder::IntraStage,
    /// Shared quantizer gates (`gate.partial_transform_min_quantizer`).
    gates: nc_encoder::GateParams,
}

/// The settings HEVC reads per CU, swapped between light and regular
/// superblocks (`nc_encoder` `effort_class.rs`).
#[derive(Debug)]
struct BlockSettings {
    tools: CodingTools,
    trellis: Option<TrellisQuant>,
    fast_forward: FastForward,
    column_zero_scale: f32,
    pre_transform_zero_scale: f32,
    shave_gap: usize,
    early_merge_lambdas: f32,
    inter_intra: InterIntraSearch,
}

impl BlockSettings {
    /// The light settings of `overrides`. The parameter sets fix whether
    /// transform trees and `NxN` intra may be coded at all (`regular`'s
    /// tools): a light CU may drop those searches, never add them.
    fn light(overrides: &nc_encoder::ParamOverrides, regular: &CodingTools) -> Self {
        let params = HevcParams::from_overrides(overrides);
        let light = CodingTools::new(
            &params,
            &nc_encoder::DecisionParams::from_overrides(overrides),
        );
        Self {
            tools: CodingTools {
                inter_tu_split: light.inter_tu_split && regular.inter_tu_split,
                inter_tu_split_spread: light.inter_tu_split_spread,
                inter_tu_split_min_cost: light.inter_tu_split_min_cost,
                intra_nxn: light.intra_nxn.open_if(regular.intra_nxn.is_open()),
                ..*regular
            },
            trellis: TrellisQuant::from_params(&QuantParams::from_overrides(overrides)),
            fast_forward: FastForward::new(&params),
            column_zero_scale: params.column_zero_scale,
            pre_transform_zero_scale: params.pre_transform_zero_scale,
            shave_gap: params.shave_gap.round() as usize,
            early_merge_lambdas: params.early_merge_lambdas,
            inter_intra: InterIntraSearch::new(&params),
        }
    }
}

/// The per-CU settings the backend is not coding with: the light ones while
/// it codes a regular superblock, the regular ones while it codes a light
/// one.
#[derive(Debug)]
struct Alternate {
    settings: BlockSettings,
    /// Whether the backend's own settings are the light ones.
    light_in_use: bool,
}

/// Which quantiser codes a transform block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Quantisation {
    /// The plain dead-zone quantiser: a rate-distortion trial whose result
    /// may be discarded.
    Plain,
    /// The block as it will be coded: the trellis where `quant.trellis`
    /// enables it for the slice and plane (winner only, as x264's
    /// `trellis 1`; trials keep the plain quantiser).
    Final,
}

/// The QP whose quantisation step is one sample (`Qstep = 2^((qp − 4) / 6)`,
/// HEVC §8.6.2 with flat scaling lists).
const QSTEP_UNIT_QP: i32 = 4;

/// Where a transform block's prediction comes from, and so what an
/// uncoded block's reconstruction needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Predicted {
    /// Intra prediction: an uncoded block copies its prediction.
    Intra,
    /// Inter prediction: an uncoded block copies its prediction.
    Inter,
    /// Inter prediction already placed in the reconstruction for the whole
    /// CU: an uncoded block leaves it there.
    InterInPlace,
}

/// The luma mode search of intra CUs (P frames; key frames use `Full` or
/// `Coarse`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InterIntraSearch {
    /// The key frames' search (angular sweep and refinement).
    Full,
    /// Planar, DC, pure horizontal/vertical and the MPMs; no trials.
    Coarse,
    /// DC (the mode the engine's intra test priced), no search or trials,
    /// for CUs up to `2^max_log2`; larger CUs search as [`Self::Coarse`].
    /// With `smooth` (`hevc.inter_intra_smooth`) the CUs up to that size
    /// take planar or DC, the cheaper by SATD, otherwise as DC.
    DcOnly { max_log2: u8, smooth: bool },
}

impl InterIntraSearch {
    /// The key-frame search (`hevc.key_intra_coarse`).
    fn key(params: &HevcParams) -> Self {
        if params.key_intra_coarse >= 0.5 {
            Self::Coarse
        } else {
            Self::Full
        }
    }

    fn new(params: &HevcParams) -> Self {
        if params.inter_intra_dc_only >= 0.5 {
            Self::DcOnly {
                max_log2: params.inter_intra_dc_only_max_log2.round() as u8,
                smooth: params.inter_intra_smooth >= 0.5,
            }
        } else if params.coarse_inter_intra >= 0.5 {
            Self::Coarse
        } else {
            Self::Full
        }
    }
}

/// The optional coding tools (`hevc.intra_*`, `hevc.inter_tu_*`).
#[derive(Debug, Clone, Copy)]
struct CodingTools {
    /// `hevc.intra_leaf_cost`: key-frame CU sizes are planned.
    intra_leaf_cost: bool,
    /// `PART_NxN`'s gate on the 2Nx2N CU's cost (`decision.intra_split_lambdas`
    /// λ per sample), closed with `hevc.intra_nxn` 0.
    intra_nxn: IntraGate,
    /// The key frames' multiple of that gate
    /// (`decision.intra_split_key_scale`).
    intra_nxn_key_scale: f32,
    /// `hevc.intra_tu_split_spread` and `_min_cost` (the depth is in the
    /// SPS).
    intra_tu_split_spread: f32,
    intra_tu_split_min_cost: f32,
    /// `hevc.inter_tu_split` and its spread gate.
    inter_tu_split: bool,
    inter_tu_split_spread: f32,
    inter_tu_split_min_cost: f32,
}

impl CodingTools {
    /// The tools of `params`, with the shared `PART_NxN` gate of
    /// `decision`: HEVC has no fixed form, so a multiple of 0 tries
    /// `PART_NxN` on every 8x8 CU.
    fn new(params: &HevcParams, decision: &nc_encoder::DecisionParams) -> Self {
        Self {
            intra_leaf_cost: params.intra_leaf_cost >= 0.5,
            intra_nxn: IntraGate::new(decision.intra_split_lambdas, 0.0)
                .open_if(params.intra_nxn >= 0.5),
            intra_nxn_key_scale: decision.intra_split_key_scale,
            intra_tu_split_spread: params.intra_tu_split_spread,
            intra_tu_split_min_cost: params.intra_tu_split_min_cost,
            inter_tu_split: params.inter_tu_split >= 0.5,
            inter_tu_split_spread: params.inter_tu_split_spread,
            inter_tu_split_min_cost: params.inter_tu_split_min_cost,
        }
    }
}

/// Working buffers of [`HevcBackend::code_residual`].
#[derive(Debug)]
struct Scratch {
    /// The luma prediction the smooth P-frame intra choice
    /// (`hevc.inter_intra_smooth`) built for the first transform block of
    /// its CU, at `(x, y, n)` with `mode`: that block's coding takes it
    /// instead of gathering the references and predicting again.
    smooth_prediction: Option<((usize, usize, usize), u8)>,
    smooth_samples: Box<[u8; MAX_COEFFS]>,
    residual: Box<[i16; MAX_COEFFS]>,
    levels: Box<[i16; MAX_COEFFS]>,
    coeffs: Box<[i16; MAX_COEFFS]>,
    scaled: Box<[i16; MAX_COEFFS]>,
    decoded: Box<[i16; MAX_COEFFS]>,
}

impl Default for Scratch {
    fn default() -> Self {
        Self {
            smooth_prediction: None,
            smooth_samples: Box::new([0; MAX_COEFFS]),
            residual: Box::new([0; MAX_COEFFS]),
            levels: Box::new([0; MAX_COEFFS]),
            coeffs: Box::new([0; MAX_COEFFS]),
            scaled: Box::new([0; MAX_COEFFS]),
            decoded: Box::new([0; MAX_COEFFS]),
        }
    }
}

nc_encoder::param_group! {
    /// HEVC backend heuristics: quantiser dead zones, chroma QP and the
    /// in-loop filters' strength (perceptual vs PSNR trade-offs).
    pub struct HevcParams ("hevc") {
        // Optional TU16 trades transform work for compression: native CPU
        // -20.64%/-9.95% (bodycam/crowd); full TRAIN BD +4.886% PSNR,
        // -0.673% VMAF. Bodycam PSNR class +14.19%; keep TU32 default.
        max_transform_log2: LOG2_MAX_TB as f32, [4.0, LOG2_MAX_TB as f32],
            "largest luma transform log2:4 uses16x16,5 uses32x32; smaller trades compression for transform speed",
        tu16_chroma_concentration: 0.5, [0.0, 1.0],
            "optional inter TU16 when chroma low-frequency energy fraction is below threshold;0 disables",
        // Default -3. Staged TRAIN proxy-6 (150f) PSNR-YUV / VMAF v1 BD: -3 vs
        // 0 -4.97% / -4.87% (VAL-150 -3.88% / -7.24%, long-GOP -1.80% /
        // -1.49%). -6 vs -3 won TRAIN (-3.25% / -2.45%) but on
        // bodycam_airport, measured with a cap-safe QP grid, it costs +15% bits
        // at matched QP and +8.9% PSNR-YUV BD for no VMAF gain (a hidden
        // per-class loss), so -6 is not the default.
        chroma_qp_offset: -3.0, [-12.0, 12.0],
            "pps_cb/cr_qp_offset: higher spends fewer bits on chroma, more on luma",
        // As AV1's, VP9's and AV2's (`nc_encoder::coarse_chroma_extra`): the finer
        // chroma offset fades out at fine quantisers, where it cost the
        // direct loop at high rates. Off (0): not adopted, 2026-11-28,
        // HEVC Medium 26..34: loop -5.4 % BD at 4-9 Mbit/s, but pool quick
        // L1 J +1.21 %; 14..22 +0.15 % (docs/analysis/
        // rate-scaling-audit-2026-11-28.md section 9).
        chroma_qp_offset_coarse: 0.0, [-12.0, 0.0],
            "extra chroma QP offset reached at hevc.chroma_qp_offset_coarse_end, ramped linearly from zero at hevc.chroma_qp_offset_coarse_start (slice_cb/cr_qp_offset; 0 off): with hevc.chroma_qp_offset 0, chroma is finer only at coarse QPs",
        chroma_qp_offset_coarse_start: 26.0, [0.0, 51.0],
            "picture QP at which hevc.chroma_qp_offset_coarse starts to apply",
        chroma_qp_offset_coarse_end: 34.0, [1.0, 51.0],
            "picture QP from which the whole hevc.chroma_qp_offset_coarse applies",
        intra_rounding: INTRA_ROUNDING_512THS as f32, [0.0, 256.0],
            "intra quantiser rounding offset (1/512 step, HM 171): lower widens the dead zone",
        inter_rounding: INTER_ROUNDING_512THS as f32, [0.0, 256.0],
            "inter quantiser rounding offset (1/512 step; HM 85, default 128 keeps texture SVT keeps): lower widens the dead zone",
        chroma_inter_rounding: INTER_ROUNDING_512THS as f32, [0.0, 256.0],
            "inter chroma quantiser rounding offset (1/512 step): higher keeps the colour detail VMAF's chroma feature measures",
        // MaxNumMergeCand: more spatial (and the temporal) candidates for
        // merge and skip, each ranked by mode decision and costing about a
        // bypass bin more to index. VVC's six-candidate list (with TMVP)
        // measured -1.9% J_real at +6.9% instructions (docs/handoff/vvc.md
        // "vvc-tmvp"); HEVC P slices have no history or pairwise candidates.
        merge_candidates: DEFAULT_MERGE_CANDIDATES as f32, [1.0, MAX_MERGE_CANDIDATES as f32],
            "merge candidates per P slice (MaxNumMergeCand, HEVC §7.4.7.1): more cheap vectors for skip and merge, a slightly longer merge_idx",
        sao_luma: 1.0, [0.0, 1.0],
            "luma SAO on (1) or off (0)",
        sao_chroma: 1.0, [0.0, 1.0],
            "chroma SAO on (1) or off (0)",
        /// The default scaling lists (Table 7-5, 7-6: two SPS bits,
        /// `scaling_list_enabled_flag` 1 without list data), on every rung:
        /// c2d47c6f5 replayed through the timed front gate (2026-11-29, dev
        /// screen on d59c940fb, 12 clips, CBR ladder, 150 f and 600 f; score
        /// dJ + k dCPU, c8i / c8g, on each rung's accepted state): medium dJ
        /// -2.04 %, -2.09 [-3.07, -1.24] / -1.94 [-2.94, -1.07]; fast -1.88 %,
        /// -1.38 [-3.06, -0.35] / -0.66 [-2.32, +0.32]; faster -1.53 %, -1.02
        /// [-1.84, -0.19] / -0.18 [-1.07, +0.74]; slow, slower and veryslow with
        /// their psychovisual quantisation (preset comments). A perceptual
        /// trade: PSNR-YUV loses, VMAF v1 and MS-SSIM gain.
        scaling_list: 1.0, [0.0, 1.0],
            "1 quantises with HEVC's default scaling lists (Table 7-6: 8x8 to 32x32 steps up to 7.2x coarser at high frequencies intra, 5.7x inter; 4x4 flat), signalled in the SPS",
        // Default 4 (as Fast): TRAIN proxy-6 (150f) PSNR-YUV / VMAF v1 BD
        // +0.51% / +0.75% vs 2 for -2.7% instructions (crowd09 / city): J = -1.0.
        sao_stats_row_step: 4.0, [1.0, 4.0],
            "sample every Nth row for SAO statistics; higher trades decision precision for speed",
        // A Fast lever (default off, streams unchanged). Fast P instructions
        // (callgrind, 13 f): lowlight_city_night QP 43 -8.4%, bodycam_bc1
        // QP 47 -2.5%, crowd09 QP 47 -2.8%; bytes at the same QP within 0.04%.
        sao_skip_unchanged: 0.0, [0.0, 1.0],
            "1 switches SAO off without statistics in P-frame CTBs whose CUs are all skipped (they copy already filtered samples): faster",
        // Off: VC-1K 6 (fixed QP, 150 f) J -0.0 [-0.3, +0.3] for +2.6%
        // instructions (band statistics; KristenAndSara 720p QP 38).
        sao_band: 0.0, [0.0, 1.0],
            "1 evaluates SAO band offset (position search, §8.7.3.2) beside the four edge classes on searched pictures",
        // 4: searching every picture (1) gained VC-1K 6 J -0.6 [-1.0, -0.1]
        // for +4.7% instructions (edge statistics of all four classes).
        sao_search_interval: 4.0, [1.0, 8.0],
            "SAO types are searched on key pictures and every Nth picture (by POC), reused with re-derived offsets in between: higher is faster, coarser SAO",
        sao_luma_lambda_scale: 1.0, [0.25, 16.0],
            "λ multiple for luma SAO decisions: higher applies fewer luma offsets (less smoothing)",
        deblock_beta_offset: 0.0, [-6.0, 6.0],
            "pps_beta_offset_div2: higher treats more edges as blocking (more filtering)",
        deblock_tc_offset: 0.0, [-6.0, 6.0],
            "pps_tc_offset_div2: higher allows larger deblocking corrections",
        /// A speed lever for the Pareto search: the deblocking filter is
        /// about 6% of HEVC P-frame instructions (crowd09, QP 42). Off, P
        /// slices override the PPS (`deblocking_filter_override_flag`,
        /// `slice_deblocking_filter_disabled_flag`, §7.3.6.1); key frames
        /// keep it.
        /// Per-picture slice type under `decision.bi_pair`: a B slice
        /// whose bi-predicted share falls below this sends the next
        /// `hevc.b_slice_retry` inter pictures as P slices (no
        /// `inter_pred_idc` on uni units), then B again.
        b_slice_min_share: 0.0, [0.0, 1.0],
            "with decision.bi_pair: a B picture whose bi-predicted inter area share is below this codes the next hevc.b_slice_retry inter pictures as P (0: every inter picture B)",
        b_slice_retry: 8.0, [1.0, 64.0],
            "with hevc.b_slice_min_share: P pictures before B slices are tried again",
        deblock_inter: 1.0, [0.0, 1.0],
            "1 deblocks P slices; 0 switches the filter off on them (faster, blockier P frames)",
        lambda_scale: 1.0, [0.25, 4.0],
            "multiple of HM's λ for mode decisions and SAO: lower codes more residual (fewer skips)",
        column_zero_scale: 1.0, [1.0, 4.0],
            "intermediate-column zero bound multiplier: higher skips more residual detail for speed;1 is exact",
        // Default 1 for both (as Fast): TRAIN proxy-6 (150f) PSNR-YUV / VMAF
        // v1 BD -0.20% / -0.11% vs 0 for -0.9% instructions: J = -0.7.
        fast_forward16: 1.0, [0.0, 1.0],
            "encoder-only staged16-point row approximation retaining column zero bound",
        fast_forward32: 1.0, [0.0, 1.0],
            "encoder-only staged32-point row approximation retaining column zero bound",
        // Staged 32-point columns on top of staged rows (needs the rows
        // lever on): relative coefficient error 1.0% against 0.73% for rows
        // alone (codec_txfm tests); the 2-D DC stays exact. Jetson
        // (crowd 720p HEVC Fast QP 47): staged32_bounded 2.69% -> 1.72% of
        // cycles. Staged 16-point columns saved nothing there (6.46% ->
        // 6.56%), so they have no lever. Default off (byte-identical)
        // until screened.
        fast_forward32_columns: 0.0, [0.0, 1.0],
            "encoder-only staged32-point column approximation on top of staged rows",
        // Skip the exact column pass's 8-column groups the bound proves
        // all quantise to zero, writing zero coefficients (levels unchanged;
        // sign hiding and the trellis see zeros there). Applies with staged
        // rows (`fast_forward16/32`). Lowlight 360p HEVC Fast: the upper
        // eight columns of 57-85% of transformed 16x16 blocks qualify.
        // Default on: on vs off was byte-identical in 48/48 encodes (HEVC
        // Default and Fast, 8 clips, QP 32/40/47, 60f); P instructions at
        // QP 42 -1.0% Default / -1.7% Fast (x86), Jetson Fast -0.9..-1.8%.
        forward_zero_columns: 1.0, [0.0, 1.0],
            "encoder-only: zero proven-zero column groups of the staged-row forward instead of computing them",
        // SVT-AV1's partial-frequency forward (`av1.partial_forward`) for
        // inter residuals: only the low quarter of the coefficients is
        // computed and coded; block-QP refinements keep every frequency
        // (static_recovery.rs: HEVC Faster's static half stayed 8 dB short
        // after a starved key without that exception). Off in Default and
        // Fast.
        partial_forward: 0.0, [0.0, 2.0],
            "inter residuals keep only their low-frequency quarter: 1 32x32 transforms, 2 also 16x16 (faster, loses fine detail)",
        // Optional0.03: three native150f paired rounds save1.52% lowlight,
        // 3.83% MEVA and5.76% crowd CPU. Same three TRAIN4-QP curves cost
        // Full21 TRAIN PSNR/V1 BD+1.525%/+1.161%; held-out+.771%/+.011%.
        // TRAIN crowd027 V1+7.976%; crowd-low noise -2.476V1 at200kbps.
        // Default off; Fast selects .03. See HEVC handoff for full evidence.
        // Default 1: HEVC Default TRAIN proxy-6 (150f) PSNR-YUV / VMAF v1 BD
        // +0.24% / +0.56% for -3.7% (crowd09) / -0.6% (city) instructions:
        // J = -0.86. Full TRAIN confirmation follows.
        coarse_inter_intra: 1.0, [0.0, 1.0],
            "1 limits P-frame intra CUs to planar, DC, pure horizontal/vertical and the MPMs (no angular sweep): faster, coarser intra",
        // A Fast lever (default off, streams unchanged): it skips the
        // coarse P-frame mode search. Fast QP 47 P instructions -5.4%
        // crowd09 / -4.6% bodycam_bc1 for +0.9% / +0.3% bytes at the same
        // QP (callgrind, 13 frames). J_real (preset agent, CBR TRAIN-6 60f vs
        // SVT M12): every class -9..-35%, but bodycam worst-1% Y +29.9% vs
        // shipped Fast's +24.7% (allowance +5).
        // A Fast lever (default off, streams unchanged). Fast key-frame
        // instructions (callgrind) -19% lowlight_city_night QP 43 / -26%
        // bodycam_bc1 / -24% crowd09 QP 47, for key bytes +1.6% / +2.4% /
        // +8.8% at the same QP.
        // Whole-CU pricing (engine `cu_pricing.rs`, `backend/cu_trial.rs`).
        trial_full_intra: 1.0, [0.0, 1.0],
            "1 gives intra CUs coded in a whole-CU pricing trial the full (key-frame) luma mode search, 0 the P-frame search: 0 is faster",
        // 1 by default (SATD decides alone).
        intra_rd_candidates: 1.0, [1.0, 8.0],
            "luma modes of the full intra search (key frames) whose first transform block is transformed, plainly quantised and priced by CABAC bits plus coefficient-domain error before one is chosen; 1 takes the SATD-best: higher is slower, better intra",
        // The engine's smooth set for P-frame intra
        // (`IntraModeSet::Smooth`): most P-frame intra CUs repair brightness
        // changes and occlusions, where planar does most of the work.
        inter_intra_smooth: 0.0, [0.0, 1.0],
            "with hevc.inter_intra_dc_only, 1 codes those P-frame intra CUs with planar or DC, the cheaper by SATD + sqrt(lambda) mode bits, otherwise as DC only (no trials, inter fallback unconditional): finer than DC alone at about its cost",
        key_intra_coarse: 0.0, [0.0, 1.0],
            "1 gives key-frame intra CUs the coarse P-frame mode search (planar, DC, pure horizontal/vertical, MPMs): faster key frames, coarser intra",
        inter_intra_dc_only: 0.0, [0.0, 1.0],
            "1 codes P-frame intra CUs with DC, the mode the engine's intra test priced, without a mode search: faster, coarser intra",
        // 6 (every CU size) keeps `inter_intra_dc_only` as measured; lower
        // values leave the larger intra CUs, where bodycam's worst frames
        // come from, with the coarse search.
        inter_intra_dc_only_max_log2: 6.0, [3.0, 6.0],
            "with hevc.inter_intra_dc_only, the largest P-frame intra CU (log2 side) coded DC-only; larger ones keep the coarse search: higher is faster",
        early_merge_lambdas: 0.0, [0.0, 1.0],
            "cached integer merge SSE/sample lambda threshold for early mode and all-plane residual bypass: 0 disables",
        // Static-content Fast lever (static-detect, 2026-11-09; default off,
        // screen in docs/handoff/static-detect.md): see
        // `nc_encoder::still_skip`.
        still_skip: 0.0, [0.0, 1.0],
            "1 codes CUs of at least 16x16 that the stillness detector marks still with the zero vector and no residual, without mode decision or transforms, when every plane's zero-vector residual would quantise to zero",
        still_skip_limit_scale: 1.0, [1.0, 8.0],
            "still_skip's zero-residual test: multiple of the quantiser's zero limit (1 is nearly a proof that nothing would be coded): higher skips more",
        // Scale2: native CPU -3.56% body/-4.16% crowd; natural TRAIN
        // PSNR/V1 BD -0.017%/+0.338%, held-out +0.039%/+0.129%.
        pre_transform_zero_scale: 2.0, [1.0, 4.0],
            "inter residual L1 zero-bound multiplier before transform: 1 exact, higher skips near-zero detail for speed; intra unchanged",
        shave_gap: 8.0, [0.0, 16.0],
            "drop trailing ±1 levels that are at least this many scan positions past the previous level (SVT shave_coeff; 0 off): lower drops more",
        key_qp_offset_delta: 0.0, [-6.0, 6.0],
            "added to the intra-period-derived key-frame QP offset: higher spends more on key frames",
        // Intra and inter coding tools (`backend/intra.rs`,
        // `backend/inter_tree.rs`, `backend/key_cost.rs`); measurements in
        // docs/handoff/hevc.md.
        // Default on (planned keys + NxN + intra depth 2, the intra
        // bundle): J_real full TRAIN (18 clips, CBR ladder, 150f) quality
        // -1.1% full / -0.8% low, BETTER at k 0.2 (J -0.4%, dCPU +2.9%: key
        // frames 2.2x, about 8x a P frame), no guard; long-GOP (300f single
        // key) PSNR-YUV / VMAF v1 -2.7% / -0.3%. Fast pins all three off.
        intra_leaf_cost: 1.0, [0.0, 1.0],
            "1 plans key-frame CU sizes by transform cost (the engine's planner.intra_plan 2) instead of the fixed --block size: finer CUs on detail, at extra planning work",
        intra_nxn: 1.0, [0.0, 1.0],
            "1 lets 8x8 intra CUs code four 4x4 prediction units (PART_NxN) when that is cheaper: finer intra prediction of detail, at extra search work",
        intra_tu_depth: 2.0, [0.0, 2.0],
            "max_transform_hierarchy_depth_intra: intra transform blocks may split this many levels below the CU when cheaper (finer prediction of detail, more search work)",
        // 1 (no gate): 1.5 gives key BD -7.27% vs -7.67% for -7% key
        // instructions; 2 saves -15%.
        intra_tu_split_spread: 1.0, [1.0, 4.0],
            "an intra transform split is tried only when the residual's largest quadrant holds at least this fraction x 1/4 of its energy (1 always, 4 never): higher is faster",
        // 1 (planned keys, NxN, depth 2): key BD-YUV -6.94% vs -7.54% ungated
        // for key instructions 750M vs 915M (crowd09 QP 42; 2: -5.82%, 681M).
        intra_tu_split_min_cost: 1.0, [0.0, 64.0],
            "an intra transform split is tried only when the unsplit block costs more than this many λ per sample: higher is faster, splits less detail",
        // Default 1 with spread 2 (quality point, PROCEDURES "Preset
        // roles", k 0.1): J_real full TRAIN quality -1.1% full / -0.8% low,
        // 17/18 clips better, no guard, for +10.2% / +7.8% P instructions
        // (crowd09 / bc1, QP 42); homes390 -0.6% / -0.1%. HEVC Fast keeps 0.
        inter_tu_split: 1.0, [0.0, 1.0],
            "1 decides every inter CU's transform tree by rate-distortion trials (down to 8x8): better residual coding, more transform work",
        // A gate at 1 λ/sample removes most of the gain (crowd09 QP 37: P
        // +0.018 dB vs +0.150 dB ungated) for P instructions +4.5% vs +12%.
        inter_tu_split_min_cost: 0.0, [0.0, 64.0],
            "an inter transform split is tried only when the unsplit block costs more than this many λ per sample: higher is faster",
        inter_tu_split_spread: 2.0, [1.0, 4.0],
            "an inter transform split is tried only when the luma residual's largest quadrant holds at least this fraction x 1/4 of its energy: higher is faster",
    }
}

/// HEVC's values for shared engine parameters
/// ([`nc_encoder::CodecBackend::DEFAULT_PARAMS`]), each with its measured reason. Kept in
/// this file, where the preset tools read them.
const DEFAULT_PARAMS: &[(&str, f32)] = &[
    // MC-confidence QP concentration on cadence base frames (e26b2447d), on
    // R2 and the start-up scaling: medium dJ -0.30 %, dCPU +1.45 / +1.49 %,
    // score -0.15 [-0.74, +0.49] / -0.14 [-0.74, +0.49]; slower -0.45 / -0.44.
    // faster (+0.20 / +0.22), fast (+0.45 / +0.39) and veryslow (+0.24 /
    // +0.21) fail and pin it off. Slow (+0.06 / +0.05, near the threshold)
    // takes it so the ladder has one band, medium to slower (owner,
    // 2026-11-29: monotone on/off patterns; veryslow's break holds on both
    // chips by over 0.3 against slower).
    ("rate.base_mc_aq_qp", 4.0),
    // Temporal-persistence QP concentration on non-initial keys (ec23bf15f),
    // on the state above: medium dJ -0.07 %, dCPU -0.15 / -0.26 %, score
    // -0.09 [-0.19, -0.01] / -0.10 [-0.19, -0.03]; veryslow -0.07 [-0.15,
    // -0.01] / -0.09 [-0.18, -0.02]. Every other rung is near 0 (faster
    // -0.06 / +0.01, fast +0.03 / +0.02, slow -0.07 / -0.07, slower +0.01 /
    // +0.01): one switch point (owner, 2026-11-29: monotone on/off
    // patterns), on from medium to veryslow; faster and fast pin it off.
    ("rate.key_aq_qp", 4.0),
    // The stillness-adaptive periodic-key cap (e0b983f17) at 0.7 buffers in
    // place of its 0.4, rising to 1.0 on fixed-camera scenes; the first key
    // at 1.0. Timed front gate on the state above: medium dJ +0.34 %,
    // dCPU -0.60 / -0.46 %, score +0.28 [+0.07, +0.52] / +0.29 [+0.10,
    // +0.53] (0.4: +0.61 / +0.61); fast +0.18 / +0.14; faster +0.06 /
    // +0.14 (0.4: +0.30 / +0.34): kept under the owner's key-frame
    // allowance (smaller keys, at most +0.3). Slow, slower and veryslow take
    // 0.85. The first key's setup is the engine's uniform one
    // (docs/handoff/key-frame-size.md).
    ("rate.key_cap_buffer", 0.7),
    ("rate.key_cap_buffer_still", 1.0),
    // Start-up QP cadence (period 8, base frames 6 QP finer, for the
    // first 100 frames after a key, then the engine's period 4 / -3 / +1)
    // and the cadence motion gate (`qp_cadence.rs`; docs/handoff/vvc.md,
    // qp-cascade). J_real (k 0.1, dCPU 0): proxy-6 BETTER -4.5% (static
    // -8.1%, crowd -6.4%, pan -3.4%, bodycam +0.6%); VAL J_real -9.7%
    // (static_otw_homes390 -29.8%, crowd -14.6%), periodic-key pulse
    // +0.27 dB against the 0.25 guard (coordinator: negligible, adopted);
    // conference (adv12) BETTER -20.5%, worst-1% Y -5.6%, window flicker
    // +0.12 dB, within the headroom below SVT-AV1 rtc. Long GOP (900 f,
    // one key, CBR 300): chirla Y 37.66 -> 37.63 at -0.4% rate, pan_bdd
    // 30.37 -> 30.40.
    ("rate.cadence_startup_period", 8.0),
    ("rate.cadence_startup_base_boost", 6.0),
    ("rate.cadence_motion_gate", 1.0),
    // The target as a ceiling over every key period (`rate.period_ceiling`,
    // `period_ledger.rs`; owner, 2026-11-14: steady sizes for still scenes).
    // 600-frame long-window L3 (keys every 10 s, 31 points, draw 2026-11-14):
    // on top of the quiet second before a key (`rate.prekey_quiet`): J -0.20%
    // [-0.40, -0.00] BETTER, no guard; static -0.78%, moving classes
    // unchanged; re-codes on the 22 static and crowd points 6.8 -> 8.0 per
    // 1000 frames. (Before the quiet second: J -0.84%, static -3.4%,
    // achieved/target max 1.008 -> 1.000.)
    // Inert within one key period. The other HEVC presets pin it off.
    ("rate.period_ceiling", 1.0),
    // `rate.still_level_damping` (engine 0.5) off: its final-check (2026-11-19,
    // 600 f, keys every 10 s) was J -0.36 % [-0.59, -0.14] with a pulse
    // guard of +1.03 dB from a real loss on meva_hospital_g301 (75 kbps:
    // key -0.93 dB, the 30 frames after it -1.42 dB, whole clip -0.19 dB).
    ("rate.still_level_damping", 0.0),
    // A fixed camera's key coded finer (`rate.key_still_boost`, QP units
    // times how still the scene is): its later frames inherit it. Pool levels,
    // draw 2026-11-14: L1 -1.64% [-1.88, -0.28]; L2 -1.02% [-1.57, -0.52];
    // 600-frame L3 (keys every 10 s) -0.42% [-0.90, -0.00], no guard; static
    // -1.75%, crowd +0.07%, pan and lowlight unchanged; achieved/target max
    // 0.993 -> 0.994; re-codes on the 22 static and crowd points 8.0 -> 10.6
    // per 1000 frames. 6 QP (the other Defaults' value) trips the
    // periodic-key pulse guard (+0.36 dB on draw 2026-11-14; landed on
    // 2026-11-15 as a497b590 and reverted with the inheritance-sized key
    // after the final-check showed HEVC keys pulsing at +1.61 dB).
    // The other HEVC presets pin it off.
    ("rate.key_still_boost", 4.0),
    // The unified structure's reference plan (`structure.unified`,
    // `nc-encoder` `second_reference.rs` `TierPlan`): high-quality frames
    // (key, cadence base) also predict from the high-quality frame before
    // them where the cadence strength is 0.75 or more. Build 78191a7a,
    // pool levels of draw 2026-11-15: L1 -0.52% [-0.88, -0.19]; L2
    // -0.35% [-0.66, -0.10]; L3 (ladder, 126 clips) J -0.33% [-0.62,
    // -0.09], no guard; Jetson cycles +2.2% (lowlight +5.2, crowd +2.1,
    // bodycam +0.2), instructions +1.6%. 600-frame final-check (27 clips,
    // keys every 10 s): J -0.19% [-0.63, +0.25], no guard; crowd -1.2%,
    // static -0.4%, lowlight +0.5%: a small gain. Landing conformance with it on:
    // every stream bit-exact in HM, ffmpeg and ours. The other HEVC
    // presets pin it off.
    ("structure.unified", 1.0),
    // The QP cadence at least as strong as the frames between measurably
    // inherit the high-quality frame (`structure.inherited_depth`,
    // `nc-encoder` `inheritance.rs`), beside the static share: it adds
    // the cadence on moving content that inherits (pans, crowds) and
    // leaves noise alone. Build 51b0ec30, pool levels of draw 2026-11-15:
    // L1 -1.19% [-2.86, -0.02]; L2 -1.86% [-3.54, -0.48]; L3 (single
    // point, 126 clips) J -1.33% [-2.74, -0.18], no guard (pan -3.4%,
    // crowd -0.9%, lowlight -0.3%, static +0.1%, bodycam +0.3%, texture
    // -7.1% on 4 clips, drone +1.7% on 3); 600-frame final (27 clips,
    // keys every 10 s) J -0.49% [-0.74, -0.23], no guard. Jetson cycles
    // -0.7% (instructions +0.4%). static_recovery passes; long single key
    // (900 f): no drift, PSNR-Y per third +0.00 to +0.19 dB. A first
    // version that gave unmeasured content the full cadence tripped the
    // worst-1% guards on pans (`docs/handoff/unified-structure.md` 13.4).
    // The other HEVC presets pin it off.
    ("structure.inherited_depth", 1.0),
    ("decision.intra_gate_variance", 0.0),
    // `PART_NxN` only on 8x8 CUs whose 2Nx2N cost exceeds 2 λ per
    // sample (the shared intra gate, `nc-encoder` `intra_gate.rs`; was
    // `hevc.intra_nxn_min_cost`). 2 vs 0 (with planned keys and intra
    // depth 2): key-frame BD-YUV -7.61% vs -7.67% (6 clips, frame 0,
    // QP 22-37) for -11% key instructions (crowd09 QP 42: 1184M ->
    // 1049M). HEVC Slower pins 1, Veryslow 0.
    ("decision.intra_split_lambdas", 2.0),
    // Sub-sample refinement without its early exits (seed residual,
    // negligible skip residual, cheap-vector residual): each skips
    // refining blocks whose residual looked small, where HEVC's exact
    // 8-tap ranking still finds better quarter-sample vectors. Fixed QP
    // (with exact_rank_margin 0, draw fixedqp-2026-11-14) J -0.4% for
    // +0.6% Jetson cycles. Adoption screen (k 0.1, dCPU +0.6%, pool draw
    // 2026-11-15): L1 J -0.93% [-1.28, -0.28] n 24, L2 -0.02% [-0.42,
    // +0.40] n 48, L3 (600 f, ladder) -0.56% [-0.85, -0.30] n 27 BETTER,
    // no guard. HEVC Fast and Faster pin the old values.
    ("decision.codec_subpel_seed_lambdas", 0.0),
    ("decision.skip_no_refine_lambdas", 0.0),
    ("decision.refine_cheap_min_lambdas", 0.0),
    ("decision.subpel_move_bias", 1.1),
    ("decision.subpel_move_bias_nonzero", 1.1),
    ("decision.subpel_fractional_bias", 1.1),
    ("planner.depth_removal_min_quantizer", 0.86),
    // Directional P-frame intra estimate (`decision.intra_directional`,
    // engine `intra_estimate.rs`) with this backend's SATD fallback
    // (`inter_fallback`), estimated only where DC intra costs under 2x
    // inter: J_real staged TRAIN (18 clips, k 0.1) BETTER, quality -0.4%
    // full / -0.4% low (PSNR-YUV -0.6%, NEG -0.0%, VMAF v1 -0.2%), 5/18
    // clips worse (lowlight_city_night +1.1%), no guard, periodic-key
    // pulse -0.04 dB. Fixed QP 60 f (QP 41-51): Riverbed -4.3% PSNR-YUV
    // / -3.4% VMAF, ParkJoy -1.0%, TreesAndGrass -0.3%. CPU: cost-clip P
    // frames +1.8% mid / +1.4% hi, key frames 0. HEVC Fast keeps it off
    // (its small P-frame intra CUs are DC only). docs/handoff/h264.md,
    // "P-frame intra: directional estimate".
    ("decision.intra_directional", 1.0),
    ("decision.intra_directional_dc_ratio", 2.0),
    // Tuned jointly (eval/nceval/tune_pool.py, study
    // hevc-default-eq2-2026-11-11, equal x86 CPU): coarser quantiser
    // rounding, a higher planner lambda with a cheaper split, less TU16
    // chroma concentration. Study clips J -1.51%, fresh clips -0.94%,
    // L3 of the study's draw -0.98% [-1.52, -0.49] (overfit gap +0.53);
    // re-checked at head 7fd52f29 on the disjoint L3 (79 clips,
    // single-point) J -0.89% [-1.43, -0.40], L2 (ladder) -0.60%, no
    // guard; CPU x86 -2.0%, Jetson cycles -0.3%. HEVC Fast and Faster
    // pin the previous values they do not set.
    ("hevc.inter_rounding", 109.0),
    ("hevc.intra_rounding", 209.0),
    ("planner.lambda_scale", 2.581_25),
    ("planner.split_rate_factor", 2.262_5),
    // The zero-trial split selector at half its fitted shift (engine
    // `split_selector.rs`, docs/handoff/planner-selector.md): fixed QP
    // J -0.6% [-0.9, -0.4] (quick draw, n 24); pool k 0.1 (dCPU +0.35%):
    // L1 -0.24% [-0.48, -0.01], L3 -0.30% [-0.51, -0.10] BETTER,
    // final-check (600 f) -0.61% [-0.90, -0.43] BETTER, no guard. The
    // other HEVC presets pin it off until screened on their own.
    ("planner.split_selector", 1.0),
    ("planner.split_selector_scale", 0.5),
    // The diffuse-chroma TU16 heuristic off: it predates the RD inter
    // transform tree (`inter_tree.rs`), which now decides 32x32 against
    // 16x16 by cost; forcing the split made 26-48 % of the inter transform
    // area 16x16 on VC-1K phone calls (x265: 3-7 %). Six worst VC-1K
    // clips (fixed QP) J -1.5 [-1.9, -1.1]; instructions -0.1 to -2.7 %.
    // Pool (CBR, k 0.1, dCPU -1, draw 2026-11-19, head 3db6e2c1): L1
    // -1.45 % [-1.99, -0.95], L2 -0.57 % [-1.31, +0.09] (drone +3.35),
    // L3 -0.31 % [-0.69, +0.06] BETTER, no guard (videocall -1.57, drone
    // +2.53, static +0.23); final-check (600 f, 36 clips) -0.68 % [-0.97,
    // -0.38], no guard. docs/handoff/hevc.md "VC-1K phone video calls".
    // Fast and Faster pin 0.5, Slow 0.35 (not screened).
    ("hevc.tu16_chroma_concentration", 0.0),
    // Four merge candidates (MaxNumMergeCand, `mvpred.rs`) and no depth
    // removal (16x16 and 8x8 always on offer to the planner). What they
    // add: the third spatial candidate and TMVP for skip and merge, and
    // planned splits the motion-search costs had ruled out. Fixed QP,
    // matched QP (nceval.fixedqp, 15 pool clips): merge 4 J -1.7%
    // [-2.0, -1.0] (3: -1.3%, 5: -1.7%), no depth removal -0.4%. CPU: x86
    // P instructions +2.2%, Jetson cycles +1.7%. Adoption screen (k 0.1,
    // dCPU 2.2, the day's pool draw): L2 J -1.12% [-1.53, -0.75], L3
    // (full ladder) BETTER, J -1.01% [-1.34, -0.72] (n 126, L2+L3
    // pooled), no guard. docs/analysis/fixed-qp-gap-2026-11-14.md.
    // HEVC Fast and Faster pin the old values. No depth removal is the
    // engine default since 2026-11-15.
    ("hevc.merge_candidates", 4.0),
    // Whole-CU pricing of intra leaves (engine `cu_pricing.rs`): an
    // intra leaf (not pre-analysis static) that beat inter by under 0.1
    // λ per sample is also coded at merge candidate 0, and the cheaper
    // coded CU (all planes) is kept; trial intra takes the full search.
    // The shadow RD log found intra -> inter worth 1.2 % of the coded
    // cost on the six worst VC-1K clips, 69 % of it within 0.05 λ.
    // Worst six (fixed QP, matched QP) J -2.1 [-2.6, -1.7] (VMAF -3.2);
    // instructions (QP 36, 30 f: Johnny / KristenAndSara /
    // WestWindEasy / ControlledBurn) +0.5 / +1.0 / +6.8 / +3.3 %. Pool
    // (draw 2026-11-19, k 0.1, dCPU 2.8): L1 -1.52 %, L2 -1.23 %, L3
    // (single point, n 108) -1.00 % [-1.39, -0.61]; the periodic-key
    // pulse guard (+0.56 dB, external_otw_square_native) comes from a
    // better key (rate control gave it more bits: key +2.9 dB, P frames
    // before and after it better). final-check (36 clips, 600 f, keys
    // every 10 s) J -0.80 % [-0.96, -0.64], no guard.
    // docs/handoff/hevc.md "VC-1K: shadow
    // RD ceiling and whole-CU pricing". The other HEVC presets pin it off.
    ("decision.cu_price_intra_lambdas", 0.1),
    // SAO decisions from every second row's statistics (the registered
    // 4 samples a quarter): edge classes and offsets fit the CTB better.
    // Fixed QP (draw fixedqp-2026-11-21, 23 clips) J -1.0 % [-1.2,
    // -0.6] at +2.6 % P instructions (every row: -1.2 % at +7.9 %);
    // whole encode (chart timing commands, callgrind) +2.75 %. Quick
    // (k 0.1) L1 -0.75 % [-1.22, -0.28], probe -0.36 %; nceval.train
    // (k 0.1): L3 (n 108) -0.43 % [-0.68, -0.19] BETTER, final-check
    // (n 34, 600 f) -0.94 % [-1.11, -0.65] BETTER, no guard
    // (docs/analysis/unused-tools-2026-11-21.md). Fast and Faster pin 4,
    // Slow sets 1.
    ("hevc.sao_stats_row_step", 2.0),
    // P-frame CTUs whose CUs are all skipped (they copy filtered
    // reference samples) keep SAO off without gathering statistics, as
    // Fast and Faster do: the SAO decision is 6-7 % of the encode
    // (callgrind, crowd / static 720p) and these CTUs rarely take it.
    // Fixed QP (24 clips) J +0.0 [-0.2, +0.2]; whole encode Zen 5
    // -2.15 %, Graviton3 -1.62 %, Graviton4 -1.80 %. nceval.train
    // (k 0.1): L3 (n 108) -0.20 % [-0.39, -0.01] BETTER, final-check
    // (n 34) +0.20 % [-0.07, +0.44] AMBIGUOUS, passed
    // (docs/analysis/unused-tools-2026-11-21.md); Veryslow too (k 0:
    // docs/handoff/filter-effort.md).
    ("hevc.sao_skip_unchanged", 1.0),
    // Filter-search effort by usage (`nc_encoder::UsageGate`): on non-base
    // P frames, CTUs coded as skip over at least 3/4 of their area keep SAO
    // off without statistics (each CTU refreshed every 8 frames). HEVC
    // reason: its SAO is wired to the gate (with VVC's SAO and ALF).
    // nceval.train (k 0.1, base 1cb80965c): L3 (n 108) -0.17 % [-0.44,
    // +0.09] BETTER, final-check (n 34) -0.01 % [-0.15, +0.19] AMBIGUOUS;
    // whole encode cycles Graviton3 -0.34 %, Graviton4 -0.48 %, Zen 5
    // -0.36 % (docs/handoff/filter-effort.md). Fast, Faster, Slow,
    // Slower and Veryslow pin 0.
    ("filter.usage_quiet_share", 0.75),
    // Periodic keys planned 2 QP units finer than the inter level, adopted
    // with the key-frame RD partition search (3ebca4466). The search itself
    // is off at medium (reverted 2026-11-22): on the published front's chart
    // timing (150 f, one key) the head cost Zen 5 cycles AV1 +5.3 %, AV2
    // +9.1 %, VVC +5.9 % against the same head with the search, these finer
    // keys, the AV1 / AV2 key trellis and H.264's key Intra_8x8 off, which
    // outweighs its J (L3 -0.33 to -0.55 %). The finer key adds no search
    // and stays (coordinator decision); a screen of it alone is queued.
    ("rate.key_level_finer", 2.0),
    // The key-frame RD partition search in its cheap form: only nodes whose
    // key-plan margin is under 1.85 try the alternative (margin gate,
    // depths one level either way). Found by a long-window tune study at
    // two key shares (hevc-medium-keyrd-w2 trial 2: 600 f, keys every 10 s with CPU at 1 in 300,
    // keys every 5 s at 1 in 150; front k), judged held out (long-window L3
    // at 1 key in 150 and in 300 frames, CPU per share on Graviton 3/4 and
    // Zen 5 at the rung's front k): J -0.68 % [-1.26, -0.10] at 1/150, -0.25 % [-0.64, +0.25] at 1/300, mean -0.47 % [-0.82, -0.08] BETTER (n 68), CPU +1.89 / +0.93 %. Fast and faster pin it off;
    // slow and slower search more (margins 1.1-1.5), so the ladder stays
    // monotonic. The margin narrowed to 1.3 in the timed front gate replay
    // (2026-11-29, a repair of 3d8150112, which turned the search off: score
    // +0.02 / +0.03): on the R2 first key, dJ -0.30 %, dCPU -0.12 / -0.28 %,
    // score -0.31 [-0.78, +0.05] (c8i) / -0.33 [-0.79, +0.03] (c8g), k 0.106.
    ("planner.key_rd_split", 1.0),
    ("planner.key_rd_margin", 1.3),
    // Motion and sub-pel exits as linear threshold shifts (G2,
    // `linear_threshold.rs`; docs/analysis/g2-motion-thresholds-2026-11-22.md):
    // exits looser on non-base frames, zero-vector seeds and noisy
    // sources, base frames slightly stricter. Tuned for HEVC medium on
    // 600 f windows (trial hevc_600f_t15); other codecs: AV1 medium's
    // tuned point was flat (held-out L3 +0.01 %, 600 f -0.05 %). Judged
    // at the front slope k 0.1827, with Zen 5 cycles (Graviton 4 saves
    // more: -2.32 / -1.65 %): CPU 1/150 -1.96 %, 1/300 -1.19 %; final
    // check (2026-11-22 draw) 1/150 J -0.42 % [-0.65, -0.19] (n 39),
    // 1/300 J -0.27 % [-0.54, -0.01] (n 29); L3 150 f J -0.40 %
    // [-0.68, -0.13] (n 108); quality alone -0.06 / -0.05 / -0.04 %; key
    // pulse guarded <= +0.03 dB. Fast, Faster, Slow, Slower and Veryslow
    // pin 0 (not screened).
    ("analysis.window_exit_shift_bias", -0.103_662),
    ("analysis.window_exit_shift_lambda", -0.291_233),
    ("analysis.window_exit_shift_noise", 0.394_298),
    ("analysis.window_exit_shift_nonbase", 0.444_587),
    ("analysis.zero_gate_shift_bias", -0.020_961_7),
    ("analysis.zero_gate_shift_lambda", 0.233_67),
    ("analysis.zero_gate_shift_neighbour_mv", -0.061_071),
    ("analysis.zero_gate_shift_noise", -0.521_622),
    ("analysis.zero_gate_shift_nonbase", 0.749_672),
    ("decision.skip_no_refine_shift_bias", 0.049_152_1),
    ("decision.skip_no_refine_shift_lambda", -0.042_977_6),
    ("decision.skip_no_refine_shift_noise", 0.021_140_3),
    ("decision.skip_no_refine_shift_nonbase", -0.056_853_5),
    ("decision.subpel_seed_shift_bias", -0.015_777_7),
    ("decision.subpel_seed_shift_lambda", -0.028_532),
    ("decision.subpel_seed_shift_noise", 0.011_911_3),
    ("decision.subpel_seed_shift_nonbase", 0.046_694_7),
    ("decision.subpel_seed_shift_size", -0.005_502_83),
    ("decision.subpel_seed_shift_zero_mv", 0.041_685_9),
    // 8x8 inter CUs where finer motion pays (`fine_floor.rs`, keyed on the motion
    // search's own evidence): per superblock the floor is 8x8 where the 8x8 vectors' SAD
    // is at least 5 % under the 16x16 vectors' (motion gain 1, bias -0.05), less the
    // camera's motion (camera -1: a moving camera keeps 16x16), else 16x16. The 11-24 gate
    // on camera motion and static share opened on every fixed camera, so still scenes and
    // phone calls lost (slower, 63 clips: +0.54 upper bound; otw399 +4.6 %, vc1k +3.4..+4.0 %)
    // beside the crowd and surveillance gains; the motion gain separates them
    // (docs/analysis/salvage-review-2026-11-29.md). Adoption screens on families the
    // failed screen did not code (draw 2026-11-29, both chips, score dJ + k dCPU):
    // medium (61 clips, k 0.106) dJ -1.25 %, dCPU +3.10 / +2.83 %, -0.92 / -0.95, upper
    // bound -0.41; slower (61 clips, k 0.097) dJ -1.76 %, dCPU +4.17 / +3.06 %,
    // -1.36 / -1.47, upper bound -0.74. Slow, between them, takes it unscreened (monotone
    // ladder); faster and fast pin the plain 16x16 floor (not screened), veryslow its
    // ungated 8x8 floor.
    ("planner.inter_min_log2", 3.0),
    ("planner.fine_floor_bias", -0.05),
    ("planner.fine_floor_motion_gain", 1.0),
    ("planner.fine_floor_camera", -1.0),
];

/// Read per CU (`BlockSettings`); transform trees and `NxN` intra can only
/// be switched off, as the parameter sets allow them or not.
const SUPERBLOCK_PARAMS: &[&str] = &[
    "hevc.inter_tu_split",
    "hevc.inter_tu_split_spread",
    "hevc.inter_tu_split_min_cost",
    "hevc.intra_nxn",
    "hevc.fast_forward16",
    "hevc.fast_forward32",
    "hevc.fast_forward32_columns",
    "hevc.forward_zero_columns",
    "hevc.partial_forward",
    "hevc.column_zero_scale",
    "hevc.pre_transform_zero_scale",
    "hevc.shave_gap",
    "hevc.early_merge_lambdas",
    "hevc.coarse_inter_intra",
    "hevc.inter_intra_dc_only",
    "hevc.inter_intra_dc_only_max_log2",
    "hevc.inter_intra_smooth",
    "quant.trellis",
    "quant.trellis_lambda_scale",
];

impl HevcBackend {
    /// The candidate list (§8.4.2) of the prediction block at `(x, y)`.
    fn most_probable_modes(&self, x: usize, y: usize) -> [u8; 3] {
        let (left, above) = self.grid.neighbour_intra_modes(x, y);
        most_probable(left, above)
    }

    /// The reference samples of a transform block of `plane` at `(x, y)`
    /// (plane coordinates), with availability in z-scan order (§6.4.1).
    fn intra_refs(&self, recon: &Picture, plane: PlaneIndex, x: usize, y: usize, n: usize) -> Refs {
        // Chroma positions map to luma at twice the coordinates (4:2:0).
        let scale = usize::from(plane != PlaneIndex::Y);
        let (lx, ly) = (x << scale, y << scale);
        // One z-scan test per neighbouring region instead of one per unit:
        // exact; Fast instructions fall 1.0% per P frame and 3.8% per key
        // frame (callgrind, crowd09 QP 47).
        // The block's own left and above neighbours always precede it
        // ([`ReferenceAvailability`]), so one answer covers each of those
        // sides and each extension (below-left, above-right) is uniform: exact.
        let availability = self.grid.reference_availability(lx, ly, n << scale);
        Refs::gather_regions(
            recon.plane(plane),
            (x, y),
            n,
            availability.below_left(),
            availability.above_right(),
        )
    }

    /// `slice_sao_luma_flag` and `slice_sao_chroma_flag` of the current
    /// picture (the SPS always enables SAO).
    fn slice_sao(&self) -> (bool, bool) {
        (self.sao_components.luma, self.sao_components.chroma)
    }

    /// Store what later CUs and the deblocking filter need about a CU.
    /// Record CU `block` coded as `kind` with transform units `tus` for the
    /// slice writer.
    fn push_cu(&mut self, block: &Block, kind: CuKind, tus: &[TransformUnit]) {
        let range = TuRange::new(self.tu_store.len(), tus.len());
        self.tu_store.extend_from_slice(tus);
        self.items.push(Item::Cu(CuRecord {
            block: *block,
            kind,
            tus: range,
        }));
    }

    fn record_cu(&mut self, block: &Block, mut cell: Cell, tus: &[TransformUnit]) {
        cell.qp = self.cu_qp(tus.iter().any(TransformUnit::coded));
        cell.depth = LOG2_CTB as u8 - block.log2_size();
        cell.cu = self.next_cu;
        self.next_cu += 1;
        self.grid.fill(block.x, block.y, block.size(), cell);
        // List 1's AMVP list derives from the neighbours just changed.
        self.l1_amvp = None;
        for tu in tus {
            self.grid
                .set_transform(tu.x, tu.y, 1 << tu.log2, self.next_tu, tu.luma.coded);
            self.next_tu += 1;
        }
    }
}

fn stream_info(config: &EncoderConfig, params: &HevcParams) -> StreamInfo {
    let policy = ChromaPolicy::from_params(&config.params);
    let ramp = ChromaRamp {
        base: params.chroma_qp_offset,
        extra: params.chroma_qp_offset_coarse,
        start: params.chroma_qp_offset_coarse_start,
        end: params.chroma_qp_offset_coarse_end,
    };
    // Pictures are coded in whole minimum CUs; a conformance window
    // crops the visible size back out (§7.4.3.2.1).
    let (width, height) = coded_picture_size(config.width, config.height);
    StreamInfo {
        width,
        height,
        crop: (width - config.width, height - config.height),
        level_idc: luma_level(width, height, config.frame_rate, None).hevc_idc(),
        init_qp: config.quantizer as i32,
        max_transform_log2: params.max_transform_log2.round() as u8,
        inter_transform_depth: if params.inter_tu_split >= 0.5
            || (params.max_transform_log2.round() >= 5.0
                && (params.tu16_chroma_concentration * 65536.0).round() > 0.0)
        {
            MAX_INTER_TRANSFORM_DEPTH
        } else {
            0
        },
        // With the engine chroma policy the PPS offset is 0 and each slice
        // carries its picture's offset; deblocking reads the PPS offset
        // alone (§8.7.2.5.5), as the policy's map intends. The ramp keeps
        // `hevc.chroma_qp_offset` in the PPS, its slices the ramp on top.
        chroma_qp_offset: if policy.is_some() {
            0
        } else {
            params.chroma_qp_offset.round() as i32
        },
        chroma_policy: policy,
        chroma_ramp: (policy.is_none() && ramp.is_ramped()).then_some(ramp),
        deblock_offsets_div2: (
            params.deblock_beta_offset.round() as i32,
            params.deblock_tc_offset.round() as i32,
        ),
        // Only `hevc.deblock_inter` 0, on every frame or on non-base frames
        // alone, needs per-slice overrides (one more bit per slice), so the
        // default PPS stays as it was.
        deblock_override: params.deblock_inter < 0.5 || nonbase_params(config).deblock_inter < 0.5,
        intra_transform_depth: params.intra_tu_depth.round() as u8,
        temporal_layers: config.temporal_layers,
        poc_lsb_bits: if holds_second_reference(&config.params) {
            LONG_POC_LSB_BITS
        } else {
            POC_LSB_BITS
        },
        signal: config.signal,
        frame_rate: config.frame_rate,
        kept_slot: if nc_encoder::long_term_requested(config) {
            KeptSlot::LongTerm
        } else if uses_long_term_slot(&config.params) {
            KeptSlot::ShortTerm
        } else {
            KeptSlot::None
        },
        block_qp: false,
        merge_candidates: params.merge_candidates.round() as usize,
        scaling_list: params.scaling_list >= 0.5,
    }
}

/// In-frame rate control's running estimate of a frame's recorded items
/// (`CodecBackend::coded_bits`).
#[derive(Debug)]
struct ItemPricing {
    /// The first item not yet priced.
    next: usize,
    /// Estimated bits of the items before it.
    bits: f64,
    /// The contexts as the items before it left them.
    contexts: Contexts,
}

#[cfg(test)]
mod mvd_range_tests {
    use super::inter_coding::mvd_bits;
    use nc_encoder::Mv;

    #[test]
    fn a_difference_past_the_coded_range_costs_infinite_bits() {
        // 4100 samples right against 4100 samples left: 32800 quarters.
        let right = Mv { x: 16_400, y: 0 };
        let left = Mv { x: -16_400, y: 0 };
        assert!(mvd_bits(right, left).is_infinite());
        assert!(mvd_bits(left, right).is_infinite());
        // The ends of the range itself are coded.
        let pred = Mv { x: -16_384, y: 0 };
        assert!(mvd_bits(Mv { x: 16_383, y: 0 }, pred).is_finite());
        assert!(mvd_bits(pred, Mv { x: 16_384, y: 0 }).is_finite());
        assert!(mvd_bits(Mv { x: 0, y: 16_384 }, Mv { x: 0, y: -16_384 }).is_infinite());
    }
}

#[cfg(test)]
mod frame_quantization_tests {
    use super::{FrameQuantization, LAMBDA_AT_QP12};
    use crate::quant::chroma_qp;
    use crate::quant::largest_zero_coefficient;
    use nc_dsp::HevcQuantizer;

    #[test]
    fn scaled_pre_transform_bound_changes_only_inter_threshold() {
        for qp in [0, 12, 28, 40, 51] {
            let exact = FrameQuantization::new(qp, -3, [(171, 128); 2], 1.0, 1.0, 1.0, 1.0, None);
            for scale in [1.5, 2.0, 3.0, 4.0] {
                let scaled =
                    FrameQuantization::new(qp, -3, [(171, 128); 2], 1.0, 1.0, scale, 1.0, None);
                for (a, b) in exact.planes.iter().zip(&scaled.planes) {
                    for intra in 0..2 {
                        for (index, (x, y)) in a.transforms[intra]
                            .iter()
                            .zip(&b.transforms[intra])
                            .enumerate()
                        {
                            assert_eq!(x.zero_limit, y.zero_limit);
                            assert_eq!(x.column_zero_limit, y.column_zero_limit);
                            assert_eq!(x.quantizer, y.quantizer);
                            let log2 = index as u8 + 2;
                            let limit = if intra == 1 {
                                x.zero_limit
                            } else {
                                (x.zero_limit as f64 * f64::from(scale)) as u64
                            };
                            for (threshold, limit) in [
                                (x.pre_transform_sad_limit, x.zero_limit),
                                (y.pre_transform_sad_limit, limit),
                            ] {
                                for sad in [0, threshold.saturating_sub(1), threshold] {
                                    assert_eq!(
                                        sad < threshold,
                                        crate::transform::forward_bound(log2, u64::from(sad))
                                            <= limit,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn cached_weights_and_quantizers_match_uncached_formulas() {
        for qp in 0..=51 {
            for offset in [-12, 0, 12] {
                for rounding in [(0, 0), (171, 128), (256, 256)] {
                    for scale in [0.25, 1.0, 4.0] {
                        let frame = FrameQuantization::new(
                            qp,
                            offset,
                            [rounding; 2],
                            scale,
                            1.0,
                            1.0,
                            1.0,
                            None,
                        );
                        let lambda = scale * LAMBDA_AT_QP12 * 2f32.powf((qp - 12) as f32 / 3.0);
                        assert_eq!(frame.lambda.to_bits(), lambda.to_bits());
                        assert_eq!(frame.sqrt_lambda.to_bits(), lambda.sqrt().to_bits());
                        for (plane, q) in frame.planes.iter().zip([qp, chroma_qp(qp + offset)]) {
                            assert_eq!(plane.qp, q);
                            for (transforms, rounding) in
                                plane.transforms.iter().zip([rounding.1, rounding.0])
                            {
                                for (i, t) in transforms.iter().enumerate() {
                                    let log2 = i as u8 + 2;
                                    assert_eq!(
                                        t.quantizer,
                                        HevcQuantizer::with_rounding(q as u8, log2, rounding)
                                    );
                                    assert_eq!(u64::from(t.column_zero_limit), t.zero_limit);
                                    assert_eq!(
                                        t.zero_limit,
                                        largest_zero_coefficient(q, log2, rounding)
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod transform_unit_tests {
    use super::residual::transform_units;
    use nc_encoder::Block;

    #[test]
    fn transform_tiles_follow_morton_order_and_cover_each_cu() {
        for max_log2 in [4, 5] {
            for log2_size in 3..=6 {
                let block = Block::square(8, 24, log2_size);
                let positions = transform_units(&block, max_log2);
                let leaf_log2 = log2_size.min(max_log2);
                let depth = log2_size - leaf_log2;
                assert_eq!(positions.as_slice().len(), 1 << (2 * depth));
                for (i, &(x, y, log2)) in positions.as_slice().iter().enumerate() {
                    let (mut tx, mut ty) = (0, 0);
                    for bit in 0..depth {
                        tx |= ((i >> (2 * bit)) & 1) << bit;
                        ty |= ((i >> (2 * bit + 1)) & 1) << bit;
                    }
                    assert_eq!(
                        (x, y, log2),
                        (
                            block.x + (tx << leaf_log2),
                            block.y + (ty << leaf_log2),
                            leaf_log2
                        )
                    );
                }
            }
        }
    }

    #[test]
    fn forced_cu_boundary_splits_keep_every_transform_inside_picture() {
        fn visit(block: Block, width: usize, height: usize, cap: u8, coverage: &mut [u8]) {
            if block.x >= width || block.y >= height {
                return;
            }
            if !block.is_inside(width, height) {
                assert!(block.log2_size() > 3);
                for child in block.quadrants() {
                    visit(child, width, height, cap, coverage);
                }
                return;
            }
            for &(x, y, log2) in transform_units(&block, cap).as_slice() {
                let n = 1usize << log2;
                assert!(x + n <= width && y + n <= height);
                for row in y..y + n {
                    for pixel in &mut coverage[row * width + x..row * width + x + n] {
                        *pixel += 1;
                    }
                }
            }
        }
        for (width, height) in [(8, 8), (64, 64), (72, 72), (136, 80), (120, 104)] {
            for cap in [4, 5] {
                let mut coverage = vec![0; width * height];
                for y in (0..height).step_by(64) {
                    for x in (0..width).step_by(64) {
                        visit(Block::square(x, y, 6), width, height, cap, &mut coverage);
                    }
                }
                assert!(
                    coverage.iter().all(|&count| count == 1),
                    "{width}x{height}, cap{cap}"
                );
            }
        }
    }
}

#[cfg(test)]
mod selective_transform_tests {
    use super::residual::chroma_quadrants;
    use super::residual::coarse_energy;
    use nc_common::PlaneView;
    use nc_dsp::Dsp;

    #[test]
    fn chroma_concentration_distinguishes_coherent_and_fine_residuals() {
        let pred = [128u8; 256];
        let reference = PlaneView::new(&pred, 16, 16, 16).unwrap();
        let dsp = Dsp::new();
        for pattern in 0..4 {
            let source: Vec<u8> = (0..256)
                .map(|i| {
                    let (x, y) = (i % 16, i / 16);
                    match pattern {
                        0 => 128,
                        1 => 136,
                        2 => {
                            if (x / 8 + y / 8) % 2 == 0 {
                                120
                            } else {
                                136
                            }
                        }
                        _ => {
                            if (x + y) % 2 == 0 {
                                120
                            } else {
                                136
                            }
                        }
                    }
                })
                .collect();
            let src = PlaneView::new(&source, 16, 16, 16).unwrap();
            let (energy, sse) = coarse_energy(&chroma_quadrants(&dsp, &src, &reference));
            match pattern {
                0 => assert_eq!((energy, sse), (0, 0)),
                1 | 2 => assert_eq!(energy, 64 * sse),
                _ => {
                    assert_eq!(energy, 0);
                    assert!(sse > 0);
                }
            }
        }
    }
}

#[cfg(test)]
mod mixed_transform_tests {
    use super::HevcBackend;
    use nc_common::{Picture, PlaneIndex};
    use nc_encoder::{Block, Codec, CodecBackend, EncoderConfig, FrameRate, ParamOverrides};

    #[test]
    fn selective_transform_tiles_mix_sizes_in_morton_order() {
        let mut params = ParamOverrides::default();
        params.set("hevc.tu16_chroma_concentration", 0.5);
        // The selective TU16 tiling is the one-transform-per-CU path; the RD
        // inter transform tree (Default since the quality-point change)
        // decides splits itself.
        params.set("hevc.inter_tu_split", 0.0);
        let mut config = EncoderConfig {
            codec: Codec::Hevc,
            width: 64,
            height: 64,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 28,
            intra_period: 300,
            block_log2: 6,
            key_qp_offset: Some(0),
            temporal_layers: 1,
            signal: nc_encoder::StreamSignal::default(),
            params,
        };
        let mut backend = HevcBackend::new(&config).unwrap();
        for plane in &mut backend.inter_pred {
            plane.fill(128);
        }
        let mut source = Picture::new(64, 64, 0).unwrap();
        for plane in [PlaneIndex::U, PlaneIndex::V] {
            let mut view = source.plane_mut(plane).view_mut();
            for y in 0..32 {
                for x in 0..32 {
                    view.row_mut(y)[x] = match x / 16 + 2 * (y / 16) {
                        0 => {
                            if (x + y) % 2 == 0 {
                                96
                            } else {
                                160
                            }
                        }
                        1 => 144,
                        2 => 128,
                        _ => {
                            if (x / 8 + y / 8) % 2 == 0 {
                                96
                            } else {
                                160
                            }
                        }
                    };
                }
            }
        }
        let source = nc_common::Source::from(&source);
        let block = Block::square(0, 0, 6);
        let positions = backend.inter_transform_units(&block, &source);
        assert_eq!(
            positions.as_slice(),
            &[
                (0, 0, 4),
                (16, 0, 4),
                (0, 16, 4),
                (16, 16, 4),
                (32, 0, 5),
                (0, 32, 5),
                (32, 32, 5),
            ]
        );
        backend.info.inter_transform_depth = 0;
        assert_eq!(
            backend
                .inter_transform_units(&block, &source)
                .as_slice()
                .len(),
            4
        );
        config.params.set("hevc.max_transform_log2", 4.0);
        let forced16 = HevcBackend::new(&config).unwrap();
        assert_eq!(forced16.info.inter_transform_depth, 0);
        assert_eq!(
            forced16
                .inter_transform_units(&block, &source)
                .as_slice()
                .len(),
            16
        );
    }
}

#[cfg(test)]
mod exact_prediction_cache_tests {
    use super::inter_coding::predict_cu;
    use super::{Cell, HevcBackend, L1Amvp};
    use crate::mvpred::AMVP_CANDIDATES;
    use nc_common::{Picture, PlaneIndex};
    use nc_dsp::{Filter, Variance};
    use nc_encoder::{
        Block, Codec, CodecBackend, EncoderConfig, FramePlan, FrameRate, FrameType, Mv,
        ParamOverrides,
    };

    fn backend() -> HevcBackend {
        HevcBackend::new(&EncoderConfig {
            codec: Codec::Hevc,
            width: 128,
            height: 128,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 28,
            intra_period: 300,
            block_log2: 6,
            key_qp_offset: None,
            temporal_layers: 1,
            signal: nc_encoder::StreamSignal::default(),
            params: ParamOverrides::default(),
        })
        .unwrap()
    }

    fn reference() -> Picture {
        let mut picture = Picture::new(128, 128, 0).unwrap();
        for plane in [PlaneIndex::Y, PlaneIndex::U, PlaneIndex::V] {
            let mut view = picture.plane_mut(plane).view_mut();
            for y in 0..view.height() {
                for (x, value) in view.row_mut(y).iter_mut().enumerate() {
                    *value = ((x * 17 + y * 29 + x * y + plane as usize * 43) & 255) as u8;
                }
            }
        }
        picture
    }

    /// List 1's cached AMVP list derives from the coded neighbours: a CU
    /// recorded beside the block, or an RD rollback, drops it, or the
    /// block's `mvp_l1_flag` and MVD would be coded against a stale list.
    #[test]
    fn l1_amvp_cache_drops_on_grid_changes() {
        let stale = || {
            Some(L1Amvp {
                key: (8, 0, 3, 0),
                list: [Mv { x: 12, y: -4 }; AMVP_CANDIDATES],
            })
        };
        let mut backend = backend();
        let recon = reference();
        let neighbour = Block::square(0, 0, 3);
        let mut snapshot = super::coded_snapshot::CodedSnapshot::default();
        backend.save_coded(&neighbour, &recon, &mut snapshot);
        backend.l1_amvp = stale();
        backend.record_cu(&neighbour, Cell::default(), &[]);
        assert!(backend.l1_amvp.is_none());
        backend.l1_amvp = stale();
        let mut recon = recon;
        backend.restore_coded(&mut recon, &snapshot);
        assert!(backend.l1_amvp.is_none());
    }

    #[test]
    fn matching_cache_preserves_canonical_pixels_and_chroma_at_edges() {
        let mut backend = backend();
        let reference = reference();
        for log2_size in 3..=6 {
            let n = 1 << log2_size;
            for (x, y) in [(0, 0), (128 - n, 128 - n)] {
                let block = Block::square(x, y, log2_size);
                for mv in [
                    Mv::ZERO,
                    Mv { x: -1, y: 3 },
                    Mv { x: 3, y: -7 },
                    Mv { x: 36, y: 2 },
                ] {
                    let mut expected = backend.inter_pred.clone();
                    predict_cu(&backend.dsp, &block, mv, &reference, &mut expected, false);
                    backend.cache_exact_luma(
                        &block,
                        mv,
                        Filter::HevcLuma,
                        &expected[0][..n * n],
                        Variance { sse: 0, sum: 0 },
                    );
                    backend.predict_inter_cu(&block, mv, &reference);
                    for (plane, want) in expected.iter().enumerate() {
                        let area = (n * n) >> (2 * usize::from(plane != 0));
                        assert_eq!(&backend.inter_pred[plane][..area], &want[..area]);
                    }
                    assert!(backend.cached_luma.is_none());
                }
            }
        }
    }

    #[test]
    fn cache_hits_skip_luma_and_misses_restore_canonical_prediction() {
        let mut backend = backend();
        let reference = reference();
        let block = Block::square(16, 16, 4);
        let mv = Mv { x: -1, y: 3 };
        let mut expected = backend.inter_pred.clone();
        predict_cu(&backend.dsp, &block, mv, &reference, &mut expected, false);
        for miss in 0..7 {
            backend.cache_exact_luma(
                &block,
                mv,
                Filter::HevcLuma,
                &[47; 256],
                Variance { sse: 0, sum: 0 },
            );
            let cached = backend.cached_luma.as_mut().unwrap();
            match miss {
                0 => {}
                1 => cached.block.x += 16,
                2 => {
                    cached.block.log2_width += 1;
                    cached.block.log2_height += 1;
                }
                3 => cached.motion.mv.x += 1,
                4 => cached.filter = Filter::Av1,
                5 => cached.motion.ref_idx = 1,
                _ => cached.frame_index += 1,
            }
            backend.predict_inter_cu(&block, mv, &reference);
            assert_eq!(
                &backend.inter_pred[0][..256],
                if miss == 0 {
                    &[47; 256]
                } else {
                    &expected[0][..256]
                }
            );
            for (got, want) in backend.inter_pred[1..].iter().zip(&expected[1..]) {
                assert_eq!(&got[..64], &want[..64]);
            }
            assert!(backend.cached_luma.is_none());
        }
    }

    #[test]
    fn every_new_frame_invalidates_matching_cache_even_when_poc_resets() {
        let mut backend = backend();
        let block = Block::square(0, 0, 4);
        for (index, frame_type) in [(1, FrameType::Inter), (2, FrameType::Key)] {
            backend.cache_exact_luma(
                &block,
                Mv::ZERO,
                Filter::HevcLuma,
                &[47; 256],
                Variance { sse: 0, sum: 0 },
            );
            backend.begin_frame(&FramePlan {
                index,
                frame_type,
                quantizer: 28,
                references: nc_encoder::FrameReferences::FLAT,
                lambda_scale: 1.0,
                block_qp: false,
            });
            assert!(backend.cached_luma.is_none());
            assert_eq!(backend.frame_index, index);
        }
    }
}

#[cfg(test)]
mod early_merge_tests {
    use super::*;
    use nc_encoder::CodecBackend;
    use nc_encoder::FramePlan;
    use nc_encoder::FrameType;
    use nc_encoder::Mv;
    use nc_encoder::{Codec, FrameRate, ParamOverrides};

    fn backend() -> HevcBackend {
        let mut backend = HevcBackend::new(&EncoderConfig {
            codec: Codec::Hevc,
            width: 64,
            height: 64,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 28,
            intra_period: 300,
            block_log2: 6,
            key_qp_offset: None,
            temporal_layers: 1,
            signal: nc_encoder::StreamSignal::default(),
            params: ParamOverrides::default(),
        })
        .unwrap();
        backend.begin_frame(&FramePlan {
            index: 1,
            frame_type: FrameType::Inter,
            quantizer: 28,
            references: nc_encoder::FrameReferences::FLAT,
            lambda_scale: 1.0,
            block_qp: false,
        });
        backend
    }

    #[test]
    fn early_merge_cached_sse_boundary_and_prediction_keys() {
        let mut backend = backend();
        let block = Block::square(0, 0, 4);
        backend.mv_candidates(&block, &mut Vec::new());
        let stats = nc_dsp::Variance { sse: 256, sum: 256 };
        assert!(!backend.prefer_cached_inter(&block, Mv::ZERO, stats, 4.0));
        backend.early_merge_lambdas = 0.25;
        assert!(backend.prefer_cached_inter(&block, Mv::ZERO, stats, 4.0));
        let hint = backend.early_merge.unwrap();
        let on_first = |mv| Motion::uni(mv, 0);
        assert!(hint.matches(1, &block, on_first(Mv::ZERO)));
        assert!(!hint.matches(2, &block, on_first(Mv::ZERO)));
        assert!(!hint.matches(1, &Block { x: 16, ..block }, on_first(Mv::ZERO)));
        assert!(!hint.matches(1, &block, on_first(Mv { x: 4, y: 0 })));
        assert!(!hint.matches(1, &block, Motion::uni(Mv::ZERO, 1)));
        assert!(!backend.prefer_cached_inter(
            &block,
            Mv::ZERO,
            nc_dsp::Variance { sse: 257, sum: 0 },
            4.0
        ));
        assert!(!backend.prefer_cached_inter(&block, Mv { x: 1, y: 0 }, stats, 4.0));
        backend.begin_frame(&FramePlan {
            index: 2,
            frame_type: FrameType::Key,
            quantizer: 28,
            references: nc_encoder::FrameReferences::FLAT,
            lambda_scale: 1.0,
            block_qp: false,
        });
        assert!(backend.early_merge.is_none());
        assert!(!backend.prefer_cached_inter(&block, Mv::ZERO, stats, 4.0));
    }

    #[test]
    fn chroma_confidence_retains_residuals_and_consumes_hint() {
        let block = Block::square(0, 0, 5);
        for chroma_changed in [false, true] {
            let mut backend = backend();
            backend.early_merge_lambdas = 0.03;
            backend.mv_candidates(&block, &mut Vec::new());
            let mut source = Picture::new(64, 64, 64).unwrap();
            let mut reference = Picture::new(64, 64, 64).unwrap();
            for plane in PlaneIndex::ALL {
                source.plane_mut(plane).view_mut().fill(128);
                reference.plane_mut(plane).view_mut().fill(128);
            }
            reference.extend_borders();
            if chroma_changed {
                source.plane_mut(PlaneIndex::U).view_mut().fill(180);
            }
            let mut recon = Picture::new(64, 64, 64).unwrap();
            assert!(backend.prefer_cached_inter(
                &block,
                Mv::ZERO,
                nc_dsp::Variance { sse: 0, sum: 0 },
                100.0
            ));
            let source = nc_common::Source::from(&source);
            backend.encode_inter_cu(&block, Mv::ZERO, &source, &reference, &mut recon);
            assert!(backend.early_merge.is_none());
            let Some(Item::Cu(cu)) = backend.items.last() else {
                panic!("CU recorded")
            };
            if chroma_changed {
                assert!(cu.tus.units(&backend.tu_store).iter().any(|t| t.cb.coded));
                assert!(!matches!(cu.kind, CuKind::Skip { .. }));
            } else {
                assert!(cu.tus.units(&backend.tu_store).is_empty());
                assert!(matches!(cu.kind, CuKind::Skip { merge_idx: 0 }));
                assert_eq!(recon.plane(PlaneIndex::Y).view().row(0)[0], 128);
            }
        }
    }
}
