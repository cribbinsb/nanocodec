//! Partition trials for the engine's RD partition search (`nc_encoder`
//! `rd_split.rs`, `CodecBackend::begin_node_trial`): a node's split flags
//! and CUs are coded by the real coder, priced over the node, and can be
//! undone, so the engine can compare a leaf and a quad split by what they
//! cost to code.
//!
//! The stack of open trials is the engine's
//! (`nc_encoder::snapshot_trials`, shared with VVC) over this backend's
//! snapshot (`coded_snapshot.rs`); here is what the innermost trial's node
//! costs and holds, over its square and the items recorded since it began.

use nc_common::{Picture, Source};

use super::HevcBackend;
use crate::syntax::{CuKind, Item};

impl HevcBackend {
    /// `CodecBackend::node_trial_cost`: the price of the innermost trial's
    /// node as coded since it began.
    pub(super) fn node_trial_price(&self, source: &Source<'_>, recon: &Picture) -> f32 {
        self.node_trial_split_price(source, recon).cost()
    }

    /// `CodecBackend::node_trial_parts`.
    pub(super) fn node_trial_split_price(
        &self,
        source: &Source<'_>,
        recon: &Picture,
    ) -> nc_encoder::NodeTrialParts {
        let snapshot = self.node_trials.innermost();
        self.coded_parts(&snapshot.block(), snapshot.items(), source, recon)
    }

    /// `CodecBackend::node_trial_summary`: what the innermost trial's
    /// node holds as coded since it began.
    pub(super) fn node_trial_coded_summary(&self) -> nc_encoder::NodeTrialSummary {
        self.coded_summary(self.node_trials.innermost().items())
    }

    /// `CodecBackend::last_cu_skipped`: the CU last recorded is coded with
    /// `cu_skip_flag` (HEVC §7.3.8.5); not while a CU of two halves waits for
    /// its second.
    pub(super) fn last_cu_was_skip(&self) -> bool {
        !self.halves.is_open()
            && matches!(
                self.items.last(),
                Some(Item::Cu(cu)) if matches!(cu.kind, CuKind::Skip { .. })
            )
    }
}
