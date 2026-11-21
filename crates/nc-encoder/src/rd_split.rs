//! RD partition search (`planner.rd_split`): each node of an inter picture
//! is decided by coding its candidate partitions and keeping the cheapest
//! coded one, not by the planner's variance model alone.
//!
//! Why: the planner (`partition_plan.rs`, SVT-AV1's VLPD0) ranks partitions
//! by the variance of their whole-sample prediction: it misses the
//! transform, chroma and the real mode decision. Shapes and small blocks it
//! favours code worse (VVC multi-type tree: fixed QP J +4.6 %, +1.2 % with
//! the luma-only coded confirmation `planner.rect_rd`; small and
//! rectangular CUs code chroma 0.1-0.3 dB worse,
//! docs/analysis/tools-that-hurt-2026-11-20.md). A luma-only coded estimate
//! at planning time split more and lost (`planner.split_rd`, 2026-11-14).
//! `VVenC` decides its splits by coding them (`EncCu::xCompressCU`), as
//! SVT-AV1's PD1 refines PD0's depth by full mode decision.
//!
//! How: the plan proposes; at each node the search codes the planned
//! choice first, then the other candidates near it, each through the real
//! leaf path (mode decision and the codec's coder), and prices each over
//! the node with the codec ([`CodecBackend::node_trial_cost`]: all planes,
//! entropy-coded bits). A candidate is undone after pricing
//! ([`CodecBackend::undo_node_trial`]); the best so far is noted
//! ([`CodecBackend::keep_node_candidate`]) and put back when a later one
//! loses ([`CodecBackend::restore_node_candidate`]), so no node is coded
//! twice for its own sake.
//!
//! Candidates and pruning (the depth window as SVT's PD1 around PD0, the
//! rest as `VVenC`'s mode control):
//! - a quad split at most `rd_split_deeper` levels below a planned leaf, a
//!   leaf at most `rd_split_shallower` levels above the planned leaves;
//!   the backend's rectangular shapes where a leaf is tried
//!   (`rd_split_shapes`: everywhere, only at the plan's leaves, or only the
//!   planned shape), where the motion search separates their parts
//!   (`rd_split_shape_gate`, the planner's `rect_motion_gate` test);
//! - static nodes (pre-analysis) and nodes the planner may not change
//!   (the picture edge) keep the plan's choice;
//! - when the planned leaf codes as a skip CU, nothing smaller is tried
//!   (`rd_split_skip_exit`): smaller CUs cannot code less residual, and
//!   their extra partition and mode bits rarely buy prediction there;
//! - a split or shape stops as soon as its coded parts cost the best so far
//!   (exact: costs are nonnegative);
//! - a ternary shape only where the binary shape of its direction came
//!   within `rd_split_tt_margin` of the best (`VVenC`'s fast ternary rule);
//! - with `rd_split_margin`, a planned node tries the other way (split or
//!   leaf) only where the planner's cost of it was within that multiple of
//!   its choice's (`partition_plan::NodeMargins`): a classifier-style gate
//!   on the variance model's confidence, as Kvazaar's and Amestoy et al.'s
//!   (ICASSP 2019) learned trees search only their uncertain nodes.

use super::{Encoder, FrameInputs, FramePictures};
use crate::backend::CodecBackend;
use crate::decision::is_static;
use crate::params::PlannerParams;
use crate::partition::Block;
use crate::partition_plan::{Partition, motion_separates};
use crate::reuse::{CodedBlock, ReuseTerm};
use crate::shape::{MAX_SHAPE_PARTS, PartitionShape};
use crate::threshold_control::BandEvidence;

/// The search's settings (`planner.rd_split*`).
#[derive(Debug, Clone, Copy)]
struct RdSplit {
    deeper: u8,
    shallower: u8,
    shapes: ShapeReach,
    shape_gate: f32,
    skip_exit: bool,
    tt_margin: f32,
    /// `planner.rd_split_margin` (0: no gate).
    margin: f32,
    /// `planner.inter_min_log2`: no split below it.
    min_log2: u8,
}

impl RdSplit {
    /// The search's settings, or `None` while `planner.rd_split` is off.
    fn of(params: &PlannerParams) -> Option<Self> {
        (params.rd_split >= 0.5).then(|| Self {
            deeper: params.rd_split_deeper.round() as u8,
            shallower: params.rd_split_shallower.round() as u8,
            shapes: match params.rd_split_shapes.round() as u8 {
                0 => ShapeReach::Planned,
                1 => ShapeReach::PlannedLeaves,
                _ => ShapeReach::Leaves,
            },
            shape_gate: params.rd_split_shape_gate,
            skip_exit: params.rd_split_skip_exit >= 0.5,
            tt_margin: params.rd_split_tt_margin,
            margin: params.rd_split_margin,
            min_log2: params.inter_min_log2.round() as u8,
        })
    }
}

/// Which nodes try rectangular shapes besides a planned one
/// (`planner.rd_split_shapes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShapeReach {
    /// None.
    Planned,
    /// Nodes the plan codes as a leaf or a shape.
    PlannedLeaves,
    /// Every node where a leaf is tried.
    Leaves,
}

/// Where a node stands against the plan.
#[derive(Clone, Copy)]
enum Planned<'p> {
    /// The plan's partition of the node.
    Plan(&'p Partition),
    /// This many levels below a planned leaf (at least 1).
    Below(u8),
}

/// One way to code a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Candidate {
    Leaf,
    Split,
    Shape(PartitionShape),
}

/// Most candidates of one node: leaf, split and four shapes.
const MAX_CANDIDATES: usize = 2 + PartitionShape::ALL.len();

/// The candidates of one node, the planned choice first.
struct Candidates {
    list: [Candidate; MAX_CANDIDATES],
    len: usize,
}

impl Candidates {
    fn push(&mut self, candidate: Candidate) {
        if !self.list[..self.len].contains(&candidate) {
            self.list[self.len] = candidate;
            self.len += 1;
        }
    }

    fn as_slice(&self) -> &[Candidate] {
        &self.list[..self.len]
    }
}

/// The engine's own state a node trial must undo with the codec's.
struct EngineMark {
    block_offsets: usize,
    reuse: Option<usize>,
    evidence: BandEvidence,
}

/// The engine's own state after a node's best candidate so far, put back
/// with the codec's kept coding.
#[derive(Default)]
struct EngineKept {
    block_offsets: Vec<(f64, f64)>,
    reuse: Vec<CodedBlock>,
    evidence: BandEvidence,
}

impl<B: CodecBackend> Encoder<B> {
    /// Whether the RD partition search may run on this frame: the backend
    /// has node trials and nothing constrains the leaves (no intra
    /// refresh, random decisions or spatial layers).
    fn rd_split_applies(&self) -> bool {
        B::NODE_TRIALS && self.window.is_none() && self.random.is_none() && self.spatial.is_none()
    }

    /// Code superblock `sb` as planned (`plan`, on inter frames), or by the
    /// RD partition search around the plan where `planner_params` turn it
    /// on and the frame allows it.
    pub(super) fn code_superblock(
        &mut self,
        sb: Block,
        plan: Option<&Partition>,
        pictures: FramePictures<'_>,
        inter: Option<&FrameInputs<'_>>,
        planner_params: &PlannerParams,
    ) {
        let rd = RdSplit::of(planner_params).filter(|_| self.rd_split_applies());
        match (inter, plan, rd) {
            (Some(frame), Some(plan), Some(rd)) => {
                self.search_node(sb, Planned::Plan(plan), pictures, frame, rd);
            }
            _ => self.code_node(sb, plan, pictures, inter),
        }
    }

    /// Code inter-frame node `node` by the RD partition search around
    /// `plan`; returns its coded cost and the partition coded.
    fn search_node(
        &mut self,
        node: Block,
        planned: Planned<'_>,
        pictures: FramePictures<'_>,
        frame: &FrameInputs<'_>,
        rd: RdSplit,
    ) -> (f32, Partition) {
        let (width, height) = (self.layer.coded_width, self.layer.coded_height);
        if node.x >= width || node.y >= height {
            return (0.0, Partition::Leaf(None)); // outside: no syntax
        }
        let FramePictures {
            source,
            reference,
            secondary,
            recon,
        } = pictures;
        macro_rules! pictures {
            () => {
                FramePictures {
                    source,
                    reference,
                    secondary,
                    recon: &mut *recon,
                }
            };
        }
        if !node.is_inside(width, height) {
            // The picture edge forces the split (the plan splits it too).
            let split = self.code_split(node, planned, pictures!(), frame, rd, f32::INFINITY);
            return split.expect("an unbounded split is never abandoned");
        }
        let candidates = self.candidates(&node, planned, frame, rd);
        if candidates.len == 1 {
            self.backend.begin_node_pricing(&node, recon);
        } else {
            self.backend.begin_node_trial(&node, recon);
        }
        let mark = self.engine_mark();
        let mut kept = EngineKept::default();
        let mut best: Option<(f32, Partition)> = None;
        // Whether the coded state is the best candidate's.
        let mut best_is_coded = false;
        // The binary shapes' costs (horizontal, vertical), for the ternary
        // rule.
        let mut binary = [f32::INFINITY; 2];
        let list = candidates.as_slice();
        for (i, &candidate) in list.iter().enumerate() {
            let bound = best.as_ref().map_or(f32::INFINITY, |b| b.0);
            if let Candidate::Shape(shape) = candidate
                && shape.part_count() == 3
                && rd.tt_margin < 1.0
                && binary[usize::from(!shape.is_horizontal())] > bound * (1.0 + rd.tt_margin)
            {
                continue;
            }
            if i > 0 {
                self.backend.undo_node_trial(recon);
                self.undo_engine(&mark);
            }
            let coded = match candidate {
                Candidate::Leaf => {
                    Some(self.code_leaf_candidate(node, planned, pictures!(), frame))
                }
                Candidate::Split => self
                    .code_split(node, planned, pictures!(), frame, rd, bound)
                    .map(|(_, partition)| partition),
                Candidate::Shape(shape) => {
                    self.code_shape(node, shape, planned, pictures!(), frame, bound)
                }
            };
            best_is_coded = false;
            let Some(partition) = coded else {
                continue;
            };
            let cost = self.backend.node_trial_cost(source, recon);
            if let Candidate::Shape(shape) = candidate
                && shape.part_count() == 2
            {
                binary[usize::from(!shape.is_horizontal())] = cost;
            }
            if cost >= bound {
                continue;
            }
            best = Some((cost, partition));
            best_is_coded = true;
            let skip_exit = i == 0
                && candidate == Candidate::Leaf
                && rd.skip_exit
                && self.backend.last_cu_skipped();
            if skip_exit {
                break;
            }
            if i + 1 < list.len() {
                self.backend.keep_node_candidate(recon);
                self.keep_engine(&mark, &mut kept);
            }
        }
        let (cost, partition) = best.expect("the first candidate is unbounded");
        if !best_is_coded {
            self.backend.restore_node_candidate(recon);
            self.restore_engine(&mark, &kept);
        }
        self.backend.end_node_trial();
        (cost, partition)
    }

    /// The candidates of `node` (inside the picture), the planned choice
    /// first.
    fn candidates(
        &self,
        node: &Block,
        planned: Planned<'_>,
        frame: &FrameInputs<'_>,
        rd: RdSplit,
    ) -> Candidates {
        let log2 = node.log2_size();
        let can_split = log2 > self.backend.min_block_log2() && log2 > rd.min_log2;
        let can_leaf = log2 <= self.backend.max_leaf_log2();
        let mut candidates = Candidates {
            list: [Candidate::Leaf; MAX_CANDIDATES],
            len: 0,
        };
        // The margin gate: the planner's choice stands alone where the
        // variance model preferred it by at least `rd.margin` (what it
        // skips and its measured effect: docs/handoff/hevc.md "RD
        // partition search").
        let uncertain = rd.margin <= 0.0
            || self
                .plan_margins
                .as_ref()
                .is_none_or(|margins| margins.get(node) < rd.margin);
        let (leaf, split, below) = match planned {
            Planned::Plan(Partition::Leaf(_)) => {
                candidates.push(Candidate::Leaf);
                (true, can_split && rd.deeper > 0 && uncertain, 0)
            }
            Planned::Plan(Partition::Shaped(shape, _)) => {
                candidates.push(Candidate::Shape(*shape));
                (can_leaf, can_split && rd.deeper > 0, 0)
            }
            Planned::Plan(plan @ Partition::Split(_)) => {
                candidates.push(Candidate::Split);
                let height = log2 - plan.smallest_side_log2(log2);
                (can_leaf && height <= rd.shallower && uncertain, true, 0)
            }
            Planned::Below(levels) => (can_leaf, can_split && levels < rd.deeper, levels),
        };
        if below == 0 && frame.pre.is_some_and(|pre| is_static::<B>(pre, node)) {
            // A static node keeps the plan, as the planner never splits one.
            if candidates.len == 0 {
                candidates.push(Candidate::Leaf);
            }
            return candidates;
        }
        if leaf {
            candidates.push(Candidate::Leaf);
        }
        if split {
            candidates.push(Candidate::Split);
        }
        let planned_leaf = matches!(
            planned,
            Planned::Plan(Partition::Leaf(_) | Partition::Shaped(..))
        );
        let shapes = match rd.shapes {
            ShapeReach::Planned => false,
            ShapeReach::PlannedLeaves => planned_leaf,
            ShapeReach::Leaves => leaf,
        };
        if shapes && B::RECTANGULAR_LEAVES {
            for shape in self.legal_shapes(node).iter() {
                let parts = shape.parts(node);
                if rd.shape_gate <= 0.0
                    || motion_separates(frame.motion, &parts[..shape.part_count()], rd.shape_gate)
                {
                    candidates.push(Candidate::Shape(shape));
                }
            }
        }
        candidates
    }

    /// Code `node` as one leaf, with the plan's statistics if it planned
    /// one.
    fn code_leaf_candidate(
        &mut self,
        node: Block,
        planned: Planned<'_>,
        pictures: FramePictures<'_>,
        frame: &FrameInputs<'_>,
    ) -> Partition {
        let stats = match planned {
            Planned::Plan(Partition::Leaf(stats)) => *stats,
            _ => None,
        };
        self.backend.write_partition(&node, false);
        self.code_leaf(node, stats.as_ref(), pictures, Some(frame));
        Partition::Leaf(stats)
    }

    /// Code `node` split into quadrants, each searched; `None` once the
    /// coded quadrants cost `bound` (the rest is left uncoded).
    fn code_split(
        &mut self,
        node: Block,
        planned: Planned<'_>,
        pictures: FramePictures<'_>,
        frame: &FrameInputs<'_>,
        rd: RdSplit,
        bound: f32,
    ) -> Option<(f32, Partition)> {
        let FramePictures {
            source,
            reference,
            secondary,
            recon,
        } = pictures;
        self.backend.write_partition(&node, true);
        let mut spent = 0.0;
        let mut children = std::array::from_fn(|_| Partition::Leaf(None));
        for (i, child) in node.quadrants().into_iter().enumerate() {
            if spent >= bound {
                return None;
            }
            let child_planned = match planned {
                Planned::Plan(Partition::Split(plans)) => Planned::Plan(&plans[i]),
                Planned::Plan(_) => Planned::Below(1),
                Planned::Below(levels) => Planned::Below(levels + 1),
            };
            let pictures = FramePictures {
                source,
                reference,
                secondary,
                recon: &mut *recon,
            };
            let (cost, partition) = self.search_node(child, child_planned, pictures, frame, rd);
            spent += cost;
            children[i] = partition;
        }
        Some((spent, Partition::Split(Box::new(children))))
    }

    /// Code `node` as the leaves of `shape`; `None` once the coded leaves
    /// cost `bound`.
    fn code_shape(
        &mut self,
        node: Block,
        shape: PartitionShape,
        planned: Planned<'_>,
        pictures: FramePictures<'_>,
        frame: &FrameInputs<'_>,
        bound: f32,
    ) -> Option<Partition> {
        let FramePictures {
            source,
            reference,
            secondary,
            recon,
        } = pictures;
        let stats = match planned {
            Planned::Plan(Partition::Shaped(s, stats)) if *s == shape => **stats,
            _ => [None; MAX_SHAPE_PARTS],
        };
        self.backend.write_shape(&node, shape);
        let mut spent = 0.0;
        let parts = shape.parts(&node);
        for (part, part_stats) in parts.into_iter().zip(&stats).take(shape.part_count()) {
            if spent >= bound {
                return None;
            }
            let pictures = FramePictures {
                source,
                reference,
                secondary,
                recon: &mut *recon,
            };
            self.backend.begin_node_pricing(&part, pictures.recon);
            self.code_leaf(part, part_stats.as_ref(), pictures, Some(frame));
            spent += self.backend.node_trial_cost(source, recon);
            self.backend.end_node_trial();
        }
        Some(Partition::Shaped(shape, Box::new(stats)))
    }

    fn engine_mark(&self) -> EngineMark {
        EngineMark {
            block_offsets: self.block_offsets.len(),
            reuse: self.layer.reuse.as_ref().map(ReuseTerm::coded_count),
            evidence: self.decision_scratch.evidence,
        }
    }

    fn keep_engine(&self, mark: &EngineMark, kept: &mut EngineKept) {
        kept.block_offsets.clear();
        kept.block_offsets
            .extend_from_slice(&self.block_offsets[mark.block_offsets..]);
        kept.reuse.clear();
        if let (Some(term), Some(count)) = (self.layer.reuse.as_ref(), mark.reuse) {
            kept.reuse.extend_from_slice(term.coded_after(count));
        }
        kept.evidence = self.decision_scratch.evidence;
    }

    fn restore_engine(&mut self, mark: &EngineMark, kept: &EngineKept) {
        self.block_offsets.truncate(mark.block_offsets);
        self.block_offsets.extend_from_slice(&kept.block_offsets);
        if let (Some(term), Some(count)) = (self.layer.reuse.as_mut(), mark.reuse) {
            term.replace_coded_after(count, &kept.reuse);
        }
        self.decision_scratch.evidence = kept.evidence;
    }

    fn undo_engine(&mut self, mark: &EngineMark) {
        self.block_offsets.truncate(mark.block_offsets);
        if let (Some(term), Some(count)) = (self.layer.reuse.as_mut(), mark.reuse) {
            term.replace_coded_after(count, &[]);
        }
        self.decision_scratch.evidence = mark.evidence;
    }
}
