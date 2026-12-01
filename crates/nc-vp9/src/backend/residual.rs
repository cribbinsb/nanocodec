//! Residual coding: transforms, quantization with the trellis, the coded
//! residuals of inter, intra and replayed blocks, token bits and writing, and
//! the distortion measures the choices weigh.

use super::residual_skip::{ResidualDrop, TrialPlanes};
use super::{CHROMA_DELTA_LIMIT, INTER_ROUNDING_DIVISOR, TX_UNIT_LOG2, Vp9Backend};
use crate::coeff::Model;
use crate::contexts::EntropyContexts;
use crate::probs::FrameContext;
use crate::recon::TxBlock;
use crate::transform::{Rounding, TxSize};
use crate::types::{IntraMode, MI_LOG2, uv_tx_size};
use crate::{coeff, recon, transform};
use nc_common::{Picture, PlaneIndex, PlaneView};
use nc_encoder::{Block, CodecBackend, QuantParams};

/// One coded transform block's levels, kept until its tokens are written.
/// Compact (16 bytes): trial saves and restores copy every block's.
#[derive(Clone, Copy)]
pub(super) struct CodedTx {
    pub(super) plane: PlaneIndex,
    tx: TxSize,
    ty: transform::TxType,
    pub(super) eob_nonzero: bool,
    /// End of block of the levels (0 without them), found once for the
    /// rate estimate and the token writer.
    eob: u16,
    /// Top-left in 4x4 units of the plane (the coefficient-context grid).
    unit: (u16, u16),
    levels_offset: u32,
}

impl CodedTx {
    /// A block without levels to code.
    fn uncoded(block: &TxBlock, ty: transform::TxType, levels_offset: usize) -> Self {
        Self::new(block, ty, 0, levels_offset)
    }

    /// A block whose levels in scratch have the given end of block.
    pub(super) fn new(
        block: &TxBlock,
        ty: transform::TxType,
        eob: usize,
        levels_offset: usize,
    ) -> Self {
        let unit = |sample: usize| u16::try_from(sample >> 2).expect("VP9 frames fit 16-bit units");
        Self {
            plane: block.plane,
            tx: block.tx,
            ty,
            eob_nonzero: eob != 0,
            eob: u16::try_from(eob).expect("end of block fits 1024"),
            unit: (unit(block.x), unit(block.y)),
            levels_offset: u32::try_from(levels_offset).expect("per-block levels fit 32 bits"),
        }
    }

    /// Code no levels after all (the block is coded as skipped).
    pub(super) fn drop_levels(&mut self) {
        self.eob_nonzero = false;
        self.eob = 0;
    }

    /// The coefficient probability model of the block.
    fn model(&self, inter: bool) -> Model {
        Model::of(self.plane, self.tx, self.ty, inter)
    }

    /// The block's levels in the scratch buffer.
    pub(super) fn levels(&self) -> std::ops::Range<usize> {
        let start = self.levels_offset as usize;
        start..start + self.tx.area()
    }

    fn units(&self) -> (usize, usize) {
        (usize::from(self.unit.0), usize::from(self.unit.1))
    }
}

/// The registered trellis controls (`nc_encoder::QuantParams`) and the
/// search's buffers.
#[derive(Debug)]
pub(super) struct Vp9Trellis {
    settings: nc_encoder::TrellisSettings,
    search: coeff::trellis::TrellisQuantizer,
}

impl Vp9Trellis {
    /// Trellis-quantise the levels of `tx_block` (transform type `ty` of
    /// an inter or intra block, in a key frame or not) from its
    /// `coefficients`, starting from the plain quantiser's `levels` (some
    /// nonzero) and priced with the frame's probabilities and the
    /// neighbours' nonzero contexts as they stand. Returns the new end of
    /// block.
    fn quantize(
        &mut self,
        dsp: &nc_dsp::Dsp,
        (fc, contexts, tx_block, inter, key): (
            &FrameContext,
            &EntropyContexts,
            &TxBlock,
            bool,
            bool,
        ),
        ty: transform::TxType,
        (lambda, coefficients, steps): (f32, &[i16], transform::Steps),
        levels: (&mut [i32], Option<usize>),
    ) -> usize {
        let model = Model::of(tx_block.plane, tx_block.tx, ty, inter);
        let probs = &fc.coef[model.tx as usize][model.plane as usize][usize::from(model.inter)];
        let ctx = contexts.coefficient(
            tx_block.plane,
            tx_block.x >> TX_UNIT_LOG2,
            tx_block.y >> TX_UNIT_LOG2,
            model.tx,
        );
        let mut rates = coeff::trellis::RateModel::new(model, probs, ctx);
        self.search.quantize(
            dsp,
            &mut rates,
            coefficients,
            steps,
            (
                lambda,
                self.settings.states_for(key),
                self.settings.csf_tilt,
            ),
            levels,
        )
    }

    pub(super) fn from_params(quant: &QuantParams) -> Option<Self> {
        nc_encoder::TrellisSettings::from_params(quant).map(|settings| Self {
            settings,
            search: coeff::trellis::TrellisQuantizer::default(),
        })
    }
}

impl std::fmt::Debug for Vp9Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vp9Backend")
            .field("header", &self.header)
            .finish_non_exhaustive()
    }
}

impl Vp9Backend {
    /// Keep the coded state of the current transform-size trial (its
    /// reconstruction, levels and transform blocks) as the best so far.
    /// Only the `planes` the next trial recodes are kept: the others stay
    /// as they are in `recon` and the level buffer.
    fn save_best_trial(&mut self, block: &Block, recon: &Picture, planes: TrialPlanes) {
        let scratch = &mut self.scratch;
        copy_block_out(&self.dsp, block, recon, &mut scratch.best_recon, planes);
        let used = trial_levels(block, planes);
        scratch.best_levels[..used].copy_from_slice(&scratch.levels[..used]);
        scratch.best_coded.clone_from(&scratch.coded);
    }

    /// Return to the trial kept by [`Self::save_best_trial`] without coding
    /// it again.
    /// `planes` are the ones the save kept (the failed trial's).
    fn restore_best_trial(&mut self, block: &Block, recon: &mut Picture, planes: TrialPlanes) {
        let scratch = &mut self.scratch;
        copy_block_in(&self.dsp, block, &scratch.best_recon, recon, planes);
        let used = trial_levels(block, planes);
        scratch.levels[..used].copy_from_slice(&scratch.best_levels[..used]);
        scratch.coded.clone_from(&scratch.best_coded);
    }

    /// Estimated token bits of the coded transform blocks (current
    /// probabilities and contexts; inter models).
    pub(super) fn token_bits(&self, inter: bool) -> f32 {
        let per_level = self.params.residual_bits_per_level;
        if inter && per_level > 0.0 {
            return per_level * self.level_magnitude_sum() as f32;
        }
        self.scratch
            .coded
            .iter()
            .filter(|c| c.eob_nonzero)
            .map(|coded| {
                let model = coded.model(inter);
                let probs =
                    &self.context.coef[coded.tx as usize][model.plane as usize][usize::from(inter)];
                let (ux, uy) = coded.units();
                let ctx = self
                    .grids
                    .contexts
                    .coefficient(coded.plane, ux, uy, coded.tx);
                let levels = &self.scratch.levels[coded.levels()];
                coeff::cost((levels, usize::from(coded.eob)), model, probs, ctx)
            })
            .sum()
    }

    /// Speed heuristic (`vp9.residual_bits_per_level`, libvpx
    /// `vp9_pickmode.c` `block_yrd`, BSD): the sum of the coded levels'
    /// magnitudes, which libvpx's real-time mode decision prices at 4 bits
    /// a unit instead of walking the token trees.
    fn level_magnitude_sum(&self) -> u32 {
        self.scratch
            .coded
            .iter()
            .filter(|c| c.eob_nonzero)
            .map(|coded| {
                self.scratch.levels[coded.levels()]
                    .iter()
                    .map(|level| level.unsigned_abs())
                    .sum::<u32>()
            })
            .sum()
    }

    /// SSE of the block's reconstruction against the source, all planes
    /// (shared DSP kernels).
    pub(super) fn reconstruction_sse(
        &self,
        block: &Block,
        source: &Picture,
        recon: &Picture,
    ) -> u64 {
        PlaneIndex::ALL
            .into_iter()
            .map(|plane| {
                let ss = usize::from(plane != PlaneIndex::Y);
                let (x, y, n) = (block.x >> ss, block.y >> ss, block.size() >> ss);
                nc_encoder::block_sse(&self.dsp, (source, recon), plane, (x, y, n))
            })
            .sum()
    }

    /// The frame's `delta_q_uv` without the engine policy:
    /// `vp9.chroma_delta_q`, plus the coarse-quantizer extra ramped in by
    /// `qindex`, moved by the previous frame's luma/chroma error gap
    /// (AV2's controls; `nc_encoder::chroma_offset`).
    pub(super) fn own_chroma_delta(&self, qindex: u8) -> i8 {
        let p = &self.params;
        let delta = p.chroma_delta_q
            + nc_encoder::coarse_chroma_extra(
                f32::from(qindex),
                p.chroma_delta_q_coarse,
                p.chroma_delta_q_coarse_start,
                p.chroma_delta_q_coarse_end,
            )
            + nc_encoder::error_gap_offset(
                self.grids.chroma_error_ratio,
                p.chroma_delta_gap_slope,
                p.chroma_delta_gap_pivot,
            );
        (delta.round() as i32).clamp(-CHROMA_DELTA_LIMIT, CHROMA_DELTA_LIMIT) as i8
    }

    /// Chroma's squared-error weight in the residual drop without the
    /// engine policy: under `vp9.chroma_weight_adapt`, the previous
    /// frame's `MSE_Y / MSE_C` times the gain (PSNR-YUV's marginal value of
    /// chroma error is about 4/6 of that ratio), else `vp9.chroma_sse_weight`.
    fn own_chroma_weight(&self) -> f32 {
        let gain = self.params.chroma_weight_adapt;
        match self.grids.chroma_error_ratio.filter(|_| gain > 0.0) {
            Some(ratio) => nc_encoder::adaptive_error_weight(gain, ratio) as f32,
            None => self.params.chroma_sse_weight,
        }
    }

    /// Whether a chroma control reads the luma/chroma error ratio.
    pub(super) fn measures_chroma_error_ratio(&self) -> bool {
        match self.chroma_policy {
            Some(policy) => policy.reads_error_ratio(),
            None => {
                self.params.chroma_delta_gap_slope > 0.0 || self.params.chroma_weight_adapt > 0.0
            }
        }
    }

    /// SSE of the block's reconstruction and of its saved prediction
    /// against the source, all planes (shared DSP kernels), each weighted
    /// by [`Self::distortion_weight`].
    pub(super) fn block_sse(&self, block: &Block, source: &Picture, recon: &Picture) -> (f32, f32) {
        let (mut coded_total, mut predicted_total) = (0f32, 0f32);
        let mut offset = 0;
        for plane in PlaneIndex::ALL {
            let ss = usize::from(plane != PlaneIndex::Y);
            let (x, y, n) = (block.x >> ss, block.y >> ss, block.size() >> ss);
            let size = nc_dsp::BlockSize::new(n, n).expect("square VP9 plane block");
            let (xi, yi) = (x as isize, y as isize);
            let src = source.plane(plane).region(xi, yi, n, n);
            let rec = recon.plane(plane).region(xi, yi, n, n);
            let (src, rec) = (
                src.expect("block inside the source"),
                rec.expect("block inside the picture"),
            );
            let packed = &self.scratch.prediction[offset..offset + n * n];
            let predicted = PlaneView::new(packed, n, n, n).expect("packed prediction");
            offset += n * n;
            let weight = self.distortion_weight(plane);
            coded_total += weight * self.dsp.variance(size, &src, &rec).sse as f32;
            let known = (plane == PlaneIndex::Y)
                .then(|| self.prediction_luma_stats(block))
                .flatten();
            let predicted_stats =
                known.unwrap_or_else(|| self.dsp.variance(size, &src, &predicted));
            debug_assert_eq!(predicted_stats, self.dsp.variance(size, &src, &predicted));
            predicted_total += weight * predicted_stats.sse as f32;
        }
        (coded_total, predicted_total)
    }

    /// The squared-error weight of `plane` in the backend's rate-distortion
    /// decisions: 1 for luma; for chroma `vp9.chroma_sse_weight` (or its
    /// adaptive form), or the chroma policy's squared step ratio.
    pub(super) fn distortion_weight(&self, plane: PlaneIndex) -> f32 {
        match (plane, self.chroma_policy) {
            (PlaneIndex::Y, _) => 1.0,
            (_, Some(policy)) => {
                let (luma, chroma) = (
                    self.header.steps_at(self.header.base_q_idx, PlaneIndex::Y),
                    self.header.steps_at(self.header.base_q_idx, plane),
                );
                policy.chroma_weight(
                    f64::from(luma.ac),
                    f64::from(chroma.ac),
                    self.grids.chroma_error_ratio,
                ) as f32
            }
            (_, None) => self.own_chroma_weight(),
        }
    }

    /// The luma statistics of the inter prediction of `block` in
    /// `scratch.prediction` against the source, when already measured
    /// (exact: the same samples, see `predict_inter_block`).
    pub(super) fn prediction_luma_stats(&self, block: &Block) -> Option<nc_dsp::Variance> {
        self.scratch
            .prediction_luma
            .filter(|(key, _)| *key == (block.x, block.y, block.size()))
            .map(|(_, stats)| stats)
    }

    /// Put the saved inter prediction of `planes` back into `recon`.
    pub(super) fn restore_prediction(
        &self,
        block: &Block,
        recon: &mut Picture,
        planes: TrialPlanes,
    ) {
        copy_block_in(&self.dsp, block, &self.scratch.prediction, recon, planes);
    }

    /// The residual of a replayed leaf at its recorded transform size,
    /// without the transform-depth searches (`decision_replay.rs`); an
    /// inter leaf's luma drop is quantizer-dependent, so tested again.
    pub(super) fn code_replayed_residuals(
        &mut self,
        block: &Block,
        tx: TxSize,
        intra_modes: Option<(IntraMode, IntraMode)>,
        source: &Picture,
        recon: &mut Picture,
    ) -> (TxSize, Option<f32>) {
        let dropped =
            if intra_modes.is_none() && self.negligible_luma_prediction_error(block, source) {
                ResidualDrop::Luma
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
    }

    /// The transform size of an inter block: from the largest down by up to
    /// `vp9.inter_tx_depth` sizes while each is cheaper than the last
    /// (SSE + lambda * token bits); leaves the block coded with it and
    /// returns its token bits when the search priced them.
    pub(super) fn code_inter_residuals(
        &mut self,
        block: &Block,
        max: TxSize,
        source: &Picture,
        recon: &mut Picture,
    ) -> (TxSize, Option<f32>) {
        let dropped = if self.negligible_luma_prediction_error(block, source) {
            ResidualDrop::Luma
        } else {
            ResidualDrop::None
        };
        self.code_residuals(block, (max, TrialPlanes::All), None, dropped, source, recon);
        let depth = self.params.inter_tx_depth.round() as u8;
        // Speed heuristic: a block whose largest transform codes nothing
        // keeps it (smaller transforms rarely pay for a residual the larger
        // one rounds away). Measured with the search: see the commit.
        let coded = self.scratch.coded.iter().any(|c| c.eob_nonzero);
        if self.lossless
            || depth == 0
            || dropped == ResidualDrop::Luma
            || !coded
            || self.sparse_residual()
            || self.evenly_spread_residual(block, source)
        {
            return (max, None);
        }
        let lambda = self.lambda();
        let cost = |backend: &Self, recon: &Picture| {
            let bits = backend.token_bits(true);
            (
                backend.reconstruction_sse(block, source, recon) as f32 + lambda * bits,
                bits,
            )
        };
        let ((mut best_cost, mut best_bits), mut best) = (cost(self, recon), max);
        let (mut last, mut planes) = (max, TrialPlanes::All);
        let smallest = max.log2().saturating_sub(depth).max(TxSize::Tx4.log2());
        for log2 in (smallest..max.log2()).rev() {
            let candidate = TxSize::from_log2(log2);
            planes = self.trial_planes(block, last, candidate);
            if last == best {
                self.save_best_trial(block, recon, planes);
            }
            self.restore_prediction(block, recon, planes);
            self.code_residuals(
                block,
                (candidate, planes),
                None,
                ResidualDrop::None,
                source,
                recon,
            );
            last = candidate;
            let (candidate_cost, candidate_bits) = cost(self, recon);
            if candidate_cost >= best_cost {
                break;
            }
            (best, best_cost, best_bits) = (candidate, candidate_cost, candidate_bits);
        }
        if last != best {
            self.restore_best_trial(block, recon, planes);
        }
        (best, Some(best_bits))
    }

    /// The transform size of an intra block: from the largest down by up to
    /// `vp9.intra_tx_depth` sizes while each is cheaper (SSE + lambda *
    /// token bits; intra prediction follows the transform blocks, so every
    /// trial rewrites the whole block); leaves the block coded with it.
    pub(super) fn code_intra_residuals(
        &mut self,
        block: &Block,
        max: TxSize,
        modes: (IntraMode, IntraMode),
        source: &Picture,
        recon: &mut Picture,
    ) -> TxSize {
        self.code_residuals(
            block,
            (max, TrialPlanes::All),
            Some(modes),
            ResidualDrop::None,
            source,
            recon,
        );
        let depth = self.intra_tx_depth();
        if self.lossless || depth == 0 {
            return max;
        }
        let lambda = self.lambda();
        let cost = |backend: &Self, recon: &Picture| {
            backend.reconstruction_sse(block, source, recon) as f32
                + lambda * backend.token_bits(false)
        };
        let (mut best, mut best_cost, mut last) = (max, cost(self, recon), max);
        let mut planes = TrialPlanes::All;
        let smallest = max.log2().saturating_sub(depth).max(TxSize::Tx4.log2());
        for log2 in (smallest..max.log2()).rev() {
            let candidate = TxSize::from_log2(log2);
            planes = self.trial_planes(block, last, candidate);
            if last == best {
                self.save_best_trial(block, recon, planes);
            }
            self.code_residuals(
                block,
                (candidate, planes),
                Some(modes),
                ResidualDrop::None,
                source,
                recon,
            );
            last = candidate;
            let candidate_cost = cost(self, recon);
            if candidate_cost >= best_cost {
                break;
            }
            (best, best_cost) = (candidate, candidate_cost);
        }
        if last != best {
            self.restore_best_trial(block, recon, planes);
        }
        best
    }

    /// How many smaller transforms below the largest an intra block tries.
    /// Speed heuristic (`vp9.inter_intra_tx_depth`, libvpx `vp9_pickmode.c`,
    /// whose real-time intra blocks code one transform size): intra blocks of
    /// inter frames search fewer sizes. Inter frames code few intra blocks
    /// and lean on their reference for detail, so their transform size
    /// matters less than on key frames, which keep `vp9.intra_tx_depth`.
    /// Measured in docs/handoff/vp9-faster.md.
    fn intra_tx_depth(&self) -> u8 {
        let depth = self.params.intra_tx_depth.round() as u8;
        if self.header.key {
            depth
        } else {
            depth.min(self.params.inter_intra_tx_depth.round() as u8)
        }
    }

    /// The trellis λ for `plane` in this frame (`None`: no trellis): the
    /// mode-decision λ times `quant.trellis_lambda_scale`, and for chroma
    /// also `quant.trellis_chroma` and the squared chroma/luma step ratio
    /// (x264/HM chroma λ practice).
    fn trellis_lambda(&self, plane: PlaneIndex) -> Option<f32> {
        if self.scratch.plain_trial {
            return None;
        }
        let trellis = self
            .trellis
            .as_ref()
            .filter(|t| !self.lossless && t.settings.covers(self.header.key))?;
        let scale = if plane == PlaneIndex::Y {
            1.0
        } else {
            let ratio =
                self.block_steps(plane).ac as f32 / self.block_steps(PlaneIndex::Y).ac as f32;
            trellis.settings.chroma_scale? * ratio * ratio
        };
        Some(self.lambda() * trellis.settings.lambda_scale_for(self.header.key) * scale)
    }

    /// The rounding and planned minimum level (past qindex 255) of the
    /// luma and chroma of an intra or inter block, and the shave gap.
    pub(super) fn quantization_controls(&self, intra: bool) -> ([(Rounding, i32); 2], usize) {
        let rounding = if intra {
            Rounding::Intra
        } else {
            match self.params.inter_rounding_divisor.round() as u8 {
                INTER_ROUNDING_DIVISOR => Rounding::Inter,
                n => Rounding::Fraction(n),
            }
        };
        let chroma_rounding = self.chroma_rounding(rounding);
        let shave_gap = if self.lossless {
            0
        } else {
            self.params.shave_gap.round() as usize
        };
        let with_min_level = |r| (r, transform::planned_min_level(r, self.lambda_scale));
        (
            [with_min_level(rounding), with_min_level(chroma_rounding)],
            shave_gap,
        )
    }

    /// Transform, quantize and reconstruct every transform block of the
    /// block (intra blocks predict each transform block first). Levels
    /// stay in the scratch buffers for [`Vp9Backend::write_tokens`].
    /// `dropped` planes code no residual (stress test: all, the block is
    /// skipped; `vp9.pre_tx_skip_energy`: luma).
    /// With [`TrialPlanes::LumaOnly`] the chroma blocks of the last call
    /// (and their reconstruction) stay as they are.
    #[allow(clippy::too_many_lines)]
    pub(super) fn code_residuals(
        &mut self,
        block: &Block,
        (tx, planes): (TxSize, TrialPlanes),
        intra: Option<(IntraMode, IntraMode)>,
        dropped: ResidualDrop,
        source: &Picture,
        recon: &mut Picture,
    ) {
        let (row, col) = (block.y >> MI_LOG2, block.x >> MI_LOG2);
        let (top, left) = (row > 0, col > 0);
        let (plane_quantization, shave_gap) = self.quantization_controls(intra.is_some());
        let shortcuts = self.residual_shortcuts(intra.is_some());
        self.scratch.start_trial(planes);
        // Exact shortcut ([`Self::quad_sads`]): only for inter blocks coded
        // once, not where a transform-size search recodes the block, nor
        // where the real-time skip test (`vp9.nonrd_skip_scale`) measures
        // each transform block first (there it cost +0.2..0.4%).
        let quad_planes = intra.is_none()
            && !self.lossless
            && self.params.inter_tx_depth < 0.5
            && shortcuts.nonrd_scale <= 0.0;
        let mut offset = 0;
        for plane in PlaneIndex::ALL.into_iter().filter(|&p| planes.includes(p)) {
            let trellis_lambda = self.trellis_lambda(plane);
            let rd_trim = self.rd_trim_lambda(plane);
            let plane_tx = self.plane_tx(block, tx, plane);
            let skip_plane = dropped.includes(plane)
                || self.plane_skip(
                    block,
                    (plane, plane_tx, intra.is_none()),
                    &shortcuts,
                    (source, recon),
                );
            let quads = if quad_planes && !skip_plane {
                self.quad_sads(block, (plane, plane_tx), (source, recon))
            } else {
                None
            };
            let steps = self.header.steps_at(self.coding_q_idx, plane);
            let (rounding, min_level) = plane_quantization[usize::from(plane != PlaneIndex::Y)];
            let quantization =
                transform::PlaneQuantization::new(plane_tx, steps, (rounding, min_level));
            for tx_block in recon::tx_blocks(plane, block.x, block.y, block.size(), plane_tx) {
                let mode = intra.map(|(y, uv)| if plane == PlaneIndex::Y { y } else { uv });
                if let Some(mode) = mode {
                    recon::predict_intra(&self.dsp, recon, &tx_block, mode, top, left);
                }
                let ty = recon::tx_type(plane, mode, plane_tx, self.lossless);
                let area = plane_tx.area();
                if skip_plane {
                    // The prediction in `recon` is the reconstruction.
                    self.scratch
                        .coded
                        .push(CodedTx::uncoded(&tx_block, ty, offset));
                    offset += area;
                    continue;
                }
                let tx_coding = (plane_tx, offset, &quantization);
                let nonrd = (steps, shortcuts.nonrd_scale);
                if self.code_nonrd(source, recon, &tx_block, tx_coding, nonrd) {
                    offset += area;
                    continue;
                }
                let side = plane_tx.side();
                // Exact shortcut: the zero proof takes the SAD alone (from
                // the quad pass, else one SAD kernel call), so a block it
                // drops forms no residual (nor, from the quads, any views);
                // a kept block's residual is then formed without its SAD.
                // Intra blocks and blocks past the real-time skip test
                // (`vp9.nonrd_skip_scale`) seldom prove zero, so they form
                // residual and SAD in one pass as before (SAD first for every
                // block: VP9 Faster +0.4 % x86 instructions, Veryfast -1.2 %).
                let provable = ty == transform::TxType::DctDct && !self.lossless;
                let proven_zero =
                    |sad: u32| quantization.dct_levels_are_zero(sad, shortcuts.zero_scale);
                let quad_sad = quads.map(|q| q.tx_sad(&self.scratch.quad_sads, &tx_block, side));
                let uncoded = CodedTx::uncoded(&tx_block, ty, offset);
                if provable && quad_sad.is_some_and(proven_zero) {
                    self.scratch.coded.push(uncoded);
                    offset += area;
                    continue;
                }
                let (bx, by) = (tx_block.x as isize, tx_block.y as isize);
                let src = source
                    .plane(plane)
                    .region(bx, by, side, side)
                    .expect("block inside the source");
                let rec = recon
                    .plane(plane)
                    .region(bx, by, side, side)
                    .expect("block inside the picture");
                let size = nc_dsp::BlockSize::new(side, side).expect("square VP9 transform block");
                let unproven = provable && quad_sad.is_none();
                let fused = unproven && (intra.is_some() || shortcuts.nonrd_scale > 0.0);
                if unproven && !fused && proven_zero(self.dsp.sad(size, &src, &rec)) {
                    self.scratch.coded.push(uncoded);
                    offset += area;
                    continue;
                }
                let residual = &mut self.scratch.residual[..area];
                if fused {
                    if proven_zero(self.dsp.residual_sad(size, &src, &rec, residual, side)) {
                        self.scratch.coded.push(uncoded);
                        offset += area;
                        continue;
                    }
                } else {
                    self.dsp.residual(size, &src, &rec, residual, side);
                }
                let coefficients = &mut self.scratch.coefficients[..area];
                let levels = &mut self.scratch.levels[offset..offset + area];
                let zero_limit = quantization.zero_limit();
                let transformed = transform_residual(
                    &self.dsp,
                    (plane_tx, ty, self.lossless, shortcuts.partial_forward),
                    residual,
                    zero_limit,
                    coefficients,
                );
                let nonzero = transformed
                    && quantization.quantize(&self.dsp, self.lossless, coefficients, levels);
                let trimmed_eob = if nonzero {
                    trim_levels(&self.dsp, plane_tx, ty, (min_level, shave_gap), levels)
                } else {
                    Some(0)
                };
                let nonzero = trimmed_eob != Some(0);
                let eob = match (&mut self.trellis, trellis_lambda) {
                    (Some(trellis), Some(lambda)) if nonzero => {
                        let block = (
                            &self.context,
                            &self.grids.contexts,
                            &tx_block,
                            intra.is_none(),
                            self.header.key,
                        );
                        trellis.quantize(
                            &self.dsp,
                            block,
                            ty,
                            (lambda, coefficients, steps),
                            (levels, trimmed_eob),
                        )
                    }
                    _ => match rd_trim {
                        Some((trim, lambda)) if nonzero => coeff::rate_trim(
                            &self.dsp,
                            &trim,
                            (levels, coefficients),
                            (plane_tx, ty),
                            steps,
                            lambda,
                        ),
                        _ => trimmed_eob.unwrap_or_else(|| {
                            coeff::end_of_block(&self.dsp, levels, plane_tx, ty)
                        }),
                    },
                };
                if eob != 0 {
                    self.buffers.add_residual(
                        recon,
                        &tx_block,
                        ty,
                        self.lossless,
                        (levels, eob),
                        steps,
                    );
                }
                let coded = CodedTx::new(&tx_block, ty, eob, offset);
                self.scratch.coded.push(coded);
                offset += area;
            }
        }
        self.scratch.finish_trial();
    }

    /// The transform size of `plane` for luma transform size `tx`.
    fn plane_tx(&self, block: &Block, tx: TxSize, plane: PlaneIndex) -> TxSize {
        if plane == PlaneIndex::Y || self.lossless {
            tx
        } else {
            uv_tx_size(block.log2_size(), tx)
        }
    }

    /// Write the coefficient tokens of every transform block, updating the
    /// above/left nonzero contexts.
    pub(super) fn write_tokens(&mut self, inter: bool) {
        for coded in &self.scratch.coded {
            let (ux, uy) = coded.units();
            let ctx = self
                .grids
                .contexts
                .coefficient(coded.plane, ux, uy, coded.tx);
            let model = coded.model(inter);
            let levels = if coded.eob_nonzero {
                &self.scratch.levels[coded.levels()]
            } else {
                &transform::ZERO_LEVELS[..coded.tx.area()]
            };
            let eob = usize::from(coded.eob);
            let mut coder = coeff::Coder::new(model, &self.context, &mut self.counts);
            coeff::write(&mut self.writer, (levels, eob), model, &mut coder, ctx);
            self.grids
                .contexts
                .set_coefficient(coded.plane, ux, uy, coded.tx, eob > 0);
        }
    }
}

/// Drop the quantized levels the encoder chooses not to code. Returns
/// the end of block when known. Past qindex 255 the residual is quantised as if at
/// the planned step (`FramePlan::lambda_scale`, levels below `min_level`):
/// λ alone left blocks drifting into dense residual (`pan_bdd_00cef86b` at
/// 150 kbps: 283 kbps with 2 octaves, 403 with 3). `shave_gap`
/// (`vp9.shave_gap`) drops isolated trailing ±1 levels.
fn trim_levels(
    dsp: &nc_dsp::Dsp,
    tx: TxSize,
    ty: transform::TxType,
    (min_level, shave_gap): (i32, usize),
    levels: &mut [i32],
) -> Option<usize> {
    if min_level > 1 && !transform::apply_planned_dead_zone(tx, min_level, levels) {
        return Some(0);
    }
    (shave_gap != 0).then(|| coeff::shave_isolated_ones(dsp, levels, tx, ty, shave_gap))
}

/// Copy the block's samples of every plane out of `picture`, packed plane
/// after plane.
pub(super) fn copy_block_out(
    dsp: &nc_dsp::Dsp,
    block: &Block,
    picture: &Picture,
    packed: &mut [u8],
    planes: TrialPlanes,
) {
    let mut offset = 0;
    for plane in PlaneIndex::ALL.into_iter().filter(|&p| planes.includes(p)) {
        let ss = usize::from(plane != PlaneIndex::Y);
        let (x, y, n) = (block.x >> ss, block.y >> ss, block.size() >> ss);
        let view = picture.plane(plane).view();
        let from = view.sub_view(x, y, n, n).expect("block inside picture");
        dsp.block_copies().copy_rect(
            from.data(),
            from.stride(),
            &mut packed[offset..offset + n * n],
            n,
            (n, n),
            false,
        );
        offset += n * n;
    }
}

/// Forward-transform a block's `residual` into raster `coefficients`;
/// false when the block certainly quantizes to zero (every coefficient at
/// most `zero_limit`, `PlaneQuantization::zero_limit`), which the
/// bounded 16x16/32x32 DCT proves exactly before its row pass, leaving
/// `coefficients` unspecified. With `partial` a 32x32 block keeps only its
/// low 16x16 frequencies (`vp9.partial_forward`).
fn transform_residual(
    dsp: &nc_dsp::Dsp,
    (tx, ty, lossless, partial): (TxSize, transform::TxType, bool, bool),
    residual: &[i16],
    zero_limit: u32,
    coefficients: &mut [i16],
) -> bool {
    let side = tx.side();
    if partial && tx == TxSize::Tx32 {
        // 32x32 is DCT only; its low 16x16 frequencies alone.
        dsp.av1_forward_dct_raster_low(side, residual, side, coefficients);
        return true;
    }
    let bounded = match tx {
        TxSize::Tx16 => Some(nc_dsp::DctSize::N16),
        TxSize::Tx32 => Some(nc_dsp::DctSize::N32),
        TxSize::Tx4 | TxSize::Tx8 => None,
    };
    match bounded {
        Some(size) if ty == transform::TxType::DctDct && !lossless => {
            dsp.av1_forward_dct_raster_unless_zero(size, residual, side, zero_limit, coefficients)
        }
        _ => {
            transform::forward(dsp, tx, ty, lossless, residual, coefficients);
            true
        }
    }
}

/// Levels a trial of `planes` codes: luma first, then chroma.
fn trial_levels(block: &Block, planes: TrialPlanes) -> usize {
    let luma = block.size() * block.size();
    if planes == TrialPlanes::All {
        luma * 3 / 2
    } else {
        luma
    }
}

/// Write the `planes` samples packed by [`copy_block_out`] back into
/// `picture`.
pub(super) fn copy_block_in(
    dsp: &nc_dsp::Dsp,
    block: &Block,
    packed: &[u8],
    picture: &mut Picture,
    planes: TrialPlanes,
) {
    let mut offset = 0;
    for plane in PlaneIndex::ALL.into_iter().filter(|&p| planes.includes(p)) {
        let ss = usize::from(plane != PlaneIndex::Y);
        let (x, y, n) = (block.x >> ss, block.y >> ss, block.size() >> ss);
        let mut view = picture.plane_mut(plane).view_mut();
        let mut dst = view
            .sub_view_mut(x, y, n, n)
            .expect("block inside the picture");
        let ds = dst.stride();
        dsp.block_copies().copy_rect(
            &packed[offset..offset + n * n],
            n,
            dst.data_mut(),
            ds,
            (n, n),
            false,
        );
        offset += n * n;
    }
}
