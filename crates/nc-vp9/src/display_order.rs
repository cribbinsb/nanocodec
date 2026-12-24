//! Pictures shown in another order than they are coded
//! (`structure.delay_frames`): hidden frames, the superframes that show one, and
//! the decoder state each picture may leave to the next.
//!
//! ```text
//! coded     anchor (display n + 1)   between (display n)
//! frames    show_frame 0             show_frame 0, show_existing_frame   show_existing_frame
//! packet    |-------------- superframe, shows n --------------|          |- shows n + 1 -|
//! ```
//!
//! The superframe (Annex B) keeps one shown frame a packet. The backend returns
//! the anchor's frame alone, and the picture between with everything that
//! follows the anchor: the coded pictures joined are the stream, and [`shown_packets`]
//! splits a pair. A picture between that is not coded leaves the anchor to be
//! shown in its own packet.
//!
//! # State that crosses pictures
//!
//! A VP9 decoder predicts from more than reference pictures: the adapted
//! probabilities of a frame context, the last decoded frame's vectors
//! (`UsePrevFrameMvs`, §7.2.6), and the segment map and features. None follows the
//! reference slots, so a picture later mini-GOPs do not predict from
//! ([`DecoderState::is_apart`]) must leave none of it, or losing or dropping it would break
//! pictures that never name it:
//!
//! - it saves no context (`refresh_frame_context` 0);
//! - it is hidden, and shown by a header of its own: a frame after a
//!   hidden one reads no previous vectors, and `show_existing_frame` changes no
//!   state (§7.2.6, §8.1, §8.10). A picture between is stored in a slot of its own for that;
//! - every segmented frame of the stream sends its features and codes its ids explicitly.

use nc_encoder::FrameReferences;

use crate::superframe::{show_existing_frame, write_superframe_index};

/// The slot a picture between two others is stored in until the next header
/// shows it. The engine's structure, second and long-term references use
/// the low slots.
pub(crate) const BETWEEN_SLOT: u8 = 7;

/// A coded anchor no packet shows yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HiddenAnchor {
    slot: u8,
    bytes: usize,
}

/// What the frames committed so far left in a decoder of a stream with a
/// frame of delay.
#[derive(Debug, Clone, Default)]
pub(crate) struct DecoderState {
    /// The last picture not apart: its temporal id, and whether it was shown at
    /// once.
    temporal_id: u8,
    shown: bool,
    /// A picture apart followed it.
    apart_since: bool,
    /// The last frame decoded was hidden.
    pub(crate) last_hidden: bool,
    anchor: Option<HiddenAnchor>,
}

impl DecoderState {
    /// Whether the picture is one that later mini-GOPs do not predict from, in a
    /// B pattern: the picture between two anchors, and the odd anchor of layered pairs.
    /// It must leave no state (module docs).
    pub(crate) fn is_apart(references: &FrameReferences) -> bool {
        references.pattern().reorders() && references.layer() > 0
    }

    /// Whether an inter picture must be error resilient (every context reset, no
    /// previous vectors): where the last frame may be missing at the receiver.
    ///
    /// - After a picture of a higher temporal layer, which a receiver may
    ///   drop: the contexts it adapted.
    /// - After pictures apart whose base was shown at once: with all of them lost
    ///   that base is the last frame, and its vectors would be read, and
    ///   after a key the contexts adapt at another rate (§8.4.3). Once in a run of
    ///   layered pairs: the bases in it are hidden.
    ///
    /// - Where it repairs a loss: the frames before it may be the lost ones.
    ///
    /// Never the picture between, which could not average then: the reset sets
    /// every `ref_frame_sign_bias` to 0 (`setup_past_independence`, §7.2). It
    /// needs none: the frame before it is the anchor it reads, hidden, which
    /// was coded after any reset due.
    pub(crate) fn needs_reset(&self, references: &FrameReferences) -> bool {
        !references.secondary_follows()
            && (references.is_recovery()
                || self.temporal_id > references.temporal_id()
                || (!Self::is_apart(references) && self.apart_since && self.shown))
    }

    /// A frame of `bytes` bytes was kept.
    pub(crate) fn commit(&mut self, references: &FrameReferences, key: bool, bytes: usize) {
        let shown_later = !key && references.shown_later();
        self.last_hidden = shown_later || references.secondary_follows();
        if !key && Self::is_apart(references) {
            self.apart_since = true;
        } else {
            self.temporal_id = if key { 0 } else { references.temporal_id() };
            self.shown = !shown_later;
            self.apart_since = false;
        }
        self.anchor = shown_later.then(|| HiddenAnchor {
            slot: references.refresh.0.trailing_zeros() as u8,
            bytes,
        });
    }

    /// Append to `frame`, the picture between coded into [`BETWEEN_SLOT`], what
    /// shows it with the waiting anchor in one superframe, and the packet that shows the anchor.
    pub(crate) fn finish_between(&self, frame: &mut Vec<u8>) {
        let anchor = self.anchor.expect("a picture between follows its anchor");
        let lengths = [anchor.bytes, frame.len(), 1];
        frame.push(show_existing_frame(BETWEEN_SLOT));
        write_superframe_index(frame, &lengths);
        frame.push(show_existing_frame(anchor.slot));
    }

    /// The picture between is not coded: what shows the waiting anchor in the
    /// packet that carries it.
    pub(crate) fn drop_between(&mut self) -> Vec<u8> {
        let anchor = self.anchor.take().expect("an anchor waits");
        let mut shown = vec![show_existing_frame(anchor.slot)];
        write_superframe_index(&mut shown, &[anchor.bytes, 1]);
        shown
    }
}

/// The packets of `pair`, a hidden anchor and what the encoder returned for the
/// picture between joined: the superframe that shows the picture between, then the
/// frame that shows the anchor; where the picture between was dropped, one
/// superframe, which shows the anchor.
pub fn shown_packets(pair: &[u8]) -> impl Iterator<Item = &[u8]> {
    // The index's closing marker (0b110.....) is no `show_existing_frame` header.
    let shows_anchor = pair
        .last()
        .is_some_and(|&last| last & !0b111 == show_existing_frame(0));
    let (superframe, anchor) = pair.split_at(pair.len() - usize::from(shows_anchor));
    [superframe, anchor]
        .into_iter()
        .filter(|packet| !packet.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::superframe::split_superframe;

    fn waiting(bytes: usize) -> DecoderState {
        DecoderState {
            anchor: Some(HiddenAnchor { slot: 1, bytes }),
            ..DecoderState::default()
        }
    }

    #[test]
    fn a_pair_is_a_superframe_and_a_shown_slot() {
        let anchor = vec![0x84; 300];
        let mut between = vec![0x85; 40];
        waiting(anchor.len()).finish_between(&mut between);
        let pair = [&anchor[..], &between].concat();
        let packets: Vec<&[u8]> = shown_packets(&pair).collect();
        assert_eq!(packets.len(), 2);
        let frames = split_superframe(packets[0]).unwrap();
        assert_eq!(frames, [&anchor[..], &[0x85; 40], &[0b1000_1111]]);
        assert_eq!(packets[1], [0b1000_1001]);
    }

    #[test]
    fn a_dropped_picture_leaves_one_packet_that_shows_the_anchor() {
        let anchor = [0x84; 20];
        let pair = [&anchor[..], &waiting(anchor.len()).drop_between()].concat();
        let packets: Vec<&[u8]> = shown_packets(&pair).collect();
        assert_eq!(packets, [&pair[..]]);
        let frames = split_superframe(packets[0]).unwrap();
        assert_eq!(frames, [&anchor[..], &[0b1000_1001]]);
    }
}
