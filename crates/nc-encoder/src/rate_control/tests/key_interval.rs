//! A key interval changed mid-stream ([`LevelEngine::change_key_interval`]):
//! what is left of the last key's loan is repaid within the new interval.
use super::*;

/// A controller 10 frames after a key that took 6 budgets, keys every
/// `interval` frames.
fn after_a_key(interval: u32) -> LevelEngine {
    let mut r = controller(500_000);
    r.set_key_period(interval);
    r.select(true, 0, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
    r.feedback((r.uniform_budget() * 6.).round() as u64);
    code_on_budget(&mut r, 1..10);
    r
}

fn code_on_budget(r: &mut LevelEngine, frames: std::ops::Range<u64>) {
    for index in frames {
        let budget = r.inter_budget();
        r.select(false, index, HINT, LayerPosition::FLAT, &LayerShare::WHOLE);
        r.feedback(budget.round() as u64);
    }
}

#[test]
fn a_longer_interval_repays_the_loan_more_slowly_and_in_full() {
    let mut r = after_a_key(30);
    let (loan, budget) = (r.scheduled_key_debt, r.inter_budget());
    assert!(loan > r.uniform_budget());
    r.change_key_interval(90);
    assert_eq!(r.scheduled_key_debt, loan, "nothing is forgiven");
    assert!(r.inter_budget() > budget);
    code_on_budget(&mut r, 10..80);
    assert!(r.scheduled_key_debt > r.uniform_budget() * 0.1);
    code_on_budget(&mut r, 80..90);
    assert!(r.scheduled_key_debt < r.uniform_budget() * 0.01);
}

#[test]
fn a_shorter_interval_repays_the_loan_before_the_next_key() {
    let mut r = after_a_key(150);
    let budget = r.inter_budget();
    r.change_key_interval(30);
    assert!(r.inter_budget() < budget);
    code_on_budget(&mut r, 10..30);
    assert!(r.scheduled_key_debt < r.uniform_budget() * 0.01);
}

#[test]
fn a_loan_too_large_for_the_rest_keeps_the_frames_their_floor() {
    let mut r = after_a_key(150);
    r.change_key_interval(12);
    let floor = r.uniform_budget() * MIN_BUDGET_CORRECTION;
    assert!((r.inter_budget() / floor - 1.).abs() < 1e-9);
    code_on_budget(&mut r, 10..12);
    assert!(
        r.scheduled_key_debt > r.uniform_budget(),
        "for the next key"
    );
}

#[test]
fn a_new_interval_counts_from_the_last_key() {
    let mut r = after_a_key(30);
    r.change_key_interval(50);
    assert_eq!(r.to_key(10), Some(40));
    // Already passed: the next picture is the key, not one on a grid.
    r.change_key_interval(8);
    assert_eq!(r.to_key(10), Some(1));
}
