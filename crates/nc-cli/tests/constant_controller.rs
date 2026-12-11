//! A rate controller for the tests that need one behind a wrapper of their
//! own: it codes every picture at one step and keeps no state. The tests
//! that use it check what the encoder tells a controller and applies from
//! it (structure offers, rows, resizes, maps), not rate control; the
//! built-in controller is the default one (`rate.controller` 0).
use nc_encoder::{CodeDecision, Decision, Feedback, FrameParams, RateConfig, RateControl, Retry};
use std::time::Duration;

/// The step every picture is coded at, sample levels.
pub const STEP: f64 = 24.;

/// Codes every picture at [`STEP`].
#[derive(Debug, Default)]
pub struct Constant;

impl RateControl for Constant {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn compute(&mut self, _frame: &FrameParams<'_>) -> Decision<'_> {
        Decision::Code(CodeDecision::at(STEP))
    }

    fn feedback(&mut self, _event: Feedback<'_>) -> Option<Retry> {
        None
    }
}
