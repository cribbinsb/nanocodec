//! The structure choice a rate controller may make (`plan_structure`): the
//! temporal patterns and flat cadences the encoder offers for the next
//! stretch, the facts it lends for the choice, and the controller's answer.
//! Part of the rate-control interface (`api.rs`), which re-exports it.

use super::LayerBudget;

/// The temporal pattern of one mini-GOP (`structure.rs`). In the first three
/// every picture references one earlier picture and is coded in display order;
/// the B patterns ([`Self::reorders`]) code a picture before the one shown just
/// before it, in a stream with a frame of delay (`structure.delay_frames`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TemporalPattern {
    /// Each picture references the one before it (period 1).
    Flat,
    /// L1T2: a base picture, then a top-layer picture no picture references
    /// (period 2).
    TwoLayer,
    /// L1T3: T0 T2 T1 T2, the T1 picture referenced by the second T2
    /// (period 4).
    ThreeLayer,
    /// Pairs (period 2): a picture predicted from the base picture two before
    /// it, then the one shown between the two, from both.
    Pairs,
    /// Pairs of pairs (period 4): as [`Self::Pairs`], but every second anchor
    /// predicts from the one before the whole mini-GOP, and the anchor
    /// halfway serves its own mini-GOP only.
    LayeredPairs,
}

impl TemporalPattern {
    /// The patterns, in the order of their codes ([`Self::code`]).
    pub const ALL: [Self; 5] = [
        Self::Flat,
        Self::TwoLayer,
        Self::ThreeLayer,
        Self::Pairs,
        Self::LayeredPairs,
    ];

    /// The pattern's code in `rate.structure_force`, from 1 (0 names none).
    #[must_use]
    pub const fn code(self) -> u8 {
        self as u8 + 1
    }

    /// The pattern of `code` ([`Self::code`]).
    #[must_use]
    pub fn of_code(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|pattern| pattern.code() == code)
    }

    /// Whether it codes pictures out of display order.
    #[must_use]
    pub const fn reorders(self) -> bool {
        matches!(self, Self::Pairs | Self::LayeredPairs)
    }

    /// Temporal layers its pictures are budgeted in. A B pattern's are one
    /// layer's, told apart by their places on the QP cadence.
    #[must_use]
    pub const fn layers(self) -> u8 {
        match self {
            Self::Flat | Self::Pairs | Self::LayeredPairs => 1,
            Self::TwoLayer => 2,
            Self::ThreeLayer => 3,
        }
    }

    /// The pattern of `layers` temporal layers (1 to 3) coded in order.
    #[must_use]
    pub const fn of_layers(layers: u8) -> Option<Self> {
        match layers {
            1 => Some(Self::Flat),
            2 => Some(Self::TwoLayer),
            3 => Some(Self::ThreeLayer),
            _ => None,
        }
    }
}

/// Where a picture stands in coding order against display order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CodingPlace {
    /// After every picture shown before it.
    #[default]
    InOrder,
    /// Before the picture shown just before it.
    Anchor,
    /// After the anchor shown just after it.
    Between,
}

/// What a picture is in its B pattern ([`TemporalPattern::reorders`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReorderedPicture {
    /// The pattern it is coded in.
    pub pattern: TemporalPattern,
    /// Its coding place. [`CodingPlace::InOrder`] where the mini-GOP was cut:
    /// the picture has no partner and is coded as a flat one.
    pub place: CodingPlace,
    /// Its layer in the pattern: 0 the base pictures later mini-GOPs predict
    /// from, the highest the pictures between, which nothing predicts from.
    pub layer: u8,
    /// The temporal id it is signalled with, within the stream's.
    pub temporal_id: u8,
}

/// A set of temporal patterns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PatternSet(u8);

impl PatternSet {
    /// The set of `patterns`.
    #[must_use]
    pub fn of(patterns: impl IntoIterator<Item = TemporalPattern>) -> Self {
        Self(patterns.into_iter().fold(0, |set, p| set | 1 << p as u8))
    }

    /// Whether it holds `pattern`.
    #[must_use]
    pub const fn contains(self, pattern: TemporalPattern) -> bool {
        self.0 >> pattern as u8 & 1 == 1
    }

    /// Its patterns, in the order of [`TemporalPattern::ALL`].
    pub fn iter(self) -> impl Iterator<Item = TemporalPattern> {
        TemporalPattern::ALL
            .into_iter()
            .filter(move |&pattern| self.contains(pattern))
    }

    /// Its only pattern, where it holds one.
    #[must_use]
    pub fn only(self) -> Option<TemporalPattern> {
        self.iter().next().filter(|_| self.0.is_power_of_two())
    }
}

/// How the picture at a decision point stands to the structure before it
/// ([`StructureOptions::restart`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restart {
    /// It continues the stream: a mini-GOP boundary.
    Continue,
    /// It is a key: every reference restarts.
    Key,
    /// It is an inter picture recovering from a long-term reference
    /// (`ltr.rs`): the pattern restarts, at an inter picture's price.
    LongTermRecovery,
}

/// Which flat pictures are boosted base pictures (the cadence), on the
/// four-picture grid counted from the last key that the encoder's tools
/// follow (`chunk.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FlatCadence {
    /// No picture is distinguished.
    NoBoost,
    /// A base picture every four.
    EveryFour,
    /// A base picture every eight. Chosen again at the intervening
    /// four-picture boundary it keeps its phase (that boundary stays the
    /// weak half); chosen where another cadence is in force, it starts with
    /// this picture as a base picture.
    EveryEight,
}

impl FlatCadence {
    /// Every cadence, in a fixed order.
    pub const ALL: [Self; 3] = [Self::NoBoost, Self::EveryFour, Self::EveryEight];

    /// Pictures from one base picture to the next (1: none boosted).
    #[must_use]
    pub const fn period(self) -> u32 {
        match self {
            Self::NoBoost => 1,
            Self::EveryFour => 4,
            Self::EveryEight => 8,
        }
    }

    /// The cadence of `period` pictures (1, 4 or 8).
    #[must_use]
    pub const fn of_period(period: u32) -> Option<Self> {
        match period {
            1 => Some(Self::NoBoost),
            4 => Some(Self::EveryFour),
            8 => Some(Self::EveryEight),
            _ => None,
        }
    }
}

/// One legal way to code the stretch that starts at the picture about to be
/// coded ([`StructureOptions::options`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StructureOption<'a> {
    /// The mini-GOP pattern.
    pub pattern: TemporalPattern,
    /// The exact cumulative rows [`RateConfig::layers`](super::RateConfig::layers) carries while the
    /// pattern is coded, keyed by the temporal ids its pictures are
    /// signalled with: an L1T2 mini-GOP of a three-layer stream labels its
    /// top picture T2, so its rows are T0 and T2 (at 30 fps, 15 and 30
    /// pictures per second), the last row carrying the whole target.
    /// [`RateControl::configure`](super::RateControl::configure) follows with them, before the stretch's
    /// first `compute`, whenever the rows in force change.
    pub layers: &'a [LayerBudget],
    /// For [`TemporalPattern::Flat`] at a four-picture boundary: the
    /// cadences it may run from this picture; empty where a cadence change
    /// is closed (the committed phase continues).
    pub flat_cadences: &'a [FlatCadence],
}

/// What the encoder observed before the decision point, as its own
/// structure policy reads it: prior observations only (the picture about to
/// be coded is not analysed yet; its reference depends on the choice).
/// Each is a running average with the newest picture weighted 0.1 (about a
/// ten-picture window), started by its first observation; `None` until
/// then, never 0 for unknown. Motion facts are read against each picture's
/// own reference, so their basis follows the structure coded: those marked
/// "adjacent" are taken only from pictures predicted from the immediately
/// preceding one. A controller has every earlier picture's [`Complexity`](super::Complexity)
/// from [`RateControl::compute`](super::RateControl::compute), and its own bits and steps.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StretchFacts {
    /// Camera motion, luma samples per picture: the global motion fit's
    /// translation plus its zoom at the picture edge, divided by the
    /// reference distance.
    pub camera_motion: Option<f32>,
    /// Share of the picture difference motion compensation removes, 0..1;
    /// adjacent.
    pub compensable_share: Option<f32>,
    /// Share of 8x8 blocks static against the reference's source, 0..1
    /// ([`Complexity::low_motion_share`](super::Complexity::low_motion_share)'s measurement); adjacent.
    pub static_share: Option<f32>,
    /// Share of blocks still for several pictures (`nc_analysis::still`),
    /// 0..1.
    pub still_share: Option<f32>,
    /// Share of inputs that repeat the previous input, 0..1; measured where
    /// the structure is chosen (`TemporalStructure::reads_repeats`).
    pub repeat_share: Option<f32>,
    /// Change of camera motion between adjacent pictures two apart, luma
    /// samples per picture: a shaking camera.
    pub camera_jitter: Option<f32>,
    /// Luma dB the other pictures of a cadence period lose against its base
    /// picture per QP unit coarser (`inheritance.rs`, measured on kept
    /// pictures): how much of a boosted picture the rest inherit (low:
    /// much).
    pub inheritance_loss: Option<f32>,
    /// With a frame of delay: mean motion of the superblocks a picture, luma
    /// samples (`block_motion.rs`, about an eight-picture window).
    pub block_motion: Option<f32>,
    /// With a frame of delay: mean change of that motion from one picture
    /// interval to the next, luma samples.
    pub motion_change: Option<f32>,
    /// With a frame of delay: share of the superblocks whose motion changed
    /// much, 0..1.
    pub uneven_motion_share: Option<f32>,
}

/// The choice the encoder offers at a decision point
/// ([`RateControl::plan_structure`](super::RateControl::plan_structure)).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StructureOptions<'a> {
    /// The frame index of the picture about to be coded (the stretch's
    /// first).
    pub picture: u64,
    /// Pictures from the encoder's cadence origin to this one: the place on
    /// its four-picture flat cadence grid, which a key restarts and a coded
    /// repeat on a base place shifts (it takes no place). A flat boundary
    /// offers cadences where it is a multiple of four.
    pub cadence_distance: u64,
    /// The legal patterns, never empty, in the order of
    /// [`TemporalPattern::ALL`]: those the stream's layers and its delay admit.
    pub options: &'a [StructureOption<'a>],
    /// The pattern last committed (for switch costs and hysteresis).
    pub current: TemporalPattern,
    /// The pattern the encoder's own policy picks.
    pub encoder_pattern: TemporalPattern,
    /// The cadence the encoder's own policy has here; `None` where no
    /// cadence choice is offered.
    pub encoder_cadence: Option<FlatCadence>,
    /// Temporal layers the stream signals (its largest temporal id plus
    /// one): the ceiling every pattern stays within.
    pub stream_layers: u8,
    /// Whether, and how, the picture restarts the structure.
    pub restart: Restart,
    /// Nominal intervals from this picture to the next scheduled key (as
    /// [`FrameParams::frames_to_next_key`](super::FrameParams::frames_to_next_key)).
    pub frames_to_next_key: Option<u32>,
    /// What was observed before.
    pub facts: StretchFacts,
}

impl StructureOptions<'_> {
    /// The offered option of `pattern`.
    #[must_use]
    pub fn option(&self, pattern: TemporalPattern) -> Option<&StructureOption<'_>> {
        self.options.iter().find(|o| o.pattern == pattern)
    }

    /// Whether `choice` is legal here: the encoder's choice, or an offered
    /// pattern with no cadence or one of the cadences offered with it.
    #[must_use]
    pub fn admits(&self, choice: StructureChoice) -> bool {
        match choice {
            StructureChoice::EncoderChoice => true,
            StructureChoice::Pattern {
                pattern,
                flat_cadence,
            } => self.option(pattern).is_some_and(|option| {
                flat_cadence.is_none_or(|c| option.flat_cadences.contains(&c))
            }),
        }
    }
}

/// A controller's answer to [`RateControl::plan_structure`](super::RateControl::plan_structure).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StructureChoice {
    /// What the encoder's own policy picks
    /// ([`StructureOptions::encoder_pattern`], its own cadence).
    EncoderChoice,
    /// Code the stretch with `pattern`.
    Pattern {
        /// One of [`StructureOptions::options`].
        pattern: TemporalPattern,
        /// For a flat pattern where cadences are offered, one of its
        /// [`StructureOption::flat_cadences`], in force until the next
        /// boundary that chooses otherwise, or the next key. `None`: the
        /// encoder's own cadence.
        flat_cadence: Option<FlatCadence>,
    },
}
