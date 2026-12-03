//! Residual coding of a block's planes: transform, quantization and RD pricing of
//! each plane's residual, the pre-transform skip, coefficient contexts, and the
//! residual syntax.

use super::luma_tx::{LumaLeaf, nonzero_levels};
use super::mode_syntax::skip_context;
use super::prediction::{CompoundPrediction, Prediction, WarpedPrediction};
use super::quantizer::{QuantizedBlock, quantized_eob, quantizer_matrix, trellis_quantize};
use super::{
    Av1Backend, CoefficientRate, ContextSpan, KEY_LEVEL_RATE, MAX_CODED_AREA, SUPERBLOCK_LOG2,
    ZERO_TEST_MIN_SIDE, floored_zero_limits, to_engine_mv,
};
use crate::coeff::{PlaneType, TxbContext, TypeSyntax, coefficient_scan};
use crate::intra::LumaIntra;
use crate::mds3;
use crate::modeinfo::{Av1Mv, BlockMode, Log2Dims, MI_LOG2, ModeInfo};
use crate::obu::FrameKind;
use crate::predict::dc_value_of_window;
use crate::tables::DC_PRED;
use crate::transform::{
    ForwardPolicy, TxSize, dequantize_qm, dequantized_extent, forward_dct_with, forward_with,
    inverse_add, inverse_dct_dc_add, quantize_coded_from_qm, quantize_coded_qm,
};
use crate::tx_partition::TxSplit;
use crate::tx_type::chroma_tx_type;
use nc_common::{Picture, PlaneIndex, PlaneView, Source};
use nc_dsp::{Av1TxType, BlockSize};
use nc_encoder::{
    Block, CodecBackend, LevelStats, PredictionMode, residual_provably_zero,
    residual_quantises_to_zero, residual_quantises_to_zero_known,
};

/// Coefficient entropy contexts (AV1 `AboveLevelContext` / `AboveDcContext`,
/// stored combined as in libaom), per plane, one byte per 4x4 unit.
#[derive(Debug)]
pub(super) struct CoeffContexts {
    pub(super) above: [Vec<u8>; 3],
    /// Left contexts of the current superblock row only.
    pub(super) left: [Vec<u8>; 3],
}

impl CoeffContexts {
    /// The above and left entropy contexts of `span` in `plane`.
    pub(super) fn slices(&self, plane: usize, span: ContextSpan) -> (&[u8], &[u8]) {
        (
            &self.above[plane][span.x4..span.x4 + span.w4],
            &self.left[plane][span.y4..span.y4 + span.h4],
        )
    }

    /// Contexts for a frame `mi_cols` mode-info units wide.
    pub(super) fn new(mi_cols: usize) -> Self {
        let sb_mi = 1usize << (SUPERBLOCK_LOG2 as usize - MI_LOG2);
        Self {
            above: [vec![0; mi_cols], vec![0; mi_cols / 2], vec![0; mi_cols / 2]],
            left: [vec![0; sb_mi], vec![0; sb_mi / 2], vec![0; sb_mi / 2]],
        }
    }
}

/// One plane's quantised residual for a block (levels in `Scratch`).
pub(super) struct PlaneResidual {
    pub(super) tx: TxSize,
    /// Its transform type (not `DCT_DCT` only on intra luma).
    kind: Av1TxType,
    pub(super) eob: usize,
    /// Present only for a coded luma residual eligible for the RD check.
    pub(super) distortion: Option<ResidualDistortion>,
    /// Specific transform-domain rejection; ordinary eob0 never enables UV bypass.
    transform_rd_rejected: bool,
}

impl PlaneResidual {
    pub(super) fn uncoded(tx: TxSize) -> Self {
        Self {
            tx,
            kind: Av1TxType::DctDct,
            eob: 0,
            distortion: None,
            transform_rd_rejected: false,
        }
    }

    /// `plane` of square `block` with nothing coded: one transform the
    /// size of the plane block (4:2:0).
    pub(super) fn uncoded_plane(block: &Block, plane: PlaneIndex) -> Self {
        let shift = u8::from(plane != PlaneIndex::Y);
        Self::uncoded(
            TxSize::from_log2(block.log2_size() - shift).expect("supported transform size"),
        )
    }
}

/// Squared errors used only by the near-static inter-luma residual decision.
pub(super) struct ResidualDistortion {
    /// Squared error of the prediction alone (what skipping the residual gives).
    pub(super) sse_predicted: u32,
    /// Squared error of the reconstruction with the residual coded.
    pub(super) sse_coded: u32,
    /// Reuse the exact early CDF estimate on surviving residuals.
    pub(super) coefficient_bits: Option<f32>,
}

impl Av1Backend {
    /// One plane's share of [`CodecBackend::intra_leaf_cost`]: DC prediction
    /// from the *source* neighbours (at key-frame quality they are close to
    /// the reconstruction, which does not exist yet), then
    /// [`Self::residual_rd_cost`].
    pub(super) fn intra_plane_cost(
        &mut self,
        source: &Source<'_>,
        block: &Block,
        plane: PlaneIndex,
    ) -> f32 {
        let shift = u8::from(plane != PlaneIndex::Y);
        let (x, y) = (block.x >> shift, block.y >> shift);
        let n = block.size() >> shift;
        let src_plane = source.plane(plane);
        // One window: the block with the source row above and column left
        // (the DC neighbours), bounds checked once for both edges.
        let (left, above) = (usize::from(x > 0), usize::from(y > 0));
        let window = src_plane.block(x - left, y - above, n + left, n + above);
        let dc = dc_value_of_window(&window, n, y > 0, x > 0);
        let src = src_plane.block(x, y, n, n);
        let flat = &mut self.scratch.flat_prediction[..n * n];
        flat.fill(dc);
        let pred = PlaneView::new(flat, n, n, n).expect("flat prediction is tightly packed");
        let size = BlockSize::new(n, n).expect("square AV1 block size");
        self.dsp
            .residual(size, &src, &pred, &mut self.scratch.residual, n);
        let sse = u64::from(self.dsp.variance(size, &src, &pred).sse);
        let shift = u8::from(plane != PlaneIndex::Y);
        let tx = TxSize::from_log2(block.log2_size() - shift).expect("supported transform size");
        self.residual_rd_cost(tx, plane, false, DC_PRED, sse).0
    }

    /// Estimated cost of coding the residual in `scratch.residual` (row-major,
    /// block-sized; `sse` its energy) as one transform block of `plane` of an
    /// intra block predicted with `intra_mode` (its symbol): forward transform and quantisation as `code_plane` does them,
    /// the coefficient bits (current CDFs, neighbour contexts taken as empty)
    /// and the remaining distortion estimated in the transform domain. That
    /// estimate keeps the energy a 64x64 transform cannot code
    /// (`coefficient_gain`), which keeps text and edges out of 64x64 leaves.
    pub(super) fn residual_rd_cost(
        &mut self,
        tx: TxSize,
        plane: PlaneIndex,
        is_inter: bool,
        intra_mode: usize,
        sse: u64,
    ) -> (f32, u32) {
        self.residual_cost(
            tx,
            plane,
            is_inter,
            intra_mode,
            sse,
            CoefficientRate::Coded,
            None,
        )
    }

    /// [`Self::residual_rd_cost`] with the coefficient bits priced by `rate`.
    /// Tree trials use a stride and offset in the full luma residual.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn residual_cost(
        &mut self,
        tx: TxSize,
        plane: PlaneIndex,
        is_inter: bool,
        intra_mode: usize,
        sse: u64,
        rate: CoefficientRate,
        tree_region: Option<(usize, usize)>,
    ) -> (f32, u32) {
        let n = tx.size();
        let coded_area = tx.coded_area();
        let quantizer = self.plane_quantizer(plane, tx);
        let policy = self.forward_policy(false);
        // Priced as `code_plane` codes it: past qindex 255 with the planned
        // step's dead zone.
        let planned_min_level = (self.lambda_scale > 1.0).then(|| self.planned_min_level(plane));
        let scratch = &mut self.scratch;
        let levels = &mut scratch.levels[plane as usize][..coded_area];
        if scratch.original_coefficients.is_empty() {
            scratch.original_coefficients.resize(MAX_CODED_AREA, 0);
        }
        // The RD cost keeps the unquantised coefficients: transform into
        // them and quantise out of place (no copy).
        let original = &mut scratch.original_coefficients[..coded_area];
        let (residual, stride) = match tree_region {
            Some((stride, offset)) => (&scratch.tree_residual[offset..], stride),
            None => (scratch.residual.as_slice(), n),
        };
        let matrix = quantizer_matrix(
            self.frame_qm,
            plane,
            tx,
            Av1TxType::DctDct,
            self.block_q_idx == 0,
        );
        forward_dct_with(&self.dsp, policy, tx, residual, stride, original);
        let mut nonzero =
            quantize_coded_from_qm(&self.dsp, policy, tx, original, &quantizer, matrix, levels);
        if let Some(min_level) = planned_min_level
            && nonzero > 0
        {
            nonzero = nc_encoder::apply_planned_dead_zone(levels, min_level) as u32;
        }
        let eob = quantized_eob(&self.dsp, tx, levels, nonzero, policy);
        let plane_type = if plane == PlaneIndex::Y {
            PlaneType::Luma
        } else {
            PlaneType::Chroma
        };
        let ctx = TxbContext::derive(plane_type, true, &[], &[]);
        let linear_below = self.params.key_linear_rate_eob_share * coded_area as f32;
        let bits = if rate == CoefficientRate::Modelled {
            let stats = LevelStats {
                level_sum: levels.iter().map(|&l| u32::from(l.unsigned_abs())).sum(),
                nonzero,
                eob: eob as u32,
            };
            KEY_LEVEL_RATE.bits(u32::from(tx.log2()), stats)
        } else if self.kind == FrameKind::Key && (eob as f32) < linear_below {
            self.cdfs.coeff.linear_bits(tx, ctx, eob)
        } else {
            self.cdfs.coeff.cost(
                tx,
                plane_type,
                TypeSyntax::dct(is_inter, intra_mode),
                ctx,
                levels,
                eob,
            )
        };
        // Only the levels the EOB leaves room for can be nonzero: the others
        // dequantise to zero and add nothing to the gain.
        let dequant_area = if eob == 1 {
            1
        } else {
            dequantized_extent(tx, eob)
        };
        let gain = if eob == 0 {
            0.0
        } else {
            let dequant = &mut scratch.dequant[..dequant_area];
            dequantize_qm(
                &self.dsp,
                &levels[..dequant_area],
                &quantizer,
                matrix,
                dequant,
            );
            crate::transform::coefficient_gain(&self.dsp, tx, &original[..dequant_area], dequant)
        };
        (
            (sse as f64 - gain).max(0.0) as f32 + self.lambda() * bits,
            nonzero,
        )
    }

    /// Coefficients and entropy contexts of the three planes (luma leaf by
    /// leaf where its transform tree split; `luma_leaves` is empty
    /// otherwise).
    pub(super) fn write_residuals(
        &mut self,
        block: &Block,
        residuals: &[PlaneResidual; 3],
        skip: bool,
        luma_leaves: &[LumaLeaf],
        info: &ModeInfo,
        intra_mode: LumaIntra,
    ) {
        for (plane, residual) in residuals.iter().enumerate() {
            let tx = residual.tx;
            let span = Self::plane_units(block, plane);
            if plane == 0 && !luma_leaves.is_empty() {
                self.write_luma_tree(block, luma_leaves);
                continue;
            }
            let value = if skip {
                0
            } else {
                let plane_type = if plane == 0 {
                    PlaneType::Luma
                } else {
                    PlaneType::Chroma
                };
                let (above_ctx, left_ctx) = self.context_slices(plane, span);
                // The transform always covers the whole plane block.
                let ctx = TxbContext::derive(plane_type, true, above_ctx, left_ctx);
                let syntax = if info.is_inter() {
                    TypeSyntax::Inter
                } else {
                    TypeSyntax::Intra {
                        dir: intra_mode.intra_dir(),
                        kind: residual.kind,
                    }
                };
                let levels = &self.scratch.levels[plane][..tx.coded_area()];
                self.node_trials.note_coded_block(
                    (plane == 0).then(|| tx.width_log2().max(tx.height_log2())),
                    || nonzero_levels(levels, residual.eob),
                );
                self.cdfs.coeff.write_block(
                    &mut self.writer,
                    tx,
                    plane_type,
                    syntax,
                    ctx,
                    levels,
                    residual.eob,
                )
            };
            self.set_contexts(plane, span, value);
        }
    }

    /// Store the coded block's mode info, with each leaf's transform size
    /// where its transform tree split.
    pub(super) fn record_block(&mut self, block: &Block, info: ModeInfo, tx_split: TxSplit) {
        self.last_coded = Some((block.y >> MI_LOG2, block.x >> MI_LOG2));
        self.grids
            .mode_info
            .fill(block.y >> MI_LOG2, block.x >> MI_LOG2, info);
        if !tx_split.split {
            return;
        }
        for &(dx, dy, tx_log2) in &tx_split.leaves(block.log2_size()) {
            if tx_log2 != block.log2_size() {
                let leaf = ModeInfo {
                    tx: Log2Dims::square(tx_log2),
                    ..info
                };
                let (row, col) = ((block.y + dy) >> MI_LOG2, (block.x + dx) >> MI_LOG2);
                self.grids
                    .mode_info
                    .fill_square(row, col, 1 << (tx_log2 - MI_LOG2 as u8), leaf);
            }
        }
    }

    pub(super) fn bypass_uv_residual(&self, luma: &PlaneResidual) -> bool {
        luma.transform_rd_rejected
            && self.params.transform_rd_skip_chroma >= 0.5
            && self.noise_sigma <= self.params.transform_rd_uv_max_noise_sigma
    }

    pub(super) fn code_chroma(
        &mut self,
        block: &Block,
        prediction: &Prediction<'_>,
        source: &Source<'_>,
        recon: &mut Picture,
        skip_residual: bool,
    ) -> [PlaneResidual; 2] {
        [PlaneIndex::U, PlaneIndex::V].map(|plane| {
            if skip_residual {
                self.predict_without_residual(block, plane, prediction, recon)
            } else {
                self.code_plane(block, plane, prediction, source, recon, None)
            }
        })
    }

    #[allow(clippy::too_many_lines)] // Keep the borrowed prediction/transform scratch pipeline together.
    pub(super) fn code_plane(
        &mut self,
        block: &Block,
        plane: PlaneIndex,
        prediction: &Prediction<'_>,
        source: &Source<'_>,
        recon: &mut Picture,
        prediction_sse: Option<u32>,
    ) -> PlaneResidual {
        let shift = usize::from(plane != PlaneIndex::Y);
        let (x, y) = (block.x >> shift, block.y >> shift);
        // One transform the size of the plane block: square, or (key
        // frames' `PARTITION_HORZ` / `VERT` halves) a 2:1 rectangle.
        let (width, height) = (block.width() >> shift, block.height() >> shift);
        let tx = TxSize::new(width.ilog2() as u8, height.ilog2() as u8)
            .expect("block sizes map to supported transforms");
        let coded_area = tx.coded_area();
        let size = BlockSize::new(width, height).expect("AV1 block size");
        let kind = self.intra_tx_type(plane, prediction, tx);
        // The low-frequency forward approximates the square DCT only.
        let policy = if kind == Av1TxType::DctDct && tx.is_square() {
            self.forward_policy(true)
        } else {
            ForwardPolicy::default()
        };

        // Prediction goes straight into the reconstruction; the residual is
        // added on top of it.
        if prediction_sse.is_none() {
            self.predict_plane(block, plane, prediction, recon);
        }
        let mut dst = recon
            .plane_mut(plane)
            .region_mut(x as isize, y as isize, width, height)
            .expect("blocks lie inside the picture");
        let src = source.plane(plane).block(x, y, width, height);
        let max_mv = self.params.residual_rd_max_mv as i32;
        // Planned past qindex 255 (`FramePlan::lambda_scale`) every inter
        // luma residual is RD-checked at the scaled λ: the vector limit
        // keeps the check off moving blocks where it costs quality at the
        // coded λ, but past the cap the residual must pay for itself.
        let headroom = self.lambda_scale > 1.0;
        let needs_distortion = plane == PlaneIndex::Y
            && match prediction {
                Prediction::Inter { mv, .. } | Prediction::Warped(WarpedPrediction { mv, .. }) => {
                    headroom
                        || (i32::from(mv.row).abs() <= max_mv && i32::from(mv.col).abs() <= max_mv)
                }
                Prediction::Compound(CompoundPrediction { mvs, .. }) => {
                    headroom
                        || mvs.iter().all(|mv| {
                            i32::from(mv.row).abs() <= max_mv && i32::from(mv.col).abs() <= max_mv
                        })
                }
                _ => false,
            };
        let uncoded = PlaneResidual::uncoded(tx);
        let inter = matches!(
            prediction,
            Prediction::Inter { .. } | Prediction::Compound(_) | Prediction::Warped(_)
        );
        // Full SSE preserves mean residual energy; variance is unsafe here.
        let mut pre_tx_sse = prediction_sse;
        if plane == PlaneIndex::Y
            && self.pre_tx_skip_enabled()
            && let Prediction::Inter { mv, .. } = prediction
        {
            // The prediction's full statistics when known or measured here:
            // they also settle most of the zero test (`skip_luma_before_transform`).
            let known = self.known_luma_stats(block, prediction);
            let (sse, stats) = match (pre_tx_sse, known) {
                (Some(sse), stats) => (sse, stats),
                (None, Some(stats)) => (stats.sse, Some(stats)),
                (None, None) => {
                    let stats = self.dsp.variance(size, &src, &dst.as_view());
                    (stats.sse, Some(stats))
                }
            };
            pre_tx_sse = Some(sse);
            if self.skip_luma_before_transform(block, *mv, (sse, stats), &src, &dst.as_view()) {
                return uncoded;
            }
        }
        // SVT light-PD1 shortcut for inter chroma (`mds3` module docs),
        // decided from the samples before quantizer/trellis setup or residual.
        if inter
            && plane != PlaneIndex::Y
            && mds3::skip_chroma_residual(
                &self.dsp,
                &src,
                &dst.as_view(),
                width,
                self.chroma_skip_sad_num,
            )
            && (self.params.chroma_skip_zero_scale <= 0.0
                || !width.is_multiple_of(ZERO_TEST_MIN_SIDE)
                || residual_quantises_to_zero(
                    &self.dsp,
                    width,
                    &src,
                    &dst.as_view(),
                    floored_zero_limits(
                        self.zero_limits(plane),
                        width,
                        self.params.chroma_skip_min_error,
                    ),
                    self.params.chroma_skip_zero_scale,
                ))
        {
            return uncoded;
        }
        let transform_rd_context =
            (needs_distortion && self.params.transform_rd_skip >= 0.5).then(|| {
                let span = Self::plane_units(block, 0);
                let (above, left) = self.context_slices(0, span);
                TxbContext::derive(PlaneType::Luma, true, above, left)
            });
        let transform_rd_lambda = transform_rd_context.map(|_| self.lambda());
        let quantizer = self.plane_quantizer(plane, tx);
        let trellis = self.trellis_block(block, plane, prediction, true);
        // The rate trim is a square-transform tool.
        let rd_trim = self
            .rd_trim_for(plane, prediction)
            .filter(|_| tx.is_square());
        let planned_min_level = if headroom {
            self.planned_min_level(plane)
        } else {
            0
        };
        let matrix = quantizer_matrix(self.frame_qm, plane, tx, kind, self.block_q_idx == 0);
        // A chroma residual whose energy proves every coefficient below the
        // coded step's zero limit is not transformed: quantising it would
        // find nothing (`residual_provably_zero`). What it skips: the
        // residual, forward transform and quantisation of most chroma
        // blocks the SAD shortcut above leaves (an absolute bound, while
        // the step grows with the quantizer). Why that is exact: without a
        // trellis (whose search adapts state) or a quantizer matrix (finer
        // low-frequency steps), the DCT path would return the same uncoded
        // residual (the other transform types scale their coefficients
        // differently: proving them diverged on AV1 Fast and Slow). Measured:
        // callgrind and identity in the commit.
        if plane != PlaneIndex::Y
            && kind == Av1TxType::DctDct
            && trellis.is_none()
            && matrix.is_none()
            && residual_provably_zero(
                (width, height),
                self.dsp.variance(size, &src, &dst.as_view()),
                self.coded_zero_limits(plane),
            )
        {
            return uncoded;
        }
        let scratch = &mut self.scratch;
        let levels = &mut scratch.levels[plane as usize][..coded_area];
        let cached = match (plane, prediction) {
            // The mode search's levels are its DCT's.
            (PlaneIndex::Y, Prediction::Intra(mode)) => scratch
                .cached_intra
                .take()
                .filter(|c| c.block == *block && c.mode == Some(*mode))
                .filter(|_| kind == Av1TxType::DctDct),
            // The transform-RD check needs the unquantised coefficients,
            // which the cache does not keep.
            (
                PlaneIndex::Y,
                Prediction::Inter { .. } | Prediction::Compound(_) | Prediction::Warped(_),
            ) if transform_rd_context.is_none() => scratch
                .cached_intra
                .take()
                .filter(|c| c.block == *block && c.mode.is_none()),
            _ => None,
        };
        // The trellis needs the unquantised coefficients too.
        let cached = cached.filter(|c| c.originals || trellis.is_none());
        // The rate-aware trimming needs them as well; a cached block without
        // them keeps its levels untrimmed rather than being transformed again.
        let trim_originals = match &cached {
            Some(c) => c.originals.then_some(true),
            None => Some(false),
        };
        let quantized = if let Some(cached) = cached {
            if let Some(t) = trellis {
                // The trial's coefficients (a fresh transform: same
                // residual and forward policy), quantised by the trellis.
                QuantizedBlock::EndOfBlock(trellis_quantize(
                    &self.dsp,
                    (&mut self.cdfs.coeff, &self.grids.contexts),
                    &mut scratch.trellis,
                    t,
                    tx,
                    policy,
                    &quantizer,
                    matrix,
                    &scratch.intra_originals[..coded_area],
                    levels,
                ))
            } else {
                levels.copy_from_slice(&scratch.intra_levels[..coded_area]);
                QuantizedBlock::Count(cached.nonzero)
            }
        } else {
            self.dsp
                .residual(size, &src, &dst.as_view(), &mut scratch.residual, width);
            if transform_rd_context.is_some() || trellis.is_some() || rd_trim.is_some() {
                // The RD paths keep the unquantised coefficients: transform
                // into them and quantise out of place (no copy).
                if scratch.original_coefficients.is_empty() {
                    scratch.original_coefficients.resize(MAX_CODED_AREA, 0);
                }
                let original = &mut scratch.original_coefficients[..coded_area];
                forward_with(
                    &self.dsp,
                    policy,
                    tx,
                    kind,
                    &scratch.residual,
                    width,
                    original,
                );
                match trellis {
                    Some(t) => QuantizedBlock::EndOfBlock(trellis_quantize(
                        &self.dsp,
                        (&mut self.cdfs.coeff, &self.grids.contexts),
                        &mut scratch.trellis,
                        t,
                        tx,
                        policy,
                        &quantizer,
                        matrix,
                        original,
                        levels,
                    )),
                    None => QuantizedBlock::Count(quantize_coded_from_qm(
                        &self.dsp, policy, tx, original, &quantizer, matrix, levels,
                    )),
                }
            } else {
                forward_with(
                    &self.dsp,
                    policy,
                    tx,
                    kind,
                    &scratch.residual,
                    width,
                    levels,
                );
                // Quantization already counts every nonzero level. Avoid
                // walking the diagonal scan again for all-zero and DC-only
                // blocks.
                QuantizedBlock::Count(quantize_coded_qm(
                    &self.dsp, policy, tx, levels, &quantizer, matrix,
                ))
            }
        };
        let mut eob = if headroom {
            let kept = nc_encoder::apply_planned_dead_zone(levels, planned_min_level) as u32;
            quantized_eob(&self.dsp, tx, levels, kept, policy)
        } else {
            match quantized {
                QuantizedBlock::Count(nonzero) => {
                    quantized_eob(&self.dsp, tx, levels, nonzero, policy)
                }
                QuantizedBlock::EndOfBlock(eob) => eob,
            }
        };
        if eob == 0 {
            return uncoded;
        }
        if inter && eob > 0 {
            eob = mds3::shave_trailing_ones(
                coefficient_scan(tx),
                levels,
                eob,
                self.shave_min_zero_run,
            );
        }
        if let Some((trim, lambda)) = rd_trim
            && let Some(from_cache) = trim_originals
            && eob > 0
        {
            let originals = if from_cache {
                &scratch.intra_originals[..coded_area]
            } else {
                &scratch.original_coefficients[..coded_area]
            };
            eob = crate::coeff::trellis::rate_trim(
                &trim, lambda, tx, &quantizer, matrix, originals, levels, eob,
            );
        }
        if eob == 0 {
            return uncoded;
        }
        // Isolated legal-rate probes: AV1 P −1.2%, key −2.4% instructions;
        // bitstream parity is unchanged (zero BD-rate effect).
        // Quantisation does not change the prediction. Delay its SSE until
        // we know this is a coded inter-luma residual whose RD decision uses
        // it; chroma, key frames and larger vectors never consume these stats.
        // The pre-transform gate already measured this exact prediction.
        // Forward transform and quantisation only modify coefficient scratch.
        let sse_predicted = needs_distortion.then(|| {
            pre_tx_sse
                .or_else(|| self.known_luma_stats(block, prediction).map(|s| s.sse))
                .unwrap_or_else(|| self.dsp.variance(size, &src, &dst.as_view()).sse)
        });
        let scratch = &mut self.scratch;
        let levels = &mut scratch.levels[plane as usize][..coded_area];
        let dequant = &mut scratch.dequant[..coded_area];
        // The DCT's inverses read only the EOB's extent (its DC alone at
        // eob 1); the other types' inverse reads the whole coded block.
        let dequant_area = if kind != Av1TxType::DctDct || !tx.is_square() {
            coded_area
        } else if eob == 1 {
            1
        } else {
            dequantized_extent(tx, eob)
        };
        dequantize_qm(
            &self.dsp,
            &levels[..dequant_area],
            &quantizer,
            matrix,
            &mut dequant[..dequant_area],
        );
        let mut cached_coefficient_bits = None;
        // Approximate spatial gain avoids inverse/reconstruction work for weak
        // residuals. Mode2, gain1.25, UV sigma1 and maxMV8 measured native CPU
        // -12.87%/-9.76% (bodycam/crowd), with full21 TRAIN PSNR/VMAF-v1 BD
        // +2.16%/-0.52%. Useful residuals can be lost, especially on noisy input;
        // docs/handoff/overnight.md records the tradeoffs. Disabled by default.
        if let Some(ctx) = transform_rd_context {
            let lambda = transform_rd_lambda.expect("enabled luma RD caches lambda");
            let predicted = f64::from(sse_predicted.expect("enabled luma RD needs prediction SSE"));
            let gain = crate::transform::coefficient_gain(
                &self.dsp,
                tx,
                &scratch.original_coefficients[..dequant_area],
                &dequant[..dequant_area],
            ) * f64::from(self.params.transform_rd_gain_scale);
            let estimated_coded = (predicted - gain).max(0.0);
            let bits = if self.params.transform_rd_skip >= 1.5 {
                // Pinned SVT product_coding_loop.c:5530, coeff_rate_est_lvl0.
                self.cdfs.coeff.eob_linear_bits(tx, ctx, eob)
            } else {
                self.cdfs
                    .coeff
                    .cost(tx, PlaneType::Luma, TypeSyntax::Inter, ctx, levels, eob)
                    - self.cdfs.coeff.uncoded_bits(tx, ctx)
            };
            if self.params.transform_rd_skip < 1.5 {
                cached_coefficient_bits = Some(bits);
            }
            let pct = if !self.first_key_refine
                && (predicted as f32)
                    < self.params.skip_bias_energy * lambda * (width * height) as f32
            {
                self.params.skip_bias_pct
            } else {
                100.0
            };
            let coded_cost =
                estimated_coded + f64::from(lambda * bits * self.params.transform_rd_rate_scale);
            if f64::from(pct) * predicted < 100.0 * coded_cost {
                // Prediction remains untouched: no inverse or re-predict.
                return PlaneResidual {
                    transform_rd_rejected: true,
                    ..uncoded
                };
            }
        }
        if eob == 1 && kind == Av1TxType::DctDct && tx.is_square() {
            inverse_dct_dc_add(&self.dsp, tx, dequant[0], &mut dst);
        } else {
            inverse_add(&self.dsp, tx, kind, dequant, eob, &mut dst);
        }
        let distortion = sse_predicted.map(|sse_predicted| ResidualDistortion {
            sse_predicted,
            sse_coded: self.dsp.variance(size, &src, &dst.as_view()).sse,
            coefficient_bits: cached_coefficient_bits,
        });
        PlaneResidual {
            kind,
            eob,
            distortion,
            ..uncoded
        }
    }

    /// Pinned SVT `lpd1_should_perform_tx` score with configurable controls.
    /// Rate units here are bits, not SVT's 1/512 bits. The current encoder's
    /// lambda and syntax CDFs supply the rate-distortion units.
    /// The light-PD1 pre-transform luma skip runs this frame.
    pub(super) fn pre_tx_skip_enabled(&self) -> bool {
        !self.first_key_refine
            && self.params.pre_tx_skip > 0.0
            && self.params.pre_tx_skip_score > 0.0
    }

    pub(super) fn skip_luma_before_transform(
        &self,
        block: &Block,
        mv: Av1Mv,
        (sse, stats): (u32, Option<nc_dsp::Variance>),
        src: &PlaneView<'_>,
        pred: &PlaneView<'_>,
    ) -> bool {
        let area = (block.size() * block.size()) as f32;
        let (above, left) = self.neighbours(block);
        let energy =
            100.0 * (sse as f32) < self.params.pre_tx_skip_energy * area * self.block_q_idx as f32;
        let neighbours = above.zip(left).map(|(above, left)| {
            (
                above.skip && left.skip,
                above.mode == BlockMode::Nearest && left.mode == BlockMode::Nearest,
            )
        });
        let rd = || {
            if self.params.pre_tx_skip_model >= 0.5 {
                residual_quantises_to_zero_known(
                    &self.dsp,
                    block.size(),
                    (src, pred),
                    self.zero_limits(PlaneIndex::Y),
                    self.params.pre_tx_texture_scale,
                    stats,
                )
            } else if self.params.pre_tx_skip_rd > 0.0 {
                let mode_bits = self.mode_bits(block, &PredictionMode::Inter(to_engine_mv(mv)));
                let skip_cdf = &self.cdfs.skip[skip_context(above, left)];
                let skip_cost = sse as f32 + self.lambda() * (mode_bits + skip_cdf.bits(1));
                let reference_cost =
                    area + self.lambda() * (mode_bits + skip_cdf.bits(0) + 6000.0 / 512.0);
                100.0 * skip_cost < self.params.pre_tx_skip_rd * reference_cost
            } else {
                false
            }
        };
        nc_encoder::pre_tx_skips(
            energy,
            neighbours,
            rd,
            nc_encoder::QuantizerBand::from_av1_qindex(self.block_q_idx),
            self.params.pre_tx_luma_dominant > 0.0,
            self.params.pre_tx_skip_score,
        )
    }

    /// The trellis inputs of the transform block covering `block` in
    /// `plane`, or `None` while `quant.trellis` is off. `fills_block` is
    /// false for the leaves of a luma transform tree: their `all_zero`
    /// context then reads the neighbour contexts as they stand, before the
    /// earlier leaves of the same tree have written theirs (an
    /// approximation of the coded-block flag's price only).
    /// The rate-aware trimming of a transform block of `plane` and its λ:
    /// luma while the trellis is off (`quant.rd_trim`), inter chroma while
    /// no chroma trellis prices it (`quant.rd_trim_chroma`). Chroma's λ is
    /// divided by what its squared error is worth against luma's under
    /// PSNR-YUV at the last frame's plane errors
    /// (`nc_encoder::adaptive_error_weight`): at the ladder's rates chroma
    /// is far cleaner than luma and each unit of its error is worth several
    /// of luma's, at fine quantisers the two approach each other.
    fn rd_trim_for(
        &self,
        plane: PlaneIndex,
        prediction: &Prediction<'_>,
    ) -> Option<(nc_encoder::RateTrim, f64)> {
        let key = self.kind == FrameKind::Key;
        let lambda = f64::from(self.lambda());
        if plane == PlaneIndex::Y {
            let trim = self
                .rd_trim
                .filter(|t| self.trellis.is_none() && t.covers(key))?;
            return Some((trim, lambda));
        }
        let inter = matches!(
            prediction,
            Prediction::Inter { .. } | Prediction::Compound(_) | Prediction::Warped(_)
        );
        let chroma_trellis = self.trellis.is_some_and(|t| t.chroma_scale.is_some());
        let trim = self
            .chroma_trim
            .filter(|t| inter && !chroma_trellis && t.covers(key))?;
        let ratio = self.grids.chroma_error_ratio?;
        let weight = nc_encoder::adaptive_error_weight(nc_encoder::PSNR_YUV_CHROMA_GAIN, ratio);
        Some((trim, lambda / weight))
    }

    /// The transform type of `plane`'s transform `tx` of the block being
    /// coded with `prediction`: intra luma's chosen type
    /// (`scratch.luma_tx_type`), intra chroma's the one its mode implies
    /// ([`chroma_tx_type`]: `DCT_DCT` under DC and `CfL`), `DCT_DCT` inter.
    pub(super) fn intra_tx_type(
        &self,
        plane: PlaneIndex,
        prediction: &Prediction<'_>,
        tx: TxSize,
    ) -> Av1TxType {
        match (plane, prediction) {
            (PlaneIndex::Y, Prediction::Intra(_)) => self.scratch.luma_tx_type,
            (_, Prediction::Intra(_)) => chroma_tx_type(tx, self.scratch.uv_mode.mode.symbol()),
            _ => Av1TxType::DctDct,
        }
    }

    /// Where block `block`'s transform of `plane` sits in the entropy
    /// context arrays (its whole plane block: one transform per plane).
    pub(super) fn plane_units(block: &Block, plane: usize) -> ContextSpan {
        let shift = MI_LOG2 + usize::from(plane > 0);
        let sb_rows_mask = (1usize << (SUPERBLOCK_LOG2 as usize - shift)) - 1;
        let units = |log2: u8| 1usize << (usize::from(log2) - shift);
        ContextSpan {
            x4: block.x >> shift,
            y4: (block.y >> shift) & sb_rows_mask,
            w4: units(block.log2_width),
            h4: units(block.log2_height),
        }
    }

    pub(super) fn context_slices(&self, plane: usize, span: ContextSpan) -> (&[u8], &[u8]) {
        self.grids.contexts.slices(plane, span)
    }

    pub(super) fn set_contexts(&mut self, plane: usize, span: ContextSpan, value: u8) {
        self.grids.contexts.above[plane][span.x4..span.x4 + span.w4].fill(value);
        self.grids.contexts.left[plane][span.y4..span.y4 + span.h4].fill(value);
    }
}
