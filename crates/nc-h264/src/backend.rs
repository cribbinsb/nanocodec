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

use crate::cabac::{BinCosts, BinSink, CabacEncoder, SliceKind};
use crate::cavlc::{CavlcEncoder, CavlcScratch};
use crate::chroma_offsets::{ChromaOffsets, pps_id};
use crate::deblock::{DeblockControl, Deblocking};
use crate::intra4x4::Intra4x4Result;
use crate::intra8x8::Intra8x8Result;
use crate::mbinfo::{MbInfo, MbPartition, Neighbours};
use crate::mbqp::QpTracker;
use crate::mc::McKernels;
use crate::partition::Motion;
use crate::references::ReferenceTracker;
use crate::skip_pred::NeighbourSads;
use crate::syntax::{CodedMb, write_macroblock};
use core::cell::Cell;
use nc_common::{BitWriter, Picture, Source};
use nc_dsp::Dsp;
use nc_encoder::chroma_policy::ChromaPolicy;
use residual::H264Trellis;
use stress::RandomSyntax;

use nc_common::nal::{SEI_RECOVERY_POINT, sei_payload_bytes, sei_rbsp, write_nal_unit};
use nc_encoder::{
    Block, BlockDecision, ChromaRamp, FrameType, Mv, ParamOverrides, PredictionMode, RefreshWindow,
};

use crate::macroblock::{
    Elimination, IntraModes, MbQuantizers, Prediction, Residual, ResidualSkip,
};
use crate::params::{
    Entropy, MAX_FRAME_NUM, StreamParams, picture_parameter_set, sequence_parameter_set,
};

mod codec_backend;
mod final_cost;
mod inter;
mod intra;
mod residual;
mod stress;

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
    /// Nothing reads the reconstruction of the macroblock being coded if it
    /// is inter ([`CodecBackend::set_block_reconstruction_unread`]): it is
    /// left out.
    reconstruction_unread: bool,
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

impl H264Backend {
    fn mb_index(block: &Block) -> (usize, usize) {
        (block.x / MB_SIZE, block.y / MB_SIZE)
    }

    /// How macroblock `block` is predicted (into `pred`) for the engine's
    /// `decision`, which residual parts may be skipped, and for inter the
    /// partitioning that competed with the chosen one ([`Self::choose_inter`]);
    /// pictures and `sub_vectors` as in [`Self::code_macroblock`].
    fn choose_macroblock(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        (source, reference, recon): (&Source<'_>, Option<&Picture>, &mut Picture),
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
            .with_static_skip_scales(
                tuning.static_skip_luma_scale,
                tuning.static_skip_chroma_scale,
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

/// H.264's values for shared engine parameters ([`nc_encoder::CodecBackend::DEFAULT_PARAMS`]), each with
/// its measured reason. Kept in this file, where the preset tools read them.
const DEFAULT_PARAMS: &[(&str, f32)] = &[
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
    // Each 32x32 quadrant left with SAD >= 4 per pixel after the full-pel
    // window searches its own vector at half resolution (nc_analysis
    // `motion/quadrant.rs`: one centre per SB missed movers over part of it,
    // mostly vertical; docs/handoff/hierarchical-p.md "Quadrant search").
    // Local screens (draw 2026-12-02, 62 clips): medium dJ -0.83 % dCPU
    // +1.60 % score -0.48 [-0.72, -0.24], slower dJ -0.49 % dCPU +1.45 %
    // score -0.47 [-0.67, -0.26], both IMPROVE. Fast, Faster and Veryfast
    // pin it off (Veryfast's screen was stopped unfinished).
    ("analysis.quadrant_min_sad_per_pixel", 4.0),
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
    // Disposable frames (the top layer) run two of Fast's cheap settings
    // (2026-12-02): half-sample vectors and a wider luma zero bound. Adopted
    // with all four of the Fast rungs' cuts on shipped adaptive layering
    // (draw 2026-12-02, 62 clips: dJ -0.10 %, dCPU -0.47 %, score -0.20
    // [-0.40, -0.01]), where disposable frames are rare. Under real two-layer
    // coding (`layers.count=2 layers.adaptive=0` on both sides) the narrow
    // window (half-width 1) and the intra gate at 1024 lost, so disposable
    // frames keep the base window (4) and gate (16): nceval.quick --local
    // forced-layer screen, 62 clips, IMPROVES THE FRONT, dJ -0.38 %, dCPU
    // +1.00 %, score -0.16 [-0.29, -0.04]; shipped adaptive medium, 62 clips, not
    // worse: dJ -0.21 %, dCPU +0.56 %, score -0.09 [-0.26, +0.08].
    // The gate tests the post-search inter residual (variance plus DC error
    // per luma sample, an absolute threshold), not whether intra would win:
    // DC intra beats a failed motion search on flat blocks whose residual is
    // far below 1024 (veryfast, vc1k fast-motion clip: 0.23 % of disposable
    // macroblocks intra at 1024, 10.85 % at 16; their source variance median
    // 10 per sample). Fast loop, forced layers: reverting the half-sample cut
    // changed nothing (identical streams) and the zero bound lost (+1.05). Slow and Slower did not improve
    // with the cuts (16 clips: Slow score +0.11, Slower +0.23): they pin the
    // base values.
    ("decision.nonbase_disposable_only", 1.0),
    ("nonbase.decision.subpel_half_only", 1.0),
    ("nonbase.h264.inter_zero_luma_scale", 3.0),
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

impl H264Params {
    /// Whether `other` builds the same [`MbQuantizers`] as `self`.
    fn same_quantizers(&self, other: &Self) -> bool {
        // The values come from the same overrides: equal exactly, or changed.
        let same = |a: f32, b: f32| a.to_bits() == b.to_bits();
        self.elimination() == other.elimination()
            && same(self.inter_rounding_divisor, other.inter_rounding_divisor)
            && same(self.inter_zero_luma_scale, other.inter_zero_luma_scale)
            && same(self.inter_zero_chroma_scale, other.inter_zero_chroma_scale)
            && same(self.static_skip_luma_scale, other.static_skip_luma_scale)
            && same(
                self.static_skip_chroma_scale,
                other.static_skip_chroma_scale,
            )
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
    use crate::macroblock::ResidualKind;
    use nc_encoder::{
        Codec, CodecBackend, EncoderConfig, FramePlan, FrameRate, ParamOverrides, QuantParams,
    };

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
