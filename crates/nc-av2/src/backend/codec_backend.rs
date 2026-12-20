//! The [`CodecBackend`] implementation of [`Av2Backend`]: the engine's entry points
//! (configuration, frame and block calls, filters, frame end), delegating to
//! the block coder and the backend's own helpers.

use super::{
    Av2Backend, DEFAULT_PARAMS, FRAME_PARAMS, KeySignalling, MAX_DIMENSION, MAX_QINDEX,
    MAX_SUPERBLOCKS, MIN_BLOCK_LOG2, RATE_MODEL, SMOOTH_CANDIDATE, SUPERBLOCK_LOG2, cfl_search,
    flex_mv_search, frame_qm_levels, inter_mode_bits, layering, reference_lists, to_av2, to_engine,
};
use crate::backend::ToolParams;
use crate::block_coder::{
    BlockCoder, CoderOptions, EstimateModels, FilterSearch, FinishedTile, SplitPolicy,
    WholeSamplePredictors,
};
use crate::ccso::{CcsoParams, CcsoSource};
use crate::cdef::CdefParams;
use crate::deblock::DeblockParams;
use crate::frame_header::{InterHeader, KeyframeHeader, REFERENCE_SLOTS, REFRESH_ALL};
use crate::interp_filter::FrameFilter;
use crate::physical_slots::PhysicalSlots;
use crate::pre_tx_skip::PreTxSkip;
use crate::prediction::InterpFilter;
use crate::transform::QuantDeltas;
use crate::tx_size::MAX_CODED_LOG2;
use crate::tx_type::TxSetMode;
use crate::{block_coder, cdef, packet};
use nc_common::Picture;
use nc_encoder::{
    Block, BlockDecision, CdefEffort, Codec, CodecBackend, ConfigError, EncoderConfig,
    FilterEffort, FramePlan, FrameReferences, FrameType, Mv, PredictionMode, QuantParams,
    ReferenceChoice,
};
use std::rc::Rc;

impl CodecBackend for Av2Backend {
    const CONTEXT_CHAIN: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "not implemented: AV2 loads CDFs from primary_ref_frame as AV1 does, so the same mechanism would apply (docs/handoff/context-chain.md)",
    );
    // AV2 here codes one spatial layer.
    fn spatial_unit_overhead_bytes(&self, _: &[usize], _: Option<u8>) -> usize {
        0
    }

    type LeafChoices = crate::block_coder::Av2LeafChoices;

    const COMPOUND: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "not implemented: compound prediction; codec-hook-inventory-2026-12-04.md tool families",
    );
    const PRIMARY_PAIR: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "not implemented: whether AV2 compound may pair a reference with itself is to be checked; codec-hook-inventory-2026-12-04.md tool families",
    );
    /// Not implemented: the lookup from the codec's own block record is on
    /// `work/fastpath-5` (8e2afde68), off because the refined evidence costs more
    /// than it saves at the large-block codecs' fast rungs (`frame_cost`,
    /// 2026-12-05); the early skip test decides here.
    const CODED_COPIES: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "not implemented: the coded-copy lookup (work/fastpath-5); the early skip test decides",
    );
    const RECTANGULAR_LEAVES: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "not implemented: rectangular partitions; codec-hook-inventory-2026-12-04.md tool families",
    );

    // Answers that are this codec's syntax facts (no trait defaults:
    // codec-hook-inventory-2026-12-04.md).
    /// AV2 vector differences code the engine's whole range.
    const VECTOR_REACH: usize = nc_encoder::ENGINE_VECTOR_REACH;
    /// Any offset per superblock (`delta_q`).
    const BLOCK_QP_OFFSETS: usize = usize::MAX;
    /// Any offset is coded as asked (`delta_q`, `delta_q_res` 1) in a frame
    /// that codes deltas; a frame without them codes every block at its
    /// qindex.
    fn block_qp_offset(&mut self, requested: i16) -> i16 {
        if self.frame_delta_q().is_some() {
            requested
        } else {
            0
        }
    }
    /// Intra refresh is not provided (`INTRA_REFRESH` false), so the reach is not read.
    fn loop_filter_reach(&self) -> usize {
        nc_encoder::DEFAULT_LOOP_FILTER_REACH
    }
    /// No state crosses a resolution change: the new key frame resets every reference.
    fn continue_from(&mut self, _previous: &Self) {}
    /// Coding a superblock reads only the neighbours intra prediction reads.
    fn source_reach(&self) -> nc_encoder::SourceReach {
        nc_encoder::SourceReach::DEFAULT
    }
    /// Intra inside an inter-frame leaf takes one direction per leaf.
    fn intra_estimate_log2(&self) -> u8 {
        nc_encoder::WHOLE_LEAF_INTRA_ESTIMATE_LOG2
    }

    fn coded_leaf_choices(&self) -> Option<Self::LeafChoices> {
        self.coder.as_ref().map(BlockCoder::coded_leaf_choices)
    }

    fn replay_leaf_choices(&mut self, choices: Self::LeafChoices) {
        self.coder().replay_leaf_choices(choices);
    }

    // A long-held second reference widens the order hints to 10 bits
    // (`packet::LONG_ORDER_HINT_BITS`), so it reaches the engine's age.
    const SECOND_REFERENCE_REACH: u64 = nc_encoder::MAX_REFERENCE_AGE - 1;
    /// The high-quality frame's slot is one more explicitly named reference
    /// slot beside the layer pattern's, through the same [`PhysicalSlots`]
    /// map as in a flat stream (AV2 empties every slot but the first on a
    /// key frame, so the engine's long-term slot needs a slot of its own).
    /// The engine refreshes it only on base-layer and flat mini-GOP frames,
    /// so HQ frames carry `temporal_id` 0 and a receiver that drops the
    /// higher layers holds the same frame there; order hints reach it as in
    /// a flat stream ([`Self::SECOND_REFERENCE_REACH`]).
    const SECOND_REFERENCE_WITH_LAYERS: bool = true;

    fn filter_outcomes(&self) -> Vec<(nc_encoder::FilterTool, nc_encoder::FilterOutcome)> {
        self.cdef_outcome
            .frame()
            .map(|outcome| (nc_encoder::FilterTool::Cdef, outcome))
            .into_iter()
            .collect()
    }

    const PARAM_SPECS: &'static [&'static [nc_encoder::ParamSpec]] = &[ToolParams::SPECS];

    const FRAME_PARAMS: &'static [&'static str] = FRAME_PARAMS;

    /// `begin_frame` builds a fresh block coder from the plan (CDFs come
    /// only from the primary reference's saved context, which a recode
    /// reloads unchanged); `commit_frame` advances the order hint.
    const RECODE: bool = true;

    // No intra refresh: inter frames load the entropy state their
    // primary reference saved, which a lost frame changes, until a key
    // (measured: avmdec decodes nothing after a dropped frame).
    const INTRA_REFRESH: bool = false;

    /// Not read: no intra refresh (`INTRA_REFRESH` false).
    fn intra_refresh_can_start(&self) -> bool {
        true
    }

    /// Superblock quantizer deltas (`delta_q`, [`crate::delta_q`]): one
    /// qindex per 64x64 superblock, set by its first block.
    // λ, the zero bounds and the plain levels follow the planned step past
    // qindex 255 (`begin_frame`, `Quantizer::planned_levels`).
    const SUPPORTS_LAMBDA_HEADROOM: bool = true;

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

    const DEFAULT_PARAMS: &'static [(&'static str, f32)] = DEFAULT_PARAMS;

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
                // Sequence flags gating per-frame tools follow every frame's value.
                parity_hiding: nc_encoder::on_in_any_frame(
                    &config.params,
                    "av2.parity_hiding",
                    params.parity_hiding,
                ),
                tcq: nc_encoder::on_in_any_frame(&config.params, "av2.tcq", params.tcq),
                ccso: params.ccso >= 0.5,
                chroma_from_luma: params.cfl >= 0.5,
                intra_tools: crate::sequence::IntraTools {
                    edge_filter: params.intra_edge_filter >= 0.5,
                    ibp: params.ibp >= 0.5,
                },
                flexible_mv_resolution: nc_encoder::on_in_any_frame(
                    &config.params,
                    "av2.flex_mv",
                    params.flex_mv,
                ),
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
            gates: nc_encoder::GateParams::from_overrides(&config.params),
            trellis: nc_encoder::TrellisSettings::from_params(&QuantParams::from_overrides(
                &config.params,
            )),
            rd_trim: nc_encoder::RateTrim::from_overrides(&config.params),
            order_hint: 0,
            display_order: 0,
            slot_display_orders: [0; REFERENCE_SLOTS as usize],
            // Every stream that keeps a picture in the long-term slot (a
            // second reference or a long-term reference, flat or beside
            // temporal layers): after a key AV2 holds the key in its first
            // slot only, so a long-term reference naming the engine's slot
            // directly found it empty (recovery from the key frame).
            physical: nc_encoder::uses_long_term_slot(&config.params)
                .then_some(PhysicalSlots::AFTER_KEY),
            qindex: 0,
            quant_deltas: QuantDeltas::NONE,
            noise_sigma: 0.0,
            chroma_policy: nc_encoder::chroma_policy::ChromaPolicy::from_params(&config.params),
            key: true,
            rate_control: false,
            key_qindex_offset: config.key_qp_offset,
            coder: None,
            finished_skip_share: 0.0,
            lambda_scale: 1.,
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
            cdef_memory: None,
            pending_cdef: None,
            deblock_map: crate::deblock::EdgeMap::default(),
            chroma_error_ratio: None,
            frame_chroma_error_ratio: None,
            picture_use: nc_encoder::PictureUse::KEPT,
            dsp: nc_dsp::Dsp::new(),
            random: None,
            psy_rd: None,
            slot_contexts: Default::default(),
            inherits_context: false,
            frame_context: None,
            sequence,
            references: FrameReferences::FLAT,
            block_qp: false,
            frame_block_qp: false,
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

    fn set_block_qp(&mut self, enabled: bool) {
        self.block_qp = enabled;
    }

    /// The tile's coded and recorded bits so far, read between superblock
    /// rows by in-frame rate control (`in_frame_rate.rs`).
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
        (f64::from(self.params.lambda_per_step_squared) * step * step) as f32 * self.lambda_scale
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
    fn skip_vector(&mut self, block: &Block, _after_run: usize) -> Option<Mv> {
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

    /// None under the syntax stress test, which draws its own decisions.
    fn takes_static_skips(&self) -> bool {
        self.random.is_none()
    }

    /// The engine's skip: the block at `mv` with no residual, its
    /// reconstruction already written (`block_coder/armed_skip.rs`); also
    /// a repeat frame's blocks, at the zero vector. Declined where no
    /// syntax expresses the vector.
    fn arm_skip(&mut self, block: &Block, mv: Mv) -> bool {
        self.coder()
            .arm_skip((block.x, block.y), block.size(), to_av2(mv))
            .unwrap_or(false)
    }

    /// The prediction an armed skip at `mv` then codes, with a filter no
    /// search chooses (`BlockCoder::predict_skip_planes`, which says where
    /// it does not predict). Nor at a vector the predictor rejects (out of
    /// range).
    fn predict_at(
        &mut self,
        block: &Block,
        mv: Mv,
        reference: &Picture,
        planes: nc_encoder::SkipPlanes,
        recon: &mut Picture,
    ) -> bool {
        let position = (block.x, block.y);
        self.coder()
            .predict_skip_planes(
                position,
                block.size(),
                to_av2(mv),
                reference,
                planes.planes(),
                recon,
            )
            .unwrap_or(false)
    }

    /// The inter AC dead zones of the luma and chroma 8x8 transforms
    /// (`pre_tx_skip::zero_limits`); none when lossless.
    fn dead_zones(&self) -> Option<[f32; 2]> {
        let qindex = crate::transform::PlaneQindex::new(self.qindex, self.quant_deltas);
        let rounding = self.rounding();
        let tx = crate::tx_size::TxSize::Tx8.index();
        (self.qindex != 0).then(|| {
            [
                (nc_common::PlaneIndex::Y, rounding.luma[tx]),
                (nc_common::PlaneIndex::U, rounding.chroma[tx]),
            ]
            .map(|(plane, rounding)| crate::pre_tx_skip::zero_limits(qindex.of(plane), rounding).ac)
        })
    }

    fn set_frame_context(&mut self, context: &nc_encoder::FrameContext) {
        // Exhaustive (no `..`): a new field fails to compile until every
        // backend takes it or states why not (codec-hook-inventory-2026-12-04.md).
        let nc_encoder::FrameContext {
            psy_rd,
            filter_effort,
            // Not taken: the first-key refinement frame's tool limits: listed gap, codec-hook-inventory-2026-12-04.md.
            first_key_refine: _,
            noise_sigma,
            // Intra refresh is not provided (`INTRA_REFRESH` false): always `None`.
            refresh: _,
        } = context;
        self.psy_rd = *psy_rd;
        self.filter_effort = *filter_effort;
        self.noise_sigma = *noise_sigma;
    }

    fn final_intra_screen(
        &mut self,
        source: &nc_common::Source<'_>,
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
        source: &nc_common::Source<'_>,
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
        let candidates = coder.candidates(block.x, block.y, block.size()).ok();
        let whole = candidates
            .filter(|_| self.prices_whole_sample_vectors())
            .map(WholeSamplePredictors::new);
        inter_mode_bits(type_bits, candidates, mv, whole.as_ref())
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
        let whole = candidates
            .filter(|_| self.prices_whole_sample_vectors())
            .map(WholeSamplePredictors::new);
        move |_, _, mv| inter_mode_bits(type_bits, candidates, mv, whole.as_ref())
    }

    fn supports_intra_leaf_cost(&self) -> bool {
        true
    }

    fn intra_leaf_cost(&mut self, source: &nc_common::Source<'_>, block: &Block) -> Option<f32> {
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
        self.gates = nc_encoder::GateParams::from_overrides(params);
    }

    fn begin_frame(&mut self, plan: &FramePlan) {
        self.cdef_outcome.begin_picture();
        // A recode starts over: an abandoned attempt's measurement must not
        // reach the commit (a lossless recode measures none).
        self.frame_chroma_error_ratio = None;
        self.key = plan.frame_type == FrameType::Key;
        self.references = plan.references;
        self.qindex = self.frame_qindex(plan);
        self.frame_block_qp = plan.block_qp;
        self.lambda_scale = plan.lambda_scale;
        self.quant_deltas = self.frame_quant_deltas();
        self.frame_filter = self.choose_frame_filter();
        // Lossless intra blocks infer DCT (WHT) whatever the set.
        self.tx_set = if self.qindex == 0 {
            TxSetMode::IntraDct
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
            estimates: if self.params.coeff_rate_model >= 0.5 {
                EstimateModels::Modelled
            } else {
                EstimateModels::Frozen
            },
            // Planned past qindex 255 (`FramePlan::lambda_scale`): λ follows
            // the planned step, and residual is thinned and proven zero
            // against it (√ of the λ scale times the coded step), as HEVC.
            lambda_per_step_squared: f64::from(self.params.lambda_per_step_squared)
                * f64::from(plan.lambda_scale),
            headroom_step: plan.lambda_scale.sqrt(),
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
            inter_split_min_nonzero: self.params.inter_split_min_nonzero.round() as usize,
            cdef: self.cdef_mode(),
            ccso: self.sequence.ccso,
            intra_tools: self.sequence.intra_tools,
            tx_set: self.tx_set,
            levels: self.level_coding(),
            tcq_prune_bits: (self.params.tcq_prune_bits > 0.0)
                .then_some(self.params.tcq_prune_bits),
            trim: self.trim_options(),
            trellis: self.trellis.filter(|t| t.covers(self.key)).map(|mut t| {
                t.lambda_scale = t.lambda_scale_for(self.key);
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
            reference_lists: self.sequence.reference_lists,
            flex_mv: flex_mv_search(&self.params, self.sequence.flexible_mv_resolution),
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
    const NODE_TRIALS: nc_encoder::Support = nc_encoder::Support::Provided;

    fn begin_node_trial(&mut self, node: &Block, recon: &Picture) {
        self.coder()
            .begin_node_trial(((node.x, node.y), node.size()), recon);
    }

    fn begin_node_pricing(&mut self, node: &Block, _recon: &Picture) {
        self.coder()
            .begin_node_pricing(((node.x, node.y), node.size()));
    }

    fn node_trial_cost(&mut self, source: &nc_common::Source<'_>, recon: &Picture) -> f32 {
        self.coder().node_trial_cost(source, recon)
    }

    fn node_trial_parts(
        &mut self,
        source: &nc_common::Source<'_>,
        recon: &Picture,
    ) -> Option<nc_encoder::NodeTrialParts> {
        Some(self.coder().node_trial_parts(source, recon))
    }

    fn undo_node_trial(&mut self, recon: &mut Picture) {
        // The coder uses the single reset between a leaf and a split to
        // exchange the before and after model buffers.
        const { assert!(!Self::RECTANGULAR_LEAVES.provided()) };
        self.coder().undo_node_trial(recon);
    }

    fn keep_node_candidate(&mut self, recon: &Picture) {
        self.coder().keep_node_candidate(recon);
    }

    fn node_trial_summary(&self) -> Option<nc_encoder::NodeTrialSummary> {
        self.coder.as_ref().map(BlockCoder::node_trial_summary)
    }

    fn restore_node_candidate(&mut self, recon: &mut Picture) {
        self.coder().restore_node_candidate(recon);
    }

    fn end_node_trial(&mut self) {
        self.coder().end_node_trial();
    }

    fn kept_leaf(&self, block: &Block) -> nc_encoder::KeptLeaf {
        self.coder
            .as_ref()
            .map_or_else(nc_encoder::KeptLeaf::default, |coder| {
                coder.kept_leaf((block.x, block.y))
            })
    }

    /// The coded units of the last finished frame whose block skipped its
    /// residual (AVM `skip_txfm`), counted from that frame's block record
    /// when it finished.
    fn coded_skip_share(&self) -> f32 {
        self.finished_skip_share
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
        source: &nc_common::Source<'_>,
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

    fn set_picture_use(&mut self, picture: nc_encoder::PictureUse) -> nc_encoder::FilterWork {
        self.picture_use = picture;
        nc_encoder::FilterWork::Samples
    }

    /// The whole picture after its last block (`filter_frame`): the CDEF
    /// and CCSO searches choose on the whole deblocked picture. A row filter
    /// is a speed item (codec-hook-inventory-2026-12-04.md).
    fn row_filter(&self) -> Option<nc_encoder::RowFilter> {
        None
    }

    /// Deblock, then CDEF, then CCSO, the finished reconstruction (it
    /// becomes the reference); CDEF strengths are measured against `source`.
    ///
    /// A picture nothing reads (`PictureUse::read` false, and no chroma
    /// control measuring its error) keeps every filter decision and syntax
    /// element and leaves out the sample work no decision reads: the
    /// deblocking levels come from the quantizer, so with no CDEF or CCSO
    /// to choose on deblocked samples it is not deblocked at all; the CDEF
    /// strengths are chosen on trial filterings of the deblocked picture,
    /// so the filtering itself is left out unless CCSO chooses on its
    /// output. Decoders filter from the same syntax either way, and only
    /// the encoder's unread copy differs from their output.
    ///
    /// A frame that reuses its CDEF (`CdefEffort::Reuse`: disposable and
    /// repeat frames, `filter_effort.rs`) codes the last searched frame's
    /// choice (`cdef::CdefChoice`) and measures nothing; unread and without
    /// CCSO it runs no filter at all.
    fn filter_frame(&mut self, source: &mut nc_common::SourceFetch<'_>, recon: &mut Picture) {
        // CCSO filters skipped blocks too: a repeat frame takes none.
        // A frame that does not search CCSO (`av2.ccso_search` 0) takes none
        // either, so it keeps no deblocked luma and filters only what it reads.
        // Random decisions hold their generator in the coder meanwhile.
        let ccso = self.sequence.ccso
            && self.qindex != 0
            && self.filter_effort.sample_filters
            && (self.ccso_controls().is_some()
                || self
                    .coder
                    .as_ref()
                    .is_some_and(BlockCoder::random_decisions));
        let cdef = self.params.cdef >= 0.5;
        let measures_ratio = self.measures_chroma_error_ratio();
        let unread = !self.picture_use.read && !measures_ratio;
        let reused = (cdef && !self.key && self.filter_effort.cdef == CdefEffort::Reuse)
            .then(|| self.cdef_memory.clone())
            .flatten();
        let chooses_on_samples = (cdef && reused.is_none()) || ccso;
        self.pending_cdef = None;
        self.deblock = if self.params.deblock < 0.5 || (!self.key && !self.filter_effort.deblock) {
            DeblockParams::OFF
        } else if self.params.deblock_chroma < 0.5 {
            DeblockParams::from_qindex(self.qindex).luma_only()
        } else {
            DeblockParams::from_qindex(self.qindex)
        };
        if self.deblock.is_on() && (!unread || chooses_on_samples) {
            let params = self.deblock;
            let coder = self.coder.as_mut().expect("filtering runs inside a frame");
            coder.deblock(recon, params, &mut self.deblock_map);
        }
        if ccso {
            self.ccso_source
                .fill_from(&recon.plane(nc_common::PlaneIndex::Y).view());
        }
        self.cdef = if cdef {
            let output = if unread && !ccso {
                cdef::CdefOutput::ChosenOnly
            } else {
                cdef::CdefOutput::Filtered
            };
            let coder = self.coder.as_mut().expect("filtering runs inside a frame");
            let params = if let Some(previous) = &reused {
                coder.reuse_cdef(recon, previous, output, &mut self.cdef_scratch)
            } else {
                let params = coder.cdef(source, recon, (self.key, output), &mut self.cdef_scratch);
                self.pending_cdef = Some(coder.cdef_choice());
                params
            };
            let (sets, searched, filtered) = coder.cdef_choices();
            let searched = searched && reused.is_none();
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
            let controls = self.ccso_controls();
            let coder = self.coder.as_mut().expect("filtering runs inside a frame");
            coder.ccso(source, recon, &self.ccso_source, (controls, &self.dsp))
        } else {
            CcsoParams::OFF
        };
        if measures_ratio {
            self.frame_chroma_error_ratio = nc_encoder::plane_error_ratio(&self.dsp, source, recon);
        }
    }

    fn end_frame(&mut self) -> Vec<u8> {
        let FinishedTile {
            bytes: tile,
            models,
            random,
            skip_share,
        } = self.coder.take().expect("frame in progress").finish();
        self.random = random;
        // The share alone outlives the tile: the coder counted its units as
        // blocks were recorded, and its block record (motion and
        // coefficient-context grids) is freed with it.
        self.finished_skip_share = skip_share;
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
        if let Some(choice) = self.pending_cdef.take() {
            self.cdef_memory = Some(choice);
        }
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
