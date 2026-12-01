//! AV2 on the shared engine: the engine plans frames, partitions and block
//! modes and owns rate control and references; this backend writes AVM v1.0.0
//! syntax through [`BlockCoder`] and packages each picture.
use crate::block_coder::{
    self, BlockCoder, CdefMode, CflSearch, CoderOptions, EstimateModels, FilterSearch,
    FinishedTile, InterTxSearch, IntraSearch, LumaCandidates, PlaneRounding, SplitPolicy,
    TrialDistortion,
};
use crate::ccso::{CcsoParams, CcsoSource};
use crate::cdef::{self, CdefParams};
use crate::cdf_models::TileCdfs;
use crate::chroma_weight::ChromaWeight;
use crate::coeff::LevelCoding;
use crate::coeff_trim::TrimOptions;
use crate::deblock::DeblockParams;
use crate::frame_header::{InterHeader, KeyframeHeader, REFERENCE_SLOTS, REFRESH_ALL};
use crate::interp_filter::FrameFilter;
use crate::mv_refs::{self, InterMode, ListConfig};
use crate::physical_slots::PhysicalSlots;
use crate::pre_tx_skip::PreTxSkip;
use crate::prediction::InterpFilter;
use crate::sequence::{Layering, SequenceHeader, TcqFrames};
use crate::transform::{self, PlaneQindex, QuantDeltas};
use crate::tx_size::{MAX_CODED_LOG2, TxSize};
use crate::tx_type::{TxSetMode, TxType};
use crate::{motion, packet};
use nc_common::Picture;
use nc_encoder::{
    Block, BlockDecision, Codec, CodecBackend, ConfigError, EncoderConfig, FilterEffort, FlatGate,
    FramePlan, FrameReferences, FrameType, IntraModeSet, Mv, PredictionMode, QuantParams,
    ReferenceChoice, StaticSkipTest, copy_zero_vector_prediction,
};
use std::rc::Rc;

nc_encoder::param_group! {
    struct ToolParams ("av2") {
        cdf_adaptation: 1.0, [0.0, 1.0], "update CDFs within each tile (1) or code with fixed defaults (0)",
        tx_split: 1.0, [0.0, 2.0], "lossy luma transforms: one per block (0), one or a 4-way split by rate-distortion (1), always split (2)",
        p_tx_split: 1.0, [0.0, 2.0], "as av2.tx_split, for the blocks of P frames. AV1 Default codes one luma layout per inter block, but AV2 needs the split: 0 (with av2.p_intra_chroma_candidates=1) saves 8.2% of P instructions at CBR 600 yet J_real proxy-6 is WORSE (quality full +3.7% / low +2.1%; crowd, pan and static class guards)",
        p_intra_tx_split: 0.0, [0.0, 2.0], "as av2.p_tx_split, for the intra blocks of P frames only; default 0 (one layout, as AV1's P-frame intra) with p_intra_type_retry 0 and p_intra_chroma_candidates 1: P instructions -3.8% at CBR 600, J_real proxy-6 vs (1, 1, 7) -2.3% with the x86 dCPU (quality full +0.0% / low -0.1%, no guards); Jetson -5.5%",
        p_intra_type_retry: 0.0, [0.0, 1.0], "intra blocks of P frames retry their winning coding with ADST_ADST where the transform set allows it (1), or keep DCT (0, as AV1's P-frame intra)",
        estimate_adaptation: 0.0, [0.0, 1.0], "rate estimates in RD trials adapt a scratch copy of the tile's CDFs symbol by symbol (1) or price with the live CDFs frozen for the trial (0, default): P instructions -3.4% x86 / Jetson -1.4% at CBR 600; J_real proxy-6 vs 1 -1.0% (quality full +0.2% / low +0.3%, weighted dCPU -2.1%), no guards",
        coeff_rate_model: 1.0, [0.0, 1.0], "with frozen estimates (estimate_adaptation 0), RD trials price coefficient levels with a linear model fitted to the exact walk (counts of zero / one / two / larger levels per frequency region, low-range increments, signs and remainders; coeff::rate_model) instead of walking their contexts (1), or walk (0); the final write always walks. Default 1 (2026-11-18): c8a fixed-QP lens 332.9 -> 358.5 fps at W +0.3 / J +0.3, CBR x86 instructions -4.9 %, pool L3 J -2.33 % [-2.70, -1.96] BETTER at k 0.6, final-check quality +0.11 % [-0.07, +0.27]; Slow pins 0 (no time saved under TCQ)",
        lambda_per_step_squared: 0.135, [0.01, 4.0], "Lagrange multiplier per squared quantizer step (SSE per bit)",
        deblock: 1.0, [0.0, 1.0], "apply the deblocking filter with AVM's qindex-derived strength (1) or leave it off (0)",
        deblock_delta: 0.0, [-2.0, 1.0], "with av2.deblock, the qindex offset of every filtered channel's thresholds in DF_DELTA_SCALE (8) units, rounded (the frame header's two-bit deltas, AV2 setup_loopfilter): higher filters more edges and corrects them more",
        deblock_chroma: 1.0, [0.0, 1.0], "with av2.deblock, also deblock the chroma planes (1) or luma only (0; apply_deblocking_filter_u/v off). AV2 Fast takes 0: the chroma channels' edge walk and filters are 2.8% of its x86 instructions (bodycam / lowlight / crowd 720p CBR 600) and 2.7% of its Jetson time, for PSNR-YUV +2.0% but VMAF v1 -1.4%, MS-SSIM 0.0% (pool L2); J_real k 0.6 L2+L3 -1.14% BETTER, no guard",
        cfl: 0.0, [0.0, 2.0], "chroma from luma (enable_cfl_intra, 2x2 mean downsampling): 0 off; 1 intra blocks search signalled slopes (up to 8/8 per plane, by prediction error through the shared CfL kernels) and keep CfL where a full chroma coding beats the chosen chroma mode by rate and distortion; 2 also tries implicit CfL (slopes fitted to the edges). Any value above 0 codes a CfL flag in every intra block (crate::cfl)",
        cfl_trial_gate: 0.0, [0.0, 4.0], "with av2.cfl, a chroma block codes its chroma-from-luma trial only where the prediction improves on the flat edge DC by more than this many times λ x its bits (AV1 keyframe_cfl's rule at 1); 0 codes a trial wherever a candidate exists",
        ccso: 0.0, [0.0, 1.0], "the sequence enables CCSO, the cross-component sample offset filter after CDEF (enable_ccso): 1 lets lossy frames filter each plane by offsets looked up from the deblocked luma around each sample, chosen from class statistics (crate::ccso_search); 0 off. Default 0: proxy-4 (60 f) J_real +0.5% (PSNR-YUV -0.2%, VMAF v1 +0.5%, MS-SSIM +1.0%); the AVM oracle puts CCSO at -0.6% PSNR-Y BD (docs/handoff/av2.md, \"In-loop luma filters\")",
        cdef: 2.0, [0.0, 2.0], "CDEF: off (0), one strength set probed per plane type among off, the quantiser model's and a short shared ladder on sampled rows (1), or a strength search with up to cdef_max_sets sets chosen per 64x64 block (2)",
        cdef_check_row_period: 4.0, [1.0, 16.0], "the CDEF probe (cdef=1) measures its candidates on every n-th row of 8x8 units: higher checks faster on a smaller sample; rounded. AV2 Fast takes 16: x86 instructions -1.0% at 8 and -1.4% at 16 (bodycam / lowlight / crowd 720p CBR 600; crowd and bodycam streams identical, the check reaches the same verdicts), Jetson time -1.6%; pool L2 quality 0.0%, J_real k 0.6 L2+L3 -0.95% BETTER, no guard",
        cdef_max_sets: 4.0, [1.0, 8.0], "most CDEF strength sets a searched frame may code (cdef=2); more sets cost index bits per 64x64 block; rounded",
        cdef_search_row_period: 8.0, [1.0, 8.0], "CDEF search measures candidates on every n-th row of 8x8 units (cdef=2): higher searches faster on a smaller sample; rounded. Proxy-4 vs single-set: 4 -4.00%/-1.48%, 8 -4.36%/-1.75% PSNR-YUV/VMAF BD at +5.5%/+3.7% instructions",
        key_rounding_q7: 56.0, [16.0, 64.0], "key-frame coefficient rounding offset in 1/128 step (64 rounds to nearest; lower is an encoder-side deadzone). 56 (from 48) with the key-frame bundle of DEFAULT_PARAMS (2026-12-01, docs/handoff/key-frame-size.md \"AV2 and VVC keys\"): alone -0.3% key bits at equal J",
        inter_rounding_q7: 32.0, [16.0, 64.0], "P-frame coefficient rounding offset in 1/128 step (64 rounds to nearest; lower is an encoder-side deadzone)",
        inter_chroma_rounding_delta_q7: 0.0, [-32.0, 32.0], "added to av2.inter_rounding_q7 for the chroma transforms of P frames only (1/128 step; positive narrows chroma's deadzone without moving luma's)",
        dc_rounding_delta_q7: 0.0, [-32.0, 32.0], "added to the frame's rounding offset for each transform's DC coefficient (1/128 step; positive narrows the DC deadzone)",
        coeff_trim: 3.0, [0.0, 3.0], "drop trailing +-1 coefficient levels whose estimated rate outweighs their distortion: never (0), in every frame (1), in key frames only (2), in P frames only (3, default). J_real proxy-6 vs 0: P frames -2.7% (BETTER; VMAF v1 -0.9%, worst clip +1.7%); every frame -3.4% but VMAF v1 +9.3% on crowd_pp22 (trimming the key frame costs VMAF across the GOP); key frames plus P chroma, proxy-4: +1.1%; rounded",
        coeff_trim_rate_scale: 1.0, [0.25, 4.0], "scale of the static rate estimate that luma coefficient trimming weighs against distortion (higher trims more)",
        coeff_trim_chroma_rate_scale: 1.0, [0.0, 4.0], "as coeff_trim_rate_scale for chroma transforms (0 never trims chroma)",
        large_tx_rounding_delta_q7: 0.0, [-32.0, 32.0], "added to the frame's AC rounding offset for 16x16 and larger transforms (1/128 step; negative widens their deadzone)",
        interp_filter: 1.0, [0.0, 3.0], "frame inter prediction filter when av2.interp_switchable is 0: BILINEAR (0), EIGHTTAP_REGULAR (1, default), EIGHTTAP_SMOOTH (2) or MULTITAP_SHARP (3); 720p proxy-4: regular -2.30% PSNR / -6.96% VMAF BD vs bilinear (360p is mixed, +-0.15 dB); rounded",
        interp_switchable: 0.0, [0.0, 3.0], "per-block switchable interpolation filters in P frames: off (0, the frame filter av2.interp_filter), each block picks regular or smooth (1), regular, smooth or sharp (2), or regular or sharp (3) by luma prediction error plus filter bits; rounded. J_real proxy-4 vs off (max_gain 0.05): 1 +0.8% (PSNR -2.8% but VMAF NEG +3.6%, worst-NEG guard +5.9: smooth blurs), 2 +0.9% (guard), 3 +0.4% (quality -0.1%, P-frame CPU +0.9%); with decision.psy_strength 0.25 (which the search shares) vs switchable off: 1 +0.8%, 2 +0.3% (quality -0.75%, CPU +2.1%), no guard",
        intra_delta_search: 2.0, [0.0, 2.0], "angle deltas of the best-ranked intra direction: none (0), +-2 then the better side's +-1/+-3 (1), all six (2)",
        intra_chroma_candidates: 7.0, [1.0, 13.0], "leading entries of each block's chroma mode list ranked by SATD (13: all; 7: the single-symbol indices); key-frame guard (key/P <= 10x), with av2.key_plan_chroma=0 and av2.intra_layouts_per_candidate=0: crowd_mot17_09 720p q180 key 2310M -> 1917M, P 202.8M -> 198.0M (key/P 11.4x -> 9.7x); J_real proxy-4 vs the old defaults -2.1% (quality full -0.0%, low -0.1%, dCPU -3.4%, no guard)",
        intra_layouts_per_candidate: 0.0, [0.0, 1.0], "every intra RD candidate tries both luma transform layouts (1), or later candidates reuse the first one's winner (0); default 0 since the key-frame guard (see av2.intra_chroma_candidates)",
        intra_zero_exit: 0.0, [0.0, 1.0], "stop the intra RD trials at the first coding without residual (1) or try every candidate and layout (0)",
        key_plan_chroma: 0.0, [0.0, 1.0], "key-frame partition planning costs chroma too (1) or luma only (0); default 0 since the key-frame guard (see av2.intra_chroma_candidates)",
        intra_modes: 3.0, [0.0, 4.0], "key-frame intra luma candidates: the engine's shared set (0 DC only, 1 smooth/Paeth, 2 adds vertical/horizontal, 4 its core set: DC, smooth, vertical, horizontal) plus the neighbours' modes, or (3) every nominal direction and the best one's angle deltas",
        p_intra_modes: 0.0, [0.0, 4.0], "as av2.intra_modes, for intra blocks of P frames; default 0 (DC only, as AV1 P frames): over the one-candidate, 7-chroma P search, P frames 167.6M -> 160.1M (-4.4%, crowd_mot17_09 720p q180), J_real proxy-4 vs 3: -2.7% (quality full -0.1%, low -0.2%, dCPU -4.2%, no guard)",
        p_intra_rd_candidates: 1.0, [1.0, 4.0], "as av2.intra_rd_candidates, for intra blocks of P frames; default 1 with p_intra_chroma_candidates=7 (vs 2 and 13): crowd_mot17_09 720p q180 P 177.8M -> 168.8M (-5.0%), J_real proxy-6 clips -2.5% (quality +0.3%, dCPU -4.7%, no guard); also dropping p_intra_modes to 1 (-8.4%) trips the worst-frame guard (bodycam worst-1% VMAF NEG +19.8%)",
        p_intra_delta_search: 2.0, [0.0, 2.0], "as av2.intra_delta_search, for intra blocks of P frames",
        p_intra_chroma_candidates: 1.0, [1.0, 13.0], "as av2.intra_chroma_candidates, for intra blocks of P frames; default 1 since the cheap P-intra path (see p_intra_tx_split); 7 before",
        inter_split_min_nonzero: 4.0, [0.0, 16.0], "inter blocks try the split luma layout only when the unsplit luma coding has at least this many nonzero levels (0: always); J_real proxy-4 vs 0: -7.4% (quality +0.3%, dCPU -12.8%)",
        // The engine's shared recipe for cheap intra (AV1's
        // `av1.keyframe_flat_gate`): blocks DC already predicts well skip
        // the luma ranking.
        intra_flat_gate: 0.0, [0.0, 4096.0], "key-frame intra blocks whose DC prediction leaves less luma residual energy per sample than this keep DC luma without ranking other modes (nc_encoder::FlatGate); 0 off: higher is faster",
        intra_flat_gate_size_scale: 1.0, [1.0, 16.0], "av2.intra_flat_gate's multiplier per doubling of the block side above 8x8: higher ranks large blocks less",
        intra_rd_candidates: 2.0, [1.0, 4.0], "key-frame intra luma modes (best by prediction SATD plus mode bits, each with its best chroma mode) given full transform rate-distortion",
        keyframe_step_permille: 240.0, [100.0, 1000.0], "fixed-QP key-frame quantizer step relative to the inter step, in 1/1000 (as av1.keyframe_step_permille); rate control picks key quantizers itself",
        intra_tx_types: 1.0, [0.0, 1.0], "intra luma transform types: DCT only (0), or DCT or ADST_ADST for TX4..TX16 (1: reduced_tx_set_used 1; the winning mode and layout is recoded with ADST_ADST and kept if cheaper by rate and distortion)",
        chroma_delta_q: -16.0, [-64.0, 63.0], "chroma qindex offset (u_ac_delta_q, shared by V and DC): negative codes chroma finer. AV2's step doubles every 24 qindex, so AV1's chroma_delta_q -32 is about -16 here at qindex 100 and -21 at 255. Default -16 (as AV1's -32), noise-attenuated by chroma_noise_scale: J_real TRAIN vs 0 -0.4% (PSNR-YUV -2.7%, NEG +1.0%, MS-SSIM +0.9%; full -0.2% / low -0.5%), no guards, periodic-key pulse -0.09 dB",
        chroma_delta_q_coarse: 0.0, [-32.0, 0.0], "extra chroma qindex offset reached at av2.chroma_delta_q_coarse_end, ramped linearly from zero at av2.chroma_delta_q_coarse_start (0 off): coarse frames (crowd, pan, static at low rates, qindex 140-205) take finer chroma, fine-q frames (bodycam_airport at qindex 85-120) keep av2.chroma_delta_q, where a uniformly finer offset (-28) cost MS-SSIM +7..+16%. The AV2 Default takes -12 (J_real k 0.1 vs 0: TRAIN -1.2%, w1% Y guard +2.08; VAL -1.2% BETTER; x86 instructions -0.2%)",
        chroma_delta_q_coarse_start: 120.0, [0.0, 255.0], "frame qindex at which av2.chroma_delta_q_coarse starts to apply",
        chroma_delta_q_coarse_end: 180.0, [1.0, 255.0], "frame qindex from which the whole av2.chroma_delta_q_coarse applies",
        chroma_delta_gap_slope: 2.0, [0.0, 4.0], "chroma qindex offset change per dB that the previous frame's chroma was cleaner than its luma beyond av2.chroma_delta_gap_pivot (finer chroma above it, coarser below; at most 16 either way; 0 off). J_real TRAIN (k 0.1): 1 vs 0 -0.3% BETTER (PSNR-YUV -0.7%, NEG -0.1%, MS-SSIM -0.2%; pan -1.2%), 2 vs 1 -0.4% BETTER (full -0.4% / low -0.3%; PSNR-YUV -0.8%, NEG -0.2%, MS-SSIM -0.2%; pan -1.2%, static -1.0%, texture +0.4%), no guard, periodic-key pulse +0.05 / -0.07 dB; no extra work (the ratio is already measured for chroma_weight_adapt)",
        chroma_delta_gap_pivot: 10.0, [0.0, 30.0], "luma-chroma PSNR gap (dB) at which av2.chroma_delta_gap_slope leaves the chroma offset unchanged",
        chroma_noise_scale: 2.0, [0.0, 32.0], "attenuate chroma_delta_q linearly to zero at this analyzed noise sigma (as AV1's former av1.chroma_noise_scale): 0 disables adaptation; fractional values allowed",
        dc_delta_q: 0.0, [-64.0, 63.0], "DC quantizer offset of every plane below its AC qindex (y_dc_delta_q; u_dc_delta_q is the chroma AC offset plus this): negative codes the DC coefficient finer, as AV1's DC table does (its DC step is 0.83x the AC step at qindex 100 and 0.61x at 200, about -6 and -17 in AV2 units). Default 0: -16 on every frame is J_real proxy-6 +0.5% (pan -0.5%, static -0.6%, but bodycam +3.0% / +3.2%, a class guard)",
        key_dc_delta_q: -8.0, [-64.0, 63.0], "av2.dc_delta_q for key frames. -8 since the 2026-12-01 key-frame bundle (alone -0.4% key bits at equal J; with the bundle J -0.17% on the 60-clip screen). Earlier -16 (vs 0): J_real TRAIN -0.6% BETTER (full -0.5% / low -0.7%; PSNR-YUV -0.8%, NEG -0.5%, MS-SSIM -0.2%, worst-1% NEG -1.1%; every class better), periodic-key pulse +0.05 dB, first key +0.04 dB",
        inter_tx_types: 0.0, [0.0, 2.0], "P-frame inter luma transform types: DCT only (0, default); DCT or IDTX (1: reduced_tx_set_used as for intra_tx_types, each transform of the winning layout retried with IDTX); or the full sets (2: reduced_tx_set_used 0, retried with ADST_ADST, ADST_DCT and DCT_ADST; P-frame intra blocks are then DCT only); kept per transform when cheaper by rate and distortion. J_real proxy-6, 2 vs 0: -0.7% (every clip better on J; VMAF v1 worst +0.8%) at +7.5% P-frame instructions, a net loss once CPU is weighed (J_real with dCPU about +3.8%), so off until cheaper; 1 vs 0, proxy-4: +0.3% (static VMAF v1 +4.9%); rounded",
        inter_tx_min_nonzero: 2.0, [1.0, 16.0], "inter transforms whose DCT coding has fewer nonzero levels skip the type search (inter_tx_types 1 and 2); rounded",
        pre_tx_skip: 0.0, [0.0, 1.0], "inter luma pre-transform skip (SVT light-PD1, as av1.pre_tx_skip with av1.pre_tx_skip_model=1): a block whose score reaches pre_tx_skip_score codes no luma residual and skips its luma transform trials",
        pre_tx_skip_energy: 15.0, [0.0, 100.0], "pre-transform low-energy gate: 100*SSE < energy*area*qindex (AV2 qindex); higher skips more",
        pre_tx_skip_score: 70.0, [0.0, 250.0], "pre-transform skip score threshold (low energy 50, both neighbours skipped +20, residual quantizes to zero +150, minus the low-quantizer protection); lower skips more",
        pre_tx_texture_scale: 8.0, [1.0, 16.0], "pre-transform zero-residual test: AC energy allowance in squared zero limits; higher skips more texture",
        pre_tx_luma_dominant: 1.0, [0.0, 1.0], "pre-transform low-quantizer protection: 1 treats every input as luma-dominant (stronger), 0 uses SVT's nondominant penalties",
        skip_estimate: 4.0, [0.0, 80.0], "inter blocks whose prediction error (all planes) is below this many lambda per 256 luma samples are coded as skipped without any residual trial or rate estimate; 0 off. Jetson (crowd q181 60 f) -2.3% at 4; J_real vs 0 (proxy-6, dCPU = x86 P instructions): 4 (default) -2.4% (-1.3% with the 2:1 Jetson:x86 dCPU of -3.3%) (quality full +0.5% / low +0.8%, bodycam +1.7% / +2.5%; P instructions -5.2%), no guards, periodic-key pulse +0.07 dB; 10 -2.6% but WORSE (bodycam quality +9.7% / +11.9% trips the class guards; P instructions -10.6%); 2: P instructions -2.4%",
        chroma_distortion_weight: 1.0, [0.25, 16.0], "weight of chroma squared error against luma in inter block decisions (skip, layouts) and the chroma trellis λ: higher keeps more chroma residual",
        chroma_rd_by_step: 1.0, [0.0, 1.0], "chroma squared error in inter block decisions and chroma trimming is weighted by the squared luma/chroma step ratio, as the chroma trellis λ is (1, default), or by chroma_distortion_weight alone (0). J_real proxy-6 vs 0: -1.6% (PSNR-YUV -5.5%, NEG +0.6%, MS-SSIM +0.1%; every clip better on J), no guard, periodic-key pulse +0.01 dB; callgrind (crowd_mot17_09 720p CBR 600, 11 f) -0.5%",
        chroma_weight_adapt: 0.67, [0.0, 4.0], "chroma error weight from the previous frame's MSE_Y / MSE_C times this gain (clamped 0.25..16) in place of the step-derived one (0 off); 0.67 is PSNR-YUV's marginal chroma value. Default 0.67 vs 0: J_real TRAIN -0.4% BETTER (full -0.4% / low -0.5%; PSNR-YUV -2.2%, NEG +0.7%, MS-SSIM +0.4%), no guard, periodic-key pulse -0.07 dB; callgrind +0.2%",
        // 1.5625 = 1.25^2, the shared zero-bound rule (2026-12-01: 1.25x the exact bound at the
        // fast rungs, its square for energy forms; here at every rung, as each screened rung
        // passed). nceval.quick 2026-12-01 vs 4, both chips, 60 clips each: faster score -0.37
        // (UB -0.24), medium -0.21 (UB -0.07), slower -0.38 (UB -0.24); dJ -0.50..-0.53 %,
        // CPU +0.6..+3.2 %.
        zero_test_texture_scale: 1.5625, [0.0, 8.0], "P-frame zero test of DCT_DCT transforms of 16x16 and larger that the exact SSE test cannot settle: nc_encoder::residual_quantises_to_zero (8x8 sub-block texture and the sub-block means) with this AC energy allowance in squared zero limits skips the forward transform when it predicts all-zero levels; 0 off. At 1 a near-proof (no coded transform skipped on crowd_mot17_09 / bodycam_airport q181): Jetson -1.2%, J_real proxy-6 -0.7% vs 0. At 4 (the default until 2026-12-01): Jetson -4.8% and PC P instructions -2.7% vs 1; J_real proxy-6 vs 1 -2.2% with the Jetson dCPU (-1.0% with the PC one), quality full +0.7% / low +0.5%, no guards, periodic-key pulse 0.00 dB",
        trial_distortion: 0.0, [0.0, 2.0], "inter RD trials measure each coded plane's squared error on its reconstruction (0) or estimate it from the transform coefficients (Parseval over the levels' quantization error plus the kernels' measured rounding) and reconstruct only the coding that is kept, skipping the trials' inverse transforms and error passes: 1 for planes with transforms up to 32x32, 2 for every size; rounded. Jetson instructions (crowd/bodycam CBR 600) 1: -2.9%/-4.1%, 2: -2.8%/-4.2%. Off by default: 2 (without the rounding term) passed TRAIN (J -0.2) and VAL (J -0.1, no guard) but lost on bodycam_airport (~50 dB: J +5.6/+6.4, NEG +12.8%), where the estimate's bias is a large share of the coding error; 1 with the rounding term moved airport to over-estimation (val-proxy +5.5/+3.8). Needs a quantizer gate (estimate only where the step dwarfs the kernels' rounding)",
        max_drl_bits: 1.0, [1.0, 5.0], "DRL size: P-frame blocks may select among max_drl_bits + 1 predicted vectors (def_max_drl_bits; spatial neighbours, the reference MV bank, global motion and row/column combinations, AVM setup_ref_mv_list); rounded",
        cross_frame_cdf: 1.0, [0.0, 1.0], "inter frames start entropy coding from their reference picture's final CDFs (cross_frame_context, primary_ref_frame 0; only inter pictures pass theirs on) instead of the defaults; needs av2.cdf_adaptation. Default 1 (vs 0, no CPU): J_real TRAIN proxy-6 -3.4% BETTER (full -3.1% / low -3.7%, every clip better), VAL -2.6% BETTER (full -2.3% / low -3.0%; PSNR-YUV -2.6%, NEG -1.8%, MS-SSIM -2.4%; worst-1% Y -2.7%, NEG -3.1%; static_otw_homes390 +3.0% alone), no guard, periodic-key pulse -0.14 dB; long GOP (one key, 600 f) YUV +0.07..+0.19 dB per 200 frames, no drift",
        ref_mv_bank: 0.0, [0.0, 1.0], "reference MV bank (enable_refmvbank): open DRL entries take the superblock row's recent vectors",
        parity_hiding: 0.0, [0.0, 1.0], "the sequence enables parity hiding and lossy frames use it (allow_parity_hiding): luma transforms other than IDTX with more than four positions and at least four nonzero levels after DC leave the DC level's parity to the sum of those levels; the encoder fixes a disagreeing parity by the one-level move of least squared error plus lambda times approximate rate. Off by default; AV2 Default sets 1 (DEFAULT_PARAMS). Earlier: J_real TRAIN -0.3% BETTER (quality -0.4%, dCPU +1.1%: key frames +5-6%, P +1%) but VAL +0.1% WORSE (static +0.8%)",
        tcq: 0.0, [0.0, 2.0], "trellis-coded quantisation of lossy luma (enable_tcq per frame, tcq_mode): 0 off, 1 every lossy frame, 2 inter frames only; the luma levels of each transform are chosen by an 8-state Viterbi search over the two interleaved quantizers (distortion plus lambda times rate), and frames using it never hide parities. Default 0: with 2, J_real TRAIN proxy-6 quality full -2.9% / low -2.3%; P-frame instructions (crowd 720p CBR 600, 11 f) +44% (+74% before the search was reworked), Jetson 60 f crowd/bodycam instructions +33%/+42%, cycles +37%/+50%; J +1.8% at k 0.1 (see av2.tcq_prune_bits); key frames cost +239% with 1",
        tcq_prune_bits: 0.0, [0.0, 32.0], "TCQ search (av2.tcq) path pruning: at each position the paths whose cost trails the cheapest by more than this many bits (times lambda) are dropped; 0 keeps every state (exact Viterbi). Higher keeps more of TCQ's gain for more CPU. Luma at equal rate, crowd/pan/lowlight 60 f CBR vs TCQ off: exact +0.15/+0.23/+0.18 dB, 8 +0.13/+0.23/+0.17, 5 +0.12/+0.20/+0.16, 3 +0.12/+0.13/+0.10. P-frame instructions vs TCQ off (crowd 720p CBR 600, 11 f): exact +44%, 8 +39%, 5 +32%, 3 +25%. At 5, J_real proxy-6 quality full -2.8% / low -2.2%, J +1.0% at k 0.1 with dCPU 35%; Jetson 60 f crowd/bodycam instructions +23%/+28% but cycles +37%/+47% (pruning saves instructions, not branchy cycles)",
        skip_mode: 0.0, [0.0, 1.0], "inter frames with one fixed filter enable skip mode (skip_mode_flag): a block may code the same-reference compound NEAR_NEARMV of its skip-mode list (two neighbouring vectors averaged, MULTITAP_SHARP) with one flag and a DRL index, chosen where it predicts more cheaply than the single-reference choice by error plus signalling",
        skip_mode_candidates: 2.0, [1.0, 6.0], "leading skip-mode list entries each block ranks (av2.skip_mode); rounded",
        drl_ranked_entries: 6.0, [1.0, 6.0], "leading DRL entries mode decision ranks with the exact filter as candidate vectors; later entries only seed sub-sample refinement (bilinear-measured, nc_encoder mv_seeds) and are coded when refinement keeps them; 6: all ranked; rounded",
        max_leaf_log2: 6.0, [3.0, 6.0], "largest coding block the engine may choose (log2 of its side); 720p proxy-4: 32x32 vs 16x16 -11.78% PSNR / -9.51% VMAF BD, then 64x64 vs 32x32 -4.60% / -1.32% (every clip better)",
        qm_min: 15.0, [0.0, 15.0], "minimum luma quantizer matrix level (at qindex 0; 15 = flat/off): interpolated linearly with base_q_idx to qm_max",
        qm_max: 15.0, [0.0, 15.0], "maximum luma quantizer matrix level (at qindex 255; 15 = flat/off): interpolated linearly with base_q_idx from qm_min",
        qm_chroma_min: 15.0, [0.0, 15.0], "minimum chroma quantizer matrix level (at qindex 0; 15 = flat/off): interpolated linearly with base_q_idx to qm_chroma_max",
        qm_chroma_max: 15.0, [0.0, 15.0], "maximum chroma quantizer matrix level (at qindex 255; 15 = flat/off): interpolated linearly with base_q_idx from qm_chroma_min",
    }
}

/// Frame quantizer matrix levels `[qm_y, qm_uv]` (0..=15; 15 = flat),
/// interpolated linearly with `qindex` (as SVT-AV1 / libaom `aom_get_qmlevel`).
/// Lossless frames code flat levels: they code no weighted transform (WHT
/// and identity are unweighted), so matrices there only cost header bits.
fn frame_qm_levels(qindex: u8, params: &ToolParams) -> [u8; 2] {
    const FLAT: u8 = crate::transform::FLAT_QM_LEVEL;
    if qindex == 0 {
        return [FLAT; 2];
    }
    let luma = (params.qm_min.round() as u8, params.qm_max.round() as u8);
    let chroma = (
        params.qm_chroma_min.round() as u8,
        params.qm_chroma_max.round() as u8,
    );
    let pick = |(first, last): (u8, u8)| -> u8 {
        let first = first.min(FLAT);
        let last = last.min(FLAT);
        if first == last {
            return first;
        }
        let (lo, hi) = (u32::from(first.min(last)), u32::from(first.max(last)));
        let step = (u32::from(qindex) * (hi + 1 - lo)) / 256;
        if first < last {
            (lo + step).min(u32::from(FLAT)) as u8
        } else {
            (hi - step).min(u32::from(FLAT)) as u8
        }
    };
    [pick(luma), pick(chroma)]
}

/// `intra_modes` values from which every direction is ranked rather than
/// the engine's shared set.
const ALL_DIRECTIONS: f32 = 2.5;
/// `intra_modes` values selecting the engine's core set
/// ([`IntraModeSet::Core`]) instead.
const CORE_SET: f32 = 3.5;
/// Largest dimension the backend accepts.
const MAX_DIMENSION: usize = 4096;
/// Largest picture area, in 64x64 superblocks (uniform one-tile limit).
const MAX_SUPERBLOCKS: usize = 2304;
/// Largest native qindex.
const MAX_QINDEX: u32 = 255;
/// Rounding offsets stay inside one step (1/128 units): above zero, below
/// [`transform::ROUNDING_Q7_ONE`].
const MIN_ROUNDING_Q7: i32 = 1;
const MAX_ROUNDING_Q7: i32 = transform::ROUNDING_Q7_ONE - 1;
/// Superblock and smallest-block sizes (log2).
const SUPERBLOCK_LOG2: u8 = 6;
const MIN_BLOCK_LOG2: u8 = 3;
/// Quarter-sample engine vectors are eighth-sample AV2 vectors times two.
const EIGHTHS_PER_QUARTER: i32 = 2;

/// The filters a switchable search tries besides regular
/// (`av2.interp_switchable` 1, 2 and 3).
const SMOOTH_CANDIDATE: [InterpFilter; 1] = [InterpFilter::Smooth];
const SMOOTH_SHARP_CANDIDATES: [InterpFilter; 2] = [InterpFilter::Smooth, InterpFilter::Sharp];
const SHARP_CANDIDATE: [InterpFilter; 1] = [InterpFilter::Sharp];
/// Chance (in 1/256) that a random-decision frame codes switchable filters
/// (otherwise a random fixed filter).
const RANDOM_SWITCHABLE_CHANCE: u64 = 128;

/// Parts per thousand.
const PERMILLE: f64 = 1000.0;
/// Chance (in 1/256) that a random-decision frame codes each quantizer delta at random.
const RANDOM_DELTA_Q_CHANCE: u64 = 128;

/// The finest lossy qindex whose step is at least `scale` times `qindex`'s
/// (lossless qindex 0 stays lossless).
fn key_qindex(qindex: u8, scale: f64) -> u8 {
    if qindex == 0 {
        return 0;
    }
    let step = |q: u32| f64::from(crate::transform::quantizer_step_q3(q as u8));
    nc_encoder::scaled_quantizer(1..=u32::from(qindex), step, u32::from(qindex), scale)
        .map_or(qindex, |q| q as u8)
}

/// Which frames and planes coefficient trimming touches (`av2.coeff_trim`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrimScope {
    Never,
    AllFrames,
    KeyFrames,
    PFrames,
}

impl TrimScope {
    fn from_param(value: f32) -> Self {
        match value.round() as u8 {
            0 => Self::Never,
            1 => Self::AllFrames,
            2 => Self::KeyFrames,
            _ => Self::PFrames,
        }
    }
}

/// The P-frame inter luma transform types (`av2.inter_tx_types`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InterTxTypes {
    /// `DCT_DCT` only.
    DctOnly,
    /// `DCT_DCT` or `IDTX`, the reduced sets' inter choice.
    DctIdtx,
    /// The full sets (`reduced_tx_set_used = 0`), searched over the
    /// [`FULL_SET_CANDIDATES`].
    Full,
}

/// The types inter transforms of a [`InterTxTypes::Full`] frame retry
/// besides `DCT_DCT`: the 2-D ADST combinations, which suit residuals
/// growing away from a predicted edge. The FLIPADST types, IDTX and the
/// 1-D types are left out to bound the search.
const FULL_SET_CANDIDATES: [TxType; 3] = [TxType::AdstAdst, TxType::AdstDct, TxType::DctAdst];
/// The type inter transforms of a [`InterTxTypes::DctIdtx`] frame retry.
const IDTX_CANDIDATE: [TxType; 1] = [TxType::Idtx];

impl InterTxTypes {
    fn from_param(value: f32) -> Self {
        match value.round() as u8 {
            0 => Self::DctOnly,
            1 => Self::DctIdtx,
            _ => Self::Full,
        }
    }

    fn candidates(self) -> &'static [TxType] {
        match self {
            Self::DctOnly => &[],
            Self::DctIdtx => &IDTX_CANDIDATE,
            Self::Full => &FULL_SET_CANDIDATES,
        }
    }
}

/// What an AV2 key frame signals besides its sequence header: the content
/// interpretation OBU (colour, range, timing) and what its level covers.
#[derive(Debug, Clone)]
struct KeySignalling {
    /// The content interpretation OBU payload
    /// (`packet::content_interpretation`).
    content: Vec<u8>,
    /// The nominal frame rate, which the level covers.
    frame_rate: nc_encoder::FrameRate,
    /// The peak rate under rate control, which the level covers
    /// (`CodecBackend::set_stream_rate`).
    max_bitrate_bps: Option<u64>,
}

impl KeySignalling {
    fn new(config: &EncoderConfig) -> Self {
        Self {
            content: packet::content_interpretation(
                config.signal.colour,
                config.frame_rate,
                config.signal.timing == nc_encoder::TimingSignal::Constant,
            ),
            frame_rate: config.frame_rate,
            max_bitrate_bps: None,
        }
    }
}

/// Native AV2 backend on the shared engine.
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent per-stream and per-frame switches"
)]
pub struct Av2Backend {
    /// The encoder information message still to write after the next key
    /// frame's sequence header (`CodecBackend::set_encoder_info`); a
    /// committed key frame clears it.
    encoder_info: Option<Vec<u8>>,
    /// What every key frame signals besides its sequence header.
    signalling: KeySignalling,
    /// Coded picture size: the visible size padded to whole 8x8 blocks.
    coded_width: usize,
    coded_height: usize,
    params: ToolParams,
    /// The staged intra decision's first cut (`decision.intra_stage_*`).
    intra_stage: nc_encoder::IntraStage,
    /// The shared work gates (`gate.*`), here the filter search's.
    gates: nc_encoder::GateParams,
    /// `quant.trellis`: trellis quantisation of the coded transforms.
    trellis: Option<nc_encoder::TrellisSettings>,
    /// `quant.rd_trim`: the shared rate-aware trimming, in place of
    /// `av2.coeff_trim`'s trailing rule alone, while the trellis is off.
    rd_trim: Option<nc_encoder::RateTrim>,
    order_hint: u16,
    /// The last committed frame's display order hint (AVM
    /// `display_order_hint`: the order hint unwrapped, 0 at the key frame),
    /// and each slot's picture's, for the distances of a second reference.
    display_order: u32,
    slot_display_orders: [u32; REFERENCE_SLOTS as usize],
    /// The AV2 slots of the engine's slots in a stream with a second
    /// reference ([`PhysicalSlots`]); `None` otherwise (the engine's slots
    /// are the AV2 slots).
    physical: Option<PhysicalSlots>,
    qindex: u8,
    /// The current frame's quantizer offsets.
    quant_deltas: QuantDeltas,
    /// The analyzer's latest sensor-noise estimate.
    noise_sigma: f32,
    /// The engine chroma policy (`chroma.policy` 1): replaces
    /// `av2.chroma_delta_q`, its noise and gap adaptations, and the
    /// adaptive chroma error weight.
    chroma_policy: Option<nc_encoder::chroma_policy::ChromaPolicy>,
    key: bool,
    /// Whether rate control chooses frame quantizers (no fixed-QP key boost).
    rate_control: bool,
    /// `EncoderConfig::key_qp_offset` in qindex steps: replaces the
    /// `av2.keyframe_step_permille` step factor for fixed-QP key frames.
    key_qindex_offset: Option<i32>,
    coder: Option<BlockCoder>,
    /// The current frame's deblocking, chosen in `filter_frame`.
    deblock: DeblockParams,
    /// The engine's loop-filter decision for this frame (`filter_effort.rs`;
    /// AV2 reads whether an inter frame is deblocked).
    filter_effort: FilterEffort,
    /// The current frame's CDEF, chosen in `filter_frame`.
    cdef: CdefParams,
    /// The current frame's CCSO, chosen in `filter_frame`.
    ccso: CcsoParams,
    /// The deblocked luma CCSO classifies on, reused across frames.
    ccso_source: CcsoSource,
    /// The current frame's reduced transform set.
    tx_set: TxSetMode,
    /// The current frame's interpolation filter mode.
    frame_filter: FrameFilter,
    /// `decision.psy_strength`, which the filter search shares with the
    /// engine's ranking.
    psy_strength: f32,
    /// CDEF's copy of the unfiltered plane and the search's buffers, reused
    /// across frames.
    cdef_scratch: crate::cdef::CdefScratch,
    /// The CDEF search's outcome per filter block against the last
    /// picture's strengths (`nc_encoder::FilterOutcome`).
    cdef_outcome: nc_encoder::OutcomeTracker<Option<cdef::StrengthSet>>,
    /// The deblocking edge map, reused across frames: it is kept clear
    /// between uses, so a frame neither allocates nor zeroes it.
    deblock_map: crate::deblock::EdgeMap,
    /// `MSE_Y / MSE_C` of the last committed frame, measured while
    /// `av2.chroma_weight_adapt` is on.
    chroma_error_ratio: Option<f64>,
    /// The current frame's ratio, committed with the frame (a recoded
    /// frame must not see its own first coding).
    frame_chroma_error_ratio: Option<f64>,
    /// Kernels of the frame-level measurements.
    dsp: nc_dsp::Dsp,
    /// Test-only random syntax source, lent to each frame's coder.
    random: Option<nc_encoder::DebugRng>,
    /// The frame's texture-energy term (`psy.rd_strength`), which the final
    /// stage's pricing adds to its luma distortion (`final_cost.rs`,
    /// `nc_encoder::PsyRd`); `None` while off.
    psy_rd: Option<nc_encoder::PsyRd>,
    /// Each reference slot's picture's final CDFs, adaptation restarted,
    /// as a decoder keeps them (`av2.cross_frame_cdf`).
    slot_contexts: [Option<Rc<TileCdfs>>; REFERENCE_SLOTS as usize],
    /// The current frame starts from its reference's CDFs.
    inherits_context: bool,
    /// The coded frame's final CDFs, stored into its slots on commit.
    frame_context: Option<Rc<TileCdfs>>,
    /// The sequence header every key picture repeats.
    sequence: SequenceHeader,
    /// The current frame's temporal layer, reference slot and refreshes.
    references: FrameReferences,
    /// Lossy frames code superblock quantizer deltas
    /// ([`CodecBackend::enable_block_qp`]).
    block_qp: bool,
}

/// The sequence's layering for `config`: layered structures and those
/// keeping a picture in the long-term slot (a long-term or second
/// reference) keep several pictures in the slots and name their references
/// explicitly.
fn layering(config: &EncoderConfig) -> Layering {
    Layering {
        temporal_layers: config.temporal_layers,
        explicit_references: config.temporal_layers > 1
            || nc_encoder::uses_long_term_slot(&config.params),
    }
}

impl Av2Backend {
    /// How this frame codes its lossy luma levels: trellis-coded where
    /// `av2.tcq` covers the frame (1 every lossy frame, 2 inter frames
    /// only), else with hidden DC parities where `av2.parity_hiding` is on;
    /// lossless frames are plain.
    fn level_coding(&self) -> LevelCoding {
        let tcq_frames = match self.params.tcq.round() as u8 {
            0 => false,
            1 => true,
            _ => !self.key,
        };
        if self.qindex == 0 {
            LevelCoding::Plain
        } else if tcq_frames && self.sequence.tcq == TcqFrames::Signalled {
            LevelCoding::Tcq
        } else if self.sequence.parity_hiding && self.params.parity_hiding >= 0.5 {
            LevelCoding::ParityHiding
        } else {
            LevelCoding::Plain
        }
    }

    /// Whether this frame enables skip mode (`av2.skip_mode`): inter frames
    /// with one fixed filter (the subset does not track skip-mode blocks'
    /// switchable filter contexts), lossy.
    fn skip_mode_enabled(&self) -> bool {
        // With a second reference skip mode would pair the two references
        // (AVM `av2_setup_skip_mode_allowed`), outside the subset.
        self.params.skip_mode >= 0.5
            && !self.key
            && self.references.secondary.is_none()
            && self.qindex != 0
            && matches!(self.frame_filter, FrameFilter::Fixed(_))
    }

    /// DRL entries offered as ranked candidates (`av2.drl_ranked_entries`).
    fn ranked_drl_entries(&self) -> usize {
        self.params.drl_ranked_entries.round() as usize
    }

    fn cross_frame_cdf(&self) -> bool {
        self.params.cross_frame_cdf >= 0.5 && self.params.cdf_adaptation >= 0.5
    }

    /// The frame header's `delta_q` (`log2(delta_q_res)`, coded 0): lossy
    /// frames code superblock deltas once the engine enabled block QP;
    /// lossless frames have no delta syntax.
    fn frame_delta_q(&self) -> Option<u8> {
        (self.block_qp && self.qindex != 0).then_some(0)
    }

    /// Start the frame's block coder with `options`, from the inherited
    /// CDFs where the frame has them, naming any second reference.
    fn start_coder(&mut self, options: &CoderOptions) {
        let random = self.random.take();
        let inherited = self.inherited_context();
        let inherits = inherited.is_some();
        let coder = BlockCoder::new(
            (self.coded_width, self.coded_height),
            self.qindex,
            self.key,
            options,
            inherited,
            random,
        );
        self.inherits_context = inherits;
        let mut coder = coder.expect("validated AV2 dimensions");
        if let Some(distances) = self.reference_distances().filter(|_| !self.key) {
            coder
                .set_reference_distances(&distances)
                .expect("past references at distinct, positive distances");
        }
        self.coder = Some(coder);
    }

    /// The CDFs the current frame starts from: its reference slot's, for an
    /// inter frame with `av2.cross_frame_cdf`; `None` for the defaults.
    fn inherited_context(&self) -> Option<&TileCdfs> {
        if self.key || !self.cross_frame_cdf() {
            return None;
        }
        let (reference, _) = self.slot_signalling();
        self.slot_contexts[usize::from(reference.unwrap_or(0))].as_deref()
    }

    /// The current inter frame's signalled reference slot (`None`:
    /// implicit, every slot holds the previous picture, as slot 0) and the
    /// slots it refreshes. A flat sequence keeps one picture in every
    /// slot; explicit references follow the engine's slots, through
    /// [`PhysicalSlots`] beside a second reference.
    fn slot_signalling(&self) -> (Option<u8>, u8) {
        if !self.sequence.layering.explicit_references {
            return (None, REFRESH_ALL);
        }
        let mask = self.references.refresh.0;
        match self.physical {
            Some(physical) => (
                Some(self.av2_slot(self.references.reference.slot)),
                physical.target(mask).map_or(0, |target| 1 << target),
            ),
            None => (Some(self.references.reference.slot as u8), mask),
        }
    }

    /// The AV2 slot holding engine slot `slot`'s picture.
    fn av2_slot(&self, slot: usize) -> u8 {
        self.physical
            .map_or(slot as u8, |physical| physical.of(slot))
    }

    /// The AV2 slot of the current inter frame's second reference (rank
    /// 1), if it has one.
    fn second_slot(&self) -> Option<u8> {
        self.references
            .secondary
            .map(|link| self.av2_slot(link.slot))
    }

    /// The current frame's display order hint: 0 for a key frame, else one
    /// past the last committed frame's (a recoded frame keeps its own).
    fn current_display_order(&self) -> u32 {
        if self.key { 0 } else { self.display_order + 1 }
    }

    /// Both reference ranks' distances from the current picture in frames
    /// (AVM `ref_frame_relative_dist`, from display order hints and clamped
    /// as AVM's `get_relative_dist` clamps them), when the frame has a
    /// second reference.
    fn reference_distances(&self) -> Option<[i32; 2]> {
        let second = self.second_slot()?;
        let first = self.av2_slot(self.references.reference.slot);
        let current = self.current_display_order();
        let distance = |slot: u8| {
            let frames = current - self.slot_display_orders[usize::from(slot)];
            i32::try_from(frames.min(MAX_RELATIVE_DISTANCE)).expect("clamped")
        };
        Some([distance(first), distance(second)])
    }
}

/// AVM `RELATIVE_DIST_BITS` 8: reference distances are clamped to 127.
const MAX_RELATIVE_DISTANCE: u32 = 127;

/// The sequence's motion-vector reference lists from `av2.max_drl_bits`
/// and `av2.ref_mv_bank`.
fn reference_lists(params: &ToolParams) -> ListConfig {
    ListConfig {
        max_drl_bits: params.max_drl_bits.round() as u8,
        ref_mv_bank: params.ref_mv_bank >= 0.5,
    }
}

#[inline]
/// Which chroma-from-luma candidates intra blocks try (`av2.cfl`); `None`
/// when the sequence disables the tool.
fn cfl_search(params: &ToolParams) -> Option<CflSearch> {
    match params.cfl.round() as u8 {
        0 => None,
        1 => Some(CflSearch::Explicit),
        _ => Some(CflSearch::WithImplicit),
    }
}

fn inter_mode_bits(type_bits: f32, candidates: Option<mv_refs::Candidates>, mv: Mv) -> f32 {
    let Some(candidates) = candidates else {
        return type_bits;
    };
    let target = to_av2(mv);
    let Some((signal, index)) = block_coder::choose_signalling(candidates, target) else {
        return f32::INFINITY;
    };
    let mut bits = type_bits + mv_refs::mode_bits(candidates, signal, index);
    if signal == InterMode::New {
        bits += motion::difference_bits(target, candidates.vectors[index]);
    }
    bits
}

fn to_av2(mv: Mv) -> (i32, i32) {
    (
        i32::from(mv.y) * EIGHTHS_PER_QUARTER,
        i32::from(mv.x) * EIGHTHS_PER_QUARTER,
    )
}

fn to_engine((row, col): (i32, i32)) -> Mv {
    Mv {
        x: (col / EIGHTHS_PER_QUARTER) as i16,
        y: (row / EIGHTHS_PER_QUARTER) as i16,
    }
}

/// AV2's rate-model calibration. Its qindex scale is not AV1's: the step
/// doubles every 24 qindex from a different base (`transform.rs`), so at
/// the shared seed qindex 180 its frames cost less. With AV1's bootstrap
/// 0.03 bits/pixel its first key landed at 0.4-0.7x the key budget where
/// AV1 and VP9 land at 0.7-1.3x (CBR 150 and 800 kbps, 720p, four clips);
/// 0.016 matches them (CBR staged proxy-4, single key 240 f: PSNR-YUV /
/// VMAF BD -1.4% / -3.5%, worst-1% -6.0% / -9.5%).
///
/// AV2's bits and quality react far more to a step change between
/// consecutive frames than AV1's (`pan_jaad_0101` at 600 kbps: a frame
/// coarser than its finer reference collapses to near-skip, about -1 dB),
/// so its QP cadence was made gentler (scale 0.7) to pass the old
/// frame-to-frame flicker guard. Under the window flicker guard and MS-SSIM
/// on every frame the engine's full cadence (scale 1) wins: `J_real` (k 0.1)
/// vs 0.7, TRAIN 18 clips -1.6%, VAL 11 clips -1.0%, held-out
/// (`broad_independent_v1`, 13 clips, every class) -2.3%, no guard;
/// 900-frame single-key runs (chirla, crowd, pan) -0.04..+0.12 dB Y per
/// third. `AV2 Fast` keeps 0.7 (its VAL lost on static, +4.5%).
///
/// Start-up lookahead first-key cap (`rate.first_key_lookahead`) 0.5
/// buffers under camera motion, looser than AV1's 0.3 as for HEVC. `J_real`
/// TRAIN, 150 f, vs off: 0.5 -0.2% (pan -0.6%, worst-1% Y -0.6%, no clip
/// worse); 0.3 -0.1% with 5/18 clips worse at low rate (texture +0.5%).
const RATE_MODEL: nc_encoder::RateModel = nc_encoder::RateModel {
    // The first key's prior (2026-11-30): 0.016 x the first key's median spend of its plan,
    // 0.79 at R2's 12-frame cap (30 history clips x 4 CBR rates, medium), so it spends
    // about all of it (docs/analysis/key-size-regression-2026-11-30.md section 6); x1.176
    // since the 2026-12-01 key bundle (DEFAULT_PARAMS), whose keys code that many more
    // bytes at equal quantizer: the first key keeps its buffer share (0.36).
    first_key_bits_per_pixel: 0.0176,
    bootstrap_bits_per_pixel: 0.016,
    first_key_lookahead: 0.5,
    first_key: Some(nc_encoder::first_key_model::FirstKeyCalibration {
        weights: [
            0.6161, 0.932_962, 0.102_032, 0.594_097, 0.134_361, -0.958_692, 0.387_916, 0.567_124,
            0.336_787,
        ],
        fast_bias: 0.115_878,
    }),
    // `rate_control_quantizer_step` divides out the table's Q3 precision
    // (`QUANT_TABLE_BITS`), leaving AV1's scale: eighths of a sample step,
    // AV1's `sample_step_scale`. At 1 the reuse term (`nc_encoder`
    // `reuse.rs`) took every step for 8x its size and judged two in five
    // still cells of a starved key not refinable (`AV2 Fast` stayed 0.9 dB
    // short for good: `nc-cli/tests/static_recovery.rs`).
    ..nc_encoder::RateModel::AC_LOOKUP_QINDEX
};

impl Av2Backend {
    /// The registered fixed interpolation filter (`av2.interp_filter`).
    fn fixed_filter(&self) -> InterpFilter {
        match self.params.interp_filter.round() as u8 {
            0 => InterpFilter::Bilinear,
            1 => InterpFilter::Regular,
            2 => InterpFilter::Smooth,
            _ => InterpFilter::Sharp,
        }
    }

    /// The filters a switchable frame's block search tries besides regular;
    /// `None` when frames use the fixed filter (`av2.interp_switchable`).
    fn switchable_candidates(&self) -> Option<&'static [InterpFilter]> {
        match self.params.interp_switchable.round() as u8 {
            0 => None,
            1 => Some(&SMOOTH_CANDIDATE),
            2 => Some(&SMOOTH_SHARP_CANDIDATES),
            _ => Some(&SHARP_CANDIDATE),
        }
    }

    /// The current frame's filter mode: the fixed filter, or per-block
    /// filters. Random-decision frames pick either at random.
    fn choose_frame_filter(&mut self) -> FrameFilter {
        if let Some(random) = self.random.as_mut() {
            if random.chance(RANDOM_SWITCHABLE_CHANCE) {
                return FrameFilter::Switchable;
            }
            let filters = [
                InterpFilter::Regular,
                InterpFilter::Smooth,
                InterpFilter::Sharp,
                InterpFilter::Bilinear,
            ];
            return FrameFilter::Fixed(filters[random.below(filters.len() as u64) as usize]);
        }
        match self.switchable_candidates() {
            Some(_) => FrameFilter::Switchable,
            None => FrameFilter::Fixed(self.fixed_filter()),
        }
    }

    /// The registered CDEF strength choice (unused when CDEF is off).
    fn cdef_mode(&self) -> CdefMode {
        /// `cdef` values from which the search runs.
        const SEARCH: f32 = 1.5;
        if self.params.cdef >= SEARCH {
            CdefMode::Search(cdef::SearchOptions {
                max_sets: self.params.cdef_max_sets.round() as usize,
                row_period: self.params.cdef_search_row_period.round() as usize,
            })
        } else {
            CdefMode::Model(self.params.cdef_check_row_period.round() as usize)
        }
    }

    /// The frame's quantizer rounding by plane kind and transform size: the
    /// key or P-frame offset (P-frame chroma moved by
    /// `av2.inter_chroma_rounding_delta_q7`), with the DC and
    /// large-transform deltas, kept within a step.
    fn rounding(&self) -> PlaneRounding {
        let (luma, chroma) = if self.key {
            (self.params.key_rounding_q7, self.params.key_rounding_q7)
        } else {
            let base = self.params.inter_rounding_q7;
            (base, base + self.params.inter_chroma_rounding_delta_q7)
        };
        let by_size = |base: f32| {
            let offset = |delta: f32| {
                ((base + delta).round() as i32).clamp(MIN_ROUNDING_Q7, MAX_ROUNDING_Q7)
            };
            TxSize::ALL.map(|tx| {
                let large = if tx >= TxSize::Tx16 {
                    self.params.large_tx_rounding_delta_q7
                } else {
                    0.0
                };
                transform::Rounding {
                    dc_q7: offset(self.params.dc_rounding_delta_q7),
                    ac_q7: offset(large),
                }
            })
        };
        PlaneRounding {
            luma: by_size(luma),
            chroma: by_size(chroma),
        }
    }

    /// The frame's coefficient trimming (`av2.coeff_trim` scope).
    fn trim_options(&self) -> Option<TrimOptions> {
        let rules = self
            .rd_trim
            .filter(|t| self.trellis.is_none() && t.covers(self.key));
        let rate_scales = TrimOptions {
            luma_rate_scale: f64::from(self.params.coeff_trim_rate_scale),
            chroma_rate_scale: f64::from(self.params.coeff_trim_chroma_rate_scale),
            rules,
        };
        if rules.is_some() {
            return Some(rate_scales);
        }
        let applies = match TrimScope::from_param(self.params.coeff_trim) {
            TrimScope::Never => false,
            TrimScope::AllFrames => true,
            TrimScope::KeyFrames => self.key,
            TrimScope::PFrames => !self.key,
        };
        applies.then_some(rate_scales)
    }

    /// The frame's qindex: the plan's, except that fixed-QP key frames code at a finer
    /// step, as AV1's do (a static scene keeps the key frame's detail for the whole GOP).
    /// A lossless (qindex 0) stream keeps lossless keys, and a lossy key stays lossy
    /// (qindex 1 and up).
    fn frame_qindex(&self, plan: &FramePlan) -> u8 {
        let planned = plan.quantizer.min(MAX_QINDEX) as u8;
        let fixed_key = self.key && !self.rate_control && planned != 0;
        match self.key_qindex_offset {
            Some(offset) if fixed_key => {
                nc_encoder::offset_key_quantizer(u32::from(planned), offset, 1, MAX_QINDEX) as u8
            }
            _ if fixed_key => key_qindex(
                planned,
                f64::from(self.params.keyframe_step_permille) / PERMILLE,
            ),
            _ => planned,
        }
    }

    /// The frame's quantizer offsets. Chroma AC: the noise-attenuated
    /// `av2.chroma_delta_q` on every frame type, moved by the previous
    /// frame's luma/chroma error gap ([`nc_encoder::error_gap_offset`]). Unlike AV1
    /// (AV1's former `av1.keyframe_chroma_scaled`), key frames need no rescaling: AV2's
    /// step doubles every 24 qindex, so the same offset keeps the inter
    /// chroma/luma step ratio at the finer key qindex. DC: `av2.dc_delta_q`
    /// (`av2.key_dc_delta_q` on key frames) below each plane's AC qindex, so
    /// a plane's DC/AC step ratio does not depend on its AC offset. Lossless frames code none. Random-decision
    /// frames code random deltas.
    fn frame_quant_deltas(&mut self) -> QuantDeltas {
        if self.qindex == 0 {
            return QuantDeltas::NONE;
        }
        let range = i32::from(transform::MIN_DELTA_Q)..=i32::from(transform::MAX_DELTA_Q);
        let clamp = |delta: f32| (delta.round() as i32).clamp(*range.start(), *range.end()) as i8;
        if let Some(random) = self.random.as_mut() {
            let span = (range.end() - range.start() + 1) as u64;
            let mut draw = || {
                if random.chance(RANDOM_DELTA_Q_CHANCE) {
                    (range.start() + random.below(span) as i32) as i8
                } else {
                    0
                }
            };
            return QuantDeltas {
                luma_dc: draw(),
                chroma_ac: draw(),
                chroma_dc: draw(),
            };
        }
        let chroma_ac = match self.chroma_policy {
            Some(policy) => policy_chroma_delta(
                policy.after_error_ratio(self.chroma_error_ratio),
                u32::from(self.qindex),
                range.clone(),
            ) as f32,
            None => self.legacy_chroma_delta(),
        };
        let dc = if self.key {
            self.params.key_dc_delta_q
        } else {
            self.params.dc_delta_q
        };
        QuantDeltas {
            luma_dc: clamp(dc),
            chroma_ac: clamp(chroma_ac),
            chroma_dc: clamp(chroma_ac + dc),
        }
    }

    /// The chroma AC offset without the engine policy: the noise-attenuated
    /// `av2.chroma_delta_q` moved by the previous frame's error gap.
    fn legacy_chroma_delta(&self) -> f32 {
        nc_encoder::noise_attenuated_chroma_offset(
            self.params.chroma_delta_q + self.coarse_chroma_extra(),
            self.noise_sigma,
            self.params.chroma_noise_scale,
        ) + nc_encoder::error_gap_offset(
            self.chroma_error_ratio,
            self.params.chroma_delta_gap_slope,
            self.params.chroma_delta_gap_pivot,
        )
    }

    /// `av2.chroma_delta_q_coarse`, ramped in by the frame's qindex. The
    /// tuned -16 is the best single offset over all rates, but it is a
    /// compromise: at coarse quantizers chroma is cheap to keep and AV1's
    /// matched step is about -28, while bodycam clips coding at fine
    /// quantizers lose MS-SSIM to finer chroma (handoff/av2.md, "Chroma
    /// rounding and speed arms").
    fn coarse_chroma_extra(&self) -> f32 {
        let p = &self.params;
        nc_encoder::coarse_chroma_extra(
            f32::from(self.qindex),
            p.chroma_delta_q_coarse,
            p.chroma_delta_q_coarse_start,
            p.chroma_delta_q_coarse_end,
        )
    }

    /// The frame's chroma error weight ([`chroma_weight`]).
    fn chroma_weight(&self) -> f64 {
        let weight = match self.chroma_policy {
            Some(policy) => ChromaWeight {
                adapt_gain: policy.weight_adapt(),
                ..ChromaWeight::BY_STEP
            },
            None => ChromaWeight {
                scale: self.params.chroma_distortion_weight,
                by_step: self.params.chroma_rd_by_step >= 0.5,
                adapt_gain: self.params.chroma_weight_adapt,
            },
        };
        weight.of(
            PlaneQindex::new(self.qindex, self.quant_deltas),
            self.chroma_error_ratio,
        )
    }

    fn coder(&mut self) -> &mut BlockCoder {
        self.coder
            .as_mut()
            .expect("block callbacks run inside a frame")
    }

    /// The intra search of the current frame: P frames have their own
    /// candidate counts and delta search (their intra blocks are few, and
    /// cheaper to get slightly wrong than key-frame blocks).
    fn intra_search(&self) -> IntraSearch {
        let p = &self.params;
        let (modes, rd_candidates, delta_search, chroma_candidates) = if self.key {
            (
                p.intra_modes,
                p.intra_rd_candidates,
                p.intra_delta_search,
                p.intra_chroma_candidates,
            )
        } else {
            (
                p.p_intra_modes,
                p.p_intra_rd_candidates,
                p.p_intra_delta_search,
                p.p_intra_chroma_candidates,
            )
        };
        // P-frame intra keeps no gate: its blocks are few, and on the
        // VC-1K worst six a gated core set gained nothing over DC alone.
        let flat = FlatGate {
            sse_per_pixel: if self.key { p.intra_flat_gate } else { 0.0 },
            size_scale: p.intra_flat_gate_size_scale,
        };
        IntraSearch {
            flat,
            modes: if modes >= CORE_SET {
                LumaCandidates::Shared(IntraModeSet::Core)
            } else if modes >= ALL_DIRECTIONS {
                LumaCandidates::AllDirections
            } else {
                LumaCandidates::Shared(IntraModeSet::from_param(modes))
            },
            rd_candidates: rd_candidates.round() as usize,
            stage: self.intra_stage.cut(self.key),
            delta_search: nc_encoder::AngleDeltaSearch::from_param(delta_search),
            chroma_candidates: chroma_candidates.round() as usize,
            layouts_per_candidate: p.intra_layouts_per_candidate >= 0.5,
            zero_residual_exit: p.intra_zero_exit >= 0.5,
        }
    }
}

impl CodecBackend for Av2Backend {
    type LeafChoices = crate::block_coder::Av2LeafChoices;

    fn coded_leaf_choices(&self) -> Option<Self::LeafChoices> {
        self.coder.as_ref().map(BlockCoder::coded_leaf_choices)
    }

    fn replay_leaf_choices(&mut self, choices: Self::LeafChoices) {
        self.coder().replay_leaf_choices(choices);
    }

    // A long-held second reference widens the order hints to 10 bits
    // (`packet::LONG_ORDER_HINT_BITS`), so it reaches the engine's age.
    const SECOND_REFERENCE_REACH: u64 = nc_encoder::MAX_REFERENCE_AGE - 1;
    fn filter_outcomes(&self) -> Vec<(nc_encoder::FilterTool, nc_encoder::FilterOutcome)> {
        self.cdef_outcome
            .frame()
            .map(|outcome| (nc_encoder::FilterTool::Cdef, outcome))
            .into_iter()
            .collect()
    }

    const PARAM_SPECS: &'static [&'static [nc_encoder::ParamSpec]] = &[ToolParams::SPECS];
    /// Every `av2.*` setting is read when a frame begins (the block coder,
    /// filters and quantizer offsets are built from `self.params` there),
    /// so each may take a non-base frame value (`nonbase.av2.<name>`).
    const FRAME_PARAM_SPECS: &'static [&'static [nc_encoder::ParamSpec]] = &[ToolParams::SPECS];
    /// `begin_frame` builds a fresh block coder from the plan (CDFs come
    /// only from the primary reference's saved context, which a recode
    /// reloads unchanged); `commit_frame` advances the order hint.
    const RECODE: bool = true;
    // No intra refresh: inter frames load the entropy state their
    // primary reference saved, which a lost frame changes, until a key
    // (measured: avmdec decodes nothing after a dropped frame).
    const INTRA_REFRESH: bool = false;

    /// Superblock quantizer deltas (`delta_q`, [`crate::delta_q`]): one
    /// qindex per 64x64 superblock, set by its first block.
    const SUPPORTS_BLOCK_QP: bool = true;
    const BLOCK_QP_LOG2: u8 = SUPERBLOCK_LOG2;

    /// Speed arms taken from AV2 Fast, with chroma's P-frame rounding at
    /// AV1's 48/128 (`av2.inter_chroma_rounding_delta_q7` 16; luma keeps
    /// 32) paying for their quality: exact-rank pruning at margin 1.1 and
    /// no cheap-vector refinement (x86 instructions -1.3% and -3.8% alone;
    /// proxy-4 `J_real` +0.1% and +0.4%; the refinement is back since the
    /// 2026-12-01 AV1 parity bundle, below). The bundle against the Default:
    /// x86 instructions -4.1% (crowd / bodycam / static -4.9 / -5.7 /
    /// -1.7%), `J_real` TRAIN -1.8% and VAL -1.8% BETTER; see
    /// docs/handoff/av2.md "Chroma rounding and speed arms". Coarse frames
    /// then code chroma finer still (`av2.chroma_delta_q_coarse` -12,
    /// ramped in from qindex 120 to 180): `J_real` TRAIN and VAL -1.2%.
    /// Luma then takes some of it back: P-frame luma rounding 36/128
    /// (chroma stays at 48: delta 12) and λ 0.125 per squared step (was
    /// 0.135): TRAIN -0.7%, VAL -0.2% (MS-SSIM -1.0% / -0.6%), x86
    /// instructions about +0.1% (docs/handoff/av2.md "Luma give-back").
    ///
    /// Trellis quantisation of P frames' coded blocks (`quant.*`,
    /// `docs/handoff/trellis.md`): λ×1, one survivor, chroma at 0.25, key
    /// frames at the plain quantiser; it replaces trimming on the coded
    /// block (trials still trim). `J_real` staged TRAIN (18 clips) BETTER:
    /// quality −3.3% full / −3.0% low, every clip better (PSNR-YUV −2.7%,
    /// NEG −4.7%, MS-SSIM −2.4%, VMAF v1 −5.9%), no guard, for +14.9% host
    /// P-frame instructions (CBR 600) and +10.8% Jetson time: J −1.9 at
    /// k 0.1. λ×0.6 (AV1's) spent the bits trimming saved and lost PSNR on
    /// pans (proxy-4 J −0.1, worst-1% Y guard).
    ///
    /// First-key boost `rate.first_key_boost_scale` 3 (engine 2.5): at the
    /// engine value AV2's first key landed ~15% smaller than AV1's (static
    /// and lowlight clips, same loan) and 0.4–0.6 dB lower, and static
    /// scenes inherit it. `J_real` TRAIN 150 f vs 2.5: −1.4% BETTER (full
    /// −1.2% / low −1.6%; static −3.8%, lowlight −1.6%, bodycam +0.5%;
    /// worst-1% Y static −6.5%), no guard, periodic pulse −0.02 dB; buffer
    /// overrun frames 49 vs 13, no non-compliant point. 3.5 was −2.7% but
    /// bodycam +1.1% and 138 overrun frames. Long GOP (600 f, one key):
    /// within ±0.05 dB, no drift.
    // The fixed-QP profile (`--qp`): the QP cadence at full strength on every
    // frame (HEVC's and VVC's profile). Fixed QP, matched QP (nceval.fixedqp,
    // two pool draws of 16 clips): J -0.7% [-1.6, +0.1] and -2.4% [-3.7,
    // -1.2]. docs/analysis/fixed-qp-gap-2026-11-14.md "fixed-QP profile".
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
        ("rate.cadence_static_scaling", 0.0),
        ("rate.cadence_period", 8.0),
        ("rate.cadence_base_boost", 4.0),
        ("rate.cadence_startup_period", 0.0),
    ];

    const DEFAULT_PARAMS: &'static [(&'static str, f32)] = &[
        // Stillness-adaptive periodic-key cap (e0b983f17, replayed 2026-11-29 through the timed
        // front gate; key-frame exception up to +0.3): periodic keys take 0.4 of the buffer,
        // lifted to 1.0 on still scenes. Medium score +0.26 / +0.26 (c8i / c8g; dJ +0.33 %,
        // dCPU -0.55 %). The other rungs pin the old cap 1.0 until screened. The first key's
        // setup is the engine's uniform one (docs/handoff/key-frame-size.md).
        ("rate.key_cap_buffer", 0.4),
        ("rate.key_cap_buffer_still", 1.0),
        // Where the winner walk runs (Slow), it also walks a winner at the
        // skip vector (the first reference vector,
        // `decision.winner_walk_keeps_skip` 0). Codec reason: H.264 P_Skip
        // and HEVC cu_skip_flag tie residual-free coding to the inherited
        // vector; in AV2, as in AV1, any vector may skip its residual and a
        // moved reference vector costs only its vector bits. Kept unwalked,
        // fixed QP (draw fixedqp-2026-11-20, quick): AV2 Slow J +0.5 %
        // [+0.2, +0.9], n 24.
        ("decision.winner_walk_keeps_skip", 0.0),
        // AV1 parity (docs/analysis/av2-av1-parity-2026-12-01.md): the
        // engine's cheap-vector refinement (`decision.refine_cheap_vector`,
        // engine default 1; AV2 had taken 0 as a speed arm on 2026-11-11)
        // with AV1's seed gate, the cadence's odd-position penalty, AV1's
        // cadence depth on inherited scenes, the 8x8 inter floor with its
        // motion-gain gate, and in-frame rate steering, all at AV1's values.
        // Free windows (150 f CBR, 20 dev clips x 4 rates, J BD vs head):
        // the bundle J -1.76 [-1.89], callgrind instructions x1.035 (3 clips).
        // Adoption screen (draw 2026-12-01, 60 clips, both chips): IMPROVES,
        // mean -1.03 [upper -0.58]; dJ -1.42 %, dCPU +3.40 / +2.38 %.
        ("decision.seed_refine_ratio", 1.1),
        ("rate.cadence_leaf_penalty", 2.0),
        ("structure.depth_max", 1.35),
        ("structure.depth_deep_max_noise", 0.75),
        ("planner.inter_min_log2", 3.0),
        ("planner.fine_floor_bias", -0.05),
        ("planner.fine_floor_motion_gain", 1.0),
        ("planner.fine_floor_camera", -1.0),
        ("rate.in_frame", 1.0),
        ("rate.in_frame_proactive", 1.0),
        // AV1 values that measured worse here, so AV2 keeps its own (same
        // windows, J median [mean] against head): `decision.intra_test_dc` 0
        // (AV1's) faster +0.12 [+0.69], medium -0.17 [+0.15]: the engine's 1;
        // `quant.trellis_lambda_scale` 0.8 medium +0.45, slower +0.42: 1;
        // `av2.pre_tx_skip` 1 (AV1 medium's) +0.83 [+1.28]: 0; the
        // directional P-frame intra estimate with the core modes +0.19
        // [+0.74]: off below slower; key RD candidates 3 -0.01 [+0.01]: 2
        // below slow.
        ("av2.inter_rounding_q7", 36.0),
        // Tuned jointly (eval/nceval/tune_pool.py, study
        // av2-default-eq2-2026-11-11, equal x86 CPU): chroma rounding delta
        // 12 -> 22 and planner lambda 2 -> 2.58. Study clips J -1.45%, L3 of
        // the study's draw -0.62% [-0.96, -0.30] (overfit gap +0.83);
        // re-checked at head 91ad0e87 on the study's rotation: disjoint L3
        // (79 clips, single-point) J -0.71% [-1.05, -0.40], L2 (ladder)
        // -1.00% [-1.41, -0.61], no guard. CPU x86 +0.6%, Jetson cycles
        // +1.1%. AV2 Fast pins the previous planner lambda.
        ("av2.inter_chroma_rounding_delta_q7", 22.0),
        ("planner.lambda_scale", 2.581_25),
        // The zero-trial split selector at half its fitted shift (engine
        // `split_selector.rs`, docs/handoff/planner-selector.md). nceval.train
        // against 9a0ff2c7c (draw 2026-11-21), L3 / final-check (600 f) J:
        // Default (k 0.1) -1.53% [-2.09, -0.99] / -1.40% [-1.62, -1.16]; Fast
        // (k 0.6) -1.14% [-1.44, -0.77] / -2.54% [-2.99, -2.16]; Faster (k
        // 0.6) -1.36% [-1.66, -1.02] / -2.98% [-3.52, -2.52]. Fast's and
        // Faster's final checks tripped the worst-clip periodic-key pulse
        // guard (+0.60 / +0.74 dB > +0.50), adopted on judgement: the clip
        // (meva_bus_detail, static) codes the same 10 s keys to 0.01 dB in
        // both arms at every rung while its P frames gain +0.3..+1.0 dB, and
        // its J is -3.5% / -7.7%. Cycles zen5 / graviton3 / graviton4:
        // Default +1.7 / +1.5 / +1.5%, Fast +1.3 / +1.5 / +1.5%, Faster +1.6 /
        // +1.0 / +1.0%. Slower pins it off (neutral under the RD search).
        ("planner.split_selector", 1.0),
        ("planner.split_selector_scale", 0.5),
        ("av2.lambda_per_step_squared", 0.125),
        ("av2.chroma_delta_q_coarse", -12.0),
        // Trellis quantisation on key frames, measured alone (without the
        // key-frame RD search) at both key shares, 600 f from frame 0, final
        // level n 39, front k 0.1328 (2026-11-22): keys every 5 s J -0.38 %
        // [-0.72, -0.07], every 10 s -0.45 % [-0.75, -0.17], no guard; Zen 5
        // cycles with periodic keys +0.98 % (a key in 150 f), +0.45 % (in 300).
        ("quant.trellis_key", 1.0),
        ("rate.first_key_boost_scale", 3.0),
        // Key frames' rate-distortion trade (2026-12-01, docs/handoff/
        // key-frame-size.md "AV2 and VVC keys: where the gap is"): AV2's
        // keys needed 3.6 % more bits than AV1's at equal J. A lower key λ
        // (0.08 against the stream's 0.125: AV2's transform and level
        // coding keep more of a key's levels worth their bits than AV1's
        // 0.135 suggests), a coarser key trellis (0.8 of the trellis λ)
        // and a narrower key DC deadzone (+8/128), with the key rounding 56
        // and key DC delta -8 in the parameter defaults: -2.7 % key bits at
        // equal J for 1.06x key CPU (30 keys alone). The key codes 1.18x
        // the bytes at equal quantizer, so the first-key prior (RATE_MODEL)
        // rises by that factor to keep the first key's size. Screens
        // (draw 2026-12-01, both chips, key-size bar): medium 60 clips
        // IMPROVES mean -0.20 [+0.02] (dJ -0.17 %, dCPU -0.24 / -0.34 %);
        // faster -0.38, slower +0.09 (stage 1, 16 clips).
        ("key.av2.lambda_per_step_squared", 0.08),
        ("quant.trellis_key_lambda_scale", 0.8),
        ("key.av2.dc_rounding_delta_q7", 8.0),
        // Start-up QP cadence (period 8, base frames 5 QP finer before AV2's
        // 0.7 cadence scale, for the first 100 frames after a key) and the
        // cadence motion gate (`qp_cadence.rs`; docs/handoff/vvc.md,
        // qp-cascade). J_real (k 0.1, dCPU 0) TRAIN (18 clips): boost 4
        // BETTER -1.5%, boost 5 BETTER -2.5% (lowlight -5.4%, static -4.0%,
        // crowd -3.6%, bodycam +0.3%), worst-1% Y -1.2%, pulse -0.22 dB;
        // VAL (val-proxy-5, full gate) BETTER -5.3% (static -18.2%, crowd
        // -6.3%), pulse -0.11 dB. Long GOP (900 f, one key, CBR 300): chirla
        // Y 37.20 -> 37.27, pan_bdd 31.25 -> 31.26. AV2 Fast (k 0.6,
        // proxy-6) BETTER -2.2%, pulse -0.16 dB.
        ("rate.cadence_startup_period", 8.0),
        ("rate.cadence_startup_base_boost", 5.0),
        ("rate.cadence_motion_gate", 1.0),
        // The target as a ceiling over every key period (`rate.period_ceiling`,
        // `period_ledger.rs`; owner, 2026-11-14: steady sizes for still scenes).
        // 600-frame long-window L3 (keys every 10 s, 31 points, draw 2026-11-14):
        // J -0.62% [-1.38, +0.05] BETTER, no guard; static -2.8%, crowd +0.3%,
        // pan and lowlight unchanged; achieved/target max 0.999 -> 1.000; re-codes
        // on the 22 static and crowd points 13.0 -> 17.2 per 1000 frames.
        // Inert within one key period. The other AV2 presets pin it off.
        ("rate.period_ceiling", 1.0),
        // A fixed camera's key coded finer (`rate.key_still_boost`, QP units
        // times how still the scene is): its later frames inherit it. Pool levels,
        // draw 2026-11-14: L1 -1.46% [-2.07, -0.31]; L2 -1.69% [-2.36, -1.03];
        // 600-frame L3 (keys every 10 s) -1.69% [-2.36, -1.05], no guard; static
        // -6.2%, crowd -0.5%, pan and lowlight unchanged; achieved/target max
        // 1.000 -> 0.999; re-codes on the 22 static and crowd points 17.2 -> 20.4
        // per 1000 frames. 6 QP: L3 -2.02% but the periodic-key pulse guard
        // tripped (+0.46 dB). Re-screened after the key fix of 612fda158
        // (final-check 2026-11-19, 600 f, keys every 10 s, n 36): 6 against 4
        // J -0.14 % [-0.36, +0.09], no guard (static -1.4 %): 6, the other
        // Defaults' value. AV2 Faster pins it off; Fast and Slow pin 4.
        ("rate.key_still_boost", 6.0),
        // The QP cadence at least as strong as the frames between measurably
        // inherit the high-quality frame (`structure.inherited_depth`,
        // `nc-encoder` `inheritance.rs`), beside the static share: it adds
        // the cadence on moving content that inherits (pans, crowds) and
        // leaves noise alone. Build 51b0ec30, pool levels of draw 2026-11-15:
        // L1 -0.98% [-1.25, -0.53]; L2 -1.38% [-2.46, -0.54]; L3 (single
        // point, 126 clips) J -0.91% [-1.76, -0.21], no guard (pan -2.2%,
        // crowd -0.4%, lowlight -0.4%, static +0.1%, bodycam +0.7%, texture
        // -3.7% on 4 clips, drone -0.4% on 3); 600-frame final (27 clips,
        // keys every 10 s) J -0.51% [-0.76, -0.27], no guard. Jetson cycles
        // -0.8% (instructions +0.3%). static_recovery passes. The other AV2
        // presets pin it off.
        ("structure.inherited_depth", 1.0),
        // The unified structure's reference plan (`structure.unified`,
        // `nc-encoder` `second_reference.rs` `TierPlan`): high-quality frames
        // (key, cadence base) also predict from the high-quality frame before
        // them where the cadence strength is 0.75 or more, as in AV1, VP9,
        // HEVC and VVC. Build 9521a088, pool levels of draw 2026-11-15: L1
        // -1.46% [-1.78, -0.63]; L2 -1.51% [-2.37, -0.63]; L3 (78 clips) J
        // -1.16% [-1.54, -0.79], no guard (static -2.3%, crowd -1.6%, lowlight
        // -1.0%, pan -0.5%, bodycam -0.4%). Jetson cycles +1.3% (lowlight
        // +3.5, crowd +0.9, bodycam -0.1), instructions +1.1%. Those streams
        // were scored on the encoder's reconstruction; the screen's build
        // kept no slot for the plan's first high-quality frame after a key
        // (`physical`, below), which that frame then named: fixed with this
        // adoption, and the final-check measures the fixed streams. AV2
        // Fast pins it off.
        ("structure.unified", 1.0),
        // Depth removal at half the engine's threshold scale (SVT
        // `qp_scale_factor`): the scale grows with the headroom below the
        // top quantizer, and AV2's coarser qindex scale (step doubling every
        // 24) leaves more headroom than AV1 at the same step, so at 2 the
        // planner dropped 16x16 children that pay on moving and noisy
        // content. J_real (k 0.1) vs 2: TRAIN (18 clips) BETTER -0.7% (full
        // -0.9 / low -0.5; crowd -2.0, lowlight -1.9, worst-1% Y -1.3%),
        // no guard; VAL (11 clips, full gate) -1.2% (VMAF v1 -2.5%), no
        // guard. x86 instructions -0.9..+0.6%; long GOP without drift
        // (docs/handoff/av2.md "Depth removal scale"). Switching removal
        // off below a quantizer gate instead (0.5..1) lost the static class
        // guard on `static_otw_homes390` at low rates.
        ("planner.depth_removal_qp_scale", 1.0),
        // Parity hiding (`av2.parity_hiding`) and no depth removal: the
        // planner keeps the 16x16 and 8x8 children it would drop, and DC
        // parities ride on the level sums. Fixed QP (draws fixedqp-2026-11-15
        // and -second) J -1.7% / -2.2%; CPU +2.0% x86, +3.3% Jetson cycles.
        // Adoption screen (k 0.1, dCPU +2.9%, pool draw 2026-11-15): L1 J
        // -1.22% [-1.72, -0.46] n 24, L2 -2.06% [-2.87, -1.31] n 48, L3
        // (600 f, ladder) -3.12% [-4.02, -2.29] n 27 BETTER, no guard.
        // AV2 Fast pins the old values. No depth removal is now the engine
        // default.
        ("av2.parity_hiding", 1.0),
        // The reference MV bank and a four-entry DRL (Slow has the bank and
        // six): more predicted vectors for NEARMV and skip, chosen by the
        // engine's ranking. Fixed QP (draw fixedqp-2026-11-21, 24 clips) J
        // -1.7% [-2.4, -1.2] (bank alone -0.9%, DRL 3 alone -0.8%) at +4.8%
        // P instructions; whole encode (chart timing commands, callgrind)
        // +4.6%. Adoption screen and final-check: docs/handoff/av2.md
        // "MV bank and DRL 3 at the Default". AV2 Fast and Faster pin 0 / 1.
        ("av2.ref_mv_bank", 1.0),
        ("av2.max_drl_bits", 3.0),
        // The CDEF search samples every row of key frames, every 4th of
        // base frames and every 8th of the rest (8 everywhere before): the
        // density pays where the frame's strengths propagate furthest.
        // Fixed QP (draw fixedqp-2026-11-21, 24 clips) J -0.5 % [-0.6, -0.3]
        // (keys alone -0.2 %; period 4 everywhere -0.6 % at +6.7 % P
        // instructions); whole encode Zen 5 +1.93 %, Graviton3 +2.19 %,
        // Graviton4 +2.17 %. nceval.train (k 0.1): L3 (n 108) -0.12 %
        // [-0.23, -0.02] BETTER, final-check (n 34) -0.17 % [-0.46, -0.04]
        // BETTER (docs/analysis/unused-tools-2026-11-21.md, "by frame
        // role"). AV2 Fast and Faster probe CDEF (av2.cdef 1) and do not
        // search; AV2 Slow pins 8.
        ("key.av2.cdef_search_row_period", 1.0),
        ("av2.cdef_search_row_period", 4.0),
        ("nonbase.av2.cdef_search_row_period", 8.0),
        // Layer propagation on the flat stream's QP-cadence cycles
        // (`layer_propagation.rs`, `layers.propagation_flat`): base blocks the
        // last cycle's chain reused little go up to the leaf quantizer; rate
        // control only. Codec reason for a per-codec value: the shared
        // mechanism, adopted where the pool screens pass. nceval.train (k 0.1,
        // base f953cd97d): L3 (n 108) -0.37 % [-0.82, +0.02] BETTER, final-check (n 34) -0.82 % [-1.19, -0.35]
        // BETTER; whole encode cycles
        // Graviton3 +1.45 %, Zen 5 +2.38 %
        // (docs/handoff/temporal-lambda.md). Fast,
        // Faster (layered: the layered form lost there), Slow and Slower pin it
        // off.
        ("layers.propagation", 1.0),
        ("layers.propagation_flat", 1.0),
        ("layers.propagation_grid", 3.0),
        ("layers.propagation_prekey", 1.0),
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

    // AV1's motion-decision quality point is the engine default (see
    // `nc_av1`'s `DEFAULT_PARAMS` for each value's AV1 measurement); AV2
    // keeps the engine's DC-aware intra test. Before AV2 took these values
    // it under-used sub-sample vectors on camera pans: `pan_jaad_0101` q174, 45% of
    // NEAR/NEW area had integer vectors in both components (AV1 at equal
    // rate: 37%); with them 33%. CBR ladder 150..1200 kbps, 4 pan clips,
    // 150 f: luma +0.10..+0.30 dB at equal rate on every point.

    // A flat field-by-field initialisation of the backend's state.
    #[allow(clippy::too_many_lines)]
    fn new(config: &EncoderConfig) -> std::result::Result<Self, ConfigError> {
        if config.codec != Codec::Av2 {
            return Err(ConfigError::Unsupported("AV2 backend requires AV2 codec"));
        }
        if !config.signal.colour.is_valid_for_420() {
            return Err(ConfigError::Unsupported(
                "the identity matrix needs 4:4:4; AV2 codes 4:2:0",
            ));
        }
        let (coded_width, coded_height) = packet::coded_size(config.width, config.height);
        let superblock = 1 << SUPERBLOCK_LOG2;
        if config.width == 0
            || config.height == 0
            || coded_width > MAX_DIMENSION
            || coded_height > MAX_DIMENSION
            || coded_width.div_ceil(superblock) * coded_height.div_ceil(superblock)
                > MAX_SUPERBLOCKS
        {
            return Err(ConfigError::Dimensions {
                width: config.width,
                height: config.height,
                multiple: 1 << MIN_BLOCK_LOG2,
            });
        }
        if config.quantizer > MAX_QINDEX {
            return Err(ConfigError::Quantizer {
                value: config.quantizer,
                min: 0,
                max: MAX_QINDEX,
            });
        }
        // Non-base, key and light-superblock settings (`nonbase.<name>`,
        // `key.<name>`, `light.<name>`) are the engine's to check.
        let (_, framed) = config.params.split_prefix(nc_encoder::LIGHT_PREFIX);
        let (_, ordinary) = framed.split_prefix(nc_encoder::NONBASE_PREFIX);
        let (_, ordinary) = ordinary.split_prefix(nc_encoder::KEY_PREFIX);
        ordinary
            .validate(&[nc_encoder::engine_specs(), Self::PARAM_SPECS.to_vec()].concat())
            .map_err(ConfigError::Param)?;
        let params = ToolParams::from_overrides(&config.params);
        let sequence = packet::sequence_header(
            (config.width, config.height),
            layering(config),
            reference_lists(&params),
            packet::SequenceTools {
                parity_hiding: params.parity_hiding >= 0.5,
                tcq: params.tcq >= 0.5,
                ccso: params.ccso >= 0.5,
                chroma_from_luma: params.cfl >= 0.5,
            },
            if nc_encoder::holds_second_reference(&config.params) {
                packet::LONG_ORDER_HINT_BITS
            } else {
                packet::ORDER_HINT_BITS
            },
        );
        Ok(Self {
            encoder_info: None,
            signalling: KeySignalling::new(config),
            coded_width,
            coded_height,
            params,
            intra_stage: nc_encoder::IntraStage::from_overrides(&config.params),
            gates: nc_encoder::GateParams::from_overrides(&config.params),
            trellis: nc_encoder::TrellisSettings::from_params(&QuantParams::from_overrides(
                &config.params,
            )),
            rd_trim: nc_encoder::RateTrim::from_overrides(&config.params),
            order_hint: 0,
            display_order: 0,
            slot_display_orders: [0; REFERENCE_SLOTS as usize],
            // The second reference's slots, for `refs.second` and for the
            // unified plan alike; beside temporal layers the engine codes
            // neither.
            physical: (nc_encoder::second_reference_enabled(&config.params)
                && config.temporal_layers == 1)
                .then_some(PhysicalSlots::AFTER_KEY),
            qindex: 0,
            quant_deltas: QuantDeltas::NONE,
            noise_sigma: 0.0,
            chroma_policy: nc_encoder::chroma_policy::ChromaPolicy::from_params(&config.params),
            key: true,
            rate_control: false,
            key_qindex_offset: config.key_qp_offset,
            coder: None,
            deblock: DeblockParams::OFF,
            filter_effort: FilterEffort::FULL,
            cdef: CdefParams::OFF,
            ccso: CcsoParams::OFF,
            ccso_source: CcsoSource::new(),
            tx_set: TxSetMode::IntraDct,
            frame_filter: FrameFilter::Fixed(InterpFilter::Regular),
            psy_strength: nc_encoder::DecisionParams::from_overrides(&config.params).psy_strength,
            cdef_scratch: crate::cdef::CdefScratch::default(),
            cdef_outcome: nc_encoder::OutcomeTracker::default(),
            deblock_map: crate::deblock::EdgeMap::default(),
            chroma_error_ratio: None,
            frame_chroma_error_ratio: None,
            dsp: nc_dsp::Dsp::new(),
            random: None,
            psy_rd: None,
            slot_contexts: Default::default(),
            inherits_context: false,
            frame_context: None,
            sequence,
            references: FrameReferences::FLAT,
            block_qp: false,
        })
    }

    fn superblock_log2(&self) -> u8 {
        SUPERBLOCK_LOG2
    }

    // A 64-point transform codes only its 32x32 lowest frequencies
    // (`TxSize::coded_log2`, AVM `get_txb_wide`).
    fn full_spectrum_log2(&self) -> u8 {
        MAX_CODED_LOG2 as u8
    }

    fn min_block_log2(&self) -> u8 {
        MIN_BLOCK_LOG2
    }

    fn max_leaf_log2(&self) -> u8 {
        self.params.max_leaf_log2.round() as u8
    }

    fn supports_temporal_layers(&self) -> bool {
        true
    }

    fn supports_long_term_reference(&self) -> bool {
        true
    }

    /// The last high-quality frame (`refs.second`) as reference rank 1: a
    /// second `ref_frame_idx` entry (`num_total_refs` 2) and a per-block
    /// single-reference symbol (AVM `read_single_ref`). No compound
    /// prediction between the two, and no skip mode beside them.
    fn supports_second_reference(&self) -> bool {
        true
    }

    fn select_reference(&mut self, _block: &Block, reference: ReferenceChoice) {
        if let Some(coder) = self.coder.as_mut() {
            coder.select_reference(reference.single_index());
        }
    }

    fn supports_inter(&self) -> bool {
        true
    }

    fn coded_size(&self, width: usize, height: usize) -> (usize, usize) {
        packet::coded_size(width, height)
    }

    fn enable_random_decisions(&mut self, rng: nc_encoder::DebugRng) {
        self.random = Some(rng);
        // Random decisions exercise every filter's syntax.
        self.sequence.ccso = true;
    }

    fn enable_block_qp(&mut self) {
        self.block_qp = true;
    }

    /// The tile's coded and recorded bits so far, read between superblock
    /// rows by in-frame rate control (`rate.in_frame`).
    fn coded_bits(&mut self) -> Option<f64> {
        self.coder.as_mut().map(BlockCoder::coded_bits)
    }

    /// The shared kernel that computes the frame's filter exactly; motion
    /// search in switchable frames ranks with regular, the filter every
    /// block starts its filter search from.
    fn luma_filter(&self) -> Option<nc_dsp::Filter> {
        let filter = match self.frame_filter {
            FrameFilter::Fixed(filter) => filter,
            FrameFilter::Switchable => InterpFilter::Regular,
        };
        Some(filter.kernel())
    }

    // The engine's exact luma candidates are reused by the block encode
    // (`BlockCoder::cache_luma`) instead of predicted again.
    const CACHE_EXACT_LUMA: bool = true;

    fn cache_exact_luma(
        &mut self,
        block: &Block,
        mv: Mv,
        filter: nc_dsp::Filter,
        prediction: &[u8],
        stats: nc_dsp::Variance,
    ) {
        // A fixed frame filter predicts every block with this kernel; a
        // switchable block's filter search starts from regular, the kernel
        // the engine ranks with there (`luma_filter`).
        let frame_filter = match self.frame_filter {
            FrameFilter::Fixed(filter) => filter,
            FrameFilter::Switchable => InterpFilter::Regular,
        };
        if frame_filter.kernel() != filter {
            return;
        }
        self.coder().cache_luma(
            (block.x, block.y),
            block.size(),
            to_av2(mv),
            frame_filter,
            prediction,
            stats.sse,
        );
    }

    const REUSE_PLANNED_LUMA_STATS: bool = true;

    fn reuse_planned_luma_stats(&mut self, block: &Block, mv: Mv, stats: nc_dsp::Variance) {
        self.coder()
            .cache_planned_luma((block.x, block.y), block.size(), to_av2(mv), stats.sse);
    }

    fn lambda(&self) -> f32 {
        let step = block_coder::pixel_step(self.qindex);
        (f64::from(self.params.lambda_per_step_squared) * step * step) as f32
    }

    fn relative_quantizer(&self) -> f32 {
        f32::from(self.qindex) / MAX_QINDEX as f32
    }

    fn mv_candidates(&mut self, block: &Block, out: &mut Vec<Mv>) {
        self.ranking_vectors(block, out);
    }

    fn ranking_vectors(&mut self, block: &Block, out: &mut Vec<Mv>) -> Option<Mv> {
        let ranked = self.ranked_drl_entries();
        let candidates = self
            .coder()
            .candidates(block.x, block.y, block.size())
            .ok()?;
        let derived = candidates.derived();
        out.extend(
            derived[..ranked.min(derived.len())]
                .iter()
                .map(|&v| to_engine(v)),
        );
        Some(derived.first().map_or(Mv::ZERO, |&v| to_engine(v)))
    }

    /// The first derived reference vector (`NEARMV` at index 0), else the
    /// zero (global) vector: the cheapest to signal. The winner walk keeps
    /// it, and the final decision stage sets it against the winner.
    fn skip_vector(&mut self, block: &Block) -> Option<Mv> {
        let candidates = self
            .coder()
            .candidates(block.x, block.y, block.size())
            .ok()?;
        Some(
            candidates
                .derived()
                .first()
                .map_or(Mv::ZERO, |&v| to_engine(v)),
        )
    }

    /// The zero vector, not the skip vector the default would offer: AV2's
    /// static skips are only the two below.
    fn static_skip_vector(&mut self, _block: &Block) -> Option<Mv> {
        Some(Mv::ZERO)
    }

    /// A repeat frame's blocks (`StaticSkipTest::repeat`) and the blocks
    /// the engine's noise skip passes (`test.within_noise`,
    /// `decision.noise_skip`): coded at the zero vector with no residual, a
    /// skipped block. AV2 has no still-skip test of its own.
    fn try_static_skip(
        &mut self,
        block: &Block,
        _source: &Picture,
        reference: &Picture,
        recon: &mut Picture,
        test: StaticSkipTest,
    ) -> bool {
        if !(test.repeat || test.within_noise) || self.random.is_some() {
            return false;
        }
        copy_zero_vector_prediction(&self.dsp, block, reference, recon);
        self.coder().skip_next_inter();
        true
    }

    fn set_filter_effort(&mut self, effort: FilterEffort) {
        self.filter_effort = effort;
    }

    fn final_intra_screen(
        &mut self,
        source: &Picture,
        recon: &Picture,
        block: &Block,
    ) -> Option<(f32, f32)> {
        if !self.prices_final_candidates() {
            return None;
        }
        let sse =
            self.coder()
                .final_intra_screen((source, recon), (block.x, block.y), block.size());
        Some((sse as f32, self.mode_bits(block, &PredictionMode::IntraDc)))
    }

    /// Luma at the block's one transform, as the key-frame planner prices
    /// leaves (`BlockCoder::final_luma_cost`, with the frame's texture-energy
    /// term while on), plus λ times the mode bits.
    fn final_coded_cost(
        &mut self,
        source: &Picture,
        reference: &Picture,
        block: &Block,
        candidate: nc_encoder::FinalCandidate,
    ) -> Option<f32> {
        if !self.prices_final_candidates() {
            return None;
        }
        let (inter, mode) = match candidate {
            nc_encoder::FinalCandidate::Inter(mv) => {
                (Some((reference, to_av2(mv))), PredictionMode::Inter(mv))
            }
            nc_encoder::FinalCandidate::Intra => (None, PredictionMode::IntraDc),
        };
        let psy = self.psy_rd;
        let (distortion, bits) =
            self.coder()
                .final_luma_cost(source, (block.x, block.y), block.size(), inter, psy)?;
        Some(distortion + self.lambda() * (bits as f32 + self.mode_bits(block, &mode)))
    }

    fn set_psy_rd(&mut self, psy: Option<nc_encoder::PsyRd>) {
        self.psy_rd = psy;
    }

    /// Random decisions and lossless coding bypass the pricing.
    fn prices_final_candidates(&self) -> bool {
        self.random.is_none() && self.qindex != 0
    }

    fn mv_seeds(&mut self, block: &Block, out: &mut Vec<Mv>) {
        let ranked = self.ranked_drl_entries();
        if let Ok(candidates) = self.coder().candidates(block.x, block.y, block.size()) {
            let derived = candidates.derived();
            out.extend(
                derived[ranked.min(derived.len())..]
                    .iter()
                    .map(|&v| to_engine(v)),
            );
        }
    }

    fn mode_bits(&self, block: &Block, mode: &PredictionMode) -> f32 {
        let Some(coder) = self.coder.as_ref() else {
            return 0.0;
        };
        let is_inter = matches!(mode, PredictionMode::Inter(_));
        let type_bits = if self.key {
            0.0
        } else {
            coder.prediction_type_bits(block.x, block.y, block.size(), is_inter)
        };
        let PredictionMode::Inter(mv) = *mode else {
            return type_bits;
        };
        inter_mode_bits(
            type_bits,
            coder.candidates(block.x, block.y, block.size()).ok(),
            mv,
        )
    }

    fn inter_mode_pricer(&self, block: &Block) -> impl Fn(&Self, &Block, Mv) -> f32 + use<> {
        let (type_bits, candidates) = self.coder.as_ref().map_or((0.0, None), |coder| {
            let type_bits = if self.key {
                0.0
            } else {
                coder.prediction_type_bits(block.x, block.y, block.size(), true)
            };
            (
                type_bits,
                coder.candidates(block.x, block.y, block.size()).ok(),
            )
        });
        move |_, _, mv| inter_mode_bits(type_bits, candidates, mv)
    }

    fn supports_intra_leaf_cost(&self) -> bool {
        true
    }

    fn intra_leaf_cost(&mut self, source: &Picture, block: &Block) -> Option<f32> {
        let cost = self
            .coder()
            .intra_leaf_cost(source, (block.x, block.y), block.size())
            .expect("key-frame leaves are codable");
        Some(cost as f32)
    }

    /// The cheapest inter leaf at the current probabilities
    /// ([`BlockCoder::cheapest_leaf_bits`]), as AV1 and VP9 report it.
    /// Without it a split paid only its partition symbols, so still and
    /// easy content split for prediction gains worth under a bit. `J_real`
    /// (k 0.1, dCPU -0.3%: x86 instructions -0.5% at CBR 600) TRAIN BETTER
    /// -0.5% (full -0.3% / low -0.7%; bodycam -1.3% / -1.6%), no guard,
    /// periodic-key pulse -0.08 dB; VAL (11 clips, full gate) +0.0%
    /// (pan -0.7%, static +1.5%), no guard.
    fn planner_leaf_bits(&self) -> f32 {
        self.coder
            .as_ref()
            .map_or(0.0, BlockCoder::cheapest_leaf_bits)
    }

    fn partition_bits(&self, node: &Block, split: bool) -> f32 {
        self.coder.as_ref().map_or(0.0, |coder| {
            coder.partition_bits(node.x, node.y, node.size(), split)
        })
    }

    fn rate_model(&self) -> nc_encoder::RateModel {
        RATE_MODEL
    }

    fn rate_control_quantizer_step(&self, quantizer: u32) -> f64 {
        f64::from(crate::transform::quantizer_step_q3(
            quantizer.min(MAX_QINDEX) as u8,
        )) / 8.0
    }

    fn set_rate_control_enabled(&mut self, enabled: bool) {
        self.rate_control = enabled;
    }

    fn set_encoder_info(&mut self, payload: Option<Vec<u8>>) {
        self.encoder_info = payload;
    }

    /// The sequence header's level from the next key frame on covers
    /// `rate`'s peak (`level.rs`).
    fn set_stream_rate(&mut self, rate: Option<nc_encoder::StreamRate>) {
        self.signalling.max_bitrate_bps = rate.map(|rate| rate.peak_bps);
    }

    fn set_frame_params(&mut self, params: &nc_encoder::ParamOverrides) {
        self.params = ToolParams::from_overrides(params);
        self.intra_stage = nc_encoder::IntraStage::from_overrides(params);
        self.gates = nc_encoder::GateParams::from_overrides(params);
    }

    fn set_noise_sigma(&mut self, sigma: f32) {
        self.noise_sigma = sigma;
    }

    fn begin_frame(&mut self, plan: &FramePlan) {
        self.cdef_outcome.begin_picture();
        // A recode starts over: an abandoned attempt's measurement must not
        // reach the commit (a lossless recode measures none).
        self.frame_chroma_error_ratio = None;
        self.key = plan.frame_type == FrameType::Key;
        self.references = plan.references;
        self.qindex = self.frame_qindex(plan);
        self.quant_deltas = self.frame_quant_deltas();
        self.frame_filter = self.choose_frame_filter();
        let inter_tx = InterTxTypes::from_param(self.params.inter_tx_types);
        // Lossless intra blocks infer DCT (WHT) whatever the set.
        self.tx_set = if self.qindex == 0 {
            TxSetMode::IntraDct
        } else if !self.key && inter_tx == InterTxTypes::Full {
            TxSetMode::Full
        } else if self.params.intra_tx_types >= 0.5 {
            TxSetMode::IntraDctAdst
        } else {
            TxSetMode::IntraDct
        };
        let policy = |value: f32| match value.round() as u8 {
            0 => SplitPolicy::Never,
            1 => SplitPolicy::RateDistortion,
            _ => SplitPolicy::Always,
        };
        let (split, intra_split, intra_type_retry) = if self.key {
            let split = policy(self.params.tx_split);
            (split, split, true)
        } else {
            (
                policy(self.params.p_tx_split),
                policy(self.params.p_intra_tx_split),
                self.params.p_intra_type_retry >= 0.5,
            )
        };
        let qm_levels = frame_qm_levels(self.qindex, &self.params);
        let options = CoderOptions {
            adaptive_cdf: self.params.cdf_adaptation >= 0.5,
            split,
            intra_split,
            intra_type_retry,
            cfl: cfl_search(&self.params),
            cfl_trial_gate: f64::from(self.params.cfl_trial_gate),
            estimates: if self.params.estimate_adaptation >= 0.5 {
                EstimateModels::Adapting
            } else if self.params.coeff_rate_model >= 0.5 {
                EstimateModels::Modelled
            } else {
                EstimateModels::Frozen
            },
            lambda_per_step_squared: f64::from(self.params.lambda_per_step_squared),
            rounding: self.rounding(),
            quant_deltas: self.quant_deltas,
            qm_levels,
            delta_q: self.frame_delta_q().is_some(),
            filter: self.frame_filter,
            skip_mode: self
                .skip_mode_enabled()
                .then(|| self.params.skip_mode_candidates.round() as usize),
            filter_search: FilterSearch {
                candidates: self.switchable_candidates().unwrap_or(&SMOOTH_CANDIDATE),
                max_gain: f64::from(self.gates.interp_search_max_gain),
                psy_strength: self.psy_strength,
            },
            intra: self.intra_search(),
            plan_chroma: self.params.key_plan_chroma >= 0.5,
            inter_split_min_nonzero: self.params.inter_split_min_nonzero.round() as usize,
            cdef: self.cdef_mode(),
            ccso: self.sequence.ccso,
            tx_set: self.tx_set,
            levels: self.level_coding(),
            tcq_prune_bits: (self.params.tcq_prune_bits > 0.0)
                .then_some(self.params.tcq_prune_bits),
            inter_tx: InterTxSearch {
                candidates: inter_tx.candidates(),
                min_nonzero: self.params.inter_tx_min_nonzero.round() as usize,
            },
            trim: self.trim_options(),
            trellis: self.trellis.filter(|t| t.covers(self.key)).map(|mut t| {
                t.lambda_scale = t.lambda_scale_for(self.key);
                t.max_states = t.states_for(self.key);
                t
            }),
            pre_tx_skip: (self.params.pre_tx_skip >= 0.5).then_some(PreTxSkip {
                energy: self.params.pre_tx_skip_energy,
                score: self.params.pre_tx_skip_score,
                texture_scale: self.params.pre_tx_texture_scale,
                luma_dominant: self.params.pre_tx_luma_dominant >= 0.5,
            }),
            skip_estimate: (self.params.skip_estimate > 0.0).then_some(self.params.skip_estimate),
            chroma_weight: self.chroma_weight(),
            zero_test_texture_scale: (self.params.zero_test_texture_scale > 0.0)
                .then_some(self.params.zero_test_texture_scale),
            trial_distortion: match self.params.trial_distortion.round() as u32 {
                0 => TrialDistortion::Reconstructed,
                1 => TrialDistortion::EstimatedBelow64,
                _ => TrialDistortion::Estimated,
            },
            reference_lists: self.sequence.reference_lists,
        };
        self.start_coder(&options);
    }

    fn begin_superblock(&mut self, x: usize, y: usize) {
        self.coder()
            .begin_superblock(x, y)
            .expect("the engine walks the superblock grid");
    }

    fn write_partition(&mut self, node: &Block, split: bool) {
        self.coder()
            .write_partition(node.x, node.y, node.size(), split)
            .expect("engine quadtrees are expressible in AV2 partitions");
    }

    /// Node trials (`block_coder/node_trial.rs`) for the RD partition
    /// search (`planner.rd_split`).
    const NODE_TRIALS: bool = true;

    fn begin_node_trial(&mut self, node: &Block, recon: &Picture) {
        self.coder()
            .begin_node_trial(((node.x, node.y), node.size()), recon);
    }

    fn begin_node_pricing(&mut self, node: &Block, _recon: &Picture) {
        self.coder()
            .begin_node_pricing(((node.x, node.y), node.size()));
    }

    fn node_trial_cost(&mut self, source: &Picture, recon: &Picture) -> f32 {
        self.coder().node_trial_cost(source, recon)
    }

    fn node_trial_parts(
        &mut self,
        source: &Picture,
        recon: &Picture,
    ) -> Option<nc_encoder::NodeTrialParts> {
        Some(self.coder().node_trial_parts(source, recon))
    }

    fn undo_node_trial(&mut self, recon: &mut Picture) {
        // The coder uses the single reset between a leaf and a split to
        // exchange the before and after model buffers.
        const { assert!(!Self::RECTANGULAR_LEAVES) };
        self.coder().undo_node_trial(recon);
    }

    fn keep_node_candidate(&mut self, recon: &Picture) {
        self.coder().keep_node_candidate(recon);
    }

    fn restore_node_candidate(&mut self, recon: &mut Picture) {
        self.coder().restore_node_candidate(recon);
    }

    fn end_node_trial(&mut self) {
        self.coder().end_node_trial();
    }

    fn last_cu_skipped(&self) -> bool {
        self.coder
            .as_ref()
            .is_some_and(BlockCoder::last_block_skipped)
    }

    fn encode_block(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Picture,
        reference: Option<&Picture>,
        recon: &mut Picture,
    ) {
        let coder = self.coder();
        coder.set_block_offset(decision.qp_offset);
        coder.select_reference(decision.reference.single_index());
        let position = (block.x, block.y);
        match (decision.mode, reference) {
            (PredictionMode::Inter(mv), Some(reference)) => {
                coder.encode_inter(position, block.size(), to_av2(mv), source, reference, recon)
            }
            _ => coder.encode_intra(position, block.size(), source, recon),
        }
        .expect("engine decisions are codable");
        // The engine ranks the next block's primary reference without
        // naming it (only the second reference is selected before its
        // trial): candidates and cached predictions must be rank 0's.
        coder.select_reference(0);
    }

    /// Deblock, then CDEF, then CCSO, the finished reconstruction (it
    /// becomes the reference); CDEF strengths are measured against `source`.
    fn filter_frame(&mut self, source: &Picture, recon: &mut Picture) {
        let delta = self.params.deblock_delta.round() as i8;
        self.deblock = if self.params.deblock < 0.5 || (!self.key && !self.filter_effort.deblock) {
            DeblockParams::OFF
        } else if self.params.deblock_chroma < 0.5 {
            DeblockParams::from_qindex(self.qindex)
                .with_delta(delta)
                .luma_only()
        } else {
            DeblockParams::from_qindex(self.qindex).with_delta(delta)
        };
        if self.deblock.is_on() {
            let params = self.deblock;
            let coder = self.coder.as_mut().expect("filtering runs inside a frame");
            coder.deblock(recon, params, &mut self.deblock_map);
        }
        let ccso = self.sequence.ccso && self.qindex != 0;
        if ccso {
            self.ccso_source
                .fill_from(&recon.plane(nc_common::PlaneIndex::Y).view());
        }
        self.cdef = if self.params.cdef >= 0.5 {
            let coder = self.coder.as_mut().expect("filtering runs inside a frame");
            let params = coder.cdef(source, recon, self.key, &mut self.cdef_scratch);
            let (sets, searched, filtered) = coder.cdef_choices();
            // A filter block with no unit to filter costs the search
            // nothing: it is not counted as searched.
            self.cdef_outcome.observe(
                sets,
                |block| searched && filtered[block] > 0.0,
                |set| set.is_some_and(|set| set != cdef::StrengthSet::OFF),
                |block| 1.0 - filtered[block],
            );
            params
        } else {
            CdefParams::OFF
        };
        self.ccso = if ccso {
            let coder = self.coder.as_mut().expect("filtering runs inside a frame");
            coder.ccso(source, recon, &self.ccso_source, &self.dsp)
        } else {
            CcsoParams::OFF
        };
        let measures_ratio = match self.chroma_policy {
            Some(policy) => policy.reads_error_ratio(),
            None => {
                self.params.chroma_weight_adapt > 0.0 || self.params.chroma_delta_gap_slope > 0.0
            }
        };
        if measures_ratio && self.qindex != 0 {
            self.frame_chroma_error_ratio = nc_encoder::plane_error_ratio(&self.dsp, source, recon);
        }
    }

    fn end_frame(&mut self) -> Vec<u8> {
        let FinishedTile {
            bytes: tile,
            models,
            random,
        } = self.coder.take().expect("frame in progress").finish();
        self.random = random;
        // Only inter pictures pass their CDFs on. AVM would also inherit a
        // key picture's, but dav2d (237229e) derives no primary reference
        // from a list holding only key pictures and decodes such a frame
        // from the defaults; inheriting from inter pictures alone keeps the
        // decoders in agreement.
        let passes_context = self.cross_frame_cdf() && !self.key;
        self.frame_context = models.filter(|_| passes_context).map(|mut models| {
            models.restart_adaptation();
            Rc::from(models)
        });
        let adaptive_cdf = self.params.cdf_adaptation >= 0.5;
        let qm_levels = frame_qm_levels(self.qindex, &self.params);
        let packet = if self.key {
            self.sequence.level = crate::level::seq_level_idx(crate::level::LevelBasis {
                size: (
                    self.sequence.max_width as usize,
                    self.sequence.max_height as usize,
                ),
                frame_rate: self.signalling.frame_rate,
                fixed_qindex: (!self.rate_control).then_some(u32::from(self.qindex)),
                max_bitrate_bps: self.signalling.max_bitrate_bps,
                random_decisions: self.random.is_some(),
            });
            packet::key_with_qm(
                &self.sequence,
                KeyframeHeader {
                    order_hint: 0,
                    quantizer: self.qindex,
                    quant_deltas: self.quant_deltas,
                    screen_content: false,
                    transform_select: self.qindex != 0,
                    tx_set: self.tx_set,
                    levels: self.level_coding(),
                    adaptive_cdf,
                    deblock: self.deblock,
                    cdef: self.cdef,
                    ccso: self.ccso,
                    delta_q: self.frame_delta_q(),
                },
                qm_levels,
                &tile,
                (&self.signalling.content, self.encoder_info.as_deref()),
            )
        } else {
            let (reference, refresh_flags) = self.slot_signalling();
            let header = InterHeader {
                order_hint: self.order_hint,
                quantizer: self.qindex,
                quant_deltas: self.quant_deltas,
                transform_select: self.qindex != 0,
                tx_set: self.tx_set,
                levels: self.level_coding(),
                refresh_flags,
                reference,
                second_reference: self.second_slot(),
                adaptive_cdf,
                cross_frame_context: self.inherits_context,
                derived_primary: false,
                deblock: self.deblock,
                cdef: self.cdef,
                ccso: self.ccso,
                filter: self.frame_filter,
                screen_content: false,
                skip_mode: self.skip_mode_enabled(),
                delta_q: self.frame_delta_q(),
            };
            packet::inter_with_qm(
                &self.sequence,
                self.references.position.layer,
                header,
                qm_levels,
                &tile,
            )
        };
        packet.expect("validated AV2 headers")
    }

    fn commit_frame(&mut self) {
        self.cdef_outcome.commit();
        if self.key {
            // Written once per setting, as AV1's (decoders log metadata
            // types they do not know).
            self.encoder_info = None;
        }
        if let Some(ratio) = self.frame_chroma_error_ratio.take() {
            self.chroma_error_ratio = Some(ratio);
        }
        let refresh = if self.key {
            REFRESH_ALL
        } else {
            self.slot_signalling().1
        };
        if let Some(physical) = self.physical.as_mut() {
            if self.key {
                *physical = PhysicalSlots::AFTER_KEY;
            } else if refresh != 0 {
                physical.commit(self.references.refresh.0, refresh.trailing_zeros() as u8);
            }
        }
        let context = self.frame_context.take();
        self.display_order = self.current_display_order();
        for (slot, slot_context) in self.slot_contexts.iter_mut().enumerate() {
            if refresh & (1 << slot) != 0 {
                slot_context.clone_from(&context);
                self.slot_display_orders[slot] = self.display_order;
            }
        }
        // A key frame has order hint 0, so the next inter frame's is 1.
        self.order_hint = if self.key {
            1
        } else {
            (self.order_hint + 1) & ((1 << self.sequence.order_hint_bits) - 1)
        };
    }
}

/// The chroma AC `delta_q` (within `range`) that puts chroma's step at frame
/// qindex `qindex` nearest the engine chroma policy's step
/// (`nc_encoder::chroma_policy`; [`pixel_step`] is in its sample units).
fn policy_chroma_delta(
    policy: nc_encoder::chroma_policy::ChromaPolicy,
    qindex: u32,
    range: std::ops::RangeInclusive<i32>,
) -> i32 {
    let step = |delta: i32| {
        crate::block_coder::pixel_step((qindex as i32 + delta).clamp(0, MAX_QINDEX as i32) as u8)
    };
    // AV2's `pixel_step` is already in the policy's sample-step unit.
    policy.closest_step_delta(range, 1.0, step)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_common::PlaneIndex;
    use nc_encoder::{Encoder, FrameRate, ParamOverrides, RateControlConfig};

    fn config() -> EncoderConfig {
        EncoderConfig {
            codec: Codec::Av2,
            width: 16,
            height: 16,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 0,
            intra_period: 30,
            temporal_layers: 1,
            block_log2: 3,
            key_qp_offset: None,
            signal: nc_encoder::StreamSignal::default(),
            // The tests code repeated pictures.
            params: ParamOverrides::default().coding_every_frame(),
        }
    }
    fn bytes(picture: &Picture) -> Vec<u8> {
        let mut bytes = Vec::new();
        nc_common::yuv::write_frame(&mut bytes, picture).unwrap();
        bytes
    }
    #[test]
    fn shared_engine_keyframes_and_written_input() {
        let mut encoder = Encoder::<Av2Backend>::new(config()).unwrap();
        let mut decoder = crate::Decoder::default();
        for frame in 0..4 {
            let picture = encoder.source_mut();
            for plane in PlaneIndex::ALL {
                let mut view = picture.plane_mut(plane).view_mut();
                for y in 0..view.height() {
                    view.row_mut(y).fill(60 + frame * 4);
                }
            }
            let source = bytes(encoder.source_mut());
            if frame == 2 {
                encoder.request_keyframe();
            }
            let encoded = encoder.encode_written();
            assert_eq!(
                encoded.metadata.frame_type == FrameType::Key,
                frame == 0 || frame == 2
            );
            let decoded = decoder.decode(&encoded.data).unwrap();
            assert_eq!(bytes(&decoded), bytes(encoder.reconstruction()));
            assert_eq!(bytes(&decoded), source);
        }
    }
    /// Every quantizer (lossless to coarsest) and both entropy modes: a
    /// packet the decoder rejects leaves its references untouched, so the
    /// stream decodes on to the encoder's reconstruction across a forced key.
    #[test]
    fn rejected_packets_keep_the_reference_at_every_quantizer() {
        for quantizer in [0, 1, 100, 200, 255] {
            for cdf_adaptation in [0.0, 1.0] {
                let mut config = config();
                config.quantizer = quantizer;
                config.params.set("av2.cdf_adaptation", cdf_adaptation);
                let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
                let mut decoder = crate::Decoder::default();
                let mut source = Picture::new(16, 16, 0).unwrap();
                for index in 0..7 {
                    for plane in PlaneIndex::ALL {
                        let mut view = source.plane_mut(plane).view_mut();
                        for y in 0..view.height() {
                            for (x, pixel) in view.row_mut(y).iter_mut().enumerate() {
                                *pixel = ((y * 11 + x * 37 + (index / 2) * 23) % 256) as u8;
                            }
                        }
                    }
                    if index == 4 {
                        encoder.request_keyframe();
                    }
                    let packet = encoder.encode(&source);
                    assert!(decoder.decode_ref(&[0]).is_err());
                    assert!(decoder.decode(&[]).is_err());
                    let decoded = bytes(decoder.decode_ref(&packet.data).unwrap());
                    assert_eq!(decoded, bytes(encoder.reconstruction()), "q {quantizer}");
                    if quantizer == 0 {
                        assert_eq!(decoded, bytes(&source));
                    }
                }
            }
        }
    }

    #[test]
    fn quantizer_matrix_round_trips_exact_with_and_without_trellis() {
        for trellis in [0.0, 1.0] {
            for (qm_min, qm_max) in [(5.0, 15.0), (8.0, 15.0), (10.0, 10.0)] {
                let mut cfg = config();
                cfg.width = 64;
                cfg.height = 64;
                cfg.quantizer = 140;
                cfg.intra_period = 3;
                cfg.params.set("av2.qm_min", qm_min);
                cfg.params.set("av2.qm_max", qm_max);
                cfg.params.set("av2.qm_chroma_min", qm_min);
                cfg.params.set("av2.qm_chroma_max", qm_max);
                cfg.params.set("quant.trellis", trellis);
                let mut encoder = Encoder::<Av2Backend>::new(cfg).unwrap();
                let mut decoder = crate::Decoder::default();
                for frame in 0..5 {
                    let mut source = Picture::new(64, 64, 0).unwrap();
                    for plane in PlaneIndex::ALL {
                        let mut v = source.plane_mut(plane).view_mut();
                        for y in 0..v.height() {
                            for (x, s) in v.row_mut(y).iter_mut().enumerate() {
                                *s = ((x * 17 + y * 29 + x * y + frame * 7 + plane as usize * 31)
                                    % 256) as u8;
                            }
                        }
                    }
                    let packet = encoder.encode(&source);
                    let decoded = decoder.decode_ref(&packet.data).unwrap_or_else(|e| {
                        panic!("trellis={trellis} qm=({qm_min},{qm_max}) frame={frame}: {e}")
                    });
                    assert_eq!(bytes(decoded), bytes(encoder.reconstruction()));
                }
            }
        }
    }

    #[test]
    fn order_hint_wrap_and_forced_key_keep_reference_chain() {
        let mut config = config();
        config.width = 8;
        config.height = 8;
        config.intra_period = 300;
        let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
        let mut decoder = crate::Decoder::default();
        let mut source = Picture::new(8, 8, 0).unwrap();
        for index in 0..261 {
            source
                .plane_mut(PlaneIndex::Y)
                .view_mut()
                .row_mut(0)
                .fill(index as u8);
            if index == 258 {
                encoder.request_keyframe();
            }
            let packet = encoder.encode(&source);
            assert_eq!(
                packet.metadata.frame_type == FrameType::Key,
                index == 0 || index == 258
            );
            assert_eq!(
                bytes(decoder.decode_ref(&packet.data).unwrap()),
                bytes(&source)
            );
        }
    }

    #[test]
    fn shared_rate_feedback_reconfigures_and_fixed_quantizer_returns() {
        let mut encoder = Encoder::<Av2Backend>::new(config()).unwrap();
        let source = Picture::new(16, 16, 0).unwrap();
        let mut rc = RateControlConfig::new(80_000);
        rc.min_quantizer = Some(40);
        rc.max_quantizer = Some(180);
        encoder.set_rate_control(rc).unwrap();
        let first = encoder.encode(&source);
        assert!((40..=180).contains(&first.metadata.quantizer));
        assert!(encoder.rate_control_stats().is_some());
        rc.target_bps = 40_000;
        encoder.set_rate_control(rc).unwrap();
        let second = encoder.encode(&source);
        assert!((40..=180).contains(&second.metadata.quantizer));
        encoder.disable_rate_control();
        assert_eq!(encoder.encode(&source).metadata.quantizer, 0);
        assert!(encoder.rate_control_stats().is_none());
    }
    #[test]
    fn entropy_and_transform_parameters_work_through_shared_engine() {
        for (adaptation, split) in [(0.0, 0.0), (1.0, 1.0), (1.0, 2.0)] {
            let mut config = config();
            config.quantizer = 0;
            config.params.set("av2.cdf_adaptation", adaptation);
            config.params.set("av2.tx_split", split);
            let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
            let mut decoder = crate::Decoder::default();
            let mut source = Picture::new(16, 16, 0).unwrap();
            for frame in 0..3 {
                for y in 0..16 {
                    for (x, pixel) in source
                        .plane_mut(PlaneIndex::Y)
                        .view_mut()
                        .row_mut(y)
                        .iter_mut()
                        .enumerate()
                    {
                        *pixel = ((x + frame) * 17 + y * 11) as u8;
                    }
                }
                let packet = encoder.encode(&source);
                assert_eq!(
                    bytes(decoder.decode_ref(&packet.data).unwrap()),
                    bytes(&source)
                );
            }
        }
    }

    #[test]
    fn shared_scene_controls_insert_keys_without_changing_disabled_packets() {
        let mut baseline = Encoder::<Av2Backend>::new(config()).unwrap();
        let mut default_packets = Vec::new();
        for enabled in [false, true] {
            let mut config = config();
            config.width = 64;
            config.height = 64;
            config.params.set("scene.detect", f32::from(enabled));
            config.params.set("rate.cadence_fixed_qp", 0.0);
            assert!(Av2Backend::new(&config).is_ok());
            if !enabled {
                let mut plain = config.clone();
                plain.params = ParamOverrides::default().coding_every_frame();
                plain.params.set("rate.cadence_fixed_qp", 0.0);
                baseline = Encoder::<Av2Backend>::new(plain).unwrap();
            }
            let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
            let mut decoder = crate::Decoder::default();
            for frame in 0..12 {
                for plane in PlaneIndex::ALL {
                    let mut view = encoder.source_mut().plane_mut(plane).view_mut();
                    for y in 0..view.height() {
                        view.row_mut(y).fill(if frame < 8 { 40 } else { 210 });
                    }
                }
                let source = encoder.source_mut().clone();
                if frame == 11 {
                    encoder.request_keyframe();
                    baseline.request_keyframe();
                }
                let encoded = encoder.encode_written();
                assert_eq!(
                    encoded.metadata.frame_type == FrameType::Key,
                    frame == 0 || frame == 11 || (enabled && frame == 8)
                );
                assert_eq!(
                    bytes(decoder.decode_ref(&encoded.data).unwrap()),
                    bytes(&source)
                );
                if !enabled {
                    assert_eq!(encoded.data, baseline.encode(&source).data);
                    default_packets.push(encoded.data);
                } else if frame < 8 {
                    assert_eq!(encoded.data, default_packets[frame]);
                }
            }
        }
        let mut invalid = config();
        invalid.params.set("scene.detect", 2.0);
        assert!(Av2Backend::new(&invalid).is_err());
    }

    #[test]
    fn scene_analysis_preserves_references_across_drops_and_forced_keys() {
        let mut config = config();
        config.width = 64;
        config.height = 64;
        config.params.set("scene.detect", 1.0);
        config.params.set("scene.min_key_interval", 300.0);
        let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
        let mut decoder = crate::Decoder::default();
        let mut rc = RateControlConfig::new(1_000);
        rc.frame_drop = true;
        rc.buffer_ms = 1000;
        rc.min_quantizer = Some(1);
        rc.max_quantizer = Some(2);
        encoder.set_rate_control(rc).unwrap();
        let mut dropped = 0;
        let mut previous = Vec::new();
        for frame in 0..10 {
            for plane in PlaneIndex::ALL {
                let mut view = encoder.source_mut().plane_mut(plane).view_mut();
                for y in 0..view.height() {
                    for (x, pixel) in view.row_mut(y).iter_mut().enumerate() {
                        *pixel = (x * 17 + y * 31 + (x * y + 1) * (frame + 1) * 53) as u8;
                    }
                }
            }
            if frame == 6 {
                encoder.request_keyframe();
            }
            let encoded = encoder.encode_written();
            if frame == 6 {
                assert!(!encoded.metadata.dropped);
                assert_eq!(encoded.metadata.frame_type, FrameType::Key);
            }
            if encoded.metadata.dropped {
                dropped += 1;
                assert_eq!(encoded.data, [] as [u8; 0]);
                assert_eq!(bytes(encoder.reconstruction()), previous);
            } else {
                let decoded = decoder.decode_ref(&encoded.data).unwrap();
                assert_eq!(bytes(decoded), bytes(encoder.reconstruction()));
                previous = bytes(decoded);
            }
        }
        assert!(
            dropped > 0,
            "fixture must drop frames before forced refresh"
        );
    }

    #[test]
    fn deblocked_reconstruction_is_the_decoded_picture_and_the_reference() {
        let mut recons = Vec::new();
        for deblock in [0.0, 1.0] {
            let mut config = config();
            config.width = 64;
            config.height = 48;
            config.quantizer = 210;
            config.params.set("av2.deblock", deblock);
            let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
            let mut decoder = crate::Decoder::default();
            let mut source = Picture::new(64, 48, 0).unwrap();
            for frame in 0..4 {
                for plane in PlaneIndex::ALL {
                    let mut view = source.plane_mut(plane).view_mut();
                    for y in 0..view.height() {
                        for (x, pixel) in view.row_mut(y).iter_mut().enumerate() {
                            *pixel = ((x + 2 * frame) * 9 + y * 5 + (x * y) % 23) as u8;
                        }
                    }
                }
                let packet = encoder.encode(&source);
                let decoded = decoder.decode_ref(&packet.data).unwrap();
                assert_eq!(bytes(decoded), bytes(encoder.reconstruction()));
            }
            recons.push(bytes(encoder.reconstruction()));
        }
        assert_ne!(recons[0], recons[1], "the filter must change the picture");
    }

    /// Quantizer matrices weight TCQ's half steps as the decoder does: each
    /// frame (key and inter, every TCQ mode, with the trials' estimated
    /// distortion too) decodes to the encoder's reconstruction, and the
    /// matrices change the stream.
    #[test]
    fn tcq_with_quantizer_matrices_reconstructs_exactly() {
        let packets = |qm: f32, tcq: f32, trial_distortion: f32| {
            let mut config = config();
            (config.width, config.height, config.quantizer) = (96, 64, 140);
            for name in [
                "av2.qm_min",
                "av2.qm_max",
                "av2.qm_chroma_min",
                "av2.qm_chroma_max",
            ] {
                config.params.set(name, qm);
            }
            config.params.set("av2.tcq", tcq);
            config.params.set("av2.trial_distortion", trial_distortion);
            let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
            let mut decoder = crate::Decoder::default();
            (0..4)
                .map(|frame| {
                    let packet = encoder.encode(&moving(96, 64, frame));
                    let decoded = decoder.decode_ref(&packet.data).unwrap();
                    assert_eq!(
                        bytes(decoded),
                        bytes(encoder.reconstruction()),
                        "qm {qm}, tcq {tcq}, trial distortion {trial_distortion}, frame {frame}"
                    );
                    packet.data
                })
                .collect::<Vec<_>>()
        };
        for tcq in [1.0, 2.0] {
            for trial_distortion in [0.0, 2.0] {
                assert_ne!(
                    packets(4.0, tcq, trial_distortion),
                    packets(15.0, tcq, trial_distortion)
                );
            }
        }
    }

    /// Lossless frames code flat matrix levels whatever the settings.
    #[test]
    fn lossless_frames_code_flat_quantizer_matrices() {
        let mut params = ToolParams::default();
        (params.qm_min, params.qm_max) = (2.0, 8.0);
        (params.qm_chroma_min, params.qm_chroma_max) = (3.0, 3.0);
        let flat = crate::transform::FLAT_QM_LEVEL;
        assert_eq!(frame_qm_levels(0, &params), [flat, flat]);
        assert_eq!(frame_qm_levels(1, &params), [2, 3]);
    }

    /// Block AQ codes superblock quantizer deltas (`delta_q`) that our
    /// decoder follows exactly (dequantization and per-block deblocking),
    /// and changes the stream; without AQ the header codes none.
    #[test]
    fn block_qp_streams_reconstruct_exactly_and_differ() {
        let packets = |aq_strength: f32| {
            let mut config = config();
            (config.width, config.height, config.quantizer) = (192, 128, 150);
            config.params.set("rate.aq_strength", aq_strength);
            config.params.set("rate.aq_max_offset", 12.0);
            let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
            let mut decoder = crate::Decoder::default();
            (0..4)
                .map(|frame| {
                    // A flat left half beside the moving pattern.
                    let mut source = moving(192, 128, frame);
                    for plane in PlaneIndex::ALL {
                        let mut view = source.plane_mut(plane).view_mut();
                        let half = view.width() / 2;
                        for y in 0..view.height() {
                            view.row_mut(y)[..half].fill(90 + frame as u8);
                        }
                    }
                    let packet = encoder.encode(&source);
                    let decoded = decoder.decode_ref(&packet.data).unwrap();
                    assert_eq!(bytes(decoded), bytes(encoder.reconstruction()));
                    packet.data
                })
                .collect::<Vec<_>>()
        };
        assert_ne!(packets(0.0), packets(3.0));
    }

    /// The RD partition search (`planner.rd_split`) codes, undoes and
    /// re-codes nodes and puts kept codings back: CDFs, the symbol log,
    /// contexts, the MV bank, deblocking records, CDEF slots and deferred
    /// symbols must come back exactly, so every stream decodes to the
    /// encoder's reconstruction (partial superblocks, superblock deltas,
    /// Slow's tools, a second reference, frames that start recording at the
    /// first trial), and the search changes the stream.
    #[test]
    fn rd_split_streams_roundtrip_and_differ() {
        let variants: [&[(&str, f32)]; 6] = [
            &[("rate.aq_strength", 3.0)],
            &[
                ("av2.tcq", 2.0),
                ("av2.skip_mode", 1.0),
                ("av2.skip_mode_candidates", 6.0),
                ("av2.ref_mv_bank", 1.0),
                ("av2.max_drl_bits", 5.0),
                ("av2.ccso", 1.0),
            ],
            &[("refs.second", 1.0), ("refs.second_full", 1.0)],
            &[("av2.cdef", 1.0)],
            &[("av2.cdef", 0.0), ("av2.interp_switchable", 1.0)],
            &[("av2.parity_hiding", 1.0), ("av2.p_intra_modes", 3.0)],
        ];
        for (width, height) in [(72, 40), (192, 136)] {
            for extra in variants {
                let packets = |rd_split: f32| {
                    let mut config = config();
                    (config.width, config.height, config.quantizer) = (width, height, 150);
                    config.intra_period = 8;
                    config.params.set("planner.rd_split", rd_split);
                    config.params.set("planner.inter_min_log2", 3.0);
                    // The 8x8 inter floor (Default since the AV1 parity
                    // bundle, 5d3ca10bb) settles these bands' leaves before
                    // the RD search sees them; this test is of the search.
                    config.params.set("planner.fine_floor_bias", 0.0);
                    config.params.set("planner.fine_floor_motion_gain", 0.0);
                    config.params.set("planner.fine_floor_camera", 0.0);
                    for &(name, value) in extra {
                        config.params.set(name, value);
                    }
                    let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
                    let mut decoder = crate::Decoder::default();
                    (0..5)
                        .map(|frame| {
                            let source = banded(width, height, frame);
                            let packet = encoder.encode(&source);
                            let decoded = decoder.decode_ref(&packet.data).unwrap();
                            assert_eq!(
                                bytes(decoded),
                                bytes(encoder.reconstruction()),
                                "{width}x{height} {extra:?} frame {frame}"
                            );
                            packet.data
                        })
                        .collect::<Vec<_>>()
                };
                assert_ne!(
                    packets(0.0),
                    packets(1.0),
                    "{width}x{height} {extra:?}: the search changed nothing"
                );
            }
        }
    }

    /// Bands of 16 rows moving apart, so splits pay at band edges.
    fn banded(width: usize, height: usize, frame: usize) -> Picture {
        let mut picture = Picture::new(width, height, 0).unwrap();
        for plane in PlaneIndex::ALL {
            let mut view = picture.plane_mut(plane).view_mut();
            for y in 0..view.height() {
                let shift = if y % 32 < 16 { frame * 3 } else { 0 };
                for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                    let u = x + shift;
                    *sample = ((u * 23 + y * 17 + plane as usize * 47) ^ (u * y / 7)) as u8;
                }
            }
        }
        picture
    }

    /// A pattern scrolling by whole samples, so inter frames use vectors.
    fn moving(width: usize, height: usize, frame: usize) -> Picture {
        let mut picture = Picture::new(width, height, 0).unwrap();
        for plane in PlaneIndex::ALL {
            let mut view = picture.plane_mut(plane).view_mut();
            let (plane_width, plane_height) = (view.width(), view.height());
            for row in 0..plane_height {
                for (col, sample) in view.row_mut(row).iter_mut().enumerate() {
                    let x = (col + 3 * frame) % plane_width;
                    let y = (row + frame) % plane_height;
                    *sample = ((x * 13 + y * 7 + (x * y) % 5) % 256) as u8;
                }
            }
        }
        picture
    }

    /// Packets and reconstructions of 16 moving 64x48 frames at qindex
    /// 160 (key every 7, a requested key at frame 9) with `params`, under
    /// rate control at `bitrate` (bits/s, 200 ms buffer) if given.
    fn coded_sequence(
        params: &[(&str, f32)],
        bitrate: Option<u64>,
    ) -> (
        Vec<Vec<u8>>,
        Vec<Vec<u8>>,
        Option<nc_encoder::RateControlStats>,
    ) {
        let mut config = config();
        (
            config.width,
            config.height,
            config.quantizer,
            config.intra_period,
        ) = (64, 48, 160, 7);
        for &(name, value) in params {
            config.params.set(name, value);
        }
        let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
        if let Some(bps) = bitrate {
            let mut rate = RateControlConfig::new(bps);
            rate.buffer_ms = 200;
            encoder.set_rate_control(rate).unwrap();
        }
        let (mut packets, mut recons) = (Vec::new(), Vec::new());
        for frame in 0..16 {
            if frame == 9 {
                encoder.request_keyframe();
            }
            packets.push(encoder.encode(&moving(64, 48, frame)).data);
            recons.push(bytes(encoder.reconstruction()));
        }
        (packets, recons, encoder.rate_control_stats())
    }

    /// The recode contract (`CodecBackend::RECODE`): coding every frame
    /// twice (`debug.recode_identity`) leaves the stream and the
    /// reconstruction unchanged, with keys, a requested key and rate control.
    #[test]
    fn recoding_every_frame_changes_nothing() {
        for bitrate in [None, Some(150_000)] {
            let once = coded_sequence(&[("debug.recode_identity", 0.)], bitrate);
            let twice = coded_sequence(&[("debug.recode_identity", 1.)], bitrate);
            assert_eq!(once.0, twice.0, "rate {bitrate:?}");
            assert_eq!(once.1, twice.1, "rate {bitrate:?}");
        }
    }

    /// `rate.recode_overflow`: frames that would overflow a small buffer
    /// are coded again, coarser, and still decode to the reconstruction.
    #[test]
    fn overflowing_frames_are_recoded_and_decode_exactly() {
        let (packets, recons, stats) =
            coded_sequence(&[("rate.recode_overflow", 1.)], Some(20_000));
        assert!(stats.unwrap().recoded_frames > 0);
        let mut decoder = crate::Decoder::default();
        for (packet, recon) in packets.iter().zip(&recons) {
            assert_eq!(&bytes(decoder.decode_ref(packet).unwrap()), recon);
        }
    }

    /// Switchable frames (searched filters, and random per-block filters in
    /// random-decision frames, which also pick random fixed filters) decode
    /// to the reconstruction, and the search changes the stream.
    #[test]
    fn switchable_filters_decode_to_the_reconstruction() {
        let fixed = coded_sequence(&[], None).0;
        for params in [
            &[("av2.interp_switchable", 1.0)][..],
            &[
                ("av2.interp_switchable", 2.0),
                ("gate.interp_search_max_gain", 0.25),
            ],
            &[("debug.random_decisions", 5.0)],
            &[("av2.interp_filter", 2.0)],
            &[("av2.interp_filter", 3.0)],
        ] {
            let (packets, recons, _) = coded_sequence(params, None);
            assert_ne!(packets, fixed, "{params:?}");
            let mut decoder = crate::Decoder::default();
            for (packet, recon) in packets.iter().zip(&recons) {
                assert_eq!(
                    &bytes(decoder.decode_ref(packet).unwrap()),
                    recon,
                    "{params:?}"
                );
            }
        }
    }

    /// Skip mode (chosen, and random with random skip-mode DRL indices,
    /// with a deeper list and the bank) decodes to the reconstruction and
    /// changes the stream.
    #[test]
    fn skip_mode_decodes_to_the_reconstruction() {
        let plain = coded_sequence(&[], None).0;
        for params in [
            &[("av2.skip_mode", 1.0)][..],
            &[
                ("av2.skip_mode", 1.0),
                ("av2.max_drl_bits", 5.0),
                ("av2.ref_mv_bank", 1.0),
                ("av2.skip_mode_candidates", 6.0),
            ],
            &[("av2.skip_mode", 1.0), ("debug.random_decisions", 3.0)],
        ] {
            let (packets, recons, _) = coded_sequence(params, None);
            assert_ne!(packets, plain, "{params:?}");
            let mut decoder = crate::Decoder::default();
            for (packet, recon) in packets.iter().zip(&recons) {
                assert_eq!(
                    &bytes(decoder.decode_ref(packet).unwrap()),
                    recon,
                    "{params:?}"
                );
            }
        }
    }

    /// The second reference (`refs.second`): frames after the key name it
    /// as rank 1, blocks choose per block, and our decoder follows (both
    /// rankings, with the bank and long lists, under rate control, and with
    /// skip mode requested, which frames with two references leave off).
    #[test]
    fn second_reference_decodes_to_the_reconstruction() {
        // Against a stream without the Default's reference plan.
        let plain = coded_sequence(&[("structure.unified", 0.0)], None).0;
        for (params, bitrate) in [
            (&[("refs.second", 1.0)][..], None),
            (&[("refs.second", 1.0), ("refs.second_full", 1.0)], None),
            (
                &[
                    ("refs.second", 1.0),
                    ("av2.max_drl_bits", 5.0),
                    ("av2.ref_mv_bank", 1.0),
                ],
                None,
            ),
            (&[("refs.second", 1.0), ("av2.skip_mode", 1.0)], None),
            (&[("refs.second", 1.0)], Some(150_000)),
        ] {
            let (packets, recons, _) = coded_sequence(params, bitrate);
            assert_ne!(packets, plain, "{params:?}");
            let mut decoder = crate::Decoder::default();
            for (packet, recon) in packets.iter().zip(&recons) {
                assert_eq!(
                    &bytes(decoder.decode_ref(packet).unwrap()),
                    recon,
                    "{params:?}"
                );
            }
        }
    }

    /// Sizes that are not whole 8x8 blocks are coded padded and cropped back
    /// by the conformance window; lossless pictures survive exactly.
    #[test]
    fn any_even_size_decodes_at_the_visible_size() {
        for (width, height) in [(66, 34), (18, 10), (2, 2)] {
            for quantizer in [0, 160] {
                let mut config = config();
                config.width = width;
                config.height = height;
                config.quantizer = quantizer;
                let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
                let mut decoder = crate::Decoder::default();
                let mut source = Picture::new(width, height, 0).unwrap();
                for frame in 0..3 {
                    for plane in PlaneIndex::ALL {
                        let mut view = source.plane_mut(plane).view_mut();
                        for y in 0..view.height() {
                            for (x, pixel) in view.row_mut(y).iter_mut().enumerate() {
                                *pixel = ((x + 3 * frame) * 13 + y * 7) as u8;
                            }
                        }
                    }
                    let packet = encoder.encode(&source);
                    let decoded = decoder.decode_ref(&packet.data).unwrap();
                    assert_eq!((decoded.width(), decoded.height()), (width, height));
                    assert_eq!(bytes(decoded), bytes(encoder.reconstruction()));
                    if quantizer == 0 {
                        assert_eq!(bytes(decoded), bytes(&source));
                    }
                }
            }
        }
    }

    /// Explicit (`av2.cfl=1`) and implicit (`av2.cfl=2`) chroma-from-luma
    /// streams decode bit-exactly on the subset (fast) path, across superblock
    /// boundaries, non-64-aligned cropped dimensions, and lossless coding.
    #[test]
    fn cfl_streams_decode_on_the_subset_path() {
        for cfl_mode in [1.0, 2.0] {
            for (width, height, quantizer) in [(128, 96, 140), (66, 34, 150), (72, 40, 0)] {
                let mut config = config();
                config.width = width;
                config.height = height;
                config.quantizer = quantizer;
                config.params.set("av2.cfl", cfl_mode);
                let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
                let mut decoder = crate::Decoder::default();
                let mut source = Picture::new(width, height, 0).unwrap();
                for frame in 0..3 {
                    // Correlate chroma with luma so CfL is picked frequently.
                    {
                        let mut y_view = source.plane_mut(PlaneIndex::Y).view_mut();
                        for y in 0..height {
                            for (x, p) in y_view.row_mut(y).iter_mut().enumerate() {
                                *p = ((x * 5 + y * 3 + frame * 17) as u8).wrapping_add(40);
                            }
                        }
                    }
                    let ch = height / 2;
                    for (plane_idx, sign) in [(PlaneIndex::U, 1_i32), (PlaneIndex::V, -1_i32)] {
                        let mut c_view = source.plane_mut(plane_idx).view_mut();
                        for cy in 0..ch {
                            for (cx, p) in c_view.row_mut(cy).iter_mut().enumerate() {
                                let l = ((cx * 10 + cy * 6 + frame * 17) as u8).wrapping_add(40);
                                let v = 128 + sign * ((i32::from(l) - 128) / 2);
                                *p = v.clamp(16, 240) as u8;
                            }
                        }
                    }
                    let packet = encoder.encode(&source);
                    let decoded = decoder.decode_ref(&packet.data).unwrap();
                    assert_eq!((decoded.width(), decoded.height()), (width, height));
                    let decoded_bytes = bytes(decoded);
                    assert!(
                        decoder.used_subset(),
                        "av2.cfl={cfl_mode} {width}x{height} q={quantizer} frame={frame} fell back to general path"
                    );
                    assert_eq!(
                        decoded_bytes,
                        bytes(encoder.reconstruction()),
                        "av2.cfl={cfl_mode} {width}x{height} q={quantizer} frame={frame}"
                    );
                    if quantizer == 0 {
                        assert_eq!(decoded_bytes, bytes(&source));
                    }
                }
            }
        }
    }

    #[test]
    fn rejects_unknown_params() {
        let mut config = config();
        config.params.set("av2.unknown_tool", 1.0);
        assert!(Encoder::<Av2Backend>::new(config).is_err());
    }
}
