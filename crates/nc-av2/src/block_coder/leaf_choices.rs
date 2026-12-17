//! AV2's own leaf choices, kept for a re-code that replays the engine's
//! decisions (`CodecBackend::LeafChoices`; `nc_encoder`'s
//! `decision_replay.rs`, `rate.recode_replay`): the searches a block's
//! coding runs that the quantizer does not settle, the switchable
//! interpolation filter (`choose_filter`), the luma transform layout (the
//! inter and intra split trials) and an intra block's luma and chroma modes.
//! The skip decisions stay with the quantizer: they are coded again.

use crate::intra_modes::Mode;
use crate::prediction::InterpFilter;
use crate::tx_partition::Layout;

/// The choices of one block.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Av2LeafChoices {
    filter: Option<InterpFilter>,
    layout: Option<Layout>,
    /// Luma and chroma modes of an intra block.
    intra: Option<(Mode, Mode)>,
}

/// The choices replayed into the block being coded, and those it made.
#[derive(Debug, Default)]
pub(super) struct LeafChoiceSlots {
    /// Handed over for the next block.
    next: Option<Av2LeafChoices>,
    /// The block being coded replays these.
    replaying: Option<Av2LeafChoices>,
    /// What the block coded last chose.
    coded: Av2LeafChoices,
}

impl LeafChoiceSlots {
    /// The next block replays `choices`.
    pub fn replay(&mut self, choices: Av2LeafChoices) {
        self.next = Some(choices);
    }

    /// A block starts: it replays what was handed over, if anything.
    pub fn begin_block(&mut self) {
        self.replaying = self.next.take();
        self.coded = Av2LeafChoices::default();
    }

    /// The block is coded: nothing is replayed until the next hand-over
    /// (the engine's own trials between blocks search as usual).
    pub fn end_block(&mut self) {
        self.replaying = None;
    }

    pub fn replayed_filter(&self) -> Option<InterpFilter> {
        self.replaying.and_then(|c| c.filter)
    }

    pub fn replayed_layout(&self) -> Option<Layout> {
        self.replaying.and_then(|c| c.layout)
    }

    pub fn replayed_intra(&self) -> Option<(Mode, Mode)> {
        self.replaying.and_then(|c| c.intra)
    }

    pub fn coded_filter(&mut self, filter: InterpFilter) {
        self.coded.filter = Some(filter);
    }

    pub fn coded_layout(&mut self, layout: Layout) {
        self.coded.layout = Some(layout);
    }

    pub fn coded_intra(&mut self, modes: (Mode, Mode)) {
        self.coded.intra = Some(modes);
    }

    /// The choices of the block coded last.
    pub fn coded(&self) -> Av2LeafChoices {
        self.coded
    }
}
