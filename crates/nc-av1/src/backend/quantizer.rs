//! Quantizer state and quantization: frame and block qindex, delta-q syntax, the
//! chroma offset, rounding, quantizer matrices, zero limits and the trellis.

use super::prediction::Prediction;
use super::residual::{CoeffContexts, PlaneResidual};
use super::{
    AC_Q_PER_SAMPLE_STEP, AV1_STEP_SCALE, Av1Backend, ContextSpan, DELTA_Q_MAX, DELTA_Q_MIN,
    KEY_STEP_SCALE_DENOMINATOR, QINDEX_MAX, QINDEX_MIN, ROUNDING_Q7_ONE, SUPERBLOCK_LOG2,
};
use crate::backend::Av1Params;
use crate::coeff::trellis::{RateModel, TrellisQuantizer};
use crate::coeff::{CoeffCdfs, PlaneType, TxbContext, TypeSyntax, eob_table};
use crate::obu::FrameKind;
use crate::quant::QuantSteps;
use crate::tables::AC_QLOOKUP;
use crate::transform::{ForwardPolicy, TxSize, quantize_coded_from_qm};
use nc_common::{Picture, PlaneIndex};
use nc_dsp::{Av1Quantizer, Av1TxType, Dsp};
use nc_encoder::{Block, CodecBackend, ZeroLimits};

/// What the trellis needs to price one transform block's coefficients.
#[derive(Debug, Clone, Copy)]
pub(super) struct TrellisBlock {
    lambda: f32,
    max_states: usize,
    csf_tilt: f32,
    plane: PlaneType,
    syntax: TypeSyntax,
    /// Where the block's `TxbContext` comes from: plane, its 4x4 position
    /// and side in the context arrays, and whether it fills its block.
    /// Derived only for blocks the plain quantiser leaves coded.
    context: (usize, ContextSpan, bool),
}

impl Av1Backend {
    /// The qindex of a block the engine codes `offset` from the frame
    /// quantizer: its segment's, or the superblock delta's.
    pub(super) fn block_qindex(&self, offset: i16) -> u32 {
        self.segments
            .block_qindex(offset)
            .unwrap_or_else(|| self.delta_q.block_qindex(self.frame_q_idx, offset))
    }

    /// Quantize the following blocks at `q_idx` (`CurrentQIndex`); chroma
    /// adds the frame's `chroma_delta_q`, clamped as the decoder's
    /// `get_dc_quant` does (AV1 §7.12.2).
    pub(super) fn set_block_qindex(&mut self, q_idx: u32) {
        self.block_q_idx = q_idx;
        self.steps = QuantSteps::for_qindex(q_idx);
        self.chroma_steps = QuantSteps::for_qindex(
            (q_idx as i32 + self.chroma_delta_q()).clamp(0, QINDEX_MAX as i32) as u32,
        );
    }

    /// Whether the current block is quantised finer than the frame (a
    /// block-QP refinement, `nc_encoder` `reuse.rs`).
    pub(super) fn coding_from_base_only(&self) -> bool {
        self.spatial
            .as_ref()
            .is_some_and(|sp| sp.current_layer.from_base_only)
    }

    /// The block's quantizer as a fraction of the qindex range, for the
    /// engine's gates.
    pub(super) fn block_relative_quantizer(&self) -> f32 {
        self.block_q_idx as f32 / QINDEX_MAX as f32
    }

    pub(super) fn refining_block(&self) -> bool {
        self.block_q_idx < self.frame_q_idx
    }

    /// [`Self::set_block_qindex`] where `q_idx` differs from the current
    /// one (most blocks of most frames keep the frame quantizer).
    pub(super) fn use_block_qindex(&mut self, q_idx: u32) {
        if q_idx != self.block_q_idx {
            self.set_block_qindex(q_idx);
        }
    }

    /// `read_delta_qindex()` of `block`, coded at `q_idx`, after its `skip`
    /// and `cdef_idx` (AV1 §5.11.5, §5.11.12).
    pub(super) fn write_delta_qindex(&mut self, block: &Block, q_idx: u32, skip: bool) {
        let whole_superblock =
            block.log2_width == SUPERBLOCK_LOG2 && block.log2_height == SUPERBLOCK_LOG2;
        self.delta_q.write(
            &mut self.writer,
            &mut self.cdfs.delta_q,
            q_idx,
            whole_superblock && skip,
        );
    }

    /// The effective offset cached at frame start for quantization and header
    /// syntax, in the range of `delta_q` (su(1+6)).
    pub(super) fn chroma_delta_q(&self) -> i32 {
        self.frame_chroma_delta_q
    }

    /// The frame's `base_q_idx`: a fixed-QP key frame is made finer by the
    /// configured offset (`EncoderConfig::key_qp_offset`) or
    /// `av1.keyframe_step_permille`.
    pub(super) fn frame_qindex(&self, fixed_key: bool) -> u32 {
        if !fixed_key {
            return self.base_q_idx;
        }
        match self.key_qindex_offset {
            Some(offset) => {
                nc_encoder::offset_key_quantizer(self.base_q_idx, offset, QINDEX_MIN, QINDEX_MAX)
            }
            None => scaled_qindex(self.base_q_idx, self.key_step_scale()),
        }
    }

    /// Fixed-QP key-frame quantiser step relative to the inter step.
    fn key_step_scale(&self) -> f64 {
        f64::from(self.params.keyframe_step_permille) / KEY_STEP_SCALE_DENOMINATOR
    }

    /// The trellis inputs of the transform block covering `block` in
    /// `plane`, or `None` while `quant.trellis` is off. `fills_block` is
    /// false for the leaves of a luma transform tree: their `all_zero`
    /// context then reads the neighbour contexts as they stand, before the
    /// earlier leaves of the same tree have written theirs (an
    /// approximation of the coded-block flag's price only).
    pub(super) fn trellis_block(
        &self,
        block: &Block,
        plane: PlaneIndex,
        prediction: &Prediction<'_>,
        fills_block: bool,
    ) -> Option<TrellisBlock> {
        let settings = self
            .trellis
            .filter(|t| t.covers(self.kind == FrameKind::Key))?;
        let p = plane as usize;
        let plane_type = if plane == PlaneIndex::Y {
            PlaneType::Luma
        } else {
            PlaneType::Chroma
        };
        let span = Self::plane_units(block, p);
        // λ is per squared luma step; chroma is quantised at its own
        // (delta-q) step, and keeps the quality that step buys only if its
        // λ scales with it (as x264 and HM scale chroma λ by the chroma QP
        // offset). At the luma λ the trellis crushed chroma: crowd 30
        // frames lost 2.9 dB U PSNR for 0.45 dB Y.
        let plane_scale = match plane_type {
            PlaneType::Luma => 1.0,
            PlaneType::Chroma => {
                let step_ratio = self.chroma_steps.ac as f32 / self.steps.ac as f32;
                settings.chroma_scale? * step_ratio * step_ratio
            }
        };
        Some(TrellisBlock {
            lambda: self.lambda()
                * settings.lambda_scale_for(self.kind == FrameKind::Key)
                * plane_scale,
            max_states: settings.max_states,
            csf_tilt: settings.csf_tilt,
            plane: plane_type,
            syntax: match prediction {
                Prediction::Intra(luma) => TypeSyntax::Intra {
                    dir: luma.intra_dir(),
                    kind: {
                        let shift = u8::from(plane != PlaneIndex::Y);
                        let tx = TxSize::new(block.log2_width - shift, block.log2_height - shift)
                            .expect("supported transform size");
                        self.intra_tx_type(plane, prediction, tx)
                    },
                },
                _ => TypeSyntax::Inter,
            },
            context: (p, span, fills_block),
        })
    }

    pub(super) fn set_rounding(&mut self) {
        let (luma, chroma) = match self.kind {
            FrameKind::Key => (
                self.params.keyframe_rounding_q7,
                self.params.keyframe_rounding_q7,
            ),
            FrameKind::Inter => (
                self.params.inter_rounding_q7,
                self.params.inter_chroma_rounding_q7,
            ),
        };
        self.rounding_q7 = luma.round() as i32;
        self.chroma_rounding_q7 = chroma.round() as i32;
    }

    /// The quantiser of `plane` for transform size `tx` in this frame.
    pub(super) fn plane_quantizer(&self, plane: PlaneIndex, tx: TxSize) -> Av1Quantizer {
        if plane == PlaneIndex::Y {
            self.steps.quantizer(tx, self.rounding_q7)
        } else {
            self.chroma_steps.quantizer(tx, self.chroma_rounding_q7)
        }
    }

    /// The smallest level that survives quantisation at the planned step
    /// past qindex 255 (√ of [`FramePlan::lambda_scale`] times the coded
    /// one): a coefficient needs `(1 − rounding) · planned step`, i.e.
    /// `(1 − rounding) · √scale` coded steps.
    pub(super) fn planned_min_level(&self, plane: PlaneIndex) -> i32 {
        let rounding = if plane == PlaneIndex::Y {
            self.rounding_q7
        } else {
            self.chroma_rounding_q7
        };
        nc_encoder::planned_min_level(
            1.0 - rounding as f32 / ROUNDING_Q7_ONE,
            self.lambda_scale.sqrt(),
        )
    }

    /// The largest orthonormal coefficients of `plane` that quantise to
    /// zero: AV1 transforms scale orthonormal coefficients by 8 (with
    /// `dqDenom` folded into the step), and a level is zero below
    /// `(1 − rounding) · step`. Past qindex 255 the limits follow the
    /// planned step (√ of [`FramePlan::lambda_scale`] times the coded one).
    pub(super) fn zero_limits(&self, plane: PlaneIndex) -> ZeroLimits {
        self.scaled_zero_limits(plane, self.lambda_scale.sqrt())
    }

    /// [`Self::zero_limits`] at the coded step itself, not the planned one:
    /// a coefficient under these quantises to zero whatever the planned
    /// dead zone adds.
    pub(super) fn coded_zero_limits(&self, plane: PlaneIndex) -> ZeroLimits {
        self.scaled_zero_limits(plane, 1.0)
    }

    /// The zero limits of `plane` at `scale` times the coded step.
    fn scaled_zero_limits(&self, plane: PlaneIndex, scale: f32) -> ZeroLimits {
        let (steps, rounding) = if plane == PlaneIndex::Y {
            (&self.steps, self.rounding_q7)
        } else {
            (&self.chroma_steps, self.chroma_rounding_q7)
        };
        let keep = (1.0 - rounding as f32 / ROUNDING_Q7_ONE) * scale;
        let limit = |step: i32| keep * step as f32 / AC_Q_PER_SAMPLE_STEP;
        ZeroLimits {
            dc: limit(steps.dc),
            ac: limit(steps.ac),
        }
    }

    /// Rate–distortion check of a coded inter luma residual: if its
    /// coefficients cost more (λ · bits, priced with the current CDFs) than
    /// the squared error they remove, they are not coded and the luma
    /// reconstruction goes back to the prediction. On blocks whose
    /// prediction error is already tiny (below `skip_bias_energy` · λ per
    /// sample) the test is biased towards skipping as SVT's
    /// `lpd1_blk_skip_luma_rd` is: drop if `pct · D_skip < 100 · (D_coded +
    /// λ·R)`. Coding such residuals often makes the picture *worse*: their
    /// sub-unit mean corrections round to scattered ±1 samples.
    ///
    /// Restricted to near-static blocks (`residual_rd_max_mv`) and to luma.
    /// Quick clips, 10 s IP, PSNR-YUV BD vs svtav1-m12 (fast check):
    /// - the plain check: static −36 points, bodycam −120, low-light 0,
    ///   dashcam +4, crowd +6 (without the vector limit dashcam lost 10
    ///   points; with chroma included every clip got worse);
    /// - the bias at 60% below λ/16: static −11, bodycam −15, crowd +3.7,
    ///   dashcam +1.2, low-light −0.5 (mean −4.3). Unconditional 75% gave
    ///   static −36 but low-light +29 and crowd +12.
    pub(super) fn drop_unprofitable_luma_residual(
        &mut self,
        block: &Block,
        prediction: &Prediction<'_>,
        luma: &mut PlaneResidual,
        recon: &mut Picture,
    ) {
        let Some(distortion) = luma.distortion.as_ref() else {
            return;
        };
        let tx = luma.tx;
        let span = Self::plane_units(block, 0);
        let (above_ctx, left_ctx) = self.context_slices(0, span);
        let ctx = TxbContext::derive(PlaneType::Luma, true, above_ctx, left_ctx);
        let levels = &self.scratch.levels[0][..tx.coded_area()];
        let coefficient_bits = distortion.coefficient_bits.unwrap_or_else(|| {
            if self.params.coeff_rate_linear >= 0.5 {
                self.cdfs.coeff.eob_linear_bits(tx, ctx, luma.eob)
            } else {
                self.cdfs.coeff.cost(
                    tx,
                    PlaneType::Luma,
                    TypeSyntax::Inter,
                    ctx,
                    levels,
                    luma.eob,
                ) - self.cdfs.coeff.uncoded_bits(tx, ctx)
            }
        });
        let lambda = self.lambda();
        let area = (block.size() * block.size()) as f32;
        let skip_distortion = distortion.sse_predicted as f32;
        let pct = if skip_distortion < self.params.skip_bias_energy * lambda * area {
            self.params.skip_bias_pct
        } else {
            100.0
        };
        let coded_cost = distortion.sse_coded as f32 + lambda * coefficient_bits;
        if pct * skip_distortion < 100.0 * coded_cost {
            // The reconstruction holds prediction + residual: predict again.
            self.predict_plane(block, PlaneIndex::Y, prediction, recon);
            luma.eob = 0;
            luma.distortion = None;
        }
    }
}

/// The plain quantiser counts nonzeros; the trellis already knows the
/// last coded scan position.
pub(super) enum QuantizedBlock {
    Count(u32),
    EndOfBlock(usize),
}

/// Quantisation matrix weights for `plane`, `tx`, and `kind` (AV1 §7.12.3), or
/// `None` when the frame or plane uses flat level 15, the block is lossless, or
/// the transform type is not two-dimensional (`PlaneTxType >= IDTX`).
pub(super) fn quantizer_matrix(
    frame_qm: Option<[u8; 2]>,
    plane: PlaneIndex,
    tx: TxSize,
    kind: Av1TxType,
    lossless: bool,
) -> Option<&'static [u8]> {
    if lossless || (kind as u8) >= (Av1TxType::Idtx as u8) {
        return None;
    }
    let levels = frame_qm?;
    let level = if plane == PlaneIndex::Y {
        levels[0]
    } else {
        levels[1]
    };
    nc_dsp::quantizer_matrix::matrix(
        level,
        plane != PlaneIndex::Y,
        (tx.width_log2() - 2, tx.height_log2() - 2),
    )
}

/// Frame quantisation matrix levels `[qm_y, qm_u]` (AV1 §7.12.3), interpolated
/// linearly with `q_idx` as SVT-AV1 / libaom `aom_get_qmlevel`; `None` when
/// both planes resolve to flat level 15.
pub(super) fn frame_qm_levels(q_idx: u32, params: &Av1Params) -> Option<[u8; 2]> {
    const FLAT_QM: u8 = 15;
    let level = |v: f32| v.round() as u8;
    let luma = (level(params.qm_min), level(params.qm_max));
    let chroma = (level(params.qm_chroma_min), level(params.qm_chroma_max));
    let pick = |(first, last): (u8, u8)| -> u8 {
        let first = first.min(FLAT_QM);
        let last = last.min(FLAT_QM);
        if first == last {
            return first;
        }
        let (lo, hi) = (u32::from(first.min(last)), u32::from(first.max(last)));
        let step = (q_idx.min(255) * (hi + 1 - lo)) / 256;
        if first < last {
            (lo + step).min(u32::from(FLAT_QM)) as u8
        } else {
            (hi - step).min(u32::from(FLAT_QM)) as u8
        }
    };
    let qm_y = pick(luma);
    let qm_u = pick(chroma);
    (qm_y < FLAT_QM || qm_u < FLAT_QM).then_some([qm_y, qm_u])
}

/// Trellis quantisation (`quant.trellis`) of one transform block's forward
/// coefficients `coeffs` into `levels`, priced with `cdfs` as they stand.
/// Returns the end of block.
#[allow(clippy::too_many_arguments)]
pub(super) fn trellis_quantize(
    dsp: &Dsp,
    (cdfs, contexts): (&mut CoeffCdfs, &CoeffContexts),
    trellis: &mut TrellisQuantizer,
    block: TrellisBlock,
    tx: TxSize,
    policy: ForwardPolicy,
    quantizer: &Av1Quantizer,
    matrix: Option<&[u8]>,
    coeffs: &[i16],
    levels: &mut [i16],
) -> usize {
    let nonzero = quantize_coded_from_qm(dsp, policy, tx, coeffs, quantizer, matrix, levels);
    let eob = quantized_eob(dsp, tx, levels, nonzero, policy);
    if eob == 0 {
        return 0;
    }
    let (p, span, fills_block) = block.context;
    let (above, left) = contexts.slices(p, span);
    let ctx = TxbContext::derive(block.plane, fills_block, above, left);
    let mut model = RateModel::new(cdfs, tx, block.plane, block.syntax, ctx, coeffs[0] < 0);
    let (lambda, states, csf_tilt) = (block.lambda, block.max_states, block.csf_tilt);
    trellis.quantize(
        &mut model, coeffs, quantizer, matrix, lambda, states, csf_tilt, levels, eob,
    )
}

/// End of block of `levels` with `nonzero` nonzero levels, quantised from
/// a forward transform under `policy` (so zero past its
/// [`ForwardPolicy::coded_prefix`]): the shared end-of-block kernel over
/// the scan's table (`Dsp::end_of_block`) on the prefix, after the exact
/// shortcuts for an empty or DC-only block.
pub(super) fn quantized_eob(
    dsp: &Dsp,
    tx: TxSize,
    levels: &[i16],
    nonzero: u32,
    policy: ForwardPolicy,
) -> usize {
    if nonzero == 0 {
        0
    } else if nonzero == 1 && levels[0] != 0 {
        1
    } else {
        let prefix = policy.coded_prefix(tx);
        dsp.end_of_block(&levels[..prefix], &eob_table(tx)[..prefix])
    }
}

/// The `base_q_idx` whose AC quantiser step is closest to, without going
/// below, `scale` times that of `base_q_idx` (SVT-AV1 / libaom
/// `compute_qdelta`), never below the encoder's minimum.
pub(super) fn scaled_qindex(base_q_idx: u32, scale: f64) -> u32 {
    let last = AC_QLOOKUP.len() as u32 - 1;
    let step = |q: u32| f64::from(AC_QLOOKUP[q as usize]);
    nc_encoder::scaled_quantizer(0..=last, step, base_q_idx, scale)
        .unwrap_or(last)
        .max(QINDEX_MIN)
}

/// The `delta_q` that puts the chroma AC step of frame qindex `q_idx`
/// nearest the engine chroma policy's step (`nc_encoder::chroma_policy`;
/// AV1 8-bit steps are 8x the H.264-style sample step).
pub(super) fn policy_chroma_delta(
    policy: nc_encoder::chroma_policy::ChromaPolicy,
    q_idx: u32,
) -> i32 {
    let ac = |q: i32| f64::from(QuantSteps::for_qindex(q.clamp(0, QINDEX_MAX as i32) as u32).ac);
    policy.closest_step_delta(DELTA_Q_MIN..=DELTA_Q_MAX, AV1_STEP_SCALE, |d| {
        ac(q_idx as i32 + d)
    })
}
