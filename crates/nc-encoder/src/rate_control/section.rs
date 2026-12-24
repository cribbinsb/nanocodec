//! The level engine's sections: the stretches of inter pictures it plans
//! as one unit (docs/handoff/rate-control.md, "Sections", 2026-12-11), and
//! the record of each section's opening for the rate log.
//!
//! A section opens at the first inter picture after a key, where a picture
//! is planned in a structure other than the section's (its temporal pattern
//! and the cadence shape in force: depth, the base layer's cadence share,
//! the leaf penalty; a structure switch, taken when it takes effect, from
//! the picture planned, never from the structure offer, so an offer made
//! again at the same boundary opens nothing), and, on an unchanged
//! structure, at the first cycle start once [`MIN_SECTION_PICTURES`]
//! pictures are in the section. That floor
//! keeps a flat stream without a cadence, whose cycle is one picture, from
//! opening a section at every picture, and a four-picture decision span
//! from splitting an eight-picture flat cadence into two sections.
//!
//! What a section changes in the plan (`frame_plan.rs` `select_within`):
//! at a switch the level is carried from the old structure's anchor to the
//! new one's (`levels.rs` `anchor_offset`: at an unchanged cycle spend)
//! before the step limit applies, so it does not slew from a level anchored
//! elsewhere (layered streams anchor at T0, flat ones at the cadence's
//! middle pictures); on an unchanged structure nothing is carried and the
//! damping is untouched; and the first picture of a switch is priced in the
//! cycle solve against its actual reference, the old structure's picture.
//! The budget itself is still the per-picture ledger (`budget.rs`).

use crate::layer::LayerPosition;
use crate::qp_cadence::CadenceRole;
use crate::rate_control::api::TemporalPattern;

/// Fewest pictures in a section before an unchanged pattern opens the next
/// one: a flat stream without a cadence has one-picture cycles, and the
/// flat cadence's longest period is eight pictures.
pub(super) const MIN_SECTION_PICTURES: u32 = 8;

/// The cadence shape a structure decision sets (`LevelEngine`
/// `set_depth_scale`, `set_base_cadence`, `set_leaf_penalty`): the depth
/// scale and whether it was chosen (a chosen depth suppresses the measured
/// inheritance's floor under the cadence strength, `levels.rs`
/// `cadence_strength_at`), the base layer's cadence share and the leaf
/// penalty, and whether a QP cadence is in force at all. Per-picture
/// content strength is not part of it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Shape {
    pub(super) cadence: bool,
    pub(super) depth_scale: f64,
    pub(super) depth_chosen: bool,
    pub(super) base_cadence: f64,
    pub(super) leaf_penalty: f64,
    /// The B pattern in force, whose pictures' positions are a flat stream's.
    pub(super) reordered: Option<TemporalPattern>,
}

/// The structure a picture is planned in: its temporal pattern and the
/// parts of the cadence shape that act on it (`levels.rs` `cycle_slots`,
/// `frame_offset`), what decides where its level is anchored: a flat stream
/// without a QP cadence none of them; a flat stream with one its depth (scale
/// and whether chosen) and leaf penalty, not the base layer's share; a
/// layered one the ladder's depth scale, and the rest only where its base
/// layer takes a share of a cadence in force. Values are compared as values
/// (signed zeros alike).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pattern {
    layers: u8,
    period: u8,
    reordered: Option<TemporalPattern>,
    depth_chosen: bool,
    shape: [u64; 3],
}

impl Pattern {
    fn of(layer: LayerPosition, shape: Shape) -> Self {
        let flat = layer.is_flat();
        let (layers, period) = if flat {
            (1, 1)
        } else {
            (layer.layers, layer.period)
        };
        // Which parts act: the cadence's (depth ownership, leaf penalty)
        // where a cadence shapes the cycle, the depth scale also on a ladder.
        let base_cadence = if flat || !shape.cadence {
            0.
        } else {
            shape.base_cadence
        };
        let cadence_acts = shape.cadence && (flat || base_cadence != 0.);
        let depth_scale = if cadence_acts || !flat {
            shape.depth_scale
        } else {
            0.
        };
        let leaf_penalty = if cadence_acts { shape.leaf_penalty } else { 0. };
        // `+ 0.` turns a negative zero into a positive one.
        let value = |v: f64| (v + 0.).to_bits();
        Self {
            layers,
            period,
            reordered: shape.reordered,
            depth_chosen: cadence_acts && shape.depth_chosen,
            shape: [value(depth_scale), value(base_cadence), value(leaf_penalty)],
        }
    }
}

/// Why a section opened (the rate log's `section_open` code).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Opening {
    /// The picture continues its section.
    #[default]
    Continues,
    /// The first inter picture after a key.
    Key,
    /// The first picture of another structure (after a key too).
    Switch,
    /// A cycle start on an unchanged pattern, [`MIN_SECTION_PICTURES`] on.
    Bookkeeping,
}

impl Opening {
    /// The code the rate log shows.
    fn code(self) -> f64 {
        match self {
            Self::Continues => 0.,
            Self::Key => 1.,
            Self::Switch => 2.,
            Self::Bookkeeping => 3.,
        }
    }
}

/// The bound that set a picture's quantizer last, in plan order (the rate
/// log's `section_binding` code): the solve's level where none moved it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Binding {
    /// The cycle solve's level.
    #[default]
    Solve,
    /// The step limit from the previous picture's level.
    Slew,
    /// The quality cap or a layer share's finest quantizer.
    Floor,
    /// A spare-budget refinement's cap.
    Refine,
    /// The picture's room ([`super::LevelEngine::fit_to_room`]).
    Room,
}

impl Binding {
    fn code(self) -> f64 {
        match self {
            Self::Solve => 0.,
            Self::Slew => 1.,
            Self::Floor => 2.,
            Self::Refine => 3.,
            Self::Room => 4.,
        }
    }
}

/// The state a section opened in, for the rate log.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct SectionOpening {
    /// Why it opened.
    pub(crate) cause: Opening,
    /// Debt beyond the key loan, the buffer's fullness and the debit term
    /// before its first picture, in bits.
    pub(crate) excess: f64,
    pub(crate) fullness: f64,
    pub(crate) debit: f64,
    /// The scheduled key loan not yet repaid, in bits.
    pub(crate) loan: f64,
    /// The step the first picture's reference was kept at, sample levels;
    /// 0 where unknown.
    pub(crate) reference_step: f64,
    /// The cycle solve's goal (cycle length times the picture budget).
    pub(crate) goal: f64,
    /// The solve's forecast bits by cadence role over the cycle, and the
    /// first picture's own term, at the level solved.
    pub(crate) role_forecasts: [f64; CadenceRole::COUNT],
    pub(crate) picture_forecast: f64,
    /// The bound that set the first picture's quantizer.
    pub(crate) binding: Binding,
}

/// The current section.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Section {
    pattern: Option<Pattern>,
    /// A key came since the last inter picture.
    after_key: bool,
    /// Inter pictures planned in it.
    pictures: u32,
    /// Sections opened in the stream.
    count: u32,
    /// Why the last picture planned opened one, or not.
    last: Opening,
    /// The last picture's binding bound.
    binding: Binding,
    /// The section's opening state.
    opening: SectionOpening,
    /// The step the planned picture's reference was kept at.
    reference: Option<f64>,
}

impl Section {
    /// A key: the next inter picture opens a section.
    pub(super) fn key(&mut self) {
        self.after_key = true;
        self.last = Opening::Continues;
    }

    /// Plan the next inter picture, at `layer` in cadence `shape`, which
    /// starts its cycle where `cycle_start`: whether it opens a section,
    /// and why. A structure that changed across a key is a switch: the
    /// level before the key was anchored in the old one.
    pub(super) fn advance(
        &mut self,
        layer: LayerPosition,
        shape: Shape,
        cycle_start: bool,
    ) -> Opening {
        let pattern = Pattern::of(layer, shape);
        let opening = match self.pattern {
            Some(current) if current != pattern => Opening::Switch,
            None => Opening::Key,
            Some(_) if self.after_key => Opening::Key,
            Some(_) if cycle_start && self.pictures >= MIN_SECTION_PICTURES => Opening::Bookkeeping,
            Some(_) => Opening::Continues,
        };
        self.after_key = false;
        if opening == Opening::Continues {
            self.pictures += 1;
        } else {
            self.pattern = Some(pattern);
            self.pictures = 1;
            self.count += 1;
        }
        self.last = opening;
        opening
    }

    /// Note the step the planned picture's primary reference was kept at.
    pub(super) fn note_reference(&mut self, reference: Option<f64>) {
        self.reference = reference;
    }

    /// The step [`Self::note_reference`] noted.
    pub(super) fn reference(&self) -> Option<f64> {
        self.reference
    }

    /// Whether the picture being planned is the first of a structure
    /// switch (its cycle solve prices its entry state, `levels.rs`
    /// `cycle_solve`).
    pub(super) fn at_switch(&self) -> bool {
        self.last == Opening::Switch
    }

    /// Record the opening state of the section the last picture opened.
    pub(super) fn record_opening(&mut self, opening: SectionOpening) {
        self.opening = opening;
    }

    /// Record the bound that set the last picture's quantizer.
    pub(super) fn record_binding(&mut self, binding: Binding) {
        self.binding = binding;
        if self.last != Opening::Continues {
            self.opening.binding = binding;
        }
    }

    /// The rate log's `section_*` entries.
    pub(super) fn trace(&self, state: &mut Vec<(&'static str, f64)>) {
        let o = &self.opening;
        state.extend([
            ("section_count", f64::from(self.count)),
            ("section_open", self.last.code()),
            ("section_pictures", f64::from(self.pictures)),
            ("section_binding", self.binding.code()),
            ("section_cause", o.cause.code()),
            ("section_open_excess", o.excess),
            ("section_open_fullness", o.fullness),
            ("section_open_debit", o.debit),
            ("section_loan", o.loan),
            ("section_entry_ref_step", o.reference_step),
            ("section_goal_bits", o.goal),
            (
                "section_f_base",
                o.role_forecasts[CadenceRole::Base.index()],
            ),
            (
                "section_f_middle",
                o.role_forecasts[CadenceRole::Middle.index()],
            ),
            (
                "section_f_leaf",
                o.role_forecasts[CadenceRole::Leaf.index()],
            ),
            ("section_f_picture", o.picture_forecast),
            ("section_first_binding", o.binding.code()),
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l3(position: u8) -> LayerPosition {
        let layer = [0, 2, 1, 2][usize::from(position)];
        LayerPosition {
            layer,
            layers: 3,
            position,
            period: 4,
        }
    }

    #[test]
    fn a_flat_stream_without_cadence_opens_every_eight_pictures() {
        let mut s = Section::default();
        let opened: Vec<Opening> = (0..17)
            .map(|_| s.advance(LayerPosition::FLAT, Shape::default(), true))
            .collect();
        assert_eq!(opened[0], Opening::Key);
        assert_eq!(opened[8], Opening::Bookkeeping);
        assert_eq!(opened[16], Opening::Bookkeeping);
        let opens = opened.iter().filter(|&&o| o != Opening::Continues).count();
        assert_eq!(opens, 3);
    }

    #[test]
    fn a_switch_opens_at_its_first_picture_and_a_key_restarts() {
        let mut s = Section::default();
        assert_eq!(
            s.advance(LayerPosition::FLAT, Shape::default(), true),
            Opening::Key
        );
        assert_eq!(
            s.advance(LayerPosition::FLAT, Shape::default(), true),
            Opening::Continues
        );
        assert_eq!(s.advance(l3(0), Shape::default(), true), Opening::Switch);
        assert_eq!(
            s.advance(l3(1), Shape::default(), false),
            Opening::Continues
        );
        // Four pictures of a section never open the next on an unchanged
        // pattern, however many cycles start.
        assert_eq!(
            s.advance(l3(2), Shape::default(), false),
            Opening::Continues
        );
        assert_eq!(
            s.advance(l3(3), Shape::default(), false),
            Opening::Continues
        );
        assert_eq!(s.advance(l3(0), Shape::default(), true), Opening::Continues);
        s.key();
        assert_eq!(s.advance(l3(1), Shape::default(), false), Opening::Key);
        assert_eq!(s.count, 3);
    }

    #[test]
    fn only_the_parts_of_the_shape_that_act_open_a_switch() {
        // A flat stream without a QP cadence: no part of the shape acts.
        let mut s = Section::default();
        assert_eq!(
            s.advance(LayerPosition::FLAT, Shape::default(), true),
            Opening::Key
        );
        let forced = Shape {
            depth_scale: 2.,
            depth_chosen: true,
            leaf_penalty: 3.,
            ..Shape::default()
        };
        assert_eq!(
            s.advance(LayerPosition::FLAT, forced, false),
            Opening::Continues
        );
        let shape = Shape {
            cadence: true,
            depth_scale: 1.,
            ..Shape::default()
        };
        // A flat stream ignores the base layer's cadence share.
        let mut s = Section::default();
        assert_eq!(s.advance(LayerPosition::FLAT, shape, true), Opening::Key);
        let shared = Shape {
            base_cadence: 1.,
            ..shape
        };
        assert_eq!(
            s.advance(LayerPosition::FLAT, shared, false),
            Opening::Continues
        );
        // A chosen depth at the same scale is another structure: it drops
        // the measured inheritance's floor.
        let chosen = Shape {
            depth_chosen: true,
            ..shape
        };
        assert_eq!(
            s.advance(LayerPosition::FLAT, chosen, false),
            Opening::Switch
        );
        // Signed zeros alike.
        let mut s = Section::default();
        s.advance(
            l3(0),
            Shape {
                leaf_penalty: 0.,
                ..shape
            },
            true,
        );
        let negative = Shape {
            leaf_penalty: -0.,
            ..shape
        };
        assert_eq!(s.advance(l3(1), negative, false), Opening::Continues);
        // A layered stream without a base cadence share ignores the leaf
        // penalty; with one, it does not.
        let leaf = Shape {
            leaf_penalty: 2.,
            ..shape
        };
        assert_eq!(s.advance(l3(2), leaf, false), Opening::Continues);
        let shared_leaf = Shape {
            base_cadence: 1.,
            ..leaf
        };
        assert_eq!(s.advance(l3(3), shared_leaf, false), Opening::Switch);
    }
}
