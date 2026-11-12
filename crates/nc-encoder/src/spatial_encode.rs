//! Multi-layer spatial SVC execution loop (`spatial.layers == 2`) for [`Encoder`].
//!
//! When `spatial.layers == 1`, [`Encoder::spatial`] is `None` and the single-layer
//! frame loop in `encoder.rs` runs untouched (byte-identical across all codecs).
//! When `spatial.layers == 2`, each input frame is encoded as one multi-layer
//! temporal unit (`S0` scaled base first, then `S1` full-size enhancement when
//! scheduled by `spatial.enhancement_interval`), swapping per-layer engine state
//! (`LayerEngineState`) into [`Encoder`] so both spatial layers share the exact
//! partition planner, leaf mode decision, AQ, reuse term and recode machinery.

use nc_analysis::link::FrameLink;
use nc_analysis::{Analyzer, NoTimer};
use nc_common::Picture;

use crate::aq::BlockAq;
use crate::backend::{
    CodecBackend, FramePlan, FrameType, PredictionMode, ReferenceChoice, SpatialLayerFrame,
};
use crate::config::{ConfigError, EncoderConfig, FrameRate};
use crate::encoder::{
    EncodedFrame, Encoder, FrameInputs, FrameMetadata, FramePictures, Padding, bit_count,
    check_dimensions, configured_cadence, copy_padded, copy_visible, frame_buffers, max_quantizer,
    motion_signal, on_reuse_chain, source_analyzer,
};
use crate::feedback::ReferencedFrames;
use crate::hold::LastCoded;
use crate::mv::Mv;
use crate::params::{LayerParams, RateParams, RefParams};
use crate::qp_cadence::LayerLadder;
use crate::qp_cadence::QpCadence;
use crate::rate_control::{
    MAX_RECODES, RECODE_FIRST_EXPONENT, RateControlConfig, RateControlError, RateControlStats,
    RateController, RateModel, quantizer_for_step,
};
use crate::references::ReferencePool;
use crate::reuse::{ReuseFrame, ReuseTerm};
use crate::second_reference::SecondReference;
use crate::source_scale::PictureResampler;
use crate::spatial::{
    BASE_SLOT_OFFSET, CombinedCbrBuffer, ENHANCEMENT_TEMPORAL_SLOTS, EnhancementClock,
    LayerDropFacts, SPATIAL_POOL_SLOTS, SpatialConfig, SpatialLayerPlan, SpatialStructure,
    TemporalUnitPlan, UnitDrop, decide_unit_drop, split_rate_control,
};
use crate::startup_lookahead::startup_scene_profile;
use crate::timeline::FrameTime;

/// Metadata for one coded spatial layer picture inside [`EncodedFrame::layers`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayerFrameMetadata {
    /// Spatial layer (`0` = scaled base, `1` = full-size enhancement; `AV1 §5.3.3`).
    pub spatial_id: u8,
    /// Temporal layer (`0..=2`; `AV1 §5.3.3`).
    pub temporal_layer: u8,
    /// Monotone index among coded layer pictures across the stream.
    pub picture_index: u64,
    /// Engine frame type (`Key` or `Inter`).
    pub frame_type: FrameType,
    /// True when `frame_type == Key` is an `INTRA_ONLY_FRAME` (`AV1 §5.9.2`).
    pub intra_only: bool,
    /// True when `spatial_id == 1` is an enhancement-only repair picture.
    pub enhancement_repair: bool,
    /// Visible width of this layer's picture.
    pub width: usize,
    /// Visible height of this layer's picture.
    pub height: usize,
    /// Start offset of this layer's OBU slice in [`EncodedFrame::data`].
    pub byte_offset: usize,
    /// Byte length of this layer's OBU slice in [`EncodedFrame::data`].
    pub byte_len: usize,
    /// Actual frame quantizer in the codec's native scale.
    pub quantizer: u32,
    /// Earlier `picture_index` values this layer picture predicts from.
    pub references: ReferencedFrames,
}

/// Cumulative reference-selection tally on `S1` dual-reference inter frames
/// (where both the previous `S1` temporal reference and the same-instant `S0`
/// inter-layer reference are available; §2.6, §4).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpatialReferenceStats {
    /// Leaf blocks coded from the temporal enhancement reference (`Primary`).
    pub temporal_blocks: u64,
    /// Leaf blocks coded from the same-instant base reference (`Secondary`).
    pub inter_layer_blocks: u64,
    /// Leaf blocks coded intra on dual-reference enhancement frames.
    pub intra_blocks: u64,
    /// Luma sample area coded from the temporal enhancement reference.
    pub temporal_area: u64,
    /// Luma sample area coded from the same-instant base reference.
    pub inter_layer_area: u64,
    /// Luma sample area coded intra on dual-reference enhancement frames.
    pub intra_area: u64,
}

/// Per-spatial-layer engine buffers and rate/adaptation state swapped into
/// [`Encoder`] while coding that layer.
#[derive(Debug)]
pub(super) struct LayerEngineState {
    width: usize,
    height: usize,
    coded_width: usize,
    coded_height: usize,
    references: Option<ReferencePool>,
    padding: Option<Padding>,
    analyzer: Option<Analyzer>,
    input: Option<Picture>,
    rate_control: Option<RateController>,
    second: Option<SecondReference>,
    aq: Option<BlockAq>,
    reuse: Option<ReuseTerm>,
    reuse_last_frame: Option<u64>,
    ladder: LayerLadder,
    rate_control_ladder: LayerLadder,
    cadence: QpCadence,
    last_key_index: u64,
    last_quantizer: u32,
    last_visible_recon: Picture,
}

/// Multi-layer spatial scalability session owned by [`Encoder`] when
/// `spatial.layers == 2`.
#[derive(Debug)]
pub(super) struct SpatialSession {
    pub(super) config: SpatialConfig,
    pub(super) structure: SpatialStructure,
    layers: [Option<LayerEngineState>; 2],
    full_source: Option<Picture>,
    down_resampler: PictureResampler,
    up_resampler: PictureResampler,
    pub(super) combined_cbr: Option<CombinedCbrBuffer>,
    pub(super) rate_config: Option<RateControlConfig>,
    nominal_tu_dt: f64,
    /// Time since the last coded or rate-control-dropped `S1` picture.
    s1_clock: EnhancementClock,
    /// Highest `spatial_id` coded in the most recent temporal unit (`0` or `1`).
    pub(super) output_spatial_id: u8,
    /// True while coding an `S1` inter frame that carries a same-instant `S0`
    /// secondary reference.
    pub(super) coding_inter_layer_s1: bool,
    /// True while coding any `S1` picture (for combined-CBR recode accounting).
    coding_s1: bool,
    current_tu_s0_bits: u64,
    current_tu_s0_quantizer: u32,
    current_tu_s0_effective_share: f64,
    current_tu_reallocated_bits: f64,
    current_tu_interval: Option<f64>,
    /// Start-up `(scaled_peak_displacement, static_fraction)` measured once on
    /// `TU 0` from `S0`'s lookahead pair and reused for `S1`.
    startup_profile: Option<(f64, f32)>,
    recode_ceiling: f64,
    recode_ceiling_inter: f64,
    pub(super) ref_stats: SpatialReferenceStats,
}

impl LayerEngineState {
    fn new<B: CodecBackend>(
        config: &EncoderConfig,
        backend: &B,
        (w, h): (usize, usize),
        temporal_layers: u8,
        reads_repeats: bool,
        second: Option<SecondReference>,
        (use_aq, use_reuse): (bool, bool),
    ) -> Result<Self, ConfigError> {
        let multiple = 1usize << backend.min_block_log2();
        let bad_dims = |_| ConfigError::Dimensions {
            width: config.width,
            height: config.height,
            multiple,
        };
        let layer_cfg = EncoderConfig {
            width: w,
            height: h,
            temporal_layers,
            ..config.clone()
        };
        let coded = backend.coded_size(w, h);
        check_dimensions(&layer_cfg, coded, multiple)?;
        let (references, padding) =
            frame_buffers(&layer_cfg, coded, SPATIAL_POOL_SLOTS).map_err(bad_dims)?;
        let analyzer = backend
            .supports_inter()
            .then(|| source_analyzer(&layer_cfg, SPATIAL_POOL_SLOTS, reads_repeats))
            .flatten();
        let input = analyzer
            .is_none()
            .then(|| Picture::new(w, h, 0))
            .transpose()
            .map_err(bad_dims)?;
        let aq = use_aq
            .then(|| BlockAq::new(&config.params, B::BLOCK_QP_LOG2, B::BLOCK_QP_OFFSETS))
            .flatten();
        let reuse = use_reuse.then(|| ReuseTerm::new(B::SUPPORTS_BLOCK_QP));
        let last_visible_recon = Picture::new(w, h, 0).map_err(bad_dims)?;
        let layer_params = LayerParams::from_overrides(&config.params);
        Ok(Self {
            width: w,
            height: h,
            coded_width: coded.0,
            coded_height: coded.1,
            references: Some(references),
            padding,
            analyzer,
            input,
            rate_control: None,
            second,
            aq,
            reuse,
            reuse_last_frame: None,
            ladder: layer_params.fixed_ladder(temporal_layers),
            rate_control_ladder: layer_params.rate_control_ladder(temporal_layers),
            cadence: configured_cadence(&layer_cfg, backend),
            last_key_index: 0,
            last_quantizer: 0,
            last_visible_recon,
        })
    }
}

impl SpatialSession {
    pub(super) fn new<B: CodecBackend>(
        config: &EncoderConfig,
        backend: &B,
        spatial: SpatialConfig,
        flags: (bool, bool),
    ) -> Result<Self, ConfigError> {
        let multiple = 1usize << backend.min_block_log2();
        let bad_dims = |_| ConfigError::Dimensions {
            width: config.width,
            height: config.height,
            multiple,
        };
        let adaptive_rule = LayerParams::from_overrides(&config.params).adaptive_rule();
        let structure = SpatialStructure::new(
            spatial.temporal_layers,
            spatial.enhancement_interval,
            spatial.inter_layer,
            adaptive_rule,
        );
        let rate_params = RateParams::from_overrides(&config.params);
        let ref_params = RefParams::from_overrides(&config.params);
        let s1_temporal_layers = if spatial.enhancement_interval == 1 {
            spatial.temporal_layers
        } else {
            1
        };
        let s0 = LayerEngineState::new(
            config,
            backend,
            spatial.base_size,
            spatial.temporal_layers,
            structure.reads_repeats(),
            None,
            flags,
        )?;
        let s1_second = spatial
            .inter_layer
            .then(|| SecondReference::new(0, &ref_params));
        let s1 = LayerEngineState::new(
            config,
            backend,
            spatial.full_size,
            s1_temporal_layers,
            false,
            s1_second,
            flags,
        )?;
        let full_source = Picture::new(config.width, config.height, 0).map_err(bad_dims)?;
        let down_resampler = PictureResampler::new(spatial.full_size, spatial.base_size);
        let up_resampler = PictureResampler::new(spatial.base_size, spatial.full_size);
        let nominal_tu_dt =
            f64::from(config.frame_rate.den.max(1)) / f64::from(config.frame_rate.num.max(1));
        let initial_share = f64::from(spatial.base_rate_share);

        Ok(Self {
            config: spatial,
            structure,
            layers: [Some(s0), Some(s1)],
            full_source: Some(full_source),
            down_resampler,
            up_resampler,
            combined_cbr: None,
            rate_config: None,
            nominal_tu_dt,
            s1_clock: EnhancementClock::default(),
            output_spatial_id: 0,
            coding_inter_layer_s1: false,
            coding_s1: false,
            current_tu_s0_bits: 0,
            current_tu_s0_quantizer: config.quantizer,
            current_tu_s0_effective_share: initial_share,
            current_tu_reallocated_bits: 0.0,
            current_tu_interval: None,
            startup_profile: None,
            recode_ceiling: f64::from(rate_params.recode_overflow),
            recode_ceiling_inter: f64::from(rate_params.recode_overflow_inter),
            ref_stats: SpatialReferenceStats::default(),
        })
    }

    pub(super) fn source_mut(&mut self) -> &mut Picture {
        self.full_source
            .as_mut()
            .expect("full_source is present between temporal units")
    }

    pub(super) fn output_reconstruction(&self) -> &Picture {
        &self.layers[usize::from(self.output_spatial_id)]
            .as_ref()
            .expect("layer state is present between temporal units")
            .last_visible_recon
    }

    pub(super) fn layer_reconstruction(&self, spatial_id: u8) -> Option<&Picture> {
        let slot = self.layers.get(usize::from(spatial_id))?;
        Some(
            &slot
                .as_ref()
                .expect("layer state is present between temporal units")
                .last_visible_recon,
        )
    }

    pub(super) fn layer_rate_control_stats(&self, spatial_id: u8) -> Option<RateControlStats> {
        let layer = self.layers.get(usize::from(spatial_id))?.as_ref()?;
        layer.rate_control.as_ref().map(RateController::stats)
    }

    pub(super) fn combined_rate_control_stats(&self) -> Option<RateControlStats> {
        let cbr = self.combined_cbr.as_ref()?;
        let s0 = self.layer_rate_control_stats(0)?;
        let s1 = self.layer_rate_control_stats(1)?;
        let out_q = if self.output_spatial_id == 1 && s1.frames > 0 {
            s1.current_quantizer
        } else {
            s0.current_quantizer
        };
        Some(RateControlStats {
            current_quantizer: out_q,
            buffer_fullness: cbr.buffer_fullness(),
            actual_bps: cbr.actual_bps(),
            total_bits: cbr.total_bits(),
            frames: cbr.coded_tus(),
            target_bps: cbr.target_bps(),
            buffer_overflows: cbr.buffer_overflows(),
            max_frame_bits: cbr.peak_tu_bits(),
            peak_overflows: s0.peak_overflows + s1.peak_overflows,
            target_unreachable_frames: s0.target_unreachable_frames + s1.target_unreachable_frames,
            dropped_frames: s0.dropped_frames,
            recoded_frames: s0.recoded_frames + s1.recoded_frames,
            key_loan_bits: s0.key_loan_bits + s1.key_loan_bits,
            residual_sigma: if s1.frames > 0 {
                s1.residual_sigma
            } else {
                s0.residual_sigma
            },
        })
    }

    pub(super) fn wants_look_ahead(&self) -> bool {
        self.structure.next_tu_index() == 0
            && self.layers[0]
                .as_ref()
                .and_then(|l| l.rate_control.as_ref())
                .is_some_and(RateController::wants_startup_motion)
    }

    pub(super) fn set_frame_rate(&mut self, rate: FrameRate) {
        let fps = f64::from(rate.num) / f64::from(rate.den);
        self.nominal_tu_dt = 1.0 / fps;
        if let Some(rc) = self.layers[0]
            .as_mut()
            .and_then(|l| l.rate_control.as_mut())
        {
            rc.set_nominal_rate(fps);
        }
        if let Some(rc) = self.layers[1]
            .as_mut()
            .and_then(|l| l.rate_control.as_mut())
        {
            rc.set_nominal_rate(fps / f64::from(self.config.enhancement_interval.max(1)));
        }
    }

    pub(super) fn combined_recode_step(
        &self,
        plan: FramePlan,
        layer_bits: u64,
        codings: u32,
        rate_steps: &[f64],
        max_q: u32,
    ) -> Option<u32> {
        if codings > MAX_RECODES || plan.quantizer >= max_q {
            return None;
        }
        let cbr = self.combined_cbr.as_ref()?;
        let ceiling = if plan.frame_type == FrameType::Key || self.recode_ceiling_inter <= 0.0 {
            self.recode_ceiling
        } else {
            self.recode_ceiling_inter
        };
        let total_tu_bits = if self.coding_s1 {
            self.current_tu_s0_bits.saturating_add(layer_bits)
        } else {
            layer_bits
        };
        if !cbr.would_exceed_ceiling(total_tu_bits, self.current_tu_interval, ceiling) {
            return None;
        }
        // Step up coarsely enough to bring this layer within the remaining TU room.
        let cap_bits = (cbr.target_bps() as f64
            * f64::from(self.rate_config.as_ref().map_or(1000, |c| c.buffer_ms))
            / 1000.0)
            .max(1.0);
        let dt = self
            .current_tu_interval
            .unwrap_or(self.nominal_tu_dt)
            .max(0.0);
        let occupied = cbr.buffer_fullness() * cap_bits;
        let drained = (occupied - cbr.target_bps() as f64 * dt).max(0.0);
        let room_tu = (ceiling * cap_bits - drained).max(1.0);
        let room_layer = if self.coding_s1 {
            (room_tu - self.current_tu_s0_bits as f64).max(1.0)
        } else {
            room_tu
        };
        if (layer_bits as f64) <= room_layer {
            return None;
        }
        let current_step = rate_steps[plan.quantizer as usize];
        let target_step =
            current_step * (layer_bits as f64 / room_layer).powf(1.0 / RECODE_FIRST_EXPONENT);
        Some(quantizer_for_step(
            rate_steps,
            (plan.quantizer + 1, max_q),
            target_step,
        ))
    }
}

impl<B: CodecBackend> Encoder<B> {
    /// Spatial scalability configuration when `spatial.layers > 1`, or `None`
    /// for single-layer streams.
    #[must_use]
    pub fn spatial_config(&self) -> Option<&SpatialConfig> {
        self.spatial.as_ref().map(|s| &s.config)
    }

    /// Visible reconstruction of `spatial_id` (`0` = scaled base, `1` = full
    /// enhancement) from the last temporal unit that coded that layer.
    #[must_use]
    pub fn layer_reconstruction(&self, spatial_id: u8) -> Option<&Picture> {
        self.spatial
            .as_ref()
            .and_then(|s| s.layer_reconstruction(spatial_id))
    }

    /// Per-layer rate-control statistics for `spatial_id` (`0` or `1`) when
    /// spatial scalability and CBR rate control are both active.
    #[must_use]
    pub fn layer_rate_control_stats(&self, spatial_id: u8) -> Option<RateControlStats> {
        self.spatial
            .as_ref()
            .and_then(|s| s.layer_rate_control_stats(spatial_id))
    }

    /// Cumulative reference-selection counts on dual-reference enhancement
    /// (`S1`) inter frames (`None` in single-layer mode).
    #[must_use]
    pub fn spatial_reference_stats(&self) -> Option<SpatialReferenceStats> {
        self.spatial.as_ref().map(|s| s.ref_stats)
    }

    pub(super) fn set_spatial_rate_control(
        &mut self,
        config: RateControlConfig,
    ) -> Result<(), RateControlError> {
        let spatial = self.spatial.as_mut().expect("spatial mode checked");
        let (base_budget, enh_budget) = split_rate_control(
            config,
            spatial.config.base_rate_share,
            self.config.frame_rate,
            self.config.intra_period,
            spatial.config.enhancement_interval,
            spatial.config.inter_layer,
        )?;
        let rate_params = RateParams::from_overrides(&self.config.params);
        let model = self.backend.rate_model();
        let headroom = (self.rate_steps.len() - self.quantizer_steps.len()) as u32;
        let model = RateModel {
            max_quantizer: model.max_quantizer + headroom,
            ..model
        };
        let [s0_slot, s1_slot] = &mut spatial.layers;
        let clear_s1_loan = spatial.config.inter_layer && spatial.config.enhancement_interval > 1;
        for (layer_slot, budget, clear_loan) in [
            (s0_slot, base_budget, false),
            (s1_slot, enh_budget, clear_s1_loan),
        ] {
            let layer = layer_slot
                .as_mut()
                .expect("layer state is present between temporal units");
            if let Some(rc) = layer.rate_control.as_mut() {
                rc.reconfigure(budget.config)?;
            } else {
                let mut rc = RateController::new(
                    budget.config,
                    self.config.codec,
                    model,
                    budget.frame_rate,
                    budget.intra_period,
                    self.config.quantizer,
                    self.rate_steps.clone(),
                    layer.width * layer.height,
                    &rate_params,
                    layer.rate_control_ladder,
                )?;
                if clear_loan {
                    rc.clear_key_loan();
                }
                layer.rate_control = Some(rc);
            }
        }
        if let Some(cbr) = spatial.combined_cbr.as_mut() {
            cbr.reconfigure(config);
        } else {
            spatial.combined_cbr = Some(CombinedCbrBuffer::with_base_share_cap(
                config,
                self.config.frame_rate,
                spatial.config.base_rate_share,
            ));
        }
        spatial.rate_config = Some(config);
        self.backend.set_rate_control_enabled(true);
        Ok(())
    }

    pub(super) fn disable_spatial_rate_control(&mut self) {
        if let Some(spatial) = self.spatial.as_mut() {
            for layer in spatial.layers.iter_mut().flatten() {
                layer.rate_control = None;
            }
            spatial.combined_cbr = None;
            spatial.rate_config = None;
        }
        self.backend.set_rate_control_enabled(false);
    }

    pub(super) fn observe_spatial_leaf_choice(
        &mut self,
        area: usize,
        mode: Option<(PredictionMode, ReferenceChoice, Mv)>,
    ) {
        let Some(spatial) = self.spatial.as_mut().filter(|s| s.coding_inter_layer_s1) else {
            return;
        };
        let area = area as u64;
        match mode {
            None | Some((PredictionMode::Inter(_), ReferenceChoice::Primary, _)) => {
                spatial.ref_stats.temporal_blocks += 1;
                spatial.ref_stats.temporal_area += area;
            }
            Some((
                PredictionMode::Inter(_),
                ReferenceChoice::Secondary | ReferenceChoice::Compound,
                _,
            )) => {
                spatial.ref_stats.inter_layer_blocks += 1;
                spatial.ref_stats.inter_layer_area += area;
            }
            Some((PredictionMode::IntraDc, _, _)) => {
                spatial.ref_stats.intra_blocks += 1;
                spatial.ref_stats.intra_area += area;
            }
        }
    }

    fn swap_in_layer_state(&mut self, mut layer: LayerEngineState) {
        self.width = layer.width;
        self.height = layer.height;
        self.coded_width = layer.coded_width;
        self.coded_height = layer.coded_height;
        self.references = layer.references.take();
        self.padding = layer.padding.take();
        self.analyzer = layer.analyzer.take();
        self.input = layer.input.take();
        self.rate_control = layer.rate_control.take();
        self.second = layer.second.take();
        self.aq = layer.aq.take();
        self.reuse = layer.reuse.take();
        self.reuse_last_frame = layer.reuse_last_frame;
        self.ladder = layer.ladder;
        self.rate_control_ladder = layer.rate_control_ladder;
        self.cadence = layer.cadence;
        self.last_key_index = layer.last_key_index;
        self.last_quantizer = layer.last_quantizer;
    }

    fn swap_out_layer_state(&mut self, last_visible_recon: Picture) -> LayerEngineState {
        LayerEngineState {
            width: self.width,
            height: self.height,
            coded_width: self.coded_width,
            coded_height: self.coded_height,
            references: self.references.take(),
            padding: self.padding.take(),
            analyzer: self.analyzer.take(),
            input: self.input.take(),
            rate_control: self.rate_control.take(),
            second: self.second.take(),
            aq: self.aq.take(),
            reuse: self.reuse.take(),
            reuse_last_frame: self.reuse_last_frame,
            ladder: self.ladder,
            rate_control_ladder: self.rate_control_ladder,
            cadence: self.cadence,
            last_key_index: self.last_key_index,
            last_quantizer: self.last_quantizer,
            last_visible_recon,
        }
    }

    pub(super) fn encode_spatial_tu(
        &mut self,
        input: Option<&Picture>,
        timestamp_us: Option<i64>,
    ) -> EncodedFrame {
        let own_full = input.is_none().then(|| {
            self.spatial
                .as_mut()
                .expect("spatial mode")
                .full_source
                .take()
                .expect("full_source present")
        });
        let full_src = input.unwrap_or_else(|| own_full.as_ref().expect("set above"));
        self.downscale_s0_source(full_src);

        let tu_index = self
            .spatial
            .as_ref()
            .expect("spatial mode")
            .structure
            .next_tu_index();
        let scheduled_key =
            self.force_keyframe || !self.backend.supports_inter() || self.periodic_key(tu_index);
        let mut s1_written = false;
        if self.spatial_hold_due(tu_index, scheduled_key, full_src, &mut s1_written) {
            if let Some(full) = own_full {
                self.spatial.as_mut().expect("spatial mode").full_source = Some(full);
            }
            return self.hold_spatial_tu(tu_index, timestamp_us);
        }

        let forced = std::mem::take(&mut self.force_keyframe);
        let scheduled_key = forced || !self.backend.supports_inter() || self.periodic_key(tu_index);
        let time = self.timeline.next(timestamp_us);
        let (s1_due_sched, unit_drop) = self.plan_unit_drop(tu_index, scheduled_key, time.interval);
        if unit_drop == UnitDrop::Unit {
            if let Some(full) = own_full {
                self.spatial.as_mut().expect("spatial mode").full_source = Some(full);
            }
            return self.drop_spatial_tu(tu_index, time, s1_due_sched);
        }

        let drop_s1 = unit_drop == UnitDrop::Enhancement;
        let (s0_recon_buf, s0_analyzer, tu_plan, s1_interval_for_code) =
            self.analyze_and_commit_s0(tu_index, scheduled_key, drop_s1);
        let full_lookahead = self.lookahead.take();
        let (mut data, mut out_quantizer, s0_meta) = self.encode_s0_layer(
            &tu_plan,
            s0_analyzer,
            s0_recon_buf,
            full_lookahead.as_ref(),
            time.interval,
        );
        let mut layers = vec![s0_meta];
        let mut output_spatial_id = 0u8;

        if let Some(enh_plan) = &tu_plan.enhancement {
            let (s1_bytes, s1_quantizer, s1_meta) = self.encode_s1_layer(
                tu_plan.key_unit,
                enh_plan,
                full_src,
                s1_written,
                s1_interval_for_code,
                data.len(),
            );
            data.extend_from_slice(&s1_bytes);
            layers.push(s1_meta);
            out_quantizer = s1_quantizer;
            output_spatial_id = 1;
        }
        self.finish_spatial_tu(
            tu_plan,
            data,
            layers,
            out_quantizer,
            output_spatial_id,
            time,
            own_full,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_spatial_tu(
        &mut self,
        tu_plan: TemporalUnitPlan,
        data: Vec<u8>,
        layers: Vec<LayerFrameMetadata>,
        out_quantizer: u32,
        output_spatial_id: u8,
        time: FrameTime,
        own_full: Option<Picture>,
    ) -> EncodedFrame {
        let tu_refs = union_tu_references(&layers);
        let out_temporal_layer = layers
            .iter()
            .map(|l| l.temporal_layer)
            .max()
            .unwrap_or(tu_plan.base.temporal_id);
        let tu_bits = bit_count(&data);
        let spatial = self.spatial.as_mut().expect("spatial mode");
        spatial.output_spatial_id = output_spatial_id;
        if let Some(cbr) = spatial.combined_cbr.as_mut() {
            cbr.observe_tu(tu_bits, time.interval, true);
        }
        if let Some(full) = own_full {
            spatial.full_source = Some(full);
        }
        EncodedFrame {
            data,
            metadata: FrameMetadata {
                index: tu_plan.tu_index,
                frame_type: if tu_plan.key_unit {
                    FrameType::Key
                } else {
                    FrameType::Inter
                },
                temporal_layer: out_temporal_layer,
                timestamp_us: time.timestamp_us,
                dropped: false,
                held: false,
                quantizer: out_quantizer,
                references: tu_refs,
            },
            layers,
        }
    }

    /// Downscale `full_src` into `S0`'s analyzer or input buffer.
    fn downscale_s0_source(&mut self, full_src: &Picture) {
        let dsp = &self.dsp;
        let spatial = self.spatial.as_mut().expect("spatial mode");
        let s0 = spatial.layers[0].as_mut().expect("S0 state");
        let dst = match (&mut s0.analyzer, &mut s0.input) {
            (Some(a), _) => a.next_frame_mut(),
            (None, Some(buf)) => buf,
            (None, None) => unreachable!("layer owns analyzer or input"),
        };
        spatial.down_resampler.scale(dsp, full_src, dst);
    }

    /// Swap `S0` into `self`, run base-layer analysis and scene-cut detection,
    /// and commit the temporal unit schedule.
    fn analyze_and_commit_s0(
        &mut self,
        tu_index: u64,
        scheduled_key: bool,
        mut drop_s1: bool,
    ) -> (Picture, Option<Analyzer>, TemporalUnitPlan, Option<f64>) {
        let (s0_recon_buf, planned_base, base_coded_idx) = {
            let spatial = self.spatial.as_mut().expect("spatial mode");
            let planned = spatial.structure.peek_base(scheduled_key);
            let idx = spatial.structure.layer_coded_count(0);
            let mut s0 = spatial.layers[0].take().expect("S0 state");
            let recon_buf = std::mem::replace(
                &mut s0.last_visible_recon,
                Picture::new(2, 2, 0).expect("placeholder"),
            );
            self.swap_in_layer_state(s0);
            (recon_buf, planned, idx)
        };

        let mut s0_analyzer = self.analyzer.take();
        if let Some(a) = s0_analyzer.as_mut() {
            self.apply_search_role(a, base_coded_idx, &planned_base, scheduled_key);
            a.analyze_written_timed(planned_base.link(), &mut NoTimer);
        }
        let cut = !scheduled_key
            && self.is_scene_cut(base_coded_idx, &planned_base, s0_analyzer.as_ref());
        let key_unit = scheduled_key || cut;
        if key_unit {
            drop_s1 = false;
            if let Some(scene) = self.scene.as_mut() {
                scene.reset();
            }
        }
        if let (true, Some(a)) = (cut, s0_analyzer.as_mut()) {
            a.refresh_current(nc_analysis::link::SlotMask::ALL);
        }
        if let Some(analysis) = s0_analyzer.as_ref().and_then(Analyzer::analysis)
            && let Some(motion) = &analysis.motion
        {
            let sig = motion_signal(
                motion,
                Some(analysis),
                planned_base.reference.distance,
                self.width,
            );
            self.spatial
                .as_mut()
                .expect("spatial mode")
                .structure
                .observe_motion(sig);
        }

        let (tu_plan, s1_interval_for_code) = {
            let spatial = self.spatial.as_mut().expect("spatial mode");
            let s1_due_final = spatial.structure.enhancement_due(key_unit);
            let s1_interval = if !s1_due_final {
                None
            } else if tu_index == 0 {
                spatial.s1_clock = EnhancementClock::default();
                None
            } else {
                spatial.s1_clock.take(spatial.config.enhancement_interval)
            };
            if s1_due_final
                && drop_s1
                && let Some(rc) = spatial.layers[1]
                    .as_mut()
                    .and_then(|l| l.rate_control.as_mut())
            {
                rc.set_frame_interval(s1_interval);
                rc.drop_frame();
            }
            let plan = spatial.structure.next_temporal_unit(key_unit, drop_s1);
            (plan, s1_interval)
        };
        self.next_index = self
            .spatial
            .as_ref()
            .expect("spatial mode")
            .structure
            .next_tu_index();
        (s0_recon_buf, s0_analyzer, tu_plan, s1_interval_for_code)
    }

    /// Encode `S0` (already swapped into `self`), commit its reference, and swap
    /// `S0`'s `LayerEngineState` back out.
    fn encode_s0_layer(
        &mut self,
        tu_plan: &TemporalUnitPlan,
        s0_analyzer: Option<Analyzer>,
        mut s0_recon_buf: Picture,
        full_lookahead: Option<&Picture>,
        interval: Option<f64>,
    ) -> (Vec<u8>, u32, LayerFrameMetadata) {
        if let (Some(next_full), Some(rc)) = (full_lookahead, self.rate_control.as_mut()) {
            let mut next_base =
                Picture::new(self.width, self.height, 0).expect("valid base dimensions");
            let scale_x = {
                let spatial = self.spatial.as_mut().expect("spatial mode");
                spatial
                    .down_resampler
                    .scale(&self.dsp, next_full, &mut next_base);
                spatial.config.full_size.0 as f64 / spatial.config.base_size.0.max(1) as f64
            };
            let s0_src = match (s0_analyzer.as_ref(), self.input.as_ref()) {
                (Some(a), _) => a.frame(),
                (None, Some(buf)) => buf,
                (None, None) => unreachable!("S0 owns analyzer or input"),
            };
            if let Some((peak, static_fraction)) =
                startup_scene_profile(&self.config, (self.width, self.height), s0_src, &next_base)
            {
                rc.observe_startup_motion(peak);
                self.spatial.as_mut().expect("spatial mode").startup_profile =
                    Some((peak * scale_x, static_fraction));
            }
        }
        {
            let spatial = self.spatial.as_mut().expect("spatial mode");
            spatial.coding_s1 = false;
            spatial.coding_inter_layer_s1 = false;
            spatial.current_tu_s0_bits = 0;
            spatial.current_tu_s0_effective_share = f64::from(spatial.config.base_rate_share);
            spatial.current_tu_reallocated_bits = 0.0;
            spatial.current_tu_interval = interval;
        }
        let s0_nominal_inter_budget = (!tu_plan.key_unit)
            .then(|| {
                self.rate_control
                    .as_ref()
                    .map(RateController::inter_frame_budget)
            })
            .flatten()
            .unwrap_or(0.0);
        let (s0_bytes, s0_quantizer) = self.code_spatial_layer(
            tu_plan.key_unit,
            &tu_plan.base,
            s0_analyzer,
            &mut s0_recon_buf,
        );
        let s0_bits = bit_count(&s0_bytes);
        self.backend.commit_spatial_reference(
            0,
            &s0_recon_buf,
            (self.width, self.height),
            tu_plan.base.references.refresh,
            tu_plan.key_unit,
        );
        let mut s0_state = self.swap_out_layer_state(s0_recon_buf);
        let (base_w, base_h) = {
            let spatial = self.spatial.as_mut().expect("spatial mode");
            spatial.current_tu_s0_bits = s0_bits;
            spatial.current_tu_s0_quantizer = s0_quantizer;
            if !tu_plan.key_unit
                && tu_plan.enhancement.is_some()
                && spatial.config.inter_layer
                && spatial.config.enhancement_interval == 1
                && let (Some(cbr), Some(s0_rc)) = (
                    spatial.combined_cbr.as_ref(),
                    s0_state.rate_control.as_mut(),
                )
            {
                let reallocated = cbr.reallocate_unspent_s0_bits(
                    s0_nominal_inter_budget,
                    spatial.current_tu_s0_effective_share,
                    s0_bits,
                );
                s0_rc.forfeit_unspent_inter_bits(reallocated);
                spatial.current_tu_reallocated_bits = reallocated;
            }
            spatial.layers[0] = Some(s0_state);
            spatial.config.base_size
        };
        let meta = LayerFrameMetadata {
            spatial_id: 0,
            temporal_layer: tu_plan.base.temporal_id,
            picture_index: tu_plan.base.picture_index,
            frame_type: tu_plan.base.frame_type,
            intra_only: false,
            enhancement_repair: false,
            width: base_w,
            height: base_h,
            byte_offset: 0,
            byte_len: s0_bytes.len(),
            quantizer: s0_quantizer,
            references: tu_plan.base.referenced_pictures,
        };
        (s0_bytes, s0_quantizer, meta)
    }

    /// Swap `S1` into `self`, run enhancement analysis, code `S1`, commit its
    /// reference, and swap `S1`'s `LayerEngineState` back out.
    #[allow(clippy::too_many_arguments)]
    fn encode_s1_layer(
        &mut self,
        key_unit: bool,
        enh_plan: &SpatialLayerPlan,
        full_src: &Picture,
        s1_written: bool,
        s1_interval_for_code: Option<f64>,
        byte_offset: usize,
    ) -> (Vec<u8>, u32, LayerFrameMetadata) {
        let s1_reset = key_unit || enh_plan.enhancement_repair;
        let mut s1_recon_buf = self.prepare_s1_state(enh_plan, s1_interval_for_code);
        let mut s1_analyzer = self.analyzer.take();
        if let Some(a) = s1_analyzer.as_mut() {
            if !s1_written {
                a.write_next(full_src);
            }
            let link = if enh_plan.intra_only {
                // Slot 0 is never populated in S1's analyzer, so this skips
                // motion search while refreshing S1's temporal pyramid slots.
                FrameLink {
                    reference: nc_analysis::link::ReferenceLink {
                        slot: BASE_SLOT_OFFSET,
                        distance: 1,
                    },
                    refresh: ENHANCEMENT_TEMPORAL_SLOTS,
                }
            } else {
                enh_plan.references.link()
            };
            self.apply_search_role(
                a,
                enh_plan.layer_frame_index,
                &enh_plan.references,
                s1_reset,
            );
            a.analyze_written_timed(link, &mut NoTimer);
        } else if let Some(buf) = self.input.as_mut() {
            for plane in nc_common::PlaneIndex::ALL {
                buf.plane_mut(plane)
                    .view_mut()
                    .copy_from(&full_src.plane(plane).view());
            }
        }

        if enh_plan.layer_frame_index == 0
            && let (Some((scaled_peak, _)), Some(rc)) = (
                self.spatial.as_ref().and_then(|s| s.startup_profile),
                self.rate_control.as_mut(),
            )
        {
            rc.observe_startup_motion(scaled_peak);
        }

        let prev_ref_stats = {
            let spatial = self.spatial.as_mut().expect("spatial mode");
            spatial.coding_s1 = true;
            spatial.coding_inter_layer_s1 = enh_plan.references.secondary.is_some();
            spatial.ref_stats
        };
        let (s1_bytes, s1_quantizer) =
            self.code_spatial_layer(key_unit, enh_plan, s1_analyzer, &mut s1_recon_buf);
        self.backend.commit_spatial_reference(
            1,
            &s1_recon_buf,
            (self.width, self.height),
            enh_plan.references.refresh,
            false,
        );
        let s1_state = self.swap_out_layer_state(s1_recon_buf);
        let (full_w, full_h) = {
            let spatial = self.spatial.as_mut().expect("spatial mode");
            if spatial.coding_inter_layer_s1
                && let Some(cbr) = spatial.combined_cbr.as_mut()
            {
                let d_il = spatial.ref_stats.inter_layer_area - prev_ref_stats.inter_layer_area;
                let d_t = spatial.ref_stats.temporal_area - prev_ref_stats.temporal_area;
                let d_intra = spatial.ref_stats.intra_area - prev_ref_stats.intra_area;
                cbr.observe_inter_layer_hit_rate(d_il, d_il + d_t + d_intra);
            }
            spatial.coding_s1 = false;
            spatial.coding_inter_layer_s1 = false;
            spatial.layers[1] = Some(s1_state);
            spatial.config.full_size
        };
        let meta = LayerFrameMetadata {
            spatial_id: 1,
            temporal_layer: enh_plan.temporal_id,
            picture_index: enh_plan.picture_index,
            frame_type: enh_plan.frame_type,
            intra_only: enh_plan.intra_only,
            enhancement_repair: enh_plan.enhancement_repair,
            width: full_w,
            height: full_h,
            byte_offset,
            byte_len: s1_bytes.len(),
            quantizer: s1_quantizer,
            references: enh_plan.referenced_pictures,
        };
        (s1_bytes, s1_quantizer, meta)
    }

    /// Swap `S1` state into `self`, injecting the upscaled `S0` proxy into `S1`'s
    /// reference pool when `spatial.inter_layer` is active.
    fn prepare_s1_state(
        &mut self,
        enh_plan: &SpatialLayerPlan,
        s1_interval: Option<f64>,
    ) -> Picture {
        let dsp = &self.dsp;
        let spatial = self.spatial.as_mut().expect("spatial mode");
        let mut s1 = spatial.layers[1].take().expect("S1 state");
        if let Some(rc) = s1.rate_control.as_mut() {
            rc.set_frame_interval(s1_interval);
        }
        if spatial.config.inter_layer {
            let s0_visible = &spatial.layers[0]
                .as_ref()
                .expect("S0 state")
                .last_visible_recon;
            let s0_slot = match enh_plan.references.secondary {
                Some(sec) => sec.slot,
                None => enh_plan.references.reference.slot,
            };
            let pool = s1.references.as_mut().expect("S1 pool");
            spatial
                .up_resampler
                .scale_luma_only(dsp, s0_visible, pool.current_mut());
            pool.store_proxy(nc_analysis::link::SlotMask::only(s0_slot));
        }
        let recon_buf = std::mem::replace(
            &mut s1.last_visible_recon,
            Picture::new(2, 2, 0).expect("placeholder"),
        );
        self.swap_in_layer_state(s1);
        recon_buf
    }

    /// Code one spatial layer picture whose `LayerEngineState` is currently
    /// swapped into `self`, writing its visible reconstruction into `visible_out`.
    fn code_spatial_layer(
        &mut self,
        key_unit: bool,
        layer_plan: &SpatialLayerPlan,
        analyzer: Option<Analyzer>,
        visible_out: &mut Picture,
    ) -> (Vec<u8>, u32) {
        let own_input = self.input.take();
        let index = layer_plan.layer_frame_index;
        // A key unit's (or enhancement repair unit's) `S1` is an inter frame
        // predicting only the upscaled same-instant `S0`
        // (`spatial.inter_layer = 1`), but it is planned and learned as `S1`'s
        // key class on purpose: its residual over the upscaled base costs
        // nothing like a temporal inter frame (62 B vs ~1.7 KB median `S1`
        // inter in the §4 evaluation), so sharing the inter model would
        // mispredict both. With inter-layer prediction on, `S1` never codes
        // intra, so its key model only ever sees these pictures;
        // `split_rate_control` gives them no keyframe boost.
        let rc_key =
            layer_plan.frame_type == FrameType::Key || key_unit || layer_plan.enhancement_repair;
        if rc_key {
            self.last_key_index = index;
        }
        let analysis = analyzer.as_ref().and_then(Analyzer::analysis);
        let source = match (analyzer.as_ref(), own_input.as_ref()) {
            (Some(a), _) => a.frame(),
            (None, Some(buf)) => buf,
            (None, None) => unreachable!("layer owns analyzer or input"),
        };
        let motion = analysis.and_then(|a| a.motion.as_ref());
        let pre = analysis.filter(|a| a.motion.is_some()).map(|a| &a.pre);
        let still = analysis.filter(|a| a.motion.is_some()).map(|a| &a.still);

        let (reuse_frame, key_reuse_offset) =
            self.plan_spatial_reuse_and_aq(layer_plan, rc_key, analysis);

        self.block_offsets.clear();
        let plan = self.spatial_frame_plan(
            layer_plan.picture_index,
            index,
            layer_plan.frame_type,
            rc_key,
            layer_plan.references,
            analysis.map(|a| &a.pre),
            motion,
            key_reuse_offset,
        );
        self.frame_quantizer = plan.quantizer;

        let mut padding = self.padding.take();
        let coded_source = match padding.as_mut() {
            Some(p) => {
                copy_padded(source, &mut p.source);
                &p.source
            }
            None => source,
        };
        let secondary_ratio = layer_plan.references.secondary.map(|link| {
            link.distance as f32 / layer_plan.references.reference.distance.max(1) as f32
        });
        let inter = (layer_plan.frame_type == FrameType::Inter).then_some(FrameInputs {
            motion,
            pre,
            still,
            secondary_ratio,
        });
        let role = self.frame_role(index, &layer_plan.references, rc_key);
        let (decision_params, planner_params) =
            self.frame_params(index, &layer_plan.references, role, analysis);
        self.frame_decision_params = decision_params;
        let layer_ctx = self.prepare_spatial_backend(
            layer_plan,
            key_unit,
            role,
            analysis.map_or(0.0, |a| a.noise_sigma),
        );

        let mut pool = self.references.take().expect("layer pool present");
        let secondary_slot = layer_plan
            .references
            .secondary
            .filter(|_| layer_plan.frame_type == FrameType::Inter)
            .map(|link| link.slot);
        let (reference, secondary, recon) =
            pool.frames(layer_plan.references.reference.slot, secondary_slot);
        let (data, final_plan) = self.code_spatial_layer_with_recode(
            plan,
            layer_ctx,
            (coded_source, reference, secondary, recon),
            inter.as_ref(),
            &planner_params,
        );
        self.backend.commit_frame();
        self.finish_coded_frame_feedback(
            layer_plan.layer_frame_index,
            rc_key,
            layer_plan.references.position,
            reuse_frame,
            final_plan.quantizer,
            analysis,
            (coded_source, recon),
            &data,
        );
        self.analyzer = analyzer;
        self.input = own_input;
        pool.finish(layer_plan.references.refresh, &self.dsp);
        copy_layer_visible_recon(&self.dsp, padding.as_mut(), pool.last(), visible_out);
        self.references = Some(pool);
        self.padding = padding;
        (data, final_plan.quantizer)
    }

    fn prepare_spatial_backend(
        &mut self,
        layer_plan: &SpatialLayerPlan,
        key_unit: bool,
        role: crate::encoder::FrameRole,
        noise_sigma: f32,
    ) -> SpatialLayerFrame {
        self.apply_backend_role(role);
        self.backend.set_noise_sigma(noise_sigma);
        self.window = None;
        self.backend.set_refresh(None);
        let max_bitrate_bps = self
            .spatial
            .as_ref()
            .and_then(|s| s.rate_config)
            .map(|rc| rc.peak_bps.unwrap_or(rc.target_bps).max(rc.target_bps));
        let layer_ctx = SpatialLayerFrame {
            spatial_id: layer_plan.spatial_id,
            temporal_id: layer_plan.temporal_id,
            key_unit,
            intra_only: layer_plan.intra_only,
            width: self.width,
            height: self.height,
            max_bitrate_bps,
        };
        self.backend.prepare_spatial_layer(layer_ctx);
        layer_ctx
    }

    fn code_spatial_layer_with_recode(
        &mut self,
        mut plan: FramePlan,
        layer_ctx: SpatialLayerFrame,
        (coded_source, reference, secondary, recon): (
            &Picture,
            &Picture,
            Option<&Picture>,
            &mut Picture,
        ),
        inter: Option<&FrameInputs<'_>>,
        planner_params: &crate::PlannerParams,
    ) -> (Vec<u8>, FramePlan) {
        let pictures = FramePictures {
            source: coded_source,
            reference,
            secondary,
            recon: &mut *recon,
        };
        let first = self.identity_trial(plan).unwrap_or(plan);
        self.frame_quantizer = first.quantizer;
        let mut data = self.code_picture(&first, pictures, inter, planner_params);
        let mut codings = 1;
        while let Some(recode) = self.spatial_recode_plan(plan, bit_count(&data), codings) {
            codings += 1;
            plan = recode;
            self.frame_quantizer = plan.quantizer;
            self.block_offsets.clear();
            self.backend.prepare_spatial_layer(layer_ctx);
            let pictures = FramePictures {
                source: coded_source,
                reference,
                secondary,
                recon: &mut *recon,
            };
            data = self.code_picture(&plan, pictures, inter, planner_params);
        }
        (data, plan)
    }

    fn plan_spatial_reuse_and_aq(
        &mut self,
        layer_plan: &SpatialLayerPlan,
        rc_key: bool,
        analysis: Option<&nc_analysis::FrameAnalysis>,
    ) -> (bool, f64) {
        let index = layer_plan.layer_frame_index;
        let reuse_frame = on_reuse_chain(rc_key, &layer_plan.references);
        self.reuse_frame = reuse_frame.then_some(index);
        let Some(analysis) = analysis else {
            return (reuse_frame, 0.0);
        };
        let rframe = ReuseFrame {
            still: &analysis.still,
            pre: &analysis.pre,
            key: rc_key,
            horizon: self.spatial_frames_to_next_key(layer_plan.spatial_id),
            sample_step: self.reuse_sample_step(),
        };
        let step_dist = if layer_plan.spatial_id == 1 {
            let interval = self
                .spatial
                .as_ref()
                .expect("spatial mode")
                .config
                .enhancement_interval
                .max(1);
            layer_plan.references.reference.distance / interval
        } else {
            layer_plan.references.reference.distance
        };
        let reference_index = index.checked_sub(u64::from(step_dist.max(1)));
        let follows = step_dist <= 1
            || (reference_index.is_some() && reference_index == self.reuse_last_frame);
        if let Some(term) = self.reuse.as_mut().filter(|_| reuse_frame) {
            term.plan(&rframe);
            term.set_reference(!rc_key && follows);
        }
        let offsets = self
            .reuse
            .as_ref()
            .filter(|_| reuse_frame)
            .map(ReuseTerm::offsets);
        let mut key_reuse_offset = 0.0;
        if let Some(aq) = self.aq.as_mut() {
            aq.plan(&analysis.pre, analysis.motion.as_ref(), offsets);
        } else if rc_key {
            key_reuse_offset = self.reuse.as_ref().map_or(0.0, ReuseTerm::frame_offset);
        }
        (reuse_frame, key_reuse_offset)
    }

    #[allow(clippy::too_many_arguments)]
    fn spatial_frame_plan(
        &mut self,
        picture_index: u64,
        layer_index: u64,
        frame_type: FrameType,
        rc_key: bool,
        references: crate::structure::FrameReferences,
        pre: Option<&nc_analysis::preanalysis::PreAnalysis>,
        motion: Option<&nc_analysis::MotionAnalysis>,
        key_reuse_offset: f64,
    ) -> FramePlan {
        if let (Some(rc), Some(spatial)) = (self.rate_control.as_mut(), self.spatial.as_mut())
            && let Some(cbr) = spatial.combined_cbr.as_ref()
        {
            let ceiling = if rc_key || spatial.recode_ceiling_inter <= 0.0 {
                spatial.recode_ceiling
            } else {
                spatial.recode_ceiling_inter
            };
            if spatial.coding_s1 {
                let room_s1 = cbr.remaining_tu_room(
                    spatial.current_tu_interval,
                    ceiling,
                    spatial.current_tu_s0_bits,
                );
                rc.set_external_room_cap(room_s1);
                if !rc_key && spatial.current_tu_reallocated_bits > 0.0 {
                    rc.credit_reallocated_bits(spatial.current_tu_reallocated_bits);
                } else if rc_key && spatial.config.inter_layer {
                    let s0_q = spatial.current_tu_s0_quantizer;
                    if spatial.config.enhancement_interval > 1 {
                        rc.set_key_quantizer_anchor(
                            s0_q.saturating_sub(12),
                            s0_q.saturating_add(8),
                            Some(8),
                        );
                    } else if layer_index == 0
                        && spatial
                            .startup_profile
                            .is_some_and(|(peak, static_f)| static_f < 0.20 || peak >= 1.5)
                    {
                        // When start-up lookahead shows an immediately moving
                        // scene or camera (`static_fraction < 0.20 || peak >= 1.5`),
                        // frame 0's 720p detail will not remain stationary, so
                        // suppress S1's keyframe loan and anchor TU 0 S1 above
                        // S0 (`[s0_q + 28, s0_q + 56]`).
                        rc.clear_key_loan();
                        rc.set_key_quantizer_anchor(
                            s0_q.saturating_add(28),
                            s0_q.saturating_add(56),
                            Some(0),
                        );
                    } else {
                        rc.set_key_quantizer_anchor(s0_q.saturating_sub(4), u32::MAX, None);
                    }
                }
            } else if !rc_key
                && spatial.config.inter_layer
                && spatial.config.enhancement_interval == 1
            {
                let static_fraction = pre.map_or(0.0, |p| p.static_fraction);
                let s1_inter_level = spatial.layers[1]
                    .as_ref()
                    .and_then(|l| l.rate_control.as_ref())
                    .and_then(RateController::inter_level)
                    .or_else(|| Some(spatial.current_tu_s0_quantizer.saturating_add(16)));
                let (effective_share, budget_scale, min_q) = cbr.plan_s0_inter_constraints(
                    static_fraction,
                    self.width * self.height,
                    s1_inter_level,
                );
                spatial.current_tu_s0_effective_share = effective_share;
                rc.set_inter_step_constraints(budget_scale, min_q);
            }
        }
        let mut plan = self.frame_plan_with_rc_key(
            layer_index,
            frame_type,
            rc_key,
            references,
            pre,
            motion,
            key_reuse_offset,
        );
        plan.index = picture_index;
        plan
    }

    fn spatial_recode_plan(
        &mut self,
        plan: FramePlan,
        bits: u64,
        codings: u32,
    ) -> Option<FramePlan> {
        if let Some(next) = self.recode_plan(plan, bits, codings) {
            if let Some(rc) = self.rate_control.as_mut() {
                rc.sync_inter_level_after_recode();
            }
            return Some(next);
        }
        if !B::RECODE || self.random.is_some() {
            return None;
        }
        let max_q = max_quantizer(self.config.codec);
        let planned = self.spatial.as_ref()?.combined_recode_step(
            plan,
            bits,
            codings,
            &self.rate_steps,
            max_q,
        )?;
        let (quantizer, lambda_scale) = self.coded_quantizer(planned);
        if quantizer <= plan.quantizer {
            return None;
        }
        if let Some(rc) = self.rate_control.as_mut() {
            rc.record_external_recode(planned, bits);
        }
        Some(FramePlan {
            quantizer,
            lambda_scale,
            ..plan
        })
    }

    fn spatial_frames_to_next_key(&self, spatial_id: u8) -> Option<u64> {
        let spatial = self.spatial.as_ref()?;
        let tu = spatial.structure.next_tu_index().saturating_sub(1);
        let rem_tus = self.frames_to_next_key(tu)?;
        if spatial_id == 0 {
            Some(rem_tus)
        } else {
            let interval = u64::from(spatial.config.enhancement_interval.max(1));
            Some(rem_tus.div_ceil(interval).max(1))
        }
    }

    fn spatial_hold_due(
        &mut self,
        tu_index: u64,
        scheduled_key: bool,
        full_src: &Picture,
        s1_written: &mut bool,
    ) -> bool {
        let enh_repair = self
            .spatial
            .as_ref()
            .is_some_and(|s| s.structure.enhancement_repair_pending());
        if self.hold.is_none() || scheduled_key || enh_repair || tu_index == 0 {
            return false;
        }
        let (s1_due, output_s1) = {
            let spatial = self.spatial.as_ref().expect("spatial mode");
            (
                spatial.structure.enhancement_due(false),
                spatial.output_spatial_id == 1,
            )
        };
        // Never hold a TU where S1 is due if the currently displayed picture is
        // S0-only (480p30 + 720p5): coding S1 upgrades the displayed picture to
        // full resolution.
        if s1_due && !output_s1 {
            return false;
        }
        let layer_id = usize::from(s1_due);
        let link = {
            let spatial = self.spatial.as_ref().expect("spatial mode");
            if s1_due {
                spatial.structure.peek_enhancement_temporal().link()
            } else {
                spatial.structure.peek_base(false).link()
            }
        };
        let steps = {
            let layer = self.spatial.as_ref().expect("spatial mode").layers[layer_id]
                .as_ref()
                .expect("layer state");
            let inter_level = layer
                .rate_control
                .as_ref()
                .and_then(RateController::inter_level)
                .unwrap_or(self.config.quantizer);
            (
                self.sample_step(inter_level),
                self.sample_step(layer.last_quantizer),
            )
        };
        let (Some(hold), Some(spatial)) = (self.hold.as_mut(), self.spatial.as_mut()) else {
            return false;
        };
        let Some(analyzer) = spatial.layers[layer_id]
            .as_mut()
            .and_then(|l| l.analyzer.as_mut())
        else {
            return false;
        };
        if analyzer.analysis().is_none() {
            return false;
        }
        if s1_due {
            analyzer.write_next(full_src);
            *s1_written = true;
        }
        analyzer.pre_analyze_next(link);
        let referenced = analyzer.references_last(link);
        let repeat = match (analyzer.next_pre(), analyzer.analysis()) {
            (Some(next), Some(last)) => hold.repeats(
                next,
                LastCoded {
                    pre: &last.pre,
                    referenced,
                },
                steps,
            ),
            _ => false,
        };
        hold.holds(repeat)
    }

    fn hold_spatial_tu(&mut self, tu_index: u64, timestamp_us: Option<i64>) -> EncodedFrame {
        let time = self.timeline.next(timestamp_us);
        let spatial = self.spatial.as_mut().expect("spatial mode");
        if let Some(rc) = spatial.layers[0]
            .as_mut()
            .and_then(|l| l.rate_control.as_mut())
        {
            rc.set_frame_interval(time.interval);
            rc.hold_frame();
        }
        if spatial.config.enhancement_interval == 1 {
            if let Some(rc) = spatial.layers[1]
                .as_mut()
                .and_then(|l| l.rate_control.as_mut())
            {
                rc.set_frame_interval(time.interval);
                rc.hold_frame();
            }
        } else {
            spatial
                .s1_clock
                .advance(time.interval, spatial.nominal_tu_dt);
        }
        if let Some(cbr) = spatial.combined_cbr.as_mut() {
            cbr.observe_tu(0, time.interval, false);
        }
        EncodedFrame {
            data: Vec::new(),
            metadata: FrameMetadata {
                index: tu_index,
                frame_type: FrameType::Inter,
                temporal_layer: 0,
                timestamp_us: time.timestamp_us,
                dropped: false,
                held: true,
                quantizer: 0,
                references: ReferencedFrames::NONE,
            },
            layers: Vec::new(),
        }
    }

    /// Advance `S1`'s clock by this unit and decide what rate control drops
    /// from it ([`decide_unit_drop`]); returns whether `S1` was scheduled.
    /// Each controller is first given its own layer's frame interval (the
    /// unit's for `S0`, the time since the last `S1` picture for `S1`).
    fn plan_unit_drop(
        &mut self,
        tu_index: u64,
        scheduled_key: bool,
        interval: Option<f64>,
    ) -> (bool, UnitDrop) {
        let spatial = self.spatial.as_mut().expect("spatial mode");
        if tu_index > 0 {
            spatial.s1_clock.advance(interval, spatial.nominal_tu_dt);
        }
        let s1_due = spatial.structure.enhancement_due(scheduled_key);
        let s1_interval = (tu_index > 0)
            .then(|| {
                spatial
                    .s1_clock
                    .interval(spatial.config.enhancement_interval)
            })
            .flatten();
        let [s0_layer, s1_layer] = &mut spatial.layers;
        let s0_rc = s0_layer.as_mut().and_then(|l| l.rate_control.as_mut());
        let s1_rc = s1_layer.as_mut().and_then(|l| l.rate_control.as_mut());
        if let Some(rc) = s0_rc {
            rc.set_frame_interval(interval);
        }
        if let (true, Some(rc)) = (s1_due, s1_rc) {
            rc.set_frame_interval(s1_interval);
        }
        let facts = |layer: &Option<LayerEngineState>, droppable: bool, protected: u32| {
            let rc = layer.as_ref().and_then(|l| l.rate_control.as_ref());
            LayerDropFacts {
                droppable,
                controller_drop: rc.is_some_and(|rc| rc.should_drop(protected)),
                floor_bits: rc.and_then(RateController::smallest_inter_bits),
            }
        };
        let structure = &spatial.structure;
        let s0 = facts(
            &spatial.layers[0],
            structure.base_is_droppable(false),
            structure.base_protected_after_next(),
        );
        let s1 = facts(
            &spatial.layers[1],
            structure.enhancement_is_droppable(false),
            structure.enhancement_protected_after_next(),
        );
        let frame_drop = spatial.layers[0]
            .as_ref()
            .and_then(|l| l.rate_control.as_ref())
            .is_some_and(RateController::frame_drop_enabled);
        let cbr = spatial.combined_cbr.as_ref();
        let drop = decide_unit_drop(frame_drop, scheduled_key, s1_due, (s0, s1), |bits| {
            cbr.is_some_and(|c| c.would_overflow(bits, interval))
        });
        (s1_due, drop)
    }

    /// Skip a whole temporal unit (`S1` not scheduled, or dropped first).
    ///
    /// At `enhancement_interval == 1` a scheduled `S1` is skipped like `S0`
    /// (its controller passes the unit's interval). With decimated `S1` the
    /// enhancement picture is postponed rather than dropped: its clock keeps
    /// this unit's time, so the next `S1` picture budgets over all of it
    /// instead of one unit (a flat base keeps its unit index, so `S1` stays
    /// due on the next unit).
    fn drop_spatial_tu(&mut self, tu_index: u64, time: FrameTime, s1_due: bool) -> EncodedFrame {
        let spatial = self.spatial.as_mut().expect("spatial mode");
        if s1_due && spatial.config.enhancement_interval == 1 {
            if let Some(rc) = spatial.layers[1]
                .as_mut()
                .and_then(|l| l.rate_control.as_mut())
            {
                rc.set_frame_interval(time.interval);
                rc.drop_frame();
            }
            spatial.s1_clock = EnhancementClock::default();
        }
        if let Some(rc) = spatial.layers[0]
            .as_mut()
            .and_then(|l| l.rate_control.as_mut())
        {
            rc.drop_frame();
        }
        if let Some(cbr) = spatial.combined_cbr.as_mut() {
            cbr.observe_tu(0, time.interval, false);
        }
        let layer = spatial.structure.drop_temporal_unit();
        self.next_index = spatial.structure.next_tu_index();
        EncodedFrame {
            data: Vec::new(),
            metadata: FrameMetadata {
                index: tu_index,
                frame_type: FrameType::Inter,
                temporal_layer: layer,
                timestamp_us: time.timestamp_us,
                dropped: true,
                held: false,
                quantizer: 0,
                references: ReferencedFrames::NONE,
            },
            layers: Vec::new(),
        }
    }
}

/// External `picture_index` dependencies of a temporal unit as a whole
/// (excluding intra-TU `S1 -> S0` dependencies so single-unit callers see
/// earlier TUs' picture indices).
fn union_tu_references(layers: &[LayerFrameMetadata]) -> ReferencedFrames {
    let local: [Option<u64>; 2] = [
        layers.first().map(|l| l.picture_index),
        layers.get(1).map(|l| l.picture_index),
    ];
    let mut deps = [None; 2];
    let mut n = 0;
    for layer in layers {
        for dep in layer.references.iter() {
            if !local.contains(&Some(dep)) && !deps[..n].contains(&Some(dep)) && n < 2 {
                deps[n] = Some(dep);
                n += 1;
            }
        }
    }
    ReferencedFrames::from_pair(deps[0], deps[1])
}

fn copy_layer_visible_recon(
    dsp: &nc_dsp::Dsp,
    padding: Option<&mut Padding>,
    coded_last: &Picture,
    out: &mut Picture,
) {
    if let Some(p) = padding {
        copy_visible(dsp, coded_last, &mut p.visible_recon);
        copy_visible(dsp, &p.visible_recon, out);
    } else {
        copy_visible(dsp, coded_last, out);
    }
}
