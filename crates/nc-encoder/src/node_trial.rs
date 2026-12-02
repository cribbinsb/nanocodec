//! A node trial's coded outcome, as a backend reports it to the engine
//! (`CodecBackend::node_trial_summary`, `CodecBackend::node_trial_parts`):
//! the coded-coefficient summary and the cost's parts. Moved out of
//! `backend.rs`, whose trait reports them.

/// What the coding since the innermost node trial began coded
/// (`CodecBackend::node_trial_summary`): the transform blocks that carry
/// coefficients, over every plane. A cheap per-candidate effort and content
/// summary for a learned gate (`labels.rs`), read from the coded state, so an
/// undone candidate leaves nothing in the next one's.
///
/// `u16` holds every count of one node: the largest (a 128x128 superblock)
/// has 128 · 128 · 3/2 = 24 576 coefficients in 4:2:0, and at most that many
/// transform blocks; the counts saturate rather than wrap where a backend
/// carries them past a node.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NodeTrialSummary {
    /// Non-zero coefficient levels.
    pub nonzero_levels: u16,
    /// Transform blocks with at least one non-zero level (each plane's
    /// block counts once).
    pub coded_blocks: u16,
    /// log2 of the longer side of the largest coded luma transform block;
    /// 0 where no luma block is coded.
    pub max_luma_tx_log2: u8,
}

impl NodeTrialSummary {
    /// Note one coded transform block of `nonzero` levels (`luma_log2`: its
    /// longer side's log2 when it is a luma block).
    pub fn add_block(&mut self, luma_log2: Option<u8>, nonzero: usize) {
        if nonzero == 0 {
            return;
        }
        self.nonzero_levels = self
            .nonzero_levels
            .saturating_add(u16::try_from(nonzero).unwrap_or(u16::MAX));
        self.coded_blocks = self.coded_blocks.saturating_add(1);
        if let Some(log2) = luma_log2 {
            self.max_luma_tx_log2 = self.max_luma_tx_log2.max(log2);
        }
    }

    /// This summary followed by `later`'s coding.
    #[must_use]
    pub fn merged(self, later: Self) -> Self {
        Self {
            nonzero_levels: self.nonzero_levels.saturating_add(later.nonzero_levels),
            coded_blocks: self.coded_blocks.saturating_add(later.coded_blocks),
            max_luma_tx_log2: self.max_luma_tx_log2.max(later.max_luma_tx_log2),
        }
    }
}

/// A node trial's coded cost in its parts (`CodecBackend::node_trial_parts`):
/// `distortion + lambda · bits` is the cost.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NodeTrialParts {
    /// The codec's weighted squared error over the node, all planes.
    pub distortion: f32,
    /// The entropy-coded (or estimated) bits of the node's syntax.
    pub bits: f32,
    /// The λ the bits are priced at.
    pub lambda: f32,
}

impl NodeTrialParts {
    /// The cost these parts make, in the codec's own order of operations.
    #[must_use]
    pub fn cost(self) -> f32 {
        self.distortion + self.lambda * self.bits
    }
}
