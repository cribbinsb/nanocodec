//! The loan behind a planned refinement (`rate.refine`, `planned_refinement.rs`):
//! bits a refinement frame takes on top of its ordinary budget, scheduled
//! like a key's loan and repaid by slightly smaller inter budgets.
//!
//! A key borrows its planned budget and the frames of its repayment phase
//! pay it back (`RateController::scheduled_key_debt`); the debt correction
//! sees only the debt beyond that schedule. A refinement is the same kind of
//! deliberate, planned overspend, so it is accounted the same way: the loan
//! is scheduled debt (outside the correction's excess), and each later inter
//! frame's budget is cut by an equal share of it over `rate.refine_payback`.
//! The long-run rate therefore stays on the target line, and the frame's
//! other blocks are planned exactly as without the refinement.
//!
//! The refined blocks' cost is estimated per block by the reuse term
//! (`ReuseTerm::plan_refinement`) and scaled by [`RefinementLoan::cost_scale`],
//! learnt from what refinement frames really cost beyond their ordinary
//! prediction: so the plan is told the loan instead of mispredicting it.

/// Smallest and largest learnt ratio of a refinement's real to estimated
/// cost: the estimate is a high-rate approximation, never off by more than
/// this on real content, and the clamp keeps one odd frame from silencing or
/// unleashing every later refinement.
const COST_SCALE_RANGE: (f64, f64) = (0.05, 20.);
/// Weight of each refinement frame's measured cost ratio in the learnt scale
/// (geometric smoothing: refinements come about once a second).
const COST_SCALE_SMOOTHING: f64 = 0.5;
/// A refinement that spends more than its loan by this factor schedules only
/// this much; the rest is ordinary debt, repaid by the faster correction.
const LOAN_OVERRUN: f64 = 1.5;
/// Initial cost scale before any refinement has been measured: cautious, so
/// the first refinement's loan is not underestimated into a re-code.
const INITIAL_COST_SCALE: f64 = 2.;

/// Outstanding refinement loan and the cost model of refinements.
#[derive(Debug, Clone)]
pub(crate) struct RefinementLoan {
    /// Frames over which a loan is repaid (`rate.refine_payback` × fps).
    payback_frames: f64,
    /// Scheduled debt not yet repaid, in bits.
    outstanding: f64,
    /// The cut of each inter frame's budget that repays it.
    per_frame: f64,
    /// Loan planned for the frame being coded (0: not a refinement frame),
    /// and the estimate it came from.
    planned: f64,
    estimate: f64,
    /// Real refinement cost per estimated bit.
    cost_scale: f64,
}

impl RefinementLoan {
    pub fn new(payback_frames: f64) -> Self {
        Self {
            payback_frames: payback_frames.max(1.),
            outstanding: 0.,
            per_frame: 0.,
            planned: 0.,
            estimate: 0.,
            cost_scale: INITIAL_COST_SCALE,
        }
    }

    /// Real bits per estimated bit of a refinement.
    pub fn cost_scale(&self) -> f64 {
        self.cost_scale
    }

    /// Debt scheduled for repayment, outside the correction's excess.
    pub fn outstanding(&self) -> f64 {
        self.outstanding
    }

    /// The loan of the frame being coded (0 on an ordinary frame).
    pub fn planned(&self) -> f64 {
        self.planned
    }

    /// Plan a refinement whose blocks were estimated at `estimate` bits:
    /// the loan, `estimate` at the learnt cost scale.
    pub fn plan(&mut self, estimate: f64) -> f64 {
        self.estimate = estimate.max(0.);
        self.planned = self.estimate * self.cost_scale;
        self.planned
    }

    /// The budget cut of the next inter frame that repays the loan.
    pub fn repayment(&self) -> f64 {
        self.per_frame.min(self.outstanding)
    }

    /// The frame just coded took `bits`; `ordinary` is what its ordinary
    /// plan predicted and `budget` its ordinary budget. A refinement frame
    /// learns its real cost and schedules its loan; any other inter frame
    /// repaid its share (`repaying`: its budget was cut).
    pub fn settle(&mut self, bits: f64, ordinary: (f64, f64), repaying: bool) {
        if repaying {
            self.outstanding = (self.outstanding - self.per_frame).max(0.);
        }
        if self.planned <= 0. {
            return;
        }
        let (predicted, budget) = ordinary;
        let spent = (bits - predicted).max(0.);
        if self.estimate > 0. {
            let ratio = (spent / self.estimate).clamp(COST_SCALE_RANGE.0, COST_SCALE_RANGE.1);
            self.cost_scale = (self.cost_scale.ln() * (1. - COST_SCALE_SMOOTHING)
                + ratio.ln() * COST_SCALE_SMOOTHING)
                .exp();
        }
        let borrowed = (bits - budget).clamp(0., self.planned * LOAN_OVERRUN);
        self.outstanding += borrowed;
        self.per_frame = self.outstanding / self.payback_frames;
        self.planned = 0.;
        self.estimate = 0.;
    }

    /// The frame was not coded after all (a re-code plans it again).
    pub fn cancel(&mut self) {
        self.planned = 0.;
        self.estimate = 0.;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loan_is_scheduled_and_repaid_over_the_payback() {
        let mut loan = RefinementLoan::new(10.);
        assert_eq!(loan.plan(2000.), 2000. * INITIAL_COST_SCALE);
        // Ordinary part predicted 500, budget 600; the frame took 1600.
        loan.settle(1600., (500., 600.), false);
        assert_eq!(loan.outstanding(), 1000.);
        assert_eq!(loan.repayment(), 100.);
        for _ in 0..10 {
            loan.settle(400., (0., 0.), true);
        }
        assert_eq!(loan.outstanding(), 0.);
        assert_eq!(loan.repayment(), 0.);
    }

    #[test]
    fn the_cost_scale_follows_real_refinement_costs() {
        let mut loan = RefinementLoan::new(10.);
        loan.plan(1000.);
        // Refinement cost 1000 beyond the ordinary prediction: ratio 1.
        loan.settle(1500., (500., 500.), false);
        let learnt = loan.cost_scale();
        assert!(learnt < INITIAL_COST_SCALE && learnt > 1.);
    }

    #[test]
    fn an_overrun_beyond_the_loan_is_left_to_the_correction() {
        let mut loan = RefinementLoan::new(10.);
        let planned = loan.plan(1000.);
        loan.settle(10_000., (500., 500.), false);
        assert_eq!(loan.outstanding(), planned * LOAN_OVERRUN);
    }
}
