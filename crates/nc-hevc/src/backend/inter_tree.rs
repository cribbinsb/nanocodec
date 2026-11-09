//! Rate-distortion inter transform trees (`hevc.inter_tu_split`): every
//! inter CU's residual quadtree is decided node by node (HEVC §7.3.8.8,
//! `max_transform_hierarchy_depth_inter`).
//!
//! A node is coded whole (all three planes) and, where its luma residual is
//! unevenly spread (`hevc.inter_tu_split_spread`), also split into four;
//! the cheaper by `SSE + λ · bits` (CABAC estimates) is kept. The CU's
//! prediction is fixed, so the alternatives differ only in their residual.
//! The diffuse-chroma TU16 heuristic (`hevc.tu16_chroma_concentration`)
//! still forces its 32x32 splits without a trial.
//!
//! Inter transforms stay at 8x8 and above: 4x4 inter blocks would need
//! deblocking strengths per 4-sample segment inside a cell, which the
//! 8x8 grid does not keep.

use nc_common::{Picture, PlaneIndex, PlaneView};
use nc_dsp::BlockSize;
use nc_encoder::Block;

use super::rd::SavedSquare;
use super::{HevcBackend, plane_rect};
use crate::syntax::{
    TransformUnit, TransformUnits, min_transform_log2, split_transform_flag_present,
};

/// Smallest inter transform the encoder codes (8x8; see the module doc).
const MIN_INTER_TU_LOG2: u8 = 3;
/// The TU16 heuristic's node size.
const TU16_PARENT_LOG2: u8 = 5;

/// What an inter CU's transform tree shares while it is coded.
#[derive(Debug, Clone, Copy)]
struct InterTree {
    cu: Block,
    /// Smallest transform the syntax allows in this CU.
    min_log2: u8,
}

impl HevcBackend {
    /// Code the transform tree of inter `block` from its prediction.
    pub(super) fn code_inter_tree(
        &self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
    ) -> TransformUnits {
        let min_log2 = min_transform_log2(
            block.log2_size,
            self.info.inter_transform_depth,
            self.info.max_transform_log2,
        );
        let mut tus = TransformUnits::default();
        let tree = InterTree {
            cu: *block,
            min_log2,
        };
        self.code_inter_node(&tree, *block, false, source, recon, &mut tus);
        tus
    }

    /// Code `node` of the tree into `tus`. Returns its cost when `costed`
    /// (inside a parent's trial), else 0.
    fn code_inter_node(
        &self,
        tree: &InterTree,
        node: Block,
        costed: bool,
        source: &Picture,
        recon: &mut Picture,
        tus: &mut TransformUnits,
    ) -> f32 {
        let cu = &tree.cu;
        let max_log2 = self.info.max_transform_log2;
        let forced = node.log2_size > max_log2
            || (node.log2_size == TU16_PARENT_LOG2
                && self.tu16_chroma_concentration_q16 > 0
                && self.prefer_tu16(cu, source, node.x, node.y));
        if forced {
            return node
                .quadrants()
                .into_iter()
                .map(|child| self.code_inter_node(tree, child, costed, source, recon, tus))
                .sum();
        }
        let depth = usize::from(cu.log2_size - node.log2_size);
        let flag_present =
            split_transform_flag_present(node.log2_size, depth, tree.min_log2, max_log2, false);
        // Split gate: an evenly spread residual gains little from four
        // smaller transforms.
        let try_split = flag_present
            && node.log2_size > MIN_INTER_TU_LOG2
            && self.luma_residual_spread(cu, &node, source) >= self.tools.inter_tu_split_spread;
        let tu = self.code_inter_tu(cu, (node.x, node.y, node.log2_size), source, recon);
        let flag_bits = |split| self.split_transform_bits(node.log2_size, flag_present, split);
        let leaf_cost = if costed || try_split {
            self.inter_tu_cost(&tu, depth, source, recon) + self.rd_lambda() * flag_bits(false)
        } else {
            0.0
        };
        // A node the unsplit path leaves without residual (the zero bounds
        // and quantiser dropped it) is never split: four smaller transforms
        // would code what the whole one judged noise.
        // Detail gate: a leaf already cheap per sample (below
        // `inter_tu_split_min_cost` λ) gains little from a split.
        let area = (node.size() * node.size()) as f32;
        let detailed = leaf_cost >= self.tools.inter_tu_split_min_cost * self.rd_lambda() * area;
        if !(try_split && tu.coded() && detailed) {
            tus.push(tu);
            return leaf_cost;
        }
        // The split must also beat leaving the node uncoded (prediction
        // only), so it never pays to code noise the whole node's cost
        // would rather drop.
        let uncoded_cost =
            self.inter_uncoded_cost(cu, &node, depth, source) + self.rd_lambda() * flag_bits(false);
        let saved = PlaneIndex::ALL.map(|plane| {
            SavedSquare::save(
                recon,
                plane,
                plane_rect(plane, node.x, node.y, node.log2_size),
            )
        });
        let start = tus.as_slice().len();
        let split_cost = self.rd_lambda() * flag_bits(true)
            + node
                .quadrants()
                .into_iter()
                .map(|child| self.code_inter_node(tree, child, true, source, recon, tus))
                .sum::<f32>();
        if split_cost < leaf_cost.min(uncoded_cost) {
            return split_cost;
        }
        for square in &saved {
            square.restore(recon);
        }
        tus.truncate(start);
        tus.push(tu);
        leaf_cost
    }

    /// `SSE + λ · bits` of `node` coded without residual: the prediction's
    /// error and three zero coded-block flags.
    fn inter_uncoded_cost(&self, cu: &Block, node: &Block, depth: usize, source: &Picture) -> f32 {
        let distortion: u64 = PlaneIndex::ALL
            .into_iter()
            .map(|plane| {
                let (x, y, n) = plane_rect(plane, node.x, node.y, node.log2_size);
                let (cu_x, cu_y, stride) = plane_rect(plane, cu.x, cu.y, cu.log2_size);
                let start = (y - cu_y) * stride + x - cu_x;
                let pred = PlaneView::new(&self.inter_pred[plane as usize][start..], stride, n, n)
                    .expect("prediction covers the node");
                let src = source.plane(plane).view();
                let src = src.sub_view(x, y, n, n).expect("node inside the picture");
                let size = BlockSize::new(n, n).expect("transform sizes 4..32");
                u64::from(self.dsp.variance(size, &src, &pred).sse)
            })
            .sum();
        let bits = 2.0 * self.bin_bits(self.contexts.cbf_chroma[depth], false)
            + self.bin_bits(self.contexts.cbf_luma[usize::from(depth == 0)], false);
        distortion as f32 + self.rd_lambda() * bits
    }

    /// `SSE + λ · bits` of a coded inter transform unit at `depth`.
    fn inter_tu_cost(
        &self,
        tu: &TransformUnit,
        depth: usize,
        source: &Picture,
        recon: &Picture,
    ) -> f32 {
        let distortion: u64 = PlaneIndex::ALL
            .into_iter()
            .map(|plane| {
                self.reconstruction_sse(
                    source,
                    recon,
                    plane,
                    plane_rect(plane, tu.x, tu.y, tu.log2),
                )
            })
            .sum();
        let chroma_flags = self.bin_bits(self.contexts.cbf_chroma[depth], tu.cb.coded)
            + self.bin_bits(self.contexts.cbf_chroma[depth], tu.cr.coded);
        let bits = chroma_flags
            + self.bin_bits(
                self.contexts.cbf_luma[usize::from(depth == 0)],
                tu.luma.coded,
            )
            + self.residual_bits(&tu.luma, true)
            + self.residual_bits(&tu.cb, false)
            + self.residual_bits(&tu.cr, false);
        distortion as f32 + self.rd_lambda() * bits
    }

    /// [`HevcBackend::residual_spread`] of `node`'s luma inter residual.
    fn luma_residual_spread(&self, cu: &Block, node: &Block, source: &Picture) -> f32 {
        let n = node.size();
        let start = (node.y - cu.y) * cu.size() + node.x - cu.x;
        let pred = PlaneView::new(&self.inter_pred[0][start..], cu.size(), n, n)
            .expect("prediction covers the node");
        let src = source.plane(PlaneIndex::Y).view();
        let src = src
            .sub_view(node.x, node.y, n, n)
            .expect("node inside the picture");
        self.residual_spread(&src, &pred, n)
    }
}
