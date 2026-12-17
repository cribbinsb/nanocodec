//! AV1's own leaf choices, kept for a re-code that replays the engine's
//! decisions (`CodecBackend::LeafChoices`; `nc_encoder`'s
//! `decision_replay.rs`, `rate.recode_replay`): an inter-frame intra leaf's
//! coding (`inter_frame_intra`: its luma mode, or the engine's vector after
//! all). The engine records choices on inter frames only; `CfL` is searched
//! on key frames only, so it is not kept.
//!
//! The inter transform tree (`choose_tx_split`) is searched again: kept
//! from the finer coding it split more than the coarse quantizer pays for
//! (medium, 8 clips x 2 rates, PSNR BD against full re-codes: keeping it
//! +0.22 % (worst clip +1.09 %), re-searching it -0.17 % (worst +0.42 %);
//! the re-code time it saved was within the shared box's noise).

use crate::intra::LumaIntra;
use crate::modeinfo::Av1Mv;

/// The choices of one leaf.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Av1LeafChoices {
    /// How an intra leaf of an inter frame was coded.
    intra: Option<IntraLeaf>,
}

/// How an intra leaf of an inter frame was coded (`InterFrameIntra`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum IntraLeaf {
    Luma(LumaIntra),
    /// The engine's vector, which beat intra on the reconstruction.
    Inter(Av1Mv),
}

/// The choices replayed into the block being coded, and those it made.
#[derive(Debug, Default)]
pub(super) struct LeafChoiceSlots {
    /// Handed over for the next block (`replay_leaf_choices`).
    next: Option<Av1LeafChoices>,
    /// The block being coded replays these.
    replaying: Option<Av1LeafChoices>,
    /// What the block coded last chose.
    coded: Av1LeafChoices,
}

impl LeafChoiceSlots {
    /// The next block replays `choices`.
    pub fn replay(&mut self, choices: Av1LeafChoices) {
        self.next = Some(choices);
    }

    /// A block starts: it replays what was handed over, if anything.
    pub fn begin_block(&mut self) {
        self.replaying = self.next.take();
        self.coded = Av1LeafChoices::default();
    }

    /// The block is coded: nothing is replayed until the next hand-over
    /// (the engine's own trials between blocks search as usual).
    pub fn end_block(&mut self) {
        self.replaying = None;
    }

    /// The intra coding the block replays.
    pub fn replayed_intra(&self) -> Option<IntraLeaf> {
        self.replaying.and_then(|c| c.intra)
    }

    pub fn coded_intra(&mut self, intra: IntraLeaf) {
        self.coded.intra = Some(intra);
    }

    /// The choices of the block coded last.
    pub fn coded(&self) -> Av1LeafChoices {
        self.coded
    }
}
