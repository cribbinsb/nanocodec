//! Unit tests of the rate controller (`rate_control.rs` and its modules).

use super::*;
use crate::LayerPosition;
use crate::qp_cadence::step_ratio;

/// A controller whose first key gets the normal key budget, so the
/// key-loan tests see one boost (`rate.first_key_boost_scale` 1), and
/// whose budgets are not bounded by the strict-buffer ceiling
/// (`rate.recode_overflow` 0) or the key cap (`rate.key_cap_buffer` 0,
/// the engine's 0.8 since 0.6.1) or steered by the debit term
/// (`rate.debit` 0), so they test the loan and the proportional
/// debt correction alone.
fn controller(target: u64) -> RateController {
    controller_with(target, &[])
}
/// `controller` with extra parameter overrides.
fn controller_with(target: u64, overrides: &[(&str, f32)]) -> RateController {
    let mut params = settled_engine();
    params.set("rate.first_key_boost_scale", 1.);
    params.set("rate.recode_overflow", 0.);
    params.set("rate.key_cap_buffer", 0.);
    params.set("rate.key_cap_buffer_first", 0.);
    params.set("rate.debit", 0.);
    for &(name, value) in overrides {
        params.set(name, value);
    }
    RateController::new(
        RateControlConfig::new(target),
        RateModel::QP,
        FrameRate { num: 30, den: 1 },
        30,
        32,
        (0..=51).map(|q| 2f64.powf(f64::from(q) / 6.)).collect(),
        640 * 360,
        &RateParams::from_overrides(&params),
        crate::LayerParams::default().rate_control_ladder(1, false),
    )
    .unwrap()
}
/// The engine's defaults with the four rate rows every codec used to set (engine defaults
/// since 2026-12-02: start-up cadence, motion gate, still key cap, period ceiling) off, as
/// these tests were written: they test the controller's mechanisms one at a time.
fn settled_engine() -> crate::ParamOverrides {
    let mut params = crate::ParamOverrides::default();
    for name in [
        "rate.cadence_startup_period",
        "rate.cadence_motion_gate",
        "rate.key_cap_buffer_still",
        "rate.period_ceiling",
    ] {
        params.set(name, 0.);
    }
    params
}
/// A controller with the engine's default parameters (`settled_engine`) for `config`.
fn controller_for(config: RateControlConfig) -> Result<RateController, RateControlError> {
    RateController::new(
        config,
        RateModel::QP,
        FrameRate { num: 30, den: 1 },
        30,
        32,
        (0..=51).map(|q| 2f64.powf(f64::from(q) / 6.)).collect(),
        640 * 360,
        &RateParams::from_overrides(&settled_engine()),
        crate::LayerParams::default().rate_control_ladder(1, false),
    )
}
#[test]
fn a_strict_buffer_holds_one_buffer_or_a_tighter_configured_ceiling() {
    assert_eq!(effective_recode_ceiling(1.15, false), 1.15);
    assert_eq!(effective_recode_ceiling(1.15, true), STRICT_RECODE_CEILING);
    assert_eq!(effective_recode_ceiling(0., true), STRICT_RECODE_CEILING);
    assert_eq!(effective_recode_ceiling(0.9, true), 0.9);
}
#[test]
fn initial_fullness_starts_the_buckets_with_the_rest_of_the_buffer_taken() {
    let mut config = RateControlConfig::new(500_000);
    config.strict_buffer = true;
    let full = controller_for(config).unwrap();
    assert_eq!(full.strict_occupancy, 0., "unset: the buffer starts full");
    config.buffer_initial_ms = Some(200);
    let r = controller_for(config).unwrap();
    let capacity = r.settings.capacity;
    for occupancy in [r.occupancy, r.target_occupancy, r.strict_occupancy] {
        assert!((occupancy - 0.8 * capacity).abs() < 1e-6);
    }
    // The first key is planned within the initial fullness, and the
    // budget a strict buffer allows it is no more.
    assert!(r.key_bits_cap() <= 0.2 * capacity + 1e-6);
    assert!(r.budget(true) <= 0.2 * capacity + 1e-6);
    assert!(full.key_bits_cap() > 0.2 * capacity);
}
#[test]
fn initial_fullness_must_lie_within_the_buffer() {
    let mut config = RateControlConfig::new(500_000);
    for (ms, valid) in [(0, false), (1, true), (1000, true), (1001, false)] {
        config.buffer_initial_ms = Some(ms);
        assert_eq!(controller_for(config).is_ok(), valid, "{ms} ms");
    }
}
const HINT: Complexity = Complexity {
    spatial: Some(460_800.),
    temporal: Some(460_800.),
    static_fraction: Some(0.),
    block_qp_offset: 0.,
    key_reuse_offset: 0.,
    motion: None,
};
#[test]
fn rate_log_plan_reports_the_frame_and_the_state_after_it() {
    // Without the quiet run-up: frame 4 falls inside the second before
    // the test's next key, where the base boost is quieted.
    let mut r = controller_with(200_000, &[("rate.prekey_quiet", 0.)]);
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(40_000);
    let still = Complexity {
        static_fraction: Some(1.),
        ..HINT
    };
    let q = r.select(false, 4, still, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(5_000);
    let plan = r.stats().plan;
    assert_eq!(plan.budget_bits, r.last_budget);
    assert!(plan.predicted_bits > 0.);
    // Frame 4 is a base frame of the default four-frame cadence: its
    // quantizer is finer than the level by the full boost.
    assert!(plan.cadence_offset < 0. && q < plan.level_quantizer);
    assert_eq!(plan.static_fraction, 1.);
    assert_eq!(plan.excess_bits, r.excess());
    assert_eq!(plan.capacity_bits, r.settings.capacity);
}
#[test]
fn tiny_buffer_large_key_loan_does_not_invent_credit() {
    let mut r = controller(200_000);
    let mut cfg = RateControlConfig::new(200_000);
    cfg.buffer_ms = 1;
    cfg.keyframe_boost = 64.;
    r.period = 300;
    r.reconfigure(cfg).unwrap();
    let key = r.inter_budget() * 64.;
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(key.round() as u64);
    assert!(r.scheduled_key_debt > r.settings.capacity * 100.);
    // A nominally sized key has no excess: it must not double P budgets
    // just because its actual target debt exceeds the buffer-size clamp.
    assert!((r.budget(false) / r.inter_budget() - 1.).abs() < 0.01);
    for i in 1..900 {
        r.select(
            i % 300 == 0,
            i,
            HINT,
            LayerPosition::FLAT,
            &LayerShare::WHOLE,
        );
        r.feedback(r.last_budget.round() as u64);
        let expected = r.stats.total_bits as f64 - r.uniform_budget() * (i + 1) as f64;
        assert!((r.fullness - r.settings.capacity / 2. - expected).abs() < 0.001);
    }
    assert!(r.stats.actual_bps / 200_000. < 1.01);
    let before = r.fullness - r.settings.capacity / 2.;
    cfg.target_bps = 100_000;
    r.reconfigure(cfg).unwrap();
    // The debt follows the halved target.
    assert!((r.fullness - r.settings.capacity / 2. - before / 2.).abs() < 0.001);
}

#[test]
fn reserved_key_cycle_does_not_penalize_following_frames() {
    let mut r = controller(500_000);
    for i in 0..90 {
        let key = i % 30 == 0;
        let nominal = if key {
            r.loan_inter_budget() * 8.
        } else {
            r.inter_budget()
        };
        // Rounded packet lengths accumulate less than one bit per frame.
        assert!((r.budget(key) / nominal - 1.).abs() < 0.001, "frame{i}");
        r.select(key, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(nominal.round() as u64);
        if key {
            assert!(r.scheduled_key_debt > r.uniform_budget() * 5.);
        }
    }
    assert!(r.scheduled_key_debt < 0.001);
}

#[test]
fn every_key_borrows_its_plan_and_a_new_key_carries_the_rest() {
    let mut r = controller(500_000);
    let p = r.inter_budget();
    let planned = p * 8.;
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    let overspend = 10_000.;
    r.feedback((planned + overspend).round() as u64);
    // The plan is the loan; the overspend is corrected as debt.
    assert!((r.scheduled_key_debt - (planned - r.uniform_budget())).abs() < 1.);
    let corrected = 1. - overspend / r.settings.capacity;
    assert!((r.budget(false) / p - corrected).abs() < 0.001);
    r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(p.round() as u64);
    let unpaid = r.scheduled_key_debt;
    let before = r.fullness - r.settings.capacity / 2. - unpaid;
    // A requested key borrows its plan too, and its phase repays what
    // was left of the old loan with it: the excess moves by the key's
    // own overspend only (none here).
    r.select(true, 2, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    let planned = r.loan_inter_budget() * r.loan_boost;
    r.feedback(planned.round() as u64);
    let loan = r.loan_inter_budget() * r.loan_boost - r.uniform_budget();
    assert!((r.scheduled_key_debt - loan).abs() < 1.);
    assert!((r.scheduled_key_debt - (planned + unpaid - r.uniform_budget())).abs() < 1.);
    let after = r.fullness - r.settings.capacity / 2. - r.scheduled_key_debt;
    assert!((after - before).abs() < 1.);
}

#[test]
fn period_one_has_no_key_loan_or_phase_correction() {
    let mut r = controller(500_000);
    r.period = 1;
    for i in 0..12 {
        let nominal = r.uniform_budget();
        assert!((r.budget(true) / nominal - 1.).abs() < 0.001);
        r.select(true, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(nominal.round() as u64);
        assert!(r.scheduled_key_debt < 0.001);
    }
}

#[test]
fn live_target_change_scales_the_debt_with_the_target() {
    let mut r = controller(500_000);
    let p = r.inter_budget();
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback((p * 8.).round() as u64);
    for i in 1..5 {
        r.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(p.round() as u64);
    }
    let share = |r: &RateController| {
        let s = r.settings;
        (r.fullness - s.capacity / 2. - r.scheduled_key_debt) / s.capacity
    };
    let (debt_share, correction) = (share(&r), r.budget(false) / r.inter_budget());
    let actual_debt = r.fullness - r.settings.capacity / 2.;
    r.reconfigure(RateControlConfig::new(250_000)).unwrap();
    assert!((r.fullness - r.settings.capacity / 2. - actual_debt / 2.).abs() < 0.001);
    assert!((share(&r) - debt_share).abs() < 1e-9);
    // The same relative correction, not a doubled one.
    assert!((r.budget(false) / r.inter_budget() - correction).abs() < 1e-6);
    assert!(r.budget(false) < r.inter_budget());
    r.reconfigure(RateControlConfig::new(1_000_000)).unwrap();
    // No fabricated key credit: the excess keeps its share.
    assert!((share(&r) - debt_share).abs() < 1e-9);
}

#[test]
fn enabling_mid_gop_does_not_invent_a_previous_key_reservation() {
    let mut r = controller(500_000);
    r.select(false, 15, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(r.inter_budget().round() as u64);
    assert_eq!(r.scheduled_key_debt, 0.);
}

#[test]
fn first_key_responds_to_target_and_current_complexity() {
    let mut low = controller(100_000);
    let mut high = controller(2_000_000);
    assert!(
        low.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE)
            > high.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE)
    );
    let mut flat = controller(500_000);
    let mut busy = controller(500_000);
    assert!(
        busy.select(
            true,
            0,
            Complexity {
                spatial: HINT.spatial.map(|s| s * 4.),
                ..HINT
            },
            LayerPosition::FLAT,
            &LayerShare::WHOLE,
        ) > flat.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE)
    );
}
#[test]
fn first_key_prior_replaces_the_calibration_for_the_first_key_only() {
    let first_two = |overrides: &[(&str, f32)]| {
        let mut r = controller_with(500_000, overrides);
        let key = r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        (key, r.bootstrap_step(false, HINT, 1e5))
    };
    let (calibrated_key, calibrated_inter) = first_two(&[]);
    let calibration = RateModel::QP.bootstrap_bits_per_pixel as f32;
    // The calibration's own value as the parameter plans the same key.
    assert_eq!(
        first_two(&[("rate.first_key_bits_per_pixel", calibration)]).0,
        calibrated_key
    );
    // A lower prior (a codec whose keys code in fewer bits) plans a finer first key
    // and leaves the first inter frame's bootstrap alone.
    let (lower_key, lower_inter) =
        first_two(&[("rate.first_key_bits_per_pixel", calibration * 0.6)]);
    assert!(lower_key < calibrated_key);
    assert_eq!(lower_inter, calibrated_inter);
}
#[test]
fn tracks_budget_scene_spikes_and_bounded_quantizer_changes() {
    let mut r = controller(500_000);
    let mut previous = [None, None];
    let mut bits = 0u64;
    for i in 0..300 {
        let key = i % 30 == 0;
        let multiplier = if i >= 150 { 3. } else { 1. };
        let hint = Complexity {
            spatial: HINT.spatial.map(|s| s * multiplier),
            temporal: HINT.temporal.map(|t| t * multiplier),
            ..HINT
        };
        let q = r.select(key, i, hint, LayerPosition::FLAT, &LayerShare::WHOLE);
        let class = usize::from(key);
        if !key && let Some(old) = previous[class] {
            assert!(q.abs_diff(old) <= 4);
        }
        previous[class] = Some(q);
        let step = 2f64.powf(f64::from(q) / 6.);
        let reference = 2f64.powf(32. / 6.);
        let actual = (500_000. / 30.
            * (reference / step).powf(1.1)
            * multiplier
            * if key { 4. } else { 1. }) as u64;
        r.feedback(actual);
        if i >= 210 {
            bits += actual;
        }
    }
    let rate = bits as f64 / 3.;
    assert!((rate / 500_000. - 1.).abs() < 0.12, "{rate}");
    assert!(r.stats().buffer_fullness.is_finite());
}
/// Inter levels of 120 frames whose hint alternates by `swing` around
/// HINT, each frame coding exactly as busy as its hint says.
fn levels_under_alternating_hints(weight: f32, swing: f64) -> Vec<u32> {
    let mut r = controller_with(500_000, &[("rate.level_hint_weight", weight)]);
    (0..120)
        .map(|i| {
            let multiplier = if i % 2 == 0 { swing } else { 1. / swing };
            let hint = Complexity {
                temporal: HINT.temporal.map(|t| t * multiplier),
                ..HINT
            };
            let q = r.select(i == 0, i, hint, LayerPosition::FLAT, &LayerShare::WHOLE);
            let step = 2f64.powf(f64::from(q) / 6.) / 2f64.powf(32. / 6.);
            r.feedback((500_000. / 30. * multiplier / step.powf(1.1)) as u64);
            q
        })
        .collect()
}
#[test]
fn the_level_follows_the_mean_hint_not_each_frames_noise() {
    let spread = |levels: &[u32]| {
        let tail = &levels[60..];
        tail.iter().max().unwrap() - tail.iter().min().unwrap()
    };
    let own = levels_under_alternating_hints(1., 1.5);
    let mean = levels_under_alternating_hints(0.2, 1.5);
    assert!(spread(&own) >= 2, "{own:?}");
    assert!(spread(&mean) < spread(&own), "{mean:?} vs {own:?}");
}
/// The quantizer of the periodic key after 59 inter frames whose
/// unchanged-block share is `still`, at `rate.key_still_boost` `boost`.
fn periodic_key_quantizer(boost: f32, still: f64) -> u32 {
    let mut r = controller_with(500_000, &[("rate.key_still_boost", boost)]);
    let hint = Complexity {
        static_fraction: Some(still),
        ..HINT
    };
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(100_000);
    for i in 1..30 {
        r.select(false, i, hint, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(16_000);
    }
    r.select(true, 30, HINT, LayerPosition::FLAT, &LayerShare::WHOLE)
}
#[test]
fn a_still_scenes_key_is_coded_finer_with_the_still_boost() {
    let plain = periodic_key_quantizer(0., 1.);
    assert!(periodic_key_quantizer(6., 1.) < plain);
    // Moving content (a third of the blocks unchanged) keeps its key.
    assert_eq!(
        periodic_key_quantizer(6., 0.3),
        periodic_key_quantizer(0., 0.3)
    );
}
#[test]
fn a_forced_quantizer_is_coded_as_given_and_never_recoded() {
    let mut r = controller_with(200_000, &[("rate.recode_overflow", 1.)]);
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(40_000);
    r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    let forced = ForcedQuantizer {
        quantizer: 20,
        level: Some(22),
    };
    assert_eq!(r.force(forced), 20);
    assert_eq!(r.recode_quantizer(10_000_000), None);
    assert_eq!(r.inter_level(), Some(22));
    r.feedback(10_000_000);
    r.select(false, 2, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    assert!(r.recode_quantizer(10_000_000).is_some());
}
#[test]
fn peak_headroom_is_physical_and_live_reconfigure_keeps_history() {
    let mut r = controller(500_000);
    r.fullness = -r.settings.capacity;
    r.occupancy = 0.;
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    assert!(r.last_peak <= r.settings.capacity + r.settings.peak / r.fps);
    r.feedback(20_000);
    let old = r.stats();
    r.model[0] = Some(12.);
    let mut cfg = RateControlConfig::new(250_000);
    cfg.buffer_ms = 200;
    r.reconfigure(cfg).unwrap();
    assert_eq!(r.stats().total_bits, old.total_bits);
    assert_eq!(r.stats().frames, old.frames);
    assert_eq!(r.model[0], Some(12.));
    assert_eq!(r.stats().target_bps, 250_000);
    let before = r.stats();
    cfg.target_bps = 0;
    assert!(r.reconfigure(cfg).is_err());
    assert_eq!(r.stats(), before);
}
#[test]
fn key_budget_does_not_drag_following_inter_quantizer() {
    let mut r = controller(500_000);
    r.last_inter_quantizer = Some(40);
    r.current = 20;
    r.model[INTER_MODEL] = Some(
        r.steps[40].powf(r.settings.config.rate_exponent) * r.budget(false)
            / HINT.temporal.unwrap(),
    );
    let inter = r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    assert!(inter >= 36);
    r.model[KEY_MODEL] =
        Some(r.steps[10].powf(r.settings.config.rate_exponent) * r.budget(true) / HINT.spatial());
    assert!(
        r.select(true, 30, HINT, LayerPosition::FLAT, &LayerShare::WHOLE) <= 11,
        "key budget must not wait for inter-QP ramps"
    );
    assert_eq!(r.last_inter_quantizer, Some(inter));
}

#[test]
fn keys_are_never_coarser_than_the_inter_level_and_its_reuse() {
    // A deep buffer, so the physical allowance does not bind.
    let mut config = RateControlConfig::new(500_000);
    config.buffer_ms = 10_000;
    let mut r = controller(500_000);
    r.reconfigure(config).unwrap();
    // A long repayment phase, so the repayable loan does not bind either.
    r.period = 300;
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(100_000);
    r.last_inter_quantizer = Some(34);
    // A key model that, on budget alone, would code the key at `q`.
    let budget_at = |r: &mut RateController, q: usize| {
        r.model[KEY_MODEL] = Some(
            r.steps[q].powf(r.settings.config.rate_exponent) * r.budget(true) / HINT.spatial(),
        );
    };
    budget_at(&mut r, 40);
    assert_eq!(
        r.select(true, 30, HINT, LayerPosition::FLAT, &LayerShare::WHOLE),
        34
    );
    let reused = Complexity {
        key_reuse_offset: -6.,
        ..HINT
    };
    assert_eq!(
        r.select(true, 60, reused, LayerPosition::FLAT, &LayerShare::WHOLE),
        28
    );
    // A budget finer than the level is spent (QP 20, give or take the
    // rounding of the model's step).
    budget_at(&mut r, 20);
    assert!(r.select(true, 90, HINT, LayerPosition::FLAT, &LayerShare::WHOLE) <= 21);
}

#[test]
fn misses_on_unchanged_content_do_not_restart_the_model() {
    let mut r = controller(500_000);
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(100_000);
    // Frames 1, 3 and 5 share a cadence role, so one model slot.
    r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(10_000);
    let settled = r.model[r.current_slot].unwrap();
    // Same hint, a 10x miss: smoothed, not replaced.
    r.select(false, 3, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    let slot = r.current_slot;
    r.feedback(100_000);
    let after = r.model[slot].unwrap();
    assert!(after < settled * 4., "{settled} -> {after}");
    // A changed hint with a large miss is a scene change: replaced.
    let busy = Complexity {
        temporal: HINT.temporal.map(|t| t * 3.),
        ..HINT
    };
    r.select(false, 5, busy, LayerPosition::FLAT, &LayerShare::WHOLE);
    let slot = r.current_slot;
    let before = r.model[slot];
    r.feedback(1_000_000);
    assert!(r.model[slot] > before.map(|m| m * 4.));
}

#[test]
fn an_infinite_key_period_repays_the_key_within_the_horizon() {
    let mut r = controller(500_000);
    r.period = u32::MAX;
    let horizon = r.repay_frames();
    assert_eq!(horizon, 150); // rate.key_repay_seconds 5 at 30 fps
    let key = r.loan_inter_budget() * 8.;
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(key.round() as u64);
    assert!(r.scheduled_key_debt > r.uniform_budget() * 5.);
    for i in 1..u64::from(horizon) {
        let p = r.inter_budget();
        r.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(p.round() as u64);
    }
    assert!(r.scheduled_key_debt < 1.);
    // After the phase, inter frames get the uniform budget again.
    assert!((r.inter_budget() / r.uniform_budget() - 1.).abs() < 1e-9);
}

#[test]
fn the_first_key_gets_a_larger_budget_by_default() {
    let r = RateController::new(
        RateControlConfig::new(500_000),
        RateModel::QP,
        FrameRate { num: 30, den: 1 },
        30,
        32,
        (0..=51).map(|q| 2f64.powf(f64::from(q) / 6.)).collect(),
        640 * 360,
        &RateParams::default(),
        crate::LayerParams::default().rate_control_ladder(1, false),
    )
    .unwrap();
    assert!((r.first_key_boost / r.settings.config.keyframe_boost - 2.5).abs() < 1e-9);
}

#[test]
fn startup_camera_motion_caps_only_the_first_key() {
    // A binary fraction, exact as the f32 param.
    let cap = 0.25;
    let mut still = controller_with(
        500_000,
        &[
            ("rate.first_key_lookahead", cap as f32),
            ("rate.key_cap_frames_first", 0.),
        ],
    );
    let mut moving = controller_with(
        500_000,
        &[
            ("rate.first_key_lookahead", cap as f32),
            ("rate.key_cap_frames_first", 0.),
        ],
    );
    assert!(still.wants_startup_motion());
    still.observe_startup_scene(STARTUP_CAMERA_MOTION / 2., 0.);
    moving.observe_startup_scene(STARTUP_CAMERA_MOTION * 2., 0.);
    assert!(still.key_bits_cap().is_infinite());
    assert!((moving.key_bits_cap() - cap * moving.settings.capacity).abs() < 1e-6);
    // A later scheduled key starts a GOP of its own, uncapped.
    moving.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    moving.feedback(10_000);
    moving.select(true, 30, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    assert!(moving.key_bits_cap().is_infinite());
}

#[test]
fn saturation_is_reported_instead_of_fake_padding_or_dropping() {
    let mut cfg = RateControlConfig::new(1000);
    cfg.min_quantizer = Some(51);
    cfg.max_quantizer = Some(51);
    let mut r = RateController::new(
        cfg,
        RateModel::QP,
        FrameRate { num: 30, den: 1 },
        30,
        51,
        (0..=51).map(|q| 2f64.powf(f64::from(q) / 6.)).collect(),
        640 * 360,
        &RateParams::default(),
        crate::LayerParams::default().rate_control_ladder(1, false),
    )
    .unwrap();
    for i in 0..5 {
        assert_eq!(
            r.select(i == 0, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE),
            51
        );
        r.feedback(100_000);
    }
    assert_eq!(r.stats().frames, 5);
    assert_eq!(r.stats().total_bits, 500_000);
    assert!(r.stats().buffer_overflows > 0);
    assert!(r.stats().target_unreachable_frames > 0);
}

#[test]
fn layered_structure_gives_base_frames_finer_quantizers() {
    let mut r = controller(3_000_000);
    r.ladder = crate::LayerParams::default().rate_control_ladder(3, false);
    let structure = LayerPosition {
        layer: 0,
        layers: 3,
        position: 0,
        period: 4,
    };
    let positions = structure.cycle();
    r.select(true, 0, HINT, structure, &LayerShare::WHOLE);
    r.feedback(60_000);
    let mut last = Vec::new();
    for i in 1..=40u64 {
        let position = positions[(i % 4) as usize];
        let q = r.select(false, i, HINT, position, &LayerShare::WHOLE);
        r.feedback(if position.layer == 0 { 20_000 } else { 8_000 });
        last.push((position.layer, q));
    }
    let mean = |layer| {
        let qs: Vec<u32> = last[20..]
            .iter()
            .filter(|e| e.0 == layer)
            .map(|e| e.1)
            .collect();
        f64::from(qs.iter().sum::<u32>()) / qs.len() as f64
    };
    assert!(mean(0) < mean(1) && mean(1) < mean(2), "{last:?}");
    assert!(r.model[INTER_MODEL + CadenceRole::Middle.index()].is_some());
}

#[test]
fn a_layered_key_is_planned_against_its_mini_gops_mean_not_t0() {
    let mut r = controller(3_000_000);
    r.ladder = crate::LayerParams::default().rate_control_ladder(3, false);
    let structure = LayerPosition {
        layer: 0,
        layers: 3,
        position: 0,
        period: 4,
    };
    // T0 0, T1 +6, T2 +9.09 QP (0.35 / 0.7 / 1): a mean of 6.05 over T0 T2 T1 T2.
    let mean = r.level_mean_offset(structure);
    assert!((mean - 6.05).abs() < 0.01, "{mean}");
    assert_eq!(r.level_mean_offset(LayerPosition::FLAT), 0.);
    r.last_inter_quantizer = Some(30);
    let coarse_budget = r.steps[51];
    let flat = r.key_step(coarse_budget, 0., 1.);
    r.last_level_mean_offset = mean;
    assert_eq!(r.key_step(coarse_budget, 0., 1.), flat);
    r.key_level_mean = 1.;
    let layered = r.key_step(coarse_budget, 0., 1.);
    assert!(
        (layered / flat - step_ratio(mean)).abs() < 1e-9,
        "{flat} {layered}"
    );
}

#[test]
fn key_quality_match_plans_a_key_at_its_inter_frames_quality() {
    let mut r = controller(300_000);
    let level = r.steps[40];
    assert_eq!(r.quality_matched_ratio(level), 1., "nothing measured");
    // The last key at step 20 coded MSE 64; its inter frames since
    // reach a quarter of that (6.02 dB): a key at step 10 would match.
    r.last_key_step = Some(20.);
    r.key_quality.observe(true, 64.);
    r.key_quality.observe(false, 16.);
    let bound = (-10. * 4f64.log10() / DB_PER_STEP_OCTAVE).exp2();
    let matched = 20. * bound;
    assert!((r.quality_matched_ratio(18.) - matched / 18.).abs() < 1e-9);
    // Only ever finer: an inter level already finer is kept.
    assert_eq!(r.quality_matched_ratio(5.), 1.);
    // Never further from the level than the gain: a level far coarser
    // than the last key moves by the gain alone.
    assert!((r.quality_matched_ratio(400.) - bound).abs() < 1e-9);
    // Inter frames below the key: no move.
    r.key_quality.observe(true, 16.);
    r.key_quality.observe(false, 64.);
    assert_eq!(r.quality_matched_ratio(18.), 1.);
    // On a still picture the unchanged blocks hold the inter frames'
    // quality whatever the level: their share of the key matches it in
    // full, also where it stands below the last key (step 20 made
    // 6.02 dB coarser: 40).
    r.still_share = 0.5;
    assert!((r.quality_matched_ratio(160.) - (40f64 / 160.).sqrt()).abs() < 1e-3);
    assert_eq!(r.quality_matched_ratio(30.), 1.);
    r.key_quality.observe(true, 64.);
    r.key_quality.observe(false, 16.);
    let coded = bound;
    assert!((r.quality_matched_ratio(400.) - (coded * 10. / 400.).sqrt()).abs() < 1e-3);
    r.still_share = 0.;
    r.key_quality.observe(true, 64.);
    r.key_quality.observe(false, 16.);
    // Off, the key's level step is the inter level's.
    r.last_key_step = Some(r.steps[40]);
    r.last_inter_quantizer = Some(40);
    let coarse_budget = r.steps[51];
    r.key_quality_match = 0.;
    let off = r.key_step(coarse_budget, 0., 1.);
    r.key_quality_match = 1.;
    let on = r.key_step(coarse_budget, 0., 1.);
    assert!(on < off, "{on} {off}");
}

#[test]
fn frame_intervals_budget_by_time() {
    let mut r = controller(300_000);
    let nominal = r.uniform_budget();
    assert!((nominal - 10_000.).abs() < 1e-9);
    // A frame covering two nominal intervals (half rate, or one dropped
    // camera frame) gets twice the budget and drains twice the buffer.
    r.set_frame_interval(Some(2. / 30.));
    assert!((r.uniform_budget() - 2. * nominal).abs() < 1e-6);
    r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(20_000);
    assert!((r.stats().actual_bps - 300_000.).abs() < 1e-6);
    r.set_frame_interval(None);
    assert_eq!(r.uniform_budget().to_bits(), nominal.to_bits());
}

#[test]
fn drops_only_when_the_maximum_quantizer_overflows() {
    let mut cfg = RateControlConfig::new(30_000);
    cfg.peak_bps = Some(30_000);
    let mut r = controller(30_000);
    r.reconfigure(cfg).unwrap();
    r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(200_000); // far above the 1000-bit drain, even at max QP
    assert!(!r.should_drop(0), "frame dropping is off by default");
    cfg.frame_drop = true;
    r.reconfigure(cfg).unwrap();
    assert!(r.should_drop(0));
    let occupancy = r.occupancy;
    r.drop_frame();
    assert!((occupancy - r.occupancy - 1_000.).abs() < 1e-6);
    assert_eq!((r.stats().dropped_frames, r.stats().frames), (1, 1));
}

#[test]
fn drops_hold_the_target_rate_bucket_under_a_higher_peak() {
    let mut cfg = RateControlConfig::new(30_000);
    cfg.frame_drop = true; // default peak: twice the target
    let mut r = controller(30_000);
    r.reconfigure(cfg).unwrap();
    r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(1_500); // 1.5x the target per frame, under the peak
    let mut index = 2;
    while !r.should_drop(0) {
        r.select(false, index, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(1_500);
        index += 1;
        assert!(index < 100, "never dropped");
    }
    assert_eq!(
        r.stats().buffer_overflows,
        0,
        "the peak bucket never filled"
    );
}

#[test]
fn a_second_recode_at_a_repeated_step_is_not_sent_to_the_largest_quantizer() {
    let mut r = controller_with(300_000, &[("rate.recode_overflow", 1.4)]);
    r.period = 300;
    let capacity = r.settings.capacity;
    // A key at 1.2 buffers; then a burst half again past the inter frame's room.
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback((1.2 * capacity) as u64);
    r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    // Planned mid-range, so that both re-codes have coarser quantizers to go to.
    r.current = 20;
    let burst = (1.5 * r.strict_room(false)) as u64;
    let first = r.recode_quantizer(burst).expect("a burst is re-coded");
    // A step table that repeats the first re-code's step (as AV1's DC table does at low
    // qindex), and a second coding of the same size: no slope is measured.
    let (_, trial_bits) = r.coding.trial.expect("the first coding is the trial");
    let repeated = r.steps[first as usize - 1];
    for step in &mut r.steps[first as usize..=first as usize + 1] {
        *step = repeated;
    }
    r.coding.trial = Some((repeated, trial_bits));
    let second = r
        .recode_quantizer(burst)
        .expect("still over: re-coded again");
    assert!(second < r.settings.max, "{second}");
}
#[test]
fn a_burst_just_before_a_key_is_recoded_to_keep_the_keys_room() {
    let mut r = controller_with(300_000, &[("rate.key_reserve", 1.)]);
    r.period = 30;
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(r.uniform_budget() as u64);
    // Far from the key the reserve leaves a burst alone.
    r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    assert_eq!(r.recode_quantizer((0.9 * r.settings.capacity) as u64), None);
    r.feedback(r.uniform_budget() as u64);
    for index in 2..26 {
        r.select(false, index, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(r.uniform_budget() as u64);
    }
    // Four frames before the key, 0.9 buffers would leave the key less
    // than its empty-buffer room: re-coded. The room is the peak
    // bucket's now plus four drains, less the key's empty-buffer room.
    r.select(false, 26, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    let room = r.strict_room(false);
    let drain = r.settings.peak / r.frame_fps;
    let peak_room = drain + r.settings.capacity - r.occupancy;
    let expected = peak_room + 4. * drain - r.empty_key_allowance();
    assert!((room - expected.max(r.channel_drain())).abs() < 1.);
    assert!(room < 0.9 * r.settings.capacity);
    let q = r.current;
    let recoded = r.recode_quantizer((0.9 * r.settings.capacity) as u64);
    assert!(recoded.is_some_and(|coarser| coarser > q));
    // Off, the same burst stays.
    r.key_reserve = 0.;
    r.current = q;
    r.coding = FrameCoding::default();
    assert_eq!(r.recode_quantizer((0.9 * r.settings.capacity) as u64), None);
}
#[test]
fn capped_underspend_is_banked_for_at_most_one_buffer() {
    let mut r = controller_with(300_000, &[("rate.max_quality_qp", 30.)]);
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(20_000);
    for i in 1..300 {
        r.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(50);
    }
    let limit = r.settings.capacity / 2. + r.scheduled_key_debt - r.settings.capacity;
    assert!(r.fullness >= limit - 1e-6, "{} < {limit}", r.fullness);
}

#[test]
fn no_frame_is_finer_than_the_max_quality_qp() {
    // HEVC steps: H.264 QP 24 is quantizer 24 here.
    let mut r = controller_with(3_000_000, &[("rate.max_quality_qp", 24.)]);
    assert!(r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE) >= 24);
    r.feedback(1_000);
    for i in 1..30 {
        assert!(r.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE) >= 24);
        r.feedback(100);
    }
}

#[test]
fn debit_term_repays_a_lasting_overshoot() {
    // Every inter frame comes in 10% over its budget: the proportional
    // correction alone settles at a positive debt (the stream stays
    // above the target line); with the debit term the excess returns
    // to about zero.
    let run = |debit: f32| {
        let mut r = controller_with(300_000, &[("rate.debit", debit)]);
        r.period = 300;
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback((r.loan_inter_budget() * r.loan_boost).round() as u64);
        for i in 1..900 {
            r.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            r.feedback((r.last_budget * 1.1).round() as u64);
        }
        r.excess() / r.settings.capacity
    };
    let proportional = run(0.);
    let debit = run(1.);
    assert!(proportional > 0.05, "{proportional}");
    assert!(debit.abs() < 0.01, "{debit}");
}

#[test]
fn debit_term_banks_little_undershoot() {
    let mut r = controller_with(300_000, &[("rate.debit", 1.), ("rate.debit_credit", 0.25)]);
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(20_000);
    for i in 1..300 {
        r.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(50);
    }
    assert!(r.excess() >= -0.25 * r.settings.capacity - 1e-6);
    assert!(r.budget(false) <= r.inter_budget() * 1.25 + 1e-6);
}

#[test]
fn debit_credit_follows_a_reconfigured_buffer() {
    let mut r = controller_with(300_000, &[("rate.debit", 1.), ("rate.debit_credit", 0.25)]);
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(20_000);
    r.reconfigure(RateControlConfig::new(100_000)).unwrap();
    for i in 1..300 {
        r.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(50);
    }
    // A quarter of the new (smaller) buffer, not of the old one.
    assert!(r.excess() >= -0.25 * r.settings.capacity - 1e-6);
}

#[test]
fn a_refined_frames_extra_is_repaid_by_the_frames_after_it() {
    let mut r = controller_with(300_000, &[]);
    r.period = 30;
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(r.uniform_budget() as u64 * 4);
    r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.last_refine_applied = true;
    r.feedback(r.uniform_budget() as u64 * 6);
    // The loan left, spread evenly over the phase's frames still to code.
    let frames = f64::from(r.repay_frames() - r.frames_since_key);
    let repayment = r.uniform_budget() - r.loan_inter_budget();
    assert!(
        (repayment * frames - r.scheduled_key_debt).abs() < 1e-6 * r.scheduled_key_debt,
        "{repayment} x {frames} against {}",
        r.scheduled_key_debt
    );
}

#[test]
fn short_window_bounds_inter_frames_and_exempts_keys() {
    let mut r = controller_with(
        300_000,
        &[("rate.window_seconds", 1.), ("rate.window_tolerance", 0.1)],
    );
    r.period = 300;
    let drain = r.uniform_budget();
    // A key of most of a buffer leaves the frames after it their whole
    // window: its excess is a loan, not window spend.
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    assert!(r.recode_quantizer(250_000).is_none());
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(250_000);
    let room = r.strict_room(false);
    assert!((room - (330_000. - drain)).abs() < 1., "{room}");
    // An inter frame of half a buffer then leaves the next ones the
    // rest of the window's allowance.
    r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    assert!(r.budget(false) <= room);
    assert!(r.current == r.settings.max || r.recode_quantizer(340_000).is_some());
    r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(150_000);
    let room = r.strict_room(false);
    assert!((room - (330_000. - drain - 150_000.)).abs() < 1., "{room}");
}

#[test]
fn cross_layer_reallocated_bits_preserve_period_ledger_room() {
    let mut lower = controller_with(100_000, &[("rate.period_ceiling", 1.)]);
    let mut upper = controller_with(400_000, &[("rate.period_ceiling", 1.)]);
    lower.period = 60;
    upper.period = 60;
    lower.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    lower.feedback(3_000);
    upper.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    upper.feedback(12_000);
    for i in 1..59 {
        lower.select(false, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        lower.feedback(333);
        lower.forfeit_unspent_inter_bits(3_000.);
        let share = LayerShare {
            reallocated_bits: 3_000.,
            ..LayerShare::WHOLE
        };
        upper.select(false, i, HINT, LayerPosition::FLAT, &share);
        upper.feedback(13_333 + 3_000);
    }
    // On frame 59 (1 frame left in the 2 s period), upper spent its exact
    // 400 kbps target plus the 3 kbit/frame forfeited by lower, so its
    // cross-layer-adjusted ledger debt is ~0 rather than +174 kbit.
    let share = LayerShare {
        reallocated_bits: 3_000.,
        ..LayerShare::WHOLE
    };
    upper.select(false, 59, HINT, LayerPosition::FLAT, &share);
    let room = upper.ledger_room(false);
    assert!(room > 12_000., "expected uncrushed ledger room, got {room}");
}

/// The first-key cap and causal R2 refinement on (their defaults are off at the
/// 11-23 baseline).
const R2_ON: &[(&str, f32)] = &[
    ("rate.key_cap_frames_first", 12.0),
    ("rate.first_key_keep_loan", 1.0),
    ("rate.first_key_refine_qp", 9.0),
    ("rate.first_key_refine_frame", 2.0),
    ("rate.first_key_refine_mv_shoulder", 1.0),
    ("rate.first_key_refine_cam_shoulder", 1.0),
    ("rate.first_key_refine_cam_scale", 2.0),
    ("rate.first_key_cold_learn_damp", 0.7),
    ("rate.first_key_refine_inter_8x8", 1.0),
    ("rate.first_key_refine_rd_split", 1.0),
    ("rate.first_key_refine_lambda_scale", 0.7),
];

#[test]
fn r2_respects_spatial_min_inter_quantizer_and_skips_recode_learning() {
    let mut r = controller_with(500_000, R2_ON);
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(120_000);
    r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(15_000);
    let model_before_r2 = r.model;

    // Spatial layer floor above the refined target must not be bypassed.
    let share = LayerShare {
        min_inter_quantizer: Some(36),
        ..LayerShare::WHOLE
    };
    let q2 = r.select(false, 2, HINT, LayerPosition::FLAT, &share);
    assert!(q2 >= 36);
    if r.first_key_mc_block_refine(q2).is_some() {
        let shifted = r.apply_first_key_mc_frame_shift(9.0);
        assert!(shifted >= 36, "R2 bypassed min_inter_quantizer: {shifted}");
    }

    // Discarded overflow recode of an R2 frame must not train the inter model.
    let mut r2 = controller_with(500_000, R2_ON);
    r2.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r2.feedback(120_000);
    r2.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r2.feedback(15_000);
    let model_before = r2.model;
    let q = r2.select(false, 2, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    assert!(r2.first_key_mc_block_refine(q).is_some());
    r2.apply_first_key_mc_frame_shift(6.0);
    r2.record_external_recode(q + 4, 400_000);
    assert_eq!(r2.model, model_before, "R2 recode polluted inter model");
    r2.feedback(100_000);
    assert_eq!(r2.model, model_before, "R2 feedback polluted inter model");
    let _ = model_before_r2;
}

/// The refinement pass each frame is offered, frame `i` coded at
/// `positions[i]`, a key where `keys` holds its index (frame 0 always), with
/// `rate.first_key_refine_frame` at `frame`.
fn refine_passes(frame: f32, keys: &[u64], positions: &[LayerPosition]) -> Vec<Option<u8>> {
    let mut params = R2_ON.to_vec();
    params.push(("rate.first_key_refine_frame", frame));
    let mut r = controller_with(500_000, &params);
    (0..positions.len() as u64)
        .map(|index| {
            let key = index == 0 || keys.contains(&index);
            r.select(
                key,
                index,
                HINT,
                positions[index as usize],
                &LayerShare::WHOLE,
            );
            let pass = r.first_key_refine_pass().filter(|_| !key);
            r.feedback(if key { 120_000 } else { 15_000 });
            pass
        })
        .collect()
}

/// `frames` positions of a structure repeating `cycle` from the key.
fn repeating(cycle: &[LayerPosition], frames: usize) -> Vec<LayerPosition> {
    cycle.iter().copied().cycle().take(frames).collect()
}

/// The frame indices offered a pass, with the pass.
fn offered(passes: &[Option<u8>]) -> Vec<(usize, u8)> {
    passes
        .iter()
        .enumerate()
        .filter_map(|(index, pass)| pass.map(|pass| (index, pass)))
        .collect()
}

fn l1t3() -> Vec<LayerPosition> {
    LayerPosition {
        layer: 0,
        layers: 3,
        position: 0,
        period: 4,
    }
    .cycle()
}

#[test]
fn the_first_key_is_refined_on_a_frame_that_refreshes_the_base_chain() {
    let flat = repeating(&[LayerPosition::FLAT], 10);
    assert_eq!(offered(&refine_passes(2., &[], &flat)), [(2, 0)]);
    // L1T3 from the key: frames 1-3 are T2, T1, T2; the T0 frame 4 refines.
    assert_eq!(
        offered(&refine_passes(2., &[], &repeating(&l1t3(), 10))),
        [(4, 0)]
    );
    // Split: the two passes on the first two base-chain frames.
    assert_eq!(offered(&refine_passes(3., &[], &flat)), [(1, 1), (2, 2)]);
    assert_eq!(
        offered(&refine_passes(3., &[], &repeating(&l1t3(), 10))),
        [(4, 1), (8, 2)]
    );
}

#[test]
fn a_later_key_expires_the_passes_already_due() {
    let flat = repeating(&[LayerPosition::FLAT], 10);
    // Flat, as index-based scheduling did: a key at the due frame leaves
    // nothing to refine; a key before it leaves the pass scheduled; a key
    // after it changes nothing.
    assert_eq!(offered(&refine_passes(2., &[2], &flat)), []);
    assert_eq!(offered(&refine_passes(2., &[1], &flat)), [(2, 0)]);
    for key in [3, 4] {
        assert_eq!(offered(&refine_passes(2., &[key], &flat)), [(2, 0)]);
    }
    // Split, a key between the passes: the second pass expires with it.
    assert_eq!(offered(&refine_passes(3., &[2], &flat)), [(1, 1)]);
    // L1T3, the deferred pass expires on a key before the T0 frame.
    let mut layered = repeating(&l1t3(), 3);
    layered.extend(repeating(&l1t3(), 7));
    assert_eq!(offered(&refine_passes(2., &[3], &layered)), []);
    // Split under L1T3: a key between frame 4's pass and frame 8's.
    let mut layered = repeating(&l1t3(), 6);
    layered.extend(repeating(&l1t3(), 8));
    assert_eq!(offered(&refine_passes(3., &[6], &layered)), [(4, 1)]);
}

#[test]
fn a_decimated_enhancement_layer_refines_on_its_flat_chain() {
    use crate::spatial::{InterLayerMode, SpatialStructure};
    // Two spatial layers, L1T3, S1 every second unit, predicting from S0:
    // S1 is a flat chain signalled at temporal ID 1 or more
    // (`decimated_enhancement_temporal_id`), every picture of it refreshing
    // the chain later S1 pictures predict from.
    let mut plan = SpatialStructure::with_layers(2, 3, 2, InterLayerMode::On, None);
    let mut s0 = Vec::new();
    let mut s1 = Vec::new();
    for unit in 0..16 {
        for layer in plan.next_temporal_unit_layers(unit == 0, 2).layer_plans() {
            let chain = if layer.spatial_id == 0 {
                &mut s0
            } else {
                &mut s1
            };
            chain.push(layer.references.position);
            if layer.spatial_id == 1 && layer.layer_frame_index > 0 {
                assert!(layer.temporal_id >= 1, "S1 not decimated: {layer:?}");
                assert!(!layer.references.refresh.is_empty());
            }
        }
    }
    assert!(s1.iter().all(|position| position.refreshes_base_chain()));
    assert_eq!(offered(&refine_passes(2., &[], &s1)), [(2, 0)]);
    // S0 keeps its own L1T3 chain: T1 and T2 pictures do not refresh it.
    assert_eq!(offered(&refine_passes(2., &[], &s0)), [(4, 0)]);
}

#[test]
fn periodic_key_cap_lifts_on_fixed_camera() {
    let mut r = controller_with(
        500_000,
        &[
            ("rate.key_cap_buffer", 0.4),
            ("rate.key_cap_buffer_first", 1.0),
            ("rate.key_cap_buffer_still", 1.0),
        ],
    );
    // Frame 0 uses key_cap_buffer_first (1.0), unaffected by periodic cap.
    assert!((r.key_cap_buffer() - 1.0).abs() < 1e-6);
    r.stats.frames = 100;
    r.still_frames = 100;
    // Moving / crowd scene (still_share <= 0.80) keeps the tight 0.40 cap.
    r.still_share = 0.50;
    assert!((r.key_cap_buffer() - 0.4).abs() < 1e-6);
    r.still_share = 0.80;
    assert!((r.key_cap_buffer() - 0.4).abs() < 1e-6);
    // Seated talking head (still_share = 0.85 -> fixed_camera = 0.25) lifts to 0.55.
    r.still_share = 0.85;
    assert!((r.key_cap_buffer() - 0.55).abs() < 1e-6);
    // Frozen static camera (still_share = 1.0 -> fixed_camera = 1.0) lifts to 1.0.
    r.still_share = 1.0;
    assert!((r.key_cap_buffer() - 1.0).abs() < 1e-6);
}

/// A controller with the engine's defaults and `overrides`, at `target`.
fn engine_controller(target: u64, overrides: &[(&str, f32)]) -> RateController {
    let mut params = crate::ParamOverrides::default();
    for &(name, value) in overrides {
        params.set(name, value);
    }
    RateController::new(
        RateControlConfig::new(target),
        RateModel::QP,
        FrameRate { num: 30, den: 1 },
        30,
        32,
        (0..=51).map(|q| 2f64.powf(f64::from(q) / 6.)).collect(),
        640 * 360,
        &RateParams::from_overrides(&params),
        crate::LayerParams::default().rate_control_ladder(1, false),
    )
    .unwrap()
}
/// Code `frames` frames of a synthetic source (bits inversely
/// proportional to the quantizer step, keys eight times an inter frame)
/// with keys at `keys`, acknowledging each frame; per frame, the
/// quantizer, the planned budget and the bits.
fn synthetic_run(r: &mut RateController, frames: u64, keys: &[u64]) -> Vec<(u32, f64, u64)> {
    const INTER_BITS_AT_UNIT_STEP: f64 = 1.0e6;
    const KEY_TO_INTER: f64 = 8.;
    (0..frames)
        .map(|i| {
            let key = keys.contains(&i);
            let q = r.select(key, i, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
            let planned = r.last_budget;
            let scale = if key { KEY_TO_INTER } else { 1. };
            let bits = (INTER_BITS_AT_UNIT_STEP * scale / r.steps[q as usize]).round() as u64;
            r.feedback(bits);
            r.acknowledge_frame(i);
            (q, planned, bits)
        })
        .collect()
}
#[test]
fn loss_aware_without_loss_codes_as_off() {
    let keys = [0, 300, 301, 450];
    let off = synthetic_run(&mut engine_controller(1_000_000, &[]), 600, &keys);
    let mut on = engine_controller(1_000_000, &[("rate.loss_aware", 1.)]);
    let on = synthetic_run(&mut on, 600, &keys);
    assert_eq!(off, on);
}
#[test]
fn loss_aware_caps_keys_and_holds_the_rate_over_a_long_run() {
    const TARGET: u64 = 1_000_000;
    const FRAMES: u64 = 900;
    let keys = [0, 450];
    let mut off = engine_controller(TARGET, &[]);
    let off_bits: u64 = synthetic_run(&mut off, FRAMES, &keys)
        .iter()
        .map(|f| f.2)
        .sum();
    let mut on = engine_controller(TARGET, &[("rate.loss_aware", 1.), ("rate.loss_rate", 0.1)]);
    let run = synthetic_run(&mut on, FRAMES, &keys);
    let cap = on
        .loss
        .key_cap_bits(on.uniform_budget())
        .expect("capped at 10% loss");
    for &k in &keys {
        assert!(
            run[k as usize].1 <= cap + 1.,
            "key {k} planned {} over {cap}",
            run[k as usize].1
        );
    }
    let on_bits: u64 = run.iter().map(|f| f.2).sum();
    let seconds = FRAMES as f64 / 30.;
    let on_kbps = on_bits as f64 / seconds / 1000.;
    let off_kbps = off_bits as f64 / seconds / 1000.;
    // The capped keys' savings are spent, not lost; nothing is overspent.
    assert!(on_kbps <= TARGET as f64 / 1000. * 1.02, "{on_kbps} kbps");
    assert!(
        (on_kbps / off_kbps - 1.).abs() < 0.03,
        "{on_kbps} vs {off_kbps} kbps"
    );
    // The key loans are repaid by the end of the run.
    assert!(
        on.scheduled_key_debt < on.uniform_budget(),
        "{}",
        on.scheduled_key_debt
    );
}

/// The realised block offset of a frame is a mean of its blocks' offsets,
/// so it never passes the largest of them: the planner's total weight is
/// the same measure as the offset squares' and holds them. (Read against the
/// temporal hint, a smaller measure, AV1 medium `fit_static_otw283` with the
/// early skip realised +39 QP from +3 QP squares and its level ran away.)
#[test]
fn realised_block_offset_stays_within_its_blocks_offsets() {
    use nc_analysis::grid::Grid;
    use nc_analysis::preanalysis::{BlockStats, PreAnalysis};
    const SIDE: usize = 4;
    const REFINED_OFFSET: f64 = 3.;
    let mut overrides = crate::ParamOverrides::default();
    overrides.set("rate.aq_strength", 0.);
    overrides.set("persist.reuse", 1.);
    let mut aq = crate::aq::BlockAq::new(&overrides, 3, usize::MAX).unwrap();
    // Every cell has a residual; three quarters of them get the offset.
    let pre = PreAnalysis::from_blocks(
        Grid::from_cells(
            SIDE,
            SIDE,
            vec![BlockStats::new(0, 100 * 64, Some(2_000), false); SIDE * SIDE],
        ),
        0.,
    );
    let reuse: Vec<f64> = (0..SIDE * SIDE)
        .map(|cell| {
            if cell < 3 * SIDE * SIDE / 4 {
                REFINED_OFFSET
            } else {
                0.
            }
        })
        .collect();
    aq.plan(&pre, Some(&reuse));
    assert!(aq.active());
    aq.complete_weights(&pre, false);
    let part: f64 = aq.offset_cells().map(|(weight, _)| weight).sum();
    assert!(part <= aq.total_weight(), "{part} > {}", aq.total_weight());
    let realised = controller(500_000).effective_block_offset(aq.total_weight(), aq.offset_cells());
    assert!(realised > 0. && realised <= REFINED_OFFSET, "{realised}");
}

/// An inter frame whose scene change was not measured (a reference without
/// its source's levels) is planned from the last measured inter hint,
/// charged its bits, and teaches neither the model nor the running
/// stillness; the next measured frame of its role plans as usual.
#[test]
fn an_unmeasured_inter_frame_borrows_the_hint_and_teaches_nothing() {
    let unmeasured = Complexity {
        temporal: None,
        static_fraction: None,
        ..HINT
    };
    let run = |third: Complexity| {
        let mut r = controller(500_000);
        r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(100_000);
        // Frames 1, 3 and 5 share a cadence role, so one model slot.
        r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(10_000);
        let before = (r.model, r.model_hint, r.still_share);
        let q = r.select(false, 3, third, LayerPosition::FLAT, &LayerShare::WHOLE);
        let planned = (q, r.last_hint, r.last_predicted);
        r.feedback(30_000);
        let after = (r.model, r.model_hint, r.still_share, r.fullness);
        let next = r.select(false, 5, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        (before, planned, after, (next, r.last_predicted))
    };
    let (measured_before, measured, measured_after, measured_next) = run(HINT);
    let (before, borrowed, after, next) = run(unmeasured);
    assert_eq!(before, measured_before);
    // Planned as the measured frame of the same hint: the same quantizer and
    // the same predicted bits, never the least hint (1).
    assert_eq!(borrowed, measured);
    assert_eq!(borrowed.1, HINT.temporal.unwrap());
    // The measured frame's miss moves its model; the unmeasured frame's
    // leaves the model, its hint and the stillness as they were.
    assert_ne!(measured_after.0, before.0);
    assert_eq!((after.0, after.1, after.2), before);
    // Its bits are charged like the measured frame's.
    assert_eq!(after.3, measured_after.3);
    // The next measured frame of the role plans from the model as it stood.
    assert!(next.1 > 0. && measured_next.1 > 0.);
    assert_ne!(next, measured_next);
}

#[test]
fn uncoded_frames_clear_the_misprediction() {
    let mut r = controller(500_000);
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(1);
    r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(10_000_000);
    assert!(r.stats().plan.mispredicted && r.last_misprediction().is_some());
    r.hold_frame();
    assert!(!r.stats().plan.mispredicted && r.last_misprediction().is_none());
    assert_eq!(r.stats().plan.misprediction_ratio, 0.);
}

#[test]
fn first_forecast_follows_the_refinement_shift() {
    let mut r = controller(500_000);
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback(200_000);
    let q = r.select(false, 1, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    let planned = r.last_predicted;
    let shifted = r.apply_first_key_mc_frame_shift(6.);
    assert!(shifted < q);
    assert_eq!(
        r.last_predicted, planned,
        "the plan's forecast is untouched"
    );
    assert!(r.first_forecast > planned || r.model[INTER_MODEL].is_none());
}
