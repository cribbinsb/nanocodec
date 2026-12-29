//! Which packets of a stored stream a clip of it needs, without coding anything again.
//!
//! A clip begins with a key, as every decoder needs, and its first picture is seldom one.
//! What stands before that picture is only decoded: [`Clip::start`] is for
//! [`Movie::start`](crate::Movie::start), which hides it. In a stream with anchors
//! (`ltr.anchor_interval` of nanocodec's encoder: pictures that read the last key alone, and
//! nothing after them anything between) what lies between the key and the last anchor is left
//! out.

use std::iter;
use std::ops::Range;

/// What decoding needs before a packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketKind {
    /// Nothing: a key.
    Key,
    /// The last key alone, and nothing after it needs what lies between
    /// (`nc_encoder::FrameMetadata::anchor`). The stream does not say so: keep the mark.
    Anchor,
    /// The last anchor (or key, where none came after it) and that one's key, alone; nothing
    /// after it needs what lies between (`nc_encoder::FrameMetadata::small_anchor`). A store
    /// that does not keep this mark may call it [`Self::Other`]: its clips are right, and
    /// longer to decode.
    SmallAnchor,
    /// The packets before it, from the last anchor of either kind or key on.
    Other,
}

/// What a store keeps of each packet, to cut clips by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketEntry {
    /// When its picture is shown.
    pub pts: i64,
    /// Where decoding can begin.
    pub kind: PacketKind,
}

/// The packets of a clip, and when it is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clip {
    key: usize,
    /// The anchor a small one that the clip goes on from reads.
    anchor: Option<usize>,
    rest: Range<usize>,
    /// When the first picture to show is shown; those before it are only decoded.
    pub start: i64,
    /// When the picture after the clip's last is shown, for the writers' `finish`; `None`
    /// where the index ends with the clip.
    pub end: Option<i64>,
}

impl Clip {
    /// The clip that shows a stream from time `from` up to `to`, given its packets (or those
    /// from the last key before `from` on) in decoding order. It begins with the picture on
    /// show at `from`, and holds that one alone where `to` is not later.
    ///
    /// `None` where the packets do not reach back to that picture's key.
    ///
    /// In a stream with a frame of delay the clip can end one picture after `to`, where the
    /// last one before it is predicted from that one. A VP9 picture that is only shown again
    /// (a packet of a few bytes) is left out by `FFmpeg` where the clip begins with it.
    ///
    /// ```
    /// use nc_mux::{Clip, PacketEntry, PacketKind};
    ///
    /// // A picture every 200 ms, one key, an anchor every second.
    /// let index: Vec<PacketEntry> = (0..60)
    ///     .map(|n| PacketEntry {
    ///         pts: n * 200,
    ///         kind: match n {
    ///             0 => PacketKind::Key,
    ///             n if n % 5 == 0 => PacketKind::Anchor,
    ///             _ => PacketKind::Other,
    ///         },
    ///     })
    ///     .collect();
    /// let clip = Clip::cut(&index, 9_400, 10_000).unwrap();
    /// assert_eq!(clip.packets().collect::<Vec<_>>(), [0, 45, 46, 47, 48, 49]);
    /// assert_eq!((clip.start, clip.end), (9_400, Some(10_000)));
    /// ```
    #[must_use]
    pub fn cut(index: &[PacketEntry], from: i64, to: i64) -> Option<Self> {
        let (first, start) = (index.iter().enumerate())
            .filter(|(_, entry)| entry.pts <= from)
            .max_by_key(|(_, entry)| entry.pts)
            .map(|(at, entry)| (at, entry.pts))?;
        let last = |kind| {
            (index[..=first].iter()).rposition(|entry| entry.kind == kind && entry.pts <= start)
        };
        let key = last(PacketKind::Key)?;
        let anchor = last(PacketKind::Anchor).filter(|&anchor| anchor > key);
        let small = last(PacketKind::SmallAnchor).filter(|&small| small > anchor.unwrap_or(key));
        let resumes = small.or(anchor).unwrap_or(key + 1);
        let after = (index.iter())
            .rposition(|entry| entry.pts < to)
            .map_or(first, |at| at.max(first))
            + 1;
        let shown_last = index[first..after].iter().map(|entry| entry.pts).max()?;
        let end = (index[after..].iter())
            .map(|entry| entry.pts)
            .filter(|&pts| pts > shown_last)
            .min();
        Some(Self {
            key,
            anchor: anchor.filter(|_| small.is_some()),
            rest: resumes..after,
            start,
            end,
        })
    }

    /// The clip's packets, as places in the index, in decoding order.
    pub fn packets(&self) -> impl Iterator<Item = usize> + use<> {
        iter::once(self.key)
            .chain(self.anchor)
            .chain(self.rest.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Packets of `kinds` (`K`, `A`, `S` a small one, others) shown at `times`.
    fn index(kinds: &str, times: &[i64]) -> Vec<PacketEntry> {
        assert_eq!(kinds.len(), times.len());
        (kinds.chars().zip(times))
            .map(|(kind, &pts)| PacketEntry {
                pts,
                kind: match kind {
                    'K' => PacketKind::Key,
                    'A' => PacketKind::Anchor,
                    'S' => PacketKind::SmallAnchor,
                    _ => PacketKind::Other,
                },
            })
            .collect()
    }

    fn cut(index: &[PacketEntry], from: i64, to: i64) -> (Vec<usize>, i64, Option<i64>) {
        let clip = Clip::cut(index, from, to).unwrap();
        (clip.packets().collect(), clip.start, clip.end)
    }

    #[test]
    fn a_clip_is_a_key_an_anchor_and_what_follows() {
        let stored = index("K.A.A.K.", &[0, 10, 20, 30, 40, 50, 60, 70]);
        assert_eq!(cut(&stored, 30, 50), (vec![0, 2, 3, 4], 30, Some(50)));
        // From the anchor itself, from the key itself, before any anchor, over a key.
        assert_eq!(cut(&stored, 40, 50), (vec![0, 4], 40, Some(50)));
        assert_eq!(cut(&stored, 60, 99), (vec![6, 7], 60, None));
        assert_eq!(cut(&stored, 10, 20), (vec![0, 1], 10, Some(20)));
        assert_eq!(cut(&stored, 50, 70), (vec![0, 4, 5, 6], 50, Some(70)));
    }

    #[test]
    fn a_small_anchor_brings_the_anchor_it_reads() {
        let times: Vec<i64> = (0..11).collect();
        let stored = index("K.S.A.S.K.S", &times);
        assert_eq!(cut(&stored, 7, 8), (vec![0, 4, 6, 7], 7, Some(8)));
        assert_eq!(cut(&stored, 5, 6), (vec![0, 4, 5], 5, Some(6)));
        // No anchor since the key: the small one reads the key.
        assert_eq!(cut(&stored, 3, 4), (vec![0, 2, 3], 3, Some(4)));
        assert_eq!(cut(&stored, 10, 11), (vec![8, 10], 10, None));
    }

    #[test]
    fn a_moment_is_the_picture_on_show() {
        let stored = index("K.A.", &[0, 10, 20, 30]);
        assert_eq!(cut(&stored, 25, 25), (vec![0, 2], 20, Some(30)));
        assert_eq!(cut(&stored, 99, 0), (vec![0, 2, 3], 30, None));
    }

    #[test]
    fn a_picture_shown_before_its_reference_brings_it() {
        // 2 and 4 are predicted from 3 and 5, which are coded first.
        let stored = index("K.....", &[0, 1, 3, 2, 5, 4]);
        assert_eq!(cut(&stored, 2, 3), (vec![0, 1, 2, 3], 2, Some(4)));
        assert_eq!(cut(&stored, 3, 4), (vec![0, 1, 2, 3], 3, Some(4)));
        assert_eq!(cut(&stored, 1, 5), (vec![0, 1, 2, 3, 4, 5], 1, None));
    }

    #[test]
    fn without_the_key_there_is_no_clip() {
        assert_eq!(Clip::cut(&[], 0, 10), None);
        assert_eq!(Clip::cut(&index("K.", &[10, 20]), 5, 20), None);
        assert_eq!(Clip::cut(&index(".AK", &[10, 20, 30]), 20, 30), None);
    }
}
