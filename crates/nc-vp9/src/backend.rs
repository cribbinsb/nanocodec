//! The VP9 backend of the shared engine: the engine plans partitions and
//! chooses each block's prediction (intra DC or an inter vector); this
//! backend writes VP9 syntax, transforms, quantizes and reconstructs
//! (see `nc_encoder::CodecBackend` for the call order).
//!
//! Coding tools: 64x64 superblocks with square partitions down to 8x8,
//! per-block transform sizes (`TX_MODE_SELECT`), the ten intra modes, inter
//! prediction from one of two references per block (NEAREST/NEAR/ZERO/NEW,
//! no compound), a frame or switchable interpolation filter, optional 1/8
//! vectors, skip, segmentation, deadzone quantization and the deblocking
//! filter. Frames adapt probabilities backward into context 0 unless they
//! are error resilient (spatial layers, temporal layers above the base).
//!
//! The real-time shortcuts `vp9.nonrd_skip_scale` and
//! `vp9.residual_bits_per_level` reimplement libvpx's `vp9_pickmode.c`
//! (BSD-3-Clause; copyright notice and licence in `THIRD_PARTY.md`).

use crate::header::{ALL_SLOTS, ColourSpace, FrameHeader};
use crate::inter_pred;
use crate::loopfilter;
use crate::probs::{Counts, FrameContext};
use crate::recon;
use crate::recorder::TileRecorder;
use crate::segmentation::{self, SegmentFeatures, Segmentation};
use crate::stress::RandomSyntax;
use crate::tables::AC_QUANT;
use crate::transform::{self, TxSize};
use intra::RankedLuma;
use mode_info::ModeCosts;
use nc_common::PlaneIndex;
use nc_encoder::segment_quantizers::SegmentQuantizers;
use nc_encoder::{FilterEffort, FramePlan, FrameType, ReferenceChoice};
use references::{BackendSpatial, BlockRefs, LayerGrids, ReferenceStore};
use residual::{CodedTx, Vp9Trellis};
use residual_skip::TrialPlanes;

use crate::types::{IntraMode, MI_LOG2, MI_SIZE, Mv};

mod codec_backend;
mod final_cost;
mod inter;
mod intra;
mod mode_info;
mod node_trial;
mod references;
mod residual;
mod residual_skip;
mod segments;

/// The non-directional modes and V/H a pruned intra search starts with.
const BASE_INTRA_MODES: [IntraMode; 4] = [IntraMode::Dc, IntraMode::V, IntraMode::H, IntraMode::Tm];
/// The luma modes libvpx's real-time speeds try (`INTRA_DC_H_V`,
/// `vp9_speed_features.c` `intra_y_mode_mask`; their chroma mask is
/// `INTRA_DC`).
const REAL_TIME_LUMA_MODES: [IntraMode; 3] = [IntraMode::Dc, IntraMode::V, IntraMode::H];

/// How an intra block chooses its modes (`vp9.intra_mode_search`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IntraSearch {
    /// All ten modes.
    All,
    /// The four basic modes, then the two directions beside the winner.
    Pruned,
    /// libvpx real-time: luma DC, V or H, chroma DC.
    RealTime,
}

impl IntraSearch {
    fn of(param: f32) -> Self {
        match param.round() as u8 {
            0 => Self::All,
            1 => Self::Pruned,
            _ => Self::RealTime,
        }
    }
}

/// The two directional modes nearest `mode`'s direction (diagonals for DC
/// and TM).
fn directions_beside(mode: IntraMode) -> [IntraMode; 2] {
    match mode {
        IntraMode::V => [IntraMode::D63, IntraMode::D117],
        IntraMode::H => [IntraMode::D153, IntraMode::D207],
        _ => [IntraMode::D45, IntraMode::D135],
    }
}

/// Intra modes the encoder chooses from: all ten.
const CODED_INTRA_MODES: [IntraMode; 10] = [
    IntraMode::Dc,
    IntraMode::V,
    IntraMode::H,
    IntraMode::D45,
    IntraMode::D135,
    IntraMode::D117,
    IntraMode::D153,
    IntraMode::D207,
    IntraMode::D63,
    IntraMode::Tm,
];
/// VP9's rate model: the shared qindex calibration, plus the start-up
/// lookahead's first-key cap (`rate.first_key_lookahead`) of 0.3 buffers
/// under camera motion. `J_real` TRAIN, 150 f, vs off: -0.2% (pan -0.9%,
/// lowlight -0.9%, bodycam -0.5%, texture +0.3%, worst-1% Y -1.2%; crowd
/// and static byte-identical, no guard tripped).
///
/// QP cadence 1.2x the engine's, re-tuned once MS-SSIM was scored on every
/// frame instead of every 4th (mostly base frames). `J_real` (k 0.1) vs 1:
/// TRAIN -1.3%, VAL -0.6%, held-out `broad_independent_v1` (13 clips, every
/// class) -1.5%; worst-1% VMAF +2.6% there (a 60 fps pan's start-up
/// transient). 1.4 gains more (TRAIN -2.0%, VAL -1.4%, held-out -2.1%) but
/// its held-out worst-1% VMAF is +3.8% (the same pan +44%). `VP9 Fast`
/// takes 1.4 (TRAIN -1.9%, VAL -1.7%, no guard).
const RATE_MODEL: nc_encoder::RateModel = nc_encoder::RateModel {
    // The first key's prior (2026-11-30): 0.03 x the first key's median spend of its plan,
    // 1.04 at R2's 12-frame cap (30 history clips x 4 CBR rates, medium)
    // (docs/analysis/key-size-regression-2026-11-30.md section 6); screened with the uniform
    // first key (DEFAULT_PARAMS).
    first_key_bits_per_pixel: 0.031,
    cadence_scale: 1.2,
    first_key_lookahead: 0.3,
    first_key: Some(nc_encoder::first_key_model::FirstKeyCalibration {
        weights: [
            0.512_549, 0.948_092, 0.126_744, 0.605_836, 0.144_182, -0.910_492, 0.286_988,
            0.403_286, 0.581_013,
        ],
        fast_bias: 0.016_524,
    }),
    ..nc_encoder::RateModel::AC_LOOKUP_QINDEX
};
/// Lowest and highest `base_q_idx`.
const QINDEX_MAX: u32 = 255;
/// VP9 vectors are in 1/8 samples, the engine's in 1/4.
const MV_PER_ENGINE_MV: i32 = 2;
/// AC quantizer table entries per sample-domain quantizer step (the DCT
/// coefficients are 8x orthonormal).
const AC_Q_PER_SAMPLE_STEP: f32 = 8.0;
/// Denominator of `vp9.keyframe_step_permille`.
const KEY_STEP_SCALE_DENOMINATOR: f64 = 1000.0;
/// libvpx `LPF_PICK_FROM_Q` (`vp9_picklpf.c`): filter level
/// `round((q * 20723 + 1015158) / 2^18)` from the AC step `q` (about
/// `0.316 q + 3.87`), 4 lower on key frames.
const FILTER_FROM_Q_SLOPE: i32 = 20_723;
const FILTER_FROM_Q_OFFSET: i32 = 1_015_158;
const FILTER_FROM_Q_SHIFT: u32 = 18;
const KEY_FILTER_REDUCTION: i32 = 4;
/// Samples of the largest block in all planes (64x64 luma, 4:2:0).
const MAX_BLOCK_SAMPLES: usize = 64 * 64 * 3 / 2;
/// Luma samples of the largest block.
const MAX_BLOCK_AREA: usize = 64 * 64;
/// The inter rounding divisor of `Rounding::Inter`.
const INTER_ROUNDING_DIVISOR: u8 = 6;
/// Quadrants of a block, for the residual-spread test.
const QUADRANTS: f32 = 4.0;
/// Vector units (1/8 sample) per luma sample.
const MV_UNITS_PER_SAMPLE: i32 = 8;
/// Largest transform block area.
const MAX_TX_AREA: usize = 32 * 32;
/// Transform blocks of one coded block: 64x64 luma at 4x4 (lossless) plus chroma.
const MAX_TX_BLOCKS: usize = 256 + 2 * 64;
/// Segment-tree probabilities of a frame header before its ids are coded:
/// the frame's own replace them (`own_segment_tree_probs`).
const PENDING_TREE_PROBS: [u8; segmentation::TREE_PROBS] = [255; segmentation::TREE_PROBS];
/// Side (log2) of the square sharing one block quantizer: a superblock,
/// so a frame's offsets stay few enough for its eight segments.
const BLOCK_QP_LOG2: u8 = 6;
/// Minimum `|offset|` (qindex units) accepted on `S0` of a three-layer spatial
/// stream (`16` qindex): `Segmentation::standalone` (`VP9 §6.2.11 / §6.4.8`)
/// sends `update_data = 1`, seven tree probabilities, and an explicit segment
/// id on every block (including `skip = 1`), costing ~120-180 bits/frame on
/// `320x180`, so small row-steering and cyclic-band nudges cost more in map
/// syntax than they save, while large `ReuseTerm` static-recovery refinements
/// still pass through. With the idle-segmentation switch-off
/// (`finish_segment_quantizers`), the `L3T1_KEY` 180p view went from +7.0% to
/// +1.3% BD-J vs 180p coded alone (11 chart clips; 720p view +1.0 pp,
/// svc-next merge review, 2026-11-14).
const THREE_LAYER_S0_MIN_SEGMENT_OFFSET: u16 = 16;
/// Minimum picture area (`640x360`) for `vp9.inter_intra_dc_only` mode 2:
/// sub-`360p` layers (`320x180` `S0`, `<0.15%` of three-layer instructions)
/// keep directional intra (`180p` pan borders otherwise lose `+5..+10%` BD-J;
/// with mode 2, 11-clip `L3T1` `180p` stays `+2.3% -> +2.3%`, `L3T1_KEY`
/// `+2.4% -> +2.5%`).
const MIN_INTER_INTRA_DC_AREA: usize = 640 * 360;

nc_encoder::param_group! {
    pub(crate) struct Vp9Params ("vp9") {
        lambda_per_step_squared: 0.09, [0.01, 1.0],
            "mode-decision lambda per squared sample-domain AC step (TRAIN screen; AV1 uses 0.135)",
        keyframe_step_permille: 240.0, [100.0, 1000.0],
            "fixed-QP key frame AC step relative to the inter step, per mille (AV1's value)",
        chroma_delta_q: -8.0, [-15.0, 15.0],
            "chroma DC/AC qindex offset from the frame qindex (negative is finer)",
        chroma_delta_q_coarse: 0.0, [-15.0, 0.0],
            "extra chroma qindex offset reached at vp9.chroma_delta_q_coarse_end, ramped linearly from zero at vp9.chroma_delta_q_coarse_start (0 off; AV2's): coarse frames take finer chroma, fine-quantizer frames keep vp9.chroma_delta_q",
        chroma_delta_q_coarse_start: 150.0, [0.0, 255.0],
            "frame qindex at which vp9.chroma_delta_q_coarse starts to apply",
        chroma_delta_q_coarse_end: 210.0, [1.0, 255.0],
            "frame qindex from which the whole vp9.chroma_delta_q_coarse applies",
        chroma_delta_gap_slope: 0.0, [0.0, 4.0],
            "chroma qindex offset change per dB that the previous frame's chroma was cleaner than its luma beyond vp9.chroma_delta_gap_pivot (finer above it, coarser below; 0 off; AV2's)",
        chroma_delta_gap_pivot: 10.0, [0.0, 30.0],
            "luma-chroma PSNR gap (dB) at which vp9.chroma_delta_gap_slope leaves the chroma offset unchanged",
        filter_level_scale: 1.0, [0.0, 2.0],
            "multiplies the quantizer-derived loop-filter level (libvpx LPF_PICK_FROM_Q)",
        interp_filter: 3.0, [0.0, 3.0],
            "inter frames' interpolation filter: 0 smooth, 1 regular, 2 sharp, 3 switchable per block",
        high_precision_qindex: 0.0, [0.0, 256.0],
            "inter frames below this qindex allow 1/8-sample vectors (libvpx HIGH_PRECISION_MV_QTHRESH)",
        /// 1 hands the engine VP9's own 8-tap filter (`luma_filter`), as
        /// H.264's `h264.exact_ranking` does: inter candidates are ranked
        /// on exact predictions (the engine's light-PD1 flow) and the
        /// winner walk (`decision.winner_walk_steps`) can run. 0 keeps the
        /// bilinear ranking every VP9 rung below Slow was tuned on.
        exact_ranking: 0.0, [0.0, 1.0],
            "1 ranks inter candidates on exact VP9 8-tap predictions (engine light-PD1 flow, enables the winner walk): slower, decides on the coded prediction",
        /// 1 (Default): `J_real --clips adopt` full TRAIN -0.9% / VAL -1.2%
        /// (both BETTER, no guard); keys alone (crowd, 4 intra frames,
        /// qindex 130-240) BD-rate PSNR-YUV -3.3%; -0.6% instructions
        /// (crowd 720p 20 f CBR 400). Periodic-key pulse +0.13 / +0.16 dB.
        /// VP9 Fast keeps 0 (not screened there).
        intra_mode_estimate: 1.0, [0.0, 1.0],
            "intra mode choice measures: 0 the first transform block's prediction SSE, 1 the whole block's prediction SATD (up to 32x32; HEVC's CU-level search)",
        /// 2 is a speed lever (libvpx real-time intra masks, 2026-11-13):
        /// measured in docs/handoff/vp9-faster.md.
        intra_mode_search: 0.0, [0.0, 2.0],
            "intra mode choice: 0 tries all ten modes, 1 the four basic ones and the two directions beside the best, 2 luma DC/V/H and chroma DC only (libvpx real-time)",
        /// 1 by default (the prediction measure decides alone).
        intra_rd_candidates: 1.0, [1.0, 10.0],
            "intra luma modes (the cheapest by the intra_mode_estimate measure, each with its best chroma mode) coded at the largest transform and decided by squared error plus lambda times token and mode bits; 1 takes the cheapest uncoded: higher is slower, better intra",
        /// 1 by default (trials quantise as the final coding does).
        intra_rd_trellis: 1.0, [0.0, 1.0],
            "with vp9.intra_rd_candidates above 1, 1 quantises the mode trials with the trellis where the final coding uses it, 0 with plain quantisation: 0 is faster",
        /// 4 with `shave_gap` 8 (HEVC's pair): J_real TRAIN proxy-6 -1.2%
        /// (full -1.5%, low -1.0%; NEG -3.3%, MS-SSIM -1.4%, VMAF -1.3%;
        /// every class better), no guards; +8.2% Jetson / +5.3% x86 CPU
        /// (more coded levels, more transform trials): -0.5% at Default's
        /// CPU weight (k 0.1). Long GOP (one key, 300 frames, crowd and
        /// low-light at 400 kbps) holds its trend. Shaving alone measured
        /// +0.1%; rounding 4 alone -1.0% on crowd and low-light, -0.1% on
        /// TRAIN.
        inter_rounding_divisor: 4.0, [2.0, 6.0],
            "inter luma quantizer rounding offset 1/n of the step (HM 6; HEVC's encoder uses 4)",
        filter_sharpness: 0.0, [0.0, 7.0],
            "loop-filter sharpness (VP9 sharpness_level): higher filters textured edges less",
        chroma_rounding: 2.0, [0.0, 2.0],
            "chroma quantizer rounding: 0 the block's (1/3 intra, 1/6 inter), 1 at least 1/3, 2 nearest (1/2)",
        coef_updates: 1.0, [0.0, 1.0],
            "forward coefficient probability updates in the compressed header",
        intra_tx_depth: 2.0, [0.0, 3.0],
            "intra blocks try this many smaller transforms below the largest",
        inter_tx_depth: 2.0, [0.0, 3.0],
            "inter blocks try this many smaller transforms below the largest (TX_MODE_SELECT)",
        /// A speed lever for Fast (default off): crowd 720p at q230, 2:
        /// Jetson -14.4%, x86 -8.0%; 1.5: -7.2% / -3.9%. J_real TRAIN quality
        /// at 1.5 (proxy-6) +1.6% full / +1.2% low; at 2 (proxy-4) +3.5% /
        /// +2.0% with class guards tripped.
        inter_tx_split_spread: 1.0, [1.0, 4.0],
            "smaller inter transforms are tried only when the luma residual's largest quadrant holds at least this fraction x 1/4 of its energy (1 always): higher is faster, keeps evenly spread residual in one transform",
        /// See `inter_rounding_divisor`. Default no longer shaves (with
        /// key trellis, ungated P-frame intra and fine-quantizer small
        /// blocks: see `DEFAULT_PARAMS`); VP9 Fast keeps 8.
        shave_gap: 0.0, [0.0, 16.0],
            "drop trailing ±1 levels at least this many scan positions past the previous level (SVT shave_coeff; 0 off): lower drops more",
        /// A speed lever for Fast: crowd 720p q230 Jetson -3.9%, x86 +1.6%
        /// (full forward then zeroed there); J_real TRAIN quality +0.2% /
        /// +0.3% (proxy-6, no guards): about 0 at Default's k 0.1.
        partial_forward: 0.0, [0.0, 1.0],
            "32x32 transforms code only their low 16x16 frequencies (an encoder-side forward approximation, SVT's TX shortcut): faster, drops fine detail in large blocks",
        /// A speed lever (HEVC's `pre_transform_zero_scale`, default 1:
        /// exact). Measured for VP9 Faster: docs/handoff/vp9-faster.md.
        pre_transform_zero_scale: 1.0, [1.0, 4.0],
            "inter residual zero-bound multiplier before the transform: 1 exact (only blocks proven to quantise to zero skip it), higher drops near-zero inter residual untransformed",
        /// A speed lever (HEVC's `max_transform_log2`, default 5: 32x32).
        /// Measured for VP9 Faster: docs/handoff/vp9-faster.md.
        inter_max_tx_log2: 5.0, [3.0, 5.0],
            "largest transform of inter blocks (log2: 3 8x8, 4 16x16, 5 32x32): smaller is faster (the 32x32 forward and its scans) and codes fine detail of large blocks dearer",
        /// A speed lever (AV1's `pre_tx_skip_energy`, SVT's light-PD1
        /// energy test; default 0: off). Measured for VP9 Faster:
        /// docs/handoff/vp9-faster.md.
        pre_tx_skip_energy: 0.0, [0.0, 100.0],
            "inter blocks whose luma prediction error is below this energy (100 x SSE < energy x area x qindex) code no luma residual, without transforms: higher skips more",
        /// A speed lever (HEVC's and H.264's `inter_intra_dc_only`,
        /// default 0). Measured for VP9 Faster: docs/handoff/vp9-faster.md.
        /// Mode 2 (VP9 L2 / L3 Medium) keeps directional intra on
        /// key/repair enhancement pictures (`from_base_only` / `intra_only`),
        /// refined blocks, sub-`360p` layers, and blocks touching a frame edge:
        /// `L3T1_KEY` Callgrind `-3.6%` crowd / `-2.1%` bodycam (`-1.9%` 3-clip
        /// mean), 11-clip `[8]` `720p` `+2.0% -> +2.9%` (`[+1.5% -> +1.6%]`),
        /// `L3T1` `+33.0% -> +32.8%` (`[+32.9% -> +32.8%]`).
        inter_intra_dc_only: 0.0, [0.0, 2.0],
            "1 codes intra blocks of inter frames with DC luma and chroma prediction without a mode search; 2 restricts that shortcut to interior blocks of >=360p non-reset inter frames",
        /// A speed lever (libvpx's real-time intra blocks, which code one
        /// transform size; default 3: no cap). Measured for VP9 Faster:
        /// docs/handoff/vp9-faster.md.
        inter_intra_tx_depth: 3.0, [0.0, 3.0],
            "intra blocks of inter frames try at most this many smaller transforms (the lesser of this and intra_tx_depth): lower is faster",
        /// A speed lever (libvpx's real-time skip test, default 0: off).
        /// Alone on VP9 Fast at 1: Jetson -5.0% CPU, J_real quality +2.0%
        /// (pool L1, 2026-11-12); VP9 Faster takes it (handoff).
        nonrd_skip_scale: 0.0, [0.0, 8.0],
            "inter transform blocks whose residual variance is below this x libvpx's AC threshold (ac_q^2 / 64) skip the transform: coding only DC from the residual sum, or nothing when its mean is below the DC threshold too (0 off)",
        /// A speed lever (libvpx's real-time rate, default 0: off). Alone
        /// on VP9 Fast at 4: Jetson -8.0% CPU, J_real quality +3.1% (pool
        /// L1, 2026-11-12); VP9 Faster takes it (handoff).
        /// A speed lever (libvpx's block-level skip test, default 0).
        /// Measured for VP9 Faster: docs/handoff/vp9-faster.md.
        nonrd_block_test: 0.0, [0.0, 1.0],
            "with nonrd_skip_scale, 1 first tests each inter plane block as a whole (libvpx's averaged test): a block with nothing to code skips its transform blocks unvisited",
        residual_bits_per_level: 0.0, [0.0, 16.0],
            "residual RD and transform-size trials price inter levels at this many bits per unit of level magnitude (libvpx block_yrd: 4) instead of their token costs (0)",
        /// A speed lever (libvpx's real-time filter search, default 0).
        /// Measured for VP9 Faster: docs/handoff/vp9-faster.md.
        filter_search_rt: 0.0, [0.0, 1.0],
            "1 tries only the regular and smooth filters on switchable-filter blocks (libvpx real-time), not sharp",
        tx_search_min_levels: 0.0, [0.0, 16.0],
            "inter blocks whose largest transform codes at most this many nonzero levels skip the smaller sizes (0 searches all)",
        leaf_cost_transform_domain: 1.0, [0.0, 1.0],
            "key-frame planning measures a leaf's distortion on its coefficients (no inverse transform)",
        residual_rd: 1.0, [0.0, 1.0],
            "inter blocks drop their residual when skipping costs less (SSE + lambda * bits)",
        chroma_sse_weight: 4.0, [0.5, 8.0],
            "weight of chroma squared error against luma in the residual-drop decision",
    }
}

/// Whether the frame quantizer is fixed or chosen by rate control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuantizerMode {
    Fixed,
    RateControlled,
}

/// Reusable per-block buffers.
struct Scratch {
    levels: Vec<i32>,
    coded: Vec<CodedTx>,
    /// One transform block's residual and coefficients (only the block's
    /// area is used; reused, not zeroed).
    residual: Vec<i16>,
    coefficients: Vec<i16>,
    /// The current inter block's prediction, all planes packed.
    prediction: Vec<u8>,
    /// The luma statistics of `prediction` against the source, when the
    /// engine or the filter search already measured that exact prediction,
    /// keyed by the block's origin and side.
    prediction_luma: Option<((usize, usize, usize), nc_dsp::Variance)>,
    /// One block's luma prediction while choosing its filter, and the best
    /// one so far.
    filter_trial: Vec<u8>,
    filter_best: Vec<u8>,
    /// The best transform-size trial so far: its reconstruction (packed
    /// like `prediction`), levels and transform blocks.
    best_recon: Vec<u8>,
    best_levels: Vec<i32>,
    best_coded: Vec<CodedTx>,
    /// Chroma transform blocks kept while a trial recodes only luma.
    kept_chroma: Vec<CodedTx>,
    /// One inter plane block's 4x4 SADs against its prediction, raster
    /// order ([`plane_quad_sads`]).
    quad_sads: Vec<u16>,
    /// Mode trials quantise without the trellis (`vp9.intra_rd_trellis` 0).
    plain_trial: bool,
}

impl Scratch {
    /// Forget the last trial's transform blocks, keeping its chroma ones
    /// aside when `planes` recodes luma only.
    fn start_trial(&mut self, planes: TrialPlanes) {
        self.kept_chroma.clear();
        if planes == TrialPlanes::LumaOnly {
            let first_chroma = self.coded.partition_point(|c| c.plane == PlaneIndex::Y);
            self.kept_chroma.extend(self.coded.drain(first_chroma..));
        }
        self.coded.clear();
    }

    /// Put back the chroma blocks [`Self::start_trial`] kept, after luma.
    fn finish_trial(&mut self) {
        self.coded.append(&mut self.kept_chroma);
    }
}

/// How a frame uses the decoder's probability contexts (VP9 §7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContextUse {
    /// `error_resilient_mode`: every context is reset first, nothing is
    /// adapted, and the previous frame's vectors are not used.
    error_resilient: bool,
    /// `frame_context_idx`.
    index: u8,
    /// `refresh_frame_context` (with backward adaptation).
    refresh: bool,
}

/// What VP9 chose for itself in coding a leaf, kept for a re-code that
/// replays the engine's decisions (`CodecBackend::LeafChoices`): every
/// search `encode_block` runs that the quantizer does not settle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vp9LeafChoices {
    /// The transform size coded (the inter and intra transform-depth
    /// searches).
    tx: TxSize,
    prediction: LeafPrediction,
}

impl Vp9LeafChoices {
    /// The choices of a leaf coded at `tx`, inter at `(vector, filter)` or
    /// intra with `intra_modes`.
    fn coded(
        tx: TxSize,
        inter: Option<(Mv, nc_dsp::Vp9Filter)>,
        intra_modes: Option<(IntraMode, IntraMode)>,
    ) -> Self {
        let prediction = match (inter, intra_modes) {
            (Some((mv, filter)), _) => LeafPrediction::Inter { mv, filter },
            (None, modes) => LeafPrediction::Intra {
                modes: modes.unwrap_or((IntraMode::Dc, IntraMode::Dc)),
            },
        };
        Self { tx, prediction }
    }
}

/// The prediction half of [`Vp9LeafChoices`].
#[derive(Debug, Clone, Copy, PartialEq)]
enum LeafPrediction {
    /// The coded vector (after the high-precision refinement) and the
    /// interpolation filter (`choose_filter`).
    Inter { mv: Mv, filter: nc_dsp::Vp9Filter },
    /// The luma and chroma modes (`intra_modes`).
    Intra { modes: (IntraMode, IntraMode) },
}

/// A replayed leaf's inter `(vector, filter)` or intra modes.
type ForcedPrediction = (
    Option<(Mv, nc_dsp::Vp9Filter)>,
    Option<(IntraMode, IntraMode)>,
);

impl LeafPrediction {
    /// The inter and intra choices a replayed leaf is coded with, if any.
    fn forced(replayed: Option<Vp9LeafChoices>) -> ForcedPrediction {
        match replayed.map(|c| c.prediction) {
            Some(Self::Inter { mv, filter }) => (Some((mv, filter)), None),
            Some(Self::Intra { modes }) => (None, Some(modes)),
            None => (None, None),
        }
    }
}

/// A block the engine's skip test armed (`CodecBackend::arm_skip`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ArmedSkip {
    /// The block's origin.
    origin: (usize, usize),
    /// Its reconstruction is this backend's prediction of the skip
    /// candidate (`Vp9Backend::predict_skip_planes`), which its coding
    /// keeps; otherwise the block is predicted as any inter block.
    predicted: bool,
}

/// VP9 encoder backend.
pub struct Vp9Backend {
    /// The frame's [`FramePlan::lambda_scale`], applied to every λ.
    lambda_scale: f32,
    /// The frame-size state of the layer being coded (one per spatial
    /// layer under spatial SVC, swapped whole by [`BackendSpatial`]).
    grids: LayerGrids,
    /// Reference slots whose normative picture is at `S0` resolution while
    /// the engine's `S1` pool holds an upscaled proxy.
    store: ReferenceStore,
    /// Spatial SVC configuration and parked layer state when active.
    spatial: Option<Box<BackendSpatial>>,
    /// Active reference choice (`Primary` = `LAST_FRAME`, `Secondary` =
    /// `GOLDEN_FRAME`) during mode evaluation and block coding.
    active_ref: ReferenceChoice,
    params: Vp9Params,
    /// Shared quantizer gates (`gate.partial_transform_min_quantizer`).
    gates: nc_encoder::GateParams,
    /// Whether block quantizers are enabled (`enable_block_qp`).
    block_qp_enabled: bool,
    /// Block quantizers through segmentation, on frames whose blocks may
    /// carry offsets (`FramePlan::block_qp`): the segment of each offset
    /// this frame codes.
    block_qp: Option<SegmentQuantizers>,
    /// The qindex the current block is coded at: the frame's outside
    /// `encode_block`, its segment's inside.
    coding_q_idx: u8,
    quantizer_mode: QuantizerMode,
    /// `EncoderConfig::key_qp_offset` in qindex steps: replaces the
    /// `vp9.keyframe_step_permille` step factor for fixed-QP key frames.
    key_qindex_offset: Option<i32>,
    header: FrameHeader,
    /// What every key frame signals (`config.signal.colour`).
    colour: ColourSpace,
    /// The segment features in force before the current frame's header.
    segment_state: SegmentFeatures,
    lossless: bool,
    /// Who reads the frame once finished (`CodecBackend::set_picture_use`).
    picture_use: nc_encoder::PictureUse,
    /// The engine chroma policy (`chroma.policy` 1): replaces
    /// `vp9.chroma_delta_q` and `vp9.chroma_sse_weight`.
    chroma_policy: Option<nc_encoder::chroma_policy::ChromaPolicy>,
    /// Probabilities of the current frame (adapted after each frame).
    context: FrameContext,
    /// Mode symbol bits under `context`, priced once per frame.
    mode_costs: Box<ModeCosts>,
    /// Symbols coded in the current frame.
    counts: Box<Counts>,
    writer: TileRecorder,
    /// Reference vectors of the block being decided, cached per position and
    /// reference (`(row, col, log2_size, secondary_ref)`).
    refs: Option<BlockRefs>,
    ranked_luma: Option<RankedLuma>,
    /// The luma statistics of `ranked_luma_samples` against the source, as
    /// the engine measured them.
    ranked_luma_stats: nc_dsp::Variance,
    /// The partition planner's luma statistics of a whole-sample primary
    /// prediction (`CodecBackend::reuse_planned_luma_stats`): the block's
    /// origin and side, its VP9 vector and the statistics.
    planned_luma: Option<((usize, usize, usize), Mv, nc_dsp::Variance)>,
    /// The next leaf's choices, from a replayed coding.
    replay_choices: Option<Vp9LeafChoices>,
    /// The choices of the leaf coded last.
    coded_choices: Option<Vp9LeafChoices>,
    ranked_luma_samples: Vec<u8>,
    scratch: Scratch,
    buffers: Box<recon::ResidualBuffers>,
    /// Inter prediction scratch.
    inter: inter_pred::InterScratch,
    /// Kernel dispatch (forward transforms).
    dsp: nc_dsp::Dsp,
    /// Random syntax for the stress test (`debug.random_decisions`) only.
    random: Option<RandomSyntax>,
    /// The frame's texture-energy term (`psy.rd_strength`), which the final
    /// stage's pricing adds to its luma distortion (`final_cost.rs`,
    /// `nc_encoder::PsyRd`); `None` while off.
    psy_rd: Option<nc_encoder::PsyRd>,
    /// The final decision stage's pricing scratch (`final_cost.rs`).
    final_scratch: final_cost::FinalScratch,
    /// `quant.trellis`: trellis quantisation of every transform block.
    trellis: Option<Vp9Trellis>,
    /// `quant.rd_trim`: rate-aware trimming of the plain quantiser's luma
    /// levels, in every residual coding, while the trellis is off.
    rd_trim: Option<nc_encoder::RateTrim>,
    /// The RD partition search's open node trials (`node_trial.rs`).
    node_trials: node_trial::NodeTrials,
    /// Whether the block last coded is an inter block without residual
    /// predicted from a candidate vector (`CodecBackend::last_cu_skipped`).
    last_block_skipped: bool,
    /// The block armed as a skip (`CodecBackend::arm_skip`), coded next
    /// with no residual.
    armed_skip: Option<ArmedSkip>,
    /// The skip candidate last predicted into the reconstruction
    /// (`CodecBackend::predict_at`): the block's origin, the engine's
    /// vector and the planes reached (luma, then chroma).
    skip_prediction: Option<((usize, usize), nc_encoder::Mv, nc_encoder::SkipPlanes)>,
    /// The engine's loop-filter decision for this frame (`filter_effort.rs`;
    /// VP9 reads whether an inter frame is deblocked).
    filter_effort: FilterEffort,
}

/// log2 of the 4x4-sample units of the entropy contexts.
const TX_UNIT_LOG2: usize = 2;

/// `vp9.interp_filter` values.
const INTERP_FILTERS: [nc_dsp::Vp9Filter; 3] = [
    nc_dsp::Vp9Filter::Smooth,
    nc_dsp::Vp9Filter::Regular,
    nc_dsp::Vp9Filter::Sharp,
];

/// Visible sizes are any 4:2:0 size (the engine requires even ones).
const VISIBLE_MULTIPLE: usize = 1;

/// The 8-aligned coded size (`MiCols * 8`): the frame header carries the
/// visible size and the decoder walks whole 8x8 units.
fn coded_size(width: usize, height: usize) -> (usize, usize) {
    (
        width.next_multiple_of(MI_SIZE),
        height.next_multiple_of(MI_SIZE),
    )
}

/// The engine's motion decisions (AV1's quality point: sub-sample move
/// margins 1, the four-neighbour integer probe, refining the best cheap
/// vector as a NEW candidate at gate 0.05) except the sub-sample seed
/// gate, which VP9's screen kept at 0. `J_real` TRAIN proxy-6 against
/// the legacy search (CBR ladder, 150 frames): -1.4% (full -1.8%, low
/// -1.1%), no clip worse (pan -3.7%, bodycam -2.2%), PSNR -3.2%,
/// MS-SSIM -2.2%, worst-1% Y -2.3%, VMAF NEG +0.2%; +4.3% instructions
/// (30 frames 720p crowd q200).
///
/// Trellis quantisation (`quant.*`, docs/handoff/trellis.md) of P-frame
/// luma, one survivor: `J_real` staged TRAIN (18 clips) at k 0.1 BETTER,
/// quality -1.3% full / -1.2% low, every class better (crowd -2.1%,
/// lowlight -2.0%, bodycam -1.4%, texture -1.1%, pan -0.9%, static
/// -0.5%), 1/18 clips worse (`static_meva_hospital` +0.4%), NEG -2.2%,
/// VMAF v1 -2.7%, no guard; periodic-key pulse 0.00 dB. CPU: P frames
/// +6.4% host (148.2 -> 157.7 M, q180), Jetson +11.2% (crowd q180): J
/// -0.3 with 2:1 weighting. Single-key long GOPs at equal rate, YUV per
/// third: airport 600 kbps +0.04/+0.07/+0.06 dB, chirla 150 kbps
/// +0.01/+0.04/-0.02, homes390 300 kbps -0.05/-0.08/-0.10. VP9 Fast keeps
/// it off.
///
/// Key-frame trellis (`quant.trellis_key` 1), no level shaving
/// (`vp9.shave_gap` 0), P-frame intra tried on every block
/// (`decision.intra_gate_variance` 0) and small blocks kept on offer
/// below relative quantizer 0.86 (`planner.depth_removal_min_quantizer`),
/// as one bundle: `J_real --clips adopt` (proxy-6 + val-proxy-5, k 0.6)
/// BETTER -2.9% (full -3.0%, low -2.8%), no guard (val-proxy-5 alone
/// -1.9%, bodycam +4.0%; proxy-6 -3.3%); periodic-key pulse -0.01 /
/// +0.02 dB. Alone (6 TRAIN clips, 60 f): `trellis_key` + shave 0 -1.7%,
/// intra gate 0 -0.7%, depth removal 0.86 -0.6%. Instructions (crowd
/// 720p 20 f CBR 400, callgrind): +1.7%, +0.1%, +0.8%. VP9 Fast keeps
/// the engine values.
const DEFAULT_PARAMS: &[(&str, f32)] = &[
    // The first key at 0.8
    // (`rate.key_cap_buffer_first`): cap 1.0 on the first key too was ejected on L3 at medium
    // and faster (+0.10 / +0.23 %, the larger first key at 150 f with one key). nceval.train at
    // both key shares (base 29f3c5a22, front k): L3 byte-identical (one-key streams keep their
    // first key), final check BETTER at 1/150 and 1/300: medium -0.99 / -0.38 %, faster -1.09 /
    // -0.39 %. VP9 fast sets the first key at 1.0 (passed).
    ("rate.key_cap_buffer_first", 0.8),
    // Periodic keys at a stillness-adaptive cap (e0b983f17's mechanism): 0.85 buffers on
    // moving scenes, lifted towards 1.0 on fixed-camera ones. Replayed 2026-11-29 on the 11-23
    // baseline through the timed front gate under the key-frame exception (a change that only
    // makes keys smaller may cost up to +0.3; docs/analysis/remediation-2026-11-28.md "VP9
    // replay chain"), score c8i / c8g: faster +0.05 / +0.11, fast +0.28 / +0.29, medium +0.20
    // / +0.22, slow +0.19 / +0.20, slower +0.17 / +0.18 (J +0.17 to +0.33 %, CPU -0.08 to
    // -0.83 %). The original 0.4 cost +0.35 to +0.88. VP9 veryfast (+0.33 / +0.49; it takes 0.95) and
    // the layered rungs (not screened) pin their own caps.
    // The non-base cheap settings stop below relative quantizer 0.5 (qindex 128; c59f979bc's
    // second gate). Timed front gate 2026-11-29 on each rung's replay state, score c8i / c8g:
    // fast -0.28 / -0.26 (J -0.59 %, CPU +1.8 / +1.9 %), faster (with the depth-removal
    // gate) -0.24 / -0.28, medium -0.04 / -0.01 and slower 0.00 / 0.00 (inert there),
    // veryfast +0.42 / +0.52 (it pins 0). On from faster to slower keeps the ladder monotone
    // (docs/analysis/remediation-2026-11-28.md "VP9 replay chain").
    ("decision.nonbase_min_quantizer", 0.5),
    ("rate.key_cap_buffer", 0.85),
    // Key intra modes by coded cost among the SATD-best three, trials
    // without the trellis: all-intra PSNR-YUV BD -3.00 % at +43 % key
    // instructions (CBR 150 f +1.7-1.9 %). Pool (k 0.1, dCPU 1.8, draw
    // 2026-11-19) L3 J -0.44 % [-0.72, -0.17] n 108; final-check -0.70 %
    // [-0.99, -0.42], no guard (docs/analysis/rd-mode-audit-2026-11-19.md).
    ("vp9.intra_rd_candidates", 3.0),
    ("vp9.intra_rd_trellis", 0.0),
    // Tuned jointly (eval/nceval/tune_pool.py, study
    // vp9-default-eq2-2026-11-11, equal x86 CPU): planner lambda 2 ->
    // 3.16 (fewer splits). Study clips J -1.97%, L3 of the study's draw
    // -0.87% [-1.31, -0.43] (overfit gap +1.09); re-checked at head
    // cd9ea802 on the study's rotation: disjoint L3 (79 clips,
    // single-point) J -0.74% [-1.18, -0.30], L2 (ladder) -1.21% [-1.58,
    // -0.83], no guard. CPU x86 -1.5%, Jetson cycles -1.1%. VP9 Fast pins
    // the previous value. (Re-tuned to 2.38 on 2026-11-14: the CPU cut
    // at the end of this list.)
    // Start-up QP cadence (period 8, base frames 4 QP finer, for the
    // first 100 frames after a key, then the engine's period 4 / -3 / +1)
    // and the cadence motion gate (`qp_cadence.rs`; docs/handoff/vvc.md,
    // qp-cascade). J_real (k 0.1, dCPU 0): boost 6 proxy-4 worst-1% Y
    // +3.0%; boost 4 TRAIN (18 clips) BETTER -2.6% (static -6.4%,
    // lowlight -5.2%, crowd -2.9%), worst-1% Y -1.2%, pulse -0.02 dB;
    // VAL BETTER -6.5% (static -22.0%, crowd -7.8%, bodycam -2.2%), pulse
    // +0.19 dB. Long GOP (900 f, one key, CBR 300): chirla Y 37.14 ->
    // 37.18, pan_bdd 30.67 -> 30.70.
    ("rate.cadence_startup_base_boost", 4.0),
    // The target as a ceiling over every key period (`rate.period_ceiling`,
    // `period_ledger.rs`; owner, 2026-11-14: steady sizes for still scenes).
    // 600-frame long-window L3 (keys every 10 s, 31 points, draw 2026-11-14):
    // J -1.33% [-2.53, -0.32] BETTER, no guard; static -5.5%, crowd +0.2%,
    // pan and lowlight unchanged; achieved/target max 1.007 -> 1.000; re-codes
    // on the 22 static and crowd points 5.5 -> 10.8 per 1000 frames.
    // Inert within one key period.
    // `rate.period_ceiling` 1, the engine default since 2026-12-02 (every codec set it):
    // the record above is this codec's evidence for it.
    // `rate.still_level_damping` (engine 0.5) loses on VP9: fast loop 2026-12-02 (12 DEV clips,
    // instructions) medium dJ +0.65 %, score +0.67 [-0.13, +1.50]; slower +0.22; veryfast -0.20.
    ("rate.still_level_damping", 0.0),
    // A fixed camera's key coded finer (`rate.key_still_boost`, QP units
    // times how still the scene is): its later frames inherit it. Pool levels,
    // draw 2026-11-14: L1 -0.16% [-0.62, +0.10]; L2 -1.69% [-2.20, -1.16];
    // 600-frame L3 (keys every 10 s) -1.84% [-2.42, -1.30], no guard; static
    // -6.8%, crowd -0.6%, pan and lowlight unchanged; periodic-key pulse
    // -0.26 dB; achieved/target max 1.000 -> 1.000; re-codes on the 22 static
    // and crowd points 10.8 -> 15.7 per 1000 frames.
    // On from fast to the slow end; veryfast pins the key rate set off (its file has the screen).
    // `rate.key_still_boost` 6 is the engine default since 2026-12-03 (uniform settings); the record
    // above is this codec's evidence for it.
    // The unified structure's reference plan (`structure.unified`,
    // `nc-encoder` `second_reference.rs` `TierPlan`): high-quality frames
    // (key, cadence base) also predict from the high-quality frame before
    // them where the cadence strength is 0.75 or more. Build 78191a7a,
    // pool levels of draw 2026-11-15: L1 -1.38% [-2.14, -0.73]; L2
    // -0.74% [-0.97, -0.50]; L3 (ladder, 126 clips) J -0.67% [-0.88,
    // -0.45], no guard; Jetson cycles +0.8% (lowlight +1.3, crowd +1.1,
    // bodycam 0.0), instructions +0.6%. 600-frame final-check (27 clips,
    // keys every 10 s): J -0.58% [-0.78, -0.38], no guard. Landing conformance with it on:
    // every stream bit-exact in vpxdec, ffmpeg and ours. The other VP9
    // presets pin it off.
    ("structure.unified", 1.0),
    // The QP cadence at least as strong as the frames between measurably
    // inherit the high-quality frame (`structure.inherited_depth`,
    // `nc-encoder` `inheritance.rs`), beside the static share, with
    // still-block refinements priced against the inter level
    // (`persist.reuse_level_price`, `reuse.rs`): the frame after a key
    // is a cadence leaf, and with the stronger cadence alone the starved
    // key's still half recovered 0.85 dB short (`static_recovery`: 38.6
    // against 39.4 dB; with both 43.9 against 40.0). Build 51b0ec30,
    // pool levels of draw 2026-11-15, both together: L1 -1.62% [-2.78,
    // -0.68]; L2 -1.57% [-2.61, -0.71]; L3 (single point, 126 clips) J
    // -1.21% [-2.03, -0.53], no guard (pan -3.5%, crowd -0.9%, lowlight
    // -0.6%, static -0.4%, bodycam +0.9%, texture -3.6% on 4 clips,
    // drone -0.5% on 3); 600-frame final (27 clips, keys every 10 s) J
    // -0.56% [-0.95, -0.16], no guard (lowlight -1.3%, crowd -0.7%,
    // static +0.2%). Jetson cycles +0.5% (instructions +0.7%). The other
    // VP9 presets pin both off.
    // `structure.inherited_depth` 1 is the engine default since 2026-12-03 (uniform settings); the record
    // above is this codec's evidence for it.
    ("persist.reuse_level_price", 1.0),
    ("decision.codec_subpel_seed_lambdas", 0.0),
    ("planner.depth_removal_min_quantizer", 0.86),
    // AV2's error-gap chroma offset: chroma 3 qindex finer per dB that
    // the previous frame's chroma was cleaner than its luma beyond 10 dB
    // (coarser below). VP9 trails our HEVC mostly on VMAF v1's chroma
    // feature. J_real --clips adopt (k 0.6, 2026-11-12): L1 -1.30%, L2
    // -0.98% [-1.32, -0.68], L3 (ladder, L2+L3 pooled, n 127) BETTER
    // -0.84% [-1.13, -0.59]; every class and every term better (L3
    // PSNR-YUV -1.1%, VMAF v1 -0.9%, MS-SSIM -0.9%), no guard. Slope 2 /
    // 4 and pivot 8 / 12 ranked below 3 / 10 at L1. Long GOP (900 f,
    // one key, CBR 400): luma unchanged per third, chroma crowd -0.2 dB,
    // pan +0.1..+0.3 dB, no drift. No extra work (one row-subsampled
    // plane error per frame). VP9 Fast, Faster and Veryfast pin 0 (not
    // screened there).
    ("vp9.chroma_delta_gap_slope", 3.0),
    // VP9 spatial SVC's enhancement-layer intra gate (the engine's
    // `spatial.enhancement_intra_gate`): its measured results include it
    // (docs/handoff/spatial-svc.md). Single-layer streams never read it.
    ("spatial.enhancement_intra_gate", 1.0),
    // Jointly re-tuned as a CPU cut at equal quality (2026-11-14; study
    // vp9-default-speed-2026-11-13, trial #23, mode-decision / quantiser /
    // filter levers): P-frame intra DC only, the transform search from 4
    // levels, the inter rounding divisor 4 -> 3.78, a lower
    // planner lambda (3.16 -> 2.38), a weaker loop filter (0.63), more
    // chroma (delta q -14) and the values below. Head 7c0d98dc, pool levels
    // of rotation 2026-11-14: disjoint L3 (79 clips, single-point) J -0.02%
    // [-0.94, +0.75], pooled -0.12%, no guard; x86 instructions -12.2%,
    // Jetson cycles -8.0%. The other VP9 presets pin the previous values.
    ("vp9.tx_search_min_levels", 4.0),
    ("vp9.inter_rounding_divisor", 3.783),
    ("vp9.inter_tx_split_spread", 1.047),
    ("vp9.lambda_per_step_squared", 0.1006),
    ("planner.lambda_scale", 2.379),
    // The zero-trial split selector at half its fitted shift (engine
    // `split_selector.rs`, docs/handoff/planner-selector.md). nceval.train
    // against 9a0ff2c7c (draw 2026-11-21, k 0.1, cycles zen5 / graviton3
    // / graviton4 +2.1 / +1.4 / +1.3%): L3 J -0.55% [-0.78, -0.32]
    // BETTER; final-check (600 f) -0.86% [-1.11, -0.69], its worst-clip
    // periodic-key pulse guard tripped (+0.58 dB > +0.50), adopted on
    // judgement: that clip (meva_bus_detail, static) codes the same keys
    // to 0.01 dB in both arms while its P frames gain +0.06..+1.0 dB. On
    // from veryfast to slow since 2026-12-03 (the screens are in the preset
    // files; the 11-21 figures at k 0.6 were Fast +0.06, Faster +0.81,
    // Veryfast +1.53); slower pins it off, pending its screen.
    // `planner.split_selector` 1 is the engine default since 2026-12-03 (uniform settings); the
    // record above is this codec's evidence for it.
    ("planner.split_selector_scale", 0.5),
    ("quant.trellis_lambda_scale", 1.139),
    ("decision.intra_gate_variance", 6.857),
    ("vp9.filter_level_scale", 0.6274),
    ("vp9.chroma_delta_q", -14.0),
    ("vp9.inter_intra_dc_only", 1.0),
    // Exact candidate ranking on VP9's own filter, and the winner walk
    // over the winners whose residual is at least 0.25 lambda per sample
    // (H.264's gate). Fixed QP (23 clips, draw fixedqp-2026-11-20) J -2.1%
    // [-3.0, -1.2] at +13.6% x86 P instructions; whole encode (CBR 600,
    // the three chart timing clips, 150 f, callgrind) +9.9%. Pool k 0.1
    // (draw 2026-11-20): L2 (ladder) -0.78% [-1.23, -0.26], L3 (108 clips,
    // single-point) -1.24% [-1.69, -0.90], no guard; final-check (33
    // clips, 600 f, ladder) -1.53% [-1.78, -1.24]. Its periodic-key pulse
    // guard (+0.57 dB on the worst clip, 2 s keys) comes from better P
    // frames: the absolute key PSNR-Y moves -0.04..+0.13 dB on all six
    // clips, the eight frames before each key +0.0..+0.16 dB. The other
    // VP9 presets pin it off (not screened there).
    ("vp9.exact_ranking", 1.0),
    ("decision.winner_walk_steps", 3.0),
    ("decision.winner_walk_min_lambdas", 0.25),
    // The winner walk also walks a winner at the skip vector (NEARESTMV,
    // `decision.winner_walk_keeps_skip` 0). Codec reason: H.264 P_Skip and
    // HEVC cu_skip_flag tie residual-free coding to the inherited vector,
    // so moving it off costs the skip syntax; in VP9 any vector may skip
    // its residual and a moved NEARESTMV costs only its vector bits.
    // Kept unwalked, fixed QP (draw fixedqp-2026-11-20, quick): VP9
    // Default J +0.3 % [+0.1, +0.4], n 22.
    ("decision.winner_walk_keeps_skip", 0.0),
    // Periodic keys planned 2 QP units finer than the inter level, adopted
    // with the key-frame RD partition search (3ebca4466). The search itself
    // is off at medium (reverted 2026-11-22): on the published front's chart
    // timing (150 f, one key) the head cost Zen 5 cycles AV1 +5.3 %, AV2
    // +9.1 %, VVC +5.9 % against the same head with the search, these finer
    // keys, the AV1 / AV2 key trellis and H.264's key Intra_8x8 off, which
    // outweighs its J (L3 -0.33 to -0.55 %). The finer key adds no search
    // and stays (coordinator decision); a screen of it alone is queued.
    ("rate.key_level_finer", 2.0),
];

impl Vp9Backend {
    fn build_frame_header(
        &mut self,
        plan: &FramePlan,
        (key, context_use, qindex): (bool, ContextUse, u8),
        ref_slots: [u8; 3],
        segment_state: SegmentFeatures,
    ) -> FrameHeader {
        // A spatial layer's frame takes its size from a reference of its own
        // layer (VP9 §6.2.6: 4 bytes a frame); a key unit's enhancement
        // picture (whose references are the base) and a standalone `intra_only`
        // repair (whose receiver slot may still hold `S0` from the key unit)
        // write the explicit frame size.
        let size_from_ref = match &self.spatial {
            Some(sp) if !sp.current_layer.key_unit && sp.current_layer.intra_only => None,
            Some(sp) => {
                let size = (self.grids.width, self.grids.height);
                ref_slots
                    .iter()
                    .position(|&slot| sp.slot_sizes[usize::from(slot)] == Some(size))
            }
            None => Some(0),
        };
        let interp_filter = match &mut self.random {
            Some(random) => random.interp_filter(),
            None => INTERP_FILTERS
                .get(self.params.interp_filter.round() as usize)
                .copied(),
        };
        let refresh = if key {
            ALL_SLOTS
        } else {
            plan.references.refresh.0
        };
        FrameHeader {
            key,
            error_resilient: context_use.error_resilient,
            context_index: context_use.index,
            refresh_context: context_use.refresh,
            width: self.grids.width,
            height: self.grids.height,
            ref_slots,
            size_from_ref,
            refresh,
            interp_filter,
            allow_hp: !key
                && match &mut self.random {
                    Some(random) => random.allow_hp(),
                    None => f64::from(qindex) < f64::from(self.params.high_precision_qindex),
                },
            sharpness: match &mut self.random {
                Some(random) => random.sharpness(),
                None => self.params.filter_sharpness.round() as u8,
            },
            filter_level: match (&mut self.random, self.lossless) {
                (_, true) => 0,
                (None, false) if !key && !self.filter_effort.deblock => 0,
                (Some(random), false) => random.filter_level(),
                (None, false) => filter_level(
                    qindex,
                    plan.frame_type == FrameType::Key,
                    self.params.filter_level_scale,
                ),
            },
            base_q_idx: qindex,
            segmentation: Segmentation::disabled(segment_state),
            chroma_delta_q: match (self.lossless, self.chroma_policy) {
                (true, _) => 0,
                (false, Some(policy)) => policy_chroma_delta(
                    policy.after_error_ratio(self.grids.chroma_error_ratio),
                    qindex,
                ),
                (false, None) => self.own_chroma_delta(qindex),
            },
            colour: self.colour,
        }
    }
}

/// VP9's delta range (`delta_q` is 4 bits and a sign, §6.2.9).
const CHROMA_DELTA_LIMIT: i32 = 15;
/// VP9 8-bit steps over the H.264-normalised sample step (as AV1's).
const VP9_STEP_SCALE: f64 = 8.0;

/// The `delta_q_uv` (DC and AC) that puts chroma's AC step at frame qindex
/// `qindex` nearest the engine chroma policy's (`nc_encoder::chroma_policy`).
fn policy_chroma_delta(policy: nc_encoder::chroma_policy::ChromaPolicy, qindex: u8) -> i8 {
    let ac = |d: i32| f64::from(transform::Steps::new(qindex, 0, d as i8).ac);
    policy.closest_step_delta(-CHROMA_DELTA_LIMIT..=CHROMA_DELTA_LIMIT, VP9_STEP_SCALE, ac) as i8
}

/// The frame filter level from the quantizer (libvpx `LPF_PICK_FROM_Q`).
/// `scale` (`vp9.filter_level_scale`) multiplies the guess for tuning.
fn filter_level(qindex: u8, key: bool, scale: f32) -> u8 {
    let q = AC_QUANT[usize::from(qindex)];
    let guess = (q * FILTER_FROM_Q_SLOPE + FILTER_FROM_Q_OFFSET + (1 << (FILTER_FROM_Q_SHIFT - 1)))
        >> FILTER_FROM_Q_SHIFT;
    let guess = if key {
        guess - KEY_FILTER_REDUCTION
    } else {
        guess
    };
    ((guess as f32 * scale).round() as i32).clamp(0, i32::from(loopfilter::MAX_LEVEL)) as u8
}

/// The qindex whose AC step is closest to, without going below, `scale`
/// times that of `qindex` (libvpx `vp9_compute_qdelta`), at least 1 so the
/// frame stays lossy.
fn scaled_qindex(qindex: u32, scale: f64) -> u32 {
    let last = AC_QUANT.len() as u32 - 1;
    let step = |q: u32| f64::from(AC_QUANT[q as usize]);
    nc_encoder::scaled_quantizer(0..=last, step, qindex, scale)
        .unwrap_or(last)
        .max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::inter::cheapest_inter_mode;
    use crate::backend::inter::new_mv_codable;
    use crate::mvref::MvRefs;

    #[test]
    fn an_odd_difference_is_new_mv_only_with_high_precision() {
        // 2026-11-21 syntax stress: an odd (1/8) NEARMV vector chosen as NEWMV
        // beside an even nearest vector could not be coded (writer panic).
        let refs = MvRefs {
            nearest: Mv { row: 0, col: 8 },
            near: Mv { row: 3, col: 8 },
            mode_context: 0,
        };
        assert!(!new_mv_codable(&refs, refs.near, false));
        assert!(new_mv_codable(&refs, refs.near, true));
        assert!(new_mv_codable(&refs, Mv { row: 2, col: 8 }, false));
    }

    #[test]
    fn a_vector_outside_the_decoders_bound_is_not_new_mv() {
        // psy-rd branch, 2026-11-28: a far nearest vector plus a small
        // difference reached MV_UPP and libvpx marked the frame corrupt.
        let refs = MvRefs {
            nearest: Mv {
                row: -16_380,
                col: 16_380,
            },
            near: Mv::ZERO,
            mode_context: 0,
        };
        let codable = |row, col| new_mv_codable(&refs, Mv { row, col }, false);
        assert!(codable(-16_382, 16_382));
        assert!(!codable(-16_380, 16_384));
        assert!(!codable(-16_384, 16_380));
    }

    #[test]
    fn a_difference_past_the_coded_range_is_not_new_mv() {
        let costs = ModeCosts::new(&FrameContext::default());
        let refs = MvRefs {
            nearest: Mv { row: 0, col: -8000 },
            near: Mv::ZERO,
            mode_context: 0,
        };
        // 2048 samples right of a nearest vector 1000 samples left.
        let far = Mv { row: 0, col: 8384 };
        assert!(
            cheapest_inter_mode(&costs, &refs, far, false)
                .1
                .is_infinite()
        );
        let near = Mv { row: 0, col: 0 };
        assert!(
            cheapest_inter_mode(&costs, &refs, near, false)
                .1
                .is_finite()
        );
    }
}
