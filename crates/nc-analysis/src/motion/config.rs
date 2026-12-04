//! The motion search's settings ([`SearchConfig`]): how much each superblock is
//! searched, the zero-vector gates choosing its path, the predictive search's settings
//! (`predict.rs`) and the HME seed candidates; the encoder registers them as
//! `analysis.*` params. The search itself is `motion.rs` and its submodules.

use super::{
    HME_RANGE_X, HME_RANGE_Y, MAX_PREDICT_RADIUS, MAX_PREDICT_STEPS, MAX_WINDOW_HALF_HEIGHT,
    MAX_WINDOW_HALF_WIDTH,
};
use crate::gate_net::GateNetConfig;
use crate::linear_threshold::LinearThreshold;
#[cfg(doc)]
use crate::linear_threshold::noise_feature;
use crate::mv::Mv;
use crate::preanalysis::PreAnalysis;

/// How much the search does per SB. The default is SVT M12's search;
/// lighter settings trade vector quality for speed, for codecs that need
/// less (registered as `analysis.*` params in the encoder).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SearchConfig {
    /// Full-pel window half-width: x in `-w..=w-1` around the HME result
    /// (1..=[`MAX_WINDOW_HALF_WIDTH`]).
    pub window_half_width: i16,
    /// Full-pel window half-height: y in `-h..=h` (0..=[`MAX_WINDOW_HALF_HEIGHT`]).
    pub window_half_height: i16,
    /// The full-pel window stops after its centre when the SB's match
    /// there as the scene has it (`scene_match.rs`), a level SAD per
    /// visible level sample, is below this (0: never stops early).
    pub window_exit_per_sample: f32,
    /// HME window half-width, quarter-resolution samples (1..=[`HME_RANGE_X`]).
    pub hme_range_x: i16,
    /// HME window half-height, quarter-resolution samples (0..=[`HME_RANGE_Y`]).
    pub hme_range_y: i16,
    /// Half-resolution refinement of the HME vector (SVT's level 1).
    pub hme_level1: bool,
    /// Level 1 runs only on frames whose mean 8x8 luma variance is below
    /// this (SVT M12 flat IPP: 1000); infinite: on every frame.
    pub hme_level1_max_variance: f32,
    /// Extra full-pel positions for SBs with mixed motion.
    pub mixed_motion: bool,
    /// Quadrants whose best match after the window, as the scene has it (a
    /// level SAD per level sample), is not below this search their own
    /// vector (`quadrant.rs`); infinite: off.
    pub quadrant_min_per_sample: f32,
    /// zz SAD gates choosing each SB's search path.
    pub gates: ZeroVectorGates,
    /// The linear shift (`linear_threshold.rs`) on the scale of `gates`:
    /// each gate is multiplied by `max(0, 1 + shift)`, with features
    /// [`ZERO_GATE_FEATURES`]; frame-constant terms are in its bias.
    /// `None` is the fixed gates.
    pub zero_gate_shift: Option<LinearThreshold<ZERO_GATE_FEATURES>>,
    /// The linear shift added to `window_exit_per_sample` (clamped at
    /// 0), with features [`WINDOW_EXIT_FEATURES`]; frame-constant terms are
    /// in its bias. `None` is the fixed exit.
    pub window_exit_shift: Option<LinearThreshold<WINDOW_EXIT_FEATURES>>,
    /// The zero-gate network's settings (`gate_net.rs`).
    pub gate_net: GateNetConfig,
    /// The predictive search's settings (`predict.rs`).
    pub predict: PredictConfig,
    /// The full-pel window of mostly static superblocks (`static_cells.rs`).
    pub static_cells: StaticCellConfig,
    /// SAD per bit of vector cost in the predictive search's comparisons
    /// (the square root of the frame's λ; 0: vectors are free). Set per
    /// frame by the encoder.
    pub mv_cost_per_bit: f32,
}

/// The predictive search's settings (`predict.rs`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PredictConfig {
    /// Superblocks on the hierarchical path take the predictive search
    /// instead of HME and the full-pel window.
    pub enabled: bool,
    /// The descent ring radius (0..=[`MAX_PREDICT_RADIUS`]; 0: the cross
    /// of the four nearest positions).
    pub radius: i16,
    /// The most descent rings (0..=[`MAX_PREDICT_STEPS`]).
    pub steps: u8,
    /// The trigger: the recovery runs where the 64x64 SAD per luma sample
    /// is above this times the neighbourhood's.
    pub trigger: f32,
    /// The floor: a 64x64 SAD per luma sample at or below this never
    /// triggers.
    pub floor_per_sample: f32,
    /// The recovery ends with the full-pel window around the walk's vector
    /// (else a descent from it).
    pub window: bool,
    /// The largest factor the reference distance scales the descent's
    /// steps and the walk's position budget by (1: no scaling); a
    /// distance-4 frame's vectors are about four times a distance-1
    /// frame's.
    pub distance_scale: u32,
    /// The frame's reference distance (set per frame by the analyzer).
    pub distance: u32,
    /// The audit (`predict.rs`, "Audit").
    pub audit: AuditConfig,
    /// Diagnostic: every superblock on the hierarchical path runs both
    /// searches, records them in [`SbStats::compare`], and keeps the one
    /// `enabled` names (the stream is that search's).
    pub compare: bool,
}

impl Default for PredictConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            radius: 1,
            steps: 2,
            trigger: PREDICT_TRIGGER,
            floor_per_sample: PREDICT_FLOOR_PER_SAMPLE,
            window: true,
            distance_scale: 1,
            distance: 1,
            audit: AuditConfig::default(),
            compare: false,
        }
    }
}

/// Features of [`SearchConfig::zero_gate_shift`]: the source noise
/// ([`noise_feature`]) and the share of the SB's causal neighbours whose
/// vector is not zero (in [0, 1]).
pub const ZERO_GATE_FEATURES: usize = 2;
/// Features of [`SearchConfig::window_exit_shift`]: the source noise
/// ([`noise_feature`]).
pub const WINDOW_EXIT_FEATURES: usize = 1;

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            window_half_width: MAX_WINDOW_HALF_WIDTH,
            window_half_height: MAX_WINDOW_HALF_HEIGHT,
            window_exit_per_sample: 0.0,
            hme_range_x: HME_RANGE_X,
            hme_range_y: HME_RANGE_Y,
            hme_level1: true,
            hme_level1_max_variance: f32::INFINITY,
            mixed_motion: true,
            quadrant_min_per_sample: f32::INFINITY,
            gates: ZeroVectorGates::default(),
            zero_gate_shift: None,
            window_exit_shift: None,
            gate_net: GateNetConfig::default(),
            predict: PredictConfig::default(),
            static_cells: StaticCellConfig::default(),
            mv_cost_per_bit: 0.0,
        }
    }
}

/// Where a superblock's full-pel window shrinks to its centre and the zero
/// vector because most of its 16x16 cells are static (`static_cells.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StaticCellConfig {
    /// The least share of a superblock's 16x16 cells that pre-analysis finds
    /// static for its window to shrink; `None`: off.
    pub min_share: Option<f32>,
    /// On every inter frame; otherwise on disposable frames only.
    pub every_frame: bool,
    /// This frame is disposable: no later frame references it (set per
    /// frame by the encoder).
    pub disposable: bool,
}

impl StaticCellConfig {
    /// The least static share at which this frame's windows shrink, if
    /// they do on this frame.
    pub(crate) fn frame_min_share(self) -> Option<f32> {
        self.min_share
            .filter(|_| self.every_frame || self.disposable)
    }
}

/// The predictive search's audit settings (`predict.rs`, "Audit").
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AuditConfig {
    /// On audited frames a share of the superblocks also runs the
    /// hierarchical search.
    pub enabled: bool,
    /// This frame is audited (a base frame; set per frame by the encoder).
    pub frame: bool,
    /// The share of superblocks audited on this frame (set per frame by
    /// the analyzer from its audit state).
    pub share: f32,
    /// The audit lattice's phase (set per frame by the analyzer).
    pub phase: u32,
}

/// The predictive search's default trigger: the design hand-over's medium
/// value (fitted on the whole pool offline, a starting value).
pub const PREDICT_TRIGGER: f32 = 1.25;
/// The predictive search's default floor, a luma SAD per sample: the
/// design hand-over's starting value (4 per sample), below which a match is
/// at the level of noise and coding error at the benchmark's rates.
pub const PREDICT_FLOOR_PER_SAMPLE: f32 = 4.0;

impl SearchConfig {
    /// Whether a frame with pre-analysis `pre` runs HME level 1
    /// ([`level1_enabled`]).
    pub(crate) fn runs_level1(&self, pre: &PreAnalysis) -> bool {
        self.hme_level1
            && (self.hme_level1_max_variance.is_infinite()
                || pre.mean_variance() < self.hme_level1_max_variance)
    }

    /// Whether a superblock's search reads the frame-level values of this
    /// frame's pre-analysis (the level-1 variance gate, the zero-gate
    /// network's static share), which exist only once every row is
    /// measured: the search then cannot run right behind pre-analysis
    /// ([`RowSearch`]).
    #[must_use]
    pub fn reads_frame_preanalysis(&self) -> bool {
        (self.hme_level1 && self.hme_level1_max_variance.is_finite())
            || self.gate_net.record_inputs
            || self.gate_net.network.is_some()
    }

    /// This config with the windows clamped to the supported range.
    #[must_use]
    pub fn clamped(self) -> Self {
        Self {
            window_half_width: self.window_half_width.clamp(1, MAX_WINDOW_HALF_WIDTH),
            window_half_height: self.window_half_height.clamp(0, MAX_WINDOW_HALF_HEIGHT),
            hme_range_x: self.hme_range_x.clamp(1, HME_RANGE_X),
            hme_range_y: self.hme_range_y.clamp(0, HME_RANGE_Y),
            predict: PredictConfig {
                radius: self.predict.radius.clamp(0, MAX_PREDICT_RADIUS),
                steps: self.predict.steps.min(MAX_PREDICT_STEPS),
                ..self.predict
            },
            ..self
        }
    }

    pub(super) fn window_x(self) -> std::ops::RangeInclusive<i16> {
        -self.window_half_width..=self.window_half_width - 1
    }

    pub(super) fn window_y(self) -> std::ops::RangeInclusive<i16> {
        -self.window_half_height..=self.window_half_height
    }

    pub(super) fn in_window(self, offset: Mv) -> bool {
        self.window_x().contains(&offset.x) && self.window_y().contains(&offset.y)
    }
}

/// Thresholds on an SB's zero-vector level SAD per level sample choosing
/// its search path (step 1 of the module notes). Raising them sends more
/// SBs down the cheaper paths.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZeroVectorGates {
    /// Below this the SB is static: no search.
    pub static_per_sample: f32,
    /// Below this the full-pel window is one position at zero.
    pub one_position_per_sample: f32,
    /// Below this HME is skipped and the window centres on zero.
    pub skip_hme_per_sample: f32,
    /// What the thresholds judge: the SB average or its worst cell.
    pub cell: GateCell,
}

impl Default for ZeroVectorGates {
    fn default() -> Self {
        Self {
            static_per_sample: STATIC_SAD_PER_SAMPLE,
            one_position_per_sample: ONE_POSITION_SAD_PER_SAMPLE,
            skip_hme_per_sample: SKIP_HME_SAD_PER_SAMPLE,
            cell: GateCell::default(),
        }
    }
}

impl ZeroVectorGates {
    /// Whether any SAD can be under a gate: none is under one at 0.
    pub(super) fn any_open(&self) -> bool {
        [
            self.static_per_sample,
            self.one_position_per_sample,
            self.skip_hme_per_sample,
        ]
        .iter()
        .any(|&gate| gate > 0.0)
    }

    /// Scale the three thresholds by `factor` (the linear gate shift).
    pub(super) fn scale(&mut self, factor: f32) {
        self.static_per_sample *= factor;
        self.one_position_per_sample *= factor;
        self.skip_hme_per_sample *= factor;
    }
}

/// What the zero-vector gates judge (module doc, step 1). A cell's verdict
/// does not depend on the SB size: an SB-wide average dilutes a small mover
/// with the still area around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GateCell {
    /// The SB's average zero-vector SAD per sample (SVT-AV1's 64x64 test).
    #[default]
    Superblock,
    /// The worst 16x16 block's.
    Block16,
    /// The worst 8x8 block's.
    Block8,
    /// The worst 8x8 block's among those pre-analysis finds moving: its
    /// noise-relative test (`preanalysis.rs`: the SAD against the difference
    /// noise alone gives, each 4x4 quarter and chroma block on its own), so
    /// camera noise does not read as motion and a small mover does; an SB
    /// with no moving block is static.
    Noise,
}

impl GateCell {
    /// The cell for `analysis.zero_gate_cell`: a side of 8 or 16 samples,
    /// 64 (or more) for the SB, below 8 the noise-relative blocks.
    #[must_use]
    pub fn from_side(side: f32) -> Self {
        if side >= 64.0 {
            Self::Superblock
        } else if side >= 16.0 {
            Self::Block16
        } else if side >= 8.0 {
            Self::Block8
        } else {
            Self::Noise
        }
    }
}

/// Zero-vector level SAD per level sample below which an SB is static by
/// default: no search. SVT's `me_static_b64_th` (4096 for 64x64) is 1 per
/// luma pixel; the gates were 1, 4/3 and 2 in the luma reading this
/// replaced, and each is that limit re-expressed exactly at the noise
/// floor, where that reading counted a level SAD twice up to an eighth of
/// the static limit and once beyond: X / 2 for X <= 1, X - 1/2 above
/// (docs/handoff/static-detect.md "The level is the unit").
pub const STATIC_SAD_PER_SAMPLE: f32 = 0.5;
/// Zero-vector level SAD per level sample below which HME is skipped by
/// default (SVT: 8192 for 64x64, 2 per luma pixel).
pub const SKIP_HME_SAD_PER_SAMPLE: f32 = 1.5;
/// Zero-vector level SAD per level sample below which the full-pel window
/// is one position by default (SVT: 5461 for 64x64, 4/3 per luma pixel).
pub const ONE_POSITION_SAD_PER_SAMPLE: f32 = 5.0 / 6.0;

/// Which extra HME centres are tried (one quarter-resolution SAD each); the
/// window centres on the best of zero and these. Measured (60 frames, final
/// 8x8 SAD): both together -7% on bodycam (either alone about -6%), no
/// change on pan, crowd or handheld; they also let steadily accelerating
/// motion be followed beyond the window.
pub const SEED_CANDIDATES: SeedCandidates = SeedCandidates {
    temporal: true,
    global: true,
};

/// Extra HME centre candidates.
#[derive(Debug, Clone, Copy)]
pub struct SeedCandidates {
    /// Last frame's HME vector for this SB.
    pub temporal: bool,
    /// Last frame's camera motion at this SB's centre.
    pub global: bool,
}
