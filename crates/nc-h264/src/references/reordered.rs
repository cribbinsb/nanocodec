//! The decoded picture buffer of a stream with a frame of delay
//! (`structure.delay_frames`), as the decoder holds it: picture order counts,
//! the lists of P and B slices, and marking.
//!
//! - **Order counts** (§8.2.1.1) say only which picture is shown first. A
//!   picture shown after the one coded next counts [`ANCHOR_STEP`] past the
//!   last one shown, and the one between them [`BETWEEN_BACK`] less than it:
//!   held or dropped inputs leave no gap that could overrun the coded bits. No
//!   prediction reads the distances (no temporal direct or implicit weights).
//! - **Lists.** One entry each. The initial lists (§8.2.4.2.1, §8.2.4.2.3) are
//!   built as the decoder builds them, and a modification is sent where they
//!   do not start with the wanted picture.
//! - **Marking.** The sliding window (§8.2.5.3) as long as it removes nothing
//!   a slot still needs. The long-term picture can also be the base picture
//!   that the picture between reads after the next one is marked, and a slot no
//!   pattern refreshes any more can hold a newer picture than one still
//!   needed. So a base picture that finds a long-term picture nothing needs,
//!   a mark, and any picture whose window would remove a needed one release
//!   exactly what no slot needs (§8.2.5.4). This reads only which slots are
//!   needed next, so it holds across any change of pattern.
//! - **Losses.** A key empties the buffer. A recovery picture, which reads the
//!   long-term one, may follow lost pictures: a decoder holds "non-existing" frames
//!   in their place (§8.2.5.2) and has not done their marking. So it forgets every
//!   short-term picture (nothing reads one again, and the decoder's window, which
//!   the pictures of the model never fill, removes them as the oldest), and from it
//!   to the next key every list is placed by commands, as the decoder's initial
//!   lists may start with a picture the model does not have.

use std::ops::Range;

use nc_encoder::{FramePlan, FrameReferences, FrameType, MAX_REFERENCE_SLOTS};

use super::{
    ANCHOR_LONG_TERM_FRAME_IDX, IDR_LONG_TERM_FRAME_IDX, LONG_TERM_EXTRA_FRAMES, ListModification,
    MARK_LONG_TERM_FRAME_IDX, Marking, NAL_REF_IDC_BASE, NAL_REF_IDC_NONE, PictureReferences,
    Release, nal_ref_idc,
};
use crate::params::MAX_FRAME_NUM;

/// Order count from one picture to the next in display order. Both fields of a
/// frame have the same count here, so one is enough (§8.2.1), and it tells a
/// decoder at once that no picture is missing between two: at the customary two, 0
/// then 2 could be a pair's anchor, and the player would wait
/// (`nc_common::DisplayTurn`).
const FRAME_STEP: u32 = 1;
/// Order count from the last shown picture to one that leaves room for the
/// picture between them.
const ANCHOR_STEP: u32 = 2 * FRAME_STEP;
/// How much less than its following picture a picture between counts.
const BETWEEN_BACK: u32 = FRAME_STEP;

/// A picture marked as used for reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Held {
    /// Reference pictures coded from the last key to this one: `frame_num`
    /// before its wrap, so differences are those of picture numbers.
    number: u32,
    order_count: u32,
    /// `LongTermFrameIdx` of a long-term picture.
    long_term: Option<u32>,
}

/// The model of the buffer (module notes).
#[derive(Debug, Clone)]
pub struct ReorderedReferences {
    /// The slots of the long-term pictures: the engine's long-term slot and, with small
    /// anchors, the last anchor's after it, which must outlive the gap in `frame_num` a
    /// reader leaves who goes on at a small one.
    long_term_slots: Range<usize>,
    /// Slices carry order counts: pictures may be coded before the one shown before them.
    counts_order: bool,
    /// `max_num_ref_frames`.
    max_frames: usize,
    /// The pictures held, in coding order.
    held: Vec<Held>,
    /// [`Held::number`] of the picture in each engine slot.
    slots: [u32; MAX_REFERENCE_SLOTS],
    /// [`Held::number`] of the last reference picture.
    last: u32,
    /// The highest order count so far.
    last_order_count: u32,
    /// A loss was repaired since the last key: the decoder may hold pictures
    /// this model does not.
    after_loss: bool,
}

impl ReorderedReferences {
    /// An empty buffer for a structure of `structure_slots` slots, and
    /// long-term pictures in `long_term_slots` beside them.
    #[must_use]
    pub fn new(long_term_slots: Range<usize>, structure_slots: usize, counts_order: bool) -> Self {
        let extra = if long_term_slots.is_empty() {
            0
        } else {
            LONG_TERM_EXTRA_FRAMES
        };
        let max_frames = structure_slots + extra;
        Self {
            long_term_slots,
            counts_order,
            max_frames,
            held: Vec::with_capacity(max_frames),
            slots: [0; MAX_REFERENCE_SLOTS],
            last: 0,
            last_order_count: 0,
            after_loss: false,
        }
    }

    /// The references of the picture `plan` describes; advances the state.
    pub fn next(&mut self, plan: &FramePlan) -> PictureReferences {
        if plan.frame_type == FrameType::Key {
            return self.key();
        }
        let refs = &plan.references;
        if (self.long_term_slots.clone()).contains(&refs.reference.slot) {
            self.after_loss = true;
            // A mark releases by command, not by the window, so of the short-term pictures
            // a decoder still has it must name one to make room; the last is there for
            // every reader (one who left it out has a frame in the gap's place).
            let marks = (self.long_term_slots.clone()).any(|slot| refs.refresh.contains(slot));
            let last = self.last;
            self.held
                .retain(|held| held.long_term.is_some() || (marks && held.number == last));
        }
        let order_count = self.count_order(refs);
        let number = self.last + 1;
        let first = self.slots[refs.reference.slot];
        let second = refs.secondary.map(|link| self.slots[link.slot]);
        let nal_ref_idc = nal_ref_idc(refs);
        let mut coded = PictureReferences {
            nal_ref_idc,
            frame_num: number % MAX_FRAME_NUM,
            list_modification: None,
            active_references: 1,
            second_modification: None,
            list1_modification: None,
            order_count: self.counts_order.then_some(order_count),
            following_is_short_term: false,
            marking: Marking::ShortTerm,
        };
        if refs.secondary_follows() {
            let following = second.expect("a picture between has two references");
            let [list0, list1] = self.b_lists(order_count);
            coded.list_modification = self.placed_first(&list0, first, number);
            coded.list1_modification = self.placed_first(&list1, following, number);
            coded.following_is_short_term = self.picture(following).long_term.is_none();
        } else {
            let list = self.p_list();
            if let Some(second) = second {
                coded.active_references = 2;
                if self.after_loss || !list.starts_with(&[first, second]) {
                    coded.list_modification = Some(self.command(first, number));
                    coded.second_modification = Some(self.command(second, number));
                    debug_assert!(
                        self.picture(second).long_term.is_some(),
                        "the second command does not count from the first one's picture"
                    );
                }
            } else {
                coded.list_modification = self.placed_first(&list, first, number);
            }
        }
        if nal_ref_idc != NAL_REF_IDC_NONE {
            coded.marking = self.mark(refs, nal_ref_idc == NAL_REF_IDC_BASE, order_count);
        }
        coded
    }

    fn key(&mut self) -> PictureReferences {
        let long_term = !self.long_term_slots.is_empty();
        self.held.clear();
        self.held.push(Held {
            number: 0,
            order_count: 0,
            long_term: long_term.then_some(IDR_LONG_TERM_FRAME_IDX),
        });
        self.slots = [0; MAX_REFERENCE_SLOTS];
        self.last = 0;
        self.last_order_count = 0;
        self.after_loss = false;
        PictureReferences {
            order_count: self.counts_order.then_some(0),
            ..PictureReferences::key(long_term)
        }
    }

    /// The picture's order count (module notes).
    fn count_order(&mut self, refs: &FrameReferences) -> u32 {
        if refs.secondary_follows() {
            return self.last_order_count - BETWEEN_BACK;
        }
        self.last_order_count += if refs.shown_later() {
            ANCHOR_STEP
        } else {
            FRAME_STEP
        };
        self.last_order_count
    }

    fn picture(&self, number: u32) -> &Held {
        self.held
            .iter()
            .find(|held| held.number == number)
            .expect("a picture predicts from one the buffer still holds")
    }

    /// The long-term pictures by ascending index: the end of every initial
    /// list.
    fn long_terms(&self) -> impl Iterator<Item = u32> {
        let mut pictures: Vec<_> = self
            .held
            .iter()
            .filter_map(|held| held.long_term.map(|idx| (idx, held.number)))
            .collect();
        pictures.sort_unstable();
        pictures.into_iter().map(|(_, number)| number)
    }

    fn short_terms(&self) -> impl DoubleEndedIterator<Item = &Held> {
        self.held.iter().filter(|held| held.long_term.is_none())
    }

    /// The initial list of a P slice (§8.2.4.2.1): short-term pictures from
    /// the last coded, then the long-term ones.
    fn p_list(&self) -> Vec<u32> {
        self.short_terms()
            .rev()
            .map(|held| held.number)
            .chain(self.long_terms())
            .collect()
    }

    /// The initial lists of a B slice at `order_count` (§8.2.4.2.3): in list
    /// 0 the pictures shown before it, nearest first, then those after it; in
    /// list 1 the other way round; then the long-term ones in both.
    fn b_lists(&self, order_count: u32) -> [Vec<u32>; 2] {
        let (mut before, mut after): (Vec<_>, Vec<_>) = self
            .short_terms()
            .map(|held| (held.order_count, held.number))
            .partition(|&(count, _)| count < order_count);
        before.sort_unstable_by(|a, b| b.cmp(a));
        after.sort_unstable();
        let list = |near: &[(u32, u32)], far: &[(u32, u32)]| -> Vec<u32> {
            near.iter()
                .chain(far)
                .map(|&(_, number)| number)
                .chain(self.long_terms())
                .collect()
        };
        let list0 = list(&before, &after);
        let mut list1 = list(&after, &before);
        if list1.len() > 1 && list1 == list0 {
            list1.swap(0, 1);
        }
        [list0, list1]
    }

    /// The command putting picture `wanted` first, where `list` (or a decoder's,
    /// after a loss) does not.
    fn placed_first(&self, list: &[u32], wanted: u32, current: u32) -> Option<ListModification> {
        (self.after_loss || list.first() != Some(&wanted)).then(|| self.command(wanted, current))
    }

    /// The first command of a modification from picture `current` that names
    /// `wanted` (§8.2.4.3.1, §8.2.4.3.2).
    fn command(&self, wanted: u32, current: u32) -> ListModification {
        match self.picture(wanted).long_term {
            Some(idx) => ListModification::LongTerm(idx),
            None => ListModification::Subtract(difference_minus1(current, wanted)),
        }
    }

    /// Mark the reference picture `refs` describes (module notes).
    fn mark(&mut self, refs: &FrameReferences, base: bool, order_count: u32) -> Marking {
        let number = self.last + 1;
        let needed: Vec<u32> = (0..MAX_REFERENCE_SLOTS)
            .filter(|&slot| {
                !refs.refresh.contains(slot)
                    && (refs.kept.contains(slot) || self.long_term_slots.contains(&slot))
            })
            .map(|slot| self.slots[slot])
            .collect();
        let needs = |held: &Held| needed.contains(&held.number);
        let marked = (self.long_term_slots.clone()).find(|&slot| refs.refresh.contains(slot));
        let marks = marked.is_some();
        let long_term = marked.map(|slot| self.mark_index(slot));
        // The window removes the oldest short-term picture of a full buffer.
        let full = self.held.len() == self.max_frames;
        let removed = self.short_terms().next().copied().filter(|_| full);
        let window_fits = if full {
            removed.is_some_and(|held| !needs(&held))
        } else {
            true
        };
        let stale_long_term = self
            .held
            .iter()
            .any(|held| held.long_term.is_some() && !needs(held));
        let slides = window_fits && !marks && !(base && stale_long_term);
        let release = if slides {
            self.held.retain(|&held| Some(held) != removed);
            None
        } else {
            let (keep, mut released): (Vec<_>, Vec<_>) =
                self.held.iter().partition(|held| needs(held));
            self.held = keep;
            // The picture that takes its index releases it (§8.2.5.4.6), and a reader who
            // left it out has none to release.
            released.retain(|held| held.long_term.is_none() || held.long_term != long_term);
            Some(Self::release(&released, number))
        };
        debug_assert!(self.held.len() < self.max_frames, "the buffer overflows");
        self.held.push(Held {
            number,
            order_count,
            long_term,
        });
        self.last = number;
        for (slot, held) in self.slots.iter_mut().enumerate() {
            if refs.refresh.contains(slot) {
                *held = number;
            }
        }
        match (release, long_term) {
            (None, _) => Marking::ShortTerm,
            (Some(release), None) => Marking::Release(release),
            (Some(release), Some(idx)) => Marking::LongTerm { release, idx },
        }
    }

    /// The operations releasing `pictures` from the picture `current`.
    fn release(pictures: &[Held], current: u32) -> Release {
        let mut release = Release::default();
        for held in pictures {
            match held.long_term {
                Some(idx) => release.long_term.push(idx),
                None => release
                    .short_term
                    .push(difference_minus1(current, held.number)),
            }
        }
        release
    }

    /// The index a mark in `slot` takes: an anchor kept for small ones always the same; the
    /// long-term reference the one no held picture has. Its mark is a base
    /// picture, which leaves one slot of the structure, so at most one
    /// earlier long-term picture is still held.
    fn mark_index(&self, slot: usize) -> u32 {
        if slot > self.long_term_slots.start {
            return ANCHOR_LONG_TERM_FRAME_IDX;
        }
        MARK_LONG_TERM_FRAME_IDX
            .into_iter()
            .find(|&idx| self.held.iter().all(|held| held.long_term != Some(idx)))
            .expect("one of two indices is free")
    }
}

/// `CurrPicNum - PicNum - 1` of the short-term picture `held` seen from
/// `current` (eq. 8-28).
fn difference_minus1(current: u32, held: u32) -> u32 {
    debug_assert!(current - held < MAX_FRAME_NUM, "frame_num wrapped");
    current - held - 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_common::SplitMix64;
    use nc_encoder::{ReferenceLink, SlotMask, TemporalPattern, TemporalStructure};

    const STRUCTURE_SLOTS: usize = 2;
    const LONG_TERM_SLOT: usize = STRUCTURE_SLOTS;
    /// Past several wraps of `frame_num`.
    const PICTURES: u64 = 4000;
    const KEY_ONE_IN: u64 = 400;
    const MARK_ONE_IN: u64 = 5;

    /// A reference picture as a receiver knows it: only what was signalled.
    #[derive(Debug, Clone, Copy)]
    struct Received {
        index: u64,
        frame_num: u32,
        order_count: u32,
        long_term: Option<u32>,
    }

    /// The decoding process for lists and marking (§8.2.4, §8.2.5), from the
    /// syntax alone.
    #[derive(Default)]
    struct Receiver {
        held: Vec<Received>,
        previous_frame_num: u32,
        max_frames: usize,
    }

    impl Receiver {
        /// `PicNum` of a short-term picture (eq. 8-27, 8-28).
        fn pic_num(picture: &Received, frame_num: u32) -> i64 {
            let wrap = i64::from(picture.frame_num > frame_num) * i64::from(MAX_FRAME_NUM);
            i64::from(picture.frame_num) - wrap
        }

        fn by_command(&self, command: ListModification, frame_num: u32) -> u64 {
            let found = self.held.iter().find(|held| match command {
                ListModification::LongTerm(idx) => held.long_term == Some(idx),
                ListModification::Subtract(difference) => {
                    held.long_term.is_none()
                        && Self::pic_num(held, frame_num)
                            == i64::from(frame_num) - i64::from(difference) - 1
                }
            });
            found.expect("a command names a held picture").index
        }

        /// The first pictures of the lists: list 0's first (and second, of a
        /// P slice), list 1's first.
        fn lists(&self, coded: &PictureReferences, b_slice: bool) -> (Vec<u64>, Vec<u64>) {
            let frame_num = coded.frame_num;
            let mut short: Vec<_> = self.held.iter().filter(|h| h.long_term.is_none()).collect();
            let mut long: Vec<_> = self.held.iter().filter(|h| h.long_term.is_some()).collect();
            long.sort_by_key(|held| held.long_term);
            let join = |short: &[&Received]| -> Vec<u64> {
                short.iter().chain(&long).map(|held| held.index).collect()
            };
            let (mut list0, mut list1);
            if b_slice {
                let now = i64::from(coded.order_count.unwrap());
                let distance = |held: &&Received| i64::from(held.order_count) - now;
                short.sort_by_key(|h| (distance(h) > 0, distance(h).abs()));
                list0 = join(&short);
                short.sort_by_key(|h| (distance(h) < 0, distance(h).abs()));
                list1 = join(&short);
                if list1.len() > 1 && list0 == list1 {
                    list1.swap(0, 1);
                }
            } else {
                short.sort_by_key(|h| -Self::pic_num(h, frame_num));
                list0 = join(&short);
                list1 = Vec::new();
            }
            let place = |list: &mut Vec<u64>, at: usize, command: Option<ListModification>| {
                if let Some(command) = command {
                    let index = self.by_command(command, frame_num);
                    let tail: Vec<u64> =
                        list[at..].iter().copied().filter(|&i| i != index).collect();
                    list.truncate(at);
                    list.push(index);
                    list.extend(tail);
                }
            };
            place(&mut list0, 0, coded.list_modification);
            place(&mut list0, 1, coded.second_modification);
            place(&mut list1, 0, coded.list1_modification);
            (list0, list1)
        }

        fn mark(&mut self, index: u64, key: bool, coded: &PictureReferences) {
            let frame_num = coded.frame_num;
            let mut long_term = None;
            if key {
                self.held.clear();
                long_term = matches!(coded.marking, Marking::LongTerm { .. }).then_some(0);
            } else if coded.nal_ref_idc != NAL_REF_IDC_NONE {
                match &coded.marking {
                    Marking::ShortTerm => {
                        if self.held.len() == self.max_frames {
                            let oldest = self
                                .held
                                .iter()
                                .filter(|h| h.long_term.is_none())
                                .min_by_key(|h| Self::pic_num(h, frame_num))
                                .expect("the window finds a short-term picture")
                                .index;
                            self.held.retain(|h| h.index != oldest);
                        }
                    }
                    Marking::Release(release) => self.release(release, frame_num),
                    Marking::LongTerm { release, idx } => {
                        self.release(release, frame_num);
                        assert!(self.held.iter().all(|h| h.long_term != Some(*idx)));
                        long_term = Some(*idx);
                    }
                }
            }
            if coded.nal_ref_idc != NAL_REF_IDC_NONE {
                self.previous_frame_num = frame_num;
                self.held.push(Received {
                    index,
                    frame_num,
                    order_count: coded.order_count.unwrap(),
                    long_term,
                });
            }
            assert!(self.held.len() <= self.max_frames);
        }

        fn release(&mut self, release: &Release, frame_num: u32) {
            let short = release
                .short_term
                .iter()
                .map(|&d| ListModification::Subtract(d));
            let long = release
                .long_term
                .iter()
                .map(|&i| ListModification::LongTerm(i));
            for command in short.chain(long).collect::<Vec<_>>() {
                let index = self.by_command(command, frame_num);
                self.held.retain(|h| h.index != index);
            }
        }
    }

    /// Any pattern after any other, keys and marks anywhere: a receiver finds
    /// at the head of its lists the pictures the engine predicts from.
    #[test]
    fn a_receiver_finds_the_references_across_any_switch() {
        for (seed, long_term) in [(1, false), (2, true), (3, true)] {
            let mut draws = SplitMix64::new(seed);
            let slot = LONG_TERM_SLOT..LONG_TERM_SLOT + usize::from(long_term);
            let mut structure = TemporalStructure::adaptive(3).with_delay(None, true);
            let mut sender = ReorderedReferences::new(slot, STRUCTURE_SLOTS, true);
            let mut receiver = Receiver {
                max_frames: sender.max_frames,
                ..Receiver::default()
            };
            let mut slots = [0; MAX_REFERENCE_SLOTS];
            for index in 0..PICTURES {
                if structure.at_mini_gop_start(false) {
                    let drawn = draws.next_u64() as usize % TemporalPattern::ALL.len();
                    structure.choose_next_pattern(Some(TemporalPattern::ALL[drawn]));
                }
                let key = index == 0
                    || structure.at_mini_gop_start(false)
                        && draws.next_u64().is_multiple_of(KEY_ONE_IN);
                let mut references = structure.next(index, key);
                let anchor = !references.secondary_follows() && references.temporal_id() == 0;
                if long_term && anchor && !key {
                    if draws.next_u64().is_multiple_of(MARK_ONE_IN) {
                        references.refresh.0 |= SlotMask::only(LONG_TERM_SLOT).0;
                    }
                    if slots[LONG_TERM_SLOT] != slots[references.reference.slot] {
                        references.secondary = Some(ReferenceLink {
                            slot: LONG_TERM_SLOT,
                            distance: 1,
                        });
                    }
                }
                let b_slice = references.secondary_follows();
                let coded = sender.next(&FramePlan {
                    index,
                    frame_type: if key {
                        FrameType::Key
                    } else {
                        FrameType::Inter
                    },
                    quantizer: 30,
                    references,
                    lambda_scale: 1.0,
                    block_qp: false,
                });
                if !key {
                    assert_eq!(
                        coded.frame_num,
                        (receiver.previous_frame_num + 1) % MAX_FRAME_NUM
                    );
                    let (list0, list1) = receiver.lists(&coded, b_slice);
                    assert_eq!(
                        list0[0], slots[references.reference.slot],
                        "picture {index}"
                    );
                    if let Some(second) = references.secondary {
                        let list = if b_slice { &list1[0] } else { &list0[1] };
                        assert_eq!(*list, slots[second.slot], "picture {index}");
                    }
                }
                receiver.mark(index, key, &coded);
                for (slot, held) in slots.iter_mut().enumerate() {
                    if key || references.refresh.contains(slot) {
                        *held = index;
                    }
                }
            }
        }
    }
}
