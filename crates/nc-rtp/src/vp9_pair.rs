//! Two VP9 frames in one layer frame on the wire: with a frame of delay each spatial
//! layer of a unit holds a hidden frame and the one shown before it (or the one-byte
//! frame that shows it).
//!
//! Chrome plays only this packing (docs/handoff/rtp.md "B frames"), and its decoder
//! finds the second frame by decoding the first, so a layer frame carries no superframe
//! index (VP9 Annex B) and no other sign of where the second one starts. A receiver
//! that packs the layers of a unit as a superframe needs to know. So the sender starts
//! the second frame in a packet of its own, and lets no other packet of the layer frame
//! begin with bytes that look like one; the receiver splits there.

use std::ops::Range;

/// First byte of a profile 0 frame (VP9 §6.2) `frame_marker(2) profile(2)
/// show_existing_frame(1) frame_type(1) show_frame(1) error_resilient_mode(1)`, without
/// the type and error resilience: a hidden frame.
const HIDDEN: u8 = 0b1000_0000;
const HIDDEN_MASK: u8 = 0b1111_1010;
/// An inter frame shown, not error resilient. Then `reset_frame_context(2)`, 0, and
/// `refresh_frame_flags(8)`: no slot, as no later picture predicts from the frame, or
/// the one from which the layer above reads it.
const SHOWN_INTER: u8 = 0b1000_0110;
/// `show_existing_frame` 1, then `frame_to_show_map_idx(3)`: a whole frame.
const SHOW_EXISTING: u8 = 0b1000_1000;
const SHOW_EXISTING_MASK: u8 = 0b1111_1000;
/// Superframe index marker (VP9 §B.2): `0b110 frame_sizes_bytes_minus_1(2)
/// frames_in_superframe_minus_1(3)`.
const INDEX_MARKER: u8 = 0b1100_0000;
const INDEX_MARKER_MASK: u8 = 0b1110_0000;

/// Whether a packet's bytes `chunk`, after the first packet of a layer frame, begin a
/// second frame.
fn begins_second(chunk: &[u8]) -> bool {
    match *chunk {
        [byte] => byte & SHOW_EXISTING_MASK == SHOW_EXISTING,
        [SHOWN_INTER, flags, next, ..] => {
            let refreshed = (flags << 2) | (next >> 6);
            flags >> 6 == 0 && refreshed.count_ones() <= 1
        }
        _ => false,
    }
}

/// Whether the first frame of `data` is hidden.
fn is_hidden(data: &[u8]) -> bool {
    data.first()
        .is_some_and(|byte| byte & HIDDEN_MASK == HIDDEN)
}

/// The sizes a superframe index at the end of `data` gives, and the index's own.
fn superframe_index(data: &[u8]) -> Option<(Vec<usize>, usize)> {
    let marker = *data
        .last()
        .filter(|&&byte| byte & INDEX_MARKER_MASK == INDEX_MARKER)?;
    let frames = usize::from(marker & 7) + 1;
    let bytes = usize::from((marker >> 3) & 3) + 1;
    let length = 2 + frames * bytes;
    let start = data.len().checked_sub(length)?;
    if data[start] != marker {
        return None;
    }
    let little_endian = |size: &[u8]| {
        let place = size.iter().rev();
        place.fold(0, |value, &byte| (value << 8) | usize::from(byte))
    };
    let sizes = data[start + 1..data.len() - 1].chunks(bytes);
    let sizes: Vec<usize> = sizes.map(little_endian).collect();
    (sizes.iter().sum::<usize>() == start).then_some((sizes, length))
}

/// Where a second frame starts in the layer frame at `range` of `unit`, from its start.
pub(crate) fn second_frame(unit: &[u8], range: &Range<usize>) -> Option<usize> {
    let (sizes, _) = superframe_index(unit)?;
    // The last frame ends where the index starts, which is no frame.
    let (_, earlier) = sizes.split_last()?;
    let mut start = 0;
    let mut starts = earlier.iter().map(|size| {
        start += size;
        start
    });
    let second = starts.find(|start| *start > range.start && *start < range.end)?;
    Some(second - range.start)
}

/// The lengths of the packets' parts of `data`, at most `capacity` each, a second frame
/// starting at `second`: about equal for each frame. No part but the second frame's
/// first begins like one after a hidden frame, also where there is no second.
pub(crate) fn chunk_lengths(data: &[u8], second: Option<usize>, capacity: usize) -> Vec<usize> {
    let splits = is_hidden(data) && superframe_index(data).is_none();
    let (first, rest) = data.split_at(second.unwrap_or(data.len()));
    let mut lengths = Vec::new();
    for frame in [first, rest].into_iter().filter(|f| !f.is_empty()) {
        let size = frame.len().div_ceil(frame.len().div_ceil(capacity));
        let mut at = 0;
        while at < frame.len() {
            let mut next = (at + size).min(frame.len());
            // A byte earlier it looks like none: its first byte cannot also be its
            // second, and one byte more is no whole frame.
            let after = &frame[next..(next + size).min(frame.len())];
            if splits && begins_second(after) && next > at + 1 {
                next -= 1;
            }
            debug_assert!(
                at > 0 || lengths.is_empty() || (splits && begins_second(&frame[..next])),
                "the receiver will not find the second frame, at {second:?}"
            );
            lengths.push(next - at);
            at = next;
        }
    }
    lengths
}

/// The frames of a layer frame whose packets carried `parts`: two where the first is
/// hidden, no superframe index tells and a later packet begins the second.
pub(crate) fn split(parts: &[&[u8]]) -> Vec<Vec<u8>> {
    let whole = parts.concat();
    let second = (1..parts.len()).find(|&part| begins_second(parts[part]));
    match second {
        Some(second) if is_hidden(&whole) && superframe_index(&whole).is_none() => {
            vec![parts[..second].concat(), parts[second..].concat()]
        }
        _ => vec![whole],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HIDDEN_FRAME: u8 = 0b1000_0101;

    fn sent(data: &[u8], second: Option<usize>, capacity: usize) -> Vec<&[u8]> {
        let mut rest = data;
        let lengths = chunk_lengths(data, second, capacity);
        let parts = lengths.into_iter().map(|length| {
            let (part, after) = rest.split_at(length);
            rest = after;
            part
        });
        let parts: Vec<&[u8]> = parts.collect();
        assert!(parts.iter().all(|p| (1..=capacity).contains(&p.len())));
        assert_eq!(parts.concat(), data);
        parts
    }

    /// Whatever the lengths, and with payloads made of nothing but what a second frame
    /// may begin with, the receiver finds where it does.
    #[test]
    fn the_second_frame_is_found_among_bytes_that_look_like_one() {
        let scratch = 1 << 4 >> 2;
        for pattern in [
            &[SHOWN_INTER, 0, 0][..],
            &[SHOWN_INTER, scratch, 0],
            &[SHOW_EXISTING | 3],
            &[7],
        ] {
            for shift in 0..3 {
                for (first, second) in (1..60).flat_map(|a| [(a, 1), (a, 4), (a, 5), (a, 31)]) {
                    let fill = pattern.iter().copied().cycle().skip(shift);
                    let mut hidden = vec![HIDDEN_FRAME];
                    hidden.extend(fill.clone().take(first - 1));
                    let mut shown = vec![SHOW_EXISTING | 2];
                    if second > 1 {
                        shown = vec![SHOWN_INTER, if shift == 0 { 0 } else { scratch }, 0];
                        shown.extend(fill.take(second - 3));
                    }
                    let data = [&hidden[..], &shown].concat();
                    for capacity in 4..12 {
                        let parts = sent(&data, Some(first), capacity);
                        assert_eq!(split(&parts), [hidden.clone(), shown.clone()]);
                        let alone = sent(&hidden, None, capacity);
                        assert_eq!(split(&alone), [&hidden[..]]);
                    }
                }
            }
        }
    }

    #[test]
    fn frames_without_a_hidden_one_or_with_an_index_stay_whole() {
        let shown = [&[SHOWN_INTER, 3][..], &[SHOWN_INTER, 0, 0]];
        assert_eq!(split(&shown), [shown.concat()]);
        let indexed = [
            &[HIDDEN_FRAME, 9][..],
            &[SHOWN_INTER, 0, 0, 0b1100_0001, 2, 3, 0b1100_0001],
        ];
        assert_eq!(split(&indexed), [indexed.concat()]);
    }

    #[test]
    fn an_index_says_where_a_layer_holds_two_frames() {
        let mut unit = vec![7; 2 + 3 + 4 + 5];
        unit.extend([0b1100_0011, 2, 3, 4, 5, 0b1100_0011]);
        assert_eq!(second_frame(&unit, &(0..5)), Some(2));
        assert_eq!(second_frame(&unit, &(5..14)), Some(4));
        assert_eq!(second_frame(&unit, &(0..2)), None);
        assert_eq!(second_frame(&unit[..14], &(0..5)), None);
        // A layer alone, its range up to the end of the unit: the index is no frame.
        let layer = [7, 7, 7, 0b1100_0000, 3, 0b1100_0000];
        assert_eq!(second_frame(&layer, &(0..layer.len())), None);
    }
}
