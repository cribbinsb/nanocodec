//! The [`CodecBackend`] implementation of [`H264Backend`]: the engine's entry points
//! (configuration, frame and macroblock calls, row filtering, frame end), each
//! delegating to the coding modules beside this one.

use super::inter::inter_mv_bits;
use super::residual::H264Trellis;
use super::stress::RandomSyntax;
use super::{
    DEFAULT_PARAMS, ExactLuma, H264Backend, INTER_16X16_OVERHEAD_BITS, INTRA_16X16_BITS,
    INTRA_ESTIMATE_LOG2, LightTuning, MB_LOG2, MB_SIZE, NAL_REF_IDC_SHIFT, NAL_SEI,
    NAL_TYPE_IDR_SLICE, NAL_TYPE_NON_IDR_SLICE, PredictedVectors, QP_MAX, SKIP_BITS, frame_weights,
};
use crate::cabac::{BinCosts, CabacEncoder, SliceKind};
use crate::cavlc::{CavlcEncoder, CavlcScratch};
use crate::chroma_offsets::{ChromaOffsets, pps_id};
use crate::deblock::{DeblockControl, Deblocking, deblock_mb_row};
use crate::macroblock::{MbQuantizers, Prediction, Residual, ResidualKind};
use crate::mbqp::QpTracker;
use crate::mc::McKernels;
use crate::params::{Entropy, StreamParams, idr_slice_header, inter_slice_header};
use crate::references::{NAL_REF_IDC_IDR, StreamReferences};
use crate::syntax::{CodedMb, write_skip_run};
use crate::{H264Params, deblock};
use core::cell::Cell;
use nc_common::nal::{SEI_USER_DATA_UNREGISTERED, sei_rbsp, write_nal_unit};
use nc_common::{BitWriter, Picture};
use nc_dsp::Dsp;
use nc_encoder::chroma_policy::ChromaPolicy;
use nc_encoder::{
    Block, BlockDecision, CodecBackend, ConfigError, DecisionParams, EncoderConfig, FramePlan,
    FrameType, KeptInter, KeptLeaf, Mv, PredictionMode, QuantParams, ReferenceChoice, RowFilter,
    configured_long_term_slot, delays_output, kept_slots_end, uses_long_term_slot,
};

impl CodecBackend for H264Backend {
    /// B slices, picture order counts and the reordering in the VUI
    /// (`backend/bidirectional.rs`, `references/reordered.rs`).
    const OUTPUT_DELAY: nc_encoder::Support = nc_encoder::Support::Provided;
    /// `nal_ref_idc` names a picture's layer in a B pattern as in any other.
    const REORDERED_LAYERS: bool = true;
    const STAND_IN_REPEATS_ANCHOR: bool = false;
    const SPLIT_PAIR: Option<nc_encoder::PairSplitter> = None;
    const SPATIAL_FRAMING: nc_encoder::SpatialFraming = nc_encoder::SpatialFraming::NONE;
    /// `B_Skip` where spatial direct averages both lists (§8.4.1.2.2).
    const PAIR_SKIP: nc_encoder::Support = nc_encoder::Support::Provided;
    const CONTEXT_CHAIN: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "no entropy-context chain: CABAC and CAVLC restart in every slice (H.264 §9.3.1), so there is no context to carry between pictures",
    );
    const NODE_TRIALS: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "not implemented: macroblocks have no partition syntax to try (the planner's sub-macroblock shapes are coded as planned)",
    );
    // H.264 here codes one spatial layer.
    fn spatial_unit_overhead_bytes(&self, _: &[usize], _: Option<u8>) -> usize {
        0
    }

    type LeafChoices = ();

    /// In B slices, between their two references.
    const COMPOUND: nc_encoder::Support = nc_encoder::Support::Provided;
    const PRIMARY_PAIR: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "not implemented: B slices are coded only between two references, not with one picture in both lists (H.264 §8.2.4.2.3)",
    );
    /// The macroblock records (`mbs`) answer `coded_zero_copy`.
    const CODED_COPIES: nc_encoder::Support = nc_encoder::Support::Provided;
    const SHAPE_RESIDUAL: nc_encoder::ShapeResidual = nc_encoder::ShapeResidual::PerLeaf;
    const RECTANGULAR_LEAVES: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "16x8 and 8x16 macroblock partitions are coded through sub_block_motion, not as engine leaves (H.264 §7.4.5 mb_type)",
    );

    // Answers that are this codec's syntax facts (no trait defaults:
    // codec-hook-inventory-2026-12-04.md).
    /// Vector reach: the level's limit (Table A-1) is refused per vector through `mode_bits`; the syntax itself codes the engine's range.
    const VECTOR_REACH: usize = nc_encoder::ENGINE_VECTOR_REACH;
    /// Any offset per macroblock (`mb_qp_delta`, H.264 §7.4.5).
    const BLOCK_QP_OFFSETS: usize = usize::MAX;
    /// `mb_qp_delta` is coded in every coded macroblock whether or not it is 0 (H.264 §7.3.5): nothing to enable.
    fn set_block_qp(&mut self, _enabled: bool) {}
    /// Any offset is coded as asked (`mb_qp_delta`, H.264 §7.4.5).
    fn block_qp_offset(&mut self, requested: i16) -> i16 {
        requested
    }
    /// Deblocking modifies at most 3 samples across an edge (H.264 §8.7).
    fn loop_filter_reach(&self) -> usize {
        nc_encoder::DEFAULT_LOOP_FILTER_REACH
    }
    /// Coding a macroblock reads only the neighbours intra prediction reads.
    fn source_reach(&self) -> nc_encoder::SourceReach {
        nc_encoder::SourceReach::DEFAULT
    }
    /// Every leaf size up to the macroblock has a transform.
    fn max_leaf_log2(&self) -> u8 {
        self.superblock_log2()
    }
    /// The 8x8 and 4x4 transforms code every frequency of a macroblock's residual.
    fn full_spectrum_log2(&self) -> u8 {
        self.superblock_log2()
    }
    /// `P_Skip` and its predicted vector take every engine skip (random syntax keeps it legal).
    fn takes_static_skips(&self) -> bool {
        true
    }
    /// The QP scale: the step doubles every 6 QP (H.264 §8.5.12.1).
    fn rate_control_quantizer_step(&self, quantizer: u32) -> f64 {
        nc_encoder::qp_quantizer_step(quantizer)
    }
    /// One predicted vector (H.264 §8.4.1.3): no further seeds.
    fn mv_seeds(&mut self, _block: &nc_encoder::Block, _out: &mut Vec<nc_encoder::Mv>) {}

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

    /// A sweep's first frame carries its own recovery-point SEI.
    fn intra_refresh_can_start(&self) -> bool {
        true
    }

    // λ past QP 51 also widens the zero-residual bounds and prunes residual
    // (`quantizers_at`, `residual_rd_multiplier`). CBR 150 f, headroom 2
    // octaves: crowd_mot20_06 233 kbps 432 -> 242, pan_jaad_0117 200 kbps
    // 309 -> 204, handheld_mot17_10 200 kbps 301 -> 207.
    const SUPPORTS_LAMBDA_HEADROOM: bool = true;

    const PARAM_SPECS: &'static [&'static [nc_encoder::ParamSpec]] = &[H264Params::SPECS];

    /// Every `h264.*` heuristic is re-read per frame (`set_frame_params`),
    /// so disposable frames can run cheaper ones (`nonbase.h264.*`); the
    /// deblocking settings are slice-header syntax. Not listed: the chroma
    /// QP offset and the entropy coder (PPS syntax) and the scaling lists
    /// (SPS syntax).
    const FRAME_PARAMS: &'static [&'static str] = &[
        "h264.keyframe_qp_offset",
        "h264.intra4x4_gate_satd",
        "h264.split_gate_satd",
        "h264.split_gate_lambda",
        "h264.split_uniform_qpel",
        "h264.split_refine_steps",
        "h264.partition_search",
        "h264.subpel_skip_variance",
        "h264.exact_ranking",
        "h264.inter_zero_luma_scale",
        "h264.inter_zero_chroma_scale",
        "h264.inter_rounding_divisor",
        "h264.eliminate_luma_8x8",
        "h264.eliminate_luma_mb",
        "h264.eliminate_chroma_ac",
        "h264.residual_rd_lambda",
        "h264.transform_size_rd",
        "h264.intra_rd",
        "h264.intra_rd_candidates",
        "h264.intra4x4_all_modes",
        "h264.intra8x8",
        "h264.intra8x8_gate_satd",
        "h264.intra8x8_all_modes",
        "h264.intra8x8_rd_candidates",
        "h264.trellis_i8x8",
        "h264.trellis_intra_lambda_ratio",
        "h264.trellis_intra_final",
        "h264.deblock_inter",
        "h264.deblock_alpha_offset",
        "h264.deblock_beta_offset",
        "h264.final_chroma",
    ];

    /// Read per macroblock ([`H264Params::with_macroblock_settings`]).
    const SUPERBLOCK_PARAMS: &'static [&'static str] = H264Params::MACROBLOCK_SETTINGS;

    /// The shared decision values of the same joint-search set as the
    /// `H264Params` defaults (measured together; validated for H.264 only).
    // The fixed-QP profile (`--qp`): a coarser odd-position leaf (+2), the
    // gentler cadence (the engine's boosts unscaled, not the CBR Default's
    // 1.4x: base 3, start-up 4), base frames at
    // 0.8 λ, and the key 8 QP finer than the P frames (6). Fixed QP, matched
    // QP (nceval.fixedqp, 14-16 pool clips): draw fixedqp-2026-11-14 J -1.9%
    // [-2.9, -0.8], draw fixedqp-2026-11-14-second -2.9% [-4.6, -1.6]; each
    // alone -0.4..-1.7%. docs/analysis/fixed-qp-gap-2026-11-14.md
    // "fixed-QP profile". The Fast presets pin it off.
    const FIXED_QP_PARAMS: &'static [(&'static str, f32)] = &[
        ("rate.cadence_base_boost", 3.0),
        ("rate.cadence_startup_base_boost", 4.0),
        ("rate.cadence_leaf_penalty", 2.0),
        ("decision.base_lambda_scale", 0.8),
        ("h264.keyframe_qp_offset", 8.0),
    ];

    /// The high-quality picture is the long-term one beside the layer
    /// pattern's short-term pictures (`references.rs`, "Second reference"):
    /// both list entries are placed with explicit commands (§8.2.4.3), and
    /// every picture that carries it is a T0 picture or in a flat mini-GOP.
    const SECOND_REFERENCE_WITH_LAYERS: bool = true;

    const DEFAULT_PARAMS: &'static [(&'static str, f32)] = DEFAULT_PARAMS;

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
        // The long-term picture's slot follows the structure's.
        let structure_slots = configured_long_term_slot(config);
        let long_term_slots = if long_term {
            structure_slots..kept_slots_end(config)
        } else {
            structure_slots..structure_slots
        };
        let reordering = delays_output(&config.params);
        let mut params = StreamParams::new(config.width, config.height, config.frame_rate)
            .with_structure(config.temporal_layers, structure_slots)
            .with_reordering(reordering)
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
            // The QP-dependent offsets of the engine chroma policy, one PPS each;
            // `None` keeps the single PPS of `h264.chroma_qp_offset`.
            chroma_offsets: ChromaPolicy::from_params(&config.params).map(ChromaOffsets::new),
            chroma_offset,
            chroma_error_ratio: None,
            chroma_lambda_cap: f32::INFINITY,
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
            references: StreamReferences::new(reordering, long_term_slots, structure_slots),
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
            predicted: Cell::new(None),
            b_slice: super::bidirectional::BSliceState::default(),
            residual: Box::new(Residual::empty(ResidualKind::Inter)),
            alt_residual: None,
            static_skip: None,
            last_coded: None,
            static_pred: Box::new(Prediction::ZERO),
            mb_pred: None,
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

    /// The slice data's writer by the stream's entropy coder: in CAVLC
    /// streams the CABAC encoder is kept too, but only prices decisions and
    /// writes nothing (it reported 0 bits for CAVLC slices until 2026-12-11).
    fn coded_bits(&mut self) -> Option<f64> {
        match self.tuning.entropy() {
            Entropy::Cavlc => self.cavlc.as_ref().map(CavlcEncoder::coded_bits),
            Entropy::Cabac => self.cabac.as_ref().map(CabacEncoder::coded_bits),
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
        super::RATE_MODEL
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

    /// The average of a B slice's two references (`B_Bi_16x16`).
    fn supports_compound_reference(&self) -> bool {
        self.slice == SliceKind::B
    }

    /// The derived motion where it averages both references with one vector
    /// each.
    fn pair_merge_candidates(&mut self, block: &Block, out: &mut Vec<(Mv, ReferenceChoice)>) {
        out.extend(self.direct_pair(block).map(|[first, second]| {
            let second = ReferenceChoice::Compound {
                secondary_mv: second,
            };
            (first, second)
        }));
    }

    fn compound_mode_bits(&mut self, block: &Block, primary_mv: Mv, secondary_mv: Mv) -> f32 {
        self.pair_bits(block, [primary_mv, secondary_mv])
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
        let (PredictionMode::Inter(first), ReferenceChoice::Compound { secondary_mv }) =
            (decision.mode, decision.reference)
        else {
            unreachable!("the one two-reference choice of this codec is the compound")
        };
        self.sub_vectors = None;
        self.begin_macroblock_qp(decision);
        self.code_pair(
            block,
            [first, secondary_mv],
            source,
            [primary_reference, secondary_reference],
            recon,
        );
        self.end_macroblock(block);
    }

    fn code_pair_skip(
        &mut self,
        block: &Block,
        references: [&Picture; 2],
        recon: &mut Picture,
        accepts: &mut nc_encoder::PairTest<'_>,
    ) -> Option<[Mv; 2]> {
        if self.slice != SliceKind::B || self.random.is_some() {
            return None;
        }
        self.code_direct_skip(block, references, recon, accepts)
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
        self.tuning.subpel_skip_variance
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
            following: None,
            pixels,
        }));
    }

    /// Nothing: the anchor's own output order shows it (H.264 §C.4.5.3).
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
        // The one pair H.264 offers: the pictures before and after.
        let ReferenceChoice::Compound { secondary_mv } = second else {
            return;
        };
        let mut pixels = [0; MB_SIZE * MB_SIZE];
        pixels.copy_from_slice(prediction);
        self.exact_luma.set(Some(ExactLuma {
            origin: (block.x, block.y),
            mv: first_mv,
            ref_idx: 0,
            following: Some(secondary_mv),
            pixels,
        }));
    }

    fn lambda(&self) -> f32 {
        self.rd_lambda
    }

    fn relative_quantizer(&self) -> f32 {
        f32::from(self.qp) / QP_MAX as f32
    }

    /// Nothing to weigh: the engine's leaf is the macroblock, the
    /// superblock itself (`min_block_log2` = `superblock_log2`), so the
    /// planner never splits on H.264; its 8x8 partitions come through
    /// `sub_block_motion`, priced by the macroblock's own mode decision.
    fn planner_leaf_bits(&self) -> f32 {
        0.0
    }

    /// No key partition to plan: the macroblock is the only leaf
    /// (`min_block_log2` = `superblock_log2`), so `planner.intra_plan`
    /// chooses nothing on H.264; `Intra_16x16`, `Intra_8x8` and `Intra_4x4`
    /// are chosen inside the macroblock (§7.3.5).
    fn supports_intra_leaf_cost(&self) -> bool {
        false
    }

    /// Never asked ([`Self::supports_intra_leaf_cost`] is false).
    fn intra_leaf_cost(&mut self, _source: &nc_common::Source<'_>, _block: &Block) -> Option<f32> {
        None
    }

    fn mv_candidates(&mut self, block: &Block, out: &mut Vec<Mv>) {
        let predicted = self.predicted_vectors(block);
        out.extend(predicted.skip);
        out.push(predicted.mvp);
    }

    /// Both predicted vectors from one read of the neighbours.
    fn ranking_vectors(&mut self, block: &Block, out: &mut Vec<Mv>) -> Option<Mv> {
        let predicted = self.predicted_vectors(block);
        out.extend(predicted.skip);
        out.push(predicted.mvp);
        predicted.skip
    }

    /// `P_Skip`'s vector is predicted from the neighbours (§8.4.1.1), so
    /// it is the one vector the skip test can be asked at. Right of a
    /// zero-vector `P_Skip` still to be written (`after_run`) it is zero:
    /// neighbour A is available with reference 0 and a zero vector. `None`
    /// where the selected reference does not allow `P_Skip`.
    fn skip_vector(&mut self, block: &Block, after_run: usize) -> Option<Mv> {
        if self.slice == SliceKind::B {
            return self.predicted_vectors(block).skip;
        }
        if after_run > 0 {
            return self.usable_skip(Mv::ZERO);
        }
        self.usable_skip(self.static_skip_mv(block))
    }

    /// The macroblock's prediction at `mv` (§8.4.2.2), as `P_Skip` at
    /// that vector reconstructs it.
    fn predict_at(
        &mut self,
        block: &Block,
        mv: Mv,
        reference: &Picture,
        planes: nc_encoder::SkipPlanes,
        recon: &mut Picture,
    ) -> bool {
        self.predict_skip_planes(block, mv, reference, planes, recon)
    }

    /// The skip syntax is `P_Skip` (§7.3.5, `mb_skip_flag` / `mb_skip_run`),
    /// which carries no vector: only a block whose predicted skip vector
    /// is `mv` is armed. The next `encode_block` writes it and nothing
    /// else; the engine's skip test wrote its reconstruction.
    fn arm_skip(&mut self, block: &Block, mv: Mv) -> bool {
        let armed = self.skip_vector(block, 0) == Some(mv);
        if armed {
            self.static_skip = Some(Self::mb_index(block));
        }
        armed
    }

    fn dead_zones(&self) -> Option<[f32; 2]> {
        Some(self.quantizers.inter_dead_zones())
    }

    /// The inter zero-residual SAD bounds: the definition the shared test
    /// takes.
    fn static_sad_limits(&self) -> Option<[u32; 3]> {
        Some(self.quantizers.inter_zero_limits())
    }

    /// Skip runs, except under random decisions: one skip symbol per
    /// macroblock (CABAC `mb_skip_flag` with the neighbours' contexts,
    /// §9.3.3.1.1.1; CAVLC `mb_skip_run`, §7.3.4) is what makes a run
    /// cheaper to write than its members.
    fn codes_skip_runs(&self) -> bool {
        self.random.is_none()
    }

    fn code_skip_run(&mut self, start: &Block, count: usize) {
        let (col, row) = Self::mb_index(start);
        match self.cabac.as_mut().filter(|_| self.cavlc.is_none()) {
            Some(cabac) => {
                let (mbs, cols) = (&mut self.mbs[..], self.params.mb_cols);
                let qp = &mut self.qp_tracker;
                cabac.write(|writer| write_skip_run(writer, (mbs, cols), qp, (col, row), count));
                self.predicted.set(None);
            }
            // CAVLC codes skips as a run count already (§7.3.4 mb_skip_run).
            None => {
                for i in 0..count {
                    self.write_coded(&CodedMb::Skip(Mv::ZERO), (col + i, row));
                }
            }
        }
    }

    /// From the macroblock's record: `ref_idx_l0`, its four 8x8 vectors
    /// and `CodedBlockPattern` (§7.4.5).
    fn kept_leaf(&self, block: &Block) -> KeptLeaf {
        let (col, row) = Self::mb_index(block);
        self.mbs[row * self.params.mb_cols + col]
            .as_ref()
            .map_or_else(KeptLeaf::default, |mb| KeptLeaf {
                inter: (!mb.is_intra()).then(|| KeptInter {
                    primary: mb.motion[0].ref_idx == 0
                        && !mb.motion[1].is_used()
                        && mb.motion[0].is_uniform(),
                    mv: mb.motion[0].mvs[0],
                }),
                luma_residual: mb.codes_luma_residual(),
                chroma_residual: mb.cbp_chroma != 0,
            })
    }

    /// The macroblock `encode_block` coded last is inter with no residual:
    /// `P_Skip`, or an inter `mb_type` whose `coded_block_pattern` is zero
    /// for luma and chroma (§7.3.5, §7.4.5), read from the record of what
    /// its writer emitted.
    fn last_cu_skipped(&self) -> bool {
        self.last_coded.is_some_and(|(col, row)| {
            self.mbs[row * self.params.mb_cols + col]
                .as_ref()
                .is_some_and(|mb| !mb.is_intra() && !mb.codes_residual())
        })
    }

    /// The macroblocks coded with no residual, every macroblock being the
    /// same area.
    fn coded_skip_share(&self) -> f32 {
        let (mut skipped, mut coded) = (0usize, 0usize);
        for mb in self.mbs.iter().flatten() {
            coded += 1;
            skipped += usize::from(!mb.codes_residual());
        }
        skipped as f32 / coded.max(1) as f32
    }

    /// A macroblock's record (`mbs`) is kept for the whole coding and
    /// cleared as the next begins; a skip run writes its members' records
    /// as it is coded.
    fn coded_zero_copy(&self, unit: &Block) -> bool {
        let (col, row) = Self::mb_index(unit);
        self.mbs[row * self.params.mb_cols + col]
            .as_ref()
            .is_some_and(|mb| {
                let [list0, list1] = &mb.motion;
                mb.cbp_luma == 0
                    && list0.ref_idx == 0
                    && list0.mvs == [Mv::ZERO; 4]
                    && !list1.is_used()
            })
    }

    fn sub_block_motion(&mut self, _block: &Block, vectors: &[Mv]) {
        // A macroblock has four 8x8 sub-blocks.
        self.sub_vectors = vectors.try_into().ok();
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
        source: &nc_common::Source<'_>,
        recon: &Picture,
        block: &Block,
    ) -> Option<(f32, f32)> {
        Some(self.screen_intra(source, recon, block))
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

    /// The pricing counts CABAC bits; random decisions bypass it.
    fn prices_final_candidates(&self) -> bool {
        self.cabac.is_some() && self.random.is_none()
    }

    /// The fixed-QP key offset is the same at every interval.
    fn set_key_interval(&mut self, _frames: u32) {}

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

    fn set_frame_context(&mut self, context: &nc_encoder::FrameContext) {
        // Exhaustive (no `..`): a new field fails to compile until every
        // backend takes it or states why not (codec-hook-inventory-2026-12-04.md).
        let nc_encoder::FrameContext {
            psy_rd,
            // Not taken: deblocking stays on every frame; H.264 could switch it
            // per slice (`disable_deblocking_filter_idc`, §7.4.3): listed gap, codec-hook-inventory-2026-12-04.md.
            filter_effort: _,
            // Not taken: the first-key refinement frame's tool limits: listed gap, codec-hook-inventory-2026-12-04.md.
            first_key_refine: _,
            // Not taken: no H.264 decision reads a noise estimate: listed gap, codec-hook-inventory-2026-12-04.md.
            noise_sigma: _,
            refresh,
            // Nothing to do: a picture parses whatever its references hold.
            beside_refresh: _,
            chroma_error_ratio,
        } = context;
        self.chroma_error_ratio = *chroma_error_ratio;
        self.psy_rd = *psy_rd;
        self.psy_source.get_mut().clear();
        self.refresh.clone_from(refresh);
    }

    fn begin_frame(&mut self, plan: &FramePlan) {
        self.access_unit.clear();
        self.predicted.set(None);
        self.exact_luma.set(None);
        // Per-macroblock hand-offs never outlive their frame (nor the
        // frame's recode).
        self.sub_vectors = None;
        self.static_skip = None;
        self.last_coded = None;
        self.screened_intra = None;
        self.b_slice.begin_picture();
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
        self.chroma_lambda_cap = self
            .chroma_offsets
            .as_ref()
            .map_or(f64::INFINITY, |offsets| {
                offsets.policy().lambda_share_cap(self.chroma_error_ratio)
            }) as f32;
        let (pps_index, chroma_offset) = match &self.chroma_offsets {
            Some(offsets) => offsets.at(self.qp, self.chroma_error_ratio),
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
        self.slice = match plan.frame_type {
            FrameType::Key => SliceKind::I,
            FrameType::Inter if plan.references.secondary_follows() => SliceKind::B,
            FrameType::Inter => SliceKind::P,
        };
        self.b_slice
            .set_place(plan.references.shown_later(), refs.following_is_short_term);
        let mut deblock = self.tuning.deblock_control(plan.frame_type);
        if let Some(random) = self.random.as_mut() {
            self.cabac_init_idc = random.cabac_init_idc();
            deblock = random.deblock_control();
        }
        self.deblock = Deblocking::new(deblock, self.chroma_offset);
        let entropy = self.tuning.entropy();
        let header = match plan.frame_type {
            FrameType::Key => {
                self.write_parameter_sets(entropy);
                idr_slice_header(pps, self.idr_pic_id, &refs, self.qp, deblock, entropy)
            }
            FrameType::Inter => {
                let init_idc = (entropy == Entropy::Cabac).then_some(self.cabac_init_idc);
                inter_slice_header(pps, self.slice, &refs, self.qp, init_idc, deblock)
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
        source: &nc_common::Source<'_>,
        reference: Option<&Picture>,
        recon: &mut Picture,
    ) {
        debug_assert_eq!(block.log2_size(), MB_LOG2);
        let sub_vectors = self.sub_vectors.take();
        self.begin_macroblock_qp(decision);
        self.selected_ref = decision.reference.single_index();
        self.code_macroblock(block, *decision, source, reference, recon, sub_vectors);
        // The split override belongs to this macroblock: one the engine
        // reports no sub-block motion for (a still block's zero vector)
        // must not inherit it.
        self.end_macroblock(block);
    }

    // Intra prediction reads only the line above a macroblock, unfiltered
    // (§8.3.1.2): one row of lag keeps it so, with no line buffer.
    fn row_filter(&self) -> Option<RowFilter> {
        Some(RowFilter {
            lag: 1,
            reach_above: deblock::REACH_ABOVE,
        })
    }

    /// The slice header signals the deblocking (§7.3.3) before any block
    /// is coded, whether or not the encoder runs it, and nothing here
    /// measures the finished picture: a picture nothing reads needs no
    /// filter work at all.
    fn set_picture_use(&mut self, picture: nc_encoder::PictureUse) -> nc_encoder::FilterWork {
        if picture.read {
            nc_encoder::FilterWork::Samples
        } else {
            nc_encoder::FilterWork::SignalledOnly
        }
    }

    fn reads_chroma_error_ratio(&self) -> bool {
        self.chroma_offsets
            .as_ref()
            .is_some_and(|offsets| offsets.policy().reads_error_ratio())
    }

    fn filter_superblock_row(
        &mut self,
        _: &mut nc_common::SourceFetch<'_>,
        recon: &mut Picture,
        row: usize,
    ) {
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
        self.b_slice.commit_picture(&self.mbs);
    }
}
