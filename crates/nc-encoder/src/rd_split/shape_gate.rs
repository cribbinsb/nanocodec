//! Which rectangular shapes of a node the partition search codes, from what
//! coding the square already told it.
//!
//! The square leaf is always coded first. A shape then has to pass
//!
//! 1. on key frames, a least cost of the leaf (`planner.key_rd_shape_min_cost`);
//! 2. on inter frames, a largest node (`planner.shape_max_log2`). What it
//!    skips: the halves of large nodes. Why that is safe: the split into
//!    quadrants, themselves halved, has already bought most of their gain.
//!    Measured, 16x16 against 64x64: instructions +22.7 to +19.3 % for dJ
//!    -1.86 to -1.61 %;
//! 3. an estimated gain (`planner.shape_gain`): what a vector
//!    for each half saves of the square's SAD (`half_motion.rs`), in units of
//!    √λ, plus a share (`planner.shape_cost_weight`) of the leaf's coded cost
//!    in λ per 8x8. What it skips: shapes of nodes whose parts move together
//!    and that already predict well. Why that is safe: such a shape has
//!    little left to win for its second vector's bits. Measured: without
//!    the threshold dJ -0.35 ±0.45 % for +25.3 % instructions. Only the
//!    direction that saves more is tried: the other wins less often than its
//!    cost (measured, +19.3 to +13.1 % for dJ -1.61 to -1.56 %). Most nodes
//!    are settled before their halves are measured, by what a vector for
//!    each quadrant saves in the motion search's SADs: a heuristic (a half
//!    may do better at a neighbour's vector than its quadrants did at their
//!    own) that saves 0.4 % of the instructions, dJ within 0.05 ±0.27 %;
//! 4. while it is coded, a ranking bound (`planner.shape_rank_ratio`): once
//!    its leaves are decided, their mode-decision costs must sum to less than
//!    that share of the leaf's own. What it skips: the transforms and the
//!    entropy coding of shapes whose prediction is no better. Why that is
//!    safe: both sums come from the same estimate of the same samples.
//!    The leaf's holds its CU's flags and the halves' only their own, since
//!    no half pays for what both share; left so, because it favours the
//!    shape by those few bits, the ratio was fitted with it, and the coded
//!    cost, which decides, counts them all. Measured: instructions -1.5 %,
//!    dJ -0.39 ±0.39 %.
//!
//! Measured at HEVC slow on dev-A (16 clips, CBR ladder; instructions of the
//! whole encode): docs/handoff/hevc.md "Rectangular inter partitions".

use super::candidates::Candidate;
use super::{Encoder, FrameInputs, FramePictures, RdSplit};
use crate::backend::{CodecBackend, ReferenceChoice};
use crate::decision::Measurer;
use crate::encoder::half_motion::{HalfMotion, quadrant_saving};
use crate::mv::Mv;
use crate::params::PlannerParams;
use crate::partition::Block;
use crate::partition_plan::LeafStats;
use crate::shape::{MAX_SHAPE_PARTS, PartitionShape};
use nc_common::{Picture, Source};
use nc_dsp::Dsp;

/// The area (an 8x8 block) the leaf's cost is counted per.
const COST_UNIT_AREA: usize = 64;

/// log2 of the largest node of any codec.
const MAX_NODE_LOG2: u8 = 7;

/// The inter gate's settings.
#[derive(Debug, Clone, Copy)]
pub(super) struct ShapeGate {
    /// `planner.shape_gain` (0: every shape is tried).
    gain: f32,
    /// `planner.shape_max_log2`.
    max_log2: u8,
    /// `planner.shape_cost_weight`.
    cost_weight: f32,
    /// `planner.shape_rank_ratio` (0: no ranking bound).
    rank_ratio: f32,
}

impl ShapeGate {
    /// The gate, or `None` while all of it is off.
    pub(super) fn of(params: &PlannerParams) -> Option<Self> {
        let sized = params.shape_max_log2.round() < f32::from(MAX_NODE_LOG2);
        (params.shape_gain > 0.0 || params.shape_rank_ratio > 0.0 || sized).then_some(Self {
            gain: params.shape_gain,
            max_log2: params.shape_max_log2.round() as u8,
            cost_weight: params.shape_cost_weight,
            rank_ratio: params.shape_rank_ratio,
        })
    }

    /// Whether halves that save `saving` of the SAD of a node whose leaf cost
    /// `leaf_cost` per 8x8 are worth trying.
    fn reaches(&self, saving: u32, leaf_cost: f32, lambda: f32) -> bool {
        saving as f32 / lambda.sqrt() + self.cost_weight * leaf_cost / lambda >= self.gain
    }

    /// The ranking cost at which a shape's leaves are not coded.
    fn ranked_bound(&self, leaf: CodedLeaf) -> f32 {
        if self.rank_ratio > 0.0 && leaf.ranked > 0.0 {
            self.rank_ratio * leaf.ranked
        } else {
            f32::INFINITY
        }
    }
}

/// The node's leaf, as coded.
#[derive(Debug, Clone, Copy)]
pub(super) struct CodedLeaf {
    pub(super) cost: f32,
    /// Its mode decision's cost (`RankedCosts::spent`; not positive where a
    /// skip or a cached choice was taken unranked).
    pub(super) ranked: f32,
}

/// What the search knows of one node when it comes to its shapes.
#[derive(Debug, Default)]
pub(super) struct ShapeTrials {
    pub(super) leaf: Option<CodedLeaf>,
    /// Measured once, before the node's first shape.
    halves: Option<HalfMotion>,
}

impl ShapeTrials {
    /// The ranking cost at which a shape's leaves are not coded.
    pub(super) fn ranked_bound(&self, rd: RdSplit) -> f32 {
        rd.shape_gate
            .zip(self.leaf)
            .map_or(f32::INFINITY, |(gate, leaf)| gate.ranked_bound(leaf))
    }

    /// The residual statistics of `shape`'s parts at the vectors the gate
    /// found for them, which seed their motion search; `None` where it
    /// measured none (each part then starts from its own analysis vector).
    pub(super) fn part_stats<B: CodecBackend>(
        &self,
        dsp: &Dsp,
        node: &Block,
        shape: PartitionShape,
        (source, reference): (&Source<'_>, &Picture),
    ) -> [Option<LeafStats>; MAX_SHAPE_PARTS] {
        let mut stats = [None; MAX_SHAPE_PARTS];
        let Some(halves) = self.halves.filter(|_| shape.part_count() == 2) else {
            return stats;
        };
        let vectors = halves.vectors(shape.is_horizontal());
        for ((stats, part), search_mv) in stats.iter_mut().zip(shape.parts(node)).zip(vectors) {
            let measurer = Measurer::new::<B>(dsp, source, reference, &part);
            let search = measurer.measure(search_mv);
            let zero = if search_mv == Mv::ZERO {
                search
            } else {
                measurer.measure(Mv::ZERO)
            };
            *stats = Some(LeafStats {
                search_mv,
                search,
                zero,
            });
        }
        stats
    }
}

impl<B: CodecBackend> Encoder<B> {
    /// Whether the shape being coded stops at `part`, just decided: its
    /// ranking costs reached their bound. The next leaf's decision then
    /// starts from the primary reference, as after a coded leaf.
    #[inline]
    pub(in crate::encoder) fn stops_at_part(&mut self, part: &Block) -> bool {
        let lost = self.decision_scratch.ranked.lose();
        if lost {
            self.backend
                .select_reference(part, ReferenceChoice::Primary);
        }
        lost
    }

    /// Whether the gates (module docs) let `node` code `candidate`: always
    /// for a leaf or a split, and for a shape tried before the leaf.
    pub(super) fn shape_admitted(
        &self,
        candidate: Candidate,
        node: &Block,
        trials: &mut ShapeTrials,
        rd: RdSplit,
        frame: Option<&FrameInputs<'_>>,
        pictures: &FramePictures<'_>,
    ) -> bool {
        let (Candidate::Shape(shape), Some(leaf)) = (candidate, trials.leaf) else {
            return true;
        };
        let lambda = self.backend.lambda();
        let units = (node.area() / COST_UNIT_AREA) as f32;
        if leaf.cost < rd.shape_min_cost * lambda * units {
            return false;
        }
        let (Some(gate), Some(frame)) = (rd.shape_gate, frame) else {
            return true;
        };
        if node.log2_size() > gate.max_log2 {
            return false;
        }
        if gate.gain <= 0.0 {
            return true;
        }
        let reaches = |saving| gate.reaches(saving, leaf.cost / units, lambda);
        // Halves seldom save more than quadrants with a vector each, whose
        // SADs the motion search left (module docs, 3).
        if !reaches(quadrant_saving(frame.motion.zip(frame.pre), node)) {
            return false;
        }
        let halves = trials.halves.get_or_insert_with(|| {
            let pictures = (pictures.source, pictures.reference);
            HalfMotion::measure(&self.dsp, frame.motion, node, pictures)
        });
        let stacked = shape.is_horizontal();
        let (saving, other) = (halves.saving(stacked), halves.saving(!stacked));
        // One direction, the one that saves more: stacked halves on a tie.
        let better = saving > other || (stacked && saving == other);
        better && reaches(saving)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GATE: ShapeGate = ShapeGate {
        gain: 16.0,
        max_log2: 4,
        cost_weight: 0.25,
        rank_ratio: 0.98,
    };

    /// The SAD saving and the leaf's cost add up to the threshold.
    #[test]
    fn saving_and_leaf_cost_reach_the_gain_together() {
        let lambda = 100.0;
        assert!(GATE.reaches(160, 0.0, lambda));
        assert!(!GATE.reaches(150, 0.0, lambda));
        assert!(GATE.reaches(150, 400.0, lambda));
        assert!(GATE.reaches(0, 6400.0, lambda));
    }

    /// No bound where the leaf was taken without ranking.
    #[test]
    fn the_ranking_bound_needs_a_ranked_leaf() {
        let leaf = |ranked| CodedLeaf { cost: 1.0, ranked };
        assert_eq!(GATE.ranked_bound(leaf(100.0)), 98.0);
        assert_eq!(GATE.ranked_bound(leaf(0.0)), f32::INFINITY);
    }

    /// Every setting at the end that admits all shapes: no gate.
    #[test]
    fn the_gate_can_be_switched_off() {
        let all = PlannerParams {
            shape_gain: 0.0,
            shape_max_log2: f32::from(MAX_NODE_LOG2),
            shape_rank_ratio: 0.0,
            ..PlannerParams::default()
        };
        assert!(ShapeGate::of(&all).is_none());
    }
}
