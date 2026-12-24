//! The tile's bits, recorded during encoding and written once the frame's
//! forward probability updates are known (libvpx tokenizes first and packs
//! the bitstream afterwards for the same reason).
//!
//! Coefficient "more coefficients" and "nonzero" decisions (nodes 0 and 1
//! of every band/context model) are recorded by model slot and written with
//! the frame's updated probability; so are the pivot decision (node 2) and
//! the Pareto tail bits, whose probabilities follow the model's final pivot
//! (`tables::PARETO`). Segment ids are written with the frame's own
//! segment-tree probabilities; every other bit keeps the probability it
//! was coded with.
//!
//! The RD partition search (`backend/node_trial.rs`) undoes a node's
//! coding by cutting the recording back to a [`RecorderMark`], puts a kept
//! coding back from a [`RecordedRun`], and prices what was recorded since
//! a mark ([`TileRecorder::estimated_bits_since`]).

use crate::bool_coder::{BitSink, BoolWriter};
use crate::probs::FrameContext;
use crate::segmentation::{self, SegmentStats, TREE_PROBS};
use crate::tables::BandProbs;
use crate::transform::TxSize;
use crate::tree::{Tree, bit_cost};

/// Coefficient models: 4 sizes x 2 plane types x 2 references x 6 bands x
/// 6 contexts (band 0 uses 3 of them).
pub(crate) const COEF_MODELS: usize = 4 * 2 * 2 * 6 * 6;
/// Coefficient node slots: nodes 0 and 1 of every model.
pub(crate) const COEF_SLOTS: usize = COEF_MODELS * UPDATED_NODES;
/// Nodes 0 and 1, recorded by [`coef_slot`]; the pivot node and its tail
/// are recorded by model ([`TileRecorder::write_pivot`]).
pub(crate) const UPDATED_NODES: usize = 2;
/// The pivot and its Pareto tail nodes: one slot each per model.
pub(crate) const PIVOT_NODES: usize = 1 + PARETO_NODES;
/// Nodes of a Pareto tail (`tables::PARETO` columns).
pub(crate) const PARETO_NODES: usize = 8;
/// Marks a bit with a fixed probability.
const FIXED: u16 = u16::MAX;
/// Slot of segment-tree node 0; the nodes follow the coefficient slots.
const SEGMENT_TREE_SLOT: u16 = COEF_SLOTS as u16;
/// Slot of mode/transform/skip/partition probability 0; follows the segment tree.
const MODE_SLOT_BASE: u16 = SEGMENT_TREE_SLOT + TREE_PROBS as u16;
/// Slot of model 0's pivot node, then its tail nodes ([`PIVOT_NODES`] a model);
/// follows the mode slots.
const PIVOT_SLOT_BASE: u16 = MODE_SLOT_BASE + MODE_SLOTS as u16;
const _: () = assert!((PIVOT_SLOT_BASE as usize) + COEF_MODELS * PIVOT_NODES < FIXED as usize);

const TX8_SLOT: usize = 0;
const TX16_SLOT: usize = TX8_SLOT + 2;
const TX32_SLOT: usize = TX16_SLOT + 4;
pub(crate) const SKIP_SLOT: usize = TX32_SLOT + 6;
pub(crate) const INTER_MODE_SLOT: usize = SKIP_SLOT + 3;
pub(crate) const SWITCHABLE_INTERP_SLOT: usize = INTER_MODE_SLOT + 21;
pub(crate) const INTRA_INTER_SLOT: usize = SWITCHABLE_INTERP_SLOT + 8;
pub(crate) const COMP_INTER_SLOT: usize = INTRA_INTER_SLOT + 4;
pub(crate) const SINGLE_REF_SLOT: usize = COMP_INTER_SLOT + 5;
pub(crate) const COMP_REF_SLOT: usize = SINGLE_REF_SLOT + 10;
pub(crate) const Y_MODE_SLOT: usize = COMP_REF_SLOT + 5;
const PARTITION_SLOT: usize = Y_MODE_SLOT + 36;
pub(crate) const MV_JOINT_SLOT: usize = PARTITION_SLOT + 48;
const MV_COMP_SLOT: usize = MV_JOINT_SLOT + 3;
const MV_FP_BASE_SLOT: usize = MV_COMP_SLOT + 2 * 22;
pub(crate) const MV_HP_BASE_SLOT: usize = MV_FP_BASE_SLOT + 2 * 9;
/// Bits of an explicit motion-vector probability update: the new
/// probability's top 7 bits, its lowest bit implied 1 (`update_mv_prob`,
/// VP9 §6.3.17).
pub(crate) const MV_UPDATE_LITERAL_BITS: u32 = 7;
/// Updatable non-coefficient mode/skip/partition/tx/mv probability slots in
/// compressed-header order (`VP9 §6.3`).
pub(crate) const MODE_SLOTS: usize = MV_HP_BASE_SLOT + 2 * 2;

pub(crate) fn mv_sign_slot(axis: usize) -> usize {
    MV_COMP_SLOT + axis * 22
}

pub(crate) fn mv_classes_slot(axis: usize) -> usize {
    MV_COMP_SLOT + axis * 22 + 1
}

pub(crate) fn mv_class0_slot(axis: usize) -> usize {
    MV_COMP_SLOT + axis * 22 + 11
}

pub(crate) fn mv_bits_slot(axis: usize, bit: usize) -> usize {
    MV_COMP_SLOT + axis * 22 + 12 + bit
}

pub(crate) fn mv_class0_fp_slot(axis: usize, d: usize) -> usize {
    MV_FP_BASE_SLOT + axis * 9 + d * 3
}

pub(crate) fn mv_fp_slot(axis: usize) -> usize {
    MV_FP_BASE_SLOT + axis * 9 + 6
}

pub(crate) fn mv_class0_hp_slot(axis: usize) -> usize {
    MV_HP_BASE_SLOT + axis * 2
}

pub(crate) fn mv_hp_slot(axis: usize) -> usize {
    MV_HP_BASE_SLOT + axis * 2 + 1
}

pub(crate) fn tx_slot(max: TxSize, ctx: usize) -> usize {
    match max {
        TxSize::Tx8 => TX8_SLOT + ctx,
        TxSize::Tx16 => TX16_SLOT + ctx * 2,
        TxSize::Tx32 => TX32_SLOT + ctx * 3,
        TxSize::Tx4 => unreachable!("Tx4 codes no transform size"),
    }
}

pub(crate) fn skip_slot(ctx: usize) -> usize {
    SKIP_SLOT + ctx
}

pub(crate) fn inter_mode_slot(ctx: usize) -> usize {
    INTER_MODE_SLOT + ctx * 3
}

pub(crate) fn switchable_interp_slot(ctx: usize) -> usize {
    SWITCHABLE_INTERP_SLOT + ctx * 2
}

pub(crate) fn intra_inter_slot(ctx: usize) -> usize {
    INTRA_INTER_SLOT + ctx
}

pub(crate) fn comp_inter_slot(ctx: usize) -> usize {
    COMP_INTER_SLOT + ctx
}

pub(crate) fn comp_ref_slot(ctx: usize) -> usize {
    COMP_REF_SLOT + ctx
}

pub(crate) fn single_ref_slot(ctx: usize, bit: usize) -> usize {
    SINGLE_REF_SLOT + ctx * 2 + bit
}

pub(crate) fn y_mode_slot(group: usize) -> usize {
    Y_MODE_SLOT + group * 9
}

pub(crate) fn partition_slot(ctx: usize) -> usize {
    PARTITION_SLOT + ctx * 3
}

/// The [`MODE_SLOTS`] probabilities of `fc` in compressed-header order.
pub(crate) fn mode_slot_probs(fc: &FrameContext) -> [u8; MODE_SLOTS] {
    let mut probs = [0u8; MODE_SLOTS];
    // One walk of the slots serves both directions (once per frame).
    visit_mode_slots(&mut fc.clone(), |slot, prob| probs[slot] = *prob);
    probs
}

/// Call `visit` with each mode slot and its probability in `fc`.
fn visit_mode_slots(fc: &mut FrameContext, mut visit: impl FnMut(usize, &mut u8)) {
    let mut run = |first: usize, probs: &mut [u8]| {
        for (offset, prob) in probs.iter_mut().enumerate() {
            visit(first + offset, prob);
        }
    };
    for ctx in 0..2 {
        run(tx_slot(TxSize::Tx8, ctx), &mut fc.tx8[ctx]);
        run(tx_slot(TxSize::Tx16, ctx), &mut fc.tx16[ctx]);
        run(tx_slot(TxSize::Tx32, ctx), &mut fc.tx32[ctx]);
    }
    run(SKIP_SLOT, &mut fc.skip);
    for (ctx, probs) in fc.inter_mode.iter_mut().enumerate() {
        run(inter_mode_slot(ctx), probs);
    }
    for (ctx, probs) in fc.switchable_interp.iter_mut().enumerate() {
        run(switchable_interp_slot(ctx), probs);
    }
    run(INTRA_INTER_SLOT, &mut fc.intra_inter);
    run(COMP_INTER_SLOT, &mut fc.comp_inter);
    run(COMP_REF_SLOT, &mut fc.comp_ref);
    for (ctx, probs) in fc.single_ref.iter_mut().enumerate() {
        run(single_ref_slot(ctx, 0), &mut probs[..1]);
        run(single_ref_slot(ctx, 1), &mut probs[1..]);
    }
    for (group, probs) in fc.y_mode.iter_mut().enumerate() {
        run(y_mode_slot(group), probs);
    }
    for (ctx, probs) in fc.partition.iter_mut().enumerate() {
        run(partition_slot(ctx), probs);
    }
    run(MV_JOINT_SLOT, &mut fc.mv_joints);
    for (axis, comp) in fc.mv.iter_mut().enumerate() {
        run(mv_sign_slot(axis), std::slice::from_mut(&mut comp.sign));
        run(mv_classes_slot(axis), &mut comp.classes);
        run(mv_class0_slot(axis), &mut comp.class0);
        run(mv_bits_slot(axis, 0), &mut comp.bits);
        for (d, fp) in comp.class0_fp.iter_mut().enumerate() {
            run(mv_class0_fp_slot(axis, d), fp);
        }
        run(mv_fp_slot(axis), &mut comp.fp);
        run(
            mv_class0_hp_slot(axis),
            std::slice::from_mut(&mut comp.class0_hp),
        );
        run(mv_hp_slot(axis), std::slice::from_mut(&mut comp.hp));
    }
}

/// The index (`0..COEF_MODELS`) of a coefficient model.
pub(crate) fn coef_model(
    tx: TxSize,
    plane: usize,
    reference: usize,
    band: usize,
    ctx: usize,
) -> usize {
    ((((tx as usize * 2 + plane) * 2 + reference) * 6 + band) * 6) + ctx
}

/// The slot of node `node` (0 or 1) of a coefficient model.
pub(crate) fn coef_slot(
    tx: TxSize,
    plane: usize,
    reference: usize,
    band: usize,
    ctx: usize,
    node: usize,
) -> u16 {
    (coef_model(tx, plane, reference, band, ctx) * UPDATED_NODES + node) as u16
}

/// The pivot probability of every model of a coefficient table, by model.
pub(crate) fn pivot_probs(coef: &[[[BandProbs; 2]; 2]; 4]) -> Box<[u8; COEF_MODELS]> {
    let mut probs = Box::new([0; COEF_MODELS]);
    for (t, sizes) in coef.iter().enumerate() {
        for (p, planes) in sizes.iter().enumerate() {
            for (r, bands) in planes.iter().enumerate() {
                for (b, contexts) in bands.iter().enumerate() {
                    for (c, nodes) in contexts.iter().enumerate() {
                        let tx = TxSize::from_log2(t as u8 + 2);
                        probs[coef_model(tx, p, r, b, c)] = nodes[crate::coeff::PIVOT_NODE];
                    }
                }
            }
        }
    }
    probs
}

/// Branch `[zeros, ones]` counts of each model's pivot (`[0]`) and Pareto
/// tail nodes (`[1 + k]`), by model.
pub(crate) type PivotCounts = [[[u32; 2]; PIVOT_NODES]];

/// The updatable node probabilities of a coefficient table, by slot.
pub(crate) fn slot_probs(coef: &[[[BandProbs; 2]; 2]; 4]) -> [u8; COEF_SLOTS] {
    let mut probs = [0; COEF_SLOTS];
    for (t, sizes) in coef.iter().enumerate() {
        for (p, planes) in sizes.iter().enumerate() {
            for (r, bands) in planes.iter().enumerate() {
                for (b, contexts) in bands.iter().enumerate() {
                    for (c, nodes) in contexts.iter().enumerate() {
                        for node in 0..UPDATED_NODES {
                            let tx = TxSize::from_log2(t as u8 + 2);
                            probs[usize::from(coef_slot(tx, p, r, b, c, node))] = nodes[node];
                        }
                    }
                }
            }
        }
    }
    probs
}

#[derive(Debug, Clone, Copy)]
struct Recorded {
    bit: bool,
    prob: u8,
    slot: u16,
}

/// Recorded tile bits.
#[derive(Debug, Default)]
pub(crate) struct TileRecorder {
    bits: Vec<Recorded>,
    segment_ids: SegmentStats,
    /// What [`TileRecorder::coded_bits`] priced last: the recording's length
    /// then and its estimate, so each reading prices only the bits since.
    priced: (usize, f64),
}

/// A point in the recording that later bits can be undone to.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct RecorderMark {
    bits: usize,
}

/// The bits recorded after a mark, kept to be put back after other codings
/// were tried (buffers reused run to run).
#[derive(Debug, Default)]
pub(crate) struct RecordedRun {
    bits: Vec<Recorded>,
    segment_ids: SegmentStats,
}

impl TileRecorder {
    /// A coefficient node decision coded with `prob`, replayed with the
    /// slot's final probability.
    pub(crate) fn write_coef(&mut self, bit: bool, prob: u8, slot: u16) {
        self.bits.push(Recorded { bit, prob, slot });
    }

    /// A pivot (`node` 0) or Pareto tail (`node` 1 + k) decision of coefficient
    /// model `model`, coded with `prob`, replayed with the model's final pivot.
    pub(crate) fn write_pivot(&mut self, bit: bool, prob: u8, model: usize, node: usize) {
        self.bits.push(Recorded {
            bit,
            prob,
            slot: PIVOT_SLOT_BASE + (model * PIVOT_NODES + node) as u16,
        });
    }

    /// Branch counts of every model's pivot and tail nodes, from the
    /// recorded bits (forward pivot updates).
    pub(crate) fn pivot_counts(&self) -> Box<PivotCounts> {
        let mut counts = vec![[[0; 2]; PIVOT_NODES]; COEF_MODELS].into_boxed_slice();
        for recorded in self
            .bits
            .iter()
            .filter(|r| r.slot != FIXED && r.slot >= PIVOT_SLOT_BASE)
        {
            let index = usize::from(recorded.slot - PIVOT_SLOT_BASE);
            counts[index / PIVOT_NODES][index % PIVOT_NODES][usize::from(recorded.bit)] += 1;
        }
        counts
    }

    /// A mode/skip/partition/tx node decision coded with `prob` at
    /// `mode_slot` (`0..MODE_SLOTS`), counted and replayed with the slot's
    /// final probability when mode updates are active.
    pub(crate) fn write_mode(&mut self, bit: bool, prob: u8, mode_slot: usize) {
        // Always recorded by slot (no branch per bit): without mode updates
        // the replay keeps the probability the bit was coded with.
        self.bits.push(Recorded {
            bit,
            prob,
            slot: MODE_SLOT_BASE + mode_slot as u16,
        });
    }

    /// Write a tree-coded symbol at `base_mode_slot..base_mode_slot + probs.len()`.
    pub(crate) fn write_mode_tree(
        &mut self,
        tree: &Tree,
        probs: &[u8],
        base_mode_slot: usize,
        value: usize,
    ) {
        for &(node, bit) in tree.path(value) {
            let node = usize::from(node);
            self.write_mode(bit, probs[node], base_mode_slot + node);
        }
    }

    /// Branch `[zeros, ones]` counts of each mode slot, from the recorded
    /// bits (forward mode updates; spatial layers only).
    pub(crate) fn mode_counts(&self) -> Box<[[u32; 2]; MODE_SLOTS]> {
        let mut counts = Box::new([[0; 2]; MODE_SLOTS]);
        for recorded in self
            .bits
            .iter()
            .filter(|r| (MODE_SLOT_BASE..PIVOT_SLOT_BASE).contains(&r.slot))
        {
            counts[usize::from(recorded.slot - MODE_SLOT_BASE)][usize::from(recorded.bit)] += 1;
        }
        counts
    }

    /// An explicitly coded segment id, replayed with the frame's own
    /// tree probabilities (`segment_tree_probs`): a frame that refines a
    /// few blocks then pays almost nothing for the ids of the others
    /// (VP9 TRAIN proxy-4: +1.7% `J_real` with the last segmented frame's
    /// probabilities).
    pub(crate) fn write_segment_id(&mut self, id: u8) {
        self.segment_ids.count(id);
        for (node, bit) in segmentation::tree_path(id) {
            self.bits.push(Recorded {
                bit,
                prob: 0,
                slot: SEGMENT_TREE_SLOT + node as u16,
            });
        }
    }

    /// The recording as it stands.
    pub(crate) fn mark(&self) -> RecorderMark {
        RecorderMark {
            bits: self.bits.len(),
        }
    }

    /// Note in `run` what was recorded after `mark` and the segment-id
    /// statistics as they stand.
    pub(crate) fn save_after(&self, mark: RecorderMark, run: &mut RecordedRun) {
        run.bits.clear();
        run.bits.extend_from_slice(&self.bits[mark.bits..]);
        run.segment_ids = self.segment_ids;
    }

    /// Put `run` back after `mark`, in place of what was recorded since (an
    /// empty run saved at the mark undoes everything recorded after it).
    pub(crate) fn restore_after(&mut self, mark: RecorderMark, run: &RecordedRun) {
        if mark.bits < self.priced.0 {
            // The bits priced last are replaced: the next reading starts over.
            self.priced = (0, 0.);
        }
        self.bits.truncate(mark.bits);
        self.bits.extend_from_slice(&run.bits);
        self.segment_ids = run.segment_ids;
    }

    /// Estimated bits of what was recorded after `mark`: each bit at the
    /// probability it was coded with (coefficient nodes at the frame's
    /// probabilities before its forward updates, which are not known
    /// until the frame ends), segment ids at the tree probabilities of the
    /// ids written so far.
    pub(crate) fn estimated_bits_since(&self, mark: RecorderMark) -> f32 {
        let bits = &self.bits[mark.bits..];
        if !self.segment_ids.has_ids() {
            // Fixed and context-coded bits already carry their probabilities.
            // Keep the same sequential floating-point sum for the RD ties.
            return bits.iter().map(|r| bit_cost(r.bit, r.prob)).sum();
        }
        let segment_probs = self.segment_ids.tree_probs();
        bits.iter()
            .map(|recorded| {
                let prob = match recorded.slot {
                    slot if (SEGMENT_TREE_SLOT..MODE_SLOT_BASE).contains(&slot) => {
                        segment_probs[usize::from(slot - SEGMENT_TREE_SLOT)]
                    }
                    _ => recorded.prob,
                };
                bit_cost(recorded.bit, prob)
            })
            .sum()
    }

    /// Estimated bits of the whole recording (`CodecBackend::coded_bits`), as
    /// [`TileRecorder::estimated_bits_since`] prices them, adding only the bits
    /// recorded since the last reading. Segment ids are priced at the tree
    /// probabilities of their own reading, which later ids change, so the
    /// sum can differ from a fresh whole-tile estimate; no bound on that
    /// difference is known or tested (the test writes no segment ids).
    pub(crate) fn coded_bits(&mut self) -> f64 {
        let (from, sum) = self.priced;
        let total = sum + f64::from(self.estimated_bits_since(RecorderMark { bits: from }));
        self.priced = (self.bits.len(), total);
        total
    }

    /// The segment-tree probabilities of the ids written so far.
    pub(crate) fn segment_tree_probs(&self) -> [u8; TREE_PROBS] {
        self.segment_ids.tree_probs()
    }

    /// Write the tile with the coefficient slots' final probabilities and
    /// the frame's segment-tree probabilities.
    #[cfg(test)]
    pub(crate) fn finish(
        mut self,
        coef: &[[[BandProbs; 2]; 2]; 4],
        segment_tree_probs: [u8; TREE_PROBS],
    ) -> Vec<u8> {
        self.finish_with_modes(coef, Some(segment_tree_probs), None)
    }

    /// Write the tile with the final coefficient table `coef` (its node 0
    /// and 1 slots, and each model's pivot with the tail it selects), the
    /// optional segment-tree (`None` when segmentation was disabled at
    /// `end_frame` because no block took a non-zero feature), and optional
    /// mode slots' final probabilities. Leaves the recorder empty for the
    /// next frame, keeping its allocation (megabytes at 1080p).
    pub(crate) fn finish_with_modes(
        &mut self,
        coef: &[[[BandProbs; 2]; 2]; 4],
        segment_tree_probs: Option<[u8; TREE_PROBS]>,
        mode_probs: Option<&[u8; MODE_SLOTS]>,
    ) -> Vec<u8> {
        let slot_probs = slot_probs(coef);
        let pivots = pivot_probs(coef);
        let mut pivot_table = vec![0u8; COEF_MODELS * PIVOT_NODES];
        for (model, &pivot) in pivots.iter().enumerate() {
            if pivot == 0 {
                continue;
            }
            let base = model * PIVOT_NODES;
            pivot_table[base] = pivot;
            pivot_table[base + 1..base + PIVOT_NODES]
                .copy_from_slice(&crate::tables::PARETO[usize::from(pivot) - 1]);
        }
        let mut writer = BoolWriter::new();
        for recorded in self.bits.drain(..) {
            let prob = match recorded.slot {
                FIXED => recorded.prob,
                slot if usize::from(slot) < COEF_SLOTS => slot_probs[usize::from(slot)],
                slot if slot >= PIVOT_SLOT_BASE => pivot_table[usize::from(slot - PIVOT_SLOT_BASE)],
                slot if slot >= MODE_SLOT_BASE => {
                    mode_probs.map_or(recorded.prob, |m| m[usize::from(slot - MODE_SLOT_BASE)])
                }
                slot => {
                    let Some(probs) = segment_tree_probs else {
                        continue;
                    };
                    probs[usize::from(slot - SEGMENT_TREE_SLOT)]
                }
            };
            writer.write(recorded.bit, prob);
        }
        self.segment_ids = SegmentStats::default();
        writer.finish()
    }

    /// Forget everything recorded (start of a frame), keeping the allocation.
    pub(crate) fn clear(&mut self) {
        self.bits.clear();
        self.segment_ids = SegmentStats::default();
        self.priced = (0, 0.);
    }
}

impl BitSink for TileRecorder {
    fn write(&mut self, bit: bool, prob: u8) {
        self.bits.push(Recorded {
            bit,
            prob,
            slot: FIXED,
        });
    }

    fn write_mode(&mut self, bit: bool, prob: u8, slot: usize) {
        TileRecorder::write_mode(self, bit, prob, slot);
    }
}

#[cfg(test)]
mod tests {
    use super::{RecordedRun, TileRecorder};
    use crate::bool_coder::BitSink;

    fn whole(recorder: &TileRecorder) -> f64 {
        f64::from(recorder.estimated_bits_since(super::RecorderMark::default()))
    }

    #[test]
    fn coded_bits_prices_the_whole_recording_across_readings_and_cut_backs() {
        let mut recorder = TileRecorder::default();
        for i in 0..40u8 {
            BitSink::write(&mut recorder, i % 3 == 0, 30 + i);
        }
        let first = recorder.coded_bits();
        assert!((first - whole(&recorder)).abs() < 1e-3);
        let mark = recorder.mark();
        for i in 0..25u8 {
            BitSink::write(&mut recorder, i % 2 == 0, 200 - i);
        }
        assert!((recorder.coded_bits() - whole(&recorder)).abs() < 1e-3);
        // A node trial cuts the recording back past the last reading.
        recorder.restore_after(mark, &RecordedRun::default());
        BitSink::write(&mut recorder, true, 128);
        assert!((recorder.coded_bits() - whole(&recorder)).abs() < 1e-3);
        recorder.clear();
        assert_eq!(recorder.coded_bits(), 0.);
    }
}
