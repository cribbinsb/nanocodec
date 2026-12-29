//! When the next anchor comes, and whether a new key frame takes its place (`ltr.rs`
//! "Anchors").
//!
//! An anchor reads the last key frame. While the camera and most of the scene stand still
//! that costs little more than an ordinary picture; where the picture has moved on, the
//! anchor codes much of it again. So from `shortest` pictures after the last key or anchor
//! on, each picture is measured before its place is decided
//! (`Analyzer::reference_costs`): predicted from the picture before it, from the key, and
//! from nothing. It is judged by what it holds itself; no kind of content is named.
//!
//! - **An anchor** is worth its extra cost over an ordinary picture once enough pictures
//!   have passed. Without anchors, a picture could be reached as soon only with a key every
//!   `longest` pictures; anchors may spend [`KEY_SHARE`] of that. A picture that matches
//!   the key badly for a moment (something passes the camera) is left for one that matches
//!   it better. After `longest` pictures an anchor or a key comes at any cost.
//! - **A key** takes the place where it costs less more than an anchor than it saves the
//!   next one, if the scene stays as it is: the picture is unlike the key and like the
//!   picture before it, a new scene that has settled. While an anchor can still wait, the
//!   key must also have served better before, or steady motion would look like a new scene.
//! - **A key** also comes once its age has cost its anchors that much bit by bit (a slow
//!   change of light): what each cost beyond the cheapest this key allowed.
//!
//! With small anchors (`ltr.anchor_levels` 2), which read the last anchor, one of either kind
//! comes every `shortest` pictures: an anchor once `longest` have passed since the last, else
//! a small one. A new scene has its key at any picture. (Anchors placed by their cost over a
//! small one came too often, 3 % more bits on the 24 clips: the costs are those of source
//! pictures, and do not show how much finer than its source's match the last anchor is.)
//!
//! So the worst a changed scene costs is one key frame. (Motion that leaves nothing of the
//! key and little to code from one picture to the next has a key every `longest` pictures.)
//!
//! Measured on 24 clips at 5 pictures a
//! second and on pairs of them joined (docs/analysis/stored-video-2026-12-26.md, "Anchors
//! that spread out"), where judging by the bytes of the last anchor did worse.

use nc_analysis::ReferenceCosts;

/// The part of the key frames it stands in for that anchors may cost: more brings them
/// closer at more bits (1: 4.5 pictures decoded to show one and 1.5 to 2 % more bits than at
/// 0.5's 5.9; 0.25: 7.8 and 1 % fewer).
const KEY_SHARE: f64 = 0.5;

/// What a key frame costs, in pictures coded without a reference at an anchor's quantizer:
/// keys are coded finer. Flat from 1.25 to 1.7; at 1 passing things and motion renew the key
/// (AV1 `faster` 2.7 % more bits on the 24 clips).
const KEY_PRICE: f64 = 1.5;

/// What the picture just measured becomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Due {
    /// An anchor, or the next base-layer picture after it.
    Anchor,
    /// Likewise a small anchor.
    Small,
    /// Likewise a key frame.
    Key,
}

/// The places of a stream's anchors.
#[derive(Debug, Clone)]
pub(crate) struct AnchorSchedule {
    /// Fewest and most pictures from a key or anchor to the next.
    shortest: u64,
    longest: u64,
    /// Whether small anchors fill longer gaps.
    small: bool,
    /// Index of the last key or anchor.
    last: u64,
    /// Index of the last key or anchor of either kind.
    last_place: u64,
    /// Index of the last picture judged.
    judged: Option<u64>,
    /// What was decided, and the index of the picture it was decided on.
    decided: Option<(u64, Due)>,
    /// The least an anchor of this key would have cost, as a share of a key.
    cheapest: Option<f64>,
    /// What the anchors of this key cost beyond the cheapest, in key frames.
    excess: f64,
}

impl AnchorSchedule {
    /// Anchors `shortest` to `longest` pictures apart.
    pub fn new(shortest: u64, longest: u64) -> Self {
        Self {
            shortest,
            longest,
            small: false,
            last: 0,
            last_place: 0,
            judged: None,
            decided: None,
            cheapest: None,
            excess: 0.0,
        }
    }

    /// With small anchors between them.
    pub fn with_small(self) -> Self {
        Self {
            small: true,
            ..self
        }
    }

    /// Whether picture `index` is at least a small anchor.
    pub fn small_due(&self, index: u64) -> bool {
        self.small && index >= self.last_place + self.shortest
    }

    /// Whether picture `index` is one to measure and [`Self::judge`].
    pub fn considers(&self, index: u64) -> bool {
        self.decided.is_none()
            && index >= self.last + self.shortest
            && self.judged.is_none_or(|judged| index > judged)
    }

    /// The picture last judged is not coded: another takes its index.
    pub fn forget(&mut self) {
        self.judged = None;
        self.decided = None;
    }

    /// Decide on picture `index` from its `costs` predicted from the picture before it and
    /// from the key. Where they could not be measured it is an anchor.
    pub fn judge(&mut self, index: u64, costs: Option<ReferenceCosts<2>>) {
        self.judged = Some(index);
        let since = index.saturating_sub(self.last);
        let Some(costs) = costs.filter(|costs| costs.intra > 0.0) else {
            self.decided = Some((index, Due::Anchor));
            return;
        };
        let [ordinary, anchor] = costs.inter.map(|cost| cost / costs.intra);
        let cheapest = self.cheapest.map_or(anchor, |least| least.min(anchor));
        self.cheapest = Some(cheapest);
        let extra = (anchor - ordinary).max(0.0);
        let affords = !self.small && extra * self.longest as f64 <= KEY_SHARE * since as f64;
        let last_chance = since >= self.longest;
        // What the next anchor would cost if it read this picture as its key.
        let renewed = if last_chance && !affords {
            ordinary
        } else {
            ordinary.max(cheapest)
        };
        let new_scene = anchor - renewed > KEY_PRICE - anchor;
        if !(new_scene || affords || last_chance) {
            self.decided = self.small_due(index).then_some((index, Due::Small));
            return;
        }
        self.excess += anchor - cheapest;
        let renews = new_scene || self.excess >= KEY_PRICE;
        self.decided = Some((index, if renews { Due::Key } else { Due::Anchor }));
    }

    /// What picture `index` is to be, if a base-layer one.
    pub fn due(&self, index: u64) -> Option<Due> {
        match self.decided {
            // A small one that waited for the base layer until an anchor is due is that.
            Some((_, Due::Small)) if index >= self.last + self.longest => Some(Due::Anchor),
            Some((from, due)) if index >= from => Some(due),
            // Never measured (it was not the next in order): at any cost.
            _ if index >= self.last + self.longest => Some(Due::Anchor),
            _ if self.small_due(index) => Some(Due::Small),
            _ => None,
        }
    }

    /// Picture `index` was coded as a key frame or an anchor of either kind.
    pub fn coded(&mut self, index: u64, place: Due) {
        self.last_place = index;
        self.decided = None;
        if place != Due::Small {
            self.last = index;
        }
        if place == Due::Key {
            self.cheapest = None;
            self.excess = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use nc_analysis::ReferenceCosts;

    use super::{AnchorSchedule, Due};

    fn costs(ordinary: f64, anchor: f64) -> ReferenceCosts<2> {
        ReferenceCosts {
            inter: [ordinary, anchor],
            intra: 1.0,
        }
    }

    /// The keys and anchors of `pictures` after a key, each measured as `at` says.
    fn places(pictures: u64, at: impl Fn(u64) -> (f64, f64)) -> Vec<(u64, Due)> {
        run(AnchorSchedule::new(5, 20), pictures, at)
    }

    /// The same of `schedule`.
    fn run(
        mut schedule: AnchorSchedule,
        pictures: u64,
        at: impl Fn(u64) -> (f64, f64),
    ) -> Vec<(u64, Due)> {
        schedule.coded(0, Due::Key);
        let mut out = Vec::new();
        for index in 1..=pictures {
            if schedule.considers(index) {
                let (ordinary, anchor) = at(index);
                schedule.judge(index, Some(costs(ordinary, anchor)));
            }
            if let Some(due) = schedule.due(index) {
                schedule.coded(index, due);
                out.push((index, due));
            }
        }
        out
    }

    #[test]
    fn small_anchors_fill_the_gaps() {
        let small = || AnchorSchedule::new(5, 20).with_small();
        for costs in [(0.02, 0.05), (0.4, 0.9)] {
            let places = run(small(), 45, |_| costs);
            let expected = (5..=45).step_by(5).map(|at| match at % 20 {
                0 => (at, Due::Anchor),
                _ => (at, Due::Small),
            });
            assert!(places.iter().copied().eq(expected), "{places:?}");
        }
        let new_scene = |index| match index {
            0..32 => (0.02, 0.05),
            32 => (1.0, 1.0),
            _ => (0.02, 1.0),
        };
        let places = run(small(), 40, new_scene);
        assert!(places.contains(&(33, Due::Key)), "{places:?}");
    }

    #[test]
    fn a_still_scene_has_them_close_and_motion_far_apart() {
        let anchors = |from: &[u64]| from.iter().map(|&at| (at, Due::Anchor)).collect::<Vec<_>>();
        assert_eq!(places(20, |_| (0.02, 0.05)), anchors(&[5, 10, 15, 20]));
        assert_eq!(places(24, |_| (0.4, 0.7)), anchors(&[12, 24]));
        assert_eq!(places(60, |_| (0.4, 0.9)), anchors(&[20, 40, 60]));
    }

    #[test]
    fn an_anchor_waits_for_what_passes_the_camera() {
        let passing = |index| (10..13).contains(&index);
        let at: Vec<u64> = places(20, |index| {
            if passing(index) {
                (0.3, 0.6)
            } else {
                (0.02, 0.05)
            }
        })
        .iter()
        .map(|place| place.0)
        .collect();
        assert_eq!(at, [5, 13, 18]);
    }

    #[test]
    fn a_new_scene_brings_a_key_at_once_and_steady_motion_none() {
        let cut_at = |cut: u64| {
            move |index: u64| match index.cmp(&cut) {
                std::cmp::Ordering::Less => (0.02, 0.05),
                std::cmp::Ordering::Equal => (1.0, 1.0),
                std::cmp::Ordering::Greater => (0.02, 1.0),
            }
        };
        let key = |places: Vec<(u64, Due)>| places.iter().find(|p| p.1 == Due::Key).copied();
        assert_eq!(key(places(60, cut_at(12))), Some((15, Due::Key)));
        // Right after the key nothing shows that it ever served: at the last chance.
        assert_eq!(key(places(60, cut_at(2))), Some((20, Due::Key)));
        assert_eq!(key(places(200, |_| (0.4, 0.8))), None);
    }

    #[test]
    fn a_slow_change_renews_the_key_in_time() {
        let fading = |index| (0.02, (0.05 + index as f64 * 0.004).min(1.0));
        let places = places(200, fading);
        assert!(places.iter().any(|p| p.1 == Due::Key), "{places:?}");
    }

    #[test]
    fn the_place_of_a_picture_not_coded_is_judged_again() {
        let mut schedule = AnchorSchedule::new(5, 20);
        schedule.judge(5, Some(costs(0.02, 0.05)));
        schedule.forget();
        assert_eq!(schedule.due(5), None);
        assert!(schedule.considers(5));
        schedule.judge(5, Some(costs(0.3, 0.6)));
        assert_eq!(schedule.due(5), None);
        assert!(!schedule.considers(5), "one measurement a picture");
    }

    #[test]
    fn an_unmeasured_picture_is_an_anchor() {
        let mut schedule = AnchorSchedule::new(5, 20);
        schedule.judge(5, None);
        assert_eq!(schedule.due(5), Some(Due::Anchor));
    }
}
