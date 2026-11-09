//! Inter-frame block partitioning: SVT-AV1's "very light PD0" (VLPD0).
//!
//! `docs/reference/svt-av1-m12-rtc.md` §2. Per superblock, before any block
//! is coded:
//!
//! 1. **Size cap.** The largest block is 32x32 instead of 64x64 when the
//!    spread of the superblock's 8x8 motion-search costs is high
//!    (`get_max_block_size_rtc`: `me_8x8_cost_variance > 50000 · q_weight`).
//! 2. **Depth removal.** Splitting below 32x32 is not even considered when
//!    the motion-search costs barely improve from 32x32 to 16x16 to 8x8
//!    (`set_depth_removal_level_controls`, level 7; the relative-improvement
//!    thresholds 25‰ and 50‰ scaled as SVT scales them).
//! 3. **Cost per block**: the variance of the whole-sample motion-compensated
//!    prediction from the *reconstructed* reference (best of the block's
//!    search vector and zero), capped per sample at λ/8, plus λ · the bits
//!    of `PARTITION_NONE` (`compute_lpd0_cost_inter`).
//! 4. **Split decision**, bottom-up: keep the parent if
//!    `bias · parent ≤ 1000 · (children + λ · 2 · bits(PARTITION_SPLIT))`,
//!    `bias = 1100 − 150 · q + {25, 50, 75}` by 8x8 cost spread, clipped to
//!    900..1200 (`test_split_partition_pd0`, `svt_aom_sig_deriv_enc_dec_pd0`).
//!
//! Inter blocks are 64, 32 or 16 square; 8x8 only where the frame edge
//! forces it (SVT disallows 8x8 from M10 up). `planner.inter_min_log2`
//! moves that floor: 8x8 for a quality-first preset, 32x32 for a fast one.
//!
//! SVT's units: its `RDCOST(λ, R, D)` weighs a bit at λ/128 squared-error
//! units, so its per-sample distortion cap `λ >> 10` is our λ/8.

use nc_analysis::MotionAnalysis;
use nc_analysis::preanalysis::PreAnalysis;
use nc_common::Picture;
use nc_dsp::{Dsp, Variance};

use crate::backend::CodecBackend;
use crate::decision::{Measurer, is_static, n_variance};
use crate::encoder::search_vector;
use crate::mv::Mv;
use crate::params::PlannerParams;
use crate::partition::Block;

/// Largest block when the 8x8 cost spread is high (32x32).
const CAPPED_MAX_LOG2: u8 = 5;
// The planner's tunable thresholds and multipliers are `PlannerParams`
// (`params.rs`); the notes below explain their hand-tuned defaults.
//
// `lambda_scale` (default 2): the planner weighs bits and caps distortion
// with the backend's λ times this. With the mode-decision λ itself the
// planner split far more than SVT (low-light: 79% of the area in 32x32
// blocks against SVT's 78% in 64x64), spending coefficient bits on smaller
// transforms. Quick clips, 10 s IP, PSNR-YUV BD vs svtav1-m12 with ×2
// against ×1: AV1 −3.2 points overall (crowd −8, dashcam −7, low-light −4,
// static +3), HEVC −3.2 points; ×4 measured the same as ×2.
// `distortion_cap_per_lambda` (1/8): per-sample distortion cap as a
// fraction of λ (SVT `λ >> 10`). `split_rate_factor` (2): SVT counts the
// split symbol twice (`use_accurate_part_ctx = false`). `bias_*`: the
// parent-bias formula (‰). `high_8x8_cost_variance`: SVT
// `HIGH_8x8_DIST_VAR_TH`. `depth_removal_*`: SVT depth-removal thresholds
// and its `qp_scale_factor`.

/// Parent-bias additions (‰) for an increasing 8x8 cost spread.
const BIAS_SPREAD_STEPS: [(f32, f32); 3] = [(500.0, 25.0), (1000.0, 50.0), (2000.0, 75.0)];
/// SVT quantiser scale (0..63) the formulas above are written in.
const SVT_QP_MAX: f32 = 63.0;

/// The chosen partition of a node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Partition {
    /// Code the node as one block, with the residual statistics measured
    /// for it while planning (`None` for blocks the planner did not cost).
    Leaf(Option<LeafStats>),
    /// Split into four quadrants (raster order).
    Split(Box<[Partition; 4]>),
}

/// Residual statistics of a planned leaf at its whole-sample search vector
/// and at the zero vector, reused by mode decision instead of measured
/// again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LeafStats {
    pub search: Variance,
    pub zero: Variance,
}

/// Everything the planner needs for one frame.
pub(crate) struct Planner<'a, B: CodecBackend> {
    pub dsp: &'a Dsp,
    pub backend: &'a B,
    pub source: &'a Picture,
    pub reference: &'a Picture,
    pub motion: Option<&'a MotionAnalysis>,
    /// Static map (`None` on the first inter frame).
    pub pre: Option<&'a PreAnalysis>,
    /// Coded picture size.
    pub width: usize,
    pub height: usize,
    /// Tunable thresholds.
    pub params: &'a PlannerParams,
}

/// Per-superblock limits derived from the motion statistics.
#[derive(Debug, Clone, Copy)]
struct Limits {
    max_log2: u8,
    /// Smallest block allowed inside the frame (`inter_min_log2`, or 32 after
    /// depth removal).
    min_log2: u8,
    bias: f32,
}

impl<B: CodecBackend> Planner<'_, B> {
    /// Plan the superblock `sb`.
    pub fn plan(&self, sb: Block) -> Partition {
        let limits = self.limits(&sb);
        self.plan_node(sb, limits).1
    }

    /// (cost, partition) of the cheapest way to code `node`.
    fn plan_node(&self, node: Block, limits: Limits) -> (f32, Partition) {
        let inside = node.is_inside(self.width, self.height);
        let min_block = self.backend.min_block_log2();
        let can_split =
            node.log2_size() > min_block && (!inside || node.log2_size() > limits.min_log2);
        let may_be_leaf = inside && node.log2_size() <= limits.max_log2;
        let lambda = self.backend.lambda() * self.params.lambda_scale;

        // A static node is never split: splitting only spends partition and
        // mode bits on blocks whose residual quantises to zero anyway.
        let leaf = may_be_leaf.then(|| {
            let (distortion, stats) = self.distortion(&node);
            (
                distortion
                    + lambda * (self.backend.partition_bits(&node, false) + self.leaf_bits()),
                stats,
            )
        });
        if (leaf.is_some() && self.pre.is_some_and(|pre| is_static(pre, &node))) || !can_split {
            return leaf.map_or((0.0, Partition::Leaf(None)), |(cost, stats)| {
                (cost, Partition::Leaf(Some(stats)))
            });
        }
        let leaf_cost = leaf.map(|(cost, _)| cost);
        let mut split_cost =
            lambda * self.params.split_rate_factor * self.backend.partition_bits(&node, true);
        let mut children = std::array::from_fn(|_| Partition::Leaf(None));
        for (i, child) in node.quadrants().into_iter().enumerate() {
            // All remaining distortion/rate costs are nonnegative. Preserve
            // the full search's tie rule while avoiding children that cannot
            // improve its decision (SVT's depth early exit).
            // Isolated legal-rate P probes: HEVC −1.1%, AV1 −1.2%, with
            // byte-identical streams and therefore zero BD-rate change.
            if let Some(cost) = leaf_cost
                && limits.bias * cost <= 1000.0 * split_cost
            {
                return (cost, Partition::Leaf(leaf.map(|(_, stats)| stats)));
            }
            if child.x >= self.width || child.y >= self.height {
                // Outside the frame: no syntax, no cost.
                continue;
            }
            let (cost, plan) = self.plan_node(child, limits);
            split_cost += cost;
            children[i] = plan;
        }
        match leaf_cost {
            Some(cost) if limits.bias * cost <= 1000.0 * split_cost => {
                (cost, Partition::Leaf(leaf.map(|(_, stats)| stats)))
            }
            _ => (split_cost, Partition::Split(Box::new(children))),
        }
    }

    /// Mode and vector bits charged to every leaf: `planner.leaf_bits` when
    /// set, else the backend's estimate. Without them the leaf cost is
    /// distortion plus partition bits only, and codecs whose partition
    /// symbols are dear next to split neighbours (VP9, AV1) split where one
    /// block would pay: VP9 `pan_bdd_00cef86b` at 250 kbps coded 2% of its
    /// area in 64x64 blocks against HEVC's 28%, and 2 bits per leaf gained
    /// +0.72 dB P-frame PSNR-Y there (crowd at 800 kbps +0.15 dB). VP9's
    /// estimate (`planner_leaf_bits`): `J_real` TRAIN proxy-6 -4.4% (full
    /// -3.4%, low -5.4%; bodycam -10.9%, pan -2.9%), no guards, +0.5%
    /// instructions; long-GOP (one key, 300 frames, crowd and pan at 400
    /// kbps) without drift.
    fn leaf_bits(&self) -> f32 {
        if self.params.leaf_bits > 0.0 {
            self.params.leaf_bits
        } else {
            self.backend.planner_leaf_bits()
        }
    }

    /// Capped prediction variance of `node` at its best whole-sample vector,
    /// and the residual statistics it was computed from.
    fn distortion(&self, node: &Block) -> (f32, LeafStats) {
        let area = (node.size() * node.size()) as f32;
        let cap = self.backend.lambda()
            * self.params.lambda_scale
            * self.params.distortion_cap_per_lambda
            * area;
        // One measurer for both vectors: its setup costs about as much as
        // a small block's measurement.
        let measurer = Measurer::new(self.dsp, self.source, self.reference, node);
        let search_mv = search_vector(self.motion, node);
        let search = measurer.measure(search_mv);
        // A zero search vector (static content) is already measured.
        let zero = if search_mv == Mv::ZERO {
            search
        } else {
            measurer.measure(Mv::ZERO)
        };
        let stats = LeafStats { search, zero };
        let distortion = [stats.search, stats.zero]
            .iter()
            .map(|&s| n_variance(s, node) as f32)
            .fold(f32::MAX, f32::min)
            .min(cap);
        (distortion, stats)
    }

    fn limits(&self, sb: &Block) -> Limits {
        let q = self.backend.relative_quantizer();
        let qp = q * SVT_QP_MAX;
        let stats = self.motion.and_then(|m| {
            let s = sb.size();
            m.sb.try_get((sb.x / s) as isize, (sb.y / s) as isize)
                .copied()
        });
        let spread = stats.map_or(0.0, |s| s.cost_variance_8x8);

        let max_log2 = if spread > self.params.high_8x8_cost_variance * qp_weight(qp) {
            CAPPED_MAX_LOG2
        } else {
            sb.log2_size()
        };

        let floor = self.params.inter_min_log2.round() as u8;
        // Depth removal pays at coarse quantizers, where small blocks rarely
        // repay their bits. At fine quantizers it keeps fine texture in
        // 32x32 blocks: off everywhere, TreesAndGrass 1080p gained 8.9%
        // luma BD at fixed QP, yet J_real TRAIN lost 0.4% at low rates.
        let removable = q >= self.params.depth_removal_min_quantizer;
        let min_log2 = match stats {
            Some(s) if removable && remove_below_32(s.me_dist, spread, qp, self.params) => {
                CAPPED_MAX_LOG2.max(floor)
            }
            _ => floor,
        };

        let mut bias = self.params.bias_base - self.params.bias_q_slope * q;
        for (threshold, add) in BIAS_SPREAD_STEPS.iter().rev() {
            if spread > *threshold {
                bias += add;
                break;
            }
        }
        let max_log2 = max_log2.min(self.backend.max_leaf_log2());
        Limits {
            max_log2,
            min_log2: min_log2.min(max_log2),
            bias: bias.clamp(self.params.bias_min, self.params.bias_max),
        }
    }
}

/// SVT's quantiser weighting of thresholds
/// (`svt_aom_get_qp_based_th_scaling_factors`).
fn qp_weight(qp: f32) -> f32 {
    if qp < 46.0 {
        qp.max(10.0) / SVT_QP_MAX
    } else {
        1.05 - (-(qp - 35.0) / 10.0).exp()
    }
}

/// SVT depth removal: drop the sizes below 32x32 when splitting 32x32 into
/// 16x16, and 16x16 into 8x8, would each improve the summed motion-search
/// cost of the superblock by less than the scaled thresholds.
/// `me_dist` is [8x8, 16x16, 32x32, 64x64].
fn remove_below_32(me_dist: [u32; 4], spread: f32, qp: f32, params: &PlannerParams) -> bool {
    let headroom = (SVT_QP_MAX - qp - 10.0).max(1.0);
    let band = spread / headroom;
    let band_factor = if band < 25_000.0 {
        4.0
    } else if band < 50_000.0 {
        2.0
    } else {
        return false;
    };
    let scale =
        band_factor * ((headroom as u32 >> 4).max(1) as f32) * params.depth_removal_qp_scale;
    let improvement = |coarse: u32, fine: u32| -> f32 {
        if fine == 0 {
            0.0
        } else {
            (coarse.saturating_sub(fine)) as f32 * 1000.0 / fine as f32
        }
    };
    let [c8, c16, c32, _] = me_dist;
    improvement(c32, c16) < params.depth_removal_th_32_16 * scale
        && improvement(c16, c8) < params.depth_removal_th_16_8 * scale
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_removal_needs_small_improvements() {
        // 32x32 barely worse than 16x16 and 8x8: remove.
        assert!(remove_below_32(
            [1000, 1002, 1004, 1100],
            100.0,
            30.0,
            &PlannerParams::default()
        ));
        // 32x32 much worse than 16x16: keep the smaller sizes.
        assert!(!remove_below_32(
            [500, 600, 1500, 2000],
            100.0,
            30.0,
            &PlannerParams::default()
        ));
    }

    #[test]
    fn qp_weight_is_continuous_enough() {
        assert!((qp_weight(45.0) - qp_weight(46.0)).abs() < 0.1);
        assert!(qp_weight(10.0) < qp_weight(40.0));
    }
}
