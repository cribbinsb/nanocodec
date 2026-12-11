//! The [`CodecBackend`] implementation of [`Vp9Backend`]: the engine's entry points
//! (configuration, spatial layers, frame and block calls, node trials, row
//! filtering, frame end), each delegating to the coding modules beside this one.

use super::inter::{cheapest_inter_mode, to_vp9_mv};
use super::intra::RankedLuma;
use super::mode_info::ModeCosts;
use super::references::{BackendSpatial, BlockRefs, HeldReference, LayerGrids, ReferenceStore};
use super::residual::Vp9Trellis;
use super::residual_skip::{QUAD_SADS, ResidualDrop, TrialPlanes};
use super::{
    AC_Q_PER_SAMPLE_STEP, ArmedSkip, BLOCK_QP_LOG2, ContextUse, DEFAULT_PARAMS,
    KEY_STEP_SCALE_DENOMINATOR, LeafPrediction, MAX_BLOCK_AREA, MAX_BLOCK_SAMPLES, MAX_TX_AREA,
    MAX_TX_BLOCKS, MV_PER_ENGINE_MV, QINDEX_MAX, QuantizerMode, Scratch,
    THREE_LAYER_S0_MIN_SEGMENT_OFFSET, VISIBLE_MULTIPLE, Vp9Backend, Vp9LeafChoices, coded_size,
    final_cost, node_trial, scaled_qindex,
};
use crate::backend::Vp9Params;
use crate::bool_coder::BitSink;
use crate::coeff::{Model, PlaneType};
use crate::header::{ALL_SLOTS, ColourSpace, FrameHeader, MAX_DIMENSION};
use crate::probs::{CoefUpdates, Counts, FrameContext};
use crate::recorder::TileRecorder;
use crate::segmentation::{SegmentFeatures, SegmentMap, Segmentation};
use crate::stress::RandomSyntax;
use crate::tables::AC_QUANT;
use crate::transform::{Rounding, TxSize};
use crate::types::{
    InterMode, IntraMode, MI_LOG2, MI_PER_SUPERBLOCK, MI_SIZE, MIN_BLOCK_LOG2, ModeInfo,
    ModeInfoGrid, SUPERBLOCK_LOG2, max_tx_size, size_group, uv_tx_size,
};
use crate::{
    coeff, contexts, inter_pred, loopfilter, recon, recorder, segmentation, tables, transform, tree,
};
use nc_common::{Picture, PlaneIndex, Source};
use nc_encoder::Mv as EngineMv;
use nc_encoder::segment_quantizers::SegmentQuantizers;
use nc_encoder::spatial::layer_slot_offset;
use nc_encoder::{
    Block, BlockDecision, Codec, CodecBackend, ConfigError, EncoderConfig, FilterEffort,
    FilterWork, FramePlan, FrameType, MAX_REFERENCE_SLOTS, MAX_SPATIAL_LAYERS, PredictionMode,
    QuantParams, ReferenceChoice, RowFilter, SlotMask, SpatialConfig, SpatialLayerFrame,
};
use std::rc::Rc;

impl CodecBackend for Vp9Backend {
    const CONTEXT_CHAIN: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "no entropy-context chain: a base-layer frame after a dropped one must be error resilient, which resets every context (VP9 error_resilient_mode, setup_past_independence), so a chain cannot survive a lost upper-layer frame",
    );
    type LeafChoices = Vp9LeafChoices;

    const COMPOUND: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "not implemented: compound prediction (VP9 §6.4.17 reference_select); codec-hook-inventory-2026-12-04.md tool families",
    );
    const PRIMARY_PAIR: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "compound prediction pairs the fixed reference with a variable one, never itself (VP9 §6.4.17)",
    );
    /// Not implemented: the lookup from the codec's own block record is on
    /// `work/fastpath-5` (8e2afde68), off because the refined evidence costs more
    /// than it saves at the large-block codecs' fast rungs (`frame_cost`,
    /// 2026-12-05); the early skip test decides here.
    const CODED_COPIES: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "not implemented: the coded-copy lookup (work/fastpath-5); the early skip test decides",
    );
    const RECTANGULAR_LEAVES: nc_encoder::Support = nc_encoder::Support::Unsupported(
        "not implemented: PARTITION_HORZ and PARTITION_VERT leaves (VP9 §6.4.3); codec-hook-inventory-2026-12-04.md tool families",
    );

    // Answers that are this codec's syntax facts (no trait defaults:
    // codec-hook-inventory-2026-12-04.md).
    /// The high-quality frame's slot is one more `ref_frame_idx` target
    /// (`GOLDEN_FRAME`) and `refresh_frame_flags` bit beside the layer
    /// pattern's slots (§6.2). VP9 carries no layer id: a frame's layer is
    /// what its refresh mask says (`extract.rs` `access_unit_layer`), and
    /// the engine refreshes the slot only on base-layer and flat mini-GOP
    /// frames, so a receiver that drops the higher layers holds the same
    /// frame there and no frame references a higher layer.
    const SECOND_REFERENCE_WITH_LAYERS: bool = true;
    /// VP9 slots name a reference of any age (§6.2 `ref_frame_idx`); the
    /// engine's refresh age is kept.
    const SECOND_REFERENCE_REACH: u64 = nc_encoder::POC_SECOND_REFERENCE_REACH;
    /// Intra refresh is not provided (`INTRA_REFRESH` false), so the reach is not read.
    fn loop_filter_reach(&self) -> usize {
        nc_encoder::DEFAULT_LOOP_FILTER_REACH
    }
    /// No state crosses a resolution change: the new key frame resets every slot (VP9 §8.4.2).
    fn continue_from(&mut self, _previous: &Self) {}
    /// Coding a superblock reads only the neighbours intra prediction reads.
    fn source_reach(&self) -> nc_encoder::SourceReach {
        nc_encoder::SourceReach::DEFAULT
    }
    /// Every leaf size up to the superblock has a transform.
    fn max_leaf_log2(&self) -> u8 {
        self.superblock_log2()
    }
    /// A 64x64 leaf codes 32x32 transforms, which code every frequency (VP9 §6.4.21).
    fn full_spectrum_log2(&self) -> u8 {
        self.superblock_log2()
    }
    /// Intra inside an inter-frame leaf takes one direction per leaf.
    fn intra_estimate_log2(&self) -> u8 {
        nc_encoder::WHOLE_LEAF_INTRA_ESTIMATE_LOG2
    }
    /// Two predicted vectors (NEARESTMV, NEARMV; VP9 §6.4.19): no further seeds.
    fn mv_seeds(&mut self, _block: &nc_encoder::Block, _out: &mut Vec<nc_encoder::Mv>) {}

    fn coded_leaf_choices(&self) -> Option<Vp9LeafChoices> {
        self.coded_choices
    }

    fn replay_leaf_choices(&mut self, choices: Vp9LeafChoices) {
        self.replay_choices = Some(choices);
    }

    /// `begin_frame` continues from committed state only (probability
    /// context, segment map and features, previous grid, last key);
    /// `commit_frame` adapts and advances it. The exception is a key or
    /// error-resilient frame, whose `begin_frame` resets the probability
    /// context and the segment map as its decoder does
    /// (`setup_past_independence`, VP9 §7.2): the same frame begun again
    /// (a recode) resets them again, so recoding stays exact.
    /// A vector component lies strictly within ±2048 samples (libvpx
    /// `is_mv_valid`: `MV_LOW` < component < `MV_UPP`, 14 bits of eighths; a
    /// decoder marks the frame corrupt otherwise).
    const VECTOR_REACH: usize = 2047;

    const RECODE: bool = true;

    // No intra refresh: backward-adapted frame contexts (VP9 §8.4.2) and
    // `use_prev_frame_mvs` carry a lost frame's state into every later
    // frame until a key, so a sweep cannot repair the picture (measured: a
    // dropped frame leaves vpxdec refusing every later frame and FFmpeg at
    // 12-15 dB for the rest of the stream).
    const INTRA_REFRESH: bool = false;

    /// Not read: no intra refresh (`INTRA_REFRESH` false).
    fn intra_refresh_can_start(&self) -> bool {
        true
    }

    // Scaling λ alone reaches low targets here: crowd_mot20_06 CBR 150 kbps,
    // 150 f, headroom 2 octaves: 309 -> 159 kbps.
    const SUPPORTS_LAMBDA_HEADROOM: bool = true;

    const NODE_TRIALS: nc_encoder::Support = nc_encoder::Support::Provided;

    const PARAM_SPECS: &'static [&'static [nc_encoder::ParamSpec]] = &[Vp9Params::SPECS];

    /// Every `vp9.*` parameter is read per frame (`set_frame_params`): each
    /// is a block decision or a choice the frame header carries (§6.2), so a
    /// non-base frame (`nonbase.vp9.*`, `frame_role.rs`) may take its own.
    const FRAME_PARAMS: &'static [&'static str] = &[
        "vp9.lambda_per_step_squared",
        "vp9.keyframe_step_permille",
        "vp9.chroma_delta_q",
        "vp9.chroma_delta_gap_slope",
        "vp9.chroma_delta_gap_pivot",
        "vp9.filter_level_scale",
        "vp9.interp_filter",
        "vp9.exact_ranking",
        "vp9.intra_mode_estimate",
        "vp9.intra_mode_search",
        "vp9.intra_rd_candidates",
        "vp9.intra_rd_trellis",
        "vp9.inter_rounding_divisor",
        "vp9.chroma_rounding",
        "vp9.coef_updates",
        "vp9.intra_tx_depth",
        "vp9.inter_tx_depth",
        "vp9.inter_tx_split_spread",
        "vp9.shave_gap",
        "vp9.partial_forward",
        "vp9.pre_transform_zero_scale",
        "vp9.inter_max_tx_log2",
        "vp9.pre_tx_skip_energy",
        "vp9.inter_intra_dc_only",
        "vp9.inter_intra_tx_depth",
        "vp9.nonrd_skip_scale",
        "vp9.nonrd_block_test",
        "vp9.residual_bits_per_level",
        "vp9.filter_search_rt",
        "vp9.tx_search_min_levels",
        "vp9.leaf_cost_transform_domain",
        "vp9.residual_rd",
        "vp9.chroma_sse_weight",
    ];

    const SUPPORTS_BLOCK_QP: bool = true;

    const BLOCK_QP_LOG2: u8 = BLOCK_QP_LOG2;

    const BLOCK_QP_OFFSETS: usize = segmentation::MAX_SEGMENTS - 1;

    const DEFAULT_PARAMS: &'static [(&'static str, f32)] = DEFAULT_PARAMS;

    // The fixed-QP profile (`--qp`): every high-quality frame of the unified
    // plan carries the second reference (no cadence-strength gate), with the
    // full mode decision against it, a static reference pattern as the
    // standards' test conditions use. Fixed QP, matched QP (nceval.fixedqp,
    // 16 pool clips): draw fixedqp-2026-11-15 J -1.5% [-2.4, -0.7], draw
    // fixedqp-2026-11-15-second -1.4% [-2.6, -0.3]; each half alone -0.2 to
    // -1.0%. docs/analysis/fixed-qp-gap-2026-11-14.md "fixed-QP profile".
    // The other VP9 presets pin the plan off, so the profile is inert there.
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
        ("rate.cadence_base_boost", 4.8),
        ("rate.cadence_startup_period", 0.0),
    ];

    #[allow(
        clippy::too_many_lines,
        reason = "the constructor lists every field of the backend"
    )]
    fn new(config: &EncoderConfig) -> Result<Self, ConfigError> {
        if config.codec != Codec::Vp9 {
            return Err(ConfigError::Unsupported("VP9 backend requires VP9 codec"));
        }
        let colour = ColourSpace::of(config.signal.colour).ok_or(ConfigError::Unsupported(
            "VP9 signals only the BT.601 and BT.709 colour matrices",
        ))?;
        if config.width == 0
            || config.height == 0
            || config.width > MAX_DIMENSION
            || config.height > MAX_DIMENSION
        {
            return Err(ConfigError::Dimensions {
                width: config.width,
                height: config.height,
                multiple: VISIBLE_MULTIPLE,
            });
        }
        if config.quantizer > QINDEX_MAX {
            return Err(ConfigError::Quantizer {
                value: config.quantizer,
                min: 0,
                max: QINDEX_MAX,
            });
        }
        if !(MIN_BLOCK_LOG2..=SUPERBLOCK_LOG2).contains(&config.block_log2) {
            return Err(ConfigError::BlockSize(config.block_log2));
        }
        let qindex = config.quantizer as u8;
        Ok(Self {
            lambda_scale: 1.0,
            grids: LayerGrids::new(config.width, config.height),
            store: ReferenceStore::default(),
            spatial: None,
            active_ref: ReferenceChoice::Primary,
            params: Vp9Params::from_overrides(&config.params),
            gates: nc_encoder::GateParams::from_overrides(&config.params),
            block_qp_enabled: false,
            block_qp: None,
            coding_q_idx: qindex,
            quantizer_mode: QuantizerMode::Fixed,
            key_qindex_offset: config.key_qp_offset,
            segment_state: SegmentFeatures::default(),
            header: FrameHeader {
                key: true,
                error_resilient: false,
                context_index: 0,
                refresh_context: true,
                width: config.width,
                height: config.height,
                ref_slots: [0; 3],
                size_from_ref: Some(0),
                refresh: ALL_SLOTS,
                filter_level: 0,
                sharpness: 0,
                interp_filter: Some(nc_dsp::Vp9Filter::Regular),
                allow_hp: false,
                base_q_idx: qindex,
                segmentation: Segmentation::disabled(SegmentFeatures::default()),
                chroma_delta_q: 0,
                colour,
            },
            colour,
            lossless: qindex == 0,
            picture_use: nc_encoder::PictureUse::KEPT,
            chroma_policy: nc_encoder::chroma_policy::ChromaPolicy::from_params(&config.params),
            context: FrameContext::default(),
            mode_costs: ModeCosts::new(&FrameContext::default()),
            counts: Box::default(),
            writer: TileRecorder::default(),
            refs: None,
            ranked_luma: None,
            ranked_luma_stats: nc_dsp::Variance::default(),
            planned_luma: None,
            replay_choices: None,
            coded_choices: None,
            ranked_luma_samples: Vec::new(),
            scratch: Scratch {
                levels: vec![0; MAX_TX_BLOCKS * 16],
                coded: Vec::with_capacity(MAX_TX_BLOCKS),
                residual: vec![0; MAX_TX_AREA],
                coefficients: vec![0; MAX_TX_AREA],
                prediction: vec![0; MAX_BLOCK_SAMPLES],
                prediction_luma: None,
                best_recon: vec![0; MAX_BLOCK_SAMPLES],
                filter_trial: vec![0; MAX_BLOCK_AREA],
                filter_best: vec![0; MAX_BLOCK_AREA],
                best_levels: vec![0; MAX_TX_BLOCKS * 16],
                best_coded: Vec::with_capacity(MAX_TX_BLOCKS),
                kept_chroma: Vec::with_capacity(MAX_TX_BLOCKS),
                quad_sads: vec![0; QUAD_SADS],
                plain_trial: false,
            },
            random: None,
            psy_rd: None,
            final_scratch: final_cost::FinalScratch::default(),
            trellis: Vp9Trellis::from_params(&QuantParams::from_overrides(&config.params)),
            rd_trim: nc_encoder::RateTrim::from_overrides(&config.params),
            buffers: recon::ResidualBuffers::new(&nc_dsp::Dsp::new()),
            inter: inter_pred::InterScratch::new(),
            dsp: nc_dsp::Dsp::new(),
            node_trials: node_trial::NodeTrials::default(),
            trial_summaries: nc_encoder::TrialSummaries::default(),
            last_block_skipped: false,
            kept_leaf: None,
            armed_skip: None,
            skip_prediction: None,
            filter_effort: FilterEffort::FULL,
        })
    }

    fn superblock_log2(&self) -> u8 {
        SUPERBLOCK_LOG2
    }

    fn min_block_log2(&self) -> u8 {
        MIN_BLOCK_LOG2
    }

    /// Temporal layers and LTR recovery reference frames other than the
    /// previous one; those frames are error resilient (`begin_frame`).
    /// An estimate: the tile is entropy coded only at `end_frame`, once the
    /// forward probability updates are known, so the recorded bits are priced
    /// at the probabilities they were coded with (`TileRecorder::coded_bits`).
    fn coded_bits(&mut self) -> Option<f64> {
        Some(self.writer.coded_bits())
    }

    fn supports_temporal_layers(&self) -> bool {
        true
    }

    fn supports_second_reference(&self) -> bool {
        true
    }

    fn select_reference(&mut self, _block: &Block, reference: ReferenceChoice) {
        self.active_ref = reference;
    }

    fn supports_spatial_layers(&self) -> bool {
        true
    }

    fn max_spatial_layers(&self) -> u8 {
        MAX_SPATIAL_LAYERS as u8
    }

    fn configure_spatial(&mut self, spatial: &SpatialConfig) -> Result<(), ConfigError> {
        if spatial.layer_sizes.len() != usize::from(spatial.layers)
            || spatial.layer_sizes.first() != Some(&spatial.base_size)
            || spatial.layer_sizes.last() != Some(&spatial.full_size)
        {
            return Err(ConfigError::SpatialScalability(
                "VP9 spatial layer dimensions do not match layer_sizes",
            ));
        }
        for pair in spatial.layer_sizes.windows(2) {
            let (low, high) = (pair[0], pair[1]);
            if !nc_encoder::scaled_reference_allowed(low, high) {
                return Err(ConfigError::SpatialScalability(
                    "VP9 spatial layer scale outside §7.2 reference limits (base at least 1/16 of the upper layer)",
                ));
            }
        }
        let top_id = spatial.layers - 1;
        let mut parked: [Option<LayerGrids>; MAX_SPATIAL_LAYERS] = std::array::from_fn(|_| None);
        for (s, &(w, h)) in spatial.layer_sizes[..usize::from(top_id)]
            .iter()
            .enumerate()
        {
            parked[s] = Some(LayerGrids::new(w, h));
        }
        self.grids = LayerGrids::new(spatial.full_size.0, spatial.full_size.1);
        self.spatial = Some(Box::new(BackendSpatial {
            num_layers: spatial.layers,
            parked,
            active_spatial_id: top_id,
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
            slot_sizes: [None; MAX_REFERENCE_SLOTS],
            scaled_mv_offsets: [EngineMv { x: 0, y: 0 }; 2],
        }));
        Ok(())
    }

    fn prepare_spatial_layer(&mut self, layer: SpatialLayerFrame) {
        let Some(sp) = self.spatial.as_mut() else {
            return;
        };
        if sp.active_spatial_id != layer.spatial_id {
            let next = sp.parked[usize::from(layer.spatial_id)]
                .take()
                .expect("configured spatial layer grids");
            let prev = std::mem::replace(&mut self.grids, next);
            sp.parked[usize::from(sp.active_spatial_id)] = Some(prev);
            sp.active_spatial_id = layer.spatial_id;
        }
        debug_assert_eq!(
            (self.grids.width, self.grids.height),
            (layer.width, layer.height)
        );
        sp.current_layer = layer;
        self.active_ref = ReferenceChoice::Primary;
    }

    fn commit_spatial_reference(
        &mut self,
        spatial_id: u8,
        recon: &Picture,
        size: (usize, usize),
        _refresh: SlotMask,
        refresh_all: bool,
    ) {
        let keep = self
            .spatial
            .as_ref()
            .is_some_and(|sp| spatial_id + 1 < sp.num_layers);
        let held =
            keep.then(|| HeldReference::new(Rc::new(recon.clone()), size.0, size.1, spatial_id));
        self.store
            .commit(refresh_all, SlotMask(self.header.refresh), held.as_ref());
    }

    fn finish_spatial_tu(&mut self, data: &mut Vec<u8>, layer_lengths: &[usize]) {
        crate::superframe::pack_spatial_tu(data, layer_lengths);
    }

    fn spatial_unit_overhead_bytes(&self, layer_lengths: &[usize], last_byte: Option<u8>) -> usize {
        crate::superframe::spatial_tu_overhead_bytes(layer_lengths, last_byte)
    }

    fn supports_long_term_reference(&self) -> bool {
        true
    }

    fn supports_inter(&self) -> bool {
        true
    }

    fn coded_size(&self, width: usize, height: usize) -> (usize, usize) {
        coded_size(width, height)
    }

    /// The frame's filter, or regular where blocks switch filters (the
    /// filter most blocks code), with `vp9.exact_ranking`.
    fn luma_filter(&self) -> Option<nc_dsp::Filter> {
        if self.params.exact_ranking < 0.5 {
            return None;
        }
        self.exact_luma_filter()
    }

    fn exact_luma_filter(&self) -> Option<nc_dsp::Filter> {
        Some(match self.header.interp_filter {
            Some(nc_dsp::Vp9Filter::Smooth) => nc_dsp::Filter::Vp9Smooth,
            Some(nc_dsp::Vp9Filter::Sharp) => nc_dsp::Filter::Vp9Sharp,
            // The encoder never codes bilinear frames (`INTERP_FILTERS`).
            Some(nc_dsp::Vp9Filter::Regular | nc_dsp::Vp9Filter::Bilinear) | None => {
                nc_dsp::Filter::Vp9
            }
        })
    }

    const CACHE_UNWEIGHTED_LUMA: bool = true;

    fn cache_exact_luma(
        &mut self,
        block: &Block,
        mv: EngineMv,
        filter: nc_dsp::Filter,
        prediction: &[u8],
        stats: nc_dsp::Variance,
    ) {
        // Spatial references can be resampled proxies, and near the edge
        // the engine and the bitstream predictor may extend different crops.
        if self.spatial.is_some() || self.random.is_some() {
            return;
        }
        let filter = match filter {
            nc_dsp::Filter::Vp9 => nc_dsp::Vp9Filter::Regular,
            nc_dsp::Filter::Vp9Smooth => nc_dsp::Vp9Filter::Smooth,
            nc_dsp::Filter::Vp9Sharp => nc_dsp::Vp9Filter::Sharp,
            _ => return,
        };
        let (dx, dy) = mv.full_pel();
        let before = nc_dsp::VP9_TAPS_BEFORE as isize;
        let width = (block.size() + nc_dsp::VP9_TAPS - 1) as isize;
        let x = block.x as isize + dx as isize - before;
        let y = block.y as isize + dy as isize - before;
        if x < 0
            || y < 0
            || x + width > self.grids.width as isize
            || y + width > self.grids.height as isize
        {
            return;
        }
        self.ranked_luma = Some(RankedLuma::for_block(
            &self.position(block),
            self.active_ref,
            to_vp9_mv(mv),
            filter,
        ));
        self.ranked_luma_samples.clear();
        self.ranked_luma_samples.extend_from_slice(prediction);
        self.ranked_luma_stats = stats;
    }

    const REUSE_PLANNED_LUMA_STATS: bool = true;

    fn reuse_planned_luma_stats(&mut self, block: &Block, mv: EngineMv, stats: nc_dsp::Variance) {
        self.planned_luma = Some(((block.x, block.y, block.size()), to_vp9_mv(mv), stats));
    }

    /// At the current block's quantizer inside `encode_block` (the engine
    /// scales its own ranking λ for block offsets, so it sees the frame's).
    fn lambda(&self) -> f32 {
        let step = AC_QUANT[usize::from(self.coding_q_idx)] as f32 / AC_Q_PER_SAMPLE_STEP;
        self.params.lambda_per_step_squared * step * step * self.lambda_scale
    }

    fn relative_quantizer(&self) -> f32 {
        f32::from(self.header.base_q_idx) / QINDEX_MAX as f32
    }

    /// The cheapest inter leaf's mode bits, plus its filter symbol when
    /// the frame switches filters per block.
    fn planner_leaf_bits(&self) -> f32 {
        let filter = if self.header.interp_filter.is_none() {
            self.mode_costs
                .switchable
                .iter()
                .flatten()
                .copied()
                .fold(f32::INFINITY, f32::min)
        } else {
            0.0
        };
        self.mode_costs.leaf + filter
    }

    fn set_frame_params(&mut self, params: &nc_encoder::ParamOverrides) {
        self.params = Vp9Params::from_overrides(params);
        self.gates = nc_encoder::GateParams::from_overrides(params);
    }

    fn rate_model(&self) -> nc_encoder::RateModel {
        super::RATE_MODEL
    }

    fn rate_control_quantizer_step(&self, quantizer: u32) -> f64 {
        f64::from(AC_QUANT[quantizer.min(QINDEX_MAX) as usize])
    }

    /// Frames whose blocks may carry offsets then code segment ids,
    /// segment 0 at the frame quantizer (`nc_encoder::segment_quantizers`). Other frames
    /// code no segmentation: segment ids on every
    /// block of a frame that refines a few cost a 4-clip TRAIN proxy +2.9%
    /// `J_real` (`static_cam22` key 48.7 KB against 46.0 KB).
    fn set_block_qp(&mut self, enabled: bool) {
        self.block_qp_enabled = enabled;
    }

    fn block_qp_offset(&mut self, requested: i16) -> i16 {
        if self.random.is_none()
            && self
                .spatial
                .as_ref()
                .is_some_and(|sp| sp.num_layers >= 3 && sp.current_layer.spatial_id == 0)
            && requested.unsigned_abs() < THREE_LAYER_S0_MIN_SEGMENT_OFFSET
        {
            return 0;
        }
        match self.block_qp.as_mut() {
            Some(segments) if self.header.segmentation.enabled => segments.assign(requested).1,
            _ => 0,
        }
    }

    fn enable_random_decisions(&mut self, rng: nc_encoder::DebugRng) {
        self.random = Some(RandomSyntax::new(rng));
    }

    fn set_rate_control_enabled(&mut self, enabled: bool) {
        self.quantizer_mode = if enabled {
            QuantizerMode::RateControlled
        } else {
            QuantizerMode::Fixed
        };
    }

    fn partition_bits(&self, node: &Block, split: bool) -> f32 {
        let (row, col) = (node.y >> MI_LOG2, node.x >> MI_LOG2);
        if !node.is_inside(
            self.grids.grid.cols * MI_SIZE,
            self.grids.grid.rows * MI_SIZE,
        ) {
            return 0.0;
        }
        let probs = self.partition_probs(row, col, node.log2_size());
        let symbol = if split {
            tree::PARTITION_SPLIT
        } else {
            tree::PARTITION_NONE
        };
        tree::cost(tree::PARTITION, &probs, symbol)
    }

    fn supports_intra_leaf_cost(&self) -> bool {
        true
    }

    /// Key-frame partition planning (`planner.intra_plan = 2`): the block
    /// coded as one DC-intra leaf at its transform size, predicted from the
    /// source neighbours (the reconstruction does not exist yet), with the
    /// coefficient bits of the current probabilities (neighbour contexts
    /// taken as empty) and the reconstructed residual's error.
    fn intra_leaf_cost(&mut self, source: &Source<'_>, block: &Block) -> Option<f32> {
        let tx = if self.lossless {
            TxSize::Tx4
        } else {
            max_tx_size(block.log2_size())
        };
        let mut bits = tree::cost(
            tree::INTRA_MODE,
            &tables::KF_Y_MODE[0][0],
            IntraMode::Dc as usize,
        ) + tree::cost(
            tree::INTRA_MODE,
            &tables::KF_UV_MODE[0],
            IntraMode::Dc as usize,
        );
        let mut sse = 0u64;
        // Speed heuristic (`vp9.leaf_cost_transform_domain`): the planner
        // only ranks leaves, and the coefficient-domain error (Parseval)
        // differs from the reconstruction's by transform rounding alone;
        // it skips the inverse transform of every planned leaf.
        let transform_domain = self.params.leaf_cost_transform_domain >= 0.5 && !self.lossless;
        // Priced as the leaf is coded (`trim_levels`'s planned dead zone).
        let min_level = transform::planned_min_level(Rounding::Intra, self.lambda_scale);
        for plane in PlaneIndex::ALL {
            let plane_tx = if plane == PlaneIndex::Y || self.lossless {
                tx
            } else {
                uv_tx_size(block.log2_size(), tx)
            };
            let ss = usize::from(plane != PlaneIndex::Y);
            let (x, y, n) = (block.x >> ss, block.y >> ss, block.size() >> ss);
            let dc = nc_dsp::intra_prediction::source_dc_value(source.plane(plane), x, y, n);
            let model = Model {
                tx: plane_tx,
                ty: transform::TxType::DctDct,
                plane: if plane == PlaneIndex::Y {
                    PlaneType::Y
                } else {
                    PlaneType::Uv
                },
                inter: false,
            };
            let steps = self.header.steps(plane);
            let probs = &self.context.coef[plane_tx as usize][model.plane as usize][0];
            let source_plane = source.plane(plane);
            for tx_block in recon::tx_blocks(plane, block.x, block.y, block.size(), plane_tx) {
                let (side, area) = (plane_tx.side(), plane_tx.area());
                let src = source_plane.block(tx_block.x, tx_block.y, side, side);
                let scratch = &mut self.scratch;
                let residual = &mut scratch.residual[..area];
                for (dy, line) in residual.chunks_exact_mut(side).enumerate() {
                    let row = &src.row(dy)[..side];
                    for (r, &s) in line.iter_mut().zip(row) {
                        *r = i16::from(s) - i16::from(dc);
                    }
                }
                let coefficients = &mut scratch.coefficients[..area];
                transform::forward(
                    &self.dsp,
                    plane_tx,
                    model.ty,
                    self.lossless,
                    residual,
                    coefficients,
                );
                let levels = &mut scratch.levels[..area];
                let nonzero = transform::quantize_planned(
                    &self.dsp,
                    plane_tx,
                    self.lossless,
                    coefficients,
                    steps,
                    (Rounding::Intra, min_level),
                    levels,
                );
                let levels = if nonzero {
                    &*levels
                } else {
                    &transform::ZERO_LEVELS[..area]
                };
                let eob = if nonzero {
                    coeff::end_of_block(&self.dsp, levels, plane_tx, model.ty)
                } else {
                    0
                };
                bits += coeff::cost((levels, eob), model, probs, 0);
                if transform_domain {
                    sse += transform::coefficient_sse(
                        plane_tx,
                        coefficients,
                        nonzero.then_some(levels),
                        steps,
                    );
                    continue;
                }
                let reconstructed =
                    self.buffers
                        .residual_of(plane_tx, model.ty, self.lossless, levels, steps);
                sse += residual
                    .iter()
                    .zip(reconstructed)
                    .map(|(&r, &q)| (i64::from(r) - i64::from(q)).unsigned_abs().pow(2))
                    .sum::<u64>();
            }
        }
        Some(sse as f32 + self.lambda() * bits)
    }

    /// `NEARESTMV` (`final_cost.rs`): the winner walk keeps it, and the
    /// final decision stage sets it against the ranking's winner.
    fn skip_vector(&mut self, block: &Block, _after_run: usize) -> Option<EngineMv> {
        Some(self.nearest_vector(block))
    }

    fn kept_leaf(&self, block: &Block) -> nc_encoder::KeptLeaf {
        self.kept_leaf
            .filter(|&(at, _)| at == (block.x, block.y))
            .map_or_else(nc_encoder::KeptLeaf::default, |(_, kept)| kept)
    }

    /// None under the syntax stress test, which draws its own decisions.
    fn takes_static_skips(&self) -> bool {
        self.random.is_none()
    }

    /// The engine's skip: the block at `mv` with no residual, a skip block
    /// (VP9 §6.4.6), whatever the candidates are; so are a repeat frame's
    /// blocks, at the zero vector. A block whose candidate this backend
    /// just predicted into the reconstruction, luma and chroma
    /// (`predict_at`), keeps that prediction (`ArmedSkip::predicted`).
    fn arm_skip(&mut self, block: &Block, mv: EngineMv) -> bool {
        let origin = (block.x, block.y);
        let predicted =
            self.skip_prediction.take() == Some((origin, mv, nc_encoder::SkipPlanes::Chroma));
        self.armed_skip = Some(ArmedSkip { origin, predicted });
        true
    }

    /// The prediction an armed skip at `mv` then codes, with the frame's
    /// filter or the regular one (`predict_skip_planes`, which says where
    /// it does not predict).
    fn predict_at(
        &mut self,
        block: &Block,
        mv: EngineMv,
        reference: &Picture,
        planes: nc_encoder::SkipPlanes,
        recon: &mut Picture,
    ) -> bool {
        self.predict_skip_planes(block, mv, reference, planes, recon)
    }

    /// The inter dead zones of the luma and chroma 8x8 transforms
    /// (`PlaneQuantization::zero_limit`), in residual sample units.
    fn dead_zones(&self) -> Option<[f32; 2]> {
        let (quantization, _) = self.quantization_controls(false);
        let zone = |plane: PlaneIndex| {
            let steps = self.header.steps_at(self.coding_q_idx, plane);
            let controls = quantization[usize::from(plane != PlaneIndex::Y)];
            let limit =
                transform::PlaneQuantization::new(TxSize::Tx8, steps, controls).zero_limit();
            limit as f32 / transform::ORTHONORMAL_GAIN
        };
        (!self.lossless).then(|| [zone(PlaneIndex::Y), zone(PlaneIndex::U)])
    }

    fn set_frame_context(&mut self, context: &nc_encoder::FrameContext) {
        // Exhaustive (no `..`): a new field fails to compile until every
        // backend takes it or states why not (codec-hook-inventory-2026-12-04.md).
        let nc_encoder::FrameContext {
            psy_rd,
            filter_effort,
            // Not taken: the first-key refinement frame's tool limits: listed gap, codec-hook-inventory-2026-12-04.md.
            first_key_refine: _,
            // Not taken: no VP9 decision reads a noise estimate: listed gap, codec-hook-inventory-2026-12-04.md.
            noise_sigma: _,
            // Intra refresh is not provided (`INTRA_REFRESH` false): always `None`.
            refresh: _,
        } = context;
        self.psy_rd = *psy_rd;
        self.filter_effort = *filter_effort;
    }

    fn final_intra_screen(
        &mut self,
        source: &Source<'_>,
        recon: &Picture,
        block: &Block,
    ) -> Option<(f32, f32)> {
        self.prices_final_candidates()
            .then(|| self.screen_intra(source, recon, block))
    }

    fn final_coded_cost(
        &mut self,
        source: &Source<'_>,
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
        self.random.is_none() && !self.lossless
    }

    fn mv_candidates(&mut self, block: &Block, out: &mut Vec<EngineMv>) {
        let refs = self.refs_for(block);
        for mv in [refs.nearest, refs.near] {
            let engine = self.engine_candidate(mv);
            if !out.contains(&engine) {
                out.push(engine);
            }
        }
    }

    fn mode_bits(&self, block: &Block, mode: &PredictionMode) -> f32 {
        match *mode {
            PredictionMode::IntraDc => {
                let (row, col) = (block.y >> MI_LOG2, block.x >> MI_LOG2);
                let context = contexts::intra_inter(&self.grids.grid, row, col);
                let intra_inter = self.context.intra_inter[context];
                let costs = &self.mode_costs;
                tree::bit_cost(false, intra_inter)
                    + costs.y[size_group(block.log2_size())][IntraMode::Dc as usize]
                    + costs.uv[IntraMode::Dc as usize][IntraMode::Dc as usize]
            }
            PredictionMode::Inter(mv) => {
                // Mode decision prices every candidate of a block after
                // `refs_for` cached its vectors and reference bits.
                let key = self.refs_key(block);
                let cached = self
                    .refs
                    .filter(|r| r.key == key)
                    .unwrap_or_else(|| BlockRefs {
                        key,
                        refs: self.find_refs(block),
                        reference_bits: self.reference_bits(block),
                    });
                let vp9_mv = self.coded_vector(&cached.refs, mv);
                cached.reference_bits
                    + cheapest_inter_mode(
                        &self.mode_costs,
                        &cached.refs,
                        vp9_mv,
                        self.header.allow_hp,
                    )
                    .1
            }
        }
    }

    fn begin_frame(&mut self, plan: &FramePlan) {
        self.lambda_scale = plan.lambda_scale;
        let is_spatial = self.spatial.is_some();
        // On a spatial SVC enhancement (`S1`) frame with `intra_only = true`
        // (`spatial.inter_layer = 0`), VP9 cannot use `KEY_FRAME` (which
        // refreshes all 8 slots `0xff`, overwriting `S0`'s slots `0, 1`) or
        // `intra_only` (`show_frame = 0` only, VP9 §6.2). Instead it codes an
        // `INTER_FRAME` (`show_frame = 1`) whose blocks are all intra,
        // refreshing only `S1`'s slots (`0x0c`).
        let spatial_intra_only = self
            .spatial
            .as_ref()
            .is_some_and(|sp| sp.current_layer.intra_only);
        let key = plan.frame_type == FrameType::Key && !spatial_intra_only;
        let base = plan.quantizer.min(QINDEX_MAX);
        // A lossless (qindex 0) stream keeps lossless keys, and a lossy
        // key stays lossy (qindex 1 and up).
        let fixed_key = plan.frame_type == FrameType::Key
            && self.quantizer_mode == QuantizerMode::Fixed
            && base != 0;
        let qindex = match self.key_qindex_offset {
            Some(offset) if fixed_key => {
                nc_encoder::offset_key_quantizer(base, offset, 1, QINDEX_MAX)
            }
            _ if fixed_key => scaled_qindex(
                base,
                f64::from(self.params.keyframe_step_permille) / KEY_STEP_SCALE_DENOMINATOR,
            ),
            _ => base,
        } as u8;
        self.lossless = qindex == 0;
        self.coding_q_idx = qindex;
        let context_use = match &self.spatial {
            // Every spatial layer frame is shown (`superframe.rs`), so the
            // frame decoded before it differs by receiver (the lower layer of
            // the same unit, or the receiver's own layer of the unit before):
            // `use_prev_frame_mvs` (VP9 §7.2) and the adapted contexts would
            // too. Error resilience makes every frame decode the same on any
            // receiver, as libvpx's SVC (`g_error_resilient`, which WebRTC
            // sets for VP9 SVC) does.
            Some(_) => ContextUse {
                error_resilient: true,
                index: 0,
                refresh: false,
            },
            // A frame that does not predict from the frame coded before it
            // is error resilient: that frame may be one a receiver dropped
            // (a higher temporal layer's, or a lost one), and without the
            // flag this frame would read its vectors (`use_prev_frame_mvs`
            // is derived, not signalled, VP9 §7.2) and the contexts it
            // adapted. A frame at distance 1 needs no flag, layered or not:
            // whoever decodes it decoded its reference, the frame before
            // it, and the contexts it loads were last reset by an error
            // resilient frame or written by frames between that one and
            // this, each the reference of the next. A frame nothing
            // references is always followed by an error resilient frame
            // (the next one predicts from an older frame), which resets
            // whatever it adapted. So a layered stream pays the reset on
            // its base frames only, and the layers above stay droppable
            // (landing conformance decodes every operating point).
            None => ContextUse {
                error_resilient: !key && plan.references.reference.distance != 1,
                index: 0,
                refresh: true,
            },
        };
        let past_independent = key || context_use.error_resilient;
        // A spatial layer's frame sends its segment features whenever it is
        // segmented (`Segmentation::standalone`): the features in force
        // before it are the other layer's on a receiver of both.
        let segment_state = if past_independent || is_spatial {
            SegmentFeatures::default()
        } else {
            self.grids.committed_segment_features
        };
        let (primary_slot, secondary_slot) = if spatial_intra_only {
            let slot = self.spatial.as_ref().map_or(0, |sp| {
                if sp.current_layer.key_unit {
                    0
                } else {
                    layer_slot_offset(sp.active_spatial_id) as u8
                }
            });
            (slot, slot)
        } else {
            let p = plan.references.reference.slot as u8;
            let s = plan.references.secondary.map_or(p, |sec| sec.slot as u8);
            (p, s)
        };
        self.header = self.build_frame_header(
            plan,
            (key, context_use, qindex),
            [primary_slot, secondary_slot, primary_slot],
            segment_state,
        );
        if self.spatial.is_some() {
            let p_off = self.slot_scaled_mv_offset(usize::from(primary_slot));
            let s_off = self.slot_scaled_mv_offset(usize::from(secondary_slot));
            if let Some(sp) = self.spatial.as_mut() {
                sp.scaled_mv_offsets = [p_off, s_off];
            }
        }
        self.grids.contexts.reset_frame();
        self.writer.clear();
        self.refs = None;
        // Per-block state of the last frame: a repeat decision belongs to
        // one block of the frame that made it.
        self.final_scratch.begin_frame();
        self.armed_skip = None;
        self.skip_prediction = None;
        self.ranked_luma = None;
        self.planned_luma = None;
        self.scratch.prediction_luma = None;
        self.active_ref = ReferenceChoice::Primary;
        if past_independent {
            // `vp9_setup_past_independence` resets every context.
            self.context = FrameContext::default();
        }
        self.mode_costs.refresh(&self.context);
        self.block_qp =
            (self.block_qp_enabled && plan.block_qp).then(|| SegmentQuantizers::new(qindex));
        self.segment_state = segment_state;
        self.header.segmentation = self.plan_segmentation(segment_state);
        if is_spatial {
            self.header.segmentation = self.header.segmentation.standalone();
        }
        if past_independent {
            self.grids.segment_map =
                SegmentMap::cleared(self.grids.grid.cols, self.grids.grid.rows);
        }
        *self.counts = Counts {
            high_precision: self.header.allow_hp,
            ..Counts::default()
        };
    }

    fn begin_superblock(&mut self, x: usize, _y: usize) {
        if x == 0 {
            self.grids.contexts.reset_left();
        }
    }

    fn write_partition(&mut self, node: &Block, split: bool) {
        let (row, col) = (node.y >> MI_LOG2, node.x >> MI_LOG2);
        let ctx = self.grids.contexts.partition(row, col, node.log2_size());
        let probs = self.partition_probs(row, col, node.log2_size());
        // An 8x8 node has no half: it always codes the full tree (VP9 `hbs`).
        let half = if node.log2_size() == MIN_BLOCK_LOG2 {
            0
        } else {
            1usize << (node.log2_size() - MI_LOG2 - 1)
        };
        let has_rows = row + half < self.grids.grid.rows;
        let has_cols = col + half < self.grids.grid.cols;
        let symbol = if split {
            tree::PARTITION_SPLIT
        } else {
            tree::PARTITION_NONE
        };
        self.counts.partition[ctx][symbol] += 1;
        if self.header.key {
            match (has_rows, has_cols) {
                (true, true) => tree::write(&mut self.writer, tree::PARTITION, &probs, symbol),
                // The other halves are outside the frame: SPLIT versus HORZ/VERT.
                (false, true) => self.writer.write(split, probs[1]),
                (true, false) => self.writer.write(split, probs[2]),
                (false, false) => debug_assert!(split, "a straddling node must split"),
            }
        } else {
            let base = recorder::partition_slot(ctx);
            match (has_rows, has_cols) {
                (true, true) => {
                    self.writer
                        .write_mode_tree(tree::PARTITION, &probs, base, symbol);
                }
                (false, true) => self.writer.write_mode(split, probs[1], base + 1),
                (true, false) => self.writer.write_mode(split, probs[2], base + 2),
                (false, false) => debug_assert!(split, "a straddling node must split"),
            }
        }
        if !split {
            self.grids
                .contexts
                .set_partition(row, col, node.log2_size());
        }
    }

    fn encode_block(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Source<'_>,
        reference: Option<&Picture>,
        recon: &mut Picture,
    ) {
        self.active_ref = decision.reference;
        let secondary_ref = self.active_ref == ReferenceChoice::Secondary;
        let position = self.position(block);
        let (row, col) = (position.row, position.col);
        let block_segment = self.block_segment(decision.qp_offset);
        let tx = self.largest_tx(block, decision);
        let replayed = self.replay_choices.take();
        let (forced_inter, forced_modes) = LeafPrediction::forced(replayed);
        let armed = self.take_armed_skip(block);
        let inter = match decision.mode {
            PredictionMode::IntraDc => None,
            PredictionMode::Inter(mv) => {
                let engine_ref = reference.expect("inter blocks need a reference");
                Some(self.predict_inter_block(
                    block,
                    &position,
                    (mv, forced_inter, armed),
                    source,
                    engine_ref,
                    recon,
                ))
            }
        };
        let intra_modes = inter
            .is_none()
            .then(|| forced_modes.unwrap_or_else(|| self.intra_modes(block, tx, source, recon)));
        let drop_residual = armed.is_some()
            || self
                .random
                .as_mut()
                .is_some_and(RandomSyntax::drop_residual);
        // An inter block's prediction is already saved in
        // `scratch.prediction` (predicted there, then copied into `recon`).
        let (tx, known_bits) = if let (Some(replayed), false) = (replayed, drop_residual) {
            self.code_replayed_residuals(block, replayed.tx, intra_modes, source, recon)
        } else if inter.is_some() && !drop_residual {
            self.code_inter_residuals(block, tx, source, recon)
        } else if let (Some(modes), false) = (intra_modes, drop_residual) {
            (
                self.code_intra_residuals(block, tx, modes, source, recon),
                None,
            )
        } else {
            let dropped = if drop_residual {
                ResidualDrop::All
            } else {
                ResidualDrop::None
            };
            self.code_residuals(
                block,
                (tx, TrialPlanes::All),
                intra_modes,
                dropped,
                source,
                recon,
            );
            (tx, None)
        };
        if inter.is_some() && self.params.residual_rd >= 0.5 {
            self.drop_unprofitable_residual(block, source, recon, known_bits);
        }
        let skip = self.scratch.coded.iter().all(|c| !c.eob_nonzero);
        let (segment_id, segment_predicted) =
            self.segment_of(row, col, block.log2_size(), block_segment.unwrap_or(0));
        let info = ModeInfo {
            size_log2: block.log2_size(),
            inter: inter.map(|(mode, mv, _, _)| (mode, mv)),
            secondary_ref: inter.is_some() && secondary_ref,
            y_mode: intra_modes.map_or(IntraMode::Dc, |(y, _)| y),
            uv_mode: intra_modes.map_or(IntraMode::Dc, |(_, uv)| uv),
            skip,
            // A skipped inter block codes no size: the decoder takes the
            // largest (its residual is empty either way).
            tx_size: if skip && inter.is_some() {
                max_tx_size(block.log2_size())
            } else {
                tx
            },
            segment_id,
            segment_predicted,
            filter: inter.map_or(nc_dsp::Vp9Filter::Regular, |(_, _, _, filter)| filter),
        };
        let kept = self.kept_facts(inter.map(|(_, mv, _, _)| mv), secondary_ref);
        self.kept_leaf = Some(((block.x, block.y), kept));
        let coded_inter = inter.map(|(_, mv, _, filter)| (mv, filter));
        self.coded_choices = Some(Vp9LeafChoices::coded(tx, coded_inter, intra_modes));
        self.write_mode_info(row, col, &info, inter.map(|(_, _, refs, _)| refs));
        if skip {
            self.grids
                .contexts
                .clear_block(block.x, block.y, block.size());
        } else {
            self.write_tokens(info.is_inter());
        }
        self.grids.grid.fill(row, col, info);
        // A skip CU: no residual, predicted from a candidate vector
        // (`NEARESTMV`, `NEARMV`, `ZEROMV`; VP9 §6.4.16).
        self.last_block_skipped =
            skip && info.inter.is_some_and(|(mode, _)| mode != InterMode::New);
        self.refs = None;
        self.ranked_luma = None;
        self.planned_luma = None;
        self.active_ref = ReferenceChoice::Primary;
        self.coding_q_idx = self.header.base_q_idx;
    }

    fn begin_node_trial(&mut self, node: &Block, recon: &Picture) {
        self.open_node_trial(node, recon);
        self.trial_summaries.open();
    }

    fn begin_node_pricing(&mut self, node: &Block, _recon: &Picture) {
        self.open_node_pricing(node);
        self.trial_summaries.open();
    }

    fn node_trial_summary(&self) -> Option<nc_encoder::NodeTrialSummary> {
        Some(self.trial_summaries.current())
    }

    fn node_trial_cost(&mut self, source: &Source<'_>, recon: &Picture) -> f32 {
        self.node_trial_price(source, recon)
    }

    fn node_trial_parts(
        &mut self,
        source: &Source<'_>,
        recon: &Picture,
    ) -> Option<nc_encoder::NodeTrialParts> {
        Some(self.node_trial_split_price(source, recon))
    }

    fn undo_node_trial(&mut self, recon: &mut Picture) {
        // The leaf and quad require just one undo, which keeps the first
        // candidate's entropy state in the buffer that held the starting state.
        const { assert!(!Self::RECTANGULAR_LEAVES.provided()) };
        self.undo_node(recon);
        self.trial_summaries.undo();
    }

    fn keep_node_candidate(&mut self, recon: &Picture) {
        self.keep_node(recon);
        self.trial_summaries.keep();
    }

    fn restore_node_candidate(&mut self, recon: &mut Picture) {
        self.restore_kept_node(recon);
        self.trial_summaries.restore();
    }

    fn end_node_trial(&mut self) {
        self.close_node_trial();
        self.trial_summaries.close();
    }

    /// The units of the frame just committed coded with the effective
    /// skip (VP9 §6.4.6), from its mode-info grid: `commit_frame` has moved
    /// that grid to `previous` (it is the next frame's co-located one).
    fn coded_skip_share(&self) -> f32 {
        self.grids
            .previous
            .as_ref()
            .map_or(0.0, ModeInfoGrid::skip_share)
    }

    fn last_cu_skipped(&self) -> bool {
        self.last_block_skipped
    }

    // Intra prediction reads only the unfiltered line above a block
    // (VP9 §8.5.1.1): one superblock row of lag, no line buffer.
    fn row_filter(&self) -> Option<RowFilter> {
        Some(RowFilter {
            lag: 1,
            reach_above: loopfilter::REACH_ABOVE,
        })
    }

    /// The frame header carries the loop filter's level and sharpness
    /// (VP9 §6.2.8), chosen from the quantizer before any block is coded,
    /// and the per-block filter masks follow from the coded block and
    /// transform sizes: a decoder filters from those alone. So a picture
    /// nothing reads, whose error no chroma control measures, is left
    /// unfiltered here with an unchanged stream.
    fn set_picture_use(&mut self, picture: nc_encoder::PictureUse) -> FilterWork {
        self.picture_use = picture;
        if picture.read || (self.measures_chroma_error_ratio() && !self.lossless) {
            FilterWork::Samples
        } else {
            FilterWork::SignalledOnly
        }
    }

    fn filter_superblock_row(
        &mut self,
        source: &mut nc_common::SourceFetch<'_>,
        recon: &mut Picture,
        row: usize,
    ) {
        let grid = &self.grids.grid;
        loopfilter::apply_row(&self.dsp, recon, grid, &self.header, row);
        let last = (row + 1) * MI_PER_SUPERBLOCK >= grid.rows;
        if self.measures_chroma_error_ratio() && !self.lossless {
            self.measure_settled_error(source, recon, row, last);
        }
    }

    fn end_frame(&mut self) -> Vec<u8> {
        self.finish_segment_quantizers();
        // Forward updates of this frame's coefficient models, chosen on
        // its counts; the tile is written with them.
        let sizes = if self.lossless {
            1
        } else {
            TxSize::Tx32 as usize + 1
        };
        let is_spatial = self.spatial.is_some();
        // The context the decoder starts the frame from (`begin_frame`).
        let base_context = &self.context;
        let updates = if self.params.coef_updates >= 0.5 {
            // Error-resilient frames (spatial layers, temporal layers above
            // the base) start from the default probabilities every time, so
            // they also update each model's pivot and the Pareto tail it
            // selects; other frames keep their pivots (streams unchanged).
            let pivots = self
                .header
                .error_resilient
                .then(|| self.writer.pivot_counts());
            CoefUpdates::choose(base_context, &self.counts, sizes, pivots.as_deref())
        } else {
            CoefUpdates::none(base_context)
        };
        let mode_updates = is_spatial.then(|| {
            let old = recorder::mode_slot_probs(base_context);
            let new = crate::probs::choose_mode_updates(base_context, &self.writer.mode_counts());
            (old, new)
        });
        let compressed = self.header.write_compressed_with_modes(
            &base_context.coef,
            &updates,
            mode_updates.as_ref().map(|(old, new)| (old, new)),
        );
        if self.own_segment_tree_probs() {
            self.header.segmentation.tree_probs = self.writer.segment_tree_probs();
        }
        let tile = self.writer.finish_with_modes(
            &updates.coef,
            self.header
                .segmentation
                .enabled
                .then_some(self.header.segmentation.tree_probs),
            mode_updates.as_ref().map(|(_, new)| new),
        );
        let mut packet = self.header.write(compressed.len());
        packet.extend(compressed);
        packet.extend(tile);
        packet
    }

    fn commit_frame(&mut self) {
        let key = self.header.key;
        if let Some(ratio) = self.grids.frame_chroma_error_ratio.take() {
            self.grids.chroma_error_ratio = Some(ratio);
        }
        if self.header.segmentation.enabled {
            self.grids.segment_map.update(&self.grids.grid);
        }
        // Backward adaptation starts from the context before the forward
        // updates; error-resilient frames do not adapt and leave the default.
        if let Some(sp) = self.spatial.as_mut() {
            // Every spatial frame is error resilient: nothing adapts.
            sp.committed(&self.header);
        } else if !self.header.error_resilient {
            self.context = self.context.adapted(
                &self.counts,
                !key,
                !key && self.grids.last_key,
                !self.lossless,
            );
        }
        self.grids.committed_segment_features = self.header.segmentation.features;
        self.grids.last_key = key;
        // The finished grid becomes the last frame's by a swap, not a copy
        // (a 720p grid is 345 KB): the grid then holds an older frame's
        // entries, which are stale either way ([`ModeInfoGrid`]: readers
        // only look at blocks already coded in the current frame).
        match &mut self.grids.previous {
            Some(previous) if previous.same_shape(&self.grids.grid) => {
                std::mem::swap(previous, &mut self.grids.grid);
            }
            previous => *previous = Some(self.grids.grid.clone()),
        }
    }
}

impl Vp9Backend {
    /// The chroma error ratio of the filtered frame, summed as its rows
    /// settle rather than re-reading the whole frame after the last: row
    /// `row`'s loop filter changes the row above (`loopfilter::REACH_ABOVE`),
    /// so that row is final now, and the last row once it is filtered. The
    /// source's NV12 chroma window then only needs those two rows
    /// (docs/handoff/zero-copy-input.md). Integer sums: the same ratio.
    fn measure_settled_error(
        &mut self,
        source: &mut nc_common::SourceFetch<'_>,
        recon: &Picture,
        row: usize,
        last: bool,
    ) {
        let lines = 1usize << SUPERBLOCK_LOG2;
        let band = |row: usize| row * lines..(row + 1) * lines;
        let sums = &mut self.grids.error_sums;
        if row == 0 {
            *sums = nc_encoder::PlaneErrorSums::default();
        } else {
            sums.add_rows(&self.dsp, source, recon, band(row - 1));
        }
        if last {
            sums.add_rows(&self.dsp, source, recon, band(row));
            self.grids.frame_chroma_error_ratio = sums.ratio();
        }
    }
}

impl Vp9Backend {
    /// The kept coding's facts (`CodecBackend::kept_leaf`), from the coded
    /// vector `mv` (after the 1/8 refinement; `None`: intra) and transform
    /// blocks: the primary reference is `LAST_FRAME` (not `secondary`) at
    /// this layer's own size (not a held lower layer).
    fn kept_facts(&self, mv: Option<crate::types::Mv>, secondary: bool) -> nc_encoder::KeptLeaf {
        let primary = !secondary && self.active_reference().0.is_none();
        let coded = |luma: bool| {
            (self.scratch.coded.iter()).any(|c| c.eob_nonzero && (c.plane == PlaneIndex::Y) == luma)
        };
        nc_encoder::KeptLeaf {
            inter: mv.map(|mv| nc_encoder::KeptInter {
                primary,
                mv: kept_engine_mv(mv),
            }),
            luma_residual: coded(true),
            chroma_residual: coded(false),
        }
    }
}

/// A coded VP9 vector in engine quarter samples for
/// [`nc_encoder::KeptInter::mv`]: an odd (1/8) component rounds away from
/// zero, so a refined vector one eighth off zero is never reported as zero.
fn kept_engine_mv(mv: crate::types::Mv) -> EngineMv {
    let quarter = |eighths: i32| ((eighths + eighths.signum()) / MV_PER_ENGINE_MV) as i16;
    EngineMv {
        x: quarter(mv.col),
        y: quarter(mv.row),
    }
}
