//! Pixel and sample kernels with runtime-selected SIMD implementations.
//!
//! This is the only crate (besides the C ABI) allowed to use `unsafe`, and it
//! is confined to the per-ISA kernel modules (each declared with
//! `#[allow(unsafe_code)]`), the dispatch calls in [`Dsp`], and two small
//! helpers outside the table (`prefetch` hints and `block_copy` row moves).
//! Everything is exposed through safe methods on [`Dsp`] that take
//! [`PlaneView`](nc_common::PlaneView)s.
//!
//! Conventions (see `docs/ARCHITECTURE.md` for the full story):
//!
//! - Every kernel has a scalar reference. SIMD versions must return
//!   *bit-identical* results; `nc-checkasm` verifies this for every kernel,
//!   block size and ISA.
//! - A [`Dsp`] instance owns its function table; there is no global state.
//!   Pick the best implementation with [`Dsp::new`], or a specific one with
//!   [`Dsp::with_isa`] (used by tests and benchmarks).
//! - SIMD modules contain kernels only, never control logic.
//!
//! # Layout
//!
//! One top-level module per *operation family*, named for the operation, never
//! for a codec, so that kernels doing the same job sit together and sharing
//! them stays the default ("one kernel per pattern", `CLAUDE.md`):
//!
//! - prediction: [`intra`], [`mc`];
//! - residual and transform: `diff` (residuals, SSE, variance), [`txfm`]
//!   (transforms and quantisers), `constant_add`, `recon` (residual reconstruction);
//! - in-loop filters: `deblock`, `cdef`, `sao`, `alf`, [`restoration`], `lmcs`;
//!   post-filter: [`film_grain`];
//! - analysis and metrics: `pixel` (SAD, SATD), `sample`, `analysis_stats`,
//!   `gram`, [`ms_ssim`], `nn`;
//! - entropy coding: [`entropy`];
//! - pictures: `block_copy`, [`resample`], `convert`, [`display`];
//! - infrastructure: `cpu` (ISA detection), `dispatch` ([`Dsp`]), `simd` (the
//!   lane types generic kernels are written over), `high_depth` (the routing
//!   of [`Dsp::at`] for any bit depth), `block` (block sizes and the square
//!   transpose), `bounds`, `prefetch`.
//!
//! `high_depth` holds routing, not kernels: its `u16` tables point at the
//! families' generic kernels and `u16` tiers (`mc::separable_u16_simd`,
//! `txfm::h26x::hevc_high`, ...). Its children are named for the codec
//! because each is one decoder's trait bound ([`Av1Pixel`], [`Vp9Pixel`],
//! [`H264Pixel`], `VvcFilterPixel`, `VvcReconPixel`), with its tests beside it.
//!
//! Inside a family, the kernels several codecs share sit at the family root
//! (or in `shared` where the root only gathers children, as in [`intra`]); a
//! codec-specific part is a child named for the codec (`mc::vp9`,
//! `intra::hevc`, `txfm::h26x`) whose module doc says why it is not shared.
//! Files are named for their ISA tier: `scalar.rs` (the reference),
//! `generic.rs` (arithmetic written once over the `simd` lane traits),
//! `avx2.rs`, `avx512.rs`, `neon.rs`, `simd128.rs`, `sve2.rs`; a variant of a
//! tier adds a suffix (`neon_dotprod.rs`, `avx512_h264.rs`).
//!
//! A kernel split out of a tier keeps the tier as its suffix
//! (`warp_avx512.rs`, `mask_avx2.rs`); `_x86` marks code both x86 tiers
//! share (`satd_x86.rs`, `x86_narrow.rs`).
//!
//! Not yet in this layout: [`av2_dec`] (the AV2 decoder's kernels, grouped by
//! codec while that decoder is being built); `deblock::h264_bytes::x86` (the
//! byte-lane deblocking rework); and the `_wasm` files in `intra::h264`, which
//! should read `_simd128`.

mod analysis_stats;
pub use analysis_stats::AnalysisBlock;

pub use entropy::av1_level_map::Av1DenseLevels;
mod alf;
pub mod av2_dec;
mod block;
mod block_copy;
mod bounds;
mod cdef;
#[allow(unsafe_code)]
mod constant_add;
mod convert;
mod cpu;
mod deblock;
mod diff;
mod dispatch;
pub mod display;
pub mod entropy;
pub mod film_grain;
mod gram;
mod high_depth;
pub mod intra;
mod lmcs;
pub mod mc;
pub mod ms_ssim;
#[allow(unsafe_code)]
mod nn;
mod pixel;
#[allow(unsafe_code)]
mod prefetch;
pub mod resample;
pub mod restoration;
mod sample;
mod sao;
mod simd;
pub mod txfm;
pub use deblock::vp9::{Vp9FilterLimits, Vp9FilterWidth, vp9_filter_edge};
pub use gram::{
    GRAM_MAX_MAGNITUDE, GRAM_MAX_ROWS, GRAM_ROW_ALIGN, GRAM_ROW_MAX_LEN, gram_index, gram_terms,
};
pub use high_depth::av1::{Av1Coefficient, Av1Pixel};
pub use high_depth::vp9::{Vp9Passes, Vp9Pixel};
pub use high_depth::{DepthKernels, H264Pixel, Pixel};
pub use intra::estimate::{ESTIMATE_EDGE_LEN, ESTIMATE_MAX_SIDE, EstimateStats};
pub use intra::h264::four::{H264Intra4x4Edges, H264Intra4x4Refs};
pub use intra::h264::{
    H264_INTRA_8X8_SIDE, H264Intra8x8Edges, H264Intra8x8Refs, h264_intra_8x8_mode, h264_plane,
};
pub use intra::hevc::PlanarEdges as HevcPlanarEdges;
pub use intra::vp9::{Vp9IntraEdges, Vp9IntraMode};
pub use mc::edge::emulate_edges;
pub use mc::hevc_weight::HevcWeights;
pub use mc::vp9::scaled::Vp9ScaledScratch;
pub use mc::vp9::{
    VP9_MAX_SCALED_STEP, VP9_TAPS, VP9_TAPS_BEFORE, Vp9Filter, vp9_convolve, vp9_convolve_scaled,
};
pub use txfm::end_of_block::eob_table;
pub use txfm::h26x::vvc_dep_quant::{
    VVC_DQ_BIT, VVC_DQ_GROUP, VVC_DQ_LEVEL_CONTEXTS, VVC_DQ_MAX_GROUPS, VVC_DQ_MAX_POSITIONS,
    VVC_DQ_RICE_VALUES, VVC_DQ_SIG_CONTEXTS, VvcDqBlock, VvcDqKind, VvcDqPosition, VvcDqRates,
    VvcDqScratch, vvc_dep_quant_lanes, vvc_dep_quant_scalar, vvc_dq_remainder_bits,
};
pub use txfm::vp9::quant::Vp9QuantStep;
pub use txfm::vp9::{
    Vp9Pass, vp9_forward_dct8, vp9_forward_transform, vp9_inverse_add, vp9_inverse_dct8,
    vp9_inverse_transform,
};

pub use block::BlockSize;
pub use block::transpose_square;
pub use block_copy::{BlockCopy, copy_square, copy_square_samples, copy_square_view};
pub use cdef::band::{
    CDEF_MAX_SETS, CdefLines, CdefSets, CdefStrengths, CdefUnit, cdef_adjust_strength,
};
pub use cdef::{CDEF_PADDING, CDEF_UNAVAILABLE, CdefBlock, CdefSource};
pub use convert::DisplayMatrix;
pub use cpu::Isa;
pub use deblock::av1::{AV1_EDGE_LINES, AV1_EDGE_REACH, Av1EdgeFilter, Av1FilterLength};
pub use deblock::av2::{AV2_EDGE_LINES, Av2EdgeFilter};
pub use deblock::hevc_high::{HevcLumaPiece, MAX_BATCH_PIECES as HEVC_DEBLOCK_BATCH_PIECES};
pub use deblock::lanes::LoopFilterLanes;
pub use deblock::runs::{EdgeRun, HevcChromaFilter, HevcLumaFilter, VvcLumaFilter};
pub use deblock::vp9_packed::{VP9_EDGE_LINES, Vp9EdgeFilter};
pub use deblock::{H264EdgeParams, H264MbEdges};
pub use diff::{SUBPEL_VARIANCE_POSITIONS, Variance, VarianceEnergy};
pub use dispatch::{
    Dsp, H264Predictor, ScanBest, WindowVariance, av1_inverse_add_i16_dav1d_reference,
    av1_inverse_has_dav1d_model,
};
pub use mc::{
    Filter, SubBlockMotion, VVC_RPR_POSITION_BITS, VvcRprFilter, VvcScaledBlock, vvc_predict_scaled,
};
pub use nn::{
    NN_ACCUMULATOR_ALIGN, NN_ACTIVATION_MAX, NN_DENSE_INPUT_ALIGN, NN_MAX_ACCUMULATOR_SHIFT,
    NN_MAX_DENSE_SHIFT, nn_dense_max_bias,
};
pub use pixel::{
    GRID_BLOCKS, GRID_LARGE_BLOCKS, GRID_SMALL_BLOCKS, GridBest, GridRows, HadamardEdge,
    HadamardPeaks, HadamardTile8x8, MacroblockSad,
};
pub use prefetch::prefetch_block;
pub use resample::{PlaneResampler, Span};
pub use sample::Moments;
pub use sao::{
    MAX_BAND_SAMPLES, SAO_BANDS, SAO_EO_NEIGHBOURS, SaoBandStats, SaoCtb, SaoLimits, SaoStats,
    sao_edge_restricted,
};
pub use txfm::av1_inverse::{
    AV1_LOW8_MAX_EOB, AV1_LOW16_MAX_EOB, AV1_MAX_CODED_SIDE, Av1TxSize, Av1TxType,
    av1_dct_nonzero_side, av1_inverse_nonzero_rows,
};
pub use txfm::av2::Av2TxSize;
pub use txfm::av2::typed::{Av2Kernel, Av2TxType};
pub use txfm::h26x::{
    FLAT_WEIGHT, H264_PSY_8X8_ZIGZAG, H264_ZIGZAG_4X4, H264_ZIGZAG_8X8, H264Quantizer, H264Scaling,
    HevcForwardMode, HevcForwardStaging, HevcQuantizer, HevcScaling, HevcTransform,
    VvcExtendedBlock, VvcLfnst, VvcQuantizer, VvcTransformKind, h264_blocks_of_8x8,
    h264_coefficient_cost, scale_coefficient,
};
pub use txfm::low_keep as av1_low_keep;
pub use txfm::{Av1Quantizer, DctSize};

pub use deblock::vvc::{
    VVC_DEBLOCK_MAX_BETA_PRIME, VVC_DEBLOCK_MAX_TC_PRIME, vvc_deblock_beta, vvc_deblock_chroma,
    vvc_deblock_luma, vvc_deblock_tc,
};

pub use lmcs::VvcLmcs;

mod recon;
pub use intra::vvc::rectangular::vvc_intra_filter_references;
pub use intra::vvc::{
    VvcIntraMode, VvcIntraRefs, vvc_cclm_downsample, vvc_cclm_downsample_collocated,
    vvc_cclm_predict,
};
pub use recon::vvc::{vvc_act_inverse, vvc_joint_chroma};

pub use alf::{
    VVC_ALF_BLOCK, VVC_ALF_CLIP_INDICES, VVC_ALF_DOT_LANES, VVC_ALF_GRAM_ALIGN,
    VVC_ALF_GRAM_COLUMNS, VVC_ALF_GRAM_MAX_MAGNITUDE, VVC_ALF_GRAM_MAX_SAMPLES, VVC_ALF_GRAM_TERMS,
    VVC_ALF_MAX_BIT_DEPTH, VVC_ALF_MAX_GROUP_SUM, VVC_ALF_MAX_SCALAR_BIT_DEPTH, VVC_ALF_REACH,
    VVC_ALF_SAMPLE_LANES, VVC_ALF_SAMPLE_STEP, VVC_ALF_SAMPLES, VVC_ALF_TAP_OFFSETS, VVC_ALF_TAPS,
    VVC_ALF_TRANSPOSES, vvc_alf_clip_value, vvc_alf_gram_index, vvc_alf_max_group_sum,
};

pub use mc::vvc::geo::VvcGeometric;

pub use diff::Residual16;

pub use intra::palette::PaletteIndices;
