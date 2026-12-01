//! The luma transform tree: whether and how a block's luma residual splits into
//! smaller transforms, the tree's coding and pricing, and its `tx_size` syntax.

use super::prediction::Prediction;
use super::quantizer::{quantized_eob, quantizer_matrix, trellis_quantize};
use super::residual::PlaneResidual;
use super::{
    Av1Backend, CachedIntraLevels, CoefficientRate, ContextSpan, MAX_CODED_AREA, SB_MI_UNITS,
    TxMode,
};
use crate::coeff::{PlaneType, TxbContext, TypeSyntax, coefficient_scan};
use crate::modeinfo::{MI_LOG2, ModeInfo};
use crate::tables::DC_PRED;
use crate::transform::{
    TxSize, dequantize_qm, dequantized_extent, forward_dct_with, inverse_dct_add,
    inverse_dct_dc_add, quantize_coded_qm,
};
use crate::tx_partition::TxSplit;
use crate::{mds3, tx_partition};
use nc_common::{Picture, PlaneIndex, PlaneView};
use nc_dsp::{Av1TxType, BlockSize};
use nc_encoder::{Block, CodecBackend, WorkGate};

/// One coded leaf of a split luma transform tree.
#[derive(Debug, Clone, Copy)]
pub(super) struct LumaLeaf {
    /// Offset in luma samples from the block's top-left corner.
    dx: u8,
    dy: u8,
    /// log2 of the transform side.
    pub(super) log2: u8,
    eob: u16,
    /// Start of its levels in `Scratch::tree_levels`.
    pub(super) offset: u16,
}

impl LumaLeaf {
    const ZERO: Self = Self {
        dx: 0,
        dy: 0,
        log2: 0,
        eob: 0,
        offset: 0,
    };
}

/// Stack-allocated coded leaves of a split luma block (at most 16).
#[derive(Debug, Clone, Copy)]
pub(super) struct LumaLeaves {
    items: [LumaLeaf; 16],
    len: usize,
}

impl LumaLeaves {
    pub(super) const EMPTY: Self = Self {
        items: [LumaLeaf::ZERO; 16],
        len: 0,
    };

    #[inline]
    fn push(&mut self, leaf: LumaLeaf) {
        self.items[self.len] = leaf;
        self.len += 1;
    }
}

impl core::ops::Deref for LumaLeaves {
    type Target = [LumaLeaf];

    #[inline]
    fn deref(&self) -> &[LumaLeaf] {
        &self.items[..self.len]
    }
}

/// The non-zero levels of a transform block coded up to `eob` (none past
/// it: `eob` is one past the last non-zero level in scan order, AV1 §5.11.39).
pub(super) fn nonzero_levels(levels: &[i16], eob: usize) -> usize {
    if eob == 0 {
        0
    } else {
        levels.iter().filter(|&&level| level != 0).count()
    }
}

/// Smallest block whose inter transform may split (16x16 into 8x8).
const MIN_TX_SPLIT_LOG2: u8 = 4;

impl Av1Backend {
    /// Code the luma of `block`: one transform, or for an inter block the
    /// transform tree [`Self::choose_tx_split`] picks (its leaves are then
    /// returned, and the returned residual only says whether any is coded).
    pub(super) fn code_luma(
        &mut self,
        block: &Block,
        prediction: &Prediction<'_>,
        is_inter: bool,
        source: &Picture,
        recon: &mut Picture,
    ) -> (PlaneResidual, TxSplit, LumaLeaves) {
        let (split, prediction_sse) = if is_inter {
            self.choose_tx_split(block, prediction, source, recon)
        } else {
            (TxSplit::NONE, None)
        };
        if !split.split {
            let luma = self.code_plane(
                block,
                PlaneIndex::Y,
                prediction,
                source,
                recon,
                prediction_sse,
            );
            return (luma, split, LumaLeaves::EMPTY);
        }
        if prediction_sse.is_none() {
            self.predict_plane(block, PlaneIndex::Y, prediction, recon);
        }
        let leaves = self.code_luma_tree(block, prediction, source, recon, split);
        let tx = TxSize::from_log2(block.log2_size()).expect("supported transform size");
        let mut luma = PlaneResidual::uncoded(tx);
        luma.eob = usize::from(leaves.iter().any(|leaf| leaf.eob > 0));
        (luma, split, leaves)
    }

    /// The inter transform tree of `block` (AV1 §5.11.17), the single
    /// decision point for it: one level of split where four quarter
    /// transforms beat the block transform on the estimated cost (current
    /// CDF coefficient bits plus the distortion left after quantisation, as
    /// [`Self::residual_rd_cost`] estimates it) plus the split flag's bits.
    /// The largest quarter's prediction error exceeds
    /// `inter_tx_split_concentration` times the quarters' mean.
    fn error_concentrated(&self, n: usize, src: &PlaneView<'_>, pred: &PlaneView<'_>) -> bool {
        let quarters = nc_encoder::quadrant_sse(&self.dsp, src, pred, n);
        let total: u64 = quarters.iter().sum();
        let largest = quarters.into_iter().max().unwrap_or(0);
        largest as f64 * 4.0 > f64::from(self.params.inter_tx_split_concentration) * total as f64
    }

    /// Past qindex 255 (`lambda_scale` > 1) rate control wants a coarser
    /// step than AV1 has, and `TX_64X64` is the size that cannot follow:
    /// its dequantiser divides by 4 against `TX_32X32`'s 2 (§7.12.3), so at
    /// qindex 255 one level is 1828/512 = 3.6 sample values of basis
    /// amplitude, a `TX_32X32` level twice that. The 180p and 360p encodes of
    /// the same `CrowdRun` at 100 kbps quantise at about 6.3 (`TX_16X16` at
    /// qindex 212); 720p `TX_64X64` at 3.6 skipped 83% of the picture
    /// (stale patches). Four `TX_32X32`s at 7.1 code the same low
    /// frequencies coarser. Splitting from just past the ceiling (720p
    /// AV1, 100 kbps, PSNR-Y / MS-SSIM): `CrowdRun` 20.00/.584 →
    /// 20.22/.609, `ParkJoy` 19.75/.600 → 19.82/.609, but `FoodMarket`
    /// 26.83/.769 → 26.83/.767 and VMAF −1.6, where the planned step is
    /// barely past the largest and `TX_32X32` is too coarse. From twice the
    /// λ (√2 the step) `FoodMarket` is unchanged and `CrowdRun` keeps the gain.
    fn split_past_ceiling(&self, block: &Block) -> Option<TxSplit> {
        (self.params.ceiling_tx_split > 0.0
            && self.lambda_scale >= self.params.ceiling_tx_split
            && block.log2_size() == CEILING_SPLIT_LOG2)
            .then_some(TxSplit {
                split: true,
                quadrants: [false; 4],
            })
    }

    /// The transform split of a block when the split search is off: a
    /// refined 64x64 block codes four 32x32 transforms, because the 64x64
    /// transform codes only its low 32x32 frequencies (AV1 §7.13.3) and
    /// cannot restore the detail the refinement is for (a still region
    /// copied from a starved key stayed 9 dB short for good:
    /// `nc-cli/tests/static_recovery.rs`).
    fn refined_tx_split(&self, block: &Block) -> TxSplit {
        if self.refining_block() && block.log2_size() == CEILING_SPLIT_LOG2 {
            TxSplit {
                split: true,
                quadrants: [false; 4],
            }
        } else {
            TxSplit::NONE
        }
    }

    /// A split decided without the search: the stress test's draw, the
    /// refined-block rule when the search is off, the ceiling split.
    fn decided_tx_split(&mut self, block: &Block) -> Option<TxSplit> {
        if let Some(random) = self.random.as_mut() {
            return Some(random.tx_split());
        }
        if self.params.inter_tx_split < 0.5 {
            return Some(self.refined_tx_split(block));
        }
        self.split_past_ceiling(block)
    }

    /// The SSE is present when the trial has already written the luma
    /// prediction into `recon`, where the following coding step can use it.
    fn choose_tx_split(
        &mut self,
        block: &Block,
        prediction: &Prediction<'_>,
        source: &Picture,
        recon: &mut Picture,
    ) -> (TxSplit, Option<u32>) {
        if self.tx_mode != TxMode::Select || block.log2_size() < MIN_TX_SPLIT_LOG2 {
            return (TxSplit::NONE, None);
        }
        if let Some(split) = self.decided_tx_split(block) {
            return (split, None);
        }
        // Coarse quantizers code too few high frequencies for quarter
        // transforms to pay their syntax (`gate.tx_split_skip_min_quantizer`):
        // such blocks split as with the search off.
        if WorkGate::tx_split_skip(&self.gates).admits_quantizer(self.block_relative_quantizer()) {
            return (self.refined_tx_split(block), None);
        }
        let n = block.size();
        self.predict_plane(block, PlaneIndex::Y, prediction, recon);
        let size = BlockSize::new(n, n).expect("square AV1 block size");
        let src = source
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside source");
        let pred = recon
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside reconstruction");
        // Blocks whose prediction error is below `inter_tx_split_energy` · λ
        // per sample keep the block transform without trial transforms:
        // their residual quantises to little or nothing at any size.
        let stats = self
            .known_luma_stats(block, prediction)
            .unwrap_or_else(|| self.dsp.variance(size, &src, &pred));
        let sse = stats.sse;
        if (sse as f32) < self.params.inter_tx_split_energy * self.lambda() * (n * n) as f32 {
            return (TxSplit::NONE, Some(sse));
        }
        // A block whose luma the unsplit path drops before the transform
        // (`code_plane`'s light-PD1 skip) keeps one transform: a split would
        // code a residual the encoder has already decided is not worth
        // coding (static_otw_homes390: 4.45x P-frame bits for +0.6 dB).
        if let Prediction::Inter { mv, .. } = prediction
            && self.pre_tx_skip_enabled()
            && self.skip_luma_before_transform(block, *mv, (sse, Some(stats)), &src, &pred)
        {
            return (TxSplit::NONE, Some(sse));
        }
        // Splitting pays where the error is concentrated in part of the
        // block: quarter transforms code that part and leave the rest
        // empty. With `inter_tx_split_concentration` > 0 only blocks whose
        // largest quarter error exceeds that multiple of the quarters' mean
        // get the trial transforms.
        if self.params.inter_tx_split_concentration > 0.0
            && !self.error_concentrated(n, &src, &pred)
        {
            return (TxSplit::NONE, Some(sse));
        }
        self.dsp
            .residual(size, &src, &pred, &mut self.scratch.tree_residual, n);
        let tx = TxSize::from_log2(block.log2_size()).expect("supported transform size");
        let (whole, whole_nonzero) = self.residual_cost(
            tx,
            PlaneIndex::Y,
            true,
            DC_PRED,
            u64::from(sse),
            CoefficientRate::Coded,
            Some((n, 0)),
        );
        // `code_plane` reuses these levels if the block keeps one transform.
        let coded = tx.coded_size();
        let originals = self.trial_coefficients_reusable();
        let scratch = &mut self.scratch;
        scratch.intra_levels[..coded * coded].copy_from_slice(&scratch.levels[0][..coded * coded]);
        if originals {
            scratch.intra_originals[..coded * coded]
                .copy_from_slice(&scratch.original_coefficients[..coded * coded]);
        }
        scratch.cached_intra = Some(CachedIntraLevels {
            block: *block,
            mode: None,
            nonzero: whole_nonzero,
            originals,
        });
        // Where the block transform quantises to nothing, the quarters are not
        // tried: a split only pays for coefficients the block transform
        // cannot code compactly, and most inter blocks have none (skips
        // four trial transforms on 80-90% of P blocks). Stage 0 of a staged
        // decision (`gate.tx_split_min_nonzero`, default 1: that exit
        // alone): the whole transform's nonzero count ranks the split
        // before its four exact pricings. What it skips: the quarters of
        // blocks whose whole transform kept fewer levels. Why safe: those
        // rarely split; AV1 medium, 4 quick clips x 2 qindex, 31 f
        // (probe branch staged-md-probe): whole transforms with 1-4
        // nonzero levels are 22 % of the trials, split in 0.6 % of them and
        // carry 0.1 % of the split's gain; 5-8 levels 24 % of the trials, 5 %
        // split, 3 % of the gain. Stream effect: in the commit message.
        let min_nonzero = self.gates.tx_split_min_nonzero.round().max(1.0) as u32;
        if whole_nonzero < min_nonzero {
            return (TxSplit::NONE, Some(sse));
        }
        let (quarters, nonzero) = self.price_tx_quarters(n, block.log2_size() - 1, originals);
        self.scratch.tree_trial = Some((*block, nonzero, originals));
        let ctx = tx_partition::split_context(
            &self.grids.txfm,
            block.x >> MI_LOG2,
            block.y >> MI_LOG2,
            block.log2_size(),
            block.log2_size(),
        );
        let flag = &self.cdfs.txfm_split[ctx];
        let split_bits = flag.bits(1) - flag.bits(0);
        // The unsplit block may also drop its residual (distortion = the
        // prediction SSE, as the residual RD checks in `code_plane` price
        // it), so the split must beat the cheaper of coding and not coding.
        let unsplit = whole.min(sse as f32);
        let split = if quarters + self.lambda() * split_bits < unsplit {
            TxSplit {
                split: true,
                quadrants: [false; 4],
            }
        } else {
            TxSplit::NONE
        };
        (split, Some(sse))
    }

    /// The four `half`-sized quarter transforms of the residual in
    /// `scratch.tree_residual` (row stride `n`), priced as
    /// [`Self::tree_transform_cost`] prices them: their summed cost and
    /// each one's nonzero count. Their levels (and, with `originals`, their
    /// coefficients) are kept for `code_luma_tree` if the split wins.
    fn price_tx_quarters(&mut self, n: usize, half: u8, originals: bool) -> (f32, [u32; 4]) {
        let step = 1 << half;
        let quarter_area = {
            let coded = TxSize::from_log2(half)
                .expect("supported transform size")
                .coded_size();
            coded * coded
        };
        let mut quarters = 0.0;
        let mut nonzero = [0_u32; 4];
        for (i, count) in nonzero.iter_mut().enumerate() {
            let (cost, n_quarter) =
                self.tree_transform_cost(n, ((i % 2) * step, (i / 2) * step), half);
            quarters += cost;
            *count = n_quarter;
            // `code_luma_tree` reuses each quarter's levels (and, for the
            // trellis, coefficients) if the split wins.
            let scratch = &mut self.scratch;
            let quarter = i * quarter_area..(i + 1) * quarter_area;
            scratch.tree_levels[quarter.clone()]
                .copy_from_slice(&scratch.levels[0][..quarter_area]);
            if originals {
                scratch.tree_originals[quarter]
                    .copy_from_slice(&scratch.original_coefficients[..quarter_area]);
            }
        }
        (quarters, nonzero)
    }

    /// Estimated cost (and nonzero count) of the `tx_log2` inter luma
    /// transform at `offset` in the block residual (`scratch.tree_residual`,
    /// row stride `stride`).
    fn tree_transform_cost(
        &mut self,
        stride: usize,
        (x, y): (usize, usize),
        tx_log2: u8,
    ) -> (f32, u32) {
        let tx = TxSize::from_log2(tx_log2).expect("supported transform size");
        let t = tx.size();
        let offset = y * stride + x;
        let mut sse = 0_u64;
        for row in 0..t {
            let from = &self.scratch.tree_residual[offset + row * stride..][..t];
            sse += from
                .iter()
                .map(|&r| u64::from((i32::from(r) * i32::from(r)).unsigned_abs()))
                .sum::<u64>();
        }
        self.residual_cost(
            tx,
            PlaneIndex::Y,
            true,
            DC_PRED,
            sse,
            CoefficientRate::Coded,
            Some((stride, offset)),
        )
    }

    /// Predict, transform, quantise and reconstruct the luma of an inter
    /// block coded with the transform tree `split`; the leaves' levels go
    /// to `scratch.tree_levels` in coding order.
    #[allow(clippy::too_many_lines)] // Keep each leaf's quantization and reconstruction together.
    fn code_luma_tree(
        &mut self,
        block: &Block,
        prediction: &Prediction<'_>,
        source: &Picture,
        recon: &mut Picture,
        split: TxSplit,
    ) -> LumaLeaves {
        let policy = self.forward_policy(true);
        // Quarter levels the split decision already quantised, if this tree
        // is exactly its one-level split.
        let trial = self
            .scratch
            .tree_trial
            .take()
            .filter(|(b, _, _)| *b == *block && split.quadrants == [false; 4])
            // The trellis needs the unquantised coefficients.
            .filter(|&(_, _, originals)| originals || self.trellis.is_none());
        // Past qindex 255 the leaves are quantised as if at the planned step,
        // as `code_plane` quantises a whole block: without it the ceiling
        // split (`split_past_ceiling`) coded every 64x64 at plain qindex 255,
        // so bits rose with the planned level and rate control ran to the
        // top of its headroom (1080p, 150 kbps, Fast with the split search:
        // level 362, the stream 18 % under its target).
        let headroom = self.lambda_scale > 1.0;
        let planned_min_level = self.planned_min_level(PlaneIndex::Y);
        let mut offset = 0;
        let mut leaves = LumaLeaves::EMPTY;
        for (index, &(dx, dy, log2)) in split
            .leaves(block.log2_size())
            .as_slice()
            .iter()
            .enumerate()
        {
            let tx = TxSize::from_log2(log2).expect("supported transform size");
            let t = tx.size();
            let coded_area = tx.coded_area();
            let (x, y) = ((block.x + dx) as isize, (block.y + dy) as isize);
            let size = BlockSize::new(t, t).expect("square transform size");
            let src = source
                .plane(PlaneIndex::Y)
                .region(x, y, t, t)
                .expect("transform inside source");
            let mut dst = recon
                .plane_mut(PlaneIndex::Y)
                .region_mut(x, y, t, t)
                .expect("transform inside reconstruction");
            let leaf = Block::square(block.x + dx, block.y + dy, log2);
            let trellis = self.trellis_block(&leaf, PlaneIndex::Y, prediction, false);
            let scratch = &mut self.scratch;
            let quantizer = self.steps.quantizer(tx, self.rounding_q7);
            let matrix = quantizer_matrix(
                self.frame_qm,
                PlaneIndex::Y,
                tx,
                Av1TxType::DctDct,
                self.block_q_idx == 0,
            );
            let mut eob = if let Some((_, counts, _)) = trial {
                match trellis {
                    // The split decision's coefficients (a fresh transform
                    // of the same residual under the same forward policy),
                    // quantised by the trellis.
                    Some(leaf_trellis) => trellis_quantize(
                        &self.dsp,
                        (&mut self.cdfs.coeff, &self.grids.contexts),
                        &mut scratch.trellis,
                        leaf_trellis,
                        tx,
                        policy,
                        &quantizer,
                        matrix,
                        &scratch.tree_originals[offset..offset + coded_area],
                        &mut scratch.tree_levels[offset..offset + coded_area],
                    ),
                    None => quantized_eob(
                        &self.dsp,
                        tx,
                        &scratch.tree_levels[offset..offset + coded_area],
                        counts[index],
                        policy,
                    ),
                }
            } else {
                self.dsp
                    .residual(size, &src, &dst.as_view(), &mut scratch.residual, t);
                let levels = &mut scratch.tree_levels[offset..offset + coded_area];
                if let Some(leaf_trellis) = trellis {
                    if scratch.original_coefficients.is_empty() {
                        scratch.original_coefficients.resize(MAX_CODED_AREA, 0);
                    }
                    let original = &mut scratch.original_coefficients[..coded_area];
                    forward_dct_with(&self.dsp, policy, tx, &scratch.residual, t, original);
                    trellis_quantize(
                        &self.dsp,
                        (&mut self.cdfs.coeff, &self.grids.contexts),
                        &mut scratch.trellis,
                        leaf_trellis,
                        tx,
                        policy,
                        &quantizer,
                        matrix,
                        original,
                        levels,
                    )
                } else {
                    forward_dct_with(&self.dsp, policy, tx, &scratch.residual, t, levels);
                    let nonzero =
                        quantize_coded_qm(&self.dsp, policy, tx, levels, &quantizer, matrix);
                    quantized_eob(&self.dsp, tx, levels, nonzero, policy)
                }
            };
            let levels = &mut scratch.tree_levels[offset..offset + coded_area];
            if headroom && eob > 0 {
                let kept = nc_encoder::apply_planned_dead_zone(levels, planned_min_level) as u32;
                eob = quantized_eob(&self.dsp, tx, levels, kept, policy);
            }
            if eob > 0 {
                eob = mds3::shave_trailing_ones(
                    coefficient_scan(tx),
                    levels,
                    eob,
                    self.shave_min_zero_run,
                );
            }
            if eob > 0 {
                let area = if eob == 1 {
                    1
                } else {
                    dequantized_extent(tx, eob)
                };
                let dequant = &mut scratch.dequant[..coded_area];
                dequantize_qm(
                    &self.dsp,
                    &levels[..area],
                    &quantizer,
                    matrix,
                    &mut dequant[..area],
                );
                if eob == 1 {
                    inverse_dct_dc_add(&self.dsp, tx, dequant[0], &mut dst);
                } else {
                    inverse_dct_add(&self.dsp, tx, dequant, eob, &mut dst);
                }
            }
            leaves.push(LumaLeaf {
                dx: dx as u8,
                dy: dy as u8,
                log2,
                eob: eob as u16,
                offset: offset as u16,
            });
            offset += coded_area;
        }
        leaves
    }

    /// Transform-size syntax of a block in a `TX_MODE_SELECT` frame (AV1
    /// §5.11.15–17) and its transform-size contexts: an inter block's tree,
    /// an intra block's `tx_depth` (always 0: the block transform), nothing
    /// for a skipped inter block.
    pub(super) fn write_tx_size(
        &mut self,
        block: &Block,
        is_inter: bool,
        skip: bool,
        split: TxSplit,
        above: Option<ModeInfo>,
        left: Option<ModeInfo>,
    ) {
        let (mi_col, mi_row) = (block.x >> MI_LOG2, block.y >> MI_LOG2);
        let side_mi = block.size() >> MI_LOG2;
        let side = block.size() as u8;
        if is_inter && skip {
            self.grids.txfm.fill(mi_col, mi_row, side_mi, side);
            return;
        }
        if !is_inter {
            let category = tx_partition::tx_size_category(block.log2_size());
            let ctx = tx_partition::tx_size_context(
                &self.grids.txfm,
                above,
                left,
                mi_col,
                mi_row,
                block.log2_size(),
            );
            self.writer.write_symbol(
                0,
                &mut self.cdfs.tx_depth[category][ctx],
                tx_partition::tx_depth_symbols(block.log2_size()),
            );
            self.grids.txfm.fill(mi_col, mi_row, side_mi, side);
            return;
        }
        let ctx = tx_partition::split_context(
            &self.grids.txfm,
            mi_col,
            mi_row,
            block.log2_size(),
            block.log2_size(),
        );
        self.writer
            .write_bool(split.split, &mut self.cdfs.txfm_split[ctx]);
        if !split.split {
            self.grids.txfm.fill(mi_col, mi_row, side_mi, side);
            return;
        }
        let half = block.log2_size() - 1;
        let half_mi = side_mi / 2;
        for (i, &quadrant) in split.quadrants.iter().enumerate() {
            let (col, row) = (mi_col + (i % 2) * half_mi, mi_row + (i / 2) * half_mi);
            if TxSplit::flag_coded(1, half) {
                let ctx = tx_partition::split_context(
                    &self.grids.txfm,
                    col,
                    row,
                    block.log2_size(),
                    half,
                );
                self.writer
                    .write_bool(quadrant, &mut self.cdfs.txfm_split[ctx]);
            }
            if quadrant && TxSplit::flag_coded(1, half) {
                let quarter_mi = half_mi / 2;
                for j in 0..4 {
                    let (c, r) = (col + (j % 2) * quarter_mi, row + (j / 2) * quarter_mi);
                    self.grids
                        .txfm
                        .fill(c, r, quarter_mi.max(1), 1 << (half - 1));
                }
            } else {
                self.grids.txfm.fill(col, row, half_mi, 1 << half);
            }
        }
    }

    /// Coefficients of a split luma transform tree, leaf by leaf, each with
    /// its own neighbour contexts (AV1 §5.11.35 `transform_tree`).
    pub(super) fn write_luma_tree(&mut self, block: &Block, leaves: &[LumaLeaf]) {
        for leaf in leaves {
            let tx = TxSize::from_log2(leaf.log2).expect("supported transform size");
            let coded_area = tx.coded_area();
            let units = tx.size() >> MI_LOG2;
            let span = ContextSpan {
                x4: (block.x + usize::from(leaf.dx)) >> MI_LOG2,
                y4: ((block.y + usize::from(leaf.dy)) >> MI_LOG2) & (SB_MI_UNITS - 1),
                w4: units,
                h4: units,
            };
            let (above, left) = self.context_slices(0, span);
            let ctx = TxbContext::derive(PlaneType::Luma, false, above, left);
            let offset = usize::from(leaf.offset);
            let eob = usize::from(leaf.eob);
            let levels = &self.scratch.tree_levels[offset..offset + coded_area];
            self.node_trials
                .note_coded_block(Some(leaf.log2), || nonzero_levels(levels, eob));
            let value = self.cdfs.coeff.write_block(
                &mut self.writer,
                tx,
                PlaneType::Luma,
                TypeSyntax::Inter,
                ctx,
                levels,
                eob,
            );
            self.set_contexts(0, span, value);
        }
    }
}

/// Block size (log2) whose transform splits past the largest quantizer
/// (`av1.ceiling_tx_split`): the 64x64 transform's dequantiser is the finest.
pub(super) const CEILING_SPLIT_LOG2: u8 = 6;
