//! Motion estimation of an input frame, following SVT-AV1 real-time M12
//! (`docs/reference/svt-av1-m12-rtc.md` §1; `docs/ARCHITECTURE.md` §2).
//!
//! Per 64x64 superblock (SB), against the reference (its reconstruction at
//! full resolution, its source's levels in the hierarchical search):
//!
//! 1. **Zero-vector gates.** The SB's zero-vector change (the scene's own,
//!    from pre-analysis: `zero_sads.rs`) decides how much searching it
//!    gets. It is a level SAD per level sample (the level is the unit,
//!    `scene_change.rs`), and so are the gates:
//!    - below [`STATIC_SAD_PER_SAMPLE`] (or every 8x8 block static in
//!      pre-analysis): static bypass, zero vector, no search at all;
//!    - below [`SKIP_HME_SAD_PER_SAMPLE`]: no hierarchical search, the
//!      full-pel search centres on zero;
//!    - below [`ONE_POSITION_SAD_PER_SAMPLE`]: the full-pel search
//!      collapses to the centre position alone.
//!
//!    Pre-analysis's static map is kept alongside SVT's test (1 per luma
//!    pixel there): sensor noise alone often exceeds it on camera content,
//!    where the noise-aware map still recognises still blocks.
//!
//!    With [`GateCell`] other than the SB (`analysis.zero_gate_cell`), an SB
//!    whose average passes a gate is judged by its worst cell instead (that
//!    cell size's maximum alone, read from the scene SADs in place), so a
//!    small mover on a still background is not averaged
//!    away by the still area around it and one motion gets one verdict
//!    whatever the SB size (scene-sanity 2026-11-22: 160 small movers over
//!    still paving gave many movers the zero vector unsearched).
//! 2. **Hierarchical search (HME)**: at quarter resolution the SB (16x16
//!    there) is searched exhaustively over [`HME_RANGE_X`] x [`HME_RANGE_Y`]
//!    (by default; [`SearchConfig`] can narrow it) around the centre, on
//!    every other row, one SAD-scan call per row of positions; the centre
//!    is the best of zero, last frame's vector for this SB and the camera
//!    motion (see [`SEED_CANDIDATES`]). An 8x3 refinement at half
//!    resolution follows (HME level 1). Both live in `level_search.rs`:
//!    they read levels only.
//! 3. **Full-pel refinement** at full resolution over a tiny 8x3 window
//!    around the HME result, plus a few predictor vectors (neighbouring SBs,
//!    last frame; more for SBs with mixed motion). One kernel call per
//!    position measures every square block from 8x8 to 64x64 (85 per SB, on
//!    every other row) and keeps each block's own best vector.
//!
//! Per SB it also records the best SAD at each block size (`me_dist` in
//! SVT) and the variance of its 8x8 SADs (`me_8x8_cost_variance`), which
//! later decisions (partitioning, intra gating, rate control) use.
//!
//! Vectors are whole luma samples; sub-pel refinement is a codec concern
//! and happens later, against reconstructed references. Live camera input
//! has no scene cuts; the zz gates cost one SAD per SB on still areas.

use nc_common::{Plane, PlaneView, SourcePlane};
use nc_dsp::{Dsp, GridBest, GridRows, prefetch_block};

use crate::gate_net::{GateEvidence, GateInputs, GateNetConfig};
use crate::global::GlobalMotion;
use crate::grid::Grid;
use crate::linear_threshold::{LinearThreshold, noise_feature};
use crate::link::DistanceRatio;
use crate::mv::Mv;
use crate::preanalysis::PreAnalysis;

mod level_search;
mod predict;
mod quadrant;
mod row_search;
mod scene_match;
mod zero_sads;
use level_search::LevelSearch;
pub(crate) use level_search::search_levels;
use predict::PositionCounts;
pub use predict::{
    AUDIT_FLOOR, AUDIT_RAISE_RATE, AUDIT_WIN_MARGIN, AuditState, MAX_DISTANCE_SCALE,
    MAX_PREDICT_RADIUS, MAX_PREDICT_STEPS, PredictStage,
};
pub use row_search::{RowSearch, search_fetch};
use zero_sads::JudgedSads;

/// Superblock edge, luma samples.
pub const SB: usize = 64;
/// Smallest block the search reports, luma samples.
pub const BLOCK: usize = 8;
/// 8x8 blocks per SB edge.
const BLOCKS_PER_SB: usize = SB / BLOCK;
/// Level samples of an 8x8 block: what a scene SAD sums over
/// (`scene_change.rs`).
const LEVEL_SAMPLES: usize = crate::scene_change::LEVEL_SAMPLES as usize;
/// `SB` as a power of two.
pub(crate) const SB_LOG2: u8 = 6;
const _: () = assert!(1 << SB_LOG2 == SB);
/// Pyramid scale of the HME level (quarter resolution).
pub const HME_SCALE: i16 = 4;
/// SB edge at the HME level.
pub(crate) const HME_BLOCK: usize = SB / HME_SCALE as usize;

/// Largest HME window half-width, in quarter-resolution samples (±64
/// luma); the default.
pub const HME_RANGE_X: i16 = 16;
/// Largest HME window half-height, in quarter-resolution samples (±16
/// luma); the default: the window is 33x9 positions, as SVT's distance-1
/// window at M12 (32x8). Larger vertical motion is reached through the
/// window centre (last frame's vector or the camera motion) once it has
/// been seen.
pub const HME_RANGE_Y: i16 = 4;
/// Positions per row of the largest HME window.
const HME_ROW_POSITIONS: usize = 2 * HME_RANGE_X as usize + 1;
/// Half-resolution refinement window: x in -4..=3, y in -1..=1 half-res
/// samples (8x3, as SVT's level 1).
const L1_RANGE_X: i16 = 4;
const L1_RANGE_Y: i16 = 1;
const L1_ROW_POSITIONS: usize = 2 * L1_RANGE_X as usize;
const L1_ROWS: usize = 2 * L1_RANGE_Y as usize + 1;
/// The half-resolution region every level-1 window position of an SB reads.
const L1_REGION_WIDTH: usize = HALF_BLOCK + L1_ROW_POSITIONS - 1;
const L1_REGION_HEIGHT: usize = HALF_BLOCK + L1_ROWS - 1;
/// SB edge at half resolution.
const HALF_BLOCK: usize = SB / 2;
/// An SB has mixed motion when its best single-vector SAD exceeds this
/// multiple of the sum of its 8x8 blocks' own bests. Measured (60 frames):
/// at 2, about 50 of 240 SBs per frame on crowd and 35 on bodycam qualify,
/// for -2% and -0.5% final 8x8 SAD; pan and static CCTV, under 5 SBs.
/// Provisional.
const MIXED_MOTION_FACTOR: u32 = 2;
/// Rows the full-pel grid reads (see `GridRows`): every other row, as SVT
/// does for its subsampled searches. Measured on the Orin (5 clips): motion
/// 26-29% faster; exact final 8x8 SAD of the chosen vectors 1-4% higher.
const GRID_ROWS: GridRows = GridRows::Even;
/// Largest full-pel window half-width (SVT M12's 8x3 window: x in -4..=3).
pub const MAX_WINDOW_HALF_WIDTH: i16 = 4;
/// Largest full-pel window half-height (y in -1..=1).
pub const MAX_WINDOW_HALF_HEIGHT: i16 = 1;
/// Largest full-resolution vector component: the HME reach plus the
/// full-pel window. Full-resolution candidates that reach past the frame
/// copies' border are measured on a gathered copy ([`Level::gathered`]).
pub const FINE_LIMIT: i16 = HME_REACH + MAX_WINDOW_HALF_WIDTH;
/// Largest vector component the HME finds, in luma samples.
const HME_REACH: i16 = HME_LIMIT * HME_SCALE;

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
            mv_cost_per_bit: 0.0,
        }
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

    fn window_x(self) -> std::ops::RangeInclusive<i16> {
        -self.window_half_width..=self.window_half_width - 1
    }

    fn window_y(self) -> std::ops::RangeInclusive<i16> {
        -self.window_half_height..=self.window_half_height
    }

    fn in_window(self, offset: Mv) -> bool {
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
    fn any_open(&self) -> bool {
        [
            self.static_per_sample,
            self.one_position_per_sample,
            self.skip_hme_per_sample,
        ]
        .iter()
        .any(|&gate| gate > 0.0)
    }

    /// Scale the three thresholds by `factor` (the linear gate shift).
    fn scale(&mut self, factor: f32) {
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

/// Best vector and SAD of one block, against the reconstruction the frame
/// is predicted from.
///
/// The SADs of this struct, [`AggregatedBlock`] and [`SbStats`] are stored
/// as plain integers, which the search computes with, and are private to
/// the crate: a reader outside it takes them typed, as
/// [`ResidualSad`](crate::views::ResidualSad), from the accessor of the
/// field's name (`views.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MotionBlock {
    /// Vector, in luma samples.
    pub mv: Mv,
    /// SAD at `mv`.
    pub(crate) sad: u32,
}

/// One block of a 16x16, 32x32 or 64x64 field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AggregatedBlock {
    /// Best single vector for the whole block.
    pub mv: Mv,
    /// SAD of the whole block at `mv`.
    pub(crate) whole_sad: u32,
    /// Sum of the four children's best SADs: the cost if each child keeps
    /// its own vector. `whole_sad` close to it means the area moves as one.
    pub(crate) split_sad: u32,
}

/// A 16x16, 32x32 or 64x64 field.
#[derive(Debug, Clone, PartialEq)]
pub struct AggregatedField {
    /// Block edge in luma samples (16, 32 or 64).
    pub size: usize,
    /// Per-block results.
    pub blocks: Grid<AggregatedBlock>,
}

/// How an SB was searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SbSearch {
    /// Static bypass: zero vector, no search.
    #[default]
    Static,
    /// Full-pel search at the zero centre only (zz SAD tiny).
    OnePosition,
    /// Full-pel window around zero, no HME (zz SAD small).
    WindowAtZero,
    /// HME, then the full-pel window around its result.
    Hierarchical,
}

impl SbSearch {
    /// Whether a zero-vector gate bypassed the search: every block of the
    /// superblock, at every size, keeps the zero vector and pre-analysis'
    /// zero-vector SAD (a larger block the sum of its 8x8 blocks'). The
    /// frame's fields store nothing for such a superblock; a reader's SAD
    /// there is resolved from pre-analysis
    /// ([`Residual`](crate::views::Residual)).
    #[must_use]
    pub const fn is_bypass(self) -> bool {
        matches!(self, Self::Static | Self::OnePosition)
    }
}

/// The two SADs the quarter-level search of a superblock measures on the
/// way to its vector: source against source (the input's quarter level
/// against the quarter level of the reference's source), over the even rows
/// of the 16x16 quarter block (at most `8 * 16 * 255`, so 16 bits hold
/// them).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HmeSads {
    /// At the zero vector.
    pub zero: u16,
    /// At the search's best vector (before the half-level refinement).
    pub best: u16,
}

/// Which centre the quarter-level search's window took ([`SEED_CANDIDATES`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HmeSeed {
    /// The zero vector.
    Zero,
    /// Last frame's HME vector for the superblock.
    Temporal,
    /// Last frame's camera motion at the superblock's centre.
    Global,
    /// The predictive search's (`predict.rs`): its free candidates and
    /// descent, and where triggered its coarse walk.
    Predicted,
}

/// How the quarter-level search of a superblock reached its vector: the
/// window's centre and the quarter level's best vector (luma samples,
/// before the half-level refinement). Kept for the label dump's study of
/// the search's reach (`tools/dev/mv_range.py`); nothing decides on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HmeTrace {
    /// The window's centre.
    pub seed: HmeSeed,
    /// The quarter level's best vector, in luma samples.
    pub quarter: Mv,
}

/// Per-SB motion statistics.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SbStats {
    /// The quarter-level search's SADs; `None` where the superblock ran
    /// none (a zero-vector gate accepted it, or its centre was a lower
    /// spatial layer's vector).
    ///
    /// Private to the crate, with no accessor: they are source against
    /// source, so not a [`ResidualSad`](crate::views::ResidualSad), and sums over the even rows of a
    /// quarter-level block, so not the half-level SAD a
    /// [`SceneSad`](crate::views::SceneSad) is. Their one reader is the
    /// ratio in `MotionAnalysis::compensable_share`, which the `Scene` view
    /// hands out as a share.
    pub(crate) hme_sads: Option<HmeSads>,
    /// The quarter-level search's centre and vector; `None` where it ran
    /// none, as `hme_sads`.
    pub hme_trace: Option<HmeTrace>,
    /// Zero-vector SAD of the SB (every other row, doubled).
    pub(crate) zz_sad: u32,
    /// Which search path the SB took.
    pub search: SbSearch,
    /// The zero-vector level SAD per level sample the gates judged: the SB
    /// average, or its worst cell's ([`GateCell`]).
    pub gated_per_sample: f32,
    /// The one-position exit `gated_per_sample` was judged against: the
    /// configured exit times this superblock's zero-gate shift
    /// (`analysis.zero_gate_shift_*`, the gate network), so that what the
    /// exit decided can be told apart afterwards (`adapt.motion`'s band).
    pub one_position_gate: f32,
    /// Best total SAD at each block size [8x8, 16x16, 32x32, 64x64]: the
    /// sum over the SB of each block's own best SAD (SVT's `me_dist`).
    pub(crate) me_dist: [u32; 4],
    /// Variance of the SB's 64 best 8x8 SADs (SVT's `me_8x8_cost_variance`):
    /// high means the SB mixes well- and badly-predicted areas.
    pub cost_variance_8x8: f32,
    /// The zero-gate network's inputs, where recorded
    /// ([`GateNetConfig::record_inputs`]).
    pub gate_inputs: Option<GateInputs>,
    /// Diagnostic ([`PredictConfig::compare`]): both searches of a
    /// superblock on the hierarchical path.
    pub compare: Option<SearchCompare>,
    /// Where the predictive search's audit ran on this superblock
    /// ([`PredictConfig::audit`]): whether the hierarchical search won.
    pub audit: Option<bool>,
}

/// Diagnostic: the predictive search (`predict.rs`) and the hierarchical
/// search of one superblock, side by side ([`SearchConfig::compare`]).
/// Each pair is [predictive, hierarchical]; SADs are the grid's luma SADs
/// (even rows doubled), costs add the vector's bits at
/// [`SearchConfig::mv_cost_per_bit`] against the neighbours' median.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SearchCompare {
    /// Which stage gave the predictive search its result.
    pub stage: PredictStage,
    /// The predictive search's result is the one coded.
    pub predicted_coded: bool,
    /// The 64x64 vectors.
    pub vectors: [Mv; 2],
    /// The 64x64 SADs.
    pub sad_64: [u32; 2],
    /// The 64x64 costs.
    pub cost_64: [u32; 2],
    /// Sums over the sixteen 16x16 blocks of their best SADs.
    pub sad_16: [u32; 2],
    /// Sums over the sixteen 16x16 blocks of their best costs.
    pub cost_16: [u32; 2],
    /// 16x16 blocks with the same vector in both, cheaper (or equal) with
    /// the predictive search, cheaper with the hierarchical.
    pub blocks_16: [u8; 3],
    /// Full-pel grid positions each measured.
    pub full_positions: [u16; 2],
    /// Quarter-level positions each measured.
    pub coarse_positions: [u16; 2],
}

/// The motion fields of one frame.
#[derive(Debug, Clone, PartialEq)]
pub struct MotionFields {
    /// Per-SB statistics and HME/zz results.
    pub sb: Grid<SbStats>,
    /// Per-SB HME vector (luma samples), the next frame's temporal seed.
    pub hme: Grid<Mv>,
    /// 8x8 field.
    pub field_8x8: Grid<MotionBlock>,
    /// 16x16, 32x32 and 64x64 fields.
    pub aggregated: [AggregatedField; 3],
}

/// Everything the search reads but the current frame's luma, which is
/// handed over one SB row at a time ([`RowSearch::search_row`]): it is read
/// in place from the caller's frame, never held whole.
#[derive(Debug)]
pub struct MotionInputs<'a> {
    /// Visible luma `(width, height)` of the frame being searched.
    pub size: (usize, usize),
    /// Full-resolution luma of the previous frame (borders of at least `SB - 1`).
    pub prev: &'a Plane,
    /// Quarter-resolution luma of the current frame.
    pub cur_quarter: &'a Plane,
    /// Quarter-resolution luma of the previous frame.
    pub prev_quarter: &'a Plane,
    /// Half-resolution luma of the current frame.
    pub cur_half: &'a Plane,
    /// Half-resolution luma of the previous frame.
    pub prev_half: &'a Plane,
    /// This frame's pre-analysis (static map).
    pub pre: &'a PreAnalysis,
    /// Last frame's HME vectors, if any (temporal seeds).
    pub last_hme: Option<&'a Grid<Mv>>,
    /// External per-SB HME centres (luma samples), e.g. 2x-scaled 32x32
    /// vectors from an exact 2:1 lower spatial layer (`S_{k-1} -> S_k`),
    /// bypassing this frame's quarter/half HME search when present.
    pub external_hme: Option<&'a Grid<Mv>>,
    /// Last frame's 32x32 field, if any (temporal full-pel candidates).
    pub last_32x32: Option<&'a AggregatedField>,
    /// Last frame's 16x16 field, if any (candidates for mixed motion).
    pub last_16x16: Option<SeedField<'a>>,
    /// Last frame's camera motion (global seed; `GlobalMotion::NONE` if
    /// none).
    pub last_global: GlobalMotion,
    /// How much to search.
    pub config: SearchConfig,
    /// The running source noise estimate (a level-sample sigma,
    /// `noise.rs`): a feature of the linear exit shifts.
    pub noise_sigma: f32,
}

/// Whether this frame runs HME level 1: always when configured without a
/// variance limit; otherwise only on frames whose mean 8x8 luma variance is
/// below it (SVT M12 runs level 1 on low-variance frames only).
#[must_use]
pub fn level1_enabled(inputs: &MotionInputs<'_>) -> bool {
    inputs.config.runs_level1(inputs.pre)
}

/// A source plane, the reference plane it is matched against, and the
/// reference's padded view (blocks are addressed by position + vector).
struct Level<'a> {
    cur: SourcePlane<'a>,
    reference: PlaneView<'a>,
    border: (isize, isize),
}

impl<'a> Level<'a> {
    fn new(cur: SourcePlane<'a>, prev: &'a Plane) -> Self {
        Self {
            cur,
            reference: prev.padded_view(),
            border: (prev.border_x() as isize, prev.border_y() as isize),
        }
    }

    /// A level whose current plane is a bordered `cur`: its size is the
    /// plane's own (the HME block slides back inside it, `SbSearchContext::hme`),
    /// and its samples reach into the border.
    fn from_plane(cur: &'a Plane, prev: &'a Plane) -> Self {
        let view = cur
            .region(
                0,
                0,
                cur.width() + cur.border_x(),
                cur.height() + cur.border_y(),
            )
            .expect("bordered plane covers its extended size");
        Self::new(
            SourcePlane::from_rows(view, 0, cur.width(), cur.height()),
            prev,
        )
    }

    fn source(&self, x: isize, y: isize, size: usize) -> PlaneView<'a> {
        self.cur.block(x as usize, y as usize, size, size)
    }

    /// Hint the reference rows of the full-pel window of SB (`sb_col`,
    /// `sb_row`) centred on `centre` (neighbouring SBs mostly move alike, so
    /// the left SB's centre is the guess). The hint is issued before the
    /// SB's zero SAD and HME, which hide the fetch; without it the grid
    /// kernel's first positions wait on reference cache misses. Exact (a
    /// hint only); Jetson H.264 Fast cycles about -0.5% crowd / -0.35% bodycam
    /// (aarch64 only, see `nc_dsp::prefetch_block`).
    fn prefetch_window(&self, sb_col: usize, sb_row: usize, centre: Mv, config: SearchConfig) {
        let corner = Mv::new(
            centre.x - config.window_half_width,
            centre.y - config.window_half_height,
        )
        .clamped(FINE_LIMIT);
        // A hint only: a window reaching past the border is hinted from the
        // border's edge.
        let (x, y) = (
            ((sb_col * SB) as isize + isize::from(corner.x) + self.border.0).max(0) as usize,
            ((sb_row * SB) as isize + isize::from(corner.y) + self.border.1).max(0) as usize,
        );
        let width = SB + 2 * config.window_half_width as usize;
        let height = SB + 2 * config.window_half_height as usize;
        prefetch_block(&self.reference, x, y, width, height);
    }

    /// Position in the padded reference of the block at visible (`x`, `y`)
    /// displaced by `mv`.
    fn position(&self, x: isize, y: isize, mv: Mv) -> (usize, usize) {
        let px = x + isize::from(mv.x) + self.border.0;
        let py = y + isize::from(mv.y) + self.border.1;
        (
            usize::try_from(px).expect("search limits keep blocks inside the padded reference"),
            usize::try_from(py).expect("search limits keep blocks inside the padded reference"),
        )
    }

    /// Position in the padded reference of the `width` x `height` region
    /// whose top-left sample is at visible (`x`, `y`), if the region lies
    /// inside the padded reference.
    fn region_position(
        &self,
        (x, y): (isize, isize),
        width: usize,
        height: usize,
    ) -> Option<(usize, usize)> {
        let px = usize::try_from(x + self.border.0).ok()?;
        let py = usize::try_from(y + self.border.1).ok()?;
        let inside = px + width <= self.reference.width() && py + height <= self.reference.height();
        inside.then_some((px, py))
    }

    /// The picture's size at this level (the reference without its border).
    fn visible_size(&self) -> (usize, usize) {
        let (bx, by) = (self.border.0 as usize, self.border.1 as usize);
        (
            self.reference.width() - 2 * bx,
            self.reference.height() - 2 * by,
        )
    }

    /// [`Self::region_position`] of a region that lies inside the picture,
    /// reading no border sample.
    fn picture_position(
        &self,
        (x, y): (isize, isize),
        width: usize,
        height: usize,
    ) -> Option<(usize, usize)> {
        let (visible_width, visible_height) = self.visible_size();
        let (x, y) = (usize::try_from(x).ok()?, usize::try_from(y).ok()?);
        let inside = x + width <= visible_width && y + height <= visible_height;
        inside.then(|| (x + self.border.0 as usize, y + self.border.1 as usize))
    }

    /// [`Self::position`] of the SB-square block at visible (`x`, `y`)
    /// displaced by `mv`, if that block lies inside the padded reference.
    fn sb_position(&self, x: isize, y: isize, mv: Mv) -> Option<(usize, usize)> {
        self.region_position((x + isize::from(mv.x), y + isize::from(mv.y)), SB, SB)
    }

    /// The reference region whose top-left sample is at visible (`x`, `y`),
    /// `width` samples wide (`out`'s row stride), gathered as the border
    /// extension would hold it: coordinates clamped to the picture. For
    /// regions past the border: the levels keep a border of one block only,
    /// since borders as wide as the search reach (`FINE_LIMIT` plus an SB at
    /// full resolution) were ~4% of HEVC Faster's x86 time (~1 MB of
    /// border stores per 720p frame, then non-temporal) for vectors that
    /// rarely reach that far.
    fn gathered(&self, (x, y): (isize, isize), width: usize, out: &mut [u8]) {
        let (bx, by) = self.border;
        let (visible_width, visible_height) = self.visible_size();
        let (visible_width, visible_height) = (visible_width as isize, visible_height as isize);
        // Every row clamps its columns alike: `left` copies of the first
        // visible sample, `middle` samples copied as they are, then copies of
        // the last one (a copy and two fills instead of a clamp per sample).
        let first = x.clamp(0, visible_width - 1);
        let end = (x + width as isize).clamp(first, visible_width);
        let left = (first - x).clamp(0, width as isize) as usize;
        let middle = (end - first) as usize;
        let (first, last) = ((first + bx) as usize, (visible_width - 1 + bx) as usize);
        for (r, row) in out.chunks_exact_mut(width).enumerate() {
            let sy = ((y + r as isize).clamp(0, visible_height - 1) + by) as usize;
            let line = self.reference.row(sy);
            let (before, rest) = row.split_at_mut(left);
            let (inside, after) = rest.split_at_mut(middle);
            before.fill(line[first]);
            inside.copy_from_slice(&line[first..first + middle]);
            after.fill(line[last]);
        }
    }
}

/// Best vector and SAD of every square block of one SB, in the kernel's
/// layout (`GridBest`: 64 8x8, 16 16x16, 4 32x32 and the 64x64 block,
/// row-major within each size), vectors packed into the tag.
#[derive(Debug, Clone, Copy, Default)]
struct SbBest(GridBest);

/// Where each block size starts in `GridBest`.
const AT_16: usize = 64;
const AT_32: usize = 80;
const AT_64: usize = 84;

impl SbBest {
    /// The 64x64 block's best SAD.
    fn sad_64(&self) -> u32 {
        self.0.large[AT_64 - AT_32]
    }

    /// Every block's better of its best here and in `other` (an equal SAD
    /// keeps this one's).
    fn merge(&mut self, other: &SbBest) {
        let (mine, theirs) = (&mut self.0, &other.0);
        for (i, (sad, &their)) in mine.small.iter_mut().zip(&theirs.small).enumerate() {
            if their < *sad {
                *sad = their;
                mine.tag[i] = theirs.tag[i];
            }
        }
        for (i, (sad, &their)) in mine.large.iter_mut().zip(&theirs.large).enumerate() {
            if their < *sad {
                *sad = their;
                mine.tag[AT_32 + i] = theirs.tag[AT_32 + i];
            }
        }
    }

    /// Block `i`'s best vector and SAD.
    fn block(&self, i: usize) -> MotionBlock {
        MotionBlock {
            mv: unpack(self.0.tag[i]),
            sad: self.0.sad(i),
        }
    }

    /// [8x8, 16x16, 32x32, 64x64] sums of the blocks' best SADs.
    fn me_dist(&self) -> [u32; 4] {
        let (small, large) = (&self.0.small, &self.0.large);
        let total = |sads: &[u16]| sads.iter().map(|&s| u32::from(s)).sum();
        let at_64 = AT_64 - AT_32;
        [
            total(&small[..AT_16]),
            total(&small[AT_16..]),
            large[..at_64].iter().sum(),
            large[at_64],
        ]
    }

    /// `(n Σs² − (Σs)²) / n²` in integers. Each 8x8 SAD is below 2^14, so
    /// the numerator stays below 2^40 and converts to `f64` exactly: the
    /// result is the same `f64` as the two-pass mean-removed sum (whose
    /// terms are also exact), without its chain of 128 dependent `f64` adds.
    fn cost_variance_8x8(&self) -> f32 {
        let b8 = &self.0.small[..AT_16];
        let n = b8.len() as u64;
        let sum: u64 = b8.iter().map(|&s| u64::from(s)).sum();
        let sum_sq: u64 = b8.iter().map(|&s| u64::from(s) * u64::from(s)).sum();
        let numerator = n * sum_sq - sum * sum;
        (numerator as f64 / (n * n) as f64) as f32
    }
}

/// What [`SbSearchContext::hierarchical`] returns: the centre, the HME
/// statistics, the per-block bests, the diagnostic's comparison and the
/// audit's verdict.
type HierarchicalResult = (
    Mv,
    Option<(HmeSads, HmeTrace)>,
    SbBest,
    Option<SearchCompare>,
    Option<bool>,
);

/// Every 8x8 block of an SB counts (the SB is inside the picture).
const ALL_VISIBLE: [u16; 64] = [u16::MAX; 64];

fn pack(mv: Mv) -> u32 {
    u32::from(mv.x as u16) | (u32::from(mv.y as u16) << 16)
}

fn unpack(packed: u32) -> Mv {
    Mv::new(packed as u16 as i16, (packed >> 16) as u16 as i16)
}

struct SbSearchContext<'a, 'b> {
    dsp: &'a Dsp,
    inputs: &'a MotionInputs<'b>,
    /// Whether HME results are refined at half resolution this frame.
    level1: bool,
    full: &'a Level<'b>,
    half: &'a Level<'b>,
    quarter: &'a Level<'b>,
    sb_col: usize,
    sb_row: usize,
    /// 64x64 vectors of the left, top and top-right SBs (already searched).
    neighbours: [Option<Mv>; 3],
    /// Last frame's 32x32 vectors of this SB.
    temporal: [Option<Mv>; 4],
    /// This frame's fields so far, for the mixed-motion candidates. These
    /// are gathered only for SBs that take that step (~1K instructions
    /// each otherwise spent on every SB).
    fields: &'a Fields,
    /// 64x64 SAD per luma sample of the left, top and top-right SBs, where
    /// searched (the predictive search's trigger).
    neighbour_sads: [Option<f32>; 3],
    /// Positions measured, for the diagnostic.
    counts: PositionCounts,
}

impl<'b> SbSearchContext<'_, 'b> {
    /// The level searches of this SB (`level_search.rs`).
    fn level_search(&self) -> LevelSearch<'_, 'b> {
        LevelSearch {
            dsp: self.dsp,
            config: &self.inputs.config,
            level1: self.level1,
            half: self.half,
            quarter: self.quarter,
            last_hme: self.inputs.last_hme,
            last_global: self.inputs.last_global,
            sb_col: self.sb_col,
            sb_row: self.sb_row,
            counts: &self.counts,
        }
    }
}

impl SbSearchContext<'_, '_> {
    /// The share of the already-searched neighbours whose 64x64 vector is
    /// not zero (0 with none): motion around an SB makes it likelier to move.
    fn moving_neighbour_share(&self) -> f32 {
        let searched = self.neighbours.iter().flatten();
        let (count, moving) = searched.fold((0u8, 0u8), |(count, moving), &mv| {
            (count + 1, moving + u8::from(mv != Mv::ZERO))
        });
        if count == 0 {
            0.0
        } else {
            f32::from(moving) / f32::from(count)
        }
    }

    /// What the zero-gate network reads at this SB (`gate_net.rs`).
    fn gate_evidence(&self, zero_sad_per_sample: f32) -> GateEvidence {
        // The mean vector length of the candidates present (`None`: none).
        let mean_length = |candidates: &[Option<Mv>]| {
            let (count, sum) = candidates
                .iter()
                .flatten()
                .fold((0u8, 0.0f32), |(n, sum), mv| {
                    let length = f32::from(mv.x.unsigned_abs()) + f32::from(mv.y.unsigned_abs());
                    (n + 1, sum + length)
                });
            (count > 0).then(|| sum / f32::from(count))
        };
        let blocks = &self.inputs.pre.blocks;
        let (c0, r0) = (self.sb_col * BLOCKS_PER_SB, self.sb_row * BLOCKS_PER_SB);
        let (c1, r1) = (
            (c0 + BLOCKS_PER_SB).min(blocks.cols()),
            (r0 + BLOCKS_PER_SB).min(blocks.rows()),
        );
        let inside = (c1.saturating_sub(c0) * r1.saturating_sub(r0)) as f32;
        let still = (r0..r1)
            .flat_map(|r| (c0..c1).map(move |c| (c, r)))
            .filter(|&(c, r)| blocks.get(c, r).is_static())
            .count() as f32;
        let variance = self
            .inputs
            .pre
            .luma_energy(self.sb_col * SB, self.sb_row * SB, SB_LOG2)
            .map_or(0.0, |energy| energy as f32 / (SB * SB) as f32);
        GateEvidence {
            zero_sad_per_sample,
            noise_sigma: self.inputs.noise_sigma,
            moving_share: self.moving_neighbour_share(),
            neighbour_length: mean_length(&self.neighbours).unwrap_or(0.0),
            temporal_length: mean_length(&self.temporal),
            static_share: if inside > 0.0 { still / inside } else { 0.0 },
            variance_per_pixel: variance,
            visible_share: inside / (BLOCKS_PER_SB * BLOCKS_PER_SB) as f32,
            frame: self.inputs.config.gate_net.frame,
            frame_static_share: self.inputs.pre.static_fraction,
        }
    }

    /// Search the SB: its statistics, HME centre and per-block bests
    /// (`None` for a bypassed SB, [`SbSearch::is_bypass`]).
    fn run(&self) -> (SbStats, Mv, Option<SbBest>) {
        let (x, y) = ((self.sb_col * SB) as isize, (self.sb_row * SB) as isize);
        let src = self.full.source(x, y, SB);
        // The zero-vector SADs the search reports are pre-analysis' exact
        // 8x8 SADs against the same reference picture: nothing is measured
        // a second time.
        let first = (self.sb_col * BLOCKS_PER_SB, self.sb_row * BLOCKS_PER_SB);
        let zz_sad = zero_sads::sad_from_pre(self.inputs.pre, first);
        // The gates judge the scene's own change (`zero_sads.rs`), a level
        // SAD, never the SADs that hold the reference's coding error.
        // Nothing reads it where every gate is off (a scale keeps 0 at 0)
        // and no gate network takes the zero SAD: it is then left at 0,
        // which no gate is under.
        let config = self.inputs.config;
        let wants_inputs = config.gate_net.record_inputs || config.gate_net.network.is_some();
        let judged = (config.gates.any_open() || wants_inputs)
            .then(|| JudgedSads::of(self.inputs.pre, first));
        // Pre-analysis sums only the blocks inside the picture: per level
        // sample of those.
        let samples = self.visible_blocks() * LEVEL_SAMPLES;
        let per_sample = judged.map_or(0.0, |judged| judged.sad() as f32 / samples.max(1) as f32);

        let gate_inputs = wants_inputs.then(|| GateInputs::new(&self.gate_evidence(per_sample)));
        let mut gates = config.gates;
        if config.zero_gate_shift.is_some() || config.gate_net.network.is_some() {
            let features = [
                noise_feature(self.inputs.noise_sigma),
                self.moving_neighbour_share(),
            ];
            let linear = config
                .zero_gate_shift
                .map_or(0.0, |shift| shift.at(&features));
            let learned = config
                .gate_net
                .network
                .zip(gate_inputs.as_ref())
                .map_or(0.0, |(network, inputs)| network.shift(self.dsp, inputs));
            gates.scale((1.0 + linear + learned).max(0.0));
        }
        // An SB whose average passes a gate is judged by its worst cell.
        let judged_cells = judged.filter(|_| {
            gates.cell != GateCell::Superblock && per_sample < gates.skip_hme_per_sample
        });
        let gated = judged_cells.map_or(per_sample, |judged| {
            judged.worst_cell_per_sample(gates.cell)
        });
        // An SB whose blocks pre-analysis finds all static is still
        // whatever its SADs (with `GateCell::Noise` its worst cell is then
        // 0, so this decides only at a gate scaled to 0).
        let still = gated < gates.static_per_sample || self.all_static();
        // A bypassed SB's blocks all keep the zero vector, at pre-analysis'
        // SADs: nothing is made or stored for them (`SbSearch::is_bypass`),
        // and a block of any size sums its 8x8 SADs, so every size's total
        // is the SB's.
        let mut audit = None;
        let (search, (centre, hme, best, compare)) = if still {
            (SbSearch::Static, (Mv::ZERO, None, None, None))
        } else if gated < gates.one_position_per_sample {
            (SbSearch::OnePosition, (Mv::ZERO, None, None, None))
        } else if gated < gates.skip_hme_per_sample {
            let best = self.full_pel(&src, Mv::ZERO);
            (SbSearch::WindowAtZero, (Mv::ZERO, None, Some(best), None))
        } else {
            let (centre, hme, best, compare, audited) = self.hierarchical(&src);
            audit = audited;
            (SbSearch::Hierarchical, (centre, hme, Some(best), compare))
        };
        let (me_dist, cost_variance_8x8) = best.as_ref().map_or_else(
            || {
                let variance = zero_sads::cost_variance_from_pre(self.inputs.pre, first, zz_sad);
                ([zz_sad; 4], variance)
            },
            |best| (best.me_dist(), best.cost_variance_8x8()),
        );
        let stats = SbStats {
            hme_sads: hme.map(|(sads, _)| sads),
            hme_trace: hme.map(|(_, trace)| trace),
            zz_sad,
            search,
            gated_per_sample: gated,
            one_position_gate: gates.one_position_per_sample,
            me_dist,
            cost_variance_8x8,
            gate_inputs: gate_inputs.filter(|_| config.gate_net.record_inputs),
            compare,
            audit,
        };
        (stats, centre, best)
    }

    /// The search of an SB on the hierarchical path: the predictive search
    /// where configured (`predict.rs`), else HME and the full-pel window;
    /// with the diagnostic on, both, side by side. Its centre, HME
    /// statistics, per-block bests and the diagnostic's comparison.
    fn hierarchical(&self, src: &PlaneView<'_>) -> HierarchicalResult {
        let config = self.inputs.config;
        let hierarchical = || {
            let (centre, hme) = self.hme_or_seed();
            (centre, hme, self.full_pel(src, centre))
        };
        // A lower spatial layer's vector stands in for the HME: nothing to
        // predict.
        if self.inputs.external_hme.is_some() || !(config.predict.enabled || config.predict.compare)
        {
            let (centre, hme, best) = hierarchical();
            return (centre, hme, best, None, None);
        }
        if !config.predict.compare {
            let (predicted, audit) = self.audited(src);
            return (
                predicted.centre,
                Some(predicted.hme),
                predicted.best,
                None,
                audit,
            );
        }
        self.counts.take();
        let (predicted, audit) = self.audited(src);
        let [predicted_full, predicted_coarse] = self.counts.take();
        let (centre, hme, best) = hierarchical();
        let [full, coarse] = self.counts.take();
        let predictor = self.vector_predictor();
        let per_bit = config.mv_cost_per_bit;
        let pair = [&predicted.best, &best];
        let at_64 = pair.map(|b| b.block(AT_64));
        let (sad_16, cost_16, blocks_16) = predict::compare_16x16(pair, predictor, per_bit);
        let compare = SearchCompare {
            stage: predicted.stage,
            predicted_coded: config.predict.enabled,
            vectors: at_64.map(|b| b.mv),
            sad_64: at_64.map(|b| b.sad),
            cost_64: at_64.map(|b| predict::priced(b.sad, b.mv, predictor, per_bit)),
            sad_16,
            cost_16,
            blocks_16,
            full_positions: [predicted_full, full],
            coarse_positions: [predicted_coarse, coarse],
        };
        if config.predict.enabled {
            (
                predicted.centre,
                Some(predicted.hme),
                predicted.best,
                Some(compare),
                audit,
            )
        } else {
            (centre, hme, best, Some(compare), None)
        }
    }

    /// The predictive search, and where the audit picks this SB
    /// (`predict.rs`, "Audit") the hierarchical search too, every block
    /// keeping the better of the two; whether the hierarchical search won.
    fn audited(&self, src: &PlaneView<'_>) -> (predict::Predicted, Option<bool>) {
        let mut predicted = self.predicted(src);
        if !self.audit_picks() {
            return (predicted, None);
        }
        let (centre, hme) = self.hme_or_seed();
        let full = self.full_pel(src, centre);
        let predictor = self.vector_predictor();
        let per_bit = self.inputs.config.mv_cost_per_bit;
        let cost = |best: &SbBest| {
            let block = best.block(AT_64);
            predict::priced(block.sad, block.mv, predictor, per_bit)
        };
        let won = predict::audit_won(cost(&predicted.best), cost(&full));
        predicted.best.merge(&full);
        if won {
            predicted.centre = centre;
            if let Some(hme) = hme {
                predicted.hme = hme;
            }
        }
        (predicted, Some(won))
    }

    /// Mask of the SB's 64 8x8 blocks inside the picture (`u16::MAX`) or
    /// outside it (0): blocks outside count as SAD zero, so larger blocks at
    /// the picture edge are judged on their visible part only.
    fn visible(&self) -> [u16; 64] {
        let blocks = &self.inputs.pre.blocks;
        let (c0, r0) = (self.sb_col * BLOCKS_PER_SB, self.sb_row * BLOCKS_PER_SB);
        if c0 + BLOCKS_PER_SB <= blocks.cols() && r0 + BLOCKS_PER_SB <= blocks.rows() {
            return ALL_VISIBLE;
        }
        std::array::from_fn(|i| {
            if c0 + i % 8 < blocks.cols() && r0 + i / 8 < blocks.rows() {
                u16::MAX
            } else {
                0
            }
        })
    }

    /// Fold the SB's SADs at `mv` into `best`.
    fn evaluate(&self, src: &PlaneView<'_>, mv: Mv, visible: &[u16; 64], best: &mut SbBest) {
        let (x, y) = ((self.sb_col * SB) as isize, (self.sb_row * SB) as isize);
        self.counts.add_full(1);
        match self.full.sb_position(x, y, mv) {
            Some(position) => self.dsp.sad_grid_best_64x64_at(
                src,
                &self.full.reference,
                position,
                visible,
                GRID_ROWS,
                &mut best.0,
                pack(mv),
            ),
            None => self.evaluate_gathered(src, mv, visible, best),
        }
    }

    /// [`Self::evaluate`] of four vectors in order (the batched kernel keeps
    /// input-order ties, so this equals four calls).
    fn evaluate_x4(
        &self,
        src: &PlaneView<'_>,
        mvs: [Mv; 4],
        visible: &[u16; 64],
        best: &mut SbBest,
    ) {
        let (x, y) = ((self.sb_col * SB) as isize, (self.sb_row * SB) as isize);
        let positions = mvs.map(|mv| self.full.sb_position(x, y, mv));
        if let [Some(a), Some(b), Some(c), Some(d)] = positions {
            self.counts.add_full(mvs.len());
            self.dsp.sad_grid_best_x4_at(
                src,
                &self.full.reference,
                [a, b, c, d],
                visible,
                GRID_ROWS,
                &mut best.0,
                mvs.map(pack),
            );
        } else {
            for mv in mvs {
                self.evaluate(src, mv, visible, best);
            }
        }
    }

    /// Fold extra positions in the same order as the window, using its
    /// four-position kernel where possible.
    fn evaluate_positions(
        &self,
        src: &PlaneView<'_>,
        mvs: &[Mv],
        visible: &[u16; 64],
        best: &mut SbBest,
    ) {
        let (groups, tail) = mvs.as_chunks::<4>();
        for &group in groups {
            self.evaluate_x4(src, group, visible, best);
        }
        for &mv in tail {
            self.evaluate(src, mv, visible, best);
        }
    }

    /// [`Self::evaluate`] for a vector reaching past the reference's border.
    #[cold]
    fn evaluate_gathered(
        &self,
        src: &PlaneView<'_>,
        mv: Mv,
        visible: &[u16; 64],
        best: &mut SbBest,
    ) {
        let (x, y) = ((self.sb_col * SB) as isize, (self.sb_row * SB) as isize);
        let mut block = [0u8; SB * SB];
        let corner = (x + isize::from(mv.x), y + isize::from(mv.y));
        self.full.gathered(corner, SB, &mut block);
        let reference = PlaneView::new(&block, SB, SB, SB).expect("an SB-square block");
        self.dsp.sad_grid_best_64x64_at(
            src,
            &reference,
            (0, 0),
            visible,
            GRID_ROWS,
            &mut best.0,
            pack(mv),
        );
    }

    /// The SB's 8x8 blocks inside the picture.
    fn visible_blocks(&self) -> usize {
        let blocks = &self.inputs.pre.blocks;
        let (c0, r0) = (self.sb_col * BLOCKS_PER_SB, self.sb_row * BLOCKS_PER_SB);
        let cols = blocks.cols().saturating_sub(c0).min(BLOCKS_PER_SB);
        let rows = blocks.rows().saturating_sub(r0).min(BLOCKS_PER_SB);
        cols * rows
    }

    /// Whether pre-analysis found every 8x8 block of the SB (inside the
    /// picture) static.
    fn all_static(&self) -> bool {
        let blocks = &self.inputs.pre.blocks;
        let (c0, r0) = (self.sb_col * BLOCKS_PER_SB, self.sb_row * BLOCKS_PER_SB);
        (r0..(r0 + BLOCKS_PER_SB).min(blocks.rows())).all(|r| {
            (c0..(c0 + BLOCKS_PER_SB).min(blocks.cols())).all(|c| blocks.get(c, r).is_static())
        })
    }

    /// The window centre of a hierarchical SB: an external HME seed when
    /// supplied (a lower spatial layer's vector), else a new HME search. A
    /// seed is held within the HME's own reach: scaled to a larger layer it
    /// can pass it, and a window centred past [`FINE_LIMIT`] would clamp its
    /// positions onto the limit (the same one measured many times).
    fn hme_or_seed(&self) -> (Mv, Option<(HmeSads, HmeTrace)>) {
        let seed = self
            .inputs
            .external_hme
            .and_then(|grid| grid.try_get(self.sb_col as isize, self.sb_row as isize));
        if let Some(&mv) = seed {
            return (mv.clamped(HME_REACH), None);
        }
        let (mv, sads, trace) = self.level_search().hme();
        (mv, Some((sads, trace)))
    }

    /// The 8x3 full-pel window around `centre`, every block keeping its own
    /// best.
    fn full_pel(&self, src: &PlaneView<'_>, centre: Mv) -> SbBest {
        let mut best = SbBest::default();
        let visible = self.visible();
        let config = self.inputs.config;
        // Early exit (off by default): the centre first, and the rest of
        // the window only when the centre leaves a large residual. What it
        // skips: up to 23 grid positions per SB whose motion the HME result
        // already matches; measured effect in `AnalysisParams`.
        let window_exit = match config.window_exit_shift {
            None => config.window_exit_per_sample,
            Some(shift) => (config.window_exit_per_sample
                + shift.at(&[noise_feature(self.inputs.noise_sigma)]))
            .max(0.0),
        };
        let centre_only = window_exit > 0.0 && {
            let start = centre.clamped(FINE_LIMIT);
            self.evaluate(src, start, &visible, &mut best);
            // The centre is judged by how well it matches the scene
            // (`scene_match.rs`), a level SAD per level sample of the SB's
            // part inside the picture, never by the search's SAD, which
            // also holds the reference's coding error. Where the scene has
            // no match (an odd vector) the SB is not exempted: its window
            // is searched.
            let half = (self.sb_col * HALF_BLOCK, self.sb_row * HALF_BLOCK);
            self.scene_match_under((half, HALF_BLOCK), start, window_exit)
        };
        if !centre_only {
            // The early exit's centre is already measured.
            let skip_centre = window_exit > 0.0;
            let mut batch = [Mv::ZERO; 4];
            let mut pending = 0;
            for dy in config.window_y() {
                for dx in config.window_x() {
                    if skip_centre && (dx, dy) == (0, 0) {
                        continue;
                    }
                    let mv = Mv::new(centre.x + dx, centre.y + dy).clamped(FINE_LIMIT);
                    batch[pending] = mv;
                    pending += 1;
                    if pending == 4 {
                        self.evaluate_x4(src, batch, &visible, &mut best);
                        pending = 0;
                    }
                }
            }
            for mv in &batch[..pending] {
                self.evaluate(src, *mv, &visible, &mut best);
            }
        }
        // Extra positions where the window misses them: the 64x64 vectors of
        // the neighbouring SBs (blocks on a motion boundary that move with
        // the neighbour) and last frame's 32x32 vectors of this SB (objects
        // that keep moving). Measured (60 frames, final 8x8 SAD): -12% to
        // -24% on bodycam and crowd, -2% to -6% on pan, handheld and static
        // CCTV, for 4-15% more grid positions.
        let mut tried = [Mv::ZERO; 7];
        let mut count = 0;
        for mv in self.neighbours.into_iter().chain(self.temporal).flatten() {
            let mv = mv.clamped(FINE_LIMIT);
            let in_window = config.in_window(Mv::new(mv.x - centre.x, mv.y - centre.y));
            if in_window || tried[..count].contains(&mv) {
                continue;
            }
            tried[count] = mv;
            count += 1;
        }
        self.evaluate_positions(src, &tried[..count], &visible, &mut best);
        self.sub_superblock(src, centre, &visible, &mut best, &tried[..count]);
        best
    }

    /// The searches for motion of part of the SB, around full-pel `centre`
    /// once its own positions (the window and `tried`) are in `best`.
    fn sub_superblock(
        &self,
        src: &PlaneView<'_>,
        centre: Mv,
        visible: &[u16; 64],
        best: &mut SbBest,
        tried: &[Mv],
    ) {
        let config = self.inputs.config;
        // Quadrants with their own motion (a mover over part of the SB).
        self.quadrant_search(src, centre, visible, best, tried);
        // Mixed motion (the SB's blocks match much better on their own than
        // with one vector, e.g. a crowd): one position per further vector
        // that blocks of this area had recently. Static and uniformly moving
        // SBs never get here.
        if config.mixed_motion && best.0.sad(AT_64) > MIXED_MOTION_FACTOR * best.me_dist()[0].max(1)
        {
            let mut more = [Mv::ZERO; 20];
            let mut extra = 0;
            let mixed = mixed_candidates(
                self.inputs.last_16x16,
                self.fields,
                self.sb_col,
                self.sb_row,
            );
            for mv in mixed.into_iter().flatten() {
                let mv = mv.clamped(FINE_LIMIT);
                let in_window = config.in_window(Mv::new(mv.x - centre.x, mv.y - centre.y));
                if in_window || tried.contains(&mv) || more[..extra].contains(&mv) {
                    continue;
                }
                more[extra] = mv;
                extra += 1;
            }
            self.evaluate_positions(src, &more[..extra], visible, best);
        }
    }
}

/// A field of last frame's vectors, read as candidates at this frame's
/// reference distance. The vectors are rescaled where they are read: only
/// the superblocks with mixed motion read their sixteen, so rescaling the
/// whole field for every frame whose distance changed (most frames of a
/// layered stream) was nearly all unread work (0.3 % of AV1 veryfast's
/// P-frame instructions, x86 callgrind 2026-11-25; streams identical).
#[derive(Debug, Clone, Copy)]
pub struct SeedField<'a> {
    /// The field as last frame's search left it.
    pub field: &'a AggregatedField,
    /// Last frame's reference distance to this frame's.
    pub ratio: DistanceRatio,
}

impl SeedField<'_> {
    /// The rescaled vector of block (`col`, `row`), if it is in the field.
    fn vector(&self, col: usize, row: usize) -> Option<Mv> {
        let block = self.field.blocks.try_get(col as isize, row as isize)?;
        Some(self.ratio.scale_mv(block.mv))
    }
}

/// Candidate vectors for an SB with mixed motion: last frame's 16x16 vectors
/// of this SB and this frame's 32x32 vectors next to it (left SB's right
/// column, top SB's bottom row).
fn mixed_candidates(
    last_16x16: Option<SeedField<'_>>,
    fields: &Fields,
    sb_col: usize,
    sb_row: usize,
) -> [Option<Mv>; 20] {
    let mut out = [None; 20];
    if let Some(f) = last_16x16 {
        for (i, slot) in out[..16].iter_mut().enumerate() {
            *slot = f.vector(4 * sb_col + i % 4, 4 * sb_row + i / 4);
        }
    }
    let (c, r) = (2 * sb_col as isize, 2 * sb_row as isize);
    let neighbours = [(c - 1, r), (c - 1, r + 1), (c, r - 1), (c + 1, r - 1)];
    for (slot, (nc, nr)) in out[16..].iter_mut().zip(neighbours) {
        *slot = fields.agg[1].try_get(nc, nr).map(|b| b.mv);
    }
    out
}

/// Largest quarter-resolution vector component the HME may reach (128 luma
/// samples, 10% of the picture width per frame at 720p). A seeded window
/// centre can be at most `HME_LIMIT - HME_RANGE_X` from zero, so this also
/// bounds how far steady motion can be followed. It sets the frame and
/// pyramid borders, which every frame pays to fill, so it is no larger than
/// live camera motion needs.
pub const HME_LIMIT: i16 = 32;

fn to_quarter(mv: Mv) -> Mv {
    Mv::new(mv.x / HME_SCALE, mv.y / HME_SCALE)
}

/// The frame's 8x8 field and aggregated fields, filled SB by SB.
#[derive(Debug)]
struct Fields {
    b8: Grid<MotionBlock>,
    agg: [Grid<AggregatedBlock>; 3],
}

impl Fields {
    fn new(width: usize, height: usize) -> Self {
        let grid = |size: usize| {
            Grid::filled(
                width.div_ceil(size),
                height.div_ceil(size),
                AggregatedBlock::default(),
            )
        };
        Self {
            b8: Grid::filled(
                width.div_ceil(BLOCK),
                height.div_ceil(BLOCK),
                MotionBlock::default(),
            ),
            agg: [grid(16), grid(32), grid(64)],
        }
    }

    /// Copy one searched SB's bests into the frame fields (blocks outside
    /// the picture are dropped). A bypassed SB is never stored: its blocks
    /// stay at the fields' initial zero vector (`SbSearch::is_bypass`).
    fn store(&mut self, sb_col: usize, sb_row: usize, best: &SbBest) {
        // Straight from the kernel's arrays, a row of each block size at a
        // time: one clip per row, and no per-block choice between the
        // 16-bit and 32-bit SADs (`GridBest::sad`), which cost 206
        // instructions per SB on every frame, searched or not
        // (docs/handoff/engine-cpu.md "Per-frame constants").
        let GridBest { small, large, tag } = &best.0;
        let (small_8, small_16) = small.split_at(AT_16);
        let (large_32, large_64) = large.split_at(AT_64 - AT_32);
        for r in 0..BLOCKS_PER_SB {
            let at = r * BLOCKS_PER_SB;
            let cells = self.b8.row_run_mut(sb_col * 8, sb_row * 8 + r, 8);
            for ((cell, &sad), &tag) in cells.iter_mut().zip(&small_8[at..]).zip(&tag[at..]) {
                *cell = MotionBlock {
                    mv: unpack(tag),
                    sad: u32::from(sad),
                };
            }
        }
        for r in 0..4 {
            let cells = self.agg[0].row_run_mut(sb_col * 4, sb_row * 4 + r, 4);
            for (c, cell) in cells.iter_mut().enumerate() {
                *cell = AggregatedBlock {
                    mv: unpack(tag[AT_16 + r * 4 + c]),
                    whole_sad: u32::from(small_16[r * 4 + c]),
                    split_sad: quad_sum(small_8, 2 * r * BLOCKS_PER_SB + 2 * c, BLOCKS_PER_SB),
                };
            }
        }
        for r in 0..2 {
            let cells = self.agg[1].row_run_mut(sb_col * 2, sb_row * 2 + r, 2);
            for (c, cell) in cells.iter_mut().enumerate() {
                *cell = AggregatedBlock {
                    mv: unpack(tag[AT_32 + r * 2 + c]),
                    whole_sad: large_32[r * 2 + c],
                    split_sad: quad_sum(small_16, 2 * r * 4 + 2 * c, 4),
                };
            }
        }
        if let [cell] = self.agg[2].row_run_mut(sb_col, sb_row, 1) {
            *cell = AggregatedBlock {
                mv: unpack(tag[AT_64]),
                whole_sad: large_64[0],
                split_sad: large_32.iter().sum(),
            };
        }
    }

    /// The 64x64 vectors of the left, top and top-right SBs, where stored.
    fn neighbour_vectors(&self, sb_col: usize, sb_row: usize) -> [Option<Mv>; 3] {
        let (c, r) = (sb_col as isize, sb_row as isize);
        [(c - 1, r), (c, r - 1), (c + 1, r - 1)]
            .map(|(nc, nr)| self.agg[2].try_get(nc, nr).map(|b| b.mv))
    }

    fn finish(self) -> (Grid<MotionBlock>, [AggregatedField; 3]) {
        let [a16, a32, a64] = self.agg;
        (
            self.b8,
            [
                AggregatedField {
                    size: 16,
                    blocks: a16,
                },
                AggregatedField {
                    size: 32,
                    blocks: a32,
                },
                AggregatedField {
                    size: 64,
                    blocks: a64,
                },
            ],
        )
    }
}

/// The sum of the four SADs of a 2x2 group of blocks: `first`, its right
/// neighbour and the two below them in a raster `stride` blocks wide.
fn quad_sum(sads: &[u16], first: usize, stride: usize) -> u32 {
    [first, first + 1, first + stride, first + stride + 1]
        .iter()
        .map(|&i| u32::from(sads[i]))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::{AT_16, Level, Mv, SB, SbBest};
    use nc_common::Plane;

    /// A gathered block equals what a border wide enough to hold it reads.
    #[test]
    fn gathered_blocks_match_the_extended_border() {
        let (width, height, wide) = (160, 72, 3 * SB);
        let mut plane = Plane::new(width, height, wide).unwrap();
        let mut view = plane.view_mut();
        for y in 0..height {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                *sample = (x * 7 + y * 13) as u8;
            }
        }
        plane.extend_borders();
        let level = Level::from_plane(&plane, &plane);
        let mut block = [0u8; SB * SB];
        for (x, y) in [(0, 0), (64, 0), (128, 64), (96, 32)] {
            for mv in [(-130, -3), (40, 70), (-70, 100), (0, 0), (127, -128)] {
                let mv = Mv::new(mv.0, mv.1);
                level.gathered(
                    (x + isize::from(mv.x), y + isize::from(mv.y)),
                    SB,
                    &mut block,
                );
                let (px, py) = level.position(x, y, mv);
                for (r, row) in block.as_chunks::<SB>().0.iter().enumerate() {
                    let wide_row = &level.reference.row(py + r)[px..px + SB];
                    assert_eq!(row, wide_row, "block at ({x}, {y}) mv {mv:?} row {r}");
                }
            }
        }
    }

    /// The two-pass mean-removed variance the integer form replaced.
    fn two_pass(sads: &[u16]) -> f32 {
        let n = sads.len() as f64;
        let mean = sads.iter().map(|&s| f64::from(s)).sum::<f64>() / n;
        let var = sads
            .iter()
            .map(|&s| (f64::from(s) - mean).powi(2))
            .sum::<f64>()
            / n;
        var as f32
    }

    #[test]
    fn integer_cost_variance_matches_two_pass_bit_for_bit() {
        // Largest 8x8 SAD (64 * 255) and a pseudo-random spread below it.
        const MAX_SAD: u64 = 64 * 255;
        let mut state = 0x9e37_79b9_u64;
        for case in 0..2000 {
            let mut best = SbBest::default();
            for sad in &mut best.0.small[..AT_16] {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                *sad = match case % 4 {
                    0 => ((state >> 33) % (MAX_SAD + 1)) as u16,
                    1 => ((state >> 33) % 64) as u16,
                    2 => {
                        if state >> 63 == 0 {
                            0
                        } else {
                            MAX_SAD as u16
                        }
                    }
                    _ => (MAX_SAD - (state >> 33) % 16) as u16,
                };
            }
            assert_eq!(
                best.cost_variance_8x8().to_bits(),
                two_pass(&best.0.small[..AT_16]).to_bits(),
                "case {case}"
            );
        }
    }
}
