//! Decision replay for overflow re-codes (`rate.recode_replay`): a frame
//! coded again at a coarser quantizer keeps the partitions, modes, vectors
//! and references of its previous coding, and redoes only what depends on
//! the quantizer (block quantizer offsets, transform, quantization,
//! reconstruction, the loop filters and entropy coding, all in the
//! backend's `encode_block` and frame end).
//!
//! Why: a re-code is otherwise a whole further coding of the frame, its
//! motion search, mode decision and RD partition search included. On a
//! static clip's first-key refinement frame the RD search codes every
//! candidate (VP9 `static_chirla` 1056 kbit/s: frame 2 coded three times,
//! 186 ms against 6 ms for a normal frame; `encode_block` is 81 % of the
//! instructions, most of it in candidates the search throws away).
//!
//! What it records: the backend calls that make up the frame's committed
//! coding, in order, per superblock ([`Step`]): partition and shape syntax,
//! H.264's sub-block vectors, and each leaf's [`BlockDecision`] as coded.
//! Trials the search undoes are undone here too (`rd_split.rs`'s engine
//! marks), so the log holds the kept coding only. A leaf the engine did
//! not decide by mode (a static skip, a repeat skip) or whose coding names
//! a backend alternative valid only after its own query (a key leaf's
//! `IntraChoice`) is decided again ([`Step::Decide`]); a superblock the
//! previous coding never reached (an early stop) is coded in full.
//!
//! The replay is decision-identical, not a new decision: a re-code at the
//! same plan reproduces the stream exactly (`debug.replay_identity`, the
//! recode identity test).

use nc_common::Picture;

use super::{Encoder, FrameInputs, FramePictures};
use crate::backend::{BlockDecision, CodecBackend, IntraChoice, PredictionMode, ReferenceChoice};
use crate::decision::leaf_area;
use crate::mv::Mv;
use crate::partition::Block;
use crate::shape::PartitionShape;

/// One backend call of a committed coding.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Step<C> {
    /// [`crate::CodecBackend::write_partition`].
    Partition { node: Block, split: bool },
    /// [`crate::CodecBackend::write_shape`].
    Shape { node: Block, shape: PartitionShape },
    /// [`crate::CodecBackend::sub_block_motion`], its vectors at
    /// `vectors` in the log's vector store.
    SubBlocks {
        node: Block,
        vectors: (u32, u32),
        split: bool,
    },
    /// A leaf coded as this decision (its `qp_offset` is recomputed at the
    /// re-code's quantizer), with the backend's own choices for it
    /// ([`CodecBackend::coded_leaf_choices`]).
    Leaf {
        node: Block,
        decision: BlockDecision,
        choices: Option<C>,
    },
    /// A leaf decided again by the normal leaf path.
    Decide { node: Block },
}

/// The steps of one coding, per superblock.
#[derive(Debug)]
pub(crate) struct CodingLog<C> {
    steps: Vec<Step<C>>,
    vectors: Vec<Mv>,
    /// Per superblock (raster index): its steps, once it was coded.
    superblocks: Vec<Option<(u32, u32)>>,
}

impl<C> Default for CodingLog<C> {
    fn default() -> Self {
        Self {
            steps: Vec::new(),
            vectors: Vec::new(),
            superblocks: Vec::new(),
        }
    }
}

impl<C: Copy> CodingLog<C> {
    fn clear(&mut self) {
        self.steps.clear();
        self.vectors.clear();
        self.superblocks.clear();
    }

    /// Superblock `index`'s steps, if this coding coded it.
    pub fn superblock(&self, index: usize) -> Option<&[Step<C>]> {
        let (start, end) = (*self.superblocks.get(index)?)?;
        Some(&self.steps[start as usize..end as usize])
    }

    /// The vectors a [`Step::SubBlocks`] names.
    pub fn vectors(&self, (start, end): (u32, u32)) -> &[Mv] {
        &self.vectors[start as usize..end as usize]
    }
}

/// A superblock's steps in the coding that recorded them.
pub(crate) type Replayed<'a, C> = (&'a [Step<C>], &'a CodingLog<C>);

/// Where a node trial began, in the log (`rd_split.rs`'s engine mark).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct LogMark {
    steps: usize,
    vectors: usize,
}

/// The steps after a mark, kept with a node's best candidate.
#[derive(Debug)]
pub(crate) struct LogKept<C> {
    steps: Vec<Step<C>>,
    vectors: Vec<Mv>,
    /// Where the kept vectors started: their steps' indices are rebased.
    base: u32,
}

impl<C> Default for LogKept<C> {
    fn default() -> Self {
        Self {
            steps: Vec::new(),
            vectors: Vec::new(),
            base: 0,
        }
    }
}

/// The log being recorded and the previous coding's, replayed from.
#[derive(Debug)]
pub(crate) struct DecisionReplay<C> {
    current: CodingLog<C>,
    previous: CodingLog<C>,
    /// Whether this coding records its steps.
    recording: bool,
    /// The open superblock and where its steps began.
    open: Option<(usize, u32)>,
}

impl<C> Default for DecisionReplay<C> {
    fn default() -> Self {
        Self {
            current: CodingLog::default(),
            previous: CodingLog::default(),
            recording: false,
            open: None,
        }
    }
}

impl<C: Copy> DecisionReplay<C> {
    /// Start a coding: `record` its steps, and `replay` the last coding's
    /// (else forget it: a new frame, or a full re-code).
    pub fn begin_coding(&mut self, record: bool, replay: bool) {
        if replay {
            std::mem::swap(&mut self.current, &mut self.previous);
        } else {
            self.previous.clear();
        }
        self.current.clear();
        self.recording = record;
        self.open = None;
    }

    /// Take the log this coding replays from (empty unless it replays).
    pub fn take_previous(&mut self) -> CodingLog<C> {
        std::mem::take(&mut self.previous)
    }

    /// Superblock `index` starts (again, after an in-frame wind-back:
    /// its earlier steps are dropped).
    pub fn begin_superblock(&mut self, index: usize) {
        if !self.recording {
            return;
        }
        let start = match self.open {
            Some((open, start)) if open == index => start,
            _ => self.current.steps.len() as u32,
        };
        self.current.steps.truncate(start as usize);
        self.open = Some((index, start));
    }

    /// The open superblock is coded.
    pub fn end_superblock(&mut self) {
        let Some((index, start)) = self.open else {
            return;
        };
        let log = &mut self.current;
        if log.superblocks.len() <= index {
            log.superblocks.resize(index + 1, None);
        }
        log.superblocks[index] = Some((start, log.steps.len() as u32));
    }

    pub fn push(&mut self, step: Step<C>) {
        if self.recording {
            self.current.steps.push(step);
        }
    }

    /// Record a [`Step::SubBlocks`].
    pub fn push_sub_blocks(&mut self, node: Block, vectors: &[Mv], split: bool) {
        if !self.recording {
            return;
        }
        let start = self.current.vectors.len() as u32;
        self.current.vectors.extend_from_slice(vectors);
        let end = self.current.vectors.len() as u32;
        self.current.steps.push(Step::SubBlocks {
            node,
            vectors: (start, end),
            split,
        });
    }

    pub fn mark(&self) -> LogMark {
        LogMark {
            steps: self.current.steps.len(),
            vectors: self.current.vectors.len(),
        }
    }

    /// Copy the steps after `mark` into `kept`.
    pub fn keep(&self, mark: LogMark, kept: &mut LogKept<C>) {
        kept.steps.clear();
        kept.vectors.clear();
        if !self.recording {
            return;
        }
        kept.steps
            .extend_from_slice(&self.current.steps[mark.steps..]);
        kept.vectors
            .extend_from_slice(&self.current.vectors[mark.vectors..]);
        kept.base = mark.vectors as u32;
    }

    /// Put back the steps `kept` after `mark`.
    pub fn restore(&mut self, mark: LogMark, kept: &LogKept<C>) {
        if !self.recording {
            return;
        }
        self.undo(mark);
        let base = self.current.vectors.len() as u32;
        self.current.vectors.extend_from_slice(&kept.vectors);
        self.current
            .steps
            .extend(kept.steps.iter().map(|&step| match step {
                Step::SubBlocks {
                    node,
                    vectors: (start, end),
                    split,
                } => Step::SubBlocks {
                    node,
                    vectors: (start - kept.base + base, end - kept.base + base),
                    split,
                },
                step => step,
            }));
    }

    /// Drop the steps after `mark`.
    pub fn undo(&mut self, mark: LogMark) {
        if !self.recording {
            return;
        }
        self.current.steps.truncate(mark.steps);
        self.current.vectors.truncate(mark.vectors);
    }
}

impl<B: CodecBackend> Encoder<B> {
    /// Whether this frame's codings record their decisions: re-codes may
    /// replay them (`rate.recode_replay` with rate control, or the replay
    /// identity test), and nothing else draws or watches the leaves
    /// (random decisions, the label dump, a partition transplant, spatial
    /// layers).
    pub(super) fn records_decisions(&self) -> bool {
        B::RECODE
            && (self.replay_identity || (self.recode_replay && self.layer.rate_control.is_some()))
            && self.random.is_none()
            && self.labels.is_none()
            && self.transplant.is_none()
            && self.spatial.is_none()
    }

    /// Partition syntax of `node` ([`CodecBackend::write_partition`]),
    /// recorded.
    pub(super) fn partition_syntax(&mut self, node: Block, split: bool) {
        self.backend.write_partition(&node, split);
        self.replay.push(Step::Partition { node, split });
    }

    /// Shape syntax of `node` ([`CodecBackend::write_shape`]), recorded.
    pub(super) fn shape_syntax(&mut self, node: Block, shape: PartitionShape) {
        self.backend.write_shape(&node, shape);
        self.replay.push(Step::Shape { node, shape });
    }

    /// The sub-block vectors of `node` ([`CodecBackend::sub_block_motion`]),
    /// recorded.
    pub(super) fn sub_block_syntax(&mut self, node: Block, vectors: &[Mv], split: bool) {
        self.backend.sub_block_motion(&node, vectors, split);
        self.replay.push_sub_blocks(node, vectors, split);
    }

    /// Record leaf `node`, just coded as `decision` (`inter`: on an inter
    /// frame). A key leaf's backend alternative is named by its rank in a
    /// query the replay does not repeat: it is decided again. The backend's
    /// own choices are those of its last coding only on inter frames (the
    /// key leaf search may restore an earlier one).
    pub(super) fn record_coded_leaf(&mut self, node: Block, decision: BlockDecision, inter: bool) {
        let step = if decision.intra == IntraChoice::default() {
            Step::Leaf {
                node,
                decision,
                choices: if inter {
                    self.backend.coded_leaf_choices()
                } else {
                    None
                },
            }
        } else {
            Step::Decide { node }
        };
        self.replay.push(step);
    }

    /// Code a superblock as `steps` of the previous coding `log` did.
    pub(super) fn replay_superblock(
        &mut self,
        (steps, log): Replayed<'_, B::LeafChoices>,
        pictures: FramePictures<'_>,
        inter: Option<&FrameInputs<'_>>,
    ) {
        let FramePictures {
            source,
            reference,
            secondary,
            recon,
        } = pictures;
        for &step in steps {
            let pictures = FramePictures {
                source,
                reference,
                secondary,
                recon: &mut *recon,
            };
            match step {
                Step::Partition { node, split } => self.partition_syntax(node, split),
                Step::Shape { node, shape } => self.shape_syntax(node, shape),
                Step::SubBlocks {
                    node,
                    vectors,
                    split,
                } => self.sub_block_syntax(node, log.vectors(vectors), split),
                Step::Leaf {
                    node,
                    decision,
                    choices,
                } => self.replay_leaf(node, (decision, choices), pictures, inter),
                Step::Decide { node } => self.code_leaf(node, None, pictures, inter),
            }
        }
    }

    /// Code leaf `node` as `decision`, with the backend's own `choices`
    /// where it recorded them, at the block quantizer offset this coding
    /// gives it.
    fn replay_leaf(
        &mut self,
        node: Block,
        (decision, choices): (BlockDecision, Option<B::LeafChoices>),
        pictures: FramePictures<'_>,
        inter: Option<&FrameInputs<'_>>,
    ) {
        let FramePictures {
            source,
            reference,
            secondary,
            recon,
        } = pictures;
        let qp_offset = self.leaf_qp_offset(&node);
        self.note_leaf_offset(&node, qp_offset);
        let decision = BlockDecision {
            qp_offset,
            ..decision
        };
        let selected: Option<&Picture> = inter.map(|_| match decision.reference {
            ReferenceChoice::Secondary => {
                secondary.expect("only frames with a secondary reference choose it")
            }
            _ => reference,
        });
        if let Some(choices) = choices {
            self.backend.replay_leaf_choices(choices);
        }
        match decision.reference {
            ReferenceChoice::Compound { .. } => self.backend.encode_compound_block(
                &node,
                &decision,
                source,
                reference,
                secondary.expect("only frames with a secondary reference choose compound"),
                recon,
            ),
            ReferenceChoice::PrimaryPair { .. } => self
                .backend
                .encode_compound_block(&node, &decision, source, reference, reference, recon),
            _ => self
                .backend
                .encode_block(&node, &decision, source, selected, recon),
        }
        if inter.is_some()
            && secondary.is_some()
            && let Some(second) = self.layer.second.as_mut().filter(|s| s.watches_usage())
        {
            let from_secondary = matches!(decision.mode, PredictionMode::Inter(_))
                && decision.reference.uses_secondary();
            second.observe_leaf(leaf_area::<B>(&node), from_secondary);
        }
        let choices = self.backend.coded_leaf_choices();
        self.replay.push(Step::Leaf {
            node,
            decision,
            choices,
        });
        self.note_reused_leaf(&node, decision.reference, qp_offset, inter.is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::PredictionMode;

    fn leaf(x: usize) -> Step<()> {
        Step::Leaf {
            node: Block::square(x, 0, 3),
            decision: BlockDecision::new(PredictionMode::IntraDc),
            choices: None,
        }
    }

    #[test]
    fn a_replayed_coding_reads_the_last_codings_superblocks() {
        let mut replay = DecisionReplay::<()>::default();
        replay.begin_coding(true, false);
        replay.begin_superblock(0);
        replay.push(leaf(0));
        replay.end_superblock();
        replay.begin_superblock(1);
        replay.push(leaf(8));
        replay.push(leaf(16));
        replay.end_superblock();
        replay.begin_coding(true, true);
        let previous = replay.take_previous();
        assert_eq!(previous.superblock(0), Some(&[leaf(0)][..]));
        assert_eq!(previous.superblock(1), Some(&[leaf(8), leaf(16)][..]));
        assert_eq!(previous.superblock(2), None);
    }

    #[test]
    fn a_full_recode_forgets_the_last_coding() {
        let mut replay = DecisionReplay::<()>::default();
        replay.begin_coding(true, false);
        replay.begin_superblock(0);
        replay.push(leaf(0));
        replay.end_superblock();
        replay.begin_coding(true, false);
        assert_eq!(replay.take_previous().superblock(0), None);
    }

    #[test]
    fn a_wound_back_superblock_keeps_only_its_last_coding() {
        let mut replay = DecisionReplay::<()>::default();
        replay.begin_coding(true, false);
        replay.begin_superblock(0);
        replay.push(leaf(0));
        replay.begin_superblock(0);
        replay.push(leaf(8));
        replay.end_superblock();
        replay.begin_coding(true, true);
        assert_eq!(replay.take_previous().superblock(0), Some(&[leaf(8)][..]));
    }

    #[test]
    fn a_restored_candidate_keeps_its_sub_block_vectors() {
        let mut replay = DecisionReplay::<()>::default();
        replay.begin_coding(true, false);
        replay.begin_superblock(0);
        let vectors = [Mv { x: 4, y: 0 }, Mv { x: 0, y: 4 }];
        let node = Block::square(0, 0, 4);
        let mark = replay.mark();
        replay.push_sub_blocks(node, &vectors, false);
        let mut kept = LogKept::default();
        replay.keep(mark, &mut kept);
        replay.undo(mark);
        replay.push_sub_blocks(node, &[Mv::ZERO; 3], true);
        replay.restore(mark, &kept);
        replay.end_superblock();
        replay.begin_coding(true, true);
        let previous = replay.take_previous();
        let [Step::SubBlocks { vectors: at, .. }] = previous.superblock(0).unwrap() else {
            panic!("one sub-block step");
        };
        assert_eq!(*at, (0, 2));
        assert_eq!(previous.vectors(*at), &vectors);
    }
}
