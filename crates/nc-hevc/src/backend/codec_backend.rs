//! The [`CodecBackend`] implementation of [`HevcBackend`]: the engine's entry points
//! (configuration, frame and block calls, filters, frame end), each delegating to
//! the coding modules beside this one.

use super::block_qp::{BlockQp, QuantizationSettings};
use super::halves::Halves;
use super::inter_coding::{EarlyMergeHint, bi_motion, mvd_bits};
use super::leaf_choices::HevcLeafChoices;
use super::quantization::{ChromaAllocation, DefaultScaling, FrameQuantization, rounding_of};
use super::references::{BSchedule, PredictorCache};
use super::residual::TrellisQuant;
use super::{
    Alternate, BlockSettings, CTU_SAMPLES, CachedLuma, CodingTools, DEFAULT_PARAMS, FastForward,
    HevcBackend, InterIntraSearch, ItemPricing, MAX_BLOCK_LOG2, QP_MAX, QP_MIN, SUPERBLOCK_PARAMS,
    coded_picture_size, cost, cu_trial, final_cost, inter_slice_of, sao_components_of, stream_info,
};
use crate::backend::HevcParams;
use crate::collocated::MotionStore;
use crate::contexts::{Contexts, SliceKind};
use crate::grid::Grid;
use crate::headers::{
    CraPoc, InterLists, LOG2_CTB, LOG2_MIN_CB, NalType, SliceDeblocking, SliceQp,
    SliceReferenceSet, inter_slice_header, irap_slice_header, nal_header, pps, sps, vps,
};
use crate::mvpred::{Motion, ReferenceDistances};
use crate::rate::BinCosts;
use crate::sao;
use crate::scan::Scans;
use crate::syntax::{Item, TransformSyntax, split_ctx_inc, split_flag_present, write_slice_data};
use nc_common::{BitWriter, Picture, nal};
use nc_dsp::Dsp;
use nc_encoder::snapshot_trials::{NodeTrials, SnapshotTrials};
use nc_encoder::{
    Block, BlockDecision, CodecBackend, ConfigError, EncoderConfig, FramePlan, FrameReferences,
    FrameType, MAX_REFERENCE_SLOTS, Mv, PartitionShape, PredictionMode, QuantParams,
    ReferenceChoice, ShapeSet, configured_long_term_slot, luma_level, reference_slots,
};
use std::cell::RefCell;
use std::sync::Arc;

impl CodecBackend for HevcBackend {
    /// A B picture between its two references: list 1 is the following one,
    /// one picture of output reordering (§8.3.2, §8.3.4, §C.5.2).
    const OUTPUT_DELAY: nc_encoder::Support = nc_encoder::Support::Provided;
    const REORDERED_LAYERS: bool = true;
    const STAND_IN_REPEATS_ANCHOR: bool = false;
    const SPLIT_PAIR: Option<nc_encoder::PairSplitter> = None;
    const SPATIAL_FRAMING: nc_encoder::SpatialFraming = nc_encoder::SpatialFraming::NONE;
    const PAIR_SKIP: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "not implemented: the pair is offered as a merge candidate and decided with the others",
    );
    const CONTEXT_CHAIN: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "no entropy-context chain: CABAC restarts in every slice segment (HEVC §9.3.2.2), so there is no context to carry between pictures",
    );
    // HEVC here codes one spatial layer.
    fn spatial_unit_overhead_bytes(&self, _: &[usize], _: Option<u8>) -> usize {
        0
    }

    type LeafChoices = HevcLeafChoices;

    fn coded_leaf_choices(&self) -> Option<HevcLeafChoices> {
        self.leaf_choices.coded()
    }

    fn replay_leaf_choices(&mut self, choices: HevcLeafChoices) {
        self.leaf_choices.replay(choices);
    }

    const COMPOUND: nc_encoder::Support = nc_encoder::Support::Provided;
    const PRIMARY_PAIR: nc_encoder::Support = nc_encoder::Support::Provided;
    /// Not implemented: the lookup from the codec's own block record is on
    /// `work/fastpath-5` (8e2afde68), off because the refined evidence costs more
    /// than it saves at the large-block codecs' fast rungs (`frame_cost`,
    /// 2026-12-05); the early skip test decides here.
    const CODED_COPIES: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "not implemented: the coded-copy lookup (work/fastpath-5); the early skip test decides",
    );
    /// `PART_2NxN` and `PART_Nx2N` (`hevc.rect_partitions`, `halves.rs`).
    const RECTANGULAR_LEAVES: nc_encoder::Support = nc_encoder::Support::Provided;
    /// The halves are prediction units of one CU, over one transform tree
    /// (HEVC §7.3.8.5, §7.3.8.8).
    const SHAPE_RESIDUAL: nc_encoder::ShapeResidual = nc_encoder::ShapeResidual::Shared;

    // Answers that are this codec's syntax facts (no trait defaults:
    // codec-hook-inventory-2026-12-04.md).
    /// HEVC vector differences code the engine's whole range (§7.4.9.9).
    const VECTOR_REACH: usize = nc_encoder::ENGINE_VECTOR_REACH;
    /// Any offset per quantization group (`cu_qp_delta_abs`, HEVC §7.4.9.14).
    const BLOCK_QP_OFFSETS: usize = usize::MAX;
    /// Any offset is coded as asked (`cu_qp_delta_abs`, HEVC §7.4.9.14).
    fn block_qp_offset(&mut self, requested: i16) -> i16 {
        requested
    }
    /// Deblocking modifies at most 3 samples across an edge and SAO reads one more (HEVC §8.7).
    fn loop_filter_reach(&self) -> usize {
        nc_encoder::DEFAULT_LOOP_FILTER_REACH
    }
    /// No state crosses a resolution change: the new IDR restarts picture order (HEVC §8.3.1).
    fn continue_from(&mut self, _previous: &Self) {}
    /// Coding a CTU reads only the neighbours intra prediction reads.
    fn source_reach(&self) -> nc_encoder::SourceReach {
        nc_encoder::SourceReach::DEFAULT
    }
    /// Every leaf size up to the CTU has a transform tree.
    fn max_leaf_log2(&self) -> u8 {
        self.superblock_log2()
    }
    /// A 64x64 leaf splits into 32x32 transform units, which code every frequency (HEVC §7.4.9.8).
    fn full_spectrum_log2(&self) -> u8 {
        self.superblock_log2()
    }
    /// Intra inside an inter-frame leaf takes one direction per leaf (`PART_NxN` only at the smallest CU).
    fn intra_estimate_log2(&self) -> u8 {
        nc_encoder::WHOLE_LEAF_INTRA_ESTIMATE_LOG2
    }
    /// The QP scale: the step doubles every 6 QP (HEVC §8.6.2).
    fn rate_control_quantizer_step(&self, quantizer: u32) -> f64 {
        nc_encoder::qp_quantizer_step(quantizer)
    }
    /// Not implemented: refinement seeds from the merge list past the ranked candidates (codec-hook-inventory-2026-12-04.md).
    fn mv_seeds(&mut self, _block: &nc_encoder::Block, _out: &mut Vec<nc_encoder::Mv>) {}

    // A long-held second reference widens the POC LSBs to 16 bits
    // (`headers::LONG_POC_LSB_BITS`), so it reaches the engine's reference age.
    const SECOND_REFERENCE_REACH: u64 = nc_encoder::MAX_REFERENCE_AGE - 1;
    /// The high-quality picture is the same short-term entry of the slices'
    /// explicit reference picture sets as in a flat stream (`long_term_set`,
    /// §7.4.8): used (`ref_idx_l0` 1) by the pictures that predict from it,
    /// kept (a foll entry) by the others, layered or not. The engine
    /// refreshes its slot only on base-layer and flat mini-GOP pictures, so
    /// it has `TemporalId` 0: every sub-layer may reference it (§8.3.2), and
    /// with `sps_temporal_id_nesting_flag` 1 no picture with a lower
    /// `TemporalId` can lie between it and a picture using it (§8.3.2). The
    /// pictures above the base layer stay valid TSA pictures, whose sets may
    /// hold lower sub-layers only (`NalType::trailing`).
    const SECOND_REFERENCE_WITH_LAYERS: bool = true;

    fn filter_outcomes(&self) -> Vec<(nc_encoder::FilterTool, nc_encoder::FilterOutcome)> {
        self.sao_outcome
            .frame()
            .map(|outcome| (nc_encoder::FilterTool::Sao, outcome))
            .into_iter()
            .collect()
    }

    // λ and the zero-residual bounds follow the planned step (`begin_frame`).
    // CBR 150 f, crowd_mot20_06 at 150 kbps: 315 -> 156 kbps.
    const SUPPORTS_LAMBDA_HEADROOM: bool = true;

    // cu_qp_delta (§7.3.8.14), one per CTB quantization group.
    const SUPPORTS_BLOCK_QP: bool = true;

    const BLOCK_QP_LOG2: u8 = LOG2_CTB as u8;

    const PARAM_SPECS: &'static [&'static [nc_encoder::ParamSpec]] = &[HevcParams::SPECS];

    /// The `hevc.*` heuristics `set_frame_params` re-reads, so frames
    /// nothing references can run cheaper ones (`nonbase.hevc.*`,
    /// `frame_role.rs`); the merge candidate count, SAO
    /// and deblocking switches are slice-header syntax (HEVC §7.3.6.1). Not
    /// listed: parameter-set syntax (SPS/PPS: transform sizes and depths,
    /// scaling lists, chroma QP offset) and the key-frame and intra
    /// settings built once.
    const FRAME_PARAMS: &'static [&'static str] = &[
        "hevc.intra_rounding",
        "hevc.inter_rounding",
        "hevc.chroma_inter_rounding",
        "hevc.merge_candidates",
        "hevc.sao_luma",
        "hevc.sao_chroma",
        "hevc.sao_stats_row_step",
        "hevc.sao_band",
        "hevc.sao_search_interval",
        "hevc.sao_luma_lambda_scale",
        "hevc.b_slice_min_share",
        "hevc.b_slice_retry",
        "hevc.deblock_inter",
        "hevc.lambda_scale",
        "hevc.column_zero_scale",
        "hevc.fast_forward16",
        "hevc.fast_forward32",
        "hevc.forward_zero_columns",
        "hevc.partial_forward",
        "hevc.coarse_inter_intra",
        "hevc.inter_intra_dc_only",
        "hevc.inter_intra_dc_only_max_log2",
        "hevc.early_merge_lambdas",
        "hevc.pre_transform_zero_scale",
        "hevc.shave_gap",
    ];

    const SUPERBLOCK_PARAMS: &'static [&'static str] = SUPERBLOCK_PARAMS;

    /// `begin_frame` derives the picture from its plan; the collocated
    /// motion and the slots' POCs are committed in `commit_frame`.
    const RECODE: bool = true;

    // Intra refresh: dirty-edge CUs keep to DC and TMVP is off under it
    // (`slice_temporal_mvp_enabled_flag`, HEVC §7.4.7.1).
    const INTRA_REFRESH: bool = true;

    /// A sweep's first frame carries its own recovery-point SEI.
    fn intra_refresh_can_start(&self) -> bool {
        true
    }

    const NODE_TRIALS: nc_encoder::Support = nc_encoder::Support::Provided;

    /// Shared decision values for HEVC:
    /// - `intra_gate_variance` 0: with the DC-aware intra test, trying intra
    ///   on every inter block adds to its gain (TRAIN 150f PSNR-YUV/VMAF v1
    ///   BD vs the test alone -1.6%/-0.5%, +1.5% instructions).
    /// - `codec_subpel_seed_lambdas` 0.05 (as HEVC Fast): skips NEW sub-pel
    ///   refinement when the seed residual is already small. On Default,
    ///   full TRAIN 150f +0.87%/+0.97% BD for -6.7% instructions (crowd09
    ///   Q47 / city Q42): J = -3.1.
    /// - `refine_cheap_vector` 1 (gate 0.05) and `codec_fullpel_probe` 1
    ///   (now the engine defaults), as AV1's quality-first Default: under coherent camera motion the
    ///   merge/AMVP predictor refined to sub-sample precision beats the
    ///   source search vector. `J_real` 15-clip TRAIN (CBR ladder, 150f):
    ///   quality -2.4% full / -2.5% low, pan -3.7%, worst-1% Y -3.3%, one
    ///   clip worse (homes432 +0.2%), for +11% instructions (crowd09 / bc1
    ///   Q42): BETTER at k 0.2. Fast keeps both off.
    /// - sub-pel move margins 1.1: the legacy engine values, kept until a
    ///   screen measures HEVC at the engine's 1.0.
    /// - `planner.depth_removal_min_quantizer` 0.86: no depth removal at
    ///   QP <= 43, so fine texture can split below 32x32. `J_real` TRAIN
    ///   (18 clips incl. texture): BETTER, quality -1.7% full / -0.0% low,
    ///   texture -2.1% / +1.4%, no guards, +3.1% instructions (crowd09 /
    ///   bc1 Q42). Removal off at every QP lost the low half (+0.4%).
    ///
    /// See docs/handoff/hevc.md.
    // The fixed-QP profile (`--qp`): the QP cadence at full strength on every
    // frame, a static per-position pattern as the standards' test conditions
    // use, instead of scaling it by each frame's still-block share. Fixed QP,
    // matched QP (nceval.fixedqp, two pool draws of 15 clips): J -1.1%
    // [-2.1, +0.1] and -1.0% [-2.0, -0.2]; CPU unchanged.
    // docs/analysis/fixed-qp-gap-2026-11-14.md "fixed-QP profile".
    // With it, the full mode decision against the unified plan's second
    // reference (at full cadence strength every high-quality frame already
    // carries it): two draws of 15-16 clips J -1.3% [-2.1, -0.6] and -1.7%
    // [-3.0, -0.5]. The other HEVC presets pin the plan and the profile off.
    //
    // Under camera motion the key is 6 QP coarser (`rate.fixed_qp_moving_key`, now the engine default,
    // engine `moving_camera.rs`): the profile's key, 15 QP finer than the P
    // frames at a 10 s period, is inherited by a fixed camera's frames, not
    // by a handheld or driving one's. Fixed QP, matched QP (nceval.fixedqp):
    // the six worst VC-1K phone-call clips J -3.9 [-5.2, -2.7]; pool draw
    // fixedqp-2026-11-18 quick (24 clips) -1.3 [-2.1, -0.6], adopt (45)
    // -0.8 [-1.4, -0.4], one clip worse (+1.1 %) of the 23 that change;
    // final (107) -0.8 [-1.0, -0.5]: pan -1.9, video call -1.9, bodycam
    // -1.3, static +0.3 (`static_meva_hospital` +9.1 %, the worst of five
    // clips worse). A long single key (450 f from a moving start): rate
    // -6.0 %, P-frame PSNR unchanged. CBR is untouched. 12 coarser (x265's
    // key offset): VC-1K -4.7, pool quick -1.2. HEVC Slow, Fast and Faster
    // pin 0 (not screened).
    // docs/handoff/hevc.md "VC-1K phone video calls".
    const FIXED_QP_PARAMS: &'static [(&'static str, f32)] = &[
        ("rate.cadence_static_scaling", 0.0),
        ("refs.second_full", 1.0),
    ];

    const DEFAULT_PARAMS: &'static [(&'static str, f32)] = DEFAULT_PARAMS;

    // A flat field-by-field initialisation of the backend's state.
    #[allow(clippy::too_many_lines)]
    fn new(config: &EncoderConfig) -> Result<Self, ConfigError> {
        if !(QP_MIN..=QP_MAX).contains(&config.quantizer) {
            return Err(ConfigError::Quantizer {
                value: config.quantizer,
                min: QP_MIN,
                max: QP_MAX,
            });
        }
        if !(LOG2_MIN_CB as u8..=MAX_BLOCK_LOG2).contains(&config.block_log2) {
            return Err(ConfigError::BlockSize(config.block_log2));
        }
        let qp = config.quantizer as i32;
        let params = HevcParams::from_overrides(&config.params);
        let info = stream_info(config, &params);
        let (width, height) = (info.width, info.height);
        let rounding = rounding_of(&params);
        let default_scaling = info.scaling_list.then(|| Arc::new(DefaultScaling::new()));
        let frame_quantization = Box::new(FrameQuantization::without_headroom(
            qp,
            info.chroma_qp_offset,
            rounding,
            &params,
            default_scaling.as_deref(),
        ));
        Ok(Self {
            default_scaling,
            info,
            slice: SliceKind::Intra,
            qp,
            poc: 0,
            key_index: 0,
            sequence_sets: None,
            idr: true,
            frame_index: 0,
            refresh: None,
            scans: Scans::new(),
            contexts: Contexts::for_slice(SliceKind::Intra, qp),
            items: Vec::new(),
            item_pricing: None,
            sao: None,
            sao_classes: Vec::new(),
            pending_sao_classes: None,
            sao_outcome: nc_encoder::OutcomeTracker::default(),
            sao_rows: None,
            sao_filter: sao::RowApply::default(),
            sao_usage: None,
            picture_use: nc_encoder::PictureUse::KEPT,
            grid: Grid::new(width, height),
            motion: MotionStore::new(
                width,
                height,
                if info.explicit_reference_sets() {
                    configured_long_term_slot(config) + 1
                } else {
                    reference_slots(config.temporal_layers)
                },
            ),
            references: FrameReferences::FLAT,
            reference_list: ReferenceDistances::one(1),
            active_ref: 0,
            inter_slice: inter_slice_of(&config.params),
            l1_amvp: None,
            bi_first: Vec::new(),
            slot_poc: [0; MAX_REFERENCE_SLOTS],
            long_term_slot: configured_long_term_slot(config),
            long_term_poc: None,
            next_cu: 0,
            next_tu: 0,
            current: PredictorCache::default(),
            rate_control_enabled: false,
            key_qp_offset: config
                .key_qp_offset
                .unwrap_or_else(|| super::interval_key_qp_offset(config.intra_period)),
            rounding,
            chroma: ChromaAllocation {
                qp_offset: info.chroma_qp_offset,
                lambda_ratio: 1.0,
            },
            chroma_error_ratio: None,
            frame_quantization,
            block_qp: None,
            column_zero_scale: params.column_zero_scale,
            fast_forward: FastForward::new(&params),
            pre_transform_zero_scale: params.pre_transform_zero_scale,
            tu16_chroma_concentration_q16: (params.tu16_chroma_concentration * 65536.0).round()
                as u32,
            shave_gap: params.shave_gap.round() as usize,
            lambda_scale: params.lambda_scale,
            sao_components: sao_components_of(&params),
            dsp: Dsp::new(),
            inter_pred: [
                vec![0; CTU_SAMPLES],
                vec![0; CTU_SAMPLES / 4],
                vec![0; CTU_SAMPLES / 4],
            ],
            cached_luma: None,
            halves: Halves::new(),
            early_merge_lambdas: params.early_merge_lambdas,
            inter_intra: InterIntraSearch::new(&params),
            key_intra: InterIntraSearch::key(&params),
            early_merge: None,
            leaf_choices: super::leaf_choices::LeafChoiceSlots::default(),
            still_skipped: None,
            kept_leaf: None,
            encoder_info: None,
            scratch: RefCell::default(),
            level_store: RefCell::default(),
            tu_store: Vec::new(),
            deblocking: SliceDeblocking::Fixed,
            deblock_inter: params.deblock_inter >= 0.5,
            b_schedule: BSchedule::new(&params),
            random: None,
            psy_rd: None,
            final_scratch: final_cost::FinalScratch::default(),
            bin_costs: BinCosts::new(),
            tools: CodingTools::new(
                &params,
                &nc_encoder::DecisionParams::from_overrides(&config.params),
            ),
            trellis: TrellisQuant::from_params(&QuantParams::from_overrides(&config.params)),
            rd_trim: nc_encoder::RateTrim::from_overrides(&config.params),
            alternate: None,
            cu_trial: cu_trial::CuTrial::default(),
            node_trials: NodeTrials::default(),
            trial_intra_search: (params.trial_full_intra >= 0.5).then_some(InterIntraSearch::Full),
            intra_rd_candidates: params.intra_rd_candidates.round().max(1.0) as usize,
            gates: nc_encoder::GateParams::from_overrides(&config.params),
        })
    }

    fn superblock_log2(&self) -> u8 {
        LOG2_CTB as u8
    }

    fn min_block_log2(&self) -> u8 {
        LOG2_MIN_CB as u8
    }

    fn rate_model(&self) -> nc_encoder::RateModel {
        super::RATE_MODEL
    }

    fn supports_inter(&self) -> bool {
        true
    }

    fn coded_size(&self, width: usize, height: usize) -> (usize, usize) {
        coded_picture_size(width, height)
    }

    fn supports_temporal_layers(&self) -> bool {
        true
    }

    fn enable_random_decisions(&mut self, rng: nc_encoder::DebugRng) {
        self.enable_random_syntax(rng);
    }

    /// `cu_qp_delta_enabled_flag` from the next PPS (every key frame
    /// repeats it; this is called before the first).
    fn set_block_qp(&mut self, enabled: bool) {
        self.info.block_qp = enabled;
        self.block_qp = enabled.then(BlockQp::new);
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

    /// Slices then carry explicit reference picture sets keeping the
    /// long-term picture (`long_term_set`).
    fn supports_long_term_reference(&self) -> bool {
        true
    }

    /// The second reference (`refs.second`) is a second short-term entry of
    /// the slice's reference picture set and list (`ref_idx_l0` 1, HEVC
    /// §7.3.7, §8.3.2), chosen per prediction unit.
    fn supports_second_reference(&self) -> bool {
        true
    }

    fn select_reference(&mut self, _block: &Block, reference: ReferenceChoice) {
        self.active_ref = reference.single_index();
    }

    /// Generalised B slices code bi-prediction from the previous picture at
    /// two vectors (list 0 and list 1 `ref_idx` 0).
    fn supports_primary_pair(&self) -> bool {
        self.inter_lists() == InterLists::Same
    }

    /// In a generalised B slice with the second reference, list 0's first
    /// picture and list 1's second (`ref_idx_l1` 1) average; in a B picture
    /// between its references, the preceding and the following one.
    fn supports_compound_reference(&self) -> bool {
        self.slice == SliceKind::Bi && self.reference_list.count() > 1
    }

    /// The merge list's genuinely bi-predicted candidates whose list 0 half
    /// is the first reference: list 1 at `ref_idx` 0 is a primary pair, at
    /// 1 (the second reference) a compound.
    fn pair_merge_candidates(&mut self, block: &Block, out: &mut Vec<(Mv, ReferenceChoice)>) {
        let merge = self
            .current
            .get(block, 0)
            .unwrap_or_else(|| self.predictors_for(block, 0))
            .merge;
        for candidate in merge.motions() {
            let Some(l1) = candidate.l1.filter(|_| candidate.as_uni().is_none()) else {
                continue;
            };
            let second = match (candidate.ref_idx, l1.ref_idx) {
                (0, 0) => ReferenceChoice::PrimaryPair { second_mv: l1.mv },
                (0, 1) => ReferenceChoice::Compound {
                    secondary_mv: l1.mv,
                },
                _ => continue,
            };
            out.push((candidate.mv, second));
        }
    }

    fn pair_coded_cost(
        &mut self,
        source: &nc_common::Source<'_>,
        references: [&Picture; 2],
        block: &Block,
        pair: (Mv, ReferenceChoice),
    ) -> Option<f32> {
        self.price_pair(source, references, block, pair)
    }

    fn primary_pair_mode_bits(&mut self, block: &Block, first_mv: Mv, second_mv: Mv) -> f32 {
        self.bi_mode_bits(block, bi_motion(first_mv, (second_mv, 0)))
    }

    fn compound_mode_bits(&mut self, block: &Block, primary_mv: Mv, secondary_mv: Mv) -> f32 {
        self.bi_mode_bits(block, bi_motion(primary_mv, (secondary_mv, 1)))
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
        let (second_mv, l1_ref) = match decision.reference {
            ReferenceChoice::PrimaryPair { second_mv } => (second_mv, 0),
            ReferenceChoice::Compound { secondary_mv } => (secondary_mv, 1),
            ReferenceChoice::Primary | ReferenceChoice::Secondary => {
                unreachable!("the engine codes single-reference blocks with encode_block")
            }
        };
        let PredictionMode::Inter(first_mv) = decision.mode else {
            unreachable!("two-hypothesis blocks are inter")
        };
        self.leaf_choices.begin_leaf();
        self.begin_block_qp(decision.qp_offset);
        self.active_ref = 0;
        self.encode_bi_cu(
            block,
            bi_motion(first_mv, (second_mv, l1_ref)),
            source,
            [primary_reference, secondary_reference],
            recon,
        );
        self.end_block_qp();
        self.current.clear();
        self.cached_luma = None;
        self.early_merge = None;
        self.leaf_choices.end_leaf();
    }

    /// Rank inter candidates with HEVC's own 8-tap luma filter (the engine's
    /// SVT light-PD1 flow). Quick clips, 10 s IP, PSNR-YUV BD vs svtav1-m12
    /// (fast check): −3.0% → −4.9%.
    fn luma_filter(&self) -> Option<nc_dsp::Filter> {
        Some(nc_dsp::Filter::HevcLuma)
    }

    // Exact candidate ranking has already filtered the winning fractional luma.
    // Keep those pixels in inter_pred; the following CU predicts chroma normally.
    // With selector0.5/SAO row2, five native paired runs save1.89% bodycam
    // and0.57% crowd CPU. Streams are identical, so quality is unchanged.
    const CACHE_EXACT_LUMA: bool = true;

    fn cache_exact_luma(
        &mut self,
        block: &Block,
        mv: Mv,
        filter: nc_dsp::Filter,
        prediction: &[u8],
        _stats: nc_dsp::Variance,
    ) {
        let area = block.area();
        self.inter_pred[0][..area].copy_from_slice(prediction);
        self.cached_luma = Some(CachedLuma {
            block: *block,
            motion: Motion::uni(mv, self.active_ref),
            filter,
            frame_index: self.frame_index,
        });
    }

    /// Nothing: the anchor's own output order shows it (HEVC §C.5.2).
    fn drop_between(&mut self) -> Vec<u8> {
        Vec::new()
    }

    fn cache_pair_luma(
        &mut self,
        block: &Block,
        first_mv: Mv,
        second: ReferenceChoice,
        prediction: &[u8],
    ) {
        let second = match second {
            ReferenceChoice::PrimaryPair { second_mv } => (second_mv, 0),
            ReferenceChoice::Compound { secondary_mv } => (secondary_mv, 1),
            ReferenceChoice::Primary | ReferenceChoice::Secondary => return,
        };
        self.inter_pred[0][..prediction.len()].copy_from_slice(prediction);
        self.cached_luma = Some(CachedLuma {
            block: *block,
            motion: bi_motion(first_mv, second),
            filter: nc_dsp::Filter::HevcLuma,
            frame_index: self.frame_index,
        });
    }

    fn set_frame_params(&mut self, overrides: &nc_encoder::ParamOverrides) {
        self.gates = nc_encoder::GateParams::from_overrides(overrides);
        let params = HevcParams::from_overrides(overrides);
        // The engine's `PART_NxN` gate (`decision.intra_split_*`) is a
        // per-frame setting (`nonbase.decision.*`); the tools' parameter-set
        // switches are the stream's (`STREAM_FIXED_PARAMS`), so rebuilding
        // keeps them.
        self.tools = CodingTools::new(
            &params,
            &nc_encoder::DecisionParams::from_overrides(overrides),
        );
        // The frame's quantisation is derived from these in `begin_frame`.
        self.rounding = rounding_of(&params);
        self.lambda_scale = params.lambda_scale;
        self.column_zero_scale = params.column_zero_scale;
        self.pre_transform_zero_scale = params.pre_transform_zero_scale;
        self.fast_forward = FastForward::new(&params);
        self.shave_gap = params.shave_gap.round() as usize;
        self.sao_components = sao_components_of(&params);
        self.early_merge_lambdas = params.early_merge_lambdas;
        self.inter_intra = InterIntraSearch::new(&params);
        // Switching the filter off needs the PPS override flag, which
        // `stream_info` sets when any frame's settings do.
        self.deblock_inter = params.deblock_inter >= 0.5;
        self.b_schedule.configure(&params);
        self.inter_slice = inter_slice_of(overrides);
        self.info.merge_candidates = params.merge_candidates.round() as usize;
    }

    fn set_light_params(&mut self, params: Option<&nc_encoder::ParamOverrides>) {
        debug_assert!(
            self.alternate.as_ref().is_none_or(|a| !a.light_in_use),
            "set between frames, regular settings in use"
        );
        self.alternate = params.map(|overrides| Alternate {
            settings: BlockSettings::light(overrides, &self.tools),
            light_in_use: false,
        });
    }

    fn use_light_params(&mut self, light: bool) {
        let Some(other) = self.alternate.as_mut().filter(|a| a.light_in_use != light) else {
            return;
        };
        let theirs = &mut other.settings;
        std::mem::swap(&mut self.tools, &mut theirs.tools);
        std::mem::swap(&mut self.trellis, &mut theirs.trellis);
        std::mem::swap(&mut self.fast_forward, &mut theirs.fast_forward);
        std::mem::swap(&mut self.shave_gap, &mut theirs.shave_gap);
        std::mem::swap(
            &mut self.early_merge_lambdas,
            &mut theirs.early_merge_lambdas,
        );
        std::mem::swap(&mut self.inter_intra, &mut theirs.inter_intra);
        other.light_in_use = light;
    }

    fn lambda(&self) -> f32 {
        self.frame_quantization.lambda
    }

    fn prefer_cached_inter(
        &mut self,
        block: &Block,
        mv: Mv,
        stats: nc_dsp::Variance,
        lambda: f32,
    ) -> bool {
        self.early_merge = None;
        let motion = Motion::uni(mv, self.active_ref);
        if self.early_merge_lambdas <= 0.0
            || !block.is_square()
            || !self.slice.is_inter()
            || !mv.is_full_pel()
            || self
                .current
                .latest()
                .is_none_or(|p| p.merge.get(0).as_uni() != Some(motion))
        {
            return false;
        }
        let limit = self.early_merge_lambdas * lambda;
        if stats.sse as f32 > limit * (block.size() * block.size()) as f32 {
            return false;
        }
        self.early_merge = Some(EarlyMergeHint {
            frame_index: self.frame_index,
            block: *block,
            motion,
            sse_per_sample: limit,
        });
        true
    }

    fn relative_quantizer(&self) -> f32 {
        self.qp as f32 / QP_MAX as f32
    }

    /// The cheapest inter leaf at the slice's probabilities, for the shared
    /// planner, as VVC prices it: a skipped CU (`cu_skip_flag` at its
    /// cheapest context) on merge candidate 0 (`merge_idx` bin 0, when the
    /// slice has more than one candidate; HEVC §7.3.8.5, §9.3.4.2). A fold
    /// over the three `cu_skip_flag` contexts, once per superblock that asks
    /// (not once per frame: the planner's cache is per superblock).
    fn planner_leaf_bits(&self) -> f32 {
        let skip = self
            .contexts
            .cu_skip_flag
            .iter()
            .map(|&c| c.bits(true))
            .fold(f32::INFINITY, f32::min);
        let merge_idx = if self.info.merge_candidates > 1 {
            self.contexts.merge_idx.bits(false)
        } else {
            0.0
        };
        skip + merge_idx
    }

    fn partition_bits(&self, node: &Block, split: bool) -> f32 {
        if split_flag_present(&self.grid, node) {
            self.contexts.split_cu_flag[split_ctx_inc(&self.grid, node)].bits(split)
        } else {
            0.0
        }
    }

    /// The halves of an inter CU, where the stream's inter transform trees may
    /// split: with `max_transform_hierarchy_depth_inter` 0 the syntax would
    /// force the split of a halved CU (`interSplitFlag`, §7.4.9.8).
    fn partition_shapes(&self, _node: &Block) -> ShapeSet {
        if self.tools.rect_partitions
            && self.slice.is_inter()
            && self.info.inter_transform_depth > 0
        {
            ShapeSet::of(&[PartitionShape::Horizontal, PartitionShape::Vertical])
        } else {
            ShapeSet::EMPTY
        }
    }

    /// The unsplit node and `part_mode` (Table 9-43).
    fn shape_bits(&self, node: &Block, shape: PartitionShape) -> f32 {
        self.partition_bits(node, false)
            + self.contexts.part_mode.bits(false)
            + self
                .contexts
                .part_mode_direction
                .bits(shape.is_horizontal())
    }

    fn write_shape(&mut self, node: &Block, shape: PartitionShape) {
        self.write_partition(node, false);
        self.open_halves(node, shape);
    }

    fn supports_intra_leaf_cost(&self) -> bool {
        self.tools.intra_leaf_cost
    }

    fn intra_leaf_cost(&mut self, source: &nc_common::Source<'_>, block: &Block) -> Option<f32> {
        self.tools
            .intra_leaf_cost
            .then(|| self.key_leaf_cost(source, block))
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
        self.finish_cu_trial();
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

    /// The area of the picture's CUs whose transform units code no
    /// coefficients in any component (`cu_skip_flag`, or `rqt_root_cbf`
    /// 0, or every `cbf_*` 0: HEVC §7.3.8.5, §7.3.8.8), from the picture's
    /// coded items (a node trial's undone CUs are gone from them).
    fn coded_skip_share(&self) -> f32 {
        let (mut skipped, mut coded) = (0usize, 0usize);
        for item in &self.items {
            if let Item::Cu(cu) = item {
                let area = cu.block.area();
                coded += area;
                if !cu
                    .tus
                    .units(&self.tu_store)
                    .iter()
                    .any(crate::syntax::TransformUnit::coded)
                {
                    skipped += area;
                }
            }
        }
        skipped as f32 / coded.max(1) as f32
    }

    fn last_cu_skipped(&self) -> bool {
        self.last_cu_was_skip()
    }

    fn final_intra_screen(
        &mut self,
        source: &nc_common::Source<'_>,
        recon: &Picture,
        block: &Block,
    ) -> Option<(f32, f32)> {
        Some(self.screen_intra_cu(source, recon, block))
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

    /// Random decisions bypass the pricing.
    fn prices_final_candidates(&self) -> bool {
        self.random.is_none()
    }

    /// Merge candidate 0 (`final_cost.rs`): the winner walk keeps it, and
    /// the final decision stage sets it against the ranking's winner.
    fn skip_vector(&mut self, block: &Block, _after_run: usize) -> Option<Mv> {
        self.merge_skip_vector(block)
    }

    fn cu_trial_skip_vector(&mut self, block: &Block) -> Option<Mv> {
        self.first_merge_vector(block)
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

    /// None under the syntax stress test, which draws its own decisions.
    fn takes_static_skips(&self) -> bool {
        self.random.is_none()
    }

    fn kept_leaf(&self, block: &Block) -> nc_encoder::KeptLeaf {
        self.kept_leaf
            .filter(|&(at, _)| at == (block.x, block.y))
            .map_or_else(nc_encoder::KeptLeaf::default, |(_, kept)| kept)
    }

    /// A static skip is a merge CU at the zero vector with no residual
    /// (HEVC §7.3.8.5), whatever the merge candidates are; also the engine's
    /// noise skip.
    fn arm_skip(&mut self, block: &Block, _mv: Mv) -> bool {
        self.still_skipped = Some((block.x, block.y));
        true
    }

    fn dead_zones(&self) -> Option<[f32; 2]> {
        Some(
            self.frame_quantization
                .planes
                .each_ref()
                .map(|plane| plane.inter_zero_limit),
        )
    }

    fn mv_candidates(&mut self, block: &Block, out: &mut Vec<Mv>) {
        self.ranking_vectors(block, out);
    }

    fn ranking_vectors(&mut self, block: &Block, out: &mut Vec<Mv>) -> Option<Mv> {
        let p = self.predictors(block);
        self.current.set(p);
        // Merge candidates cost almost nothing to signal; AMVP predictors
        // cost only a zero vector difference. With a second reference, a
        // merge vector of the other reference is still a likely vector:
        // `mode_bits` prices it as AMVP.
        out.extend(p.merge.vectors().iter().chain(&p.amvp).copied());
        p.merge
            .get(0)
            .as_uni()
            .filter(|first| first.ref_idx == self.active_ref)
            .map(|first| first.mv)
    }

    fn mode_bits(&self, block: &Block, mode: &PredictionMode) -> f32 {
        match *mode {
            PredictionMode::IntraDc => {
                let min_size = block.log2_size() == LOG2_MIN_CB as u8;
                // part_mode is only coded for minimum-size intra CUs.
                let part = if min_size { 0.0 } else { -1.0 };
                cost::SKIP_FLAG + cost::MODE_AND_PART + cost::INTRA_DC + part
            }
            PredictionMode::Inter(mv) => {
                let fallback;
                let p = if let Some(p) = self.current.get_ref(block, self.active_ref) {
                    p
                } else {
                    fallback = self.predictors(block);
                    &fallback
                };
                let motion = Motion::uni(mv, self.active_ref);
                if let Some((idx, _)) = p.merge.predicting(motion) {
                    // Skip, or merge with residual.
                    p.flags.merge + cost::merge_idx(idx, self.info.merge_candidates)
                } else {
                    let mvd = p
                        .amvp
                        .iter()
                        .map(|&pred| mvd_bits(mv, pred))
                        .fold(f32::INFINITY, f32::min);
                    p.flags.amvp
                        + cost::FLAG
                        + self.uni_inter_pred_idc_bits()
                        + self.ref_idx_bits()
                        + mvd
                }
            }
        }
    }

    fn set_rate_control_enabled(&mut self, enabled: bool) {
        self.rate_control_enabled = enabled;
    }

    fn set_frame_context(&mut self, context: &nc_encoder::FrameContext) {
        // Exhaustive (no `..`): a new field fails to compile until every
        // backend takes it or states why not (codec-hook-inventory-2026-12-04.md).
        let nc_encoder::FrameContext {
            psy_rd,
            // Only the SAO usage gate is taken; deblocking stays on every
            // frame (`slice_deblocking_filter_disabled_flag` could switch it): listed gap, codec-hook-inventory-2026-12-04.md.
            filter_effort,
            // Not taken: the first-key refinement frame's tool limits: listed gap, codec-hook-inventory-2026-12-04.md.
            first_key_refine: _,
            // Not taken: no HEVC decision reads a noise estimate: listed gap, codec-hook-inventory-2026-12-04.md.
            noise_sigma: _,
            refresh,
            // Nothing to do: a picture parses whatever its references hold.
            beside_refresh: _,
            chroma_error_ratio,
        } = context;
        self.chroma_error_ratio = *chroma_error_ratio;
        self.psy_rd = *psy_rd;
        self.refresh.clone_from(refresh);
        self.sao_usage = filter_effort.usage;
    }

    fn set_key_interval(&mut self, frames: u32) {
        self.key_qp_offset = super::interval_key_qp_offset(frames);
    }

    /// A `user_data_unregistered` SEI (§D.2.7) after the IRAP pictures'
    /// parameter sets.
    fn set_encoder_info(&mut self, payload: Option<Vec<u8>>) {
        self.encoder_info =
            payload.map(|payload| nal::sei_rbsp(nal::SEI_USER_DATA_UNREGISTERED, &payload));
    }

    /// The VPS and SPS level from the next IRAP picture on covers `rate`.
    fn set_stream_rate(&mut self, rate: Option<nc_encoder::StreamRate>) {
        let info = &mut self.info;
        info.level_idc = luma_level(info.width, info.height, info.frame_rate, rate).hevc_idc();
    }

    fn begin_frame(&mut self, plan: &FramePlan) {
        self.pending_sao_classes = None;
        self.sao_outcome.begin_picture();
        self.references = plan.references;
        self.active_ref = 0;
        self.frame_index = plan.index;
        self.cached_luma = None;
        self.halves.abandon();
        match plan.frame_type {
            FrameType::Key => {
                self.slice = SliceKind::Intra;
                // Recoding repeats begin_frame: the sets are committed with
                // the frame (`commit_frame`).
                self.idr = self.sequence_sets.as_ref() != Some(&self.sequence_set_bytes());
                if self.idr {
                    self.key_index = plan.index;
                }
                self.poc = self.picture_order_count(plan.index);
                self.reference_list = ReferenceDistances::one(1);
            }
            FrameType::Inter => {
                self.slice = if self.references.secondary_follows() {
                    SliceKind::Bi
                } else {
                    self.b_schedule.slice(self.inter_slice)
                };
                self.poc = self.picture_order_count(plan.index);
                self.reference_list = self.slice_reference_list();
            }
        }
        self.qp = match plan.frame_type {
            FrameType::Key if !self.rate_control_enabled => {
                nc_encoder::offset_key_quantizer(plan.quantizer, self.key_qp_offset, QP_MIN, QP_MAX)
                    as i32
            }
            _ => plan.quantizer as i32,
        };
        // Planned past QP 51 (`FramePlan::lambda_scale`): λ follows the
        // planned step, and residual is proven zero against it (√ of the λ
        // scale times the coded step), as if quantised there.
        let headroom_step = plan.lambda_scale.sqrt();
        self.chroma = self.chroma_allocation();
        let settings = QuantizationSettings {
            chroma_offset: self.chroma.qp_offset,
            rounding: self.rounding,
            lambda_scale: self.lambda_scale * plan.lambda_scale,
            column_zero_scale: self.column_zero_scale * headroom_step,
            pre_transform_zero_scale: self.pre_transform_zero_scale * headroom_step,
            headroom_step,
            scaling: self.default_scaling.clone(),
        };
        *self.frame_quantization = settings.at(self.qp);
        if let Some(block_qp) = self.block_qp.as_mut() {
            block_qp.begin_frame(self.qp, settings);
        }
        // Contexts are initialised at the start of every slice (§9.3.2.2).
        self.contexts = Contexts::for_slice(self.slice, self.qp);
        self.items.clear();
        self.item_pricing = None;
        self.level_store.get_mut().clear();
        self.tu_store.clear();
        self.sao = None;
        self.grid.reset();
        self.next_cu = 0;
        self.next_tu = 0;
        self.current.clear();
        self.l1_amvp = None;
        self.early_merge = None;
        // Per-CU hand-offs of the last picture, never meant to outlive it.
        self.still_skipped = None;
        if let Some(random) = self.random.as_mut() {
            self.deblocking = random.slice_deblocking();
        } else if !self.deblock_inter {
            self.deblocking = match self.slice {
                SliceKind::Intra => SliceDeblocking::Inherited,
                SliceKind::Predicted | SliceKind::Bi => SliceDeblocking::Override {
                    disabled: true,
                    beta_offset_div2: 0,
                    tc_offset_div2: 0,
                },
            };
        } else if self.info.deblock_override {
            // A frame of a stream whose other frames switch the filter off
            // (`nonbase.hevc.deblock_inter`): the PPS settings.
            self.deblocking = SliceDeblocking::Inherited;
        }
    }

    fn begin_superblock(&mut self, x: usize, y: usize) {
        if let Some(block_qp) = self.block_qp.as_mut() {
            block_qp.begin_group();
        }
        self.items.push(Item::Ctu { x, y });
    }

    fn write_partition(&mut self, node: &Block, split: bool) {
        self.items.push(Item::Split { node: *node, split });
    }

    fn encode_block(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &nc_common::Source<'_>,
        reference: Option<&Picture>,
        recon: &mut Picture,
    ) {
        self.leaf_choices.begin_leaf();
        self.begin_block_qp(decision.qp_offset);
        self.active_ref = decision.reference.single_index();
        match decision.mode {
            // A half of a CU is coded as decided: its candidates and residual
            // are drawn by the engine and the CU's transform tree.
            mode if self.random.is_some() && block.is_square() => {
                self.encode_random_cu(block, mode, source, reference, recon);
            }
            PredictionMode::IntraDc => {
                let fallback = decision.intra_fallback;
                match self.inter_fallback(block, fallback, source, reference, recon) {
                    Ok((mv, reference)) => {
                        self.encode_inter_cu(block, mv, source, reference, recon);
                    }
                    Err(searched) => self.encode_intra_cu(block, source, recon, searched),
                }
            }
            PredictionMode::Inter(mv) => {
                let reference = reference.expect("inter blocks need a reference picture");
                self.encode_inter_cu(block, mv, source, reference, recon);
            }
        }
        self.end_block_qp();
        self.current.clear();
        self.cached_luma = None;
        self.early_merge = None;
        self.leaf_choices.end_leaf();
        // The next CU's decision starts on the structure's reference.
        self.active_ref = 0;
    }

    /// An unread picture without SAO needs no filtered samples: deblocking
    /// is signalled in the slice header alone. With SAO, deblocking and the
    /// SAO decision run as usual (SAO is decided from deblocked samples) and
    /// only the SAO application is left out (`apply_sao_row`).
    fn set_picture_use(&mut self, picture: nc_encoder::PictureUse) -> nc_encoder::FilterWork {
        self.picture_use = picture;
        let sao = self.sao_components.luma || self.sao_components.chroma;
        if picture.read || sao || self.random.is_some() {
            nc_encoder::FilterWork::Samples
        } else {
            nc_encoder::FilterWork::SignalledOnly
        }
    }

    fn reads_chroma_error_ratio(&self) -> bool {
        self.info
            .chroma_policy
            .is_some_and(|policy| policy.reads_error_ratio())
    }

    fn row_filter(&self) -> Option<nc_encoder::RowFilter> {
        Some(self.loop_filter_rows())
    }

    fn filter_superblock_row(
        &mut self,
        source: &mut nc_common::SourceFetch<'_>,
        recon: &mut Picture,
        row: usize,
    ) {
        self.filter_ctb_row(source, recon, row);
    }

    fn end_frame(&mut self) -> Vec<u8> {
        let data = write_slice_data(
            &self.items,
            (self.level_store.get_mut(), &self.tu_store),
            self.slice,
            self.qp,
            self.info.block_qp,
            &self.grid,
            TransformSyntax {
                scans: &self.scans,
                max_log2: self.info.max_transform_log2,
                inter_depth: self.info.inter_transform_depth,
                intra_depth: self.info.intra_transform_depth,
            },
            self.sao.as_ref().map(|sao| (sao, self.sao_components)),
            self.info.merge_candidates,
        );

        let qp = SliceQp {
            delta: self.qp - self.info.init_qp,
            chroma_offset: self
                .info
                .slice_chroma_offsets()
                .then(|| self.chroma.qp_offset - self.info.chroma_qp_offset),
        };
        let mut header = BitWriter::new();
        let temporal_id = self.references.temporal_id();
        let nal_type = match self.slice {
            SliceKind::Intra => {
                let cra = (!self.idr).then(|| CraPoc {
                    lsb: self.poc & ((1 << self.info.poc_lsb_bits) - 1),
                    lsb_bits: self.info.poc_lsb_bits,
                    sps_sets: self.info.reference_sets().len(),
                    long_term_refs: self.info.kept_slot.long_term_refs(),
                });
                irap_slice_header(&mut header, cra, qp, self.slice_sao(), self.deblocking);
                if self.idr && self.info.output_delay {
                    // Says that no picture is shown before it, so a decoder
                    // that reorders shows it at once.
                    NalType::IdrNLp
                } else if self.idr {
                    NalType::IdrWRadl
                } else {
                    NalType::Cra
                }
            }
            SliceKind::Predicted | SliceKind::Bi => {
                let lsb = self.poc & ((1 << self.info.poc_lsb_bits) - 1);
                let sets = self.info.reference_sets();
                let ([before, following], long_term) = self.explicit_reference_set();
                let references = if self.info.explicit_reference_sets() {
                    SliceReferenceSet::Explicit {
                        entries: &before,
                        following: &following,
                        sps_count: sets.len(),
                        long_term: self
                            .info
                            .kept_slot
                            .long_term_refs()
                            .then_some(&long_term[..]),
                    }
                } else {
                    SliceReferenceSet::Sps {
                        index: self.reference_set_index(sets),
                        count: sets.len(),
                    }
                };
                inter_slice_header(
                    &mut header,
                    (lsb, self.info.poc_lsb_bits),
                    references,
                    qp,
                    self.slice_sao(),
                    (self.temporal_mvp(), self.inter_lists()),
                    (self.reference_list.count(), self.info.merge_candidates),
                    self.deblocking,
                );
                let non_reference =
                    self.references.position.is_top_layer() || self.references.secondary_follows();
                NalType::trailing(temporal_id, non_reference)
            }
        };
        let mut rbsp = header.into_bytes();
        rbsp.extend_from_slice(&data.into_bytes());

        let mut unit = Vec::with_capacity(rbsp.len() + 128);
        if self.slice == SliceKind::Intra {
            nal::write_nal_unit(&nal_header(NalType::Vps, 0), &vps(&self.info), &mut unit);
            nal::write_nal_unit(&nal_header(NalType::Sps, 0), &sps(&self.info), &mut unit);
            nal::write_nal_unit(&nal_header(NalType::Pps, 0), &pps(&self.info), &mut unit);
            // A prefix SEI precedes the picture's first slice (§7.4.2.4.4).
            if let Some(sei) = &self.encoder_info {
                nal::write_nal_unit(&nal_header(NalType::PrefixSei, 0), sei, &mut unit);
            }
        } else if let Some(sei) = self.recovery_point() {
            nal::write_nal_unit(
                &nal_header(NalType::PrefixSei, temporal_id),
                &sei,
                &mut unit,
            );
        }
        nal::write_nal_unit(&nal_header(nal_type, temporal_id), &rbsp, &mut unit);
        unit
    }

    fn commit_frame(&mut self) {
        if let Some(classes) = self.pending_sao_classes.take() {
            self.sao_classes = classes;
        }
        self.sao_outcome.commit();
        if self.slice == SliceKind::Intra && self.idr {
            self.sequence_sets = Some(self.sequence_set_bytes());
        }
        if self.inter_slice == SliceKind::Bi
            && self.slice.is_inter()
            && !self.references.secondary_follows()
        {
            self.b_schedule.coded(self.slice, self.grid.bi_share());
        }
        // The picture's motion becomes the collocated motion of the slots
        // it refreshed (the grid is reset for the next picture).
        self.motion.save(
            &mut self.grid,
            self.reference_list.by_index(),
            self.references.refresh,
        );
        // A key frame's empty set releases every picture (§8.3.2).
        self.long_term_poc = if self.slice.is_inter() && self.long_term_signalled() {
            Some(self.slot_poc[self.long_term_slot])
        } else if self.slice.is_inter() {
            self.long_term_poc
        } else {
            None
        };
        for (slot, poc) in self.slot_poc.iter_mut().enumerate() {
            if self.references.refresh.contains(slot) {
                *poc = self.poc;
            }
        }
    }
}
