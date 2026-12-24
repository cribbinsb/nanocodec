//! How the blocks of recent pictures move, and how evenly: facts of the
//! structure choice in a stream with a frame of delay (`structure.rs`,
//! docs/handoff/structure-model.md "The joint choice").
//!
//! **What it measures.** The motion each superblock has across one picture
//! interval, and how much that changes from one interval to the next. A
//! picture between two anchors is predicted well where motion is even; a
//! shaking camera or a scene that starts and stops moves differently in every
//! interval, and there an anchor two pictures away is a worse reference
//! than the picture before.
//!
//! **Where it comes from.** The superblocks' vectors of the frame analysis
//! (`Scene::hme_field`), which the motion search needs anyway: no search and no
//! pass over samples, about 20 instructions a superblock. An anchor's vector
//! spans the picture between and itself; the picture between has its own to
//! the same reference, and the difference is the motion of the interval after
//! it. So every pattern yields motion per interval, whichever order its
//! pictures are coded in.

use nc_analysis::grid::Grid;
use nc_analysis::mv::Mv;

use crate::rate_control::api::CodingPlace;

/// Weight of one picture interval in the running averages (about eight
/// pictures, two decision sections, as `structure_features.rs`).
const INTERVAL_WEIGHT: f32 = 0.125;
/// A superblock's motion is uneven where it changes by more than this many
/// luma samples and by more than half its own length: a search's jitter on
/// noise, or a small change of a fast pan, is not.
const UNEVEN_SAMPLES: f32 = 2.;
const UNEVEN_SHARE: f32 = 0.5;

/// A superblock's motion across one picture interval, in luma samples.
type Velocity = [f32; 2];

/// The running averages, `None` until first observed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct BlockMotionFacts {
    /// Mean length of the superblocks' motion across an interval (the sum
    /// of both components' sizes), luma samples.
    pub motion: Option<f32>,
    /// Mean length of its change from one interval to the next.
    pub change: Option<f32>,
    /// Share of the superblocks whose motion changed much ([`UNEVEN_SAMPLES`]).
    pub uneven_share: Option<f32>,
}

/// The motion of the last interval observed and the averages.
#[derive(Clone, Debug, Default)]
pub(crate) struct BlockMotion {
    /// Each superblock's motion across the newest interval whose pictures are
    /// both coded; empty before one is known.
    newest: Vec<Velocity>,
    /// The last anchor's vectors and distance, until its picture between.
    anchor: Option<(Vec<Mv>, f32)>,
    facts: BlockMotionFacts,
}

impl BlockMotion {
    /// The averages now.
    pub(crate) fn facts(&self) -> BlockMotionFacts {
        self.facts
    }

    /// Forget the last interval, not the averages: the next picture does not
    /// continue it (a key, a repeated input, a change of size).
    pub(crate) fn interrupt(&mut self) {
        self.newest.clear();
        self.anchor = None;
    }

    /// The picture analysed is at `place`, its superblocks' vectors against
    /// a reference `distance` pictures before it are `field`.
    pub(crate) fn observe(&mut self, field: &Grid<Mv>, place: CodingPlace, distance: u32) {
        #[expect(clippy::cast_precision_loss, reason = "a short distance")]
        let distance = distance.max(1) as f32;
        let vectors = field.cells();
        if place == CodingPlace::Anchor {
            self.anchor = Some((vectors.to_vec(), distance));
            return;
        }
        let anchor = self.anchor.take().filter(|_| place == CodingPlace::Between);
        self.interval(vectors.iter().map(|&mv| velocity(mv, distance)), distance);
        if let Some((spanning, reach)) = anchor.filter(|&(_, reach)| reach > distance) {
            // The rest of the anchor's way is the interval after the picture.
            let rest = spanning.iter().zip(vectors).map(|(&whole, &first)| {
                let (whole, first) = (velocity(whole, 1.), velocity(first, 1.));
                [0, 1].map(|axis| (whole[axis] - first[axis]) / (reach - distance))
            });
            self.interval(rest, reach - distance);
        }
    }

    /// The superblocks moved by `motion` a picture across the next
    /// `pictures`.
    fn interval(&mut self, motion: impl ExactSizeIterator<Item = Velocity>, pictures: f32) {
        let blocks = motion.len();
        if blocks == 0 {
            return;
        }
        let continues = self.newest.len() == blocks;
        self.newest.resize(blocks, [0.; 2]);
        let (mut length_sum, mut change_sum, mut uneven) = (0., 0., 0_u32);
        for (last, now) in self.newest.iter_mut().zip(motion) {
            let length = size(now);
            let change = size([now[0] - last[0], now[1] - last[1]]);
            length_sum += length;
            change_sum += change;
            let limit = UNEVEN_SAMPLES.max(UNEVEN_SHARE * length.max(size(*last)));
            uneven += u32::from(change > limit);
            *last = now;
        }
        #[expect(clippy::cast_precision_loss, reason = "a picture's superblock count")]
        let (blocks, uneven) = (blocks as f32, uneven as f32);
        let weight = (INTERVAL_WEIGHT * pictures).min(1.);
        let add = |average: &mut Option<f32>, value: f32| {
            *average = Some(average.map_or(value, |old| old + weight * (value - old)));
        };
        add(&mut self.facts.motion, length_sum / blocks);
        if continues {
            add(&mut self.facts.change, change_sum / blocks);
            add(&mut self.facts.uneven_share, uneven / blocks);
        }
    }
}

/// The motion a picture of `mv` over `distance` pictures.
fn velocity(mv: Mv, distance: f32) -> Velocity {
    [f32::from(mv.x) / distance, f32::from(mv.y) / distance]
}

/// The sum of both components' sizes: no square root, and exact for the
/// short integer vectors of an interval.
fn size([x, y]: Velocity) -> f32 {
    x.abs() + y.abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(x: i16) -> Grid<Mv> {
        Grid::filled(3, 2, Mv { x, y: 0 })
    }

    /// The camera's place at each picture coded in pairs or in order: both
    /// see the same motion per interval, so the same averages of it.
    fn facts(places: &[i16], pairs: bool) -> BlockMotionFacts {
        let mut motion = BlockMotion::default();
        let step = |to: usize, from: usize| field(places[to] - places[from]);
        let mut next = 1;
        while next + 1 < places.len() {
            if pairs {
                motion.observe(&step(next + 1, next - 1), CodingPlace::Anchor, 2);
                motion.observe(&step(next, next - 1), CodingPlace::Between, 1);
            } else {
                motion.observe(&step(next, next - 1), CodingPlace::InOrder, 1);
                motion.observe(&step(next + 1, next), CodingPlace::InOrder, 1);
            }
            next += 2;
        }
        motion.facts()
    }

    #[test]
    fn a_pan_is_even_and_a_shaking_camera_is_not() {
        for pairs in [false, true] {
            let pan = facts(&[0, 8, 16, 24, 32, 40, 48], pairs);
            assert_eq!(pan.motion, Some(8.));
            assert_eq!((pan.change, pan.uneven_share), (Some(0.), Some(0.)));
            let shaking = facts(&[0, 8, 0, 8, 0, 8, 0], pairs);
            assert_eq!(shaking.motion, Some(8.));
            assert_eq!(
                (shaking.change, shaking.uneven_share),
                (Some(16.), Some(1.))
            );
        }
    }

    #[test]
    fn pairs_and_pictures_in_order_measure_the_same_motion() {
        let places = [0, 3, 9, 7, 7, 12, 30, 31, 29];
        assert_eq!(facts(&places, true), facts(&places, false));
    }

    #[test]
    fn an_interrupted_stretch_compares_nothing_across_the_gap() {
        let mut motion = BlockMotion::default();
        motion.observe(&field(4), CodingPlace::InOrder, 1);
        motion.interrupt();
        motion.observe(&field(-4), CodingPlace::InOrder, 1);
        assert_eq!(motion.facts().change, None);
        assert_eq!(motion.facts().motion, Some(4.));
    }
}
