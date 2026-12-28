//! How a default controller chooses the temporal structure
//! (`RateControl::plan_structure`): the learned structure choice
//! (`structure_model.rs`, reading `structure_features.rs`) at the encoder's
//! section boundaries, with the measurement force (`structure_force.rs`)
//! over it where one is set. One chooser serves the single-layer controller
//! and the spatial one (which reads its base layer's engine), so every
//! stream under rate control chooses its structure the same way.
//!
//! The boundary's answer and its allocation (cadence depth, base-layer
//! cadence share, flat leaf penalty) are decided together and hold until the next boundary: a
//! forced pattern (the span's or the rest's) with the force's allocation
//! where the boundary admitted it, else the configured one, never the
//! learned option's; a learned answer with its option's allocation, unless
//! an allocation-only span forces one.

use super::structure_explore::Explore;
use super::structure_features::{self, EnteringState, StructureFeatures};
use super::structure_force::StructureForce;
use super::structure_model::StructureModel;
use crate::params::RateParams;
use crate::rate_control::api::{FrameParams, StructureChoice, StructureOptions};
use crate::rate_control::{LevelEngine, RateControlError};

/// The structure choice of one default controller.
#[derive(Debug)]
pub(crate) struct StructureChooser {
    /// A forced structure choice (`rate.structure_force`, measurement).
    force: Option<StructureForce>,
    /// The cadence depth and the ladder's base cadence share as configured.
    configured: (f64, f64),
    /// The preset's exchange rate (`rate.compute_weight`), in force where the
    /// caller sets none (`RateControlConfig::compute_weight`).
    preset_weight: f32,
    /// The allocation the last boundary's answer carries.
    allocation: (f64, f64),
    /// Whether the allocation's depth was chosen (forced, or a learned
    /// option's) rather than configured (`LevelEngine::set_depth_scale`).
    depth_chosen: bool,
    /// The flat cadence's leaf penalty as configured, and the one the last
    /// boundary's answer carries (a forced span's or a learned option's).
    configured_leaf: f64,
    leaf: f64,
    model: StructureModel,
    features: Box<StructureFeatures>,
    /// The picture of the inputs the model's last decision read.
    decision_picture: Option<u64>,
    /// What the last boundary's answer applied, for the trace.
    in_force: InForce,
    /// [`Self::set_quality_led`].
    quality_led: bool,
}

/// What a boundary's answer applied (the rate log's `sf_in_force`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InForce {
    /// A learned option, by its index in the table's options.
    Learned(usize),
    /// The encoder's own choice: no learned choice yet, or a held one the
    /// boundary no longer offers.
    Encoder,
    /// A measurement force's pattern or allocation (`rate.structure_force*`).
    Forced,
}

impl InForce {
    /// The trace's value: the option index, -1 for the encoder's own
    /// choice, -2 for a force.
    #[expect(clippy::cast_precision_loss, reason = "a small option index")]
    fn value(self) -> f64 {
        match self {
            Self::Learned(index) => index as f64,
            Self::Encoder => -1.,
            Self::Forced => -2.,
        }
    }
}

impl StructureChooser {
    /// The chooser `params` set up, for a controller whose engine is `rc`.
    ///
    /// # Errors
    ///
    /// A fold set (`rate.structure_model_fold`) the build's table does not
    /// hold: a held-out measurement must not silently score the shipped set.
    pub(crate) fn new(params: &RateParams, rc: &LevelEngine) -> Result<Self, RateControlError> {
        // Rounded: the parameters are small set indices and counts.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (set, allowed, dwell) = (
            params.structure_model_fold.round() as usize,
            params.structure_model_options.round() as u32,
            params.structure_model_dwell.round() as u64,
        );
        let explore = Explore::of(
            params.structure_explore_seed,
            params.structure_explore_stay,
            params.structure_explore_flat,
            params.structure_explore_greedy,
        );
        let force = StructureForce::of(params);
        if explore.is_some() && force.is_some() {
            // A force overrides the draw, so the logged probability would
            // not be the applied option's (Gemini review 2026-12-11, B2.2).
            return Err(RateControlError(
                "rate.structure_explore_seed cannot be combined with rate.structure_force*",
            ));
        }
        let model = StructureModel::new(set, allowed, dwell, params.compute_weight, explore)
            .ok_or(RateControlError(
                "rate.structure_model_fold names a tree set this build does not hold",
            ))?;
        let configured = (rc.depth_scale, rc.base_cadence());
        Ok(Self {
            force,
            configured,
            preset_weight: params.compute_weight,
            allocation: configured,
            depth_chosen: false,
            configured_leaf: rc.leaf_penalty(),
            leaf: rc.leaf_penalty(),
            model,
            features: Box::new(StructureFeatures::new(params)),
            decision_picture: None,
            in_force: InForce::Encoder,
            quality_led: false,
        })
    }

    /// The caller's exchange rate (`RateControlConfig::compute_weight`;
    /// `None`: the preset's), from the next decision point on.
    pub(crate) fn set_compute_weight(&mut self, weight: Option<f64>) {
        #[expect(clippy::cast_possible_truncation, reason = "a small rate")]
        let k = weight.map_or(self.preset_weight, |w| w as f32);
        self.model.set_compute_weight(k);
    }

    /// Whether the stream holds a quality (`RateControlConfig::quality_quantizer`)
    /// rather than spending a budget. The trees were fitted at set bitrates, where a
    /// deeper cycle on a still scene is paid for out of the same budget; at a
    /// held quality it only adds bits (static clips at 5 pictures/s: base pictures
    /// of 63 KB where a fixed quantizer spends 11 KB). The encoder's own
    /// pattern and the configured allocation then hold, as at a fixed quantizer.
    pub(crate) fn set_quality_led(&mut self, quality_led: bool) {
        if self.quality_led != quality_led {
            self.quality_led = quality_led;
            self.resized();
        }
    }

    /// Plan the picture about to be planned on `rc` at the allocation the last
    /// boundary's answer carries.
    pub(crate) fn apply_allocation(&self, rc: &mut LevelEngine) {
        rc.set_depth_scale(self.allocation.0, self.depth_chosen);
        rc.set_base_cadence(self.allocation.1);
        rc.set_leaf_penalty(self.leaf);
    }

    /// An input advanced by `interval` seconds (none known: zero); the one
    /// before it was `held` (none of its pictures was computed).
    pub(crate) fn input_advanced(&mut self, held: bool, interval: f64) {
        self.features.input_advanced(held, interval);
    }

    /// The picture `frame` is planned: `picture` on the clock the structure
    /// offers count in, `distance` its primary reference's distance on it.
    pub(crate) fn computed(
        &mut self,
        frame: &FrameParams<'_>,
        picture: u64,
        distance: Option<u64>,
    ) {
        self.features.computed(frame, picture, distance);
    }

    /// The picture planned last on `rc` is kept at `bits`.
    pub(crate) fn kept(&mut self, bits: u64, rc: &LevelEngine) {
        self.features
            .kept(bits, rc.stats().plan.predicted_bits, rc.learned_inputs());
    }

    /// The coded picture size changed without a key: a learned choice does
    /// not carry across it (the encoder's choice at the configured allocation
    /// holds until the next decision point); the inputs' averages carry, as
    /// the size model's do, being per sample.
    pub(crate) fn resized(&mut self) {
        self.model.reset();
        self.features.resized();
        self.allocation = self.forced_allocation().unwrap_or(self.configured);
        // The configured depth itself, not the engine's inherited still-scene one.
        self.depth_chosen = self.forced_depth() || self.quality_led;
        self.leaf = self.forced_leaf().unwrap_or(self.configured_leaf);
    }

    /// The force's allocation where the last boundary admitted its span.
    fn forced_allocation(&self) -> Option<(f64, f64)> {
        let (depth, share) = self.configured;
        self.force
            .and_then(|force| force.allocation())
            .map(|(d, s, _)| (d.unwrap_or(depth), s.unwrap_or(share)))
    }

    /// The leaf penalty the force's admitted span sets, if any.
    fn forced_leaf(&self) -> Option<f64> {
        self.force
            .and_then(|force| force.allocation())
            .and_then(|(_, _, leaf)| leaf)
    }

    /// Whether the force's admitted span sets the depth.
    fn forced_depth(&self) -> bool {
        self.force
            .and_then(|force| force.allocation())
            .is_some_and(|(depth, _, _)| depth.is_some())
    }

    /// The answer at the boundary `options` describes, with `rc` the engine
    /// whose budget the inputs read and `entering` the controller's state as
    /// its rate log reports it at this input.
    pub(super) fn plan(
        &mut self,
        options: &StructureOptions<'_>,
        rc: &LevelEngine,
        entering: &EnteringState,
    ) -> StructureChoice {
        if self.quality_led && self.force.is_none() {
            return StructureChoice::EncoderChoice;
        }
        // Read only where a decision is taken (the encoder's own section
        // boundaries): a flat stream offers a choice at every picture.
        let x = self.features.decision_point(options).then(|| {
            self.features
                .read(options, rc.last_budget / rc.pixels, entering)
        });
        let before = self.model.decision().map(|d| d.id);
        let answer_learned = self.model.choose(options, x.as_ref());
        if self.model.decision().map(|d| d.id) != before {
            // the picture of the inputs this decision read
            self.decision_picture = self.features.last().map(|(picture, _)| picture);
        }
        let forced = self.force.as_mut().map(|force| force.choose(options));
        let forced_allocation = self.forced_allocation();
        let forced_depth = self.forced_depth();
        let forced_pattern = matches!(forced, Some(StructureChoice::Pattern { .. }));
        let learned = self.model.allocation();
        // A negative depth is the engine's own (configured, with its inherited
        // depth on still scenes), not a chosen one.
        let learned_allocation = learned
            .map(|(depth, share, _)| (if depth < 0. { self.configured.0 } else { depth }, share));
        let learned_depth_chosen = learned.is_some_and(|(depth, _, _)| depth >= 0.);
        let learned_leaf = learned.and_then(|(_, _, leaf)| leaf);
        let (answer, allocation, depth_chosen) = match forced {
            Some(forced @ StructureChoice::Pattern { .. }) => (
                forced,
                forced_allocation.unwrap_or(self.configured),
                forced_depth,
            ),
            _ => (
                answer_learned,
                forced_allocation
                    .or(learned_allocation)
                    .unwrap_or(self.configured),
                if forced_allocation.is_some() {
                    forced_depth
                } else {
                    learned_depth_chosen
                },
            ),
        };
        self.allocation = allocation;
        self.depth_chosen = depth_chosen;
        // The leaf follows the allocation it belongs to: a forced span's,
        // else a learned option's, else the configured one.
        self.leaf = if forced_pattern || forced_allocation.is_some() {
            self.forced_leaf()
        } else {
            learned_leaf
        }
        .unwrap_or(self.configured_leaf);
        self.in_force = if forced_pattern || forced_allocation.is_some() {
            InForce::Forced
        } else {
            self.model
                .applied_index()
                .map_or(InForce::Encoder, InForce::Learned)
        };
        answer
    }

    /// The rate log's columns: the last decision the trees scored, latched
    /// together (its identity, picture, inputs, offer, admitted options,
    /// slope and winner; `sf_decision` -1 before the first), and what the
    /// last boundary applied after the final selection (`sf_in_force`: the
    /// learned option's index, -1 the encoder's own choice, -2 a force).
    pub(crate) fn debug_state(&self, state: &mut Vec<(&'static str, f64)>) {
        #[expect(clippy::cast_precision_loss, reason = "small counts and indices")]
        let index = |value: Option<usize>| value.map_or(-1., |index| index as f64);
        let decision = self.model.decision();
        #[expect(clippy::cast_precision_loss, reason = "a decision count")]
        state.push(("sf_decision", decision.map_or(-1., |d| d.id as f64)));
        #[expect(clippy::cast_precision_loss, reason = "a frame index")]
        state.push((
            "sf_picture",
            self.decision_picture.map_or(-1., |p| p as f64),
        ));
        state.push(("sf_choice", index(decision.and_then(|d| d.winner))));
        state.push(("sf_in_force", self.in_force.value()));
        state.push(("sf_offered", decision.map_or(0., |d| f64::from(d.offered))));
        state.push((
            "sf_admitted",
            decision.map_or(0., |d| f64::from(d.admitted)),
        ));
        state.push(("sf_k", decision.map_or(f64::NAN, |d| f64::from(d.k))));
        // The measurement policy's LATCHED probability of the option applied
        // at the last decision point: the draw's (one observation per draw:
        // a boundary offered again re-applies the cached answer and carries
        // the same value), 1 where a dwell held it; NaN where the policy is
        // off or the option is not applied (the encoder's own choice, a held
        // option the boundary no longer offers). Readers take it once per
        // decision id, on the input the decision was applied on.
        let applied = matches!(self.in_force, InForce::Learned(_));
        state.push((
            "sf_explore_prob",
            self.model
                .step_probability()
                .filter(|_| applied)
                .map_or(f64::NAN, f64::from),
        ));
        let inputs = decision.map_or([f32::NAN; structure_features::INPUTS], |d| d.inputs);
        state.extend(
            structure_features::NAMES
                .iter()
                .zip(inputs)
                .map(|(&name, value)| (name, f64::from(value))),
        );
    }

    /// The allocation the last boundary's answer carries (tests).
    #[cfg(test)]
    pub(crate) fn allocation(&self) -> (f64, f64) {
        self.allocation
    }

    /// The configured allocation (tests).
    #[cfg(test)]
    pub(crate) fn configured(&self) -> (f64, f64) {
        self.configured
    }

    /// The learned option's allocation in force (tests).
    #[cfg(test)]
    pub(crate) fn model_allocation(&self) -> Option<(f64, f64, Option<f64>)> {
        self.model.allocation()
    }
}
