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

use std::rc::Rc;

use nc_common::{BitWriter, Picture, PlaneIndex, PlaneView};
use nc_encoder::{
    AngleDeltaSearch, Block, BlockDecision, CdefEffort, CodecBackend, ConfigError, EncoderConfig,
    FilterEffort, FlatGate, FramePlan, FrameReferences, GateParams, IntraChoice, IntraModeSet,
    IntraStage, LevelRateModel, LevelStats, MAX_REFERENCE_SLOTS, Mv, PartitionShape,
    PlaneZeroLimits, PredictionMode, QuantParams, ReferenceChoice, RefreshWindow, SearchEvidence,
    ShapeSet, SlotMask, SpatialConfig, SpatialLayerFrame, StaticSkipTest, TrellisSettings,
    WorkGate, ZeroLimits, copy_zero_vector_prediction, directions_by_orientation,
    residual_quantises_to_zero, shortlist_intra, zero_vector_residual_is_zero,
};

use crate::block_size::BlockSize as MiSize;
use crate::cdef::{self, CdefParams, CdefStrengthSets};
use crate::cdef_map::{CdefMap, CdefScratch};
use crate::cdf::{CdfContext, ResetCounters};
use crate::cfl::ChromaFromLuma;
use crate::coeff::trellis::{RateModel, TrellisQuantizer};
use crate::coeff::{CoeffCdfs, PlaneType, TxbContext, TypeSyntax, coefficient_scan, eob_table};
use crate::grain::{GrainParams, GrainState};
use crate::inter;
use crate::intra::{
    FILTER_INTRA_MODES, LumaIntra, MAX_ANGLE_DELTA, filter_intra_allowed, filter_intra_size_context,
};
use crate::loopfilter::{self, LoopFilterParams};
use crate::mds3;
use crate::modeinfo::{
    Av1Mv, BlockMode, InterRefs, Log2Dims, MI_LOG2, MV_UPP, ModeInfo, ModeInfoGrid,
};
use crate::mvcoding;
use crate::mvref::{
    CompoundMvStack, LastOnly, MvStack, SingleRef, find_compound_mv_stack, find_mv_stack,
};
use crate::obu::{
    FrameHeader, FrameIdLengths, FrameIds, FrameKind, FrameSizeSyntax, IntraRefresh, LevelBasis,
    ObuType, RestorationTool, SequenceTools, SlotUse, encoder_info_metadata, sequence_header,
    spatial_sequence_header, write_obu, write_obu_layer,
};
use crate::predict::{FilterIntraMode, IntraMode, dc_value};
use crate::quant::QuantSteps;
use crate::range_coder::{LiteralSlot, SpanSlot, SymbolWriter};
use crate::reference_store::{HeldReference, ReferenceStore, hold_engine_pictures};
use crate::restoration::{self, FrameRestoration, SearchSettings, WienerReferences};
use crate::superres::{SUPERRES_DENOM_MAX, SUPERRES_NUM, Superres, downscaled_width};
use crate::tables::{
    AC_QLOOKUP, CFL_ALLOWED, CFL_NOT_ALLOWED, DC_PRED, INTRA_MODE_CONTEXT, INTRA_MODES, Partition,
    UV_DC_PRED, UV_INTRA_MODES_CFL_ALLOWED, UV_INTRA_MODES_CFL_NOT_ALLOWED, coeff_cdf_q_ctx,
};
use crate::transform::{
    ForwardPolicy, TxSize, dequantize_qm, dequantized_extent, forward_dct_with, forward_with,
    inverse_add, inverse_dct_add, inverse_dct_dc_add, quantize_coded_from_qm, quantize_coded_qm,
};
use crate::tx_partition::{self, TxSplit, TxfmContexts};
use crate::tx_type::{
    CODED_INTRA_TYPE_COUNT, IntraLumaTypes, chroma_tx_type, intra_luma_type_count, intra_luma_types,
};
use crate::warp_samples::WarpModel;
use nc_dsp::av1_mc::filter::Av1Filter;
use nc_dsp::{Av1Quantizer, Av1TxType, BlockSize, CdefSource, Dsp};
use nc_encoder::symbol_cost::symbol_bits;

mod delta_q;
mod final_cost;
mod interp_filter;
mod key_chroma;
mod leaf_choices;
mod local_warp;
mod node_trial;
mod p_intra;
mod segments;
mod stress;
use crate::segment_id::MAX_SEGMENTS;
use delta_q::DeltaQ;
pub use leaf_choices::Av1LeafChoices;
use leaf_choices::{IntraLeaf, LeafChoiceSlots};
use p_intra::InterFrameIntra;
use segments::SegmentCoding;
use stress::RandomSyntax;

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

/// How an inter block's vector is signalled (AV1 `YMode` of inter blocks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InterMode {
    /// List position 0.
    Nearest,
    /// List position 1, 2 or 3 (`RefMvIdx`: 1 + the `drl_mode` run).
    Near(usize),
    /// The global (zero) vector.
    Global,
    /// A coded difference from list position 0, 1 or 2 (`RefMvIdx`: the
    /// `drl_mode` run). The encoder's own choice always predicts from 0.
    New(usize),
}

impl InterMode {
    /// The mode as recorded for later blocks.
    fn block_mode(self) -> BlockMode {
        match self {
            Self::Nearest => BlockMode::Nearest,
            Self::Near(_) => BlockMode::Near,
            Self::Global => BlockMode::Global,
            Self::New(_) => BlockMode::New,
        }
    }

    /// Whether this is `NEWMV`.
    fn is_new(self) -> bool {
        matches!(self, Self::New(_))
    }

    /// The list position the mode names or predicts from, and the first
    /// `drl_mode` position: `NEWMV` codes the run from 0, `NEARMV` from 1
    /// (AV1 §5.11.23 `read_drl_mode`). `None` for modes without `drl_mode`.
    fn drl(self) -> Option<(usize, usize)> {
        match self {
            Self::New(index) => Some((index, 0)),
            Self::Near(index) => Some((index, 1)),
            Self::Nearest | Self::Global => None,
        }
    }
}

/// The `drl_mode` symbols coding list position `index` for a mode whose run
/// starts at `first` (AV1 §5.11.23): one symbol per position the stack can
/// still move past, until the run stops at `index`. Each item is the
/// position (for the context) and the symbol.
fn drl_symbols(
    stack: &MvStack,
    (index, first): (usize, usize),
) -> impl Iterator<Item = (usize, bool)> {
    (first..first + DRL_SYMBOLS)
        .filter(move |&position| stack.count > position + 1)
        .take_while(move |&position| position <= index)
        .map(move |position| (position, index > position))
}

/// How a compound inter block's vector pair is signalled (AV1 §5.11.23, §5.11.26
/// `compound_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompoundInterMode {
    /// `NEAREST_NEARESTMV` (symbol 0): stack position 0 for both lists.
    NearestNearest,
    /// `NEAR_NEARMV` (symbol 1): stack position `1..=3` for both lists.
    NearNear(usize),
    /// `NEAREST_NEWMV` (symbol 2): position 0 for list 0, coded delta from 0 for list 1.
    NearestNew,
    /// `NEW_NEARESTMV` (symbol 3): coded delta from 0 for list 0, position 0 for list 1.
    NewNearest,
    /// `NEAR_NEWMV` (symbol 4): position `1..=3` for list 0, coded delta from that position for list 1.
    NearNew(usize),
    /// `NEW_NEARMV` (symbol 5): coded delta from position `1..=3` for list 0, that position for list 1.
    NewNear(usize),
    /// `GLOBAL_GLOBALMV` (symbol 6): zero vector for both lists.
    GlobalGlobal,
    /// `NEW_NEWMV` (symbol 7): coded delta from position `0..=2` for both lists.
    NewNew(usize),
}

impl CompoundInterMode {
    const fn symbol(self) -> usize {
        match self {
            Self::NearestNearest => 0,
            Self::NearNear(_) => 1,
            Self::NearestNew => 2,
            Self::NewNearest => 3,
            Self::NearNew(_) => 4,
            Self::NewNear(_) => 5,
            Self::GlobalGlobal => 6,
            Self::NewNew(_) => 7,
        }
    }

    const fn block_mode(self) -> BlockMode {
        match self {
            Self::NearestNearest => BlockMode::Nearest,
            Self::NearNear(_) => BlockMode::Near,
            Self::GlobalGlobal => BlockMode::Global,
            Self::NearestNew
            | Self::NewNearest
            | Self::NearNew(_)
            | Self::NewNear(_)
            | Self::NewNew(_) => BlockMode::New,
        }
    }

    const fn drl(self) -> Option<(usize, usize)> {
        match self {
            Self::NewNew(index) => Some((index, 0)),
            Self::NearNear(index) | Self::NearNew(index) | Self::NewNear(index) => Some((index, 1)),
            Self::NearestNearest | Self::NearestNew | Self::NewNearest | Self::GlobalGlobal => None,
        }
    }

    const fn new_mv_base(self) -> [Option<usize>; 2] {
        match self {
            Self::NearestNearest | Self::NearNear(_) | Self::GlobalGlobal => [None, None],
            Self::NearestNew => [None, Some(0)],
            Self::NewNearest => [Some(0), None],
            Self::NearNew(index) => [None, Some(index)],
            Self::NewNear(index) => [Some(index), None],
            Self::NewNew(index) => [Some(index), Some(index)],
        }
    }
}

fn drl_symbols_compound(
    stack: &CompoundMvStack,
    (index, first): (usize, usize),
) -> impl Iterator<Item = (usize, bool)> {
    (first..first + DRL_SYMBOLS)
        .filter(move |&position| stack.count > position + 1)
        .take_while(move |&position| position <= index)
        .map(move |position| (position, index > position))
}

/// Most `drl_mode` symbols of one block.
const DRL_SYMBOLS: usize = 2;

/// Coefficient entropy contexts (AV1 `AboveLevelContext` / `AboveDcContext`,
/// stored combined as in libaom), per plane, one byte per 4x4 unit.
#[derive(Debug)]
struct CoeffContexts {
    above: [Vec<u8>; 3],
    /// Left contexts of the current superblock row only.
    left: [Vec<u8>; 3],
}

impl CoeffContexts {
    /// The above and left entropy contexts of `span` in `plane`.
    fn slices(&self, plane: usize, span: ContextSpan) -> (&[u8], &[u8]) {
        (
            &self.above[plane][span.x4..span.x4 + span.w4],
            &self.left[plane][span.y4..span.y4 + span.h4],
        )
    }

    /// Contexts for a frame `mi_cols` mode-info units wide.
    fn new(mi_cols: usize) -> Self {
        let sb_mi = 1usize << (SUPERBLOCK_LOG2 as usize - MI_LOG2);
        Self {
            above: [vec![0; mi_cols], vec![0; mi_cols / 2], vec![0; mi_cols / 2]],
            left: [vec![0; sb_mi], vec![0; sb_mi / 2], vec![0; sb_mi / 2]],
        }
    }
}

/// `av1.restoration` value that restores key frames only: the key's bits
/// are the scarcest and every later frame inherits its quality, while inter
/// frames would pay the search on every frame.
const RESTORATION_KEYS_ONLY: f32 = 2.0;

/// The deferred `cdef_idx` literals of one 64x64 filter block, most
/// significant first: as many as the frame may code (`CdefFrameChoice`).
type CdefIndexSlots = [Option<LiteralSlot>; cdef::MAX_CDEF_BITS];

/// One CDEF syntax slot per 64x64 filter block of a coded picture.
fn cdef_slots(coded_width: usize, coded_height: usize) -> Vec<Option<CdefIndexSlots>> {
    vec![None; coded_width.div_ceil(64) * coded_height.div_ceil(64)]
}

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

/// Coding state that depends on the coded frame size: its size, mode-info and
/// context grids and CDEF state. Spatial SVC keeps one per layer and swaps
/// them whole when the coded layer changes, so switching layers inside a
/// temporal unit never reallocates.
#[derive(Debug)]
struct LayerGrids {
    /// Coded frame size (`FrameWidth`, `FrameHeight`): under superres the
    /// width is the reduced one the engine codes.
    width: usize,
    height: usize,
    mode_info: ModeInfoGrid,
    /// The coded 8x8 units of the frame being coded, which CDEF filters,
    /// recorded as each block codes its `skip`.
    cdef_map: CdefMap,
    contexts: CoeffContexts,
    /// Transform-size contexts of the coded neighbours.
    txfm: TxfmContexts,
    cdef_slots: Vec<Option<CdefIndexSlots>>,
    /// CDEF choices the current frame reuses from earlier frames and updates.
    cdef_memory: CdefMemory,
    /// `cdef_memory` as the last committed frame left it (the recode
    /// contract: each coding of a frame starts from it).
    committed_cdef_memory: CdefMemory,
    /// The kind of the last committed frame.
    committed_kind: FrameKind,
    /// `MSE_Y / MSE_C` of the last committed frame of this layer
    /// (`nc_encoder::plane_error_ratio`), measured while
    /// `quant.rd_trim_chroma` prices chroma by it.
    chroma_error_ratio: Option<f64>,
    /// The ratio of the frame being coded, kept once it is committed.
    frame_chroma_error_ratio: Option<f64>,
}

impl LayerGrids {
    fn new(width: usize, height: usize) -> Self {
        // The mode-info grid covers whole 8x8 luma units
        // (MiCols = 2 * ((frame_width + 7) >> 3), §7.21).
        let (coded_width, coded_height) = coded_picture_size(width, height);
        let mi_cols = coded_width >> MI_LOG2;
        let mi_rows = coded_height >> MI_LOG2;
        Self {
            width,
            height,
            mode_info: ModeInfoGrid::new(mi_cols, mi_rows),
            cdef_map: CdefMap::default(),
            contexts: CoeffContexts::new(mi_cols),
            txfm: TxfmContexts::new(2 * width.div_ceil(8)),
            cdef_slots: cdef_slots(coded_width, coded_height),
            cdef_memory: CdefMemory::default(),
            committed_cdef_memory: CdefMemory::default(),
            committed_kind: FrameKind::Key,
            chroma_error_ratio: None,
            frame_chroma_error_ratio: None,
        }
    }
}

/// `(coded_size, render_size)` stored in one DPB reference slot.
type SlotDimensions = ((usize, usize), (usize, usize));

/// Spatial SVC state on [`Av1Backend`] (`2` or `3` spatial layers).
#[derive(Debug)]
struct BackendSpatial {
    config: SpatialConfig,
    /// The grids of the layers not currently being coded (the active one is
    /// [`Av1Backend::grids`]).
    parked: [Option<LayerGrids>; nc_encoder::MAX_SPATIAL_LAYERS],
    active_spatial_id: usize,
    current_layer: SpatialLayerFrame,
    /// Coded and render dimensions stored in each DPB slot (`(coded, render)`).
    slot_size: [Option<SlotDimensions>; MAX_REFERENCE_SLOTS],
    /// Spatial layer id (`0..config.layers`) of the picture currently occupying
    /// each DPB slot, so a layer distinguishes its own unscaled temporal slots
    /// from lower-layer inter-layer slots held in `store`.
    slot_layer: [Option<u8>; MAX_REFERENCE_SLOTS],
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
    /// What this frame's per-superblock CDEF search changed against the
    /// choices it could have reused (`filter_search_evidence`).
    cdef_search_evidence: Option<SearchEvidence>,
    /// The per-superblock CDEF choice's outcome per filter block against
    /// the last picture's (`nc_encoder::FilterOutcome`).
    cdef_outcome: nc_encoder::OutcomeTracker<bool>,
    noise_sigma: f32,
    /// The engine chroma policy (`chroma.policy` 1): replaces
    /// `av1.chroma_delta_q` and its noise and key-frame adaptations.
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

/// Loop restoration state of the stream and of the frame being coded.
#[derive(Debug, Default)]
struct RestorationState {
    /// `enable_restoration` (sequence header): `av1.restoration` at
    /// configuration, without superres or spatial layers (whose unit grids
    /// the search does not map).
    sequence: bool,
    /// This frame searches restoration (and so reserves unit syntax).
    frame: bool,
    /// Each superblock's reserved unit syntax and its luma position.
    spans: Vec<(SpanSlot, (usize, usize))>,
    /// The frame's restoration, when any plane uses it.
    chosen: Option<FrameRestoration>,
    /// The filter's working buffers, kept across frames.
    scratch: nc_dsp::av1_restoration::Av1LrScratch,
}

/// The CDEF choices made once per frame (`Av1Backend::cdef_frame_choice`).
#[derive(Debug, Clone, Copy)]
struct CdefFrameChoice {
    /// Strengths are chosen per superblock (deferred `cdef_idx` slots).
    per_superblock: bool,
    /// The per-superblock search runs in full instead of reusing earlier
    /// frames' selection.
    search: bool,
    /// `cdef_idx` literals reserved per filter block: 1 for the off/model
    /// choice, `MAX_CDEF_BITS` for a multi-set key search.
    index_bits: usize,
}

/// What the trellis needs to price one transform block's coefficients.
#[derive(Debug, Clone, Copy)]
struct TrellisBlock {
    lambda: f32,
    max_states: usize,
    csf_tilt: f32,
    plane: PlaneType,
    syntax: TypeSyntax,
    /// Where the block's `TxbContext` comes from: plane, its 4x4 position
    /// and side in the context arrays, and whether it fills its block.
    /// Derived only for blocks the plain quantiser leaves coded.
    context: (usize, ContextSpan, bool),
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
        /// TRAIN6 150f calibrated QPs vs 0: PSNR-YUV/V1 BD −0.01%/+0.26%
        /// (all within ±0.8%); high-quality grid (pp22_004) −0.57%/−0.52%.
        /// A consistency fix: 0 sent key chroma to qindex 0 at inter q108.
        keyframe_chroma_scaled: 1.0, [0.0, 1.0],
            "key-frame chroma offset: 1 keeps the inter chroma/luma step ratio on key frames (fixed QP and rate control), 0 subtracts the inter qindex offset from the key qindex (much finer key chroma)",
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
        // Default 0 since 2026-11-28: the tuned -32 (was -24; staged TRAIN
        // proxy-6, AV1 Fast, J -1.58) moved to `chroma_delta_q_coarse`,
        // which ramps it in by quantiser.
        // The 11-23 baseline value (2026-11-28): its later adoption is replayed through the front gate.
        chroma_delta_q: -32.0, [-64.0, 63.0],
            "chroma quantiser offset in qindex units (DeltaQUDc = DeltaQUAc): higher codes chroma more coarsely",
        // As AV2's and VP9's (`nc_encoder::coarse_chroma_extra`): a qindex
        // offset is a step ratio that grows towards fine quantisers (-32 is
        // 1.6-1.8x on the ladder, 2.1x at qindex 55 and 5x at 33), so one
        // value over-codes chroma at high rates, where the inter chroma SAD
        // skip (`chroma_skip_sad_num`) was all that kept it in check: chroma
        // has no rate check of its own (docs/analysis/
        // rate-scaling-audit-2026-11-28.md section 8). The ramp reads the
        // frame's own qindex, keys included. -32 over qindex 60..120
        // against -32 everywhere (2026-11-28, AV1 Medium): direct loop
        // -0.1 % | -2.7 % BD (300-800 kbit/s | 4-9 Mbit/s; lowlight -5.8 %,
        // vidyo1 -3.6 % at high rate); pool quick L1 J -0.54 % [-0.83,
        // -0.24], probe mean +0.01 % [-0.16, +0.12]; 90..150 L1 -0.08 %.
        // The 11-23 baseline value (2026-11-28): its later adoption is replayed through the front gate.
        chroma_delta_q_coarse: 0.0, [-64.0, 0.0],
            "extra chroma qindex offset reached at av1.chroma_delta_q_coarse_end, ramped linearly from zero at av1.chroma_delta_q_coarse_start (0 off): with av1.chroma_delta_q 0, chroma is finer only at coarse quantisers",
        chroma_delta_q_coarse_start: 60.0, [0.0, 255.0],
            "frame qindex at which av1.chroma_delta_q_coarse starts to apply",
        chroma_delta_q_coarse_end: 120.0, [1.0, 255.0],
            "frame qindex from which the whole av1.chroma_delta_q_coarse applies",
        chroma_noise_scale: 2.0, [0.0, 32.0],
            "attenuate chroma_delta_q linearly to zero at this analyzed noise sigma: 0 disables adaptation; fractional values allowed",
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

impl CodecBackend for Av1Backend {
    type LeafChoices = Av1LeafChoices;

    fn coded_leaf_choices(&self) -> Option<Av1LeafChoices> {
        Some(self.leaf_choices.coded())
    }

    fn replay_leaf_choices(&mut self, choices: Av1LeafChoices) {
        self.leaf_choices.replay(choices);
    }

    fn filter_outcomes(&self) -> Vec<(nc_encoder::FilterTool, nc_encoder::FilterOutcome)> {
        self.cdef_outcome
            .frame()
            .map(|outcome| (nc_encoder::FilterTool::Cdef, outcome))
            .into_iter()
            .collect()
    }

    // λ, the zero-residual limits and the luma residual RD check follow the
    // planned step. CBR 150 f, crowd_mot20_06 at 150 kbps: 273 -> 159 kbps.
    const SUPPORTS_LAMBDA_HEADROOM: bool = true;
    // Superblock `delta_qindex` (AV1 §5.11.12, `delta_q`).
    const SUPPORTS_BLOCK_QP: bool = true;
    const BLOCK_QP_LOG2: u8 = SUPERBLOCK_LOG2;

    const PARAM_SPECS: &'static [&'static [nc_encoder::ParamSpec]] =
        &[Av1Params::SPECS, GrainParams::SPECS];
    /// Every `av1.*` parameter is read per frame (`set_frame_params`) except
    /// the stream-fixed ones below.
    const FRAME_PARAM_SPECS: &'static [&'static [nc_encoder::ParamSpec]] = &[Av1Params::SPECS];
    /// Frame ids are sequence-header syntax.
    const STREAM_FIXED_PARAMS: &'static [&'static str] = &[FRAME_IDS_PARAM, SEGMENT_QP_PARAM];
    /// Read per block (or re-derived on each switch, `use_light_params`);
    /// not the frame header's (`TxMode` from `inter_tx_split` is clamped),
    /// the rounding, chroma offsets or filters.
    const SUPERBLOCK_PARAMS: &'static [&'static str] = &[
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

    fn block_qp_grid(&self) -> (u8, usize) {
        if self.segment_qp {
            (SEGMENT_QP_LOG2, MAX_SEGMENTS - 1)
        } else {
            (Self::BLOCK_QP_LOG2, Self::BLOCK_QP_OFFSETS)
        }
    }

    /// A frame without `delta_q_present` or segment quantizers codes every
    /// block at the frame's qindex: the engine is told so, and budgets and
    /// learns from what was coded.
    fn block_qp_offset(&mut self, requested: i16) -> i16 {
        if self.delta_q.present() || self.segments.active() {
            self.segments.assign(requested)
        } else {
            0
        }
    }

    fn coded_bits(&mut self) -> Option<f64> {
        Some(self.writer.coded_bits())
    }
    /// `begin_frame` starts from committed state (slot CDFs, CDEF memory,
    /// the previous frame's kind); `commit_frame` advances it.
    const RECODE: bool = true;
    // Intra refresh: the inter-frame intra search keeps DC on the dirty
    // edge; no temporal motion (`use_ref_frame_mvs` 0).
    const INTRA_REFRESH: bool = true;
    const NODE_TRIALS: bool = true;

    const RECTANGULAR_LEAVES: bool = true;

    /// Key frames' `PARTITION_HORZ` / `VERT` (`av1.key_rect_partitions`),
    /// on nodes of 16x16 to 64x64 inside the picture: their halves are at
    /// least 16x8, so no chroma block is below 4x4 (AV1's sub-8x8 chroma
    /// sharing is not coded).
    fn partition_shapes(&self, node: &Block) -> ShapeSet {
        let applies = self.kind == FrameKind::Key
            && self.params.key_rect_partitions >= 0.5
            && self.random.is_none()
            && (MIN_RECT_NODE_LOG2..=SUPERBLOCK_LOG2).contains(&node.log2_size())
            && node.x + node.width() <= self.grids.width
            && node.y + node.height() <= self.grids.height;
        if applies {
            ShapeSet::of(&[PartitionShape::Horizontal, PartitionShape::Vertical])
        } else {
            ShapeSet::EMPTY
        }
    }

    fn shape_bits(&self, node: &Block, shape: PartitionShape) -> f32 {
        match self.partition_symbol(node, shape_partition(shape)) {
            PartitionSymbol::Full { ctx, .. } => {
                self.cdfs.partition[ctx].bits(shape_partition(shape) as usize)
            }
            PartitionSymbol::Binary(_) | PartitionSymbol::Implied => 0.0,
        }
    }

    fn write_shape(&mut self, node: &Block, shape: PartitionShape) {
        self.write_partition_symbol(node, shape_partition(shape));
    }

    /// The DC-aware intra test stays off for AV1: on VAL-150 (full gate) it
    /// loses VMAF v1 although PSNR gains. With every block also trying intra
    /// (gate 0): PSNR-YUV -8.20%, VMAF v1 +6.06% on val-proxy-5 (airport
    /// +24.5% V1); with the default gate: -0.92% / +0.26% on all 11 natural
    /// clips. H.264 and HEVC keep it (see docs/handoff/hevc.md).
    ///
    /// The motion-decision values below are now the engine's defaults
    /// (`nc_encoder` `DecisionParams`); their AV1 measurements stay here.
    ///
    /// NEW sub-sample refinement is skipped when the search seed already
    /// predicts within 0.03 λ per sample (a speed heuristic: it saves the
    /// bilinear refinement evaluations on blocks whose residual is already
    /// negligible). Callgrind 31 f: -7.0% bodycam BC1, -4.0% crowd09
    /// instructions; staged TRAIN screen proxy-6 PSNR-YUV/VMAF-v1 BD
    /// +0.59%/+0.52%, every class within +1.2% (0.1 saved -9.6% but cost
    /// crowd/pan over +3%). Evidence `work/av1-heldout/cpu/seed003.txt`.
    ///
    /// Default is the quality point of the preset pair (docs/PROCEDURES.md,
    /// "Preset roles"); AV1 Fast pins the engine values back. Measured
    /// alone on proxy-6 (150f, PSNR-YUV / VMAF v1 BD, P instructions
    /// crowd09 + bc1 at q180):
    /// - sub-pel move margins 1 (no 10% margin for half/quarter moves):
    ///   -1.17% / -1.03%, +3.4%;
    /// - the four-neighbour integer probe, ungated: -1.76% / -2.10%, +2.6%;
    /// - refining the best cheap (NEAREST/NEAR) vector as a NEW candidate,
    ///   gate 0.05 λ: -1.41% / -0.82%, +10.1%.
    ///
    /// `planner.depth_removal_min_quantizer` 0.8: no depth removal at
    /// `base_q_idx` <= 204, so fine texture can split below 32x32.
    /// `J_real` TRAIN (18 clips incl. texture): BETTER, quality -3.5% full /
    /// -1.5% low, no clip worse on the full curve, no guards, for +4.6%
    /// (crowd09) / +9.7% (bc1) instructions at q160. Fast keeps 0.
    ///
    /// Trellis quantisation (`quant.*`, `docs/handoff/trellis.md`) on
    /// P frames: λ×0.6, one survivor per position, chroma at 0.25. `J_real`
    /// staged TRAIN (18 clips) BETTER: quality −2.2% full / −2.2% low, every
    /// class and every metric better (PSNR-YUV −2.4%, NEG −2.2%, MS-SSIM
    /// −2.1%, VMAF v1 −2.5%), worst clip `bodycam_bc1` +1.3%, no guard, for
    /// +15% P-frame instructions (q180, key frames unchanged): J −0.7 at
    /// k 0.1. λ×1 with two survivors lost on TRAIN (bodycam NEG +5.4%,
    /// J +0.3) and drifted on long GOPs (airport −0.15 dB Y by the last
    /// third); key frames trellised tripped the static `quality_low` guard.
    /// Single-key long GOP vs off at equal rate: airport 600 kbps YUV
    /// +0.09/+0.07/+0.02 dB per third, chirla 150 kbps −0.01/+0.05/+0.07,
    /// homes390 300 kbps −0.04/−0.05/−0.06. Fast keeps the trellis off.
    ///
    /// Key-frame intra set (`av1.keyframe_*`, SVT M8-M10 key frames;
    /// `docs/handoff/av1.md`): oblique directions, coarse-to-fine angle
    /// deltas and filter intra, the best 3 SATD-ranked extras transform
    /// costed. Filter intra also adds a `use_filter_intra` flag to P-frame
    /// DC blocks. `J_real` staged TRAIN (18 clips) BETTER: quality −0.6%
    /// full / −0.4% low, static −1.3%, worst clip `bodycam_bc1` (low +4.0%),
    /// no guard, periodic-key pulse +0.18 dB: J −0.3 at k 0.1 with dCPU
    /// 2.5%. Key/P instructions (q200, x86) 8.3x → 13.3x crowd09, 7.7x →
    /// 12.8x bc1, 12.0x → 20.8x airport; Jetson CPU 6.6x → 9.8x crowd09,
    /// 8.7x → 13.3x airport (the Default's key/P guard is ~15x, Fast's
    /// ~10x). Fast keeps all three off.
    /// The high-quality frame's slot is one more `ref_frame_idx` entry and
    /// refresh bit beside the layer pattern's (AV1 §5.9.2); every frame of a
    /// flat mini-GOP and every high-quality frame has `temporal_id` 0, so no
    /// frame references a higher layer.
    const SECOND_REFERENCE_WITH_LAYERS: bool = true;
    // Slots are named by index, without order hints (`enable_order_hint`
    // 0, obu.rs); frame ids, when coded, are sized to cover this reach
    // (`configured_frame_ids`).
    const SECOND_REFERENCE_REACH: u64 = nc_encoder::MAX_REFERENCE_AGE - 1;

    /// A vector component lies strictly between `MV_LOW` and `MV_UPP`, ±2048
    /// samples (AV1 §6.10.25 `is_mv_valid`): [`to_av1_mv`] takes no other.
    const VECTOR_REACH: usize = (MV_UPP as usize >> MV_EIGHTHS_LOG2) - 1;

    // The fixed-QP profile (`--qp`): every high-quality frame of the unified
    // plan carries the second reference (no cadence-strength gate), with the
    // full mode decision against it, a static reference pattern as the
    // standards' test conditions use. Fixed QP, matched QP (nceval.fixedqp,
    // 16 pool clips): draw fixedqp-2026-11-15 J -1.9% [-2.9, -0.9], draw
    // fixedqp-2026-11-15-second -2.4% [-4.2, -0.8]; each half alone -0.3 to
    // -1.2%. docs/analysis/fixed-qp-gap-2026-11-14.md "fixed-QP profile".
    // The other AV1 presets pin the plan off, so the profile is inert there.
    // It also codes a period-8 QP cadence at base boost 4 (leaf 1, the engine's), no
    // start-up cadence: medium, 600 f fixed QP, nceval.fixedqp draw
    // fixedqp-2026-11-22: AV1 adopt draw J -1.34 % [-1.67, -0.99] n 48, VP9
    // -1.53 % [-1.74, -0.76] n 22, AV2 -1.31 % [-1.62, -0.65] n 24 (quick);
    // AV1 at 150 f -0.21 %. Slow / slower (quick, 600 f, base 57f355565):
    // AV1 -0.65 / -1.84 %, VP9 -0.79 / -1.46 %, AV2 -1.10 / -1.74 %, every
    // interval below zero. The fast rungs and the SVC files, not screened, pin
    // the old cadence. docs/handoff/vvc.md "Fixed-QP cascade sweep" (VVC, HEVC
    // and H.264 did not hold).
    const FIXED_QP_PARAMS: &'static [(&'static str, f32)] = &[
        ("structure.secondary_min_depth", 0.0),
        ("refs.second_full", 1.0),
        ("rate.cadence_period", 8.0),
        ("rate.cadence_base_boost", 4.0),
        ("rate.cadence_startup_period", 0.0),
    ];

    const DEFAULT_PARAMS: &'static [(&'static str, f32)] = &[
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
    ];

    fn new(config: &EncoderConfig) -> Result<Self, ConfigError> {
        check_quantizer_and_block(config)?;
        let params = Av1Params::from_overrides(&config.params);
        let superres = configured_superres(&params, config)?;
        let restoration_sequence = params.restoration >= 0.5 && superres.is_none();
        let width = superres
            .as_ref()
            .map_or(config.width, |s| downscaled_width(config.width, s.denom()));
        let dsp = Dsp::new();
        Ok(Self {
            lambda_scale: 1.0,
            grids: LayerGrids::new(width, config.height),
            stream_size: (config.width, config.height),
            superres,
            store: ReferenceStore::default(),
            reference_held: false,
            steps: QuantSteps::for_qindex(config.quantizer),
            chroma_steps: QuantSteps::for_qindex(config.quantizer),
            cdfs: Box::new(CdfContext::new(
                coeff_cdf_q_ctx(config.quantizer),
                nc_dsp::Av1DenseLevels::for_dsp(&dsp),
            )),
            slot_cdfs: std::array::from_fn(|_| None),
            references: FrameReferences::FLAT,
            frame_ids: configured_frame_ids(&params, config),
            temporal_layers: config.temporal_layers,
            signal: config.signal,
            frame_rate: config.frame_rate,
            quantizer_mode: QuantizerMode::Fixed,
            key_qindex_offset: config.key_qp_offset,
            base_q_idx: config.quantizer,
            frame_q_idx: config.quantizer,
            block_q_idx: config.quantizer,
            delta_q: DeltaQ::with_res(params.delta_q_res.round() as u8),
            segments: SegmentCoding::default(),
            segment_qp: params.segment_qp >= 0.5,
            frame_chroma_delta_q: noise_adapted_chroma_delta(
                params.chroma_delta_q,
                0.0,
                params.chroma_noise_scale,
            ),
            frame_qm: None,
            rounding_q7: params.keyframe_rounding_q7.round() as i32,
            chroma_rounding_q7: params.keyframe_rounding_q7.round() as i32,
            cdef: CdefStrengthSets::default(),
            cdef_input: CdefSource::default(),
            cdef_scratch: CdefScratch::default(),
            cdef_frame: CdefFrameChoice {
                per_superblock: false,
                search: true,
                index_bits: 1,
            },
            cdef_search_evidence: None,
            cdef_outcome: nc_encoder::OutcomeTracker::default(),
            noise_sigma: 0.0,
            chroma_policy: nc_encoder::chroma_policy::ChromaPolicy::from_params(&config.params),
            kind: FrameKind::Key,
            current: None,
            writer: SymbolWriter::new(),
            dsp,
            scratch: Scratch::new(),
            still_skipped: None,
            leaf_choices: LeafChoiceSlots::default(),
            encoder_info: None,
            max_bitrate_bps: None,
            luma_copy: None,
            refresh: None,
            shave_min_zero_run: params.shave_min_zero_run.round() as usize,
            chroma_skip_sad_num: params.chroma_skip_sad_num.round() as u32,
            params,
            loop_filter: LoopFilterParams::OFF,
            filter_scratch: loopfilter::FilterScratch::default(),
            tx_mode: TxMode::Largest,
            random: None,
            switchable_filters: None,
            psy_rd: None,
            final_scratch: final_cost::FinalScratch::default(),
            trellis: TrellisSettings::from_params(&QuantParams::from_overrides(&config.params)),
            rd_trim: nc_encoder::RateTrim::from_overrides(&config.params),
            chroma_trim: nc_encoder::RateTrim::chroma_from_params(&QuantParams::from_overrides(
                &config.params,
            )),
            alternate: None,
            filter_effort: FilterEffort::FULL,
            first_key_refine: false,
            gates: GateParams::from_overrides(&config.params),
            intra_stage: IntraStage::from_overrides(&config.params),
            grain: GrainState::new(GrainParams::from_overrides(&config.params)),
            active_ref: ReferenceChoice::Primary,
            spatial: None,
            restoration: RestorationState {
                sequence: restoration_sequence,
                ..RestorationState::default()
            },
            node_trials: node_trial::NodeTrials::default(),
            last_coded: None,
            local_warp: local_warp::WarpSignalling::for_stream(&params),
        })
    }

    /// Deblocking modifies up to 6 samples (13-tap filter, AV1 §7.14.6.4);
    /// CDEF then picks each 8x8 block's direction from all its samples and
    /// reads 2 more beyond it (§7.15.2), so influence spreads about 11
    /// samples; 16 with margin.
    fn loop_filter_reach(&self) -> usize {
        AV1_LOOP_FILTER_REACH
    }

    fn superblock_log2(&self) -> u8 {
        SUPERBLOCK_LOG2
    }

    fn full_spectrum_log2(&self) -> u8 {
        FULL_SPECTRUM_LOG2
    }

    fn min_block_log2(&self) -> u8 {
        MIN_BLOCK_LOG2
    }

    fn supports_inter(&self) -> bool {
        true
    }

    fn coded_size(&self, width: usize, height: usize) -> (usize, usize) {
        coded_picture_size(width, height)
    }

    fn frame_size(&self, width: usize, height: usize) -> (usize, usize) {
        match &self.superres {
            Some(superres) => (downscaled_width(width, superres.denom()), height),
            None => (width, height),
        }
    }

    fn output_picture(&self) -> Option<&Picture> {
        self.superres.as_ref().and_then(Superres::output)
    }

    fn supports_scaled_references(&self) -> bool {
        self.superres.is_none()
    }

    /// The new size takes effect from the next frame (§5.9.5 – §5.9.7
    /// `frame_size_override_flag`); the old pictures stay the references
    /// until refreshed.
    fn set_frame_size(
        &mut self,
        width: usize,
        height: usize,
        references: &[Option<&Picture>],
    ) -> Result<(), ConfigError> {
        if self.superres.is_some() {
            return Err(ConfigError::Resolution(
                "not with av1.superres_denom (references are upscaled)",
            ));
        }
        if (width, height) == (self.grids.width, self.grids.height) {
            return Ok(());
        }
        let (stream_width, stream_height) = self.stream_size;
        if width > stream_width || height > stream_height {
            return Err(ConfigError::Resolution(
                "a frame cannot be larger than the sequence header's maximum",
            ));
        }
        let current = (self.grids.width, self.grids.height);
        let scalable = references
            .iter()
            .enumerate()
            .filter(|(_, picture)| picture.is_some())
            .map(|(slot, _)| self.store.held(slot).map_or(current, HeldReference::size))
            .all(|reference| nc_encoder::scaled_reference_allowed(reference, (width, height)));
        if !scalable {
            return Err(ConfigError::Resolution(
                "AV1 scales a reference at most 2x down and 16x up (§7.11.3.3)",
            ));
        }
        hold_engine_pictures(&mut self.store, references, current);
        let (coded_width, coded_height) = coded_picture_size(width, height);
        let mi_cols = coded_width >> MI_LOG2;
        self.grids.width = width;
        self.grids.height = height;
        self.grids.mode_info = ModeInfoGrid::new(mi_cols, coded_height >> MI_LOG2);
        self.grids.contexts = CoeffContexts::new(mi_cols);
        self.grids.txfm = TxfmContexts::new(2 * width.div_ceil(8));
        self.grids.cdef_slots = cdef_slots(coded_width, coded_height);
        // The remembered per-filter-block CDEF choices index the old grid.
        self.grids.cdef_memory = CdefMemory::default();
        self.grids.committed_cdef_memory = CdefMemory::default();
        Ok(())
    }

    fn supports_temporal_layers(&self) -> bool {
        true
    }

    /// Spatial S1 frames carry the lower layer here; flat streams carry the
    /// last high-quality frame (`refs.second`, the engine's long-term slot).
    /// Both are a second `ref_frame_idx` entry (AV1 §5.9.2) and a per-block
    /// reference choice, so the same syntax serves both.
    fn supports_second_reference(&self) -> bool {
        true
    }

    fn supports_compound_reference(&self) -> bool {
        self.frame_reference_select()
    }

    fn select_reference(&mut self, _block: &Block, reference: ReferenceChoice) {
        self.active_ref = reference;
    }

    fn supports_spatial_layers(&self) -> bool {
        true
    }

    fn max_spatial_layers(&self) -> u8 {
        3
    }

    fn configure_spatial(&mut self, spatial: &SpatialConfig) -> Result<(), ConfigError> {
        if self.superres.is_some() {
            return Err(ConfigError::SpatialScalability(
                "spatial SVC cannot be combined with av1.superres_denom",
            ));
        }
        if self.grain.is_some() {
            return Err(ConfigError::SpatialScalability(
                "spatial SVC cannot be combined with film grain synthesis",
            ));
        }
        if !spatial
            .layer_sizes
            .windows(2)
            .all(|w| nc_encoder::scaled_reference_allowed(w[0], w[1]))
        {
            return Err(ConfigError::SpatialScalability(
                "AV1 spatial layer scale exceeds §7.11.3.3 limits",
            ));
        }
        // Layers of different sizes would need a unit grid per layer, and
        // `spatial_sequence_header` omits frame_id_numbers_present_flag.
        self.restoration.sequence = false;
        self.frame_ids = None;
        let top_id = spatial.layers.saturating_sub(1);
        let top_idx = usize::from(top_id);
        let mut parked: [Option<LayerGrids>; nc_encoder::MAX_SPATIAL_LAYERS] =
            std::array::from_fn(|_| None);
        for (idx, &(w, h)) in spatial.layer_sizes.iter().enumerate().take(top_idx) {
            parked[idx] = Some(LayerGrids::new(w, h));
        }
        self.spatial = Some(Box::new(BackendSpatial {
            config: spatial.clone(),
            parked,
            active_spatial_id: top_idx,
            current_layer: SpatialLayerFrame {
                spatial_id: top_id,
                temporal_id: 0,
                width: spatial.full_size.0,
                height: spatial.full_size.1,
                key_unit: true,
                intra_only: false,
                from_base_only: false,
                max_bitrate_bps: None,
            },
            slot_size: [None; MAX_REFERENCE_SLOTS],
            slot_layer: [None; MAX_REFERENCE_SLOTS],
        }));
        Ok(())
    }

    fn prepare_spatial_layer(&mut self, layer: SpatialLayerFrame) {
        self.switch_spatial_layer(layer);
    }

    fn commit_spatial_reference(
        &mut self,
        spatial_id: u8,
        recon: &Picture,
        size: (usize, usize),
        refresh: SlotMask,
        refresh_all: bool,
    ) {
        // Hold the normative picture only when the layer above predicts from
        // it in this unit (AV1 §7.11.3.3 scaled prediction).
        let store_for_upper = self.spatial.as_ref().is_some_and(|sp| {
            spatial_id + 1 < sp.config.layers
                && sp
                    .config
                    .inter_layer
                    .active_in_unit(sp.current_layer.key_unit)
        });
        let held = (store_for_upper && (refresh_all || !refresh.is_empty()))
            .then(|| HeldReference::new(Rc::new(recon.clone()), size.0, size.1));
        self.store.commit(refresh_all, refresh, held.as_ref());
    }

    /// Every reference names a slot (`ref_frame_idx`) and every frame its
    /// `refresh_frame_flags`, so the long-term slot needs nothing new.
    fn enable_block_qp(&mut self) {
        if self.segment_qp {
            self.segments.enable();
        } else {
            self.delta_q.enable();
        }
    }

    fn enable_random_decisions(&mut self, rng: nc_encoder::DebugRng) {
        self.random = Some(RandomSyntax::new(rng));
    }

    fn supports_long_term_reference(&self) -> bool {
        true
    }

    // Exact candidate ranking already produced these pixels and statistics.
    // Retaining the improving winner avoids filtering it again for initial
    // prediction and residual rejection; the one-reference frame contract
    // plus block/MV/filter checks makes reuse exact. Joint-fast GOP300 host
    // instructions fall5.00%/2.54% on bodycam/crowd; paired native CPU
    // falls4.51%/0.83%, with identical streams.
    const CACHE_EXACT_LUMA: bool = true;

    fn cache_exact_luma(
        &mut self,
        block: &Block,
        mv: Mv,
        filter: nc_dsp::Filter,
        prediction: &[u8],
        stats: nc_dsp::Variance,
    ) {
        let area = block.size() * block.size();
        let secondary_ref = self.is_secondary();
        self.scratch.luma_prediction[..area].copy_from_slice(prediction);
        self.scratch.cached_luma = Some(CachedLuma {
            block: *block,
            mv: to_av1_mv(mv),
            filter,
            secondary_ref,
            stats,
        });
    }

    const REUSE_PLANNED_LUMA_STATS: bool = true;

    fn reuse_planned_luma_stats(&mut self, block: &Block, mv: Mv, stats: nc_dsp::Variance) {
        self.scratch.planned_luma = Some((*block, to_av1_mv(mv), stats));
    }

    fn luma_filter(&self) -> Option<nc_dsp::Filter> {
        Some(nc_dsp::Filter::Av1)
    }

    fn lambda(&self) -> f32 {
        let q = (self.block_q_idx as usize).min(AC_QLOOKUP.len() - 1);
        let step = f32::from(AC_QLOOKUP[q]) / AC_Q_PER_SAMPLE_STEP;
        self.params.lambda_per_step_squared * step * step * self.lambda_scale
    }

    fn relative_quantizer(&self) -> f32 {
        self.base_q_idx as f32 / QINDEX_MAX as f32
    }

    /// The cheapest inter leaf at the current probabilities: skipped,
    /// inter, `LAST_FRAME`, `NEARESTMV`, each symbol at its cheapest
    /// context (VP9's estimate averages over contexts; for AV1 that charged
    /// rarely used, dear contexts and over-merged crowd: `J_real` +1.8%).
    /// Without it a split paid only its partition symbols, so whole-sample
    /// variance gains worth well under one bit split 64x64 blocks at low
    /// rates (`FoodMarket` 720p, 100 kbps: a median gain of 0.2–0.6 λ for 3
    /// extra leaves).
    fn planner_leaf_bits(&self) -> f32 {
        fn cheapest(costs: impl Iterator<Item = f32>) -> f32 {
            costs.fold(f32::INFINITY, f32::min)
        }
        let cdfs = &self.cdfs;
        cheapest(cdfs.skip.iter().map(|c| c.bits(1)))
            + cheapest(cdfs.intra_inter.iter().map(|c| c.bits(1)))
            + cheapest(cdfs.single_ref.iter().map(|ctx| {
                SINGLE_REF_SYMBOLS_FOR_LAST
                    .iter()
                    .map(|&p| ctx[p].bits(0))
                    .sum::<f32>()
            }))
            + cheapest(cdfs.new_mv.iter().map(|c| c.bits(1)))
            + cheapest(cdfs.zero_mv.iter().map(|c| c.bits(1)))
            + cheapest(cdfs.ref_mv.iter().map(|c| c.bits(0)))
            + if self.switchable_filters.is_some() {
                cheapest(cdfs.interp_filter.iter().map(|c| c.bits(0)))
            } else {
                0.0
            }
    }

    fn partition_bits(&self, node: &Block, split: bool) -> f32 {
        let partition = if split {
            Partition::Split
        } else {
            Partition::None
        };
        match self.partition_symbol(node, partition) {
            PartitionSymbol::Full { ctx, nsyms: _ } => {
                self.cdfs.partition[ctx].bits(partition as usize)
            }
            PartitionSymbol::Binary(cdf) => symbol_bits(&cdf, usize::from(split)),
            PartitionSymbol::Implied => 0.0,
        }
    }

    fn supports_intra_leaf_cost(&self) -> bool {
        true
    }

    fn intra_leaf_cost(&mut self, source: &Picture, block: &Block) -> Option<f32> {
        let (above, left) = self.key_mode_context(block);
        let (cfl, _) = uv_mode_alphabet(block);
        let mode_bits = self.cdfs.kf_y_mode[above][left].bits(DC_PRED)
            + self.cdfs.uv_mode[cfl][DC_PRED].bits(UV_DC_PRED);
        let cost = [PlaneIndex::Y, PlaneIndex::U, PlaneIndex::V]
            .into_iter()
            .map(|plane| self.intra_plane_cost(source, block, plane))
            .sum::<f32>();
        Some(cost + self.lambda() * mode_bits)
    }

    fn static_skip_vector(&mut self, _block: &Block) -> Option<Mv> {
        // Also the vector of the engine's noise skip, which needs no
        // `av1.still_skip`.
        Some(Mv::ZERO)
    }

    fn begin_node_trial(&mut self, node: &Block, recon: &Picture) {
        self.open_node_trial(node, recon);
    }

    fn begin_node_pricing(&mut self, node: &Block, _recon: &Picture) {
        self.open_node_pricing(node);
    }

    fn node_trial_cost(&mut self, source: &Picture, recon: &Picture) -> f32 {
        self.node_trial_price(source, recon)
    }

    fn node_trial_parts(
        &mut self,
        source: &Picture,
        recon: &Picture,
    ) -> Option<nc_encoder::NodeTrialParts> {
        Some(self.node_trial_split_price(source, recon))
    }

    fn node_trial_summary(&self) -> Option<nc_encoder::NodeTrialSummary> {
        Some(self.node_trial_coded_summary())
    }

    fn undo_node_trial(&mut self, recon: &mut Picture) {
        self.undo_node(recon);
    }

    fn keep_node_candidate(&mut self, recon: &Picture) {
        self.keep_node(recon);
    }

    fn restore_node_candidate(&mut self, recon: &mut Picture) {
        self.restore_kept_node(recon);
    }

    fn end_node_trial(&mut self) {
        self.close_node_trial();
    }

    fn last_cu_skipped(&self) -> bool {
        self.last_block_skipped()
    }

    /// `NEARESTMV` (`final_cost.rs`): the winner walk keeps it, and the
    /// final decision stage sets it against the ranking's winner.
    fn skip_vector(&mut self, block: &Block) -> Option<Mv> {
        Some(self.nearest_vector(block))
    }

    fn final_intra_screen(
        &mut self,
        source: &Picture,
        recon: &Picture,
        block: &Block,
    ) -> Option<(f32, f32)> {
        self.prices_final_candidates()
            .then(|| self.screen_intra(source, recon, block))
    }

    fn final_coded_cost(
        &mut self,
        source: &Picture,
        reference: &Picture,
        block: &Block,
        candidate: nc_encoder::FinalCandidate,
    ) -> Option<f32> {
        self.prices_final_candidates()
            .then(|| self.price_final(source, reference, block, candidate))
            .flatten()
    }

    fn set_psy_rd(&mut self, psy: Option<nc_encoder::PsyRd>) {
        self.psy_rd = psy;
    }

    /// Random decisions bypass the pricing; a held reference predicts
    /// scaled, not from the picture the stage is given.
    fn prices_final_candidates(&self) -> bool {
        self.random.is_none() && self.held_reference().is_none()
    }

    fn copied_reference(&self, block: &Block) -> bool {
        // A held reference's prediction is not a copy of the engine's.
        self.luma_copy == Some((block.x, block.y)) && self.held_reference().is_none()
    }

    /// `av1.still_skip`: a still block whose zero-vector residual would
    /// quantise to zero in every plane is coded as the zero vector with no
    /// residual (`nc_encoder::still_skip`); so is one the engine's noise
    /// skip passes (`test.within_noise`).
    fn try_static_skip(
        &mut self,
        block: &Block,
        source: &Picture,
        reference: &Picture,
        recon: &mut Picture,
        test: StaticSkipTest,
    ) -> bool {
        // A held reference predicts scaled, not the engine's proxy.
        if self.held_reference().is_some() {
            return false;
        }
        let still = test.still && self.params.still_skip >= 0.5;
        let bound_scale = self.params.still_skip_limit_scale;
        let accepted = test.within_noise
            || test.repeat
            || (still && {
                let limits = PlaneZeroLimits {
                    luma: self.zero_limits(PlaneIndex::Y),
                    chroma: self.zero_limits(PlaneIndex::U),
                }
                .scaled(bound_scale);
                zero_vector_residual_is_zero(&self.dsp, block, source, reference, limits)
            });
        if accepted {
            copy_zero_vector_prediction(&self.dsp, block, reference, recon);
            self.still_skipped = Some((block.x, block.y));
        }
        accepted
    }

    fn mv_candidates(&mut self, block: &Block, out: &mut Vec<Mv>) {
        let stack = self.stack_for(block);
        // NEARESTMV denotes list position 0 and NEARMV positions 1..=3 (SVT's
        // light-PD1 `near_count`; AV1 allows three through `drl_mode`). Where
        // the list is shorter they are the global vector, zero, which the
        // engine adds itself. Offering positions 2 and 3 as well as 1:
        // quick clips, 10 s IP, PSNR-YUV BD vs svtav1-m12 (fast check)
        // +35.5% → +35.0% (bodycam −1.6, dashcam −1.3 points).
        let near_count = (self.params.near_count as usize).min(MAX_NEAR_INDEX);
        for &mv in &stack.mvs[..stack.count.min(1 + near_count)] {
            out.push(to_engine_mv(mv));
        }
    }

    fn mode_bits(&self, block: &Block, mode: &PredictionMode) -> f32 {
        match *mode {
            PredictionMode::IntraDc => {
                let (above, left) = self.neighbours(block);
                let intra_inter = intra_inter_context(above, left);
                let cdfs = &self.cdfs;
                let filter_flag = if self.codes_filter_intra(block, IntraMode::Dc) {
                    cdfs.filter_intra
                        [filter_intra_size_context(block.log2_width, block.log2_height)]
                    .bits(0)
                } else {
                    0.0
                };
                cdfs.intra_inter[intra_inter].bits(0)
                    + cdfs.y_mode[size_group(block)].bits(DC_PRED)
                    + cdfs.uv_mode[uv_mode_alphabet(block).0][DC_PRED].bits(UV_DC_PRED)
                    + filter_flag
            }
            PredictionMode::Inter(mv) => {
                // A vector outside AV1's range has no code: a far vector
                // (a second-reference seed at `VECTOR_REACH`, a neighbour's
                // in the list) refined a step further out reaches it.
                let Some(mv) = valid_av1_mv(mv) else {
                    return f32::INFINITY;
                };
                let secondary_ref = self.is_secondary();
                // Mode decision prices every candidate vector of the block
                // [`Self::stack_for`] cached: read the cache in place (a
                // copy of it cost more than the pricing).
                if let Some(c) = self
                    .current
                    .as_ref()
                    .filter(|c| c.block == *block && c.secondary_ref == secondary_ref)
                {
                    return match inter_mode_for(&c.stack, mv) {
                        InterMode::Nearest => c.nearest_total,
                        InterMode::Global => c.global_total,
                        InterMode::Near(index) => c.near_total[index - 1],
                        InterMode::New(index) => {
                            let pred = c.stack.vector(index);
                            if !mvcoding::codable(mv, pred) {
                                return f32::INFINITY;
                            }
                            debug_assert_eq!(index, 0);
                            c.inter_base_bits + (c.new0_mode_bits + self.cdfs.mv.bits(mv, pred))
                        }
                    };
                }
                let (above, left) = self.neighbours(block);
                let base_bits = self.cdfs.intra_inter[intra_inter_context(above, left)].bits(1)
                    + self.single_ref_bits(above, left, secondary_ref);
                let stack = self.single_ref_stack(block, secondary_ref);
                base_bits + inter_mode_bits(&self.cdfs, &stack, mv)
            }
        }
    }

    fn compound_mode_bits(&mut self, block: &Block, primary_mv: Mv, secondary_mv: Mv) -> f32 {
        let (above, left) = self.neighbours(block);
        let stack =
            find_compound_mv_stack(&self.grids.mode_info, block.x, block.y, block.log2_size());
        let (Some(primary), Some(secondary)) =
            (valid_av1_mv(primary_mv), valid_av1_mv(secondary_mv))
        else {
            return f32::INFINITY;
        };
        let mvs = [primary, secondary];
        self.cdfs.intra_inter[intra_inter_context(above, left)].bits(1)
            + comp_ref_bits(&self.cdfs, above, left)
            + compound_inter_mode_bits(&self.cdfs, &stack, mvs)
    }

    fn set_refresh(&mut self, window: Option<&RefreshWindow>) {
        self.refresh = window.cloned();
    }

    fn set_noise_sigma(&mut self, sigma: f32) {
        self.noise_sigma = sigma;
    }

    fn set_frame_params(&mut self, params: &nc_encoder::ParamOverrides) {
        self.gates = GateParams::from_overrides(params);
        self.intra_stage = IntraStage::from_overrides(params);
        let params = Av1Params::from_overrides(params);
        // Everything `begin_frame` does not re-derive from `self.params`.
        self.shave_min_zero_run = params.shave_min_zero_run.round() as usize;
        self.chroma_skip_sad_num = params.chroma_skip_sad_num.round() as u32;
        self.params = params;
    }

    fn set_light_params(&mut self, params: Option<&nc_encoder::ParamOverrides>) {
        debug_assert!(
            self.alternate.is_none_or(|a| !a.light_in_use),
            "set between frames, regular settings in use"
        );
        self.alternate = params.map(|overrides| {
            let mut light = Av1Params::from_overrides(overrides);
            // The frame's `TxMode` follows the regular setting: a light
            // superblock may drop the transform-split search, never add it
            // to a frame whose transform sizes are not signalled.
            light.inter_tx_split = light.inter_tx_split.min(self.params.inter_tx_split);
            Alternate {
                settings: BlockSettings {
                    params: light,
                    trellis: TrellisSettings::from_params(&QuantParams::from_overrides(overrides)),
                    gates: GateParams::from_overrides(overrides),
                },
                light_in_use: false,
            }
        });
    }

    fn set_filter_effort(&mut self, effort: FilterEffort) {
        self.filter_effort = effort;
    }

    fn set_first_key_refine(&mut self, active: bool) {
        self.first_key_refine = active;
    }

    /// A metadata OBU of a private type after the first key frame's
    /// sequence header (`obu::encoder_info_metadata`).
    fn set_encoder_info(&mut self, payload: Option<Vec<u8>>) {
        self.encoder_info = payload.map(|payload| encoder_info_metadata(&payload));
    }

    /// The single-layer sequence header's levels cover `rate`'s peak from
    /// the next key frame on (spatial layers take theirs per layer).
    fn set_stream_rate(&mut self, rate: Option<nc_encoder::StreamRate>) {
        self.max_bitrate_bps = rate.map(|rate| rate.peak_bps);
    }

    fn coded_skip_share(&self) -> Option<f32> {
        Some(self.grids.mode_info.skip_share())
    }

    fn filter_search_evidence(&self) -> Option<SearchEvidence> {
        self.cdef_search_evidence
    }

    fn use_light_params(&mut self, light: bool) {
        let Some(other) = self.alternate.as_mut().filter(|a| a.light_in_use != light) else {
            return;
        };
        std::mem::swap(&mut self.params, &mut other.settings.params);
        std::mem::swap(&mut self.trellis, &mut other.settings.trellis);
        std::mem::swap(&mut self.gates, &mut other.settings.gates);
        other.light_in_use = light;
        // What `begin_frame` and `set_frame_params` derive from them.
        self.shave_min_zero_run = self.params.shave_min_zero_run.round() as usize;
        self.chroma_skip_sad_num = self.params.chroma_skip_sad_num.round() as u32;
    }

    fn rate_model(&self) -> nc_encoder::RateModel {
        RATE_MODEL
    }

    fn rate_control_quantizer_step(&self, quantizer: u32) -> f64 {
        f64::from(AC_QLOOKUP[(quantizer as usize).min(255)])
    }

    fn set_rate_control_enabled(&mut self, enabled: bool) {
        self.quantizer_mode = if enabled {
            QuantizerMode::RateControlled
        } else {
            QuantizerMode::Fixed
        };
    }

    fn begin_frame(&mut self, plan: &FramePlan) {
        self.cdef_outcome.begin_picture();
        self.lambda_scale = plan.lambda_scale;
        self.active_ref = ReferenceChoice::Primary;
        // The engine uses one immutable reference throughout this frame.
        self.scratch.cached_luma = None;
        self.scratch.planned_luma = None;
        self.scratch.key_tx_ranking = None;
        // Per-block state keyed by position: nothing of the last frame's
        // blocks may match this frame's.
        self.scratch.key_luma_ranking = None;
        self.still_skipped = None;
        self.luma_copy = None;
        self.last_coded = None;
        // Key frames start from the default CDFs; inter frames from those
        // `LAST_FRAME` saved (`load_cdfs`, AV1 §5.9.2). No block information
        // crosses frames (no temporal vectors).
        let previous_was_key = self.grids.committed_kind == FrameKind::Key;
        self.grids
            .cdef_memory
            .clone_from(&self.grids.committed_cdef_memory);
        self.begin_frame_kind(plan.frame_type);
        self.base_q_idx = plan.quantizer;
        let fixed_key = self.kind == FrameKind::Key && self.quantizer_mode == QuantizerMode::Fixed;
        let (frame_q_idx, key_scale) = self.frame_qindex(fixed_key);
        self.frame_q_idx = frame_q_idx;
        self.references = plan.references;
        // Either reference may be held: after a size switch the primary is
        // the new size while the second reference (`LAST2_FRAME`, the
        // long-term slot) can still be a picture coded before it, which
        // blocks must predict scaled from (§7.11.3.3), not from the
        // engine's resampled proxy.
        let held = |slot: usize| self.store.held(slot).is_some();
        self.reference_held = self.kind == FrameKind::Inter
            && (held(self.references.reference.slot)
                || self
                    .references
                    .secondary
                    .is_some_and(|link| held(link.slot)));
        self.set_rounding();

        let p = &self.params;
        let coarse = nc_encoder::coarse_chroma_extra(
            self.frame_q_idx as f32,
            p.chroma_delta_q_coarse,
            p.chroma_delta_q_coarse_start,
            p.chroma_delta_q_coarse_end,
        );
        self.frame_chroma_delta_q = noise_adapted_chroma_delta(
            self.params.chroma_delta_q + coarse,
            self.noise_sigma,
            self.params.chroma_noise_scale,
        );
        if let Some(policy) = self.chroma_policy {
            self.frame_chroma_delta_q = policy_chroma_delta(
                policy.after_error_ratio(self.grids.chroma_error_ratio),
                self.frame_q_idx,
            );
        } else if self.kind == FrameKind::Key && self.params.keyframe_chroma_scaled >= 0.5 {
            // Under rate control the controller picks the key qindex itself;
            // its inter equivalent undoes the key-frame step factor.
            let inter_q_idx = if fixed_key {
                self.base_q_idx
            } else {
                scaled_qindex(self.frame_q_idx, 1.0 / self.key_step_scale())
            };
            self.frame_chroma_delta_q = key_chroma_delta(
                inter_q_idx,
                self.frame_q_idx,
                self.frame_chroma_delta_q,
                key_scale,
            );
        }
        self.choose_frame_syntax();
        self.frame_qm = frame_qm_levels(self.frame_q_idx, &self.params);
        self.set_block_qindex(self.frame_q_idx);
        self.delta_q.start_frame(self.frame_q_idx, plan.block_qp);
        let size = (self.grids.width, self.grids.height);
        self.segments
            .start_frame(self.frame_q_idx, plan.block_qp, size);
        self.loop_filter = self.frame_loop_filter();
        self.tx_mode = self.frame_tx_mode();
        self.grids.txfm.start_frame();
        match self.kind {
            FrameKind::Key => {
                *self.cdfs = CdfContext::new(
                    coeff_cdf_q_ctx(self.frame_q_idx),
                    nc_dsp::Av1DenseLevels::for_dsp(&self.dsp),
                );
            }
            FrameKind::Inter => {
                let saved = self.slot_cdfs[plan.references.reference.slot]
                    .as_deref()
                    .expect("inter frames follow a key frame");
                self.cdfs.as_mut().clone_from(saved);
            }
        }
        self.cdef_frame = self.cdef_frame_choice(plan.index, previous_was_key);
        self.cdef_search_evidence = None;
        self.grids.cdef_slots.fill(None);
        self.restoration.frame = self.restoration_frame(plan);
        self.restoration.spans.clear();
        self.restoration.chosen = None;
        let deferred = self.cdef_frame.per_superblock || self.restoration.frame;
        self.writer.restart(deferred, self.adapts_cdfs());
        self.grids.mode_info.clear();
        self.grids
            .cdef_map
            .start_frame(self.grids.mode_info.mi_cols, self.grids.mode_info.mi_rows);
        self.current = None;
        for above in &mut self.grids.contexts.above {
            above.fill(0);
        }
    }

    fn begin_superblock(&mut self, x: usize, y: usize) {
        self.delta_q.start_superblock();
        // Restoration units precede the partition (AV1 §5.11.57) but are
        // chosen after CDEF: keep their place.
        if self.restoration.frame {
            let slot = self.writer.reserve_span();
            self.restoration.spans.push((slot, (x, y)));
        }
        if x == 0 {
            // AV1 §5.11.2: left contexts are cleared at the start of every
            // superblock row of the tile.
            for left in &mut self.grids.contexts.left {
                left.fill(0);
            }
            self.grids.txfm.start_sb_row();
        }
    }

    fn write_partition(&mut self, node: &Block, split: bool) {
        self.write_partition_symbol(
            node,
            if split {
                Partition::Split
            } else {
                Partition::None
            },
        );
    }

    fn intra_alternatives(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Picture,
        recon: &mut Picture,
    ) -> IntraChoice {
        self.scratch.key_luma_ranking = None;
        if self.kind != FrameKind::Key || self.random.is_some() {
            return IntraChoice::default();
        }
        let tx =
            TxSize::new(block.log2_width, block.log2_height).expect("supported transform size");
        let block_q_idx = self.block_qindex(decision.qp_offset);
        self.use_block_qindex(block_q_idx);
        let ranking = if tx.is_square() {
            self.rank_key_luma(block, source, recon)
        } else {
            self.rank_rect_key_luma(block, source, recon)
        };
        let alternatives = ranking.len().saturating_sub(1).min(usize::from(u8::MAX)) as u8;
        self.scratch.key_luma_ranking = Some((*block, ranking));
        IntraChoice {
            luma: alternatives,
            transform: (intra_luma_type_count(tx) - 1) as u8,
            ..IntraChoice::default()
        }
    }

    fn intra_alternative_estimate(&self, rank: u8) -> Option<f32> {
        let (_, ranking) = self.scratch.key_luma_ranking.as_ref()?;
        Some(ranking.get(usize::from(rank))?.0)
    }

    fn encode_block(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Picture,
        reference: Option<&Picture>,
        recon: &mut Picture,
    ) {
        self.active_ref = decision.reference;
        self.leaf_choices.begin_block();
        let block_q_idx = self.block_qindex(decision.qp_offset);
        self.use_block_qindex(block_q_idx);
        let (inter, intra_mode) =
            self.choose_block_prediction(block, decision, source, reference, recon);
        let inter = inter.map(|(mv, reference)| {
            let filter = self.choose_interp_filter(block, reference, mv, source);
            (mv, reference, filter)
        });
        let warped = inter.and_then(|(mv, reference, filter)| {
            let model = self.choose_local_warp(block, source, (reference, mv, filter), recon)?;
            Some(WarpedPrediction {
                reference,
                mv,
                model,
            })
        });
        if warped.is_some() {
            // Levels and splits cached for this block were priced on its
            // translational prediction.
            self.scratch.cached_intra = None;
            self.scratch.tree_trial = None;
        }
        let coded = match inter {
            None => {
                self.scratch.luma_tx_type = self.key_luma_tx_type(
                    block,
                    intra_mode,
                    decision.intra.transform,
                    source,
                    recon,
                );
                CodedPrediction::Intra(intra_mode)
            }
            Some(_) if let Some(warped) = &warped => CodedPrediction::Warped(warped),
            Some((mv, reference, filter)) => CodedPrediction::Single {
                reference,
                mv,
                filter,
            },
        };
        self.code_block(block, block_q_idx, &coded, source, recon);
        self.scratch.luma_tx_type = Av1TxType::DctDct;
        self.leaf_choices.end_block();
    }

    fn encode_compound_block(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Picture,
        primary_ref: &Picture,
        secondary_ref: &Picture,
        recon: &mut Picture,
    ) {
        self.active_ref = decision.reference;
        self.leaf_choices.begin_block();
        let block_q_idx = self.block_qindex(decision.qp_offset);
        self.use_block_qindex(block_q_idx);
        let (PredictionMode::Inter(primary_mv), ReferenceChoice::Compound { secondary_mv }) =
            (decision.mode, decision.reference)
        else {
            unreachable!("compound blocks carry an inter decision and a compound reference");
        };
        let compound = CompoundPrediction {
            primary: primary_ref,
            secondary: secondary_ref,
            mvs: [to_av1_mv(primary_mv), to_av1_mv(secondary_mv)],
        };
        let coded = CodedPrediction::Compound(&compound);
        self.code_block(block, block_q_idx, &coded, source, recon);
        self.leaf_choices.end_block();
    }

    fn filter_frame(&mut self, source: &Picture, recon: &mut Picture) {
        // Deblocking precedes CDEF (§7.14, §7.15), so CDEF chooses its
        // strengths on the deblocked picture the decoder will filter.
        loopfilter::apply(
            &self.dsp,
            recon,
            &self.grids.mode_info,
            self.loop_filter,
            (self.grids.width, self.grids.height),
            &mut self.filter_scratch,
        );
        let boundaries = self
            .restoration
            .frame
            .then(|| restoration::stripe_boundaries(recon, (self.grids.width, self.grids.height)));
        if self.random.is_some() {
            self.random_cdef(recon);
        } else {
            self.apply_cdef(source, recon);
        }
        if let Some(boundaries) = boundaries {
            self.restore(source, recon, &boundaries);
        }
        // Superres upscales the CDEF output, reading the coded area past
        // the frame width as the decoder reconstructed it (§7.16).
        if let Some(superres) = &mut self.superres {
            superres.upscale(recon, self.grids.width, &self.dsp);
        }
        // Motion compensation clamps reference positions to the frame size
        // (§7.11.3.3), not to the 8x8-aligned area coded beyond it.
        if (recon.width(), recon.height()) != (self.grids.width, self.grids.height) {
            recon.replicate_beyond(self.grids.width, self.grids.height);
        }
        if self.chroma_trim.is_some() || self.chroma_policy.is_some_and(|p| p.reads_error_ratio()) {
            self.grids.frame_chroma_error_ratio =
                nc_encoder::plane_error_ratio(&self.dsp, source, recon);
        }
        if let Some(grain) = &mut self.grain {
            let reference =
                (self.kind == FrameKind::Inter).then_some(self.references.reference.slot as u8);
            grain.plan(
                source,
                recon,
                (self.grids.width, self.grids.height),
                reference,
            );
        }
    }

    fn end_frame(&mut self) -> Vec<u8> {
        let refs = self.references;
        let intra_refresh = if self
            .spatial
            .as_ref()
            .is_some_and(|sp| sp.current_layer.intra_only)
        {
            IntraRefresh::SelectedSlots
        } else {
            IntraRefresh::AllSlots
        };
        let tile = self.writer.finish_frame();
        let mut frame = BitWriter::new();
        FrameHeader {
            kind: self.kind,
            intra_refresh,
            width: self.grids.width,
            height: self.grids.height,
            base_q_idx: self.frame_q_idx,
            chroma_delta_q: self.chroma_delta_q(),
            qm: self.frame_qm,
            delta_q_present: self.delta_q.present(),
            delta_q_res: self.delta_q.res(),
            segmentation: self.segments.header(),
            loop_filter: self.loop_filter,
            tx_mode_select: self.tx_mode == TxMode::Select,
            disable_cdf_update: !self.adapts_cdfs(),
            warped_motion: self.local_warp.sequence.then_some(self.local_warp.frame),
            reference_select: self.frame_reference_select(),
            filter_switchable: self.switchable_filters.is_some(),
            cdef: self.cdef,
            restoration: self.restoration.sequence.then(|| {
                self.restoration
                    .chosen
                    .as_ref()
                    .map(FrameRestoration::params)
                    .unwrap_or_default()
            }),
            references: SlotUse {
                reference: refs.reference.slot as u8,
                secondary: refs.secondary.map(|s| s.slot as u8),
                refresh: refs.refresh.0,
            },
            film_grain: self.grain.as_ref().map(GrainState::syntax),
            superres_denom: self.superres.as_ref().map(Superres::denom),
            size: self.frame_size_syntax(),
            frame_id: self.frame_ids.as_ref().map(|ids| {
                ids.syntax(
                    self.kind,
                    refs.reference.slot,
                    refs.secondary.map(|s| s.slot),
                )
            }),
        }
        .write(&mut frame);
        // tile_group_obu() with one tile: no tile_start_and_end_present_flag,
        // and the last tile carries no size field (AV1 §5.11.1).
        frame.put_bytes(&tile);
        let frame_bytes = frame.into_bytes();
        if self.spatial.is_some() {
            return self.write_spatial_unit(&frame_bytes);
        }

        let mut unit = Vec::with_capacity(tile.len() + 64);
        write_obu(&mut unit, ObuType::TemporalDelimiter, None, &[]);
        if self.kind == FrameKind::Key {
            write_obu(
                &mut unit,
                ObuType::SequenceHeader,
                None,
                &sequence_header(
                    self.stream_size,
                    self.temporal_layers,
                    self.signal,
                    self.frame_rate,
                    SequenceTools {
                        filter_intra: self.filter_intra_enabled(),
                        film_grain: self.grain.is_some(),
                        superres: self.superres.is_some(),
                        restoration: if self.restoration.sequence {
                            RestorationTool::Enabled
                        } else {
                            RestorationTool::Disabled
                        },
                        frame_ids: self.frame_ids.as_ref().map(FrameIds::lengths),
                        warped_motion: self.local_warp.sequence,
                    },
                    LevelBasis {
                        fixed_base_q_idx: (self.quantizer_mode == QuantizerMode::Fixed)
                            .then_some(self.base_q_idx),
                        random_decisions: self.random.is_some(),
                        max_bitrate_bps: self.max_bitrate_bps,
                    },
                ),
            );
            self.write_encoder_info(&mut unit);
        }
        let temporal_id = (self.temporal_layers > 1).then_some(refs.position.layer);
        write_obu(&mut unit, ObuType::Frame, temporal_id, &frame_bytes);
        unit
    }

    fn commit_frame(&mut self) {
        self.cdef_outcome.commit();
        if let Some(ratio) = self.grids.frame_chroma_error_ratio.take() {
            self.grids.chroma_error_ratio = Some(ratio);
        }
        // A key unit carried the message (`write_encoder_info`): a re-coded
        // key writes it again, only a committed one counts.
        if self.kind == FrameKind::Key {
            self.encoder_info = None;
        }
        let intra_only = self
            .spatial
            .as_ref()
            .is_some_and(|sp| sp.current_layer.intra_only);
        let refresh_all = self.kind == FrameKind::Key && !intra_only;
        // The refreshed slots now hold this frame's final CDFs (AV1 §7.20);
        // key frames refresh every slot, whereas intra-only frames refresh
        // only their explicit mask.
        // A frame nothing refreshes from (an unreferenced upper-layer frame)
        // saves none: the copy of the 35 KiB set was made and dropped (0.18 %
        // of AV1 veryfast's P-frame instructions with its three layers, x86
        // callgrind 2026-11-25; streams identical).
        if refresh_all || !self.references.refresh.is_empty() {
            let saved = Rc::new(self.cdfs.saved());
            for (slot, cdfs) in self.slot_cdfs.iter_mut().enumerate() {
                if refresh_all || self.references.refresh.contains(slot) {
                    *cdfs = Some(Rc::clone(&saved));
                }
            }
        }
        std::mem::swap(
            &mut self.grids.cdef_memory,
            &mut self.grids.committed_cdef_memory,
        );
        if let Some(sp) = &mut self.spatial {
            let size = (self.grids.width, self.grids.height);
            let layer_id = sp.current_layer.spatial_id;
            for slot in 0..MAX_REFERENCE_SLOTS {
                if refresh_all || self.references.refresh.contains(slot) {
                    sp.slot_size[slot] = Some((size, size));
                    sp.slot_layer[slot] = Some(layer_id);
                }
            }
            self.grids.committed_kind = self.kind;
            return;
        }
        if let Some(grain) = &mut self.grain {
            let (key, refresh) = (self.kind == FrameKind::Key, self.references.refresh);
            grain.commit(|slot| key || refresh.contains(slot));
        }
        let upscaled = self.superres.as_mut().map(Superres::commit);
        self.store.commit(
            self.kind == FrameKind::Key,
            self.references.refresh,
            upscaled.as_ref(),
        );
        if let Some(ids) = &mut self.frame_ids {
            ids.commit(self.kind == FrameKind::Key, self.references.refresh);
        }
        self.grids.committed_kind = self.kind;
    }
}

impl Av1Backend {
    /// Code `block` at `block_q_idx` with its chosen prediction: residuals,
    /// mode syntax and mode info. Every block goes through here, so each
    /// coding step has this one caller.
    fn code_block(
        &mut self,
        block: &Block,
        block_q_idx: u32,
        coded: &CodedPrediction<'_>,
        source: &Picture,
        recon: &mut Picture,
    ) {
        let prediction = coded.prediction();
        let (intra_mode, single, compound) = match *coded {
            CodedPrediction::Intra(intra_mode) => (intra_mode, None, None),
            CodedPrediction::Single { reference, mv, .. } => {
                (LumaIntra::DC, Some((mv, reference)), None)
            }
            CodedPrediction::Compound(compound) => (LumaIntra::DC, None, Some(compound)),
            CodedPrediction::Warped(warped) => {
                (LumaIntra::DC, Some((warped.mv, warped.reference)), None)
            }
        };
        let is_inter = single.is_some() || compound.is_some();
        let still_skipped =
            single.is_some() && self.still_skipped.take() == Some((block.x, block.y));
        // CfL depends on reconstructed luma, so choose it after coding Y.
        let (luma, tx_split, luma_leaves) = if still_skipped {
            let luma = self.predict_without_residual(block, PlaneIndex::Y, &prediction, recon);
            (luma, TxSplit::NONE, LumaLeaves::EMPTY)
        } else {
            self.code_luma(block, &prediction, is_inter, source, recon)
        };
        let cfl = self.choose_block_chroma(block, coded, intra_mode, is_inter, source, recon);
        let chroma_prediction = cfl
            .as_ref()
            .map_or_else(|| coded.prediction(), Prediction::ChromaFromLuma);
        let skip_chroma = still_skipped || self.bypass_uv_residual(&luma);
        let [u, v] = self.code_chroma(block, &chroma_prediction, source, recon, skip_chroma);
        let mut residuals = [luma, u, v];
        if !tx_split.split {
            self.drop_unprofitable_luma_residual(block, &prediction, &mut residuals[0], recon);
        }
        if self.random.is_some() {
            let predictions = [&prediction, &chroma_prediction, &chroma_prediction];
            // Luma stays when chroma is CfL (predicted from it) or when it
            // is a transform tree (each leaf has its own residual).
            let keep_luma = cfl.is_some() || tx_split.split;
            self.random_residual_drops(block, predictions, &mut residuals, keep_luma, recon);
        }
        let skip = residuals.iter().all(|r| r.eob == 0);

        let (above, left) = self.neighbours(block);
        self.writer
            .write_bool(skip, &mut self.cdfs.skip[skip_context(above, left)]);
        let area = (block.x, block.y, block.width(), block.height());
        let segment_cdfs = &mut self.cdfs.segment_id;
        (self.segments).write(&mut self.writer, segment_cdfs, area, block_q_idx, skip);
        self.write_cdef_index(block, skip);
        self.write_delta_qindex(block, block_q_idx, skip);
        let mut info = ModeInfo {
            skip,
            mode_detail: intra_mode.mode.symbol() as u8,
            ..ModeInfo::block(block.log2_width, block.log2_height)
        };
        self.write_block_mode(
            block,
            coded,
            intra_mode,
            cfl.as_ref(),
            (above, left),
            &mut info,
        );

        // A skipped block codes no tree: its transform is the block.
        let (tx_split, luma_leaves) = if skip {
            (TxSplit::NONE, LumaLeaves::EMPTY)
        } else {
            (tx_split, luma_leaves)
        };
        if self.tx_mode == TxMode::Select {
            self.write_tx_size(block, is_inter, skip, tx_split, above, left);
        }
        self.write_residuals(block, &residuals, skip, &luma_leaves, &info, intra_mode);
        self.luma_copy = match *coded {
            CodedPrediction::Single { mv, .. } if !info.is_last2_only() => {
                luma_copy_at(block, Some(mv), &residuals[0], &luma_leaves)
            }
            CodedPrediction::Intra(_) => luma_copy_at(block, None, &residuals[0], &luma_leaves),
            CodedPrediction::Single { .. }
            | CodedPrediction::Compound(_)
            | CodedPrediction::Warped(_) => None,
        };
        if let Some(compound) = compound {
            self.grids.mode_info.fill_mv2(
                block.y >> MI_LOG2,
                block.x >> MI_LOG2,
                info.width_mi(),
                compound.mvs[1],
            );
        }
        self.record_block(block, info, tx_split);
        self.scratch.uv_mode = LumaIntra::DC;
        self.current = None;
        self.active_ref = ReferenceChoice::Primary;
        self.use_block_qindex(self.frame_q_idx);
    }

    /// The chroma of `block` coded with `coded`, its luma reconstructed:
    /// `CfL`'s slopes, or `None` with the plain chroma mode in
    /// `scratch.uv_mode` (DC unless [`Self::choose_key_chroma`] chose one).
    fn choose_block_chroma(
        &mut self,
        block: &Block,
        coded: &CodedPrediction<'_>,
        intra_mode: LumaIntra,
        is_inter: bool,
        source: &Picture,
        recon: &mut Picture,
    ) -> Option<ChromaFromLuma> {
        match *coded {
            CodedPrediction::Intra(luma) if self.chooses_key_chroma() => {
                self.choose_key_chroma(block, luma, source, recon)
            }
            CodedPrediction::Compound(_) => None,
            _ => self.choose_cfl(block, intra_mode.mode, !is_inter, source, recon),
        }
    }

    /// The mode syntax of a block coded with `coded` (intra modes, or its
    /// references and vectors), recording the inter choice in `info`.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn write_block_mode(
        &mut self,
        block: &Block,
        coded: &CodedPrediction<'_>,
        intra_mode: LumaIntra,
        cfl: Option<&ChromaFromLuma>,
        (above, left): (Option<ModeInfo>, Option<ModeInfo>),
        info: &mut ModeInfo,
    ) {
        match (self.kind, *coded) {
            (FrameKind::Key, _) => {
                self.write_key_frame_intra_modes(block, intra_mode, cfl);
            }
            (FrameKind::Inter, CodedPrediction::Intra(_)) => {
                self.writer.write_bool(
                    false,
                    &mut self.cdfs.intra_inter[intra_inter_context(above, left)],
                );
                self.write_intra_modes(block, intra_mode, cfl);
            }
            (
                FrameKind::Inter,
                CodedPrediction::Single { mv, .. }
                | CodedPrediction::Warped(&WarpedPrediction { mv, .. }),
            ) => {
                self.writer.write_bool(
                    true,
                    &mut self.cdfs.intra_inter[intra_inter_context(above, left)],
                );
                let secondary_ref = self.is_secondary();
                self.write_ref_frame(above, left, secondary_ref);
                let stack = self.stack_for(block);
                let mode = self.choose_inter_mode(&stack, mv);
                self.write_inter_mode(&stack, mv, mode);
                if self.local_warp.frame {
                    let warped = matches!(coded, CodedPrediction::Warped(_));
                    self.write_motion_mode(block, warped);
                }
                // Warped blocks code no filter and keep regular's
                // (`av1_is_interp_needed`), the cell's default.
                if let CodedPrediction::Single { filter, .. } = *coded {
                    self.write_interp_filter(block, filter, false, mode == InterMode::Global, info);
                }
                info.mv = mv;
                info.mode = mode.block_mode();
                info.mode_detail = InterRefs::single(secondary_ref).code();
            }
            (FrameKind::Inter, CodedPrediction::Compound(compound)) => {
                self.writer.write_bool(
                    true,
                    &mut self.cdfs.intra_inter[intra_inter_context(above, left)],
                );
                self.write_comp_ref_frame(above, left);
                let stack = find_compound_mv_stack(
                    &self.grids.mode_info,
                    block.x,
                    block.y,
                    block.log2_size(),
                );
                let mode = self.choose_compound_inter_mode(&stack, compound.mvs);
                self.write_compound_inter_mode(&stack, compound.mvs, mode);
                let global = mode == CompoundInterMode::GlobalGlobal;
                self.write_interp_filter(block, Av1Filter::Regular, true, global, info);
                info.mv = compound.mvs[0];
                info.mode = mode.block_mode();
                info.mode_detail = InterRefs::LastLast2.code();
            }
        }
    }

    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn choose_block_prediction<'a>(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Picture,
        reference: Option<&'a Picture>,
        recon: &mut Picture,
    ) -> (Option<(Av1Mv, &'a Picture)>, LumaIntra) {
        match decision.mode {
            PredictionMode::Inter(mv) => {
                let reference = reference.expect("inter blocks need a reference");
                (Some((to_av1_mv(mv), reference)), LumaIntra::DC)
            }
            PredictionMode::IntraDc if self.kind == FrameKind::Key || self.random.is_some() => {
                let luma = match self.ranked_key_luma(block, decision.intra.luma) {
                    Some(luma) => luma,
                    None => self.choose_intra_mode(block, source, recon),
                };
                (None, luma)
            }
            PredictionMode::IntraDc => {
                let coded = match self.leaf_choices.replayed_intra() {
                    Some(IntraLeaf::Luma(luma)) => InterFrameIntra::Intra(luma),
                    Some(IntraLeaf::Inter(mv)) => InterFrameIntra::Inter(
                        mv,
                        reference.expect("a replayed vector had a reference"),
                    ),
                    None => self.inter_frame_intra(
                        block,
                        decision.intra_fallback,
                        source,
                        reference,
                        recon,
                    ),
                };
                match coded {
                    InterFrameIntra::Intra(luma) => {
                        self.leaf_choices.coded_intra(IntraLeaf::Luma(luma));
                        (None, luma)
                    }
                    InterFrameIntra::Inter(mv, reference) => {
                        self.leaf_choices.coded_intra(IntraLeaf::Inter(mv));
                        (Some((mv, reference)), LumaIntra::DC)
                    }
                }
            }
        }
    }
}

/// CDEF choices carried from frame to frame: the per-superblock selection
/// and strengths of the last searched frame, reused until the next search.
#[derive(Debug, Clone, Default)]
struct CdefMemory {
    /// Per-filter-block on/off of the last per-superblock search.
    cached_selection: Vec<bool>,
    /// Luma candidate of the previous per-superblock frame.
    previous_candidate: Option<(u8, u8)>,
    /// Chroma strength chosen on the last searched frame (`cdef_uv_search_primary`).
    uv_choice: Option<(u8, u8)>,
    /// Luma CDEF strength chosen on the last searched frame, reused until
    /// the next (SVT level 9).
    luma: (u8, u8),
}

/// How one plane of a block is predicted.
enum Prediction<'a> {
    /// Luma intra; chroma intra is DC in our subset (or `CfL`, below).
    Intra(LumaIntra),
    ChromaFromLuma(&'a ChromaFromLuma),
    Inter {
        reference: &'a Picture,
        mv: Av1Mv,
        /// The block's interpolation filter (both directions).
        filter: Av1Filter,
    },
    /// Behind a reference so the enum stays as small as the
    /// single-reference variants every other block uses.
    Compound(&'a CompoundPrediction<'a>),
    /// Locally warped (`backend/local_warp.rs`), behind a reference too.
    Warped(&'a WarpedPrediction<'a>),
}

/// A locally warped single-reference block (`WARPED_CAUSAL`, AV1
/// §7.11.3.5): its reference, vector and the model fitted to its
/// neighbours.
struct WarpedPrediction<'a> {
    reference: &'a Picture,
    mv: Av1Mv,
    model: WarpModel,
}

/// The two references and vectors of a compound block (`LAST_FRAME`,
/// `LAST2_FRAME`; AV1 §7.11.3.15).
struct CompoundPrediction<'a> {
    primary: &'a Picture,
    secondary: &'a Picture,
    mvs: [Av1Mv; 2],
}

/// The prediction a block is coded with ([`Av1Backend::code_block`]).
#[derive(Clone, Copy)]
enum CodedPrediction<'a> {
    Intra(LumaIntra),
    /// One reference (`LAST_FRAME` or `LAST2_FRAME`, [`Av1Backend::active_ref`]).
    Single {
        reference: &'a Picture,
        mv: Av1Mv,
        /// The block's interpolation filter (both directions).
        filter: Av1Filter,
    },
    Compound(&'a CompoundPrediction<'a>),
    /// One reference, locally warped.
    Warped(&'a WarpedPrediction<'a>),
}

impl<'a> CodedPrediction<'a> {
    /// The prediction every plane of the block uses (chroma may take `CfL`
    /// instead).
    fn prediction(&self) -> Prediction<'a> {
        match *self {
            Self::Intra(intra_mode) => Prediction::Intra(intra_mode),
            Self::Single {
                reference,
                mv,
                filter,
            } => Prediction::Inter {
                reference,
                mv,
                filter,
            },
            Self::Compound(compound) => Prediction::Compound(compound),
            Self::Warped(warped) => Prediction::Warped(warped),
        }
    }
}

/// One plane's quantised residual for a block (levels in `Scratch`).
struct PlaneResidual {
    tx: TxSize,
    /// Its transform type (not `DCT_DCT` only on intra luma).
    kind: Av1TxType,
    eob: usize,
    /// Present only for a coded luma residual eligible for the RD check.
    distortion: Option<ResidualDistortion>,
    /// Specific transform-domain rejection; ordinary eob0 never enables UV bypass.
    transform_rd_rejected: bool,
}

impl PlaneResidual {
    fn uncoded(tx: TxSize) -> Self {
        Self {
            tx,
            kind: Av1TxType::DctDct,
            eob: 0,
            distortion: None,
            transform_rd_rejected: false,
        }
    }
}

/// Squared errors used only by the near-static inter-luma residual decision.
struct ResidualDistortion {
    /// Squared error of the prediction alone (what skipping the residual gives).
    sse_predicted: u32,
    /// Squared error of the reconstruction with the residual coded.
    sse_coded: u32,
    /// Reuse the exact early CDF estimate on surviving residuals.
    coefficient_bits: Option<f32>,
}

/// One improving exact candidate, valid only in the current frame/reference.
#[derive(Debug, Clone, Copy)]
struct CachedLuma {
    block: Block,
    mv: Av1Mv,
    filter: nc_dsp::Filter,
    secondary_ref: bool,
    stats: nc_dsp::Variance,
}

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

/// One coded leaf of a split luma transform tree.
#[derive(Debug, Clone, Copy)]
struct LumaLeaf {
    /// Offset in luma samples from the block's top-left corner.
    dx: u8,
    dy: u8,
    /// log2 of the transform side.
    log2: u8,
    eob: u16,
    /// Start of its levels in `Scratch::tree_levels`.
    offset: u16,
}

impl LumaLeaf {
    const ZERO: Self = Self {
        dx: 0,
        dy: 0,
        log2: 0,
        eob: 0,
        offset: 0,
    };
}

/// Stack-allocated coded leaves of a split luma block (at most 16).
#[derive(Debug, Clone, Copy)]
struct LumaLeaves {
    items: [LumaLeaf; 16],
    len: usize,
}

impl LumaLeaves {
    const EMPTY: Self = Self {
        items: [LumaLeaf::ZERO; 16],
        len: 0,
    };

    #[inline]
    fn push(&mut self, leaf: LumaLeaf) {
        self.items[self.len] = leaf;
        self.len += 1;
    }
}

impl core::ops::Deref for LumaLeaves {
    type Target = [LumaLeaf];

    #[inline]
    fn deref(&self) -> &[LumaLeaf] {
        &self.items[..self.len]
    }
}

/// The non-zero levels of a transform block coded up to `eob` (none past
/// it: `eob` is one past the last non-zero level in scan order, AV1 §5.11.39).
fn nonzero_levels(levels: &[i16], eob: usize) -> usize {
    if eob == 0 {
        0
    } else {
        levels.iter().filter(|&&level| level != 0).count()
    }
}

/// Smallest block whose inter transform may split (16x16 into 8x8).
const MIN_TX_SPLIT_LOG2: u8 = 4;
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

    /// The strong luma CDEF candidate: the configured primary (optionally
    /// capped by the model, `cdef_local_strong_model_scale`) and secondary.
    fn strong_luma_candidate(&self, model: (u8, u8)) -> (u8, u8) {
        (
            strong_luma_primary(
                self.params.cdef_local_strong_primary,
                model.0,
                self.params.cdef_local_strong_model_scale,
            ),
            self.params.cdef_local_strong_secondary.round() as u8,
        )
    }

    /// This frame's deblocking levels: off, or libaom's pick-from-Q level
    /// for every plane and direction (`av1.loop_filter`). The syntax stress
    /// test picks random levels where the filter is on, so
    /// `av1.loop_filter = 0` keeps testing streams without it.
    fn frame_loop_filter(&mut self) -> LoopFilterParams {
        let skipped = self.kind == FrameKind::Inter && !self.filter_effort.deblock;
        if self.params.loop_filter < 0.5 || (skipped && self.random.is_none()) {
            return LoopFilterParams::OFF;
        }
        if let Some(random) = self.random.as_mut() {
            return random.loop_filter();
        }
        let ac_q = i32::from(AC_QLOOKUP[self.frame_q_idx as usize]);
        let fitted = loopfilter::level_from_q(ac_q, self.kind == FrameKind::Key);
        let level = (f32::from(fitted) * self.params.loop_filter_level_scale).round();
        LoopFilterParams {
            level: [level.clamp(0.0, f32::from(loopfilter::MAX_LOOP_FILTER)) as u8; 4],
            sharpness: self.params.loop_filter_sharpness.round() as u8,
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

    /// Whether this frame searches loop restoration. SVT-AV1 (non-RTC
    /// presets) restores only frames other frames predict from; with
    /// `restoration_top_layer` 0 the top temporal layer of a layered
    /// stream skips the search (and its cost) likewise.
    fn restoration_frame(&self, plan: &FramePlan) -> bool {
        let position = plan.references.position;
        let top_layer = self.temporal_layers > 1 && position.layer + 1 == self.temporal_layers;
        self.restoration.sequence
            && self.random.is_none()
            && self.params.restoration >= 0.5
            && (self.params.restoration_top_layer >= 0.5 || !top_layer)
            && (self.params.restoration.round() < RESTORATION_KEYS_ONLY
                || self.kind == FrameKind::Key)
    }

    /// Choose this frame's restoration on `recon` (after CDEF), filter
    /// `recon` with it, and code each superblock's units into its place.
    fn restore(
        &mut self,
        source: &Picture,
        recon: &mut Picture,
        boundaries: &[nc_dsp::av1_restoration::Av1StripeBoundaries; 3],
    ) {
        let unit_size = self.params.restoration_unit_size.round() as usize;
        let settings = SearchSettings {
            luma_reach: (self.params.restoration_luma_taps.round() as usize).saturating_sub(1) / 2,
            chroma: self.params.restoration_chroma >= 0.5,
            unit_size: restoration::UNIT_SIZES
                .iter()
                .copied()
                .find(|&size| size == unit_size),
            row_step: (self.params.restoration_row_step.round() as usize).max(1),
            refine_passes: self.params.restoration_refine.round() as usize,
            lambda: f64::from(self.lambda() * self.params.restoration_lambda_scale),
        };
        let size = (self.grids.width, self.grids.height);
        let Some(chosen) = restoration::search(
            &self.dsp,
            &settings,
            (source, recon),
            size,
            &self.cdfs.use_wiener,
        ) else {
            return;
        };
        chosen.apply(
            (&self.dsp, &mut self.restoration.scratch),
            recon,
            boundaries,
            size,
        );
        let mut references = WienerReferences::default();
        for &(slot, position) in &self.restoration.spans {
            chosen.write_superblock(
                &mut self.writer.span(slot),
                &mut self.cdfs.use_wiener,
                &mut references,
                position,
            );
        }
        self.restoration.chosen = Some(chosen);
    }

    /// Choose and apply this frame's CDEF strengths (the in-loop filter).
    fn apply_cdef(&mut self, source: &Picture, recon: &mut Picture) {
        let q = AC_QLOOKUP[self.frame_q_idx as usize];
        let (luma_model, chroma) =
            cdef::strengths_from_q(f32::from(q), self.kind == FrameKind::Key);
        let mut params = CdefParams {
            damping_minus_3: (self.frame_q_idx >> 6) as u8,
            y_pri: self.grids.cdef_memory.luma.0,
            y_sec: self.grids.cdef_memory.luma.1,
            uv_pri: chroma.0,
            uv_sec: chroma.1,
        };
        if self.cdef_frame.per_superblock {
            let strong_enabled = self.params.cdef_local_strong_luma >= 0.5;
            let noise_limit = self.params.cdef_local_noise_full_search_sigma;
            // A variance minimum of 0 or less admits every frame, so the
            // picture variance (a pass over the source luma) is only
            // measured when it can decide.
            let variance_min = self.params.cdef_local_strong_variance_min;
            let strong = strong_enabled
                && self.kind == FrameKind::Inter
                && (noise_limit <= 0.0 || self.noise_sigma < noise_limit)
                && (variance_min <= 0.0
                    || cdef::picture_variance(&self.dsp, &source.plane(PlaneIndex::Y).view())
                        as f32
                        >= variance_min);
            let candidate = if strong {
                self.strong_luma_candidate(luma_model)
            } else {
                luma_model
            };
            (params.y_pri, params.y_sec) = candidate;
            if let Some(max_sets) = self.key_cdef_sets() {
                self.key_cdef(source, recon, params, max_sets);
                return;
            }
            let must_search = self.cdef_frame.search
                || (strong_enabled && !strong)
                || self.grids.cdef_memory.previous_candidate != Some(candidate);
            self.grids.cdef_memory.previous_candidate = Some(candidate);
            (params.uv_pri, params.uv_sec) =
                self.chroma_strength(source, recon, params, chroma, must_search);
            let selected = if must_search {
                let choices = cdef::choose_superblocks(
                    &self.dsp,
                    source,
                    recon,
                    &self.grids.cdef_map,
                    params,
                    self.params.cdef_search_row_step.round() as usize,
                    &mut self.cdef_input,
                );
                self.cdef_search_evidence =
                    choices.evidence_against(&self.grids.cdef_memory.cached_selection);
                choices.selected
            } else {
                cdef::apply_selected(
                    &self.dsp,
                    recon,
                    &mut self.grids.cdef_map,
                    params,
                    &self.grids.cdef_memory.cached_selection,
                    &mut self.cdef_scratch,
                );
                self.grids.cdef_memory.cached_selection.clone()
            };
            self.record_cdef_selection(&selected, must_search);
            self.finish_cdef_indices(params, &selected);
            return;
        }
        let mut search = None;
        if self.kind == FrameKind::Key {
            let candidate = luma_model;
            let found = cdef::choose_luma(
                &self.dsp,
                source,
                recon,
                &self.grids.cdef_map,
                params,
                candidate,
                self.params.cdef_search_row_step.round() as usize,
                &mut self.cdef_input,
            );
            self.grids.cdef_memory.luma = found.strength;
            (params.y_pri, params.y_sec) = found.strength;
            search = Some(found);
        }
        cdef::apply_with_source(
            &self.dsp,
            recon,
            &self.grids.cdef_map,
            params,
            search.as_ref(),
            &mut self.cdef_input,
        );
        self.cdef = CdefStrengthSets::one(params);
    }

    /// Note a per-superblock frame's luma choices (`selected`, per filter
    /// block) for the filter-effort outcome and for later frames to reuse.
    /// A filter block with no coded unit costs the search nothing: it is not
    /// counted as searched.
    fn record_cdef_selection(&mut self, selected: &[bool], searched: bool) {
        let coded = self.grids.cdef_map.block_coded_shares();
        self.cdef_outcome.observe(
            selected.to_vec(),
            |block| searched && coded.get(block).is_some_and(|&share| share > 0.0),
            |&on| on,
            |block| 1.0 - coded.get(block).copied().unwrap_or(0.0),
        );
        self.grids.cdef_memory.cached_selection.clear();
        self.grids
            .cdef_memory
            .cached_selection
            .extend_from_slice(selected);
    }

    /// The most strength sets this key frame's CDEF searches
    /// (`av1.cdef_key_sets`), if it runs the multi-set search.
    fn key_cdef_sets(&self) -> Option<usize> {
        let sets = self.params.cdef_key_sets.round() as usize;
        (self.kind == FrameKind::Key && self.random.is_none() && sets >= 2).then_some(sets)
    }

    /// The multi-set CDEF search of a key frame ([`cdef::search_sets`]),
    /// from the quantiser model's strengths in `params`; its luma choices
    /// (luma filtered or not, per filter block) are what the next frames
    /// may reuse.
    fn key_cdef(
        &mut self,
        source: &Picture,
        recon: &mut Picture,
        params: CdefParams,
        max_sets: usize,
    ) {
        let search = cdef::SetSearch {
            max_sets,
            row_period: self.params.cdef_search_row_step.round() as usize,
            lambda: f64::from(self.lambda()),
        };
        let blocks = self.grids.cdef_slots.len();
        let choice = cdef::search_sets(
            &self.dsp,
            (source, recon),
            &mut self.grids.cdef_map,
            (
                params.damping_minus_3,
                (params.y_pri, params.y_sec),
                (params.uv_pri, params.uv_sec),
            ),
            search,
            (&mut self.cdef_input, &mut self.cdef_scratch),
        );
        let (sets, indices) = match choice {
            Some(choice) => (choice.sets, choice.indices),
            None => (CdefStrengthSets::one(params), vec![0; blocks]),
        };
        let selected: Vec<bool> = indices
            .iter()
            .map(|&index| {
                let set = sets.sets()[usize::from(index)];
                set.y_pri != 0 || set.y_sec != 0
            })
            .collect();
        self.cdef_search_evidence = None;
        self.record_cdef_selection(&selected, true);
        for (slot, &index) in self.grids.cdef_slots.iter().zip(&indices) {
            for (bit, literal) in slot.iter().flatten().enumerate() {
                let Some(literal) = literal else { continue };
                let coded = usize::from(sets.bits());
                if bit < coded {
                    self.writer
                        .set_literal(*literal, (index >> (coded - 1 - bit)) & 1 == 1);
                } else {
                    self.writer.omit_literal(*literal);
                }
            }
        }
        self.cdef = sets;
    }

    /// The chroma CDEF strength of a per-superblock frame: the QP model, or
    /// with `cdef_uv_search_primary` the best of off / model / that primary,
    /// searched with the luma choices and reused between searched frames.
    fn chroma_strength(
        &mut self,
        source: &Picture,
        recon: &Picture,
        params: CdefParams,
        model: (u8, u8),
        searched_frame: bool,
    ) -> (u8, u8) {
        let primary = self.params.cdef_uv_search_primary.round() as u8;
        if primary == 0 {
            return model;
        }
        if searched_frame || self.grids.cdef_memory.uv_choice.is_none() {
            self.grids.cdef_memory.uv_choice = Some(cdef::choose_chroma(
                &self.dsp,
                source,
                recon,
                &self.grids.cdef_map,
                params,
                &[model, (primary, model.1)],
                self.params.cdef_search_row_step.round() as usize,
                &mut self.cdef_input,
            ));
        }
        self.grids.cdef_memory.uv_choice.unwrap_or(model)
    }

    /// Uniform choices need no per-block syntax: discard the reserved bits
    /// and use their common strength as the only frame-header strength set.
    fn finish_cdef_indices(&mut self, model: CdefParams, selected: &[bool]) {
        debug_assert_eq!(self.grids.cdef_slots.len(), selected.len());
        let choices = || {
            self.grids
                .cdef_slots
                .iter()
                .zip(selected)
                .filter_map(|(slot, &choice)| slot.map(|_| choice))
        };
        let first = choices().next().unwrap_or(false);
        let uniform = choices().all(|choice| choice == first);
        for (slot, &choice) in self.grids.cdef_slots.iter().zip(selected) {
            if let Some([Some(literal), ..]) = slot {
                if uniform {
                    self.writer.omit_literal(*literal);
                } else {
                    self.writer.set_literal(*literal, choice);
                }
            }
        }
        let off = CdefParams {
            y_pri: 0,
            y_sec: 0,
            ..model
        };
        self.cdef = match (uniform, first) {
            (true, true) => CdefStrengthSets::one(model),
            (true, false) => CdefStrengthSets::one(off),
            (false, _) => CdefStrengthSets::of(&[off, model]),
        };
    }

    /// Reserve the filter index immediately after `skip_txfm` (AV1
    /// `read_cdef`), and record a block with a residual as CDEF's to filter.
    fn write_cdef_index(&mut self, block: &Block, skip: bool) {
        if !skip {
            let units = (block.width() >> MI_LOG2, block.height() >> MI_LOG2);
            let position = (block.x >> MI_LOG2, block.y >> MI_LOG2);
            (self.grids.cdef_map).coded_block::<u8>(position, units);
        }
        if self.cdef_frame.per_superblock && !skip {
            let index = block.y / 64 * self.grids.width.div_ceil(64) + block.x / 64;
            if self.grids.cdef_slots[index].is_none() {
                let bits = self.cdef_frame.index_bits;
                self.grids.cdef_slots[index] = Some(std::array::from_fn(|bit| {
                    (bit < bits).then(|| self.writer.reserve_literal())
                }));
            }
        }
    }

    /// The qindex of a block the engine codes `offset` from the frame
    /// quantizer: its segment's, or the superblock delta's.
    fn block_qindex(&self, offset: i16) -> u32 {
        self.segments
            .block_qindex(offset)
            .unwrap_or_else(|| self.delta_q.block_qindex(self.frame_q_idx, offset))
    }

    /// Quantize the following blocks at `q_idx` (`CurrentQIndex`); chroma
    /// adds the frame's `chroma_delta_q`, clamped as the decoder's
    /// `get_dc_quant` does (AV1 §7.12.2).
    fn set_block_qindex(&mut self, q_idx: u32) {
        self.block_q_idx = q_idx;
        self.steps = QuantSteps::for_qindex(q_idx);
        self.chroma_steps = QuantSteps::for_qindex(
            (q_idx as i32 + self.chroma_delta_q()).clamp(0, QINDEX_MAX as i32) as u32,
        );
    }

    /// Whether the current block is quantised finer than the frame (a
    /// block-QP refinement, `nc_encoder` `reuse.rs`).
    fn coding_from_base_only(&self) -> bool {
        self.spatial
            .as_ref()
            .is_some_and(|sp| sp.current_layer.from_base_only)
    }

    /// The block's quantizer as a fraction of the qindex range, for the
    /// engine's gates.
    fn block_relative_quantizer(&self) -> f32 {
        self.block_q_idx as f32 / QINDEX_MAX as f32
    }

    fn refining_block(&self) -> bool {
        self.block_q_idx < self.frame_q_idx
    }

    /// [`Self::set_block_qindex`] where `q_idx` differs from the current
    /// one (most blocks of most frames keep the frame quantizer).
    fn use_block_qindex(&mut self, q_idx: u32) {
        if q_idx != self.block_q_idx {
            self.set_block_qindex(q_idx);
        }
    }

    /// `read_delta_qindex()` of `block`, coded at `q_idx`, after its `skip`
    /// and `cdef_idx` (AV1 §5.11.5, §5.11.12).
    fn write_delta_qindex(&mut self, block: &Block, q_idx: u32, skip: bool) {
        let whole_superblock =
            block.log2_width == SUPERBLOCK_LOG2 && block.log2_height == SUPERBLOCK_LOG2;
        self.delta_q.write(
            &mut self.writer,
            &mut self.cdfs.delta_q,
            q_idx,
            whole_superblock && skip,
        );
    }

    /// The effective offset cached at frame start for quantization and header
    /// syntax, in the range of `delta_q` (su(1+6)).
    fn chroma_delta_q(&self) -> i32 {
        self.frame_chroma_delta_q
    }

    /// This frame's CDEF choices, once its kind and qindex are set: strengths
    /// per superblock when the model's strength is not zero (or strong luma
    /// may apply), and a full search on keys, every local search period,
    /// after a key, on noisy frames, or with nothing to reuse.
    fn cdef_frame_choice(&self, index: u64, previous_was_key: bool) -> CdefFrameChoice {
        let model = cdef::strengths_from_q(
            f32::from(AC_QLOOKUP[self.frame_q_idx as usize]),
            self.kind == FrameKind::Key,
        )
        .0;
        let per_superblock = self.random.is_some()
            || (self.params.cdef_per_superblock >= 0.5
                && (model != (0, 0)
                    || (self.params.cdef_local_strong_luma >= 0.5
                        && self.kind == FrameKind::Inter)));
        let local_period = self.params.cdef_local_search_period.round() as u64;
        let noise_limit = self.params.cdef_local_noise_full_search_sigma;
        // The engine's filter effort may keep the strengths chosen last
        // instead of the periodic search (`filter_effort.rs`).
        let reuse = self.filter_effort.cdef == CdefEffort::Reuse;
        let search = self.kind == FrameKind::Key
            || (index.is_multiple_of(local_period.max(1)) && !reuse)
            || previous_was_key
            || (noise_limit > 0.0 && self.noise_sigma >= noise_limit)
            || self.grids.cdef_memory.cached_selection.is_empty();
        CdefFrameChoice {
            per_superblock,
            search,
            index_bits: if self.key_cdef_sets().is_some() {
                cdef::MAX_CDEF_BITS
            } else {
                1
            },
        }
    }

    /// The frame's `base_q_idx`, and a key frame's luma step relative to the
    /// inter step, which its chroma follows (`key_chroma_delta`). A
    /// fixed-QP key frame is made finer by the configured offset
    /// (`EncoderConfig::key_qp_offset`) or `av1.keyframe_step_permille`.
    fn frame_qindex(&self, fixed_key: bool) -> (u32, f64) {
        if !fixed_key {
            return (self.base_q_idx, self.key_step_scale());
        }
        match self.key_qindex_offset {
            Some(offset) => {
                let key = nc_encoder::offset_key_quantizer(
                    self.base_q_idx,
                    offset,
                    QINDEX_MIN,
                    QINDEX_MAX,
                );
                let step = |q: u32| f64::from(AC_QLOOKUP[q as usize]);
                (key, step(key) / step(self.base_q_idx))
            }
            None => (
                scaled_qindex(self.base_q_idx, self.key_step_scale()),
                self.key_step_scale(),
            ),
        }
    }

    /// Fixed-QP key-frame quantiser step relative to the inter step.
    fn key_step_scale(&self) -> f64 {
        f64::from(self.params.keyframe_step_permille) / KEY_STEP_SCALE_DENOMINATOR
    }

    /// Frame-level syntax chosen once per frame besides the quantizer: a
    /// random chroma `delta_q` (random decisions) and the switchable filters.
    fn choose_frame_syntax(&mut self) {
        if let Some(random) = self.random.as_mut() {
            self.frame_chroma_delta_q = random.chroma_delta_q();
        }
        self.switchable_filters = self.frame_switchable_filters();
    }

    fn is_secondary(&self) -> bool {
        matches!(self.active_ref, ReferenceChoice::Secondary)
    }

    /// Whether this frame enables per-block compound single/dual-reference
    /// selection (`reference_select = 1` in the frame header, AV1 §5.9.23).
    fn frame_reference_select(&self) -> bool {
        self.references.secondary.is_some()
            && self.kind == FrameKind::Inter
            && self.params.compound >= 0.5
    }

    fn single_ref_bits(
        &self,
        above: Option<ModeInfo>,
        left: Option<ModeInfo>,
        secondary_ref: bool,
    ) -> f32 {
        let comp_flag = if self.frame_reference_select() {
            self.cdfs.comp_mode[comp_mode_context(above, left)].bits(0)
        } else {
            0.0
        };
        comp_flag
            + ref_frame_bits(
                &self.cdfs,
                self.single_ref_contexts(above, left),
                secondary_ref,
            )
    }

    /// `(near, p4)` contexts of the single-reference symbols. Without a
    /// `LAST2_FRAME` reference this frame every inter neighbour uses
    /// `LAST_FRAME`, and libaom's contexts reduce to one (the single-layer
    /// path does no counting).
    fn single_ref_contexts(
        &self,
        above: Option<ModeInfo>,
        left: Option<ModeInfo>,
    ) -> (usize, usize) {
        if self.references.secondary.is_none() {
            let ctx = last_only_ref_context(above, left);
            return (ctx, ctx);
        }
        let (near_ctx, p4_ctx, _) = ref_count_contexts(above, left);
        (near_ctx, p4_ctx)
    }

    /// The single-reference list of `block` for `LAST2_FRAME` when
    /// `secondary_ref`, else `LAST_FRAME`. A frame without `LAST2_FRAME`
    /// scans as it did before spatial SVC ([`LastOnly`]).
    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn single_ref_stack(&self, block: &Block, secondary_ref: bool) -> MvStack {
        let (grid, x, y, log2) = (&self.grids.mode_info, block.x, block.y, block.log2_size());
        if self.references.secondary.is_none() {
            find_mv_stack(grid, x, y, log2, LastOnly)
        } else {
            find_mv_stack(
                grid,
                x,
                y,
                log2,
                SingleRef {
                    last2: secondary_ref,
                },
            )
        }
    }

    fn active_slot(&self) -> usize {
        if self.is_secondary() {
            self.references
                .secondary
                .expect("secondary reference present")
                .slot
        } else {
            self.references.reference.slot
        }
    }

    fn switch_spatial_layer(&mut self, layer: SpatialLayerFrame) {
        let Some(mut sp) = self.spatial.take() else {
            return;
        };
        let target = usize::from(layer.spatial_id);
        if sp.active_spatial_id != target {
            let next = sp.parked[target]
                .take()
                .expect("target spatial layer grids parked");
            let prev = std::mem::replace(&mut self.grids, next);
            sp.parked[sp.active_spatial_id] = Some(prev);
            sp.active_spatial_id = target;
        }
        sp.current_layer = layer;
        self.spatial = Some(sp);
    }

    /// The encoder information metadata OBU, after a sequence header and
    /// before the frame (AV1 §7.5: metadata OBUs may follow the sequence
    /// header); without an extension, it applies to every operating point.
    fn write_encoder_info(&self, unit: &mut Vec<u8>) {
        if let Some(metadata) = self.encoder_info.as_ref() {
            write_obu(unit, ObuType::Metadata, None, metadata);
        }
    }

    fn write_spatial_unit(&self, frame_bytes: &[u8]) -> Vec<u8> {
        let sp = self.spatial.as_ref().expect("spatial mode active");
        let layer = sp.current_layer;
        let mut unit = Vec::with_capacity(frame_bytes.len() + 64);
        if layer.spatial_id == 0 {
            write_obu_layer(&mut unit, ObuType::TemporalDelimiter, None, &[]);
            if layer.key_unit {
                let fixed_q =
                    (self.quantizer_mode == QuantizerMode::Fixed).then_some(self.base_q_idx);
                let seq = spatial_sequence_header(
                    &sp.config,
                    self.signal,
                    self.frame_rate,
                    SequenceTools {
                        filter_intra: self.filter_intra_enabled(),
                        film_grain: self.grain.is_some(),
                        superres: self.superres.is_some(),
                        restoration: RestorationTool::Disabled,
                        frame_ids: None,
                        warped_motion: self.local_warp.sequence,
                    },
                    fixed_q,
                    layer.max_bitrate_bps,
                    self.random.is_some(),
                );
                write_obu_layer(&mut unit, ObuType::SequenceHeader, None, &seq);
                self.write_encoder_info(&mut unit);
            }
        }
        write_obu_layer(
            &mut unit,
            ObuType::Frame,
            Some((layer.temporal_id, layer.spatial_id)),
            frame_bytes,
        );
        unit
    }

    /// The reference list of `block`, built once per block and kept until
    /// the block is coded.
    fn stack_for(&mut self, block: &Block) -> MvStack {
        let secondary_ref = self.is_secondary();
        if let Some(c) = self
            .current
            .filter(|c| c.block == *block && c.secondary_ref == secondary_ref)
        {
            return c.stack;
        }
        let stack = self.single_ref_stack(block, secondary_ref);
        let (above, left) = self.neighbours(block);
        let inter_base_bits = self.cdfs.intra_inter[intra_inter_context(above, left)].bits(1)
            + self.single_ref_bits(above, left, secondary_ref);
        let new_mv_ctx = stack.new_mv_context();
        let zero_mv_ctx = stack.zero_mv_context();
        let ref_mv_ctx = stack.ref_mv_context();
        let new_mv_0 = self.cdfs.new_mv[new_mv_ctx].bits(0);
        let new_mv_1 = self.cdfs.new_mv[new_mv_ctx].bits(1);
        let zero_mv_0 = self.cdfs.zero_mv[zero_mv_ctx].bits(0);
        let zero_mv_1 = self.cdfs.zero_mv[zero_mv_ctx].bits(1);
        let ref_mv_0 = self.cdfs.ref_mv[ref_mv_ctx].bits(0);
        let ref_mv_1 = self.cdfs.ref_mv[ref_mv_ctx].bits(1);
        let non_global = new_mv_1 + zero_mv_1;
        let nearest_total = inter_base_bits + (non_global + ref_mv_0);
        let global_total = inter_base_bits + (new_mv_1 + zero_mv_0);
        let new0_mode_bits = if stack.count > 1 {
            new_mv_0 + self.cdfs.drl[stack.drl_context(0)].bits(0)
        } else {
            new_mv_0
        };
        let near_base = non_global + ref_mv_1;
        let near_total = if stack.count > 2 {
            let drl1_ctx = stack.drl_context(1);
            let near1 = near_base + self.cdfs.drl[drl1_ctx].bits(0);
            let near2_base = near_base + self.cdfs.drl[drl1_ctx].bits(1);
            let (near2, near3) = if stack.count > 3 {
                let drl2_ctx = stack.drl_context(2);
                (
                    near2_base + self.cdfs.drl[drl2_ctx].bits(0),
                    near2_base + self.cdfs.drl[drl2_ctx].bits(1),
                )
            } else {
                (near2_base, near2_base)
            };
            [
                inter_base_bits + near1,
                inter_base_bits + near2,
                inter_base_bits + near3,
            ]
        } else {
            let t = inter_base_bits + near_base;
            [t; MAX_NEAR_INDEX]
        };
        self.current = Some(CurrentBlock {
            block: *block,
            secondary_ref,
            stack,
            inter_base_bits,
            nearest_total,
            global_total,
            near_total,
            new0_mode_bits,
        });
        stack
    }

    /// The mode info above and to the left of `block`, where they exist in
    /// the tile (AV1 `AvailU` / `AvailL`).
    fn neighbours(&self, block: &Block) -> (Option<ModeInfo>, Option<ModeInfo>) {
        let (mi_row, mi_col) = (block.y >> MI_LOG2, block.x >> MI_LOG2);
        (
            (mi_row > 0).then(|| *self.grids.mode_info.at(mi_row - 1, mi_col)),
            (mi_col > 0).then(|| *self.grids.mode_info.at(mi_row, mi_col - 1)),
        )
    }

    /// Key-frame mode CDF contexts come from the reconstructed neighbours'
    /// actual luma modes (AV1 `Intra_Mode_Context`).
    fn key_mode_context(&self, block: &Block) -> (usize, usize) {
        let (above, left) = self.neighbours(block);
        // Every block of a key frame is intra: the detail byte is the mode.
        let context = |info: Option<ModeInfo>| {
            info.map_or(0, |info| {
                usize::from(INTRA_MODE_CONTEXT[usize::from(info.mode_detail)])
            })
        };
        (context(above), context(left))
    }

    /// One plane's share of [`CodecBackend::intra_leaf_cost`]: DC prediction
    /// from the *source* neighbours (at key-frame quality they are close to
    /// the reconstruction, which does not exist yet), then
    /// [`Self::residual_rd_cost`].
    fn intra_plane_cost(&mut self, source: &Picture, block: &Block, plane: PlaneIndex) -> f32 {
        let shift = u8::from(plane != PlaneIndex::Y);
        let (x, y) = (block.x >> shift, block.y >> shift);
        let n = block.size() >> shift;
        let src_plane = source.plane(plane);
        let dc = dc_value(src_plane, x, y, n, y > 0, x > 0);
        let src = src_plane
            .region(x as isize, y as isize, n, n)
            .expect("block inside source");
        let flat = &mut self.scratch.flat_prediction[..n * n];
        flat.fill(dc);
        let pred = PlaneView::new(flat, n, n, n).expect("flat prediction is tightly packed");
        let size = BlockSize::new(n, n).expect("square AV1 block size");
        self.dsp
            .residual(size, &src, &pred, &mut self.scratch.residual, n);
        let sse = u64::from(self.dsp.variance(size, &src, &pred).sse);
        let shift = u8::from(plane != PlaneIndex::Y);
        let tx = TxSize::from_log2(block.log2_size() - shift).expect("supported transform size");
        self.residual_rd_cost(tx, plane, false, DC_PRED, sse).0
    }

    /// Estimated cost of coding the residual in `scratch.residual` (row-major,
    /// block-sized; `sse` its energy) as one transform block of `plane` of an
    /// intra block predicted with `intra_mode` (its symbol): forward transform and quantisation as `code_plane` does them,
    /// the coefficient bits (current CDFs, neighbour contexts taken as empty)
    /// and the remaining distortion estimated in the transform domain. That
    /// estimate keeps the energy a 64x64 transform cannot code
    /// (`coefficient_gain`), which keeps text and edges out of 64x64 leaves.
    fn residual_rd_cost(
        &mut self,
        tx: TxSize,
        plane: PlaneIndex,
        is_inter: bool,
        intra_mode: usize,
        sse: u64,
    ) -> (f32, u32) {
        self.residual_cost(
            tx,
            plane,
            is_inter,
            intra_mode,
            sse,
            CoefficientRate::Coded,
            None,
        )
    }

    /// [`Self::residual_rd_cost`] with the coefficient bits priced by `rate`.
    /// Tree trials use a stride and offset in the full luma residual.
    #[allow(clippy::too_many_arguments)]
    fn residual_cost(
        &mut self,
        tx: TxSize,
        plane: PlaneIndex,
        is_inter: bool,
        intra_mode: usize,
        sse: u64,
        rate: CoefficientRate,
        tree_region: Option<(usize, usize)>,
    ) -> (f32, u32) {
        let n = tx.size();
        let coded_area = tx.coded_area();
        let quantizer = self.plane_quantizer(plane, tx);
        let policy = self.forward_policy(false);
        // Priced as `code_plane` codes it: past qindex 255 with the planned
        // step's dead zone.
        let planned_min_level = (self.lambda_scale > 1.0).then(|| self.planned_min_level(plane));
        let scratch = &mut self.scratch;
        let levels = &mut scratch.levels[plane as usize][..coded_area];
        if scratch.original_coefficients.is_empty() {
            scratch.original_coefficients.resize(MAX_CODED_AREA, 0);
        }
        // The RD cost keeps the unquantised coefficients: transform into
        // them and quantise out of place (no copy).
        let original = &mut scratch.original_coefficients[..coded_area];
        let (residual, stride) = match tree_region {
            Some((stride, offset)) => (&scratch.tree_residual[offset..], stride),
            None => (scratch.residual.as_slice(), n),
        };
        let matrix = quantizer_matrix(
            self.frame_qm,
            plane,
            tx,
            Av1TxType::DctDct,
            self.block_q_idx == 0,
        );
        forward_dct_with(&self.dsp, policy, tx, residual, stride, original);
        let mut nonzero =
            quantize_coded_from_qm(&self.dsp, policy, tx, original, &quantizer, matrix, levels);
        if let Some(min_level) = planned_min_level
            && nonzero > 0
        {
            nonzero = nc_encoder::apply_planned_dead_zone(levels, min_level) as u32;
        }
        let eob = quantized_eob(&self.dsp, tx, levels, nonzero, policy);
        let plane_type = if plane == PlaneIndex::Y {
            PlaneType::Luma
        } else {
            PlaneType::Chroma
        };
        let ctx = TxbContext::derive(plane_type, true, &[], &[]);
        let linear_below = self.params.key_linear_rate_eob_share * coded_area as f32;
        let bits = if rate == CoefficientRate::Modelled {
            let stats = LevelStats {
                level_sum: levels.iter().map(|&l| u32::from(l.unsigned_abs())).sum(),
                nonzero,
                eob: eob as u32,
            };
            KEY_LEVEL_RATE.bits(u32::from(tx.log2()), stats)
        } else if self.kind == FrameKind::Key && (eob as f32) < linear_below {
            self.cdfs.coeff.linear_bits(tx, ctx, eob)
        } else {
            self.cdfs.coeff.cost(
                tx,
                plane_type,
                TypeSyntax::dct(is_inter, intra_mode),
                ctx,
                levels,
                eob,
            )
        };
        // Only the levels the EOB leaves room for can be nonzero: the others
        // dequantise to zero and add nothing to the gain.
        let dequant_area = if eob == 1 {
            1
        } else {
            dequantized_extent(tx, eob)
        };
        let gain = if eob == 0 {
            0.0
        } else {
            let dequant = &mut scratch.dequant[..dequant_area];
            dequantize_qm(
                &self.dsp,
                &levels[..dequant_area],
                &quantizer,
                matrix,
                dequant,
            );
            crate::transform::coefficient_gain(&self.dsp, tx, &original[..dequant_area], dequant)
        };
        (
            (sse as f64 - gain).max(0.0) as f32 + self.lambda() * bits,
            nonzero,
        )
    }

    /// Coefficients and entropy contexts of the three planes (luma leaf by
    /// leaf where its transform tree split; `luma_leaves` is empty
    /// otherwise).
    fn write_residuals(
        &mut self,
        block: &Block,
        residuals: &[PlaneResidual; 3],
        skip: bool,
        luma_leaves: &[LumaLeaf],
        info: &ModeInfo,
        intra_mode: LumaIntra,
    ) {
        for (plane, residual) in residuals.iter().enumerate() {
            let tx = residual.tx;
            let span = Self::plane_units(block, plane);
            if plane == 0 && !luma_leaves.is_empty() {
                self.write_luma_tree(block, luma_leaves);
                continue;
            }
            let value = if skip {
                0
            } else {
                let plane_type = if plane == 0 {
                    PlaneType::Luma
                } else {
                    PlaneType::Chroma
                };
                let (above_ctx, left_ctx) = self.context_slices(plane, span);
                // The transform always covers the whole plane block.
                let ctx = TxbContext::derive(plane_type, true, above_ctx, left_ctx);
                let syntax = if info.is_inter() {
                    TypeSyntax::Inter
                } else {
                    TypeSyntax::Intra {
                        dir: intra_mode.intra_dir(),
                        kind: residual.kind,
                    }
                };
                let levels = &self.scratch.levels[plane][..tx.coded_area()];
                self.node_trials.note_coded_block(
                    (plane == 0).then(|| tx.width_log2().max(tx.height_log2())),
                    || nonzero_levels(levels, residual.eob),
                );
                self.cdfs.coeff.write_block(
                    &mut self.writer,
                    tx,
                    plane_type,
                    syntax,
                    ctx,
                    levels,
                    residual.eob,
                )
            };
            self.set_contexts(plane, span, value);
        }
    }

    /// Store the coded block's mode info, with each leaf's transform size
    /// where its transform tree split.
    fn record_block(&mut self, block: &Block, info: ModeInfo, tx_split: TxSplit) {
        self.last_coded = Some((block.y >> MI_LOG2, block.x >> MI_LOG2));
        self.grids
            .mode_info
            .fill(block.y >> MI_LOG2, block.x >> MI_LOG2, info);
        if !tx_split.split {
            return;
        }
        for &(dx, dy, tx_log2) in &tx_split.leaves(block.log2_size()) {
            if tx_log2 != block.log2_size() {
                let leaf = ModeInfo {
                    tx: Log2Dims::square(tx_log2),
                    ..info
                };
                let (row, col) = ((block.y + dy) >> MI_LOG2, (block.x + dx) >> MI_LOG2);
                self.grids
                    .mode_info
                    .fill_square(row, col, 1 << (tx_log2 - MI_LOG2 as u8), leaf);
            }
        }
    }

    /// Code the luma of `block`: one transform, or for an inter block the
    /// transform tree [`Self::choose_tx_split`] picks (its leaves are then
    /// returned, and the returned residual only says whether any is coded).
    fn code_luma(
        &mut self,
        block: &Block,
        prediction: &Prediction<'_>,
        is_inter: bool,
        source: &Picture,
        recon: &mut Picture,
    ) -> (PlaneResidual, TxSplit, LumaLeaves) {
        let (split, prediction_sse) = if is_inter {
            self.choose_tx_split(block, prediction, source, recon)
        } else {
            (TxSplit::NONE, None)
        };
        if !split.split {
            let luma = self.code_plane(
                block,
                PlaneIndex::Y,
                prediction,
                source,
                recon,
                prediction_sse,
            );
            return (luma, split, LumaLeaves::EMPTY);
        }
        if prediction_sse.is_none() {
            self.predict_plane(block, PlaneIndex::Y, prediction, recon);
        }
        let leaves = self.code_luma_tree(block, prediction, source, recon, split);
        let tx = TxSize::from_log2(block.log2_size()).expect("supported transform size");
        let mut luma = PlaneResidual::uncoded(tx);
        luma.eob = usize::from(leaves.iter().any(|leaf| leaf.eob > 0));
        (luma, split, leaves)
    }

    /// The inter transform tree of `block` (AV1 §5.11.17), the single
    /// decision point for it: one level of split where four quarter
    /// transforms beat the block transform on the estimated cost (current
    /// CDF coefficient bits plus the distortion left after quantisation, as
    /// [`Self::residual_rd_cost`] estimates it) plus the split flag's bits.
    /// The largest quarter's prediction error exceeds
    /// `inter_tx_split_concentration` times the quarters' mean.
    fn error_concentrated(&self, n: usize, src: &PlaneView<'_>, pred: &PlaneView<'_>) -> bool {
        let quarters = nc_encoder::quadrant_sse(&self.dsp, src, pred, n);
        let total: u64 = quarters.iter().sum();
        let largest = quarters.into_iter().max().unwrap_or(0);
        largest as f64 * 4.0 > f64::from(self.params.inter_tx_split_concentration) * total as f64
    }

    /// Past qindex 255 (`lambda_scale` > 1) rate control wants a coarser
    /// step than AV1 has, and `TX_64X64` is the size that cannot follow:
    /// its dequantiser divides by 4 against `TX_32X32`'s 2 (§7.12.3), so at
    /// qindex 255 one level is 1828/512 = 3.6 sample values of basis
    /// amplitude, a `TX_32X32` level twice that. The 180p and 360p encodes of
    /// the same `CrowdRun` at 100 kbps quantise at about 6.3 (`TX_16X16` at
    /// qindex 212); 720p `TX_64X64` at 3.6 skipped 83% of the picture
    /// (stale patches). Four `TX_32X32`s at 7.1 code the same low
    /// frequencies coarser. Splitting from just past the ceiling (720p
    /// AV1, 100 kbps, PSNR-Y / MS-SSIM): `CrowdRun` 20.00/.584 →
    /// 20.22/.609, `ParkJoy` 19.75/.600 → 19.82/.609, but `FoodMarket`
    /// 26.83/.769 → 26.83/.767 and VMAF −1.6, where the planned step is
    /// barely past the largest and `TX_32X32` is too coarse. From twice the
    /// λ (√2 the step) `FoodMarket` is unchanged and `CrowdRun` keeps the gain.
    fn split_past_ceiling(&self, block: &Block) -> Option<TxSplit> {
        (self.params.ceiling_tx_split > 0.0
            && self.lambda_scale >= self.params.ceiling_tx_split
            && block.log2_size() == CEILING_SPLIT_LOG2)
            .then_some(TxSplit {
                split: true,
                quadrants: [false; 4],
            })
    }

    /// The transform split of a block when the split search is off: a
    /// refined 64x64 block codes four 32x32 transforms, because the 64x64
    /// transform codes only its low 32x32 frequencies (AV1 §7.13.3) and
    /// cannot restore the detail the refinement is for (a still region
    /// copied from a starved key stayed 9 dB short for good:
    /// `nc-cli/tests/static_recovery.rs`).
    fn refined_tx_split(&self, block: &Block) -> TxSplit {
        if self.refining_block() && block.log2_size() == CEILING_SPLIT_LOG2 {
            TxSplit {
                split: true,
                quadrants: [false; 4],
            }
        } else {
            TxSplit::NONE
        }
    }

    /// A split decided without the search: the stress test's draw, the
    /// refined-block rule when the search is off, the ceiling split.
    fn decided_tx_split(&mut self, block: &Block) -> Option<TxSplit> {
        if let Some(random) = self.random.as_mut() {
            return Some(random.tx_split());
        }
        if self.params.inter_tx_split < 0.5 {
            return Some(self.refined_tx_split(block));
        }
        self.split_past_ceiling(block)
    }

    /// The SSE is present when the trial has already written the luma
    /// prediction into `recon`, where the following coding step can use it.
    fn choose_tx_split(
        &mut self,
        block: &Block,
        prediction: &Prediction<'_>,
        source: &Picture,
        recon: &mut Picture,
    ) -> (TxSplit, Option<u32>) {
        if self.tx_mode != TxMode::Select || block.log2_size() < MIN_TX_SPLIT_LOG2 {
            return (TxSplit::NONE, None);
        }
        if let Some(split) = self.decided_tx_split(block) {
            return (split, None);
        }
        // Coarse quantizers code too few high frequencies for quarter
        // transforms to pay their syntax (`gate.tx_split_skip_min_quantizer`):
        // such blocks split as with the search off.
        if WorkGate::tx_split_skip(&self.gates).admits_quantizer(self.block_relative_quantizer()) {
            return (self.refined_tx_split(block), None);
        }
        let n = block.size();
        self.predict_plane(block, PlaneIndex::Y, prediction, recon);
        let size = BlockSize::new(n, n).expect("square AV1 block size");
        let src = source
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside source");
        let pred = recon
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside reconstruction");
        // Blocks whose prediction error is below `inter_tx_split_energy` · λ
        // per sample keep the block transform without trial transforms:
        // their residual quantises to little or nothing at any size.
        let sse = self.known_luma_stats(block, prediction).map_or_else(
            || self.dsp.variance(size, &src, &pred).sse,
            |stats| stats.sse,
        );
        if (sse as f32) < self.params.inter_tx_split_energy * self.lambda() * (n * n) as f32 {
            return (TxSplit::NONE, Some(sse));
        }
        // A block whose luma the unsplit path drops before the transform
        // (`code_plane`'s light-PD1 skip) keeps one transform: a split would
        // code a residual the encoder has already decided is not worth
        // coding (static_otw_homes390: 4.45x P-frame bits for +0.6 dB).
        if let Prediction::Inter { mv, .. } = prediction
            && self.pre_tx_skip_enabled()
            && self.skip_luma_before_transform(block, *mv, sse, &src, &pred)
        {
            return (TxSplit::NONE, Some(sse));
        }
        // Splitting pays where the error is concentrated in part of the
        // block: quarter transforms code that part and leave the rest
        // empty. With `inter_tx_split_concentration` > 0 only blocks whose
        // largest quarter error exceeds that multiple of the quarters' mean
        // get the trial transforms.
        if self.params.inter_tx_split_concentration > 0.0
            && !self.error_concentrated(n, &src, &pred)
        {
            return (TxSplit::NONE, Some(sse));
        }
        self.dsp
            .residual(size, &src, &pred, &mut self.scratch.tree_residual, n);
        let tx = TxSize::from_log2(block.log2_size()).expect("supported transform size");
        let (whole, whole_nonzero) = self.residual_cost(
            tx,
            PlaneIndex::Y,
            true,
            DC_PRED,
            u64::from(sse),
            CoefficientRate::Coded,
            Some((n, 0)),
        );
        // `code_plane` reuses these levels if the block keeps one transform.
        let coded = tx.coded_size();
        let originals = self.trial_coefficients_reusable();
        let scratch = &mut self.scratch;
        scratch.intra_levels[..coded * coded].copy_from_slice(&scratch.levels[0][..coded * coded]);
        if originals {
            scratch.intra_originals[..coded * coded]
                .copy_from_slice(&scratch.original_coefficients[..coded * coded]);
        }
        scratch.cached_intra = Some(CachedIntraLevels {
            block: *block,
            mode: None,
            nonzero: whole_nonzero,
            originals,
        });
        // Where the block transform quantises to nothing, the quarters are not
        // tried: a split only pays for coefficients the block transform
        // cannot code compactly, and most inter blocks have none (skips
        // four trial transforms on 80-90% of P blocks). Stage 0 of a staged
        // decision (`gate.tx_split_min_nonzero`, default 1: that exit
        // alone): the whole transform's nonzero count ranks the split
        // before its four exact pricings. What it skips: the quarters of
        // blocks whose whole transform kept fewer levels. Why safe: those
        // rarely split; AV1 medium, 4 quick clips x 2 qindex, 31 f
        // (probe branch staged-md-probe): whole transforms with 1-4
        // nonzero levels are 22 % of the trials, split in 0.6 % of them and
        // carry 0.1 % of the split's gain; 5-8 levels 24 % of the trials, 5 %
        // split, 3 % of the gain. Stream effect: in the commit message.
        let min_nonzero = self.gates.tx_split_min_nonzero.round().max(1.0) as u32;
        if whole_nonzero < min_nonzero {
            return (TxSplit::NONE, Some(sse));
        }
        let (quarters, nonzero) = self.price_tx_quarters(n, block.log2_size() - 1, originals);
        self.scratch.tree_trial = Some((*block, nonzero, originals));
        let ctx = tx_partition::split_context(
            &self.grids.txfm,
            block.x >> MI_LOG2,
            block.y >> MI_LOG2,
            block.log2_size(),
            block.log2_size(),
        );
        let flag = &self.cdfs.txfm_split[ctx];
        let split_bits = flag.bits(1) - flag.bits(0);
        // The unsplit block may also drop its residual (distortion = the
        // prediction SSE, as the residual RD checks in `code_plane` price
        // it), so the split must beat the cheaper of coding and not coding.
        let unsplit = whole.min(sse as f32);
        let split = if quarters + self.lambda() * split_bits < unsplit {
            TxSplit {
                split: true,
                quadrants: [false; 4],
            }
        } else {
            TxSplit::NONE
        };
        (split, Some(sse))
    }

    /// The four `half`-sized quarter transforms of the residual in
    /// `scratch.tree_residual` (row stride `n`), priced as
    /// [`Self::tree_transform_cost`] prices them: their summed cost and
    /// each one's nonzero count. Their levels (and, with `originals`, their
    /// coefficients) are kept for `code_luma_tree` if the split wins.
    fn price_tx_quarters(&mut self, n: usize, half: u8, originals: bool) -> (f32, [u32; 4]) {
        let step = 1 << half;
        let quarter_area = {
            let coded = TxSize::from_log2(half)
                .expect("supported transform size")
                .coded_size();
            coded * coded
        };
        let mut quarters = 0.0;
        let mut nonzero = [0_u32; 4];
        for (i, count) in nonzero.iter_mut().enumerate() {
            let (cost, n_quarter) =
                self.tree_transform_cost(n, ((i % 2) * step, (i / 2) * step), half);
            quarters += cost;
            *count = n_quarter;
            // `code_luma_tree` reuses each quarter's levels (and, for the
            // trellis, coefficients) if the split wins.
            let scratch = &mut self.scratch;
            let quarter = i * quarter_area..(i + 1) * quarter_area;
            scratch.tree_levels[quarter.clone()]
                .copy_from_slice(&scratch.levels[0][..quarter_area]);
            if originals {
                scratch.tree_originals[quarter]
                    .copy_from_slice(&scratch.original_coefficients[..quarter_area]);
            }
        }
        (quarters, nonzero)
    }

    /// Estimated cost (and nonzero count) of the `tx_log2` inter luma
    /// transform at `offset` in the block residual (`scratch.tree_residual`,
    /// row stride `stride`).
    fn tree_transform_cost(
        &mut self,
        stride: usize,
        (x, y): (usize, usize),
        tx_log2: u8,
    ) -> (f32, u32) {
        let tx = TxSize::from_log2(tx_log2).expect("supported transform size");
        let t = tx.size();
        let offset = y * stride + x;
        let mut sse = 0_u64;
        for row in 0..t {
            let from = &self.scratch.tree_residual[offset + row * stride..][..t];
            sse += from
                .iter()
                .map(|&r| u64::from((i32::from(r) * i32::from(r)).unsigned_abs()))
                .sum::<u64>();
        }
        self.residual_cost(
            tx,
            PlaneIndex::Y,
            true,
            DC_PRED,
            sse,
            CoefficientRate::Coded,
            Some((stride, offset)),
        )
    }

    /// Predict, transform, quantise and reconstruct the luma of an inter
    /// block coded with the transform tree `split`; the leaves' levels go
    /// to `scratch.tree_levels` in coding order.
    #[allow(clippy::too_many_lines)] // Keep each leaf's quantization and reconstruction together.
    fn code_luma_tree(
        &mut self,
        block: &Block,
        prediction: &Prediction<'_>,
        source: &Picture,
        recon: &mut Picture,
        split: TxSplit,
    ) -> LumaLeaves {
        let policy = self.forward_policy(true);
        // Quarter levels the split decision already quantised, if this tree
        // is exactly its one-level split.
        let trial = self
            .scratch
            .tree_trial
            .take()
            .filter(|(b, _, _)| *b == *block && split.quadrants == [false; 4])
            // The trellis needs the unquantised coefficients.
            .filter(|&(_, _, originals)| originals || self.trellis.is_none());
        // Past qindex 255 the leaves are quantised as if at the planned step,
        // as `code_plane` quantises a whole block: without it the ceiling
        // split (`split_past_ceiling`) coded every 64x64 at plain qindex 255,
        // so bits rose with the planned level and rate control ran to the
        // top of its headroom (1080p, 150 kbps, Fast with the split search:
        // level 362, the stream 18 % under its target).
        let headroom = self.lambda_scale > 1.0;
        let planned_min_level = self.planned_min_level(PlaneIndex::Y);
        let mut offset = 0;
        let mut leaves = LumaLeaves::EMPTY;
        for (index, &(dx, dy, log2)) in split
            .leaves(block.log2_size())
            .as_slice()
            .iter()
            .enumerate()
        {
            let tx = TxSize::from_log2(log2).expect("supported transform size");
            let t = tx.size();
            let coded_area = tx.coded_area();
            let (x, y) = ((block.x + dx) as isize, (block.y + dy) as isize);
            let size = BlockSize::new(t, t).expect("square transform size");
            let src = source
                .plane(PlaneIndex::Y)
                .region(x, y, t, t)
                .expect("transform inside source");
            let mut dst = recon
                .plane_mut(PlaneIndex::Y)
                .region_mut(x, y, t, t)
                .expect("transform inside reconstruction");
            let leaf = Block::square(block.x + dx, block.y + dy, log2);
            let trellis = self.trellis_block(&leaf, PlaneIndex::Y, prediction, false);
            let scratch = &mut self.scratch;
            let quantizer = self.steps.quantizer(tx, self.rounding_q7);
            let matrix = quantizer_matrix(
                self.frame_qm,
                PlaneIndex::Y,
                tx,
                Av1TxType::DctDct,
                self.block_q_idx == 0,
            );
            let mut eob = if let Some((_, counts, _)) = trial {
                match trellis {
                    // The split decision's coefficients (a fresh transform
                    // of the same residual under the same forward policy),
                    // quantised by the trellis.
                    Some(leaf_trellis) => trellis_quantize(
                        &self.dsp,
                        (&mut self.cdfs.coeff, &self.grids.contexts),
                        &mut scratch.trellis,
                        leaf_trellis,
                        tx,
                        policy,
                        &quantizer,
                        matrix,
                        &scratch.tree_originals[offset..offset + coded_area],
                        &mut scratch.tree_levels[offset..offset + coded_area],
                    ),
                    None => quantized_eob(
                        &self.dsp,
                        tx,
                        &scratch.tree_levels[offset..offset + coded_area],
                        counts[index],
                        policy,
                    ),
                }
            } else {
                self.dsp
                    .residual(size, &src, &dst.as_view(), &mut scratch.residual, t);
                let levels = &mut scratch.tree_levels[offset..offset + coded_area];
                if let Some(leaf_trellis) = trellis {
                    if scratch.original_coefficients.is_empty() {
                        scratch.original_coefficients.resize(MAX_CODED_AREA, 0);
                    }
                    let original = &mut scratch.original_coefficients[..coded_area];
                    forward_dct_with(&self.dsp, policy, tx, &scratch.residual, t, original);
                    trellis_quantize(
                        &self.dsp,
                        (&mut self.cdfs.coeff, &self.grids.contexts),
                        &mut scratch.trellis,
                        leaf_trellis,
                        tx,
                        policy,
                        &quantizer,
                        matrix,
                        original,
                        levels,
                    )
                } else {
                    forward_dct_with(&self.dsp, policy, tx, &scratch.residual, t, levels);
                    let nonzero =
                        quantize_coded_qm(&self.dsp, policy, tx, levels, &quantizer, matrix);
                    quantized_eob(&self.dsp, tx, levels, nonzero, policy)
                }
            };
            let levels = &mut scratch.tree_levels[offset..offset + coded_area];
            if headroom && eob > 0 {
                let kept = nc_encoder::apply_planned_dead_zone(levels, planned_min_level) as u32;
                eob = quantized_eob(&self.dsp, tx, levels, kept, policy);
            }
            if eob > 0 {
                eob = mds3::shave_trailing_ones(
                    coefficient_scan(tx),
                    levels,
                    eob,
                    self.shave_min_zero_run,
                );
            }
            if eob > 0 {
                let area = if eob == 1 {
                    1
                } else {
                    dequantized_extent(tx, eob)
                };
                let dequant = &mut scratch.dequant[..coded_area];
                dequantize_qm(
                    &self.dsp,
                    &levels[..area],
                    &quantizer,
                    matrix,
                    &mut dequant[..area],
                );
                if eob == 1 {
                    inverse_dct_dc_add(&self.dsp, tx, dequant[0], &mut dst);
                } else {
                    inverse_dct_add(&self.dsp, tx, dequant, eob, &mut dst);
                }
            }
            leaves.push(LumaLeaf {
                dx: dx as u8,
                dy: dy as u8,
                log2,
                eob: eob as u16,
                offset: offset as u16,
            });
            offset += coded_area;
        }
        leaves
    }

    /// Transform-size syntax of a block in a `TX_MODE_SELECT` frame (AV1
    /// §5.11.15–17) and its transform-size contexts: an inter block's tree,
    /// an intra block's `tx_depth` (always 0: the block transform), nothing
    /// for a skipped inter block.
    fn write_tx_size(
        &mut self,
        block: &Block,
        is_inter: bool,
        skip: bool,
        split: TxSplit,
        above: Option<ModeInfo>,
        left: Option<ModeInfo>,
    ) {
        let (mi_col, mi_row) = (block.x >> MI_LOG2, block.y >> MI_LOG2);
        let side_mi = block.size() >> MI_LOG2;
        let side = block.size() as u8;
        if is_inter && skip {
            self.grids.txfm.fill(mi_col, mi_row, side_mi, side);
            return;
        }
        if !is_inter {
            let category = tx_partition::tx_size_category(block.log2_size());
            let ctx = tx_partition::tx_size_context(
                &self.grids.txfm,
                above,
                left,
                mi_col,
                mi_row,
                block.log2_size(),
            );
            self.writer.write_symbol(
                0,
                &mut self.cdfs.tx_depth[category][ctx],
                tx_partition::tx_depth_symbols(block.log2_size()),
            );
            self.grids.txfm.fill(mi_col, mi_row, side_mi, side);
            return;
        }
        let ctx = tx_partition::split_context(
            &self.grids.txfm,
            mi_col,
            mi_row,
            block.log2_size(),
            block.log2_size(),
        );
        self.writer
            .write_bool(split.split, &mut self.cdfs.txfm_split[ctx]);
        if !split.split {
            self.grids.txfm.fill(mi_col, mi_row, side_mi, side);
            return;
        }
        let half = block.log2_size() - 1;
        let half_mi = side_mi / 2;
        for (i, &quadrant) in split.quadrants.iter().enumerate() {
            let (col, row) = (mi_col + (i % 2) * half_mi, mi_row + (i / 2) * half_mi);
            if TxSplit::flag_coded(1, half) {
                let ctx = tx_partition::split_context(
                    &self.grids.txfm,
                    col,
                    row,
                    block.log2_size(),
                    half,
                );
                self.writer
                    .write_bool(quadrant, &mut self.cdfs.txfm_split[ctx]);
            }
            if quadrant && TxSplit::flag_coded(1, half) {
                let quarter_mi = half_mi / 2;
                for j in 0..4 {
                    let (c, r) = (col + (j % 2) * quarter_mi, row + (j / 2) * quarter_mi);
                    self.grids
                        .txfm
                        .fill(c, r, quarter_mi.max(1), 1 << (half - 1));
                }
            } else {
                self.grids.txfm.fill(col, row, half_mi, 1 << half);
            }
        }
    }

    /// Coefficients of a split luma transform tree, leaf by leaf, each with
    /// its own neighbour contexts (AV1 §5.11.35 `transform_tree`).
    fn write_luma_tree(&mut self, block: &Block, leaves: &[LumaLeaf]) {
        for leaf in leaves {
            let tx = TxSize::from_log2(leaf.log2).expect("supported transform size");
            let coded_area = tx.coded_area();
            let units = tx.size() >> MI_LOG2;
            let span = ContextSpan {
                x4: (block.x + usize::from(leaf.dx)) >> MI_LOG2,
                y4: ((block.y + usize::from(leaf.dy)) >> MI_LOG2) & (SB_MI_UNITS - 1),
                w4: units,
                h4: units,
            };
            let (above, left) = self.context_slices(0, span);
            let ctx = TxbContext::derive(PlaneType::Luma, false, above, left);
            let offset = usize::from(leaf.offset);
            let eob = usize::from(leaf.eob);
            let levels = &self.scratch.tree_levels[offset..offset + coded_area];
            self.node_trials
                .note_coded_block(Some(leaf.log2), || nonzero_levels(levels, eob));
            let value = self.cdfs.coeff.write_block(
                &mut self.writer,
                tx,
                PlaneType::Luma,
                TypeSyntax::Inter,
                ctx,
                levels,
                eob,
            );
            self.set_contexts(0, span, value);
        }
    }

    /// The luma mode of an intra block: the key-frame search, DC in inter
    /// frames, or a random one in the syntax stress test.
    fn choose_intra_mode(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
    ) -> LumaIntra {
        let filter_intra = self.filter_intra_enabled();
        match self.random.as_mut() {
            Some(random) => random.luma_intra(block.log2_size(), filter_intra),
            None if self.kind == FrameKind::Key && block.log2_width != block.log2_height => {
                self.choose_rect_key_intra_mode(block, source, recon)
            }
            None if self.kind == FrameKind::Key => self.choose_key_intra_mode(block, source, recon),
            None => LumaIntra::DC,
        }
    }

    /// The luma mode of a key-frame rectangle (`PARTITION_HORZ` / `VERT`
    /// half): every mode at its nominal angle, predicted on the any-shape
    /// path ranked by prediction SSE plus λ times the mode bits, the best
    /// few of them and then the winner's angle deltas by the
    /// transform-domain estimate. Simpler than the squares' search (no
    /// filter intra, no SATD shortlist), whose estimates are written for
    /// squares.
    fn choose_rect_key_intra_mode(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
    ) -> LumaIntra {
        self.rank_rect_key_luma(block, source, recon)[0].1
    }

    /// [`Self::choose_rect_key_intra_mode`]'s candidates, cheapest first
    /// (the leaf search's luma alternatives of a rectangle): its choice,
    /// then the other transform-costed candidates by their estimate, each
    /// with its estimated cost.
    fn rank_rect_key_luma(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
    ) -> Vec<(f32, LumaIntra)> {
        let (width, height) = (block.width(), block.height());
        let edges = LumaIntra::block_edges(
            recon.plane(PlaneIndex::Y),
            (block.x, block.y),
            (width, height),
        );
        let mut ranked: Vec<(f32, LumaIntra)> = IntraMode::ALL
            .map(LumaIntra::plain)
            .into_iter()
            .map(|luma| (self.rect_prediction_cost(block, source, &edges, luma), luma))
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        // The best few by the transform-domain estimate
        // (`av1.keyframe_intra_rd_candidates`), as the squares' search.
        let keep = (self.params.keyframe_intra_rd_candidates.round() as usize).max(1);
        let candidates: Vec<LumaIntra> = ranked.iter().take(keep).map(|&(_, luma)| luma).collect();
        let mut ranking = self.rect_rd_ranking(block, source, recon, &candidates);
        if ranking[0].1.mode.nominal_angle().is_some() {
            // The best direction's angle deltas, searched as the squares'
            // (`av1.keyframe_angle_deltas` names the search, not a reach).
            let nominal = ranking[0];
            let mut best = nominal;
            AngleDeltaSearch::from_param(self.params.keyframe_angle_deltas).run(
                nominal.0,
                MAX_ANGLE_DELTA,
                |angle_delta| {
                    let luma = LumaIntra {
                        angle_delta,
                        ..nominal.1
                    };
                    let tried = self.rect_rd_ranking(block, source, recon, &[luma])[0];
                    if tried.0 < best.0 {
                        best = tried;
                    }
                    tried.0
                },
            );
            ranking[0] = best;
        }
        ranking
    }

    /// `candidates` for rectangle `block`, cheapest first by
    /// [`Self::luma_residual_rd`] (`DCT_DCT`) plus λ times the mode bits.
    fn rect_rd_ranking(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        candidates: &[LumaIntra],
    ) -> Vec<(f32, LumaIntra)> {
        let lambda = f64::from(self.lambda());
        let mut costed: Vec<(f64, LumaIntra)> = candidates
            .iter()
            .map(|&luma| {
                self.predict_plane(block, PlaneIndex::Y, &Prediction::Intra(luma), recon);
                let sse = self.luma_residual_of(block, source, recon);
                let (cost, _) = self.luma_residual_rd(block, luma, Av1TxType::DctDct, sse);
                (
                    cost + lambda * f64::from(self.key_mode_bits(block, luma)),
                    luma,
                )
            })
            .collect();
        // Stable: ties keep the prediction-cost order.
        costed.sort_by(|a, b| a.0.total_cmp(&b.0));
        costed
            .into_iter()
            .map(|(cost, luma)| (cost as f32, luma))
            .collect()
    }

    /// Prediction SSE plus λ times the mode bits of rectangle `block`
    /// predicted with `luma` from `edges`.
    fn rect_prediction_cost(
        &mut self,
        block: &Block,
        source: &Picture,
        edges: &nc_dsp::intra_prediction::av1_block::BlockEdges,
        luma: LumaIntra,
    ) -> f32 {
        let (width, height) = (block.width(), block.height());
        let size = BlockSize::new(width, height).expect("an AV1 block size");
        let src = source
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, width, height)
            .expect("blocks lie inside the picture");
        let prediction = &mut self.scratch.luma_prediction[..width * height];
        let mut dst = nc_common::PlaneViewMut::new(prediction, width, width, height)
            .expect("the scratch holds a block");
        luma.predict_block(&self.dsp, edges, &mut dst);
        let sse = self.dsp.variance(size, &src, &dst.as_view()).sse as f32;
        sse + self.lambda() * self.key_mode_bits(block, luma)
    }

    /// `CfL` for a block whose luma is reconstructed: key-frame intra blocks
    /// where it pays, or random slopes in the syntax stress test.
    fn choose_cfl(
        &mut self,
        block: &Block,
        mode: IntraMode,
        intra: bool,
        source: &Picture,
        recon: &Picture,
    ) -> Option<ChromaFromLuma> {
        if self.random.is_some() {
            self.random_cfl(block, intra, source, recon)
        } else {
            self.choose_key_cfl(block, mode, source, recon)
        }
    }

    /// How an inter block signals `mv`: the cheapest mode, or a random legal
    /// one in the syntax stress test.
    fn choose_inter_mode(&mut self, stack: &MvStack, mv: Av1Mv) -> InterMode {
        match self.random.as_mut() {
            Some(random) => random.inter_mode(stack, mv),
            None => inter_mode_for(stack, mv),
        }
    }

    /// How a compound inter block signals `mvs`: the cheapest mode, or a
    /// random legal one in the syntax stress test.
    fn choose_compound_inter_mode(
        &mut self,
        stack: &CompoundMvStack,
        mvs: [Av1Mv; 2],
    ) -> CompoundInterMode {
        match self.random.as_mut() {
            Some(random) => random.compound_mode(stack, mvs),
            None => compound_inter_mode_for(stack, mvs),
        }
    }

    /// Prediction-SSE search with syntax pricing before either chroma transform.
    /// Restrict this optional tool to key frames until its amortised CPU and
    /// both quality metrics have been measured.
    #[inline]
    fn choose_key_cfl(
        &self,
        block: &Block,
        mode: IntraMode,
        source: &Picture,
        recon: &Picture,
    ) -> Option<ChromaFromLuma> {
        if self.kind != FrameKind::Key
            || self.params.keyframe_cfl < 0.5
            || block.log2_width.max(block.log2_height) > CFL_MAX_LOG2
        {
            return None;
        }
        let cfl = ChromaFromLuma::search(&self.dsp, block, source, recon);
        if cfl.alpha == [0, 0] {
            return None;
        }
        let uv = &self.cdfs.uv_mode[CFL_ALLOWED][mode.symbol()];
        let bits = self.cfl_bits(mode, &cfl) - uv.bits(UV_DC_PRED);
        (cfl.improvement as f32 > self.lambda() * self.params.intra_rate_scale * bits)
            .then_some(cfl)
    }

    /// The bits of `uv_mode` `UV_CFL_PRED` under luma mode `mode` and of
    /// `cfl`'s sign and slopes (§5.11.45).
    fn cfl_bits(&self, mode: IntraMode, cfl: &ChromaFromLuma) -> f32 {
        let mut bits = self.cdfs.uv_mode[CFL_ALLOWED][mode.symbol()].bits(UV_CFL_PRED)
            + self.cdfs.cfl_sign.bits(cfl.joint_sign());
        for (p, &alpha) in cfl.alpha.iter().enumerate() {
            if alpha != 0 {
                bits += self.cdfs.cfl_alpha[cfl.alpha_context(p)]
                    .bits(usize::from(alpha.unsigned_abs() - 1));
            }
        }
        bits
    }

    /// Key-frame luma mode search: each candidate's prediction is costed by
    /// [`Self::residual_rd_cost`] plus λ · its mode bits; transform and
    /// reconstruction then run once for the winner. Ranking by prediction
    /// SATD instead picked SMOOTH/PAETH where their residual cost more to code
    /// and lost more to the quantiser than DC's (`bodycam_airport` key, planned
    /// partition: +7% bytes at −1.6 dB luma with the non-directional set), so
    /// SATD only shortlists the fuller set's extra candidates
    /// ([`Self::key_intra_shortlist`]).
    fn choose_key_intra_mode(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
    ) -> LumaIntra {
        let set = IntraModeSet::from_param(self.params.keyframe_intra_modes);
        if set == IntraModeSet::DcOnly && self.params.keyframe_satd_modes >= 0.5 {
            return self.choose_key_intra_by_satd(block, source, recon);
        }
        let mut edges = crate::intra::CachedIntraEdges::default();
        let candidates = self.key_luma_candidates(block, source, recon, set, &mut edges);
        match candidates.as_slice() {
            // A single candidate needs no pricing (the staged cut may leave
            // one, as SVT-AV1 M8 codes its one SATD winner).
            [only] if set == IntraModeSet::DcOnly || self.intra_stage.cut(true).is_active() => {
                *only
            }
            _ => {
                self.rd_best_luma(
                    block,
                    source,
                    recon,
                    &candidates,
                    &mut edges,
                    Self::key_mode_bits,
                )
                .1
            }
        }
    }

    /// The key-frame luma candidates the transform-costed search prices:
    /// `set`'s modes and the shortlist ([`Self::key_intra_shortlist`]), cut
    /// by the staged decision's first stage where it is on
    /// ([`IntraStage`]: all of them ranked by prediction SATD + √λ · mode
    /// bits, the survivors kept in that order).
    fn key_luma_candidates(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        set: IntraModeSet,
        edges: &mut crate::intra::CachedIntraEdges,
    ) -> Vec<LumaIntra> {
        let shortlist = self.key_intra_shortlist(block, source, recon, set.modes(), edges);
        let candidates: Vec<LumaIntra> = set
            .modes()
            .iter()
            .map(|&mode| LumaIntra::plain(mode))
            .chain(shortlist)
            .collect();
        let cut = self.intra_stage.cut(true);
        if !cut.is_active() || candidates.len() <= 1 {
            return candidates;
        }
        let ranked = candidates
            .into_iter()
            .map(|luma| {
                (
                    luma,
                    self.key_intra_satd_cost_cached(block, source, recon, luma, edges),
                )
            })
            .collect();
        cut.survivors(ranked)
            .into_iter()
            .map(|(luma, _)| luma)
            .collect()
    }

    /// The key-frame luma candidates of `block` by the mode search's own
    /// estimate, cheapest first ([`CodecBackend::intra_alternatives`]): the
    /// set's modes and the shortlist, as [`Self::choose_key_intra_mode`]
    /// costs them, so the first is its choice.
    fn rank_key_luma(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
    ) -> Vec<(f32, LumaIntra)> {
        let set = IntraModeSet::from_param(self.params.keyframe_intra_modes);
        if set == IntraModeSet::DcOnly && self.params.keyframe_satd_modes >= 0.5 {
            // One candidate: its estimate is never compared.
            return vec![(0.0, self.choose_key_intra_by_satd(block, source, recon))];
        }
        let mut edges = crate::intra::CachedIntraEdges::default();
        let mut ranked: Vec<(f32, LumaIntra)> = self
            .key_luma_candidates(block, source, recon, set, &mut edges)
            .into_iter()
            .map(|luma| {
                let cost = self
                    .rd_best_luma(
                        block,
                        source,
                        recon,
                        &[luma],
                        &mut edges,
                        Self::key_mode_bits,
                    )
                    .0;
                (cost, luma)
            })
            .collect();
        // Stable: ties keep the search's order, so its choice stays first.
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        ranked
    }

    /// Candidate `rank` of the ranking [`CodecBackend::intra_alternatives`]
    /// left for `block`, or `None` without one (the mode search then
    /// chooses). The search's cached levels are another candidate's.
    fn ranked_key_luma(&mut self, block: &Block, rank: u8) -> Option<LumaIntra> {
        // A ranking is a key frame's: a later frame's block at the same
        // place must not read it.
        let (ranked_block, ranking) = self
            .scratch
            .key_luma_ranking
            .as_ref()
            .filter(|_| self.kind == FrameKind::Key)?;
        let luma = ranking
            .get(usize::from(rank))
            .filter(|_| ranked_block == block)?
            .1;
        self.scratch.cached_intra = None;
        Some(luma)
    }

    /// The luma transform type of key-frame intra block `block` predicted
    /// with `luma`: alternative `choice` of [`intra_luma_types`] (0 its own
    /// choice, `av1.keyframe_mode_tx_type`). `DCT_DCT` outside key frames.
    /// With `av1.keyframe_tx_type_search` the alternatives are ranked by
    /// estimated cost ([`Self::rank_key_tx_types`]), so choice 0 is the
    /// estimate's best.
    fn key_luma_tx_type(
        &mut self,
        block: &Block,
        luma: LumaIntra,
        choice: u8,
        source: &Picture,
        recon: &mut Picture,
    ) -> Av1TxType {
        if self.kind != FrameKind::Key {
            return Av1TxType::DctDct;
        }
        let tx =
            TxSize::new(block.log2_width, block.log2_height).expect("supported transform size");
        let mode_default = self.params.keyframe_mode_tx_type >= 0.5;
        let mut types = intra_luma_types(tx, luma.mode.symbol(), mode_default);
        // The estimate is written for square transforms.
        if types.len() > 1 && tx.is_square() && self.params.keyframe_tx_type_search >= 0.5 {
            let ranked = match self.params.keyframe_tx_type_ranked.round() as usize {
                0 => types.len(),
                limit => limit.min(types.len()),
            };
            types = match self.scratch.key_tx_ranking {
                Some((b, l, ranking)) if b == *block && l == luma => ranking,
                _ => {
                    let mut ranking =
                        self.rank_key_tx_types(block, luma, &types[..ranked], source, recon);
                    for &kind in &types[ranked..] {
                        ranking.push(kind);
                    }
                    ranking
                }
            };
            self.scratch.key_tx_ranking = Some((*block, luma, types));
        }
        types[usize::from(choice).min(types.len() - 1)]
    }

    /// `types` for the luma of key-frame block `block` predicted with
    /// `luma`, cheapest first by an estimate in the transform domain (as
    /// libaom's and SVT-AV1's intra transform-type searches price them,
    /// without reconstructing): each type's forward transform, quantised
    /// as coded, its coefficient bits with the block's real contexts, and
    /// the prediction error the dequantised coefficients leave
    /// ([`crate::transform::coefficient_gain`]). One prediction and a
    /// forward per type, against a whole leaf coding per type in the leaf
    /// search; none past the first where it quantises to nothing.
    fn rank_key_tx_types(
        &mut self,
        block: &Block,
        luma: LumaIntra,
        types: &[Av1TxType],
        source: &Picture,
        recon: &mut Picture,
    ) -> IntraLumaTypes {
        self.predict_plane(block, PlaneIndex::Y, &Prediction::Intra(luma), recon);
        let sse = self.luma_residual_of(block, source, recon);
        let mut costed = [(0.0, Av1TxType::DctDct); CODED_INTRA_TYPE_COUNT];
        for (i, &kind) in types.iter().enumerate() {
            let (cost, eob) = self.luma_residual_rd(block, luma, kind, sse);
            // The early exit: where the encoder's own choice quantises to
            // nothing, the residual is below the step and the other types
            // are not tried (they would code at best a few levels the
            // first type's λ judged not worth it).
            if eob == 0 && i == 0 {
                return types.iter().copied().collect();
            }
            costed[i] = (cost, kind);
        }
        let costed = &mut costed[..types.len()];
        // Stable: ties keep the encoder's order, its own choice first.
        costed.sort_by(|a, b| a.0.total_cmp(&b.0));
        costed.iter().map(|&(_, kind)| kind).collect()
    }

    /// Put the luma residual of key-frame block `block` (its prediction
    /// already in `recon`) into the scratch residual, row-major at the
    /// block's width; returns its energy.
    fn luma_residual_of(&mut self, block: &Block, source: &Picture, recon: &Picture) -> f64 {
        self.plane_residual_of(block, PlaneIndex::Y, source, recon)
    }

    /// [`Self::luma_residual_of`] for any plane of `block`, row-major at
    /// the plane block's width.
    fn plane_residual_of(
        &mut self,
        block: &Block,
        plane: PlaneIndex,
        source: &Picture,
        recon: &Picture,
    ) -> f64 {
        let shift = usize::from(plane != PlaneIndex::Y);
        let (x, y) = ((block.x >> shift) as isize, (block.y >> shift) as isize);
        let (width, height) = (block.width() >> shift, block.height() >> shift);
        let size = BlockSize::new(width, height).expect("an AV1 block size");
        let src = source
            .plane(plane)
            .region(x, y, width, height)
            .expect("blocks lie inside the picture");
        let pred = recon
            .plane(plane)
            .region(x, y, width, height)
            .expect("blocks lie inside the picture");
        self.dsp
            .residual(size, &src, &pred, &mut self.scratch.residual, width);
        f64::from(self.dsp.variance(size, &src, &pred).sse)
    }

    /// The transform-domain RD estimate of coding the scratch residual of
    /// key-frame intra block `block` (energy `sse`, predicted with `luma`)
    /// as one `kind` transform: forward, quantised as coded, its
    /// coefficient bits with the block's real contexts, and the error the
    /// dequantised coefficients leave ([`crate::transform::coefficient_gain`]),
    /// as libaom's and SVT-AV1's intra searches price them. Returns the cost
    /// and the end of block.
    fn luma_residual_rd(
        &mut self,
        block: &Block,
        luma: LumaIntra,
        kind: Av1TxType,
        sse: f64,
    ) -> (f64, usize) {
        self.plane_residual_rd(block, PlaneIndex::Y, luma.intra_dir(), kind, sse)
    }

    /// [`Self::luma_residual_rd`] for any plane of `block`: the scratch
    /// residual ([`Self::plane_residual_of`]) coded as one `kind`
    /// transform of the plane block, under the intra direction `dir`.
    fn plane_residual_rd(
        &mut self,
        block: &Block,
        plane: PlaneIndex,
        dir: usize,
        kind: Av1TxType,
        sse: f64,
    ) -> (f64, usize) {
        let shift = u8::from(plane != PlaneIndex::Y);
        let tx = TxSize::new(block.log2_width - shift, block.log2_height - shift)
            .expect("supported transform size");
        let width = block.width() >> shift;
        let coded_area = tx.coded_area();
        let plane_type = if plane == PlaneIndex::Y {
            PlaneType::Luma
        } else {
            PlaneType::Chroma
        };
        let p = plane as usize;
        let (above, left) = self.context_slices(p, Self::plane_units(block, p));
        let ctx = TxbContext::derive(plane_type, true, above, left);
        let quantizer = self.plane_quantizer(plane, tx);
        let lambda = f64::from(self.lambda());
        let scratch = &mut self.scratch;
        if scratch.original_coefficients.is_empty() {
            scratch.original_coefficients.resize(MAX_CODED_AREA, 0);
        }
        let policy = ForwardPolicy::default();
        let original = &mut scratch.original_coefficients[..coded_area];
        // The plane's own levels: an estimate made after luma is coded
        // (chroma's) must not overwrite the luma levels still to be written.
        let levels = &mut scratch.levels[p][..coded_area];
        forward_with(
            &self.dsp,
            policy,
            tx,
            kind,
            &scratch.residual,
            width,
            original,
        );
        let matrix = quantizer_matrix(self.frame_qm, plane, tx, kind, self.block_q_idx == 0);
        let nonzero =
            quantize_coded_from_qm(&self.dsp, policy, tx, original, &quantizer, matrix, levels);
        let eob = quantized_eob(&self.dsp, tx, levels, nonzero, policy);
        let syntax = TypeSyntax::Intra { dir, kind };
        let bits = self
            .cdfs
            .coeff
            .cost(tx, plane_type, syntax, ctx, levels, eob);
        let gain = if eob == 0 {
            0.0
        } else {
            let dequant = &mut scratch.dequant[..coded_area];
            dequantize_qm(&self.dsp, levels, &quantizer, matrix, dequant);
            crate::transform::coefficient_gain(&self.dsp, tx, original, dequant)
        };
        ((sse - gain).max(0.0) + lambda * f64::from(bits), eob)
    }

    /// The speed rungs' key-frame luma mode (`av1.keyframe_satd_modes`).
    /// Blocks above `av1.keyframe_rank_max_log2`, and those DC already
    /// predicts within `av1.keyframe_flat_gate` per sample, stay DC
    /// ([`nc_encoder::prediction_settles`]); otherwise `keyframe_satd_modes`' set and the
    /// allowed directions (with `av1.keyframe_directions` below eight, the
    /// likeliest by the source block's gradient orientation, as libaom prunes
    /// directional modes by a histogram of oriented gradients)
    /// (`av1.keyframe_directional`, `av1.keyframe_directions`) ranked by
    /// prediction SATD plus √λ · mode bits in the engine's
    /// [`shortlist_intra`], the best `av1.keyframe_model_candidates` of them
    /// again by modelled RD cost ([`Self::key_intra_model_cost`]); the best
    /// `av1.keyframe_intra_rd_candidates` are transform-costed, a single one
    /// is taken as it is. No coefficient walk unless more than one candidate
    /// is kept, against one per mode in [`Self::choose_key_intra_mode`]'s
    /// full search.
    fn choose_key_intra_by_satd(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
    ) -> LumaIntra {
        if f32::from(block.log2_size()) > self.params.keyframe_rank_max_log2.round() {
            return LumaIntra::DC;
        }
        let gate = FlatGate {
            sse_per_pixel: self.params.keyframe_flat_gate,
            size_scale: self.params.keyframe_flat_gate_size_scale,
        };
        if gate.is_on() {
            let dc_sse = self.intra_prediction_sse(block, source, recon, LumaIntra::DC);
            if gate.settles(dc_sse, block.size() * block.size(), block.log2_size()) {
                return LumaIntra::DC;
            }
        }
        // 1 is DC alone, 2 and 3 the engine's growing sets, 4 its core set.
        let set = if self.params.keyframe_satd_modes >= 3.5 {
            IntraModeSet::Core
        } else {
            IntraModeSet::from_param(self.params.keyframe_satd_modes - 1.0)
        };
        let directional = self.params.keyframe_directional >= 0.5;
        let pool: Vec<LumaIntra> = set
            .modes()
            .iter()
            .copied()
            .chain(self.key_directions(block, source, directional))
            .map(LumaIntra::plain)
            .collect();
        let keep = self.params.keyframe_intra_rd_candidates.round().max(1.0) as usize;
        let modelled = self.params.keyframe_model_candidates.round() as usize;
        let mut edges = crate::intra::CachedIntraEdges::default();
        let this = &*self;
        let by_satd = shortlist_intra(std::iter::empty(), pool, modelled.max(keep), |luma| {
            this.key_intra_satd_cost_cached(block, source, recon, luma, &mut edges)
        });
        let winners = if modelled > keep {
            shortlist_intra(std::iter::empty(), by_satd, keep, |luma| {
                self.key_intra_model_cost(block, source, recon, luma, &mut edges)
            })
        } else {
            by_satd
        };
        match winners.as_slice() {
            [only] => *only,
            _ => {
                self.rd_best_luma(
                    block,
                    source,
                    recon,
                    &winners,
                    &mut edges,
                    Self::key_mode_bits,
                )
                .1
            }
        }
    }

    /// The cheapest of `candidates` for the luma of intra `block` and its
    /// cost: each prediction costed by [`Self::residual_rd_cost`] plus λ ·
    /// its `mode_bits`. The winner's levels are cached for `code_plane`.
    fn rd_best_luma(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        candidates: &[LumaIntra],
        edges: &mut crate::intra::CachedIntraEdges,
        mode_bits: impl Fn(&Self, &Block, LumaIntra) -> f32,
    ) -> (f32, LumaIntra) {
        let lambda = self.lambda() * self.params.intra_rate_scale;
        let tx = TxSize::from_log2(block.log2_size()).expect("supported transform size");
        let mut best = (f32::INFINITY, LumaIntra::DC);
        for &luma in candidates {
            self.predict_square_luma_intra_cached(block, luma, recon, edges);
            let n = block.size();
            let size = BlockSize::new(n, n).expect("intra blocks are kernel sizes");
            let src = source
                .plane(PlaneIndex::Y)
                .region(block.x as isize, block.y as isize, n, n)
                .expect("block inside source");
            let pred = recon
                .plane(PlaneIndex::Y)
                .region(block.x as isize, block.y as isize, n, n)
                .expect("block inside reconstruction");
            self.dsp
                .residual(size, &src, &pred, &mut self.scratch.residual, n);
            let sse = u64::from(self.dsp.variance(size, &src, &pred).sse);
            let (coefficient_cost, nonzero) =
                self.residual_rd_cost(tx, PlaneIndex::Y, false, luma.intra_dir(), sse);
            let cost = coefficient_cost + lambda * mode_bits(self, block, luma);
            if cost < best.0 {
                best = (cost, luma);
                // `code_plane` reuses the winner's levels instead of
                // transforming and quantising the same residual again.
                let coded = tx.coded_size();
                let originals = self.trial_coefficients_reusable();
                let scratch = &mut self.scratch;
                scratch.intra_levels[..coded * coded]
                    .copy_from_slice(&scratch.levels[0][..coded * coded]);
                if originals {
                    scratch.intra_originals[..coded * coded]
                        .copy_from_slice(&scratch.original_coefficients[..coded * coded]);
                }
                scratch.cached_intra = Some(CachedIntraLevels {
                    block: *block,
                    mode: Some(luma),
                    nonzero,
                    originals,
                });
            }
        }
        best
    }

    /// The fuller key-frame set's extra candidates worth transform costing
    /// (SVT M8-M10 key frames): oblique directions
    /// (`av1.keyframe_directional`), angle deltas around the best direction
    /// (`av1.keyframe_angle_deltas`) and filter intra
    /// (`av1.keyframe_filter_intra`), ranked by prediction SATD plus
    /// √λ · mode bits (as AV2 ranks its full set), best
    /// `av1.keyframe_intra_rd_candidates` first. Candidates already in
    /// `base` are left out. Empty when every tool is off.
    fn key_intra_shortlist(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        base: &[IntraMode],
        edges: &mut crate::intra::CachedIntraEdges,
    ) -> Vec<LumaIntra> {
        let directional = self.params.keyframe_directional >= 0.5;
        let delta_search = AngleDeltaSearch::from_param(self.params.keyframe_angle_deltas);
        let filter = self.codes_filter_intra(block, IntraMode::Dc);
        if !directional && delta_search == AngleDeltaSearch::Off && !filter {
            return Vec::new();
        }
        let mut ranked: Vec<(f32, LumaIntra)> = Vec::new();
        let mut score = |this: &mut Self, luma: LumaIntra| {
            let cost = this.key_intra_satd_cost_cached(block, source, recon, luma, edges);
            ranked.push((cost, luma));
            cost
        };
        // The directions the search allows (the likeliest
        // `av1.keyframe_directions` by gradient orientation), nominal angles
        // first: the best of them anchors the delta search.
        let mut best_direction = (f32::INFINITY, IntraMode::Vertical);
        for mode in self.key_directions(block, source, directional) {
            let cost = score(self, LumaIntra::plain(mode));
            if cost < best_direction.0 {
                best_direction = (cost, mode);
            }
        }
        let (nominal_cost, direction) = best_direction;
        let mut try_delta = |this: &mut Self, angle_delta: i8| {
            score(
                this,
                LumaIntra {
                    angle_delta,
                    ..LumaIntra::plain(direction)
                },
            )
        };
        delta_search.run(nominal_cost, MAX_ANGLE_DELTA, |delta| {
            try_delta(self, delta)
        });
        if filter {
            for mode in FilterIntraMode::ALL {
                score(
                    self,
                    LumaIntra {
                        filter: Some(mode),
                        ..LumaIntra::DC
                    },
                );
            }
        }
        let in_base =
            |luma: &LumaIntra| *luma == LumaIntra::plain(luma.mode) && base.contains(&luma.mode);
        ranked.retain(|(_, luma)| !in_base(luma));
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        let keep = self.params.keyframe_intra_rd_candidates.round().max(1.0) as usize;
        ranked
            .into_iter()
            .take(keep)
            .map(|(_, luma)| luma)
            .collect()
    }

    /// The directional modes the key search predicts: vertical and
    /// horizontal, plus the oblique ones with `directional`; with
    /// `av1.keyframe_directions` below 8 only the likeliest that many of the
    /// eight by the source block's gradient orientation (the shared
    /// engine's [`directions_by_orientation`]).
    fn key_directions(&self, block: &Block, source: &Picture, directional: bool) -> Vec<IntraMode> {
        let allowed = |mode: &IntraMode| {
            directional || matches!(mode, IntraMode::Vertical | IntraMode::Horizontal)
        };
        let limit = self.params.keyframe_directions.round() as usize;
        let all_directions = IntraMode::OBLIQUE.len() + 2;
        if limit >= all_directions {
            return [IntraMode::Vertical, IntraMode::Horizontal]
                .into_iter()
                .chain(IntraMode::OBLIQUE)
                .filter(allowed)
                .collect();
        }
        let n = block.size();
        let src = source
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside source");
        directions_by_orientation(&src)
            .into_iter()
            .filter(allowed)
            .take(limit)
            .collect()
    }

    /// Prediction SATD of `luma` on the block plus √λ · its mode bits (the
    /// prediction is written into `recon`, which coding overwrites).
    fn key_intra_satd_cost_cached(
        &self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        luma: LumaIntra,
        edges: &mut crate::intra::CachedIntraEdges,
    ) -> f32 {
        let bit_cost = (self.lambda() * self.params.intra_rate_scale).sqrt();
        self.intra_prediction_satd_cached(block, source, recon, luma, edges)
            + bit_cost * self.key_mode_bits(block, luma)
    }

    /// Modelled RD cost of `luma` on the block: its residual transformed and
    /// quantised as coding would, the coefficient bits estimated from the
    /// levels ([`KEY_LEVEL_RATE`]) instead of walked, plus λ · its mode bits
    /// (the prediction is written into `recon`, which coding overwrites).
    fn key_intra_model_cost(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        luma: LumaIntra,
        edges: &mut crate::intra::CachedIntraEdges,
    ) -> f32 {
        self.predict_square_luma_intra_cached(block, luma, recon, edges);
        let n = block.size();
        let size = BlockSize::new(n, n).expect("intra blocks are kernel sizes");
        let src = source
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside source");
        let pred = recon
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside reconstruction");
        self.dsp
            .residual(size, &src, &pred, &mut self.scratch.residual, n);
        let sse = u64::from(self.dsp.variance(size, &src, &pred).sse);
        let tx = TxSize::from_log2(block.log2_size()).expect("supported transform size");
        let (residual, _) = self.residual_cost(
            tx,
            PlaneIndex::Y,
            false,
            luma.intra_dir(),
            sse,
            CoefficientRate::Modelled,
            None,
        );
        residual + self.lambda() * self.params.intra_rate_scale * self.key_mode_bits(block, luma)
    }

    /// Luma SSE of `luma`'s prediction of the block (the prediction is
    /// written into `recon`, which coding overwrites).
    fn intra_prediction_sse(
        &self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        luma: LumaIntra,
    ) -> u64 {
        self.measure_intra_prediction(block, source, recon, luma, |dsp, size, src, pred| {
            u64::from(dsp.variance(size, src, pred).sse)
        })
    }

    /// Prediction SATD of `luma` on the block using cached intra edges (the
    /// prediction is written into `recon`, which coding overwrites).
    fn intra_prediction_satd_cached(
        &self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        luma: LumaIntra,
        edges: &mut crate::intra::CachedIntraEdges,
    ) -> f32 {
        self.predict_square_luma_intra_cached(block, luma, recon, edges);
        let n = block.size();
        let size = BlockSize::new(n, n).expect("intra blocks are kernel sizes");
        let src = source
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside source");
        let pred = recon
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside reconstruction");
        self.dsp.satd(size, &src, &pred) as f32
    }

    /// Predict square luma intra `luma` for `block` into `recon`, reusing
    /// `edges` across all candidate modes evaluated on the same block.
    fn predict_square_luma_intra_cached(
        &self,
        block: &Block,
        luma: LumaIntra,
        recon: &mut Picture,
        edges: &mut crate::intra::CachedIntraEdges,
    ) {
        let (x, y, n) = (block.x, block.y, block.size());
        if luma == LumaIntra::DC {
            let value = dc_value(recon.plane(PlaneIndex::Y), x, y, n, y > 0, x > 0);
            recon
                .plane_mut(PlaneIndex::Y)
                .region_mut(x as isize, y as isize, n, n)
                .expect("blocks lie inside the picture")
                .fill(value);
            return;
        }
        let cached = edges.get(luma, recon.plane(PlaneIndex::Y), x, y, n);
        let mut dst = recon
            .plane_mut(PlaneIndex::Y)
            .region_mut(x as isize, y as isize, n, n)
            .expect("blocks lie inside the picture");
        luma.predict(&self.dsp, cached, &mut dst);
    }

    /// `measure` of the block's source luma against `luma`'s prediction,
    /// written into `recon` (which coding overwrites).
    fn measure_intra_prediction<R>(
        &self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        luma: LumaIntra,
        measure: impl FnOnce(&Dsp, BlockSize, &PlaneView<'_>, &PlaneView<'_>) -> R,
    ) -> R {
        self.predict_plane(block, PlaneIndex::Y, &Prediction::Intra(luma), recon);
        let n = block.size();
        let size = BlockSize::new(n, n).expect("intra blocks are kernel sizes");
        let src = source
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside source");
        let pred = recon
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside reconstruction");
        measure(&self.dsp, size, &src, &pred)
    }

    /// Key-frame luma mode bits: `y_mode`, its angle delta, `uv_mode` DC
    /// under it and the filter intra syntax.
    fn key_mode_bits(&self, block: &Block, luma: LumaIntra) -> f32 {
        let (above, left) = self.key_mode_context(block);
        self.cdfs.kf_y_mode[above][left].bits(luma.mode.symbol())
            + self.luma_mode_tail_bits(block, luma)
    }

    /// The bits that follow an intra block's `y_mode` in key and inter
    /// frames alike: `uv_mode` DC under it, the angle delta and the filter
    /// intra syntax.
    fn luma_mode_tail_bits(&self, block: &Block, luma: LumaIntra) -> f32 {
        let (cfl, _) = uv_mode_alphabet(block);
        let mut bits = self.cdfs.uv_mode[cfl][luma.mode.symbol()].bits(UV_DC_PRED);
        if let Some(ctx) = luma.mode.angle_context() {
            bits += self.cdfs.angle_delta[ctx].bits(luma.angle_delta_symbol());
        }
        if self.codes_filter_intra(block, luma.mode) {
            let ctx = filter_intra_size_context(block.log2_width, block.log2_height);
            bits += self.cdfs.filter_intra[ctx].bits(usize::from(luma.filter.is_some()));
            if let Some(filter) = luma.filter {
                bits += self.cdfs.filter_intra_mode.bits(filter.symbol());
            }
        }
        bits
    }

    /// How the frame header signals this frame's size (§5.9.5 – §5.9.7):
    /// the stream size, or under a coded-size switch its own size, copied
    /// from the reference when that has it (`found_ref`). Superres frames
    /// keep the stream's upscaled size; spatial SVC layers signal their own
    /// display size as `RenderWidth` × `RenderHeight`.
    fn frame_size_syntax(&self) -> FrameSizeSyntax {
        let size = (self.grids.width, self.grids.height);
        if let Some(sp) = &self.spatial {
            let stream = sp.config.full_size;
            let override_size = size != stream;
            let found_ref = override_size
                && self.kind == FrameKind::Inter
                && sp.slot_size[self.references.reference.slot] == Some((size, size));
            return FrameSizeSyntax {
                stream,
                render: size,
                override_size,
                found_ref,
            };
        }
        let override_size = self.superres.is_none() && size != self.stream_size;
        let found_ref = override_size
            && self.kind == FrameKind::Inter
            && self.held_reference().is_none_or(|held| held.size() == size);
        FrameSizeSyntax {
            stream: self.stream_size,
            render: self.stream_size,
            override_size,
            found_ref,
        }
    }

    /// The normative picture of this inter frame's active reference when the
    /// backend holds it (`reference_store.rs`): blocks then predict from it
    /// scaled instead of from the engine's reconstruction.
    #[inline]
    fn held_reference(&self) -> Option<&HeldReference> {
        if self.spatial.is_none() && !self.reference_held {
            return None;
        }
        self.held_reference_for_slot_slow(self.active_slot())
    }

    #[inline]
    fn held_reference_for_slot(&self, slot: usize) -> Option<&HeldReference> {
        if self.spatial.is_none() && !self.reference_held {
            return None;
        }
        self.held_reference_for_slot_slow(slot)
    }

    #[inline(never)]
    fn held_reference_for_slot_slow(&self, slot: usize) -> Option<&HeldReference> {
        if let Some(sp) = &self.spatial {
            if sp.current_layer.spatial_id == 0
                || self.kind != FrameKind::Inter
                || sp.slot_layer[slot] == Some(sp.current_layer.spatial_id)
            {
                return None;
            }
            return self.store.held(slot);
        }
        self.store.held(slot)
    }

    fn known_luma_stats(
        &self,
        block: &Block,
        prediction: &Prediction<'_>,
    ) -> Option<nc_dsp::Variance> {
        // The engine planned with the regular filter.
        if let Prediction::Inter {
            mv,
            filter: Av1Filter::Regular,
            ..
        } = prediction
            && let Some((cached, vector, stats)) = self.scratch.planned_luma
            && *block == cached
            && *mv == vector
            && !self.is_secondary()
            && self.held_reference().is_none()
        {
            return Some(stats);
        }
        self.cached_luma_stats(block, prediction)
    }

    /// Statistics for the exact cached prediction, if its key matches.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn cached_luma_stats(
        &self,
        block: &Block,
        prediction: &Prediction<'_>,
    ) -> Option<nc_dsp::Variance> {
        let Prediction::Inter { mv, filter, .. } = prediction else {
            return None;
        };
        // The engine ranked candidates on its proxy of a held reference.
        if self.held_reference().is_some() {
            return None;
        }
        let secondary_ref = self.is_secondary();
        self.scratch
            .cached_luma
            .filter(|cached| {
                cached.block == *block
                    && cached.mv == *mv
                    && cached.filter == inter::kernel(*filter)
                    && cached.secondary_ref == secondary_ref
            })
            .map(|cached| cached.stats)
    }

    /// Write the prediction, reusing exact luma pixels when available.
    fn predict_plane(
        &self,
        block: &Block,
        plane: PlaneIndex,
        prediction: &Prediction<'_>,
        recon: &mut Picture,
    ) {
        if let Prediction::Compound(compound) = prediction {
            let shift = usize::from(plane != PlaneIndex::Y);
            let (x, y) = (block.x >> shift, block.y >> shift);
            let n = 1usize << (block.log2_size() - shift as u8);
            self.predict_compound_plane(plane, (x, y, n, shift), compound, recon);
            return;
        }
        self.predict_single_plane(block, plane, prediction, recon);
    }

    /// [`Self::predict_plane`] for every prediction but compound.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn predict_single_plane(
        &self,
        block: &Block,
        plane: PlaneIndex,
        prediction: &Prediction<'_>,
        recon: &mut Picture,
    ) {
        let shift = usize::from(plane != PlaneIndex::Y);
        let (x, y) = (block.x >> shift, block.y >> shift);
        // The side of a square block (rectangles are intra: the any-shape
        // path below).
        let n = block.width() >> shift;
        if plane == PlaneIndex::Y && self.cached_luma_stats(block, prediction).is_some() {
            let cached = PlaneView::new(&self.scratch.luma_prediction[..n * n], n, n, n)
                .expect("cached prediction is tightly packed");
            let mut dst = recon
                .plane_mut(plane)
                .region_mut(x as isize, y as isize, n, n)
                .expect("block inside reconstruction");
            self.dsp.copy_plane(&cached, &mut dst);
            return;
        }
        match prediction {
            Prediction::Intra(luma) => {
                let luma = if plane == PlaneIndex::Y {
                    *luma
                } else {
                    self.scratch.uv_mode
                };
                if block.log2_width != block.log2_height {
                    // Rectangles take the any-shape path (`intra.rs`).
                    let size = (block.width() >> shift, block.height() >> shift);
                    let edges =
                        LumaIntra::subsampled_block_edges(recon.plane(plane), (x, y), size, shift);
                    let mut dst = recon
                        .plane_mut(plane)
                        .region_mut(x as isize, y as isize, size.0, size.1)
                        .expect("blocks lie inside the picture");
                    luma.predict_block(&self.dsp, &edges, &mut dst);
                } else if luma == LumaIntra::DC {
                    let value = dc_value(recon.plane(plane), x, y, n, y > 0, x > 0);
                    recon
                        .plane_mut(plane)
                        .region_mut(x as isize, y as isize, n, n)
                        .expect("blocks lie inside the picture")
                        .fill(value);
                } else {
                    let edges = luma.subsampled_edges(recon.plane(plane), (x, y), n, shift);
                    let mut dst = recon
                        .plane_mut(plane)
                        .region_mut(x as isize, y as isize, n, n)
                        .expect("blocks lie inside the picture");
                    luma.predict(&self.dsp, &edges, &mut dst);
                }
            }
            Prediction::ChromaFromLuma(cfl) => {
                assert_ne!(plane, PlaneIndex::Y);
                let (width, height) = (block.width() >> shift, block.height() >> shift);
                let mut dst = recon
                    .plane_mut(plane)
                    .region_mut(x as isize, y as isize, width, height)
                    .expect("block inside reconstruction");
                cfl.predict(plane as usize - 1, &mut dst);
            }
            Prediction::Inter {
                reference,
                mv,
                filter,
            } => {
                let mut dst = recon
                    .plane_mut(plane)
                    .region_mut(x as isize, y as isize, n, n)
                    .expect("blocks lie inside the picture");
                if let Some(held) = self.held_reference() {
                    let (reference, reference_size) = held.plane(plane);
                    inter::predict_scaled(
                        &self.dsp,
                        reference,
                        reference_size,
                        held.scale_sizes((self.grids.width, self.grids.height)),
                        (x, y),
                        n,
                        *mv,
                        shift == 1,
                        *filter,
                        &mut dst,
                    );
                    return;
                }
                inter::predict(
                    &self.dsp,
                    reference.plane(plane),
                    x,
                    y,
                    n,
                    *mv,
                    shift == 1,
                    *filter,
                    &mut dst,
                );
            }
            Prediction::Warped(warped) => self.predict_warped_plane(block, plane, warped, recon),
            Prediction::Compound(_) => unreachable!("dispatched by predict_plane"),
        }
    }

    /// Compound prediction of one plane of a block. Kept out of line: its two
    /// 8 KiB prediction buffers would otherwise be set up in every
    /// [`Self::predict_plane`] call, compound or not.
    #[inline(never)]
    fn predict_compound_plane(
        &self,
        plane: PlaneIndex,
        (x, y, n, shift): (usize, usize, usize, usize),
        compound: &CompoundPrediction<'_>,
        recon: &mut Picture,
    ) {
        let CompoundPrediction {
            primary,
            secondary,
            mvs,
        } = *compound;
        let mut comp0 = [0i16; MAX_BLOCK_AREA];
        let mut comp1 = [0i16; MAX_BLOCK_AREA];
        let area = n * n;
        let primary_slot = self.references.reference.slot;
        let secondary_slot = self
            .references
            .secondary
            .expect("compound prediction requires a secondary reference")
            .slot;
        for (ref_pic, slot, mv, buf) in [
            (primary, primary_slot, mvs[0], &mut comp0[..area]),
            (secondary, secondary_slot, mvs[1], &mut comp1[..area]),
        ] {
            if let Some(held) = self.held_reference_for_slot(slot) {
                let (plane_ref, ref_size) = held.plane(plane);
                inter::predict_scaled_compound(
                    &self.dsp,
                    plane_ref,
                    ref_size,
                    held.scale_sizes((self.grids.width, self.grids.height)),
                    (x, y),
                    n,
                    mv,
                    shift == 1,
                    buf,
                );
            } else {
                inter::predict_compound(
                    &self.dsp,
                    ref_pic.plane(plane),
                    x,
                    y,
                    n,
                    mv,
                    shift == 1,
                    buf,
                );
            }
        }
        let mut dst = recon
            .plane_mut(plane)
            .region_mut(x as isize, y as isize, n, n)
            .expect("blocks lie inside the picture");
        let size = BlockSize::new(n, n).expect("square AV1 block size");
        self.dsp
            .average_compound(size, (&comp0[..area], &comp1[..area]), n, &mut dst);
    }

    fn bypass_uv_residual(&self, luma: &PlaneResidual) -> bool {
        luma.transform_rd_rejected
            && self.params.transform_rd_skip_chroma >= 0.5
            && self.noise_sigma <= self.params.transform_rd_uv_max_noise_sigma
    }

    fn code_chroma(
        &mut self,
        block: &Block,
        prediction: &Prediction<'_>,
        source: &Picture,
        recon: &mut Picture,
        skip_residual: bool,
    ) -> [PlaneResidual; 2] {
        [PlaneIndex::U, PlaneIndex::V].map(|plane| {
            if skip_residual {
                self.predict_without_residual(block, plane, prediction, recon)
            } else {
                self.code_plane(block, plane, prediction, source, recon, None)
            }
        })
    }

    fn predict_without_residual(
        &self,
        block: &Block,
        plane: PlaneIndex,
        prediction: &Prediction<'_>,
        recon: &mut Picture,
    ) -> PlaneResidual {
        self.predict_plane(block, plane, prediction, recon);
        let shift = u8::from(plane != PlaneIndex::Y);
        let tx = TxSize::from_log2(block.log2_size() - shift).expect("supported transform size");
        PlaneResidual::uncoded(tx)
    }

    #[allow(clippy::too_many_lines)] // Keep the borrowed prediction/transform scratch pipeline together.
    fn code_plane(
        &mut self,
        block: &Block,
        plane: PlaneIndex,
        prediction: &Prediction<'_>,
        source: &Picture,
        recon: &mut Picture,
        prediction_sse: Option<u32>,
    ) -> PlaneResidual {
        let shift = usize::from(plane != PlaneIndex::Y);
        let (x, y) = (block.x >> shift, block.y >> shift);
        // One transform the size of the plane block: square, or (key
        // frames' `PARTITION_HORZ` / `VERT` halves) a 2:1 rectangle.
        let (width, height) = (block.width() >> shift, block.height() >> shift);
        let tx = TxSize::new(width.ilog2() as u8, height.ilog2() as u8)
            .expect("block sizes map to supported transforms");
        let coded_area = tx.coded_area();
        let size = BlockSize::new(width, height).expect("AV1 block size");
        let kind = self.intra_tx_type(plane, prediction, tx);
        // The low-frequency forward approximates the square DCT only.
        let policy = if kind == Av1TxType::DctDct && tx.is_square() {
            self.forward_policy(true)
        } else {
            ForwardPolicy::default()
        };

        // Prediction goes straight into the reconstruction; the residual is
        // added on top of it.
        if prediction_sse.is_none() {
            self.predict_plane(block, plane, prediction, recon);
        }
        let mut dst = recon
            .plane_mut(plane)
            .region_mut(x as isize, y as isize, width, height)
            .expect("blocks lie inside the picture");
        let src = source
            .plane(plane)
            .region(x as isize, y as isize, width, height)
            .expect("blocks lie inside the picture");
        let max_mv = self.params.residual_rd_max_mv as i32;
        // Planned past qindex 255 (`FramePlan::lambda_scale`) every inter
        // luma residual is RD-checked at the scaled λ: the vector limit
        // keeps the check off moving blocks where it costs quality at the
        // coded λ, but past the cap the residual must pay for itself.
        let headroom = self.lambda_scale > 1.0;
        let needs_distortion = plane == PlaneIndex::Y
            && match prediction {
                Prediction::Inter { mv, .. } | Prediction::Warped(WarpedPrediction { mv, .. }) => {
                    headroom
                        || (i32::from(mv.row).abs() <= max_mv && i32::from(mv.col).abs() <= max_mv)
                }
                Prediction::Compound(CompoundPrediction { mvs, .. }) => {
                    headroom
                        || mvs.iter().all(|mv| {
                            i32::from(mv.row).abs() <= max_mv && i32::from(mv.col).abs() <= max_mv
                        })
                }
                _ => false,
            };
        let uncoded = PlaneResidual::uncoded(tx);
        let inter = matches!(
            prediction,
            Prediction::Inter { .. } | Prediction::Compound(_) | Prediction::Warped(_)
        );
        // Full SSE preserves mean residual energy; variance is unsafe here.
        let mut pre_tx_sse = prediction_sse;
        if plane == PlaneIndex::Y
            && self.pre_tx_skip_enabled()
            && let Prediction::Inter { mv, .. } = prediction
        {
            let sse = pre_tx_sse
                .or_else(|| self.known_luma_stats(block, prediction).map(|s| s.sse))
                .unwrap_or_else(|| self.dsp.variance(size, &src, &dst.as_view()).sse);
            pre_tx_sse = Some(sse);
            if self.skip_luma_before_transform(block, *mv, sse, &src, &dst.as_view()) {
                return uncoded;
            }
        }
        // SVT light-PD1 shortcut for inter chroma (`mds3` module docs),
        // decided from the samples before quantizer/trellis setup or residual.
        if inter
            && plane != PlaneIndex::Y
            && mds3::skip_chroma_residual(
                &self.dsp,
                &src,
                &dst.as_view(),
                width,
                self.chroma_skip_sad_num,
            )
            && (self.params.chroma_skip_zero_scale <= 0.0
                || !width.is_multiple_of(ZERO_TEST_MIN_SIDE)
                || residual_quantises_to_zero(
                    &self.dsp,
                    width,
                    &src,
                    &dst.as_view(),
                    floored_zero_limits(
                        self.zero_limits(plane),
                        width,
                        self.params.chroma_skip_min_error,
                    ),
                    self.params.chroma_skip_zero_scale,
                ))
        {
            return uncoded;
        }
        let transform_rd_context =
            (needs_distortion && self.params.transform_rd_skip >= 0.5).then(|| {
                let span = Self::plane_units(block, 0);
                let (above, left) = self.context_slices(0, span);
                TxbContext::derive(PlaneType::Luma, true, above, left)
            });
        let transform_rd_lambda = transform_rd_context.map(|_| self.lambda());
        let quantizer = self.plane_quantizer(plane, tx);
        let trellis = self.trellis_block(block, plane, prediction, true);
        // The rate trim is a square-transform tool.
        let rd_trim = self
            .rd_trim_for(plane, prediction)
            .filter(|_| tx.is_square());
        let planned_min_level = if headroom {
            self.planned_min_level(plane)
        } else {
            0
        };
        let scratch = &mut self.scratch;
        let levels = &mut scratch.levels[plane as usize][..coded_area];
        let cached = match (plane, prediction) {
            // The mode search's levels are its DCT's.
            (PlaneIndex::Y, Prediction::Intra(mode)) => scratch
                .cached_intra
                .take()
                .filter(|c| c.block == *block && c.mode == Some(*mode))
                .filter(|_| kind == Av1TxType::DctDct),
            // The transform-RD check needs the unquantised coefficients,
            // which the cache does not keep.
            (
                PlaneIndex::Y,
                Prediction::Inter { .. } | Prediction::Compound(_) | Prediction::Warped(_),
            ) if transform_rd_context.is_none() => scratch
                .cached_intra
                .take()
                .filter(|c| c.block == *block && c.mode.is_none()),
            _ => None,
        };
        // The trellis needs the unquantised coefficients too.
        let cached = cached.filter(|c| c.originals || trellis.is_none());
        // The rate-aware trimming needs them as well; a cached block without
        // them keeps its levels untrimmed rather than being transformed again.
        let trim_originals = match &cached {
            Some(c) => c.originals.then_some(true),
            None => Some(false),
        };
        let matrix = quantizer_matrix(self.frame_qm, plane, tx, kind, self.block_q_idx == 0);
        let quantized = if let Some(cached) = cached {
            if let Some(t) = trellis {
                // The trial's coefficients (a fresh transform: same
                // residual and forward policy), quantised by the trellis.
                QuantizedBlock::EndOfBlock(trellis_quantize(
                    &self.dsp,
                    (&mut self.cdfs.coeff, &self.grids.contexts),
                    &mut scratch.trellis,
                    t,
                    tx,
                    policy,
                    &quantizer,
                    matrix,
                    &scratch.intra_originals[..coded_area],
                    levels,
                ))
            } else {
                levels.copy_from_slice(&scratch.intra_levels[..coded_area]);
                QuantizedBlock::Count(cached.nonzero)
            }
        } else {
            self.dsp
                .residual(size, &src, &dst.as_view(), &mut scratch.residual, width);
            if transform_rd_context.is_some() || trellis.is_some() || rd_trim.is_some() {
                // The RD paths keep the unquantised coefficients: transform
                // into them and quantise out of place (no copy).
                if scratch.original_coefficients.is_empty() {
                    scratch.original_coefficients.resize(MAX_CODED_AREA, 0);
                }
                let original = &mut scratch.original_coefficients[..coded_area];
                forward_with(
                    &self.dsp,
                    policy,
                    tx,
                    kind,
                    &scratch.residual,
                    width,
                    original,
                );
                match trellis {
                    Some(t) => QuantizedBlock::EndOfBlock(trellis_quantize(
                        &self.dsp,
                        (&mut self.cdfs.coeff, &self.grids.contexts),
                        &mut scratch.trellis,
                        t,
                        tx,
                        policy,
                        &quantizer,
                        matrix,
                        original,
                        levels,
                    )),
                    None => QuantizedBlock::Count(quantize_coded_from_qm(
                        &self.dsp, policy, tx, original, &quantizer, matrix, levels,
                    )),
                }
            } else {
                forward_with(
                    &self.dsp,
                    policy,
                    tx,
                    kind,
                    &scratch.residual,
                    width,
                    levels,
                );
                // Quantization already counts every nonzero level. Avoid
                // walking the diagonal scan again for all-zero and DC-only
                // blocks.
                QuantizedBlock::Count(quantize_coded_qm(
                    &self.dsp, policy, tx, levels, &quantizer, matrix,
                ))
            }
        };
        let mut eob = if headroom {
            let kept = nc_encoder::apply_planned_dead_zone(levels, planned_min_level) as u32;
            quantized_eob(&self.dsp, tx, levels, kept, policy)
        } else {
            match quantized {
                QuantizedBlock::Count(nonzero) => {
                    quantized_eob(&self.dsp, tx, levels, nonzero, policy)
                }
                QuantizedBlock::EndOfBlock(eob) => eob,
            }
        };
        if eob == 0 {
            return uncoded;
        }
        if inter && eob > 0 {
            eob = mds3::shave_trailing_ones(
                coefficient_scan(tx),
                levels,
                eob,
                self.shave_min_zero_run,
            );
        }
        if let Some((trim, lambda)) = rd_trim
            && let Some(from_cache) = trim_originals
            && eob > 0
        {
            let originals = if from_cache {
                &scratch.intra_originals[..coded_area]
            } else {
                &scratch.original_coefficients[..coded_area]
            };
            eob = crate::coeff::trellis::rate_trim(
                &trim, lambda, tx, &quantizer, matrix, originals, levels, eob,
            );
        }
        if eob == 0 {
            return uncoded;
        }
        // Isolated legal-rate probes: AV1 P −1.2%, key −2.4% instructions;
        // bitstream parity is unchanged (zero BD-rate effect).
        // Quantisation does not change the prediction. Delay its SSE until
        // we know this is a coded inter-luma residual whose RD decision uses
        // it; chroma, key frames and larger vectors never consume these stats.
        // The pre-transform gate already measured this exact prediction.
        // Forward transform and quantisation only modify coefficient scratch.
        let sse_predicted = needs_distortion.then(|| {
            pre_tx_sse
                .or_else(|| self.known_luma_stats(block, prediction).map(|s| s.sse))
                .unwrap_or_else(|| self.dsp.variance(size, &src, &dst.as_view()).sse)
        });
        let scratch = &mut self.scratch;
        let levels = &mut scratch.levels[plane as usize][..coded_area];
        let dequant = &mut scratch.dequant[..coded_area];
        // The DCT's inverses read only the EOB's extent (its DC alone at
        // eob 1); the other types' inverse reads the whole coded block.
        let dequant_area = if kind != Av1TxType::DctDct || !tx.is_square() {
            coded_area
        } else if eob == 1 {
            1
        } else {
            dequantized_extent(tx, eob)
        };
        dequantize_qm(
            &self.dsp,
            &levels[..dequant_area],
            &quantizer,
            matrix,
            &mut dequant[..dequant_area],
        );
        let mut cached_coefficient_bits = None;
        // Approximate spatial gain avoids inverse/reconstruction work for weak
        // residuals. Mode2, gain1.25, UV sigma1 and maxMV8 measured native CPU
        // -12.87%/-9.76% (bodycam/crowd), with full21 TRAIN PSNR/VMAF-v1 BD
        // +2.16%/-0.52%. Useful residuals can be lost, especially on noisy input;
        // docs/handoff/overnight.md records the tradeoffs. Disabled by default.
        if let Some(ctx) = transform_rd_context {
            let lambda = transform_rd_lambda.expect("enabled luma RD caches lambda");
            let predicted = f64::from(sse_predicted.expect("enabled luma RD needs prediction SSE"));
            let gain = crate::transform::coefficient_gain(
                &self.dsp,
                tx,
                &scratch.original_coefficients[..dequant_area],
                &dequant[..dequant_area],
            ) * f64::from(self.params.transform_rd_gain_scale);
            let estimated_coded = (predicted - gain).max(0.0);
            let bits = if self.params.transform_rd_skip >= 1.5 {
                // Pinned SVT product_coding_loop.c:5530, coeff_rate_est_lvl0.
                self.cdfs.coeff.eob_linear_bits(tx, ctx, eob)
            } else {
                self.cdfs
                    .coeff
                    .cost(tx, PlaneType::Luma, TypeSyntax::Inter, ctx, levels, eob)
                    - self.cdfs.coeff.uncoded_bits(tx, ctx)
            };
            if self.params.transform_rd_skip < 1.5 {
                cached_coefficient_bits = Some(bits);
            }
            let pct = if !self.first_key_refine
                && (predicted as f32)
                    < self.params.skip_bias_energy * lambda * (width * height) as f32
            {
                self.params.skip_bias_pct
            } else {
                100.0
            };
            let coded_cost =
                estimated_coded + f64::from(lambda * bits * self.params.transform_rd_rate_scale);
            if f64::from(pct) * predicted < 100.0 * coded_cost {
                // Prediction remains untouched: no inverse or re-predict.
                return PlaneResidual {
                    transform_rd_rejected: true,
                    ..uncoded
                };
            }
        }
        if eob == 1 && kind == Av1TxType::DctDct && tx.is_square() {
            inverse_dct_dc_add(&self.dsp, tx, dequant[0], &mut dst);
        } else {
            inverse_add(&self.dsp, tx, kind, dequant, eob, &mut dst);
        }
        let distortion = sse_predicted.map(|sse_predicted| ResidualDistortion {
            sse_predicted,
            sse_coded: self.dsp.variance(size, &src, &dst.as_view()).sse,
            coefficient_bits: cached_coefficient_bits,
        });
        PlaneResidual {
            kind,
            eob,
            distortion,
            ..uncoded
        }
    }

    /// Pinned SVT `lpd1_should_perform_tx` score with configurable controls.
    /// Rate units here are bits, not SVT's 1/512 bits. The current encoder's
    /// lambda and syntax CDFs supply the rate-distortion units.
    /// The light-PD1 pre-transform luma skip runs this frame.
    fn pre_tx_skip_enabled(&self) -> bool {
        !self.first_key_refine
            && self.params.pre_tx_skip > 0.0
            && self.params.pre_tx_skip_score > 0.0
    }

    fn skip_luma_before_transform(
        &self,
        block: &Block,
        mv: Av1Mv,
        sse: u32,
        src: &PlaneView<'_>,
        pred: &PlaneView<'_>,
    ) -> bool {
        let area = (block.size() * block.size()) as f32;
        let (above, left) = self.neighbours(block);
        let energy =
            100.0 * (sse as f32) < self.params.pre_tx_skip_energy * area * self.block_q_idx as f32;
        let neighbours = above.zip(left).map(|(above, left)| {
            (
                above.skip && left.skip,
                above.mode == BlockMode::Nearest && left.mode == BlockMode::Nearest,
            )
        });
        let rd = || {
            if self.params.pre_tx_skip_model >= 0.5 {
                residual_quantises_to_zero(
                    &self.dsp,
                    block.size(),
                    src,
                    pred,
                    self.zero_limits(PlaneIndex::Y),
                    self.params.pre_tx_texture_scale,
                )
            } else if self.params.pre_tx_skip_rd > 0.0 {
                let mode_bits = self.mode_bits(block, &PredictionMode::Inter(to_engine_mv(mv)));
                let skip_cdf = &self.cdfs.skip[skip_context(above, left)];
                let skip_cost = sse as f32 + self.lambda() * (mode_bits + skip_cdf.bits(1));
                let reference_cost =
                    area + self.lambda() * (mode_bits + skip_cdf.bits(0) + 6000.0 / 512.0);
                100.0 * skip_cost < self.params.pre_tx_skip_rd * reference_cost
            } else {
                false
            }
        };
        nc_encoder::pre_tx_skips(
            energy,
            neighbours,
            rd,
            nc_encoder::QuantizerBand::from_av1_qindex(self.block_q_idx),
            self.params.pre_tx_luma_dominant > 0.0,
            self.params.pre_tx_skip_score,
        )
    }

    /// The trellis inputs of the transform block covering `block` in
    /// `plane`, or `None` while `quant.trellis` is off. `fills_block` is
    /// false for the leaves of a luma transform tree: their `all_zero`
    /// context then reads the neighbour contexts as they stand, before the
    /// earlier leaves of the same tree have written theirs (an
    /// approximation of the coded-block flag's price only).
    /// The rate-aware trimming of a transform block of `plane` and its λ:
    /// luma while the trellis is off (`quant.rd_trim`), inter chroma while
    /// no chroma trellis prices it (`quant.rd_trim_chroma`). Chroma's λ is
    /// divided by what its squared error is worth against luma's under
    /// PSNR-YUV at the last frame's plane errors
    /// (`nc_encoder::adaptive_error_weight`): at the ladder's rates chroma
    /// is far cleaner than luma and each unit of its error is worth several
    /// of luma's, at fine quantisers the two approach each other.
    fn rd_trim_for(
        &self,
        plane: PlaneIndex,
        prediction: &Prediction<'_>,
    ) -> Option<(nc_encoder::RateTrim, f64)> {
        let key = self.kind == FrameKind::Key;
        let lambda = f64::from(self.lambda());
        if plane == PlaneIndex::Y {
            let trim = self
                .rd_trim
                .filter(|t| self.trellis.is_none() && t.covers(key))?;
            return Some((trim, lambda));
        }
        let inter = matches!(
            prediction,
            Prediction::Inter { .. } | Prediction::Compound(_) | Prediction::Warped(_)
        );
        let chroma_trellis = self.trellis.is_some_and(|t| t.chroma_scale.is_some());
        let trim = self
            .chroma_trim
            .filter(|t| inter && !chroma_trellis && t.covers(key))?;
        let ratio = self.grids.chroma_error_ratio?;
        let weight = nc_encoder::adaptive_error_weight(nc_encoder::PSNR_YUV_CHROMA_GAIN, ratio);
        Some((trim, lambda / weight))
    }

    /// The transform type of `plane`'s transform `tx` of the block being
    /// coded with `prediction`: intra luma's chosen type
    /// (`scratch.luma_tx_type`), intra chroma's the one its mode implies
    /// ([`chroma_tx_type`]: `DCT_DCT` under DC and `CfL`), `DCT_DCT` inter.
    fn intra_tx_type(
        &self,
        plane: PlaneIndex,
        prediction: &Prediction<'_>,
        tx: TxSize,
    ) -> Av1TxType {
        match (plane, prediction) {
            (PlaneIndex::Y, Prediction::Intra(_)) => self.scratch.luma_tx_type,
            (_, Prediction::Intra(_)) => chroma_tx_type(tx, self.scratch.uv_mode.mode.symbol()),
            _ => Av1TxType::DctDct,
        }
    }

    fn trellis_block(
        &self,
        block: &Block,
        plane: PlaneIndex,
        prediction: &Prediction<'_>,
        fills_block: bool,
    ) -> Option<TrellisBlock> {
        let settings = self
            .trellis
            .filter(|t| t.covers(self.kind == FrameKind::Key))?;
        let p = plane as usize;
        let plane_type = if plane == PlaneIndex::Y {
            PlaneType::Luma
        } else {
            PlaneType::Chroma
        };
        let span = Self::plane_units(block, p);
        // λ is per squared luma step; chroma is quantised at its own
        // (delta-q) step, and keeps the quality that step buys only if its
        // λ scales with it (as x264 and HM scale chroma λ by the chroma QP
        // offset). At the luma λ the trellis crushed chroma: crowd 30
        // frames lost 2.9 dB U PSNR for 0.45 dB Y.
        let plane_scale = match plane_type {
            PlaneType::Luma => 1.0,
            PlaneType::Chroma => {
                let step_ratio = self.chroma_steps.ac as f32 / self.steps.ac as f32;
                settings.chroma_scale? * step_ratio * step_ratio
            }
        };
        Some(TrellisBlock {
            lambda: self.lambda()
                * settings.lambda_scale_for(self.kind == FrameKind::Key)
                * plane_scale,
            max_states: settings.states_for(self.kind == FrameKind::Key),
            csf_tilt: settings.csf_tilt,
            plane: plane_type,
            syntax: match prediction {
                Prediction::Intra(luma) => TypeSyntax::Intra {
                    dir: luma.intra_dir(),
                    kind: {
                        let shift = u8::from(plane != PlaneIndex::Y);
                        let tx = TxSize::new(block.log2_width - shift, block.log2_height - shift)
                            .expect("supported transform size");
                        self.intra_tx_type(plane, prediction, tx)
                    },
                },
                _ => TypeSyntax::Inter,
            },
            context: (p, span, fills_block),
        })
    }

    /// The frame kind's registered luma and chroma rounding offsets.
    /// Whether this frame's symbols adapt their CDFs (`av1.cdf_update`).
    fn adapts_cdfs(&self) -> bool {
        self.params.cdf_update >= 0.5
    }

    fn set_rounding(&mut self) {
        let (luma, chroma) = match self.kind {
            FrameKind::Key => (
                self.params.keyframe_rounding_q7,
                self.params.keyframe_rounding_q7,
            ),
            FrameKind::Inter => (
                self.params.inter_rounding_q7,
                self.params.inter_chroma_rounding_q7,
            ),
        };
        self.rounding_q7 = luma.round() as i32;
        self.chroma_rounding_q7 = chroma.round() as i32;
    }

    /// The quantiser of `plane` for transform size `tx` in this frame.
    fn plane_quantizer(&self, plane: PlaneIndex, tx: TxSize) -> Av1Quantizer {
        if plane == PlaneIndex::Y {
            self.steps.quantizer(tx, self.rounding_q7)
        } else {
            self.chroma_steps.quantizer(tx, self.chroma_rounding_q7)
        }
    }

    /// The smallest level that survives quantisation at the planned step
    /// past qindex 255 (√ of [`FramePlan::lambda_scale`] times the coded
    /// one): a coefficient needs `(1 − rounding) · planned step`, i.e.
    /// `(1 − rounding) · √scale` coded steps.
    fn planned_min_level(&self, plane: PlaneIndex) -> i32 {
        let rounding = if plane == PlaneIndex::Y {
            self.rounding_q7
        } else {
            self.chroma_rounding_q7
        };
        nc_encoder::planned_min_level(
            1.0 - rounding as f32 / ROUNDING_Q7_ONE,
            self.lambda_scale.sqrt(),
        )
    }

    /// The largest orthonormal coefficients of `plane` that quantise to
    /// zero: AV1 transforms scale orthonormal coefficients by 8 (with
    /// `dqDenom` folded into the step), and a level is zero below
    /// `(1 − rounding) · step`. Past qindex 255 the limits follow the
    /// planned step (√ of [`FramePlan::lambda_scale`] times the coded one).
    fn zero_limits(&self, plane: PlaneIndex) -> ZeroLimits {
        let (steps, rounding) = if plane == PlaneIndex::Y {
            (&self.steps, self.rounding_q7)
        } else {
            (&self.chroma_steps, self.chroma_rounding_q7)
        };
        let keep = (1.0 - rounding as f32 / ROUNDING_Q7_ONE) * self.lambda_scale.sqrt();
        let limit = |step: i32| keep * step as f32 / AC_Q_PER_SAMPLE_STEP;
        ZeroLimits {
            dc: limit(steps.dc),
            ac: limit(steps.ac),
        }
    }

    /// Rate–distortion check of a coded inter luma residual: if its
    /// coefficients cost more (λ · bits, priced with the current CDFs) than
    /// the squared error they remove, they are not coded and the luma
    /// reconstruction goes back to the prediction. On blocks whose
    /// prediction error is already tiny (below `skip_bias_energy` · λ per
    /// sample) the test is biased towards skipping as SVT's
    /// `lpd1_blk_skip_luma_rd` is: drop if `pct · D_skip < 100 · (D_coded +
    /// λ·R)`. Coding such residuals often makes the picture *worse*: their
    /// sub-unit mean corrections round to scattered ±1 samples.
    ///
    /// Restricted to near-static blocks (`residual_rd_max_mv`) and to luma.
    /// Quick clips, 10 s IP, PSNR-YUV BD vs svtav1-m12 (fast check):
    /// - the plain check: static −36 points, bodycam −120, low-light 0,
    ///   dashcam +4, crowd +6 (without the vector limit dashcam lost 10
    ///   points; with chroma included every clip got worse);
    /// - the bias at 60% below λ/16: static −11, bodycam −15, crowd +3.7,
    ///   dashcam +1.2, low-light −0.5 (mean −4.3). Unconditional 75% gave
    ///   static −36 but low-light +29 and crowd +12.
    fn drop_unprofitable_luma_residual(
        &mut self,
        block: &Block,
        prediction: &Prediction<'_>,
        luma: &mut PlaneResidual,
        recon: &mut Picture,
    ) {
        let Some(distortion) = luma.distortion.as_ref() else {
            return;
        };
        let tx = luma.tx;
        let span = Self::plane_units(block, 0);
        let (above_ctx, left_ctx) = self.context_slices(0, span);
        let ctx = TxbContext::derive(PlaneType::Luma, true, above_ctx, left_ctx);
        let levels = &self.scratch.levels[0][..tx.coded_area()];
        let coefficient_bits = distortion.coefficient_bits.unwrap_or_else(|| {
            if self.params.coeff_rate_linear >= 0.5 {
                self.cdfs.coeff.eob_linear_bits(tx, ctx, luma.eob)
            } else {
                self.cdfs.coeff.cost(
                    tx,
                    PlaneType::Luma,
                    TypeSyntax::Inter,
                    ctx,
                    levels,
                    luma.eob,
                ) - self.cdfs.coeff.uncoded_bits(tx, ctx)
            }
        });
        let lambda = self.lambda();
        let area = (block.size() * block.size()) as f32;
        let skip_distortion = distortion.sse_predicted as f32;
        let pct = if skip_distortion < self.params.skip_bias_energy * lambda * area {
            self.params.skip_bias_pct
        } else {
            100.0
        };
        let coded_cost = distortion.sse_coded as f32 + lambda * coefficient_bits;
        if pct * skip_distortion < 100.0 * coded_cost {
            // The reconstruction holds prediction + residual: predict again.
            self.predict_plane(block, PlaneIndex::Y, prediction, recon);
            luma.eob = 0;
            luma.distortion = None;
        }
    }

    /// Key-frame luma mode, directional angle delta and chroma mode, followed
    /// by `CfL` slopes when selected (AV1 §5.11.7 `intra_frame_mode_info`).
    fn write_key_frame_intra_modes(
        &mut self,
        block: &Block,
        mode: LumaIntra,
        cfl: Option<&ChromaFromLuma>,
    ) {
        let (above, left) = self.key_mode_context(block);
        self.writer.write_symbol(
            mode.mode.symbol(),
            &mut self.cdfs.kf_y_mode[above][left],
            INTRA_MODES,
        );
        self.write_angle_and_uv_modes(block, mode, cfl);
    }

    /// `y_mode` and the chroma mode of an intra block in an inter frame
    /// (AV1 §5.11.22 `intra_block_mode_info`). The encoder's own choice is DC
    /// for both.
    fn write_intra_modes(&mut self, block: &Block, mode: LumaIntra, cfl: Option<&ChromaFromLuma>) {
        self.writer.write_symbol(
            mode.mode.symbol(),
            &mut self.cdfs.y_mode[size_group(block)],
            INTRA_MODES,
        );
        self.write_angle_and_uv_modes(block, mode, cfl);
    }

    /// `angle_delta_y` for directional luma modes, `uv_mode` (the block's
    /// chroma mode with its angle delta, or `CfL` with its slopes), then
    /// filter intra where the sequence enables it (AV1 §5.11.7: palette is
    /// off, so `filter_intra_mode_info` follows the chroma syntax).
    fn write_angle_and_uv_modes(
        &mut self,
        block: &Block,
        luma: LumaIntra,
        cfl: Option<&ChromaFromLuma>,
    ) {
        if let Some(ctx) = luma.mode.angle_context() {
            self.writer.write_symbol(
                luma.angle_delta_symbol(),
                &mut self.cdfs.angle_delta[ctx],
                ANGLE_DELTA_SYMBOLS,
            );
        }
        let (allowed, nsyms) = uv_mode_alphabet(block);
        let uv = self.scratch.uv_mode;
        self.writer.write_symbol(
            if cfl.is_some() {
                UV_CFL_PRED
            } else {
                uv.mode.symbol()
            },
            &mut self.cdfs.uv_mode[allowed][luma.mode.symbol()],
            nsyms,
        );
        if let Some(ctx) = uv.mode.angle_context().filter(|_| cfl.is_none()) {
            self.writer.write_symbol(
                uv.angle_delta_symbol(),
                &mut self.cdfs.angle_delta[ctx],
                ANGLE_DELTA_SYMBOLS,
            );
        }
        if let Some(cfl) = cfl {
            self.writer
                .write_symbol(cfl.joint_sign(), &mut self.cdfs.cfl_sign, 8);
            for (p, &alpha) in cfl.alpha.iter().enumerate() {
                if alpha != 0 {
                    self.writer.write_symbol(
                        usize::from(alpha.unsigned_abs() - 1),
                        &mut self.cdfs.cfl_alpha[cfl.alpha_context(p)],
                        16,
                    );
                }
            }
        }
        if self.codes_filter_intra(block, luma.mode) {
            let ctx = filter_intra_size_context(block.log2_width, block.log2_height);
            self.writer
                .write_bool(luma.filter.is_some(), &mut self.cdfs.filter_intra[ctx]);
            if let Some(filter) = luma.filter {
                self.writer.write_symbol(
                    filter.symbol(),
                    &mut self.cdfs.filter_intra_mode,
                    FILTER_INTRA_MODES,
                );
            }
        }
    }

    /// The sequence enables filter intra (`av1.keyframe_filter_intra`).
    fn filter_intra_enabled(&self) -> bool {
        self.params.keyframe_filter_intra >= 0.5
    }

    /// Whether an intra block with luma `mode` codes `use_filter_intra`.
    fn codes_filter_intra(&self, block: &Block, mode: IntraMode) -> bool {
        self.filter_intra_enabled()
            && mode == IntraMode::Dc
            && filter_intra_allowed(block.log2_width, block.log2_height)
    }

    /// `LAST_FRAME` (`secondary_ref = false`) or `LAST2_FRAME`
    /// (`secondary_ref = true`) as a single reference (AV1 §5.11.25
    /// `read_ref_frames`: `single_ref_p1 = 0`, `single_ref_p3 = 0`,
    /// `single_ref_p4 = secondary_ref`).
    fn write_ref_frame(
        &mut self,
        above: Option<ModeInfo>,
        left: Option<ModeInfo>,
        secondary_ref: bool,
    ) {
        if self.frame_reference_select() {
            self.writer.write_bool(
                false,
                &mut self.cdfs.comp_mode[comp_mode_context(above, left)],
            );
        }
        let (near_ctx, p4_ctx) = self.single_ref_contexts(above, left);
        self.writer.write_bool(
            false,
            &mut self.cdfs.single_ref[near_ctx][SINGLE_REF_P1_NODE],
        );
        self.writer.write_bool(
            false,
            &mut self.cdfs.single_ref[near_ctx][SINGLE_REF_P3_NODE],
        );
        self.writer.write_bool(
            secondary_ref,
            &mut self.cdfs.single_ref[p4_ctx][SINGLE_REF_P4_NODE],
        );
    }

    /// `(LAST_FRAME, LAST2_FRAME)` as a unidirectional compound reference pair
    /// (AV1 §5.11.25 `read_ref_frames`: `comp_mode = 1`, `comp_ref_type = 0`,
    /// `uni_comp_ref = 0`, `uni_comp_ref_p1 = 0`).
    fn write_comp_ref_frame(&mut self, above: Option<ModeInfo>, left: Option<ModeInfo>) {
        let (near_ctx, _, uni_p1_ctx) = ref_count_contexts(above, left);
        self.writer.write_bool(
            true,
            &mut self.cdfs.comp_mode[comp_mode_context(above, left)],
        );
        self.writer.write_bool(
            false,
            &mut self.cdfs.comp_ref_type[comp_ref_type_context(above, left)],
        );
        self.writer
            .write_bool(false, &mut self.cdfs.uni_comp_ref[near_ctx][0]);
        self.writer
            .write_bool(false, &mut self.cdfs.uni_comp_ref[uni_p1_ctx][1]);
    }

    /// The inter mode `mode`, `drl_mode` and vector difference for vector
    /// `mv` (AV1 §5.11.23 `inter_block_mode_info`).
    fn write_inter_mode(&mut self, stack: &MvStack, mv: Av1Mv, mode: InterMode) {
        let (w, cdfs) = (&mut self.writer, &mut self.cdfs);
        w.write_bool(!mode.is_new(), &mut cdfs.new_mv[stack.new_mv_context()]);
        if !mode.is_new() {
            w.write_bool(
                mode != InterMode::Global,
                &mut cdfs.zero_mv[stack.zero_mv_context()],
            );
            if mode != InterMode::Global {
                w.write_bool(
                    mode != InterMode::Nearest,
                    &mut cdfs.ref_mv[stack.ref_mv_context()],
                );
            }
        }
        for (position, symbol) in mode
            .drl()
            .into_iter()
            .flat_map(|drl| drl_symbols(stack, drl))
        {
            w.write_bool(symbol, &mut cdfs.drl[stack.drl_context(position)]);
        }
        if let InterMode::New(index) = mode {
            cdfs.mv.write(w, mv, stack.vector(index));
        }
    }

    /// The compound inter mode `mode`, `drl_mode` and vector differences for
    /// `mvs` (AV1 §5.11.23, §5.11.26 `read_compound_mode`, `assign_mv`).
    fn write_compound_inter_mode(
        &mut self,
        stack: &CompoundMvStack,
        mvs: [Av1Mv; 2],
        mode: CompoundInterMode,
    ) {
        let (w, cdfs) = (&mut self.writer, &mut self.cdfs);
        w.write_symbol(
            mode.symbol(),
            &mut cdfs.compound_mode[stack.compound_mode_context()],
            8,
        );
        for (position, symbol) in mode
            .drl()
            .into_iter()
            .flat_map(|drl| drl_symbols_compound(stack, drl))
        {
            w.write_bool(symbol, &mut cdfs.drl[stack.drl_context(position)]);
        }
        let bases = mode.new_mv_base();
        for list in 0..2 {
            if let Some(index) = bases[list] {
                let ref_mv = stack.new_base_vector(index)[list];
                cdfs.mv.write(w, mvs[list], ref_mv);
            }
        }
    }

    /// Where block `block`'s transform of `plane` sits in the entropy
    /// context arrays (its whole plane block: one transform per plane).
    fn plane_units(block: &Block, plane: usize) -> ContextSpan {
        let shift = MI_LOG2 + usize::from(plane > 0);
        let sb_rows_mask = (1usize << (SUPERBLOCK_LOG2 as usize - shift)) - 1;
        let units = |log2: u8| 1usize << (usize::from(log2) - shift);
        ContextSpan {
            x4: block.x >> shift,
            y4: (block.y >> shift) & sb_rows_mask,
            w4: units(block.log2_width),
            h4: units(block.log2_height),
        }
    }

    fn context_slices(&self, plane: usize, span: ContextSpan) -> (&[u8], &[u8]) {
        self.grids.contexts.slices(plane, span)
    }

    fn set_contexts(&mut self, plane: usize, span: ContextSpan, value: u8) {
        self.grids.contexts.above[plane][span.x4..span.x4 + span.w4].fill(value);
        self.grids.contexts.left[plane][span.y4..span.y4 + span.h4].fill(value);
    }

    /// How the `partition` symbol (AV1 §5.11.4) of a square node is coded,
    /// including the reduced forms used where the frame edge cuts the node
    /// (libaom `write_partition`). `partition` must be valid for the node.
    fn partition_symbol(&self, node: &Block, partition: Partition) -> PartitionSymbol {
        let size_log2_mi = node.log2_size() - MI_LOG2 as u8;
        let (mi_row, mi_col) = (node.y >> MI_LOG2, node.x >> MI_LOG2);
        let half = 1usize << (size_log2_mi - 1);
        let has_rows = mi_row + half < self.grids.mode_info.mi_rows;
        let has_cols = mi_col + half < self.grids.mode_info.mi_cols;
        // Context: whether the above / left neighbours are smaller than this node.
        // (AV1 §9.3 `partition` ctx: the above block's width, the left's height.)
        let above = mi_row > 0
            && self.grids.mode_info.at(mi_row - 1, mi_col).size_mi.width() < size_log2_mi;
        let left = mi_col > 0
            && self.grids.mode_info.at(mi_row, mi_col - 1).size_mi.height() < size_log2_mi;
        let bsl = usize::from(node.log2_size() - MIN_BLOCK_LOG2);
        let ctx = bsl * 4 + usize::from(left) * 2 + usize::from(above);
        let cdf = &self.cdfs.partition[ctx].icdf;
        match (has_rows, has_cols) {
            (true, true) => PartitionSymbol::Full {
                ctx,
                nsyms: if node.log2_size() == MIN_BLOCK_LOG2 {
                    4
                } else {
                    10
                },
            },
            (false, true) => {
                // Bottom half outside: only HORZ or SPLIT are possible; libaom
                // gathers the "vertical-alike" probabilities for this case.
                debug_assert!(matches!(partition, Partition::Split | Partition::Horz));
                PartitionSymbol::Binary(gather(cdf, &VERT_ALIKE))
            }
            (true, false) => {
                // Right half outside: only VERT or SPLIT are possible.
                debug_assert!(matches!(partition, Partition::Split | Partition::Vert));
                PartitionSymbol::Binary(gather(cdf, &HORZ_ALIKE))
            }
            (false, false) => {
                debug_assert_eq!(partition, Partition::Split, "split is implied");
                PartitionSymbol::Implied
            }
        }
    }

    fn write_partition_symbol(&mut self, node: &Block, partition: Partition) {
        match self.partition_symbol(node, partition) {
            PartitionSymbol::Full { ctx, nsyms } => {
                self.writer
                    .write_symbol(partition as usize, &mut self.cdfs.partition[ctx], nsyms);
            }
            PartitionSymbol::Binary(icdf) => {
                self.writer
                    .write_fixed(usize::from(partition == Partition::Split), &icdf, 2);
            }
            PartitionSymbol::Implied => {}
        }
    }
}

/// How one `partition` symbol is coded.
enum PartitionSymbol {
    /// The full partition alphabet, with partition CDF `ctx`.
    Full { ctx: usize, nsyms: usize },
    /// `split_or_horz` / `split_or_vert` with a gathered binary CDF, which
    /// is not adapted (AV1 §8.3.2).
    Binary([u16; 2]),
    /// Nothing coded: the split is implied by the frame edge.
    Implied,
}

/// The plain quantiser counts nonzeros; the trellis already knows the
/// last coded scan position.
enum QuantizedBlock {
    Count(u32),
    EndOfBlock(usize),
}

/// Quantisation matrix weights for `plane`, `tx`, and `kind` (AV1 §7.12.3), or
/// `None` when the frame or plane uses flat level 15, the block is lossless, or
/// the transform type is not two-dimensional (`PlaneTxType >= IDTX`).
fn quantizer_matrix(
    frame_qm: Option<[u8; 2]>,
    plane: PlaneIndex,
    tx: TxSize,
    kind: Av1TxType,
    lossless: bool,
) -> Option<&'static [u8]> {
    if lossless || (kind as u8) >= (Av1TxType::Idtx as u8) {
        return None;
    }
    let levels = frame_qm?;
    let level = if plane == PlaneIndex::Y {
        levels[0]
    } else {
        levels[1]
    };
    nc_dsp::quantizer_matrix::matrix(
        level,
        plane != PlaneIndex::Y,
        (tx.width_log2() - 2, tx.height_log2() - 2),
    )
}

/// Frame quantisation matrix levels `[qm_y, qm_u]` (AV1 §7.12.3), interpolated
/// linearly with `q_idx` as SVT-AV1 / libaom `aom_get_qmlevel`; `None` when
/// both planes resolve to flat level 15.
fn frame_qm_levels(q_idx: u32, params: &Av1Params) -> Option<[u8; 2]> {
    const FLAT_QM: u8 = 15;
    let level = |v: f32| v.round() as u8;
    let luma = (level(params.qm_min), level(params.qm_max));
    let chroma = (level(params.qm_chroma_min), level(params.qm_chroma_max));
    let pick = |(first, last): (u8, u8)| -> u8 {
        let first = first.min(FLAT_QM);
        let last = last.min(FLAT_QM);
        if first == last {
            return first;
        }
        let (lo, hi) = (u32::from(first.min(last)), u32::from(first.max(last)));
        let step = (q_idx.min(255) * (hi + 1 - lo)) / 256;
        if first < last {
            (lo + step).min(u32::from(FLAT_QM)) as u8
        } else {
            (hi - step).min(u32::from(FLAT_QM)) as u8
        }
    };
    let qm_y = pick(luma);
    let qm_u = pick(chroma);
    (qm_y < FLAT_QM || qm_u < FLAT_QM).then_some([qm_y, qm_u])
}

/// Trellis quantisation (`quant.trellis`) of one transform block's forward
/// coefficients `coeffs` into `levels`, priced with `cdfs` as they stand.
/// Returns the end of block.
#[allow(clippy::too_many_arguments)]
fn trellis_quantize(
    dsp: &Dsp,
    (cdfs, contexts): (&mut CoeffCdfs, &CoeffContexts),
    trellis: &mut TrellisQuantizer,
    block: TrellisBlock,
    tx: TxSize,
    policy: ForwardPolicy,
    quantizer: &Av1Quantizer,
    matrix: Option<&[u8]>,
    coeffs: &[i16],
    levels: &mut [i16],
) -> usize {
    let nonzero = quantize_coded_from_qm(dsp, policy, tx, coeffs, quantizer, matrix, levels);
    let eob = quantized_eob(dsp, tx, levels, nonzero, policy);
    if eob == 0 {
        return 0;
    }
    let (p, span, fills_block) = block.context;
    let (above, left) = contexts.slices(p, span);
    let ctx = TxbContext::derive(block.plane, fills_block, above, left);
    let mut model = RateModel::new(cdfs, tx, block.plane, block.syntax, ctx, coeffs[0] < 0);
    let (lambda, states, csf_tilt) = (block.lambda, block.max_states, block.csf_tilt);
    trellis.quantize(
        &mut model, coeffs, quantizer, matrix, lambda, states, csf_tilt, levels, eob,
    )
}

/// End of block of `levels` with `nonzero` nonzero levels, quantised from
/// a forward transform under `policy` (so zero past its
/// [`ForwardPolicy::coded_prefix`]): the shared end-of-block kernel over
/// the scan's table (`Dsp::end_of_block`) on the prefix, after the exact
/// shortcuts for an empty or DC-only block.
fn quantized_eob(
    dsp: &Dsp,
    tx: TxSize,
    levels: &[i16],
    nonzero: u32,
    policy: ForwardPolicy,
) -> usize {
    if nonzero == 0 {
        0
    } else if nonzero == 1 && levels[0] != 0 {
        1
    } else {
        let prefix = policy.coded_prefix(tx);
        dsp.end_of_block(&levels[..prefix], &eob_table(tx)[..prefix])
    }
}

/// The `base_q_idx` whose AC quantiser step is closest to, without going
/// below, `scale` times that of `base_q_idx` (SVT-AV1 / libaom
/// `compute_qdelta`), never below the encoder's minimum.
fn scaled_qindex(base_q_idx: u32, scale: f64) -> u32 {
    let last = AC_QLOOKUP.len() as u32 - 1;
    let step = |q: u32| f64::from(AC_QLOOKUP[q as usize]);
    nc_encoder::scaled_quantizer(0..=last, step, base_q_idx, scale)
        .unwrap_or(last)
        .max(QINDEX_MIN)
}

/// Block size (log2) whose transform splits past the largest quantizer
/// (`av1.ceiling_tx_split`): the 64x64 transform's dequantiser is the finest.
const CEILING_SPLIT_LOG2: u8 = 6;

/// `single_ref_p1`, `single_ref_p3`, `single_ref_p4`: the three binary
/// choices that select `LAST_FRAME`, as indices into `single_ref[ctx]`.
const SINGLE_REF_SYMBOLS_FOR_LAST: [usize; 3] = [0, 2, 3];

/// Which signalling denotes `mv`, cheapest first.
fn inter_mode_for(stack: &MvStack, mv: Av1Mv) -> InterMode {
    if mv == stack.vector(0) {
        InterMode::Nearest
    } else if let Some(index) = (1..=MAX_NEAR_INDEX)
        .filter(|&i| i == 1 || i < stack.count)
        .find(|&i| mv == stack.vector(i))
    {
        InterMode::Near(index)
    } else if mv == Av1Mv::ZERO {
        InterMode::Global
    } else {
        InterMode::New(0)
    }
}

/// Bits of the inter mode, `drl_mode` and vector difference for `mv`:
/// infinite where only `NEWMV` denotes `mv` and its difference from the
/// list vector has no code ([`mvcoding::codable`]), so that mode decision
/// never chooses a vector the writer cannot signal. The second reference's
/// scaled seed reaches the picture's size either way; against a predicted
/// vector of the other sign that passed the ±2048-sample difference range
/// at 1280x720 (`ControlledBurn`, Slow, `base_q_idx` 160: the stream stopped
/// decoding one frame later), as VP9 `new_mv_codable` already refused.
fn inter_mode_bits(cdfs: &CdfContext, stack: &MvStack, mv: Av1Mv) -> f32 {
    let mode = inter_mode_for(stack, mv);
    if let InterMode::New(index) = mode
        && !mvcoding::codable(mv, stack.vector(index))
    {
        return f32::INFINITY;
    }
    let mut bits = cdfs.new_mv[stack.new_mv_context()].bits(usize::from(!mode.is_new()));
    if !mode.is_new() {
        bits += cdfs.zero_mv[stack.zero_mv_context()].bits(usize::from(mode != InterMode::Global));
        if mode != InterMode::Global {
            bits +=
                cdfs.ref_mv[stack.ref_mv_context()].bits(usize::from(mode != InterMode::Nearest));
        }
    }
    for (position, symbol) in mode
        .drl()
        .into_iter()
        .flat_map(|drl| drl_symbols(stack, drl))
    {
        bits += cdfs.drl[stack.drl_context(position)].bits(usize::from(symbol));
    }
    if let InterMode::New(index) = mode {
        bits += cdfs.mv.bits(mv, stack.vector(index));
    }
    bits
}

/// Which compound signalling denotes `mvs`, cheapest first.
fn compound_inter_mode_for(stack: &CompoundMvStack, mvs: [Av1Mv; 2]) -> CompoundInterMode {
    let v0 = stack.vector(0);
    if mvs == v0 {
        return CompoundInterMode::NearestNearest;
    }
    for index in (1..=MAX_NEAR_INDEX).filter(|&i| i == 1 || i < stack.count) {
        if mvs == stack.vector(index) {
            return CompoundInterMode::NearNear(index);
        }
    }
    if mvs == [Av1Mv::ZERO, Av1Mv::ZERO] {
        return CompoundInterMode::GlobalGlobal;
    }
    if mvs[0] == v0[0] {
        return CompoundInterMode::NearestNew;
    }
    if mvs[1] == v0[1] {
        return CompoundInterMode::NewNearest;
    }
    for index in (1..=MAX_NEAR_INDEX).filter(|&i| i == 1 || i < stack.count) {
        let vk = stack.vector(index);
        if mvs[0] == vk[0] {
            return CompoundInterMode::NearNew(index);
        }
        if mvs[1] == vk[1] {
            return CompoundInterMode::NewNear(index);
        }
    }
    CompoundInterMode::NewNew(0)
}

/// Bits of the compound inter mode, `drl_mode` and vector differences for
/// `mvs`: infinite where a difference has no code ([`inter_mode_bits`]).
fn compound_inter_mode_bits(cdfs: &CdfContext, stack: &CompoundMvStack, mvs: [Av1Mv; 2]) -> f32 {
    let mode = compound_inter_mode_for(stack, mvs);
    let bases = mode.new_mv_base();
    let codable = (0..2).all(|list| {
        bases[list]
            .is_none_or(|index| mvcoding::codable(mvs[list], stack.new_base_vector(index)[list]))
    });
    if !codable {
        return f32::INFINITY;
    }
    let mut bits = cdfs.compound_mode[stack.compound_mode_context()].bits(mode.symbol());
    for (position, symbol) in mode
        .drl()
        .into_iter()
        .flat_map(|drl| drl_symbols_compound(stack, drl))
    {
        bits += cdfs.drl[stack.drl_context(position)].bits(usize::from(symbol));
    }
    for list in 0..2 {
        if let Some(index) = bases[list] {
            bits += cdfs.mv.bits(mvs[list], stack.new_base_vector(index)[list]);
        }
    }
    bits
}

/// `single_ref` binary tree node indices (AV1 §5.11.25, §8.3.2):
/// `p1` (`0`) splits `{LAST, LAST2, LAST3, GOLDEN}` vs `{BWDREF, ALTREF2, ALTREF}`;
/// `p3` (`2`) splits `{LAST, LAST2}` vs `{LAST3, GOLDEN}`;
/// `p4` (`3`) splits `LAST_FRAME` (`0`) vs `LAST2_FRAME` (`1`).
const SINGLE_REF_P1_NODE: usize = 0;
const SINGLE_REF_P3_NODE: usize = 2;
const SINGLE_REF_P4_NODE: usize = 3;

/// `ref_count_ctx(counts[0], counts[1])` values (AV1 §8.3.2).
const REF_COUNT_CTX_LESS: usize = 0;
const REF_COUNT_CTX_EQUAL: usize = 1;
const REF_COUNT_CTX_GREATER: usize = 2;

/// Bits of the `LAST_FRAME` (`secondary_ref = false`) or `LAST2_FRAME`
/// (`secondary_ref = true`) single-reference choice (AV1 §5.11.25, §8.3.2).
fn ref_frame_bits(
    cdfs: &CdfContext,
    (near_ctx, p4_ctx): (usize, usize),
    secondary_ref: bool,
) -> f32 {
    cdfs.single_ref[near_ctx][SINGLE_REF_P1_NODE].bits(0)
        + cdfs.single_ref[near_ctx][SINGLE_REF_P3_NODE].bits(0)
        + cdfs.single_ref[p4_ctx][SINGLE_REF_P4_NODE].bits(usize::from(secondary_ref))
}

/// Bits of the `(LAST_FRAME, LAST2_FRAME)` unidirectional compound reference
/// choice (AV1 §5.11.25, §8.3.2).
fn comp_ref_bits(cdfs: &CdfContext, above: Option<ModeInfo>, left: Option<ModeInfo>) -> f32 {
    let (near_ctx, _, uni_p1_ctx) = ref_count_contexts(above, left);
    cdfs.comp_mode[comp_mode_context(above, left)].bits(1)
        + cdfs.comp_ref_type[comp_ref_type_context(above, left)].bits(0)
        + cdfs.uni_comp_ref[near_ctx][0].bits(0)
        + cdfs.uni_comp_ref[uni_p1_ctx][1].bits(0)
}

/// Context of `comp_mode` (AV1 §8.3.2 `comp_mode` ctx).
/// Our encoder never uses backward references (`BWDREF`..=`ALTREF`), so
/// `check_backward` is always false and `single(n)` is simply `!n.is_inter()`.
fn comp_mode_context(above: Option<ModeInfo>, left: Option<ModeInfo>) -> usize {
    match (above, left) {
        (Some(a), Some(l)) => match (a.is_compound(), l.is_compound()) {
            (false, false) => 0,
            (false, true) => 2 + usize::from(!a.is_inter()),
            (true, false) => 2 + usize::from(!l.is_inter()),
            (true, true) => 4,
        },
        (Some(n), None) | (None, Some(n)) => {
            if n.is_compound() {
                3
            } else {
                0
            }
        }
        (None, None) => 1,
    }
}

/// Context of `comp_ref_type` (AV1 §8.3.2 `comp_ref_type` ctx).
/// Every compound block we emit is unidirectional `(LAST_FRAME, LAST2_FRAME)`
/// and no block uses backward references.
fn comp_ref_type_context(above: Option<ModeInfo>, left: Option<ModeInfo>) -> usize {
    let comp = |n: Option<ModeInfo>| n.is_some_and(|m| m.is_compound());
    match (above, left) {
        (Some(a), Some(l)) if a.is_inter() && l.is_inter() => {
            match (a.is_compound(), l.is_compound()) {
                (false, false) => 3,
                (false | true, true) | (true, false) => 4,
            }
        }
        (Some(_), Some(_)) => {
            if comp(above) || comp(left) {
                3
            } else {
                2
            }
        }
        _ => {
            if comp(above) || comp(left) {
                4
            } else {
                2
            }
        }
    }
}

/// Context of `skip`: the number of skipped neighbours.
fn skip_context(above: Option<ModeInfo>, left: Option<ModeInfo>) -> usize {
    usize::from(above.is_some_and(|m| m.skip)) + usize::from(left.is_some_and(|m| m.skip))
}

/// Context of `is_inter` (libaom `av1_get_intra_inter_context`).
fn intra_inter_context(above: Option<ModeInfo>, left: Option<ModeInfo>) -> usize {
    match (above, left) {
        (Some(a), Some(l)) => match (!a.is_inter(), !l.is_inter()) {
            (true, true) => 3,
            (false, false) => 0,
            _ => 1,
        },
        (Some(n), None) | (None, Some(n)) => 2 * usize::from(!n.is_inter()),
        (None, None) => 0,
    }
}

/// Context of every single-reference symbol when all inter blocks use
/// `LAST_FRAME` (libaom `av1_get_pred_context_single_ref_p1/p3/p4`, whose
/// counts then tie at zero without an inter neighbour).
fn last_only_ref_context(above: Option<ModeInfo>, left: Option<ModeInfo>) -> usize {
    if above.is_some_and(|m| m.is_inter()) || left.is_some_and(|m| m.is_inter()) {
        REF_COUNT_CTX_GREATER
    } else {
        REF_COUNT_CTX_EQUAL
    }
}

/// Contexts of `(single_ref_p1 / single_ref_p3 / uni_comp_ref, single_ref_p4, uni_comp_ref_p1)`
/// (AV1 §8.3.2 `ref_count_ctx`, libaom `av1_get_pred_context_single_ref_p1/p3/p4`).
/// Every inter neighbour uses `LAST_FRAME` and/or `LAST2_FRAME`
/// ([`ModeInfo::uses_last`], [`ModeInfo::uses_last2`]).
fn ref_count_contexts(above: Option<ModeInfo>, left: Option<ModeInfo>) -> (usize, usize, usize) {
    let last = [above, left]
        .iter()
        .filter(|n| n.is_some_and(|m| m.uses_last()))
        .count();
    let last2 = [above, left]
        .iter()
        .filter(|n| n.is_some_and(|m| m.uses_last2()))
        .count();
    let near_ctx = if last + last2 == 0 {
        REF_COUNT_CTX_EQUAL
    } else {
        REF_COUNT_CTX_GREATER
    };
    let p4_ctx = match last.cmp(&last2) {
        std::cmp::Ordering::Less => REF_COUNT_CTX_LESS,
        std::cmp::Ordering::Equal => REF_COUNT_CTX_EQUAL,
        std::cmp::Ordering::Greater => REF_COUNT_CTX_GREATER,
    };
    let uni_p1_ctx = if last2 == 0 {
        REF_COUNT_CTX_EQUAL
    } else {
        REF_COUNT_CTX_GREATER
    };
    (near_ctx, p4_ctx, uni_p1_ctx)
}

/// The AV1 partition of a rectangular shape (AV1 §6.10.4).
fn shape_partition(shape: PartitionShape) -> Partition {
    match shape {
        PartitionShape::Horizontal => Partition::Horz,
        PartitionShape::Vertical => Partition::Vert,
        PartitionShape::HorizontalTriple | PartitionShape::VerticalTriple => {
            unreachable!("AV1 declares only halves")
        }
    }
}

/// Smallest node (log2 side) that may split into halves on key frames.
const MIN_RECT_NODE_LOG2: u8 = 4;

/// Largest side (log2) of a block that may use chroma from luma.
const CFL_MAX_LOG2: u8 = 5;

/// The `uv_mode` alphabet of a block: `CfL` is allowed for blocks up to
/// 32x32 (AV1 §5.11.24 `is_cfl_allowed`). Returns the CDF index and the
/// number of symbols.
fn uv_mode_alphabet(block: &Block) -> (usize, usize) {
    // `is_cfl_allowed` (AV1 §5.11.8): both sides at most 32.
    if block.log2_width.max(block.log2_height) <= CFL_MAX_LOG2 {
        (CFL_ALLOWED, UV_INTRA_MODES_CFL_ALLOWED)
    } else {
        (CFL_NOT_ALLOWED, UV_INTRA_MODES_CFL_NOT_ALLOWED)
    }
}

/// `Size_Group` of a block (AV1 §9.3: 8x8 → 1, 16x16 → 2, 32x32 → 3).
fn size_group(block: &Block) -> usize {
    MiSize::new(block.log2_width, block.log2_height)
        .expect("an AV1 block size")
        .size_group()
}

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

/// Partitions summed for `split_or_horz` (libaom `partition_gather_vert_alike`;
/// the 4-way split is included because superblocks are never 128x128).
const VERT_ALIKE: [Partition; 6] = [
    Partition::Vert,
    Partition::Split,
    Partition::HorzA,
    Partition::VertA,
    Partition::VertB,
    Partition::Vert4,
];
/// Partitions summed for `split_or_vert` (libaom `partition_gather_horz_alike`).
const HORZ_ALIKE: [Partition; 6] = [
    Partition::Horz,
    Partition::Split,
    Partition::HorzA,
    Partition::HorzB,
    Partition::VertA,
    Partition::Horz4,
];

/// A boolean inverse CDF whose "1" probability is the summed probability of
/// `parts` in the partition CDF (libaom `partition_gather_{horz,vert}_alike`;
/// AV1 §8.3.2 `split_or_horz` / `split_or_vert`).
fn gather(icdf: &[u16], parts: &[Partition]) -> [u16; 2] {
    let prob = |p: Partition| -> u32 {
        let i = p as usize;
        let before = if i > 0 {
            u32::from(icdf[i - 1])
        } else {
            1 << 15
        };
        before - u32::from(icdf[i])
    };
    let sum: u32 = parts.iter().map(|&p| prob(p)).sum();
    [sum as u16, 0]
}

#[path = "decoder/mod.rs"]
pub(crate) mod decoder;

/// A cap only: preserve the configured candidate when the optional scale is0.
/// Applied only after the existing strong-P-frame content guards have passed.
fn strong_luma_primary(configured: f32, modeled: u8, scale: f32) -> u8 {
    let configured = configured.round() as u8;
    if scale > 0.0 {
        configured.min((f32::from(modeled) * scale).round() as u8)
    } else {
        configured
    }
}

/// Chroma offset for a key frame that keeps the inter frames'
/// chroma-to-luma step ratio: the chroma qindex inter frames use at the
/// equivalent inter quality (`inter_q_idx + inter_delta`) scaled by the same key-frame step factor as
/// luma, expressed relative to the key frame's own qindex. Subtracting
/// `inter_delta` from the boosted key qindex instead lands where the AC table
/// is steep: at inter q120 the key chroma step became 0.35x the key luma
/// step (0.68x on inter frames), and at q108 chroma qindex clamped to 0
/// (`bodycam_airport` key 70.6 KB against 26.2 KB with no chroma offset, same
/// luma PSNR).
fn key_chroma_delta(inter_q_idx: u32, key_q_idx: u32, inter_delta: i32, key_scale: f64) -> i32 {
    let inter_chroma =
        (inter_q_idx as i32 + inter_delta).clamp(QINDEX_MIN as i32, QINDEX_MAX as i32);
    let key_chroma = scaled_qindex(inter_chroma as u32, key_scale);
    (key_chroma as i32 - key_q_idx as i32).clamp(DELTA_Q_MIN, DELTA_Q_MAX)
}

/// The `delta_q` that puts the chroma AC step of frame qindex `q_idx`
/// nearest the engine chroma policy's step (`nc_encoder::chroma_policy`;
/// AV1 8-bit steps are 8x the H.264-style sample step).
fn policy_chroma_delta(policy: nc_encoder::chroma_policy::ChromaPolicy, q_idx: u32) -> i32 {
    let ac = |q: i32| f64::from(QuantSteps::for_qindex(q.clamp(0, QINDEX_MAX as i32) as u32).ac);
    policy.closest_step_delta(DELTA_Q_MIN..=DELTA_Q_MAX, AV1_STEP_SCALE, |d| {
        ac(q_idx as i32 + d)
    })
}

/// AV1 8-bit quantiser steps over the H.264-normalised sample step
/// (`nc_encoder::chroma_policy::q_of_step`): qindex 255 maps to about QP 51.
const AV1_STEP_SCALE: f64 = 8.0;

/// Retain the chroma allocation on clean input, without spending it on noise.
/// Scale 2 puts five TRAIN noise families above the cutoff; natural lowlight
/// is 0.22–0.49, though natural motion can also cause high spikes. Reuses frame
/// analysis without another pixel pass. With base -24, the 15-natural-clip TRAIN
/// mean PSNR/VMAF-v1 BD-rate is -7.77%/-6.28% versus offset 0. Noise protection
/// trades some clean-content gain for avoiding chroma allocation to noise.
/// Native 360p CBR CPU changes are within noise (-0.14% body, +0.09% crowd).
/// See docs/handoff/av1.md for the scope, reuse proofs and held-out validation.
fn noise_adapted_chroma_delta(base: f32, sigma: f32, scale: f32) -> i32 {
    (nc_encoder::noise_attenuated_chroma_offset(base, sigma, scale).round() as i32)
        .clamp(DELTA_Q_MIN, DELTA_Q_MAX)
}

#[cfg(test)]
mod parameter_tests {
    use super::*;
    use nc_encoder::{FrameType, ParamOverrides};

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
    fn noise_chroma_defaults_and_scale_are_range_checked() {
        assert_eq!(Av1Params::default().chroma_delta_q, -32.0);
        assert_eq!(Av1Params::default().chroma_delta_q_coarse, 0.0);
        assert_eq!(Av1Params::default().chroma_noise_scale, 2.0);
        for value in [0.0, 0.125, 2.0, 32.0] {
            let mut overrides = ParamOverrides::default();
            overrides.set("av1.chroma_noise_scale", value);
            assert!(overrides.validate(Av1Backend::PARAM_SPECS).is_ok());
        }
        for value in [-0.1, 32.1, f32::NAN, f32::INFINITY] {
            let mut overrides = ParamOverrides::default();
            overrides.set("av1.chroma_noise_scale", value);
            assert!(overrides.validate(Av1Backend::PARAM_SPECS).is_err());
        }
        for sigma in [0.0, 0.25, 2.0, 12.0] {
            assert_eq!(noise_adapted_chroma_delta(0.0, sigma, 2.0), 0);
            assert_eq!(noise_adapted_chroma_delta(-24.0, sigma, 0.0), -24);
        }
        assert_eq!(noise_adapted_chroma_delta(-24.0, 0.0, 2.0), -24);
        assert_eq!(noise_adapted_chroma_delta(-24.0, 1.0, 2.0), -12);
        assert_eq!(noise_adapted_chroma_delta(-24.0, 2.0, 2.0), 0);
        assert_eq!(noise_adapted_chroma_delta(-24.0, 12.0, 2.0), 0);
        assert_eq!(noise_adapted_chroma_delta(24.0, 1.25, 2.5), 12);
    }

    #[test]
    fn scaled_key_chroma_keeps_the_inter_step_ratio() {
        // Inter q120: chroma qindex 96. Key luma 30; scaling chroma 96 by the
        // same 0.24 gives qindex 18 (delta -12), not 30 - 24 = 6.
        assert_eq!(key_chroma_delta(120, 30, -24, 0.24), -12);
        // q108: the unscaled offset would clamp chroma to qindex 0.
        assert_eq!(key_chroma_delta(108, 24, -24, 0.24), -9);
        assert_eq!(key_chroma_delta(120, 30, 0, 0.24), 0);
        let mut backend = prediction_backend();
        backend.params.chroma_delta_q = -24.0;
        backend.params.keyframe_chroma_scaled = 1.0;
        let key = |quantizer| FramePlan {
            index: 0,
            frame_type: FrameType::Key,
            quantizer,
            references: nc_encoder::FrameReferences::FLAT,
            lambda_scale: 1.0,
            block_qp: false,
        };
        backend.begin_frame(&key(120));
        assert_eq!((backend.frame_q_idx, backend.chroma_delta_q()), (30, -12));
        let _ = backend.end_frame();
        backend.commit_frame();
        // Rate control picks the key qindex directly; its inter equivalent
        // (the first qindex at or above step 37 / 0.24) is 121, one above.
        backend.set_rate_control_enabled(true);
        backend.begin_frame(&key(30));
        assert_eq!((backend.frame_q_idx, backend.chroma_delta_q()), (30, -11));
    }

    #[test]
    fn chroma_quantization_and_header_keep_one_frame_offset() {
        let mut backend = prediction_backend();
        backend.params.chroma_delta_q = -24.0;
        // A fixed offset: no quantiser ramp on top of the noise attenuation.
        backend.params.chroma_delta_q_coarse = 0.0;
        // The unscaled key offset, so every frame carries the noise offset.
        backend.params.keyframe_chroma_scaled = 0.0;
        backend.params.chroma_noise_scale = 2.0;
        for (index, sigma, delta) in [(0, 0.0, -24), (1, 1.0, -12), (2, 5.0, 0)] {
            backend.set_noise_sigma(sigma);
            backend.begin_frame(&FramePlan {
                index,
                frame_type: if index == 0 {
                    FrameType::Key
                } else {
                    FrameType::Inter
                },
                quantizer: 100,
                references: nc_encoder::FrameReferences::FLAT,
                lambda_scale: 1.0,
                block_qp: false,
            });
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
        let (_, split, leaves) = backend.code_luma(&block, &prediction, true, &source, &mut recon);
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
            let whole = backend.intra_leaf_cost(&source, &sb).unwrap();
            let split: f32 = sb
                .quadrants()
                .iter()
                .map(|child| backend.intra_leaf_cost(&source, child).unwrap())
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
