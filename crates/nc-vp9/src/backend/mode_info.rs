//! Mode-info syntax (VP9 §6.4): partition probabilities, segment ids, the block's
//! modes, references and vectors, `tx_size`, and the mode and context costs.

use super::Vp9Backend;
use crate::bool_coder::BitSink;
use crate::mvref::MvRefs;
use crate::probs::{Counts, FrameContext, SWITCHABLE_CONTEXTS, SWITCHABLE_FILTERS};
use crate::recorder::TileRecorder;
use crate::transform::TxSize;
use crate::types::{InterMode, ModeInfo, ModeInfoGrid, Mv, max_tx_size, size_group};
use crate::{contexts, motion, recorder, segmentation, tables, tree};
use nc_encoder::{Block, BlockDecision, PredictionMode};

impl Vp9Backend {
    pub(super) fn partition_probs(&self, row: usize, col: usize, log2: u8) -> [u8; 3] {
        let ctx = self.grids.contexts.partition(row, col, log2);
        if self.header.key {
            tables::KF_PARTITION[ctx]
        } else {
            self.context.partition[ctx]
        }
    }

    /// Write a block's segment id (`intra_segment_id` / `inter_segment_id`,
    /// VP9 §6.4): predicted from the last map or explicit.
    fn write_segment_id(&mut self, row: usize, col: usize, info: &ModeInfo) {
        let own_tree_probs = self.own_segment_tree_probs();
        let segmentation = &self.header.segmentation;
        if !segmentation.enabled {
            return;
        }
        if let Some(pred_probs) = segmentation.temporal {
            let ctx = segmentation::prediction_context(&self.grids.grid, row, col);
            self.writer.write(info.segment_predicted, pred_probs[ctx]);
        }
        if info.segment_predicted {
            return;
        }
        if own_tree_probs {
            self.writer.write_segment_id(info.segment_id);
        } else {
            tree::write(
                &mut self.writer,
                segmentation::SEGMENT_TREE,
                &segmentation.tree_probs,
                usize::from(info.segment_id),
            );
        }
    }

    /// Write a block's mode info (VP9 §6.4.3 key frames, §6.4.11 inter
    /// frames): skip, then intra modes or the inter references, mode and
    /// vector differences. `refs`: the reference vectors into each reference an
    /// inter block predicts from.
    #[allow(clippy::too_many_lines)]
    pub(super) fn write_mode_info(
        &mut self,
        row: usize,
        col: usize,
        info: &ModeInfo,
        refs: &[MvRefs],
    ) {
        self.write_segment_id(row, col, info);
        let fc = &self.context;
        let counts = &mut self.counts;
        let skip_ctx = contexts::skip(&self.grids.grid, row, col);
        self.writer
            .write_mode(info.skip, fc.skip[skip_ctx], recorder::skip_slot(skip_ctx));
        counts.skip[skip_ctx][usize::from(info.skip)] += 1;
        if self.header.key {
            write_tx_size(
                &mut self.writer,
                fc,
                counts,
                &self.grids.grid,
                row,
                col,
                info,
                self.lossless,
            );
            let (above, left) = contexts::key_frame_modes(&self.grids.grid, row, col);
            let y_probs = &tables::KF_Y_MODE[above as usize][left as usize];
            let uv_probs = &tables::KF_UV_MODE[info.y_mode as usize];
            tree::write(
                &mut self.writer,
                tree::INTRA_MODE,
                y_probs,
                info.y_mode as usize,
            );
            tree::write(
                &mut self.writer,
                tree::INTRA_MODE,
                uv_probs,
                info.uv_mode as usize,
            );
            return;
        }
        let intra_inter = contexts::intra_inter(&self.grids.grid, row, col);
        self.writer.write_mode(
            info.is_inter(),
            fc.intra_inter[intra_inter],
            recorder::intra_inter_slot(intra_inter),
        );
        counts.intra_inter[intra_inter][usize::from(info.is_inter())] += 1;
        write_tx_size(
            &mut self.writer,
            fc,
            counts,
            &self.grids.grid,
            row,
            col,
            info,
            self.lossless,
        );
        if let Some((mode, mv)) = info.inter {
            if self.header.between {
                let ctx = contexts::comp_inter(&self.grids.grid, row, col);
                self.writer.write_mode(
                    info.is_compound(),
                    fc.comp_inter[ctx],
                    recorder::comp_inter_slot(ctx),
                );
                counts.comp_inter[ctx][usize::from(info.is_compound())] += 1;
            }
            if info.is_compound() {
                let ctx = contexts::comp_ref(&self.grids.grid, row, col);
                self.writer
                    .write_mode(false, fc.comp_ref[ctx], recorder::comp_ref_slot(ctx)); // LAST_FRAME
                counts.comp_ref[ctx][0] += 1;
            } else {
                let p1 = contexts::single_ref_p1(&self.grids.grid, row, col);
                self.writer.write_mode(
                    info.secondary_ref,
                    fc.single_ref[p1][0],
                    recorder::single_ref_slot(p1, 0),
                );
                counts.single_ref[p1][0][usize::from(info.secondary_ref)] += 1;
                if info.secondary_ref {
                    let p2 = contexts::single_ref_p2(&self.grids.grid, row, col);
                    self.writer.write_mode(
                        false,
                        fc.single_ref[p2][1],
                        recorder::single_ref_slot(p2, 1),
                    ); // GOLDEN_FRAME
                    counts.single_ref[p2][1][0] += 1;
                }
            }
            let mode_context = refs[0].mode_context;
            let mode_probs = &fc.inter_mode[mode_context];
            self.writer.write_mode_tree(
                tree::INTER_MODE,
                mode_probs,
                recorder::inter_mode_slot(mode_context),
                mode as usize,
            );
            counts.inter_mode[mode_context][mode as usize] += 1;
            if self.header.interp_filter.is_none() {
                let ctx = contexts::switchable_interp(&self.grids.grid, row, col);
                let symbol = contexts::filter_symbol(info.filter);
                self.writer.write_mode_tree(
                    tree::SWITCHABLE_INTERP,
                    &fc.switchable_interp[ctx],
                    recorder::switchable_interp_slot(ctx),
                    symbol,
                );
                counts.switchable_interp[ctx][symbol] += 1;
            }
            let vectors = std::iter::once(mv).chain(info.golden_mv).zip(refs);
            for (mv, refs) in vectors.filter(|_| mode == InterMode::New) {
                let mv = Mv::from(mv);
                let (dr, dc) = (mv.row - refs.nearest.row, mv.col - refs.nearest.col);
                let usehp = self.header.allow_hp && motion::uses_high_precision(refs.nearest);
                motion::encode(&mut self.writer, dr, dc, fc, counts, usehp)
                    .expect("engine vectors are within the coded range");
            }
            return;
        }
        let group = size_group(info.size_log2);
        counts.y_mode[group][info.y_mode as usize] += 1;
        counts.uv_mode[info.y_mode as usize][info.uv_mode as usize] += 1;
        self.writer.write_mode_tree(
            tree::INTRA_MODE,
            &fc.y_mode[group],
            recorder::y_mode_slot(group),
            info.y_mode as usize,
        );
        tree::write(
            &mut self.writer,
            tree::INTRA_MODE,
            &fc.uv_mode[info.y_mode as usize],
            info.uv_mode as usize,
        );
    }

    /// The largest transform the block's residual search starts from.
    pub(super) fn largest_tx(&self, block: &Block, decision: &BlockDecision) -> TxSize {
        if self.lossless {
            TxSize::Tx4
        } else if matches!(decision.mode, PredictionMode::Inter(_)) {
            // Speed lever (`vp9.inter_max_tx_log2`): smaller transforms for
            // large inter blocks. Measured in docs/handoff/vp9-faster.md.
            let cap = self.params.inter_max_tx_log2.round() as u8;
            max_tx_size(block.log2_size().min(cap))
        } else {
            max_tx_size(block.log2_size())
        }
    }
}

/// Write a block's transform size (`TX_MODE_SELECT`, VP9 §6.4.6 / libvpx
/// `write_selected_tx_size`): coded unless lossless or a skipped inter
/// block, which take the largest.
#[allow(clippy::too_many_arguments)]
fn write_tx_size(
    writer: &mut TileRecorder,
    fc: &FrameContext,
    counts: &mut Counts,
    grid: &ModeInfoGrid,
    row: usize,
    col: usize,
    info: &ModeInfo,
    lossless: bool,
) {
    let max = max_tx_size(info.size_log2);
    if lossless || (info.skip && info.is_inter()) {
        return;
    }
    let ctx = contexts::tx_size(grid, row, col, max);
    let probs = fc.tx_probs(max, ctx);
    let base = recorder::tx_slot(max, ctx);
    let size = info.tx_size as usize;
    writer.write_mode(size != 0, probs[0], base);
    if size != 0 && max >= TxSize::Tx16 {
        writer.write_mode(size != 1, probs[1], base + 1);
        if size != 1 && max >= TxSize::Tx32 {
            writer.write_mode(size != 2, probs[2], base + 2);
        }
    }
    counts.count_tx(max, ctx, info.tx_size);
}

/// Luma/chroma intra modes and inter modes.
pub(super) const INTRA_MODES: usize = 10;

const INTER_MODES: usize = 4;

/// `INTER_MODE_CONTEXTS`, `BLOCK_SIZE_GROUPS`.
const INTER_MODE_CONTEXTS: usize = 7;

const SIZE_GROUPS: usize = 4;

/// Bits of every mode symbol under one frame's probabilities. Mode
/// decision prices these per candidate (hundreds of thousands of times a
/// frame) while the probabilities only change between frames.
pub(super) struct ModeCosts {
    pub(super) inter: [[f32; INTER_MODES]; INTER_MODE_CONTEXTS],
    pub(super) mv: motion::MvCosts,
    pub(super) switchable: [[f32; SWITCHABLE_FILTERS]; SWITCHABLE_CONTEXTS],
    pub(super) y: [[f32; INTRA_MODES]; SIZE_GROUPS],
    pub(super) uv: [[f32; INTRA_MODES]; INTRA_MODES],
    pub(super) kf_y: [[[f32; INTRA_MODES]; INTRA_MODES]; INTRA_MODES],
    pub(super) kf_uv: [[f32; INTRA_MODES]; INTRA_MODES],
    /// The cheapest inter leaf's skip, intra/inter, reference and mode
    /// bits (each at its cheapest context).
    pub(super) leaf: f32,
}

/// The costs [`ModeCosts`] derives from a frame's probability context (all
/// but the key-frame intra tables, which are constant).
type ContextCosts = (
    [[f32; INTER_MODES]; INTER_MODE_CONTEXTS],
    motion::MvCosts,
    [[f32; SWITCHABLE_FILTERS]; SWITCHABLE_CONTEXTS],
    [[f32; INTRA_MODES]; SIZE_GROUPS],
    [[f32; INTRA_MODES]; INTRA_MODES],
    f32,
);

impl ModeCosts {
    pub(super) fn new(context: &FrameContext) -> Box<Self> {
        let (inter, mv, switchable, y, uv, leaf) = Self::of_context(context);
        Box::new(Self {
            inter,
            mv,
            switchable,
            y,
            uv,
            kf_y: tables::KF_Y_MODE.map(|row| row.map(|probs| intra_costs(&probs))),
            kf_uv: tables::KF_UV_MODE.map(|probs| intra_costs(&probs)),
            leaf,
        })
    }

    /// Recompute the costs of `context` in place: once a frame, keeping the
    /// allocation and the constant key-frame tables (1,100 tree costs).
    pub(super) fn refresh(&mut self, context: &FrameContext) {
        (
            self.inter,
            self.mv,
            self.switchable,
            self.y,
            self.uv,
            self.leaf,
        ) = Self::of_context(context);
    }

    fn of_context(context: &FrameContext) -> ContextCosts {
        let mean = |costs: &[f32]| costs.iter().sum::<f32>() / costs.len() as f32;
        let inter = context
            .inter_mode
            .map(|probs| symbol_costs::<INTER_MODES>(tree::INTER_MODE, &probs));
        let leaf = mean(&context.skip.map(|p| tree::bit_cost(true, p)))
            + mean(&context.intra_inter.map(|p| tree::bit_cost(true, p)))
            + mean(&context.single_ref.map(|p| tree::bit_cost(false, p[0])))
            + mean(&inter.map(|modes| modes.into_iter().fold(f32::INFINITY, f32::min)));
        (
            inter,
            motion::MvCosts::new(context),
            context
                .switchable_interp
                .map(|probs| symbol_costs::<SWITCHABLE_FILTERS>(tree::SWITCHABLE_INTERP, &probs)),
            context.y_mode.map(|probs| intra_costs(&probs)),
            context.uv_mode.map(|probs| intra_costs(&probs)),
            leaf,
        )
    }
}

/// The cost of every symbol of `tree` at `probs`.
fn symbol_costs<const N: usize>(tree: &tree::Tree, probs: &[u8]) -> [f32; N] {
    std::array::from_fn(|value| tree::cost(tree, probs, value))
}

/// The cost of every intra mode at `probs`.
fn intra_costs(probs: &[u8; 9]) -> [f32; INTRA_MODES] {
    symbol_costs::<INTRA_MODES>(tree::INTRA_MODE, probs)
}
