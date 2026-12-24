//! Pictures shown in another order than they are coded
//! (`structure.delay_frames`): order hints, hidden pictures and the
//! temporal units that show them.
//!
//! ```text
//! coded     anchor (display n + 1)   between (display n)   -
//! syntax    show_frame 0,            show_frame 1          show_existing_frame 1
//!           showable_frame 1
//! unit      |------------- shows n -------------|          |- shows n + 1 -|
//! ```
//!
//! A temporal unit shows exactly one picture (AV1 §7.5), so the hidden anchor
//! shares the unit of the picture between, and a frame header alone shows the
//! anchor in the next one. The backend returns the anchor's bytes without
//! what follows them, and the picture between with the header that shows the
//! anchor behind it: the coded pictures joined are the stream, and
//! [`temporal_units`] splits them for a container. Where the picture between is
//! dropped, that header ends the anchor's own unit, which then shows the anchor: a unit
//! that shows nothing is not allowed.
//!
//! Order hints (§5.5.1 `enable_order_hint`) say which references follow the
//! picture. They set `RefFrameSignBias` (§5.9.2), by which the vector list
//! mirrors a neighbour's vector into the other direction (`mvref.rs`), and the two
//! references of skip mode (§5.9.22), which costs a block one symbol. The
//! encoder names the following anchor `LAST2_FRAME`, as every other second
//! reference: the pair is then the unidirectional compound it already codes,
//! and skip mode, which takes the nearest reference on either side, lands on the
//! same two names. Streams without delay signal no order hints, and
//! their headers are what they were.

use nc_common::BitWriter;
use nc_encoder::{MAX_REFERENCE_SLOTS, SlotMask};

use crate::obu::{FrameId, ObuType, write_obu, write_obu_layer};

/// `OrderHintBits`: hints order pictures up to 127 apart, the most the syntax
/// allows; a second reference may be long held.
pub const ORDER_HINT_BITS: u32 = 8;
/// Bits of `frame_to_show_map_idx` (§5.9.2).
const SLOT_BITS: u32 = 3;
/// Position of `obu_type` in the OBU header byte (§5.3.2).
const OBU_TYPE_SHIFT: u8 = 3;
const OBU_TYPE_MASK: u8 = 0b1111;

/// `get_relative_dist()` (§5.9.3): how far the picture of order hint `a` is
/// shown after that of `b`, in a stream of `bits` (`OrderHintBits`); 0 in one
/// without order hints.
pub(crate) fn relative_distance(bits: u32, a: u32, b: u32) -> i32 {
    let Some(sign) = bits.checked_sub(1).map(|shift| 1 << shift) else {
        return 0;
    };
    let diff = a as i32 - b as i32;
    (diff & (sign - 1)) - (diff & sign)
}

/// The order syntax of one frame header (§5.9.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameOrder {
    /// `order_hint`.
    pub hint: u32,
    /// `show_frame` 0 and `showable_frame` 1: a later unit shows the picture.
    pub shown_later: bool,
    /// `use_ref_frame_mvs`.
    pub motion_field: bool,
    /// `skip_mode_present`, where skip mode is allowed (§5.9.22).
    pub skip_mode: Option<bool>,
}

/// The order hints of the picture being coded and of each slot
/// (`RefOrderHint`).
#[derive(Debug, Clone, Default)]
pub struct OrderHints {
    current: u32,
    /// The picture's `skip_mode_present`, where skip mode is allowed.
    pub skip_mode: Option<bool>,
    slots: [u32; MAX_REFERENCE_SLOTS],
}

impl OrderHints {
    /// The picture coded next is shown `index`-th.
    pub fn start_frame(&mut self, index: u64) {
        self.skip_mode = None;
        self.current = (index % (1 << ORDER_HINT_BITS)) as u32;
    }

    /// The picture's `order_hint`.
    #[must_use]
    pub fn current(&self) -> u32 {
        self.current
    }

    /// `RefFrameSignBias` of a reference to `slot` (§5.9.2): its picture is
    /// shown after this one.
    #[must_use]
    pub fn follows(&self, slot: usize) -> bool {
        relative_distance(ORDER_HINT_BITS, self.slots[slot], self.current) > 0
    }

    /// `SkipModeFrame[]` (§5.9.22) as `ref_frame_idx` positions, for a picture
    /// whose references name `slots`: the nearest reference on either side,
    /// or the two nearest before it; `None` where there are no such two and skip
    /// mode is not allowed.
    #[must_use]
    pub fn skip_mode_references(&self, slots: &[usize]) -> Option<(usize, usize)> {
        // The first of equally near references counts, as in the spec's scan.
        let nearest = |before: bool, limit: u32| {
            slots
                .iter()
                .enumerate()
                .filter_map(|(i, &slot)| {
                    let distance = relative_distance(ORDER_HINT_BITS, self.slots[slot], limit);
                    let side = if before { distance < 0 } else { distance > 0 };
                    side.then_some((distance.unsigned_abs(), i))
                })
                .min()
                .map(|(_, i)| i)
        };
        let forward = nearest(true, self.current)?;
        let other =
            nearest(false, self.current).or_else(|| nearest(true, self.slots[slots[forward]]))?;
        Some((forward.min(other), forward.max(other)))
    }

    /// The picture was committed: the slots in `refresh` now hold it.
    pub fn commit(&mut self, refresh: SlotMask) {
        for (slot, hint) in self.slots.iter_mut().enumerate() {
            if refresh.contains(slot) {
                *hint = self.current;
            }
        }
    }
}

/// Append the temporal unit that shows the picture held in `slot`
/// ([`write_show_header`]).
pub fn write_shown_slot(
    out: &mut Vec<u8>,
    slot: usize,
    layer: Option<(u8, u8)>,
    id: Option<FrameId>,
) {
    write_obu(out, ObuType::TemporalDelimiter, None, &[]);
    write_show_header(out, slot, layer, id);
}

/// Append the frame header that shows the picture held in `slot`:
/// `show_existing_frame` 1 (§5.9.2), with its `(temporal_id, spatial_id)` where the
/// stream signals layers and its `display_frame_id` where it numbers frames. Showing a
/// picture other than a key frame refreshes no slot (§7.21), and its film grain is
/// what it was coded with (`load_grain_params`).
pub fn write_show_header(
    out: &mut Vec<u8>,
    slot: usize,
    layer: Option<(u8, u8)>,
    id: Option<FrameId>,
) {
    let mut header = BitWriter::new();
    header.put_bit(true); // show_existing_frame
    header.put_bits(slot as u32, SLOT_BITS); // frame_to_show_map_idx
    if let Some(id) = id {
        header.put_bits(id.secondary_id(), id.lengths.id_bits()); // display_frame_id
    }
    header.trailing_bits();
    write_obu_layer(out, ObuType::FrameHeader, layer, &header.into_bytes());
}

/// The temporal units of `stream`, OBUs this encoder wrote (each with its
/// size), in order: each starts at its temporal delimiter (§7.5).
pub fn temporal_units(stream: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = stream;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let mut end = obu_bytes(rest);
        while end < rest.len() && !starts_unit(&rest[end..]) {
            end += obu_bytes(&rest[end..]);
        }
        let (unit, after) = rest.split_at(end.min(rest.len()));
        rest = after;
        Some(unit)
    })
}

/// Whether the OBU at the start of `obus` is a temporal delimiter.
fn starts_unit(obus: &[u8]) -> bool {
    (obus[0] >> OBU_TYPE_SHIFT) & OBU_TYPE_MASK == ObuType::TemporalDelimiter as u8
}

/// Bytes of the OBU at the start of `obus`: header, extension, `obu_size`
/// (leb128) and payload (§5.3.1); all of a malformed one.
fn obu_bytes(obus: &[u8]) -> usize {
    let header = 1 + usize::from(obus[0] & crate::obu::OBU_EXTENSION_FLAG != 0);
    let mut size = 0usize;
    for (i, &byte) in obus.iter().skip(header).take(size_of::<u32>()).enumerate() {
        size |= usize::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            return (header + i + 1 + size).min(obus.len());
        }
    }
    obus.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hints of a stream whose slots hold the pictures `held`, coding
    /// `current`.
    fn hints(held: &[u64], current: u64) -> OrderHints {
        let mut hints = OrderHints::default();
        for (slot, &index) in held.iter().enumerate() {
            hints.start_frame(index);
            hints.commit(SlotMask::only(slot));
        }
        hints.start_frame(current);
        hints
    }

    #[test]
    fn a_following_reference_is_known_across_the_hint_wrap() {
        for base in [0, 254, 255, 256, 1000] {
            let hints = hints(&[base, base + 2], base + 1);
            assert!(!hints.follows(0) && hints.follows(1), "{base}");
        }
    }

    #[test]
    fn skip_mode_takes_the_nearest_reference_on_each_side_or_two_before() {
        // Slots: 0 and 1 the anchors, 2 an older picture.
        let between = hints(&[8, 10, 4], 9);
        assert_eq!(
            between.skip_mode_references(&[0, 1, 1, 1, 1, 1, 2]),
            Some((0, 1))
        );
        let anchor = hints(&[8, 10, 4], 12);
        assert_eq!(anchor.skip_mode_references(&[1, 2, 2]), Some((0, 1)));
        assert_eq!(anchor.skip_mode_references(&[1, 1, 1]), None);
    }

    #[test]
    fn a_dropped_picture_leaves_the_anchors_unit_whole() {
        let mut stream = Vec::new();
        write_obu(&mut stream, ObuType::TemporalDelimiter, None, &[]);
        write_obu(&mut stream, ObuType::Frame, None, &[1; 300]);
        write_show_header(&mut stream, 1, None, None);
        let units: Vec<&[u8]> = temporal_units(&stream).collect();
        assert_eq!(units, [&stream[..]]);
    }

    #[test]
    fn units_split_at_their_delimiters() {
        let mut stream = Vec::new();
        write_obu(&mut stream, ObuType::TemporalDelimiter, None, &[]);
        write_obu(&mut stream, ObuType::Frame, None, &[1; 300]);
        write_obu(&mut stream, ObuType::Frame, Some(1), &[2; 5]);
        let first = stream.len();
        write_shown_slot(&mut stream, 1, None, None);
        let units: Vec<usize> = temporal_units(&stream).map(<[u8]>::len).collect();
        assert_eq!(units, [first, stream.len() - first]);
        // show_existing_frame, slot 1, then the trailing one bit.
        assert_eq!(stream.last(), Some(&0b1001_1000));
        assert_eq!(temporal_units(&[]).count(), 0);
    }
}
