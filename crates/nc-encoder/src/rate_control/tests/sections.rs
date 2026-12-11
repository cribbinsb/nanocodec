//! The level engine's sections (`section.rs`): a structure switch opens one
//! at the level carried to the new anchor, and the step limit holds within a
//! structure across section boundaries.

use super::*;
use crate::qp_cadence::{nearest_quantizer, step_ratio};
use crate::rate_control::section::Shape;

/// The rate log's `section_*` entry `name` (`section.rs`).
fn traced(r: &LevelEngine, name: &str) -> f64 {
    let mut state = Vec::new();
    r.trace_section(&mut state);
    state
        .iter()
        .find(|(entry, _)| *entry == name)
        .map_or(f64::NAN, |&(_, value)| value)
}

/// The rate log's `section_count`.
fn sections(r: &LevelEngine) -> f64 {
    traced(r, "section_count")
}

/// Section invariants (`section.rs`): within one temporal pattern the level
/// never moves more than the step limit between pictures, across section
/// boundaries too (the damping survives a bookkeeping boundary); the first
/// picture of another pattern opens a section and starts from the previous
/// level carried to its anchor, within the step limit.
#[test]
fn a_switch_opens_a_section_at_the_carried_level_and_the_step_limit_holds_within_a_pattern() {
    let mut r = controller(300_000);
    r.ladder = crate::LayerParams::default().rate_control_ladder(3, false);
    plan_key(&mut r, 0, CELL_SD);
    code(&mut r, 60_000);
    let mut previous = None;
    for index in 1..=20 {
        plan_inter(&mut r, index, &FACTS);
        let level = r.last_inter_quantizer.unwrap();
        if let Some(previous) = previous {
            assert!(
                level.abs_diff(previous) <= r.level_step(),
                "{index}: {previous} -> {level}"
            );
        }
        previous = Some(level);
        // Every opening (after the key, bookkeeping) records the picture's
        // own term at its place in the cycle.
        if traced(&r, "section_open") != 0. {
            assert!(traced(&r, "section_f_picture") > 0., "{index}");
        }
        code(&mut r, 8_000);
    }
    // One section from the key, then a bookkeeping one every 8 pictures.
    assert_eq!(sections(&r), 3.);
    let (flat_level, flat_anchor) = r.last_anchor.unwrap();
    assert_eq!(flat_level, previous.unwrap());
    let t0 = LayerPosition {
        layer: 0,
        layers: 3,
        position: 0,
        period: 4,
    };
    let role = RoleInputs {
        temporal: 0,
        base: true,
        referenced: true,
    };
    r.plan_learned(&FACTS, &[role; CadenceRole::COUNT], role);
    r.select(false, 21, HINT, t0, &LayerShare::WHOLE);
    assert_eq!(sections(&r), 4.);
    // A switch whose reference is unknown (the tests' facts carry none)
    // prices it as the steady state, and still records its term.
    assert_eq!(traced(&r, "section_open"), 2.);
    assert!(traced(&r, "section_f_picture") > 0.);
    let (_, anchor) = r.last_anchor.unwrap();
    assert!(anchor > flat_anchor + 3., "{flat_anchor} -> {anchor}");
    let carried = nearest_quantizer(
        &r.steps,
        (r.settings.min, r.settings.max),
        r.steps[flat_level as usize] * step_ratio(flat_anchor - anchor),
    );
    let level = r.last_inter_quantizer.unwrap();
    assert!(
        level.abs_diff(carried) <= r.level_step(),
        "{carried} -> {level}"
    );
    assert!(
        level < flat_level,
        "T0 anchors finer: {flat_level} -> {level}"
    );
}

#[test]
fn a_switch_carries_the_level_to_the_new_anchor_and_an_unchanged_pattern_keeps_it() {
    let mut r = controller(3_000_000);
    r.ladder = crate::LayerParams::default().rate_control_ladder(3, false);
    let l3 = LayerPosition {
        layer: 0,
        layers: 3,
        position: 0,
        period: 4,
    };
    // Without a base cadence the cycle's spend is the ladder's: T0 0, T1
    // +6, T2 +9.09 QP (0.35 / 0.7 / 1) times `rate.cadence_depth_scale`,
    // priced at T0's bits outweighing the rest: under their mean QP (6.05).
    let depth = f64::from(crate::params::RateParams::default().cadence_depth_scale);
    let mean = r.anchor_offset(0., l3, 1);
    assert!(mean > 0.5 * 6.05 * depth && mean < 6.05 * depth, "{mean}");
    assert_eq!(r.anchor_offset(0., LayerPosition::FLAT, 1), 0.);
    let shape = Shape::default();
    // Not at a switch: the level as it is, whatever the anchors (a flat
    // cadence's moves with each picture's strength).
    r.last_inter_quantizer = Some(30);
    r.last_anchor = Some((30, 0.));
    r.section.advance(LayerPosition::FLAT, shape, true);
    assert_eq!(r.carried_level(mean), Some(30));
    // Flat to L1T3: T0 is planned the anchor finer, so the spend stays;
    // and back.
    r.section.advance(l3, shape, true);
    let to_l3 = r.carried_level(mean).unwrap();
    assert_eq!(f64::from(30 - to_l3), mean.round());
    r.last_inter_quantizer = Some(to_l3);
    r.last_anchor = Some((to_l3, mean));
    r.section.advance(LayerPosition::FLAT, shape, true);
    assert_eq!(r.carried_level(0.), Some(30));
    // A re-code left the retried picture's quantizer (its role offset in
    // it) as the last level: the switch carries the planned level.
    r.last_inter_quantizer = Some(to_l3 + 6);
    r.section.advance(l3, shape, true);
    assert_eq!(r.carried_level(mean), Some(to_l3));
    // No anchor known (a seeded level): the level as it is.
    r.last_anchor = None;
    r.last_inter_quantizer = Some(to_l3);
    r.section.advance(LayerPosition::FLAT, shape, true);
    assert_eq!(r.carried_level(0.), Some(to_l3));
}

/// A replayed level (`--qp-replay`; the quantizer where the row gives
/// none, as the encoder resolves it) is the level a switch carries.
#[test]
fn a_replayed_level_is_the_level_a_switch_carries() {
    let mut r = controller(300_000);
    plan_key(&mut r, 0, CELL_SD);
    code(&mut r, 60_000);
    plan_inter(&mut r, 1, &FACTS);
    let (_, anchor) = r.last_anchor.unwrap();
    // "25" and "25 25" alike.
    for level in [None, Some(25)] {
        r.force(ForcedQuantizer {
            quantizer: 25,
            level,
        });
        assert_eq!(r.last_anchor, Some((25, anchor)));
    }
    for level in [10, 45] {
        r.force(ForcedQuantizer {
            quantizer: 25,
            level: Some(level),
        });
        assert_eq!(r.last_anchor, Some((level, anchor)));
    }
}
