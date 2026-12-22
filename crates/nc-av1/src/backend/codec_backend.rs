//! The [`CodecBackend`] implementation of [`Av1Backend`]: the engine's entry points
//! (configuration, frame and block calls, filters, frame end), each delegating to
//! the coding modules beside this one.

use super::delta_q::DeltaQ;
use super::leaf_choices::{Av1LeafChoices, LeafChoiceSlots};
use super::loop_filters::{CdefFrameChoice, CdefMemory, RestorationState, cdef_slots};
use super::mode_syntax::{
    InterMode, PartitionSymbol, SINGLE_REF_SYMBOLS_FOR_LAST, comp_ref_bits,
    compound_inter_mode_bits, inter_mode_bits, inter_mode_for, intra_inter_context,
    shape_partition, size_group, uv_mode_alphabet,
};
use super::prediction::{CachedLuma, CodedPrediction, CompoundPrediction, WarpedPrediction};
use super::quantizer::{frame_qm_levels, policy_chroma_delta};
use super::references::{BackendSpatial, LayerGrids};
use super::residual::CoeffContexts;
use super::segments::SegmentCoding;
use super::stress::RandomSyntax;
use super::{
    AC_Q_PER_SAMPLE_STEP, AV1_LOOP_FILTER_REACH, Alternate, Av1Backend, BlockSettings,
    DEFAULT_PARAMS, FRAME_PARAMS, FULL_SPECTRUM_LOG2, MAX_NEAR_INDEX, MIN_BLOCK_LOG2,
    MIN_RECT_NODE_LOG2, MV_EIGHTHS_LOG2, QINDEX_MAX, QuantizerMode, SEGMENT_QP_LOG2,
    SUPERBLOCK_LOG2, SUPERBLOCK_PARAMS, Scratch, TxMode, check_one_tile, check_stream,
    coded_picture_size, configured_frame_ids, configured_superres, final_cost, local_warp,
    node_trial, to_av1_mv, to_engine_mv, valid_av1_mv,
};
use crate::backend::Av1Params;
use crate::cdef::CdefStrengthSets;
use crate::cdef_map::CdefScratch;
use crate::cdf::{CdfContext, ResetCounters};
use crate::grain::{GrainParams, GrainState};
use crate::intra::filter_intra_size_context;
use crate::loopfilter::LoopFilterParams;
use crate::modeinfo::{MI_LOG2, MV_UPP, ModeInfoGrid};
use crate::mvref::find_compound_mv_stack;
use crate::obu::{
    FrameHeader, FrameIds, FrameKind, IntraRefresh, LevelBasis, ObuType, RestorationTool,
    SequenceTools, SlotUse, encoder_info_metadata, sequence_header, write_obu,
};
use crate::predict::IntraMode;
use crate::quant::QuantSteps;
use crate::range_coder::SymbolWriter;
use crate::reference_store::{HeldReference, ReferenceStore, hold_engine_pictures};
use crate::restoration::FrameRestoration;
use crate::segment_id::MAX_SEGMENTS;
use crate::superres::{Superres, downscaled_width};
use crate::tables::{AC_QLOOKUP, DC_PRED, Partition, UV_DC_PRED, coeff_cdf_q_ctx};
use crate::tx_partition::TxfmContexts;
use crate::{loopfilter, mvcoding};
use nc_common::{BitWriter, Picture, PlaneIndex};
use nc_dsp::{Av1TxType, CdefSource, Dsp};
use nc_encoder::on_in_any_frame;
use nc_encoder::symbol_cost::symbol_bits;
use nc_encoder::{
    Block, BlockDecision, CodecBackend, ConfigError, EncoderConfig, FilterEffort, FilterWork,
    FramePlan, FrameReferences, GateParams, MAX_REFERENCE_SLOTS, Mv, PartitionShape,
    PredictionMode, QuantParams, ReferenceChoice, RowFilter, ShapeSet, SlotMask, SpatialConfig,
    SpatialLayerFrame, TrellisSettings,
};
use std::rc::Rc;

impl CodecBackend for Av1Backend {
    // AV1's temporal unit is its pictures' OBUs, nothing added.
    fn spatial_unit_overhead_bytes(&self, _: &[usize], _: Option<u8>) -> usize {
        0
    }

    type LeafChoices = Av1LeafChoices;

    const COMPOUND: nc_encoder::Support = nc_encoder::Support::Provided;
    const PRIMARY_PAIR: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "compound prediction pairs two distinct references (AV1 §5.11.25 read_ref_frames)",
    );
    /// Not implemented: the lookup from the codec's own block record is on
    /// `work/fastpath-5` (8e2afde68), off because the refined evidence costs more
    /// than it saves at the large-block codecs' fast rungs (`frame_cost`,
    /// 2026-12-05); the early skip test decides here.
    const CODED_COPIES: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "not implemented: the coded-copy lookup (work/fastpath-5); the early skip test decides",
    );
    const RECTANGULAR_LEAVES: nc_encoder::Support = nc_encoder::Support::Provided;

    // Answers that are this codec's syntax facts (no trait defaults:
    // codec-hook-inventory-2026-12-04.md).
    /// Any offset per superblock (`delta_q_abs`, AV1 §5.11.37); segment QP is `block_qp_grid`'s.
    const BLOCK_QP_OFFSETS: usize = usize::MAX;
    /// No state crosses a resolution change: the new key frame resets every reference (AV1 §7.20).
    fn continue_from(&mut self, _previous: &Self) {}
    /// Coding a superblock reads only the neighbours intra prediction reads.
    fn source_reach(&self) -> nc_encoder::SourceReach {
        nc_encoder::SourceReach::DEFAULT
    }
    /// Every leaf size up to the superblock has a transform.
    fn max_leaf_log2(&self) -> u8 {
        self.superblock_log2()
    }
    /// Intra inside an inter-frame leaf takes one direction per leaf.
    fn intra_estimate_log2(&self) -> u8 {
        nc_encoder::WHOLE_LEAF_INTRA_ESTIMATE_LOG2
    }
    /// Not implemented: refinement seeds from the DRL past NEAREST/NEAR (codec-hook-inventory-2026-12-04.md).
    fn mv_seeds(&mut self, _block: &nc_encoder::Block, _out: &mut Vec<nc_encoder::Mv>) {}

    fn coded_leaf_choices(&self) -> Option<Av1LeafChoices> {
        Some(self.leaf_choices.coded())
    }

    fn replay_leaf_choices(&mut self, choices: Av1LeafChoices) {
        self.leaf_choices.replay(choices);
    }

    fn filter_outcomes(&self) -> Vec<(nc_encoder::FilterTool, nc_encoder::FilterOutcome)> {
        self.cdef_outcome
            .frame()
            .map(|outcome| (nc_encoder::FilterTool::Cdef, outcome))
            .into_iter()
            .collect()
    }

    // λ, the zero-residual limits and the luma residual RD check follow the
    // planned step. CBR 150 f, crowd_mot20_06 at 150 kbps: 273 -> 159 kbps.
    const SUPPORTS_LAMBDA_HEADROOM: bool = true;

    // Superblock `delta_qindex` (AV1 §5.11.12, `delta_q`).
    const SUPPORTS_BLOCK_QP: bool = true;

    const BLOCK_QP_LOG2: u8 = SUPERBLOCK_LOG2;

    const PARAM_SPECS: &'static [&'static [nc_encoder::ParamSpec]] =
        &[Av1Params::SPECS, GrainParams::SPECS];

    const FRAME_PARAMS: &'static [&'static str] = FRAME_PARAMS;

    const SUPERBLOCK_PARAMS: &'static [&'static str] = SUPERBLOCK_PARAMS;

    fn block_qp_grid(&self) -> (u8, usize) {
        if self.segment_qp {
            (SEGMENT_QP_LOG2, MAX_SEGMENTS - 1)
        } else {
            (Self::BLOCK_QP_LOG2, Self::BLOCK_QP_OFFSETS)
        }
    }

    /// A frame without `delta_q_present` or segment quantizers codes every
    /// block at the frame's qindex: the engine is told so, and budgets and
    /// learns from what was coded. With `delta_q_present` the request is
    /// reported as asked, though `delta_q_res` rounds it (open: the engine
    /// prices a block before its superblock's delta is final, and from its
    /// own quantizer, not a fixed-QP key's signalled one; external audit
    /// 2026-12-11, finding 1.9).
    fn block_qp_offset(&mut self, requested: i16) -> i16 {
        if self.delta_q.present() || self.segments.active() {
            self.segments.assign(requested)
        } else {
            0
        }
    }

    fn coded_bits(&mut self) -> Option<f64> {
        Some(self.writer.coded_bits())
    }

    /// `begin_frame` starts from committed state (slot CDFs, CDEF memory,
    /// the previous frame's kind); `commit_frame` advances it.
    const RECODE: bool = true;

    // Intra refresh: the inter-frame intra search keeps DC on the dirty
    // edge; no temporal motion (`use_ref_frame_mvs` 0).
    const INTRA_REFRESH: bool = true;

    /// Not with frame ids (`av1.frame_ids`, or a long-term reference, which
    /// turns them on): a receiver that lost a frame holds another id in the
    /// slot a sweep frame names and refuses it (§7.5 reference id check),
    /// so the sweep could never repair it (Astra review 2026-12-11: dav1d
    /// and ours stopped at the frame after the loss).
    fn intra_refresh_can_start(&self) -> bool {
        self.frame_ids.is_none()
    }

    const NODE_TRIALS: nc_encoder::Support = nc_encoder::Support::Provided;

    /// Key frames' `PARTITION_HORZ` / `VERT` (`av1.key_rect_partitions`),
    /// on nodes of 16x16 to 64x64 inside the picture: their halves are at
    /// least 16x8, so no chroma block is below 4x4 (AV1's sub-8x8 chroma
    /// sharing is not coded).
    fn partition_shapes(&self, node: &Block) -> ShapeSet {
        let applies = self.kind == FrameKind::Key
            && self.params.key_rect_partitions >= 0.5
            && self.random.is_none()
            && (MIN_RECT_NODE_LOG2..=SUPERBLOCK_LOG2).contains(&node.log2_size())
            && node.x + node.width() <= self.grids.width
            && node.y + node.height() <= self.grids.height;
        if applies {
            ShapeSet::of(&[PartitionShape::Horizontal, PartitionShape::Vertical])
        } else {
            ShapeSet::EMPTY
        }
    }

    fn shape_bits(&self, node: &Block, shape: PartitionShape) -> f32 {
        match self.partition_symbol(node, shape_partition(shape)) {
            PartitionSymbol::Full { ctx, .. } => {
                self.cdfs.partition[ctx].bits(shape_partition(shape) as usize)
            }
            PartitionSymbol::Binary(_) | PartitionSymbol::Implied => 0.0,
        }
    }

    fn write_shape(&mut self, node: &Block, shape: PartitionShape) {
        self.write_partition_symbol(node, shape_partition(shape));
    }

    /// The DC-aware intra test stays off for AV1: on VAL-150 (full gate) it
    /// loses VMAF v1 although PSNR gains. With every block also trying intra
    /// (gate 0): PSNR-YUV -8.20%, VMAF v1 +6.06% on val-proxy-5 (airport
    /// +24.5% V1); with the default gate: -0.92% / +0.26% on all 11 natural
    /// clips. H.264 and HEVC keep it (see docs/handoff/hevc.md).
    ///
    /// The motion-decision values below are now the engine's defaults
    /// (`nc_encoder` `DecisionParams`); their AV1 measurements stay here.
    ///
    /// NEW sub-sample refinement is skipped when the search seed already
    /// predicts within 0.03 λ per sample (a speed heuristic: it saves the
    /// bilinear refinement evaluations on blocks whose residual is already
    /// negligible). Callgrind 31 f: -7.0% bodycam BC1, -4.0% crowd09
    /// instructions; staged TRAIN screen proxy-6 PSNR-YUV/VMAF-v1 BD
    /// +0.59%/+0.52%, every class within +1.2% (0.1 saved -9.6% but cost
    /// crowd/pan over +3%). Evidence `work/av1-heldout/cpu/seed003.txt`.
    ///
    /// Default is the quality point of the preset pair (docs/PROCEDURES.md,
    /// "Preset roles"); AV1 Fast pins the engine values back. Measured
    /// alone on proxy-6 (150f, PSNR-YUV / VMAF v1 BD, P instructions
    /// crowd09 + bc1 at q180):
    /// - sub-pel move margins 1 (no 10% margin for half/quarter moves):
    ///   -1.17% / -1.03%, +3.4%;
    /// - the four-neighbour integer probe, ungated: -1.76% / -2.10%, +2.6%;
    /// - refining the best cheap (NEAREST/NEAR) vector as a NEW candidate,
    ///   gate 0.05 λ: -1.41% / -0.82%, +10.1%.
    ///
    /// `planner.depth_removal_min_quantizer` 0.8: no depth removal at
    /// `base_q_idx` <= 204, so fine texture can split below 32x32.
    /// `J_real` TRAIN (18 clips incl. texture): BETTER, quality -3.5% full /
    /// -1.5% low, no clip worse on the full curve, no guards, for +4.6%
    /// (crowd09) / +9.7% (bc1) instructions at q160. Fast keeps 0.
    ///
    /// Trellis quantisation (`quant.*`, `docs/handoff/trellis.md`) on
    /// P frames: λ×0.6, one survivor per position, chroma at 0.25. `J_real`
    /// staged TRAIN (18 clips) BETTER: quality −2.2% full / −2.2% low, every
    /// class and every metric better (PSNR-YUV −2.4%, NEG −2.2%, MS-SSIM
    /// −2.1%, VMAF v1 −2.5%), worst clip `bodycam_bc1` +1.3%, no guard, for
    /// +15% P-frame instructions (q180, key frames unchanged): J −0.7 at
    /// k 0.1. λ×1 with two survivors lost on TRAIN (bodycam NEG +5.4%,
    /// J +0.3) and drifted on long GOPs (airport −0.15 dB Y by the last
    /// third); key frames trellised tripped the static `quality_low` guard.
    /// Single-key long GOP vs off at equal rate: airport 600 kbps YUV
    /// +0.09/+0.07/+0.02 dB per third, chirla 150 kbps −0.01/+0.05/+0.07,
    /// homes390 300 kbps −0.04/−0.05/−0.06. Fast keeps the trellis off.
    ///
    /// Key-frame intra set (`av1.keyframe_*`, SVT M8-M10 key frames;
    /// `docs/handoff/av1.md`): oblique directions, coarse-to-fine angle
    /// deltas and filter intra, the best 3 SATD-ranked extras transform
    /// costed. Filter intra also adds a `use_filter_intra` flag to P-frame
    /// DC blocks. `J_real` staged TRAIN (18 clips) BETTER: quality −0.6%
    /// full / −0.4% low, static −1.3%, worst clip `bodycam_bc1` (low +4.0%),
    /// no guard, periodic-key pulse +0.18 dB: J −0.3 at k 0.1 with dCPU
    /// 2.5%. Key/P instructions (q200, x86) 8.3x → 13.3x crowd09, 7.7x →
    /// 12.8x bc1, 12.0x → 20.8x airport; Jetson CPU 6.6x → 9.8x crowd09,
    /// 8.7x → 13.3x airport (the Default's key/P guard is ~15x, Fast's
    /// ~10x). Fast keeps all three off.
    /// The high-quality frame's slot is one more `ref_frame_idx` entry and
    /// refresh bit beside the layer pattern's (AV1 §5.9.2); every frame of a
    /// flat mini-GOP and every high-quality frame has `temporal_id` 0, so no
    /// frame references a higher layer.
    const SECOND_REFERENCE_WITH_LAYERS: bool = true;

    /// Inter frames load the CDFs of the slot `primary_ref_frame` names
    /// (§5.9.2, `load_cdfs`) and every refreshed slot saves the frame's
    /// (§7.20): the chain's slot is one more `ref_frame_idx` entry
    /// (`obu.rs` `CONTEXT_REF`) and `refresh_frame_flags` bit.
    const CONTEXT_CHAIN: nc_encoder::Support = nc_encoder::Support::Provided;

    // Slots are named by index, without order hints (`enable_order_hint`
    // 0, obu.rs); frame ids, when coded, are sized to cover this reach
    // (`configured_frame_ids`).
    const SECOND_REFERENCE_REACH: u64 = nc_encoder::MAX_REFERENCE_AGE - 1;

    /// A vector component lies strictly between `MV_LOW` and `MV_UPP`, ±2048
    /// samples (AV1 §6.10.25 `is_mv_valid`): [`to_av1_mv`] takes no other.
    const VECTOR_REACH: usize = (MV_UPP as usize >> MV_EIGHTHS_LOG2) - 1;

    // The fixed-QP profile (`--qp`): every high-quality frame of the unified
    // plan carries the second reference (no cadence-strength gate), with the
    // full mode decision against it, a static reference pattern as the
    // standards' test conditions use. Fixed QP, matched QP (nceval.fixedqp,
    // 16 pool clips): draw fixedqp-2026-11-15 J -1.9% [-2.9, -0.9], draw
    // fixedqp-2026-11-15-second -2.4% [-4.2, -0.8]; each half alone -0.3 to
    // -1.2%. docs/analysis/fixed-qp-gap-2026-11-14.md "fixed-QP profile".
    // The other AV1 presets pin the plan off, so the profile is inert there.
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
        ("structure.secondary_min_depth", 0.0),
        ("refs.second_full", 1.0),
        ("rate.cadence_period", 8.0),
        ("rate.cadence_base_boost", 5.6),
        ("rate.cadence_startup_period", 0.0),
    ];

    const DEFAULT_PARAMS: &'static [(&'static str, f32)] = DEFAULT_PARAMS;

    fn new(config: &EncoderConfig) -> Result<Self, ConfigError> {
        check_stream(config)?;
        let params = Av1Params::from_overrides(&config.params);
        let superres = configured_superres(&params, config)?;
        // Sequence flags gating per-frame tools follow every frame's value.
        let restoration_sequence =
            on_in_any_frame(&config.params, "av1.restoration", params.restoration)
                && superres.is_none();
        let width = superres
            .as_ref()
            .map_or(config.width, |s| downscaled_width(config.width, s.denom()));
        check_one_tile(width, config.height)?;
        let dsp = Dsp::new();
        Ok(Self {
            lambda_scale: 1.0,
            grids: LayerGrids::new(width, config.height),
            stream_size: (config.width, config.height),
            superres,
            store: ReferenceStore::default(),
            reference_held: false,
            steps: QuantSteps::for_qindex(config.quantizer),
            chroma_steps: QuantSteps::for_qindex(config.quantizer),
            cdfs: Box::new(CdfContext::new(
                coeff_cdf_q_ctx(config.quantizer),
                nc_dsp::Av1DenseLevels::for_dsp(&dsp),
            )),
            slot_cdfs: std::array::from_fn(|_| None),
            references: FrameReferences::FLAT,
            frame_ids: configured_frame_ids(&params, config),
            temporal_layers: config.temporal_layers,
            signal: config.signal,
            frame_rate: config.frame_rate,
            quantizer_mode: QuantizerMode::Fixed,
            key_qindex_offset: config.key_qp_offset,
            base_q_idx: config.quantizer,
            frame_q_idx: config.quantizer,
            block_q_idx: config.quantizer,
            delta_q: DeltaQ::with_res(params.delta_q_res.round() as u8),
            segments: SegmentCoding::default(),
            segment_qp: params.segment_qp >= 0.5,
            frame_chroma_delta_q: 0,
            frame_qm: None,
            rounding_q7: params.keyframe_rounding_q7.round() as i32,
            chroma_rounding_q7: params.keyframe_rounding_q7.round() as i32,
            cdef: CdefStrengthSets::default(),
            cdef_input: CdefSource::default(),
            cdef_scratch: CdefScratch::default(),
            cdef_frame: CdefFrameChoice {
                per_superblock: false,
                search: true,
                index_bits: 1,
            },
            cdef_pass: None,
            picture_use: nc_encoder::PictureUse::KEPT,
            filter_work: FilterWork::Samples,
            cdef_outcome: nc_encoder::OutcomeTracker::default(),
            noise_sigma: 0.0,
            chroma_policy: nc_encoder::chroma_policy::ChromaPolicy::from_params(&config.params),
            chroma_error_ratio: None,
            kind: FrameKind::Key,
            current: None,
            writer: SymbolWriter::new(),
            dsp,
            scratch: Scratch::new(),
            still_skipped: None,
            leaf_choices: LeafChoiceSlots::default(),
            encoder_info: None,
            max_bitrate_bps: None,
            kept_leaf: None,
            refresh: None,
            shave_min_zero_run: params.shave_min_zero_run.round() as usize,
            chroma_skip_sad_num: params.chroma_skip_sad_num.round() as u32,
            params,
            loop_filter: LoopFilterParams::OFF,
            filter_scratch: loopfilter::FilterScratch::default(),
            tx_mode: TxMode::Largest,
            random: None,
            switchable_filters: None,
            psy_rd: None,
            final_scratch: final_cost::FinalScratch::default(),
            trellis: TrellisSettings::from_params(&QuantParams::from_overrides(&config.params)),
            rd_trim: nc_encoder::RateTrim::from_overrides(&config.params),
            alternate: None,
            filter_effort: FilterEffort::FULL,
            first_key_refine: false,
            gates: GateParams::from_overrides(&config.params),
            grain: GrainState::new(GrainParams::from_overrides(&config.params)),
            active_ref: ReferenceChoice::Primary,
            spatial: None,
            restoration: RestorationState {
                sequence: restoration_sequence,
                ..RestorationState::default()
            },
            node_trials: node_trial::NodeTrials::default(),
            last_coded: None,
            local_warp: local_warp::WarpSignalling {
                sequence: on_in_any_frame(&config.params, "av1.local_warp", params.local_warp),
                frame: false,
            },
        })
    }

    /// Deblocking modifies up to 6 samples (13-tap filter, AV1 §7.14.6.4);
    /// CDEF then picks each 8x8 block's direction from all its samples and
    /// reads 2 more beyond it (§7.15.2), so influence spreads about 11
    /// samples; 16 with margin.
    fn loop_filter_reach(&self) -> usize {
        AV1_LOOP_FILTER_REACH
    }

    fn superblock_log2(&self) -> u8 {
        SUPERBLOCK_LOG2
    }

    fn full_spectrum_log2(&self) -> u8 {
        FULL_SPECTRUM_LOG2
    }

    fn min_block_log2(&self) -> u8 {
        MIN_BLOCK_LOG2
    }

    fn supports_inter(&self) -> bool {
        true
    }

    fn coded_size(&self, width: usize, height: usize) -> (usize, usize) {
        coded_picture_size(width, height)
    }

    fn frame_size(&self, width: usize, height: usize) -> (usize, usize) {
        match &self.superres {
            Some(superres) => (downscaled_width(width, superres.denom()), height),
            None => (width, height),
        }
    }

    fn output_picture(&self) -> Option<&Picture> {
        self.superres.as_ref().and_then(Superres::output)
    }

    fn supports_scaled_references(&self) -> bool {
        self.superres.is_none()
    }

    /// The new size takes effect from the next frame (§5.9.5 – §5.9.7
    /// `frame_size_override_flag`); the old pictures stay the references
    /// until refreshed.
    fn set_frame_size(
        &mut self,
        width: usize,
        height: usize,
        references: &[Option<&Picture>],
    ) -> Result<(), ConfigError> {
        if self.superres.is_some() {
            return Err(ConfigError::Resolution(
                "not with av1.superres_denom (references are upscaled)",
            ));
        }
        if (width, height) == (self.grids.width, self.grids.height) {
            return Ok(());
        }
        let (stream_width, stream_height) = self.stream_size;
        if width > stream_width || height > stream_height {
            return Err(ConfigError::Resolution(
                "a frame cannot be larger than the sequence header's maximum",
            ));
        }
        let current = (self.grids.width, self.grids.height);
        let scalable = references
            .iter()
            .enumerate()
            .filter(|(_, picture)| picture.is_some())
            .map(|(slot, _)| self.store.held(slot).map_or(current, HeldReference::size))
            .all(|reference| nc_encoder::scaled_reference_allowed(reference, (width, height)));
        if !scalable {
            return Err(ConfigError::Resolution(
                "AV1 scales a reference at most 2x down and 16x up (§7.11.3.3)",
            ));
        }
        hold_engine_pictures(&mut self.store, references, current);
        let (coded_width, coded_height) = coded_picture_size(width, height);
        let mi_cols = coded_width >> MI_LOG2;
        self.grids.width = width;
        self.grids.height = height;
        self.grids.mode_info = ModeInfoGrid::new(mi_cols, coded_height >> MI_LOG2);
        self.grids.contexts = CoeffContexts::new(mi_cols);
        self.grids.txfm = TxfmContexts::new(2 * width.div_ceil(8));
        self.grids.cdef_slots = cdef_slots(coded_width, coded_height);
        // The remembered per-filter-block CDEF choices index the old grid.
        self.grids.cdef_memory = CdefMemory::default();
        self.grids.committed_cdef_memory = CdefMemory::default();
        Ok(())
    }

    fn supports_temporal_layers(&self) -> bool {
        true
    }

    /// Spatial S1 frames carry the lower layer here; flat streams carry the
    /// last high-quality frame (`refs.second`, the engine's long-term slot).
    /// Both are a second `ref_frame_idx` entry (AV1 §5.9.2) and a per-block
    /// reference choice, so the same syntax serves both.
    fn supports_second_reference(&self) -> bool {
        true
    }

    fn supports_compound_reference(&self) -> bool {
        self.frame_reference_select()
    }

    fn select_reference(&mut self, _block: &Block, reference: ReferenceChoice) {
        self.active_ref = reference;
    }

    fn supports_spatial_layers(&self) -> bool {
        true
    }

    fn max_spatial_layers(&self) -> u8 {
        3
    }

    fn configure_spatial(&mut self, spatial: &SpatialConfig) -> Result<(), ConfigError> {
        if self.superres.is_some() {
            return Err(ConfigError::SpatialScalability(
                "spatial SVC cannot be combined with av1.superres_denom",
            ));
        }
        if self.grain.is_some() {
            return Err(ConfigError::SpatialScalability(
                "spatial SVC cannot be combined with film grain synthesis",
            ));
        }
        if !spatial
            .layer_sizes
            .windows(2)
            .all(|w| nc_encoder::scaled_reference_allowed(w[0], w[1]))
        {
            return Err(ConfigError::SpatialScalability(
                "AV1 spatial layer scale exceeds §7.11.3.3 limits",
            ));
        }
        // Layers of different sizes would need a unit grid per layer, and
        // `spatial_sequence_header` omits frame_id_numbers_present_flag.
        self.restoration.sequence = false;
        self.frame_ids = None;
        let top_id = spatial.layers.saturating_sub(1);
        let top_idx = usize::from(top_id);
        let mut parked: [Option<LayerGrids>; nc_encoder::MAX_SPATIAL_LAYERS] =
            std::array::from_fn(|_| None);
        for (idx, &(w, h)) in spatial.layer_sizes.iter().enumerate().take(top_idx) {
            parked[idx] = Some(LayerGrids::new(w, h));
        }
        self.spatial = Some(Box::new(BackendSpatial {
            config: spatial.clone(),
            parked,
            active_spatial_id: top_idx,
            current_layer: SpatialLayerFrame {
                spatial_id: top_id,
                temporal_id: 0,
                width: spatial.full_size.0,
                height: spatial.full_size.1,
                key_unit: true,
                intra_only: false,
                from_base_only: false,
                max_bitrate_bps: None,
            },
            slot_size: [None; MAX_REFERENCE_SLOTS],
            slot_layer: [None; MAX_REFERENCE_SLOTS],
        }));
        Ok(())
    }

    fn prepare_spatial_layer(&mut self, layer: SpatialLayerFrame) {
        self.switch_spatial_layer(layer);
    }

    fn commit_spatial_reference(
        &mut self,
        spatial_id: u8,
        recon: &Picture,
        size: (usize, usize),
        refresh: SlotMask,
        refresh_all: bool,
    ) {
        // Hold the normative picture only when the layer above predicts from
        // it in this unit (AV1 §7.11.3.3 scaled prediction).
        let store_for_upper = self.spatial.as_ref().is_some_and(|sp| {
            spatial_id + 1 < sp.config.layers
                && sp
                    .config
                    .inter_layer
                    .active_in_unit(sp.current_layer.key_unit)
        });
        let held = (store_for_upper && (refresh_all || !refresh.is_empty()))
            .then(|| HeldReference::new(Rc::new(recon.clone()), size.0, size.1));
        self.store.commit(refresh_all, refresh, held.as_ref());
    }

    /// Every reference names a slot (`ref_frame_idx`) and every frame its
    /// `refresh_frame_flags`, so the long-term slot needs nothing new.
    fn set_block_qp(&mut self, enabled: bool) {
        self.segments.set_enabled(enabled && self.segment_qp);
        self.delta_q.set_enabled(enabled && !self.segment_qp);
    }

    fn enable_random_decisions(&mut self, rng: nc_encoder::DebugRng) {
        self.random = Some(RandomSyntax::new(rng));
    }

    fn supports_long_term_reference(&self) -> bool {
        true
    }

    // Exact candidate ranking already produced these pixels and statistics.
    // Retaining the improving winner avoids filtering it again for initial
    // prediction and residual rejection; the one-reference frame contract
    // plus block/MV/filter checks makes reuse exact. Joint-fast GOP300 host
    // instructions fall5.00%/2.54% on bodycam/crowd; paired native CPU
    // falls4.51%/0.83%, with identical streams.
    const CACHE_EXACT_LUMA: bool = true;

    fn cache_exact_luma(
        &mut self,
        block: &Block,
        mv: Mv,
        filter: nc_dsp::Filter,
        prediction: &[u8],
        stats: nc_dsp::Variance,
    ) {
        let area = block.size() * block.size();
        let secondary_ref = self.is_secondary();
        self.scratch.luma_prediction[..area].copy_from_slice(prediction);
        self.scratch.cached_luma = Some(CachedLuma {
            block: *block,
            mv: to_av1_mv(mv),
            filter,
            secondary_ref,
            stats,
        });
    }

    const REUSE_PLANNED_LUMA_STATS: bool = true;

    fn reuse_planned_luma_stats(&mut self, block: &Block, mv: Mv, stats: nc_dsp::Variance) {
        self.scratch.planned_luma = Some((*block, to_av1_mv(mv), stats));
    }

    fn luma_filter(&self) -> Option<nc_dsp::Filter> {
        Some(nc_dsp::Filter::Av1)
    }

    fn lambda(&self) -> f32 {
        let q = (self.block_q_idx as usize).min(AC_QLOOKUP.len() - 1);
        let step = f32::from(AC_QLOOKUP[q]) / AC_Q_PER_SAMPLE_STEP;
        self.params.lambda_per_step_squared * step * step * self.lambda_scale
    }

    fn relative_quantizer(&self) -> f32 {
        self.base_q_idx as f32 / QINDEX_MAX as f32
    }

    /// The cheapest inter leaf at the current probabilities: skipped,
    /// inter, `LAST_FRAME`, `NEARESTMV`, each symbol at its cheapest
    /// context (VP9's estimate averages over contexts; for AV1 that charged
    /// rarely used, dear contexts and over-merged crowd: `J_real` +1.8%).
    /// Without it a split paid only its partition symbols, so whole-sample
    /// variance gains worth well under one bit split 64x64 blocks at low
    /// rates (`FoodMarket` 720p, 100 kbps: a median gain of 0.2–0.6 λ for 3
    /// extra leaves).
    fn planner_leaf_bits(&self) -> f32 {
        fn cheapest(costs: impl Iterator<Item = f32>) -> f32 {
            costs.fold(f32::INFINITY, f32::min)
        }
        let cdfs = &self.cdfs;
        cheapest(cdfs.skip.iter().map(|c| c.bits(1)))
            + cheapest(cdfs.intra_inter.iter().map(|c| c.bits(1)))
            + cheapest(cdfs.single_ref.iter().map(|ctx| {
                SINGLE_REF_SYMBOLS_FOR_LAST
                    .iter()
                    .map(|&p| ctx[p].bits(0))
                    .sum::<f32>()
            }))
            + cheapest(cdfs.new_mv.iter().map(|c| c.bits(1)))
            + cheapest(cdfs.zero_mv.iter().map(|c| c.bits(1)))
            + cheapest(cdfs.ref_mv.iter().map(|c| c.bits(0)))
            + if self.switchable_filters.is_some() {
                cheapest(cdfs.interp_filter.iter().map(|c| c.bits(0)))
            } else {
                0.0
            }
    }

    fn partition_bits(&self, node: &Block, split: bool) -> f32 {
        let partition = if split {
            Partition::Split
        } else {
            Partition::None
        };
        match self.partition_symbol(node, partition) {
            PartitionSymbol::Full { ctx, nsyms: _ } => {
                self.cdfs.partition[ctx].bits(partition as usize)
            }
            PartitionSymbol::Binary(cdf) => symbol_bits(&cdf, usize::from(split)),
            PartitionSymbol::Implied => 0.0,
        }
    }

    fn supports_intra_leaf_cost(&self) -> bool {
        true
    }

    fn intra_leaf_cost(&mut self, source: &nc_common::Source<'_>, block: &Block) -> Option<f32> {
        let (above, left) = self.key_mode_context(block);
        let (cfl, _) = uv_mode_alphabet(block);
        let mode_bits = self.cdfs.kf_y_mode[above][left].bits(DC_PRED)
            + self.cdfs.uv_mode[cfl][DC_PRED].bits(UV_DC_PRED);
        let cost = [PlaneIndex::Y, PlaneIndex::U, PlaneIndex::V]
            .into_iter()
            .map(|plane| self.intra_plane_cost(source, block, plane))
            .sum::<f32>();
        Some(cost + self.lambda() * mode_bits)
    }

    /// None against a held reference, which predicts scaled, not from the
    /// picture the engine tests and copies.
    fn takes_static_skips(&self) -> bool {
        self.held_reference().is_none()
    }

    /// A static skip is a block at the zero vector with no residual,
    /// whatever the candidates are; also the engine's noise skip.
    fn arm_skip(&mut self, block: &Block, _mv: Mv) -> bool {
        self.still_skipped = Some((block.x, block.y));
        true
    }

    /// With the regular filter, which an armed skip then codes
    /// (`choose_interp_filter`). Not under the syntax stress test, which
    /// draws its own filters, nor against a held reference, which predicts
    /// scaled.
    fn predict_at(
        &mut self,
        block: &Block,
        mv: Mv,
        reference: &Picture,
        planes: nc_encoder::SkipPlanes,
        recon: &mut Picture,
    ) -> bool {
        if self.random.is_some() || self.held_reference().is_some() {
            return false;
        }
        self.predict_skip_planes(block, mv, reference, planes, recon);
        true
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
        self.last_block_skipped()
    }

    /// `NEARESTMV` (`final_cost.rs`): the winner walk keeps it, and the
    /// final decision stage sets it against the ranking's winner.
    fn skip_vector(&mut self, block: &Block, _after_run: usize) -> Option<Mv> {
        Some(self.nearest_vector(block))
    }

    fn final_intra_screen(
        &mut self,
        source: &nc_common::Source<'_>,
        recon: &Picture,
        block: &Block,
    ) -> Option<(f32, f32)> {
        self.prices_final_candidates()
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

    /// Random decisions bypass the pricing; a held reference predicts
    /// scaled, not from the picture the stage is given.
    fn prices_final_candidates(&self) -> bool {
        self.random.is_none() && self.held_reference().is_none()
    }

    fn kept_leaf(&self, block: &Block) -> nc_encoder::KeptLeaf {
        self.kept_leaf
            .filter(|kept| kept.at == (block.x, block.y))
            .map_or_else(nc_encoder::KeptLeaf::default, |kept| kept.leaf)
    }

    /// The AC dead zones at the planned step (`Quantizers::zero_limits`).
    fn dead_zones(&self) -> Option<[f32; 2]> {
        Some([PlaneIndex::Y, PlaneIndex::U].map(|plane| self.zero_limits(plane).ac))
    }

    fn mv_candidates(&mut self, block: &Block, out: &mut Vec<Mv>) {
        let stack = self.stack_for(block);
        // NEARESTMV denotes list position 0 and NEARMV positions 1..=3 (SVT's
        // light-PD1 `near_count`; AV1 allows three through `drl_mode`). Where
        // the list is shorter they are the global vector, zero, which the
        // engine adds itself. Offering positions 2 and 3 as well as 1:
        // quick clips, 10 s IP, PSNR-YUV BD vs svtav1-m12 (fast check)
        // +35.5% → +35.0% (bodycam −1.6, dashcam −1.3 points).
        let near_count = (self.params.near_count as usize).min(MAX_NEAR_INDEX);
        for &mv in &stack.mvs[..stack.count.min(1 + near_count)] {
            out.push(to_engine_mv(mv));
        }
    }

    fn mode_bits(&self, block: &Block, mode: &PredictionMode) -> f32 {
        match *mode {
            PredictionMode::IntraDc => {
                let (above, left) = self.neighbours(block);
                let intra_inter = intra_inter_context(above, left);
                let cdfs = &self.cdfs;
                let filter_flag = if self.codes_filter_intra(block, IntraMode::Dc) {
                    cdfs.filter_intra
                        [filter_intra_size_context(block.log2_width, block.log2_height)]
                    .bits(0)
                } else {
                    0.0
                };
                cdfs.intra_inter[intra_inter].bits(0)
                    + cdfs.y_mode[size_group(block)].bits(DC_PRED)
                    + cdfs.uv_mode[uv_mode_alphabet(block).0][DC_PRED].bits(UV_DC_PRED)
                    + filter_flag
            }
            PredictionMode::Inter(mv) => {
                // A vector outside AV1's range has no code: a far vector
                // (a second-reference seed at `VECTOR_REACH`, a neighbour's
                // in the list) refined a step further out reaches it.
                let Some(mv) = valid_av1_mv(mv) else {
                    return f32::INFINITY;
                };
                let secondary_ref = self.is_secondary();
                // Mode decision prices every candidate vector of the block
                // [`Self::stack_for`] cached: read the cache in place (a
                // copy of it cost more than the pricing).
                if let Some(c) = self
                    .current
                    .as_ref()
                    .filter(|c| c.block == *block && c.secondary_ref == secondary_ref)
                {
                    return match inter_mode_for(&c.stack, mv) {
                        InterMode::Nearest => c.nearest_total,
                        InterMode::Global => c.global_total,
                        InterMode::Near(index) => c.near_total[index - 1],
                        InterMode::New(index) => {
                            let pred = c.stack.vector(index);
                            if !mvcoding::codable(mv, pred) {
                                return f32::INFINITY;
                            }
                            debug_assert_eq!(index, 0);
                            c.inter_base_bits + (c.new0_mode_bits + self.cdfs.mv.bits(mv, pred))
                        }
                    };
                }
                let (above, left) = self.neighbours(block);
                let base_bits = self.cdfs.intra_inter[intra_inter_context(above, left)].bits(1)
                    + self.single_ref_bits(above, left, secondary_ref);
                let stack = self.single_ref_stack(block, secondary_ref);
                base_bits + inter_mode_bits(&self.cdfs, &stack, mv)
            }
        }
    }

    fn compound_mode_bits(&mut self, block: &Block, primary_mv: Mv, secondary_mv: Mv) -> f32 {
        let (above, left) = self.neighbours(block);
        let stack =
            find_compound_mv_stack(&self.grids.mode_info, block.x, block.y, block.log2_size());
        let (Some(primary), Some(secondary)) =
            (valid_av1_mv(primary_mv), valid_av1_mv(secondary_mv))
        else {
            return f32::INFINITY;
        };
        let mvs = [primary, secondary];
        self.cdfs.intra_inter[intra_inter_context(above, left)].bits(1)
            + comp_ref_bits(&self.cdfs, above, left)
            + compound_inter_mode_bits(&self.cdfs, &stack, mvs)
    }

    fn set_frame_context(&mut self, context: &nc_encoder::FrameContext) {
        // Exhaustive (no `..`): a new field fails to compile until every
        // backend takes it or states why not (codec-hook-inventory-2026-12-04.md).
        let nc_encoder::FrameContext {
            psy_rd,
            filter_effort,
            first_key_refine,
            noise_sigma,
            refresh,
            chroma_error_ratio,
        } = context;
        self.psy_rd = *psy_rd;
        self.filter_effort = *filter_effort;
        self.first_key_refine = *first_key_refine;
        self.noise_sigma = *noise_sigma;
        self.refresh.clone_from(refresh);
        self.chroma_error_ratio = *chroma_error_ratio;
    }

    fn set_frame_params(&mut self, params: &nc_encoder::ParamOverrides) {
        self.gates = GateParams::from_overrides(params);
        let params = Av1Params::from_overrides(params);
        // Everything `begin_frame` does not re-derive from `self.params`.
        self.shave_min_zero_run = params.shave_min_zero_run.round() as usize;
        self.chroma_skip_sad_num = params.chroma_skip_sad_num.round() as u32;
        self.params = params;
    }

    fn set_light_params(&mut self, params: Option<&nc_encoder::ParamOverrides>) {
        debug_assert!(
            self.alternate.is_none_or(|a| !a.light_in_use),
            "set between frames, regular settings in use"
        );
        self.alternate = params.map(|overrides| {
            let mut light = Av1Params::from_overrides(overrides);
            // The frame's `TxMode` follows the regular setting: a light
            // superblock may drop the transform-split search, never add it
            // to a frame whose transform sizes are not signalled.
            light.inter_tx_split = light.inter_tx_split.min(self.params.inter_tx_split);
            Alternate {
                settings: BlockSettings {
                    params: light,
                    trellis: TrellisSettings::from_params(&QuantParams::from_overrides(overrides)),
                    gates: GateParams::from_overrides(overrides),
                },
                light_in_use: false,
            }
        });
    }

    /// A metadata OBU of a private type after the first key frame's
    /// sequence header (`obu::encoder_info_metadata`).
    fn set_encoder_info(&mut self, payload: Option<Vec<u8>>) {
        self.encoder_info = payload.map(|payload| encoder_info_metadata(&payload));
    }

    /// The single-layer sequence header's levels cover `rate`'s peak from
    /// the next key frame on (spatial layers take theirs per layer).
    fn set_stream_rate(&mut self, rate: Option<nc_encoder::StreamRate>) {
        self.max_bitrate_bps = rate.map(|rate| rate.peak_bps);
    }

    /// The cells of the mode-info grid coded with `skip` (AV1 §5.11.11:
    /// no residual in any plane).
    fn coded_skip_share(&self) -> f32 {
        self.grids.mode_info.skip_share()
    }

    fn use_light_params(&mut self, light: bool) {
        let Some(other) = self.alternate.as_mut().filter(|a| a.light_in_use != light) else {
            return;
        };
        std::mem::swap(&mut self.params, &mut other.settings.params);
        std::mem::swap(&mut self.trellis, &mut other.settings.trellis);
        std::mem::swap(&mut self.gates, &mut other.settings.gates);
        other.light_in_use = light;
        // What `begin_frame` and `set_frame_params` derive from them.
        self.shave_min_zero_run = self.params.shave_min_zero_run.round() as usize;
        self.chroma_skip_sad_num = self.params.chroma_skip_sad_num.round() as u32;
    }

    fn rate_model(&self) -> nc_encoder::RateModel {
        super::RATE_MODEL
    }

    fn rate_control_quantizer_step(&self, quantizer: u32) -> f64 {
        f64::from(AC_QLOOKUP[(quantizer as usize).min(255)])
    }

    fn set_rate_control_enabled(&mut self, enabled: bool) {
        self.quantizer_mode = if enabled {
            QuantizerMode::RateControlled
        } else {
            QuantizerMode::Fixed
        };
    }

    fn begin_frame(&mut self, plan: &FramePlan) {
        self.cdef_outcome.begin_picture();
        self.lambda_scale = plan.lambda_scale;
        self.active_ref = ReferenceChoice::Primary;
        // The engine uses one immutable reference throughout this frame.
        self.scratch.cached_luma = None;
        self.scratch.planned_luma = None;
        self.scratch.key_tx_ranking = None;
        self.still_skipped = None;
        self.kept_leaf = None;
        self.last_coded = None;
        // Key frames start from the default CDFs; inter frames from those
        // `LAST_FRAME` saved (`load_cdfs`, AV1 §5.9.2). No block information
        // crosses frames (no temporal vectors).
        let previous_was_key = self.grids.committed_kind == FrameKind::Key;
        self.grids
            .cdef_memory
            .clone_from(&self.grids.committed_cdef_memory);
        self.begin_frame_kind(plan.frame_type);
        self.base_q_idx = plan.quantizer;
        let fixed_key = self.kind == FrameKind::Key && self.quantizer_mode == QuantizerMode::Fixed;
        self.frame_q_idx = self.frame_qindex(fixed_key);
        self.references = plan.references;
        // Either reference may be held: after a size switch the primary is
        // the new size while the second reference (`LAST2_FRAME`, the
        // long-term slot) can still be a picture coded before it, which
        // blocks must predict scaled from (§7.11.3.3), not from the
        // engine's resampled proxy.
        let held = |slot: usize| self.store.held(slot).is_some();
        self.reference_held = self.kind == FrameKind::Inter
            && (held(self.references.reference.slot)
                || self
                    .references
                    .secondary
                    .is_some_and(|link| held(link.slot)));
        self.set_rounding();

        self.frame_chroma_delta_q = self.chroma_policy.map_or(0, |policy| {
            policy_chroma_delta(
                policy.after_error_ratio(self.chroma_error_ratio),
                self.frame_q_idx,
            )
        });
        self.choose_frame_syntax();
        self.frame_qm = frame_qm_levels(self.frame_q_idx, &self.params);
        self.set_block_qindex(self.frame_q_idx);
        self.delta_q.start_frame(self.frame_q_idx, plan.block_qp);
        let size = (self.grids.width, self.grids.height);
        self.segments
            .start_frame(self.frame_q_idx, plan.block_qp, size);
        self.loop_filter = self.frame_loop_filter();
        self.tx_mode = self.frame_tx_mode();
        self.grids.txfm.start_frame();
        if self.kind == FrameKind::Key || self.past_independent() {
            // `init_coeff_cdfs()` / `init_non_coeff_cdfs()` (§5.9.2).
            *self.cdfs = CdfContext::new(
                coeff_cdf_q_ctx(self.frame_q_idx),
                nc_dsp::Av1DenseLevels::for_dsp(&self.dsp),
            );
        } else {
            // `load_cdfs(ref_frame_idx[primary_ref_frame])` (§5.9.2): the
            // context chain's slot, else the primary reference's.
            let slot = plan
                .references
                .context
                .load
                .map_or(plan.references.reference.slot, |link| link.slot);
            let saved = self.slot_cdfs[slot]
                .as_deref()
                .expect("inter frames follow a key frame");
            self.cdfs.as_mut().clone_from(saved);
        }
        self.cdef_frame = self.cdef_frame_choice(plan.index, previous_was_key);
        self.grids.cdef_slots.fill(None);
        self.restoration.frame = self.restoration_frame(plan);
        self.restoration.spans.clear();
        self.restoration.chosen = None;
        let deferred = self.cdef_frame.per_superblock || self.restoration.frame;
        self.writer.restart(deferred, self.adapts_cdfs());
        self.grids
            .cdef_map
            .start_frame(self.grids.mode_info.mi_cols, self.grids.mode_info.mi_rows);
        self.current = None;
        for above in &mut self.grids.contexts.above {
            above.fill(0);
        }
    }

    fn begin_superblock(&mut self, x: usize, y: usize) {
        self.delta_q.start_superblock();
        // No information crosses frames: the superblock's mode info starts
        // reset (`ModeInfoGrid::clear_rect`). Blocks read only cells of
        // superblocks begun before them.
        let (mi_col, mi_row) = (x >> MI_LOG2, y >> MI_LOG2);
        let side = 1 << (SUPERBLOCK_LOG2 as usize - MI_LOG2);
        self.grids
            .mode_info
            .clear_rect(mi_row..mi_row + side, mi_col..mi_col + side);
        // Restoration units precede the partition (AV1 §5.11.57) but are
        // chosen after CDEF: keep their place.
        if self.restoration.frame {
            let slot = self.writer.reserve_span();
            self.restoration.spans.push((slot, (x, y)));
        }
        if x == 0 {
            // AV1 §5.11.2: left contexts are cleared at the start of every
            // superblock row of the tile.
            for left in &mut self.grids.contexts.left {
                left.fill(0);
            }
            self.grids.txfm.start_sb_row();
        }
    }

    fn write_partition(&mut self, node: &Block, split: bool) {
        self.write_partition_symbol(
            node,
            if split {
                Partition::Split
            } else {
                Partition::None
            },
        );
    }

    fn encode_block(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &nc_common::Source<'_>,
        reference: Option<&Picture>,
        recon: &mut Picture,
    ) {
        self.active_ref = decision.reference;
        self.leaf_choices.begin_block();
        let block_q_idx = self.block_qindex(decision.qp_offset);
        self.use_block_qindex(block_q_idx);
        let (inter, intra_mode) =
            self.choose_block_prediction(block, decision, source, reference, recon);
        let inter = inter.map(|(mv, reference)| {
            let filter = self.choose_interp_filter(block, reference, mv, source);
            (mv, reference, filter)
        });
        let warped = inter.and_then(|(mv, reference, filter)| {
            let model = self.choose_local_warp(block, source, (reference, mv, filter), recon)?;
            Some(WarpedPrediction {
                reference,
                mv,
                model,
            })
        });
        if warped.is_some() {
            // Levels and splits cached for this block were priced on its
            // translational prediction.
            self.scratch.cached_intra = None;
            self.scratch.tree_trial = None;
        }
        let coded = match (inter, &warped) {
            (None, _) => {
                self.scratch.luma_tx_type = self.key_luma_tx_type(block, intra_mode, source, recon);
                CodedPrediction::Intra(intra_mode)
            }
            (Some(_), Some(warped)) => CodedPrediction::Warped(warped),
            (Some((mv, reference, filter)), None) => CodedPrediction::Single {
                reference,
                mv,
                filter,
            },
        };
        self.code_block(block, block_q_idx, &coded, source, recon);
        self.scratch.luma_tx_type = Av1TxType::DctDct;
        self.leaf_choices.end_block();
    }

    fn encode_compound_block(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &nc_common::Source<'_>,
        primary_ref: &Picture,
        secondary_ref: &Picture,
        recon: &mut Picture,
    ) {
        self.active_ref = decision.reference;
        self.leaf_choices.begin_block();
        let block_q_idx = self.block_qindex(decision.qp_offset);
        self.use_block_qindex(block_q_idx);
        let (PredictionMode::Inter(primary_mv), ReferenceChoice::Compound { secondary_mv }) =
            (decision.mode, decision.reference)
        else {
            unreachable!("compound blocks carry an inter decision and a compound reference");
        };
        let compound = CompoundPrediction {
            primary: primary_ref,
            secondary: secondary_ref,
            mvs: [to_av1_mv(primary_mv), to_av1_mv(secondary_mv)],
        };
        let coded = CodedPrediction::Compound(&compound);
        self.code_block(block, block_q_idx, &coded, source, recon);
        self.leaf_choices.end_block();
    }

    // Intra prediction reads only the unfiltered line above a superblock
    // row (§7.11.2): one row of lag keeps it so, with no line buffer.
    // Filtering row `r` deblocks it, then runs CDEF on row `r - 1`, whose
    // rows below are now deblocked (`loop_filters.rs`).
    fn row_filter(&self) -> Option<RowFilter> {
        Some(RowFilter {
            lag: 1,
            reach_above: self.filter_reach_above(),
        })
    }

    /// Always called to filter: whether an unread picture's filters need
    /// samples is known only once its CDEF choice is made
    /// (`Av1Backend::frame_filter_work`).
    fn set_picture_use(&mut self, picture: nc_encoder::PictureUse) -> FilterWork {
        self.picture_use = picture;
        FilterWork::Samples
    }

    fn reads_chroma_error_ratio(&self) -> bool {
        self.chroma_policy
            .is_some_and(|policy| policy.reads_error_ratio())
    }

    fn filter_superblock_row(
        &mut self,
        source: &mut nc_common::SourceFetch<'_>,
        recon: &mut Picture,
        row: usize,
    ) {
        let band = row << SUPERBLOCK_LOG2..((row + 1) << SUPERBLOCK_LOG2).min(recon.height());
        let last = band.end == recon.height();
        if row == 0 {
            // Before the row is deblocked: in-row CDEF chooses from the
            // source and earlier frames, never from this picture's samples
            // (`band_cdef`), and its choice says whether an unseen picture
            // needs any filtering.
            self.cdef_pass = None;
            if self.cdef_in_rows() {
                let planes = self.cdef_planes();
                self.cdef_pass = self.band_cdef(source, recon, planes);
            }
            self.filter_work = self.frame_filter_work();
        }
        if self.filter_work == FilterWork::SignalledOnly {
            if last {
                self.finish_filters(source, recon);
            }
            return;
        }
        loopfilter::apply(
            &self.dsp,
            recon,
            &self.grids.mode_info,
            (self.loop_filter, self.deblocked_planes()),
            (self.grids.width, self.grids.height),
            band,
            &mut self.filter_scratch,
        );
        if let Some(pass) = self.cdef_pass.as_mut() {
            let map = &self.grids.cdef_map;
            // The row above, and the last row itself once nothing follows.
            let bands = row.checked_sub(1).into_iter().chain(last.then_some(row));
            for band in bands {
                pass.filter_band(
                    &self.dsp,
                    (&mut *source, recon),
                    map,
                    band,
                    &mut self.cdef_scratch,
                );
            }
        }
        if last {
            self.finish_filters(source, recon);
        }
    }

    fn end_frame(&mut self) -> Vec<u8> {
        let refs = self.references;
        let intra_refresh = if self
            .spatial
            .as_ref()
            .is_some_and(|sp| sp.current_layer.intra_only)
        {
            IntraRefresh::SelectedSlots
        } else {
            IntraRefresh::AllSlots
        };
        let tile = self.writer.finish_frame();
        let mut frame = BitWriter::new();
        FrameHeader {
            kind: self.kind,
            intra_refresh,
            width: self.grids.width,
            height: self.grids.height,
            base_q_idx: self.frame_q_idx,
            chroma_delta_q: self.chroma_delta_q(),
            qm: self.frame_qm,
            delta_q_present: self.delta_q.present(),
            delta_q_res: self.delta_q.res(),
            segmentation: self.segments.header(),
            loop_filter: self.loop_filter,
            tx_mode_select: self.tx_mode == TxMode::Select,
            disable_cdf_update: !self.adapts_cdfs(),
            past_independent: self.past_independent(),
            warped_motion: self.local_warp.sequence.then_some(self.local_warp.frame),
            reference_select: self.frame_reference_select(),
            filter_switchable: self.switchable_filters.is_some(),
            cdef: self.cdef,
            restoration: self.restoration.sequence.then(|| {
                self.restoration
                    .chosen
                    .as_ref()
                    .map(FrameRestoration::params)
                    .unwrap_or_default()
            }),
            references: SlotUse {
                reference: refs.reference.slot as u8,
                secondary: refs.secondary.map(|s| s.slot as u8),
                // The context chain's save slot is refreshed too: §7.20
                // stores the CDFs with the frame (`coded_refresh`).
                refresh: refs.coded_refresh().0,
                context: refs.context.load.map(|link| link.slot as u8),
            },
            film_grain: self.grain.as_ref().map(GrainState::syntax),
            superres_denom: self.superres.as_ref().map(Superres::denom),
            size: self.frame_size_syntax(),
            frame_id: self.frame_ids.as_ref().map(|ids| {
                ids.syntax(
                    self.kind,
                    refs.reference.slot,
                    refs.secondary.map(|s| s.slot),
                    refs.context.load.map(|link| link.slot),
                )
            }),
        }
        .write(&mut frame);
        // tile_group_obu() with one tile: no tile_start_and_end_present_flag,
        // and the last tile carries no size field (AV1 §5.11.1).
        frame.put_bytes(&tile);
        let frame_bytes = frame.into_bytes();
        if self.spatial.is_some() {
            return self.write_spatial_unit(&frame_bytes);
        }

        let mut unit = Vec::with_capacity(tile.len() + 64);
        write_obu(&mut unit, ObuType::TemporalDelimiter, None, &[]);
        if self.kind == FrameKind::Key {
            write_obu(
                &mut unit,
                ObuType::SequenceHeader,
                None,
                &sequence_header(
                    self.stream_size,
                    self.temporal_layers,
                    self.signal,
                    self.frame_rate,
                    SequenceTools {
                        filter_intra: self.filter_intra_enabled(),
                        film_grain: self.grain.is_some(),
                        superres: self.superres.is_some(),
                        restoration: if self.restoration.sequence {
                            RestorationTool::Enabled
                        } else {
                            RestorationTool::Disabled
                        },
                        frame_ids: self.frame_ids.as_ref().map(FrameIds::lengths),
                        warped_motion: self.local_warp.sequence,
                    },
                    LevelBasis {
                        fixed_base_q_idx: (self.quantizer_mode == QuantizerMode::Fixed)
                            .then_some(self.base_q_idx),
                        random_decisions: self.random.is_some(),
                        max_bitrate_bps: self.max_bitrate_bps,
                    },
                ),
            );
            self.write_encoder_info(&mut unit);
        }
        let temporal_id = (self.temporal_layers > 1).then_some(refs.position.layer);
        write_obu(&mut unit, ObuType::Frame, temporal_id, &frame_bytes);
        unit
    }

    fn commit_frame(&mut self) {
        self.cdef_outcome.commit();
        // A key unit carried the message (`write_encoder_info`): a re-coded
        // key writes it again, only a committed one counts.
        if self.kind == FrameKind::Key {
            self.encoder_info = None;
        }
        let intra_only = self
            .spatial
            .as_ref()
            .is_some_and(|sp| sp.current_layer.intra_only);
        let refresh_all = self.kind == FrameKind::Key && !intra_only;
        // The refreshed slots now hold this frame's final CDFs (AV1 §7.20);
        // key frames refresh every slot, whereas intra-only frames refresh
        // only their explicit mask.
        // A frame nothing refreshes from (an unreferenced upper-layer frame)
        // saves none: the copy of the 35 KiB set was made and dropped (0.18 %
        // of AV1 veryfast's P-frame instructions with its three layers, x86
        // callgrind 2026-11-25; streams identical).
        let refreshed = self.references.coded_refresh();
        if refresh_all || !refreshed.is_empty() {
            let saved = Rc::new(self.cdfs.saved());
            for (slot, cdfs) in self.slot_cdfs.iter_mut().enumerate() {
                if refresh_all || refreshed.contains(slot) {
                    *cdfs = Some(Rc::clone(&saved));
                }
            }
        }
        std::mem::swap(
            &mut self.grids.cdef_memory,
            &mut self.grids.committed_cdef_memory,
        );
        if let Some(sp) = &mut self.spatial {
            let size = (self.grids.width, self.grids.height);
            let layer_id = sp.current_layer.spatial_id;
            for slot in 0..MAX_REFERENCE_SLOTS {
                if refresh_all || self.references.refresh.contains(slot) {
                    sp.slot_size[slot] = Some((size, size));
                    sp.slot_layer[slot] = Some(layer_id);
                }
            }
            self.grids.committed_kind = self.kind;
            return;
        }
        if let Some(grain) = &mut self.grain {
            let (key, refresh) = (self.kind == FrameKind::Key, refreshed);
            grain.commit(|slot| key || refresh.contains(slot));
        }
        let upscaled = self.superres.as_mut().map(Superres::commit);
        self.store
            .commit(self.kind == FrameKind::Key, refreshed, upscaled.as_ref());
        if let Some(ids) = &mut self.frame_ids {
            ids.commit(self.kind == FrameKind::Key, refreshed);
        }
        self.grids.committed_kind = self.kind;
    }
}
