//! The H.264 [`CodecBackend`]: IDR pictures of intra macroblocks and P
//! pictures of partitioned `P_L0` macroblocks, `P_Skip` and intra ones,
//! each picture one slice (CABAC or CAVLC) with the deblocking filter
//! controlled per frame.
//!
//! Per frame one access unit: SPS + PPS + IDR slice for key frames (NAL
//! unit types 7, 8, 5), a non-IDR P slice (type 1) otherwise, predicted
//! from the references the layer structure keeps (`references`).
//! The engine walks 16x16 "superblocks", which are exactly the macroblocks in
//! raster (= decoding) order.

use core::cell::Cell;

use nc_common::nal::{
    SEI_RECOVERY_POINT, SEI_USER_DATA_UNREGISTERED, sei_payload_bytes, sei_rbsp, write_nal_unit,
};
use nc_common::{BitWriter, Picture, PlaneIndex, PlaneView};
use nc_dsp::{BlockSize, Dsp};
use nc_encoder::chroma_policy::ChromaPolicy;
use nc_encoder::{
    Block, BlockDecision, ChromaRamp, CodecBackend, ConfigError, DecisionParams, EncoderConfig,
    FramePlan, FrameType, IntraGate, Mv, ParamOverrides, PredictionMode, QuantParams, RdWalk,
    ReferenceChoice, RefreshWindow, RowFilter, StaticSkipTest, long_term_slot, rd_refine_vector,
    reference_slots, uses_long_term_slot,
};

use crate::cabac::{BinCosts, BinSink, CabacEncoder, MbPart, SliceKind};
use crate::cavlc::{CavlcEncoder, CavlcScratch};
use crate::chroma_offsets::{ChromaOffsets, pps_id};
use crate::deblock::{self, DeblockControl, Deblocking, deblock_mb_row};
use crate::intra4x4::{Intra4x4Rdo, Intra4x4Result, ModeRd, code_intra_4x4};
use crate::intra8x8::{Intra8x8Rdo, Intra8x8Result, code_intra_8x8};
use crate::macroblock::{
    ALL_QUADRANTS, CBP_CHROMA_AC, CBP_CHROMA_NONE, ChromaTrellis, Elimination, IntraModes,
    IntraNxnLevels, LumaTrellis, MbQuantizers, Prediction, Residual, ResidualKind, ResidualSkip,
    TrellisSettings, copy_prediction_views, inter_residual_skip, inter_residual_skip_views,
    intra_nxn_residual, predict_inter, predict_inter_chroma, predict_intra, reconstruct_macroblock,
    residual_skip_views, residual_skip_within, transform_macroblock, trellis_chroma_ac,
    trellis_luma, write_prediction, write_prediction_views,
};
use crate::mbinfo::{MbInfo, MbPartition, Neighbours};
use crate::mbqp::QpTracker;
use crate::mc::{MacroblockViews, McKernels, whole_sample_macroblock};
use crate::mvpred::{predict_16x16, skip_mv_from};
use crate::params::{
    Entropy, MAX_FRAME_NUM, StreamParams, idr_slice_header, p_slice_header, picture_parameter_set,
    sequence_parameter_set,
};
use crate::partition::{Motion, SplitSearch, choose_partition, mvd_bits};
use crate::predict::ChromaMode;
use crate::references::{NAL_REF_IDC_IDR, ReferenceTracker};
use crate::residual::trellis::TrellisQuantizer;
use crate::residual_rd::{choose_quadrants, luma_gains, luma_sse, prunable_quadrants};
use crate::skip_pred::{LumaScreen, NeighbourSads};
use crate::syntax::{CodedMb, ref_idx_ctx, ref_idx_first_inc, write_macroblock};

mod final_cost;
mod stress;
use stress::RandomSyntax;

/// Macroblock size.
const MB_LOG2: u8 = 4;
const MB_SIZE: usize = 1 << MB_LOG2;
/// Luma samples of a macroblock, the area the `I_NxN` gates are per sample of.
const MB_SAMPLES: f32 = (MB_SIZE * MB_SIZE) as f32;
/// The directional intra estimate's sub-block in P macroblocks (`Intra_8x8`).
const INTRA_ESTIMATE_LOG2: u8 = 3;
/// The `Intra_4x4` gate over the `Intra_8x8` one in the λ form
/// (`decision.intra_split_lambdas`): `Intra_4x4` codes four times the mode
/// decisions of `Intra_8x8` and is tried after it, so it must find more
/// error to pay. 2.5 is the ratio of the fixed gates the presets were tuned
/// with (24.31 and 9.6 SATD/sample, `H264Params` and `DEFAULT_PARAMS`).
const INTRA_4X4_LAMBDA_RATIO: f32 = 2.5;
/// QP range (8-bit video: 0..=51).
const QP_MAX: u32 = 51;

nc_encoder::param_group! {
    /// H.264's tunable heuristics (`nanocodec params`). Measured trade-offs
    /// of the defaults are in `docs/handoff/h264.md`. The defaults are the
    /// TRAIN-selected joint-search set (h264-overnight-20261107-v2 trial 51,
    /// later the `h264-balanced` preset, dropped 2026-11-15): full VAL natural BD-rate -14.5%
    /// PSNR-YUV / -12.6% VMAF-NEG and -11.7% instructions versus the earlier
    /// hand-tuned values; one noise point loses 0.036 dB (disclosed trade-off).
    pub struct H264Params ("h264") {
        /// Key frames are the reference every later frame predicts from
        /// (directly or through skips), so their quality is paid for once and
        /// inherited many times. Rounded to whole QP steps. The tuned 10.97
        /// left a key pulse 7.5 dB above steady state decaying over about 12
        /// frames; 6 (fixed QP, 4 clips x 4 QPs, 240 f single key):
        /// PSNR-YUV / VMAF BD -0.24% / -0.68%, worst-1% PSNR (key excluded)
        /// -1.5%, key pulse 7.5 -> 4.4 dB, frame-to-frame flicker unchanged
        /// (150 f: -0.7% / -1.2%). Rate control sizes keys itself.
        keyframe_qp_offset: 6.0, [0.0, 12.0],
            "key frames this many QP steps finer than inter frames: higher spends more on key frames",
        intra4x4_gate_satd: 24.314_306, [0.0, 64.0],
            "Intra_4x4 tried only above this Intra_16x16 SATD/sample: higher is faster",
        split_gate_satd: 33.347_725, [0.0, 96.0],
            "16x8/8x16/8x8 tried only above this 16x16 SATD/sample: higher is faster",
        /// A fixed SATD gate admits the same macroblocks at every QP, but a
        /// split pays for its extra vector bits more easily at fine
        /// quantisers (small λ). Positive values replace `split_gate_satd`
        /// with this multiple of √λ per sample, so the search widens at high
        /// rates and narrows at low ones.
        split_gate_lambda: 0.0, [0.0, 4.0],
            "if > 0, split search gate is this many sqrt(lambda) of 16x16 SATD/sample (replaces split_gate_satd): lower searches more",
        /// Macroblocks whose quadrant search vectors all lie within this
        /// many quarter samples of the 16x16 vector stay 16x16 without a
        /// split search (0: always search). The search vectors are
        /// whole-sample, so the exit misses the sub-sample motion
        /// differences fine texture has (docs/handoff/h264.md, "Fine
        /// texture vs x264 veryfast").
        split_uniform_qpel: 4.0, [0.0, 8.0],
            "16x16 kept without split search when every quadrant search vector is within this many quarter samples of it (rounded; 0 always searches): higher is faster",
        /// Quarter-sample refinement steps of each quadrant's vector in the
        /// split search (half then quarter sample). Each step costs four 8x8
        /// motion-compensated SATDs per quadrant.
        split_refine_steps: 2.0, [0.0, 2.0],
            "split search refinement steps per quadrant (rounded): 2 half+quarter sample, 1 quarter only, 0 none; lower is faster",
        /// Off by default since candidate C (with `analysis.window_half_width`
        /// 3 and `analysis.mixed_motion` 0, see `DEFAULT_PARAMS`): crowd P
        /// frames 43.89M -> 42.71M instructions; capped TRAIN BD +0.67% PSNR /
        /// +0.49% VMAF-NEG, VAL +0.36% / +0.28%.
        split_refine_mv16: 0.0, [0.0, 1.0],
            "1 also refines quadrants whose best vector is the (already refined) 16x16 one; 0 skips them: faster",
        /// A speed lever (H.264 Veryfast): 0 codes every inter macroblock as
        /// `P_L0_16x16` (or `P_Skip`), with no split search and no 8x8
        /// motion vectors gathered for it.
        partition_search: 1.0, [0.0, 1.0],
            "1 searches 16x8/8x16/8x8 partitions above the split gate; 0 codes every inter macroblock as 16x16: faster",
        /// A speed lever (H.264 Veryfast): intra macroblocks of P slices
        /// predict `Intra_16x16` and chroma from DC only (`Intra_4x4` keeps
        /// its own gate), sparing three luma and six chroma SATDs per trial.
        inter_intra_dc_only: 0.0, [0.0, 1.0],
            "1 tries only the DC Intra_16x16 and chroma modes for intra macroblocks in P slices: faster, coarser intra in P frames",
        subpel_skip_variance: 24.0, [0.0, 64.0],
            "no sub-pel refinement below this residual variance/sample: higher is faster",
        /// A fixed variance gate skips refinement on the same blocks at every
        /// QP, but at fine quantisers (small λ) the residual a sub-sample
        /// vector removes is worth far more bits: on grainy high-rate crowd
        /// content (crowd_pp22_027, QP 25) the fixed gate costs ~16% rate at
        /// equal PSNR. Positive values cap the gate at this multiple of λ
        /// per sample, so refinement widens at high rates only. It acts only
        /// where the bilinear ranking refines its winner (Faster, Veryfast;
        /// the exact ranking of Fast and up has no such gate). 0.4 binds below
        /// about QP 30 (λ < 60), under most of the benchmark ladder; rate-scaling
        /// audit 2026-11-28 (5 clips, 150 f, CBR): Faster -11.5 % / Veryfast
        /// -8.8 % BD at 4-9 Mbit/s 720p, -0.4 / 0.0 % at 300-800 kbit/s (lowlight
        /// up to -25 %). 0.2 gained more at high rate (Faster -14.4 %) but cost
        /// a drone clip +4.5 % in the pool's quick level (0.4: +1.7 %, L1 +0.19 %).
        // The 11-23 baseline value (2026-11-28): its later adoption is replayed through the front gate.
        subpel_skip_lambda: 0.0, [0.0, 1.0],
            "if > 0, the sub-pel skip gate is at most this many lambda of residual variance/sample: lower refines more at fine QPs",
        /// Ranks candidate vectors with the exact H.264 6-tap prediction
        /// (the engine's SVT light-PD1 flow, as HEVC and AV1 do) instead of
        /// libaom's bilinear sub-pixel variance, which mis-ranks fractional
        /// vectors on grainy and clean content alike.
        /// With `decision.codec_subpel_seed_lambdas` 0.1 (`DEFAULT_PARAMS`),
        /// 150-frame capped screen of 5 TRAIN clips: −9.7% PSNR-YUV / −6.5%
        /// VMAF v1 BD (lowlight_pp22_004 −21.1/−14.7, crowd_mot17_09
        /// −1.8/−0.3) for +7.3% crowd, +2.8% static, +1.9% bodycam P-frame
        /// instructions at QP37. The bilinear path's `subpel_skip_variance`,
        /// `subpel_skip_lambda` and `decision.skip_no_refine_lambdas` apply
        /// only when this is 0.
        exact_ranking: 1.0, [0.0, 1.0],
            "1 ranks inter candidates on exact 6-tap predictions (engine light-PD1 flow): slower, decides on the coded prediction",
        inter_zero_luma_scale: 1.0, [1.0, 4.0],
            "inter luma SAD zero-bound multiplier: higher skips more residual and partition work",
        // Default -3: staged TRAIN proxy-6 (150f) PSNR-YUV / VMAF v1 BD
        // -2.56% / -2.17% vs 0 (antare V1 +0.92%, others better); host
        // instructions +1.15% (crowd09 QP36): J = -1.68.
        chroma_qp_offset: -3.0, [-12.0, 12.0],
            "PPS chroma_qp_index_offset (both components): negative spends more bits on chroma",
        // As AV1's, VP9's and AV2's (`nc_encoder::coarse_chroma_extra`): the finer
        // chroma offset fades out at fine quantisers, where it cost the
        // direct loop at high rates. Off (0): not adopted, 2026-11-28,
        // H.264 Medium 26..34: loop -6.7 % BD at 4-9 Mbit/s, but pool quick
        // L1 J +1.02 %; 14..22 +0.17 % (docs/analysis/
        // rate-scaling-audit-2026-11-28.md section 9).
        chroma_qp_offset_coarse: 0.0, [-12.0, 0.0],
            "extra chroma_qp_index_offset reached at h264.chroma_qp_offset_coarse_end, ramped linearly from zero at h264.chroma_qp_offset_coarse_start (one PPS per offset; 0 off): with h264.chroma_qp_offset 0, chroma is finer only at coarse QPs",
        chroma_qp_offset_coarse_start: 26.0, [0.0, 51.0],
            "picture QP at which h264.chroma_qp_offset_coarse starts to apply",
        chroma_qp_offset_coarse_end: 34.0, [1.0, 51.0],
            "picture QP from which the whole h264.chroma_qp_offset_coarse applies",
        inter_zero_chroma_scale: 1.0, [1.0, 4.0],
            "inter chroma SAD zero-bound multiplier: higher skips more chroma residual work",
        inter_rounding_divisor: 5.602_792_3, [2.0, 16.0],
            "inter quantisation rounding is 1/N of a step (N rounded to integer): lower preserves more texture at greater rate",
        eliminate_luma_8x8: 2.303_169, [0.0, 10.0],
            "drop inter 8x8 luma blocks costing less (JM scale): higher drops more",
        eliminate_luma_mb: 6.0, [0.0, 16.0],
            "drop all inter luma below this macroblock cost: higher drops more",
        eliminate_chroma_ac: 3.915_538, [0.0, 10.0],
            "drop inter chroma AC costing less: higher drops more",
        /// Static macroblocks (pre-analysis, noise-aware) are offered
        /// `P_Skip` before the engine's mode decision; accepted only when
        /// the skip prediction passes the zero-residual SAD test below, so
        /// a declined block takes the normal decision. Saves the candidate
        /// measurements on still backgrounds.
        static_skip: 1.0, [0.0, 1.0],
            "1 offers static macroblocks P_Skip before mode decision (accepted only if the skip prediction's residual quantises to zero); 0 never: faster with 1",
        static_skip_luma_scale: 1.0, [0.25, 4.0],
            "static P_Skip luma 4x4 SAD bound, as a multiple of the inter zero bound: higher skips more",
        static_skip_chroma_scale: 1.0, [0.25, 4.0],
            "static P_Skip chroma 4x4 and DC SAD bounds, as a multiple of the inter zero bounds: higher skips more",
        /// The neighbour screen of the zero-residual luma test (`skip_pred.rs`)
        /// on the static skip and the 16x16 inter test: a macroblock's luma
        /// passes or fails as a whole beside its neighbours' SADs.
        skip_pred_sad: 0.0, [0.0, 8.0],
            "above 0 passes or fails a macroblock's luma residual as a whole when its 16x16 SAD is well below or above its left/top/top-right neighbours' (the 4x4 zero test decides the rest): higher decides more blocks that way (0: off)",
        /// Rate-distortion pruning of inter luma residuals (`residual_rd`):
        /// sparse luma quadrants are kept only when the squared error they
        /// remove exceeds this multiple of λ times their CABAC bits.
        residual_rd_lambda: 0.0, [0.0, 4.0],
            "sparse inter luma quadrants kept only if their squared-error gain exceeds this many lambda per CABAC bit (0: off): higher drops more",
        /// With `quant.trellis` on, also trellis-quantise `I_16x16`
        /// macroblocks (luma AC; with `quant.trellis_chroma` > 0 their
        /// chroma AC), in key frames only when `quant.trellis_key` is 1.
        trellis_i16x16: 0.0, [0.0, 1.0],
            "1 also trellis-quantises I_16x16 macroblocks' luma AC (and chroma AC with quant.trellis_chroma): slower, fewer bits per intra macroblock",
        /// As `trellis_i16x16` for `I_NxN` macroblocks: each 4x4 block is
        /// trellised before it is reconstructed, so later blocks predict
        /// from the trellised reconstruction.
        trellis_i4x4: 0.0, [0.0, 1.0],
            "1 also trellis-quantises Intra_4x4 luma blocks (and the macroblock's chroma AC with quant.trellis_chroma): slower, fewer bits per intra macroblock",
        /// Coded inter luma uses the 8x8 transform (`inter_residual_kind`);
        /// this also codes it with 4x4 transforms and keeps the one with the
        /// lower squared error plus λ times its CABAC bits.
        transform_size_rd: 0.0, [0.0, 1.0],
            "1 chooses each coded inter macroblock's luma transform size (4x4 or 8x8) by rate-distortion cost: slower, better compression",
        /// Intra macroblocks by squared error plus λ times their CABAC bits
        /// instead of SATD: each `Intra_4x4` block's mode among the
        /// `intra_rd_candidates` best by SATD, and `Intra_4x4` against the
        /// `Intra_16x16` mode SATD chose.
        intra_rd: 0.0, [0.0, 2.0],
            "rate-distortion intra decisions (rounded): 0 off (SATD), 1 in key frames, 2 in every frame; higher is slower, better intra",
        intra_rd_candidates: 9.0, [1.0, 9.0],
            "with intra_rd, the Intra_4x4 modes per block (lowest SATD cost first, rounded) coded and priced: lower is faster",
        /// The shortlist (module comment of `intra_nxn`) evaluates 5-7 of
        /// the nine `Intra4x4PredMode`s per block.
        intra4x4_all_modes: 0.0, [0.0, 1.0],
            "1 evaluates all nine Intra_4x4 modes per block instead of the 5-7 mode shortlist: slower, better intra prediction",
        /// `I_NxN` with `Intra_8x8` prediction and the 8x8 transform
        /// (`transform_size_8x8_flag`, High profile), tried above its own
        /// gate and before `Intra_4x4`, which then stops as soon as it
        /// costs more than the best so far.
        intra8x8: 0.0, [0.0, 2.0],
            "Intra_8x8 macroblocks (8x8 transform; rounded): 0 never, 1 in key frames, 2 in every frame; higher is slower, better intra",
        intra8x8_gate_satd: 24.314_306, [0.0, 64.0],
            "with intra8x8, Intra_8x8 tried only above this Intra_16x16 SATD/sample: higher is faster",
        intra8x8_all_modes: 0.0, [0.0, 1.0],
            "1 evaluates all nine Intra_8x8 modes per block instead of the 5-7 mode shortlist: slower, better intra prediction",
        /// `Intra_8x8` blocks by squared error plus λ times their CABAC bits
        /// (mode and levels) instead of SATD, as `Intra_4x4` blocks are with
        /// `intra_rd`: each block codes this many of the modes with the
        /// lowest SATD cost and keeps the cheapest (`intra8x8::Intra8x8Rdo`).
        /// In the slices `intra_rd` covers.
        intra8x8_rd_candidates: 0.0, [0.0, 9.0],
            "with intra_rd, the Intra_8x8 modes per block (lowest SATD cost first, rounded) coded and priced, 0: by SATD alone; higher is slower, better intra",
        /// Also trellis-quantise `Intra_8x8` luma blocks (each before the
        /// next one predicts from it): in key frames when `quant.trellis_key`
        /// is 1, whether or not `quant.trellis` is on (`H264Trellis::serves`),
        /// and in P frames with `quant.trellis`. The one intra trellis that
        /// pays on a key (keys alone, 30 clips, bits at equal J,
        /// docs/analysis/cheaper-keys-2026-12-01.md §4): at
        /// `trellis_intra_lambda_ratio` 0.4, -2.4 % for 1.13x the key's time
        /// (`Intra_4x4` -1.1 % at 1.73x, `I_16x16` -0.1 %).
        trellis_i8x8: 0.0, [0.0, 1.0],
            "1 also trellis-quantises Intra_8x8 luma blocks: slower, fewer bits per intra macroblock",
        /// The intra trellis's λ as a multiple of the inter one
        /// (`quant.trellis_lambda_scale` times the mode-decision λ): an intra
        /// block's reconstruction is the prediction of the blocks after it, so
        /// a level dropped costs more than its own error. Codec reason for a
        /// local value: at the shared scale (1.3 on H.264) the intra trellis
        /// loses on keys (one frame, 0.15 share, 23 clips: Intra_8x8 J +3.3 %,
        /// all three kinds +1.9 %); at 0.4-0.7 of it Intra_8x8 gains -2.1 %.
        trellis_intra_lambda_ratio: 1.0, [0.1, 2.0],
            "the intra macroblocks' trellis lambda as a multiple of the inter trellis lambda: lower keeps more intra levels",
        /// Where the `I_NxN` trellis runs (`trellis_i8x8`, `trellis_i4x4`): 0 in every
        /// `Intra_8x8` / `Intra_4x4` trial, so the macroblock type is decided on trellised
        /// levels; 1 only once the type is decided, by coding the winning `I_NxN` type again
        /// with it (x264's `trellis 1`). The trials quantise plainly, so their later blocks
        /// predict from a slightly different reconstruction and a few decisions change; the
        /// winner's coding is the one the trial with the trellis would have made. Keys alone
        /// (30 clips, bits at equal J against the same settings with 0, under the K1 key
        /// settings of docs/analysis/cheaper-keys-2026-12-01.md): veryfast +0.0 % at 0.88x
        /// the key's CPU (callgrind 131.9 M -> 118.3 M instructions, one 960x540 key); medium
        /// +1.0 % at 0.96x (its macroblock type is chosen by RD cost, which sees the trellis's
        /// levels), so it is a setting for the rungs that choose the type by SATD.
        trellis_intra_final: 0.0, [0.0, 1.0],
            "1 trellis-quantises I_NxN luma only when coding the winning macroblock type again, not in every Intra_8x8 / Intra_4x4 trial: faster, slightly different decisions",
        /// A speed lever (H.264 Faster): `disable_deblocking_filter_idc` 1 in P
        /// slices skips the boundary-strength pass and every edge filter of
        /// the frame. Key frames stay filtered: every later frame predicts
        /// from them. Legal (§7.4.3), but blockier references at low rates.
        /// Measured vs H.264 Fast: J_real (proxy-4, 60 f, CBR ladder) +3.4%
        /// (crowd +8.9); Jetson instructions at fixed QP +0.2 / -2.4%
        /// (crowd 39 / bodycam 45: the blockier references code more
        /// residual), CPU time at the 600 kbps rung -3.5% (on top of the
        /// H.264 Faster search levers). Not in H.264 Faster: blocking then
        /// accumulates over long GOPs (single key, 300 f, 600 kbps,
        /// static_meva_hospital -0.83 / -1.15 / -1.25 dB per third, against
        /// -0.64 / -0.69 / -0.70 with the filter on).
        deblock_inter: 1.0, [0.0, 1.0],
            "0 switches the deblocking filter off in P slices (key frames stay filtered): faster, blockier at low rates",
        deblock_alpha_offset: 0.0, [-6.0, 6.0],
            "slice_alpha_c0_offset_div2 (§7.4.3): higher treats more edges as blocking and allows larger corrections (more filtering)",
        deblock_beta_offset: 0.0, [-6.0, 6.0],
            "slice_beta_offset_div2 (§7.4.3): higher filters edges with more texture across them (more filtering)",
        /// Where `deblock_beta_offset` applies: only on slices coded at
        /// this QP or coarser (0: every slice). A positive beta offset
        /// clears specks a skip carries on flat background, which show at
        /// coarse QP; at finer QP it filters real texture (31 clips, CBR
        /// ladder: beta +2 gained at the lowest rung, lost above it;
        /// docs/analysis/trailing-dots-2026-11-30.md).
        deblock_beta_offset_qp_from: 0.0, [0.0, 51.0],
            "with deblock_beta_offset, the slice QP from which it applies (0: every slice): higher limits the offset to coarser, low-rate slices",
        /// A speed lever (H.264 Veryfast): CAVLC slice data
        /// (`entropy_coding_mode_flag` 0, `cavlc.rs`) instead of CABAC. Mode
        /// decision and the rate-distortion tools keep pricing with the
        /// CABAC model (its contexts at their slice-initial state).
        cavlc: 0.0, [0.0, 1.0],
            "1 codes the slice data with CAVLC instead of CABAC: faster entropy coding, more bits",
        /// The encoder's 8x8 scaling lists (`nc_dsp::H264_PSY_8X8_ZIGZAG`,
        /// coded in the SPS), on every rung: H.264's own defaults (Table
        /// 7-4) were tried first and lost (quick, draw 2026-11-28, medium: L1
        /// +10.7 %), their DC weight 6 being 2.7x finer than flat. Quick
        /// (draw 2026-11-28, build 5d62070d; J net of rented-core CPU, c8i
        /// and c8g): medium L1 -0.77 % [-1.34, +0.19], probe 1/150 -2.15 %,
        /// 1/300 -0.32 % (dCPU +2.7 % L1, -1.6 % / +1.6 % at the shares, as
        /// rate control moves); 600-frame proportionate check (12 clips,
        /// keys every 150) -1.70 % [-2.61, -1.29] BETTER, no guard; fast L1
        /// -1.24 % [-1.66, -0.61]; faster quality L1 -2.63 %, check -3.40 %
        /// [-4.92, -2.39]. A perceptual trade: PSNR-YUV loses, VMAF v1 and
        /// MS-SSIM gain (medium L1 quality +1.6 / -2.5 / -3.2 %).
        // The 11-23 baseline value (2026-11-28): its later adoption is replayed through the front gate.
        scaling_list: 0.0, [0.0, 1.0],
            "1 codes 8x8 scaling lists (flat DC and low frequencies, coarser high ones, 16..64 intra / 16..54 inter) and quantises with them; 0 flat",
        /// x264's `subme` 8/9: inter macroblocks decided by their coded cost
        /// (squared error of all three planes after quantisation plus λ
        /// times the macroblock's CABAC bits) instead of SATD + λ·vector
        /// bits. 1 walks each partition's final vector to its best
        /// quarter-sample neighbour (`nc_encoder::rd_refine_vector`); 2 first
        /// picks between 16x16 and the best split shape the SATD search
        /// ranked (no further gain: J -2.9% vs -3.0%). Fixed QP, quick pool
        /// level (n=23) vs the Default, with x86 P-frame instructions:
        /// square, 2 steps, no SATD gate J -3.0% at +287%; the defaults
        /// below (square, 2 steps, gate 1.0) -2.5% [-3.6, -2.0] at +96%;
        /// gate 17/16 -2.8% at +172%; cross, 1 step, gate 1.0 -1.5% at +51%.
        /// Off: k* about 0.03 at best, below medium's k. A slow-rung
        /// candidate (docs/handoff/h264.md, "RD refinement").
        /// The engine's final decision stage (`final_cost.rs`) prices its
        /// candidates' chroma too: chroma predicted (inter) or DC
        /// (`Intra_16x16`), transformed, reconstructed into scratch, its
        /// error and bits added.
        final_chroma: 0.0, [0.0, 1.0],
            "1 prices chroma (error and bits) in the final decision stage's coded costs, 0 luma only: 1 is slower",
        rd_refine: 0.0, [0.0, 2.0],
            "rate-distortion inter refinement (rounded): 0 off, 1 quarter-sample RD on the final vectors, 2 also 16x16 vs best split by RD; higher is slower, better compression",
        rd_refine_steps: 2.0, [1.0, 3.0],
            "with rd_refine, quarter-sample moves per vector at most (rounded): higher is slower",
        rd_refine_square: 1.0, [0.0, 1.0],
            "with rd_refine, 1 tries all eight quarter-sample neighbours per move, 0 the four in its row and column: 0 is faster",
        /// x264's `refine_qpel_rd` gate (`SATD_THRESH`, 17/16 there): a
        /// neighbour is coded and priced only when its luma SATD is within
        /// this multiple of the best vector's so far; the SATD needs only
        /// the luma prediction, which the coded cost computes first anyway.
        /// 1.0 keeps most of 17/16's gain at about half its work (above).
        rd_refine_satd_margin: 1.0, [0.0, 4.0],
            "with rd_refine, a neighbour is priced only if its luma SATD is at most this multiple of the best so far (0: always): lower is faster",
    }
}

/// NAL unit headers (§7.3.1): `nal_ref_idc` and the unit type.
const NAL_SPS: u8 = 0x67;
const NAL_PPS: u8 = 0x68;
/// SEI NAL unit header: `nal_ref_idc` 0, type 6 (§7.4.1, Table 7-1).
const NAL_SEI: u8 = 0x06;
/// `nal_unit_type` of IDR and non-IDR slices (Table 7-1).
const NAL_TYPE_IDR_SLICE: u8 = 5;
const NAL_TYPE_NON_IDR_SLICE: u8 = 1;
/// Position of `nal_ref_idc` in the NAL unit header byte.
const NAL_REF_IDC_SHIFT: u8 = 5;

/// H.264's rate model: the shared QP calibration, plus the start-up
/// lookahead's first-key cap (`rate.first_key_lookahead`) of 0.3 buffers
/// under camera motion. `J_real` TRAIN, 150 f, vs off: -0.7% (pan -2.2%,
/// bodycam -1.1%, lowlight -0.8%, worst-1% Y -2.1%; crowd and static
/// byte-identical, no guard tripped).
const RATE_MODEL: nc_encoder::RateModel = nc_encoder::RateModel {
    // The first key's prior (2026-11-30): 0.08 x the first key's median spend of its plan,
    // 0.90 at R2's 12-frame cap (30 history clips x 4 CBR rates, medium), so it spends
    // about all of it (docs/analysis/key-size-regression-2026-11-30.md section 6): 0.072.
    // 2026-12-01: times 0.922, the key's bits at equal quality under the key settings of
    // `DEFAULT_PARAMS` (docs/analysis/cheaper-keys-2026-12-01.md §4.5), so the cheaper key
    // still spends its plan: first key share 0.43 -> 0.43 on the same clips.
    first_key_bits_per_pixel: 0.0664,
    first_key_lookahead: 0.3,
    first_key: Some(nc_encoder::first_key_model::FirstKeyCalibration {
        weights: [
            0.61971, 0.954_124, 0.065_407, 0.513_316, 0.131_066, -0.611_369, -0.043_712, 0.265_619,
            0.853_049,
        ],
        fast_bias: -0.000_356,
    }),
    ..nc_encoder::RateModel::QP
};

/// The reference encoder's mode-decision multiplier for squared error,
/// `λ = 0.85 · 2^((QP − 12) / 3)`.
const LAMBDA_SCALE: f32 = 0.85;

/// Rough signalling cost estimates (bits) for mode ranking, from the
/// binarizations of §9.3.2 with typical context probabilities. Provisional.
const SKIP_BITS: f32 = 1.0;
const INTER_16X16_OVERHEAD_BITS: f32 = 4.0; // skip flag, mb_type, a cheap cbp
const INTRA_16X16_BITS: f32 = 9.0; // skip flag, prefix, mb_type, chroma mode

#[inline]
fn inter_mv_bits(mv: Mv, mvp: Mv, overhead: f32) -> f32 {
    overhead
        + mvd_bits(i32::from(mv.x) - i32::from(mvp.x))
        + mvd_bits(i32::from(mv.y) - i32::from(mvp.y))
}

/// The H.264 backend.
#[derive(Debug)]
pub struct H264Backend {
    /// Pixel kernels, chosen for this CPU.
    dsp: Dsp,
    /// The inter prediction kernels, resolved once from `dsp`.
    mc: McKernels,
    params: StreamParams,
    /// Cached MV range for `params.level_idc` (avoid recomputing per MV candidate).
    mv_range: crate::params::MvRange,
    /// The configured QP, used for inter frames.
    rate_control_enabled: bool,
    base_qp: u8,
    /// `EncoderConfig::key_qp_offset`: replaces `h264.keyframe_qp_offset`
    /// for fixed-QP key frames when set.
    key_qp_offset: Option<i32>,
    /// QP of the current frame (finer for key frames).
    qp: u8,
    /// Squared-error and SATD weights at `mb_qp`, scaled by `lambda_scale`.
    rd_lambda: f32,
    satd_lambda: f32,
    /// The frame's [`FramePlan::lambda_scale`].
    lambda_scale: f32,
    /// Quantisers at `mb_qp`.
    quantizers: MbQuantizers,
    /// The QP `rd_lambda`, `satd_lambda` and `quantizers` belong to: the
    /// frame QP between macroblocks, a macroblock's own QP while it is coded
    /// (`BlockDecision::qp_offset`).
    mb_qp: u8,
    /// Quantisers of every QP used so far at `chroma_offset` (the tuning
    /// never changes).
    quantizer_cache: Vec<Option<MbQuantizers>>,
    /// The engine chroma policy's offsets (`chroma.policy` 1) or the
    /// chroma offset ramp's, one PPS each; `None` keeps the single PPS of
    /// `h264.chroma_qp_offset`.
    chroma_offsets: Option<ChromaOffsets>,
    /// The current picture's `chroma_qp_index_offset`.
    chroma_offset: i8,
    /// `QP_Y` prediction of the current slice (`mbqp.rs`).
    qp_tracker: QpTracker,
    /// State of every coded macroblock of the current picture.
    mbs: Vec<Option<MbInfo>>,
    slice: SliceKind,
    /// `frame_num` and reference slot bookkeeping (`references.rs`) as
    /// committed by the previous picture.
    references: ReferenceTracker,
    /// The bookkeeping after the current picture, committed by
    /// `commit_frame` (the recode contract: `begin_frame` may run again).
    next_references: Option<ReferenceTracker>,
    /// `nal_ref_idc` of the current picture.
    nal_ref_idc: u8,
    /// `num_ref_idx_l0_active_minus1 + 1` of the current slice: 2 when the
    /// frame has the engine's second reference (index 1, the long-term
    /// picture; `references.rs`).
    active_references: u8,
    /// `ref_idx_l0` of the reference the engine selected for the
    /// macroblock being decided or coded (`CodecBackend::select_reference`).
    selected_ref: u8,
    /// `idr_pic_id`, alternating so consecutive IDR pictures differ (§7.4.3).
    idr_pic_id: u32,
    /// The slice's CABAC encoder: its writer, and in CAVLC streams only
    /// the rate model decisions price with (never written).
    cabac: Option<CabacEncoder>,
    /// The slice's CAVLC writer in CAVLC streams (`h264.cavlc`).
    cavlc: Option<CavlcEncoder>,
    /// The last CAVLC slice's store, for the next one.
    cavlc_scratch: CavlcScratch,
    /// CABAC bin costs by probability state, for pricing macroblocks.
    bin_costs: BinCosts,
    access_unit: Vec<u8>,
    /// The encoder information SEI RBSP written after every key frame's
    /// parameter sets (`CodecBackend::set_encoder_info`), if any.
    encoder_info: Option<Vec<u8>>,
    /// The motion search's 8x8 vectors of the macroblock about to be coded
    /// (`sub_block_motion`).
    sub_vectors: Option<[Mv; 4]>,
    /// The engine's split override opens the macroblock about to be coded
    /// (`sub_block_motion`).
    split_forced: bool,
    /// Predicted vectors of the macroblock being decided; cleared when a
    /// macroblock is coded (its neighbours' state changes).
    predicted: Cell<Option<PredictionCache>>,
    /// The levels of the macroblock being coded, reused across macroblocks
    /// (see [`Residual::reset`]).
    residual: Box<Residual>,
    /// The 4x4-transform alternative of a coded inter macroblock
    /// (`h264.transform_size_rd`), allocated on first use.
    alt_residual: Option<Box<Residual>>,
    /// The macroblock accepted by `try_static_skip` and its skip
    /// prediction, consumed by its `encode_block`.
    static_skip: Option<(usize, usize)>,
    static_pred: Box<Prediction>,
    /// The frame's 16x16 luma SADs for `h264.skip_pred_sad`.
    neighbour_sads: NeighbourSads,
    /// The prediction buffer of the macroblock being coded, reused: every
    /// mode writes all of it, and a fresh zeroed one per macroblock was a
    /// 384-byte memset (crowd QP 36: 1.2M of 689M instructions).
    mb_pred: Option<Box<Prediction>>,
    /// Trial predictions of `h264.rd_refine`, reused across macroblocks.
    rd_pred: Option<Box<Prediction>>,
    /// The final decision stage's trial prediction, reused
    /// (`final_cost.rs`).
    final_pred: Option<Box<Prediction>>,
    /// The `Intra_16x16` prediction of the last final-stage intra screen.
    screened_intra: Option<final_cost::ScreenedIntra>,
    /// The exact 16x16 luma prediction of the engine's winning fractional
    /// candidate (`h264.exact_ranking`), taken when that macroblock is coded.
    exact_luma: Cell<Option<ExactLuma>>,
    /// Tunable heuristics.
    tuning: H264Params,
    /// The shared `I_NxN` gate's multiple (`decision.intra_split_lambdas`;
    /// 0: the fixed `h264.intra*_gate_satd`).
    intra_split_lambdas: f32,
    /// The key frames' multiple of it (`decision.intra_split_key_scale`).
    intra_split_key_scale: f32,
    /// The settings of the frame's light macroblocks (`effort_class.rs`),
    /// swapped with `tuning` while a light macroblock is coded.
    light: Option<LightTuning>,
    /// Intra-refresh window of the current frame (`CodecBackend::set_refresh`).
    refresh: Option<RefreshWindow>,
    /// The slice's `cabac_init_idc` and deblocking (0, default but in stress tests).
    cabac_init_idc: u8,
    deblock: Deblocking,
    /// `debug.random_decisions` only (`CodecBackend::enable_random_decisions`):
    /// random syntax choices replace the backend's own.
    random: Option<RandomSyntax>,
    /// The frame's texture-energy term (`psy.rd_strength`), which the final
    /// stage's pricing adds to its luma distortion (`final_cost.rs`,
    /// `nc_encoder::PsyRd`); `None` while off.
    psy_rd: Option<nc_encoder::PsyRd>,
    /// The source tile energies of the macroblock the final stage last
    /// priced, kept across its candidates (`nc_encoder::SourceEnergies`).
    psy_source: std::cell::RefCell<nc_encoder::SourceEnergies>,
    /// `quant.trellis`: trellis quantisation of coded residuals.
    trellis: Option<H264Trellis>,
    /// `quant.rd_trim`: rate-aware trimming of inter macroblocks' coded
    /// luma while the trellis is off.
    rd_trim: Option<nc_encoder::RateTrim>,
}

/// The registered trellis controls (`nc_encoder::QuantParams`,
/// `h264.trellis_i16x16`, `h264.trellis_i4x4`, `h264.trellis_i8x8`) and the search's buffers. Inter macroblocks' luma,
/// optionally their chroma AC and intra macroblocks' AC; the DC blocks and
/// `Intra_4x4` luma (quantised while predicting) keep the plain quantiser.
#[derive(Debug)]
struct H264Trellis {
    /// The engine's trellis controls; the chroma AC scale applies before
    /// the squared chroma/luma step ratio, and key frames hold only intra
    /// macroblocks.
    settings: nc_encoder::TrellisSettings,
    /// `quant.trellis`: P slices are trellised too. Without it only the
    /// intra macroblocks of key frames are (`h264.trellis_i*` under
    /// `quant.trellis_key`), so a rung that leaves the trellis off its P
    /// frames can still take the key frames' values.
    inter_frames: bool,
    search: crate::residual::trellis::TrellisQuantizer,
}

impl H264Trellis {
    fn from_params(quant: &QuantParams) -> Option<Self> {
        let settings = nc_encoder::TrellisSettings::configured(quant);
        let inter_frames = quant.trellis >= 0.5;
        (inter_frames || settings.key_frames).then(|| Self {
            settings,
            inter_frames,
            search: crate::residual::trellis::TrellisQuantizer::default(),
        })
    }

    /// Whether any macroblock of a `slice` may be trellised.
    fn serves(&self, slice: SliceKind) -> bool {
        self.inter_frames || slice == SliceKind::I
    }

    /// The trellis λ (sample squared error per bit) of macroblocks coded as
    /// `kind`, from the mode-decision λ `rd_lambda` and the frame's `tuning`.
    fn lambda(
        &self,
        rd_lambda: f32,
        kind: ResidualKind,
        slice: SliceKind,
        tuning: &H264Params,
    ) -> f32 {
        let intra = if kind.is_inter() {
            1.0
        } else {
            tuning.trellis_intra_lambda_ratio
        };
        rd_lambda * self.settings.lambda_scale_for(slice == SliceKind::I) * intra
    }

    /// Whether macroblocks coded as `kind` in a `slice` are trellised.
    fn covers(&self, kind: ResidualKind, slice: SliceKind, tuning: &H264Params) -> bool {
        let kind_covered = match kind {
            ResidualKind::Inter | ResidualKind::Inter8x8 => true,
            ResidualKind::Intra16x16 => tuning.trellis_i16x16 >= 0.5,
            ResidualKind::Intra4x4 => tuning.trellis_i4x4 >= 0.5,
            ResidualKind::Intra8x8 => tuning.trellis_i8x8 >= 0.5,
        };
        kind_covered && self.serves(slice) && self.settings.covers(slice == SliceKind::I)
    }
}

/// The cached predicted vectors of macroblock `index` (`(col, row)`). The
/// 16x16 prediction is only computed when needed: a skip vector that is
/// zero by the neighbour rule (§8.4.1.1, nearly every static macroblock)
/// does not need it, and a static skip then never asks for it.
#[derive(Debug, Clone, Copy)]
struct PredictionCache {
    index: (usize, usize),
    /// The reference index `mvp` predicts for.
    ref_idx: u8,
    skip: Mv,
    mvp: Option<Mv>,
    ref_idx_bits: Option<f32>,
}

/// An exact 6-tap luma prediction the engine already computed while ranking:
/// the macroblock at `origin` predicted at `mv` from reference `ref_idx`.
#[derive(Debug, Clone, Copy)]
struct ExactLuma {
    origin: (usize, usize),
    mv: Mv,
    ref_idx: u8,
    pixels: [u8; MB_SIZE * MB_SIZE],
}

/// The vectors a macroblock can signal most cheaply.
#[derive(Debug, Clone, Copy)]
struct PredictedVectors {
    /// The `P_Skip` vector; `None` for a reference index other than 0,
    /// which `P_Skip` cannot use (§8.4.1.1).
    skip: Option<Mv>,
    /// The 16x16 predicted vector for the selected reference index.
    mvp: Mv,
    /// Cached bit cost of signalling `selected_ref` for this macroblock.
    ref_idx_bits: f32,
}

/// How a macroblock is coded once its intra choice is made: the intra
/// choice, or inter at a vector (the engine's, or the fallback its intra
/// choice lost to).
enum MbPlan {
    Intra(MbChoice),
    Inter(Mv),
}

/// How a macroblock is going to be predicted.
enum MbChoice {
    Intra16x16(IntraModes),
    Intra4x4 {
        modes: IntraModes,
        /// Boxed: its levels are 1 KB, and an unboxed variant made every
        /// `MbChoice` (inter ones included) that size, copied on each return.
        i4: Box<Intra4x4Result>,
    },
    Intra8x8 {
        modes: IntraModes,
        /// Boxed as `Intra4x4`'s.
        i8: Box<Intra8x8Result>,
    },
    Inter {
        partition: MbPartition,
        mvs: [Mv; 4],
    },
}

/// The luma of an `I_NxN` macroblock as its trial coded it.
#[derive(Clone, Copy)]
enum NxnLuma<'a> {
    Blocks4x4(&'a Intra4x4Result),
    Blocks8x8(&'a Intra8x8Result),
}

impl<'a> NxnLuma<'a> {
    fn levels(self) -> IntraNxnLevels<'a> {
        match self {
            Self::Blocks4x4(i4) => IntraNxnLevels::Blocks4x4(&i4.levels),
            Self::Blocks8x8(i8) => IntraNxnLevels::Blocks8x8(&i8.levels),
        }
    }

    /// The macroblock to write, with chroma mode `chroma` and `residual`.
    fn coded(self, chroma: ChromaMode, residual: &Residual) -> CodedMb<'_> {
        match self {
            Self::Blocks4x4(i4) => CodedMb::Intra4x4 {
                luma_modes: i4.modes,
                chroma,
                residual,
            },
            Self::Blocks8x8(i8) => CodedMb::Intra8x8 {
                luma_modes: i8.modes,
                chroma,
                residual,
            },
        }
    }
}

/// The luma samples of the macroblock at `(x, y)` of `picture`.
fn copy_luma(picture: &Picture, (x, y): (usize, usize)) -> [u8; MB_SIZE * MB_SIZE] {
    let region = picture
        .plane(nc_common::PlaneIndex::Y)
        .region(x as isize, y as isize, MB_SIZE, MB_SIZE)
        .expect("macroblock inside the picture");
    let mut out = [0; MB_SIZE * MB_SIZE];
    for (r, row) in out.as_chunks_mut::<MB_SIZE>().0.iter_mut().enumerate() {
        row.copy_from_slice(region.row(r));
    }
    out
}

/// Write `luma` (from [`copy_luma`]) back over the macroblock at `(x, y)`.
fn restore_luma(picture: &mut Picture, (x, y): (usize, usize), luma: &[u8; MB_SIZE * MB_SIZE]) {
    let mut region = picture
        .plane_mut(nc_common::PlaneIndex::Y)
        .region_mut(x as isize, y as isize, MB_SIZE, MB_SIZE)
        .expect("macroblock inside the picture");
    for (r, row) in luma.as_chunks::<MB_SIZE>().0.iter().enumerate() {
        region.row_mut(r).copy_from_slice(row);
    }
}

impl H264Backend {
    fn mb_index(block: &Block) -> (usize, usize) {
        (block.x / MB_SIZE, block.y / MB_SIZE)
    }

    /// `zero` with its luma verdict replaced by the neighbour screen's where
    /// the screen is sure (`h264.skip_pred_sad`), its SAD recorded for the
    /// macroblocks after it; `zero` unchanged when the screen is off.
    fn screen_luma(
        &mut self,
        (x, y): (usize, usize),
        zero: ResidualSkip,
        bound: u32,
    ) -> ResidualSkip {
        let strength = self.tuning.skip_pred_sad;
        if strength <= 0.0 {
            return zero;
        }
        let pos = (x / MB_SIZE, y / MB_SIZE);
        let verdict = self
            .neighbour_sads
            .screen(pos, zero.luma_sad, bound, strength);
        self.neighbour_sads.record(pos, zero.luma_sad);
        match verdict {
            LumaScreen::Pass => ResidualSkip {
                luma: true,
                luma_quadrants: ALL_QUADRANTS,
                ..zero
            },
            LumaScreen::Fail => ResidualSkip {
                luma: false,
                ..zero
            },
            LumaScreen::Unsure => zero,
        }
    }

    /// The intra prediction of macroblock `(col, row)`: the best
    /// `Intra_16x16` and chroma modes, and `Intra_8x8` or `Intra_4x4` if
    /// they beat them. Trying `I_NxN` reconstructs its luma into `recon` as
    /// it goes; the winner's reconstruction is left there (`Intra_16x16`'s
    /// overwrites it when the macroblock is coded).
    fn choose_intra(
        &mut self,
        source: &Picture,
        recon: &mut Picture,
        (col, row): (usize, usize),
        pred: &mut Prediction,
    ) -> (MbChoice, f32) {
        let (x, y) = (col * MB_SIZE, row * MB_SIZE);
        let dc_only = self.slice == SliceKind::P && self.tuning.inter_intra_dc_only >= 0.5;
        let modes = predict_intra(&self.dsp, source, recon, (x, y), pred, dc_only);
        // Lambda is in the squared-error domain, SATD is not.
        // I_NxN is only searched where Intra_16x16 predicts poorly (the
        // shared intra gate, one per block size): a smooth macroblock gains nothing from per-block directions. Quick
        // clips, 10 s IP: gate 8 costs +0.06% BD-rate for -4M instructions
        // per 720p frame (gate 4: +0.09%, -2M; gate 16: +0.54%, -6M).
        // I_NxN may read the macroblock above-right (§8.3.1.2, §8.3.2.2),
        // which is dirty on intra refresh's dirty edge; Intra_16x16 never
        // does.
        let block = Block::square(x, y, MB_LOG2);
        let refresh_edge = self
            .refresh
            .as_ref()
            .is_some_and(|w| w.on_dirty_edge(&block));
        let (gate_8x8, gate_4x4) = self.intra_nxn_gates();
        let admits =
            |gate: IntraGate| gate.admits(modes.luma_satd as f32, MB_SAMPLES, self.satd_lambda);
        let try_4x4 = admits(gate_4x4);
        let try_8x8 = admits(gate_8x8);
        if refresh_edge || !(try_4x4 || try_8x8) {
            return (MbChoice::Intra16x16(modes), modes.luma_satd as f32);
        }
        let rd = self.intra_rd_covers(self.slice);
        // The best choice so far and its cost: rate-distortion cost with
        // `rd`, SATD plus λ times mode bits otherwise. By SATD an I_NxN trial
        // stops once its cost reaches the best (it can only grow), which
        // changes no decision.
        let mut best_cost = if rd {
            self.intra_16x16_rd_cost(&block, source, recon, modes, pred)
        } else {
            modes.luma_satd as f32
        };
        let abort_above = |best: f32| if rd { f32::INFINITY } else { best };
        // `h264.trellis_intra_final`: the trials quantise plainly and the winning
        // I_NxN type is coded again with the trellis.
        let defer = self.tuning.trellis_intra_final >= 0.5;
        let final_8x8 = defer && self.nxn_trellis_covers(ResidualKind::Intra8x8);
        let final_4x4 = defer && self.nxn_trellis_covers(ResidualKind::Intra4x4);
        let mut best = MbChoice::Intra16x16(modes);
        let mut luma_8x8 = None;
        if try_8x8
            && let Some(i8) = self.code_intra_8x8_mb(
                source,
                recon,
                (col, row),
                (rd, !defer),
                abort_above(best_cost),
            )
        {
            let cost = if rd {
                let luma = NxnLuma::Blocks8x8(&i8);
                self.intra_nxn_rd_cost(&block, source, recon, modes, luma, pred)
            } else {
                i8.cost
            };
            if cost < best_cost {
                best_cost = cost;
                luma_8x8 = (try_4x4 && !final_8x8).then(|| copy_luma(recon, (x, y)));
                best = MbChoice::Intra8x8 {
                    modes,
                    i8: Box::new(i8),
                };
            }
        }
        let i4 = try_4x4
            .then(|| {
                self.code_intra_4x4_mb(
                    source,
                    recon,
                    (col, row),
                    (rd, !defer),
                    abort_above(best_cost),
                )
            })
            .flatten();
        if let Some(i4) = i4 {
            let cost = if rd {
                let luma = NxnLuma::Blocks4x4(&i4);
                self.intra_nxn_rd_cost(&block, source, recon, modes, luma, pred)
            } else {
                i4.cost
            };
            if cost < best_cost {
                let i4 = if final_4x4 {
                    self.code_intra_4x4_mb(source, recon, (col, row), (rd, true), f32::INFINITY)
                        .expect("a trial without a bound runs to the end")
                } else {
                    i4
                };
                let i4 = MbChoice::Intra4x4 {
                    modes,
                    i4: Box::new(i4),
                };
                return (i4, cost);
            }
        }
        if let MbChoice::Intra8x8 { i8, .. } = &mut best
            && final_8x8
        {
            **i8 = self
                .code_intra_8x8_mb(source, recon, (col, row), (rd, true), f32::INFINITY)
                .expect("a trial without a bound runs to the end");
        } else if let Some(luma) = luma_8x8 {
            // The Intra_4x4 trial overwrote the Intra_8x8 reconstruction.
            restore_luma(recon, (x, y), &luma);
        }
        (best, best_cost)
    }

    /// How macroblock `block` is predicted (into `pred`) for the engine's
    /// `decision`, which residual parts may be skipped, and for inter the
    /// partitioning that competed with the chosen one ([`Self::choose_inter`]);
    /// pictures and `sub_vectors` as in [`Self::code_macroblock`].
    fn choose_macroblock(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        (source, reference, recon): (&Picture, Option<&Picture>, &mut Picture),
        sub_vectors: Option<[Mv; 4]>,
        pred: &mut Prediction,
    ) -> (MbChoice, ResidualSkip, Option<Motion>) {
        if self.random.is_some() {
            let (choice, zero) = self.random_choice(
                block,
                decision.mode,
                source,
                reference,
                recon,
                sub_vectors,
                pred,
            );
            return (choice, zero, None);
        }
        let plan = match decision.mode {
            PredictionMode::IntraDc => {
                let fallback = decision.intra_fallback;
                self.intra_or_fallback(block, fallback, (source, reference, recon), pred)
            }
            PredictionMode::Inter(mv) => MbPlan::Inter(mv),
        };
        match plan {
            MbPlan::Intra(choice) => (choice, ResidualSkip::NONE, None),
            MbPlan::Inter(mv) => {
                let reference = reference.expect("inter blocks need a reference picture");
                let predicted = self.predicted_vectors(block); // still cached
                self.choose_inter(
                    source,
                    reference,
                    (block.x, block.y),
                    mv,
                    sub_vectors,
                    predicted,
                    pred,
                )
            }
        }
    }

    /// The intra choice of macroblock `block` (pictures as in
    /// [`Self::code_macroblock`]), or its inter fallback
    /// (`fallback`, [`BlockDecision::intra_fallback`]) where that costs less. The
    /// engine's directional estimate chose intra from source samples; on
    /// the reconstruction intra may cost more than the inter vector it beat
    /// (x264 compares both by SATD). Under `intra_rd` the intra cost is not
    /// in SATD units, so intra stands.
    fn intra_or_fallback(
        &mut self,
        block: &Block,
        fallback: Option<Mv>,
        (source, reference, recon): (&Picture, Option<&Picture>, &mut Picture),
        pred: &mut Prediction,
    ) -> MbPlan {
        let position = Self::mb_index(block);
        let (choice, intra_cost) = self.choose_intra(source, recon, position, pred);
        match fallback.zip(reference) {
            Some((mv, reference))
                if !self.intra_rd_covers(self.slice)
                    && self.inter_satd_cost(block, source, reference, mv) < intra_cost =>
            {
                MbPlan::Inter(mv)
            }
            _ => MbPlan::Intra(choice),
        }
    }

    /// Luma SATD plus λ times mode bits of predicting `block` from
    /// `reference` at `mv`: the scale of [`Self::choose_intra`]'s costs.
    // Out of line: it runs only for estimate-won intra macroblocks.
    #[inline(never)]
    fn inter_satd_cost(&self, block: &Block, source: &Picture, reference: &Picture, mv: Mv) -> f32 {
        // Through the macroblock prediction (chroma included, unused): a
        // second caller of the 16x16 luma kernel moved it out of line in
        // the inter path (+0.5% instructions on crowd).
        let mut prediction = Prediction::ZERO;
        predict_inter(
            &self.mc,
            reference,
            block.x,
            block.y,
            &[mv; 4],
            &mut prediction,
        );
        let src = source
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, MB_SIZE, MB_SIZE)
            .expect("macroblock inside the picture");
        let pred = PlaneView::new(&prediction.luma, MB_SIZE, MB_SIZE, MB_SIZE)
            .expect("buffer covers the block");
        let size = BlockSize::new(MB_SIZE, MB_SIZE).expect("16x16 is a kernel size");
        self.dsp.satd(size, &src, &pred) as f32
            + self.satd_lambda * self.mode_bits(block, &PredictionMode::Inter(mv))
    }

    /// The `Intra_8x8` and `Intra_4x4` gates of the current slice on the
    /// best `Intra_16x16` SATD ([`IntraGate`], in the SATD domain):
    /// `decision.intra_split_lambdas` λ per sample where set (`Intra_4x4`
    /// at [`INTRA_4X4_LAMBDA_RATIO`] times it; in an I slice both times
    /// `decision.intra_split_key_scale`), else the fixed
    /// `h264.intra*_gate_satd`; `Intra_8x8` closed in slices
    /// `h264.intra8x8` leaves it out of.
    fn intra_nxn_gates(&self) -> (IntraGate, IntraGate) {
        let lambdas = self.intra_split_lambdas;
        let key_scale = if self.slice == SliceKind::I {
            self.intra_split_key_scale
        } else {
            1.0
        };
        let gate_8x8 = IntraGate::new(lambdas, self.tuning.intra8x8_gate_satd)
            .scaled(key_scale)
            .open_if(self.intra_8x8_covers(self.slice));
        let gate_4x4 = IntraGate::new(
            lambdas * INTRA_4X4_LAMBDA_RATIO,
            self.tuning.intra4x4_gate_satd,
        )
        .scaled(key_scale);
        (gate_8x8, gate_4x4)
    }

    /// Whether `Intra_8x8` is tried in a `slice` (`h264.intra8x8`: 1 in key
    /// frames, 2 in every frame).
    fn intra_8x8_covers(&self, slice: SliceKind) -> bool {
        match self.tuning.intra8x8.round() as u8 {
            0 => false,
            1 => slice == SliceKind::I,
            _ => true,
        }
    }

    /// Whether intra macroblocks of a `slice` are decided by rate-distortion
    /// cost (`h264.intra_rd`: 1 in key frames, 2 in every frame).
    fn intra_rd_covers(&self, slice: SliceKind) -> bool {
        match self.tuning.intra_rd.round() as u8 {
            0 => false,
            1 => slice == SliceKind::I,
            _ => true,
        }
    }

    /// Whether `I_NxN` luma coded as `kind` (`Intra_4x4` or `Intra_8x8`) is
    /// trellised in the current slice.
    fn nxn_trellis_covers(&self, kind: ResidualKind) -> bool {
        self.lambda_scale <= 1.0
            && self
                .trellis
                .as_ref()
                .is_some_and(|t| t.covers(kind, self.slice, &self.tuning))
    }

    /// Code the luma of macroblock `(col, row)` as `Intra_4x4` into `recon`,
    /// each block trellised if `trellis` is set and the trellis covers
    /// `Intra_4x4`, and its mode chosen by rate-distortion cost if `rd`.
    // Out of line, so the block loop and its predictors are optimised as
    // one unit: inlined into `choose_intra`, the Intra_4x4 predictor stayed
    // a call and key frames cost 5% more instructions.
    #[inline(never)]
    fn code_intra_4x4_mb(
        &mut self,
        source: &Picture,
        recon: &mut Picture,
        (col, row): (usize, usize),
        (rd, trellis): (bool, bool),
        abort_above: f32,
    ) -> Option<Intra4x4Result> {
        let (x, y) = (col * MB_SIZE, row * MB_SIZE);
        let nb = Neighbours::of(&self.mbs, self.params.mb_cols, col, row);
        let top_right_mb = row > 0 && col + 1 < self.params.mb_cols;
        let covered = trellis && self.nxn_trellis_covers(ResidualKind::Intra4x4);
        let cabac = self.cabac.as_ref().filter(|_| covered || rd);
        let bins = cabac.map(|c| c.bit_counter(&self.bin_costs));
        let luma = bins.as_ref().map(|bins| {
            let coded = |m: Option<&MbInfo>, bx: usize, by: usize| {
                cond_term_flag(m, true, |m| m.luma_block_coded(bx, by))
            };
            let (lambda, max_states, csf_tilt) =
                self.trellis.as_ref().map_or((self.rd_lambda, 1, 0.0), |t| {
                    (
                        t.lambda(
                            self.rd_lambda,
                            ResidualKind::Intra4x4,
                            self.slice,
                            &self.tuning,
                        ),
                        t.settings.states_for(self.slice == SliceKind::I),
                        t.settings.csf_tilt,
                    )
                });
            LumaTrellis {
                settings: TrellisSettings {
                    bins,
                    lambda,
                    max_states,
                    csf_tilt,
                },
                left_coded: std::array::from_fn(|by| coded(nb.left, 3, by)),
                above_coded: std::array::from_fn(|bx| coded(nb.above, bx, 3)),
            }
        });
        let mut own_search = None;
        let search = match self.trellis.as_mut() {
            Some(t) => &mut t.search,
            None => own_search.get_or_insert_with(TrellisQuantizer::default),
        };
        let rdo = luma.as_ref().map(|luma| Intra4x4Rdo {
            luma,
            search,
            trellis: covered,
            mode_rd: rd.then(|| ModeRd {
                lambda: self.rd_lambda,
                satd_lambda: self.satd_lambda,
                candidates: self.tuning.intra_rd_candidates.round() as usize,
            }),
        });
        code_intra_4x4(
            &self.dsp,
            source,
            recon,
            (x, y),
            top_right_mb,
            self.quantizers.luma_intra(),
            (self.satd_lambda, self.tuning.intra4x4_all_modes >= 0.5),
            |bx, by, own| nb.predicted_intra_4x4_mode(bx, by, own),
            rdo,
            abort_above,
        )
    }

    /// Code the luma of macroblock `(col, row)` as `Intra_8x8` into `recon`
    /// (`None` once its cost reaches `abort_above`, see [`code_intra_8x8`]),
    /// each block trellised if `trellis` is set and the trellis covers
    /// `Intra_8x8`, and its mode
    /// chosen by rate-distortion cost if `rd` and
    /// `h264.intra8x8_rd_candidates` is set.
    // Out of line, so the block loop and its predictors are optimised as
    // one unit: inlined into `choose_intra`, the Intra_4x4 predictor stayed
    // a call and key frames cost 5% more instructions.
    #[inline(never)]
    fn code_intra_8x8_mb(
        &mut self,
        source: &Picture,
        recon: &mut Picture,
        (col, row): (usize, usize),
        (rd, trellis): (bool, bool),
        abort_above: f32,
    ) -> Option<Intra8x8Result> {
        let nb = Neighbours::of(&self.mbs, self.params.mb_cols, col, row);
        let trellis = self
            .trellis
            .as_ref()
            .filter(|_| trellis && self.nxn_trellis_covers(ResidualKind::Intra8x8))
            .map(|t| {
                (
                    t.lambda(
                        self.rd_lambda,
                        ResidualKind::Intra8x8,
                        self.slice,
                        &self.tuning,
                    ),
                    t.settings.states_for(self.slice == SliceKind::I),
                    t.settings.csf_tilt,
                )
            });
        let candidates = self.tuning.intra8x8_rd_candidates.round() as usize;
        let mode_rd = (rd && candidates > 0).then_some((self.rd_lambda, candidates));
        let cabac = self
            .cabac
            .as_ref()
            .filter(|_| trellis.is_some() || mode_rd.is_some());
        let bins = cabac.map(|c| c.bit_counter(&self.bin_costs));
        let mut own_search = None;
        let search = match self.trellis.as_mut() {
            Some(t) => &mut t.search,
            None => own_search.get_or_insert_with(TrellisQuantizer::default),
        };
        let rdo = bins.as_ref().map(|bins| Intra8x8Rdo {
            bins,
            search,
            trellis,
            mode_rd,
        });
        code_intra_8x8(
            &self.dsp,
            source,
            recon,
            (col * MB_SIZE, row * MB_SIZE),
            row > 0 && col + 1 < self.params.mb_cols,
            self.quantizers.luma_intra(),
            (self.satd_lambda, self.tuning.intra8x8_all_modes >= 0.5),
            |bx, by, own| nb.predicted_intra_4x4_mode(bx, by, own),
            rdo,
            abort_above,
        )
    }

    /// Luma squared error plus λ times the CABAC bits of the macroblock
    /// `block` coded as `Intra_16x16` in `modes` (prediction in `pred`),
    /// reconstructed into `recon`. Uses `self.residual`.
    fn intra_16x16_rd_cost(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        modes: IntraModes,
        pred: &Prediction,
    ) -> f32 {
        let choice = MbChoice::Intra16x16(modes);
        self.transform_residual(
            &choice,
            ResidualSkip::NONE,
            source,
            pred,
            (block.x, block.y),
        );
        self.trellis_residual(block, source, pred);
        let residual = &*self.residual;
        reconstruct_macroblock(
            &self.dsp,
            recon,
            pred,
            block.x,
            block.y,
            residual,
            &self.quantizers,
        );
        let distortion = luma_sse(&self.dsp, source, recon, (block.x, block.y));
        distortion + self.rd_lambda * self.mb_bits(block, &CodedMb::Intra16x16 { modes, residual })
    }

    /// [`Self::intra_16x16_rd_cost`] of the macroblock coded as `I_NxN` with
    /// luma `luma` (already reconstructed into `recon`) and chroma in
    /// `modes`.
    fn intra_nxn_rd_cost(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &Picture,
        modes: IntraModes,
        luma: NxnLuma<'_>,
        pred: &Prediction,
    ) -> f32 {
        intra_nxn_residual(
            &self.dsp,
            source,
            pred,
            block.x,
            block.y,
            &self.quantizers,
            luma.levels(),
            &mut self.residual,
        );
        self.trellis_residual(block, source, pred);
        let coded = luma.coded(modes.chroma, &self.residual);
        luma_sse(&self.dsp, source, recon, (block.x, block.y))
            + self.rd_lambda * self.mb_bits(block, &coded)
    }

    /// CABAC bits of macroblock `block` coded as `coded`, priced with the
    /// slice's contexts as they stand.
    fn mb_bits(&self, block: &Block, coded: &CodedMb<'_>) -> f32 {
        let (col, row) = Self::mb_index(block);
        let nb = Neighbours::of(&self.mbs, self.params.mb_cols, col, row);
        let cabac = self.cabac.as_ref().expect("encode_block outside a frame");
        let mut counter = cabac.total_bit_counter(&self.bin_costs);
        let mut qp = self.qp_tracker;
        write_macroblock(
            &mut counter,
            &self.dsp,
            self.slice,
            coded,
            &nb,
            &mut qp,
            self.mb_qp,
        );
        counter.bits()
    }

    /// The motion partitioning and prediction of the inter macroblock at
    /// `(x, y)` whose engine-chosen vector is `mv`, which parts of its
    /// residual the configured SAD thresholds permit skipping, and the
    /// partitioning the split search ranked next (16x16 when a split won,
    /// else the best split; `None` when no split was ranked).
    /// `sub_vectors` are the motion search's 8x8 vectors of the macroblock.
    fn choose_inter(
        &mut self,
        source: &Picture,
        reference: &Picture,
        (x, y): (usize, usize),
        mv: Mv,
        sub_vectors: Option<[Mv; 4]>,
        predicted: PredictedVectors,
        pred: &mut Prediction,
    ) -> (MbChoice, ResidualSkip, Option<Motion>) {
        // A cached prediction belongs to one macroblock of this frame (the
        // cache is cleared per frame), so position and vector identify it.
        let exact = self.exact_luma.take().filter(|cached| {
            cached.origin == (x, y) && cached.mv == mv && cached.ref_idx == self.selected_ref
        });
        if let Some(exact) = exact {
            pred.luma = exact.pixels;
            predict_inter_chroma(&self.mc, reference, x, y, mv, pred);
        } else {
            predict_inter(&self.mc, reference, x, y, &[mv; 4], pred);
        }
        let zero16 = inter_residual_skip(&self.dsp, source, pred, x, y, &self.quantizers);
        let zero16 = self.screen_luma((x, y), zero16, self.quantizers.inter_zero_luma_limit());
        self.choose_predicted_inter(
            (source, reference),
            (x, y),
            (mv, sub_vectors),
            predicted,
            (pred, zero16),
        )
    }

    /// [`Self::choose_inter`] once the 16x16 prediction at `mv` is in
    /// `pred` and its residual skips (screened, [`Self::screen_luma`]) are
    /// `zero16`.
    fn choose_predicted_inter(
        &mut self,
        (source, reference): (&Picture, &Picture),
        (x, y): (usize, usize),
        (mv, sub_vectors): (Mv, Option<[Mv; 4]>),
        predicted: PredictedVectors,
        (pred, zero16): (&mut Prediction, ResidualSkip),
    ) -> (MbChoice, ResidualSkip, Option<Motion>) {
        let unsplit = MbChoice::Inter {
            partition: MbPartition::P16x16,
            mvs: [mv; 4],
        };
        // P_Skip as early as possible (the reference encoder's order): the
        // skip vector passing all residual thresholds needs no partition search.
        // With threshold scales above 1 this is a deliberate speed/quality tradeoff.
        if zero16.all() && Some(mv) == predicted.skip {
            return (unsplit, zero16, None);
        }
        if self.tuning.partition_search < 0.5 {
            return (unsplit, zero16, None);
        }
        let sub_vectors = sub_vectors.unwrap_or([mv; 4]);
        let ((partition, mvs), best_split) = choose_partition(
            &self.dsp,
            &self.mc,
            source,
            reference,
            (x, y),
            (mv, &pred.luma),
            &sub_vectors,
            predicted.mvp,
            self.satd_lambda,
            SplitSearch {
                uniform_qpel: match self.tuning.split_uniform_qpel.round() as i16 {
                    0 => None,
                    limit => Some(limit),
                },
                gate_satd: if self.tuning.split_gate_lambda > 0.0 {
                    self.tuning.split_gate_lambda * self.satd_lambda
                } else {
                    self.tuning.split_gate_satd
                },
                refine_steps: self.tuning.split_refine_steps.round() as usize,
                refine_mv16: self.tuning.split_refine_mv16 >= 0.5,
                range: self.params.mv_range(),
                forced: self.split_forced,
            },
        );
        let best_split = best_split.filter(|(_, mvs)| self.refresh_allows_quadrants(x, mvs));
        if partition == MbPartition::P16x16 || !self.refresh_allows_quadrants(x, &mvs) {
            return (unsplit, zero16, best_split);
        }
        predict_inter(&self.mc, reference, x, y, &mvs, pred);
        let zero = inter_residual_skip(&self.dsp, source, pred, x, y, &self.quantizers);
        let unsplit_motion = (MbPartition::P16x16, [mv; 4]);
        (
            MbChoice::Inter { partition, mvs },
            zero,
            Some(unsplit_motion),
        )
    }

    /// `h264.rd_refine` (rounded) where it applies: not under random
    /// syntax, nor past the λ-headroom cap, where the planned dead zone
    /// decides levels.
    fn rd_refine_level(&self) -> u8 {
        if self.random.is_some() || self.lambda_scale > 1.0 {
            0
        } else {
            self.tuning.rd_refine.round() as u8
        }
    }

    /// [`Self::rd_refine_inter`] of an inter `choice` where `h264.rd_refine`
    /// applies; other choices are returned as they are.
    fn rd_refine_choice(
        &mut self,
        block: &Block,
        (choice, zero, alternative): (MbChoice, ResidualSkip, Option<Motion>),
        (source, reference): (&Picture, Option<&Picture>),
        pred: &mut Prediction,
        recon: &mut Picture,
    ) -> (MbChoice, ResidualSkip) {
        let level = self.rd_refine_level();
        match (&choice, reference) {
            (&MbChoice::Inter { partition, mvs }, Some(reference)) if level > 0 => {
                let ((partition, mvs), zero) = self.rd_refine_inter(
                    block,
                    ((partition, mvs), zero),
                    alternative,
                    (source, reference),
                    pred,
                    recon,
                    level,
                );
                (MbChoice::Inter { partition, mvs }, zero)
            }
            _ => (choice, zero),
        }
    }

    /// `h264.rd_refine`: the inter macroblock `block` chosen as `motion`
    /// (prediction in `pred`, residual skips `zero`) decided again by coded
    /// cost ([`Self::coded_motion_cost`]): at level 2 against `alternative`
    /// (the partitioning the SATD search ranked next), then each partition's
    /// vector walked to its best quarter-sample neighbour. A `P_Skip`
    /// macroblock stays: it is the cheapest coding there is. Leaves `pred`
    /// and the returned skips for the winner, and `recon` holding some
    /// trial reconstruction (the caller reconstructs the winner).
    #[inline(never)]
    fn rd_refine_inter(
        &mut self,
        block: &Block,
        (motion, zero): (Motion, ResidualSkip),
        alternative: Option<Motion>,
        (source, reference): (&Picture, &Picture),
        pred: &mut Prediction,
        recon: &mut Picture,
        level: u8,
    ) -> (Motion, ResidualSkip) {
        let (partition, mvs) = motion;
        if partition == MbPartition::P16x16 && zero.all() && Some(mvs[0]) == self.skip_mv_of(block)
        {
            return (motion, zero);
        }
        let walk = RdWalk {
            square: self.tuning.rd_refine_square >= 0.5,
            steps: self.tuning.rd_refine_steps.round() as usize,
        };
        let margin = self.tuning.rd_refine_satd_margin;
        let satd_limit = |satd: f32| {
            if margin > 0.0 {
                satd * margin
            } else {
                f32::INFINITY
            }
        };
        // A 16x16 macroblock none of whose neighbours passes the SATD gate
        // keeps its vector without being coded: the walk could not move.
        // (Cross, 1 step, gate 17/16: P-frame instructions +88% -> +85%.)
        if partition == MbPartition::P16x16 && level < 2 && margin > 0.0 {
            let limit = satd_limit(self.luma_satd(block, source, &pred.luma));
            let mut luma = [0u8; MB_SIZE * MB_SIZE];
            let plane = reference.plane(PlaneIndex::Y);
            let passes = |mv: Mv| {
                self.mc.luma_16x16(plane, block.x, block.y, mv, &mut luma);
                self.luma_satd(block, source, &luma) <= limit
            };
            if !walk.neighbours(mvs[0]).any(passes) {
                return (motion, zero);
            }
        }
        let mut trial = self
            .rd_pred
            .take()
            .unwrap_or_else(|| Box::new(Prediction::ZERO));
        let pictures = (source, reference);
        let mut coded = |this: &mut Self, motion, satd_limit| {
            this.coded_motion_cost(block, motion, pictures, (&mut trial, recon), satd_limit)
        };
        let (start_satd, start_cost) = coded(self, motion, f32::INFINITY);
        let mut best = (motion, start_cost.expect("no SATD limit"), start_satd);
        if let Some(other) = alternative.filter(|_| level >= 2) {
            let (satd, cost) = coded(self, other, f32::INFINITY);
            let cost = cost.expect("no SATD limit");
            if cost < best.1 {
                best = (other, cost, satd);
            }
        }
        let ((partition, mut mvs), mut cost, mut best_satd) = best;
        for part in 0..partition.count() {
            let quadrants = partition_quadrants(partition, part);
            let start = mvs[quadrants.clone().next().expect("a partition has quadrants")];
            let with = |mut mvs: [Mv; 4], mv: Mv| {
                for q in quadrants.clone() {
                    mvs[q] = mv;
                }
                mvs
            };
            // The walk keeps the lowest cost it is given, so the lowest seen
            // here is its best vector, whose SATD sets the gate.
            let mut lowest = cost;
            let (mv, refined) = rd_refine_vector(start, cost, walk, |mv| {
                // A step past the level's range (Table A-1) cannot be coded.
                if !self.mv_range.contains(i32::from(mv.x), i32::from(mv.y)) {
                    return None;
                }
                let candidate = with(mvs, mv);
                if !self.refresh_allows_quadrants(block.x, &candidate) {
                    return None;
                }
                let (satd, cost) = coded(self, (partition, candidate), satd_limit(best_satd));
                let cost = cost?;
                if cost < lowest {
                    (lowest, best_satd) = (cost, satd);
                }
                Some(cost)
            });
            mvs = with(mvs, mv);
            cost = refined;
        }
        drop(coded);
        self.rd_pred = Some(trial);
        let chosen = (partition, mvs);
        if chosen == motion {
            return (motion, zero);
        }
        predict_inter(&self.mc, reference, block.x, block.y, &mvs, pred);
        let zero = inter_residual_skip(&self.dsp, source, pred, block.x, block.y, &self.quantizers);
        (chosen, zero)
    }

    /// The luma SATD of macroblock `block` predicted by `luma`.
    fn luma_satd(&self, block: &Block, source: &Picture, luma: &[u8; MB_SIZE * MB_SIZE]) -> f32 {
        let src = source
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, MB_SIZE, MB_SIZE)
            .expect("macroblock inside the picture");
        let luma =
            PlaneView::new(luma, MB_SIZE, MB_SIZE, MB_SIZE).expect("buffer covers the block");
        let size = BlockSize::new(MB_SIZE, MB_SIZE).expect("16x16 is a kernel size");
        self.dsp.satd(size, &src, &luma) as f32
    }

    /// The luma SATD of inter macroblock `block` as `(partition, mvs)`,
    /// and its coded cost unless that SATD exceeds `satd_limit`: squared
    /// error of all three planes after transform and quantisation (no
    /// trellis) plus λ times its CABAC bits at the slice's contexts as they
    /// stand, `P_Skip` where it qualifies. Predicts into `trial` and
    /// reconstructs into `recon`; uses `self.alt_residual`.
    fn coded_motion_cost(
        &mut self,
        block: &Block,
        (partition, mvs): Motion,
        (source, reference): (&Picture, &Picture),
        (trial, recon): (&mut Prediction, &mut Picture),
        satd_limit: f32,
    ) -> (f32, Option<f32>) {
        let (x, y) = (block.x, block.y);
        // A 16x16 prediction's chroma waits for the gate.
        let unsplit = partition == MbPartition::P16x16;
        if unsplit {
            self.mc.luma_16x16(
                reference.plane(PlaneIndex::Y),
                x,
                y,
                mvs[0],
                &mut trial.luma,
            );
        } else {
            predict_inter(&self.mc, reference, x, y, &mvs, trial);
        }
        let satd = self.luma_satd(block, source, &trial.luma);
        if satd > satd_limit {
            return (satd, None);
        }
        if unsplit {
            predict_inter_chroma(&self.mc, reference, x, y, mvs[0], trial);
        }
        let zero = inter_residual_skip(&self.dsp, source, trial, x, y, &self.quantizers);
        let mut residual = self
            .alt_residual
            .take()
            .unwrap_or_else(|| Box::new(Residual::empty(ResidualKind::Inter)));
        if zero.all() {
            residual.reset(ResidualKind::Inter);
        } else {
            transform_macroblock(
                &self.dsp,
                source,
                trial,
                x,
                y,
                (inter_residual_kind(zero), false),
                &self.quantizers,
                zero,
                &mut residual,
            );
        }
        if residual.is_empty() {
            write_prediction(recon, trial, x, y);
        } else {
            reconstruct_macroblock(&self.dsp, recon, trial, x, y, &residual, &self.quantizers);
        }
        let distortion = macroblock_sse(&self.dsp, source, recon, (x, y));
        let coded = if partition == MbPartition::P16x16
            && Some(mvs[0]) == self.skip_mv_of(block)
            && residual.is_empty()
        {
            CodedMb::Skip(mvs[0])
        } else {
            CodedMb::Inter {
                partition,
                mvs,
                ref_idx: self.coded_ref_idx(),
                mvp: self.known_mvp(block),
                residual: &residual,
            }
        };
        let cost = distortion + self.rd_lambda * self.mb_bits(block, &coded);
        self.alt_residual = Some(residual);
        (satd, Some(cost))
    }

    /// Whether intra refresh allows each 8x8 quadrant's vector of the
    /// macroblock at column `x` (partition refinement may move a vector the
    /// engine checked; the unsplit vector always passed).
    fn refresh_allows_quadrants(&self, x: usize, mvs: &[Mv; 4]) -> bool {
        const QUADRANT: usize = MB_SIZE / 2;
        self.refresh.as_ref().is_none_or(|w| {
            mvs.iter()
                .enumerate()
                .all(|(i, &mv)| w.allows_area(x + (i % 2) * QUADRANT, QUADRANT, mv))
        })
    }

    /// Transforms and quantises the residual of the chosen macroblock mode
    /// into `self.residual` (`Intra_4x4` luma against the reconstruction
    /// built block by block in `choose_intra`).
    fn transform_residual(
        &mut self,
        choice: &MbChoice,
        zero: ResidualSkip,
        source: &Picture,
        pred: &Prediction,
        (x, y): (usize, usize),
    ) {
        let residual = &mut *self.residual;
        match choice {
            MbChoice::Intra4x4 { i4, .. } => intra_nxn_residual(
                &self.dsp,
                source,
                pred,
                x,
                y,
                &self.quantizers,
                IntraNxnLevels::Blocks4x4(&i4.levels),
                residual,
            ),
            MbChoice::Intra8x8 { i8, .. } => intra_nxn_residual(
                &self.dsp,
                source,
                pred,
                x,
                y,
                &self.quantizers,
                IntraNxnLevels::Blocks8x8(&i8.levels),
                residual,
            ),
            MbChoice::Intra16x16(_) => transform_macroblock(
                &self.dsp,
                source,
                pred,
                x,
                y,
                (ResidualKind::Intra16x16, false),
                &self.quantizers,
                ResidualSkip::NONE,
                residual,
            ),
            MbChoice::Inter { .. } => {
                if zero.all() {
                    residual.reset(ResidualKind::Inter);
                } else {
                    let kind = self
                        .random
                        .as_ref()
                        .map_or_else(|| inter_residual_kind(zero), RandomSyntax::inter_kind);
                    // Preserve the raw transform for scaled blocks that need refinement.
                    let retain_coefficients = kind == ResidualKind::Inter8x8
                        && self.params.scaling_lists
                        && self.lambda_scale <= 1.0
                        && self.random.is_none()
                        && match self.trellis.as_ref().filter(|t| t.serves(self.slice)) {
                            Some(trellis) => trellis.covers(kind, self.slice, &self.tuning),
                            None => self
                                .rd_trim
                                .is_some_and(|trim| trim.covers(self.slice == SliceKind::I)),
                        };
                    transform_macroblock(
                        &self.dsp,
                        source,
                        pred,
                        x,
                        y,
                        (kind, retain_coefficients),
                        &self.quantizers,
                        zero,
                        residual,
                    );
                }
            }
        }
    }

    /// Writes macroblock `(col, row)` as `coded` (see [`write_coded`]).
    /// Code the macroblock `block` at the QP currently loaded (`use_qp`).
    fn code_macroblock(
        &mut self,
        block: &Block,
        decision: BlockDecision,
        source: &Picture,
        reference: Option<&Picture>,
        recon: &mut Picture,
        sub_vectors: Option<[Mv; 4]>,
    ) {
        let (x, y) = (block.x, block.y);
        let (col, row) = Self::mb_index(block);
        if self.static_skip.take() == Some((col, row))
            && let PredictionMode::Inter(mv) = decision.mode
        {
            // Accepted by `try_static_skip`, which already wrote the
            // reconstruction: P_Skip (§7.4.4) with nothing else to do.
            self.write_coded(&CodedMb::Skip(mv), (col, row));
            return;
        }
        let mut pred = self
            .mb_pred
            .take()
            .unwrap_or_else(|| Box::new(Prediction::ZERO));
        let pictures = (source, reference, &mut *recon);
        let chosen = self.choose_coded(block, &decision, pictures, sub_vectors, &mut pred);
        let Some((choice, zero, alternative)) = chosen else {
            // Coded and written in full.
            self.mb_pred = Some(pred);
            return;
        };
        let (choice, zero) = self.rd_refine_choice(
            block,
            (choice, zero, alternative),
            (source, reference),
            &mut pred,
            recon,
        );
        self.transform_residual(&choice, zero, source, &pred, (x, y));
        self.trellis_residual(block, source, &pred);
        if let MbChoice::Inter { partition, mvs } = choice {
            self.transform_size_rd(block, (partition, mvs), zero, source, &pred, recon);
        }
        let reconstructed = match choice {
            MbChoice::Inter { partition, mvs }
                if self.residual_rd_multiplier() > 0.0
                    && self.random.is_none()
                    && !self.residual.is_empty() =>
            {
                self.prune_inter_residual(block, (partition, mvs), source, &pred, recon)
            }
            _ => false,
        };
        let residual = &*self.residual;
        let coded = match choice {
            MbChoice::Intra4x4 { modes, ref i4 } => {
                NxnLuma::Blocks4x4(i4).coded(modes.chroma, residual)
            }
            MbChoice::Intra8x8 { modes, ref i8 } => {
                NxnLuma::Blocks8x8(i8).coded(modes.chroma, residual)
            }
            MbChoice::Intra16x16(modes) => CodedMb::Intra16x16 { modes, residual },
            // P_Skip: the skip vector and nothing to code (§7.4.4).
            MbChoice::Inter { partition, mvs }
                if partition == MbPartition::P16x16
                    && Some(mvs[0]) == self.skip_mv_of(block)
                    && residual.is_empty()
                    && !self.random.as_ref().is_some_and(RandomSyntax::keeps_coded) =>
            {
                CodedMb::Skip(mvs[0])
            }
            MbChoice::Inter { partition, mvs } => CodedMb::Inter {
                partition,
                mvs,
                ref_idx: self.coded_ref_idx(),
                mvp: self.known_mvp(block),
                residual,
            },
        };
        // Nothing coded: the prediction is the reconstruction. (I_NxN luma
        // was reconstructed block by block and `pred` holds the Intra_16x16
        // prediction, so this only applies to inter.)
        if reconstructed {
            // Pruning left the reconstruction of what is coded.
        } else if residual.kind.is_inter() && residual.is_empty() {
            write_prediction(recon, &pred, x, y);
        } else {
            reconstruct_macroblock(&self.dsp, recon, &pred, x, y, residual, &self.quantizers);
        }

        if let Some(cavlc) = self.cavlc.as_mut() {
            write_coded_cavlc(
                cavlc,
                &coded,
                &mut self.mbs,
                &self.params,
                (&mut self.qp_tracker, self.mb_qp),
                (col, row),
            );
        } else {
            write_coded(
                (
                    self.cabac.as_mut().expect("encode_block outside a frame"),
                    &self.dsp,
                ),
                self.slice,
                &coded,
                &mut self.mbs,
                &self.params,
                (&mut self.qp_tracker, self.mb_qp),
                (col, row),
            );
        }
        self.predicted.set(None);
        self.mb_pred = Some(pred);
    }

    /// The macroblock's choice ([`Self::choose_macroblock`]), or `None`
    /// when [`Self::choose_whole_sample`] coded and wrote it in full.
    fn choose_coded(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        (source, reference, recon): (&Picture, Option<&Picture>, &mut Picture),
        sub_vectors: Option<[Mv; 4]>,
        pred: &mut Prediction,
    ) -> Option<(MbChoice, ResidualSkip, Option<Motion>)> {
        let whole_sample = match (decision.mode, reference) {
            (PredictionMode::Inter(mv), Some(reference)) if self.random.is_none() => {
                whole_sample_macroblock(reference, (block.x, block.y), mv)
                    .map(|views| (mv, reference, views))
            }
            _ => None,
        };
        match whole_sample {
            Some((mv, reference, views))
                if self.tuning.partition_search < 0.5
                    || Some(mv) == self.predicted_vectors(block).skip =>
            {
                self.choose_whole_sample(
                    block,
                    mv,
                    (views, source, reference, recon),
                    sub_vectors,
                    pred,
                )
            }
            _ => Some(self.choose_macroblock(
                block,
                decision,
                (source, reference, recon),
                sub_vectors,
                pred,
            )),
        }
    }

    /// An inter macroblock at whole-sample vector `mv` (`views`: its luma
    /// and chroma blocks in `reference`, which are its prediction), without
    /// partition search or at the skip vector. The zero-residual test reads
    /// the reference directly; with nothing to code (and no RD refinement
    /// that could move a non-skip vector, `rd_refine_inter`), the reference
    /// blocks are copied straight into `recon` and the macroblock is
    /// written: no prediction buffer, transform or reconstruction (Gemini
    /// agent, 2026-11-23). Returns `None` then; otherwise the choice for the
    /// rest of [`Self::code_macroblock`], with `pred` holding the
    /// prediction.
    fn choose_whole_sample(
        &mut self,
        block: &Block,
        mv: Mv,
        (views, source, reference, recon): (MacroblockViews<'_>, &Picture, &Picture, &mut Picture),
        sub_vectors: Option<[Mv; 4]>,
        pred: &mut Prediction,
    ) -> Option<(MbChoice, ResidualSkip, Option<Motion>)> {
        let pos = (block.x, block.y);
        let (luma, chroma) = views;
        let predicted = self.predicted_vectors(block);
        let zero =
            inter_residual_skip_views(&self.dsp, source, pos, (&luma, &chroma), &self.quantizers);
        let zero = self.screen_luma(pos, zero, self.quantizers.inter_zero_luma_limit());
        // The exact-ranking cache holds this whole-sample prediction at
        // best: the reference blocks themselves.
        self.exact_luma.set(None);
        let skip = Some(mv) == predicted.skip;
        if zero.all() && (skip || self.rd_refine_level() == 0) {
            write_prediction_views(recon, pos, &luma, &chroma);
            let coded = if skip {
                CodedMb::Skip(mv)
            } else {
                CodedMb::Inter {
                    partition: MbPartition::P16x16,
                    mvs: [mv; 4],
                    ref_idx: self.coded_ref_idx(),
                    mvp: Some(predicted.mvp),
                    residual: &Residual::EMPTY_INTER,
                }
            };
            self.write_coded(&coded, Self::mb_index(block));
            return None;
        }
        copy_prediction_views(pred, (&luma, &chroma));
        if self.tuning.partition_search < 0.5 {
            let unsplit = MbChoice::Inter {
                partition: MbPartition::P16x16,
                mvs: [mv; 4],
            };
            return Some((unsplit, zero, None));
        }
        // The skip vector with a residual: the split search decides, from
        // the prediction and skips already in hand.
        Some(self.choose_predicted_inter(
            (source, reference),
            pos,
            (mv, sub_vectors),
            predicted,
            (pred, zero),
        ))
    }

    /// Trellis quantisation (`quant.trellis`) of the coded residual in
    /// `self.residual` of the macroblock `block` predicted by `pred`, priced
    /// with the slice's contexts as they stand. Not past the λ-headroom cap,
    /// where the planned dead zone decides levels. Only the gate is inlined
    /// into the macroblock coder: inlining the search's setup there cost
    /// ~0.1% of host instructions in spills on every macroblock.
    #[inline]
    fn trellis_residual(&mut self, block: &Block, source: &Picture, pred: &Prediction) {
        let slice = self.slice;
        let Some(trellis) = self.trellis.as_ref().filter(|t| t.serves(slice)) else {
            self.rate_trim_residual();
            return;
        };
        let residual = &*self.residual;
        let kind = residual.kind;
        let luma = residual.cbp_luma != 0 && !kind.is_intra_nxn();
        let chroma =
            trellis.settings.chroma_scale.is_some() && residual.cbp_chroma == CBP_CHROMA_AC;
        if (luma || chroma)
            && trellis.covers(kind, self.slice, &self.tuning)
            && self.lambda_scale <= 1.0
            && self.random.is_none()
        {
            self.trellis_coded_residual(block, source, pred, luma);
        }
    }

    /// The trellis's cheap substitute (`quant.rd_trim`) where it is off:
    /// inter macroblocks' coded luma, at the mode-decision λ, not past the
    /// λ-headroom cap (as the trellis).
    fn rate_trim_residual(&mut self) {
        let Some(trim) = self.rd_trim else {
            return;
        };
        let residual = &mut *self.residual;
        if residual.cbp_luma == 0
            || !residual.kind.is_inter()
            || !trim.covers(self.slice == SliceKind::I)
            || self.lambda_scale > 1.0
            || self.random.is_some()
        {
            return;
        }
        crate::macroblock::rate_trim_luma(
            &self.dsp,
            residual,
            &self.quantizers,
            &trim,
            f64::from(self.rd_lambda),
        );
    }

    /// [`Self::trellis_residual`] past its gate: the luma if `luma`, and the
    /// chroma AC if `quant.trellis_chroma` asks for it.
    #[inline(never)]
    fn trellis_coded_residual(
        &mut self,
        block: &Block,
        source: &Picture,
        pred: &Prediction,
        luma: bool,
    ) {
        let trellis = self.trellis.as_mut().expect("gated by trellis_residual");
        let kind = self.residual.kind;
        let chroma = trellis
            .settings
            .chroma_scale
            .filter(|_| self.residual.cbp_chroma == CBP_CHROMA_AC);
        let cabac = self.cabac.as_ref().expect("encode_block outside a frame");
        let bins = cabac.bit_counter(&self.bin_costs);
        let (col, row) = Self::mb_index(block);
        let nb = Neighbours::of(&self.mbs, self.params.mb_cols, col, row);
        let intra = !kind.is_inter();
        let lambda = trellis.lambda(self.rd_lambda, kind, self.slice, &self.tuning);
        let settings = |lambda| TrellisSettings {
            bins: &bins,
            lambda,
            max_states: trellis.settings.states_for(self.slice == SliceKind::I),
            csf_tilt: trellis.settings.csf_tilt,
        };
        if luma {
            let luma = LumaTrellis {
                settings: settings(lambda),
                left_coded: std::array::from_fn(|by| {
                    cond_term_flag(nb.left, intra, |m| m.luma_block_coded(3, by))
                }),
                above_coded: std::array::from_fn(|bx| {
                    cond_term_flag(nb.above, intra, |m| m.luma_block_coded(bx, 3))
                }),
            };
            trellis_luma(
                &self.dsp,
                &mut self.residual,
                &self.quantizers,
                &luma,
                &mut trellis.search,
            );
        }
        if let Some(chroma_scale) = chroma {
            let ratio = self.quantizers.chroma_step_ratio(kind);
            let flag = |bits: u8, bx: usize, by: usize| (bits >> (by * 2 + bx)) & 1 != 0;
            let chroma = ChromaTrellis {
                settings: settings(lambda * chroma_scale * ratio * ratio),
                left_coded: std::array::from_fn(|c| {
                    std::array::from_fn(|by| {
                        cond_term_flag(nb.left, intra, |m| flag(m.chroma_ac_coded[c], 1, by))
                    })
                }),
                above_coded: std::array::from_fn(|c| {
                    std::array::from_fn(|bx| {
                        cond_term_flag(nb.above, intra, |m| flag(m.chroma_ac_coded[c], bx, 1))
                    })
                }),
            };
            trellis_chroma_ac(
                &self.dsp,
                source,
                pred,
                (block.x, block.y),
                &self.quantizers,
                &chroma,
                &mut trellis.search,
                &mut self.residual,
            );
        }
    }

    /// [`Self::choose_transform_size`] if `h264.transform_size_rd` asks for
    /// it and the macroblock codes luma with the 8x8 transform.
    #[inline]
    fn transform_size_rd(
        &mut self,
        block: &Block,
        motion: (MbPartition, [Mv; 4]),
        zero: ResidualSkip,
        source: &Picture,
        pred: &Prediction,
        recon: &mut Picture,
    ) {
        if self.tuning.transform_size_rd >= 0.5
            && self.residual.kind == ResidualKind::Inter8x8
            && self.residual.cbp_luma != 0
            && self.lambda_scale <= 1.0
            && self.random.is_none()
        {
            self.choose_transform_size(block, motion, zero, source, pred, recon);
        }
    }

    /// `h264.transform_size_rd`: code the luma of the inter macroblock
    /// `block` (in `self.residual` with 8x8 transforms) with 4x4 transforms
    /// too, and keep whichever has the lower luma squared error plus λ times
    /// the macroblock's CABAC bits. The chroma is the same in both. Leaves
    /// `recon` holding some reconstruction of the macroblock; the caller
    /// reconstructs the winner.
    #[inline(never)]
    fn choose_transform_size(
        &mut self,
        block: &Block,
        (partition, mvs): (MbPartition, [Mv; 4]),
        zero: ResidualSkip,
        source: &Picture,
        pred: &Prediction,
        recon: &mut Picture,
    ) {
        let (x, y) = (block.x, block.y);
        let mut alt = self
            .alt_residual
            .take()
            .unwrap_or_else(|| Box::new(Residual::empty(ResidualKind::Inter)));
        transform_macroblock(
            &self.dsp,
            source,
            pred,
            x,
            y,
            (ResidualKind::Inter, false),
            &self.quantizers,
            ResidualSkip {
                chroma: [true; 2],
                ..zero
            },
            &mut alt,
        );
        alt.copy_chroma_from(&self.residual);
        core::mem::swap(&mut self.residual, &mut alt);
        // `self.residual` holds the 4x4 alternative here, `alt` the 8x8 one.
        if self.residual.cbp_luma != 0 {
            self.trellis_residual_luma(block);
        }
        let ref_idx = self.coded_ref_idx();
        let mvp = self.known_mvp(block);
        let mut cost = |residual: &Residual| {
            reconstruct_macroblock(&self.dsp, recon, pred, x, y, residual, &self.quantizers);
            let coded = CodedMb::Inter {
                partition,
                mvs,
                ref_idx,
                mvp,
                residual,
            };
            luma_sse(&self.dsp, source, recon, (x, y))
                + self.rd_lambda * self.mb_bits(block, &coded)
        };
        if cost(&alt) <= cost(&self.residual) {
            core::mem::swap(&mut self.residual, &mut alt);
        }
        self.alt_residual = Some(alt);
    }

    /// Trellis quantisation of the coded luma in `self.residual` (an inter
    /// macroblock's), as [`Self::trellis_coded_residual`] does it.
    fn trellis_residual_luma(&mut self, block: &Block) {
        let slice = self.slice;
        let Some(trellis) = self.trellis.as_mut().filter(|t| t.serves(slice)) else {
            return;
        };
        let cabac = self.cabac.as_ref().expect("encode_block outside a frame");
        let bins = cabac.bit_counter(&self.bin_costs);
        let (col, row) = Self::mb_index(block);
        let nb = Neighbours::of(&self.mbs, self.params.mb_cols, col, row);
        let luma = LumaTrellis {
            settings: TrellisSettings {
                bins: &bins,
                lambda: trellis.lambda(
                    self.rd_lambda,
                    self.residual.kind,
                    self.slice,
                    &self.tuning,
                ),
                max_states: trellis.settings.states_for(self.slice == SliceKind::I),
                csf_tilt: trellis.settings.csf_tilt,
            },
            left_coded: std::array::from_fn(|by| {
                cond_term_flag(nb.left, false, |m| m.luma_block_coded(3, by))
            }),
            above_coded: std::array::from_fn(|bx| {
                cond_term_flag(nb.above, false, |m| m.luma_block_coded(bx, 3))
            }),
        };
        trellis_luma(
            &self.dsp,
            &mut self.residual,
            &self.quantizers,
            &luma,
            &mut trellis.search,
        );
    }

    /// Rate-distortion pruning of the coded inter residual in
    /// `self.residual` (see `residual_rd`). Returns whether it considered
    /// any part, in which case `recon` holds the reconstruction of what
    /// remains.
    fn prune_inter_residual(
        &mut self,
        block: &Block,
        (partition, mvs): (MbPartition, [Mv; 4]),
        source: &Picture,
        pred: &Prediction,
        recon: &mut Picture,
    ) -> bool {
        let skip_mv = self.skip_mv_of(block);
        let ref_idx = self.coded_ref_idx();
        let mvp = self.known_mvp(block);
        let lambda = self.residual_rd_multiplier() * self.rd_lambda;
        let residual = &mut *self.residual;
        let considered = prunable_quadrants(residual, self.lambda_scale > 1.0);
        if considered == 0 {
            return false;
        }
        let (x, y) = (block.x, block.y);
        let (col, row) = Self::mb_index(block);
        reconstruct_macroblock(&self.dsp, recon, pred, x, y, residual, &self.quantizers);
        let gains = luma_gains(&self.dsp, source, recon, pred, (x, y), considered);
        let cabac = self.cabac.as_ref().expect("encode_block outside a frame");
        let nb = Neighbours::of(&self.mbs, self.params.mb_cols, col, row);
        let price = |coded: &CodedMb<'_>| {
            let mut counter = cabac.bit_counter(&self.bin_costs);
            let mut qp = self.qp_tracker;
            write_macroblock(
                &mut counter,
                &self.dsp,
                self.slice,
                coded,
                &nb,
                &mut qp,
                self.mb_qp,
            );
            counter
        };
        // Only the considered quadrants are priced: dense quadrants and
        // chroma are kept whatever they cost (instructions, crowd QP 32:
        // +6.4% pricing everything, see `residual_rd`).
        let coded_pattern = (residual.cbp_luma, residual.cbp_chroma);
        (residual.cbp_luma, residual.cbp_chroma) = (considered, CBP_CHROMA_NONE);
        let priced = price(&CodedMb::Inter {
            partition,
            mvs,
            ref_idx,
            mvp,
            residual,
        });
        (residual.cbp_luma, residual.cbp_chroma) = coded_pattern;
        // Without any residual a skip-vector macroblock becomes P_Skip and
        // saves its header too.
        let uncoded_saving_bits = match skip_mv {
            Some(skip_mv) if partition == MbPartition::P16x16 && mvs[0] == skip_mv => {
                priced.part_bits(MbPart::Header) - price(&CodedMb::Skip(skip_mv)).bits()
            }
            _ => 0.0,
        };
        let keep = choose_quadrants(
            residual,
            (considered, &gains),
            &priced,
            uncoded_saving_bits,
            lambda,
        );
        if keep != residual.cbp_luma {
            let residual = &mut *self.residual;
            residual.retain_luma_quadrants(keep);
            if residual.is_empty() {
                write_prediction(recon, pred, x, y);
            } else {
                reconstruct_macroblock(&self.dsp, recon, pred, x, y, residual, &self.quantizers);
            }
        }
        true
    }

    /// Load the weights and quantisers of `qp` (no-op when already loaded).
    /// Inlined: called twice per macroblock, nearly always a no-op.
    #[inline]
    fn use_qp(&mut self, qp: u8) {
        if qp != self.mb_qp {
            self.mb_qp = qp;
            (self.rd_lambda, self.satd_lambda) = self.weights_at(qp);
            self.quantizers = self.quantizers_at(qp);
        }
    }

    /// The λ multiple of inter residual pruning (`residual_rd`):
    /// `h264.residual_rd_lambda`, or 1 on frames planned past QP 51
    /// (`FramePlan::lambda_scale`), where every residual decision follows
    /// the scaled λ. As a default at every QP it failed `J_real` (staged
    /// proxy-4: quality -0.3%, +3.9% instructions, worst-1% NEG +3.4%).
    fn residual_rd_multiplier(&self) -> f32 {
        if self.tuning.residual_rd_lambda > 0.0 {
            self.tuning.residual_rd_lambda
        } else if self.lambda_scale > 1.0 {
            1.0
        } else {
            0.0
        }
    }

    /// Write the SPS and one PPS per chroma QP offset in use (the
    /// frame's offset alone without per-frame chroma offsets) into the
    /// access unit, as every key frame repeats them, then the encoder
    /// information SEI (§7.4.1.2.3: SEI NAL units precede the picture's
    /// first slice).
    fn write_parameter_sets(&mut self, entropy: Entropy) {
        write_nal_unit(
            &[NAL_SPS],
            &sequence_parameter_set(&self.params),
            &mut self.access_unit,
        );
        let single = [self.chroma_offset];
        let offsets = match &self.chroma_offsets {
            Some(offsets) => offsets.offsets(),
            None => &single,
        };
        for (index, &offset) in offsets.iter().enumerate() {
            write_nal_unit(
                &[NAL_PPS],
                &picture_parameter_set(
                    pps_id(self.params.parameter_set_id, index),
                    self.params.parameter_set_id,
                    offset,
                    entropy,
                ),
                &mut self.access_unit,
            );
        }
        if let Some(sei) = &self.encoder_info {
            write_nal_unit(&[NAL_SEI], sei, &mut self.access_unit);
        }
    }

    /// The recovery point SEI (§D.1.8) of a frame starting an intra-refresh
    /// sweep: decoding from it, pictures are exact from the one the sweep
    /// completes on. `recovery_frame_cnt` counts `frame_num`, which advances
    /// at most once a frame, so the sweep's frame count reaches that picture
    /// or a later one; none when it passes `MaxFrameNum`.
    fn recovery_point(&self) -> Option<Vec<u8>> {
        let window = self.refresh.as_ref().filter(|w| w.sweep_start)?;
        let frames = window.recovery_frames;
        if frames >= MAX_FRAME_NUM {
            return None;
        }
        let mut w = BitWriter::new();
        w.put_ue(frames); // recovery_frame_cnt
        w.put_bit(true); // exact_match_flag: clean blocks never read dirty samples
        w.put_bit(false); // broken_link_flag
        w.put_bits(0, 2); // changing_slice_group_idc
        Some(sei_rbsp(SEI_RECOVERY_POINT, &sei_payload_bytes(w)))
    }

    /// The squared-error and SATD weights at `qp`, with the frame's λ scale.
    fn weights_at(&self, qp: u8) -> (f32, f32) {
        let (rd, satd) = frame_weights(qp);
        (rd * self.lambda_scale, satd * self.lambda_scale.sqrt())
    }

    /// The quantisers of `qp`, cached.
    fn quantizers_at(&mut self, qp: u8) -> MbQuantizers {
        let (tuning, chroma_offset) = (&self.tuning, self.chroma_offset);
        let new = |zero_scale: f32| {
            MbQuantizers::new(
                qp,
                tuning.elimination(),
                tuning.inter_rounding_divisor.round() as u8,
                tuning.inter_zero_luma_scale * zero_scale,
                tuning.inter_zero_chroma_scale * zero_scale,
                chroma_offset,
                tuning.scaling_list >= 0.5,
            )
        };
        if self.lambda_scale > 1.0 {
            // Planned past QP 51 (`FramePlan::lambda_scale`): residual is
            // proven zero, and quantised, against the planned step, √(λ
            // scale) times the coded one. Not cached: rare.
            let step_ratio = self.lambda_scale.sqrt();
            return new(step_ratio)
                .with_planned_step(step_ratio, tuning.inter_rounding_divisor.round() as u8);
        }
        *self.quantizer_cache[usize::from(qp)].get_or_insert_with(|| new(1.0))
    }

    fn write_coded(&mut self, coded: &CodedMb<'_>, pos: (usize, usize)) {
        if let Some(cavlc) = self.cavlc.as_mut() {
            write_coded_cavlc(
                cavlc,
                coded,
                &mut self.mbs,
                &self.params,
                (&mut self.qp_tracker, self.mb_qp),
                pos,
            );
        } else {
            write_coded(
                (
                    self.cabac.as_mut().expect("encode_block outside a frame"),
                    &self.dsp,
                ),
                self.slice,
                coded,
                &mut self.mbs,
                &self.params,
                (&mut self.qp_tracker, self.mb_qp),
                pos,
            );
        }
        self.predicted.set(None);
    }

    /// The skip and 16x16 predicted vectors of `block`. The engine asks for
    /// them once per candidate vector (about five times per macroblock), so
    /// they are computed once per macroblock and cached; the cache hit is
    /// inlined (out of line it cost ~40 instructions per call).
    #[inline]
    fn predicted_vectors(&self, block: &Block) -> PredictedVectors {
        let index = Self::mb_index(block);
        if let Some(PredictionCache {
            index: cached,
            ref_idx,
            skip,
            mvp: Some(mvp),
            ref_idx_bits: Some(ref_idx_bits),
        }) = self.predicted.get()
            && cached == index
            && ref_idx == self.selected_ref
        {
            return PredictedVectors {
                skip: self.usable_skip(skip),
                mvp,
                ref_idx_bits,
            };
        }
        self.compute_predicted_vectors(block)
    }

    /// `skip` where the selected reference allows `P_Skip` (index 0).
    fn usable_skip(&self, skip: Mv) -> Option<Mv> {
        (self.selected_ref == 0).then_some(skip)
    }

    /// The `P_Skip` vector of `block` if the selected reference allows
    /// `P_Skip`, from the cache when present (with or without the 16x16
    /// prediction), otherwise with both vectors.
    #[inline]
    fn skip_mv_of(&self, block: &Block) -> Option<Mv> {
        match self.predicted.get() {
            Some(cache) if cache.index == Self::mb_index(block) => self.usable_skip(cache.skip),
            _ => self.predicted_vectors(block).skip,
        }
    }

    /// The 16x16 predicted vector of `block` for its coded reference index,
    /// if mode decision already derived it (cached, see `predicted_vectors`).
    fn known_mvp(&self, block: &Block) -> Option<Mv> {
        let cache = self.predicted.get()?;
        let coded_ref = self.coded_ref_idx().unwrap_or(0);
        (cache.index == Self::mb_index(block) && cache.ref_idx == coded_ref)
            .then_some(cache.mvp)
            .flatten()
    }

    /// The coded `ref_idx_l0` of the macroblock being coded: `None` when
    /// the slice has one active reference.
    fn coded_ref_idx(&self) -> Option<u8> {
        (self.active_references > 1).then_some(self.selected_ref)
    }

    /// Estimated bits of `ref_idx_l0` of a 16x16 inter macroblock using the
    /// selected reference, from the slice's contexts as they stand; 0 with
    /// one active reference.
    fn ref_idx_bits_from_nb(&self, nb: &Neighbours<'_>) -> f32 {
        if self.active_references <= 1 {
            return 0.0;
        }
        if self.cavlc.is_some() {
            // te(v) (§9.1): one bit for two references, else ue(v).
            return match self.active_references {
                2 => 1.0,
                _ => BitWriter::ue_len(u32::from(self.selected_ref)) as f32,
            };
        }
        let cabac = self.cabac.as_ref().expect("mode decision outside a frame");
        let counter = cabac.bit_counter(&self.bin_costs);
        let inc = ref_idx_first_inc(MbPartition::P16x16, self.selected_ref, nb);
        (0..=usize::from(self.selected_ref))
            .map(|bin| {
                counter.bin_bits(
                    ref_idx_ctx(bin, inc[0]),
                    bin < usize::from(self.selected_ref),
                )
            })
            .sum()
    }

    /// The `P_Skip` vector of a static candidate, leaving the 16x16
    /// prediction uncomputed unless the skip vector is that prediction:
    /// accepted static skips never need it (-0.6M instructions per static
    /// 1080x720 P frame). Only the static path uses this; elsewhere the
    /// prediction is needed anyway and computing both at once is cheaper.
    fn static_skip_mv(&self, block: &Block) -> Mv {
        let index = Self::mb_index(block);
        if let Some(cache) = self.predicted.get()
            && cache.index == index
        {
            return cache.skip;
        }
        let nb = self.neighbours(block);
        let mut mvp = None;
        let skip = skip_mv_from(&nb, || *mvp.insert(predict_16x16(&nb, 0)));
        self.predicted.set(Some(PredictionCache {
            index,
            ref_idx: 0,
            skip,
            mvp,
            ref_idx_bits: None,
        }));
        skip
    }

    #[inline(never)]
    fn compute_predicted_vectors(&self, block: &Block) -> PredictedVectors {
        let index = Self::mb_index(block);
        let nb = self.neighbours(block);
        let ref_idx = self.selected_ref;
        let mvp = predict_16x16(&nb, ref_idx);
        let skip = match self.predicted.get() {
            Some(cache) if cache.index == index => cache.skip,
            _ if ref_idx == 0 => skip_mv_from(&nb, || mvp),
            _ => skip_mv_from(&nb, || predict_16x16(&nb, 0)),
        };
        let ref_idx_bits = self.ref_idx_bits_from_nb(&nb);
        self.predicted.set(Some(PredictionCache {
            index,
            ref_idx,
            skip,
            mvp: Some(mvp),
            ref_idx_bits: Some(ref_idx_bits),
        }));
        PredictedVectors {
            skip: self.usable_skip(skip),
            mvp,
            ref_idx_bits,
        }
    }

    fn neighbours(&self, block: &Block) -> Neighbours<'_> {
        let (col, row) = Self::mb_index(block);
        Neighbours::of(&self.mbs, self.params.mb_cols, col, row)
    }
}

/// The light macroblocks' settings of a frame with light macroblocks
/// (`CodecBackend::set_light_params`), and their quantisers: the zero
/// bounds, rounding and elimination thresholds live in the quantisers.
#[derive(Debug, Clone)]
struct LightTuning {
    tuning: H264Params,
    intra_split_lambdas: f32,
    quantizer_cache: Vec<Option<MbQuantizers>>,
    /// Whether the backend's own `tuning` holds these settings.
    in_use: bool,
}

/// [`H264Params::MACROBLOCK_SETTINGS`] and the copy of those fields, from
/// one list.
macro_rules! macroblock_settings {
    ($($field:ident),* $(,)?) => {
        impl H264Params {
            /// The settings read per macroblock, which light macroblocks
            /// (`effort_class.rs`) may change: every other one is read per
            /// frame or is parameter-set syntax.
            const MACROBLOCK_SETTINGS: &'static [&'static str] =
                &[$(concat!("h264.", stringify!($field))),*];

            /// These settings with `light`'s values of
            /// [`Self::MACROBLOCK_SETTINGS`].
            fn with_macroblock_settings(&self, light: &Self) -> Self {
                Self {
                    $($field: light.$field,)*
                    ..*self
                }
            }
        }
    };
}

macroblock_settings!(
    static_skip,
    static_skip_luma_scale,
    static_skip_chroma_scale,
    partition_search,
    split_gate_satd,
    split_gate_lambda,
    split_uniform_qpel,
    split_refine_steps,
    split_refine_mv16,
    intra4x4_gate_satd,
    intra8x8_gate_satd,
    inter_intra_dc_only,
    subpel_skip_variance,
    subpel_skip_lambda,
    residual_rd_lambda,
    rd_refine,
    rd_refine_steps,
    rd_refine_square,
    rd_refine_satd_margin,
    inter_zero_luma_scale,
    inter_zero_chroma_scale,
    inter_rounding_divisor,
    eliminate_luma_8x8,
    eliminate_luma_mb,
    eliminate_chroma_ac,
);

impl H264Params {
    /// The slice data's entropy coder (`h264.cavlc`).
    fn entropy(&self) -> Entropy {
        if self.cavlc >= 0.5 {
            Entropy::Cavlc
        } else {
            Entropy::Cabac
        }
    }

    /// The PPS `chroma_qp_index_offset`, rounded to a whole QP step.
    fn chroma_qp_offset(&self) -> i8 {
        self.chroma_qp_offset.round() as i8
    }

    /// The chroma offset with its quantiser ramp (`h264.chroma_qp_offset_coarse*`).
    fn chroma_ramp(&self) -> ChromaRamp {
        ChromaRamp {
            base: self.chroma_qp_offset,
            extra: self.chroma_qp_offset_coarse,
            start: self.chroma_qp_offset_coarse_start,
            end: self.chroma_qp_offset_coarse_end,
        }
    }

    /// The QP-dependent offsets, one PPS each: the engine chroma policy's
    /// or the ramp's; `None` keeps the single PPS of `h264.chroma_qp_offset`.
    fn chroma_offsets(&self, params: &ParamOverrides) -> Option<ChromaOffsets> {
        let ramp = self.chroma_ramp();
        ChromaPolicy::from_params(params)
            .map(ChromaOffsets::policy)
            .or_else(|| ramp.is_ramped().then(|| ChromaOffsets::ramp(ramp)))
    }

    /// The slice deblocking control of a `frame_type` frame.
    fn deblock_control(&self, frame_type: FrameType, qp: u8) -> DeblockControl {
        let beta_applies = f32::from(qp) >= self.deblock_beta_offset_qp_from.round();
        match frame_type {
            FrameType::Inter if self.deblock_inter < 0.5 => DeblockControl::OFF,
            _ => DeblockControl {
                alpha_offset_div2: self.deblock_alpha_offset.round() as i8,
                beta_offset_div2: if beta_applies {
                    self.deblock_beta_offset.round() as i8
                } else {
                    0
                },
                ..DeblockControl::DEFAULT
            },
        }
    }
}

impl CodecBackend for H264Backend {
    type LeafChoices = ();

    // The second reference is a long-term frame (`references.rs`), named by
    // its long-term index whatever its age; a held one is marked again within
    // `MAX_REFERENCE_AGE` frames, before `frame_num` (8 bits) wraps, so the
    // IDR picture's index 0 is released as the module notes require.
    const SECOND_REFERENCE_REACH: u64 = nc_encoder::MAX_REFERENCE_AGE - 1;
    // mb_qp_delta (§7.3.5) carries `BlockDecision::qp_offset`.
    const SUPPORTS_BLOCK_QP: bool = true;
    const BLOCK_QP_LOG2: u8 = MB_LOG2;
    /// `begin_frame` reads only committed state (reference bookkeeping,
    /// `idr_pic_id`); `commit_frame` advances it.
    const RECODE: bool = true;
    // Intra refresh: dirty-edge macroblocks keep to DC (no above-right
    // samples) and no syntax predicts across frames (P slices have no
    // temporal direct).
    const INTRA_REFRESH: bool = true;

    // λ past QP 51 also widens the zero-residual bounds and prunes residual
    // (`quantizers_at`, `residual_rd_multiplier`). CBR 150 f, headroom 2
    // octaves: crowd_mot20_06 233 kbps 432 -> 242, pan_jaad_0117 200 kbps
    // 309 -> 204, handheld_mot17_10 200 kbps 301 -> 207.
    const SUPPORTS_LAMBDA_HEADROOM: bool = true;

    const PARAM_SPECS: &'static [&'static [nc_encoder::ParamSpec]] = &[H264Params::SPECS];
    /// Every `h264.*` heuristic is re-read per frame (`set_frame_params`),
    /// so disposable frames can run cheaper ones (`nonbase.h264.*`).
    const FRAME_PARAM_SPECS: &'static [&'static [nc_encoder::ParamSpec]] = &[H264Params::SPECS];
    /// The chroma QP offsets are PPS syntax; the scaling lists SPS syntax.
    const STREAM_FIXED_PARAMS: &'static [&'static str] = &[
        "h264.chroma_qp_offset",
        "h264.chroma_qp_offset_coarse",
        "h264.chroma_qp_offset_coarse_start",
        "h264.chroma_qp_offset_coarse_end",
        "h264.cavlc",
        "h264.scaling_list",
    ];
    /// Read per macroblock ([`H264Params::with_macroblock_settings`]).
    const SUPERBLOCK_PARAMS: &'static [&'static str] = H264Params::MACROBLOCK_SETTINGS;

    /// The shared decision values of the same joint-search set as the
    /// `H264Params` defaults (measured together; validated for H.264 only).
    // The fixed-QP profile (`--qp`): a coarser odd-position leaf (+2), the
    // gentler cadence (scale 1, not the CBR Default's 1.4), base frames at
    // 0.8 λ, and the key 8 QP finer than the P frames (6). Fixed QP, matched
    // QP (nceval.fixedqp, 14-16 pool clips): draw fixedqp-2026-11-14 J -1.9%
    // [-2.9, -0.8], draw fixedqp-2026-11-14-second -2.9% [-4.6, -1.6]; each
    // alone -0.4..-1.7%. docs/analysis/fixed-qp-gap-2026-11-14.md
    // "fixed-QP profile". The Fast presets pin it off.
    const FIXED_QP_PARAMS: &'static [(&'static str, f32)] = &[
        ("rate.cadence_leaf_penalty", 2.0),
        ("rate.cadence_scale", 1.0),
        ("decision.base_lambda_scale", 0.8),
        ("h264.keyframe_qp_offset", 8.0),
    ];

    /// The high-quality picture is the long-term one beside the layer
    /// pattern's short-term pictures (`references.rs`, "Second reference"):
    /// both list entries are placed with explicit commands (§8.2.4.3), and
    /// every picture that carries it is a T0 picture or in a flat mini-GOP.
    const SECOND_REFERENCE_WITH_LAYERS: bool = true;

    const DEFAULT_PARAMS: &'static [(&'static str, f32)] = &[
        // Stillness-adaptive periodic-key cap at 0.85 buffers, lifted to 1.0 on fixed-camera
        // scenes (the shared mechanism, e0b983f17; VP9 holds 0.85 too): a key-size repair under
        // the owner's key-frame allowance (a change that only makes keys smaller may score up to
        // +0.3; docs/analysis/remediation-2026-11-28.md "High priority: key-frame size repairs").
        // Timed screens on eed4ca3f7, score c8i / c8g: veryfast +0.21 / +0.12, fast +0.09 /
        // +0.11, medium +0.08 / +0.08, slower +0.27 / +0.27. 0.7 holds at fast and medium
        // (+0.15 / +0.12, +0.17 / +0.19) but not at the ends (veryfast +0.24 / +0.39, slower
        // +0.36 / +0.36); 0.4 failed at every rung (medium +0.55 / +0.57).
        ("rate.key_cap_buffer", 0.85),
        ("rate.key_cap_buffer_still", 1.0),
        // The flat-default scaling lists (replayed 2026-11-29 through the timed front gate on the
        // 11-23 baseline d59c940fb, docs/analysis/remediation-2026-11-28.md "H.264 replay chain"),
        // score c8i / c8g at medium -1.51 / -1.83; slower and veryfast pin them off. The first
        // key's setup (cap, refinement) is the engine's uniform one (docs/handoff/key-frame-size.md).
        ("h264.scaling_list", 1.0),
        // The residual DC error in the inter vector ranking. Codec reason:
        // H.264 inter luma codes each 4x4 / 8x8 block's DC as an ordinary
        // coefficient (only Intra 16x16 and chroma have a separate DC
        // transform), so a vector that leaves a DC offset pays it in every
        // block. nceval.train
        // (draw 2026-11-22, base 57f355565) L3 / final-check J: fast -1.52 /
        // -0.45 %, faster -0.81 / +0.29 % [-0.01, +0.61] (ambiguous), medium
        // -0.11 / -0.83 %, slow -1.13 / -0.62 %, slower -1.11 / -0.91 %.
        // Veryfast was not screened and pins 0.
        ("decision.rank_dc_weight", 1.0),
        // Start-up QP cadence (period 8, base frames 4 QP finer, for the
        // first 100 frames after a key, then the engine's period 4 / -3 / +1)
        // and the cadence motion gate (`qp_cadence.rs`; docs/handoff/vvc.md,
        // qp-cascade). J_real (k 0.1, dCPU 0): boost 6 TRAIN WORSE (worst-1%
        // Y +2.4%, lowlight +15.8%); boost 4 TRAIN (18 clips) BETTER -1.8%
        // (lowlight -5.4%, static -2.6%), pulse -0.06 dB; VAL BETTER -5.0%
        // (static -22.5%, crowd -4.5%, bodycam +2.2%), pulse +0.05 dB. Long
        // GOP (900 f, one key, CBR 300): chirla Y 38.14 -> 38.18, pan_bdd
        // 27.04 -> 27.06.
        ("rate.cadence_startup_period", 8.0),
        ("rate.cadence_startup_base_boost", 4.0),
        ("rate.cadence_motion_gate", 1.0),
        // QP cadence 1.4x the engine's (base -4.2 QP, leaves +1.4, start-up
        // base -5.6), re-tuned once MS-SSIM was scored on every frame
        // instead of every 4th (mostly base frames). J_real (k 0.1) vs 1:
        // TRAIN -0.5%, VAL -0.8%, held-out `broad_independent_v1` (13
        // clips, every class) -1.0%. The held-out guard misses are tenths
        // (worst-1% Y +2.19, VMAF +2.06, flicker +0.06 dB): per-frame
        // checks show a start-up transient on a 60 fps pan (uvg_campus at
        // 1200 kbps: 6 frames ~1 dB lower after a +2 dB base frame, mean
        // +0.16 dB) and noise-level worst windows on a 10 fps bodycam
        // (within 0.26 dB). 900-frame single-key runs within 0.00..+0.14
        // dB Y per third. H.264 Fast and H.264 Faster keep 1 (held-out
        // worst-1% VMAF +6.6%; VAL worst-1% +4%).
        ("rate.cadence_scale", 1.4),
        ("decision.skip_no_refine_lambdas", 0.209_950_97),
        ("decision.subpel_move_bias", 1.201_243_3),
        ("decision.subpel_move_bias_nonzero", 1.066_726),
        // With `h264.exact_ranking` (default 1): skip refining the search
        // vector when its whole-sample residual variance is under 0.1·λ
        // per sample, where refinement rarely changes the coded result.
        // Seed 0.2 halves the crowd instruction cost (+2.5% vs +7.3% at
        // QP37) but keeps only about two thirds of the BD gain (150-frame
        // screen, 5 TRAIN clips: −6.9/−2.8% vs −9.7/−6.5% PSNR/VMAF v1).
        ("decision.codec_subpel_seed_lambdas", 0.1),
        // The legacy sub-sample move biases (the engine defaults moved to
        // AV1's quality point).
        ("decision.subpel_fractional_bias", 1.1),
        // The Default's quality set (2026-11-10, docs/handoff/h264.md
        // "Default quality set"): CPU spent where J_real at k 0.1 pays,
        // toward Default = 1.4x H.264 Fast. Single levers, J_real proxy-6
        // quality / host P instructions: full-pel probe -2.3% / +8.0%,
        // refining the cheap vector -1.3% / +7.5%, quarter-sample walk
        // -0.8% / +0.8%, intra gate 25 -0.7% / +0.4%, all Intra_4x4 modes
        // -0.5% / 0, full-pel window 4 -0.3% / +0.8%, trellis λ x1.3
        // -0.3% / +1.7%, mixed motion -0.2% / +0.2%, λ split gate 0.8 -0.3%
        // / +2.8% (TRAIN). H.264 Fast pins every one of them back.
        ("decision.codec_fullpel_probe", 1.0),
        ("decision.refine_cheap_vector", 1.0),
        ("decision.refine_cheap_min_lambdas", 0.0),
        ("decision.subpel_walk", 1.0),
        ("h264.intra4x4_all_modes", 1.0),
        ("analysis.window_half_width", 4.0),
        ("analysis.mixed_motion", 1.0),
        // Motion search without its zero-vector shortcuts (no static
        // superblocks, no zero-only window, HME always run) and DC intra
        // tried from residual variance 16 (was 25): what they skip is whole
        // superblocks whose zero-vector SAD looked small, where H.264's 16x16
        // macroblocks still find better vectors (HEVC and VVC: no effect).
        // Fixed QP, matched QP, 14 pool clips (nceval.fixedqp, draw
        // fixedqp-2026-11-14): J -1.0% [-1.9, -0.2] and -0.3%. CPU: x86 P
        // instructions +2.1%, Jetson cycles +2.8%. Adoption screen (k 0.1,
        // dCPU 2.1, day's pool draw): L3 BETTER, J -0.17% [-0.33, -0.02]
        // (n 126, L2+L3 pooled), no guard. docs/analysis/fixed-qp-gap-2026-11-14.md.
        // H.264 Fast, Faster and Veryfast pin the old values.
        ("analysis.static_sad_per_pixel", 0.0),
        ("analysis.one_position_sad_per_pixel", 0.0),
        ("analysis.skip_hme_sad_per_pixel", 0.0),
        ("decision.intra_gate_variance", 16.0),
        // The ranking's winner walked over its quarter-sample neighbours (two
        // cross moves, only where its residual is at least 0.25 λ per sample;
        // never the skip vector or a static block): our vectors were 59 %
        // whole-sample on VC-1K phone calls against x264's 14 %
        // (docs/handoff/rd-depth.md). Pool L3 (2026-11-18 draw, ladder,
        // n=108): J -0.33 % [-0.50, -0.18] BETTER (videocall -0.9, pan -2.1,
        // static -0.3; fit_static_otw283 +6.9 the worst clip). final-check
        // (600 f, keys every 10 s, n=33): J -1.89 % [-1.99, -1.36], 2 clips
        // worse; its pulse guard (meva_admin +0.80) comes from better P frames
        // (quality -0.45). x86 instructions +1 %. The λ intra gate
        // (`decision.intra_gate_lambdas`) stays off: VC-1K dark clips gain
        // 12-22 %, but L3 loses on still cameras (otw283 +8.9, meva_admin
        // +3.6). H.264 Fast, Faster and Veryfast pin the walk off.
        ("decision.winner_walk_steps", 2.0),
        ("decision.winner_walk_min_lambdas", 0.25),
        // The final decision stage (nc_encoder `final_stage.rs`,
        // docs/handoff/rd-mode-decision.md): the ranking's winner, the skip
        // vector and Intra_16x16 decided by coded luma cost where they
        // screen within 0.03 λ per sample, on blocks whose winner's error is
        // at most 1 λ per sample. Against the landed Default (58ee4154d):
        // VC-1K worst six, fixed QP, J -9.8 % (PSNR -12.5, VMAF -3.4,
        // MS-SSIM -13.5); pool L1 -3.80 % [-5.86, -1.99], L2 -2.26 %
        // [-2.95, -1.65] (2026-11-19 draw); +5.4 / +6.9 / +7.5 / +10.2 %
        // instructions on ControlledBurn / Johnny / KristenAndSara /
        // WestWindEasy 720p (margin 0.02: J -8.6 %, +5.0 / +6.5 / +6.9 /
        // +9.3 %). Fast, Faster and Veryfast pin it off.
        ("decision.final_stage", 1.0),
        ("decision.final_margin_lambdas", 0.03),
        ("decision.final_max_winner_lambdas", 1.0),
        ("quant.trellis_lambda_scale", 1.3),
        ("h264.split_gate_lambda", 0.8),
        // Split search without the uniform-vector exit: whole-sample
        // quadrant vectors that agree with the 16x16 one still hide the
        // sub-sample motion differences fine texture has. Fixed QP (with
        // split_refine_mv16, draw fixedqp-2026-11-14) -0.7% J. Adoption
        // screen (k 0.1, dCPU +2.4% Jetson cycles, day's pool draw): L1 J
        // +0.08% [-0.24, +0.43] n 24, L2 -0.29% [-0.46, -0.13] n 48,
        // L3 (600 f, single-point) J -1.29% [-2.04, -0.51] n 27, BETTER, no
        // guard. split_gate_satd is inert here (split_gate_lambda replaces
        // it). H.264 Fast, Faster and Veryfast pin 4.
        ("h264.split_uniform_qpel", 0.0),
        // Intra_8x8 in every frame, on every macroblock that tries intra
        // (docs/handoff/h264.md "Intra_8x8"): J_real staged TRAIN (18 clips,
        // 150 f) at k 0.1 BETTER, J -0.2% (quality full -0.7%, low -0.3%;
        // NEG -1.8%, worst-1% NEG -2.5%; static -2.0%, crowd and lowlight
        // -1.3%, bodycam and pan +0.4%), no guard. Fixed QP 26-38: Riverbed
        // -7.8% PSNR-YUV BD; key frames -5..-12%. CPU: P frames host +2.7%
        // (mean of two QP sets), Jetson crowd +2.2% instructions; key frames
        // +28%. Veryfast pins 1 (no P-frame Intra_8x8, 2026-11-30 below).
        ("h264.intra8x8", 2.0),
        // Tuned jointly (eval/nceval/tune_pool.py, study
        // h264-default-eq2-2026-11-11, equal x86 CPU): Intra_8x8 only above
        // 9.6 SATD/sample, and a mode-decision lambda 0.8875x. Study clips J
        // -0.89%, L3 of the study's draw -0.78% [-1.07, -0.48]; re-checked at
        // head 34dfb1d2 on the disjoint L3 (79 clips, single-point) J -0.71%
        // [-1.03, -0.37], no guard; CPU x86 -0.3%, Jetson cycles -1.7%.
        // H.264 Fast, Faster and Veryfast pin the old values.
        ("h264.intra8x8_gate_satd", 9.6),
        // The shared λ-scaled I_NxN gate (`nc_encoder::IntraGate`) in place of the fixed SATD
        // gates above, from faster to slower (veryfast keeps the fixed form and no P-frame
        // Intra_8x8): 0.651 is 9.6 SATD/sample over the SATD-domain λ at QP 36, the fixed gate
        // where it was tuned. nceval.quick --unify (draw 2026-11-30, 62 clips, c8i and c8g
        // timed): faster with P-frame Intra_8x8 -1.13 (upper -0.80), medium -0.46 (-0.20), slow
        // +0.10 (+0.26), slower -0.43 (-0.24); veryfast failed (+0.35 upper, one videocall
        // clip +18 %). Perceptual-feature audit 2026-11-30, section 3.4.
        ("decision.intra_split_lambdas", 0.651),
        // A quality arm, jointly tuned (Default/Fast CPU separation was 1.37x
        // against the 1.5x bar; study h264-default-arms-2026-11-13, (J, CPU)
        // front at k 0.1): intra modes chosen by coded cost in every frame
        // and a lower mode-decision lambda (0.8875 -> 0.6625). Disjoint L3
        // (79 clips, full ladder: the change reshapes the curve) at head
        // 34d6f18b: quality J -3.56% [-3.98, -3.15], J at k 0.1 -2.34%
        // [-2.76, -1.93], no guard; CPU x86 +6.8%, Jetson cycles +14.9%.
        // H.264 Fast, Faster and Veryfast pin intra_rd off.
        ("h264.intra_rd", 2.0),
        // Five Intra_4x4 modes per block coded and priced (by SATD rank),
        // not all nine: x86 instructions -2.8% crowd09 / -0.7% bodycam_bc1
        // (150 f, chart QPs); pool L3 (2026-11-16 draw, 78 clips, single
        // point, k 0.1, dCPU -1.8%) J -0.10% [-0.41, +0.19], BETTER (L1
        // -0.16%, L2 -0.35% [-0.59, -0.10]). Slow pins 9.
        ("h264.intra_rd_candidates", 5.0),
        ("decision.lambda_scale", 0.6625),
        // Gated temporal layers (docs/handoff/hierarchical-p.md "Layer
        // gate", fitted on 44 clips in neither TRAIN nor VAL): L1T3 unless
        // the running averages show repeated inputs (share > 0.25), a mostly
        // static scene (static fraction > 0.68), a shaking camera (jitter
        // > 2) or motion past the search reach (16 px/frame); the engine's
        // CBR layer step ratios. An explicit `--temporal-layers` replaces
        // these; `--param layers.count=1` keeps a stream flat.
        // J_real vs flat (k 0.1, PSNR-YUV / VMAF v1 / MS-SSIM thirds, full
        // gate): TRAIN 18 clips -8.6% (-6.7 / -6.7 / -10.9), VAL 11 clips
        // -5.7% (-2.3 / -3.1 / -10.9), no guard; 900-frame single-key runs
        // within -0.09..+0.03 dB per third (no drift); x86 instructions
        // +0.5%. The disposable-frame cuts of H.264 Fast stay out (pan
        // -0.32 dB in the long run's middle third).
        // Noisy-still gate (re-fit, 2026-11-11): a still scene whose frame
        // difference is large uncompensable noise stays flat
        // (static_otw_homes390 -5.6% J_real; TRAIN identical, VAL -0.3%,
        // docs/handoff/hierarchical-p.md "Layer gate re-fit").
        ("layers.count", 3.0),
        ("layers.adaptive", 1.0),
        ("layers.adaptive_max_camera_motion", 16.0),
        ("layers.adaptive_max_compensable", 1.0),
        ("layers.adaptive_max_repeat_share", 0.25),
        ("layers.adaptive_max_static", 0.68),
        ("layers.adaptive_max_camera_jitter", 2.0),
        ("layers.adaptive_max_noise_residual", 1.8),
        // The target as a ceiling over every key period (`rate.period_ceiling`,
        // `period_ledger.rs`; owner, 2026-11-14: steady sizes for still
        // scenes), with the key reserve sized by the last key and the still
        // share. 600-frame long-window L3 (keys every 10 s, 31 points, draw
        // 2026-11-14): J -0.19% [-0.41, +0.00] BETTER, no guard; static
        // -0.75%, the moving classes unchanged; periodic-key pulse -0.36 dB;
        // achieved/target max 0.997 -> 0.999, worst 1 s window max 2.52 ->
        // 2.32 x target; re-codes on the 22 static and crowd points 6.6 ->
        // 7.3 per 1000 frames. Inert within one key period. The other H.264
        // presets pin it off.
        ("rate.period_ceiling", 1.0),
        // A fixed camera's key coded finer (`rate.key_still_boost`, QP units
        // times how still the scene is): its later frames inherit it. Pool levels,
        // draw 2026-11-14: L1 -0.70% [-1.01, +0.01]; L2 -1.95% [-2.64, -1.26];
        // 600-frame L3 (keys every 10 s) -1.58% [-2.19, -1.05], no guard; static
        // -5.8%, crowd -0.5%, pan and lowlight unchanged; achieved/target max
        // 0.993 -> 0.997; re-codes on the 22 static and crowd points 8.0 -> 9.7
        // per 1000 frames.
        // The other H.264 presets pin it off.
        ("rate.key_still_boost", 6.0),
        // No key-frame Intra_8x8 RD search or trellis at medium (adopted
        // 1c9442eaf, reverted 2026-11-22): on the chart timing (150 f, one
        // key) it cost Zen 5 cycles +2.5 % against the same head with it off,
        // which outweighs its J. Slow sets its own.
        // Motion and sub-pel exits as linear threshold shifts (G2,
        // `linear_threshold.rs`): trial 28 of a two-share 600 f study of the
        // 19 terms (g3-h264-medium, 30 trials, k 0.1963). Rented-core CPU
        // (aws_cpu_ab --key-shares, CBR 600, cycles) 1/150 Zen 5 -6.01 %,
        // Graviton 3 / 4 -5.26 / -5.10 %; 1/300 -6.52 / -5.98 / -5.63 %.
        // Held out (nceval.train, draw 2026-11-23, k 0.1963): L3 150 f J
        // -0.75 % [-0.92, -0.56] (n 108); final check 1/150 J -1.13 %
        // [-1.31, -0.94] (n 36), 1/300 J -1.04 % [-1.33, -0.75] (n 28); no
        // guard. The other H.264 rungs pin 0 (not screened).
        ("analysis.window_exit_shift_bias", 0.349_365),
        ("analysis.window_exit_shift_lambda", -0.079_989_9),
        ("analysis.window_exit_shift_noise", -0.154_972),
        ("analysis.window_exit_shift_nonbase", 0.542_458),
        ("analysis.zero_gate_shift_bias", 0.124_463),
        ("analysis.zero_gate_shift_lambda", 0.087_152_5),
        ("analysis.zero_gate_shift_neighbour_mv", -0.221_902),
        ("analysis.zero_gate_shift_noise", -0.769_533),
        ("analysis.zero_gate_shift_nonbase", 0.937_521),
        ("decision.skip_no_refine_shift_bias", -0.028_711_5),
        ("decision.skip_no_refine_shift_lambda", 0.042_874_7),
        ("decision.skip_no_refine_shift_noise", -0.070_653_5),
        ("decision.skip_no_refine_shift_nonbase", -0.052_717_9),
        ("decision.subpel_seed_shift_bias", 0.086_840_4),
        ("decision.subpel_seed_shift_lambda", -0.033_041_3),
        ("decision.subpel_seed_shift_noise", 0.044_922_6),
        ("decision.subpel_seed_shift_nonbase", 0.134_65),
        ("decision.subpel_seed_shift_size", -0.014_316_6),
        ("decision.subpel_seed_shift_zero_mv", 0.170_256),
        // The key frames' own intra coding, medium to slower (cheaper-keys study,
        // docs/analysis/cheaper-keys-2026-12-01.md §4): x264 medium coded a key with 7.9 %
        // fewer bits at equal J at 0.6x the CPU. Re-spent its way: block modes ranked by SATD
        // over all nine (RD stays at the macroblock type), the `I_NxN` gate at 0.3 λ on keys
        // (0.46 of the stream's 0.651), `Intra_8x8` blocks trellised at 0.4 of the inter λ
        // (at ratio 1 MS-SSIM loses 3 %, which is why earlier tests found no gain), and the
        // key's deblocking two steps weaker. Key alone, 30 clips: -7.8 % bits at equal J.
        // With the first-key estimate lowered to match (`RATE_MODEL`), so the key keeps its
        // share of the buffer and the saving is quality: nceval.quick, draw 2026-12-01,
        // medium 60 clips IMPROVES THE FRONT, mean -0.31 (upper -0.10), dJ -0.54 %, dCPU
        // +1.11 % (c8i) / +0.95 % (c8g); slower stage 1 (16 clips) -0.20 (upper +0.05), dJ
        // -0.22 %, dCPU +1.49 / +1.00 %. Slow lies between the two passes. Veryfast failed on
        // CPU (+0.29: dJ -0.30 %, dCPU +1.32 / +2.04 %), so veryfast, faster and fast pin the
        // earlier key until their cheaper form is screened (monotone: on from medium up).
        ("key.h264.intra_rd_candidates", 1.0),
        ("key.h264.intra4x4_all_modes", 1.0),
        ("key.h264.intra8x8_all_modes", 1.0),
        ("decision.intra_split_key_scale", 0.46),
        ("key.h264.trellis_i8x8", 1.0),
        ("key.h264.trellis_intra_lambda_ratio", 0.4),
        ("key.h264.deblock_alpha_offset", -2.0),
        ("key.h264.deblock_beta_offset", -2.0),
    ];

    fn new(config: &EncoderConfig) -> Result<Self, ConfigError> {
        if config.quantizer > QP_MAX {
            return Err(ConfigError::Quantizer {
                value: config.quantizer,
                min: 0,
                max: QP_MAX,
            });
        }
        if config.block_log2 != MB_LOG2 {
            return Err(ConfigError::BlockSize(config.block_log2));
        }
        let qp = config.quantizer as u8;
        let tuning = H264Params::from_overrides(&config.params);
        let (rd_lambda, satd_lambda) = frame_weights(qp);
        let long_term = uses_long_term_slot(&config.params);
        let mut params = StreamParams::new(config.width, config.height, config.frame_rate)
            .with_structure(
                config.temporal_layers,
                reference_slots(config.temporal_layers),
            )
            .with_signal(config.signal);
        if long_term {
            params = params.with_long_term_reference();
        }
        params.scaling_lists = tuning.scaling_list >= 0.5;
        let dsp = Dsp::new();
        let chroma_offset = tuning.chroma_qp_offset();
        Ok(Self {
            tuning,
            intra_split_lambdas: DecisionParams::from_overrides(&config.params).intra_split_lambdas,
            intra_split_key_scale: DecisionParams::from_overrides(&config.params)
                .intra_split_key_scale,
            light: None,
            refresh: None,
            mc: McKernels::new(&dsp),
            dsp,
            mbs: vec![None; params.mb_count()],
            mv_range: params.mv_range(),
            params,
            rate_control_enabled: false,
            base_qp: qp,
            key_qp_offset: config.key_qp_offset,
            qp,
            rd_lambda,
            satd_lambda,
            lambda_scale: 1.0,
            mb_qp: qp,
            chroma_offsets: tuning.chroma_offsets(&config.params),
            chroma_offset,
            quantizer_cache: vec![None; QP_MAX as usize + 1],
            qp_tracker: QpTracker::new(qp),
            quantizers: MbQuantizers::new(
                qp,
                tuning.elimination(),
                tuning.inter_rounding_divisor.round() as u8,
                tuning.inter_zero_luma_scale,
                tuning.inter_zero_chroma_scale,
                tuning.chroma_qp_offset(),
                tuning.scaling_list >= 0.5,
            ),
            slice: SliceKind::I,
            references: ReferenceTracker::new(
                long_term.then(|| long_term_slot(config.temporal_layers)),
                reference_slots(config.temporal_layers),
            ),
            next_references: None,
            nal_ref_idc: NAL_REF_IDC_IDR,
            active_references: 1,
            selected_ref: 0,
            idr_pic_id: 0,
            cabac: None,
            cavlc: None,
            cavlc_scratch: CavlcScratch::default(),
            bin_costs: BinCosts::new(),
            access_unit: Vec::new(),
            encoder_info: None,
            sub_vectors: None,
            split_forced: false,
            predicted: Cell::new(None),
            residual: Box::new(Residual::empty(ResidualKind::Inter)),
            alt_residual: None,
            static_skip: None,
            static_pred: Box::new(Prediction::ZERO),
            neighbour_sads: NeighbourSads::default(),
            mb_pred: None,
            rd_pred: None,
            final_pred: None,
            screened_intra: None,
            exact_luma: Cell::new(None),
            cabac_init_idc: 0,
            deblock: Deblocking::new(DeblockControl::DEFAULT, chroma_offset),
            random: None,
            psy_rd: None,
            psy_source: std::cell::RefCell::default(),
            trellis: H264Trellis::from_params(&QuantParams::from_overrides(&config.params)),
            rd_trim: nc_encoder::RateTrim::from_overrides(&config.params),
        })
    }

    fn set_frame_params(&mut self, params: &nc_encoder::ParamOverrides) {
        let tuning = H264Params::from_overrides(params);
        // The cached quantisers embed the zero-residual bounds and rounding.
        if !tuning.same_quantizers(&self.tuning) {
            self.quantizer_cache.fill(None);
        }
        self.tuning = tuning;
        let decision = DecisionParams::from_overrides(params);
        self.intra_split_lambdas = decision.intra_split_lambdas;
        self.intra_split_key_scale = decision.intra_split_key_scale;
    }

    fn set_light_params(&mut self, params: Option<&nc_encoder::ParamOverrides>) {
        debug_assert!(
            self.light.as_ref().is_none_or(|light| !light.in_use),
            "set between frames, regular settings in use"
        );
        self.light = params.map(|overrides| LightTuning {
            tuning: self
                .tuning
                .with_macroblock_settings(&H264Params::from_overrides(overrides)),
            intra_split_lambdas: DecisionParams::from_overrides(overrides).intra_split_lambdas,
            quantizer_cache: vec![None; QP_MAX as usize + 1],
            in_use: false,
        });
    }

    fn use_light_params(&mut self, light: bool) {
        let Some(other) = self.light.as_mut().filter(|other| other.in_use != light) else {
            return;
        };
        std::mem::swap(&mut self.tuning, &mut other.tuning);
        std::mem::swap(
            &mut self.intra_split_lambdas,
            &mut other.intra_split_lambdas,
        );
        other.in_use = light;
        if !self.tuning.same_quantizers(&other.tuning) {
            std::mem::swap(&mut self.quantizer_cache, &mut other.quantizer_cache);
            self.quantizers = self.quantizers_at(self.mb_qp);
        }
    }

    fn coded_bits(&mut self) -> Option<f64> {
        match (self.cabac.as_ref(), self.cavlc.as_ref()) {
            (Some(cabac), _) => Some(cabac.coded_bits()),
            (None, Some(cavlc)) => Some(cavlc.coded_bits()),
            (None, None) => None,
        }
    }

    fn superblock_log2(&self) -> u8 {
        MB_LOG2
    }

    fn min_block_log2(&self) -> u8 {
        MB_LOG2
    }

    fn coded_size(&self, width: usize, height: usize) -> (usize, usize) {
        // Pictures are whole macroblocks; the SPS cropping window hides the
        // padding (§7.4.2.1.1, frame_cropping_flag).
        (
            width.next_multiple_of(MB_SIZE),
            height.next_multiple_of(MB_SIZE),
        )
    }

    fn rate_model(&self) -> nc_encoder::RateModel {
        RATE_MODEL
    }

    fn supports_inter(&self) -> bool {
        true
    }

    fn enable_random_decisions(&mut self, rng: nc_encoder::DebugRng) {
        self.random = Some(RandomSyntax::new(rng));
    }

    fn supports_temporal_layers(&self) -> bool {
        true
    }

    /// Consecutive IDR pictures need different `idr_pic_id`s (§7.4.3): the
    /// first IDR after a resolution change continues the alternation. The
    /// changed SPS takes the other parameter set id (`params.rs`).
    fn continue_from(&mut self, previous: &Self) {
        self.idr_pic_id = previous.idr_pic_id;
        self.params.parameter_set_id = previous.params.parameter_set_id ^ 1;
    }

    /// Slot 1 is then a long-term picture (`references.rs`).
    fn supports_long_term_reference(&self) -> bool {
        true
    }

    /// The long-term picture becomes list index 1 (`references.rs`); each
    /// macroblock codes `ref_idx_l0` for all its partitions.
    fn supports_second_reference(&self) -> bool {
        true
    }

    fn select_reference(&mut self, _block: &Block, reference: ReferenceChoice) {
        self.selected_ref = reference.single_index();
    }

    /// `I_NxN` picks a direction per 8x8 (`Intra_8x8`) or 4x4 block; the
    /// estimate's 8x8 unit stands for both.
    fn intra_estimate_log2(&self) -> u8 {
        INTRA_ESTIMATE_LOG2
    }

    /// SVT's level-8 exit (`h264.subpel_skip_variance`, default 10): refining
    /// below 10 per sample gains H.264 nothing measurable on the quick clips
    /// and costs 6 M instructions/frame.
    fn subpel_skip_variance(&self) -> f32 {
        let fixed = self.tuning.subpel_skip_variance;
        if self.tuning.subpel_skip_lambda > 0.0 {
            fixed.min(self.tuning.subpel_skip_lambda * self.rd_lambda)
        } else {
            fixed
        }
    }

    fn luma_filter(&self) -> Option<nc_dsp::Filter> {
        (self.tuning.exact_ranking >= 0.5).then_some(nc_dsp::Filter::H264Luma)
    }

    fn exact_luma_filter(&self) -> Option<nc_dsp::Filter> {
        Some(nc_dsp::Filter::H264Luma)
    }

    // Exact ranking, or the exact re-ranking of the bilinear ranking's
    // finalists (`decision.exact_finalists`), has already filtered the winning
    // fractional luma; the macroblock reuses it instead of predicting it again
    // (the cache is matched on position, vector and reference, so a stale
    // entry is ignored).
    const CACHE_EXACT_LUMA: bool = true;

    fn cache_exact_luma(
        &mut self,
        block: &Block,
        mv: Mv,
        filter: nc_dsp::Filter,
        prediction: &[u8],
        _stats: nc_dsp::Variance,
    ) {
        debug_assert_eq!(filter, nc_dsp::Filter::H264Luma);
        let mut pixels = [0; MB_SIZE * MB_SIZE];
        pixels.copy_from_slice(prediction);
        self.exact_luma.set(Some(ExactLuma {
            origin: (block.x, block.y),
            mv,
            ref_idx: self.selected_ref,
            pixels,
        }));
    }

    fn lambda(&self) -> f32 {
        self.rd_lambda
    }

    fn relative_quantizer(&self) -> f32 {
        f32::from(self.qp) / QP_MAX as f32
    }

    fn mv_candidates(&mut self, block: &Block, out: &mut Vec<Mv>) {
        let predicted = self.predicted_vectors(block);
        out.extend(predicted.skip);
        out.push(predicted.mvp);
    }

    fn skip_vector(&mut self, block: &Block) -> Option<Mv> {
        self.skip_mv_of(block)
    }

    // Inline hint: once the engine's leaf walk grew (rectangular leaves),
    // LLVM stopped inlining this into the static-skip test of
    // `decide_inter_leaf`. Without the hint H.264 Fast costs 0.1% more
    // x86 instructions and 0.3-0.7% more Jetson cycles (crowd and bodycam
    // 720p, 60 frames).
    #[inline]
    fn try_static_skip(
        &mut self,
        block: &Block,
        source: &Picture,
        reference: &Picture,
        recon: &mut Picture,
        test: StaticSkipTest,
    ) -> bool {
        let pos = (block.x, block.y);
        if test.within_noise || test.repeat {
            // The engine's noise skip tested the zero vector (a repeat frame
            // copies it); P_Skip codes it only where the skip vector
            // predicted from the neighbours (H.264 §8.4.1.1) is zero, as it
            // is throughout a repeat frame's all-skip picture.
            let skip = self.static_skip_mv(block);
            if skip == Mv::ZERO
                && let Some((luma, chroma)) = whole_sample_macroblock(reference, pos, skip)
            {
                write_prediction_views(recon, pos, &luma, &chroma);
                self.static_skip = Some(Self::mb_index(block));
                return true;
            }
        }
        if self.tuning.static_skip < 0.5 {
            return false;
        }
        let skip = self.static_skip_mv(block);
        let limits = self.quantizers.inter_zero_limits_scaled(
            self.tuning.static_skip_luma_scale,
            self.tuning.static_skip_chroma_scale,
        );
        // A whole-sample skip vector (nearly always zero on still content)
        // is tested and copied straight from the reference: no prediction
        // buffer, one copy instead of two.
        let accepted = if let Some((luma, chroma)) = whole_sample_macroblock(reference, pos, skip) {
            let zero = residual_skip_views(&self.dsp, source, pos, &luma, &chroma, limits);
            let zero = self.screen_luma(pos, zero, limits[0]);
            if zero.all() {
                write_prediction_views(recon, pos, &luma, &chroma);
            }
            zero.all()
        } else {
            predict_inter(
                &self.mc,
                reference,
                pos.0,
                pos.1,
                &[skip; 4],
                &mut self.static_pred,
            );
            let zero =
                residual_skip_within(&self.dsp, source, &self.static_pred, pos.0, pos.1, limits);
            let zero = self.screen_luma(pos, zero, limits[0]);
            if zero.all() {
                write_prediction(recon, &self.static_pred, pos.0, pos.1);
            }
            zero.all()
        };
        if accepted {
            self.static_skip = Some(Self::mb_index(block));
        }
        accepted
    }

    fn copied_reference(&self, block: &Block) -> bool {
        let (col, row) = Self::mb_index(block);
        self.mbs[row * self.params.mb_cols + col]
            .as_ref()
            .is_some_and(|mb| {
                !mb.is_intra() && mb.cbp_luma == 0 && mb.ref_idx == 0 && mb.mvs == [Mv::ZERO; 4]
            })
    }

    fn sub_block_motion(&mut self, _block: &Block, vectors: &[Mv], split: bool) {
        // A macroblock has four 8x8 sub-blocks.
        self.sub_vectors = vectors.try_into().ok();
        self.split_forced = split;
    }

    fn wants_sub_block_motion(&self) -> bool {
        self.tuning.partition_search >= 0.5
    }

    fn mode_bits(&self, block: &Block, mode: &PredictionMode) -> f32 {
        match *mode {
            PredictionMode::IntraDc => INTRA_16X16_BITS,
            PredictionMode::Inter(mv) => {
                // A vector past the level's range cannot be coded (Table
                // A-1): wide or tall pictures and scaled second-reference
                // seeds reach it.
                if !self.mv_range.contains(i32::from(mv.x), i32::from(mv.y)) {
                    return f32::INFINITY;
                }
                let PredictedVectors {
                    skip,
                    mvp,
                    ref_idx_bits,
                } = self.predicted_vectors(block);
                if Some(mv) == skip {
                    return SKIP_BITS;
                }
                inter_mv_bits(mv, mvp, INTER_16X16_OVERHEAD_BITS + ref_idx_bits)
            }
        }
    }

    // Hoisting the predictor and reference lookup saves cycles on
    // Graviton 4. On x86, the inlined rate loop regresses the Faster
    // preset, so use the engine's ordinary per-candidate pricing there.
    #[cfg(target_arch = "aarch64")]
    fn inter_mode_pricer(&self, block: &Block) -> impl Fn(&Self, &Block, Mv) -> f32 + use<> {
        let range = self.mv_range;
        let PredictedVectors {
            skip,
            mvp,
            ref_idx_bits,
        } = self.predicted_vectors(block);
        let overhead = INTER_16X16_OVERHEAD_BITS + ref_idx_bits;
        move |_, _, mv| {
            if !range.contains(i32::from(mv.x), i32::from(mv.y)) {
                f32::INFINITY
            } else if Some(mv) == skip {
                SKIP_BITS
            } else {
                inter_mv_bits(mv, mvp, overhead)
            }
        }
    }

    fn final_intra_screen(
        &mut self,
        source: &Picture,
        recon: &Picture,
        block: &Block,
    ) -> Option<(f32, f32)> {
        Some(self.screen_intra(source, recon, block))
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
        self.psy_source.get_mut().clear();
    }

    /// The pricing counts CABAC bits; random decisions bypass it.
    fn prices_final_candidates(&self) -> bool {
        self.cabac.is_some() && self.random.is_none()
    }

    fn set_rate_control_enabled(&mut self, enabled: bool) {
        self.rate_control_enabled = enabled;
    }

    /// A `user_data_unregistered` SEI (§D.1.7) after the key frames'
    /// parameter sets.
    fn set_encoder_info(&mut self, payload: Option<Vec<u8>>) {
        self.encoder_info = payload.map(|payload| sei_rbsp(SEI_USER_DATA_UNREGISTERED, &payload));
    }

    /// The SPS level from the next IDR picture on covers `rate`
    /// (`StreamParams::with_rate`; the vectors keep the size level's range).
    fn set_stream_rate(&mut self, rate: Option<nc_encoder::StreamRate>) {
        self.params = self.params.with_rate(rate);
    }

    fn set_refresh(&mut self, window: Option<&RefreshWindow>) {
        self.refresh = window.cloned();
    }

    fn begin_frame(&mut self, plan: &FramePlan) {
        self.access_unit.clear();
        self.predicted.set(None);
        self.exact_luma.set(None);
        // Per-macroblock hand-offs never outlive their frame (nor the
        // frame's recode).
        self.sub_vectors = None;
        self.split_forced = false;
        self.static_skip = None;
        self.screened_intra = None;
        if self.tuning.skip_pred_sad > 0.0 {
            self.neighbour_sads
                .reset(self.params.mb_cols, self.params.mb_rows);
        }
        self.base_qp = plan.quantizer as u8;
        self.qp = match plan.frame_type {
            FrameType::Key if !self.rate_control_enabled => nc_encoder::offset_key_quantizer(
                u32::from(self.base_qp),
                self.key_qp_offset
                    .unwrap_or(self.tuning.keyframe_qp_offset.round() as i32),
                0,
                QP_MAX,
            ) as u8,
            _ => self.base_qp,
        };
        self.mb_qp = self.qp;
        self.lambda_scale = plan.lambda_scale;
        let (pps_index, chroma_offset) = match &self.chroma_offsets {
            Some(offsets) => offsets.at(self.qp),
            None => (0, self.tuning.chroma_qp_offset()),
        };
        if chroma_offset != self.chroma_offset {
            self.quantizer_cache.fill(None);
            if let Some(light) = self.light.as_mut() {
                light.quantizer_cache.fill(None);
            }
        }
        self.chroma_offset = chroma_offset;
        let pps = pps_id(self.params.parameter_set_id, pps_index);
        (self.rd_lambda, self.satd_lambda) = self.weights_at(self.qp);
        self.quantizers = self.quantizers_at(self.qp);
        self.qp_tracker = QpTracker::new(self.qp);
        let mut next_references = self.references.clone();
        let refs = next_references.next(plan);
        self.active_references = refs.active_references;
        self.selected_ref = 0;
        self.next_references = Some(next_references);
        self.nal_ref_idc = refs.nal_ref_idc;
        let mut deblock = self.tuning.deblock_control(plan.frame_type, self.qp);
        if let Some(random) = self.random.as_mut() {
            self.cabac_init_idc = random.cabac_init_idc();
            deblock = random.deblock_control();
        }
        self.deblock = Deblocking::new(deblock, self.chroma_offset);
        let entropy = self.tuning.entropy();
        let header = match plan.frame_type {
            FrameType::Key => {
                self.write_parameter_sets(entropy);
                let header = idr_slice_header(
                    pps,
                    self.idr_pic_id,
                    &refs.marking,
                    self.qp,
                    deblock,
                    entropy,
                );
                self.slice = SliceKind::I;
                header
            }
            FrameType::Inter => {
                let init_idc = (entropy == Entropy::Cabac).then_some(self.cabac_init_idc);
                let header = p_slice_header(pps, &refs, self.qp, init_idc, deblock);
                self.slice = SliceKind::P;
                header
            }
        };
        let cabac_out = match entropy {
            Entropy::Cabac => header,
            Entropy::Cavlc => {
                self.cavlc = Some(CavlcEncoder::new(
                    header,
                    self.slice,
                    self.active_references,
                    (self.params.mb_count(), self.params.mb_cols),
                    std::mem::take(&mut self.cavlc_scratch),
                ));
                BitWriter::new()
            }
        };
        self.cabac = Some(CabacEncoder::new(
            cabac_out,
            self.slice,
            self.cabac_init_idc,
            self.qp,
        ));
        self.mbs.fill(None);
    }

    fn begin_superblock(&mut self, _x: usize, _y: usize) {}

    fn write_partition(&mut self, _node: &Block, _split: bool) {
        // Macroblocks have no partition syntax at this level.
    }

    fn encode_block(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Picture,
        reference: Option<&Picture>,
        recon: &mut Picture,
    ) {
        debug_assert_eq!(block.log2_size(), MB_LOG2);
        let sub_vectors = self.sub_vectors.take();
        let mb_qp = (i32::from(self.qp) + i32::from(decision.qp_offset)).clamp(0, QP_MAX as i32);
        self.use_qp(mb_qp as u8);
        self.selected_ref = decision.reference.single_index();
        self.code_macroblock(block, *decision, source, reference, recon, sub_vectors);
        // The split override belongs to this macroblock: one the engine
        // reports no sub-block motion for (a still block's zero vector)
        // must not inherit it.
        self.split_forced = false;
        self.selected_ref = 0;
        self.use_qp(self.qp);
    }

    // Intra prediction reads only the line above a macroblock, unfiltered
    // (§8.3.1.2): one row of lag keeps it so, with no line buffer.
    fn row_filter(&self) -> Option<RowFilter> {
        Some(RowFilter {
            lag: 1,
            reach_above: deblock::REACH_ABOVE,
        })
    }

    fn filter_superblock_row(&mut self, _: &Picture, recon: &mut Picture, row: usize) {
        let mbs = (&self.mbs[..], self.params.mb_cols);
        deblock_mb_row(&self.dsp, recon, mbs, row, &self.deblock);
    }

    fn end_frame(&mut self) -> Vec<u8> {
        let cabac = self.cabac.take().expect("end_frame without begin_frame");
        let slice_data = match self.cavlc.take() {
            Some(cavlc) => {
                let (data, scratch) = cavlc.finish();
                self.cavlc_scratch = scratch;
                data
            }
            None => cabac.finish(),
        };
        let nal_type = if self.slice == SliceKind::I {
            NAL_TYPE_IDR_SLICE
        } else {
            NAL_TYPE_NON_IDR_SLICE
        };
        let nal = (self.nal_ref_idc << NAL_REF_IDC_SHIFT) | nal_type;
        if let Some(sei) = self.recovery_point() {
            write_nal_unit(&[NAL_SEI], &sei, &mut self.access_unit);
        }
        write_nal_unit(&[nal], &slice_data, &mut self.access_unit);
        std::mem::take(&mut self.access_unit)
    }

    fn commit_frame(&mut self) {
        if let Some(next) = self.next_references.take() {
            self.references = next;
        }
        if self.slice == SliceKind::I {
            self.idr_pic_id ^= 1;
        }
    }
}

/// Writes the syntax of macroblock `(col, row)` as `coded` and records its
/// state for its neighbours and the loop filter.
fn write_coded(
    (cabac, dsp): (&mut CabacEncoder, &Dsp),
    slice: SliceKind,
    coded: &CodedMb<'_>,
    mbs: &mut [Option<MbInfo>],
    params: &StreamParams,
    (qp, mb_qp): (&mut QpTracker, u8),
    (col, row): (usize, usize),
) {
    let index = row * params.mb_cols + col;
    let nb = Neighbours::of(mbs, params.mb_cols, col, row);
    let info = cabac.write(|writer| {
        let info = write_macroblock(writer, dsp, slice, coded, &nb, qp, mb_qp);
        // end_of_slice_flag (§7.3.4): the single slice ends after the last
        // macroblock of the picture.
        writer.encode_terminate(index + 1 == params.mb_count());
        info
    });
    mbs[index] = Some(info);
}

/// [`write_coded`] for a CAVLC stream (`h264.cavlc`). Out of line, so the
/// CABAC path inlines as it did before CAVLC existed (+0.5% instructions
/// at the Default otherwise).
#[inline(never)]
fn write_coded_cavlc(
    cavlc: &mut CavlcEncoder,
    coded: &CodedMb<'_>,
    mbs: &mut [Option<MbInfo>],
    params: &StreamParams,
    qp: (&mut QpTracker, u8),
    (col, row): (usize, usize),
) {
    let index = row * params.mb_cols + col;
    let nb = Neighbours::of(mbs, params.mb_cols, col, row);
    let info = cavlc.write(coded, &nb, qp, index);
    mbs[index] = Some(info);
}

/// condTermFlagN of a `coded_block_flag` (§9.3.3.1.1.9) for a block in a
/// neighbouring macroblock `m`: unavailable counts as coded for an intra
/// current macroblock and uncoded for an inter one, skipped as uncoded,
/// otherwise the neighbour block's `flag`.
fn cond_term_flag(m: Option<&MbInfo>, current_intra: bool, flag: impl Fn(&MbInfo) -> bool) -> bool {
    match m {
        None => current_intra,
        Some(m) => !m.is_skip() && flag(m),
    }
}

/// The 8x8 quadrants (raster) of partition `part` of `partition`.
fn partition_quadrants(partition: MbPartition, part: usize) -> impl Iterator<Item = usize> + Clone {
    let (x8, y8, w8, h8) = partition.rect(part);
    (y8..y8 + h8).flat_map(move |qy| (x8..x8 + w8).map(move |qx| qy * 2 + qx))
}

/// The squared error of `recon` against `source` over the macroblock at
/// `(x, y)`, luma and both 4:2:0 chroma blocks.
fn macroblock_sse(dsp: &Dsp, source: &Picture, recon: &Picture, (x, y): (usize, usize)) -> f32 {
    let chroma = |plane| {
        nc_encoder::block_sse(dsp, (source, recon), plane, (x / 2, y / 2, MB_SIZE / 2)) as f32
    };
    luma_sse(dsp, source, recon, (x, y)) + chroma(PlaneIndex::U) + chroma(PlaneIndex::V)
}

/// The residual kind of a coded inter macroblock. Coded inter luma always
/// uses the 8x8 transform: on the quick clips choosing per macroblock by 4x4-
/// vs 8x8-Hadamard SATD gave -8.0% BD-rate against openh264-baseline and
/// always-8x8 -8.1% (always-4x4 +1.6%), so the two SATDs (about 5M
/// instructions per 720p frame) buy nothing. Proven-zero luma is coded empty
/// (the 4x4 kind, no levels).
fn inter_residual_kind(zero: ResidualSkip) -> ResidualKind {
    if zero.luma {
        ResidualKind::Inter
    } else {
        ResidualKind::Inter8x8
    }
}

impl H264Params {
    /// Whether `other` builds the same [`MbQuantizers`] as `self`.
    fn same_quantizers(&self, other: &Self) -> bool {
        // The values come from the same overrides: equal exactly, or changed.
        let same = |a: f32, b: f32| a.to_bits() == b.to_bits();
        self.elimination() == other.elimination()
            && same(self.inter_rounding_divisor, other.inter_rounding_divisor)
            && same(self.inter_zero_luma_scale, other.inter_zero_luma_scale)
            && same(self.inter_zero_chroma_scale, other.inter_zero_chroma_scale)
    }

    /// The sparse-residual elimination thresholds, as whole cost units.
    fn elimination(&self) -> Elimination {
        let units = |v: f32| v.round() as u32;
        Elimination {
            luma_8x8: units(self.eliminate_luma_8x8),
            luma_mb: units(self.eliminate_luma_mb),
            chroma_ac: units(self.eliminate_chroma_ac),
        }
    }
}

/// QP changes only at frame boundaries. Keep the old operation order so
/// caching removes repeated exponentials and square roots without new weights.
/// Two legal TRAIN cost points: P -0.39%, GOP300 -0.38% instructions, exact bytes.
fn frame_weights(qp: u8) -> (f32, f32) {
    let lambda = LAMBDA_SCALE * 2f32.powf((f32::from(qp) - 12.0) / 3.0);
    (lambda, lambda.sqrt())
}

#[cfg(test)]
mod weight_tests {
    use super::*;
    use nc_encoder::{Codec, FrameRate, ParamOverrides};

    #[test]
    fn light_macroblocks_take_only_their_per_macroblock_settings() {
        let specs: Vec<&str> = H264Params::SPECS.iter().map(|spec| spec.name).collect();
        for name in H264Params::MACROBLOCK_SETTINGS {
            assert!(specs.contains(name), "{name} is not an H.264 parameter");
        }
        let regular = H264Params::from_overrides(&ParamOverrides::default());
        let mut light = ParamOverrides::default();
        light.set("h264.static_skip_luma_scale", 3.0);
        light.set("h264.keyframe_qp_offset", 9.0);
        let mixed = regular.with_macroblock_settings(&H264Params::from_overrides(&light));
        assert_eq!(mixed.static_skip_luma_scale, 3.0);
        // A per-frame setting keeps the frame's value.
        assert_eq!(mixed.keyframe_qp_offset, regular.keyframe_qp_offset);
    }

    #[test]
    fn without_the_stream_trellis_only_key_frame_intra_blocks_are_trellised() {
        let mut overrides = ParamOverrides::default();
        overrides.set("quant.trellis", 0.0);
        overrides.set("quant.trellis_key", 1.0);
        overrides.set("h264.trellis_i8x8", 1.0);
        let tuning = H264Params::from_overrides(&overrides);
        let trellis = H264Trellis::from_params(&QuantParams::from_overrides(&overrides))
            .expect("quant.trellis_key keeps the key frames' trellis");
        assert!(trellis.covers(ResidualKind::Intra8x8, SliceKind::I, &tuning));
        assert!(!trellis.covers(ResidualKind::Intra8x8, SliceKind::P, &tuning));
        assert!(!trellis.covers(ResidualKind::Inter, SliceKind::P, &tuning));
        // Not without its own switch, and not with the key trellis off.
        let plain = H264Params::from_overrides(&ParamOverrides::default());
        assert!(!trellis.covers(ResidualKind::Intra8x8, SliceKind::I, &plain));
        overrides.set("quant.trellis_key", 0.0);
        assert!(H264Trellis::from_params(&QuantParams::from_overrides(&overrides)).is_none());
    }

    #[test]
    fn the_beta_offset_applies_from_its_qp() {
        let mut params = ParamOverrides::default();
        params.set("h264.deblock_beta_offset", 2.0);
        params.set("h264.deblock_beta_offset_qp_from", 36.0);
        let tuning = H264Params::from_overrides(&params);
        assert_eq!(
            tuning
                .deblock_control(FrameType::Inter, 35)
                .beta_offset_div2,
            0
        );
        assert_eq!(
            tuning
                .deblock_control(FrameType::Inter, 36)
                .beta_offset_div2,
            2
        );
        assert_eq!(
            tuning.deblock_control(FrameType::Key, 40).beta_offset_div2,
            2
        );
        params.set("h264.deblock_beta_offset_qp_from", 0.0);
        let everywhere = H264Params::from_overrides(&params);
        assert_eq!(
            everywhere
                .deblock_control(FrameType::Inter, 20)
                .beta_offset_div2,
            2
        );
    }

    #[test]
    fn frame_cache_retains_old_bits_across_key_inter_transitions_and_clipping() {
        for qp in 0..=QP_MAX as u8 {
            for offset in [0.0, 6.0, 12.0] {
                let mut params = ParamOverrides::default();
                params.set("h264.keyframe_qp_offset", offset);
                let config = EncoderConfig {
                    codec: Codec::H264,
                    width: 16,
                    height: 16,
                    frame_rate: FrameRate { num: 30, den: 1 },
                    quantizer: u32::from(qp),
                    intra_period: 300,
                    block_log2: MB_LOG2,
                    key_qp_offset: None,
                    temporal_layers: 1,
                    signal: nc_encoder::StreamSignal::default(),
                    params,
                };
                let mut backend = H264Backend::new(&config).unwrap();
                for (index, frame_type) in [FrameType::Key, FrameType::Inter, FrameType::Key]
                    .into_iter()
                    .enumerate()
                {
                    backend.begin_frame(&FramePlan {
                        index: index as u64,
                        frame_type,
                        quantizer: u32::from(qp),
                        references: nc_encoder::FrameReferences::FLAT,
                        lambda_scale: 1.0,
                        block_qp: false,
                    });
                    let expected_qp = if frame_type == FrameType::Key {
                        qp.saturating_sub(offset as u8)
                    } else {
                        qp
                    };
                    let expected = LAMBDA_SCALE * 2f32.powf((f32::from(expected_qp) - 12.0) / 3.0);
                    assert_eq!(backend.lambda().to_bits(), expected.to_bits());
                    assert_eq!(backend.satd_lambda.to_bits(), expected.sqrt().to_bits());
                }
            }
        }
    }
}
