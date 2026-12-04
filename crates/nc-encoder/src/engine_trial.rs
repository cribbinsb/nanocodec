//! The engine's own state that a trial coding must undo with the codec's:
//! the RD partition search's node trials (`rd_split.rs`).
//!
//! Why one place: every `Encoder` field that coding a leaf changes is a
//! record of that coding, and a discarded coding must leave none of it
//! behind (b852424e5: a discarded coding polluted history; the 2026-12-01
//! review found the realised block offsets and the noise-skipped area
//! missed here, docs/analysis/engine-review-2026-12-01.md). Each
//! operation below destructures [`EngineMark`] or [`EngineKept`] in full,
//! so a field added to them does not compile until every operation handles
//! it. A new trial-mutated field of `Encoder` belongs here.
//!
//! Two kinds of state: append-only records (offsets, label leaves, coded
//! blocks, the decision log, the static evidence's write journal), marked
//! by their length and kept as the tail
//! after the mark; and running totals (evidence, the noise-skipped area),
//! marked and kept by value.

use super::Encoder;
use super::decision_replay::{LogKept, LogMark};
use crate::backend::CodecBackend;
use crate::coded_blocks::CodedBlock;
use crate::labels::LeafLabel;
use crate::static_evidence::EvidenceWrite;
use crate::threshold_control::FrameEvidence;

/// Where a trial began.
#[derive(Clone, Copy)]
pub(super) struct EngineMark {
    block_offsets: usize,
    in_frame_offsets: usize,
    /// The label dump's leaf and superblock records (`labels.rs`), while it
    /// is on. Node trials open no superblock.
    label_leaves: usize,
    label_superblocks: usize,
    coded_blocks: usize,
    /// The static decision's neighbour journal (`static_evidence.rs`).
    static_writes: usize,
    evidence: FrameEvidence,
    noise_skipped_area: usize,
    /// The decision log's steps (`decision_replay.rs`), while it records.
    log: LogMark,
}

impl EngineMark {
    /// The label dump's leaf records before the trial.
    pub(super) fn label_leaves(&self) -> usize {
        self.label_leaves
    }
}

/// The engine's state after a node's best candidate so far, put back with
/// the codec's kept coding. Reused across nodes (`Encoder::kept_pool`):
/// only its capacity carries over.
#[derive(Debug)]
pub(super) struct EngineKept<C> {
    block_offsets: Vec<(f64, f64)>,
    in_frame_offsets: Vec<(f64, f64)>,
    label_leaves: Vec<LeafLabel>,
    coded_blocks: Vec<CodedBlock>,
    static_writes: Vec<EvidenceWrite>,
    evidence: FrameEvidence,
    noise_skipped_area: usize,
    log: LogKept<C>,
}

/// Not derived: the backend's leaf choices need no default.
impl<C> Default for EngineKept<C> {
    fn default() -> Self {
        Self {
            block_offsets: Vec::new(),
            in_frame_offsets: Vec::new(),
            label_leaves: Vec::new(),
            coded_blocks: Vec::new(),
            static_writes: Vec::new(),
            evidence: FrameEvidence::default(),
            noise_skipped_area: 0,
            log: LogKept::default(),
        }
    }
}

/// Replace `kept` with the tail of `list` after `mark`.
fn keep_tail<T: Copy>(list: &[T], mark: usize, kept: &mut Vec<T>) {
    kept.clear();
    kept.extend_from_slice(&list[mark..]);
}

/// Truncate `list` to `mark` and append `kept`.
fn restore_tail<T: Copy>(list: &mut Vec<T>, mark: usize, kept: &[T]) {
    list.truncate(mark);
    list.extend_from_slice(kept);
}

impl<B: CodecBackend> Encoder<B> {
    pub(super) fn engine_mark(&mut self) -> EngineMark {
        let labels = self.labels.as_ref().map(|l| &l.current);
        EngineMark {
            block_offsets: self.block_offsets.len(),
            in_frame_offsets: self.in_frame_offsets.len(),
            label_leaves: labels.map_or(0, |l| l.leaves.len()),
            label_superblocks: labels.map_or(0, |l| l.superblocks.len()),
            coded_blocks: self.layer.coded_blocks.len(),
            static_writes: self.static_evidence.mark(),
            evidence: self.decision_scratch.evidence,
            noise_skipped_area: self.layer.noise_skipped_area,
            log: self.replay.mark(),
        }
    }

    /// Note the state coded since `mark` in `kept`.
    pub(super) fn keep_engine(&self, mark: &EngineMark, kept: &mut EngineKept<B::LeafChoices>) {
        let EngineMark {
            block_offsets,
            in_frame_offsets,
            label_leaves,
            label_superblocks,
            coded_blocks,
            static_writes,
            evidence: _,
            noise_skipped_area: _,
            log,
        } = *mark;
        keep_tail(&self.block_offsets, block_offsets, &mut kept.block_offsets);
        keep_tail(
            &self.in_frame_offsets,
            in_frame_offsets,
            &mut kept.in_frame_offsets,
        );
        kept.label_leaves.clear();
        if let Some(labeller) = self.labels.as_ref() {
            debug_assert_eq!(
                labeller.current.superblocks.len(),
                label_superblocks,
                "a node trial opens no superblock"
            );
            keep_tail(
                &labeller.current.leaves,
                label_leaves,
                &mut kept.label_leaves,
            );
        }
        keep_tail(
            &self.layer.coded_blocks,
            coded_blocks,
            &mut kept.coded_blocks,
        );
        self.static_evidence
            .keep(static_writes, &mut kept.static_writes);
        kept.evidence = self.decision_scratch.evidence;
        kept.noise_skipped_area = self.layer.noise_skipped_area;
        self.replay.keep(log, &mut kept.log);
    }

    /// Put back the state `kept` noted after `mark`.
    pub(super) fn restore_engine(&mut self, mark: &EngineMark, kept: &EngineKept<B::LeafChoices>) {
        let EngineKept {
            block_offsets,
            in_frame_offsets,
            label_leaves,
            coded_blocks,
            static_writes,
            evidence,
            noise_skipped_area,
            log,
        } = kept;
        restore_tail(&mut self.block_offsets, mark.block_offsets, block_offsets);
        restore_tail(
            &mut self.in_frame_offsets,
            mark.in_frame_offsets,
            in_frame_offsets,
        );
        if let Some(labeller) = self.labels.as_mut() {
            restore_tail(
                &mut labeller.current.leaves,
                mark.label_leaves,
                label_leaves,
            );
        }
        restore_tail(
            &mut self.layer.coded_blocks,
            mark.coded_blocks,
            coded_blocks,
        );
        self.static_evidence
            .restore(mark.static_writes, static_writes);
        self.decision_scratch.evidence = *evidence;
        self.layer.noise_skipped_area = *noise_skipped_area;
        self.replay.restore(mark.log, log);
    }

    /// Drop everything coded since `mark`.
    pub(super) fn undo_engine(&mut self, mark: &EngineMark) {
        let EngineMark {
            block_offsets,
            in_frame_offsets,
            label_leaves,
            label_superblocks,
            coded_blocks,
            static_writes,
            evidence,
            noise_skipped_area,
            log,
        } = *mark;
        self.block_offsets.truncate(block_offsets);
        self.in_frame_offsets.truncate(in_frame_offsets);
        if let Some(labeller) = self.labels.as_mut() {
            labeller.current.leaves.truncate(label_leaves);
            labeller.current.superblocks.truncate(label_superblocks);
        }
        self.layer.coded_blocks.truncate(coded_blocks);
        self.static_evidence.undo(static_writes);
        self.decision_scratch.evidence = evidence;
        self.layer.noise_skipped_area = noise_skipped_area;
        self.replay.undo(log);
    }

    /// A cleared [`EngineKept`] for a node, from the pool of finished ones.
    pub(super) fn take_kept(&mut self) -> EngineKept<B::LeafChoices> {
        self.kept_pool.pop().unwrap_or_default()
    }

    /// Return a node's [`EngineKept`] to the pool (its contents are
    /// overwritten by the next [`Self::keep_engine`]).
    pub(super) fn return_kept(&mut self, kept: EngineKept<B::LeafChoices>) {
        self.kept_pool.push(kept);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::backend::{BlockDecision, FramePlan};
    use crate::config::{Codec, ConfigError, EncoderConfig, FrameRate, StreamSignal};
    use crate::params::ParamOverrides;
    use crate::partition::Block;
    use nc_common::Picture;

    /// A backend that codes nothing: the engine's own state is under test.
    #[derive(Debug)]
    pub(crate) struct Inert;

    impl CodecBackend for Inert {
        type LeafChoices = ();

        crate::test_backend::inert_hooks!(
            families,
            square,
            filters,
            stream,
            frame,
            layout,
            static_skips,
            ranking,
            lambda,
            final_stage
        );

        fn new(_: &EncoderConfig) -> Result<Self, ConfigError> {
            Ok(Self)
        }
        fn superblock_log2(&self) -> u8 {
            4
        }
        fn min_block_log2(&self) -> u8 {
            4
        }
        fn begin_frame(&mut self, _: &FramePlan) {}
        fn begin_superblock(&mut self, _: usize, _: usize) {}
        fn write_partition(&mut self, _: &Block, _: bool) {}
        fn encode_block(
            &mut self,
            _: &Block,
            _: &BlockDecision,
            _: &nc_common::Source<'_>,
            _: Option<&Picture>,
            _: &mut Picture,
        ) {
        }

        fn coded_bits(&mut self) -> Option<f64> {
            None
        }

        fn kept_leaf(&self, _: &Block) -> crate::backend::KeptLeaf {
            crate::backend::KeptLeaf::default()
        }
        fn end_frame(&mut self) -> Vec<u8> {
            Vec::new()
        }
    }

    /// An encoder of a backend that codes nothing (64x64 HEVC at 30 fps, QP 30).
    pub(crate) fn encoder() -> Encoder<Inert> {
        Encoder::new(EncoderConfig {
            codec: Codec::Hevc,
            width: 64,
            height: 64,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 30,
            intra_period: 60,
            temporal_layers: 1,
            block_log2: 4,
            key_qp_offset: None,
            signal: StreamSignal::default(),
            params: ParamOverrides::default(),
        })
        .expect("a valid configuration")
    }

    /// Everything a leaf coding records in the engine.
    type Records = (Vec<(f64, f64)>, Vec<(f64, f64)>, usize, usize);

    fn records(encoder: &Encoder<Inert>) -> Records {
        (
            encoder.block_offsets.clone(),
            encoder.in_frame_offsets.clone(),
            encoder.layer.noise_skipped_area,
            encoder.layer.coded_blocks.len(),
        )
    }

    /// Record a leaf coding as the leaf path does.
    fn code_leaf(encoder: &mut Encoder<Inert>, offset: f64) {
        encoder.block_offsets.push((1.0, offset));
        encoder.in_frame_offsets.push((256.0, offset));
        encoder.layer.noise_skipped_area += 256;
        let block = CodedBlock::new((0, 0), (16, 16), (false, offset), None);
        encoder.layer.coded_blocks.push(block);
    }

    #[test]
    fn an_undone_trial_leaves_no_record() {
        let mut encoder = encoder();
        code_leaf(&mut encoder, 1.0);
        let before = records(&encoder);
        let mark = encoder.engine_mark();
        code_leaf(&mut encoder, 2.0);
        code_leaf(&mut encoder, 3.0);
        encoder.undo_engine(&mark);
        assert_eq!(records(&encoder), before);
    }

    #[test]
    fn a_kept_candidate_is_put_back_whole() {
        let mut encoder = encoder();
        let mark = encoder.engine_mark();
        let mut kept = encoder.take_kept();
        code_leaf(&mut encoder, 2.0);
        let best = records(&encoder);
        encoder.keep_engine(&mark, &mut kept);
        encoder.undo_engine(&mark);
        code_leaf(&mut encoder, 3.0);
        code_leaf(&mut encoder, 4.0);
        encoder.restore_engine(&mark, &kept);
        assert_eq!(records(&encoder), best);
        encoder.return_kept(kept);
    }
}
