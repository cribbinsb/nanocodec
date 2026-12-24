//! B patterns (`TemporalPattern::reorders`) as the level engine sees them:
//! where the picture being planned stands in its mini-GOP, and what the learned
//! size model is told of its kinds of picture.
//!
//! A B mini-GOP is planned as the layered one of its period is, on a flat
//! stream's QP cadence: the picture between takes a leaf place, nothing predicts
//! from it, and an anchor predicts from the base before it. The size model was
//! fitted on exactly those facts of L1T2 and L1T3 streams (a referenced base
//! picture two or four intervals from its reference, a disposable top one one
//! interval from its own), so the pictures are described to it as that
//! structure's, each kind learning its own correction.
//!
//! The learned structure choice was fitted without B patterns and is not asked
//! where one is offered: the depth is the one `rate.cadence_depth_scale` sets, and the cadence keeps
//! its rule for how strong it is under it (static share, motion, measured
//! inheritance). Without the inheritance, as under a depth the learned choice
//! picks, pairs lost their gain (HEVC medium, 16 clips, two CBR points, J
//! against the encoder without pairs: 0.0 % against -5.0 % with it). The rule
//! is read on the anchor and holds for the picture between too: there it would
//! read one interval where the anchor's reads two, and give the two
//! pictures of a pair different contrasts.
//!
//! That rule is about what later pictures inherit, and sets the anchors
//! apart only. Nothing inherits from the picture between, so it takes the
//! top layer's offset of an L1T2 stream (`layers.cbr_base_step_ratio_two`)
//! at any strength. On the cadence's leaf offset it was coded 1 to 2 QP
//! coarser than its anchors on moving scenes. At replayed quantizers, one
//! level a stream (HEVC medium, 10 clips x 4 rates), no contrast cost J
//! +4.8 % against that, 2.8 QP gained 1.2 % and 5.6 QP 2.8 %.
//!
//! The buffers count coding order, one interval a picture, like any stream;
//! what the channel holds when pictures leave together is in the encoder's
//! hard room (`StrictQueue::room_bits`).

use super::LevelEngine;
use super::size_model::RoleInputs;
use crate::layer::LayerPosition;
use crate::params::{LayerParams, RateParams};
use crate::qp_cadence::CadenceRole;
use crate::rate_control::api::{
    CodingPlace, FrameParams, PictureRole, ReorderedPicture, TemporalPattern,
};
use crate::structure::FrameReferences;

/// QP units the pictures of a B pattern that no later mini-GOP predicts from are
/// coded coarser than its base pictures' level: the picture between two anchors,
/// as the top layer of a two-layer stream (module docs), and the anchor halfway
/// (`rate.halfway_offset`).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ReorderedOffsets {
    between: f64,
    halfway: f64,
}

impl ReorderedOffsets {
    pub(crate) fn of(rate: &RateParams, layers: &LayerParams) -> Self {
        let top = LayerPosition {
            layer: 1,
            layers: 2,
            position: 1,
            period: 2,
        };
        Self {
            between: layers.rate_control_ladder(2, true).offset(top),
            halfway: f64::from(rate.halfway_offset),
        }
    }

    /// The offset of a picture coded with `references` at cadence place
    /// `distance`, the last `before_key` or not; `None` for a base picture and
    /// in the patterns coded in order.
    pub(crate) fn of_picture(
        self,
        references: &FrameReferences,
        distance: u64,
        before_key: bool,
    ) -> Option<f64> {
        let picture = references.reordered?;
        let pattern = picture.pattern;
        let last_leaf = before_key
            && picture.place == CodingPlace::InOrder
            && pattern.layer_on_cadence(distance) == pattern.top_layer();
        if references.secondary_follows() || last_leaf {
            Some(self.between)
        } else {
            (picture.layer > 0).then_some(self.halfway)
        }
    }
}

/// The cadence place halfway between two of its finest: the middle role's.
const HALFWAY_PLACE: u64 = 2;

/// Where the picture being planned stands in its B mini-GOP, and the values the
/// stream's B patterns are planned with.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ReorderedPlace {
    /// The picture in its pattern; `None` in a pattern coded in order.
    picture: Option<ReorderedPicture>,
    /// The cadence place of the picture, where it cut its mini-GOP and is coded
    /// in order.
    in_order: Option<u64>,
    /// The QP cadence's strength on the last anchor.
    strength: f64,
    offsets: ReorderedOffsets,
    /// Whether the stream has a frame of delay: every pattern's cadence places
    /// are counted alike (`Encoder::align_cadence`).
    delayed: bool,
}

impl ReorderedPlace {
    /// The B pattern in force.
    pub(super) fn pattern(self) -> Option<TemporalPattern> {
        self.picture.map(|picture| picture.pattern)
    }

    /// Whether every pattern's cadence places count from one origin.
    pub(super) fn counts_alike(self) -> bool {
        self.delayed
    }

    /// QP units the picture at cadence place `distance` is coded coarser than
    /// its base pictures' level for its place in a B pattern; `None` for a base
    /// picture, and where the picture planned at that place is coded in order.
    pub(super) fn offset(self, distance: u64) -> Option<f64> {
        let pattern = self.pattern()?;
        let layer = self.layer_at(distance)?;
        if self.in_order == Some(distance) {
            None
        } else if layer == pattern.top_layer() {
            Some(self.offsets.between)
        } else {
            (layer > 0).then_some(self.offsets.halfway)
        }
    }

    /// The pattern's layer of cadence place `distance`, in a B pattern.
    pub(super) fn layer_at(self, distance: u64) -> Option<u8> {
        Some(self.pattern()?.layer_on_cadence(distance))
    }

    /// Whether later mini-GOPs predict from the picture; true in a pattern
    /// coded in order, whose layers say it themselves.
    pub(super) fn is_base(self) -> bool {
        self.picture.is_none_or(|picture| picture.layer == 0)
    }

    fn is_at(self, place: CodingPlace) -> bool {
        self.picture.is_some_and(|picture| picture.place == place)
    }

    /// The QP cadence's strength the anchor set, on the picture between.
    pub(super) fn anchor_strength(self) -> Option<f64> {
        self.is_at(CodingPlace::Between).then_some(self.strength)
    }

    /// The picture is planned at cadence strength `strength`.
    pub(super) fn plan_strength(&mut self, strength: f64) {
        self.strength = strength;
    }

    /// Pictures shown before this one and coded after it.
    pub(super) fn owed(self) -> u64 {
        u64::from(self.is_at(CodingPlace::Anchor))
    }
}

impl LevelEngine {
    /// The stream has a frame of delay; its B patterns are planned with
    /// `offsets`.
    pub(crate) fn set_delayed(&mut self, offsets: ReorderedOffsets) {
        self.reordered.delayed = true;
        self.reordered.offsets = offsets;
    }

    /// Whether the picture being planned is one of a B pattern.
    pub(crate) fn in_reordered_pattern(&self) -> bool {
        self.reordered.picture.is_some()
    }

    /// Take the place of picture `frame`, the `index`-th of its layer, in its
    /// pattern, before its plan.
    pub(crate) fn note_place(&mut self, frame: &FrameParams<'_>, index: u64) {
        self.cadence_origin += frame.passed_places;
        self.reordered.picture = frame.reordered;
        // The last one before a key is inherited by nothing either, and keeps
        // the offset of its leaf place.
        let inherited = self.reordered.is_at(CodingPlace::InOrder)
            && frame.referenced
            && frame.frames_to_next_key != Some(1);
        self.reordered.in_order =
            inherited.then(|| self.cadence_distance(LayerPosition::FLAT, index));
    }

    /// Pictures coded from the one planned to the next scheduled key, shown
    /// `frames` after it. The buffers and the key-period ledger count stream
    /// time in coding order: told an anchor's place in display order, one
    /// nearer the key, the ledger took the key that starts the next period
    /// for one inside its own and charged its whole size to the anchors before
    /// it (HEVC medium, `epic_kitchens_p11_107` at 474 kbit/s, keys every 150:
    /// the last five anchors held to a quarter of a frame's budget, QP 49-50
    /// between pictures at 42, -1.6 dB over the last 30 frames).
    pub(crate) fn coded_to_key(&self, frames: u64) -> u64 {
        if self.reordered.is_at(CodingPlace::Between) {
            frames.saturating_sub(1).max(1)
        } else {
            frames + self.reordered.owed()
        }
    }
}

/// The size model's structural inputs of each cadence role
/// (`CadenceRole` order) in the B pattern `pattern`: the leaf places hold the
/// pictures between, the middle ones the anchors halfway.
pub(super) fn role_inputs(pattern: TemporalPattern) -> [RoleInputs; CadenceRole::COUNT] {
    [
        anchor(0, true),
        anchor(pattern.layer_on_cadence(HALFWAY_PLACE), false),
        between(pattern.top_layer()),
    ]
}

/// The size model's structural inputs of picture `frame`, `picture` of its B
/// pattern.
pub(super) fn picture_inputs(frame: &FrameParams<'_>, picture: ReorderedPicture) -> RoleInputs {
    if frame.referenced {
        let base = frame.cadence.is_some_and(|c| c.role == PictureRole::Base);
        anchor(picture.layer, base)
    } else {
        between(picture.layer)
    }
}

const fn between(layer: u8) -> RoleInputs {
    RoleInputs {
        temporal: layer,
        base: false,
        referenced: false,
    }
}

const fn anchor(layer: u8, base: bool) -> RoleInputs {
    RoleInputs {
        temporal: layer,
        base,
        referenced: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::ParamOverrides;
    use crate::rate_control::levels::cycle_references;

    const OFFSETS: ReorderedOffsets = ReorderedOffsets {
        between: 6.,
        halfway: 3.,
    };

    fn anchor_of(pattern: TemporalPattern) -> ReorderedPlace {
        ReorderedPlace {
            picture: Some(ReorderedPicture {
                pattern,
                place: CodingPlace::Anchor,
                layer: 0,
                temporal_id: 0,
            }),
            offsets: OFFSETS,
            ..ReorderedPlace::default()
        }
    }

    /// The layers of a cadence cycle's places from its first leaf.
    fn cycle(pattern: TemporalPattern) -> Vec<u8> {
        let place = anchor_of(pattern);
        (1..=4).filter_map(|d| place.layer_at(d)).collect()
    }

    #[test]
    fn only_base_pictures_follow_the_cadence() {
        let offsets = |place: ReorderedPlace| [1, 2, 3, 4].map(|d| place.offset(d));
        let pairs = anchor_of(TemporalPattern::Pairs);
        assert_eq!(offsets(pairs), [Some(6.), None, Some(6.), None]);
        let layered = anchor_of(TemporalPattern::LayeredPairs);
        assert_eq!(offsets(layered), [Some(6.), Some(3.), Some(6.), None]);
        let cut = ReorderedPlace {
            in_order: Some(3),
            ..pairs
        };
        assert_eq!(cut.offset(3), None);
        assert_eq!(offsets(ReorderedPlace::default()), [None; 4]);
    }

    /// At fixed QP as under the controller (`LevelEngine::note_place`).
    #[test]
    fn a_picture_cut_off_by_a_key_takes_the_offset_of_its_leaf_place() {
        let cut = FrameReferences {
            reordered: Some(ReorderedPicture {
                pattern: TemporalPattern::Pairs,
                place: CodingPlace::InOrder,
                layer: 0,
                temporal_id: 0,
            }),
            ..FrameReferences::FLAT
        };
        assert_eq!(OFFSETS.of_picture(&cut, 5, true), Some(6.));
        assert_eq!(OFFSETS.of_picture(&cut, 5, false), None);
        assert_eq!(OFFSETS.of_picture(&cut, 4, true), None);
    }

    #[test]
    fn the_picture_between_takes_the_two_layer_step() {
        let between = |set: ParamOverrides| {
            let layers = LayerParams::from_overrides(&set);
            ReorderedOffsets::of(&RateParams::from_overrides(&set), &layers).between
        };
        assert!((between(ParamOverrides::default()) - 6.).abs() < 1e-6);
        let mut quarter = ParamOverrides::default();
        quarter.set("layers.cbr_base_step_ratio_two", 0.25);
        assert!((between(quarter) - 12.).abs() < 1e-6);
    }

    #[test]
    fn an_anchor_is_priced_against_the_base_before_it() {
        let pairs = cycle(TemporalPattern::Pairs);
        assert_eq!(pairs, [1, 0, 1, 0]);
        assert_eq!(cycle_references(&pairs), [3, 3, 1, 1]);
        let layered = cycle(TemporalPattern::LayeredPairs);
        assert_eq!(layered, [2, 1, 2, 0]);
        assert_eq!(cycle_references(&layered), [3, 3, 1, 3]);
    }

    #[test]
    fn a_pair_is_described_as_two_temporal_layers() {
        let [base, middle, leaf] = role_inputs(TemporalPattern::Pairs);
        assert_eq!((base.temporal, base.base, base.referenced), (0, true, true));
        assert_eq!((middle.temporal, middle.base), (0, false));
        assert_eq!((leaf.temporal, leaf.referenced), (1, false));
    }
}
