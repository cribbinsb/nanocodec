//! What HEVC chose for itself in coding a leaf, kept for a re-code that
//! replays the engine's decisions (`CodecBackend::LeafChoices`).
//!
//! Only the early merge (`hevc.early_merge_lambdas`): the mode decision
//! finds it from the planner's statistics and hands it to the leaf's coding
//! (`EarlyMergeHint`), and no decision runs on a replay. Everything else
//! `encode_block` chooses it finds again from the samples.

/// The choices of one leaf.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HevcLeafChoices {
    /// The leaf had an early merge hint of this SSE limit per sample
    /// (`EarlyMergeHint::sse_per_sample`). A coarser re-code keeps the finer
    /// coding's limit: what was quiet enough to skip there still is.
    early_merge_limit: f32,
}

/// The choices handed over for the next leaf, and those the last one made.
#[derive(Debug, Default)]
pub(super) struct LeafChoiceSlots {
    /// Handed over for the next leaf (`replay_leaf_choices`).
    next: Option<HevcLeafChoices>,
    /// What the leaf coded last chose.
    coded: Option<HevcLeafChoices>,
}

impl LeafChoiceSlots {
    /// The next leaf replays `choices`.
    pub fn replay(&mut self, choices: HevcLeafChoices) {
        self.next = Some(choices);
    }

    /// A leaf starts: it has chosen nothing yet.
    pub fn begin_leaf(&mut self) {
        self.coded = None;
    }

    /// The leaf is coded: nothing is replayed until the next hand-over.
    pub fn end_leaf(&mut self) {
        self.next = None;
    }

    /// The early merge limit the leaf replays.
    pub fn replayed_early_merge(&self) -> Option<f32> {
        self.next.map(|choices| choices.early_merge_limit)
    }

    /// The leaf had an early merge hint of `limit`.
    pub fn note_early_merge(&mut self, limit: f32) {
        self.coded = Some(HevcLeafChoices {
            early_merge_limit: limit,
        });
    }

    /// The choices of the leaf coded last.
    pub fn coded(&self) -> Option<HevcLeafChoices> {
        self.coded
    }
}
