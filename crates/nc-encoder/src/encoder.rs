//! The frame loop: drives a [`CodecBackend`] over every frame and block.
//!
//! Per frame: choose the frame type (a key frame every `intra_period`
//! frames, inter frames in between when the backend supports them), run
//! source analysis (motion search against the previous *source* frame),
//! walk the partition, decide each leaf's mode, and keep the reconstruction
//! as the next frame's reference.

use nc_analysis::preanalysis::PreAnalysis;
use nc_analysis::{Analyzer, MotionAnalysis};
use nc_common::{Picture, PlaneIndex};
use nc_dsp::Dsp;

use crate::backend::{BlockDecision, CodecBackend, FramePlan, FrameType, PredictionMode};
use crate::config::{Codec, ConfigError, EncoderConfig};
use crate::decision::{choose_inter_mode, is_static};
use crate::layer::LayerPosition;
use crate::mv::Mv;
use crate::params::{AnalysisParams, DecisionParams, PlannerParams, RateParams, engine_specs};
use crate::partition::{Block, should_split};
use crate::partition_plan::{Partition, Planner};
use crate::qp_cadence::{QpCadence, nearest_quantizer, step_ratio};
use crate::rate_control::{
    Complexity, RateControlConfig, RateControlError, RateControlStats, RateController,
};

/// Border kept around reconstructions. Prediction clamps reference
/// coordinates itself, so this only needs to cover the codecs' own
/// interpolation reach when they read borders directly.
const RECON_BORDER: usize = 64;

/// What the encoder knows about a frame it produced, without parsing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameMetadata {
    /// Index in coding (= display) order.
    pub index: u64,
    /// Frame type.
    pub frame_type: FrameType,
    /// Requested frame quantizer in the codec's native scale. Fixed-QP keys
    /// may apply a backend quality boost; under rate control this is actual QP.
    pub quantizer: u32,
}

/// One coded frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    /// The bitstream unit (AV1 temporal unit / H.264, HEVC access unit).
    pub data: Vec<u8>,
    /// Per-frame metadata for transports and diagnostics.
    pub metadata: FrameMetadata,
}

/// The encoder: configuration, a codec backend and the reconstructions.
#[derive(Debug)]
pub struct Encoder<B: CodecBackend> {
    config: EncoderConfig,
    backend: B,
    /// Coded picture size ([`CodecBackend::coded_size`]); the partition walk
    /// covers this, not just the visible picture.
    coded_width: usize,
    coded_height: usize,
    /// The frame being coded.
    recon: Picture,
    /// The previous frame's reconstruction: the reference of inter frames,
    /// and what [`Encoder::reconstruction`] returns between frames.
    reference: Picture,
    /// Present only when the coded size exceeds the visible size: the source
    /// padded to the coded size, and the visible part of the reconstruction.
    padding: Option<Padding>,
    /// Source analysis; `None` when the backend codes intra frames only or
    /// the picture is too small for the analysis pyramid (motion search then
    /// falls back to the zero vector).
    analyzer: Option<Analyzer>,
    /// Without an analyzer: the buffer [`Encoder::source_mut`] hands out.
    input: Option<Picture>,
    /// Pixel kernels for mode decision.
    dsp: Dsp,
    next_index: u64,
    /// Index of the most recent key frame: the origin of the QP cadence.
    last_key_index: u64,
    /// Quantizer step of every native quantizer, for step-domain QP offsets.
    quantizer_steps: Vec<f64>,
    /// Pseudo-layer QP offsets of inter frames (flat by default).
    cadence: QpCadence,
    rate_control: Option<RateController>,
    force_keyframe: bool,
    /// Scratch list of candidate vectors, reused for every inter block.
    mv_candidates: Vec<Mv>,
    /// Tunable partition-planner parameters.
    planner_params: PlannerParams,
    /// Tunable mode-decision parameters.
    decision_params: DecisionParams,
    /// `decision_params` as adjusted for the frame being coded (cadence).
    frame_decision_params: DecisionParams,
}

/// Buffers needed when the codec codes a padded picture.
#[derive(Debug)]
struct Padding {
    source: Picture,
    visible_recon: Picture,
}

impl<B: CodecBackend> Encoder<B> {
    /// Create an encoder for `config`.
    ///
    /// # Errors
    ///
    /// A [`ConfigError`] if the engine or the backend rejects the settings.
    pub fn new(mut config: EncoderConfig) -> Result<Self, ConfigError> {
        config.params = config.params.layered_over(B::DEFAULT_PARAMS);
        if config.frame_rate.num == 0 || config.frame_rate.den == 0 {
            return Err(ConfigError::FrameRate);
        }
        if config.intra_period == 0 {
            return Err(ConfigError::IntraPeriod);
        }
        config
            .params
            .validate(&[engine_specs(), B::PARAM_SPECS.to_vec()].concat())
            .map_err(ConfigError::Param)?;
        let planner_params = PlannerParams::from_overrides(&config.params);
        let decision_params = DecisionParams::from_overrides(&config.params);
        let backend = B::new(&config)?;
        let multiple = 1usize << backend.min_block_log2();
        let (coded_width, coded_height) = backend.coded_size(config.width, config.height);
        let dims_ok = |d: usize| d > 0 && d.is_multiple_of(multiple);
        if config.width == 0
            || config.height == 0
            || !dims_ok(coded_width)
            || !dims_ok(coded_height)
        {
            return Err(ConfigError::Dimensions {
                width: config.width,
                height: config.height,
                multiple,
            });
        }
        if config.block_log2 < backend.min_block_log2()
            || config.block_log2 > backend.superblock_log2()
        {
            return Err(ConfigError::BlockSize(config.block_log2));
        }
        let bad_dims = |_| ConfigError::Dimensions {
            width: config.width,
            height: config.height,
            multiple,
        };
        let recon = Picture::new(coded_width, coded_height, RECON_BORDER).map_err(bad_dims)?;
        let reference = Picture::new(coded_width, coded_height, RECON_BORDER).map_err(bad_dims)?;
        let padding = if (coded_width, coded_height) == (config.width, config.height) {
            None
        } else {
            Some(Padding {
                source: Picture::new(coded_width, coded_height, 0).map_err(bad_dims)?,
                visible_recon: Picture::new(config.width, config.height, 0).map_err(bad_dims)?,
            })
        };
        let quantizer_steps = (0..=max_quantizer(config.codec))
            .map(|q| backend.rate_control_quantizer_step(q))
            .collect();
        let cadence = QpCadence::from_params(&RateParams::from_overrides(&config.params));
        let analyzer = if backend.supports_inter() {
            Analyzer::new(config.width, config.height, Dsp::new())
                .ok()
                .map(|mut analyzer| {
                    let search = AnalysisParams::from_overrides(&config.params).search_config();
                    analyzer.set_search_config(search);
                    analyzer
                })
        } else {
            None
        };
        let input = if analyzer.is_none() {
            Some(Picture::new(config.width, config.height, 0).map_err(bad_dims)?)
        } else {
            None
        };
        Ok(Self {
            config,
            backend,
            coded_width,
            coded_height,
            recon,
            reference,
            padding,
            analyzer,
            input,
            dsp: Dsp::new(),
            next_index: 0,
            last_key_index: 0,
            quantizer_steps,
            cadence,
            rate_control: None,
            force_keyframe: false,
            mv_candidates: Vec::with_capacity(8),
            planner_params,
            decision_params,
            frame_decision_params: decision_params,
        })
    }

    /// The configuration in use.
    #[must_use]
    pub fn config(&self) -> &EncoderConfig {
        &self.config
    }

    /// The reconstruction of the most recently encoded frame: exactly what a
    /// conforming decoder outputs for it (the visible picture, after any
    /// cropping).
    #[must_use]
    pub fn reconstruction(&self) -> &Picture {
        self.padding
            .as_ref()
            .map_or(&self.reference, |p| &p.visible_recon)
    }

    /// Enable or update rate control without resetting references or learned rate models.
    /// # Errors
    /// Rejects invalid targets, buffers or actual codec quantizer bounds.
    pub fn set_rate_control(&mut self, config: RateControlConfig) -> Result<(), RateControlError> {
        if let Some(controller) = self.rate_control.as_mut() {
            controller.reconfigure(config)?;
        } else {
            let steps = self.quantizer_steps.clone();
            self.rate_control = Some(RateController::new(
                config,
                self.config.codec,
                self.config.frame_rate,
                self.config.intra_period,
                self.config.quantizer,
                steps,
                self.config.width * self.config.height,
                self.cadence,
            )?);
        }
        self.backend.set_rate_control_enabled(true);
        Ok(())
    }

    /// Restore fixed-QP operation and its configured keyframe quality boost.
    pub fn disable_rate_control(&mut self) {
        self.rate_control = None;
        self.backend.set_rate_control_enabled(false);
    }

    /// Packet feedback and VBV statistics, or `None` in fixed-QP mode.
    #[must_use]
    pub fn rate_control_stats(&self) -> Option<RateControlStats> {
        self.rate_control.as_ref().map(RateController::stats)
    }

    /// Request an intra refresh on the next input frame, without resetting RC history.
    pub fn request_keyframe(&mut self) {
        self.force_keyframe = true;
    }

    fn frame_plan(
        &mut self,
        index: u64,
        frame_type: FrameType,
        pre: Option<&PreAnalysis>,
    ) -> FramePlan {
        let quantizer = if let Some(controller) = self.rate_control.as_mut() {
            // Reuse this frame's existing8x8 statistics; no lookahead/pixel pass.
            let hint = Complexity::from_preanalysis(pre);
            controller.select(
                frame_type == FrameType::Key,
                index,
                hint,
                LayerPosition::FLAT,
            )
        } else if frame_type == FrameType::Inter && !self.cadence.is_flat() {
            let role = self.cadence.role(index - self.last_key_index);
            let strength = self
                .cadence
                .strength(pre.map_or(0., |p| f64::from(p.static_fraction)));
            let step = self.quantizer_steps[self.config.quantizer as usize]
                * step_ratio(self.cadence.offset(role, strength));
            let bounds = (
                min_quantizer(self.config.codec),
                max_quantizer(self.config.codec),
            );
            nearest_quantizer(&self.quantizer_steps, bounds, step)
        } else {
            self.config.quantizer
        };
        FramePlan {
            index,
            frame_type,
            quantizer,
        }
    }

    /// Encode one frame. `source` must match the configured dimensions.
    pub fn encode(&mut self, source: &Picture) -> EncodedFrame {
        assert_eq!(
            (source.width(), source.height()),
            (self.config.width, self.config.height),
            "source picture does not match the encoder configuration"
        );
        self.encode_frame(Some(source))
    }

    /// The picture the next source frame can be written into (its visible
    /// area) before [`Encoder::encode_written`]. This saves the copy that
    /// [`Encoder::encode`] makes into the analyzer's bordered buffer (about
    /// 1% of HEVC encode time on the Jetson).
    pub fn source_mut(&mut self) -> &mut Picture {
        match (&mut self.analyzer, &mut self.input) {
            (Some(analyzer), _) => analyzer.next_frame_mut(),
            (None, Some(input)) => input,
            (None, None) => unreachable!("an encoder without an analyzer owns an input buffer"),
        }
    }

    /// Encode the frame written into [`Encoder::source_mut`].
    pub fn encode_written(&mut self) -> EncodedFrame {
        self.encode_frame(None)
    }

    /// Encode `input`, or the frame written into [`Encoder::source_mut`].
    #[allow(clippy::too_many_lines)]
    fn encode_frame(&mut self, input: Option<&Picture>) -> EncodedFrame {
        let index = self.next_index;
        self.next_index += 1;
        let forced = std::mem::take(&mut self.force_keyframe);
        let frame_type = if !forced
            && self.backend.supports_inter()
            && !index.is_multiple_of(u64::from(self.config.intra_period))
        {
            FrameType::Inter
        } else {
            FrameType::Key
        };
        if frame_type == FrameType::Key {
            self.last_key_index = index;
        }
        // Analysis runs on every frame (key frames included) so that the
        // next frame always has its predecessor to search against. The
        // analyzer is moved out of `self` for the frame so its results can
        // be borrowed while the partition walk mutates the encoder.
        let mut analyzer = self.analyzer.take();
        let own_input = self.input.take();
        if let Some(a) = analyzer.as_mut() {
            match input {
                Some(source) => a.analyze(source),
                None => a.analyze_written(),
            };
        }
        let analysis = analyzer.as_ref().and_then(Analyzer::analysis);
        // With an analyzer the source is its copy of the frame (the same
        // visible samples as `input`).
        let source = match (analyzer.as_ref(), input) {
            (Some(a), _) => a.frame(),
            (None, Some(source)) => source,
            (None, None) => own_input
                .as_ref()
                .expect("an input buffer without an analyzer"),
        };
        let motion = analysis.and_then(|a| a.motion.as_ref());
        // Static detection compares with the previous source frame, so it
        // means nothing on the first frame.
        let pre = analysis.filter(|a| a.motion.is_some()).map(|a| &a.pre);

        let plan = self.frame_plan(index, frame_type, analysis.map(|a| &a.pre));

        // The coded source: the input itself, or a padded copy of it.
        let mut padding = self.padding.take();
        let coded_source = match padding.as_mut() {
            Some(p) => {
                copy_padded(source, &mut p.source);
                &p.source
            }
            None => source,
        };
        let inter = (frame_type == FrameType::Inter).then_some(FrameInputs { motion, pre });
        // SVT's flat-IPP pseudo-layer cadence: every `base_period`th frame
        // is a "base" frame, which may get a lower decision/planner λ.
        let (mut decision_params, mut planner_params) = (self.decision_params, self.planner_params);
        let period = (self.decision_params.base_period.round() as u64).max(1);
        if index.is_multiple_of(period) {
            decision_params.lambda_scale *= decision_params.base_lambda_scale;
            planner_params.lambda_scale *= decision_params.base_lambda_scale;
        }
        // A changed search can fit sensor noise rather than real motion.
        // The noise estimate already exists; apply this content gate once per
        // frame, preserving the legacy search when the configured limit wins.
        if analysis.is_some_and(|a| a.noise_sigma > decision_params.subpel_walk_max_noise_sigma) {
            decision_params.subpel_walk = 0.0;
        }
        self.frame_decision_params = decision_params;

        self.backend
            .set_noise_sigma(analysis.map_or(0.0, |a| a.noise_sigma));
        self.backend.begin_frame(&plan);
        let sb_log2 = self.backend.superblock_log2();
        let sb = 1usize << sb_log2;
        for y in (0..self.coded_height).step_by(sb) {
            for x in (0..self.coded_width).step_by(sb) {
                self.backend.begin_superblock(x, y);
                let sb = Block {
                    x,
                    y,
                    log2_size: sb_log2,
                };
                // Inter frames choose their partition per superblock first
                // (VLPD0); key frames code the configured fixed size, or
                // with `planner.intra_plan` a variance-planned one. A
                // superblock that cannot be split (H.264 macroblocks) has
                // nothing to plan.
                let splittable = sb_log2 > self.backend.min_block_log2();
                let planner = |motion, pre| Planner {
                    dsp: &self.dsp,
                    backend: &self.backend,
                    source: coded_source,
                    reference: &self.reference,
                    motion,
                    pre,
                    width: self.coded_width,
                    height: self.coded_height,
                    params: &planner_params,
                };
                let plan = match inter.as_ref() {
                    Some(frame) if splittable => Some(planner(frame.motion, frame.pre).plan(sb)),
                    None if splittable && self.planner_params.intra_plan >= 0.5 => {
                        Some(planner(None, None).plan_intra(sb))
                    }
                    _ => None,
                };
                self.code_node(sb, plan.as_ref(), coded_source, inter.as_ref());
            }
        }
        self.backend.filter_frame(coded_source, &mut self.recon);
        let data = self.backend.end_frame();
        if let Some(controller) = self.rate_control.as_mut() {
            controller.feedback((data.len() as u64).saturating_mul(8));
        }
        self.analyzer = analyzer;
        self.input = own_input;
        self.recon.extend_borders();
        std::mem::swap(&mut self.recon, &mut self.reference);
        if let Some(p) = padding.as_mut() {
            copy_visible(&self.reference, &mut p.visible_recon);
        }
        self.padding = padding;
        EncodedFrame {
            data,
            metadata: FrameMetadata {
                index: plan.index,
                frame_type: plan.frame_type,
                quantizer: plan.quantizer,
            },
        }
    }

    /// Depth-first partition walk of one node, following `plan` where there
    /// is one (inter frames) and the fixed configured size otherwise. `inter`
    /// is `Some` on inter frames.
    fn code_node(
        &mut self,
        node: Block,
        plan: Option<&Partition>,
        source: &Picture,
        inter: Option<&FrameInputs<'_>>,
    ) {
        let (width, height) = (self.coded_width, self.coded_height);
        if node.x >= width || node.y >= height {
            return; // entirely outside the frame: no syntax in any codec
        }
        let children = match plan {
            Some(Partition::Split(children)) => Some(Some(children)),
            Some(Partition::Leaf(_)) => None,
            None => should_split(
                &node,
                self.config.block_log2,
                self.backend.min_block_log2(),
                width,
                height,
            )
            .then_some(None),
        };
        self.backend.write_partition(&node, children.is_some());
        let planned = match plan {
            Some(Partition::Leaf(stats)) => stats.as_ref(),
            _ => None,
        };
        if let Some(child_plans) = children {
            for (i, child) in node.quadrants().into_iter().enumerate() {
                self.code_node(child, child_plans.map(|c| &c[i]), source, inter);
            }
            return;
        }
        let (mode, reference) = match inter {
            None => (PredictionMode::IntraDc, None),
            Some(frame) => {
                let skip_vector = self.backend.skip_vector(&node);
                if let Some(skip) = skip_vector
                    && frame.pre.is_some_and(|pre| is_static(pre, &node))
                    && self
                        .backend
                        .try_static_skip(&node, source, &self.reference, &mut self.recon)
                {
                    self.backend.encode_block(
                        &node,
                        &BlockDecision {
                            mode: PredictionMode::Inter(skip),
                        },
                        source,
                        Some(&self.reference),
                        &mut self.recon,
                    );
                    return;
                }
                let search_mv = search_vector(frame.motion, &node);
                let choice = choose_inter_mode(
                    &self.dsp,
                    &mut self.backend,
                    &node,
                    source,
                    &self.reference,
                    search_mv,
                    planned,
                    &mut self.mv_candidates,
                    skip_vector,
                    &self.frame_decision_params,
                );
                if node.log2_size > SUB_BLOCK_LOG2 {
                    let mut vectors = [Mv::ZERO; MAX_SUB_BLOCKS];
                    let count = sub_block_vectors(frame.motion, &node, &mut vectors);
                    self.backend.sub_block_motion(&node, &vectors[..count]);
                }
                (choice.mode, Some(&self.reference))
            }
        };
        self.backend.encode_block(
            &node,
            &BlockDecision { mode },
            source,
            reference,
            &mut self.recon,
        );
    }
}

/// log2 of the sub-blocks whose search vectors
/// [`CodecBackend::sub_block_motion`] reports (the analysis's 8x8 field).
const SUB_BLOCK_LOG2: u8 = 3;
/// Sub-blocks of the largest (64x64) block.
const MAX_SUB_BLOCKS: usize = 64;

/// The fine (8x8) search vectors of the sub-blocks of `block`, raster order,
/// written to the front of `out`; returns how many. Zero where no search
/// result exists.
fn sub_block_vectors(motion: Option<&MotionAnalysis>, block: &Block, out: &mut [Mv]) -> usize {
    let per_side = block.size() >> SUB_BLOCK_LOG2;
    let (col0, row0) = (block.x >> SUB_BLOCK_LOG2, block.y >> SUB_BLOCK_LOG2);
    let out = &mut out[..per_side * per_side];
    out.fill(Mv::ZERO);
    let Some(motion) = motion else {
        return per_side * per_side;
    };
    // Whole rows of the field at a time: a per-cell `try_get` cost ~47
    // instructions per sub-block (~0.6M per static 1080x720 P frame).
    for (r, out_row) in out.chunks_exact_mut(per_side).enumerate() {
        let cells = motion.fine.row_run(col0, row0 + r, per_side);
        for (v, b) in out_row.iter_mut().zip(cells) {
            *v = Mv::from_full_pel(i32::from(b.mv.x), i32::from(b.mv.y));
        }
    }
    per_side * per_side
}

/// Per-frame inputs to the inter-frame block decision.
#[derive(Debug, Clone, Copy)]
struct FrameInputs<'a> {
    /// Motion search against the previous source frame (`None` without an
    /// analyzer or on the first frame).
    motion: Option<&'a MotionAnalysis>,
    /// Pre-analysis (static map) against the previous source frame; `None`
    /// on the first frame or without an analyzer.
    pre: Option<&'a PreAnalysis>,
}

/// The motion search's whole-sample vector for `block`: the field matching
/// the block size (8x8 fine field, or the 16/32/64 aggregated fields). Zero
/// where no search result exists (no analysis, or a block in the padded area
/// outside the visible picture).
pub(crate) fn search_vector(motion: Option<&MotionAnalysis>, block: &Block) -> Mv {
    let Some(motion) = motion else {
        return Mv::ZERO;
    };
    let size = block.size();
    let (col, row) = ((block.x / size) as isize, (block.y / size) as isize);
    let mv = match block.log2_size {
        3 => motion.fine.try_get(col, row).map(|b| b.mv),
        4..=6 => motion.aggregated[usize::from(block.log2_size - 4)]
            .blocks
            .try_get(col, row)
            .map(|b| b.mv),
        _ => None,
    };
    mv.map_or(Mv::ZERO, |v| {
        Mv::from_full_pel(i32::from(v.x), i32::from(v.y))
    })
}

/// Copy `src` into the larger `dst`, filling the extra columns and rows by
/// repeating the last visible sample (what the padded area should look like
/// to keep its residual small; it is cropped away after decoding).
fn copy_padded(src: &Picture, dst: &mut Picture) {
    for index in PlaneIndex::ALL {
        let from = src.plane(index).view();
        let mut to = dst.plane_mut(index).view_mut();
        let (w, h) = (from.width(), from.height());
        for y in 0..to.height() {
            let row = from.row(y.min(h - 1));
            let out = to.row_mut(y);
            out[..w].copy_from_slice(row);
            let last = row[w - 1];
            out[w..].fill(last);
        }
    }
}

/// Copy the top-left (visible) part of `src` into the smaller `dst`.
fn copy_visible(src: &Picture, dst: &mut Picture) {
    for index in PlaneIndex::ALL {
        let from = src.plane(index).view();
        let mut to = dst.plane_mut(index).view_mut();
        let w = to.width();
        for y in 0..to.height() {
            to.row_mut(y).copy_from_slice(&from.row(y)[..w]);
        }
    }
}

/// Largest native quantizer: AV1 qindex 255, H.264/HEVC QP 51.
const fn max_quantizer(codec: Codec) -> u32 {
    match codec {
        Codec::Av1 => 255,
        _ => 51,
    }
}

/// Smallest lossy native quantizer (AV1 qindex 0 is lossless coding).
const fn min_quantizer(codec: Codec) -> u32 {
    match codec {
        Codec::Av1 => 1,
        _ => 0,
    }
}
