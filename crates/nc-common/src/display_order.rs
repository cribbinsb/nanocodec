//! Display order of pictures that are decoded in another order: the one rule
//! every decoder that numbers its pictures (H.264, HEVC, VVC) and every caller
//! uses. AV1 and VP9 need none (each unit shows one picture), and AV2's decoder
//! applies its own standard's (`implicit_output_frame`).
//!
//! The standards' output process ("bumping": H.264 §C.4.5.3, HEVC §C.5.2,
//! H.266 §C.5.2) holds a picture until more pictures wait than the stream
//! reorders. That is right in any stream, and one picture later than needed: a
//! picture whose number follows the last one shown has nothing left to wait for. (H.264
//! frames may also be counted two apart; the stream does not say, so those keep the
//! standard's pace. Ours are one apart.)
//! [`DisplayTurn`] shows it at once, so a stream coded in pairs (`2 1 4 3`) is
//! shown one interval after capture, not two. The order never changes, only when
//! a picture leaves. Streams that reorder by more than one picture keep the
//! standards' pace: a key picture may tell the decoder to discard what is still waiting
//! (`no_output_of_prior_pics_flag`, in HEVC also a CRA picture that starts a sequence), so pace
//! decides which pictures they show. The same holds at a depth of one: there a
//! picture that the standard's process would still hold, and then discard, has
//! been shown. Our encoders never ask for a discard; for other streams this is a
//! deviation (docs/decoder-compliance.md), and the price of the constant delay, as
//! nothing says in advance that a discard will come.
//!
//! A picture that never arrives (lost, or dropped by the encoder) holds back only
//! the pictures after it that are already decoded, and only until the next one
//! arrives or the caller, whose clock says they are due, releases them. A
//! released picture's predecessor is not shown if it arrives after all
//! ([`DisplayTurn::is_late`]).

/// Whose turn it is to be shown, by picture order count.
#[derive(Debug, Clone, Default)]
pub struct DisplayTurn {
    /// The last picture shown in this sequence.
    last: Option<i64>,
    /// The sequence's first picture in decoding order is its first shown.
    first_leads: bool,
    /// Pictures up to this one were passed over by a release.
    released: Option<i64>,
}

impl DisplayTurn {
    /// A new sequence starts: its counts are unrelated to those before.
    /// `first_leads`: no later picture is shown before its first one (an IDR
    /// picture without leading pictures), which then waits for nothing.
    pub fn start_sequence(&mut self, first_leads: bool) {
        *self = Self {
            first_leads,
            ..Self::default()
        };
    }

    /// Whether nothing can still come before picture `order`, the earliest one
    /// waiting, in a stream where at most `depth` pictures precede another in
    /// decoding order and follow it in output order. Never at a depth above one,
    /// which keeps the standards' pace.
    #[must_use]
    pub fn is_next(&self, order: i64, depth: usize) -> bool {
        if depth > 1 {
            return false;
        }
        let Some(last) = self.last else {
            return self.first_leads;
        };
        order == last + 1
    }

    /// Picture `order` is shown.
    pub fn shown(&mut self, order: i64) {
        self.last = Some(order);
    }

    /// Everything waiting was shown before its turn was certain.
    pub fn release(&mut self) {
        self.released = self.last;
    }

    /// Whether picture `order`'s turn has passed at a release: it is not shown.
    #[must_use]
    pub fn is_late(&self, order: i64) -> bool {
        self.released.is_some_and(|released| order <= released)
    }
}

/// Decoded pictures waiting for their turn.
#[derive(Debug)]
pub struct DisplayQueue<P> {
    waiting: Vec<(i64, P)>,
    depth: usize,
    turn: DisplayTurn,
}

impl<P> Default for DisplayQueue<P> {
    fn default() -> Self {
        Self {
            waiting: Vec::new(),
            depth: 0,
            turn: DisplayTurn::default(),
        }
    }
}

impl<P> DisplayQueue<P> {
    /// A new sequence starts ([`DisplayTurn::start_sequence`]). The pictures
    /// of the one before are taken ([`Self::release`]) or cleared first.
    pub fn start_sequence(&mut self, first_leads: bool) {
        self.turn.start_sequence(first_leads);
    }

    /// Add the decoded `picture` with picture order count `order`, of a stream
    /// that reorders by up to `depth` pictures. [`Self::next_due`] then gives
    /// those whose turn it is.
    pub fn push(&mut self, order: i64, depth: usize, picture: P) {
        self.depth = depth;
        if !self.turn.is_late(order) {
            self.waiting.push((order, picture));
        }
    }

    /// The stream reorders by up to `depth` pictures from here on.
    pub fn set_depth(&mut self, depth: usize) {
        self.depth = depth;
    }

    /// The next picture whose turn it is.
    pub fn next_due(&mut self) -> Option<P> {
        let first = self.first()?;
        let due =
            self.waiting.len() > self.depth || self.turn.is_next(self.waiting[first].0, self.depth);
        due.then(|| self.take(first))
    }

    /// Every waiting picture, in order: the stream ended, or they are due by the
    /// caller's clock.
    pub fn release(&mut self) -> Vec<P> {
        let mut due = Vec::with_capacity(self.waiting.len());
        while let Some(first) = self.first() {
            due.push(self.take(first));
        }
        self.turn.release();
        due
    }

    /// Drop every waiting picture unshown.
    pub fn clear(&mut self) {
        self.waiting.clear();
    }

    /// The pictures waiting, in no order.
    pub fn iter(&self) -> impl Iterator<Item = &P> {
        self.waiting.iter().map(|(_, picture)| picture)
    }

    /// Pictures waiting.
    #[must_use]
    pub fn len(&self) -> usize {
        self.waiting.len()
    }

    /// Whether none waits.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    /// The place of the picture with the smallest count, the earliest decoded
    /// among equals.
    fn first(&self) -> Option<usize> {
        let places = self.waiting.iter().enumerate();
        places
            .min_by_key(|(place, (order, _))| (*order, *place))
            .map(|(place, _)| place)
    }

    fn take(&mut self, place: usize) -> P {
        let (order, picture) = self.waiting.remove(place);
        self.turn.shown(order);
        picture
    }
}

/// What the caller calls the pictures a decoder holds: a frame index or a
/// timestamp per packet, in display order, given back for each picture shown.
/// A decoder shows pictures in the order of those labels, so the smallest one
/// waiting belongs to the next picture out.
#[derive(Debug, Clone, Default)]
pub struct DisplayLabels {
    waiting: Vec<i64>,
    /// The label of the latest packet.
    latest: Option<i64>,
}

impl DisplayLabels {
    /// A packet labelled `label` was decoded; its picture is shown or waits.
    pub fn decoded(&mut self, label: i64) {
        self.waiting.push(label);
        self.latest = Some(label);
    }

    /// The label of the picture shown next.
    pub fn shown(&mut self) -> Option<i64> {
        let (place, _) = self.waiting.iter().enumerate().min_by_key(|(_, l)| **l)?;
        Some(self.waiting.swap_remove(place))
    }

    /// The decoder holds `held` pictures. One label more belongs to the latest
    /// packet, which shows none (the stream marks its picture as not output, or it
    /// came after its turn). More than one belong to pictures the decoder
    /// discarded at a new sequence, the earliest. (A single discarded picture looks
    /// like the first case; the labels are right again once none waits.)
    pub fn keep(&mut self, held: usize) {
        if self.waiting.len().checked_sub(1) == Some(held) {
            let latest = self.waiting.iter().rposition(|l| Some(*l) == self.latest);
            if let Some(place) = latest {
                self.waiting.swap_remove(place);
            }
        }
        while self.waiting.len() > held {
            self.shown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pictures shown after each one decoded, `orders` in decoding order.
    fn shown(orders: &[i64], depth: usize) -> Vec<Vec<i64>> {
        let mut queue = DisplayQueue::default();
        queue.start_sequence(true);
        let step = |&order: &i64| {
            queue.push(order, depth, order);
            std::iter::from_fn(|| queue.next_due()).collect()
        };
        orders.iter().map(step).collect()
    }

    #[test]
    fn pairs_leave_with_the_picture_between() {
        assert_eq!(
            shown(&[0, 2, 1, 4, 3, 5], 1),
            [vec![0], vec![], vec![1, 2], vec![], vec![3, 4], vec![5]]
        );
        // Counted two apart, as an H.264 encoder may: the standard's pace.
        assert_eq!(
            shown(&[0, 4, 2, 8, 6], 1),
            [vec![0], vec![], vec![2], vec![4], vec![6]]
        );
    }

    #[test]
    fn a_missing_picture_delays_only_until_the_next_arrives() {
        // 1 is missing, then 5 and 6.
        assert_eq!(
            shown(&[0, 2, 4, 3, 7, 8, 10, 9], 1),
            [
                vec![0],
                vec![],
                vec![2],
                vec![3, 4],
                vec![],
                vec![7, 8],
                vec![],
                vec![9, 10]
            ]
        );
    }

    #[test]
    fn deeper_reordering_keeps_the_standards_pace() {
        // Three levels of a pyramid: at most three wait.
        let deep = shown(&[0, 8, 4, 2, 1, 3, 6, 5, 7], 3);
        assert_eq!(deep[..4], [vec![], vec![], vec![], vec![0]]);
        assert_eq!(deep.concat(), [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn a_first_picture_that_others_may_precede_waits() {
        let mut queue = DisplayQueue::default();
        queue.start_sequence(false);
        queue.push(0, 1, 0);
        assert_eq!(queue.next_due(), None);
        queue.push(-1, 1, -1);
        assert_eq!(queue.next_due(), Some(-1));
        assert_eq!(queue.next_due(), Some(0));
    }

    #[test]
    fn a_picture_late_for_a_release_is_not_shown() {
        let mut queue = DisplayQueue::default();
        queue.start_sequence(true);
        queue.push(0, 1, 0);
        assert_eq!(queue.next_due(), Some(0));
        queue.push(2, 1, 2);
        assert_eq!(queue.next_due(), None);
        assert_eq!(queue.release(), [2]);
        queue.push(1, 1, 1);
        assert!(queue.is_empty());
        queue.push(3, 1, 3);
        assert_eq!(queue.next_due(), Some(3));
        // The next sequence's counts start again.
        queue.start_sequence(true);
        queue.push(0, 1, 10);
        assert_eq!(queue.next_due(), Some(10));
    }

    #[test]
    fn labels_follow_the_pictures() {
        let mut labels = DisplayLabels::default();
        labels.decoded(20);
        labels.decoded(10);
        assert_eq!(labels.shown(), Some(10));
        labels.decoded(5);
        labels.keep(1);
        assert_eq!(labels.shown(), Some(20));
        assert_eq!(labels.shown(), None);
    }

    #[test]
    fn a_packet_that_shows_nothing_leaves_the_waiting_label() {
        let mut labels = DisplayLabels::default();
        labels.decoded(8);
        labels.keep(1);
        labels.decoded(10); // not output
        labels.keep(1);
        assert_eq!(labels.shown(), Some(8));
        // Two waiting pictures discarded at a key.
        for label in [11, 12, 20] {
            labels.decoded(label);
        }
        labels.keep(1);
        assert_eq!(labels.shown(), Some(20));
    }
}
