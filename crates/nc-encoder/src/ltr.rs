//! Long-term reference with receiver feedback (`DESIGN_NOTES.md` §6.5a).
//!
//! A flat chain predicts every frame from the previous one, so one lost
//! frame corrupts everything after it until a key frame. With a long-term
//! reference (LTR) the encoder keeps one older frame the receiver is known
//! to hold, and after a loss report codes a *recovery frame* that predicts
//! from it instead, which costs far less than a key frame:
//!
//! - every `ltr.interval` frames the frame being coded is also stored in the
//!   LTR slot, unless the previous LTR is still waiting for its
//!   acknowledgement (one slot: a new mark would discard the only frame the
//!   receiver might hold); key frames are always marked;
//! - [`LongTermReference::acknowledge`] records that the receiver decoded a
//!   frame; when it is the marked one, it becomes the acknowledged LTR;
//! - after [`LongTermReference::report_loss`] the next frame predicts from
//!   the acknowledged LTR (if it is older than the loss) and refreshes the
//!   short-term slot; without one the encoder codes a key frame.
//!
//! Frame indices are the coded-frame indices of `FrameMetadata::index`.

use nc_analysis::link::{ReferenceLink, SlotMask};

use crate::structure::FrameReferences;

/// The reference slot a flat chain predicts from.
const SHORT_TERM_SLOT: usize = 0;
/// The reference slot holding the long-term reference.
pub const LONG_TERM_SLOT: usize = 1;

/// Oldest a long-term reference may get, in frames (HEVC reference sets
/// reach at most 2^15 pictures back, §7.4.8).
const MAX_LTR_AGE: u64 = 1 << 15;

/// What the LTR policy does to the next frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LtrAction {
    /// Code it as planned.
    None,
    /// Also store it in the LTR slot.
    Mark,
    /// Predict it from the acknowledged LTR (a loss was reported).
    Recover,
    /// Code a key frame (a loss was reported and no LTR can recover it).
    Key,
}

/// The LTR state between frames.
#[derive(Debug, Clone)]
pub(crate) struct LongTermReference {
    /// Frames between LTR marks.
    interval: u64,
    /// Index of the frame in the LTR slot, if any.
    held: Option<u64>,
    /// Whether the receiver acknowledged `held`.
    acknowledged: bool,
    /// Index of the frame most recently marked (the mark cadence's origin).
    last_mark: u64,
    /// The earliest lost frame reported and not yet recovered.
    lost: Option<u64>,
}

impl LongTermReference {
    /// LTR marks every `interval` frames (at least 1).
    pub fn new(interval: u32) -> Self {
        Self {
            interval: u64::from(interval.max(1)),
            held: None,
            acknowledged: false,
            last_mark: 0,
            lost: None,
        }
    }

    /// The receiver decoded frame `index`.
    pub fn acknowledge(&mut self, index: u64) {
        if self.held == Some(index) {
            self.acknowledged = true;
        }
    }

    /// The receiver is missing frame `index`.
    pub fn report_loss(&mut self, index: u64) {
        self.lost = Some(self.lost.map_or(index, |l| l.min(index)));
    }

    /// What to do with inter frame `index`; `Mark` and `Recover` must be
    /// followed by [`LongTermReference::coded`] once the frame is coded.
    pub fn action(&self, index: u64) -> LtrAction {
        match (self.lost, self.held) {
            (Some(lost), Some(held)) if self.acknowledged && held < lost => LtrAction::Recover,
            (Some(_), _) => LtrAction::Key,
            (None, _) => {
                let due = index >= self.last_mark + self.interval;
                // Codecs bound how far back a reference may be (HEVC: a
                // POC distance of 2^15); an unacknowledged mark that old is
                // replaced anyway.
                let too_old = self.held.is_some_and(|held| index - held >= MAX_LTR_AGE);
                if (due && (self.held.is_none() || self.acknowledged)) || too_old {
                    LtrAction::Mark
                } else {
                    LtrAction::None
                }
            }
        }
    }

    /// `references` of inter frame `index` changed by `action`.
    pub fn apply(
        &self,
        action: LtrAction,
        index: u64,
        references: FrameReferences,
    ) -> FrameReferences {
        match action {
            LtrAction::None | LtrAction::Key => references,
            LtrAction::Mark => FrameReferences {
                refresh: SlotMask(references.refresh.0 | SlotMask::only(LONG_TERM_SLOT).0),
                ..references
            },
            LtrAction::Recover => FrameReferences {
                reference: ReferenceLink {
                    slot: LONG_TERM_SLOT,
                    distance: u32::try_from(index - self.held.unwrap_or(index))
                        .unwrap_or(u32::MAX)
                        .max(1),
                },
                refresh: SlotMask::only(SHORT_TERM_SLOT),
                ..references
            },
        }
    }

    /// Frame `index` was coded: as a key frame (`key`, which every slot
    /// holds now), or as an inter frame after `action`.
    pub fn coded(&mut self, index: u64, key: bool, action: LtrAction) {
        if key || action == LtrAction::Mark {
            self.held = Some(index);
            self.acknowledged = false;
            self.last_mark = index;
        }
        if key || action == LtrAction::Recover {
            self.lost = None;
        }
    }

    /// Whether the next frame must not be dropped: it is due to be marked.
    pub fn protects(&self, index: u64) -> bool {
        self.action(index) != LtrAction::None
    }
}

#[cfg(test)]
mod tests {
    use super::{LONG_TERM_SLOT, LongTermReference, LtrAction};
    use crate::structure::FrameReferences;

    #[test]
    fn marks_waits_for_acknowledgement_and_recovers() {
        let mut ltr = LongTermReference::new(4);
        ltr.coded(0, true, LtrAction::None); // key frame: the first LTR
        assert_eq!(ltr.action(4), LtrAction::None, "LTR 0 not acknowledged yet");
        ltr.acknowledge(0);
        assert_eq!(ltr.action(4), LtrAction::Mark);
        ltr.coded(4, false, LtrAction::Mark);
        ltr.acknowledge(4);
        ltr.report_loss(6);
        assert_eq!(ltr.action(7), LtrAction::Recover);
        let refs = ltr.apply(LtrAction::Recover, 7, FrameReferences::FLAT);
        assert_eq!(
            (refs.reference.slot, refs.reference.distance),
            (LONG_TERM_SLOT, 3)
        );
        assert!(!refs.refresh.contains(LONG_TERM_SLOT));
        ltr.coded(7, false, LtrAction::Recover);
        assert_eq!(ltr.action(8), LtrAction::Mark);
    }

    #[test]
    fn a_loss_without_an_acknowledged_older_ltr_needs_a_key() {
        let mut ltr = LongTermReference::new(4);
        ltr.coded(0, true, LtrAction::None);
        ltr.report_loss(2);
        assert_eq!(ltr.action(3), LtrAction::Key);
        ltr.acknowledge(0);
        assert_eq!(ltr.action(3), LtrAction::Recover);
        // The LTR itself lost: no help.
        ltr.report_loss(0);
        assert_eq!(ltr.action(3), LtrAction::Key);
    }
}
