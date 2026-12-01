//! VVC backend callbacks for the ordinary shared-engine partition walk.
use crate::coding_tree::{Allowed, TreeSplit};
use crate::{
    cabac::CabacWriter,
    chroma_qp::ChromaQpTable,
    contexts::Contexts,
    headers, inter,
    inter_intra::InterIntraSearch,
    motion::{Motion, MotionGrid, Mv16},
    recon,
    references::References,
    syntax, transform_tree,
};
use nc_common::{Picture, PlaneIndex};
use nc_dsp::{Dsp, Filter};
use nc_encoder::{
    Block, BlockDecision, Codec, CodecBackend, ConfigError, EncoderConfig, FramePlan, FrameType,
    Mv, PartitionShape, PredictionMode, ReferenceChoice, ShapeSet, StaticSkipTest,
    copy_zero_vector_prediction, holds_second_reference,
};

mod alf_search;
mod block_qp;
mod coded_snapshot;
mod cu_trial;
mod final_cost;
mod motion_choice;
mod node_trial;
mod sao_search;

use alf_search::{AlfSearch, AlfSearchParams, AlfSkip};
use sao_search::{SaoSearch, SaoSearchParams};

nc_encoder::param_group! {
    /// Directional intra search budget for the VVC backend.
    pub struct VvcParams("vvc") {
        chroma_search: 1.0, [0.0, 1.0], "Enable full RD selection among derived and four explicit chroma directions",
        chroma_search_inter: 1.0, [0.0, 1.0],
            "with vvc.chroma_search, 1 also searches the chroma direction of P-picture intra CUs (0: key pictures only): more search",
        chroma_rd_candidates: 0.0, [0.0, 5.0],
            "with vvc.chroma_search, full RD only for this many chroma directions, the cheapest by the SATD of both planes' predictions plus √λ times their bits (VVenC's chroma pre-selection; 0: all five): lower is faster, coarser chroma",
        // 3 from a step-4 sweep vs 8 from step 2 on key frames: key frames
        // -32% instructions; staged TRAIN (k 0.1) J full +0.1%, low +0.0%,
        // J_real -0.2%, no guard, periodic-key pulse -0.03 dB.
        angular_candidates: 3.0, [0.0, 63.0], "Additional angular modes retained by shared SATD shortlist for full RD; 0 keeps four core modes, 63 is exhaustive",
        angular_step: 4.0, [1.0, 8.0],
            "the SATD shortlist's first pass visits every Nth angular direction (a power of two), then refines around the kept ones at half the distance down to one: higher is faster",
        // P-frame intra CUs mostly repair occlusions and brightness changes,
        // where few directions matter: 3 candidates from a step-4 sweep vs
        // 8 from step 2, staged TRAIN (k 0.1): P frames -7.6% instructions,
        // quality +0.1% (proxy-6 J full +0.1%, low +0.2%), J_real -0.6%, no
        // guard, periodic-key pulse 0.00 dB.
        inter_angular_candidates: 3.0, [0.0, 63.0],
            "vvc.angular_candidates for intra CUs in P frames",
        inter_angular_step: 4.0, [1.0, 8.0],
            "vvc.angular_step for intra CUs in P frames",
        rd_candidates: 0.0, [0.0, 16.0],
            "full-RD directions per key-frame intra leaf: the cheapest this many by the SATD proxy among the core modes and the angular shortlist (0: all of them): lower is faster",
        rd_proxy_margin: 0.0, [0.0, 2000.0],
            "full-RD directions per key-frame intra leaf are only those whose SATD proxy is within this many ‰ of the cheapest (0: no margin, every shortlisted direction): lower is faster",
        inter_rd_candidates: 0.0, [0.0, 16.0],
            "vvc.rd_candidates for intra CUs in P frames",
        // Off until screened (docs/handoff/vvc.md "Intra multi-type tree").
        shape_inherited_modes: 0.0, [0.0, 4.0],
            "key pictures with vvc.intra_mtt: a shape's part searches planar, DC, its MPMs and this many best directions of the square leaf it splits, instead of the angular sweep (0: the full search): lower is faster",
        shape_rd_candidates: 0.0, [0.0, 16.0],
            "with vvc.shape_inherited_modes, full-RD directions per shape part: the cheapest this many by the SATD proxy (0: all of them): lower is faster",
        split_inherited_modes: 0.0, [0.0, 4.0],
            "key pictures, under the key RD partition search: a quadrant of a square leaf searched just before searches planar, DC, its MPMs and this many best directions of that leaf, with vvc.shape_rd_candidates of them in full RD, instead of the angular sweep (0: the full search): lower is faster",
        intra_rounding: recon::INTRA_ROUNDING_512THS, [0.0, 256.0],
            "intra quantiser rounding offset (1/512 step, HM 171; 256 rounds to nearest): lower widens the dead zone",
        inter_rounding: recon::INTER_ROUNDING_512THS, [0.0, 256.0],
            "inter luma quantiser rounding offset (1/512 step; HEVC's 128, HM 85): lower widens the dead zone",
        chroma_inter_rounding: recon::INTER_ROUNDING_512THS, [0.0, 256.0],
            "inter chroma quantiser rounding offset (1/512 step): higher keeps more colour detail",
        // HEVC Default's 4: there, +0.5% / +0.75% PSNR-YUV / VMAF BD vs 2
        // for -2.7% instructions; SAO statistics are 18% of a VVC P frame
        // at every row (pan_jaad_0101 300 kbps, callgrind).
        // Default off until screened (docs/handoff/vvc.md "vvc-quality3").
        dep_quant: 0.0, [0.0, 1.0],
            "1 codes every slice with dependent quantisation (sps_dep_quant_enabled_flag): two interleaved quantisers chosen by a four-state search, instead of the trellis and sign hiding: finer reconstruction for the bits, more search",
        dep_quant_lambda_scale: 1.0, [0.25, 2.0],
            "with vvc.dep_quant, multiple of the mode-decision λ its search trades bits at: higher drops more levels",
        dep_quant_chroma_scale: 0.25, [0.0, 2.0],
            "with vvc.dep_quant, a further multiple of that λ for chroma (the plain chroma quantiser keeps a fine dead zone): lower keeps more colour",
        dep_quant_survivors: 4.0, [1.0, 4.0],
            "with vvc.dep_quant, survivors the coded blocks' level search keeps per position, luma then (vvc.dep_quant_chroma_survivors) chroma: 4 is the exact four-state search, fewer keep the cheapest: less search, coarser levels",
        dep_quant_chroma_survivors: 4.0, [1.0, 4.0],
            "with vvc.dep_quant, survivors the coded chroma blocks' level search keeps (as vvc.dep_quant_survivors)",
        dep_quant_decide_survivors: 0.0, [0.0, 4.0],
            "with vvc.dep_quant, the decisions' trial blocks (directions, ISP, MTS, LFNST, chroma) also choose their levels by the dependent quantiser's search, keeping this many of its four survivors per position (0: plain quantiser): decisions weigh what is coded; more survivors, more exact and more search",
        // 1 since the search prices each survivor's own contexts: 0.75-1.25
        // are flat on keys, and the old 0.5 made up for the old rate model
        // (docs/handoff/vvc.md "Intra tools").
        dep_quant_key_scale: 1.0, [0.0, 2.0],
            "with vvc.dep_quant, a further multiple of that λ on key pictures (as vvc.trellis_key_lambda_scale)",
        // Default off until screened (docs/handoff/vvc.md "ISP").
        isp: 0.0, [0.0, 1.0],
            "1 enables intra sub-partitions (sps_isp_enabled_flag): intra CUs from 8x8 may code their luma as four strips or columns, each predicted from the one before: sharper intra, a second RD pass per such CU",
        isp_inter: 0.0, [0.0, 1.0],
            "with vvc.isp, 1 also tries sub-partitions on intra CUs of P pictures (they still code the flag): more search",
        isp_modes: 1.0, [1.0, 2.0],
            "with vvc.isp, the whole-CU directions tried as sub-partitions: 1 the best, 2 also the runner-up (more search)",
        isp_residual_gate: 0.0, [0.0, 1.0],
            "with vvc.isp, 1 tries sub-partitions only on CUs whose best whole-CU direction codes a luma residual (VVenC's fast ISP: sub-partitions must code one): faster key pictures, a few CUs lose ISP",
        // Default off until screened (docs/handoff/vvc.md "vvc-quality4").
        affine: 0.0, [0.0, 2.0],
            "affine motion (sps_affine_enabled_flag): 0 off, 1 4-parameter models (zoom and rotation), 2 also 6-parameter; CUs from 8x8 may merge an affine model from their neighbours and CUs from 16x16 may code one, predicted per 4x4 sub-block: sharper motion, more search",
        affine_merge: 1.0, [0.0, 1.0],
            "with vvc.affine, 1 tries the sub-block merge candidates of every inter CU from 8x8: more search",
        affine_amvp: 1.0, [0.0, 1.0],
            "with vvc.affine, 1 fits an affine model to inter CUs from 16x16 (Gauss-Newton steps on the prediction's gradients): more search",
        affine_iterations: 4.0, [1.0, 8.0],
            "with vvc.affine_amvp, Gauss-Newton steps per start model: higher fits better, more search",
        // 0.4 keeps 68% of the fitted models' SATD gain (weighted by their
        // CUs' cost) at 11% of the inter area (bodycam_bc1, antare,
        // airport, crowd_mot17_09, 30 f at 300 kbps; docs/handoff/vvc.md).
        affine_amvp_gate: 0.4, [0.0, 4.0],
            "with vvc.affine_amvp, fit affine models only to CUs whose vector predicts them worse than this luma SATD per sample over √λ: lower fits more CUs, more search",
        // 0.1 keeps 90% of the merged models' SATD gain (weighted as for
        // the AMVP gate) at 83% of the candidate area.
        affine_merge_gate: 0.1, [0.0, 4.0],
            "with vvc.affine_merge, try sub-block merge candidates only on CUs whose vector predicts them worse than this luma SATD per sample over √λ: lower tries more CUs, more search",
        alf: 0.0, [0.0, 1.0],
            "1 enables the luma adaptive loop filter: per CTB off, one of the 16 fixed filter sets or (vvc.alf_aps) the picture's signalled filters, chosen by squared error and rate: sharper, more filter work",
        // On everywhere it tripped the worst-1% NEG guard (proxy-6 +3.6,
        // bodycam_antare_0815 +14.7%: its fast-motion P frames are coded
        // mostly intra). With the intra-dense gate (`inter_intra`), on the
        // tuned Default (7acc741f), staged TRAIN J_real at k 0.1: BETTER,
        // -0.5% (quality full +0.2% / low +0.1%, worst-1% NEG +0.4%, antare
        // +2.3%), no guard, periodic-key pulse +0.02 dB; VAL BETTER, -0.6%
        // (full +0.2% / low +0.1%); long GOP no drift. CPU x86 -3.8%,
        // Jetson -8.1% / -9.0% (crowd_mot17_09 / bodycam_bc1, CBR 300).
        coarse_inter_intra: 1.0, [0.0, 1.0],
            "1 gives P-frame intra CUs full RD over planar, DC, pure horizontal/vertical and the MPMs only (no angular sweep) outside intra-dense pictures: faster, coarser intra",
        // Skips the full RD (quantise, reconstruct, price) of the coarse
        // set's directions the SATD proxy ranks below the N cheapest: in
        // pictures that are not intra-dense, P intra CUs mostly repair
        // occlusions and brightness changes, where the proxy's order
        // rarely loses the RD winner by much (HEVC Default keeps one).
        // Jetson cycles (CBR 600, 150 f, crowd / bodycam / static): 1
        // -3.9 / -4.0 / -1.4%, 2 -3.4 / -3.2 / -1.3%. Default 2 (`DEFAULT_PARAMS`).
        coarse_rd_candidates: 0.0, [0.0, 10.0],
            "with vvc.coarse_inter_intra, full RD only for this many of the core modes and MPMs, the cheapest by the SATD proxy (HEVC Default codes its single cheapest; 0: all of them): lower is faster, coarser intra",
        inter_intra_estimated_only: 0.0, [0.0, 1.0],
            "with vvc.coarse_inter_intra, 1 codes P-frame intra CUs outside intra-dense pictures with DC (chroma derived) where DC intra beat inter outright, keeping the coarse search for those the engine's directional estimate chose: faster, coarser intra",
        inter_intra_dc_only: 0.0, [0.0, 1.0],
            "1 codes P-frame intra CUs outside intra-dense pictures with DC and the derived chroma direction, without a search (HEVC's hevc.inter_intra_dc_only; overrides vvc.coarse_inter_intra): faster, coarser intra",
        // 0.3: see `inter_intra` (worst frames 56-99% intra, crowd and
        // bodycam_bc1 P pictures below 30%).
        coarse_intra_dense_share: 0.3, [0.0, 1.0],
            "with vvc.coarse_inter_intra or vvc.inter_intra_dc_only, P-frame intra CUs keep the ranked search once intra CUs cover more than this share of the picture so far (or of the previous P picture): lower protects more fast-motion pictures and saves less; 1 never",
        pre_transform_zero_scale: recon::PRE_TRANSFORM_ZERO_SCALE, [1.0, 4.0],
            "inter residual SAD zero-bound multiplier before transform: 1 exact, higher skips near-zero detail for speed; intra unchanged",
        zero_residual_texture: 0.0, [0.0, 8.0],
            "inter transform blocks (square, 8 to 32) past the SAD zero bound skip the transform when their residual energy predicts all-zero levels (nc_encoder::residual_quantises_to_zero, AV2's av2.zero_test_texture_scale): the AC energy allowance in squared zero limits, 0 off; higher skips more, drops more small levels",
        fast_forward: 0.0, [0.0, 1.0],
            "1 computes 16- and 32-point forward DCT rows with staged butterflies and skips proven-zero column groups (HEVC Default's hevc.fast_forward16/32): faster, approximate coefficients",
        shave_gap: 8.0, [0.0, 16.0],
            "drop trailing ±1 levels that are at least this many scan positions past the previous level (SVT shave_coeff, HEVC's hevc.shave_gap; 0 off): lower drops more",
        // The per-unit keep/drop check of docs/handoff/vvc.md (Fable gap
        // diagnosis: teacher-forced P bits fell 13-35 points at 1.5).
        unit_zero_rd: 0.0, [0.0, 4.0],
            "P pictures: a coded transform unit whose squared error with no residual is within this many λ times its coefficient bits (plus one) of its coded error codes no residual (0 off; not with dependent quantisation): higher drops more residual",
        unit_zero_rd_max_levels: 1024.0, [1.0, 1024.0],
            "with `vvc.unit_zero_rd`, only units with at most this many nonzero levels are checked: lower is faster, checks fewer units",
        trellis_round_up: 1.0, [0.0, 1.0],
            "with quant.trellis, 1 lets a level rise to the nearest above the dead-zone quantiser's (HEVC's trellis); 0 only lowers levels: cheaper, keeps the dead zones",
        trellis_key_lambda_scale: 1.0, [0.0, 2.0],
            "with quant.trellis and quant.trellis_key, a further multiple of the trellis λ on key pictures: lower keeps more of the key's levels (the copies after a key inherit its quality)",
        key_qp_offset_delta: 0.0, [-6.0, 6.0],
            "added to the intra-period-derived fixed-QP key-frame QP offset (HEVC's hevc.key_qp_offset_delta): higher spends more on key frames",
        chroma_qp_offset: CHROMA_QP_OFFSET, [-12.0, 6.0],
            "chroma QP offset folded into the SPS chroma QP table (HEVC's 4:2:0 map of QP + offset, never above the luma QP; 6 is the identity): higher spends fewer bits on chroma",
        // As AV1's, VP9's and AV2's (`nc_encoder::coarse_chroma_extra`): the finer
        // chroma offset fades out at fine quantisers, where it cost the
        // direct loop at high rates. VVC folds it into the SPS table, by
        // luma QP. Off (0): not adopted, 2026-11-28,
        // VVC Medium +2 with -3 over 26..34: loop -1.6 % BD at 4-9 Mbit/s,
        // but pool quick L1 J +0.77 % (docs/analysis/
        // rate-scaling-audit-2026-11-28.md section 9).
        chroma_qp_offset_coarse: 0.0, [-12.0, 0.0],
            "extra chroma QP offset folded into the SPS chroma QP table, reached at vvc.chroma_qp_offset_coarse_end, ramped linearly from zero at vvc.chroma_qp_offset_coarse_start (by luma QP; 0 off): with vvc.chroma_qp_offset 2, chroma follows luma at fine QPs",
        chroma_qp_offset_coarse_start: 26.0, [0.0, 63.0],
            "luma QP at which vvc.chroma_qp_offset_coarse starts to apply",
        chroma_qp_offset_coarse_end: 34.0, [1.0, 63.0],
            "luma QP from which the whole vvc.chroma_qp_offset_coarse applies",
        trial_full_intra: 0.0, [0.0, 1.0],
            "1 gives intra CUs coded while a whole-CU pricing trial is open (decision.cu_price_*) the key pictures' direction search instead of the P-picture one (HEVC's hevc.trial_full_intra): slower trials, better intra alternatives",
        deblock_beta_offset: 0.0, [-6.0, 6.0],
            "pps_luma_beta_offset_div2 (HEVC's hevc.deblock_beta_offset; chroma inferred equal): higher treats more edges as blocking (more filtering)",
        deblock_tc_offset: 0.0, [-6.0, 6.0],
            "pps_luma_tc_offset_div2 (HEVC's hevc.deblock_tc_offset; chroma inferred equal): higher allows larger deblocking corrections",
        // Default off until screened (docs/handoff/vvc.md "Multi-type tree").
        mtt: 0.0, [0.0, 2.0],
            "inter-slice multi-type tree (sps_max_mtt_hierarchy_depth_inter_slice 1): 0 quadtree only, 1 adds binary splits of quadtree leaves, 2 binary and ternary; the engine plans the rectangular CUs (planner.rect_*): more partitioning work, finer motion boundaries",
        // Default off until screened (docs/handoff/vvc.md "Intra multi-type
        // tree").
        intra_mtt: 0.0, [0.0, 2.0],
            "intra-slice multi-type tree (sps_max_mtt_hierarchy_depth_intra_slice_luma 1): 0 quadtree only, 1 adds binary splits of quadtree leaves, 2 binary and ternary; rectangular intra CUs on key pictures, tried by the key partition search (planner.key_rd_shapes): more key partitioning work, CUs that follow edges and textures",
        // On in Default (`DEFAULT_PARAMS`).
        temporal_mvp: 0.0, [0.0, 1.0],
            "1 enables temporal motion vector prediction (sps_temporal_mvp_enabled_flag): merge and AMVP lists also hold the vector of the previous picture's block below-right of (or at the centre of) the CU: cheaper motion where it continues, a few more candidates to evaluate",
        merge_candidates: headers::DEFAULT_MERGE_CANDIDATES as f32, [1.0, 6.0],
            "regular merge list size (MaxNumMergeCand): spatial, temporal, history, pairwise average and zero candidates; each further index costs a bypass bin: more merge choices, more candidates to evaluate",
        // 1 keeps the quality of every reach (probes, TMVP + 6 candidates,
        // 60 f CBR 300 on 4 clips) at less than half the search: x86 P
        // instructions +4.0% over 0, against +12.2% unlimited.
        pairwise_merge_reach: 1.0, [0.0, 64.0],
            "with vvc.merge_candidates 3 or more (no affine), eighth-sample pairwise merge candidates within this many quarter samples of the engine's vector are ranked by SATD and checked by luma RD (0: never): higher tries more, more search",
        // Speed heuristic: without the check, the SATD ranking alone decides
        // (two luma rate-distortion codings per CU it runs at, about 4% of
        // a P picture, 8% on low-light content). The SATD winner beats the
        // vector by RD in 71-85% of checks; accepting every one keeps 73-93%
        // of the checked gain (720p CBR 600, 60 f: bodycam, pan, crowd,
        // lowlight). Screen evidence: docs/handoff/vvc.md "vvc-default-speed".
        pairwise_merge_check: 1.0, [0.0, 1.0],
            "with vvc.pairwise_merge_reach, 1 confirms an off-grid merge candidate that beats the engine's vector by SATD with luma rate-distortion costs of both; 0 takes it on SATD alone: faster, a few worse choices",
        amvr_search: 0.0, [0.0, 2.0],
            "adaptive motion vector resolution search (AMVR, §7.4.11.5): besides the engine's quarter-sample vector, each AMVP CU also ranks it rounded to whole samples (1), and to four samples (2), by luma SATD plus sqrt(lambda) x bits, confirmed by luma rate-distortion cost (motion_choice.rs); 0 codes AMVR only where the vector already lies on the coarse grid",
        amvr_search_min_mvd: 0.0, [0.0, 64.0],
            "with vvc.amvr_search, the coarse vectors are searched only where the vector's quarter-sample AMVP difference (from the nearer predictor) is at least this many whole samples long (|x| + |y|): 0 searches every AMVP CU, higher skips short differences, where a coarser precision saves few bits, faster",
        pairwise_merge_sure_ratio: 0.0, [0.0, 1.0],
            "with vvc.pairwise_merge_check, an off-grid merge candidate whose SATD cost is at most this fraction of the engine vector's is taken without the luma rate-distortion check; 0 always checks: higher is faster",
        early_merge_lambdas: 0.0, [0.0, 1.0],
            "P-picture leaves whose first merge candidate is the planner's whole-sample vector with SSE per sample at most this many lambdas take it without the engine's ranking (HEVC Fast's hevc.early_merge_lambdas): 0 off, higher is faster",
        // Default off until screened (docs/handoff/vvc.md "vvc-mts").
        mts: 0.0, [0.0, 1.0],
            "1 enables multiple transform selection (sps_mts_enabled_flag): luma may use DST-VII and DCT-VIII as well as the DCT-II; intra sub-partitions then use them implicitly by size: sharper residuals, more transform work",
        mts_intra: 1.0, [0.0, 1.0],
            "with vvc.mts, 1 lets intra CUs up to 32x32 choose their luma transforms (mts_idx, by RD); 0 transforms every intra luma block implicitly by size (DST-VII on sides of 4 to 16)",
        mts_intra_search: 1.0, [0.0, 1.0],
            "with vvc.mts and vvc.mts_intra, 1 chooses intra CUs' mts_idx by RD; 0 codes them all with the DCT-II (mts_idx 0): less search",
        mts_inter: 1.0, [0.0, 1.0],
            "with vvc.mts, 1 lets inter CUs up to 32x32 choose their luma transforms (mts_idx, by RD); 0 keeps their DCT-II",
        mts_min_levels: 2.0, [1.0, 64.0],
            "with vvc.mts_intra or vvc.mts_inter, other transforms are tried only on luma blocks whose DCT-II codes at least this many nonzero levels: higher tries fewer blocks, less search",
        cclm: 0.0, [0.0, 1.0],
            "1 enables cross-component linear model chroma prediction (sps_cclm_enabled_flag): intra CUs may predict chroma from their reconstructed luma by a model fitted to the neighbours (three template choices), chosen by chroma RD against the chosen direction: better colour edges, more search",
        mip: 0.0, [0.0, 1.0],
            "1 enables matrix-based intra prediction (sps_mip_enabled_flag): intra CUs up to 32x32 may predict luma by one of the normative matrices from their downsampled edges, the cheapest vvc.mip_rd_candidates by the SATD proxy priced in full RD beside the directions: more search",
        mip_rd_candidates: 2.0, [0.0, 32.0],
            "with vvc.mip, MIP predictions (the cheapest by the SATD proxy) priced in full RD per intra CU (0: none): more is slower and finds more",
        cclm_lambda_scale: 1.0, [0.25, 8.0],
            "with vvc.cclm, multiple of the chroma λ the choice between the chosen direction and the CCLM modes trades bits at: higher picks CCLM only where it saves more",
        lfnst: 0.0, [0.0, 1.0],
            "1 enables the low-frequency non-separable transform (sps_lfnst_enabled_flag): intra CUs may code a secondary transform of their low DCT-II coefficients (lfnst_idx 1 or 2), chosen by luma RD: sharper directional texture, more search",
        lfnst_min_levels: 2.0, [1.0, 64.0],
            "with vvc.lfnst, nonzero levels a CU's coded DCT-II needs before LFNST is tried: higher tries fewer CUs, less search",
        lfnst_lambda_scale: 1.0, [0.25, 8.0],
            "with vvc.lfnst, multiple of the mode-decision λ the lfnst_idx choice trades bits at: higher picks LFNST only where it saves more",
        mts_lambda_scale: 1.0, [0.25, 8.0],
            "with vvc.mts_intra or vvc.mts_inter, multiple of the mode-decision λ the mts_idx choice trades bits at: higher picks the DST-VII / DCT-VIII only where they save more",
        mts_predicted: 0.0, [0.0, 1.0],
            "with vvc.mts_intra or vvc.mts_inter, 1 tries only the DST-VII / DCT-VIII pair the residual's energy profile suggests (DST-VII where the residual is stronger in the right / lower half), instead of vvc.mts_candidates of them: less search",
        mts_max_side: 16.0, [4.0, 32.0],
            "with vvc.mts_intra or vvc.mts_inter, other transforms are tried only on CUs no wider or taller than this: 32x32 CUs hold 3-9% of their RD gain for about a third of the search (720p CBR 600 probes)",
        mts_candidates: 4.0, [1.0, 4.0],
            "with vvc.mts_intra or vvc.mts_inter, the mts_idx values tried: 1 DST-VII both ways only, up to 4 every DST-VII / DCT-VIII pair: more search",
        ctu_size: DEFAULT_CTU_SIZE, [32.0, 64.0],
            "CTU size, 32 or 64 (64x64 CUs code four 32x32 transform units, or one 64-point unit with vvc.tx64): larger lets static and smooth areas code as one CU with fewer split flags and SAO parameter sets",
        /// Off: TRAIN gained (real-use k 0.1 `J_real` −0.9% with the
        /// planner's leaf cost), but VAL `bodycam_airport` lost +14.5% with
        /// three guards. That clip runs at QP 25–32 (PSNR-Y 47–51 dB), where
        /// 64-point units lose 0.4–0.5 dB. Not the approximate forward: an
        /// exact one (2026-11-19, `docs/handoff/vvc.md`) kept most of the
        /// loss. The cause is the zero-out on large static leaves, which the
        /// planner now prices (`full_spectrum_log2`, docs/handoff/vvc.md
        /// "Zero-out").
        tx64: 0.0, [0.0, 1.0],
            "with vvc.ctu_size 64 and vvc.mtt 0, 1 codes 64x64 CUs with one 64-point DCT-II transform unit of their 32x32 lowest frequencies (sps_max_luma_transform_size_64_flag) instead of four 32x32 ones: cheaper residual for large smooth blocks, an approximate forward transform",
    }
}

/// Square key leaves whose directions a shape's parts inherit: 8x8 to
/// 64x64 (`VvcBackend::leaf_modes`).
const LEAF_MIN_LOG2: u8 = 3;
const LEAF_SIZES: usize = 4;

/// Default `vvc.ctu_size`: 64, with depth removal at coarse quantizers only
/// (`DEFAULT_PARAMS`). Staged TRAIN `J_real` (18 clips, 150 f, k 0.1) vs 32:
/// quality -3.9% (full -5.0%, low -2.7%; PSNR-YUV -6.7%, NEG -2.1%,
/// MS-SSIM -6.2%, VMAF v1 -3.7%, worst-1% Y -6.7%, worst-1% NEG -0.5%), no
/// guard, periodic-key pulse -0.29 dB; CPU -4.2% instructions (x86, P and
/// key), Jetson in docs/handoff/vvc.md. 64 alone (depth removal everywhere)
/// was -2.2% but tripped the worst-1% NEG guard (+2.3).
const DEFAULT_CTU_SIZE: f32 = 64.;

/// Default `vvc.chroma_qp_offset`: -3, as H.264's and HEVC's (2026-12-01,
/// docs/handoff/key-frame-size.md "AV2 and VVC keys"). Against -1, the
/// adoption screen (draw 2026-12-01, both chips): medium 60 clips IMPROVES
/// THE FRONT, mean -1.18 [upper bound -0.70], dJ -1.20 %, dCPU -0.07 /
/// +0.00 %; faster -0.44 and veryslow -0.83 (stage 1, 16 clips). Free
/// windows (30 clips x 4 rates): PSNR-YUV -2.6 %, VMAF -2.9 %, MS-SSIM
/// +2.3 %: chroma bits come from luma, and J gains more than MS-SSIM loses.
/// The 11-13 study's worst-1 % luma guards, which had stopped -3, are no
/// longer part of the adoption rule.
const CHROMA_QP_OFFSET: f32 = -3.;

/// The SPS chroma QP table of `vvc.chroma_qp_offset` and its ramp.
fn chroma_qp_table(params: &VvcParams) -> ChromaQpTable {
    let ramp = nc_encoder::ChromaRamp {
        base: params.chroma_qp_offset,
        extra: params.chroma_qp_offset_coarse,
        start: params.chroma_qp_offset_coarse_start,
        end: params.chroma_qp_offset_coarse_end,
    };
    if ramp.is_ramped() {
        ChromaQpTable::hevc_ramped(ramp)
    } else {
        ChromaQpTable::hevc(params.chroma_qp_offset.round() as i32)
    }
}

/// Conventional QP-domain Lagrangian (the HM/VTM model also used by the HEVC
/// backend): λ = 0.57 · 2^((QP − 12) / 3), doubling every 3 QP.
const LAMBDA_AT_QP12: f32 = 0.57;

/// VVC's rate model: the shared QP calibration (VVC keeps HEVC's step,
/// doubling every 6 QP, H.266 §8.7.3) over the whole 8-bit range 0-63
/// (§7.4.3.4: `SliceQpY` up to 63). The shared default stops at HEVC's 51,
/// which left the lowest CBR rungs a quarter of the step short (at QP 51
/// every pan frame, 150 kbps: 2.8x the target). The start-up lookahead's
/// first-key cap is HEVC's 0.5 buffers.
const RATE_MODEL: nc_encoder::RateModel = nc_encoder::RateModel {
    // The first key's prior (2026-11-30): 0.08 x the first key's median spend of its plan,
    // 0.82 at R2's 12-frame cap (30 history clips x 4 CBR rates, medium), so it spends
    // about all of it (docs/analysis/key-size-regression-2026-11-30.md section 6).
    first_key_bits_per_pixel: 0.066,
    max_quantizer: headers::MAX_QP,
    first_key_lookahead: 0.5,
    first_key: Some(nc_encoder::first_key_model::FirstKeyCalibration {
        weights: [
            0.759_462, 0.919_782, 0.125_094, 0.499_735, 0.151_881, -0.856_442, 0.696_318, 0.45091,
            0.169_008,
        ],
        fast_bias: 0.034_557,
    }),
    ..nc_encoder::RateModel::QP
};
/// Fixed-QP key-frame QP offset at the 60-frame reference period
/// (`nc_encoder::fixed_qp_key_offset`; HEVC uses 12). Fixed QP 42/47/52,
/// 150 f, PSNR-YUV BD vs offset 0 on `bodycam_bc1`, `crowd_mot17_09` and
/// `static_cam22`: intra period 60: 9 -20.9%, 12 -19.5%, 15 -15.3%; period
/// 300: 9 -19.8%, 12 -20.4%, 15 -19.5% (docs/handoff/vvc.md, qp-cascade).
const KEY_QP_OFFSET_AT_REFERENCE: f64 = 9.0;

/// The 16- and 32-point forward DCT: `vvc.fast_forward`'s staged rows, or
/// exact (fully so under the trellis, which may raise a level the
/// zero-column skip would have left zero).
fn forward_mode(params: &VvcParams, trellis: bool) -> nc_dsp::HevcForwardMode {
    if params.fast_forward >= 0.5 {
        recon::FAST_FORWARD
    } else if trellis {
        nc_dsp::HevcForwardMode::EXACT
    } else {
        recon::EXACT_FORWARD
    }
}

/// How intra sub-partitions are searched (`vvc.isp_*`).
#[derive(Debug, Clone, Copy)]
struct IspSearch {
    /// `vvc.isp_modes`: whole-CU directions tried as sub-partitions.
    modes: usize,
    /// `vvc.isp_inter`: P-picture intra CUs are searched too.
    inter: bool,
    /// `vvc.isp_residual_gate`: CUs whose best whole-CU direction codes no
    /// luma residual try no sub-partitions.
    residual_gate: bool,
}

/// How affine motion is searched (`vvc.affine_*`).
#[derive(Debug, Clone, Copy)]
struct AffineSearch {
    /// `vvc.affine_merge`: sub-block merge candidates are tried.
    merge: bool,
    /// `vvc.affine_amvp`: affine AMVP models are fitted.
    amvp: bool,
    /// `vvc.affine_iterations`: refinement steps per start model.
    iterations: usize,
    /// `vvc.affine_amvp_gate`: the vector's luma SATD per sample over √λ
    /// above which models are fitted.
    amvp_gate: f32,
    /// `vvc.affine_merge_gate`: the same, above which sub-block merge
    /// candidates are tried.
    merge_gate: f32,
}

/// The `aps_adaptation_parameter_set_id` of every picture's luma ALF bank.
const ALF_APS_ID: u8 = 0;

/// VVC backend: shared-engine quadtree CUs inside 32x32 or
/// 64x64 CTUs (`vvc.ctu_size`).
///
/// The shared engine owns traversal, frame planning, rate control and padding.
/// Prediction arithmetic uses shared DSP; syntax and reference state are VVC-specific.
#[derive(Debug)]
pub struct VvcBackend {
    geometry: headers::Geometry,
    qp: u32,
    /// Forward rounding offsets (dead zones) by prediction type and plane.
    rounding: Rounding,
    /// `vvc.pre_transform_zero_scale` in percent (`recon::Quant`).
    inter_zero_bound_percent: u32,
    /// `vvc.zero_residual_texture` in percent (`recon::Quant`).
    inter_zero_texture_percent: u32,
    shave_gap: usize,
    /// `vvc.unit_zero_rd`: λ multiple of the per-unit keep/drop check (0 off).
    unit_zero_rd: f32,
    /// `vvc.unit_zero_rd_max_levels`: units with more levels are kept unchecked.
    unit_zero_rd_max_levels: f32,
    forward: nc_dsp::HevcForwardMode,
    /// The SPS's luma-to-chroma QP map.
    chroma_qp: ChromaQpTable,
    colour: nc_common::ColourInfo,
    /// The SPS's stream timing.
    timing: headers::Timing,
    /// The SPS's `general_level_idc` (`headers::level_idc`), for the rate
    /// in force.
    level_idc: u32,
    /// The nominal frame rate, which the level covers.
    frame_rate: nc_encoder::FrameRate,
    key_qp_offset: i32,
    rate_control: bool,
    /// The intra-refresh window of the current frame (`set_refresh`), if
    /// any: then it uses no temporal candidates.
    refresh: Option<nc_encoder::RefreshWindow>,
    inter: bool,
    /// The encoder information SEI RBSP written after every key
    /// picture's parameter sets (`CodecBackend::set_encoder_info`).
    encoder_info: Option<Vec<u8>>,
    /// The picture's POC (its LSBs are coded) and the next one's.
    poc: u16,
    next_poc: u16,
    temporal_layers: u8,
    references: References,
    /// The reference index of the motion the engine is deciding or the CU
    /// being coded uses (`select_reference`): 1 is the second reference.
    active_ref: u8,
    lambda: f32,
    /// The frame's texture-energy term (`psy.rd_strength`), which the final
    /// stage's pricing adds to its luma distortion (`final_cost.rs`,
    /// `nc_encoder::PsyRd`); `None` while off.
    psy_rd: Option<nc_encoder::PsyRd>,
    dsp: Dsp,
    motion: MotionGrid,
    items: Vec<syntax::Item>,
    /// In-frame rate control's running estimate of `items`
    /// (`CodecBackend::coded_bits`), priced once each.
    item_pricing: Option<ItemPricing>,
    sao: nc_encoder::sao::PictureSao,
    /// The SPS's optional tools (`vvc.alf`).
    tools: headers::Tools,
    /// This picture's luma ALF decision.
    alf: crate::alf::Decision,
    /// The luma ALF search (`vvc.alf_*`) and its kept bank.
    alf_search: AlfSearch,
    /// The predictors of the block the engine is deciding (set by
    /// `mv_candidates`/`skip_vector`, cleared when any block is coded or a
    /// CTU starts): the engine prices many modes of one block on one grid.
    current: Option<(Block, crate::motion::Predictors)>,
    /// The engine's exact luma prediction of its best candidate
    /// (`cache_exact_luma`), with its block, vector and reference index;
    /// reused by `encode_block` when the decision keeps that motion.
    cached_luma: Option<(Block, Mv, u8)>,
    /// Samples of `cached_luma`, block-width rows (kept allocated).
    cached_luma_samples: Vec<u8>,
    /// Each plane's inter prediction of the CU being coded (kept allocated).
    inter_predictions: [Vec<u8>; 3],
    unit_prediction: Vec<u8>,
    /// CCLM's downsampled luma and template of the current CU (`cclm.rs`).
    cclm: crate::cclm::CclmScratch<u8>,
    /// `vvc.cclm_lambda_scale`.
    cclm_lambda_scale: f32,
    /// `vvc.mip_rd_candidates`.
    mip_rd_candidates: usize,
    /// Luma predictions of the motion choice's candidates, which it
    /// prices through a shared reference (kept allocated): the one being
    /// ranked, and the cheapest off-grid merge candidate so far, which its
    /// rate-distortion confirmation reuses.
    rd_prediction: std::cell::RefCell<Vec<u8>>,
    rd_best_prediction: std::cell::RefCell<Vec<u8>>,
    /// The luma prediction of a coarse-precision vector being ranked
    /// (`vvc.amvr_search`).
    amvr_prediction: std::cell::RefCell<Vec<u8>>,
    contexts: Contexts,
    /// `vvc.chroma_search` on key pictures, and on P pictures.
    chroma_search: [bool; 2],
    /// `vvc.chroma_rd_candidates`: chroma directions given full RD (0: all).
    chroma_rd_candidates: usize,
    sao_search: SaoSearch,
    /// The SAO decision's outcome per CTB against the last picture's types
    /// (`nc_encoder::FilterOutcome`).
    sao_outcome: nc_encoder::OutcomeTracker<nc_encoder::sao::CtbTypes>,
    /// The engine's usage gate for this picture's SAO and ALF statistics
    /// (`filter.usage_*`, `nc_encoder::UsageGate`).
    filter_usage: Option<nc_encoder::UsageGate>,
    /// The CU of a repeat frame `try_static_skip` accepted
    /// (`StaticSkipTest::repeat`), coded next with no residual.
    repeat_block: Option<(usize, usize)>,
    /// Luma direction search of intra CUs in key frames and in P frames.
    key_intra_search: crate::intra::DirectionSearch,
    /// Key shapes' parts (`vvc.shape_inherited_modes`, `_rd_candidates`):
    /// directions inherited from the square leaf (0: the full search).
    shape_modes: (usize, usize),
    /// Key quadrants of a searched leaf (`vvc.split_inherited_modes`).
    split_modes: usize,
    /// The last searched square key leaf of each size (8 to 64) and its
    /// ranked directions, for the parts of its shapes.
    leaf_modes: [Option<(Block, crate::intra::InheritedModes)>; LEAF_SIZES],
    inter_intra_search: InterIntraSearch,
    /// How intra sub-partitions are searched (`vvc.isp_*`).
    isp_search: IspSearch,
    /// How affine motion is searched (`vvc.affine_*`).
    affine_search: AffineSearch,
    /// How explicit MTS is searched (`vvc.mts_*`).
    mts_search: crate::mts::Search,
    /// How LFNST is searched (`vvc.lfnst_*`).
    lfnst_search: crate::lfnst::Search,
    /// `vvc.pairwise_merge_reach`, quarter samples.
    pairwise_merge_reach: i32,
    /// `vvc.pairwise_merge_check`: off-grid merge candidates are confirmed
    /// by luma RD.
    pairwise_merge_check: bool,
    /// `vvc.pairwise_merge_sure_ratio`: an off-grid candidate this far
    /// ahead by SATD skips the confirmation.
    pairwise_merge_sure_ratio: f32,
    /// `vvc.amvr_search`: the coarse precisions the motion choice tries
    /// (none, whole samples, or whole and four samples).
    amvr_precisions: &'static [crate::motion::Amvr],
    /// `vvc.amvr_search_min_mvd`: the AMVP difference length (whole
    /// samples) from which the coarse precisions are searched.
    amvr_search_min_mvd: f32,
    /// `vvc.early_merge_lambdas` (`CodecBackend::prefer_cached_inter`).
    early_merge_lambdas: f32,
    /// How dependent quantisation searches (`vvc.dep_quant_*`).
    dep_quant_search: crate::dep_quant::Settings,
    /// `quant.trellis`: trellis quantisation of every coded transform block.
    trellis: Option<crate::trellis::TrellisQuant>,
    /// `quant.rd_trim`: rate-aware trimming of the coded luma units' plain
    /// levels while the trellis and dependent quantisation are off.
    rd_trim: Option<nc_encoder::RateTrim>,
    /// Quantiser working memory, one per plane of a chroma pair (luma
    /// uses the first).
    quant_scratch: Box<[recon::QuantScratch; 2]>,
    /// Prediction and quantiser working memory of luma pricing, which the
    /// planner calls through a shared reference.
    planning_scratch: std::cell::RefCell<crate::inter_cost::Scratch>,
    /// The final decision stage's last intra screen (`final_cost.rs`).
    final_screen: final_cost::ScreenedIntra,
    /// Block-level QP (`cu_qp_delta`), once the engine enables it.
    block_qp: Option<block_qp::BlockQp>,
    /// The PPS deblocking offsets.
    deblock_offsets: crate::filter::Offsets,
    /// The open whole-CU coding trial's saved state (`cu_trial.rs`).
    cu_trial: cu_trial::CuTrial,
    /// The partition search's open node trials (`backend/node_trial.rs`).
    node_trials: node_trial::NodeTrials,
}
impl VvcParams {
    /// log2 of `vvc.ctu_size`, which must be 32 or 64.
    fn ctu_log2(&self) -> Result<u8, ConfigError> {
        let ctu_size = self.ctu_size.round() as usize;
        let ctu_log2 = ctu_size.ilog2() as u8;
        if ctu_size.is_power_of_two() && headers::CTU_LOG2_RANGE.contains(&ctu_log2) {
            Ok(ctu_log2)
        } else {
            Err(ConfigError::Unsupported("vvc.ctu_size must be 32 or 64"))
        }
    }

    /// The PPS deblocking offsets.
    fn deblock_offsets(&self) -> crate::filter::Offsets {
        crate::filter::Offsets {
            beta_div2: self.deblock_beta_offset.round() as i8,
            tc_div2: self.deblock_tc_offset.round() as i8,
        }
    }

    /// How intra sub-partitions are searched.
    fn isp_search(&self) -> IspSearch {
        IspSearch {
            modes: self.isp_modes.round() as usize,
            inter: self.isp_inter >= 0.5,
            residual_gate: self.isp_residual_gate >= 0.5,
        }
    }

    /// The SPS's optional tools.
    fn tools(&self) -> headers::Tools {
        headers::Tools {
            alf: self.alf >= 0.5,
            isp: self.isp >= 0.5,
            dep_quant: self.dep_quant >= 0.5,
            affine: self.affine_tool(),
            temporal_mvp: self.temporal_mvp >= 0.5,
            merge_candidates: self.merge_candidates.round() as usize,
            mts: (self.mts >= 0.5).then_some(crate::mts::Mts {
                intra: self.mts_intra >= 0.5,
                inter: self.mts_inter >= 0.5,
            }),
            mip: self.mip >= 0.5,
            cclm: self.cclm >= 0.5,
            lfnst: self.lfnst >= 0.5,
            large_transforms: self.large_transforms(),
            // The backend sets them from the engine's parameters (`new`).
            long_term_slot: false,
            poc_bits: headers::POC_BITS,
            long_term_refs: false,
            gdr: false,
        }
    }

    /// `vvc.tx64` where it applies: 64x64 CTUs without multi-type trees
    /// (whose 64x32 and 64x16 CUs would need rectangular 64-point
    /// transforms, which we do not implement).
    fn large_transforms(&self) -> bool {
        self.tx64 >= 0.5
            && self.ctu_size.round() as usize > 1 << headers::MIN_CTU_LOG2
            && self.mtt.round() == 0.
    }

    /// How explicit MTS is searched.
    fn mts_search(&self) -> crate::mts::Search {
        crate::mts::Search {
            intra: self.mts_intra_search >= 0.5,
            min_levels: self.mts_min_levels.round() as usize,
            max_side: self.mts_max_side.round() as usize,
            lambda_scale: self.mts_lambda_scale,
            predicted: self.mts_predicted >= 0.5,
            candidates: self.mts_candidates.round() as u8,
        }
    }

    /// How LFNST is searched.
    fn lfnst_search(&self) -> crate::lfnst::Search {
        crate::lfnst::Search {
            min_levels: self.lfnst_min_levels.round() as usize,
            lambda_scale: self.lfnst_lambda_scale,
        }
    }

    /// How affine motion is searched.
    fn affine_search(&self) -> AffineSearch {
        AffineSearch {
            merge: self.affine_merge >= 0.5,
            amvp: self.affine_amvp >= 0.5,
            iterations: self.affine_iterations.round() as usize,
            amvp_gate: self.affine_amvp_gate,
            merge_gate: self.affine_merge_gate,
        }
    }

    /// The affine motion the SPS enables (`vvc.affine`).
    fn affine_tool(&self) -> headers::AffineTool {
        match self.affine.round() as u8 {
            0 => headers::AffineTool::Off,
            1 => headers::AffineTool::FourParameter,
            _ => headers::AffineTool::SixParameter,
        }
    }

    /// The direction search of key-frame intra leaves; the shared staged
    /// cut of `overrides` (`decision.intra_stage_*`), where on, in place of
    /// `vvc.rd_candidates` and `vvc.rd_proxy_margin`.
    fn key_intra_search(
        &self,
        overrides: &nc_encoder::ParamOverrides,
    ) -> crate::intra::DirectionSearch {
        let stage = nc_encoder::IntraStage::from_overrides(overrides).cut(true);
        let (rd_candidates, rd_margin) = if stage.is_active() {
            (stage.keep(), stage.band_permille())
        } else {
            (self.rd_candidates.round() as usize, self.rd_proxy_margin)
        };
        crate::intra::DirectionSearch::Ranked {
            angular_candidates: self.angular_candidates.round() as usize,
            coarse_step: self.angular_step.round() as u8,
            rd_candidates,
            rd_margin_permille: rd_margin.round() as u32,
        }
    }

    /// The direction search of P-picture intra CUs: the ranked search, and
    /// outside intra-dense pictures the coarse one, if enabled; the shared
    /// staged cut of `overrides` (`decision.inter_intra_stage_*`), where on, in
    /// place of `vvc.inter_rd_candidates`.
    fn inter_intra_search(&self, overrides: &nc_encoder::ParamOverrides) -> InterIntraSearch {
        let stage = nc_encoder::IntraStage::from_overrides(overrides).cut(false);
        let (rd_candidates, rd_margin) = if stage.is_active() {
            (stage.keep(), stage.band_permille())
        } else {
            (self.inter_rd_candidates.round() as usize, 0.0)
        };
        InterIntraSearch::new(
            crate::intra::DirectionSearch::Ranked {
                angular_candidates: self.inter_angular_candidates.round() as usize,
                coarse_step: self.inter_angular_step.round() as u8,
                rd_candidates,
                rd_margin_permille: rd_margin.round() as u32,
            },
            if self.inter_intra_dc_only >= 0.5 {
                Some(crate::intra::DirectionSearch::DcOnly)
            } else if self.coarse_inter_intra >= 0.5 {
                Some(crate::intra::DirectionSearch::CoreAndMpm {
                    rd_candidates: self.coarse_rd_candidates.round() as usize,
                })
            } else {
                None
            },
            self.coarse_intra_dense_share,
            self.inter_intra_estimated_only >= 0.5,
        )
    }
}

/// Luma samples VVC in-loop filtering spreads a sample's influence (see
/// `CodecBackend::loop_filter_reach` below).
const VVC_LOOP_FILTER_REACH: usize = 16;

/// The SPS tools `params` configure, and whether the reference picture
/// lists hold the engine's long-term slot (`references.rs`): with a
/// long-term reference (`ltr.interval`), and with the second reference in
/// flat streams only: beside temporal layers the engine refuses
/// `refs.second` and its plan steps aside, so nothing is listed for it.
/// The long-term reference is a long-term entry
/// (`sps_long_term_ref_pics_flag`); a second reference held up to
/// `nc_encoder::MAX_REFERENCE_AGE` pictures, a short-term one, widens the
/// POC LSBs (`headers::LONG_POC_BITS`).
fn sequence_tools(params: &VvcParams, config: &EncoderConfig) -> (bool, headers::Tools) {
    let long_term = nc_encoder::long_term_requested(config);
    let long_term_slot = long_term
        || (nc_encoder::uses_long_term_slot(&config.params) && config.temporal_layers == 1);
    let tools = headers::Tools {
        long_term_refs: long_term,
        // GDR pictures start the sweeps of an encoder created with intra
        // refresh; one switched on later codes trailing pictures until the
        // next key's SPS (`VvcBackend::picture_kind`).
        gdr: nc_encoder::RefreshParams::from_overrides(&config.params).period > 0.0,
        ..params
            .tools()
            .with_long_term_slot(long_term_slot, holds_second_reference(&config.params))
    };
    (long_term_slot, tools)
}

impl CodecBackend for VvcBackend {
    type LeafChoices = ();

    // A long-held second reference widens the POC LSBs to 16 bits
    // (`headers::LONG_POC_BITS`), so it reaches the engine's reference age.
    const SECOND_REFERENCE_REACH: u64 = nc_encoder::MAX_REFERENCE_AGE - 1;
    fn filter_outcomes(&self) -> Vec<(nc_encoder::FilterTool, nc_encoder::FilterOutcome)> {
        [
            (nc_encoder::FilterTool::Sao, self.sao_outcome.frame()),
            (nc_encoder::FilterTool::Alf, self.alf_search.outcome()),
        ]
        .into_iter()
        .filter_map(|(tool, outcome)| outcome.map(|outcome| (tool, outcome)))
        .collect()
    }

    const RECODE: bool = true;
    // Intra refresh: TMVP is off under it (`ph_temporal_mvp_enabled_flag`,
    // `temporal_mvp_enabled`).
    const INTRA_REFRESH: bool = true;
    // Multi-type tree leaves (`vvc.mtt`) are rectangular.
    const RECTANGULAR_LEAVES: bool = true;
    const NODE_TRIALS: bool = true;
    // Depth removal (dropping blocks below 32x32 where the motion analysis
    // says they barely help) only at coarse quantizers, as HEVC Default:
    // the analysis statistics it reads are per 64x64 superblock, so it acts
    // from `vvc.ctu_size` 64 on, where everywhere it cost detail (worst-1%
    // VMAF NEG +2.3, crowd/pan/lowlight NEG +2.5%). See `DEFAULT_CTU_SIZE`.
    //
    // The rest is one jointly tuned point (real-use TPE study
    // `vvc-quality-rt3`, trial 27 rounded; docs/handoff/vvc.md): a lower
    // mode-decision λ, a planner that splits less, finer intra and chroma
    // inter dead zones, a coarser luma inter one, less luma SAO smoothing,
    // a slightly wider shave, and depth removal from a little finer
    // quantizers. Staged J_real TRAIN (18 clips, 150 f, k 0.1) vs the
    // previous defaults: BETTER, J_real -3.6% (full -3.4%, low -4.0%;
    // PSNR-YUV -4.8%, NEG -3.9%, MS-SSIM -1.4%, worst-1% Y -1.8%, NEG
    // -3.7%), 1/18 clips worse (crowd_mot17_09 +0.8%), no guard, periodic
    // pulse -0.02 dB, dCPU +0.4%. Long GOP (900 f, one key, 300 kbps, Y by
    // thirds): pan_bdd +0.07 / 0.00 / +0.08 dB, chirla -0.20 / -0.09 /
    // -0.04 dB (YUV -0.06): no drift.
    // The fixed-QP profile (`--qp`): the QP cadence at full strength on every
    // frame (HEVC's profile). Fixed QP, matched QP (nceval.fixedqp, two pool
    // draws of 16 clips): J -1.0% [-1.9, -0.1] and -1.0% [-1.6, -0.4]; CPU
    // unchanged. docs/analysis/fixed-qp-gap-2026-11-14.md "fixed-QP profile".
    const FIXED_QP_PARAMS: &'static [(&'static str, f32)] = &[("rate.cadence_static_scaling", 0.0)];

    const DEFAULT_PARAMS: &'static [(&'static str, f32)] = &[
        // The AMVR search, whole and four samples, where the AMVP difference is at least one
        // sample (`backend/motion_choice.rs`; docs/handoff/vvc.md "AMVR search"). Adoption
        // screens (draw 2026-12-01, both chips): faster IMPROVES (60 clips, dJ -2.14 %, dCPU
        // +14.4 / +16.7 %, score -0.69 / -0.45, upper bound -0.38); veryslow IMPROVES (dJ -1.00 %,
        // dCPU +3.6 %, score -0.70 / -0.70, upper bound -0.49); medium DOES NOT IMPROVE at stage 1
        // (16 clips, dJ -1.09 %, dCPU +6.7 / +6.8 %, score +0.13 / +0.16 at k 0.184). The
        // screen's nearest monotone assignment: on at every rung (summed score +0.16 against the
        // verdicts).
        ("vvc.amvr_search", 2.0),
        ("vvc.amvr_search_min_mvd", 1.0),
        // Start-up QP cadence (period 8, base frames 6 QP finer, for the
        // first 100 frames after a key, then the engine's period 4 / -3 / +1)
        // and the cadence motion gate (`qp_cadence.rs`; docs/handoff/vvc.md,
        // qp-cascade). J_real (k 0.1, dCPU 0): proxy-6 BETTER -4.2% (static
        // -7.2%, crowd -6.1%, pan -3.5%, bodycam +0.1%); VAL BETTER -11.3%
        // (static_otw_homes390 -34%, crowd -15.7%; pulse +0.08 dB);
        // conference (adv12 Johnny / FourPeople / MeridianTalk) BETTER -19.3%,
        // worst-1% Y -6.8%, window flicker +0.09 dB, within the headroom below
        // SVT-AV1 rtc. Long GOP (900 f, one key, CBR 300): chirla Y 37.94 ->
        // 38.08, pan_bdd 31.09 -> 31.11.
        ("rate.cadence_startup_period", 8.0),
        ("rate.cadence_startup_base_boost", 6.0),
        ("rate.cadence_motion_gate", 1.0),
        // The target as a ceiling over every key period (`rate.period_ceiling`,
        // `period_ledger.rs`; owner, 2026-11-14: steady sizes for still scenes).
        // 600-frame long-window L3 (keys every 10 s, 31 points, draw 2026-11-14):
        // J -0.83% [-1.46, -0.30] BETTER, no guard; static -3.3%, moving classes
        // unchanged; achieved/target max 1.020 -> 0.999; re-codes on the 22 static
        // and crowd points 4.9 -> 6.7 per 1000 frames.
        // Inert within one key period. The other VVC presets pin it off.
        ("rate.period_ceiling", 1.0),
        // A fixed camera's key coded finer (`rate.key_still_boost`, QP units
        // times how still the scene is): its later frames inherit it. Pool levels,
        // draw 2026-11-14: L1 -1.67% [-2.18, -0.39]; L2 -2.78% [-3.62, -1.89];
        // 600-frame L3 (keys every 10 s) -1.66% [-2.40, -1.04], no guard; static
        // -6.1%, crowd -0.6%, pan and lowlight unchanged; achieved/target max
        // 0.999 -> 0.999; re-codes on the 22 static and crowd points 6.7 -> 10.8
        // per 1000 frames.
        // The other VVC presets pin it off.
        ("rate.key_still_boost", 6.0),
        // The QP cadence at least as strong as the frames between measurably
        // inherit the high-quality frame (`structure.inherited_depth`,
        // `nc-encoder` `inheritance.rs`), beside the static share: it adds
        // the cadence on moving content that inherits (pans, crowds) and
        // leaves noise alone. Build 51b0ec30, pool levels of draw 2026-11-15:
        // L1 -1.19% [-2.47, -0.37]; L2 -1.64% [-2.81, -0.66]; L3 (single
        // point, 126 clips) J -1.24% [-2.19, -0.40], no guard (pan -3.4%,
        // lowlight -0.4%, crowd -0.4%, static -0.2%, bodycam +0.8%, texture
        // -4.1% on 4 clips, drone -0.9% on 3); 600-frame final (27 clips,
        // keys every 10 s) J -0.62% [-0.95, -0.30], no guard. Jetson cycles
        // -0.0% (instructions +0.7%). static_recovery passes. The other VVC
        // presets pin it off.
        ("structure.inherited_depth", 1.0),
        // The unified structure's reference plan (`structure.unified`,
        // `nc-encoder` `second_reference.rs` `TierPlan`): high-quality frames
        // (key, cadence base) also predict from the high-quality frame before
        // them where the cadence strength is 0.75 or more. Build ea7d2a93,
        // pool levels of draw 2026-11-15 (before the depth above): L1 -0.73%
        // [-1.46, +0.08]; L2 -0.73% [-1.17, -0.28]; L3 (ladder, 126 clips) J
        // -0.76% [-1.17, -0.33], no guard (lowlight -2.0%, crowd -1.6%, static
        // -1.0%, pan -0.4%, bodycam -0.3%). Jetson cycles, with the depth on
        // in both arms: +0.6% (lowlight +0.7, crowd +1.5, bodycam -0.3),
        // instructions +0.5%. Landing conformance with it on: every stream
        // bit-exact in VVdeC, ffmpeg and ours. The other VVC presets pin it
        // off.
        ("structure.unified", 1.0),
        ("planner.depth_removal_min_quantizer", 0.8),
        // The zero-trial split selector at half its fitted shift (engine
        // `split_selector.rs`, docs/handoff/planner-selector.md). nceval.train
        // against 9ac0fd130 (draw 2026-11-21, k 0.1): L3 J -0.20% [-0.38,
        // -0.03], final-check (600 f) -0.19% [-0.41, -0.00], BETTER, no guard;
        // cycles zen5 / graviton3 / graviton4 -1.2 / -0.2 / 0.0%. Fast and
        // Slower pin it off (fixed QP +0.1 each).
        ("planner.split_selector", 1.0),
        ("planner.split_selector_scale", 0.5),
        // Re-tuned 2026-11-13 as a CPU cut at equal quality (CPU-capped study
        // vvc-default-speed-2026-11-13, trial #2): mode-decision lambda 0.8 ->
        // 0.9125 and a coarser luma inter dead zone, 133 -> 95. Disjoint L3 at
        // head 0f2a708b (79 clips, single-point) J -0.27% [-0.57, +0.03], no
        // guard; x86 instructions -3.2%, Jetson cycles -1.3%. VVC Fast pins
        // the old values.
        ("decision.lambda_scale", 0.9125),
        ("planner.lambda_scale", 4.0),
        ("vvc.inter_rounding", 95.0),
        ("vvc.intra_rounding", 196.0),
        ("vvc.chroma_inter_rounding", 170.0),
        // Jointly re-tuned (equal-CPU study vvc-default-eq2-2026-11-11,
        // trial #3, with `vvc.alf_detail_weight` 0.125 and the chroma QP
        // offset then -1): less luma SAO smoothing, 1.4 -> 2.1. Evidence in
        // the commit and docs/handoff/tuning.md.
        ("vvc.sao_luma_lambda_scale", 2.1),
        ("vvc.shave_gap", 9.0),
        // The per-unit keep/drop check (`drops_residual`) on P-picture units
        // with at most 4 levels, at half the λ. Fixed QP, matched QP
        // (nceval.fixedqp, 16 pool clips): J -1.1% [-1.8, -0.4] (all units
        // -1.0%; λ x1.5 +0.8%, x2 +4.5%: VMAF loses first). CPU: x86 P
        // instructions +2.1%, Jetson cycles +1.2%. Adoption screen (k 0.1,
        // dCPU 2.1): L3 BETTER, J -0.19% [-0.48, +0.08] (n 126), no guard.
        // docs/analysis/fixed-qp-gap-2026-11-14.md. VVC Fast pins it off.
        ("vvc.unit_zero_rd", 0.5),
        ("vvc.unit_zero_rd_max_levels", 4.0),
        // The engine's trellis (on, luma only) at half its λ on key pictures:
        // the full λ saved 5-15% of a key's bits at 0.2-0.4 dB less luma that
        // rate control left unspent, so the copies after each key were the
        // clip's worst frames (VAL worst-1% Y +2.6, a guard). Evidence:
        // docs/handoff/trellis.md "Adoption evidence per codec".
        ("vvc.trellis_key_lambda_scale", 0.5),
        // Intra sub-partitions of 16x16 and 32x32 intra CUs, searched on key
        // pictures (`isp.rs`). Staged J_real (k 0.1, dCPU +0.5%: x86 tune
        // cost +0.64%, key +26.6%; Jetson user time +0.3%): TRAIN BETTER,
        // J_real -0.5% (full -0.4%, low -0.7%; static -1.7% / -2.6%,
        // static_otw_homes432 -2.9%), no guard. VAL (11 clips): BETTER,
        // J_real -0.3% (full -0.3%, low -0.4%; static -1.5%, pan +0.9%), no
        // guard, periodic-key pulse +0.03 dB. Long GOP (900 f, one key): no
        // drift (chirla -0.17 / -0.04 / -0.04 dB by thirds, pan_bdd -0.01).
        // docs/handoff/vvc.md "vvc-quality3".
        // Extended to 8x8 CUs (2-sample strips and columns; vvc-intra):
        // all-intra fixed QP vs 16/32 only -2.0% PSNR-YUV, -2.2% Y (static
        // -4.4%). Staged J_real (k 0.1, dCPU +1.1%: x86 tune cost +2.3%,
        // key +29%; Jetson cycles +0.9% / +0.1% crowd / bodycam): TRAIN
        // BETTER (full -0.3%, low -0.3%; static -0.7%), VAL BETTER, J_real
        // -0.2% (full -0.4%, low -0.3%; worst-1% Y -0.9%), no guard, pulse
        // +0.04 dB; long GOP no drift (chirla +0.05 / +0.15 / +0.11 dB).
        ("vvc.isp", 1.0),
        // Luma ALF with each picture's own APS filters (`alf_aps.rs`): the
        // bank's CTBs decided on their exact error change plus a quarter of
        // the detail (AC energy) filtering removes (an eighth since the
        // 2026-11-13 joint re-tune, trial #3 above); no fixed sets, none in
        // all-skip P CTUs, statistics every 4th row. Staged J_real (k 0.1,
        // dCPU +16.5%: x86 +12.1% P instructions, Jetson +15% / +22% cycles
        // crowd / bodycam, weighted 2:1): proxy-6 BETTER, J_real -2.9%
        // (full -4.7%, low -4.4%; PSNR-YUV -4.2%, NEG -3.5%, MS-SSIM -6.4%,
        // worst-1% NEG +0.1%), 0/6 clips worse, pulse -0.11 dB. VAL proxy-5:
        // BETTER, J_real -4.3% (full -6.2%, low -5.6%), no guard. Long GOP
        // (one key, full gate): every third better (pan_bdd +0.2..+0.3 dB,
        // chirla +0.1..+0.3). Without the detail term the worst-1% NEG
        // guard tripped (+3.3%). docs/handoff/vvc.md "vvc-depquant-alf".
        ("vvc.alf", 1.0),
        ("vvc.alf_fixed_sets", 0.0),
        ("vvc.alf_skip_unchanged", 1.0),
        // ALF statistics on every row of key and base pictures (every 4th
        // row of the others, whose filters mostly come from the bank and
        // whose density does not move the stream: 4 there J 0.0). Fixed QP
        // (draw fixedqp-2026-11-21, 24 clips) J -0.9 % [-1.2, -0.6] at
        // +0.7 % P instructions (every picture: -0.9 % at +3.1 %); whole
        // encode Zen 5 +1.47 %, Graviton3 +1.17 %, Graviton4 +1.40 %.
        // nceval.train (k 0.1): L3 (n 108) -0.74 % [-1.14, -0.33] BETTER,
        // final-check (n 34) -0.55 % [-0.88, -0.20] BETTER; VVC Slow (k 0)
        // L3 -0.22 % [-0.70, +0.26], final-check -0.63 % [-0.79, -0.19]
        // (docs/analysis/unused-tools-2026-11-21.md, "by frame role").
        ("vvc.alf_stats_row_step", 1.0),
        ("nonbase.vvc.alf_stats_row_step", 4.0),
        ("vvc.alf_detail_weight", 0.125),
        // Temporal bank reuse (VVenC's APS reuse): P pictures re-signal the
        // bank derived up to 4 pictures earlier, without statistics or a
        // derivation, deciding on the exact error change only the CTBs the
        // previous picture filtered. CPU: x86 tune cost P -5.6% (183.2 ->
        // 172.9 M), Jetson cycles (CBR 600, 150 f) -3.1 / -4.6 / -3.7%
        // crowd / bodycam / static. J_real (k 0.1, dCPU -4.4%): L2 quality
        // full -0.0% / low -0.0%, no guard; L3 (2026-11-13 draw, pooled
        // n 127) BETTER, J -0.40% [-0.48, -0.31]. Long horizon (720 f,
        // keys every 10 s, full ladder): J +0.39% (z 0.85), no guard.
        // Interval 8 measured the same at L2 (J -0.56%, x86 -6.0%).
        ("vvc.alf_bank_interval", 4.0),
        ("vvc.alf_reuse_on_only", 1.0),
        // HEVC Default's staged 16/32-point forward rows (approximate
        // coefficients; proven-zero column groups skipped, under the
        // trellis too). Staged J_real (k 0.1, dCPU -3.9%: x86 tune cost
        // -2.2%, Jetson -5.4 / -4.8 / -3.9% cycles crowd / bodycam / static
        // at CBR 600, weighted 2:1): TRAIN BETTER, J_real -0.7% (full -0.3%,
        // low -0.3%; static -1.7% / -2.2%, worst-1% Y +0.4%), no guard,
        // periodic-key pulse -0.03 dB. VAL (11 clips): BETTER, J_real -0.9%
        // (full -0.4%, low -0.6%), no guard, pulse -0.02 dB. Long GOP (one
        // key, full gate, Y by thirds): pan_bdd -0.02 / -0.01 / 0, chirla
        // -0.07 / 0 / -0.04, antare -0.05 / -0.07 / -0.02 dB: no drift.
        // docs/handoff/vvc.md "vvc-cpu4".
        ("vvc.fast_forward", 1.0),
        // Temporal MVP and six merge candidates (`temporal.rs`,
        // `motion::MergeList`; eighth-sample pairwise averages within one
        // quarter sample of the vector tried by RD). Staged J_real (k 0.1,
        // dCPU +6.9%: x86 P instructions +6.9%, Jetson cycles +6.8% / +7.1%
        // crowd / bodycam): proxy-6 BETTER, J_real -1.9% (full -2.5%, low
        // -2.6%; PSNR-YUV -2.6%, NEG -2.9%, worst-1% Y -3.7%, NEG -3.3%),
        // 0/6 clips worse (pan_jaad_0223 -5.6%), pulse -0.02 dB. VAL (11
        // clips): BETTER, J_real -1.3% (full -2.0%, low -1.9%), 1/11 worse,
        // no guard, pulse -0.13 dB. Long GOP: no drift. TMVP alone: TRAIN
        // BETTER, -0.4%; four candidates alone: proxy-6 +0.1% (stopped).
        // docs/handoff/vvc.md "vvc-tmvp".
        ("vvc.temporal_mvp", 1.0),
        // 64-point transform units for 64x64 CUs (sps_max_luma_transform_size_64_flag,
        // H.266 §7.4.3.4) instead of four 32x32, in pictures from QP 34: HEVC's
        // TU16 lesson (a transform-size cap cost flat phone video; docs/analysis/
        // port-hevc-wins-2026-11-19.md). Six worst VC-1K clips (fixed QP) J
        // -3.5 [-5.8, -1.1]; instructions (gate, 30 f, Johnny / KristenAndSara /
        // WestWindEasy) -5.9 / -5.6 / -0.3 % at QP 36, -0.3 / -0.6 / -1.1 % at
        // QP 30. Ungated it failed the final-check's static guard (+4.5 %: keys
        // up to 2 dB worse at fine QPs; an exact 64-point forward left them as
        // bad, docs/handoff/vvc.md), hence a QP floor 34 (`vvc.tx64_min_qp`) until
        // 2026-11-19. Gated,
        // pool (CBR, k 0.1, dCPU -3.9, draw 2026-11-19): L1 -2.43 % [-3.60,
        // -1.30], L2 -1.44 % [-1.96, -0.99], L3 (single, n 108) -0.86 % [-1.42,
        // -0.32], quality -0.47 % (videocall -3.1, pan -1.4, lowlight -1.2,
        // static +0.5, drone +2.6), verdict WORSE on two guards judged
        // marginal: long-window pulse +0.27 dB (limit +0.25), rate ceiling
        // 0.48 % over target (anchor 0.17 % + 0.25); final-check (600 f, n 36,
        // keys every 10 s) J -0.75 % [-1.33, -0.18] BETTER, no guard (static
        // +0.1 %, dKeyN -0.05 dB); keys every 2 s (12 clips): pulse +0.01 dB,
        // worst-1 % Y -3.6 %. The floor's loss was the zero-out: static P
        // pictures planned whole 64x64 leaves, 78 % of whose residual energy
        // lay above frequency 32 (`pool_meva_hospital_g301` P pictures -2.2 dB
        // PSNR-Y without the floor). Since 2026-11-19 the shared planner prices
        // it (`full_spectrum_log2`, `planner.zero_out_gate`) and the floor is
        // gone: pool (k 0.1, dCPU -0.4) L3 -0.16 % [-0.75, +0.43], final-check
        // +0.33 % [-0.06, +0.71], no guard, hospital -1.6 %; adopted as the
        // shared mechanism over the stopgap (CLAUDE.md "Shared first").
        // Fast pins tx64 0 (its own screen, 2026-11-11); Slow pins 0 (not
        // screened).
        ("vvc.tx64", 1.0),
        ("vvc.merge_candidates", 6.0),
        // Seven VVC Fast speed levers, screened as one bundle: SAO classes
        // searched every 4th P picture and none in all-skip P CTUs; full RD
        // for the 2 cheapest P-intra core/MPM modes by the SATD proxy (HEVC
        // Default codes 1); key pictures RD only the 4 cheapest directions
        // and derive chroma from luma; the inter SAD zero bound at 2 (HEVC
        // Default's); HEVC's sub-pel seed gate. Staged J_real (k 0.1, dCPU
        // -11%: Jetson cycles -13.4 / -10.5 / -10.1% crowd / bodycam /
        // static at CBR 600, x86 tune cost -9.5%, weighted 2:1): proxy-4
        // WORSE on static_cam22 at 60 f alone (+3.7%; the same clip at
        // 150 f: +0.8%), the proxy-6 clips at 150 f BETTER, J_real -0.9%
        // (full +0.3%, low +0.1%; NEG -0.5%, PSNR-YUV +1.5%, worst-1% NEG
        // -1.0%), no guard, periodic-key pulse +0.03 dB. VAL (11 clips):
        // BETTER, J_real -0.2% (full +0.8%, low +1.0%; static_london_bus
        // +4.6% / +5.5%, class static +1.6% / +2.4%), no guard. A CPU
        // trade, not a quality one: docs/handoff/vvc.md "vvc-cpu5". Long
        // GOP (one key, full gate, Y by thirds): pan_bdd -0.01 / -0.01 /
        // -0.01, chirla +0.08 / -0.09 / +0.02, antare +0.01 / +0.01 / -0.02
        // dB: no drift. Dropped from the bundle: `vvc.alf_skip_unchanged` 2
        // with `vvc.alf_stats_row_step` 8 (quality +1.0%, J_real +0.6% on
        // static_cam22 / crowd_pp22_027). Screened before TMVP (above).
        ("vvc.sao_search_interval", 4.0),
        ("vvc.sao_skip_unchanged", 1.0),
        // SAO statistics on every second row of key and base pictures
        // (every 4th of the others, as before everywhere). Fixed QP (draw
        // fixedqp-2026-11-21, 24 clips) J -0.3 % [-0.6, -0.0]; whole encode
        // Zen 5 +0.12 %, Graviton3 +0.24 %, Graviton4 +0.11 %. nceval.train
        // (k 0.1): L3 (n 108) -0.23 % [-0.52, +0.06] BETTER, final-check
        // (n 34) -0.30 % [-0.53, -0.03] BETTER. The same density on every
        // picture (-0.5 % at fixed QP) did not carry to rate control (quick
        // probe +0.22 %): docs/analysis/unused-tools-2026-11-21.md. Fast
        // pins 4; Slower sets 1 on every picture.
        ("vvc.sao_stats_row_step", 2.0),
        ("nonbase.vvc.sao_stats_row_step", 4.0),
        ("vvc.coarse_rd_candidates", 2.0),
        ("vvc.rd_candidates", 4.0),
        // The chroma direction searched on key pictures only (five
        // candidates, full RD; P pictures keep the derived direction).
        // Staged J_real (k 0.1, dCPU +0.4%: x86 tune cost +0.42%, key
        // +6.3%; Jetson cycles +0.3% / +0.4% crowd / bodycam): TRAIN BETTER, J_real -0.2% (full -0.2%, low -0.3%;
        // PSNR-YUV -0.6%, NEG 0.0%), VAL BETTER, J_real -0.5% (full -0.5%,
        // low -0.6%; static -1.6%), no guard, pulse +0.02 dB. All-intra
        // fixed QP: PSNR-YUV -1.7%, Y 0.0%. Long GOP neutral (chirla
        // -0.02 / +0.06 / +0.01 dB). docs/handoff/vvc.md "vvc-intra".
        ("vvc.chroma_search", 1.0),
        ("vvc.chroma_search_inter", 0.0),
        ("vvc.pre_transform_zero_scale", 2.0),
        ("decision.codec_subpel_seed_lambdas", 0.05),
        // Directional P-frame intra estimate (`decision.intra_directional`,
        // engine `intra_estimate.rs`), estimated only where DC intra costs
        // under 2x inter, with this backend's RD fallback
        // (`inter_fallback`). J_real (k 0.1, dCPU 0.8): TRAIN (18 clips)
        // BETTER -0.3%, quality -0.3% full / -0.3% low (PSNR -0.5%, NEG
        // -0.2%, VMAF v1 +0.1%), 5/18 clips worse (static_meva_hospital
        // +0.9% / +1.9%), pulse +0.01 dB; VAL proxy-5 BETTER -1.0% (every
        // class better), pulse +0.05 dB. Cost-clip P frames +0.7%, key 0.
        // VVC Fast keeps it off (not screened at k 0.6).
        ("decision.intra_directional", 1.0),
        ("decision.intra_directional_dc_ratio", 2.0),
        // The final decision stage (`final_stage.rs`, VVC's pricing in
        // `backend/final_cost.rs`): the walked winner, merge candidate 0 and
        // the best core-mode intra decided by coded luma cost where they
        // screen within 0.03 λ per sample and the winner's error is under
        // 1 λ per sample (H.264's Default values). Fixed QP (quick draw
        // fixedqp-2026-11-20, n 24) J -1.5 % [-1.9, -1.2] (engine values
        // -1.7 %); whole encode +8.3 / +7.5 / +8.7 % instructions (Johnny,
        // KristenAndSara, WestWindEasy, 30 f, QP 36), most of it the intra
        // CUs it chooses being coded. Pool k 0.1, dCPU 8.2 % (draw
        // 2026-11-21): L1 -1.89 % [-2.38, -1.41], L2 -0.80 % [-1.37,
        // -0.34], L3 (108 clips, single-point) -0.76 % [-1.18, -0.36]
        // BETTER. VVC Fast pins it off (not screened).
        ("decision.final_stage", 1.0),
        ("decision.final_margin_lambdas", 0.03),
        ("decision.final_max_winner_lambdas", 1.0),
        // Filter-search effort by usage (`nc_encoder::UsageGate`): on non-base
        // P pictures, CTUs coded as skip over at least 3/4 of their area keep
        // SAO and ALF off without statistics (each CTU refreshed every 8
        // pictures). VVC reason: its SAO and ALF are wired to the gate (with
        // HEVC's SAO). nceval.train (k 0.1, base 1cb80965c): L3 (n 108) -0.05 %
        // [-0.16, +0.05] BETTER, final-check (n 34) -0.24 % [-0.37, -0.02]
        // BETTER; whole encode cycles Graviton3 -0.84 %, Graviton4 -0.77 %,
        // Zen 5 -0.72 % (docs/handoff/filter-effort.md). Fast sets its own;
        // Faster, Slow and Slower pin 0.
        ("filter.usage_quiet_share", 0.75),
        // Layer propagation on the flat stream's QP-cadence cycles
        // (`layer_propagation.rs`, `layers.propagation_flat`): base blocks the
        // last cycle's chain reused little go up to the leaf quantizer; rate
        // control only. Codec reason for a per-codec value: the shared
        // mechanism, adopted where the pool screens pass. nceval.train (k 0.1,
        // base f953cd97d): L3 (n 108) -0.28 % [-0.72, +0.15] BETTER, final-check (n 34) -0.84 % [-1.27, -0.43]
        // BETTER; whole encode cycles
        // Graviton3 +1.20 %, Zen 5 +1.86 %
        // (docs/handoff/temporal-lambda.md). Slow
        // inherits it (screened: L3 -0.25 %, final-check -0.39 %); Fast, Faster
        // and Slower pin it off.
        ("layers.propagation", 1.0),
        ("layers.propagation_flat", 1.0),
        ("layers.propagation_grid", 3.0),
        ("layers.propagation_prekey", 1.0),
        // Periodic keys planned 3 QP units finer than the inter level, adopted
        // with the key-frame RD partition search (3ebca4466). The search itself
        // is off at medium (reverted 2026-11-22): on the published front's chart
        // timing (150 f, one key) the head cost Zen 5 cycles AV1 +5.3 %, AV2
        // +9.1 %, VVC +5.9 % against the same head with the search, these finer
        // keys, the AV1 / AV2 key trellis and H.264's key Intra_8x8 off, which
        // outweighs its J (L3 -0.33 to -0.55 %). The finer key adds no search
        // and stays (coordinator decision); a screen of it alone is queued.
        ("rate.key_level_finer", 3.0),
        // Motion and sub-pel exits as linear threshold shifts (G2,
        // `linear_threshold.rs`): HEVC medium's values (hevc_600f_t15,
        // docs/analysis/g2-motion-thresholds-2026-11-22.md), which a VVC
        // medium study (g2y-vvc-medium, 29 trials from them, both key
        // shares) kept on its front; one shared setting, no VVC reason to
        // differ. Judged at the front slope k 0.1604 with the smaller CPU
        // saving of Zen 5 / Graviton 4 per share (1/150 -1.14 %, 1/300
        // -1.99 %): final check (2026-11-22 draw) 1/150 J -0.25 %
        // [-0.37, -0.14] (n 39), 1/300 J -0.40 % [-0.59, -0.09] (n 29); L3
        // 150 f J -0.34 % [-0.70, +0.02] (n 108); quality alone -0.07 /
        // -0.08 / -0.16 %; key pulse guarded <= +0.00 dB. Fast, Faster,
        // Slow, Slower and Veryslow pin 0 (not screened).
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
        // MC-confidence QP concentration on cadence base frames (e26b2447d), on the
        // above: medium dJ -0.34 %, dCPU +0.50 / +0.46 %, score -0.25 [-0.58, +0.04] /
        // -0.26 [-0.57, +0.02]. Fast fails the gate (score -0.10 / -0.08) and pins 0,
        // as do the unscreened Faster, Slow, Slower and Veryslow.
        ("rate.base_mc_aq_qp", 4.0),
        // The stillness-adaptive periodic-key cap (e0b983f17) at 0.7 buffers in place of its
        // 0.4, rising to 1.0 on fixed-camera scenes. Timed dev screen
        // on the above: medium dJ +0.34 %, dCPU -0.44 / -0.44 %, score +0.26 / +0.26 (0.4:
        // +0.53 / +0.56), kept under the owner's key-frame allowance (smaller keys, at most
        // +0.3). Fast sets the same; Faster, Slow, Slower and Veryslow pin the old cap. The first
        // key's setup is the engine's uniform one (docs/handoff/key-frame-size.md).
        ("rate.key_cap_buffer", 0.7),
        ("rate.key_cap_buffer_still", 1.0),
        // 8x8 inter CUs where finer motion pays (`fine_floor.rs`), HEVC's gate
        // (docs/analysis/salvage-review-2026-11-29.md): per superblock the floor is 8x8 where
        // the 8x8 vectors' SAD is at least 5 % under the 16x16 vectors' (motion gain 1, bias
        // -0.05), less the camera's motion (camera -1), else 16x16; the shared engine gate, the
        // values as HEVC's (no VVC syntax reason to differ). Adoption screen on families the
        // design clips did not come from (draw 2026-11-29, 61 clips, both chips, k 0.184):
        // dJ -1.59 %, dCPU +4.19 / +3.49 %, score -0.82 / -0.95, upper bound -0.33. Slow takes
        // it unscreened (between medium and slower's ungated 8x8 floor); faster and fast pin the
        // plain 16x16 floor (unscreened); slower and veryslow keep their ungated 8x8 floor.
        ("planner.inter_min_log2", 3.0),
        ("planner.fine_floor_bias", -0.05),
        ("planner.fine_floor_motion_gain", 1.0),
        ("planner.fine_floor_camera", -1.0),
    ];
    const PARAM_SPECS: &'static [&'static [nc_encoder::ParamSpec]] = &[
        VvcParams::SPECS,
        AlfSearchParams::SPECS,
        SaoSearchParams::SPECS,
    ];
    /// The ALF search settings are read when a picture is filtered, so each
    /// may take a non-base picture value (`nonbase.vvc.alf_*`).
    const FRAME_PARAM_SPECS: &'static [&'static [nc_encoder::ParamSpec]] =
        &[AlfSearchParams::SPECS, SaoSearchParams::SPECS];
    const SUPPORTS_BLOCK_QP: bool = true;
    // One `cu_qp_delta` per CTB quantization group; a 32x32 CTU repeats its
    // 64x64 square's offset (an exact, slightly redundant delta).
    const BLOCK_QP_LOG2: u8 = 6;
    /// Single-layer streams only: our decoder takes `cu_qp_delta` in the
    /// subset's own parameter sets, while a layered SPS goes to its general
    /// path, which has no `cu_qp_delta` yet (`decoder_blocks::validate_tools`).
    /// Layered streams keep one QP per picture until it does.
    fn enable_block_qp(&mut self) {
        if self.temporal_layers == 1 {
            self.block_qp = Some(block_qp::BlockQp::new());
        }
    }

    /// An estimate: the slice is entropy coded only at `end_frame`, so the
    /// recorded items are priced as the coding will adapt its contexts,
    /// from where the last reading stopped (afresh when a node trial cut
    /// them back past it).
    fn coded_bits(&mut self) -> Option<f64> {
        let mut pricing = self
            .item_pricing
            .take()
            .filter(|p| p.next <= self.items.len())
            .unwrap_or_else(|| ItemPricing {
                next: 0,
                bits: 0.,
                contexts: self.contexts.clone(),
            });
        let added = self.estimated_item_bits(&self.items[pricing.next..], &mut pricing.contexts);
        pricing.bits += f64::from(added);
        pricing.next = self.items.len();
        let bits = pricing.bits;
        self.item_pricing = Some(pricing);
        Some(bits)
    }

    /// The engine's offset where block QP is coded, else the picture's.
    fn block_qp_offset(&mut self, requested: i16) -> i16 {
        if self.block_qp.is_some() {
            requested
        } else {
            0
        }
    }

    // A flat field-by-field initialisation of the backend's state.
    #[allow(clippy::too_many_lines)]
    fn new(config: &EncoderConfig) -> Result<Self, ConfigError> {
        check_config(config)?;
        let params = VvcParams::from_overrides(&config.params);
        let ctu_log2 = params.ctu_log2()?;
        let partitioning = crate::coding_tree::Partitioning::of_modes(
            params.mtt.round() as u8,
            params.intra_mtt.round() as u8,
            ctu_log2,
        );
        let geometry = headers::Geometry::new(config.width, config.height, ctu_log2)
            .with_partitioning(partitioning);
        let (long_term_slot, tools) = sequence_tools(&params, config);
        let trellis = crate::trellis::TrellisQuant::from_params(
            &nc_encoder::QuantParams::from_overrides(&config.params),
            params.trellis_round_up >= 0.5,
            params.trellis_key_lambda_scale,
        );
        Ok(Self {
            geometry,
            qp: config.quantizer,
            inter_zero_bound_percent: (params.pre_transform_zero_scale * 100.).round() as u32,
            inter_zero_texture_percent: (params.zero_residual_texture * 100.).round() as u32,
            shave_gap: params.shave_gap.round() as usize,
            unit_zero_rd: params.unit_zero_rd,
            unit_zero_rd_max_levels: params.unit_zero_rd_max_levels,
            forward: forward_mode(&params, trellis.is_some() || params.dep_quant >= 0.5),
            rounding: Rounding::of(&params),
            chroma_qp: match nc_encoder::chroma_policy::ChromaPolicy::from_params(&config.params) {
                Some(policy) => ChromaQpTable::policy(policy),
                None => chroma_qp_table(&params),
            },
            colour: config.signal.colour,
            timing: headers::Timing::from_signal(config.signal.timing, config.frame_rate),
            level_idc: headers::level_idc(&geometry, config.frame_rate, None),
            frame_rate: config.frame_rate,
            key_qp_offset: config.key_qp_offset.unwrap_or_else(|| {
                nc_encoder::fixed_qp_key_offset(config.intra_period, KEY_QP_OFFSET_AT_REFERENCE)
                    + params.key_qp_offset_delta.round() as i32
            }),
            rate_control: false,
            refresh: None,
            chroma_search: [
                params.chroma_search >= 0.5,
                params.chroma_search >= 0.5 && params.chroma_search_inter >= 0.5,
            ],
            chroma_rd_candidates: params.chroma_rd_candidates.round() as usize,
            sao_search: SaoSearch::new(&SaoSearchParams::from_overrides(&config.params)),
            sao_outcome: nc_encoder::OutcomeTracker::default(),
            filter_usage: None,
            repeat_block: None,
            key_intra_search: params.key_intra_search(&config.params),
            shape_modes: (
                params.shape_inherited_modes.round() as usize,
                params.shape_rd_candidates.round() as usize,
            ),
            leaf_modes: [None; LEAF_SIZES],
            split_modes: params.split_inherited_modes.round() as usize,
            inter_intra_search: params.inter_intra_search(&config.params),
            trellis,
            // Used only where dependent quantisation and the trellis are off
            // (`reconstruct_unit`).
            rd_trim: nc_encoder::RateTrim::from_overrides(&config.params),
            dep_quant_search: crate::dep_quant::Settings {
                lambda_scales: [
                    params.dep_quant_lambda_scale,
                    params.dep_quant_chroma_scale,
                    params.dep_quant_key_scale,
                ],
                decide_survivors: params.dep_quant_decide_survivors.round() as usize,
                survivors: [
                    params.dep_quant_survivors.round() as usize,
                    params.dep_quant_chroma_survivors.round() as usize,
                ],
            },
            isp_search: params.isp_search(),
            affine_search: params.affine_search(),
            mts_search: params.mts_search(),
            lfnst_search: params.lfnst_search(),
            pairwise_merge_reach: params.pairwise_merge_reach.round() as i32,
            pairwise_merge_check: params.pairwise_merge_check >= 0.5,
            pairwise_merge_sure_ratio: params.pairwise_merge_sure_ratio,
            amvr_precisions: crate::motion::Amvr::searched(params.amvr_search.round() as u8),
            amvr_search_min_mvd: params.amvr_search_min_mvd,
            early_merge_lambdas: params.early_merge_lambdas,
            quant_scratch: Box::default(),
            planning_scratch: std::cell::RefCell::default(),
            final_screen: final_cost::ScreenedIntra::default(),
            items: Vec::new(),
            item_pricing: None,
            sao: nc_encoder::sao::PictureSao::default(),
            tools,
            alf: crate::alf::Decision::default(),
            alf_search: AlfSearch::new(&AlfSearchParams::from_overrides(&config.params)),
            current: None,
            cached_luma: None,
            cached_luma_samples: Vec::new(),
            inter_predictions: Default::default(),
            unit_prediction: Vec::new(),
            cclm: crate::cclm::CclmScratch::default(),
            cclm_lambda_scale: params.cclm_lambda_scale,
            mip_rd_candidates: params.mip_rd_candidates.round() as usize,
            rd_prediction: std::cell::RefCell::default(),
            rd_best_prediction: std::cell::RefCell::default(),
            amvr_prediction: std::cell::RefCell::default(),
            contexts: Contexts::new(config.quantizer, false),
            inter: false,
            encoder_info: None,
            poc: 0,
            next_poc: 0,
            temporal_layers: config.temporal_layers,
            references: References::new(config.temporal_layers, long_term_slot, &tools),
            active_ref: PRIMARY_REF_IDX,
            lambda: 1.,
            psy_rd: None,
            dsp: Dsp::new(),
            motion: MotionGrid::new(
                geometry.coded_width,
                geometry.coded_height,
                ctu_log2,
                tools.merge_candidates,
            )
            .with_slots(nc_encoder::reference_slots(config.temporal_layers)),
            block_qp: None,
            deblock_offsets: params.deblock_offsets(),
            cu_trial: cu_trial::CuTrial::new(params.trial_full_intra >= 0.5),
            node_trials: node_trial::NodeTrials::default(),
        })
    }
    fn superblock_log2(&self) -> u8 {
        self.geometry.ctu_log2
    }
    /// A 64x64 CU with `vvc.tx64` is one 64-point unit coding its 32x32
    /// lowest frequencies (H.266 §7.4.11.x zero-out); without it, four
    /// 32x32 units code every frequency.
    fn full_spectrum_log2(&self) -> u8 {
        if self.tools.large_transforms {
            transform_tree::MAX_TB_LOG2
        } else {
            self.geometry.ctu_log2
        }
    }
    fn min_block_log2(&self) -> u8 {
        headers::MIN_QT_LOG2
    }
    fn coded_size(&self, width: usize, height: usize) -> (usize, usize) {
        let geometry = headers::Geometry::new(width, height, self.geometry.ctu_log2);
        (geometry.coded_width, geometry.coded_height)
    }
    /// Deblocking's long luma filter modifies up to 7 samples beside an
    /// edge between 32-sample blocks (§8.8.3), SAO's edge offset reads
    /// one more (§8.8.4), and ALF then filters each sample over a 7x7
    /// diamond (3 more, §8.8.5.2) with a class taken from a window reaching
    /// 6 samples past its 4x4 block (§8.8.5.3): about 14 luma samples (12
    /// for chroma: 3 deblocked, 1 SAO, 2 ALF chroma samples); 16 with
    /// margin, as AV1. The default 8 covers deblocking and SAO only.
    fn loop_filter_reach(&self) -> usize {
        VVC_LOOP_FILTER_REACH
    }
    fn supports_inter(&self) -> bool {
        true
    }
    fn luma_filter(&self) -> Option<Filter> {
        Some(Filter::HevcLuma)
    }
    // Exact: VVC's quarter-sample luma filter is HEVC's (`inter.rs`), the
    // filter the engine ranks with, and the reference does not change during
    // the picture walk, so the cached samples equal a fresh prediction.
    const CACHE_EXACT_LUMA: bool = true;

    fn cache_exact_luma(
        &mut self,
        block: &Block,
        mv: Mv,
        filter: Filter,
        prediction: &[u8],
        _stats: nc_dsp::Variance,
    ) {
        if filter != Filter::HevcLuma {
            return;
        }
        self.cached_luma_samples.clear();
        self.cached_luma_samples.extend_from_slice(prediction);
        self.cached_luma = Some((*block, mv, self.active_ref));
    }

    fn lambda(&self) -> f32 {
        self.lambda
    }
    fn supports_intra_leaf_cost(&self) -> bool {
        true
    }
    fn intra_leaf_cost(&mut self, source: &Picture, block: &Block) -> Option<f32> {
        let quant = self.quantizers().plane(PlaneIndex::Y, true);
        Some(crate::intra::leaf_cost(
            &self.dsp,
            source,
            (block, self.tools.max_tb_log2()),
            &self.contexts,
            quant,
            self.lambda,
            &mut self.quant_scratch[0],
        ))
    }

    fn inter_leaf_cost(
        &self,
        source: &Picture,
        reference: &Picture,
        block: &Block,
        mv: Mv,
    ) -> Option<f32> {
        let quant = self.quantizers().plane(PlaneIndex::Y, false);
        let (sse, coefficient_bits) = crate::inter_cost::luma_cost(
            &self.dsp,
            (source, None),
            reference,
            (block, mv, None),
            &self.contexts.coeff,
            (quant, self.tools.max_tb_log2()),
            &mut self.planning_scratch.borrow_mut(),
        );
        // The planner measures the previous picture, which is the active
        // reference between CU decisions (`encode_block` restores it).
        debug_assert_eq!(self.active_ref, PRIMARY_REF_IDX);
        let mode_bits = self.mode_bits(block, &PredictionMode::Inter(mv));
        Some(sse + self.lambda * (coefficient_bits + mode_bits))
    }

    // Merge candidates off the quarter-sample grid (merged from affine
    // neighbours, pairwise averages) are not offered: the engine prices
    // quarter samples only. Each vector is offered once (the engine measures
    // every entry; longer merge lists repeat the zero vector). Only the
    // candidates into the reference being decided are offered.
    fn mv_candidates(&mut self, block: &Block, out: &mut Vec<Mv>) {
        let ref_idx = self.active_ref;
        let p = self.cache_predictors(block);
        let start = out.len();
        let amvp = &p.amvp[crate::motion::Amvr::Quarter as usize];
        for mv in p
            .merge
            .vectors_into(ref_idx)
            .chain(amvp.iter().copied())
            .filter_map(Mv16::quarter)
        {
            if !out[start..].contains(&mv) {
                out.push(mv);
            }
        }
    }
    fn begin_cu_trial(&mut self, block: &Block, recon: &Picture) -> bool {
        self.save_cu_trial(block, recon)
    }
    fn cu_trial_cost(&mut self, block: &Block, source: &Picture, recon: &Picture) -> f32 {
        self.coded_cu_cost(block, source, recon)
    }
    fn undo_cu_trial(&mut self, recon: &mut Picture) {
        self.restore_cu_trial(recon);
    }
    fn end_cu_trial(&mut self) {
        self.cu_trial.end();
    }
    fn final_intra_screen(
        &mut self,
        source: &Picture,
        recon: &Picture,
        block: &Block,
    ) -> Option<(f32, f32)> {
        // The screen predicts and measures whole square CUs; a multi-type
        // tree leaf (`vvc.mtt`) has none, as `begin_cu_trial` has no trial.
        (self.prices_final_candidates() && block.is_square())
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

    /// The pricing predicts from the primary reference only.
    fn prices_final_candidates(&self) -> bool {
        self.active_ref == PRIMARY_REF_IDX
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
        self.last_leaf_skipped()
    }
    /// The zero vector, not the first merge vector the default would
    /// offer: VVC's static skips are only the two below.
    fn static_skip_vector(&mut self, _block: &Block) -> Option<Mv> {
        Some(Mv::ZERO)
    }
    /// A repeat frame's CUs (`StaticSkipTest::repeat`) and the CUs the
    /// engine's noise skip passes (`test.within_noise`,
    /// `decision.noise_skip`): coded at the zero vector with no residual, a
    /// skip CU where a merge candidate is zero (H.266 §7.3.11.5). VVC has no
    /// still-skip test of its own.
    fn try_static_skip(
        &mut self,
        block: &Block,
        _source: &Picture,
        reference: &Picture,
        recon: &mut Picture,
        test: StaticSkipTest,
    ) -> bool {
        if !(test.repeat || test.within_noise) {
            return false;
        }
        copy_zero_vector_prediction(&self.dsp, block, reference, recon);
        self.repeat_block = Some((block.x, block.y));
        true
    }
    fn skip_vector(&mut self, block: &Block) -> Option<Mv> {
        let ref_idx = self.active_ref;
        self.cache_predictors(block)
            .merge
            .first_into(ref_idx)
            .and_then(Mv16::quarter)
    }
    /// Speed heuristic (`vvc.early_merge_lambdas`, HEVC Fast's early merge):
    /// a leaf whose first merge candidate is the planner's whole-sample
    /// vector and already predicts it within the threshold (SSE per sample
    /// in λ) is coded with it, skipping the engine's candidate measurements,
    /// sub-sample refinements and exact predictions. Such a block's residual
    /// is about to quantise away, and merge index 0 is its cheapest vector
    /// signalling, so another candidate rarely pays. VVC Default, Jetson
    /// cycles (chart clips, 150 f, CBR 600) / L1 J (2026-11-14 draw): 0.03
    /// -0.9% / +0.27% [-0.07, +0.67]; 0.1 failed L1 (J +2.7%, crowd and
    /// low-light quality guards).
    fn prefer_cached_inter(
        &mut self,
        block: &Block,
        mv: Mv,
        stats: nc_dsp::Variance,
        lambda: f32,
    ) -> bool {
        self.early_merge_lambdas > 0.0
            && self.inter
            && mv.is_full_pel()
            && (stats.sse as f32) <= self.early_merge_lambdas * lambda * block.area() as f32
            && self
                .cache_predictors(block)
                .merge
                .first_into(PRIMARY_REF_IDX)
                == Some(Mv16::from_quarter(mv))
    }
    fn mode_bits(&self, block: &Block, mode: &PredictionMode) -> f32 {
        let computed;
        let p = match &self.current {
            Some((cached, p)) if cached == block => p,
            _ => {
                computed = self.motion.predictors(block, self.active_ref);
                &computed
            }
        };
        let c = &self.contexts;
        match *mode {
            PredictionMode::IntraDc => {
                // Price the shared engine's DC candidate with the actual MPM list.
                // Direction refinement happens after the engine selects intra.
                let direction = crate::intra::mode_bits(c, p.mpm, crate::intra::DC);
                let isp =
                    if self.tools.isp && crate::isp::signalled(block, self.tools.max_tb_log2()) {
                        c.isp_mode.bits(false)
                    } else {
                        0.
                    };
                c.skip[p.skip_ctx].bits(false)
                    + c.intra[p.intra_ctx].bits(true)
                    + direction
                    + isp
                    + c.chroma_mode.bits(false)
            }
            PredictionMode::Inter(mv) => self.vector_bits(block, p, Mv16::from_quarter(mv)),
        }
    }
    fn rate_model(&self) -> nc_encoder::RateModel {
        RATE_MODEL
    }
    fn relative_quantizer(&self) -> f32 {
        self.qp as f32 / headers::MAX_QP as f32
    }
    fn supports_temporal_layers(&self) -> bool {
        true
    }
    /// The last high-quality picture as a second entry of RPL0
    /// (`references.rs`) and `ref_idx_l0` 1 per CU (§7.3.11.7).
    fn supports_second_reference(&self) -> bool {
        true
    }
    /// RPL0 keeps the long-term slot's picture listed on every picture and
    /// a recovery picture lists it alone (`references.rs`).
    fn supports_long_term_reference(&self) -> bool {
        true
    }
    fn select_reference(&mut self, _block: &Block, reference: ReferenceChoice) {
        self.set_active_ref(reference.single_index());
    }
    fn set_rate_control_enabled(&mut self, enabled: bool) {
        self.rate_control = enabled;
    }
    fn set_frame_params(&mut self, params: &nc_encoder::ParamOverrides) {
        self.alf_search
            .configure(&AlfSearchParams::from_overrides(params));
        self.sao_search
            .configure(&SaoSearchParams::from_overrides(params));
    }
    fn set_refresh(&mut self, window: Option<&nc_encoder::RefreshWindow>) {
        self.refresh = window.cloned();
    }
    fn set_filter_effort(&mut self, effort: nc_encoder::FilterEffort) {
        self.filter_usage = effort.usage;
    }

    /// A `user_data_unregistered` SEI (ITU-T H.274, payloadType 5) after
    /// the key pictures' parameter sets.
    fn set_encoder_info(&mut self, payload: Option<Vec<u8>>) {
        self.encoder_info = payload.map(|payload| {
            nc_common::nal::sei_rbsp(nc_common::nal::SEI_USER_DATA_UNREGISTERED, &payload)
        });
    }

    /// The SPS level from the next IRAP picture on covers `rate`.
    fn set_stream_rate(&mut self, rate: Option<nc_encoder::StreamRate>) {
        self.level_idc = headers::level_idc(&self.geometry, self.frame_rate, rate);
    }

    fn begin_frame(&mut self, plan: &FramePlan) {
        // Directions are inherited only from this picture's leaves.
        self.leaf_modes = [None; LEAF_SIZES];
        self.qp = if plan.frame_type == FrameType::Key && !self.rate_control {
            nc_encoder::offset_key_quantizer(plan.quantizer, self.key_qp_offset, 0, headers::MAX_QP)
        } else {
            plan.quantizer
        };
        self.items.clear();
        self.item_pricing = None;
        self.sao = nc_encoder::sao::PictureSao::default();
        self.sao_search.pending = None;
        self.alf_search.begin_picture();
        self.sao_outcome.begin_picture();
        self.alf = crate::alf::Decision::default();
        self.inter = plan.frame_type == FrameType::Inter;
        self.inter_intra_search.begin_picture();
        self.poc = if self.inter { self.next_poc } else { 0 };
        self.lambda = LAMBDA_AT_QP12 * 2f32.powf((self.qp as f32 - 12.) / 3.) * plan.lambda_scale;
        self.contexts =
            Contexts::new(self.qp, self.inter).with_dependent_quantization(self.tools.dep_quant);
        let decision = (self.tools.dep_quant && self.dep_quant_search.decide_survivors > 0)
            .then_some(&self.contexts.coeff);
        for scratch in &mut *self.quant_scratch {
            scratch.set_decision_contexts(decision);
        }
        self.begin_block_qp_frame();
        self.references.begin(plan.references, self.poc, self.inter);
        self.motion.select_references(
            plan.references.reference.slot,
            self.references.syntax.active_references(),
        );
        self.active_ref = PRIMARY_REF_IDX;
        self.motion.reset(self.temporal_mvp());
        self.current = None;
        self.cached_luma = None;
        // The engine codes every accepted static skip at once; a picture
        // starts with none pending and no intra screen of its own.
        self.repeat_block = None;
        self.final_screen.begin_picture();
    }
    fn begin_superblock(&mut self, x: usize, y: usize) {
        self.items.push(syntax::Item::Ctu { x, y });
        self.begin_quant_group(x, y);
        self.motion.begin_ctu(x);
        self.current = None;
    }
    fn write_partition(&mut self, node: &Block, split: bool) {
        let split = if split {
            TreeSplit::Quad
        } else {
            TreeSplit::None
        };
        self.push_split(node, split);
    }
    /// The cheapest inter leaf at the current probabilities, for the
    /// shared planner: a skipped CU on merge candidate 0 (`cu_skip_flag`
    /// at its cheapest context, `merge_idx` bin 0). Without it a split paid
    /// only its split bins, and whole-sample variance gains worth under a
    /// bit split 64x64 CUs, which the 64-point transform (`vvc.tx64`) codes
    /// more cheaply than four 32x32 ones (see the AV1 backend's estimate).
    fn planner_leaf_bits(&self) -> f32 {
        let skip = self
            .contexts
            .skip
            .iter()
            .map(|&c| c.bits(true))
            .fold(f32::INFINITY, f32::min);
        skip + self.contexts.merge_idx.bits(false)
    }
    fn partition_bits(&self, node: &Block, split: bool) -> f32 {
        let split = if split {
            TreeSplit::Quad
        } else {
            TreeSplit::None
        };
        let (allowed, contexts) = self.split_choices(node);
        crate::coding_tree::bits(&self.contexts.tree, allowed, contexts, split)
    }
    // Intra slices declare shapes only with `vvc.intra_mtt` (their split
    // constraints allow none otherwise).
    fn partition_shapes(&self, node: &Block) -> ShapeSet {
        if !node.is_inside(self.geometry.coded_width, self.geometry.coded_height) {
            return ShapeSet::EMPTY;
        }
        let (allowed, _) = self.split_choices(node);
        PartitionShape::ALL
            .into_iter()
            .filter(|&shape| allowed.permits(TreeSplit::Shape(shape)))
            .fold(ShapeSet::EMPTY, ShapeSet::with)
    }
    fn shape_bits(&self, node: &Block, shape: PartitionShape) -> f32 {
        let (allowed, contexts) = self.split_choices(node);
        crate::coding_tree::bits(
            &self.contexts.tree,
            allowed,
            contexts,
            TreeSplit::Shape(shape),
        )
    }
    fn write_shape(&mut self, node: &Block, shape: PartitionShape) {
        self.push_split(node, TreeSplit::Shape(shape));
    }
    fn encode_block(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Picture,
        reference: Option<&Picture>,
        reconstruction: &mut Picture,
    ) {
        self.begin_block_qp(decision.qp_offset);
        self.set_active_ref(decision.reference.single_index());
        let (mode, (intra_mode, mut chroma_mode, isp)) =
            self.block_mode(block, decision, source, reference, reconstruction);
        let motion = self.block_motion(block, mode, source, reference);
        // A sub-partitioned luma quantised to nothing is coded whole instead.
        let mut isp_luma = isp.and_then(|split| {
            self.reconstruct_isp(block, split, intra_mode, source, reconstruction)
                .map(|luma| (split, luma))
        });
        let isp = isp_luma.as_ref().map(|&(split, _)| split);
        let mut levels: [Vec<i32>; 3] = Default::default();
        let max_tb_log2 = self.tools.max_tb_log2();
        let count = transform_tree::count(block, max_tb_log2);
        let quantizers = self.quantizers();
        let mut unit_prediction = std::mem::take(&mut self.unit_prediction);
        let lambdas = [self.lambda, quantizers.chroma_lambda(self.lambda)];
        let (mut mts, mut lfnst) = (0, 0);
        let intra_direction = motion.is_none().then_some(intra_mode);
        let search = self.transform_search(block, intra_direction);
        for plane in PlaneIndex::ALL {
            if plane == PlaneIndex::Y
                && let Some((_, luma)) = isp_luma.take()
            {
                levels[0] = luma;
                continue;
            }
            if plane == PlaneIndex::U && motion.is_none() {
                let modes = (crate::mip::as_direction(intra_mode), chroma_mode);
                chroma_mode = self.choose_cclm(source, reconstruction, block, modes);
            }
            let shift = usize::from(plane != PlaneIndex::Y);
            let mut buffer = std::mem::take(&mut self.inter_predictions[plane as usize]);
            let inter_prediction = motion.map(|motion| {
                self.inter_prediction(
                    block,
                    &motion,
                    plane,
                    reference.expect("inter frame reference"),
                    &mut buffer,
                );
                &buffer
            });
            let mut quant = quantizers.plane(plane, motion.is_none());
            // Implicit MTS leaves a MIP CU the DCT-II (§8.7.4.1).
            if crate::mip::Mip::of(intra_mode).is_some() && motion.is_none() {
                quant.transform = crate::mts::Selection::Dct2;
            }
            let searched = plane == PlaneIndex::Y && (search.mts || search.lfnst);
            let direction = [intra_mode, chroma_mode][shift];
            for (index, tu) in transform_tree::units(block, max_tb_log2).enumerate() {
                let prediction = match &inter_prediction {
                    Some(prediction) if tu == *block => prediction,
                    Some(prediction) => {
                        transform_tree::extract(
                            prediction,
                            block,
                            &tu,
                            shift,
                            &mut unit_prediction,
                        );
                        &unit_prediction
                    }
                    None => {
                        let unit = (&tu, block);
                        let mode = (plane, direction);
                        self.intra_prediction(reconstruction, unit, mode, &mut unit_prediction);
                        &unit_prediction
                    }
                };
                let unit = (tu.x >> shift, tu.y >> shift, tu.width() >> shift);
                let (mut level, unit_mts, unit_lfnst) = self.code_unit(
                    (source, reconstruction),
                    (block, plane, intra_direction, searched.then_some(search)),
                    (unit, prediction),
                    (quant, lambdas),
                );
                mts = mts.max(unit_mts);
                lfnst = lfnst.max(unit_lfnst);
                if plane != PlaneIndex::Y && lfnst != 0 {
                    self.clip_lfnst_chroma(reconstruction, plane, (unit, prediction), &mut level);
                }
                transform_tree::place(&mut levels[plane as usize], count, index, level);
            }
            self.inter_predictions[plane as usize] = buffer;
        }
        self.unit_prediction = unit_prediction;
        let residual =
            transform_tree::coded_units(block, isp, &levels, self.tools.max_tb_log2()).any();
        let qp_delta = self.end_block_qp(block, residual);
        self.push_leaf(
            block,
            motion,
            levels,
            (intra_mode, chroma_mode, isp),
            qp_delta,
            (mts, lfnst),
        );
        self.current = None;
        self.repeat_block = None;
        // The next CU's decision starts from the previous picture.
        self.active_ref = PRIMARY_REF_IDX;
    }
    fn loop_filter_frame(&mut self, recon: &mut Picture) {
        let qp = crate::filter::DeblockQp {
            frame: self.quantizers().qp,
            blocks: self.block_qp.as_ref().map(|b| (&b.map, &self.chroma_qp)),
            offsets: self.deblock_offsets,
        };
        crate::filter::apply(&self.dsp, recon, &self.motion, &qp);
    }
    fn filter_frame(&mut self, source: &Picture, recon: &mut Picture) {
        self.loop_filter_frame(recon);
        self.decide_sao(source, recon);
        let params: Vec<crate::sao::CtbSao> = self.sao.ctbs.iter().map(|(p, _)| *p).collect();
        crate::sao::apply(&self.dsp, recon, &params, self.geometry.ctu_size());
        self.alf = crate::alf::Decision::default();
        if self.tools.alf {
            let ctu = self.geometry.ctu_size();
            // All-skip P-frame CTBs copy samples their reference already
            // filtered (`vvc.alf_skip_unchanged`).
            let own = match self.alf_search.skip_unchanged {
                _ if !self.inter => None,
                AlfSkip::None => None,
                AlfSkip::Skipped => Some(self.motion.skipped_ctus()),
                AlfSkip::LumaPredicted => Some(self.motion.luma_predicted_ctus()),
            };
            let skip_shares = self.motion.skip_shares_ctus();
            let usage = self
                .filter_usage
                .filter(|_| self.inter)
                .map(|gate| self.alf_search.usage_skips(&gate, &skip_shares));
            let skipped = nc_encoder::merge_skips(own, usage);
            self.alf = self.alf_search.filter(
                &self.dsp,
                (source, recon),
                ctu,
                self.inter,
                skipped.as_deref(),
                &skip_shares,
                self.lambda,
                &self.contexts,
            );
        }
    }
    fn commit_frame(&mut self) {
        // Recode attempts and dropped frames must not advance the reference
        // POC or replace the collocated motion.
        self.next_poc = self.poc.wrapping_add(1);
        if self.tools.temporal_mvp {
            for slot in 0..nc_encoder::reference_slots(self.temporal_layers) {
                if self.references.plan.refresh.contains(slot) {
                    self.motion.store_motion_field(slot);
                }
            }
        }
        self.references.commit(self.poc);
        let samples = self.geometry.coded_width * self.geometry.coded_height;
        self.inter_intra_search.commit(self.inter, samples);
        if let Some(classes) = self.sao_search.pending.take() {
            self.sao_search.classes = classes;
        }
        if self.tools.alf {
            self.alf_search.commit();
        }
        self.sao_outcome.commit();
    }
    fn end_frame(&mut self) -> Vec<u8> {
        // A picture whose CTBs all leave ALF off disables it in its slice.
        let alf_enabled = self.alf.ctbs.iter().any(Option::is_some);
        let signalled = self.alf.signalled.is_some();
        let mut cabac = CabacWriter::new();
        let mut contexts =
            Contexts::new(self.qp, self.inter).with_dependent_quantization(self.tools.dep_quant);
        for item in &self.items {
            match item {
                syntax::Item::Ctu { x, y } => {
                    let ctu = self.geometry.ctu_size();
                    let columns = self.geometry.coded_width.div_ceil(ctu);
                    let index = y / ctu * columns + x / ctu;
                    let params = |i: usize| {
                        self.sao.ctbs.get(i).copied().unwrap_or((
                            crate::sao::CtbSao::default(),
                            crate::sao::Signal::Explicit,
                        ))
                    };
                    crate::sao::code(
                        &mut cabac,
                        &mut contexts,
                        params(index),
                        (*x > 0).then(|| params(index - 1).0),
                        (*y > 0).then(|| params(index - columns).0),
                    )
                    .expect("valid SAO");
                    if alf_enabled {
                        let decision = |i: usize| self.alf.ctbs[i];
                        crate::alf::code(
                            &mut cabac,
                            &mut contexts,
                            decision(index),
                            (
                                (*x > 0).then(|| decision(index - 1)),
                                (*y > 0).then(|| decision(index - columns)),
                            ),
                            signalled,
                        )
                        .expect("valid ALF");
                    }
                }
                &syntax::Item::Split {
                    allowed,
                    contexts: split_contexts,
                    split,
                } => {
                    crate::coding_tree::code(
                        &mut cabac,
                        &mut contexts.tree,
                        allowed,
                        split_contexts,
                        split,
                    )
                    .expect("an allowed split");
                }
                syntax::Item::Leaf {
                    contexts: neighbours,
                    coding,
                } => {
                    syntax::block(
                        &mut cabac,
                        &mut contexts,
                        &self.dsp,
                        (self.inter, self.references.syntax.active, self.tools),
                        neighbours,
                        coding,
                    );
                }
            }
        }
        cabac.encode_terminate(true);
        let mut coded = cabac.finish();
        coded.trailing_bits();
        let mut slice = self.slice_header();
        slice.extend(coded.into_bytes());
        let mut out = Vec::new();
        if !self.inter {
            self.write_parameter_sets(&mut out);
            // Prefix SEI precedes the picture's first slice (H.266 §7.4.2.4.4).
            if let Some(sei) = &self.encoder_info {
                headers::nal(headers::PREFIX_SEI_NUT, sei, &mut out);
            }
        }
        // Each picture carries the bank it uses, so no picture depends on
        // another's APS (a lost picture never breaks a later one).
        if let Some(bank) = self.alf.signalled.as_ref().filter(|_| alf_enabled) {
            headers::temporal_nal(
                headers::PREFIX_APS_NUT,
                self.references.plan.position.layer,
                &bank.rbsp(ALF_APS_ID),
                &mut out,
            );
        }
        headers::temporal_nal(
            self.picture_kind().nal_type(),
            self.references.plan.position.layer,
            &slice,
            &mut out,
        );
        out
    }
}

/// Reject what this backend cannot code of `config` (before its parameters).
fn check_config(config: &EncoderConfig) -> Result<(), ConfigError> {
    if config.codec != Codec::Vvc {
        return Err(ConfigError::Unsupported("VvcBackend requires Codec::Vvc"));
    }
    if config.width > headers::MAX_DIMENSION || config.height > headers::MAX_DIMENSION {
        return Err(ConfigError::Unsupported(
            "VVC dimensions are limited to 4096",
        ));
    }
    if config.quantizer > headers::MAX_QP {
        return Err(ConfigError::Quantizer {
            value: config.quantizer,
            min: 0,
            max: headers::MAX_QP,
        });
    }
    // Affine candidate lists (`affine_candidates`) know one reference only;
    // a long-term reference is never active beside another one.
    if nc_encoder::second_reference_enabled(&config.params)
        && VvcParams::from_overrides(&config.params).affine >= 0.5
    {
        return Err(ConfigError::SecondReference("not with vvc.affine yet"));
    }
    Ok(())
}

/// Reference index of the previous picture
/// (`ReferenceChoice::Primary.single_index()`).
const PRIMARY_REF_IDX: u8 = 0;

/// The `merge_idx` of the first merge candidate equal to `mv` into the
/// reference of the predictors `p`.
#[inline]
fn merge_position(p: &crate::motion::Predictors, mv: Mv16) -> Option<usize> {
    p.merge.position(mv, p.amvp_ref)
}

/// The encoder's forward rounding offsets, in 1/512 of a step.
#[derive(Debug, Clone, Copy)]
struct Rounding {
    intra: i32,
    /// Luma, chroma.
    inter: [i32; 2],
}

impl Rounding {
    /// The rounding offsets `params` set.
    fn of(params: &VvcParams) -> Self {
        Self {
            intra: params.intra_rounding.round() as i32,
            inter: [
                params.inter_rounding.round() as i32,
                params.chroma_inter_rounding.round() as i32,
            ],
        }
    }
}

impl VvcBackend {
    /// Record coded CU `block` (its `levels` and directions) for the slice
    /// data and in the neighbour grid.
    fn push_leaf(
        &mut self,
        block: &Block,
        motion: Option<Motion>,
        levels: [Vec<i32>; 3],
        (intra_mode, chroma_mode, isp): (u8, u8, Option<crate::isp::Split>),
        qp_delta: Option<i32>,
        (mts, lfnst): (u8, u8),
    ) {
        let p = self.predictors(block);
        let ref_idx = self.active_ref;
        let inter = motion.map(|motion| syntax::Inter {
            motion,
            ref_idx,
            syntax: self.inter_syntax(block, &p, motion, ref_idx),
        });
        let coded = transform_tree::coded_units(block, isp, &levels, self.tools.max_tb_log2());
        let merged = inter.is_some_and(|i| {
            matches!(
                i.syntax,
                syntax::InterSyntax::Merge(_) | syntax::InterSyntax::SubblockMerge(_)
            )
        });
        let skip = merged && !coded.any();
        self.items.push(syntax::Item::Leaf {
            contexts: p.contexts(),
            coding: syntax::Coding {
                inter,
                cu: *block,
                levels,
                skip,
                intra_mode,
                chroma_mode,
                isp,
                qp_delta,
                mts,
                lfnst,
            },
        });
        self.motion
            .record(block, motion.as_ref(), ref_idx, skip, intra_mode, &coded);
    }

    /// The cheapest signalling of inter CU motion `motion` into reference
    /// `ref_idx` given the CU's predictors `p`: a merge candidate equal to
    /// it, else AMVP.
    fn inter_syntax(
        &self,
        block: &Block,
        p: &crate::motion::Predictors,
        motion: Motion,
        ref_idx: u8,
    ) -> syntax::InterSyntax {
        match motion {
            Motion::Vector(mv) => {
                debug_assert_eq!(p.amvp_ref, ref_idx);
                if let Some(index) = merge_position(p, mv) {
                    return syntax::InterSyntax::Merge(index);
                }
                let amvp = &p.amvp;
                let (amvr, mvp, _) = syntax::amvp_coding(&self.contexts, amvp, mv);
                syntax::InterSyntax::Amvp {
                    mvp,
                    amvr,
                    mvd: syntax::mvd_of(mv, amvp[amvr as usize][mvp], amvr),
                }
            }
            Motion::Affine(model) => {
                if let Some(index) = self.subblock_merge_position(block, &model) {
                    return syntax::InterSyntax::SubblockMerge(index);
                }
                let preds = crate::affine_candidates::amvp_list(&self.motion, block, model.six);
                let (mvp, mvd, _) = syntax::affine_amvp_coding(&self.contexts, &preds, &model);
                syntax::InterSyntax::AffineAmvp { mvp, mvd }
            }
        }
    }

    /// Quantise one transform unit of `plane` at `(x, y)` against its
    /// `prediction` (trellis at the plane's λ when on) and store its
    /// reconstruction; returns its levels (empty, allocating nothing, when
    /// all are zero).
    #[allow(
        clippy::inline_always,
        reason = "the coded-block path: outlined (three callers) it cost 0.3% of a VVC Fast encode (x86 callgrind)"
    )]
    #[inline(always)]
    fn reconstruct_unit(
        &mut self,
        source: &Picture,
        reconstruction: &mut Picture,
        plane: PlaneIndex,
        unit: (usize, usize, usize),
        prediction: &[u8],
        (quant, lambdas): (recon::Quant, [f32; 2]),
    ) -> Vec<i32> {
        let search = if self.tools.dep_quant {
            let ch = usize::from(plane != PlaneIndex::Y);
            Some(recon::LevelSearch::Dependent(crate::dep_quant::DepQuant {
                contexts: &self.contexts.coeff,
                ch,
                lambda: self.dep_quant_lambdas(lambdas)[ch],
                survivors: self.dep_quant_search.survivors[ch],
            }))
        } else if let Some(trellis) = self.trellis.as_mut() {
            trellis
                .for_block(&self.contexts.coeff, plane, self.inter, lambdas)
                .map(recon::LevelSearch::Trellis)
        } else {
            self.rd_trim
                .as_ref()
                .filter(|t| plane == PlaneIndex::Y && t.covers(!self.inter))
                .map(|trim| recon::LevelSearch::RateTrim(trim, f64::from(lambdas[0])))
        };
        let scratch = &mut self.quant_scratch[0];
        let level = recon::quantize_rect(
            &self.dsp, source, plane, unit, prediction, quant, search, scratch,
        );
        let scaling = recon::Scaling {
            qp: quant.qp,
            dependent: self.tools.dep_quant,
            transform: quant.transform,
            secondary: quant.secondary,
        };
        recon::store(
            &self.dsp,
            reconstruction,
            plane,
            unit,
            prediction,
            level,
            scaling,
        );
        let level = level.to_vec();
        if self.drops_residual(
            source,
            reconstruction,
            (plane, unit, prediction),
            &level,
            lambdas,
        ) {
            recon::store(
                &self.dsp,
                reconstruction,
                plane,
                unit,
                prediction,
                &[],
                scaling,
            );
            return Vec::new();
        }
        level
    }

    /// Dependent quantisation's λ by channel (luma, chroma) from the
    /// planes' `lambdas`.
    fn dep_quant_lambdas(&self, lambdas: [f32; 2]) -> [f32; 2] {
        self.dep_quant_search.lambdas(lambdas, !self.inter)
    }

    /// The per-unit keep/drop check (`vvc.unit_zero_rd`): whether P-picture
    /// unit `unit` of `plane`, coded with `levels` into `reconstruction`,
    /// costs more than its `prediction` alone, its coefficient bits priced at
    /// `vvc.unit_zero_rd` times the plane's λ (one bit more for the coded
    /// block flag). The trellis decides levels one at a time and keeps a unit
    /// whose few levels buy less than their bits as a whole (with the
    /// position and flag syntax); a check of the whole unit drops it.
    /// Not with dependent quantisation, whose levels depend on the states of
    /// the levels before them.
    fn drops_residual(
        &self,
        source: &Picture,
        reconstruction: &Picture,
        (plane, (x, y, width), prediction): (PlaneIndex, (usize, usize, usize), &[u8]),
        levels: &[i32],
        lambdas: [f32; 2],
    ) -> bool {
        if self.unit_zero_rd <= 0.0 || !self.inter || self.tools.dep_quant {
            return false;
        }
        // Units with many levels carry real detail and are never worth
        // dropping; counting first spares them the coefficient pricing.
        let nonzero = levels.iter().filter(|&&l| l != 0).count();
        if nonzero == 0 || nonzero as f32 > self.unit_zero_rd_max_levels {
            return false;
        }
        let height = prediction.len() / width;
        let ch = usize::from(plane != PlaneIndex::Y);
        let mut contexts = self.contexts.coeff.clone();
        let mut bits = crate::coeff::BitCost::default();
        crate::coeff::emit_rect(
            &mut bits,
            &mut contexts,
            &self.dsp,
            levels,
            (width, height),
            ch,
        );
        // Intra sub-partition strips one or two samples thin (`vvc.isp_inter`,
        // H.266 §8.4.5.1) have no distortion kernel; they keep their levels.
        let Some(size) = nc_dsp::BlockSize::new(width, height) else {
            return false;
        };
        let original = source
            .plane(plane)
            .region(x as isize, y as isize, width, height)
            .expect("the unit lies inside the picture");
        let coded_view = reconstruction
            .plane(plane)
            .region(x as isize, y as isize, width, height)
            .expect("the unit lies inside the picture");
        let coded = self.dsp.variance(size, &original, &coded_view).sse;
        let predicted = nc_common::PlaneView::new(prediction, width, width, height)
            .expect("the prediction covers the unit");
        let uncoded = self.dsp.variance(size, &original, &predicted).sse;
        uncoded as f32 <= coded as f32 + self.unit_zero_rd * lambdas[ch] * (bits.0 + 1.0)
    }

    /// The motion of CU `block` coded in `mode` (none for intra), refined
    /// by the backend's motion choice; notes P-picture intra CUs for the
    /// intra-dense gate.
    fn block_motion(
        &mut self,
        block: &Block,
        mode: PredictionMode,
        source: &Picture,
        reference: Option<&Picture>,
    ) -> Option<Motion> {
        match mode {
            PredictionMode::IntraDc => {
                if self.inter {
                    self.inter_intra_search.add(block);
                }
                None
            }
            // A repeat CU copies its reference: no merge or affine search.
            PredictionMode::Inter(mv) if self.repeat_block == Some((block.x, block.y)) => {
                Some(Motion::Vector(Mv16::from_quarter(mv)))
            }
            PredictionMode::Inter(mv) => Some(self.choose_motion(
                block,
                Mv16::from_quarter(mv),
                source,
                reference.expect("inter frame reference"),
            )),
        }
    }

    /// Code transform unit `unit` of `plane` of CU `block` (intra in
    /// direction `intra`, or inter): with the transform searches `search`
    /// when given, else the default transform; a repeat CU's
    /// (`try_static_skip`) is its prediction alone. Returns its levels and
    /// the `mts_idx` and `lfnst_idx` chosen (0 unless searched).
    fn code_unit(
        &mut self,
        (source, reconstruction): (&Picture, &mut Picture),
        (block, plane, intra, search): (&Block, PlaneIndex, Option<u8>, Option<TransformSearch>),
        (unit, prediction): ((usize, usize, usize), &[u8]),
        inputs: (recon::Quant, [f32; 2]),
    ) -> (Vec<i32>, u8, u8) {
        if self.repeat_block == Some((block.x, block.y)) {
            let level = self.place_prediction_only(reconstruction, plane, unit, prediction);
            return (level, 0, 0);
        }
        if let Some(search) = search {
            let pictures = (source, reconstruction);
            self.reconstruct_luma(pictures, (block, intra, search), unit, prediction, inputs)
        } else {
            let level =
                self.reconstruct_unit(source, reconstruction, plane, unit, prediction, inputs);
            (level, 0, 0)
        }
    }

    /// The transform choices the luma of CU `block` (intra in luma mode
    /// `intra`, or inter) searches.
    fn transform_search(&self, block: &Block, intra: Option<u8>) -> TransformSearch {
        let mip = intra.is_some_and(|mode| crate::mip::Mip::of(mode).is_some());
        TransformSearch {
            mts: self
                .mts_search
                .tries(self.tools.mts, intra.is_some(), block),
            lfnst: self.tools.lfnst && intra.is_some() && crate::lfnst::tries(block, mip),
        }
    }

    /// The intra prediction of transform unit `tu` of CU `cu` in `plane`
    /// and `direction` (a CCLM mode or an ordinary direction) into `out`.
    fn intra_prediction(
        &mut self,
        reconstruction: &Picture,
        (tu, cu): (&Block, &Block),
        (plane, direction): (PlaneIndex, u8),
        out: &mut Vec<u8>,
    ) {
        if plane != PlaneIndex::Y && crate::cclm::is_cclm(direction) {
            self.cclm_prediction(reconstruction, tu, (plane, direction), out);
        } else {
            let grid = Some(&self.motion);
            let unit = (tu, cu);
            crate::intra::prediction_into(
                &self.dsp,
                reconstruction,
                grid,
                plane,
                unit,
                direction,
                out,
            );
        }
    }

    /// The CCLM prediction (`cclm.rs`) of chroma `plane` of transform unit
    /// `tu` (luma coordinates) in CCLM mode `mode`, from the luma already
    /// reconstructed, into `out`; the scratch's cache serves the second
    /// plane.
    fn cclm_prediction(
        &mut self,
        reconstruction: &Picture,
        tu: &Block,
        (plane, mode): (PlaneIndex, u8),
        out: &mut Vec<u8>,
    ) {
        let chroma = reconstruction.plane(PlaneIndex::U).view();
        let (width, height) = (chroma.width() as isize, chroma.height() as isize);
        let motion = &self.motion;
        let available = |x: isize, y: isize| {
            (0..width).contains(&x) && (0..height).contains(&y) && motion.available(2 * x, 2 * y)
        };
        let template = crate::cclm::Template {
            mode,
            subsampling: (1, 1),
            collocated: headers::CHROMA_VERTICAL_COLLOCATED,
            ctu_log2: self.geometry.ctu_log2,
            available: &available,
        };
        out.resize(tu.area() / 4, 0);
        crate::cclm::predict_cached(
            &mut self.cclm,
            reconstruction,
            &template,
            *tu,
            (plane, nc_common::BitDepth::EIGHT),
            out,
        );
    }

    /// The chroma direction of intra CU `block` (luma direction `luma`,
    /// its luma reconstructed): `chosen` (`chroma::choose`'s), or the CCLM
    /// mode whose full chroma RD cost beats it (`vvc.cclm`). Only CUs of
    /// one transform unit are searched.
    fn choose_cclm(
        &mut self,
        source: &Picture,
        reconstruction: &Picture,
        block: &Block,
        (luma, chosen): (u8, u8),
    ) -> u8 {
        let max_side = 1 << self.tools.max_tb_log2();
        if !self.tools.cclm || block.width().max(block.height()) > max_side {
            return chosen;
        }
        let quantizers = self.quantizers();
        let lambda = quantizers.chroma_lambda(self.lambda) * self.cclm_lambda_scale;
        let region = (
            block.x / 2,
            block.y / 2,
            block.width() / 2,
            block.height() / 2,
        );
        let cost = |backend: &mut Self, mode: u8| {
            let mut predictions = [Vec::new(), Vec::new()];
            let planes = [PlaneIndex::U, PlaneIndex::V];
            for (plane, prediction) in planes.into_iter().zip(&mut predictions) {
                backend.intra_prediction(reconstruction, (block, block), (plane, mode), prediction);
            }
            // The cache holds one mode's template: the next mode, and the
            // coded chroma after the choice, gather their own.
            backend.cclm.invalidate();
            let bits = crate::cclm::mode_bits(&backend.contexts, true, luma, mode);
            let [cb, cr] = &mut predictions;
            crate::chroma::predicted_cost(
                &backend.dsp,
                source,
                [&mut cb[..], &mut cr[..]],
                region,
                (bits, (&backend.contexts, &quantizers, lambda)),
                &mut backend.quant_scratch,
            )
        };
        let mut best = (chosen, cost(self, chosen));
        for mode in [crate::cclm::LM, crate::cclm::LM_LEFT, crate::cclm::LM_TOP] {
            let c = cost(self, mode);
            if c < best.1 {
                best = (mode, c);
            }
        }
        best.0
    }

    /// Keep an LFNST CU's chroma transform unit `unit` of `plane` (the
    /// CU's only one: `lfnst::tries`) codable with `lfnst_idx`: drop its
    /// levels past the coded positions and reconstruct it again from
    /// `prediction` when any were.
    fn clip_lfnst_chroma(
        &self,
        reconstruction: &mut Picture,
        plane: PlaneIndex,
        (unit, prediction): ((usize, usize, usize), &[u8]),
        levels: &mut [i32],
    ) {
        let width = unit.2;
        if !crate::lfnst::clip_chroma(levels, (width, prediction.len() / width)) {
            return;
        }
        let scaling = recon::Scaling {
            qp: self.quantizers().plane(plane, true).qp,
            dependent: self.tools.dep_quant,
            transform: crate::mts::Selection::Dct2,
            secondary: None,
        };
        recon::store(
            &self.dsp,
            reconstruction,
            plane,
            unit,
            prediction,
            levels,
            scaling,
        );
    }

    /// A repeat CU's transform unit `unit` of `plane`: its prediction as
    /// the reconstruction, no levels (empty: an all-zero unit, as
    /// `transform_tree::place` takes it).
    fn place_prediction_only(
        &self,
        reconstruction: &mut Picture,
        plane: PlaneIndex,
        (x, y, width): (usize, usize, usize),
        prediction: &[u8],
    ) -> Vec<i32> {
        let height = prediction.len() / width;
        let mut view = reconstruction
            .plane_mut(plane)
            .region_mut(x as isize, y as isize, width, height)
            .expect("a transform unit lies inside the coded picture");
        let stride = view.stride();
        self.dsp.block_copies().copy_rect(
            prediction,
            width,
            view.data_mut(),
            stride,
            (width, height),
            false,
        );
        Vec::new()
    }

    /// [`Self::reconstruct_unit`] of luma transform unit `unit` of CU
    /// `block` (intra in direction `intra`, or inter) with the `mts_idx`
    /// [`Self::choose_mts`] picks, else the `lfnst_idx` `lfnst::choose`
    /// picks, as `search` tries them; returns the levels and both indices.
    /// The coded block's level search (trellis) may leave levels that
    /// cannot signal an index (only a DC level): the unit is then coded
    /// with its default transform.
    // Kept out of `encode_block`, whose loop codes every other unit.
    #[inline(never)]
    fn reconstruct_luma(
        &mut self,
        (source, reconstruction): (&Picture, &mut Picture),
        (block, direction, search): (&Block, Option<u8>, TransformSearch),
        unit: (usize, usize, usize),
        prediction: &[u8],
        (quant, lambdas): (recon::Quant, [f32; 2]),
    ) -> (Vec<i32>, u8, u8) {
        let intra = direction.is_some();
        let mut code = |backend: &mut Self, quant| {
            backend.reconstruct_unit(
                source,
                reconstruction,
                PlaneIndex::Y,
                unit,
                prediction,
                (quant, lambdas),
            )
        };
        // The default transform first: most blocks keep it, and its coded
        // levels decide whether the others are tried at all.
        let mut level = code(self, quant);
        let nonzero = level.iter().filter(|&&v| v != 0).count();
        if search.mts && nonzero >= self.mts_search.min_levels {
            let index = self.choose_mts(source, block, intra, prediction, quant);
            if index == 0 {
                return (level, 0, 0);
            }
            let chosen = recon::Quant {
                transform: crate::mts::luma(self.tools.mts, intra, false, index),
                ..quant
            };
            level = code(self, chosen);
            if crate::mts::signalled(self.tools.mts, intra, block, &level) {
                return (level, index, 0);
            }
            level = code(self, quant);
        }
        let Some(direction) = direction.filter(|_| search.lfnst) else {
            return (level, 0, 0);
        };
        if nonzero < self.lfnst_search.min_levels {
            return (level, 0, 0);
        }
        let candidate = crate::mts::Candidate {
            source,
            cu: block,
            intra,
            prediction,
            quant,
            lambda: self.lambda * self.lfnst_search.lambda_scale,
        };
        let scratch = &mut self.quant_scratch[0];
        // A MIP CU takes planar's kernel set (§8.7.4.2).
        let direction = crate::mip::as_direction(direction);
        let index = crate::lfnst::choose(&self.dsp, &candidate, direction, &self.contexts, scratch);
        if index == 0 {
            return (level, 0, 0);
        }
        let size = (block.width(), block.height());
        let chosen = recon::Quant {
            transform: crate::mts::Selection::Dct2,
            secondary: crate::lfnst::transform(index, direction, size),
            ..quant
        };
        let coded = code(self, chosen);
        if crate::lfnst::codes_alone(&coded, size) {
            return (coded, 0, index);
        }
        (code(self, quant), 0, 0)
    }

    /// The allowed splits of quadtree node `node` in this slice and their
    /// contexts (§6.4, §9.3.4.2.2).
    fn split_choices(&self, node: &Block) -> (Allowed, crate::coding_tree::SplitContexts) {
        let node = crate::coding_tree::Node {
            block: *node,
            mtt_depth: 0,
        };
        let limits = self.geometry.partitioning.slice(self.inter);
        let picture = (self.geometry.coded_width, self.geometry.coded_height);
        let allowed = Allowed::of(&node, limits, picture);
        (allowed, self.motion.split_contexts(&node, allowed))
    }

    /// Record quadtree node `node`'s `split` for the slice data. The leaves
    /// of a shape code no split (one multi-type tree level at most).
    fn push_split(&mut self, node: &Block, split: TreeSplit) {
        let (allowed, contexts) = self.split_choices(node);
        assert!(allowed.permits(split), "{split:?} at {node:?}");
        if allowed.signals() {
            self.items.push(syntax::Item::Split {
                allowed,
                contexts,
                split,
            });
        }
    }

    /// Copy the engine's cached luma prediction of `block` at `mv` into
    /// `out` if there is one; the cache is consumed either way.
    fn take_cached_luma(&mut self, block: &Block, mv: Mv, out: &mut [u8]) -> bool {
        let hit = self.cached_luma.take() == Some((*block, mv, self.active_ref));
        if hit {
            out.copy_from_slice(&self.cached_luma_samples);
        }
        hit
    }

    /// The inter prediction of `plane` of CU `block` at `motion`: the
    /// engine's cached luma when it matches.
    fn inter_prediction(
        &mut self,
        block: &Block,
        motion: &Motion,
        plane: PlaneIndex,
        reference: &Picture,
        prediction: &mut Vec<u8>,
    ) {
        if plane == PlaneIndex::Y
            && let Motion::Vector(mv) = motion
            && let Some(mv) = mv.quarter()
        {
            prediction.resize(block.area(), 0);
            if self.take_cached_luma(block, mv, prediction) {
                // The engine's exact ranking already interpolated it.
                return;
            }
        }
        inter::predict_cu_into(&self.dsp, reference, plane, block, motion, prediction);
    }

    /// `block`'s predictors into the active reference: the cached ones when
    /// the engine is deciding it (the grid changes only when a CU is
    /// coded, which clears them).
    fn predictors(&self, block: &Block) -> crate::motion::Predictors {
        self.current
            .filter(|(cached, _)| cached == block)
            .map_or_else(
                || self.motion.predictors(block, self.active_ref),
                |(_, p)| p,
            )
    }

    /// Make `ref_idx` the active reference. Cached predictors are into the
    /// active reference (`Predictors::amvp_ref`), so a change drops them:
    /// the cache stays keyed by the block alone, and a single-reference
    /// picture, whose reference never changes, compares no indices.
    fn set_active_ref(&mut self, ref_idx: u8) {
        if ref_idx != self.active_ref {
            self.active_ref = ref_idx;
            self.current = None;
        }
    }

    /// Parameter sets repeated at every key for independent extraction and recovery.
    fn write_parameter_sets(&self, out: &mut Vec<u8>) {
        headers::nal(
            headers::SPS_NUT,
            &headers::sps_layered(
                &self.geometry,
                self.colour,
                &self.chroma_qp,
                self.tools,
                Some(self.timing),
                self.level_idc,
                self.temporal_layers,
            ),
            out,
        );
        headers::nal(
            headers::PPS_NUT,
            &headers::pps(
                &self.geometry,
                headers::PpsTools {
                    block_qp: self.block_qp.is_some(),
                    deblock: self.deblock_offsets,
                },
            ),
            out,
        );
    }

    /// How the current picture is coded: an inter picture starting an
    /// intra-refresh sweep is a GDR picture when the SPS enables them and
    /// the POC distance to its recovery fits the POC LSBs (§7.4.3.8).
    fn picture_kind(&self) -> headers::PictureKind {
        if !self.inter {
            return headers::PictureKind::Idr;
        }
        self.refresh
            .as_ref()
            .filter(|w| w.sweep_start && self.tools.gdr)
            .map(|w| w.recovery_frames)
            .filter(|&frames| frames < 1 << self.tools.poc_bits)
            .map_or(headers::PictureKind::Trailing, |recovery_poc_cnt| {
                headers::PictureKind::Gdr { recovery_poc_cnt }
            })
    }

    /// The current picture's slice header (with its picture header).
    fn slice_header(&self) -> Vec<u8> {
        headers::slice_layered(
            self.qp,
            self.picture_kind(),
            self.poc,
            self.tools.alf.then(|| self.alf.slice_syntax(ALF_APS_ID)),
            self.block_qp.is_some(),
            self.tools.temporal_mvp.then(|| self.temporal_mvp()),
            &self.references.syntax,
        )
    }

    /// Whether the current picture uses temporal candidates
    /// (`ph_temporal_mvp_enabled_flag`). Not under intra refresh: after a
    /// loss the decoder's collocated motion differs from the encoder's, so
    /// a merge index would select a different vector and the clean region
    /// would not recover (as HEVC's backend). Nor on a loss-recovery
    /// picture, whose collocated picture, the long-term slot's, keeps no
    /// motion field (`commit_frame` stores the structure's slots' only).
    fn temporal_mvp(&self) -> bool {
        self.tools.temporal_mvp
            && self.inter
            && self.refresh.is_none()
            && self.references.plan.reference.slot
                < nc_encoder::reference_slots(self.temporal_layers)
    }

    /// `block`'s predictors into the active reference, kept for the
    /// engine's following calls about it (`current` is cleared whenever a
    /// CU is coded).
    fn cache_predictors(&mut self, block: &Block) -> &crate::motion::Predictors {
        if self
            .current
            .as_ref()
            .is_none_or(|(cached, _)| cached != block)
        {
            self.current = Some((*block, self.motion.predictors(block, self.active_ref)));
        }
        debug_assert_eq!(
            self.current.as_ref().map(|(_, p)| p.amvp_ref),
            Some(self.active_ref)
        );
        &self.current.as_ref().expect("cached above").1
    }

    /// The current picture's forward quantisers.
    fn quantizers(&self) -> recon::Quantizers {
        let mut quantizers = recon::Quantizers {
            qp: [self.qp, self.chroma_qp.map(self.qp)],
            intra_rounding: self.rounding.intra,
            inter_rounding: self.rounding.inter,
            inter_zero_bound_percent: self.inter_zero_bound_percent,
            inter_zero_texture_percent: self.inter_zero_texture_percent,
            shave_gap: self.shave_gap,
            forward: self.forward,
            intra_luma: crate::mts::luma(self.tools.mts, true, false, 0),
            decide_dependent: None,
        };
        let survivors = self.dep_quant_search.decide_survivors;
        if self.tools.dep_quant && survivors > 0 {
            let lambdas = [self.lambda, quantizers.chroma_lambda(self.lambda)];
            quantizers.decide_dependent = Some((self.dep_quant_lambdas(lambdas), survivors));
        }
        quantizers
    }

    /// This picture's SAO parameters (`self.sao`): classes searched on key
    /// pictures and every `vvc.sao_search_interval`-th P picture, reused in
    /// between.
    fn decide_sao(&mut self, source: &Picture, recon: &Picture) {
        let searched = !self.inter
            || self.sao_search.interval <= 1
            || self.poc.is_multiple_of(u16::from(self.sao_search.interval))
            || self.sao_search.classes.is_empty();
        let skip_shares = self.motion.skip_shares_ctus();
        let usage = self.filter_usage.filter(|_| self.inter).map(|gate| {
            self.sao_outcome
                .usage_skips(&gate, skip_shares.len(), |ctb| skip_shares[ctb])
        });
        let skipped = nc_encoder::merge_skips(
            (self.sao_search.skip_unchanged && self.inter).then(|| self.motion.skipped_ctus()),
            usage,
        );
        let candidates = if searched {
            nc_encoder::sao::Candidates::Search
        } else {
            nc_encoder::sao::Candidates::Reuse(&self.sao_search.classes)
        };
        let settings = nc_encoder::sao::Settings {
            channels: [true, true],
            lambdas: [
                f64::from(self.lambda * self.sao_search.luma_lambda_scale),
                f64::from(self.quantizers().chroma_lambda(self.lambda)),
            ],
            ctb: self.geometry.ctu_size(),
            row_step: self.sao_search.row_step,
            band: self.sao_search.band,
        };
        self.sao = nc_encoder::sao::decide(
            &self.dsp,
            (source, recon),
            &settings,
            candidates,
            skipped.as_deref(),
            crate::sao::SaoModels::of(&Contexts::new(self.qp, self.inter)),
        );
        self.sao_outcome.observe(
            nc_encoder::sao::types(&self.sao),
            |ctb| !skipped.as_ref().is_some_and(|s| s[ctb]),
            |types| types.iter().any(Option::is_some),
            |ctb| skip_shares[ctb],
        );
        if searched && self.sao_search.interval > 1 {
            // A skipped CTU's "off" says nothing about its classes: it keeps
            // the last search's until it is coded again.
            let mut classes = nc_encoder::sao::types(&self.sao);
            if let Some(skipped) = &skipped
                && classes.len() == self.sao_search.classes.len()
            {
                for ((class, old), &skip) in classes
                    .iter_mut()
                    .zip(&self.sao_search.classes)
                    .zip(skipped)
                {
                    if skip {
                        *class = *old;
                    }
                }
            }
            self.sao_search.pending = Some(classes);
        }
    }

    /// The prediction of leaf `block` the engine decided as `decision`
    /// (intra may fall back to inter, [`Self::inter_fallback`]) and its
    /// luma direction, chroma direction and intra sub-partitions (DC and
    /// none for inter).
    fn block_mode(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Picture,
        reference: Option<&Picture>,
        reconstruction: &Picture,
    ) -> (PredictionMode, (u8, u8, Option<crate::isp::Split>)) {
        let (decided, fallback) = (decision.mode, decision.intra_fallback);
        // Under intra refresh, planar and angular prediction (and reference
        // filtering) read the top reference row up to twice the CU's width
        // (H.266 §8.4.5.2.8), dirty past the intra range's right edge; DC
        // reads only the top row over the CU's width and the left column
        // (§8.4.5.2.12). Such CUs code DC, chroma derived from it, unsplit.
        let dirty_above_right = self
            .refresh
            .as_ref()
            .is_some_and(|w| w.reads_dirty_above_right(block));
        let luma = (decided == PredictionMode::IntraDc && !dirty_above_right)
            .then(|| self.luma_direction(block, fallback.is_some(), source, reconstruction))
            .flatten();
        let mode = match self.inter_fallback(block, fallback, luma, source, reference) {
            Some(mv) => PredictionMode::Inter(mv),
            None => decided,
        };
        let directions = match (mode, luma) {
            (PredictionMode::IntraDc, Some(luma)) => {
                self.intra_directions(block, luma, source, reconstruction)
            }
            // DC, chroma derived from it: no search.
            _ => (crate::intra::DC, crate::intra::DC, None),
        };
        (mode, directions)
    }

    /// The best whole-CU luma direction of intra leaf `block`, its cost and
    /// the runner-up (`intra::choose`), or `None` where the search is DC
    /// only (DC, chroma derived from it).
    fn luma_direction(
        &mut self,
        block: &Block,
        estimated: bool,
        source: &Picture,
        reconstruction: &Picture,
    ) -> Option<crate::intra::LumaChoice> {
        let search = if self.inter && !self.cu_trial.full_intra() {
            self.inter_intra_search.search(
                block,
                (self.geometry.coded_width, self.geometry.ctu_size()),
                estimated,
            )
        } else if let Some(modes) = self.inherited_modes(block) {
            crate::intra::DirectionSearch::Inherited {
                modes,
                rd_candidates: self.shape_modes.1,
            }
        } else {
            self.key_intra_search
        };
        let choice = (search != crate::intra::DirectionSearch::DcOnly).then(|| {
            crate::intra::choose(
                &self.dsp,
                source,
                reconstruction,
                Some(&self.motion),
                block,
                &self.contexts,
                &self.quantizers(),
                self.lambda,
                (search, self.mip_search(block)),
                &mut self.quant_scratch[0],
            )
        });
        if let Some(choice) = &choice
            && self.shape_modes.0.max(self.split_modes) > 0
            && !self.inter
            && block.is_square()
            && let Some(slot) = block
                .log2_size()
                .checked_sub(LEAF_MIN_LOG2)
                .and_then(|index| self.leaf_modes.get_mut(usize::from(index)))
        {
            *slot = Some((
                *block,
                crate::intra::InheritedModes::of(choice, crate::intra::MAX_INHERITED),
            ));
        }
        choice
    }

    /// Speed heuristic (`vvc.shape_inherited_modes`,
    /// `vvc.split_inherited_modes`): the directions a key CU `block` inherits
    /// from the square leaf of this picture it lies in (a shape's part, or a
    /// quadrant under the key RD search, which codes the leaf first), or
    /// `None` for the full search. What it skips: the angular sweep (the
    /// SATD proxy over the coarse-to-fine directions). Why it is safe: the
    /// CU is part of the leaf whose best directions the full search just
    /// found on the same content; it still tries its own MPMs, planar and
    /// DC. Measured in docs/handoff/vvc.md "Intra multi-type tree".
    fn inherited_modes(&self, block: &Block) -> Option<crate::intra::InheritedModes> {
        let count = if block.is_square() {
            self.split_modes
        } else {
            self.shape_modes.0
        };
        if self.inter || count == 0 {
            return None;
        }
        // The nearest leaf around the block: a shape's part spans its node
        // along the longer side, a quadrant is half its leaf.
        let longer = block.log2_width.max(block.log2_height);
        let from = longer + u8::from(block.is_square());
        (from..LEAF_MIN_LOG2 + LEAF_SIZES as u8).find_map(|log2| {
            let (leaf, modes) = (*self
                .leaf_modes
                .get(usize::from(log2.checked_sub(LEAF_MIN_LOG2)?))?)?;
            let inside = block.x >= leaf.x
                && block.y >= leaf.y
                && block.x + block.width() <= leaf.x + leaf.width()
                && block.y + block.height() <= leaf.y + leaf.height();
            inside.then(|| modes.first(count))
        })
    }

    /// How MIP is searched on intra CU `block`, when the SPS enables it.
    fn mip_search(&self, block: &Block) -> Option<crate::mip::Search> {
        self.tools.mip.then(|| crate::mip::Search {
            ctx: self.motion.mip_flag_context(block),
            rd_candidates: self.mip_rd_candidates,
        })
    }

    /// The inter vector to code intra leaf `block` with after all: the one
    /// the engine's directional estimate beat (`BlockDecision::intra_fallback`)
    /// where its luma rate-distortion cost (`inter_leaf_cost`) is below the
    /// intra direction's (`luma`, priced on the first transform unit and
    /// scaled to the CU's area). A CU whose search is DC only falls back
    /// unconditionally: the estimate promised a direction it cannot use.
    fn inter_fallback(
        &self,
        block: &Block,
        fallback: Option<Mv>,
        luma: Option<crate::intra::LumaChoice>,
        source: &Picture,
        reference: Option<&Picture>,
    ) -> Option<Mv> {
        let mv = fallback?;
        let reference = reference?;
        let Some(crate::intra::LumaChoice {
            cost: intra_cost, ..
        }) = luma
        else {
            return Some(mv);
        };
        // `intra::choose` prices a 64x64 CU on its 32x32 quadrant, with
        // or without 64-point transforms.
        let unit = transform_tree::units(block, transform_tree::MAX_TB_LOG2)
            .next()
            .expect("a CU has a transform unit");
        let intra_cost = intra_cost * (block.area() / unit.area()) as f32;
        let inter_cost = self.inter_leaf_cost(source, reference, block, mv)?;
        (inter_cost < intra_cost).then_some(mv)
    }

    /// Refine the directions of intra leaf `block` from its best whole-CU
    /// luma direction `luma` ([`Self::luma_direction`]): intra
    /// sub-partitions and the chroma direction.
    fn intra_directions(
        &mut self,
        block: &Block,
        luma: crate::intra::LumaChoice,
        source: &Picture,
        reconstruction: &Picture,
    ) -> (u8, u8, Option<crate::isp::Split>) {
        let (intra_mode, isp) = self.choose_isp(block, luma, source, reconstruction);
        let chroma_mode = if self.chroma_search[usize::from(self.inter)] {
            crate::chroma::choose(
                &self.dsp,
                source,
                reconstruction,
                Some(&self.motion),
                block,
                &self.contexts,
                &self.quantizers(),
                self.quantizers().chroma_lambda(self.lambda),
                crate::mip::as_direction(intra_mode),
                self.chroma_rd_candidates,
                &mut self.quant_scratch,
            )
            .0
        } else {
            // The derived direction: planar under a MIP CU (§8.4.3).
            crate::mip::as_direction(intra_mode)
        };
        (intra_mode, chroma_mode, isp)
    }

    /// The luma direction and intra sub-partitions of `block`, whose best
    /// whole-CU direction `best` costs `cost` (`intra::choose`, without the
    /// ISP flag): sub-partitions in that direction, and in the runner-up
    /// `second` with `vvc.isp_modes` 2, are kept where they cost less.
    fn choose_isp(
        &mut self,
        block: &Block,
        luma: crate::intra::LumaChoice,
        source: &Picture,
        reconstruction: &Picture,
    ) -> (u8, Option<crate::isp::Split>) {
        let crate::intra::LumaChoice {
            mode: best,
            cost,
            runner_up: second,
            residual,
            ..
        } = luma;
        // Speed heuristic (`vvc.isp_residual_gate`, `VVenC`'s fast ISP): a CU
        // whose best whole-CU direction quantises its luma residual away
        // tries no sub-partitions. ISP must code a residual in some part,
        // and the parts' smaller transforms rarely keep levels the whole
        // CU's transform drops; it skips both ISP splits' prediction,
        // quantisation and pricing for such CUs.
        // A MIP CU codes no sub-partitions (§7.3.11.5).
        if !self.tools.isp
            || crate::mip::Mip::of(best).is_some()
            || !crate::isp::supported(block, self.tools.mts.is_some())
            || (self.inter && !self.isp_search.inter)
            || (self.isp_search.residual_gate && !residual)
        {
            return (best, None);
        }
        let whole = cost + self.lambda * self.contexts.isp_mode.bits(false);
        let references = crate::intra::References::new(
            reconstruction,
            Some(&self.motion),
            PlaneIndex::Y,
            block,
            block,
        );
        let quant = self.isp_quant(&self.quantizers());
        let mpm = self.motion.intra_mpm(block);
        let runner_up =
            second.filter(|&m| self.isp_search.modes > 1 && crate::mip::Mip::of(m).is_none());
        let modes = std::iter::once(best).chain(runner_up);
        let mut choice = (best, None, whole);
        for mode in modes {
            for split in crate::isp::Split::ALL {
                let cost = crate::isp::cost(
                    &self.dsp,
                    source,
                    &references,
                    block,
                    (split, mode, mpm),
                    &self.contexts,
                    (quant, self.lambda, choice.2),
                    &mut self.quant_scratch[0],
                );
                if cost < choice.2 {
                    choice = (mode, Some(split), cost);
                }
            }
        }
        (choice.0, choice.1)
    }

    /// The luma quantiser of intra sub-partitions: implicit MTS whenever
    /// the SPS enables MTS (§8.7.4.1).
    fn isp_quant(&self, quantizers: &recon::Quantizers) -> recon::Quant {
        recon::Quant {
            transform: crate::mts::luma(self.tools.mts, true, true, 0),
            ..quantizers.plane(PlaneIndex::Y, true)
        }
    }

    /// The `mts_idx` of CU `block` (`intra` or inter, one transform unit)
    /// whose luma predicts as `prediction` at quantiser `quant` (0 when
    /// it signals none).
    fn choose_mts(
        &mut self,
        source: &Picture,
        block: &Block,
        intra: bool,
        prediction: &[u8],
        quant: recon::Quant,
    ) -> u8 {
        let candidate = crate::mts::Candidate {
            source,
            cu: block,
            intra,
            prediction,
            quant,
            lambda: self.lambda * self.mts_search.lambda_scale,
        };
        crate::mts::choose(
            &self.dsp,
            &candidate,
            self.tools.mts,
            &self.contexts,
            self.mts_search,
            &mut self.quant_scratch[0],
        )
    }

    /// Reconstruct the luma of `block` as intra sub-partitions `split` in
    /// direction `mode`, one after the other; returns its levels, or `None`
    /// when they are all zero (the trellis may zero what the search's
    /// quantiser kept): the last sub-partition's coded flag would then be
    /// inferred 1 with nothing to code, so the CU cannot use ISP.
    fn reconstruct_isp(
        &mut self,
        block: &Block,
        split: crate::isp::Split,
        mode: u8,
        source: &Picture,
        reconstruction: &mut Picture,
    ) -> Option<Vec<i32>> {
        let references = crate::intra::References::new(
            reconstruction,
            Some(&self.motion),
            PlaneIndex::Y,
            block,
            block,
        );
        let quantizers = self.quantizers();
        let quant = self.isp_quant(&quantizers);
        let lambdas = [self.lambda, quantizers.chroma_lambda(self.lambda)];
        let mut levels = Vec::new();
        let mut predictor = crate::isp::Predictor::new(&references, block, split, mode);
        for (index, part) in crate::isp::parts(block, split).into_iter().enumerate() {
            let prediction = predictor.predict(&self.dsp, index, |region| {
                crate::isp::previous_in(reconstruction, block, split, region)
            });
            let level = self.reconstruct_unit(
                source,
                reconstruction,
                PlaneIndex::Y,
                (part.x, part.y, part.width()),
                &prediction,
                (quant, lambdas),
            );
            transform_tree::place(&mut levels, crate::isp::PARTS, index, level);
        }
        levels.iter().any(|&v| v != 0).then_some(levels)
    }
}

/// Which transform choices a CU's luma searches.
#[derive(Debug, Clone, Copy)]
struct TransformSearch {
    /// `mts_idx` (`vvc.mts_*`).
    mts: bool,
    /// `lfnst_idx` (`vvc.lfnst_*`).
    lfnst: bool,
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
