//! Block syntax and reconstruction of one AV2 tile on the shared engine path.
//!
//! The engine chooses partitions (square leaves from 8×8 to 64×64) and each
//! leaf's prediction (intra, or inter with a quarter-sample vector); this
//! coder writes the AVM v1.0.0 syntax for that choice (`write_modes_b`,
//! `write_inter_mode`, `write_tx_partition`, `pack_txb_tokens`
//! counterparts), picks the luma transform layout and decides between coding
//! and dropping an inter residual by rate and distortion, and writes the
//! reconstruction into the engine's picture. [`crate::tile_decoder`] reads
//! exactly this subset.
use crate::block_state::{BlockInfo, BlockState, REFERENCE_CONTEXTS};
use crate::ccso::{self, CcsoParams, CcsoSource, UnitFlags};
use crate::cdef::{self, CdefParams, StrengthIndices};
use crate::cdf_models::TileCdfs;
use crate::cfl::{self, CflBlock};
use crate::coeff::{LevelCoding, LevelStats};
use crate::coeff_trim::TrimOptions;
use crate::deblock::{BlockEdges, DeblockParams};
use crate::delta_q::SuperblockQindex;
use crate::entropy::Writer;
use crate::interp_filter::{FilterSymbols, FrameFilter};
use crate::intra_edges::IntraPredictor;
use crate::intra_modes::{self, Mode};
use crate::motion::MvPrecision;
use crate::mv_refs::{self, BlockMotion, Candidates, InterMode, ListConfig};
use crate::partition::PartitionWriter;
use crate::pre_tx_skip::PreTxSkip;
use crate::prediction::InterpFilter;
use crate::sequence::IntraTools;
use crate::transform::{PlaneQindex, QuantDeltas};
use crate::tx_partition::Layout;
use crate::tx_type::{TxSetMode, TxType};
use crate::{ccso_search, coeff, transform};
use leaf_choices::LeafChoiceSlots;
use nc_common::decode::Result;
use nc_common::{BitDepth, Picture, PlaneIndex, PlaneView, PlaneViewMut};
use nc_dsp::{BlockSize, Dsp};
use nc_encoder::symbol_cost::symbol_bits;
use nc_encoder::{DebugRng, FlatGate, IntraModeSet};
use quantizer::{KnownResidual, Quantizer, quantizer_settings};

mod leaf_choices;
pub use leaf_choices::Av2LeafChoices;
mod armed_skip;
mod flex_mv;
mod inter_coding;
mod inter_prediction;
mod inter_search;
mod intra_coding;
mod intra_search;
mod node_trial;
mod pixels;
mod quantizer;
pub(crate) use flex_mv::{FlexMvSearch, WholeSamplePredictors};
pub(crate) use pixels::{plane_origin, store};
pub use quantizer::PlaneRounding;

/// The texture-energy term's tiles (`nc_encoder::PsyRd`): 8x8, or 4x4 on
/// a transform with an edge below 8, as the engine tiles its blocks.
const PSY_TILE: usize = 8;
const PSY_SMALL_TILE: usize = 4;

/// `intra_inter` CDFs by context (AVM `default_intra_inter_cdf`).
pub(crate) const IS_INTER: [[u16; 2]; 4] = [[31246, 0], [18387, 0], [22313, 0], [4972, 0]];
/// AVM `default_single_ref_cdf[ctx][0]` (inverse): whether a block of a
/// two-reference frame predicts from rank 0 (symbol 1) or rank 1 (0).
pub(crate) const SINGLE_REF: [[[u16; 2]; 6]; REFERENCE_CONTEXTS] = [
    [
        [6299, 0],
        [3898, 0],
        [3106, 0],
        [2901, 0],
        [2996, 0],
        [2992, 0],
    ],
    [
        [19137, 0],
        [14583, 0],
        [12776, 0],
        [14306, 0],
        [15317, 0],
        [21190, 0],
    ],
    [
        [30169, 0],
        [27565, 0],
        [27583, 0],
        [29097, 0],
        [28814, 0],
        [31135, 0],
    ],
];
/// `skip_txfm` CDFs by context (AVM `default_skip_txfm_cdfs`): the
/// skipped neighbours, plus [`SKIP_MODE_SKIP_CONTEXTS`] in a skip-mode block.
pub(crate) const SKIP: [[u16; 2]; 6] = [
    [6903, 0],
    [18452, 0],
    [28170, 0],
    [7156, 0],
    [20402, 0],
    [29448, 0],
];
/// `skip_txfm` context offset of a skip-mode block (AVM
/// `av2_get_skip_txfm_context`: `SKIP_CONTEXTS >> 1`).
pub(crate) const SKIP_MODE_SKIP_CONTEXTS: usize = 3;
/// Skip mode predicts with `MULTITAP_SHARP` whatever the frame's filter
/// (dav2d `decode_b`; AVM `av2_is_interp_needed` is false and
/// `read_mb_interp_filter` keeps the skip-mode default).
pub(crate) const SKIP_MODE_FILTER: InterpFilter = InterpFilter::Sharp;
/// Lossless inter blocks code one `lossless_tx_size` symbol (always 4×4);
/// AVM's defaults are one half for every size group.
pub(crate) const LOSSLESS_TX_SIZE: [u16; 2] = [16384, 0];
/// The `lossless_tx_size` symbol selecting 4×4 transforms.
pub(crate) const LOSSLESS_TX4_SYMBOL: usize = 0;
/// Largest `size_group_lookup` value (AVM: `min(3, log2(side / 4))`).
const MAX_SIZE_GROUP: u32 = 3;
/// The luma plane's index in per-plane arrays.
const LUMA: usize = 0;
/// The intra modes the final decision stage's screen tries
/// ([`BlockCoder::final_intra_screen`]): the smooth and non-directional
/// ones, cheapest to predict.
const FINAL_SCREEN_MODES: [Mode; 5] = [
    Mode::Dc,
    Mode::Smooth,
    Mode::SmoothVertical,
    Mode::SmoothHorizontal,
    Mode::Paeth,
];
/// The chroma planes' indices in per-plane arrays.
const CHROMA: [usize; 2] = [1, 2];
/// Side (log2) of one 4×4 mode-info unit.
const MI_LOG2: u32 = 2;
/// Most samples of one plane block (64×64 luma).
const MAX_PLANE_AREA: usize = 64 * 64;
/// Luma samples per unit of the skip estimate threshold (a 16×16 block).
const SKIP_ESTIMATE_AREA: f64 = 256.0;
/// Smallest transform side the texture-aware zero test runs on: below it
/// the exact SSE test settles most zero transforms and a forward transform
/// costs little more than the test (counted per P frame, `crowd_mot17_09`
/// 720p q181: the test catches 161 of 354 all-zero 16x16, 84 of 211 32x32
/// and 54 of 102 64x64 transforms at allowance 1, skipping no coded one).
const TEXTURE_ZERO_MIN_SIDE: usize = 16;
/// Coefficient contexts of a transform with no coded neighbours.
const EMPTY_CONTEXT: [u8; 16] = [0; 16];
/// Chance (of 256) that a random-decision block drops its residual.
const RANDOM_SKIP_CHANCE: u64 = 64;
/// Chance (of 256) that a random-decision block codes skip mode, where the
/// frame allows it.
const RANDOM_SKIP_MODE_CHANCE: u64 = 80;
/// Chance (of 256) that a random-decision NEWMV block at a whole-sample
/// vector codes it at whole samples, where the sequence allows flexible
/// MV resolution.
const RANDOM_WHOLE_SAMPLE_CHANCE: u64 = 128;
/// Eighth-sample vector components that are whole luma samples.
const LUMA_WHOLE_SAMPLE: i32 = 8;
/// Eighth-sample vector components that are whole samples in 4:2:0 chroma
/// (and so in luma).
const CHROMA_WHOLE_SAMPLE: i32 = 16;
/// The chroma planes.
const CHROMA_PLANES: [PlaneIndex; 2] = [PlaneIndex::U, PlaneIndex::V];
/// Chance (of 256) that a random-decision block splits its luma transform.
const RANDOM_SPLIT_CHANCE: u64 = 128;

/// `lossless_tx_size` model group of a block (AVM `size_group_lookup`).
pub(crate) fn lossless_size_group(block_log2: u32) -> usize {
    (block_log2 - MI_LOG2).min(MAX_SIZE_GROUP) as usize
}

/// How the luma transform layout of a lossy block is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SplitPolicy {
    /// One transform of the block size.
    Never,
    /// The cheaper of one transform and the 4-way split, by rate and distortion.
    RateDistortion,
    /// Always the 4-way split.
    Always,
}

impl SplitPolicy {
    /// The luma splits to try for a lossy block.
    fn splits(self) -> [Option<bool>; 2] {
        match self {
            Self::Never => [Some(false), None],
            Self::RateDistortion => [Some(false), Some(true)],
            Self::Always => [Some(true), None],
        }
    }
}

/// Which chroma-from-luma candidates an intra block tries once the
/// sequence enables the tool (every allowed intra block codes its flag).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CflSearch {
    /// The best signalled slopes.
    Explicit,
    /// The best signalled slopes or the implicit fit, whichever predicts
    /// better for its bits.
    WithImplicit,
}

/// The key of a cached luma prediction ([`BlockCoder::cache_luma`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CachedLuma {
    position: (usize, usize),
    size: usize,
    mv: (i32, i32),
    filter: InterpFilter,
    /// The reference rank it was predicted from.
    reference: u8,
}

/// The rank of the primary reference (`ReferenceChoice::single_index`):
/// the only one the partition planner's statistics measure.
const PRIMARY_RANK: u8 = 0;

/// How RD-trial rate estimates use the tile's adaptive models. (Adapting a
/// scratch copy symbol by symbol, `av2.estimate_adaptation`, was never
/// shipped and was removed 2026-12-03.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EstimateModels {
    /// Price with the live models as they stand (cheaper).
    Frozen,
    /// As `Frozen`, with coefficient levels priced by the fitted model
    /// (`av2.coeff_rate_model`, `coeff::rate_model`) instead of the walk.
    Modelled,
}

/// Frame-level choices of the block coder.
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent frame-level switches"
)]
pub(crate) struct CoderOptions {
    /// Update CDFs within the tile.
    pub adaptive_cdf: bool,
    /// Luma transform layout choice.
    pub split: SplitPolicy,
    /// How rate estimates in RD trials use the tile's models.
    pub estimates: EstimateModels,
    /// Luma transform layout choice of intra blocks.
    pub intra_split: SplitPolicy,
    /// Whether an intra block's winning coding is retried with `ADST_ADST`
    /// where the frame's transform set allows it.
    pub intra_type_retry: bool,
    /// Chroma from luma (`av2.cfl`): `None` when the sequence disables it.
    pub cfl: Option<CflSearch>,
    /// Lagrange multiplier per squared quantizer pixel step for residual RD
    /// (times `FramePlan::lambda_scale` past the largest qindex).
    pub lambda_per_step_squared: f64,
    /// The planned step over the coded one, √`FramePlan::lambda_scale`: 1
    /// unless the frame is planned past qindex 255. The plain levels and the
    /// zero bounds follow the planned step.
    pub headroom_step: f32,
    /// Quantizer rounding offsets in 1/128 step ([`transform::quantize`]),
    /// by plane kind and transform size.
    pub rounding: PlaneRounding,
    /// The frame's quantizer offsets (header `quant_deltas`).
    pub quant_deltas: QuantDeltas,
    /// Quantizer matrix levels `[qm_y, qm_uv]` (0..=15; 15 = flat/off).
    pub qm_levels: [u8; 2],
    /// The frame codes superblock quantizer deltas (`delta_q_present`,
    /// [`crate::delta_q`]): blocks follow [`BlockCoder::set_block_offset`].
    pub delta_q: bool,
    /// The frame's interpolation filter mode (inter pictures).
    pub filter: FrameFilter,
    /// Inter-picture blocks may code skip mode (`skip_mode_flag`), each
    /// ranking this many leading entries of its skip-mode list; `None`
    /// when the frame does not enable it.
    pub skip_mode: Option<usize>,
    /// How a switchable frame's blocks choose their filter.
    pub filter_search: FilterSearch,
    /// How intra modes and layouts are searched.
    pub intra: IntraSearch,
    /// An inter block tries the split luma layout only when its unsplit
    /// luma coding has at least this many nonzero levels (0: always).
    pub inter_split_min_nonzero: usize,
    /// Inter blocks whose prediction error (all planes) is below this many
    /// λ per [`SKIP_ESTIMATE_AREA`] luma samples are coded as skipped
    /// without residual trials, or `None` to always run them
    /// (`av2.skip_estimate`).
    pub skip_estimate: Option<f32>,
    /// Chroma squared error in luma units in the inter block decisions,
    /// chroma trimming and the chroma trellis ([`crate::chroma_weight`]).
    pub chroma_weight: f64,
    /// How CDEF strengths are chosen.
    pub cdef: CdefMode,
    /// The sequence enables CCSO: lossy frames code unit flags, chosen with
    /// the frame's filters after CDEF.
    pub ccso: bool,
    /// The sequence's implicit intra tools (edge filter, IBP).
    pub intra_tools: IntraTools,
    /// The frame's reduced transform set.
    pub tx_set: TxSetMode,
    /// How the frame codes lossy luma levels: hidden DC parities
    /// (`allow_parity_hiding`, [`coeff::parity`]) or trellis-coded
    /// quantisation (`tcq_mode`, [`coeff::tcq`]).
    pub levels: LevelCoding,
    /// The TCQ search's path pruning margin in bits (`av2.tcq_prune_bits`),
    /// or `None` for the exact search.
    pub tcq_prune_bits: Option<f32>,
    /// Trailing-level trimming ([`Trim`]), or `None` for none. Transforms
    /// the trellis quantises are not trimmed.
    pub trim: Option<TrimOptions>,
    /// Trellis quantisation of the coded transforms (`quant.trellis`), or
    /// `None` for none.
    /// The frame's trellis quantisation (`quant.*` engine params,
    /// `docs/handoff/trellis.md`): the coded transforms' levels are chosen
    /// together by distortion plus λ times their bits under the tile's
    /// current probabilities ([`TrellisQuantizer`]); a chroma scale of
    /// `None` leaves chroma to the plain quantiser (and trimming).
    pub trellis: Option<nc_encoder::TrellisSettings>,
    /// Inter luma pre-transform skip, or `None` for none.
    pub pre_tx_skip: Option<PreTxSkip>,
    /// P-frame texture-aware zero test of large `DCT_DCT` transforms, at
    /// this AC energy allowance, or `None` for none.
    pub zero_test_texture_scale: Option<f32>,
    /// The sequence's motion-vector reference lists.
    pub reference_lists: ListConfig,
    /// How NEWMV blocks choose their precision where the sequence enables
    /// flexible MV resolution (`enable_flex_mvres`: every NEWMV block
    /// then codes its precision); `None` where it does not.
    pub flex_mv: Option<FlexMvSearch>,
}

/// How a plane coding quantises its transforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quantisation {
    /// The dead-zone quantiser and trimming: the rate-distortion trials.
    Plain,
    /// The trellis where the frame has one: the block mode decision chose,
    /// coded again before it is written (as HEVC's winner-only trellis).
    /// Trials stay cheap; most P blocks end up skipped and never pay for a
    /// trellis.
    Final,
}

/// Whether [`BlockCoder::write_inter`] writes the block's motion signalling.
///
/// Speed heuristic: the residual trials of one inter block (skipped, each
/// luma layout, the retyped winner) price it `Omitted`. Every one of them
/// codes the same inter mode, DRL index, vector and filter after the skip
/// flag, so those bits cancel in their comparison; only the rate of the
/// motion symbols themselves is skipped (their models are distinct from the
/// skip flag's and the coefficients', so even adaptive estimates price the
/// rest alike). Trials comparing different signallings (skip mode against a
/// single reference) write it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MotionSyntax {
    Written,
    Omitted,
}

/// What [`Quantizer::code`] does with a transform besides choosing its
/// levels.
enum Output<'a, 'b> {
    /// Reconstruct its samples (prediction plus dequantized residual).
    Reconstruct(&'a mut PlaneViewMut<'b>),
    /// Add exact reconstruction error to a trial's distortion. With no
    /// coded residual, the prediction's error supplies the same value.
    Measure(&'a mut PlaneViewMut<'b>, &'a mut u64),
}

impl Output<'_, '_> {
    fn without_residual(
        self,
        dsp: &Dsp,
        block: BlockSize,
        source: &PlaneView<'_>,
        prediction: &PlaneView<'_>,
        prediction_sse: Option<u32>,
    ) {
        match self {
            Self::Reconstruct(reconstructed) => dsp.copy_plane(prediction, reconstructed),
            Self::Measure(_, distortion) => {
                let sse =
                    prediction_sse.unwrap_or_else(|| dsp.variance(block, source, prediction).sse);
                *distortion += u64::from(sse);
            }
        }
    }
}

/// What the trellis prices one transform's levels with: the tile's writer
/// (its current probabilities) and the contexts and transform set the
/// transform will be coded with.
struct RateSource<'a> {
    writer: &'a mut Writer,
    context: coeff::Context,
    set: TxSetMode,
}

/// What an inter coding knows of one transform's forward transform. The
/// final coding of the winning block ([`Quantisation::Final`]) requantizes
/// what its trial kept instead of forming the residual and transforming
/// again: the same source, prediction and type give the same coefficients.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Forward {
    /// Not transformed yet.
    #[default]
    Missing,
    /// Settled as all-zero by the zero test, for this type.
    Zero(TxType),
    /// Transformed with this type; the coefficients are kept.
    Transformed(TxType),
}

impl Forward {
    /// The type this transform was settled or transformed with.
    fn tx_type(self) -> Option<TxType> {
        match self {
            Self::Missing => None,
            Self::Zero(tx_type) | Self::Transformed(tx_type) => Some(tx_type),
        }
    }
}

/// One transform's place in a coding's forward cache: its [`Forward`]
/// state and its coefficient storage ([`crate::tx_size::TxSize::coded_len`] values).
struct ForwardSlot<'a> {
    state: &'a mut Forward,
    coefficients: &'a mut [i32],
}

/// The per-block filter choice of a switchable frame: each inter block's
/// luma is predicted with `EIGHTTAP_REGULAR` and then with each candidate,
/// and the filter with the least prediction error plus the psychovisual
/// term (`decision.psy_strength`, [`nc_encoder::psy_penalty`]) plus
/// λ·symbol bits wins; the residual trials run once, on the winner.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FilterSearch {
    /// The filters tried besides `EIGHTTAP_REGULAR`, in order.
    pub candidates: &'static [InterpFilter],
    /// The largest fraction of the regular prediction's luma error a
    /// candidate is assumed to remove. A candidate whose extra symbol cost
    /// (λ·bits) exceeds that gain is not predicted. At 1 this only skips
    /// candidates that cannot win; lower values skip blocks whose
    /// prediction error is small next to the rate difference.
    pub max_gain: f64,
    /// Strength of the psychovisual term (0: prediction error alone).
    pub psy_strength: f32,
}

/// The intra mode and transform-layout search of a block.
#[derive(Debug, Clone, Copy)]
pub(crate) struct IntraSearch {
    /// Blocks whose DC prediction settles under this gate keep DC luma
    /// without ranking (off: every block ranks).
    pub flat: FlatGate,
    /// The luma modes ranked.
    pub modes: LumaCandidates,
    /// Intra mode pairs, best by prediction SATD, given full transform RD.
    pub rd_candidates: usize,
    /// How the best direction's angle deltas are searched.
    pub delta_search: nc_encoder::AngleDeltaSearch,
    /// Leading entries of each chroma list ranked (13: all).
    pub chroma_candidates: usize,
}

/// The luma modes an intra block ranks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LumaCandidates {
    /// The engine's shared set ([`IntraModeSet`]) plus the above and left
    /// neighbours' modes; DC only means no search.
    Shared(IntraModeSet),
    /// Every non-directional mode and nominal direction, then the best
    /// direction's angle deltas ([`IntraSearch::delta_search`]).
    AllDirections,
}

/// How the coder chooses the frame's CDEF strengths.
#[derive(Debug, Clone, Copy)]
pub(crate) enum CdefMode {
    /// The quantiser model's single strength set, each plane kept where it
    /// lowers the error sampled on every this many rows of 8x8 units
    /// ([`cdef::choose_and_filter`]).
    Model(usize),
    /// The strength search with per-filter-block indices
    /// ([`cdef::search_and_filter`]).
    Search(cdef::SearchOptions),
}

/// One coding of a block, boxed: trials pass codings around by value
/// (pool, best so far, chosen), and moving the ~400-byte struct itself was
/// a memcpy each time (about 1% of Jetson time in `encode_inter`).
type Coded = Box<BlockCoding>;

/// The winning luma rank already coded as one DCT, before layout search.
#[derive(Debug, Default)]
struct RankedLuma {
    winner: Option<(Mode, LevelStats, u64)>,
    levels: Vec<i32>,
    pixels: Vec<u8>,
}

/// One coding of a block: per plane, the levels of each transform
/// (concatenated in coding order, [`crate::tx_size::TxSize::coded_len`] each), the type of
/// each luma transform (chroma is DCT-only) and the reconstructed samples
/// (raster at the plane block side).
#[derive(Debug, Default)]
struct BlockCoding {
    levels: [Vec<i32>; 3],
    /// Per plane, each transform's [`LevelStats`], kept in step with
    /// `levels` so that rate estimates and the write skip their passes.
    stats: [Vec<LevelStats>; 3],
    luma_types: Vec<TxType>,
    pixels: [Vec<u8>; 3],
    /// Per plane, each transform's forward transform as the inter trials
    /// left it, and the coefficients (laid out as `levels`).
    forward: [Vec<Forward>; 3],
    coefficients: [Vec<i32>; 3],
    distortion: u64,
    /// The layout the buffers are sized for.
    layout: Option<Layout>,
}

impl BlockCoding {
    /// Size the buffers for `layout`. Old contents are kept: coding a layout
    /// overwrites every level and sample, so clearing them would be wasted.
    fn reset(&mut self, layout: Layout) {
        if self.layout != Some(layout) {
            for plane in 0..3 {
                let tx = layout.tx(plane);
                let count = 1 << (2 * (layout.plane_log2(plane) - tx.log2()));
                self.levels[plane].resize(count * tx.coded_len(), 0);
                self.stats[plane].resize(count, LevelStats::EMPTY);
                self.pixels[plane].resize(1 << (2 * layout.plane_log2(plane)), 0);
            }
            self.luma_types
                .resize(self.stats[LUMA].len(), TxType::DctDct);
            self.layout = Some(layout);
        }
        for stats in &mut self.stats {
            stats.fill(LevelStats::EMPTY);
        }
        self.luma_types.fill(TxType::DctDct);
        self.distortion = 0;
    }

    /// The inter trial's forward cache is needed only by a later trellis.
    fn prepare_forward(&mut self, plane: usize, len: usize) {
        let count = self.stats[plane].len();
        self.coefficients[plane].resize(count * len, 0);
        self.forward[plane].resize(count, Forward::Missing);
        self.forward[plane].fill(Forward::Missing);
    }

    fn is_zero(&self) -> bool {
        (0..self.stats.len()).all(|plane| self.plane_is_zero(plane))
    }

    fn plane_is_zero(&self, plane: usize) -> bool {
        self.stats[plane].iter().all(|stats| stats.eob() == 0)
    }

    fn tx_levels(&self, layout: Layout, plane: usize, index: usize) -> &[i32] {
        let len = layout.tx(plane).coded_len();
        &self.levels[plane][index * len..(index + 1) * len]
    }

    /// Count this coding's transform blocks in the open node trials'
    /// summaries (`CodecBackend::node_trial_summary`): nothing is walked
    /// outside a trial.
    fn note_in(&self, layout: Layout, summaries: &mut nc_encoder::TrialSummaries) {
        if !summaries.recording() {
            return;
        }
        for (plane, stats) in self.stats.iter().enumerate() {
            let luma_log2 = (plane == LUMA).then(|| layout.tx(plane).log2() as u8);
            for (index, stats) in stats.iter().enumerate() {
                if stats.eob() > 0 {
                    summaries.note_block(luma_log2, || {
                        self.tx_levels(layout, plane, index)
                            .iter()
                            .filter(|&&level| level != 0)
                            .count()
                    });
                }
            }
        }
    }
}

/// Encoder state of one tile.
#[derive(Debug)]
pub(crate) struct BlockCoder {
    /// The frame's base qindex (lossless test, coefficient models, CDEF).
    qindex: u8,
    /// The qindex of the block being coded (its quantizers and λ): the
    /// frame's, or its superblock's with [`CoderOptions::delta_q`].
    block_qindex: u8,
    /// The superblock quantizer deltas' state ([`crate::delta_q`]).
    superblock_qindex: SuperblockQindex,
    key: bool,
    options: CoderOptions,
    /// Chroma squared error in luma units for the block decisions
    /// ([`CoderOptions::chroma_weight`]).
    chroma_weight: f64,
    writer: Writer,
    /// The chroma coefficient rate of the current inter block's trials, in
    /// 1/512 bit, once one trial has priced it ([`Self::write_coefficients`]).
    inter_chroma_q9: Option<u32>,
    partitions: PartitionWriter,
    state: BlockState,
    quantizer: Quantizer,
    /// Inter prediction of the current block, per plane.
    prediction: [Vec<u8>; 3],
    /// A skip-mode candidate's prediction, per plane (swapped into
    /// `prediction` when it wins).
    skip_prediction: [Vec<u8>; 3],
    /// The second vector's prediction of a ranked skip-mode candidate
    /// ([`Self::predict_skip_mode`]).
    skip_second: Vec<u8>,
    /// Exact compound prediction buffers.
    compound: crate::prediction::CompoundScratch,
    /// The engine's exact luma prediction of the block it is about to code
    /// ([`Self::cache_luma`]), reused instead of predicting it again.
    cached_luma: Option<(CachedLuma, u32)>,
    /// The partition planner's luma SSE of the block it is about to code
    /// predicted from the primary reference with a whole-sample vector
    /// ([`Self::cache_planned_luma`]): its position, side, vector and SSE.
    planned_luma: Option<(CachedLuma, u32)>,
    /// The reference rank the engine is deciding for, and the next inter
    /// block predicts from ([`Self::select_reference`]).
    reference: u8,
    cached_luma_samples: Vec<u8>,
    /// One filter candidate's luma prediction ([`Self::choose_filter`]).
    filter_trial: Vec<u8>,
    /// Fixed probabilities of the per-block filter symbol.
    filter_symbols: FilterSymbols,
    /// The leaf choices a replayed re-code hands back, and those coded.
    leaf_choices: LeafChoiceSlots,
    /// Prediction and reconstruction of the current transform.
    tx_prediction: Vec<u8>,
    /// The chroma-from-luma prediction (U, V) of the block on trial
    /// ([`Self::choose_cfl`]), which its chroma coding reads.
    cfl_prediction: Box<[[u8; cfl::MAX_SIDE * cfl::MAX_SIDE]; 2]>,
    /// The chroma-from-luma trial's block scratch and the chosen chroma's
    /// samples it may restore.
    cfl_block: Box<CflBlock>,
    cfl_kept: Box<[[u8; cfl::MAX_SIDE * cfl::MAX_SIDE]; 2]>,
    /// One intra mode candidate's prediction, reused across candidates.
    mode_trial: Vec<u8>,
    /// Intra edge arrays and the sequence's intra tools, reused across
    /// predictions.
    edges: IntraPredictor,
    tx_reconstruction: Vec<u8>,
    /// The final decision stage's last intra screen: the winner's luma
    /// prediction and the block it predicts.
    final_intra: nc_encoder::IntraScreen,
    /// Levels of one ranked intra candidate's transform.
    rank_levels: Vec<i32>,
    ranked_luma: RankedLuma,
    /// Reusable codings, so trials do not allocate ([`Self::take_coded`]).
    pool: Vec<Coded>,
    /// Test-only random syntax choices (`debug.random_decisions`).
    random: Option<DebugRng>,
    /// Each filter block's CDEF strength set; coded filter blocks hold a
    /// placeholder until [`Self::cdef`] chooses.
    cdef_indices: StrengthIndices,
    /// The frame's CDEF parameters, once [`Self::cdef`] has chosen them.
    cdef_params: CdefParams,
    /// Each CCSO unit's flags, once [`Self::ccso`] has chosen them.
    ccso_flags: UnitFlags,
    /// The frame's CCSO parameters, once [`Self::ccso`] has chosen them.
    ccso_params: CcsoParams,
    /// The symbols deferred until the filters are chosen, in coding order.
    deferred: Vec<DeferredSymbol>,
    /// The open RD partition trials ([`Self::begin_node_trial`]).
    node_trials: node_trial::NodeTrials,
    /// What each open node trial coded (`CodecBackend::node_trial_summary`),
    /// counted as blocks are recorded.
    trial_summaries: nc_encoder::TrialSummaries,
    /// The block last coded is an inter block without residual.
    last_inter_skipped: bool,
    /// What the block last coded was coded as (`CodecBackend::kept_leaf`),
    /// by position.
    kept_leaf: Option<((usize, usize), nc_encoder::KeptLeaf)>,
    /// The block armed as a skip, with its vector ([`Self::arm_skip`]):
    /// its coding writes syntax and records state only.
    armed_skip: Option<((usize, usize), (i32, i32))>,
    /// The tile's coded and skipped units so far, for its skip share.
    units: UnitCount,
}

/// Coded 8x8 units of a tile and those whose block skipped its residual
/// (`CodecBackend::coded_skip_share`), counted by the encoder as it records
/// blocks: one add per block, no walk of the grid when the tile ends, and
/// nothing in the decoder, which shares [`BlockState::record`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct UnitCount {
    coded: usize,
    skipped: usize,
}

impl UnitCount {
    /// The skipped share of the coded units (0 with none coded).
    fn share(self) -> f32 {
        self.skipped as f32 / self.coded.max(1) as f32
    }
}

/// A symbol the block coder defers until the frame's filters are chosen.
#[derive(Debug, Clone, Copy)]
enum DeferredSymbol {
    /// The CDEF strength index of the filter block at this luma sample.
    Cdef((usize, usize)),
    /// The CCSO flags of the unit at this luma sample.
    Ccso((usize, usize)),
}

impl BlockCoder {
    /// Start a tile of `width` x `height` at `qindex`. An adapting tile
    /// starts from `inherited` models (cross-frame context) or the defaults.
    /// # Errors
    /// Rejects unsupported dimensions.
    pub fn new(
        (width, height): (usize, usize),
        qindex: u8,
        key: bool,
        options: &CoderOptions,
        inherited: Option<&TileCdfs>,
        random: Option<DebugRng>,
    ) -> Result<Self> {
        let options = *options;
        let mut writer = Writer::new();
        if options.adaptive_cdf {
            match inherited {
                Some(models) => writer.adapt_from(models.clone()),
                None => writer.enable_adaptation(qindex),
            }
            // Rate estimates price TCQ's models from a shared view, so a TCQ
            // frame builds them before its first block.
            if options.levels == LevelCoding::Tcq
                && let Some(models) = writer.live_models()
            {
                models.tcq();
            }
            match options.estimates {
                EstimateModels::Frozen => writer.freeze_estimates(),
                EstimateModels::Modelled => {
                    writer.freeze_estimates();
                    writer.model_coefficient_levels();
                }
            }
        }
        // Strength indices and CCSO flags are chosen after reconstruction:
        // defer them.
        if (matches!(options.cdef, CdefMode::Search(_)) || options.ccso) && qindex != 0 {
            writer.record();
        }
        let chroma_weight = options.chroma_weight;
        Ok(Self {
            qindex,
            block_qindex: qindex,
            superblock_qindex: SuperblockQindex::new(qindex, options.delta_q.then_some(0)),
            key,
            options,
            chroma_weight,
            writer,
            inter_chroma_q9: None,
            partitions: PartitionWriter::new(width, height)?,
            state: BlockState::new(width, height, options.reference_lists)?,
            quantizer: Quantizer::new(
                qindex,
                options.rounding,
                quantizer_settings(&options, qindex),
                !key,
                options.zero_test_texture_scale.filter(|_| !key),
                options.qm_levels,
            ),
            prediction: Default::default(),
            skip_prediction: Default::default(),
            skip_second: Vec::new(),
            compound: crate::prediction::CompoundScratch::default(),
            cached_luma: None,
            planned_luma: None,
            reference: 0,
            cached_luma_samples: Vec::with_capacity(MAX_PLANE_AREA),
            filter_trial: vec![0; MAX_PLANE_AREA],
            filter_symbols: FilterSymbols::new(),
            leaf_choices: LeafChoiceSlots::default(),
            tx_prediction: vec![0; MAX_PLANE_AREA],
            cfl_prediction: Box::new([[0; cfl::MAX_SIDE * cfl::MAX_SIDE]; 2]),
            cfl_block: CflBlock::new(),
            cfl_kept: Box::new([[0; cfl::MAX_SIDE * cfl::MAX_SIDE]; 2]),
            mode_trial: vec![0; MAX_PLANE_AREA],
            edges: IntraPredictor::new(options.intra_tools),
            tx_reconstruction: vec![0; MAX_PLANE_AREA],
            final_intra: nc_encoder::IntraScreen::default(),
            rank_levels: Vec::new(),
            ranked_luma: RankedLuma::default(),
            pool: Vec::new(),
            random,
            cdef_indices: StrengthIndices::new(width, height),
            cdef_params: CdefParams::OFF,
            ccso_flags: UnitFlags::new(width, height),
            ccso_params: CcsoParams::OFF,
            deferred: Vec::new(),
            node_trials: node_trial::NodeTrials::default(),
            trial_summaries: nc_encoder::TrialSummaries::default(),
            last_inter_skipped: false,
            kept_leaf: None,
            armed_skip: None,
            units: UnitCount::default(),
        })
    }

    /// Name the frame's references by their distances from the current
    /// picture, in rank order (one, or two with a second reference).
    /// # Errors
    /// Rejects a count outside 1..=2 and non-positive distances.
    pub fn set_reference_distances(&mut self, distances: &[i32]) -> Result<()> {
        self.state.motion.set_reference_distances(distances)
    }

    /// Predict the next inter blocks, and price their candidates, from
    /// reference rank `reference`.
    pub fn select_reference(&mut self, reference: u8) {
        self.reference = reference;
    }

    /// The motion candidates of the block of side `size` at `(x, y)` into
    /// the selected reference.
    pub fn candidates(&self, x: usize, y: usize, size: usize) -> Result<Candidates> {
        self.state.motion.candidates_for(x, y, size, self.reference)
    }

    /// Approximate bits of the prediction-type syntax of a block:
    /// `intra_inter`, plus DC modes for an intra block, or the reference
    /// symbol of an inter block in a two-reference frame.
    pub fn prediction_type_bits(&self, x: usize, y: usize, size: usize, is_inter: bool) -> f32 {
        let context = self.state.intra_inter_context(x, y, size);
        let mut bits = symbol_bits(&IS_INTER[context], usize::from(is_inter));
        if !is_inter {
            let (above, left) = self.state.mode_neighbours(x, y, size);
            bits += intra_modes::dc_bits(above, left);
        } else if self.state.motion.reference_count() > 1 {
            let context = self.state.single_reference_context(x, y, size);
            bits += symbol_bits(&SINGLE_REF[context][0], usize::from(self.reference == 0));
        }
        bits
    }

    /// Bits of the cheapest inter leaf under the current probabilities,
    /// each symbol at its cheapest context: `is_inter` 1, `skip_txfm` 1
    /// (outside skip mode) and the cheapest reuse of a candidate vector
    /// ([`mv_refs::cheapest_reuse_bits`]). Every leaf pays at least this
    /// however it is predicted, so four children pay it four times.
    pub fn cheapest_leaf_bits(&self) -> f32 {
        fn cheapest(bits: impl Iterator<Item = f32>) -> f32 {
            bits.fold(f32::INFINITY, f32::min)
        }
        let writer = &self.writer;
        let is_inter = cheapest((0..IS_INTER.len()).map(|context| {
            symbol_bits(
                &writer.current(&IS_INTER[context], |m| &m.is_inter[context]),
                1,
            )
        }));
        let skip = cheapest((0..SKIP_MODE_SKIP_CONTEXTS).map(|context| {
            symbol_bits(
                &writer.current(&SKIP[context], |m| &m.block_skip[context]),
                1,
            )
        }));
        is_inter + skip + mv_refs::cheapest_reuse_bits(writer)
    }

    /// Approximate bits of the partition decision for a square node.
    pub fn partition_bits(&self, x: usize, y: usize, size: usize, split: bool) -> f32 {
        self.partitions.bits(x, y, size, split)
    }

    /// Start the superblock whose top-left sample is `(x, y)`.
    /// # Errors
    /// Rejects a position off the superblock grid.
    pub fn begin_superblock(&mut self, x: usize, y: usize) -> Result<()> {
        self.superblock_qindex.start_superblock();
        self.partitions.begin_superblock(x);
        self.state.motion.begin_superblock(x, y)
    }

    /// Code the next block `offset` native qindex steps from the frame's:
    /// the first block of a superblock sets the superblock's qindex (with
    /// [`CoderOptions::delta_q`]), later ones inherit it.
    pub fn set_block_offset(&mut self, offset: i16) {
        let qindex = self.superblock_qindex.block_qindex(self.qindex, offset);
        self.quantize_at(qindex);
    }

    /// Point the quantizers and λ at `qindex`.
    fn quantize_at(&mut self, qindex: u8) {
        if qindex != self.block_qindex {
            self.block_qindex = qindex;
            self.quantizer
                .configure(quantizer_settings(&self.options, qindex));
        }
    }

    /// The superblock quantizer delta of a block of side `size` whose
    /// `skip_txfm` is `skip`, after its CDEF index (AVM
    /// `read_delta_q_params`). Trials price it; [`Self::commit_delta_q`]
    /// records it once the block is final.
    fn write_delta_q(&mut self, size: usize, skip: bool) -> Result<()> {
        if self
            .superblock_qindex
            .codes_delta(size == crate::partition::SUPERBLOCK, skip)
        {
            self.superblock_qindex
                .write(&mut self.writer, self.block_qindex)?;
        }
        Ok(())
    }

    /// The block of side `size` (`skip`: skipped) is final: a superblock's
    /// first block that coded no delta keeps the inherited qindex, which
    /// AV2 deblocking then reads as the block's own.
    fn commit_delta_q(&mut self, size: usize, skip: bool) {
        let coded = self
            .superblock_qindex
            .codes_delta(size == crate::partition::SUPERBLOCK, skip);
        self.superblock_qindex.commit(self.block_qindex, coded);
        self.quantize_at(self.superblock_qindex.current());
    }

    /// Code the engine's partition decision for a square node.
    /// # Errors
    /// Rejects decisions the syntax cannot express.
    pub fn write_partition(&mut self, x: usize, y: usize, size: usize, split: bool) -> Result<()> {
        self.partitions.write(&mut self.writer, x, y, size, split)
    }

    /// Squared-error cost of one bit.
    /// How this frame codes a transform of type `tx_type`.
    fn coding_kind(&self, tx_type: TxType) -> coeff::Kind {
        coeff::Kind {
            set: self.options.tx_set,
            tx_type,
            levels: self.options.levels,
        }
    }

    /// λ of the block being coded (at its own qindex).
    pub fn lambda(&self) -> f64 {
        self.lambda_at(self.block_qindex)
    }

    /// λ of a block at `qindex`.
    fn lambda_at(&self, qindex: u8) -> f64 {
        let step = pixel_step(qindex);
        self.options.lambda_per_step_squared * step * step
    }

    fn lossless(&self) -> bool {
        self.qindex == 0
    }

    /// The transform layouts to try for a block of side `1 << block_log2`.
    fn layouts(&mut self, block_log2: u32) -> [Option<Layout>; 2] {
        if let Some(layout) = self.leaf_choices.replayed_layout() {
            return [Some(layout), None];
        }
        self.layouts_by(block_log2, self.options.split)
    }

    /// The luma layouts an intra block tries ([`CoderOptions::intra_split`]).
    fn intra_layouts(&mut self, block_log2: u32) -> [Option<Layout>; 2] {
        if let Some(layout) = self.leaf_choices.replayed_layout() {
            return [Some(layout), None];
        }
        self.layouts_by(block_log2, self.options.intra_split)
    }

    fn layouts_by(&mut self, block_log2: u32, policy: SplitPolicy) -> [Option<Layout>; 2] {
        if self.lossless() {
            return [Some(Layout::lossless(block_log2)), None];
        }
        let splits = match self.random.as_mut() {
            Some(random) => [Some(random.chance(RANDOM_SPLIT_CHANCE)), None],
            None => policy.splits(),
        };
        splits.map(|split| split.map(|split| Layout::lossy(block_log2, split)))
    }

    /// A recycled coding already sized for `layout`, or a new one. Taking a
    /// coding of another layout instead meant resizing (zero-filling) its
    /// buffers, and the next block of that layout then missed in turn
    /// (~1% of x86 instructions in `memset`); the pool instead keeps a few
    /// codings of each layout, a bounded set.
    fn take_coded(&mut self, layout: Layout) -> Coded {
        let same = self.pool.iter().rposition(|c| c.layout == Some(layout));
        let mut coded = match same {
            Some(index) => self.pool.swap_remove(index),
            None => Coded::default(),
        };
        coded.reset(layout);
        coded
    }

    fn recycle(&mut self, coded: Coded) {
        self.pool.push(coded);
    }

    /// Bits the tile's coding holds so far (`CodecBackend::coded_bits`).
    pub(crate) fn coded_bits(&mut self) -> f64 {
        self.writer.coded_bits()
    }

    /// The next block replays `choices` (`CodecBackend::replay_leaf_choices`).
    pub fn replay_leaf_choices(&mut self, choices: Av2LeafChoices) {
        self.leaf_choices.replay(choices);
    }

    /// The choices of the block coded last.
    pub fn coded_leaf_choices(&self) -> Av2LeafChoices {
        self.leaf_choices.coded()
    }

    /// `write_cdef` for the block at (`x`, `y`), after its skip flag: the
    /// first non-skipped block of a filter block holds its CDEF strength
    /// index, deferred until [`Self::cdef`] has chosen it. Lossless frames
    /// have no CDEF syntax.
    fn cdef_index(&mut self, (x, y): (usize, usize), skip: bool) {
        if self.lossless() || !self.cdef_indices.codes_index(x, y, skip) {
            return;
        }
        self.cdef_indices.set(x, y, Some(0));
        if matches!(self.options.cdef, CdefMode::Search(_)) && self.writer.defer() {
            self.deferred.push(DeferredSymbol::Cdef((x, y)));
        }
    }

    /// `write_ccso`, after the CDEF index: the unit's first block codes its
    /// flags, deferred until [`Self::ccso`] has chosen them.
    fn ccso_flags(&mut self, (x, y): (usize, usize)) {
        if self.options.ccso
            && !self.lossless()
            && UnitFlags::codes_flags(x, y)
            && self.writer.defer()
        {
            self.deferred.push(DeferredSymbol::Ccso((x, y)));
        }
    }

    /// Deblock the finished reconstruction `recon` of this tile with the
    /// caller's (clear) edge map `map`, which it leaves clear.
    pub fn deblock(
        &self,
        recon: &mut Picture,
        params: DeblockParams,
        map: &mut crate::deblock::EdgeMap,
    ) {
        crate::deblock::filter_picture(recon, &self.state.edges, params, &self.quantizer.dsp, map);
    }

    /// Choose this tile's CDEF parameters (and, in search mode, each filter
    /// block's strength index) and filter the deblocked reconstruction
    /// `recon` with them, or only choose them where `output` says nothing
    /// reads the picture. Random-decision tiles take random choices instead
    /// (and always filter).
    pub fn cdef(
        &mut self,
        source: &mut nc_common::SourceFetch<'_>,
        recon: &mut Picture,
        (intra, output): (bool, cdef::CdefOutput),
        scratch: &mut cdef::CdefScratch,
    ) -> CdefParams {
        if self.lossless() {
            return CdefParams::OFF;
        }
        // Frame-level filter: the frame's λ, whatever the last block's was.
        let lambda = self.lambda_at(self.qindex);
        let dsp = &self.quantizer.dsp;
        let step = cdef_model_step(self.qindex);
        self.cdef_params = match (self.random.as_mut(), self.options.cdef) {
            (Some(random), mode) => {
                let search = matches!(mode, CdefMode::Search(_));
                let params = cdef::random_params(random, search);
                if search {
                    cdef::random_indices(random, params, &mut self.cdef_indices);
                }
                let blocks = (&self.state, &self.cdef_indices);
                let passes_over = params.passes_over(true);
                cdef::filter_picture(
                    recon,
                    |x, y| cdef::skipped_or_set(blocks, passes_over, (x, y)),
                    params,
                    dsp.at(BitDepth::EIGHT),
                    scratch.unsearched_source(),
                );
                params
            }
            (None, CdefMode::Model(check_row_period)) => cdef::choose_and_filter(
                source,
                recon,
                (&self.state, &self.cdef_indices),
                (step, intra, check_row_period),
                output,
                dsp,
                scratch,
            ),
            (None, CdefMode::Search(options)) => cdef::search_and_filter(
                source,
                recon,
                &self.state,
                &mut self.cdef_indices,
                step,
                intra,
                (options, output),
                lambda,
                dsp,
                scratch,
            ),
        };
        self.cdef_params
    }

    /// Code `previous`'s CDEF choice ([`cdef::CdefChoice`]) without a
    /// search, filtering `recon` with it only where `output` says something
    /// reads the picture. Lossless frames have no CDEF.
    pub fn reuse_cdef(
        &mut self,
        recon: &mut Picture,
        previous: &cdef::CdefChoice,
        output: cdef::CdefOutput,
        scratch: &mut cdef::CdefScratch,
    ) -> CdefParams {
        if self.lossless() {
            return CdefParams::OFF;
        }
        // Several sets code per-block indices, which only a searching
        // stream defers until the choice is made (`cdef_index`).
        debug_assert!(
            previous.params.sets().len() <= 1 || matches!(self.options.cdef, CdefMode::Search(_)),
            "a reused multi-set choice needs deferred indices"
        );
        self.cdef_params = previous.params;
        let sets = previous.params.sets().len();
        self.cdef_indices.reuse(&previous.indices, sets);
        if output == cdef::CdefOutput::Filtered {
            let blocks = (&self.state, &self.cdef_indices);
            let passes_over = self.cdef_params.passes_over(true);
            cdef::filter_picture(
                recon,
                |x, y| cdef::skipped_or_set(blocks, passes_over, (x, y)),
                self.cdef_params,
                self.quantizer.dsp.at(BitDepth::EIGHT),
                scratch.unsearched_source(),
            );
        }
        self.cdef_params
    }

    /// This tile's CDEF choice, for later frames to reuse.
    pub fn cdef_choice(&self) -> cdef::CdefChoice {
        cdef::CdefChoice {
            params: self.cdef_params,
            indices: self.cdef_indices.clone(),
        }
    }

    /// Each filter block's CDEF strengths after [`Self::cdef`] (`None`:
    /// passed over), whether they came from the search (not the model or
    /// random decisions), and each block's share of 8×8 units CDEF filters
    /// (0: the search had nothing to measure there).
    pub fn cdef_choices(&self) -> (Vec<Option<cdef::StrengthSet>>, bool, Vec<f32>) {
        let searched = self.random.is_none() && matches!(self.options.cdef, CdefMode::Search(_));
        (
            self.cdef_indices.chosen_sets(&self.cdef_params),
            searched,
            self.cdef_indices.filtered_shares(&self.state),
        )
    }

    /// Whether this tile takes random decisions (`debug.random_decisions`),
    /// which exercise CCSO's syntax whatever the search controls say.
    pub fn random_decisions(&self) -> bool {
        self.random.is_some()
    }

    /// Choose this tile's CCSO filters ([`ccso_search::choose`], or random
    /// ones for random-decision tiles) from the CDEF-filtered
    /// reconstruction `recon` and `source` under the search `controls`
    /// (none: the frame codes no CCSO), and filter `recon`, classifying on
    /// `deblocked`, the luma before CDEF.
    pub fn ccso(
        &mut self,
        source: &mut nc_common::SourceFetch<'_>,
        recon: &mut Picture,
        deblocked: &CcsoSource,
        (controls, dsp): (Option<ccso_search::SearchControls>, &Dsp),
    ) -> CcsoParams {
        if !self.options.ccso || self.lossless() {
            return CcsoParams::OFF;
        }
        self.ccso_params = if let Some(random) = self.random.as_mut() {
            let params = ccso::random_params(random);
            ccso::random_flags(random, &params, &mut self.ccso_flags);
            params
        } else {
            let Some(controls) = controls else {
                return CcsoParams::OFF;
            };
            let lambda = self.lambda_at(self.qindex);
            ccso_search::choose(
                source,
                recon,
                deblocked,
                &mut self.ccso_flags,
                (lambda, self.chroma_weight),
                (controls, dsp),
            )
        };
        let flags = &self.ccso_flags;
        ccso::filter_picture_runs(
            recon,
            deblocked,
            &self.ccso_params,
            (ccso::UNIT, BitDepth::EIGHT),
            dsp,
            |plane, x, y| flags.get(plane, x, y),
        );
        self.ccso_params
    }

    /// Record the coded block of side `size` at `(x, y)` for later blocks'
    /// contexts, and count its units.
    fn record_block(&mut self, x: usize, y: usize, size: usize, info: BlockInfo) {
        let units = self.state.units_in(x, y, size);
        self.units.coded += units;
        self.units.skipped += if info.skip { units } else { 0 };
        self.state.record(x, y, size, info);
    }

    /// Finish the tile's entropy coding, with the CDEF strength indices
    /// and CCSO flags coded where they were deferred.
    pub fn finish(self) -> FinishedTile {
        let cdef_params = self.cdef_params;
        let ccso_params = self.ccso_params;
        let mut defaults = (cdef_params.codes_indices() || ccso_params.is_on())
            .then(|| Box::new(TileCdfs::new(self.qindex)));
        let mut deferred = self.deferred.into_iter();
        let (indices, flags) = (&self.cdef_indices, &self.ccso_flags);
        let (bytes, models) = self
            .writer
            .replay(|writer| {
                let symbol = deferred.next().expect("every deferred symbol was listed");
                let Some(defaults) = defaults.as_deref_mut() else {
                    return Ok(());
                };
                match symbol {
                    DeferredSymbol::Cdef(position) => {
                        cdef::write_index(writer, cdef_params, indices, position, defaults)
                    }
                    DeferredSymbol::Ccso(position) if ccso_params.is_on() => {
                        ccso::write_flags(writer, &ccso_params, flags, position, defaults)
                    }
                    DeferredSymbol::Ccso(_) => Ok(()),
                }
            })
            .expect("chosen filter symbols are codable");
        debug_assert_eq!(
            self.units.share().to_bits(),
            self.state.skip_share().to_bits(),
            "the running unit count"
        );
        FinishedTile {
            bytes,
            models,
            random: self.random,
            skip_share: self.units.share(),
        }
    }
}

/// A coded tile.
pub struct FinishedTile {
    /// The tile's entropy-coded bytes.
    pub bytes: Vec<u8>,
    /// Its final CDFs, when it adapts (for later frames' cross-frame
    /// context).
    pub models: Option<Box<TileCdfs>>,
    /// The random decision source, lent back for the next frame.
    pub random: Option<DebugRng>,
    /// The share of the tile's coded units whose block skipped its residual
    /// (`CodecBackend::coded_skip_share`).
    pub skip_share: f32,
}

/// An inter block's signalling, fixed before residual trials.
#[derive(Debug, Clone, Copy)]
struct InterBlock {
    x: usize,
    y: usize,
    size: usize,
    /// The block's interpolation filter.
    filter: InterpFilter,
    /// The reference rank it predicts from (0 in skip mode).
    reference: u8,
    signal: Signal,
}

/// How an inter block's prediction is signalled.
#[derive(Debug, Clone, Copy)]
enum Signal {
    /// A single-reference vector.
    Single {
        mv: (i32, i32),
        mode: InterMode,
        index: usize,
        candidates: Candidates,
        /// The context its filter symbol is coded in; `None` when it codes
        /// none (a fixed-filter frame, or a mode that codes no filter).
        filter_context: Option<usize>,
        /// The precision a NEWMV difference is coded at (the frame's,
        /// quarter samples, for every other mode).
        precision: MvPrecision,
    },
    /// Skip mode: entry `index` of the skip-mode list.
    Skip {
        index: usize,
        pair: mv_refs::Pair,
        max_drl_bits: u8,
    },
}

impl InterBlock {
    /// The motion the block leaves for later reference lists.
    fn motion(&self) -> BlockMotion {
        match self.signal {
            Signal::Single { mv, mode, .. } => BlockMotion::Single {
                vector: mv,
                is_new: mode == InterMode::New,
                reference: self.reference,
            },
            Signal::Skip { pair, .. } => BlockMotion::Compound(pair),
        }
    }
}

/// The transforms a skipped inter block implies: the largest of the block
/// (AVM `tx_size_from_tx_mode`), or 4×4 when lossless (`read_tx_size`).
pub(crate) fn skipped_layout(block_log2: u32, lossless: bool) -> Layout {
    if lossless {
        Layout::lossless(block_log2)
    } else {
        Layout::lossy(block_log2, false)
    }
}

/// Deblocking record of the block at `position` coded with `layout`.
pub(crate) fn block_edges(
    (x, y): (usize, usize),
    qindex: PlaneQindex,
    layout: Layout,
    skipped_inter: bool,
) -> BlockEdges {
    let narrow = |v: usize| u16::try_from(v).expect("picture coordinates fit u16");
    BlockEdges {
        x: narrow(x),
        y: narrow(y),
        size: 1 << layout.block_log2,
        luma_tx: layout.luma,
        chroma_tx: layout.chroma,
        skipped_inter,
        luma_qindex: qindex.luma.ac,
        chroma_qindex: qindex.chroma.ac,
    }
}

/// The cheapest way to signal `mv`: NEARMV when it is a DRL candidate,
/// GLOBALMV for zero, otherwise NEWMV from the nearest candidate.
pub(crate) fn choose_signalling(
    candidates: Candidates,
    mv: (i32, i32),
) -> Option<(InterMode, usize)> {
    // A vector beyond the stored range (a clamped list entry in a very wide
    // picture, `mv_refs::is_storable`) cannot be coded.
    if !mv_refs::is_storable(mv) {
        return None;
    }
    let mut best = if mv == (0, 0) {
        Some((InterMode::Global, 0))
    } else {
        None
    };
    for (index, &vector) in candidates.derived().iter().enumerate() {
        if vector == mv {
            let near = (InterMode::Near, index);
            best = Some(match best {
                Some(current)
                    if mv_refs::mode_bits(candidates, current.0, current.1)
                        <= mv_refs::mode_bits(candidates, near.0, near.1) =>
                {
                    current
                }
                _ => near,
            });
        }
    }
    if best.is_some() {
        return best;
    }
    // A NEWMV difference is coded in quarter samples, so its predictor
    // must be quarter-sample too: a vector projected from the other
    // reference may not be (`mv_refs`), and is passed over. Every list
    // holds the zero vector unless projected vectors fill it.
    (0..candidates.derived().len())
        .filter(|&i| is_quarter_sample(candidates.vectors[i]))
        .min_by_key(|&i| {
            let v = candidates.vectors[i];
            (mv.0 - v.0).abs() + (mv.1 - v.1).abs()
        })
        .map(|index| (InterMode::New, index))
}

/// Whether skip mode can code `pair`: both vectors within the stored range
/// (`mv_refs::is_storable`).
fn codable_pair(pair: mv_refs::Pair) -> bool {
    mv_refs::is_storable(pair.0) && mv_refs::is_storable(pair.1)
}

/// Whether both components of an eighth-sample vector are whole quarter
/// samples.
fn is_quarter_sample((row, col): (i32, i32)) -> bool {
    row % 2 == 0 && col % 2 == 0
}

/// Quantizer step in reconstructed-sample units (AV2 transforms carry an
/// extra factor of eight over the Q3 table).
pub(crate) fn pixel_step(qindex: u8) -> f64 {
    const Q3_PER_SAMPLE: f64 = 64.0;
    f64::from(transform::quantizer_step_q3(qindex)) / Q3_PER_SAMPLE
}

/// The AC step the CDEF strength model reads, on AV1's `ac_qlookup` scale:
/// the Q3 step over eight, the scale rate control also uses.
fn cdef_model_step(qindex: u8) -> f32 {
    const Q3_PER_AV1_STEP: f32 = 8.0;
    transform::quantizer_step_q3(qindex) as f32 / Q3_PER_AV1_STEP
}

/// An AV2 vector `(row, col)` in eighths as the engine's quarter samples
/// for [`nc_encoder::KeptInter::mv`]: an odd eighth rounds away from zero,
/// so a vector off zero is never reported as zero.
fn kept_engine_mv((row, col): (i32, i32)) -> nc_encoder::Mv {
    const EIGHTHS_PER_QUARTER: i32 = 2;
    let quarter = |eighths: i32| ((eighths + eighths.signum()) / EIGHTHS_PER_QUARTER) as i16;
    nc_encoder::Mv {
        x: quarter(col),
        y: quarter(row),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_coder::quantizer::QuantizerSettings;
    use crate::tx_size::TxSize;

    fn quantizer(qm_levels: [u8; 2]) -> Quantizer {
        let rounding = PlaneRounding {
            luma: [transform::Rounding::uniform(transform::ROUNDING_Q7_ONE / 2); TxSize::ALL.len()],
            chroma: [transform::Rounding::uniform(transform::ROUNDING_Q7_ONE / 2);
                TxSize::ALL.len()],
        };
        let settings = QuantizerSettings {
            qindex: PlaneQindex::new(120, QuantDeltas::NONE),
            trim: None,
            trellis: None,
            parity_hiding: None,
            tcq: None,
            headroom_step: 1.,
        };
        Quantizer::new(120, rounding, settings, true, None, qm_levels)
    }

    /// The SSE zero bounds assume flat steps: a plane under a non-flat
    /// matrix (weights below 32 shrink steps) must not take the shortcut,
    /// whichever path asks (the quantizer's or the inter trial's).
    #[test]
    fn sse_zero_test_needs_a_flat_plane() {
        let flat = transform::FLAT_QM_LEVEL;
        let both = quantizer([flat, flat]);
        assert!(
            PlaneIndex::ALL
                .iter()
                .all(|&p| both.sse_zero_test_applies(p))
        );
        let luma_matrix = quantizer([4, flat]);
        assert!(!luma_matrix.sse_zero_test_applies(PlaneIndex::Y));
        assert!(luma_matrix.sse_zero_test_applies(PlaneIndex::U));
        let chroma_matrix = quantizer([flat, 4]);
        assert!(chroma_matrix.sse_zero_test_applies(PlaneIndex::Y));
        assert!(!chroma_matrix.sse_zero_test_applies(PlaneIndex::V));
    }
}
