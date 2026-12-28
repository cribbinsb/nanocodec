//! The [`CodecBackend`] implementation of [`VvcBackend`]: the engine's entry points
//! (configuration, frame and block calls, filters, frame end), each delegating to
//! the coding modules beside this one.

use super::alf_search::{AlfSearch, AlfSearchParams};
use super::references::{CachedMotion, PRIMARY_REF_IDX, sequence_tools};
use super::sao_search::{SaoSearch, SaoSearchParams};
use super::unit_coding::{IntraCoding, Rounding};
use super::{
    ALF_APS_ID, DEFAULT_PARAMS, ItemPricing, LAMBDA_AT_QP12, LEAF_SIZES, RATE_MODEL,
    VVC_LOOP_FILTER_REACH, VvcBackend, block_qp, check_config, chroma_qp_table, cu_trial,
    final_cost, forward_mode, in_loop,
};
use crate::cabac::CabacWriter;
use crate::chroma_qp::ChromaQpTable;
use crate::coding_tree::TreeSplit;
use crate::contexts::{Contexts, SliceKind};
use crate::motion::{Motion, MotionGrid, Mv16};
use crate::recon::{ChromaLambdaScales, LevelTrim};
use crate::references::References;
use crate::syntax::AmvpRates;
use crate::{VvcParams, headers, syntax, transform_tree};
use nc_common::detmath::DetMath;
use nc_common::{Picture, PlaneIndex};
use nc_dsp::{Dsp, Filter};
use nc_encoder::chroma_policy::ChromaPolicy;
use nc_encoder::snapshot_trials::{NodeTrials, SnapshotTrials};
use nc_encoder::{
    Block, BlockDecision, CodecBackend, ConfigError, EncoderConfig, FramePlan, FrameType, Mv,
    PartitionShape, PredictionMode, ReferenceChoice, ShapeSet,
};

impl CodecBackend for VvcBackend {
    /// Pictures between two others are B slices over the preceding and the
    /// following picture (`references.rs`, `motion/bi.rs`).
    const OUTPUT_DELAY: nc_encoder::Support = nc_encoder::Support::Provided;
    /// Any B pattern in any number of sub-layers: the picture between in the
    /// highest, both anchors in the lowest (`nc-encoder` `structure.rs`).
    const REORDERED_LAYERS: bool = true;
    const STAND_IN_REPEATS_ANCHOR: bool = false;
    const SPLIT_PAIR: Option<nc_encoder::PairSplitter> = None;
    const SPATIAL_FRAMING: nc_encoder::SpatialFraming = nc_encoder::SpatialFraming::NONE;
    const PAIR_SKIP: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "not implemented: the pair is offered as a merge candidate and decided with the others",
    );
    const CONTEXT_CHAIN: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "no entropy-context chain: CABAC restarts in every slice (H.266 §9.3.2.2), so there is no context to carry between pictures",
    );
    // VVC here codes one spatial layer.
    fn spatial_unit_overhead_bytes(&self, _: &[usize], _: Option<u8>) -> usize {
        0
    }

    type LeafChoices = ();

    const COMPOUND: nc_encoder::Support = nc_encoder::Support::Provided;
    const PRIMARY_PAIR: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "not implemented: generalised-B bi-prediction from one picture (H.266 §7.4.11.7); codec-hook-inventory-2026-12-04.md tool families",
    );
    /// Not implemented: the lookup from the codec's own block record is on
    /// `work/fastpath-5` (8e2afde68), off because the refined evidence costs more
    /// than it saves at the large-block codecs' fast rungs (`frame_cost`,
    /// 2026-12-05); the early skip test decides here.
    const CODED_COPIES: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "not implemented: the coded-copy lookup (work/fastpath-5); the early skip test decides",
    );
    const SHAPE_RESIDUAL: nc_encoder::ShapeResidual = nc_encoder::ShapeResidual::PerLeaf;
    const RECTANGULAR_LEAVES: nc_encoder::Support = nc_encoder::Support::Provided;

    // Answers that are this codec's syntax facts (no trait defaults:
    // codec-hook-inventory-2026-12-04.md).
    /// VVC vector differences code the engine's whole range (H.266 §7.4.11.8).
    const VECTOR_REACH: usize = nc_encoder::ENGINE_VECTOR_REACH;
    /// Any offset per quantization group (`cu_qp_delta_abs`, H.266 §7.4.11.14).
    const BLOCK_QP_OFFSETS: usize = usize::MAX;
    /// No state crosses a resolution change: the new IDR restarts picture order (H.266 §8.3.1).
    fn continue_from(&mut self, _previous: &Self) {}
    /// Every leaf size up to the CTU has a transform tree.
    fn max_leaf_log2(&self) -> u8 {
        self.superblock_log2()
    }
    /// Intra inside an inter-frame leaf takes one direction per leaf.
    fn intra_estimate_log2(&self) -> u8 {
        nc_encoder::WHOLE_LEAF_INTRA_ESTIMATE_LOG2
    }
    /// The merge syntax takes every engine skip.
    fn takes_static_skips(&self) -> bool {
        true
    }
    /// The QP scale: the step doubles every 6 QP (H.266 §8.7.3).
    fn rate_control_quantizer_step(&self, quantizer: u32) -> f64 {
        nc_encoder::qp_quantizer_step(quantizer)
    }
    /// Not implemented: refinement seeds from the merge list past the ranked candidates (codec-hook-inventory-2026-12-04.md).
    fn mv_seeds(&mut self, _block: &nc_encoder::Block, _out: &mut Vec<nc_encoder::Mv>) {}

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

    /// GDR pictures need `sps_gdr_enabled_flag` (H.266 §7.4.3.4), set for
    /// a stream created with intra refresh (`references.rs` `gdr`).
    fn intra_refresh_can_start(&self) -> bool {
        self.tools.gdr
    }

    // Multi-type tree leaves (`vvc.mtt`) are rectangular.

    const NODE_TRIALS: nc_encoder::Support = nc_encoder::Support::Provided;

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

    const DEFAULT_PARAMS: &'static [(&'static str, f32)] = DEFAULT_PARAMS;

    const PARAM_SPECS: &'static [&'static [nc_encoder::ParamSpec]] = &[
        VvcParams::SPECS,
        AlfSearchParams::SPECS,
        SaoSearchParams::SPECS,
    ];

    /// The ALF and SAO search settings are read when a picture is filtered
    /// (`set_frame_params`), so each may take a non-base picture value
    /// (`nonbase.vvc.alf_*`); what they choose is picture and slice header
    /// syntax (H.266 §7.3.9). The other `vvc.*` settings are built once.
    const FRAME_PARAMS: &'static [&'static str] = &[
        "vvc.alf_aps",
        "vvc.alf_lambda_scale",
        "vvc.alf_detail_weight",
        "vvc.alf_exact_decision",
        "vvc.alf_fixed_sets",
        "vvc.alf_stats_row_step",
        "vvc.alf_bank_interval",
        "vvc.alf_reuse_on_only",
        "vvc.sao_luma_lambda_scale",
        "vvc.sao_stats_row_step",
        "vvc.sao_search_interval",
        "vvc.sao_band",
    ];

    // λ, the inter zero bound and the plain quantiser's levels follow the
    // planned step past QP 63 (`begin_frame`, `recon::Quant::planned_min_level`);
    // the trellis and dependent quantisation price at the scaled λ.
    const SUPPORTS_LAMBDA_HEADROOM: bool = true;

    const SUPPORTS_BLOCK_QP: bool = true;

    // One `cu_qp_delta` per CTB quantization group; a 32x32 CTU repeats its
    // 64x64 square's offset (an exact, slightly redundant delta).
    const BLOCK_QP_LOG2: u8 = 6;

    /// Every structure: our decoder's general path (layered parameter sets)
    /// reads `cu_qp_delta` too (`decoder_blocks::quant_groups`). Until
    /// 2026-12-11 layered streams kept one QP per picture here while the
    /// engine still planned and budgeted block offsets for them.
    fn set_block_qp(&mut self, enabled: bool) {
        self.block_qp = enabled.then(block_qp::BlockQp::new);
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
        let key_qp_offset_delta = params.key_qp_offset_delta.round() as i32;
        let ctu_log2 = params.ctu_log2()?;
        let partitioning = crate::coding_tree::Partitioning::of_modes(
            params.mtt.round() as u8,
            params.intra_mtt.round() as u8,
            ctu_log2,
        );
        let geometry = headers::Geometry::new(config.width, config.height, ctu_log2)
            .with_partitioning(partitioning);
        let (long_term_slot, tools) = sequence_tools(&params, config);
        // The long-term slot is the first one the structure does not use.
        let structure_slots = nc_encoder::configured_long_term_slot(config);
        let trellis = crate::trellis::TrellisQuant::from_params(
            &nc_encoder::QuantParams::from_overrides(&config.params),
            params.trellis_round_up >= 0.5,
        );
        let chroma_policy = ChromaPolicy::from_params(&config.params);
        let chroma_qp = match chroma_policy {
            Some(policy) => ChromaQpTable::policy(policy),
            None => chroma_qp_table(&params),
        };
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
            chroma_lambda_scales: ChromaLambdaScales::new(&chroma_qp, f32::INFINITY),
            chroma_qp,
            slice_chroma_qp: chroma_qp,
            chroma_policy,
            chroma_error_ratio: None,
            chroma_qp_offset: 0,
            colour: config.signal.colour,
            timing: headers::Timing::from_signal(config.signal.timing, config.frame_rate),
            level_idc: headers::level_idc(&geometry, config.frame_rate, None),
            frame_rate: config.frame_rate,
            key_qp_offset_delta,
            key_qp_offset: config.key_qp_offset.unwrap_or_else(|| {
                super::interval_key_qp_offset(config.intra_period, key_qp_offset_delta)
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
            picture_use: nc_encoder::PictureUse::KEPT,
            repeat_block: None,
            kept_leaf: None,
            key_intra_search: params.key_intra_search(),
            shape_modes: params.shape_inherited_modes.round() as usize,
            leaf_modes: [None; LEAF_SIZES],
            split_modes: params.split_inherited_modes.round() as usize,
            inter_intra_search: params.inter_intra_search(),
            trellis,
            // Used only where dependent quantisation and the trellis are off
            // (`reconstruct_unit`).
            rd_trim: nc_encoder::RateTrim::from_overrides(&config.params).map(LevelTrim::new),
            dep_quant_search: crate::dep_quant::Settings {
                lambda_scales: [
                    params.dep_quant_lambda_scale,
                    params.dep_quant_chroma_scale,
                    params.dep_quant_key_scale,
                ],
                decide: params.dep_quant_decide >= 0.5,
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
            quant_scratch: Box::default(),
            planning_scratch: std::cell::RefCell::default(),
            final_screen: final_cost::ScreenedIntra::default(),
            items: Vec::new(),
            item_pricing: None,
            sao: nc_encoder::sao::PictureSao::default(),
            in_loop: in_loop::InLoopRows::default(),
            tools,
            alf: crate::alf::Decision::default(),
            alf_search: AlfSearch::new(&AlfSearchParams::from_overrides(&config.params)),
            current: None,
            current_both: None,
            cached_luma: None,
            cached_luma_samples: Vec::new(),
            inter_predictions: Default::default(),
            pair_first: Vec::new(),
            unit_prediction: Vec::new(),
            cclm: crate::cclm::CclmScratch::default(),
            cclm_lambda_scale: params.cclm_lambda_scale,
            mip_rd_candidates: params.mip_rd_candidates.round() as usize,
            rd_prediction: std::cell::RefCell::default(),
            rd_best_prediction: std::cell::RefCell::default(),
            amvp_rates: AmvpRates::new(&Contexts::new(config.quantizer, false)),
            contexts: Contexts::new(config.quantizer, false),
            inter: false,
            encoder_info: None,
            poc: 0,
            next_poc: 0,
            key_index: 0,
            temporal_layers: config.temporal_layers,
            structure_slots,
            references: References::new(structure_slots, long_term_slot, &tools),
            active_ref: PRIMARY_REF_IDX,
            lambda: 1.,
            headroom_step: 1.,
            psy_rd: None,
            dsp: Dsp::new(),
            motion: MotionGrid::new(
                geometry.coded_width,
                geometry.coded_height,
                ctu_log2,
                tools.merge_candidates,
            )
            .with_slots(structure_slots),
            block_qp: None,
            // pps_luma_beta_offset_div2 and pps_luma_tc_offset_div2
            // (§7.4.3.5): the encoder codes the standard filter strength.
            deblock_offsets: crate::filter::Offsets::default(),
            cu_trial: cu_trial::CuTrial::new(params.trial_full_intra >= 0.5),
            node_trials: NodeTrials::default(),
        })
    }

    fn superblock_log2(&self) -> u8 {
        self.geometry.ctu_log2
    }

    /// The key-frame planner's neighbourhood of a transform unit reaches
    /// twice its side right and below (`intra::EdgeReferences::of_source`): one
    /// largest unit past the CTU.
    fn source_reach(&self) -> nc_encoder::SourceReach {
        nc_encoder::SourceReach {
            right: crate::intra::MAX_SIDE,
            below: crate::intra::MAX_SIDE,
            ..nc_encoder::SourceReach::DEFAULT
        }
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
        self.keep_luma(block, CachedMotion::Single(mv, self.active_ref), prediction);
    }

    /// Exact as one vector's: the ranking averages HEVC's compound samples with
    /// HEVC's rounding, which [`inter::predict_pair_into`] does too, and the pairs
    /// offered (`pair_merge_candidates`) are on the quarter-sample grid.
    ///
    /// [`inter::predict_pair_into`]: crate::inter::predict_pair_into
    fn cache_pair_luma(
        &mut self,
        block: &Block,
        first_mv: Mv,
        second: ReferenceChoice,
        prediction: &[u8],
    ) {
        // No other pair is offered (`supports_primary_pair`).
        if let ReferenceChoice::Compound { secondary_mv } = second {
            let motion = CachedMotion::Pair([first_mv, secondary_mv]);
            self.keep_luma(block, motion, prediction);
        }
    }

    fn lambda(&self) -> f32 {
        self.lambda
    }

    fn supports_intra_leaf_cost(&self) -> bool {
        true
    }

    fn intra_leaf_cost(&mut self, source: &nc_common::Source<'_>, block: &Block) -> Option<f32> {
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
        source: &nc_common::Source<'_>,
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

    fn cu_trial_cost(
        &mut self,
        block: &Block,
        source: &nc_common::Source<'_>,
        recon: &Picture,
    ) -> f32 {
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
        source: &nc_common::Source<'_>,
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
        source: &nc_common::Source<'_>,
        reference: &Picture,
        block: &Block,
        candidate: nc_encoder::FinalCandidate,
    ) -> Option<f32> {
        self.prices_final_candidates()
            .then(|| self.price_final(source, reference, block, candidate))
            .flatten()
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

    fn node_trial_cost(&mut self, source: &nc_common::Source<'_>, recon: &Picture) -> f32 {
        self.node_trial_price(source, recon)
    }

    fn node_trial_parts(
        &mut self,
        source: &nc_common::Source<'_>,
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

    /// The area of the picture's CUs that code no coefficient in any
    /// component (a skip CU, or `cu_coded_flag` 0, or every `tu_*_coded_flag`
    /// 0: H.266 §7.3.11.5, §7.3.11.10), from the picture's coded items (a
    /// node trial's undone CUs are gone from them). A coded CU's first
    /// non-zero level ends its scan, so the scan is short.
    fn coded_skip_share(&self) -> f32 {
        let (mut skipped, mut coded) = (0usize, 0usize);
        for item in &self.items {
            if let syntax::Item::Leaf { coding, .. } = item {
                let area = coding.cu.area();
                coded += area;
                let residual = !coding.skip
                    && coding
                        .levels
                        .iter()
                        .any(|plane| plane.iter().any(|&l| l != 0));
                if !residual {
                    skipped += area;
                }
            }
        }
        skipped as f32 / coded.max(1) as f32
    }

    fn kept_leaf(&self, block: &Block) -> nc_encoder::KeptLeaf {
        self.kept_leaf
            .filter(|&(at, _)| at == (block.x, block.y))
            .map_or_else(nc_encoder::KeptLeaf::default, |(_, kept)| kept)
    }

    /// A static skip is a CU at the zero vector with no residual, a skip CU
    /// where a merge candidate is zero (H.266 §7.3.11.5), whatever the
    /// candidates are; so are a repeat frame's CUs.
    fn arm_skip(&mut self, block: &Block, _mv: Mv) -> bool {
        self.repeat_block = Some((block.x, block.y));
        true
    }

    fn predict_at(
        &mut self,
        block: &Block,
        mv: Mv,
        reference: &Picture,
        planes: nc_encoder::SkipPlanes,
        recon: &mut Picture,
    ) -> bool {
        self.predict_skip_planes(block, mv, reference, planes, recon);
        true
    }

    fn dead_zones(&self) -> Option<[f32; 2]> {
        Some(self.quantizers().inter_dead_zones())
    }

    fn skip_vector(&mut self, block: &Block, _after_run: usize) -> Option<Mv> {
        let ref_idx = self.active_ref;
        self.cache_predictors(block)
            .merge
            .first_into(ref_idx)
            .and_then(Mv16::quarter)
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
            PredictionMode::Inter(mv) => {
                self.vector_bits(&self.vector_rates(block, p), p, Mv16::from_quarter(mv))
            }
        }
    }

    fn inter_mode_pricer(&self, block: &Block) -> impl Fn(&Self, &Block, Mv) -> f32 + use<> {
        let p = self.predictors(block);
        let rates = self.vector_rates(block, &p);
        move |backend, _, mv| backend.vector_bits(&rates, &p, Mv16::from_quarter(mv))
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

    /// In a B picture between its references a CU may average both
    /// (`inter_pred_idc` `PRED_BI`, H.266 §8.5.6.6.2).
    fn supports_compound_reference(&self) -> bool {
        self.slice_kind() == SliceKind::Bi
    }

    /// Averages off the quarter-sample grid (pairwise ones) are not offered,
    /// as in `mv_candidates`; each pair is offered once.
    fn pair_merge_candidates(&mut self, block: &Block, out: &mut Vec<(Mv, ReferenceChoice)>) {
        for [preceding, following] in self.both_predictors(block).merged_pairs() {
            if let (Some(primary_mv), Some(secondary_mv)) =
                (preceding.quarter(), following.quarter())
            {
                let pair = (primary_mv, ReferenceChoice::Compound { secondary_mv });
                if !out.contains(&pair) {
                    out.push(pair);
                }
            }
        }
    }

    fn compound_mode_bits(&mut self, block: &Block, primary_mv: Mv, secondary_mv: Mv) -> f32 {
        let mvs = [primary_mv, secondary_mv].map(Mv16::from_quarter);
        self.pair_syntax(block, mvs).1
    }

    fn encode_compound_block(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &nc_common::Source<'_>,
        primary_reference: &Picture,
        secondary_reference: &Picture,
        recon: &mut Picture,
    ) {
        let (PredictionMode::Inter(primary_mv), ReferenceChoice::Compound { secondary_mv }) =
            (decision.mode, decision.reference)
        else {
            unreachable!("the engine averages the primary and the secondary reference here")
        };
        self.begin_block_qp(decision.qp_offset);
        self.set_active_ref(PRIMARY_REF_IDX);
        let motion = Motion::Pair([primary_mv, secondary_mv].map(Mv16::from_quarter));
        self.code_cu(
            block,
            (Some(motion), IntraCoding::NONE),
            (source, [Some(primary_reference), Some(secondary_reference)]),
            recon,
        );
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

    fn set_frame_context(&mut self, context: &nc_encoder::FrameContext) {
        // Exhaustive (no `..`): a new field fails to compile until every
        // backend takes it or states why not (codec-hook-inventory-2026-12-04.md).
        let nc_encoder::FrameContext {
            psy_rd,
            // Only the SAO/ALF usage gate is taken; deblocking stays on every
            // frame (`ph_deblocking_filter_disabled_flag` could switch it): listed gap, codec-hook-inventory-2026-12-04.md.
            filter_effort,
            // Not taken: the first-key refinement frame's tool limits: listed gap, codec-hook-inventory-2026-12-04.md.
            first_key_refine: _,
            // Not taken: no VVC decision reads a noise estimate: listed gap, codec-hook-inventory-2026-12-04.md.
            noise_sigma: _,
            refresh,
            // Nothing to do: a picture parses whatever its references hold.
            beside_refresh: _,
            chroma_error_ratio,
        } = context;
        self.psy_rd = *psy_rd;
        self.refresh.clone_from(refresh);
        self.filter_usage = filter_effort.usage;
        self.chroma_error_ratio = *chroma_error_ratio;
    }

    fn set_key_interval(&mut self, frames: u32) {
        self.key_qp_offset = super::interval_key_qp_offset(frames, self.key_qp_offset_delta);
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
        self.allocate_chroma();
        self.items.clear();
        self.item_pricing = None;
        self.sao = nc_encoder::sao::PictureSao::default();
        self.sao_search.pending = None;
        self.alf_search.begin_picture();
        self.sao_outcome.begin_picture();
        self.alf = crate::alf::Decision::default();
        self.inter = plan.frame_type == FrameType::Inter;
        self.inter_intra_search.begin_picture();
        if !self.inter {
            self.key_index = plan.index;
        }
        // Pictures coded in display order count themselves; else the POC is
        // the display place, which leaves a place for the picture between.
        self.poc = if self.tools.output_delay {
            (plan.index - self.key_index) as u16
        } else if self.inter {
            self.next_poc
        } else {
            0
        };
        self.references.begin(plan.references, self.poc, self.inter);
        // Planned past QP 63 (`FramePlan::lambda_scale`): λ follows the
        // planned step, and residual is thinned and proven zero against it
        // (√ of the λ scale times the coded step), as HEVC does.
        self.lambda =
            LAMBDA_AT_QP12 * 2f32.det_powf((self.qp as f32 - 12.) / 3.) * plan.lambda_scale;
        self.headroom_step = plan.lambda_scale.sqrt();
        self.contexts = self.slice_contexts();
        self.amvp_rates = AmvpRates::new(&self.contexts);
        let decision =
            (self.tools.dep_quant && self.dep_quant_search.decide).then_some(&self.contexts.coeff);
        for scratch in &mut *self.quant_scratch {
            scratch.set_decision_contexts(decision);
        }
        self.begin_block_qp_frame();
        self.motion.select_references(
            self.references.plan.collocated_slot(),
            self.references.syntax.active_references(),
            self.references.syntax.following,
        );
        self.active_ref = PRIMARY_REF_IDX;
        self.motion.reset(self.temporal_mvp());
        self.forget_predictors();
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
        self.forget_predictors();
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
        source: &nc_common::Source<'_>,
        reference: Option<&Picture>,
        reconstruction: &mut Picture,
    ) {
        self.begin_block_qp(decision.qp_offset);
        self.set_active_ref(decision.reference.single_index());
        let (mode, (intra_mode, chroma_mode, isp)) =
            self.block_mode(block, decision, source, reference, reconstruction);
        let motion = self.block_motion(block, mode, source, reference);
        // A sub-partitioned luma quantised to nothing is coded whole instead.
        let isp_luma = isp.and_then(|split| {
            self.reconstruct_isp(block, split, intra_mode, source, reconstruction)
                .map(|luma| (split, luma))
        });
        let intra = IntraCoding {
            mode: intra_mode,
            chroma_mode,
            isp: isp_luma,
        };
        self.code_cu(
            block,
            (motion, intra),
            (source, [reference, None]),
            reconstruction,
        );
    }

    /// Deblocking and the SAO and ALF decisions run on every picture; an unread
    /// picture leaves out the ALF application and, without ALF, the SAO one
    /// (`in_loop.rs`).
    fn set_picture_use(&mut self, picture: nc_encoder::PictureUse) -> nc_encoder::FilterWork {
        self.picture_use = picture;
        nc_encoder::FilterWork::Samples
    }

    fn reads_chroma_error_ratio(&self) -> bool {
        self.chroma_policy
            .is_some_and(|policy| policy.reads_error_ratio())
    }

    fn row_filter(&self) -> Option<nc_encoder::RowFilter> {
        Some(self.in_loop_row_filter())
    }

    fn filter_superblock_row(
        &mut self,
        source: &mut nc_common::SourceFetch<'_>,
        recon: &mut Picture,
        row: usize,
    ) {
        self.filter_ctu_row(source, recon, row);
    }

    /// Nothing: the anchor's own output order shows it (H.266 §C.5.2.3).
    fn drop_between(&mut self) -> Vec<u8> {
        Vec::new()
    }

    fn commit_frame(&mut self) {
        // Recode attempts and dropped frames must not advance the reference
        // POC or replace the collocated motion.
        self.next_poc = self.poc.wrapping_add(1);
        if self.tools.temporal_mvp {
            for slot in 0..self.structure_slots {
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
        let mut contexts = self.slice_contexts();
        let slice_syntax = self.slice_syntax();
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
                        slice_syntax,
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
        let temporal_id = self.references.plan.temporal_id();
        // Each picture carries the bank it uses, so no picture depends on
        // another's APS (a lost picture never breaks a later one).
        if let Some(bank) = self.alf.signalled.as_ref().filter(|_| alf_enabled) {
            headers::temporal_nal(
                headers::PREFIX_APS_NUT,
                temporal_id,
                &bank.rbsp(ALF_APS_ID),
                &mut out,
            );
        }
        headers::temporal_nal(
            self.picture_kind().nal_type(),
            temporal_id,
            &slice,
            &mut out,
        );
        out
    }
}
