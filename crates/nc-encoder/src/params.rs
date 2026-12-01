//! Tunable heuristic parameters.
//!
//! The encoder's thresholds and multipliers interact, so tuning them one at a
//! time misses the joint optimum, and different speed/quality trade-offs want
//! different sets of values. Every such constant is therefore a named,
//! range-checked parameter:
//!
//! - each area declares a typed group with [`param_group!`] (its fields are
//!   plain `f32`s read once per encoder, so a lookup never sits in a hot
//!   loop);
//! - [`ParamOverrides`] holds the values a user (CLI, preset file, tuner)
//!   changed; everything else keeps its default, and the defaults are the
//!   values the encoder was tuned with by hand;
//! - [`engine_specs`] (plus a backend's own [`CodecBackend::PARAM_SPECS`],
//!   declared with the same exported macro)
//!   lists every parameter with its default, range and what it trades, for
//!   `nanocodec params` and the tuner (`eval/nceval/tune.py`).
//!
//! [`CodecBackend::PARAM_SPECS`]: crate::backend::CodecBackend::PARAM_SPECS

use std::collections::BTreeMap;
use std::fmt;

use nc_analysis::linear_threshold::{
    LinearThreshold, flag_feature, log_lambda_feature, noise_feature,
};

/// One tunable parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParamSpec {
    /// Dotted name, `area.parameter`.
    pub name: &'static str,
    /// The hand-tuned value.
    pub default: f32,
    /// Smallest accepted value.
    pub min: f32,
    /// Largest accepted value.
    pub max: f32,
    /// What raising the value trades, in one line.
    pub doc: &'static str,
}

/// Values set away from their defaults, by parameter name.
#[derive(Debug, Clone, Default)]
pub struct ParamOverrides(BTreeMap<String, f32>);

impl PartialEq for ParamOverrides {
    fn eq(&self, other: &Self) -> bool {
        self.0.len() == other.0.len()
            && self
                .0
                .iter()
                .zip(&other.0)
                .all(|((a, x), (b, y))| a == b && x.to_bits() == y.to_bits())
    }
}

impl Eq for ParamOverrides {}

/// A parameter override that does not fit the registry.
#[derive(Debug, Clone)]
pub enum ParamError {
    /// No parameter has this name.
    Unknown(String),
    /// A non-base frame setting (`nonbase.<name>`, `frame_role.rs`) names a
    /// parameter that is not re-read per frame, or one that defines the
    /// base cadence itself.
    NotPerFrame(String),
    /// The value is outside the parameter's range.
    OutOfRange {
        /// Parameter name.
        name: String,
        /// Requested value.
        value: f32,
        /// Accepted range.
        min: f32,
        /// Accepted range.
        max: f32,
    },
}

impl fmt::Display for ParamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(name) => write!(f, "unknown parameter '{name}' (see `nanocodec params`)"),
            Self::NotPerFrame(name) => write!(
                f,
                "parameter '{name}' cannot take a per-role (non-base or key) frame value: it is not re-read per frame"
            ),
            Self::OutOfRange {
                name,
                value,
                min,
                max,
            } => write!(f, "parameter {name} = {value} outside {min}..={max}"),
        }
    }
}

impl PartialEq for ParamError {
    fn eq(&self, other: &Self) -> bool {
        // Compare values bit for bit, so the type can be `Eq` (configs are).
        self.to_string() == other.to_string()
    }
}

impl Eq for ParamError {}

impl std::error::Error for ParamError {}

impl ParamOverrides {
    /// Set `name` to `value` (checked against the registry later, by
    /// [`ParamOverrides::validate`]).
    pub fn set(&mut self, name: &str, value: f32) {
        self.0.insert(name.to_owned(), value);
    }

    /// Drop the override of `name`, if any: `name` takes its default again.
    pub fn remove(&mut self, name: &str) {
        self.0.remove(name);
    }

    /// Whether `name` has an explicit override in this map.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    /// The explicit override of `name`, if this map has one.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<f32> {
        self.0.get(name).copied()
    }

    /// These overrides with every input frame coded (`hold.enable` = 0):
    /// for tests that encode a repeated picture to exercise coding itself.
    #[must_use]
    pub fn coding_every_frame(mut self) -> Self {
        self.set("hold.enable", 0.);
        self
    }

    /// The value of `spec`: its override if set, else its default.
    #[must_use]
    pub fn value(&self, spec: &ParamSpec) -> f32 {
        self.0.get(spec.name).copied().unwrap_or(spec.default)
    }

    /// `base` settings with every override in `self` taking precedence: how a
    /// codec's own defaults for shared engine parameters
    /// ([`CodecBackend::DEFAULT_PARAMS`](crate::CodecBackend::DEFAULT_PARAMS))
    /// sit beneath the caller's presets and `--param` settings.
    #[must_use]
    pub fn layered_over(&self, base: &[(&str, f32)]) -> Self {
        let mut merged: BTreeMap<String, f32> = base
            .iter()
            .map(|&(name, value)| (name.to_owned(), value))
            .collect();
        merged.extend(self.0.iter().map(|(name, &value)| (name.clone(), value)));
        Self(merged)
    }

    /// The overrides whose names start with `prefix`, with the prefix
    /// removed, and the rest: how the non-base frame settings
    /// (`nonbase.<name>`) are separated from the ordinary ones.
    #[must_use]
    pub fn split_prefix(&self, prefix: &str) -> (Self, Self) {
        let (prefixed, rest): (BTreeMap<_, _>, BTreeMap<_, _>) = self
            .0
            .iter()
            .map(|(name, &value)| (name.clone(), value))
            .partition(|(name, _)| name.starts_with(prefix));
        let stripped = prefixed
            .into_iter()
            .map(|(name, value)| (name[prefix.len()..].to_owned(), value))
            .collect();
        (Self(stripped), Self(rest))
    }

    /// `self` with every override in `top` taking precedence.
    #[must_use]
    pub fn overlaid_with(&self, top: &Self) -> Self {
        let mut merged = self.0.clone();
        merged.extend(top.0.iter().map(|(name, &value)| (name.clone(), value)));
        Self(merged)
    }

    /// The names of the overridden parameters, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    /// Whether no parameter is overridden.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Every override must name a parameter in `specs` and lie in its range.
    ///
    /// # Errors
    /// The first override that does not.
    pub fn validate(&self, specs: &[&[ParamSpec]]) -> Result<(), ParamError> {
        for (name, &value) in &self.0 {
            let spec = specs
                .iter()
                .flat_map(|group| group.iter())
                .find(|s| s.name == name)
                .ok_or_else(|| ParamError::Unknown(name.clone()))?;
            if !(spec.min..=spec.max).contains(&value) {
                return Err(ParamError::OutOfRange {
                    name: name.clone(),
                    value,
                    min: spec.min,
                    max: spec.max,
                });
            }
        }
        Ok(())
    }
}

/// Declare a group of tunable parameters: a struct of `f32` fields, its
/// [`ParamSpec`]s (`SPECS`, named `prefix.field`) and a constructor that
/// reads overrides. Each field is `name: default, [min, max], "doc"`.
#[macro_export]
macro_rules! param_group {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident ($prefix:literal) {
            $( $(#[$fmeta:meta])* $field:ident : $default:expr, [$min:expr, $max:expr], $doc:literal ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq)]
        $vis struct $name {
            $( $(#[$fmeta])* #[doc = $doc] pub $field: f32, )*
        }

        impl $name {
            /// The group's parameters, in declaration order.
            pub const SPECS: &'static [$crate::params::ParamSpec] = &[
                $( $crate::params::ParamSpec {
                    name: concat!($prefix, ".", stringify!($field)),
                    default: $default,
                    min: $min,
                    max: $max,
                    doc: $doc,
                }, )*
            ];

            /// The group's values: overrides where set, defaults elsewhere.
            #[must_use]
            pub fn from_overrides(overrides: &$crate::params::ParamOverrides) -> Self {
                let mut specs = Self::SPECS.iter();
                Self {
                    $( $field: overrides.value(specs.next().expect("one spec per field")), )*
                }
            }

            /// These values with `overrides` on top: only the parameters it
            /// names change.
            #[must_use]
            pub fn with_overrides(self, overrides: &$crate::params::ParamOverrides) -> Self {
                let mut specs = Self::SPECS.iter();
                Self {
                    $( $field: overrides
                        .get(specs.next().expect("one spec per field").name)
                        .unwrap_or(self.$field), )*
                }
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::from_overrides(&$crate::params::ParamOverrides::default())
            }
        }
    };
}

param_group! {
    /// The partition planner (`partition_plan.rs`, SVT's very-light PD0 and
    /// depth removal).
    pub struct PlannerParams ("planner") {
        /// See `partition_plan.rs` for the measurements behind the default.
        lambda_scale: 2.0, [0.25, 8.0],
            "planner λ multiple of the mode-decision λ: higher splits less",
        noise_split: 0.0, [0.0, 1.0],
            "1 splits a still node of 32x32 or more that fails the noise skip's test (`decision.noise_skip`) when some of its quarters pass it, so they can skip: more of a noisy still picture is skipped (AV1 and HEVC plan large leaves)",
        distortion_cap_per_lambda: 0.125, [0.0, 1.0],
            "per-sample distortion cap as a fraction of planner λ: higher lets noisy blocks split",
        split_rate_factor: 2.0, [0.5, 4.0],
            "multiple of the split symbol's bits: higher splits less",
        /// See `Planner::leaf_bits`.
        leaf_bits: 0.0, [0.0, 64.0],
            "mode and vector bits charged to every planned inter leaf (0 = the backend's estimate): higher splits less, as each extra block pays its signalling",
        /// See `Planner::distortion`.
        dc_bits: 4.0, [0.0, 256.0],
            "bits a leaf's mean residual costs to code, in planner λ: its mean error counts as distortion up to this cost (0 = free, SVT's variance): higher splits less where coarse quantisation leaves block means uncoded",
        bias_base: 1100.0, [800.0, 1400.0],
            "parent cost multiplier (‰) before quantiser slope: higher favours splitting",
        bias_q_slope: 150.0, [0.0, 400.0],
            "parent cost multiplier reduction (‰) at the top quantiser: higher keeps more parents at high QP",
        bias_min: 900.0, [700.0, 1100.0],
            "lowest parent bias (‰)",
        bias_max: 1200.0, [1000.0, 1500.0],
            "highest parent bias (‰)",
        /// SVT's `HIGH_8x8_DIST_VAR_TH` (50000) capped too often for us; 3x
        /// keeps more 64x64 leaves where the planner's cost already prefers
        /// them. Real-use screen at k 0.1: AV1 proxy-6 `J_real` −0.6%, HEVC
        /// proxy-4 −0.3%, no guards (500000: AV1 −0.7%); 720p AV1
        /// `FoodMarket` 100 kbps MS-SSIM .769 → .773.
        high_8x8_cost_variance: 150_000.0, [5_000.0, 1_000_000.0],
            "8x8 cost spread above which blocks are capped at 32x32: lower caps more",
        /// No depth removal by default (2026-11-15): the planner keeps the
        /// 16x16 and 8x8 children it would drop. Adoption screens (k 0.1,
        /// pool draw 2026-11-15, L3 600 f): HEVC -1.01% (with merge 4),
        /// AV2 -3.12% (with parity hiding), AV1 -0.66% [-1.13, -0.24], VVC
        /// +0.01% [-0.02, +0.05] (equal), VP9 -0.06% [-0.20, +0.08] (BETTER). AV1 tripped the periodic-key
        /// pulse guard by 0.01 dB (+0.26 > +0.25), adopted on judgement. The Fast presets
        /// pin the old 25 / 50.
        depth_removal_th_32_16: 0.0, [0.0, 200.0],
            "depth removal 32→16 improvement threshold (‰): higher removes small blocks more",
        depth_removal_th_16_8: 0.0, [0.0, 400.0],
            "depth removal 16→8 improvement threshold (‰): higher removes small blocks more",
        depth_removal_qp_scale: 2.0, [0.0, 8.0],
            "depth removal threshold multiplier: higher removes small blocks more",
        /// SVT's absolute depth-removal rule (`set_depth_removal_level_controls`:
        /// `cost_32 < RDCOST(λ, 8192, 512 · 6)`, about 0.75 SAD per sample plus
        /// a λ term), with its λ term carried by the quantizer step instead, so
        /// one value serves every quantizer. 0 (off) by default.
        depth_removal_sad_per_step: 0.0, [0.0, 4.0],
            "a superblock whose best 32x32 motion-search SAD per sample is below this many quantizer sample steps is not split below 32x32 (0: off): higher keeps more superblocks in large blocks",
        depth_removal_min_quantizer: 0.0, [0.0, 1.0],
            "relative quantizer (0 finest, 1 coarsest) below which depth removal is skipped: higher keeps small blocks on offer at fine quantizers, at more planning work",
        /// 4 (16x16) is SVT M10+ (`partition_plan.rs`); 3 re-allows 8x8
        /// inter blocks, 5 stops at 32x32.
        inter_min_log2: 4.0, [3.0, 5.0],
            "smallest planned inter block inside the frame (log2, rounded): lower splits finer at extra planning and mode-decision work",
        /// The fine-floor gate (`fine_floor.rs`): all 0 (off) keeps the
        /// floor on every superblock, byte-identical.
        fine_floor_bias: 0.0, [-4.0, 4.0],
            "the fine-floor gate's score where every feature is 0: per inter superblock the floor `planner.inter_min_log2` holds where the score (with the other `fine_floor_*` terms) is at least 0, else it is one level higher (all terms 0: off, the floor everywhere): higher allows the smallest blocks on more superblocks, at more planning and trial work",
        fine_floor_camera: 0.0, [-4.0, 4.0],
            "fine-floor score per unit of ln(1 + the frame's camera motion, luma samples per frame, from the global motion fit)",
        fine_floor_static: 0.0, [-4.0, 4.0],
            "fine-floor score per unit of the frame's static-block share (pre-analysis, 0..1)",
        fine_floor_motion_gain: 0.0, [-4.0, 4.0],
            "fine-floor score per unit of ln(best 16x16 motion-search SAD sum / best 8x8 SAD sum) over the superblock: what finer vectors predict better",
        fine_floor_residual: 0.0, [-4.0, 4.0],
            "fine-floor score per unit of ln(1 + best 16x16 motion-search SAD per sample / quantizer step): the residual left at 16x16",
        /// Rows of screen text at a pitch that is not a multiple of 16 jump
        /// by whole samples on different frames, so one 16x16 holds rows
        /// with different motion (`partition_plan.rs` "Motion-gated floor").
        /// 0 (off) by default.
        inter_floor_motion_gate: 0.0, [0.0, 16.0],
            "a block at the inter floor (`planner.inter_min_log2`) whose quadrants' motion-search vectors differ by at least this many whole samples may also be split one level below it (0: off): lower opens the floor more often, at more planning work",
        /// Camera content rarely has quadrants that each match exactly at
        /// their own vector; text that moved by whole samples does. The
        /// vector test alone opened the floor on natural clips too.
        inter_floor_sad_ratio: 1.0, [0.0, 1.0],
            "with the motion-gated floor on, it opens only where the quadrants' own motion-search SADs sum to at most this fraction of the block's (1: no SAD test): lower opens it only where the quadrants' own vectors predict them much better",
        /// One test for every early no-split exit (`split_override.rs`):
        /// the floors, depth removal, the selector-off split decision and
        /// H.264's partition gates. On for every codec and preset: the demo's
        /// scrolling-text scene gained 5-10 dB luma on every rung with an
        /// inter floor (ledger `shared-split-override-past-early-no-split-exits`).
        // The 11-23 baseline value (2026-11-28): its later adoption is replayed through the front gate.
        split_override: 0.0, [0.0, 1.0],
            "1 splits any block whose quadrants' motion-search vectors differ by `planner.split_override_samples` whole samples and whose quadrants at their own vectors have at most `planner.split_override_sad_share` of its SAD, past the inter floor, depth removal, the split decision and H.264's partition gates (`split_override.rs`): screen text whose rows snap apart; 0 leaves those exits as they are",
        split_override_samples: 1.0, [1.0, 16.0],
            "with `planner.split_override`: whole samples two quadrant vectors must differ by: higher opens only on larger relative motion",
        split_override_sad_share: 0.1, [0.0, 1.0],
            "with `planner.split_override`: largest share of the block's one-vector SAD the quadrants' summed SADs may be: higher opens more often (camera noise and texture above about 0.25)",
        split_override_min_gain: 0.0, [0.0, 16.0],
            "with `planner.split_override`: smallest SAD per sample the quadrants' own vectors must save over the block's one vector: higher keeps flat, static and noisy areas closed",
        split_override_force: 0.0, [0.0, 1.0],
            "with `planner.split_override`: 1 splits every block above one whose quadrants move apart, 0 offers their split to the selector's evidence instead: 0 changes fewer camera blocks",
        split_override_share_per_step: 0.0, [0.0, 1.0],
            "with `planner.split_override`: share added per quantizer step of the block's one-vector SAD per sample (capped at 0.9): higher lets blocks whose residual is large against the step split at a smaller relative gain",
        /// 2 vs fixed 16x16 (with AV1's then key-frame chroma scaling), AV1 TRAIN6
        /// 150f: PSNR-YUV/V1 BD −3.78%/−5.04%, every clip better on both;
        /// about +110–215M instructions per 720p key frame.
        intra_plan: 2.0, [0.0, 2.0],
            "key frames: 0 codes the configured fixed block size, 1 plans the partition by source variance, 2 by the backend's transform-based leaf cost where it has one (AV1; others keep the fixed size), at extra planning work",
        /// 1050: the transform leaf cost predicts DC only, so it misses what
        /// smaller blocks gain from their own directions (a 64x64 VVC CU
        /// with 32-point units costs the same as its four 32x32 CUs). `VVenC`'s
        /// all-intra partitions in our encoder gain ~5% YUV; 1050, all-intra
        /// fixed-QP BD (4 TRAIN clips, PSNR-YUV): VVC −1.1%, AV1 −1.1%, HEVC
        /// −1.6%, VP9 −1.1%, AV2 −1.9%. Real-use screen at k 0.1, proxy-6:
        /// VVC `J_real` −0.6%, AV1 −0.4%, no guards. Best-of-four-directions
        /// leaf costs gain luma but lose chroma (+0.2% to +2.4% YUV), also
        /// with a reference-noise term (docs/handoff/res-indep.md).
        intra_bias: 1050.0, [800.0, 1400.0],
            "key-frame parent cost multiplier (‰): higher favours smaller intra blocks, spending more work and partition bits for finer prediction",
        intra_min_log2: 3.0, [3.0, 6.0],
            "smallest planned key-frame block (log2): higher is faster and cheaper to signal, but predicts detail worse",
        /// Key-plan rectangles (`key_plan.rs` "Shapes"), only for backends
        /// declaring key-frame shapes (VVC `vvc.intra_mtt`).
        key_shape_ratio: 0.0, [0.0, 2.0],
            "key frames, transform planning: a planned leaf becomes the backend's cheapest rectangular shape where the shape's estimated cost (its parts' leaf costs and shape bits) is below this fraction of the leaf's (0: no shapes): higher plans more rectangles; with the key RD search they are then coded against the leaf",
        intra_flat_stop: 0.0, [0.0, 16.0],
            "key frames: a node whose leaf costs at most this many λ per 8x8 of its area is kept whole without planning its quadrants (0: off): higher is faster, keeping smooth areas in large blocks",
        /// Rectangular leaves (`partition_plan.rs` "Rectangular shapes"),
        /// only for backends declaring shapes.
        rect_min_log2: 3.0, [2.0, 6.0],
            "smallest side (log2) of a planned rectangular inter leaf: higher plans fewer, larger shapes at less planning work",
        rect_against_leaf: 1.0, [0.0, 1.0],
            "1 offers rectangular shapes where the square plan is one leaf as well as where it splits; 0 only replaces quad splits (fewer, cheaper shapes)",
        rect_bias: 1000.0, [800.0, 3000.0],
            "rectangular shape cost multiplier (‰) against the plan it competes with: higher plans fewer shapes (each extra leaf's signalling is not in the planner's cost)",
        rect_motion_gate: 1.0, [0.0, 16.0],
            "measure a rectangular shape only where every motion-search vector of one leaf differs from every one of the next by at least this many whole samples (0 measures every declared shape): higher is faster, with fewer shapes",
        /// Speed gate of the zero-out trial (`partition_plan.rs` "Zero-out"):
        /// skips it where the leaf's residual sigma is below this fraction
        /// of the step, where the four leaves' fine detail would quantise
        /// to zero too. VVC Default instructions (gate, 30 f, QP 36,
        /// Johnny): ungated +14 %, 0.2 -0.8 % against the former QP floor;
        /// `pool_meva_hospital_g301` CBR 150 / 400 mean PSNR-Y 0: 41.65 /
        /// 46.36, 0.1: 41.70 / 46.36, 0.2: 41.78 / 46.57, 0.3: 41.43 / 46.49.
        zero_out_gate: 0.2, [0.0, 1.0],
            "inter leaves larger than the backend's full-spectrum transform (VVC's 64-point units) are confirmed against four leaves by coded cost only where their residual's standard deviation is at least this fraction of the quantizer step (0: always): higher skips more trials, keeping large leaves whose fine detail would quantise away anyway",
        /// The zero-trial split selector (`split_selector.rs`).
        split_selector: 0.0, [0.0, 1.0],
            "1 shifts the inter planner's parent bias at each node by a fitted function of its residual, quadrant and motion-search evidence (`split_selector.rs`), 0 compares the plain variance costs: 1 follows the coded cost's split decisions more closely at no coding work",
        split_selector_scale: 1.0, [0.0, 3.0],
            "multiple of the split selector's fitted bias shift (`planner.split_selector`): 0 is the plain planner, higher trusts the selector more",
        /// Tuned corrections to the selector's fitted `h` (`split_selector.rs`
        /// `SelectorTerms`): all 0 is the fitted selector exactly.
        split_selector_d_bias: 0.0, [-2.0, 2.0],
            "with the split selector on, added to the selector's intercept (positive favours the split; 0: the fitted selector)",
        split_selector_d_residual: 0.0, [-2.0, 2.0],
            "with the split selector on, added to its coefficient of ln(1 + residual variance per sample / λ) (positive favours the split; 0: the fitted selector)",
        split_selector_d_mean: 0.0, [-2.0, 2.0],
            "with the split selector on, added to its coefficient of ln(1 + mean residual energy per sample / λ) (positive favours the split; 0: the fitted selector)",
        split_selector_d_quadrant_gain: 0.0, [-2.0, 2.0],
            "with the split selector on, added to its coefficient of ln(quadrant variance sum / node variance) (positive favours the split; 0: the fitted selector)",
        split_selector_d_quadrant_imbalance: 0.0, [-2.0, 2.0],
            "with the split selector on, added to its coefficient of ln(largest / smallest quadrant variance) (positive favours the split; 0: the fitted selector)",
        split_selector_d_vector_distance: 0.0, [-2.0, 2.0],
            "with the split selector on, added to its coefficient of ln(1 + quadrant vector distance) (positive favours the split; 0: the fitted selector)",
        split_selector_d_search_split_gain: 0.0, [-2.0, 2.0],
            "with the split selector on, added to its coefficient of ln(split SAD / whole SAD) (positive favours the split; 0: the fitted selector)",
        split_selector_d_node_64: 0.0, [-2.0, 2.0],
            "with the split selector on, added to its 64x64-node term (positive favours the split; 0: the fitted selector)",
        split_selector_d_node_32: 0.0, [-2.0, 2.0],
            "with the split selector on, a 32x32-node term (the fit has none) (positive favours the split; 0: the fitted selector)",
        split_selector_d_lambda: 0.0, [-2.0, 2.0],
            "with the split selector on, a term per unit of ln λ (the fit has none) (positive favours the split; 0: the fitted selector)",
        /// The distilled flip guide (`flip_guide.rs`): an oracle-grade
        /// experiment, default off.
        flip_tree: 0.0, [0.0, 8.0],
            "k > 0 has the inter planner take the other choice of leaf or quad split wherever the k-th generated decision tree (`flip_trees.rs`, distilled from the RD partition search) says the search would, without a trial; 0 keeps the planner's choice",
        flip_direction: 0.0, [0.0, 2.0],
            "with the flip guide on (`planner.flip_tree`), which flips it may make (rounded): 0 both, 1 only a planned split coded as its leaf, 2 only a planned leaf split",
        rect_rd: 0.0, [0.0, 1.0],
            "1 has the backend's inter rate-distortion cost (sub-sample vector, transform, quantisation, coefficient and mode bits) confirm each shape the variance model plans against the square plan, 0 trusts the variance model: 1 rejects shapes that cost more to code, at a coded-cost trial per planned shape",
        /// The RD partition search (`rd_split.rs`): inter-picture nodes
        /// decided by coding their candidates, for backends with node
        /// trials (`CodecBackend::begin_node_trial`).
        rd_split: 0.0, [0.0, 1.0],
            "1 decides each inter node's partition by coding its candidates (leaf, quad split, rectangular shapes near the plan) and keeping the cheapest coded one, 0 codes the planned partition: 1 is much slower, better partitions",
        rd_split_deeper: 1.0, [0.0, 3.0],
            "with the RD partition search on, quad splits are tried up to this many levels below the planned leaves (rounded): higher is slower, finer partitions on offer",
        rd_split_shallower: 1.0, [0.0, 3.0],
            "with the RD partition search on, leaves are tried up to this many levels above the planned leaves (rounded): higher is slower, larger leaves on offer",
        rd_split_shapes: 2.0, [0.0, 2.0],
            "with the RD partition search on, which nodes also try the backend's rectangular shapes (rounded): 0 only the planned shape, 1 nodes the plan codes as a leaf or shape, 2 wherever a leaf is tried: higher is slower",
        rd_split_shape_gate: 0.0, [0.0, 16.0],
            "with the RD partition search on, a shape beyond the planned one is tried only where the motion search separates its parts by at least this many whole samples (0: always): higher is faster",
        rd_split_skip_exit: 1.0, [0.0, 1.0],
            "with the RD partition search on, 1 tries nothing smaller at a node whose planned leaf codes as a skip CU: faster, rarely worse",
        rd_split_margin: 0.0, [0.0, 4.0],
            "with the RD partition search on, a planned node is also coded the other way (split for a planned leaf, leaf for a planned split) only where the planner's cost of that alternative is below this multiple of its choice's (0: everywhere): lower is faster, searches only the nodes the variance model nearly tied",
        /// The context gate (`rd_split.rs`, `depth_context.rs`).
        rd_split_context: 0.0, [0.0, 1.0],
            "with the RD partition search on, 1 tries a planned node's alternative (split for a leaf, leaf for a split) only where the leaves coded around it (left and above neighbours, the co-located area of the last frame) suggest it (`rd_split_deepen_context`, `rd_split_merge_context`), 0 everywhere: 1 is faster",
        rd_split_deepen_context: -1.0, [-3.0, 3.0],
            "with the context gate on, a planned leaf tries the split only where the smaller of its neighbours' and co-located leaf levels, relative to its own, is at most this (rounded): lower is faster",
        rd_split_merge_context: -1.0, [-4.0, 4.0],
            "with the context gate on, a planned split tries the leaf only where its neighbours' and co-located leaf levels relative to its own (each clamped to +-2) sum to at least this (rounded): higher is faster",
        rd_split_frame_period: 1.0, [1.0, 16.0],
            "with the RD partition search on, it runs on one inter frame in this many (rounded; the others code their plan): higher is faster",
        rd_split_deepen_residual: 0.0, [0.0, 4.0],
            "with the RD partition search on, a planned leaf tries the split only where its residual variance per sample (at its search vector, from planning) is at least this many λ (0: everywhere): higher is faster",
        rd_split_merge_skipped: 0.0, [0.0, 1.0],
            "with the RD partition search on, 1 has a planned split try the leaf only where every leaf of its coded split is a skip: faster",
        rd_split_context_period: 0.0, [0.0, 64.0],
            "with the context gate on, one superblock in this many (rotating by frame; 0: none) is searched without the gate, so a partition the gated context keeps agreeing with is still re-checked: lower is slower",
        /// The context gate's thresholds as linear functions of the node's
        /// features (`rd_split.rs` `ContextShift`, `linear_threshold.rs`):
        /// all 0 is the fixed thresholds above exactly. Tuned on encodes.
        rd_split_deepen_shift_bias: 0.0, [-3.0, 3.0],
            "with the context gate on, added to `rd_split_deepen_context` (with the other deepen shift terms): higher tries the split at more planned leaves",
        rd_split_deepen_shift_neighbours: 0.0, [-3.0, 3.0],
            "deepen threshold shift per level of the neighbours' leaf log2 relative to the node (clamped to +-2)",
        rd_split_deepen_shift_co_located: 0.0, [-3.0, 3.0],
            "deepen threshold shift per level of the last frame's co-located leaf log2 relative to the node (clamped to +-2)",
        rd_split_deepen_shift_size: 0.0, [-3.0, 3.0],
            "deepen threshold shift per level of the node's log2 size above 16x16",
        rd_split_deepen_shift_margin: 0.0, [-3.0, 3.0],
            "deepen threshold shift per unit of ln(planner margin) (clamped to [0, 2]; the planner then records its margins)",
        rd_split_deepen_shift_residual: 0.0, [-3.0, 3.0],
            "deepen threshold shift per unit of log2(the planned leaf's residual variance per sample / λ) (clamped to +-4)",
        rd_split_merge_shift_bias: 0.0, [-3.0, 3.0],
            "with the context gate on, added to `rd_split_merge_context` (with the other merge shift terms): higher tries the leaf at fewer planned splits",
        rd_split_merge_shift_neighbours: 0.0, [-3.0, 3.0],
            "merge threshold shift per level of the neighbours' leaf log2 relative to the node (clamped to +-2)",
        rd_split_merge_shift_co_located: 0.0, [-3.0, 3.0],
            "merge threshold shift per level of the last frame's co-located leaf log2 relative to the node (clamped to +-2)",
        rd_split_merge_shift_size: 0.0, [-3.0, 3.0],
            "merge threshold shift per level of the node's log2 size above 16x16",
        rd_split_merge_shift_margin: 0.0, [-3.0, 3.0],
            "merge threshold shift per unit of ln(planner margin) (clamped to [0, 2]; the planner then records its margins)",
        /// The post-trial stop (`rd_split.rs` `FirstTrialStop`): a planned
        /// inter node skips its alternatives where `bias + w · features` of
        /// its planned candidate's coding is above 0; all 0 never stops.
        rd_split_stop_bias: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term the score's constant: a positive score skips the planned node's other candidates (all 0: never)",
        rd_split_stop_cost: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per unit of ln(1 + the planned candidate's coded cost per sample / λ): a positive score skips the planned node's other candidates (all 0: never)",
        rd_split_stop_bits: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per unit of ln(1 + its bits per 8x8): a positive score skips the planned node's other candidates (all 0: never)",
        rd_split_stop_distortion: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per unit of ln(1 + its distortion per sample / λ): a positive score skips the planned node's other candidates (all 0: never)",
        rd_split_stop_skip: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term for a planned leaf coded as a skip CU: a positive score skips the planned node's other candidates (all 0: never)",
        rd_split_stop_nonzero: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per unit of ln(1 + its non-zero levels per 8x8): a positive score skips the planned node's other candidates (all 0: never)",
        rd_split_stop_planned_split: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term for a planned split (0: a planned leaf): a positive score skips the planned node's other candidates (all 0: never)",
        rd_split_stop_size: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per level of the node's log2 size above 16x16: a positive score skips the planned node's other candidates (all 0: never)",
        rd_split_stop_margin: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per unit of ln(planner margin) (clamped to [0, 2]; the planner then records its margins): a positive score skips the planned node's other candidates (all 0: never)",
        rd_split_stop_neighbours: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per level of the neighbours' leaf log2 relative to the node (clamped to +-2): a positive score skips the planned node's other candidates (all 0: never)",
        rd_split_stop_co_located: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per level of the co-located leaf log2 relative to the node (clamped to +-2): a positive score skips the planned node's other candidates (all 0: never)",
        /// The stop network's terms (`stop_value.rs`), added to the post-trial
        /// stop's score: `Σ net_h{j} · h_j − net_weight · value`, the network's
        /// last hidden activations (in [0, 1]) and its predicted value of the
        /// alternatives (the stop's bias is the constant). All 0: the network
        /// is not run (the linear stop exactly). Tuned on encodes; the hidden
        /// layers are fitted offline.
        rd_split_stop_net_weight: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per unit of minus the stop network's predicted log value of the planned node's other candidates: a positive score skips them (all net terms 0: the network is off)",
        rd_split_stop_net_h0: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per unit of the stop network's last hidden activation 0 (in [0, 1]): a positive score skips the planned node's other candidates (all net terms 0: the network is off)",
        rd_split_stop_net_h1: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per unit of the stop network's last hidden activation 1 (in [0, 1]): a positive score skips the planned node's other candidates (all net terms 0: the network is off)",
        rd_split_stop_net_h2: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per unit of the stop network's last hidden activation 2 (in [0, 1]): a positive score skips the planned node's other candidates (all net terms 0: the network is off)",
        rd_split_stop_net_h3: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per unit of the stop network's last hidden activation 3 (in [0, 1]): a positive score skips the planned node's other candidates (all net terms 0: the network is off)",
        rd_split_stop_net_h4: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per unit of the stop network's last hidden activation 4 (in [0, 1]): a positive score skips the planned node's other candidates (all net terms 0: the network is off)",
        rd_split_stop_net_h5: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per unit of the stop network's last hidden activation 5 (in [0, 1]): a positive score skips the planned node's other candidates (all net terms 0: the network is off)",
        rd_split_stop_net_h6: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per unit of the stop network's last hidden activation 6 (in [0, 1]): a positive score skips the planned node's other candidates (all net terms 0: the network is off)",
        rd_split_stop_net_h7: 0.0, [-8.0, 8.0],
            "with the RD partition search on, the post-trial stop's term per unit of the stop network's last hidden activation 7 (in [0, 1]): a positive score skips the planned node's other candidates (all net terms 0: the network is off)",
        rd_split_tt_margin: 0.05, [0.0, 1.0],
            "with the RD partition search on, a ternary shape is tried only where the binary shape of its direction cost at most this fraction more than the best so far (1: always): lower is faster",
        rd_split_tail_satd: 0.0, [0.0, 1.0],
            "with the RD partition search on, fraction of an approximate luma SATD tail cost counted when pruning a split or shape near its bound (0: exact search without this estimate)",
        /// The RD partition search on key frames (`rd_split.rs` "Key
        /// frames"): needs the key plan (`intra_plan` above 0) and the
        /// backend's node trials. Measured in
        /// docs/analysis/key-frame-rdo-2026-11-21.md.
        key_rd_split: 0.0, [0.0, 1.0],
            "key frames: 1 decides each node's partition by coding the leaf and the quad split near the key plan and keeping the cheaper coded one, 0 codes the planned partition: 1 is much slower on key frames only, better key partitions",
        /// Off by default: AV1 key rectangles (`av1.key_rect_partitions`),
        /// docs/analysis/key-frame-rdo-2026-11-21.md section 11.
        key_rd_shapes: 0.0, [0.0, 1.0],
            "key frames, with the key RD partition search on: 1 also tries the backend's rectangular partitions wherever a leaf is a candidate (each coded by coded cost)",
        /// Cheaper key rectangles (docs/analysis/av1-key-intra-2026-11-28.md
        /// section 5): the full search by default.
        key_rd_shape_leaves: 1.0, [0.0, 1.0],
            "with `planner.key_rd_shapes`, 1 tries rectangles at every node where a leaf is tried, 0 only at the key plan's leaves: lower is faster",
        /// The direction gate of key shapes (`shape_gradient.rs`).
        key_rd_shape_gradient: 0.0, [0.0, 4.0],
            "with `planner.key_rd_shapes`, a horizontal (vertical) shape is tried only where the source's luma changes from row to row (along the rows) at least this multiple of the other way (0: every shape): higher is faster, rectangles only along clearly directional content",
        /// The leaf-cost gate of key shapes (`rd_split.rs` "Key shapes").
        key_rd_shape_min_cost: 0.0, [0.0, 64.0],
            "with `planner.key_rd_shapes`, shapes are tried only where the leaf, coded first, costs at least this many λ per 8x8 of its area (0: always): higher is faster, rectangles only where the leaf predicts badly",
        key_rd_deeper: 1.0, [0.0, 3.0],
            "with the key-frame RD partition search on, quad splits are tried up to this many levels below the planned leaves (rounded): higher is slower, finer key partitions on offer",
        key_rd_shallower: 1.0, [0.0, 3.0],
            "with the key-frame RD partition search on, leaves are tried up to this many levels above the planned leaves (rounded): higher is slower, larger key blocks on offer",
        /// The key search's margin gate (`rd_split.rs` "Key frames"): the
        /// intra counterpart of `rd_split_margin`, read from the key plan's
        /// margins. Measured in docs/analysis/intra-selection-2026-11-21.md.
        key_rd_margin: 0.0, [0.0, 4.0],
            "with the key-frame RD partition search on, a planned key node is also coded the other way only where the key plan's cost of that alternative is below this multiple of its choice's (0: everywhere): lower is faster, searches only the nodes the transform estimate nearly tied",
        key_rd_merge_margin: 0.0, [0.0, 4.0],
            "with the key-frame RD partition search on, the margin gate's value for planned splits trying the leaf (0: `planner.key_rd_margin` for both directions): a plan that over-splits can search its merges wider than its splits",
        /// The key margins as a function of the key interval
        /// (`key_interval.rs`): 0 is the constant margins.
        key_rd_margin_ln_interval: 0.0, [-2.0, 2.0],
            "with the key RD search's margin gate on (`key_rd_margin` above 0), added to its margins per unit of ln(key period / 300 frames): positive searches more nodes on long GOPs, fewer on short ones (0: constant)",
        /// The fitted key-trial gate (`trial_gate.rs`): replaces the margin
        /// thresholds above where set. Measured in
        /// docs/analysis/learned-decisions-2026-11-22.md.
        key_rd_gate: 0.0, [0.0, 10000.0],
            "with the key-frame RD partition search on, above 0 a planned key node is also coded the other way only where the fitted trial gate predicts at least this gain per sample (1e-4 λ units; replaces `planner.key_rd_margin` and `planner.key_rd_merge_margin`): higher is faster, trials only the nodes worth most per sample",
        /// `key_rd_gate` as a function of the key interval
        /// (`key_interval.rs`): 0 is the constant gate.
        key_rd_gate_ln_interval: 0.0, [-2.0, 2.0],
            "with the fitted key-trial gate on (`key_rd_gate` above 0), the gate is divided by (key period / 300 frames) to this power (open-ended GOPs count as 10 s): positive trials more nodes on long GOPs, fewer on short ones, since a trial's gain is inherited by every frame up to the next key (0: constant)",
        key_rd_leaf_first: 0.0, [0.0, 1.0],
            "with the key-frame RD partition search on, 1 codes the leaf before a planned split where both are tried, so the split stops at the leaf's cost (same streams but for exact cost ties): faster where the plan over-splits",
        /// The leaf pass (`rd_split.rs` "Key frames, the leaf pass"): measured
        /// in docs/analysis/intra-cheap-2026-11-21.md.
        key_rd_leaf_pass: 0.0, [0.0, 1.0],
            "with the key-frame RD partition search and the key-frame leaf search (`decision.intra_rd_*`) on, 1 runs the leaf search only in a second coding of the chosen partition, not inside each partition trial: much faster, the partition is chosen with the backend's own modes",
    }
}

param_group! {
    /// Inter-frame mode decision (`decision.rs`, SVT's light PD1).
    pub struct DecisionParams ("decision") {
        /// A per-superblock switch for frames that have a second reference
        /// (`refs.*`): 0 on light superblocks (`light.decision.second_reference`,
        /// `effort_class.rs`) codes them from the primary reference alone.
        second_reference: 1.0, [0.0, 1.0],
            "1 tries the frame's second reference (and compound) for each inter leaf; 0 predicts from the primary reference only: 0 saves a mode decision per leaf",
        /// Low-delay bi-prediction from the primary reference at two
        /// vectors (`ReferenceChoice::PrimaryPair`, `decision/compound.rs`),
        /// for backends that code it (generalised B slices).
        bi_pair: 0.0, [0.0, 1.0],
            "1 tries, for each inter leaf whose primary choice is inter, the average of the primary reference at that vector and at a searched second vector (low-delay bi-prediction, backends that code it); 0 never: 1 costs about 13 block predictions per tried leaf plus 4 per refinement step",
        bi_pair_rd: 0.0, [0.0, 1.0],
            "with `decision.bi_pair`: 1 confirms a two-hypothesis winner on coded luma cost (transform, quantisation, residual bits) against the single-reference choice, as the reference encoders decide; 0 keeps the prediction-variance ranking",
        bi_pair_psy: 0.0, [0.0, 4.0],
            "with `decision.bi_pair`: blur term of two-hypothesis candidates, in squared error per unit of the AC energy the averaged prediction loses against the single-reference one (0 off): higher keeps more texture (VMAF, MS-SSIM) at a little PSNR",
        bi_pair_steps: 2.0, [0.0, 8.0],
            "with `decision.bi_pair`: quarter-sample refinement crosses of the second vector after its candidates are ranked (each 4 block predictions; stops early when a cross finds nothing cheaper): higher is slower",
        intra_gate_variance: 64.0, [0.0, 1024.0],
            "residual variance/sample above which DC intra is tried: lower tries intra more (slower)",
        /// A fixed variance gate admits the same blocks at every QP and
        /// every contrast: on dark or low-contrast video (VC-1K phone calls)
        /// no inter residual reaches 16/sample even where the coding noise
        /// at the clip's QP is a fifth of that, so intra never competes
        /// (docs/handoff/rd-depth.md). Positive values replace
        /// `intra_gate_variance` with this multiple of λ per sample: the
        /// gate follows the quantiser, not the content's brightness.
        /// The analysis' SADs are reused only where it measured the
        /// block's own reference (`analysis.recon_reference`): see
        /// `decision::zero_pruned`.
        analysis_zero_prune: 0.0, [0.0, 16.0],
            "if > 0, the zero vector is not ranked where the analysis measured it above this multiple of the search vector's SAD against the same reconstruction: lower prunes more (faster)",
        intra_gate_lambdas: 0.0, [0.0, 4.0],
            "if > 0, DC intra is tried above this many lambda of inter residual variance/sample (replaces the fixed variance gate): lower tries intra more (slower)",
        /// The shared gate on finer intra sizes (`intra_gate.rs`): H.264
        /// `I_NxN` against the best `Intra_16x16` SATD and the SATD-domain λ
        /// (`Intra_4x4` at `INTRA_4X4_LAMBDA_RATIO` times it), HEVC
        /// `PART_NxN` against the 2Nx2N CU's rate-distortion cost and λ. 0
        /// keeps a codec's fixed gate (H.264 `h264.intra*_gate_satd`; none
        /// in HEVC, which then tries `PART_NxN` on every 8x8 CU that costs
        /// anything).
        intra_split_lambdas: 0.0, [0.0, 64.0],
            "if > 0, a finer intra size (H.264 `I_NxN`, HEVC `PART_NxN`) is tried only where the coarser intra choice costs more than this many lambda per sample, in the codec's cost domain (replaces H.264's fixed SATD gates): higher is faster, tries finer intra on less detail",
        /// The key frames' multiple of `intra_split_lambdas`
        /// (`IntraGate::scaled`). 1 gates a key like any frame. Measured on
        /// H.264 medium keys alone (30 clips, bits at equal J,
        /// docs/analysis/cheaper-keys-2026-12-01.md): the gate at 0.3 λ on
        /// the key (scale 0.46 of medium's 0.651) is -2.5 % key bits for
        /// 1.14x the key's time.
        intra_split_key_scale: 1.0, [0.0, 4.0],
            "multiple of `decision.intra_split_lambdas` on key frames (1: as other frames): lower tries the finer intra sizes on more of a key frame's blocks (slower keys, cheaper per bit)",
        // Default 1: 6 TRAIN clips x 4 QPs, 150f, PSNR-YUV/VMAF v1 BD vs 0:
        // H.264 -5.96%/-3.07% (+4.6% instructions), HEVC Fast -3.94%/-3.19%
        // (+0.7%), AV1 Fast -1.99%/-0.50% (-0.5%); antare -14% PSNR on HEVC.
        // Holds over whole single-key clips. See docs/handoff/hevc.md.
        intra_test_dc: 1.0, [0.0, 1.0],
            "1 adds the best inter residual's DC error to the intra gate and the intra-vs-inter cost (brightness changes, flashes, fades): more intra",
        /// Weight of the residual's DC error (`sse - n_variance`) in the
        /// ranking of inter vectors (`decision::ranking_distortion`); 0 ranks
        /// by mean-removed variance alone, which cannot tell a zero vector on
        /// a moving gradient (a mostly-DC residual) from the true motion.
        /// A6 (synthetic global motion, 720p, QP 51): H.264 -14% bits at equal
        /// PSNR with 1; HEVC unchanged there, and quick-screened worse on the
        /// pool (Medium J +1.23%), so the engine default stays 0.
        rank_dc_weight: 0.0, [0.0, 1.0],
            "weight of the residual DC error in the exact ranking of inter vectors (0: mean-removed variance only): higher prefers vectors that match brightness, not only texture",
        intra_directional: 0.0, [0.0, 1.0],
            "1 also prices intra by a cheap directional estimate (best of DC, vertical, horizontal and the two diagonals per sub-block, from source neighbours; `intra_estimate.rs`), not DC alone: textured blocks with a direction reach the codec's intra search (slower where the intra gate opens)",
        intra_directional_dc_ratio: 4.0, [1.0, 16.0],
            "the directional intra estimate runs only where DC intra costs less than this multiple of the best inter candidate: higher estimates more blocks (slower)",
        intra_direction_bits: 3.0, [0.0, 64.0],
            "bits charged per sub-block direction in the directional intra estimate: higher sends fewer blocks to intra",
        skip_no_refine_lambdas: 0.25, [0.0, 1.0],
            "skip-vector residual (λ/sample) below which sub-pel refinement is skipped: higher is faster",
        skip_no_refine_shift_bias: 0.0, [-0.5, 0.5],
            "linear shift added to `skip_no_refine_lambdas` (all 0 is the fixed gate)",
        skip_no_refine_shift_nonbase: 0.0, [-0.5, 0.5],
            "linear shift on `skip_no_refine_lambdas` for non-base frames (frame role)",
        skip_no_refine_shift_lambda: 0.0, [-0.5, 0.5],
            "linear shift on `skip_no_refine_lambdas` per (ln(λ) - 3.5) / 4",
        skip_no_refine_shift_noise: 0.0, [-0.5, 0.5],
            "linear shift on `skip_no_refine_lambdas` per `noise_sigma` / 5",
        /// The ranking's winner walked over its quarter-sample neighbours
        /// by exact distortion + λ · bits (`decision::walk_winner`, which
        /// explains why it pays); only winners whose residual is at least
        /// `winner_walk_min_lambdas` λ per sample, where a better position
        /// can repay its vector bits.
        winner_walk_steps: 0.0, [0.0, 3.0],
            "exact-filter codecs: quarter-sample moves (rounded; 0 off) walking the ranking's winner by exact distortion + lambda bits: higher is slower, better vectors",
        winner_walk_square: 0.0, [0.0, 1.0],
            "with the winner walk on, 1 tries all eight quarter-sample neighbours per move, 0 the four in its row and column: 0 is faster",
        winner_walk_min_lambdas: 0.0, [0.0, 4.0],
            "with the winner walk on, only winners whose residual variance/sample is at least this many lambda are walked: higher is faster",
        winner_walk_keeps_skip: 1.0, [0.0, 1.0],
            "with the winner walk on, 1 leaves a winner at the codec's skip vector (the backend's `skip_vector`) unwalked, 0 walks it like any other",
        /// The final decision stage (`final_stage.rs`): the ranking's winner,
        /// the codec's skip vector and the codec's best intra prediction are
        /// screened by uncoded luma error + λ · mode bits, and those within
        /// `final_margin_lambdas` λ per sample of the best are priced by the
        /// codec's coded luma cost (`CodecBackend::final_coded_cost`).
        final_stage: 0.0, [0.0, 1.0],
            "1 decides between the ranking's winner, the skip vector and intra by screened then coded luma cost (replaces the DC intra test): slower, better modes on flat video",
        final_margin_lambdas: 0.1, [0.0, 4.0],
            "with the final stage on, candidates whose screen cost is within this many lambda per sample of the best are priced by coded cost: higher is slower",
        final_intra_energy_ratio: 4.0, [0.0, 64.0],
            "with the final stage on, intra is screened only where the source block's AC energy is below this multiple of the winner's screen cost (0: always): higher is slower",
        final_price_min_lambdas: 0.0, [0.0, 4.0],
            "with the final stage on, a close candidate whose uncoded luma error is below this many lambda per sample keeps its screen cost instead of being priced: higher is faster",
        final_max_winner_lambdas: 0.0, [0.0, 64.0],
            "with the final stage on, blocks whose winner's prediction error exceeds this many lambda per sample keep the ranking's own decision (0: no limit): lower is faster",
        /// The final stage's own intra gate, λ-relative for the reason
        /// `intra_gate_lambdas` gives (a fixed variance gate shuts intra out
        /// of dark, low-contrast video), independent of the ranking's gate.
        final_intra_gate_lambdas: 0.03, [0.0, 4.0],
            "with the final stage on, intra is screened only where the winner's residual (with its DC error) exceeds this many lambda per sample (0: the ranking's intra gate): lower screens intra more (slower)",
        final_skip_candidate: 1.0, [0.0, 1.0],
            "with the final stage on, 1 lets the codec's skip vector compete with the ranking's winner, 0 leaves it out: 0 is faster",
        final_intra_candidate: 1.0, [0.0, 1.0],
            "with the final stage on, 1 lets intra compete with the ranking's winner, 0 leaves intra to the ranking's own test (DC and the directional estimate): 0 is faster",
        /// Whole-CU pricing after the ranking (`cu_pricing.rs`): the
        /// codec codes the leaf both ways in all planes and keeps the
        /// cheaper by coded cost.
        cu_price_error_lambdas: 0.0, [0.0, 8.0],
            "inter leaves whose ranking winner leaves more than this many lambda per sample of prediction error are also coded as intra, and the cheaper coded CU (all planes) is kept (0: off): lower prices more, slower",
        cu_price_intra_ratio: 4.0, [0.0, 64.0],
            "with the error-gated intra pricing on, only inter leaves whose estimated intra cost is below this multiple of inter's are also coded as intra (0: no limit): lower is faster",
        cu_price_screen_ratio: 0.0, [0.0, 64.0],
            "with the error-gated intra pricing on, intra is coded only where the codec's intra screen (uncoded luma error of its best simple prediction from the reconstruction, plus mode bits) is below this multiple of inter's cost (0: no screen): lower is faster",
        cu_price_intra_lambdas: 0.0, [0.0, 4.0],
            "intra leaves that beat inter by less than this many lambda per sample are also coded at the skip vector, and the cheaper coded CU (all planes) is kept (0: off): higher prices more, slower",
        // Engine motion defaults (2026-11-09): the measured quality point
        // AV1 and AV2 had each copied into their own `DEFAULT_PARAMS`
        // (measurements in `nc_av1`'s `DEFAULT_PARAMS`). A codec overrides
        // only what it has measured or not yet screened (H.264, VP9 and
        // HEVC's margins keep the legacy values), so a new codec no longer
        // silently runs the legacy search.
        codec_fullpel_probe: 1.0, [0.0, 1.0],
            "exact-filter codecs: test four neighboring integer predictors on reconstruction and retain the best as an extra NEW candidate; 0 disables",
        codec_fullpel_probe_min_lambdas: 0.0, [0.0, 64.0],
            "skip integer-neighbor probes below this seed residual variance/sample lambda multiple: 0 preserves unrestricted probes; higher saves work and can lose prediction quality",
        codec_subpel_seed_lambdas: 0.03, [0.0, 64.0],
            "skip sub-pel refinement (exact-filter ranking: of the NEW seed; bilinear ranking: of the winner) when its residual variance/sample is below this lambda multiple (0 disables)",
        codec_subpel_seed_lambdas_large: 0.0, [0.0, 64.0],
            "the seed gate for blocks of 32x32 and larger (the larger of this and the general seed gate): higher refines fewer large blocks (faster)",
        winner_refine_gate_scale: 1.0, [0.0625, 64.0],
            "multiplies the gate below which the bilinear ranking does not refine its winner to sub-sample precision (the larger of the codec's variance gate and `decision.codec_subpel_seed_lambdas`): higher refines fewer winners (faster)",
        exact_finalists: 0.0, [0.0, 4.0],
            "bilinear-ranking codecs: re-rank the top N (1..4) sub-pel finalists on the codec's exact luma filter where sub-pel search runs and cache the winner's prediction for reuse; 0 disables",
        subpel_seed_shift_bias: 0.0, [-0.5, 0.5],
            "linear shift added to `codec_subpel_seed_lambdas` (all 0 is the fixed gate)",
        subpel_seed_shift_nonbase: 0.0, [-0.5, 0.5],
            "linear shift on `codec_subpel_seed_lambdas` for non-base frames (frame role)",
        subpel_seed_shift_lambda: 0.0, [-0.5, 0.5],
            "linear shift on `codec_subpel_seed_lambdas` per (ln(λ) - 3.5) / 4",
        subpel_seed_shift_noise: 0.0, [-0.5, 0.5],
            "linear shift on `codec_subpel_seed_lambdas` per `noise_sigma` / 5",
        subpel_seed_shift_size: 0.0, [-0.5, 0.5],
            "linear shift on `codec_subpel_seed_lambdas` per (log2(area) - 8) / 4",
        subpel_seed_shift_zero_mv: 0.0, [-0.5, 0.5],
            "linear shift on `codec_subpel_seed_lambdas` when the seed vector is (0, 0)",
        subpel_quarter_needs_half_move: 0.0, [0.0, 1.0],
            "1 skips the quarter-sample stage when no half-sample move won (four of the eight refinement evaluations): faster, fewer quarter-sample vectors",
        // A disposable-frame lever (h264-faster3): stopping after the
        // half-sample cross saves the quarter stage's four evaluations per
        // refined block; the coded predictions stay at whole or half
        // samples. Measured in docs/handoff/h264-faster.md.
        subpel_half_only: 0.0, [0.0, 1.0],
            "1 ends the fixed-stage sub-sample search after its half-sample stage (the `decision.subpel_walk` search is unaffected): faster, coarser vectors",
        // Where the quarter stage is skipped after an unmoved half stage, the
        // half stage's costs predict the quarter step (`quarter_predict.rs`).
        subpel_quarter_predict: 0.0, [0.0, 2.0],
            "where the fixed-stage search skips its quarter stage after a half stage that did not move: 0 nothing, 1 probe the quarter neighbour the half-stage costs predict best and keep it if cheaper, 2 take it unmeasured where its predicted gain reaches `decision.subpel_quarter_predict_strength`",
        subpel_quarter_predict_strength: 0.05, [0.0, 1.0],
            "with `decision.subpel_quarter_predict` 2, the predicted distortion gain, as a share of the half-stage vector's, from which the predicted quarter step is taken unmeasured: lower moves more",
        subpel_walk_max_noise_sigma: 255.0, [0.0, 255.0],
            "retain the legacy sub-pel search above this estimated sensor-noise sigma: lower limits coordinate-walk refinement to cleaner input",
        subpel_walk: 0.0, [0.0, 2.0],
            "exact-filter motion search: 0 fixed crosses, 1 quarter-pel coordinate walk, 2 SVT initial-offset bias and walk",
        subpel_move_bias: 1.0, [1.0, 1.5],
            "initial-move margin: legacy search biases absolute-zero moves; SVT walk biases the first move from the ME seed",
        subpel_move_bias_nonzero: 1.0, [1.0, 1.5],
            "legacy search factor for moves from a non-zero vector; source-correct SVT walk does not use this field",
        subpel_fractional_bias: 1.0, [1.0, 1.5],
            "legacy search factor for moves from a sub-sample position (no added interpolation work); lower accepts more quarter-sample refinements",
        lambda_scale: 1.0, [0.5, 2.0],
            "mode-decision λ multiple: higher favours cheap (predicted) vectors and DC intra less",
        base_period: 4.0, [1.0, 16.0],
            "every Nth frame is a 'base' frame (SVT flat-IPP pseudo-layers): `base_lambda_scale` applies there",
        base_lambda_scale: 1.0, [0.5, 1.0],
            "decision and planner λ multiple on base frames: lower spends more bits on them (finer references for the next frames)",
        // Disposable frames (temporal layers): their errors reach no later
        // frame, so cheap settings there cost no propagated quality.
        nonbase_disposable_only: 0.0, [0.0, 1.0],
            "frames the nonbase.* settings apply to: 0 every non-base frame of the cadence, 1 only frames no later frame references (the top temporal layer)",
        nonbase_min_quantizer: 0.0, [0.0, 1.0],
            "minimum relative quantizer for nonbase.* cheap settings (0 = always allow): below this (high bitrates), non-base frames use base settings",
        refine_cheap_vector: 1.0, [0.0, 1.0],
            "exact-filter codecs: 1 also refines the best cheap (NEAREST/NEAR) vector to sub-sample precision and ranks it as a NEW candidate; 0 refines only the search seed",
        refine_cheap_min_lambdas: 0.05, [0.0, 64.0],
            "with the cheap-vector refinement on, refine the cheap vector only when its residual variance/sample is at least this lambda multiple: higher is faster",
        seed_refine_ratio: 0.0, [0.0, 4.0],
            "with the cheap-vector refinement on, each of the two sub-sample seeds (search vector, best cheap vector) is refined only when its whole-sample distortion is at most this multiple of the other's; 0 refines both: lower is faster",
        // Speed levers for the Fast preset search (engine-cpu, 2026-11-09;
        // defaults unchanged). P-frame instructions, crowd_mot17_09 720p,
        // AV1 q180 / HEVC QP 36: max_cheap_vectors 2 -5.0% / -1.7%, 1
        // -10.5% / -7.6%; exact_rank_margin 1.3 -4.8% / -2.8%, 1.1 -6.5% /
        // -3.8% (AV2 -2.0%), 1.0 -8.3% / -5.2%. Quality:
        // docs/handoff/engine-cpu.md.
        max_cheap_vectors: 16.0, [1.0, 16.0],
            "most codec-predicted (NEAREST/NEAR, merge) vectors ranked per block, in the codec's order (16 = all): lower is faster, misses cheap predictors",
        // Default 0 (off, 2026-11-16): it was 1.1 for its -6.5% AV1 P
        // instructions, but H.264 and HEVC already pinned 0 (proxy screens
        // at 1.1: J +0.2% / +0.4%), AV1 Default moved to 0 (79d53ba8b:
        // final-check J -0.30%). VVC: L3 -0.43%, final-check -0.28% (one
        // clip's key pulse +0.68 dB); AV2: L3 +0.12% (ambiguous),
        // final-check -0.19%, no guards. VP9 never reaches the exact ranking
        // (no `luma_filter`). Fast presets and VVC/AV2 Slow pin a margin.
        exact_rank_margin: 0.0, [0.0, 4.0],
            "exact-filter ranking: skip a sub-sample candidate's exact prediction when its bilinear cost exceeds this multiple of the best exact cost so far (0 = never): lower is faster",
        new_rate_scale: 1.0, [0.0, 1.0],
            "multiple of a NEW vector's mode+MV bits in the ranking (SVT `approx_inter_rate` prices NEW cheaply): lower picks NEW more",
        // SVT M9+ `skip_intra` (enc_mode_config.c: norm_me_dist <= 5000,
        // the mean over 64x64 blocks of the summed best 8x8 SADs, about 1.2
        // SAD per sample). A Fast lever; default off.
        /// Key-frame leaves by coded cost (`leaf_rd.rs`): how many of the
        /// backend's alternatives per axis are coded and priced beside its
        /// own choice. Measured in
        /// docs/analysis/key-frame-rdo-2026-11-21.md.
        intra_rd_modes: 0.0, [0.0, 16.0],
            "key frames: each leaf is also coded with up to this many of the backend's next-ranked luma intra modes and keeps the cheapest by coded cost (rounded; 0: the backend's own choice): higher is slower on key frames only, better modes",
        intra_rd_margin: 0.0, [0.0, 4000.0],
            "with `decision.intra_rd_modes`, a next-ranked luma mode is coded only while the backend's own estimate of it is within this many per mille of its best estimate (0: every one; 1150: within 15 %): lower is faster on key frames, coding only modes the ranking left close",
        /// `intra_rd_margin` as a function of the key interval
        /// (`key_interval.rs`): 0 is the constant margin.
        intra_rd_margin_ln_interval: 0.0, [-2.0, 2.0],
            "with `decision.intra_rd_margin` above 0, the margin is multiplied by (key period / 300 frames) to this power (open-ended GOPs count as 10 s): positive codes more alternatives on long GOPs, fewer on short ones (0: constant)",
        /// The leaf search's counts as a function of the key interval
        /// (`key_interval.rs`): 0 is the constant counts.
        intra_rd_count_ln_interval: 0.0, [-4.0, 4.0],
            "added to each key leaf search count that is on (`decision.intra_rd_modes`, `intra_rd_transforms`, `intra_rd_chroma`; at least 1) per unit of ln(key period / 300 frames) (open-ended GOPs count as 10 s): positive codes more alternatives on long GOPs, fewer on short ones (0: constant)",
        /// The staged intra decision's first cut (`intra_stage.rs`): off by
        /// default, each codec's own candidate count applies.
        intra_stage_keep: 0.0, [0.0, 16.0],
            "key-frame intra leaves: rank every luma candidate by prediction SATD + √λ · mode bits and pass at most this many (rounded; 0: the codec's own count) to the transform-costed estimate: lower is faster, fewer modes priced",
        intra_stage_band: 0.0, [0.0, 4000.0],
            "with the staged intra cut, pass only candidates whose SATD estimate is within this many per mille above the best (0: no band; 200: within 20 %) to the transform-costed estimate: lower is faster",
        inter_intra_stage_keep: 0.0, [0.0, 16.0],
            "`decision.intra_stage_keep` for the intra blocks of inter frames (0: the codec's own count)",
        inter_intra_stage_band: 0.0, [0.0, 4000.0],
            "`decision.intra_stage_band` for the intra blocks of inter frames (0: no band)",
        intra_rd_transforms: 0.0, [0.0, 8.0],
            "key frames: each leaf is also coded with up to this many of the backend's alternative transform layouts (size, split, type) for its mode and keeps the cheapest by coded cost (rounded; 0: off): higher is slower on key frames only",
        intra_rd_chroma: 0.0, [0.0, 8.0],
            "key frames: each leaf is also coded with up to this many of the backend's alternative chroma intra modes and keeps the cheapest by coded cost (rounded; 0: off): higher is slower on key frames only",
        intra_frame_skip_me_dist: 0.0, [0.0, 65_536.0],
            "P frames whose mean per-superblock 8x8 motion-search distortion (SVT `norm_me_dist`) is at most this try no intra (0 = off): higher skips intra in more frames (faster)",
        // A Fast lever (default off): static content should cost almost
        // nothing to decide. Since 2026-11-09 it reads the stillness
        // detector (`still.*`: static for several frames, away from
        // motion), not the one-frame pre-analysis test, which also fired on
        // crowd backgrounds next to moving people (AV1 Fast train6 crowd
        // +7.3 J points). The residual is still coded, so the backend's own
        // skip tests decide whether anything is sent.
        // The noise skip (`noise_skip.rs`): off by default; calibration in
        // docs/analysis/static-noise-2026-11-14.md.
        noise_skip: 0.0, [0.0, 8.0],
            "codes a still block as a zero-vector skip when its zero-vector residual's mean squared error is at most this multiple of the cell's temporal noise variance, in every 8x8 cell (0 = off): higher stops coding sensor noise sooner, at a reconstruction further from the scene",
        noise_skip_still_translation: 0.0, [0.0, 1.0],
            "the noise skip's still-camera test (`noise_skip::camera_is_still`): 0 the camera model's peak displacement at the picture's corners, 1 its translation alone (the fitted zoom of a still camera is vector noise that the corners magnify)",
        noise_skip_chroma_ratio: 1.0, [0.25, 4.0],
            "the noise skip's chroma bound: the luma noise sigma times this (pre-analysis measures no chroma noise): higher lets chroma noise pass",
        static_zero_vector: 0.0, [0.0, 1.0],
            "1 codes inter blocks the stillness detector (`still.*`) marks still with the zero vector, skipping candidate search, sub-sample refinement and the intra trial: faster on static content",
        // Encoder-side approximation (a Fast lever; default exact): the
        // ranking only needs relative distortions, and image rows are
        // strongly correlated. Sub-sample bilinear measurements keep every
        // row (their vertical filter needs adjacent rows).
        distortion_row_step: 1.0, [1.0, 2.0],
            "mode decision measures whole-sample and exact-filter candidate distortion on every Nth luma row (1 or 2, rounded): 2 halves that work, coarser ranking",
        psy_strength: 0.0, [0.0, 2.0],
            "psychovisual term: inter candidates pay this multiple of the AC energy their prediction loses (or adds) against the source, DC intra its whole energy (x264/x265 psy-rd; exact-filter codecs; 0 = off): higher keeps texture",
        ssim_rd_strength: 0.0, [0.0, 2.0],
            "psychovisual spatial-activity λ modulation (libaom `--tune=ssim` / rav1e activity masking, 0 = off): scales per-block λ by minimum 8x8 cell variance relative to frame geometric mean with zero bitstream overhead; lower λ on flat/edge blocks preserves structure (MS-SSIM, VMAF)",
    }
}

param_group! {
    /// Source motion search (`nc_analysis::motion`, SVT M12's HME + full-pel
    /// window). The defaults are SVT's search; codecs that only use small
    /// block vectors may run a lighter one (`CodecBackend::DEFAULT_PARAMS`).
    pub struct AnalysisParams ("analysis") {
        window_half_width: 4.0, [1.0, 4.0],
            "full-pel window half-width (x in -w..=w-1 around the HME result): lower is faster, worse vectors",
        window_half_height: 1.0, [0.0, 1.0],
            "full-pel window half-height (y in -h..=h): lower is faster, worse vectors",
        hme_level1: 1.0, [0.0, 1.0],
            "1 refines the quarter-resolution HME vector at half resolution before the full-pel window; 0 is faster",
        mixed_motion: 1.0, [0.0, 1.0],
            "1 adds full-pel positions for superblocks with mixed motion (crowds); 0 is faster",
        // Speed levers for the Fast preset search (engine-cpu, 2026-11-09);
        // defaults are the unchanged search. Measured P-frame instructions
        // (callgrind, crowd_mot17_09 720p, AV1 q180, analysis 8.76M of 104.3M):
        // HME range 8x2 -0.98% (analysis -0.82M); window exit 3 -0.36%;
        // zz gates 2/3/4 -1.11%; level-1 variance gate 1000: no change on
        // crowd (its mean variance is below 1000). For comparison, the
        // existing levers (HEVC QP 36): window 8x3 -> 2x1 -2.3%, level 1 off
        // -0.13%, mixed motion off -0.23%. Quality: docs/handoff/engine-cpu.md.
        window_exit_sad_per_pixel: 0.0, [0.0, 8.0],
            "full-pel window stops after its centre when the 64x64 SAD per pixel there is below this (0 = never): higher is faster, worse vectors",
        window_exit_shift_bias: 0.0, [-4.0, 4.0],
            "linear shift added to `window_exit_sad_per_pixel` (all 0 is the fixed exit)",
        window_exit_shift_nonbase: 0.0, [-4.0, 4.0],
            "linear shift on `window_exit_sad_per_pixel` for non-base frames (frame role)",
        window_exit_shift_lambda: 0.0, [-4.0, 4.0],
            "linear shift on `window_exit_sad_per_pixel` per (ln(λ) - 3.5) / 4",
        window_exit_shift_noise: 0.0, [-4.0, 4.0],
            "linear shift on `window_exit_sad_per_pixel` per `noise_sigma` / 5",
        hme_range_x: 16.0, [1.0, 16.0],
            "HME window half-width in quarter-resolution samples (x4 luma): lower is faster, misses fast motion until it is seeded",
        hme_range_y: 4.0, [0.0, 4.0],
            "HME window half-height in quarter-resolution samples (x4 luma): lower is faster, misses vertical motion until it is seeded",
        hme_level1_max_variance: 0.0, [0.0, 10000.0],
            "HME level 1 only on frames whose mean 8x8 luma variance is below this (0 = every frame; SVT M12 uses 1000): lower is faster",
        static_sad_per_pixel: nc_analysis::motion::STATIC_SAD_PER_PIXEL, [0.0, 4.0],
            "superblocks whose zero-vector SAD per pixel is below this are static (no search): higher is faster",
        one_position_sad_per_pixel: nc_analysis::motion::ONE_POSITION_SAD_PER_PIXEL, [0.0, 6.0],
            "below this zero-vector SAD per pixel the full-pel search is the zero vector alone: higher is faster",
        skip_hme_sad_per_pixel: nc_analysis::motion::SKIP_HME_SAD_PER_PIXEL, [0.0, 8.0],
            "below this zero-vector SAD per pixel HME is skipped and the window centres on zero: higher is faster",
        zero_gate_shift_bias: 0.0, [-1.0, 2.0],
            "linear scale shift on the three zero-vector motion gates (`scale = (1 + shift).max(0)`; all 0 is the fixed gates)",
        zero_gate_shift_nonbase: 0.0, [-1.0, 2.0],
            "linear scale shift on the three zero-vector motion gates for non-base frames (frame role)",
        zero_gate_shift_lambda: 0.0, [-1.0, 2.0],
            "linear scale shift on the three zero-vector motion gates per (ln(λ) - 3.5) / 4",
        zero_gate_shift_noise: 0.0, [-1.0, 2.0],
            "linear scale shift on the three zero-vector motion gates per `noise_sigma` / 5",
        zero_gate_shift_neighbour_mv: 0.0, [-1.0, 2.0],
            "linear scale shift on the three zero-vector motion gates per moving-neighbour SB fraction [0, 1]",
        /// The zero-gate network's terms (`nc_analysis::gate_net`), added to
        /// the zero gates' scale shift: `Σ net_h{j} · h_j − net_weight · value`,
        /// its last hidden activations (in [0, 1]) and its predicted log gain of
        /// the full search per pixel. All 0: the network is not run. Tuned on
        /// encodes; the hidden layers are fitted offline.
        zero_gate_net_weight: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of minus the zero-gate network's predicted log gain of the full search (all net terms 0: the network is off)",
        zero_gate_net_h0: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of the zero-gate network's last hidden activation 0 (in [0, 1]; all net terms 0: the network is off)",
        zero_gate_net_h1: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of the zero-gate network's last hidden activation 1 (in [0, 1]; all net terms 0: the network is off)",
        zero_gate_net_h2: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of the zero-gate network's last hidden activation 2 (in [0, 1]; all net terms 0: the network is off)",
        zero_gate_net_h3: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of the zero-gate network's last hidden activation 3 (in [0, 1]; all net terms 0: the network is off)",
        zero_gate_net_h4: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of the zero-gate network's last hidden activation 4 (in [0, 1]; all net terms 0: the network is off)",
        zero_gate_net_h5: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of the zero-gate network's last hidden activation 5 (in [0, 1]; all net terms 0: the network is off)",
        zero_gate_net_h6: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of the zero-gate network's last hidden activation 6 (in [0, 1]; all net terms 0: the network is off)",
        zero_gate_net_h7: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of the zero-gate network's last hidden activation 7 (in [0, 1]; all net terms 0: the network is off)",
        // Below 8: the noise-relative cells (worst moving 8x8 block, scene-sanity
        // 2026-11-22). nceval.train against 64 (base 05225aed19dd, draw 2026-11-22),
        // L3 / final check J: HEVC medium -0.06 / -0.36, slower -0.24 / -0.01;
        // VVC medium -0.27 / -0.10, slow -0.10 / +0.20, slower -0.08 / -0.50;
        // AV1 medium -0.41 / -0.40, slow -0.11 / -0.48, slower -0.42 / -0.49;
        // VP9 medium -0.10 / -0.73, slow -0.09 / +0.07; AV2 medium +0.06 / -0.53,
        // slow -0.41 / -0.31, slower -0.36 / +0.12 %. Cycles +0.5..+3.0 %. The
        // demo's small-movers scene: BD-J -7.5 (HEVC, VVC) to -10.5 % (AV1).
        // Rungs not screened (and HEVC slow, L3 +0.33 %) pin 64.
        zero_gate_cell: 0.0, [0.0, 64.0],
            "what the three zero-vector gates judge (`motion.rs` step 1): 64 the superblock's average zero-vector SAD per pixel, 8 or 16 its worst cell of that side, below 8 its worst 8x8 block among those pre-analysis' noise-relative test finds moving: the cells see a small mover the superblock average hides, at more motion search",
        // A disposable-frame lever (`nonbase.analysis.hme_from_seed` with
        // `decision.nonbase_disposable_only`): such a frame then builds no
        // pyramid either. Measured in docs/handoff/h264-faster.md.
        hme_from_seed: 0.0, [0.0, 1.0],
            "1 centres the full-pel window on the previous frame's HME vectors rescaled to this frame's distance instead of a new HME search (frames nothing references then build no pyramid): faster, misses changes of motion",
        // Speed lever (`nc_analysis::motion::ZeroSads`):
        // skips re-reading both frames for the zero-vector SADs, whose
        // values become exact instead of even-row estimates. Measured in
        // docs/handoff/lean-preanalysis.md.
        // Speed levers (`nc_analysis::preanalysis` "Even rows",
        // `nc_analysis::pyramid::Downsample`): each halves the luma rows its
        // pass reads; the pre-analysis pass is memory-bound on the
        // Cortex-A78. Measured in docs/handoff/lean-preanalysis.md.
        preanalysis_rows: 0.0, [0.0, 1.0],
            "1 takes pre-analysis' statistics (moments, change against the previous frame, chroma) from even rows only, scaled: faster, noisier statistics",
        pyramid_downsample: 0.0, [0.0, 2.0],
            "half-resolution search level: 0 2x2 box means, 1 even rows with horizontal pair means, 2 even rows and columns (decimated): higher reads fewer rows, aliases more",
        // The analysis-on-reconstruction programme
        // (`feature/analysis-on-recon`): off until measured.
        recon_reference: 0.0, [0.0, 1.0],
            "1 matches pre-analysis and motion search against the encoder's reconstructed reference instead of the previous source frame (`nc_analysis::ReferenceSource`): no source ring; the noise estimates keep the source's own change against the input before",
        recon_static_step: 0.0, [0.0, 2.0],
            "with `recon_reference`: a block whose change against the reconstruction is under this times the last frame's quantizer step (SAD per pixel) counts as static (0 = the noise-relative limit alone)",
        zero_sads_from_pre: 0.0, [0.0, 1.0],
            "1 takes the motion search's zero-vector SADs (zz gates, static and one-position SB grids) from pre-analysis' exact 8x8 SADs instead of measuring them again: faster",
    }
}

param_group! {
    /// The stillness detector (`nc_analysis::still`) the static-content
    /// levers read (`decision.static_zero_vector`,
    /// `layers.adaptive_min_still`). It changes nothing on its own.
    /// Classifier measurements against a long-horizon oracle (TRAIN, 150
    /// frames; `docs/handoff/static-detect.md`): per-frame pre-analysis
    /// static (run 1, guard 0) has precision 0.45 (crowd 0.31), run 8 with
    /// guard 1 0.82 (crowd 0.56, static 0.97) at recall 0.80.
    pub struct StillParams ("still") {
        min_run: nc_analysis::still::DEFAULT_MIN_RUN as f32, [1.0, 32.0],
            "consecutive static frames before a block counts as still: higher is stricter",
        guard: nc_analysis::still::DEFAULT_GUARD as f32, [0.0, 3.0],
            "radius in 8x8 blocks that must also be static this frame: higher keeps further from motion",
    }
}

impl StillParams {
    /// The analysis crate's stillness configuration for these values.
    #[must_use]
    pub fn still_config(&self) -> nc_analysis::still::StillConfig {
        nc_analysis::still::StillConfig {
            min_run: self.min_run.round().clamp(1.0, f32::from(u8::MAX)) as u8,
            guard: self.guard.round().clamp(0.0, f32::from(u8::MAX)) as u8,
        }
    }
}

param_group! {
    /// The persistence term of block AQ (`persistence.rs`, `aq.rs`): finer
    /// quantizers where past frames predict a block well, so it is coded
    /// well once and then copied, coarser where nothing predicts it. Only
    /// backends with block-level QP use it; rate control budgets the
    /// offsets with the variance term's.
    pub struct PersistParams ("persist") {
        strength: 0.0, [0.0, 3.0],
            "QP units per octave of a block's average motion-search error away from the frame's mean (0 = off): higher moves more bits from unpredictable to predictable blocks",
        reuse: 1.0, [0.0, 1.0],
            "1 quantizes still blocks at the step their measured reuse warrants (lambda / (1 + reuse)) whenever their reconstruction is worse than that step delivers (`reuse.rs`): 0 is off",
        // Found by `static_recovery` with a stronger cadence
        // (`structure.inherited_depth`): the frame after a key is a cadence
        // leaf, and the one refinement of a starved key's still half landed
        // coarser by the leaf's offset (AV1: recovered 46.9 dB against an
        // undisturbed 49.0; 48.4 with the static-scaled cadence).
        /// 2 since rc-key-budget (2026-11-21; final-check per codec and preset
        /// in docs/handoff/rate-control.md "Reuse offsets on keys"); the SVC
        /// presets pin 1: `ReuseTerm::key_cells`.
        /// H.264, HEVC, AV1 and VP9 Default set 0 (2026-11-27, their
        /// `DEFAULT_PARAMS`); AV2 and VVC keep 2: the same final check read
        /// AV2 +0.20% [+0.02, +0.39] and VVC +0.32% [+0.14, +0.53] with 0.
        reuse_keys: 2.0, [0.0, 2.0],
            "the reuse term on keys: 1 codes each still block at the step that keeps its quality (planned against the inter level), 0 codes keys at their own quantizer, 2 does the first unless rate control's allowance bounds the key (its bits are fixed, so the offsets would coarsen the rest)",
        reuse_level_price: 0.0, [0.0, 1.0],
            "1 prices a still block's refinement against the inter level on every frame: on a frame the QP cadence codes coarser (a leaf) the block gets that much more offset, so a recovery does not depend on the role of the frame it falls on; 0 prices it against the frame's own quantizer",
        memory: 0.75, [0.0, 0.95],
            "weight of the history in each block's moving-average motion error, per frame: higher reacts slower and flickers less",
    }
}

param_group! {
    /// Per-layer fixed-QP ladder of hierarchical-P structures
    /// (`structure.rs`; only read when `temporal_layers` > 1 and rate
    /// control is off; rate control applies its own `cbr_*` ladder around
    /// its level). Expressed as quantizer-step
    /// ratios to the top layer's step so one setting serves every codec. T0
    /// keeps the configured quantizer and upper layers are coarser
    /// (`qp_cadence.rs::LayerLadder`). The starting point was SVT-AV1's
    /// layered CQP ladder (`docs/reference/svt-av1-m12-rtc.md` §6: TL0
    /// x0.40, TL1 x0.70 of the top layer); fixed QP and rate control are
    /// tuned separately since they prefer different T0 boosts.
    pub struct LayerParams ("layers") {
        // SVT's 0.40. Fixed-QP screens (adaptive 3 layers): 0.3 is worse in
        // all three codecs (4 TRAIN clips x 60 frames). 0.5 looked better
        // at 60 frames (H.264 -0.75% PSNR / -1.55% VMAF), but loses in
        // full-length single-key runs (H.264 meva + crowd_pp22_027: +0.88% /
        // +0.34%; crowd +2.9%): over long GOPs a finer T0 pays back. 0.6 is
        // worse still.
        base_step_ratio: 0.40, [0.1, 1.0],
            "fixed QP: T0 quantizer step as a fraction of the top layer's: lower codes the upper layers coarser relative to T0, spending fewer bits on frames nothing references",
        middle_step_ratio: 0.70, [0.1, 1.0],
            "fixed QP: T1 quantizer step as a fraction of the top layer's in 3-layer structures: lower spends more bits on the frames the top layer predicts from",
        // CBR, L1T3, single key, 240 frames, staged proxy-6 vs 0.40 (PSNR /
        // VMAF BD, worst-1% PSNR / VMAF): AV1 -2.2% / -1.7% (+0.1% / +0.6%),
        // H.264 -2.1% / -1.6% (-0.3% / +1.7%), HEVC -3.4% / -2.1% (-0.2% /
        // +0.3%). 0.30 gains more on the mean
        // (AV1 -3.5% / -2.3%) but costs worst-1% VMAF up to +5.5% (flicker).
        cbr_base_step_ratio: 0.35, [0.1, 1.0],
            "rate control: T0 step fraction of the top layer's around the controller's level (CBR prefers more T0 boost than fixed QP)",
        cbr_middle_step_ratio: 0.70, [0.1, 1.0],
            "rate control: T1 step fraction of the top layer's in 3-layer structures",
        // VAL-150 (staged, full gate) vs flat: H.264 -11.5% PSNR / -9.0%
        // VMAF, HEVC -6.9% / -10.9%, AV1 -5.3% / -2.2%
        // (docs/handoff/hierarchical-p.md); only read with --temporal-layers > 1.
        adaptive: 1.0, [0.0, 1.0],
            "1 chooses flat or the full --temporal-layers pattern per mini-GOP from camera and scene motion (switching at T0 frames); 0 keeps the configured structure",
        adaptive_max_camera_motion: 2.0, [0.0, 64.0],
            "adaptive: largest camera motion (luma samples/frame) still layered: higher layers more moving-camera content",
        adaptive_max_compensable: 0.68, [0.0, 1.0],
            "adaptive: largest compensable share of the frame difference still layered: higher layers more scene motion",
        adaptive_enter_ratio: 0.9, [0.5, 1.0],
            "adaptive: switch from flat to layered only below this fraction of both limits: lower switches less often (hysteresis)",
        // Static-content gate (static-detect agent): crowd scenes pass the
        // motion limits part of the time and then flicker in the coarse top
        // layer; few of their blocks are still (`still.*`).
        adaptive_min_still: 0.0, [0.0, 1.0],
            "adaptive: smallest still-block fraction (`still.*`, a running average) of a layered mini-GOP (0 = no gate): higher layers only more static scenes",
        // Layer gate (layer-gate agent, 2026-11-11; fitted on 44 fresh
        // clips in neither TRAIN nor VAL, docs/handoff/hierarchical-p.md
        // "Layer gate").
        adaptive_max_repeat_share: 1.0, [0.0, 1.0],
            "adaptive: largest share of repeated input frames (running average) of a layered mini-GOP (1 = no gate, not detected): lower keeps sources with fewer repeats flat",
        adaptive_max_static: 1.0, [0.0, 1.0],
            "adaptive: largest static-block fraction (distance-1 frames, running average) of a layered mini-GOP (1 = no gate): lower keeps more static scenes flat",
        adaptive_max_camera_jitter: 64.0, [0.0, 64.0],
            "adaptive: largest camera jitter (change in camera motion between distance-1 frames two apart, luma samples/frame, running average) of a layered mini-GOP (64 = no gate): lower keeps more shaking cameras flat",
        // Noisy-still gate (layer-gate re-fit, 2026-11-11): a still scene
        // whose frame difference is large uncompensable temporal noise
        // (`static_otw_homes390`) loses with layering in every gated preset.
        adaptive_max_noise_residual: 64.0, [0.0, 64.0],
            "adaptive: largest motion-compensated residual (distance-1 best-match SAD per luma sample, running average) of a layered mini-GOP whose compensable share is below `adaptive_noise_compensable` (64 = no gate): lower keeps more noisy still scenes flat",
        // Inheritance gate (unified structure stage 3, 2026-11-15,
        // `inheritance.rs`): layering pays only where the frames between
        // inherit the base frame. Gate A, 31 long-window clips, AV1: below
        // 0.16 forced L1T3 won on 13 of 18 clips, at or above on 3 of 13.
        adaptive_max_inheritance_loss: 4.0, [0.0, 4.0],
            "adaptive: largest inheritance loss (luma dB the other frames of a mini-GOP lose against its high-quality frame per QP unit coarser, running average) of a layered mini-GOP (4 = no gate): lower keeps more scenes whose frames do not inherit (noise) flat; unmeasured scenes stay flat",
        adaptive_noise_compensable: 0.2, [0.0, 1.0],
            "adaptive: compensable share (running average) below which `adaptive_max_noise_residual` applies: higher treats more moving content as noisy still",
        // A parameter so that presets can turn layering on; the stream
        // setting (`EncoderConfig::temporal_layers`, `--temporal-layers`)
        // applies only while this is not set (`Encoder::new`).
        count: 1.0, [1.0, crate::structure::MAX_TEMPORAL_LAYERS as f32],
            "temporal layers when set (a preset or --param): 1 flat, 2 L1T2, 3 L1T3; it takes precedence over --temporal-layers",
        // Layer propagation (`layer_propagation.rs`, 2026-11-18; screened
        // in docs/handoff/block-aq.md "Layer propagation retry").
        propagation: 0.0, [0.0, 1.0],
            "layered streams (and flat ones with `layers.propagation_flat`): how far towards the top layer's quantizer a T0 block goes when the last period's frames reused none of it (MB-tree propagation one period late, `layer_propagation.rs`; 0 = off): higher codes unreferenced base blocks coarser",
        // Off: identical streams. The flat-stream form of the term
        // (temporal-lambda, 2026-11-21; docs/handoff/temporal-lambda.md).
        propagation_flat: 0.0, [0.0, 1.0],
            "layer propagation on flat streams too, under rate control (with `layers.propagation` above 0): the QP cadence's base frames take the T0 role and its base-to-leaf span the top layer's offset, over each cadence cycle; 0 = layered mini-GOPs only",
        propagation_memory: 0.5, [0.0, 0.95],
            "layer propagation: weight of the carried history in each base block's reuse forecast, per period: higher reacts slower",
        propagation_grid: 1.0, [0.0, 8.0],
            "layer propagation: QP-unit grid its pooled offsets are rounded to (0 = none): coarser makes neighbouring quantizer squares share a delta, cheaper to signal",
        propagation_prekey: 0.0, [0.0, 1.0],
            "layer propagation: 1 plans no offsets in the last `rate.prekey_quiet` seconds before a scheduled periodic key, so the inter level the key is planned from is the ladder's own (with them the key was planned finer: long-window key pulse +0.40 dB on AV1 Faster); 0 keeps them to the key",
        propagation_gate: 0.0, [0.0, 8.0],
            "layer propagation: forecast error (QP units, moving average of the offsets planned against those the measured propagation implies) at which the offsets fade to 0 (0 = no gate): lower falls back to the static ladder sooner on unpredictable content",
        adaptive_min_quantizer: 0.0, [0.0, 1.0],
            "minimum relative quantizer for adaptive temporal layering (0 = always allow): below this (high bitrates), the adaptive gate falls back to flat distance-1 P frames",
    }
}

impl LayerParams {
    /// The fixed-QP ladder for `layers` temporal layers.
    #[must_use]
    pub(crate) fn fixed_ladder(&self, layers: u8) -> crate::qp_cadence::LayerLadder {
        crate::qp_cadence::LayerLadder::new((self.base_step_ratio, self.middle_step_ratio), layers)
    }

    /// The rate-control ladder for `layers` temporal layers.
    #[must_use]
    pub(crate) fn rate_control_ladder(&self, layers: u8) -> crate::qp_cadence::LayerLadder {
        crate::qp_cadence::LayerLadder::new(
            (self.cbr_base_step_ratio, self.cbr_middle_step_ratio),
            layers,
        )
    }

    /// The adaptive structure rule, if enabled.
    #[must_use]
    pub fn adaptive_rule(&self) -> Option<crate::structure::AdaptiveRule> {
        (self.adaptive >= 0.5).then_some(crate::structure::AdaptiveRule {
            max_camera_motion: self.adaptive_max_camera_motion,
            max_compensable: self.adaptive_max_compensable,
            min_still: self.adaptive_min_still,
            max_repeat_share: self.adaptive_max_repeat_share,
            max_static: self.adaptive_max_static,
            max_camera_jitter: self.adaptive_max_camera_jitter,
            max_noise_residual: self.adaptive_max_noise_residual,
            max_inheritance_loss: self.adaptive_max_inheritance_loss,
            noise_compensable: self.adaptive_noise_compensable,
            enter_ratio: self.adaptive_enter_ratio,
            min_quantizer: self.adaptive_min_quantizer,
        })
    }
}

impl DecisionParams {
    /// The sub-pel exits' linear shifts (`decision.subpel_seed_shift_*`,
    /// `decision.skip_no_refine_shift_*`) with a frame's constant features
    /// (whether it is a `nonbase` frame, its source `noise_sigma`) folded
    /// into their biases, so the block decision computes only the per-block
    /// features (`decision.rs` `effective_subpel_seed_gate`).
    #[must_use]
    pub fn with_frame_shift_features(mut self, nonbase: bool, noise_sigma: f32) -> Self {
        let frame = [flag_feature(nonbase), noise_feature(noise_sigma)];
        let fold = |bias: f32, weights: [f32; 2]| {
            LinearThreshold::new(bias, weights).map_or(bias, |shift| shift.at(&frame))
        };
        self.subpel_seed_shift_bias = fold(
            self.subpel_seed_shift_bias,
            [self.subpel_seed_shift_nonbase, self.subpel_seed_shift_noise],
        );
        self.skip_no_refine_shift_bias = fold(
            self.skip_no_refine_shift_bias,
            [
                self.skip_no_refine_shift_nonbase,
                self.skip_no_refine_shift_noise,
            ],
        );
        self
    }
}

impl AnalysisParams {
    /// Which rows pre-analysis' statistics read.
    #[must_use]
    pub fn stat_rows(&self) -> nc_analysis::preanalysis::StatRows {
        if self.preanalysis_rows >= 0.5 {
            nc_analysis::preanalysis::StatRows::Even
        } else {
            nc_analysis::preanalysis::StatRows::All
        }
    }

    /// What the analysis matches each frame against.
    #[must_use]
    pub fn reference_source(&self) -> nc_analysis::ReferenceSource {
        if self.recon_reference >= 0.5 {
            nc_analysis::ReferenceSource::Reconstruction
        } else {
            nc_analysis::ReferenceSource::Source
        }
    }

    /// How the pyramid's half level is made.
    #[must_use]
    pub fn downsample(&self) -> nc_analysis::pyramid::Downsample {
        match self.pyramid_downsample.round() as u8 {
            0 => nc_analysis::pyramid::Downsample::Filtered,
            1 => nc_analysis::pyramid::Downsample::EvenRowsMean,
            _ => nc_analysis::pyramid::Downsample::Decimated,
        }
    }

    /// The analysis crate's search configuration for these values.
    #[must_use]
    pub fn search_config(&self) -> nc_analysis::motion::SearchConfig {
        nc_analysis::motion::SearchConfig {
            window_half_width: self.window_half_width.round() as i16,
            window_half_height: self.window_half_height.round() as i16,
            window_exit_sad_per_pixel: self.window_exit_sad_per_pixel,
            hme_range_x: self.hme_range_x.round() as i16,
            hme_range_y: self.hme_range_y.round() as i16,
            hme_level1: self.hme_level1 >= 0.5,
            hme_level1_max_variance: if self.hme_level1_max_variance > 0.0 {
                self.hme_level1_max_variance
            } else {
                f32::INFINITY
            },
            mixed_motion: self.mixed_motion >= 0.5,
            hme_from_seed: self.hme_from_seed >= 0.5,
            zero_sads: if self.zero_sads_from_pre >= 0.5 {
                nc_analysis::motion::ZeroSads::PreAnalysis
            } else {
                nc_analysis::motion::ZeroSads::Measured
            },
            gates: nc_analysis::motion::ZeroVectorGates {
                static_per_pixel: self.static_sad_per_pixel,
                one_position_per_pixel: self.one_position_sad_per_pixel,
                skip_hme_per_pixel: self.skip_hme_sad_per_pixel,
                cell: nc_analysis::motion::GateCell::from_side(self.zero_gate_cell),
            },
            // Frame-dependent: set per frame by `with_motion_shifts`.
            zero_gate_shift: None,
            window_exit_shift: None,
            gate_net: nc_analysis::gate_net::GateNetConfig::default(),
        }
        .clamped()
    }

    /// Whether the motion exits carry linear shifts
    /// (`analysis.{zero_gate,window_exit}_shift_*`), which make the search
    /// settings differ from frame to frame.
    #[must_use]
    pub fn has_motion_shifts(&self) -> bool {
        [
            self.zero_gate_shift_bias,
            self.zero_gate_shift_nonbase,
            self.zero_gate_shift_lambda,
            self.zero_gate_shift_noise,
            self.zero_gate_shift_neighbour_mv,
            self.window_exit_shift_bias,
            self.window_exit_shift_nonbase,
            self.window_exit_shift_lambda,
            self.window_exit_shift_noise,
        ]
        .iter()
        .any(|&term| term != 0.0)
            || self.zero_gate_network().is_some()
    }

    /// The zero-gate network's terms (`analysis.zero_gate_net_*`), `None`
    /// while all are 0.
    #[must_use]
    pub fn zero_gate_network(&self) -> Option<nc_analysis::gate_net::ZeroGateNetwork> {
        nc_analysis::gate_net::ZeroGateNetwork::new(
            self.zero_gate_net_weight,
            [
                self.zero_gate_net_h0,
                self.zero_gate_net_h1,
                self.zero_gate_net_h2,
                self.zero_gate_net_h3,
                self.zero_gate_net_h4,
                self.zero_gate_net_h5,
                self.zero_gate_net_h6,
                self.zero_gate_net_h7,
            ],
        )
    }

    /// `search` with the motion exits' linear shifts of a frame: its
    /// constant terms (whether it is a `nonbase` frame, its λ) folded into
    /// each shift's bias, leaving the per-SB features to the search.
    pub fn with_motion_shifts(
        &self,
        search: &mut nc_analysis::motion::SearchConfig,
        nonbase: bool,
        lambda: f32,
    ) {
        let frame = [flag_feature(nonbase), log_lambda_feature(lambda)];
        let frame_bias = |bias: f32, weights: [f32; 2]| {
            LinearThreshold::new(bias, weights).map_or(bias, |shift| shift.at(&frame))
        };
        search.zero_gate_shift = LinearThreshold::new(
            frame_bias(
                self.zero_gate_shift_bias,
                [self.zero_gate_shift_nonbase, self.zero_gate_shift_lambda],
            ),
            [
                self.zero_gate_shift_noise,
                self.zero_gate_shift_neighbour_mv,
            ],
        );
        search.window_exit_shift = LinearThreshold::new(
            frame_bias(
                self.window_exit_shift_bias,
                [
                    self.window_exit_shift_nonbase,
                    self.window_exit_shift_lambda,
                ],
            ),
            [self.window_exit_shift_noise],
        );
        search.gate_net.network = self.zero_gate_network();
        search.gate_net.frame = nc_analysis::gate_net::GateFrame { lambda, nonbase };
    }
}

param_group! {
    /// Frame-level quantizer policy shared by fixed QP and rate control
    /// (`qp_cadence.rs`, `rate_control.rs`).
    pub struct RateParams ("rate") {
        cadence_period: 4.0, [1.0, 16.0],
            "pseudo-layer period (SVT flat IPP uses 4); 1 codes every P frame at the same quantizer",
        cadence_base_boost: 3.0, [0.0, 12.0],
            "QP units finer on every period-th P frame: higher refines inherited background more but spends more there",
        cadence_startup_period: 0.0, [0.0, 16.0],
            "pseudo-layer period of the first `rate.cadence_startup_frames` after a key (0 = `rate.cadence_period` throughout): a deeper start-up cadence refines what the frames after a key inherit, the ordinary period keeps long static scenes from spending most bits on rare base frames",
        cadence_startup_base_boost: 0.0, [0.0, 12.0],
            "with `rate.cadence_startup_period`, QP units finer on its base frames (0 = `rate.cadence_base_boost`)",
        cadence_startup_frames: 100.0, [0.0, 3600.0],
            "with `rate.cadence_startup_period`, frames after a key it covers (rounded up to its next base frame)",
        cadence_motion_gate: 0.0, [0.0, 1.0],
            "1 also gives the full cadence to frames with little camera motion and a low compensable share (clean low-motion scenes whose still-block share is low, e.g. conference); 0 scales it by the still share alone",
        cadence_max_camera_motion: 2.0, [0.0, 16.0],
            "motion gate: camera motion (luma samples per frame) at which it stops adding strength (full below 75% of it): higher keeps the cadence under more camera motion",
        cadence_max_compensable: 0.68, [0.0, 1.0],
            "motion gate: compensable share of the frame difference at which it stops adding strength (full below 75% of it): higher keeps the cadence on more compensable motion",
        cadence_leaf_penalty: 1.0, [0.0, 6.0],
            "QP units coarser on odd-position P frames: higher saves bits on frames nothing at base level refers back to",
        first_key_boost_scale: 2.5, [1.0, 8.0],
            "rate control: first key budget multiple of the normal key budget: higher codes the picture every later frame inherits finer, at more start-up debt",
        first_key_lookahead: 0.0, [0.0, 2.0],
            "rate control: when the caller hands over the second frame before the first (`Encoder::look_ahead`) and it shows camera motion, the first key takes at most this many buffers of bits (0 = the backend's value): lower starts moving scenes coarser and spends the bits on the frames that follow",
        first_key_lookahead_off: 0.0, [0.0, 1.0],
            "1 turns the start-up lookahead's first-key cap off whatever the backend's value",
        first_key_full_motion: 0.0, [0.0, 16.0],
            "camera motion (luma samples per frame) at which the start-up lookahead's first-key cap takes its whole value: from 1 sample per frame up to it the cap eases down from `rate.key_cap_buffer` (one buffer when that is off); at most 1 (0 = today) switches the whole cap on at 1 sample per frame",
        first_key_fixed_camera: 0.0, [0.0, 1.0],
            "how far a fixed camera (the start-up lookahead's share of unchanged blocks above 0.8) lifts the first-key cap back towards `rate.key_cap_buffer`, whatever the motion fit reads: 1 lifts it wholly on a fully unchanged picture, 0 ignores the share",
        first_key_model: 0.0, [0.0, 2.0],
            "1 predicts the first key frame's bits from frame-0 luma energy histograms (deadzone survival curve, calibrated per codec) instead of `bootstrap_step` and clamps to `rate.first_key_room_aim` of `strict_room`; 2 keeps `bootstrap_step` and clamps only first keys predicted to pass `rate.first_key_trigger` of `strict_room` (overflow guard; 0 = off)",
        first_key_room_aim: 0.92, [0.5, 1.0],
            "with `rate.first_key_model`, share of the first key's strict buffer room (`strict_room`) the predicted size aims at when clamping on the first coding",
        first_key_trigger: 1.10, [0.5, 2.0],
            "with `rate.first_key_model=2`, multiple of `strict_room` the predicted first-key size must exceed before the overflow guard clamps the quantizer (avoids false positives on keys that already fit)",
        startup_lookahead: 1.0, [0.0, 1.0],
            "1 lets the encoder ask for the second source frame before coding the first (`Encoder::wants_look_ahead`: the first key's rate-control cap and the fixed-QP moving-camera offset read it); 0 asks for none in any codec or rate mode, so the first frame is coded as soon as it arrives (benchmarks against encoders run without lookahead)",
        // 0.8, chosen under the 1.0 re-code ceiling (`rate.recode_overflow`,
        // now 1.15; 1.0 is `RateControlConfig::strict_buffer`): the key's
        // share of the buffer is ours. rc_oracle, medium, draw 2026-11-21 quick (24 clips
        // x 4 rungs, 150 f), J against 0.6.0 (cap off, ceiling 1.4) for cap
        // 0.30 / 0.60 / 0.80 / 1.0 / off: AV1 +4.35 / +1.74 / +1.53 / +1.52
        // / +1.61 %, HEVC +5.03 / +1.75 / +1.39 / +1.36 / +1.45, H.264 +4.71
        // / +2.17 / +1.90 / +1.92 / +1.93. Past 0.8 nothing gains and AV1
        // passes one buffer (peak 1.02; 0.8: 1.00, 0 of 94 points over;
        // H.264's peak 1.04 is one 10 fps 720p clip at 66-132 kbps whose
        // frames sit at QP 51). docs/handoff/rate-control.md "Buffer as a
        // hard bound (0.6.1)".
        // 1.0 since 2026-11-22 (under the 1.15 ceiling; docs/handoff/
        // rate-control.md "Key distance"): with periodic keys the static,
        // crowd and drone keys sat at the 0.8 cap. nceval.train at both key
        // shares (base df1506a5, each rung's front k), L3 150 f / final check
        // 600-900 f at 1/150 and 1/300: H.264 medium -0.14 / -0.77 %, fast
        // -0.37 / -0.87, faster -0.25 / -0.93; HEVC medium -0.53 / -1.14;
        // VVC medium -0.43 / -0.78, fast -0.07 / -0.97, faster -0.12 / -0.73;
        // AV1 medium -0.15 / -0.72, fast -0.13 / -0.65; VP9 fast -0.25 /
        // -1.14. Ejected on L3 (the first key's cost at 150 f with one key;
        // the final check BETTER on every one, -0.58..-0.79 %) and pinned
        // 0.8 there: HEVC fast and faster, AV1 faster, VP9 medium and
        // faster, AV2 medium, fast and faster; unscreened rungs pinned 0.8;
        // H.264 medium held at 0.8 for `static_recovery` (nc-h264
        // DEFAULT_PARAMS).
        // Long single-key runs (1200 f, 3 clips x 4 rungs): AV1 J -1.10 %,
        // H.264 -1.44 %, peak <= 1.15 buffers, no drift.
        // The 11-23 baseline value (2026-11-28): its later adoption is replayed through the front gate.
        key_cap_buffer: 1.0, [0.0, 4.0],
            "rate control: most bits any periodic key may take, as a multiple of the buffer (0 = none): lower keeps mid-stream keys from filling the receiver's buffer",
        /// The first key apart (1.0 by default; 0 falls back to `key_cap_buffer`).
        /// Why the first key and not a key-distance term: the first key has no
        /// inter level to plan against, takes the start-up boost
        /// (`rate.first_key_boost_scale`) and `rate.key_cap_frames_first` plus
        /// causal R2 refinement; keeping `key_cap_buffer_first = 1.0` leaves
        /// single-key 150-frame streams unchanged while periodic keys use the
        /// tighter `key_cap_buffer` -> `key_cap_buffer_still` schedule.
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        key_cap_buffer_first: 0.8, [0.0, 4.0],
            "rate control: most bits the stream's first key may take, as a multiple of the buffer (0 = `rate.key_cap_buffer`): lower starts coarser and quicker, apart from the periodic keys' cap",
        // Stillness-adaptive periodic-key cap (600f 1/150+1/300, n=24, --strict-buffer, 2026-11-27):
        // 0.40 -> 1.00 via fixed_camera(still_share) vs flat 1.0: AV1 J -0.29% [-0.76, +0.13],
        // AV2 -0.12% [-0.32, +0.09], HEVC +0.02% [-0.40, +0.43], H.264 +0.15% [-0.25, +0.64],
        // VVC +0.35% [-0.09, +0.78], VP9 +0.42% [+0.12, +0.75] (0 guards on all 6 codecs).
        // The 11-23 baseline value (2026-11-28): its later adoption is replayed through the front gate.
        key_cap_buffer_still: 0.0, [0.0, 4.0],
            "rate control: periodic-key buffer cap lifted linearly toward this multiple on fixed-camera scenes (`still_share > 0.8`, via `fixed_camera(still_share)`) so static GOPs avoid the two-stage re-quantization tax while moving/talking-head scenes keep the tighter `rate.key_cap_buffer` (0 = off)",
        // Causal R2 first-key refinement (L3 n=98, 150f, --strict-buffer, 2026-11-26):
        // H.264 J -1.15% [-1.40, -0.33], VVC -0.83% [-1.15, -0.27], AV1 -0.50% [-0.84, -0.10]
        // (0 guards); HEVC -0.97% [-1.37, -0.28] (1-clip 10s pulse f=450 1-QP boundary flip).
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        key_cap_frames_first: 12.0, [0.0, 60.0],
            "rate control: most bits the stream's first key may take, in mean frames (0 = off)",
        // The layer ladder anchors the inter level at T0, so a layered
        // stream's key was planned against its finest frame. 1 plans it
        // against the mini-GOP's mean step instead (`level_mean_offset`).
        // AV1 Veryfast + fixed L1T3, final-check vs shipped Veryfast (2026-11-16,
        // 27 clips, keys every 10 s): J +0.67% [+0.26, +1.11], periodic-key
        // pulse -0.86 dB; `pool_crowd_mot_mot17_04` 97k pulse 2.83 -> 0.64 dB.
        // As an engine default it cost Faster (adaptive layers) AV1 J +1.13%
        // [+0.59, +1.72] (worst-1% VMAF +2.64%), H.264 +0.36% [+0.12, +0.64]:
        // over 10 s GOPs their finer keys pay back, so 0 stays the default.
        key_level_mean: 0.0, [0.0, 1.0],
            "rate control: share of the layer ladder's mean offset a layered stream's key is planned against (0: T0's level, its finest frame; 1: the mini-GOP's mean step): higher codes layered keys coarser, closer to their P frames",
        // A key planned at the inter level's quantizer is only as good as
        // the inter frames where both code alike. Where the inter frames
        // reach more at that quantizer (finer-coded base frames, a still
        // scene refining past the last key), the key lands below them. AV1
        // Faster base-only, `pool_static_london_bus_540p` 389k: level 153
        // against Faster's 146, key 0.73 dB below Faster's; with 1, q141 and
        // 0.59 dB above Faster's. Default 1, final-check against 0 (draw
        // 2026-11-16, 600 f, keys every 10 s): AV1 Faster J -0.00% [-0.01,
        // +0.00], london_bus pulse -0.40 dB; H.264 Default +0.00% [+0.00,
        // +0.00]; no guard in either.
        key_quality_match: 1.0, [0.0, 1.0],
            "rate control: share of the way a key's quality requirement moves from the inter level's step toward the step that would bring the last key to the inter frames' running PSNR-Y (6.02 dB per octave of step; in the running unchanged-block share in full, in the rest only finer and bounded by that gain; never coarser than the level) (0 = off); measures the keys' and the last 16 inter frames' distortion where nothing else does; the buffers still bound it",
        // Off by default. Screened with the key RD search's gate
        // (docs/analysis/intra-selection-2026-11-21.md "Rate control"):
        // periodic keys sit at the inter level, so a cheaper-coding key
        // keeps its quantizer and banks nothing.
        key_level_finer: 0.0, [0.0, 6.0],
            "rate control: QP units finer than the quality requirement (the inter level) a key with an inter level is planned at; the buffers still bound it (0 = off): higher invests more in the periodic keys later frames inherit",
        /// `key_level_finer` as a function of the key interval
        /// (`key_interval.rs`): 0 is the constant offset.
        key_level_finer_ln_interval: 0.0, [-4.0, 4.0],
            "rate control: added to `rate.key_level_finer` per unit of ln(key period / 300 frames) (open-ended GOPs count as 10 s): positive invests more in keys that more frames predict from (0: constant)",
        /// The key budget as a function of the key interval
        /// (`key_interval.rs`): today's budget repays the key over
        /// `rate.key_repay_seconds` (5 s) whatever the period, so keys every
        /// 150 and every 300 frames get the same budget. 0 is that.
        key_boost_ln_interval: 0.0, [-2.0, 2.0],
            "rate control: the key budget's boost (the first key's and the periodic one) multiplied by (key period / 300 frames) to this power (open-ended GOPs count as 10 s), at least 1 and within the key caps: positive gives keys that more frames predict from a larger budget (0: constant)",
        // The key's room is the physical buffer's, so the run-up keeps it
        // rather than the key borrowing: AV1 Fast base-only on
        // `pool_external_meva_admin_720p_536p` (194k, keys every 300) lost
        // its second key to a 125 kbit inter burst four frames before it
        // (allowance 131 kbit against Fast's 207). Engine default since
        // 2026-11-16 (shared first): final-checks (draw 2026-11-16, 600 f,
        // keys every 10 s) AV1 Default J -0.01% [-0.03, -0.00], H.264
        // Default -0.06% [-0.11, -0.02], no guard; AV1 Fast base-only
        // -2.44% (pulse guard +1.86 dB) -> -2.90% [-3.43, -2.41], no guard.
        key_reserve: 1.0, [0.0, 1.0],
            "rate control: share of a periodic key's room with empty buffers (peak and strict buckets, `key_allowance`) that the inter frames before it keep free: an inter frame may take at most what leaves that room once the frames up to the key have drained, and is re-coded coarser past it (0 = off): higher keeps a burst just before a key from starving it",
        key_repay_seconds: 5.0, [0.1, 60.0],
            "rate control: longest time over which a key's extra bits are repaid by the following P frames (the key period if shorter), and the debit term's horizon (`rate.debit`): lower recovers sooner after a key in long or single-key streams",
        // A still scene's key is referenced for its whole period, so it may
        // be repaid more slowly; a moving one's frames after the key need
        // the bits back soon. Tuner, 720-frame long-horizon clips (H.264
        // Default, repay 7.7-8.1 s for every scene): static J -5.1..-8.0%
        // with worst-1% much better, crowd worst-1% VMAF +8.2..+8.3%.
        key_repay_still_seconds: 0.0, [0.0, 60.0],
            "rate control: the key repay horizon of a still scene (0 = `rate.key_repay_seconds`); each key's horizon blends linearly from `rate.key_repay_seconds` to this as the running share of unchanged blocks rises from `rate.key_repay_still_from` to `rate.key_repay_still_full`; the debit term keeps `rate.key_repay_seconds`: higher repays still scenes' keys more slowly, keeping their quality up for longer",
        key_repay_still_from: 0.5, [0.0, 1.0],
            "rate control, with `rate.key_repay_still_seconds`: share of unchanged 8x8 blocks below which a key repays over `rate.key_repay_seconds`",
        key_repay_still_full: 0.9, [0.0, 1.0],
            "rate control, with `rate.key_repay_still_seconds`: share of unchanged 8x8 blocks from which a key repays over the still horizon",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_keep_loan: 1.0, [0.0, 1.0],
            "rate control: share of the uncapped first key's loan kept scheduled when a first-key cap (`rate.key_cap_frames_first` or `rate.key_cap_buffer_first`) binds, so the bits the cap saves flow to the early inter frames (the refinement frame) instead of being repaid",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_refine_qp: 9.0, [0.0, 18.0],
            "rate control: QP units finer than the first key that the refinement frame (`rate.first_key_refine_frame`) codes its well-predicted blocks at, per block by motion-compensation goodness (0 = off): higher re-sends more of the first key's lost detail",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_refine_frame: 2.0, [1.0, 4.0],
            "rate control, with `rate.first_key_refine_qp`: which inter frame refines the first key (1 = frame 1; 2 = frame 2, after an ordinary frame 1; 3 = split: the surest blocks on frame 1, the remaining consistent ones on frame 2)",
        first_key_refine_cap_ref: 0.0, [0.0, 24.0],
            "rate control, with `rate.first_key_refine_qp` and `rate.key_cap_frames_first`: the first-key cap (mean frames) whose key the refinement makes up to: when the cap is smaller, the refinement goes deeper by the octaves of key bits the cap took (one QP octave per octave of bits; 0 = off): a smaller first key at a smaller loss",
        first_key_refine_from: 0.5, [0.0, 1.0],
            "rate control, with `rate.first_key_refine_qp`: per-block MC goodness below which refinement weight is 0",
        first_key_refine_full: 0.85, [0.0, 1.0],
            "rate control, with `rate.first_key_refine_qp`: per-block MC goodness at which refinement weight reaches 1",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_refine_mv_shoulder: 1.0, [0.0, 16.0],
            "rate control, with `rate.first_key_refine_qp`: per-block `|mv|` (px) below which no displacement decay is applied",
        first_key_refine_mv_scale: 3.0, [0.0, 32.0],
            "rate control, with `rate.first_key_refine_qp`: exponential decay scale (px) for `|mv|` above shoulder (0 = off)",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_refine_cam_shoulder: 1.0, [0.0, 16.0],
            "rate control, with `rate.first_key_refine_qp`: `camera_motion` (px/frame) below which no global decay is applied",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_refine_cam_scale: 2.0, [0.0, 32.0],
            "rate control, with `rate.first_key_refine_qp`: exponential decay scale (px/frame) for `camera_motion` above shoulder (0 = off)",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_cold_learn_damp: 0.7, [0.0, 1.0],
            "rate control, with `rate.key_cap_frames_first`: damp cold-start inter model `learn()` weight on frames 2..4 when bits overshoot prediction after a capped first key",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_refine_inter_8x8: 1.0, [0.0, 1.0],
            "rate control, with `rate.first_key_refine_qp`: when 1, the refinement frame allows 8x8 inter partitions (`planner.inter_min_log2=3`)",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_refine_rd_split: 1.0, [0.0, 1.0],
            "rate control, with `rate.first_key_refine_qp`: when 1, the refinement frame runs the RD partition search (`planner.rd_split=1`)",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_refine_lambda_scale: 0.7, [0.0, 1.0],
            "rate control, with `rate.first_key_refine_qp`: the refinement frame's decision and planner `lambda_scale` are multiplied by this (0 = off)",
        // Upward-only cold-start temporal scaling (L3 n=98, 150f, --strict-buffer, 2026-11-26):
        // H.264 J -0.28% [-0.47, -0.10], AV1 -0.32% [-0.55, -0.13],
        // HEVC -0.24% [-0.43, -0.11], VVC -0.18% [-0.35, -0.03] (0 guards on all 4).
        // Off in every codec (2026-11-29 remediation): the replay's 12-clip dev screens passed it
        // on 32 rungs with 83 % of the gain from one clip (pool_bodycam_knife_drawn_04;
        // docs/analysis/screen-reliability-2026-11-29.md section 8). On 16 fresh dev-pool clips
        // at each codec's medium, taking it out scored (chip mean) AV1 -0.48, AV2 -0.12,
        // H.264 -0.74, VVC -0.53 (HEVC, VP9 below in the remediation doc), the clips within
        // about +-0.6 but one 10 fps dark start at about -12: a heavy-tailed coin flip, not a
        // front gain (docs/analysis/remediation-2026-11-28.md "Wide re-check").
        /// The first key's prior, in bits per pixel at the seed quantizer, in place of the
        /// codec's calibration (`RateModel::bootstrap_bits_per_pixel`, which also seeds
        /// the first inter frame). H.264, HEVC and VVC share one calibration, and capped
        /// HEVC and VVC first keys spend only 72-77 % of their budget against H.264's 88 %
        /// (docs/analysis/key-size-regression-2026-11-30.md): this measures a codec's own.
        first_key_bits_per_pixel: 0.0, [0.0, 1.0],
            "rate control: bits per pixel at the seed quantizer that the first key's plan assumes (0 = the codec's calibration): lower plans the first key finer, closer to its budget where the calibration over-predicts",
        startup_temporal_ref: 0.0, [0.0, 1.0],
            "rate control: when > 0, scale frame-1 inter `bootstrap_step` `reference_bits` upward by `(temporal_hint / spatial_hint / this).clamp(1.0, 4.0)` so high-motion starts do not overshoot",
        // Zero-centered MC-confidence concentration on cadence base frames (L3 n=98,
        // 150f, --strict-buffer, 2026-11-26): HEVC -0.82%, VP9 -0.69%, AV1 -0.45%,
        // AV2 -0.30%, H.264 -0.27%, VVC -0.09% (0 guards on 5/6; HEVC 1-clip 10s pulse).
        // The 11-23 baseline value (2026-11-28): its later adoption is replayed through the front gate.
        base_mc_aq_qp: 0.0, [0.0, 12.0],
            "rate control: zero-centered per-block MC-confidence QP concentration on cadence base frames (f > 2, 0 = off)",
        // Zero-centered temporal-persistence QP concentration on non-initial keys
        // (2s periodic keys, 180f, --strict-buffer, 2026-11-26): improves quality
        // (+0.004..+0.020 dB) and cuts periodic-key pulse (-0.03..-0.08 dB) across
        // all 6 codecs at ~0% CPU and zero extra key bits.
        // The 11-23 baseline value (2026-11-28): its later adoption is replayed through the front gate.
        key_aq_qp: 0.0, [0.0, 12.0],
            "rate control: zero-centered per-block temporal-persistence QP concentration on non-initial key frames (key && f > 0, 0 = off)",
        loss_aware: 0.0, [0.0, 1.0],
            "rate control: 1 enables loss-aware CBR — tracks packet loss from receiver feedback (or `rate.loss_rate` / `set_packet_loss_rate`), caps key and inter frame sizes for high whole-frame arrival probability, backs off exponentially on consecutive lost keys, and reinvests saved key bits into following inter frames (0 = off)",
        loss_rate: 0.0, [0.0, 0.5],
            "rate control, with `rate.loss_aware`: explicit/initial packet loss fraction (0..0.5; 0 = estimate solely from feedback)",
        loss_key_prob: 0.20, [0.05, 0.95],
            "rate control, with `rate.loss_aware`: target whole-key-frame arrival probability `(1 - p)^N` used to derive the key-frame packet cap",
        loss_inter_prob: 0.10, [0.05, 0.95],
            "rate control, with `rate.loss_aware`: target whole-inter-frame arrival probability `(1 - p)^N` used to derive the inter/recovery frame packet cap",
        loss_min_key_packets: 4.0, [1.0, 16.0],
            "rate control, with `rate.loss_aware`: minimum key-frame packet cap under backoff (1200-byte RTP payloads)",
        loss_refine_frames: 6.0, [0.0, 30.0],
            "rate control, with `rate.loss_aware`: inter frames over which bits saved by loss-capping a key frame are reinvested (0 = off)",
        // The horizon 10 -> 5 s with the debit term: 600-frame long clips
        // (keys every 10 s) AV1 J +0.12% at 5 s, +0.15% at 10 s against
        // the proportional controller; at 150 frames 5 s leaves 3-12 of
        // 50 VAL ladder points over the target, 10 s 40-46.
        debit: 1.0, [0.0, 1.0],
            "rate control: 1 adds the long-term debit term, which repays any spend above the target line (beyond the scheduled key loan) over `rate.key_repay_seconds` and banks at most `rate.debit_credit` of undershoot, so the long-run rate stays at or under the target; 0 corrects the debt proportionally only, as before",
        // 0.25 broke the H.264 layered static_recovery check: a starved
        // key's static half recovers on the undershoot it banks.
        debit_credit: 1.0, [0.0, 2.0],
            "rate control, with `rate.debit`: most buffers of undershoot the debt keeps as credit for later frames: lower holds the rate further under the target after cheap stretches",
        // 600-frame long clips, AV1: 0.01 J +0.12% (static -0.05%),
        // 0.02 J +1.54% (static +4.5%); H.264/HEVC/AV1 points over the
        // target 15-18 -> 3-9 of 20 at 0.01 (worst +1.4%).
        debit_margin: 0.01, [0.0, 0.1],
            "rate control, with `rate.debit`: share of the target the debt line aims under it: higher lands long runs further under the target, at fewer bits",
        window_seconds: 0.0, [0.0, 10.0],
            "rate control: length of the short window no stretch of inter frames may exceed the target over by more than `rate.window_tolerance` (re-coded to fit; 0 = off)",
        window_tolerance: 0.03, [0.0, 2.0],
            "rate control, with `rate.window_seconds`: share of the target a window may exceed it by: lower holds short stretches more accurately, at smaller static refinement bursts",
        window_keys: 0.0, [0.0, 1.0],
            "rate control, with `rate.window_seconds`: 1 also bounds key frames by the window (they then borrow nothing beyond it); 0 exempts a key's window, its excess being a loan repaid on schedule",
        // x264's rate control does the same: its QP may reach 69 for
        // analysis while the coded QP stops at 51, which is how it reaches
        // targets our H.264 overshoots by 70% with every P frame at QP 51.
        // On by default (coordinator, 2026-11-08: a CBR target is a
        // ceiling, landing at 2x it is a rate-control failure whatever BD
        // says); it changes nothing until rate control hits the cap.
        // J_real proxy-4 (H.264, off vs 2): full -0.2%, low +2.4%. 3 octaves:
        // at 2, fast pans still saturated (pan_bdd_00cef86b at 150 kbps:
        // HEVC 191, H.264 172 kbps with every frame at the headroom's end;
        // at 3: 148 and 147).
        lambda_headroom_octaves: 3.0, [0.0, 4.0],
            "rate control may plan this many octaves of step past the codec's largest quantizer: frames stay coded at the largest, the decision lambda grows with the squared step (0 = off): higher reaches lower targets",
        scene_hint_ratio: 1.5, [1.0, 10.0],
            "rate control: a packet far off its prediction resets the rate model only if the frame's complexity hint also changed by this ratio (1 = any miss resets): higher ignores misses on unchanged content",
        // 1.15 (owner, 2026-11-22): about the tighter references' worst
        // points (x265 medium 1.16, SVT-AV1 M12 1.17 buffers at 150 f,
        // docs/analysis/frame-allocation-2026-11-21.md section 5);
        // `RateControlConfig::strict_buffer` (`--strict-buffer`) holds one
        // buffer instead. rc_oracle, medium, draw 2026-11-22 (150 f, 24
        // clips x 4 rungs), J against strict 1.0 at 1.1 / 1.15 / 1.2: AV1
        // -0.92 / -1.08 / -1.36 %, HEVC -0.95 / -1.03 / -0.74, VVC -0.76 /
        // -0.49 / -0.89, VP9 -0.76 / -0.96 / -1.09, AV2 -1.31 / -1.39 /
        // -1.56, H.264 -0.33 / -0.70 / -0.62; 600 f (keys every 10 s, 6
        // clips) at 1.15: -0.26..-1.64. Peak buffer at 1.15: max 1.15,
        // p95 1.11-1.14 (0.6.0's 1.4: p95 1.27-1.39).
        recode_overflow: 1.15, [0.0, 2.0],
            "rate control: codes a frame again, coarser, when it would fill a buffer drained at the target rate (a strict-CBR receiver, 1 s by default) past this multiple of its capacity, for backends that support re-coding (0 = never): 1 keeps the buffer, higher tolerates short overflows and re-codes less",
        // The first exponent: static refinement bursts, which cause most
        // overflows, are steep (VP9 `static_chirla_s000c3_360p` qindex 177 ->
        // 92 took 74 -> 12075 bytes, an exponent near 4); with the model's 1.1
        // the re-code came out 26x smaller than its room (H.264 `static_cam22`
        // frame 4: 52.8 kbit, room 14.9 kbit, QP 44 -> 54, 2.0 kbit).
        recode_fill: 0.9, [0.5, 1.0],
            "rate control: share of the buffer room a re-code aims at, a margin for the slope's error: higher keeps more of a re-coded refinement burst, at more frames re-coded twice",
        recode_first_exponent: 3.0, [1.0, 6.0],
            "rate control: bits-versus-step slope the first re-code of a frame assumes (later ones measure it between the last two codings): higher re-codes less coarse, landing nearer its room on steep static bursts",
        recode_max: 2.0, [1.0, 4.0],
            "rate control: re-codes one frame may spend (rounded): more lands a burst nearer its room, at more codings of it",
        recode_overflow_inter: 0.0, [0.0, 2.0],
            "rate control: the re-code ceiling of inter frames, as a multiple of the buffer (0 = the main re-code ceiling): lower keeps static refinement bursts inside a strict-CBR receiver's buffer, at the refinement they would have bought",
        /// Off by default (`in_frame_rate.rs`).
        in_frame: 0.0, [0.0, 1.0],
            "rate control: steers the block quantizer superblock by superblock while a frame is coded, from its bits so far against a per-row prediction, so a frame that would pass the re-code ceiling lands inside it without a re-code (1 = on; backends with block QP syntax)",
        in_frame_aim: 0.9, [0.5, 1.0],
            "in-frame rate control: share of the re-code room the projected frame must stay under: lower steers earlier, re-codes less, at more frames coded coarser",
        in_frame_max_qp: 12.0, [1.0, 24.0],
            "in-frame rate control: largest block offset it adds, in QP units: higher absorbs larger bursts without a re-code",
        in_frame_step_qp: 1.0, [0.25, 12.0],
            "in-frame rate control: largest change of its offset after one superblock, in QP units: higher reacts faster, at less even quality across the frame",
        in_frame_exponent: 2.0, [1.0, 4.0],
            "in-frame rate control: bits-versus-step slope that turns a projected overshoot into QP units: higher steers more gently",
        in_frame_history: 0.5, [0.0, 1.0],
            "in-frame rate control: weight of the last frame's actual bits per superblock against the analysis' complexity per superblock in the prediction",
        in_frame_windback: 0.0, [0.0, 4.0],
            "in-frame rate control, with `rate.in_frame`: a superblock that takes the projected frame past this multiple of the aim is undone and coded again at the raised offset (0 = never; backends with node trials)",
        /// Off: a key is a planned loan the key cap sizes near its room. With
        /// keys watched, the first screens (AV1 fast, nceval.quick
        /// 2026-11-23) had a 1/300 periodic-key pulse of +0.5..+0.7 dB.
        in_frame_keys: 0.0, [0.0, 1.0],
            "in-frame rate control and early re-codes watch key frames too (1 = on): off leaves keys to the whole-frame re-code",
        in_frame_proactive: 0.0, [0.0, 1.0],
            "in-frame rate control, with `rate.in_frame`: also predicts the frame's size from the last frame of its kind (bits per complexity per superblock) and starts the whole frame evenly coarser where it would pass the aim, superblocks correcting it by at most `rate.in_frame_correct_qp` (1 = on)",
        in_frame_correct_qp: 2.0, [0.0, 12.0],
            "proactive in-frame rate control: how far superblocks may move the frame's starting offset either way, in QP units",
        /// Off by default (`in_frame_rate.rs`).
        recode_early: 0.0, [0.0, 1.0],
            "rate control: stops coding a frame that has spent its re-code room, or projects past `rate.recode_early_margin` rooms, at the end of a superblock and re-codes it whole at once (1 = on; backends that report their bits mid-frame): the re-code's result for less of the discarded coding's time",
        recode_early_share: 0.25, [0.05, 1.0],
            "early re-code: predicted share of the frame coded before a projection may stop it: higher waits for surer projections",
        recode_early_margin: 1.5, [1.0, 4.0],
            "early re-code: multiple of the room a projection must pass to stop the coding: higher stops only clear overflows",
        // On in every codec (2026-11-30, `decision_replay.rs`), with a record room of 32 and an
        // octave limit of 0.5: `--unify` stage 1 at medium (draw 2026-11-30, 15 clips, both
        // chips), mean score [upper bound]: H.264 -0.02 [+0.07], HEVC -0.09 [+0.09], VVC -0.02
        // [+0.14], AV1 +0.05 [+0.20], VP9 -0.09 [+0.04], AV2 -0.14 [+0.01]. VP9 first took it
        // with its uniform first key (IMPROVES, mean -0.41, upper bound +0.17).
        recode_replay: 1.0, [0.0, 1.0],
            "rate control: an overflow re-code keeps the partitions, modes, vectors and references of the frame's previous coding and redoes only the quantizer-dependent coding (1 = on): a re-code for a fraction of a full coding's time",
        // 32: the 164 re-coded frames of 16800 (7 configurations x 16 points, medium) all had
        // room below 21.2 predicted sizes; half the frames record (H.264 log cost +0.57 -> +0.34 %
        // instructions), with the savings and streams of recording every frame.
        recode_replay_record_room: 32.0, [0.0, 1000.0],
            "replayed re-code (`rate.recode_replay`): a frame's first coding records its decisions only when its re-code room is below this many predicted frame sizes (0 = always): lower records fewer frames, and a frame re-coded unrecorded is re-coded in full",
        // 0.5: decisions made for a much finer quantizer cost more at the coarse one (VVC
        // static refinement bursts 7-26 % larger at the same quantizer); static_chirla PSNR BD
        // +1.85 -> -1.06 %, at about half the re-code saving.
        recode_replay_max_octaves: 0.5, [0.0, 4.0],
            "replayed re-code (`rate.recode_replay`): the largest quantizer step jump, in octaves, a re-code replays across; a larger one decides again (0 = any): lower re-decides more re-codes, at their full cost",
        aq_max_offset: 8.0, [1.0, 12.0],
            "variance AQ: largest block offset either way, in QP units: higher allows stronger per-block redistribution",
        aq_strength: 0.0, [0.0, 3.0],
            "variance AQ: QP units per octave of block variance away from the frame mean (0 = off): higher moves more bits from detailed to flat blocks",
        // One codec-independent form: the H.264 QP of the pixel-domain step
        // (0.625 * 2^(QP/6)), mapped per codec by `quality_cap.rs`, so one
        // value is one step in every codec. Equivalents (AV1 and VP9 by
        // their AC quantizer tables): QP 10 = step 2.0 = AV1/VP9 qindex 9;
        // QP 14 = 3.2 = qindex 19; QP 18 = 5.0 = qindex 33; QP 20 = 6.3 =
        // qindex 44; QP 22 = 7.9 = qindex 57; HEVC and VVC QP equal H.264
        // QP. Census of the 2026-11-14 L1 draw (every Default, every rung,
        // 150 f, plus the 600 f long list): no stream reaches QP 10 (42/42
        // sampled points byte-identical with it on); QP 14 binds on one
        // static long-window H.264 point (docs/analysis/static-noise-2026-11-14.md).
        max_quality_qp: 10.0, [0.0, 51.0],
            "rate control quality ceiling: finest quantizer step of any frame, as the H.264 QP of the same pixel-domain step (0 = none): higher stops spending bits sooner on easy content",
        skip_budget: 0.0, [0.0, 1.0],
            "rate control: an inter frame's budget shrinks by this times the share of the picture the noise skip (`decision.noise_skip`) took in the frame before (on a generous stream, see `skip_budget_starved`), and the unspent part is forgiven (0 = off): higher lets still scenes undershoot further",
        skip_budget_starved: 0.3, [0.0, 1.0],
            "the skip-aware budget's strength on a starved stream (0.02 bits per pixel and below; `rate.skip_budget` applies from 0.15 up, log-interpolated between): lower keeps more of a low target",
        skip_budget_floor: 0.1, [0.02, 1.0],
            "the skip-aware budget's smallest scale of an inter frame's budget: higher keeps more bits for the changing part of a mostly still picture",
        noise_floor_scale: 0.0, [0.0, 32.0],
            "rate control quality ceiling: finest pixel-domain quantizer step of any frame, as this multiple of the temporal noise sigma measured on still blocks (0 = none; no floor while too little of the picture is still): higher stops coding sensor noise sooner",
        noise_floor_max_qp: 16.0, [0.0, 51.0],
            "the noise-relative floor's clamp on a generous stream (0.15 bits per pixel and up; log-interpolated to `noise_floor_max_qp_starved`): the coarsest step it may impose, as an H.264 QP: lower keeps more refinement at generous rates",
        noise_floor_max_qp_starved: 30.0, [0.0, 51.0],
            "the noise-relative floor's clamp on a starved stream (0.02 bits per pixel and below), as an H.264 QP",
        quality_floor_cadence: 0.0, [0.0, 1.0],
            "1 lets QP-cadence base frames go finer than the quality floor by their cadence offset (the floor bounds the inter level); 0 clamps every frame at the floor",
        // CBR 240 f single key, PSNR-YUV / VMAF v1 BD vs 0 (lower rate at
        // the same quality wins; the target is a ceiling): static/lowlight
        // set H.264 -5.3/-2.8%, HEVC -16.1/-11.9%, AV1 -11.1/-7.1%
        // (static_otw_homes390 -31..-46%, worst-1% -19..-27%); TRAIN staged
        // proxy-6 neutral (+0.1..-0.6%; moving clips never engage it); VAL
        // H.264 -10.1/-8.4%, HEVC -9.5/-9.2%, AV1 -5.6/-6.6%. Not tuned as a
        // quality lever: the long-GOP check failed. With no bound on the climb,
        // inter frames that inherit their key read as a flat slope at any QP,
        // so the level climbs to the maximum (long_static_chirla_s024c2 1800 f
        // at 150 kbps: 20 kbps, VMAF 92 -> 71). The default 10 is only a
        // backstop against coding noise (owner-approved, 2026-11-14): no
        // benchmark stream reaches it (static-noise census, 588 encodes; every
        // preset of every codec byte-identical on the 2026-11-14 sample).
        min_refinement_gain: 0.0, [0.0, 1.0],
            "rate control quality ceiling: luma PSNR (dB) per finer QP below which inter frames stop getting finer, measured online over the cadence (0 = off): higher underspends sooner on content whose quality has stopped improving",
        // CBR flicker set (3 lowlight, bodycam, crowd, pan; 150 f), J_real
        // vs 1: AV1 -0.1%, H.264 -0.0%, HEVC -0.3%, no guard tripped; mean
        // |dPSNR| -0.03..-0.05 dB (bodycam -0.10..-0.16), bodycam worst-1%
        // -26..-31%. 0.25 reacts too slowly (AV1 J_real +1.1%).
        level_hint_weight: 1.0, [0.02, 1.0],
            "rate control: weight of each inter frame's complexity hint in the running (geometric) mean the inter level is planned from; the frame's own size is still predicted from its own hint (1 = plan from the frame's own hint): lower keeps the level steady through frame-to-frame complexity noise, which the buffer absorbs as fixed QP would",
        level_step_scale: 0.5, [0.05, 2.0],
            "rate control: the per-frame limit on inter-level changes is the codec's step limit times this: lower smooths frame-to-frame quality, higher reacts faster",
        // A fade-in at CBR (H.264 Default, `wm_music_lightning_safety`, 325
        // kbps): the level, held to +2 QP a frame, coded frames the model
        // already priced at 4-15x their budget, filled the buffer to 0.97
        // and starved the next 70 frames at QP 45-55 (PSNR-Y 23-29 dB against
        // HEVC's 31-33); docs/analysis/worst-clip-hunt-2026-11-29.md.
        level_step_overshoot: 0.0, [0.0, 64.0],
            "rate control: an inter frame whose bits at the step-limited level the model predicts at more than this multiple of its budget takes the level it solved for, past `rate.level_step_scale`'s upward limit (0 = off): a fade or a cut coded as an inter frame raises its quantizer at once instead of filling the buffer",
        // A still picture's bits jump 100-500x as its level crosses the
        // quality it holds (`still_level_damping` below), which reads as an
        // overshoot: unguarded, `ucf_crimes_shooting053` (HEVC Default, a
        // fixed CCTV camera) lost +19..+34 % BD-rate to quantizers raised
        // past that cliff.
        level_step_overshoot_max_still: 0.25, [0.0, 1.0],
            "with `rate.level_step_overshoot`: only frames whose unchanged-block share is below this lift the limit (1 = every frame)",
        // A shaking bodycam (`pool_external_antare_intruder_bwc`, H.264
        // Default, 10 fps) has frames the complexity hint prices at 4x+ their
        // budget while motion compensation predicts 86-89 % of their
        // difference: unguarded, they were lifted to QP 58-69 and dropped to
        // 25 bytes (adoption screen 2026-11-29: dJ +20.5 % on the clip). The
        // fade frames it is for are 0-57 % compensable.
        level_step_overshoot_max_compensable: 0.68, [0.0, 1.0],
            "with `rate.level_step_overshoot`: only frames whose compensable share of the frame difference (motion analysis) is below this lift the limit (1 = every frame): motion the search predicts is not a fade",
        // Still-picture perturbation test (8 still / still-ish clips x 3
        // rates, 150 f, single key; 5 near-no-op perturbations each): H.264
        // byte spread 6.0 -> 3.1 % on the still clips, PSNR-Y BD-rate -2.3 %;
        // AV1 byte spread 2.0 -> 1.4 %, PSNR spread 0.047 -> 0.010 dB, BD-rate
        // -2.6 %; the two VC-1K clips (moving people) unchanged. H.264
        // Default final-check (600 f, keys every 10 s, n 33): J -0.24 %
        // [-0.37, +0.08], no guard. After the key fix of 612fda158
        // (final-checks, 600 f, keys every 10 s, n 36, 2026-11-19): VVC
        // Default J -0.65 % [-0.88, -0.43] (drone -4.4 %, static +0.6 %), AV2
        // Default -0.10 % [-0.39, +0.20], AV1 Default +0.00 % [-0.14, +0.15],
        // no guard in any: the shared value there. HEVC Default -0.36 %
        // [-0.59, -0.14] but a real key loss on meva_hospital (key -0.93 dB,
        // whole clip -0.19 dB at 75 kbps): pinned 0, as is every other preset
        // until screened (docs/handoff/rate-control.md "Still-picture chaos").
        still_level_damping: 0.5, [0.0, 1.0],
            "rate control: the per-frame inter-level limit is scaled by 1 - this x the running unchanged-block share: on a still picture frame bits respond to the level only by refining past the quality the picture holds, a cliff the level otherwise crosses at full speed, so the refinement's size (and the stream's trajectory) jumps with tiny perturbations (0 = off)",
        cadence_scale: 0.0, [0.0, 2.0],
            "QP cadence offsets multiplied by this (0 = the backend's own scale): lower gives a gentler cadence",
        cadence_static_scaling: 1.0, [0.0, 1.0],
            "1 scales cadence offsets by the frame's static-block share: higher removes the cadence under camera motion",
        // Fixed-QP TRAIN, staged proxy-6 (150 f) vs 0, PSNR-YUV / VMAF v1 BD:
        // H.264 -2.9% / -2.4%, HEVC -3.7% / -3.7%, AV1 -2.5% / -2.8%; full
        // length single key (4 clips, 240-300 f): H.264 -4.3% / -3.9%, HEVC
        // -5.2% / -5.7%, AV1 -3.4% / -3.7%; every clip gains in every codec.
        // The base frames' finer step raises the rate of a given --qp by
        // 2-12% at matched QP.
        cadence_fixed_qp: 1.0, [0.0, 1.0],
            "1 also applies the cadence at fixed QP; 0 keeps fixed-QP frames flat (the cadence then only shapes rate control)",
        fixed_qp_profile: 0.0, [0.0, 1.0],
            "1 applies the codec's fixed-QP profile (`CodecBackend::FIXED_QP_PARAMS`: its static frame-level pattern for coding without rate control) beneath the caller's settings; the CLI sets it for --qp without --bitrate, a preset may pin 0",
        constant_qp: 0.0, [0.0, 1.0],
            "fixed QP: 1 codes every picture and block at the configured quantizer, as libaom and libvpx are pinned for quantizer-point comparisons (min-q = max-q, AQ off) (`constant_qp.rs`: no cadence, layer ladder, key-frame offset or block offsets, whatever else is set); 0 keeps the codec's fixed-QP pattern",
        // 6 in every codec's Default (the VC-1K phone-call diagnosis,
        // docs/handoff/hevc.md "VC-1K phone video calls"). Fixed QP, matched
        // QP, pool adopt level, J: HEVC -0.8 [-1.4, -0.4] (draw
        // fixedqp-2026-11-18; final level -0.8 [-1.0, -0.5]); draw
        // fixedqp-2026-11-19: AV1 -1.5 [-2.3, -0.9], VP9 -1.9 [-3.5, -0.8],
        // AV2 -1.5 [-2.1, -0.9], VVC -0.8 [-1.2, -0.5], H.264 -0.9
        // [-1.8, -0.3]. CBR streams are unchanged. Every other preset pins 0
        // (not screened).
        fixed_qp_moving_key: 6.0, [0.0, 18.0],
            "fixed QP: QP units coarser a key frame is coded under camera motion (growing from 1 luma sample per frame to `rate.cadence_max_camera_motion`, less as the still-block share passes 0.8: the start-up lookahead's for the first key, the running values of the inter frames for later ones; 0 = off): a moving camera replaces the picture before later frames inherit a fine key",
        fixed_qp_moving_cadence: 0.0, [0.0, 1.0],
            "fixed QP: 1 scales the QP cadence by the still-block share under camera motion (as `rate.fixed_qp_moving_key` measures it) whatever `rate.cadence_static_scaling` says: a fixed-QP profile's full cadence then holds for still cameras only",
        /// The fixed-QP key quantizer as a function of the key interval
        /// (`key_interval.rs`), on top of each backend's key offset (HEVC
        /// and VVC derive theirs from the intra period already,
        /// `key_qp.rs`; H.264, AV1, VP9 and AV2 use a constant). 0 is that.
        fixed_qp_key_ln_interval: 0.0, [-6.0, 6.0],
            "fixed QP: QP units finer a key frame is coded per unit of ln(key period / 300 frames) (open-ended GOPs count as 10 s; not with an explicit key QP offset): positive codes keys that more frames predict from finer (0: constant)",
        key_still_boost: 0.0, [0.0, 18.0],
            "QP units finer a key frame is coded on a fixed camera (scaled by how still the scene is: the running unchanged-block share, or the start-up lookahead's for the first key, from 0.8 to 1), its loan repaid on schedule by the frames after it (0 = off): higher invests more in the picture a still scene's later frames inherit",
        key_hold_still: 0.0, [0.0, 4.0],
            "buffers a periodic key of a still scene (running unchanged-block share at least `rate.key_repay_still_from`) may take whatever the debt, planned at the quality the inter frames hold rather than by its repay phase or the debt correction (0 = off): the frames after it repay it",
        period_ceiling: 0.0, [0.0, 1.0],
            "1 holds the target as a ceiling over every key period: an inter frame may take at most what the rest of the period can repay of the stream's spend above the target line (`period_ledger.rs`), and is re-coded coarser past it; 0 corrects debt through budgets only",
        // 0 since 2026-11-20 (docs/handoff/rate-control.md "The still boost on
        // short key periods"): 2 s keys, 600 f, 12 pool clips, BD PSNR-YUV
        // -0.28 (HEVC) .. -0.97 % (AV1) in every Default, worst-1 % frames
        // -1.0 .. -3.3 %, pulse within +-0.07 dB; keys every 10 s unchanged.
        period_key_saving: 0.0, [0.0, 1.0],
            "with `rate.period_ceiling`, 1 also saves in each key period for the key that starts the next one (the last key's size times how still the scene is) when the next period repays that key's whole loan (a key period no longer than the repay horizon); 0 leaves such a key to its loan alone (longer periods always save)",
        // The quiet second before a scheduled key, scaled by how the inter
        // frames stand against the last key (`KeyQuality::quiet_strength`).
        // Was H.264 and HEVC Default (600 f, keys every 10 s: J -0.89% and
        // -1.26%, static -3.0% / -4.4%) and AV1 Fast (86d268d54: J -0.67%,
        // pulse -0.24 dB; the f-c3 starved key 25.0 -> 30.4 dB); the engine
        // default since 2026-11-16 (shared first). Final-checks against
        // 86d268d54 (600 f, keys every 10 s, draw 2026-11-16), no guard in
        // any: AV1 Default J -0.13% [-0.42, +0.16], VP9 -0.14% [-0.38,
        // +0.07], VVC -0.24% [-0.49, -0.02], AV2 -0.32% [-0.57, -0.10],
        // HEVC Fast -0.47% [-0.84, -0.08]; periodic-key pulse -0.16 to
        // -0.35 dB. The fast rungs of VP9, VVC and AV2 and AV1's layered
        // fast rungs pin it off.
        prekey_quiet: 1.0, [0.0, 10.0],
            "seconds before a scheduled periodic key in which inter frames get no cadence base boost and hold still blocks at the quality they have (`ReuseTerm::hold_still`; 0 = off): whatever they refined there the key codes again",
        refine_cost: 0.0, [0.0, 2.0],
            "share of an intra coding a still picture's refinement is priced at (`still_refine.rs`: the last key's cost scale between the held quality's step and the frame's); an inter frame is kept from refining past what the strict buffer's room can take (0 = off, the role models alone)",
    }
}

param_group! {
    /// Scene-cut detection (`scene.rs`): a key frame where motion
    /// prediction stops working. Off by default.
    pub struct SceneParams ("scene") {
        detect: 0.0, [0.0, 1.0],
            "1 inserts a key frame at a detected scene cut; 0 codes cuts as inter frames (default streams unchanged)",
        cut_ratio: 1.8, [0.2, 8.0],
            "motion-compensated SAD over the intra-activity estimate above which a frame counts as a cut: higher fires only on cuts with nothing predictable left",
        history_ratio: 3.0, [1.0, 20.0],
            "jump in motion-compensated SAD per pixel over the recent average needed as well: higher ignores sustained hard content (noise, fast motion) more",
        min_key_interval: 8.0, [1.0, 300.0],
            "fewest frames after any key frame before a cut may insert another: higher avoids key bursts on flashes and strobes",
    }
}

param_group! {
    /// Frame hold (`hold.rs`): an input frame that would not change the
    /// picture is not coded and takes no place in the stream.
    pub struct HoldParams ("hold") {
        enable: 1.0, [0.0, 1.0],
            "1 holds the last picture instead of coding a frame that would not change it (nothing is sent; rate control, layers, key period and analysis skip it); 0 codes every input frame",
        change: 0.5, [0.0, 4.0],
            "largest SAD of any 8x8 luma block against the last coded frame's source, as a fraction of the current quantizer step, at which a frame is held (flat chains): at 0.5 no transform coefficient of the change reaches half a step; 0 holds exact repeats only",
        max_mean_abs: 1.0, [0.0, 16.0],
            "largest mean absolute change per sample of any 8x8 luma block at which a frame is held, whatever the quantizer: a coarse step must not hide real motion; 1 keeps holds to exact and near-exact (recompressed) repeats",
        recur_frames: 8.0, [0.0, 64.0],
            "a repeat is held only if another repeat came at most this many input frames before it (a repeat source); an isolated repeat (a duplicated first frame, one stall) is coded: it costs a near-empty frame, while holding it shifts rate control (held-out AV1 `J_real` -0.6..-6.3% when coded); 0 holds no frame",
        refine_octaves: 1.0, [0.0, 8.0],
            "octaves the last coded frame's step may exceed the current inter level's for a hold: a coarser last frame (a starved key) is coded so the encoder can refine it",
        refine_fullness: 0.5, [0.0, 1.0],
            "rate control: a repeat that would be held is coded as a refinement frame while the receiver's buffer is below this share of its capacity, until a refinement frame takes under a tenth of an inter budget (`hold.rs` \"Spare-budget refinement\"; 0 = off): higher spends more of a still scene's unspent budget on its quality",
        code_skip: 0.0, [0.0, 1.0],
            "1 codes a held frame as a repeat frame instead of sending nothing: an inter frame whose every block copies its reference (each codec's skip at the zero vector, no residual, in-loop filters off), so the decoder outputs one picture per input frame and rate control charges its bits (`hold.rs` \"Repeat frames\"; benchmark parity with encoders that code every frame); 0 sends nothing",
    }
}

param_group! {
    /// Intra refresh (`refresh.rs`) from the parameter registry, so presets
    /// and the evaluation harness can select it; `Encoder::set_intra_refresh`
    /// changes it at run time.
    pub struct RefreshParams ("refresh") {
        period: 0.0, [0.0, 600.0],
            "frames per intra-refresh sweep instead of periodic key frames (0 = off): higher spreads the refresh thinner but recovers from loss later",
    }
}

param_group! {
    /// Long-term reference with receiver feedback (`ltr.rs`); flat
    /// structures, codecs that support it.
    pub struct LtrParams ("ltr") {
        interval: 0.0, [0.0, 600.0],
            "frames between long-term reference marks (0 = off): lower keeps a more recent recovery point, at more marks awaiting acknowledgement",
    }
}

param_group! {
    /// The unified frame structure (`docs/handoff/unified-structure.md`): one
    /// plan gives each frame its tier, its references and whether it is
    /// kept. So far the plan covers the references (`second_reference.rs`,
    /// `TierPlan`).
    pub struct StructureParams ("structure") {
        unified: 0.0, [0.0, 1.0],
            "1 lets the structure plan each frame's references from its tier: high-quality frames (key, cadence base) also predict from the high-quality frame before them, held in the long-term slot, where the cadence makes them clearly finer (`structure.secondary_min_depth`); works beside temporal layers where the codec allows",
        secondary_min_depth: 0.75, [0.0, 1.0],
            "with `structure.unified`: least cadence strength (0..1, how much finer the high-quality frames are coded) at which a high-quality frame carries the second reference: higher is faster, 0 gives it to every high-quality frame",
        inherited_depth: 0.0, [0.0, 1.0],
            "rate control: 1 makes the QP cadence at least as strong as the measured inheritance loss allows (`inheritance.rs`), beside the static share: full while the frames between keep the high-quality frame's quality, less as they lose it; never at a fixed quantizer",
        depth_full_loss: 0.25, [0.0, 4.0],
            "with `structure.inherited_depth`: inheritance loss (luma dB per QP unit) up to which the cadence has full strength: higher keeps the full cadence on noisier scenes",
        depth_zero_loss: 0.75, [0.0, 4.0],
            "with `structure.inherited_depth`: inheritance loss at which the cadence strength reaches its floor (a quarter, so the loss stays measurable): lower removes the cadence from noisy scenes sooner",
        depth_max: 1.0, [1.0, 2.0],
            "with `structure.inherited_depth`: maximum cadence strength on fully inherited scenes (1.0 = today's cap; e.g. 1.5 allows 1.5x cadence offsets on still, low-noise, long-GOP scenes)",
        depth_deep_loss: 0.10, [0.0, 0.5],
            "with `structure.depth_max > 1`: inheritance loss (luma dB per QP unit) at which the cadence strength reaches `structure.depth_max`",
        depth_deep_min_period: 150.0, [0.0, 600.0],
            "with `structure.depth_max > 1`: shortest key period (frames) at which the cadence strength may exceed 1.0",
        depth_deep_max_motion: 1.0, [0.0, 16.0],
            "with `structure.depth_max > 1`: camera displacement (luma samples per frame) at which the depth above 1.0 backs off to 0 (ramps down from half this value; 0 disables the motion gate)",
        depth_deep_max_noise: 1.5, [0.0, 16.0],
            "with `structure.depth_max > 1`: sensor noise sigma at which the depth above 1.0 backs off to 0 (ramps down from half this value; 0 disables the noise gate)",
        depth_model: 0.0, [0.0, 1.0],
            "with `structure.inherited_depth`: enable the 8-feature linear cadence-depth chooser (0 = off, uses hand thresholds; 1 = replaces `depth_deep_*` thresholds with a smooth linear model over bpp, key period, GOP position, startup, static share, camera motion, dark block share, and mean luma)",
    }
}

param_group! {
    /// A second reference beside the structure's (`second_reference.rs`):
    /// the last high-quality frame, kept in the long-term slot.
    pub struct RefParams ("refs") {
        second: 0.0, [0.0, 2.0],
            "1 lets inter blocks also predict from the last high-quality frame (key or cadence base), held in the long-term slot, refused where the stream cannot carry it (temporal layers in some codecs, intra refresh, a long-term reference, spatial layers); 2 the same where it can, coding the stream without it elsewhere (presets): helps where that frame is coded finer than the previous one, at a second mode decision per block",
        second_refine_margin: 0.3, [0.0, 4.0],
            "cheap ranking: refine the second reference's best vector to sub-sample precision only when it costs within this fraction above the primary choice (0 refines only outright winners): higher is slower",
        second_full: 0.0, [0.0, 1.0],
            "1 runs the full mode decision (sub-sample refinement, intra trial) against the second reference; 0 ranks its zero, predicted and scaled-seed vectors only: 0 is faster",
        second_compound_margin: 0.15, [0.0, 4.0],
            "compound inter trial gate: try the equal-weight average of primary and secondary inter winners only when the worse single-reference cost is within this fraction of the better one (0 = off when neither ties; higher tries compound on more blocks). Acts only where the backend codes compound: AV1 (HEVC only in B slices, which no preset enables); inert for H.264, VVC, VP9 and AV2",
        second_hold: 0.0, [0.0, 10.0],
            "seconds a high-quality frame stays the second reference before the next one replaces it (0: every high-quality frame replaces it): a long-lived reference keeps the background a passing object has since covered, at the cost of older detail; the reference distance limit refreshes it sooner",
        second_hold_rearm: 0.0, [0.0, 1.0],
            "with `refs.second_hold`: 1 releases the held frame when a later high-quality frame is coded at least as well (luma error), so the next one replaces it: the hold follows a still scene's refinement instead of keeping a coarser key",
        second_hold_engage: 0.0, [0.0, 1.0],
            "with `refs.second_hold`: 1 holds nothing after a key until a high-quality frame is coded at least as well as the key (luma error); until then every high-quality frame replaces the second reference as without a hold: a coarse rate-controlled key is never the frame held",
        second_hold_moving: 0.0, [0.0, 1.0],
            "with `refs.second_hold`: 1 releases the held frame while the camera moves (the running camera motion of `rate.fixed_qp_moving_key`'s test), so a pan refreshes the second reference with every high-quality frame",
        second_hold_min_share: 0.0, [0.0, 1.0],
            "with `refs.second_hold`: share of a frame's coded area predicted from the held reference below which the next high-quality frame replaces it before the hold ends (0: never early): a held frame the scene has moved away from (camera motion, lighting) is given up for a current one",
    }
}

param_group! {
    /// Frame-level loop-filter effort (`filter_effort.rs`): which inter
    /// frames are deblocked and which search their CDEF strengths, from the
    /// frame's own motion statistics. Every default leaves the codec's own
    /// filter settings in charge.
    pub struct FilterParams ("filter") {
        deblock_skip_share: 1.0, [0.0, 1.0],
            "a non-base inter frame is not deblocked when the previous frame coded at least this share of its area without residual (SVT: 0.75; 1: never): lower skips the deblocking pass on more static frames",
        deblock_skip_proxy: 0.0, [0.0, 8.0],
            "an inter frame whose mean benefit proxy (best 16x16 motion-search SAD plus weighted spread, per sample, in quantizer steps) is below this is not deblocked (0: never): higher skips the deblocking pass on more well-predicted frames",
        cdef_reuse_proxy: 0.0, [0.0, 8.0],
            "a non-base inter frame whose mean benefit proxy is below this reuses the previous CDEF strengths without a search (0: never): higher skips the CDEF search on more well-predicted frames",
        cdef_max_reuse: 7.0, [1.0, 64.0],
            "most consecutive frames the CDEF reuse test lets reuse CDEF strengths before one searches again: higher searches less often on long static stretches",
        usage_quiet_share: 0.0, [0.0, 1.0],
            "filter-search effort by usage (`filter_effort.rs` `UsageGate`; HEVC SAO, VVC SAO and ALF): an inter-frame CTB coded without residual over at least this share of its area keeps the filter off without statistics (0: never): lower skips more searches",
        usage_off_runs: 0.0, [0.0, 8.0],
            "with `filter.usage_quiet_share`: a CTB skips only after its last this many searches ended off (0: content alone decides): higher skips fewer, safer",
        usage_refresh: 8.0, [1.0, 64.0],
            "with `filter.usage_quiet_share`: every this many frames each CTB is searched regardless (staggered across CTBs): lower recovers sooner, skips less",
        usage_base: 0.0, [0.0, 1.0],
            "with `filter.usage_quiet_share`: 1 also gates base frames (0: non-base frames only; key frames always search)",
    }
}

param_group! {
    /// Adaptive tool thresholds (`threshold_control.rs`): per tool and frame
    /// role, a multiplier on the preset's gate threshold, moved each cycle
    /// by how often the blocks just inside the gate changed the decision.
    /// Every tool defaults off, which leaves streams unchanged.
    pub struct AdaptParams ("adapt") {
        subpel: 0.0, [0.0, 1.0],
            "1 adapts the sub-sample refinement seed gate (`decision.codec_subpel_seed_lambdas` and `_large`) per clip and frame role",
        subpel_target: 0.15, [0.0, 1.0],
            "share of refinements just above the seed gate whose moved vector must win the ranking for the gate to stay where it is: higher refines fewer blocks (faster)",
        rank: 0.0, [0.0, 1.0],
            "1 adapts the exact-filter ranking margin (`decision.exact_rank_margin`, when above 1) per clip and frame role",
        rank_target: 0.1, [0.0, 1.0],
            "share of exact predictions just inside the ranking margin that must win the ranking for the margin to stay where it is: higher prunes more (faster)",
        probe: 0.0, [0.0, 1.0],
            "1 adapts the integer-neighbour probe gate (`decision.codec_fullpel_probe_min_lambdas`, when above 0) per clip and frame role",
        probe_target: 0.1, [0.0, 1.0],
            "share of probes just above their gate whose vector must win the ranking for the gate to stay where it is: higher probes fewer blocks (faster)",
        cdef: 0.0, [0.0, 1.0],
            "1 adapts how many non-base frames reuse the CDEF choices between searches, from what each search changes (codecs that report it: AV1); base frames always search",
        cdef_target: 0.05, [0.0, 1.0],
            "share of filter blocks a CDEF search may flip against the reused choices while the interval between searches stays where it is: higher searches less often (faster)",
        depth: 0.0, [0.0, 1.0],
            "1 adapts the planner's depth removal (`planner.depth_removal_qp_scale`, where removal is on) per clip and frame role",
        depth_target: 0.15, [0.0, 1.0],
            "share of superblocks just above depth removal's thresholds that must still be planned below 32x32 for removal to stay where it is: higher removes small blocks more (faster)",
        motion: 0.0, [0.0, 1.0],
            "1 adapts the motion search's zero-vector exits (`analysis.static_sad_per_pixel`, `one_position_sad_per_pixel`, `skip_hme_sad_per_pixel`, scaled together) per clip and frame role",
        motion_target: 0.2, [0.0, 1.0],
            "share of superblocks just above the one-position exit whose search must find a 64x64 prediction clearly better than the zero vector for the exits to stay where they are: higher searches fewer superblocks (faster)",
        refine: 0.0, [0.0, 1.0],
            "1 adapts the gate below which the bilinear ranking does not refine its winner (`decision.winner_refine_gate_scale`; the codecs and rungs that rank on bilinear predictions) per clip and frame role",
        // The refine and quarter targets are the values every rung that ran them was screened
        // at (adapt.refine: H.264 veryfast, VP9 faster; adapt.quarter: AV1 veryfast, faster),
        // so they are the engine's (docs/analysis/adaptive-thresholds-2026-12-01.md).
        refine_target: 0.02, [0.0, 1.0],
            "share of the cost of the winners just above that gate that their refinement must save for the gate to stay where it is: higher refines fewer winners (faster)",
        quarter: 0.0, [0.0, 1.0],
            "1 switches the sub-sample walk's quarter stage after a half stage that did not move (`decision.subpel_walk` above 0) per clip and frame role between running it and the step the half stage's costs predict (`decision.subpel_quarter_predict`; 0: no step)",
        quarter_target: 0.02, [0.0, 1.0],
            "share of the cost of the refinements whose half stage did not move that the quarter stage must save over its cheap alternative to keep running: higher runs it on fewer clips (faster)",
        probe_period: 8.0, [1.0, 256.0],
            "while a switched tool's cheap alternative runs, one opportunity in this many runs the tool itself as a probe: lower notices sooner that the tool pays again, saves less",
        aggression: 1.0, [0.25, 8.0],
            "multiplies every adapted tool's target (the rung's one effort knob for its adaptive tools): higher lets every tool skip more (faster), lower spends more where tools pay",
        confidence: 0.0, [0.0, 4.0],
            "standard errors by which a tool's evidence must clear the hysteresis band before its multiplier moves, waiting for more evidence otherwise (0: every cycle with `adapt.min_runs` runs is judged as it stands): higher moves less often on noise",
        band: 2.0, [1.1, 16.0],
            "the margin band: a block informs its tool's threshold when its gate value lies between the threshold and this multiple of it, on the side where the tool runs",
        step: 1.25, [1.0, 4.0],
            "factor a threshold multiplier moves by per cycle: higher adapts faster, in coarser steps",
        hysteresis: 1.5, [1.0, 4.0],
            "the multiplier holds while the band's win rate is within this factor of the tool's target: higher moves less often",
        min_runs: 64.0, [1.0, 65_536.0],
            "band runs a tool and frame role need before a cycle may move its multiplier (fewer carry over to the next cycle): higher waits for steadier evidence",
        period: 4.0, [1.0, 64.0],
            "coded inter frames per cycle (the controller updates at each cycle's end; 4 is the cadence's mini-GOP): lower reacts sooner",
        min_scale: 0.5, [0.0625, 1.0],
            "smallest multiplier (the most effort): below 1 lets a tool run on more blocks than the preset where it often wins",
        max_scale: 4.0, [1.0, 64.0],
            "largest multiplier on base and key frames (the least effort): higher lets a rarely winning tool skip more",
        nonbase_max_scale: 4.0, [1.0, 64.0],
            "largest multiplier on non-base frames (for CDEF, the longest interval between searches): higher lets weak tools nearly switch off on the frames nothing long-lived depends on",
    }
}

param_group! {
    /// Per-superblock effort class (`effort_class.rs`): which inter
    /// superblocks are coded with the `light.*` settings.
    pub struct EffortParams ("effort") {
        regular_fraction: 1.0, [0.0, 1.0],
            "share of each inter frame's superblocks, those with the highest benefit proxy (best 16x16 motion-search SAD plus weighted 8x8 SAD spread, per sample, in quantizer steps), coded with the regular settings; the rest take the light.* settings (1: every superblock regular, the overlay off): lower bounds the expensive tools to fewer superblocks",
        regular_proxy: 0.0, [0.0, 16.0],
            "a superblock whose benefit proxy (steps) is at least this is regular whatever its rank (0: rank only): lower keeps more hard superblocks regular in frames that are mostly hard",
        spread_weight: 1.0, [0.0, 4.0],
            "weight of the 8x8 motion-search SAD spread (standard deviation per sample) in the benefit proxy: higher keeps superblocks that mix well- and badly-predicted areas regular",
        key_regular_fraction: 1.0, [0.0, 1.0],
            "share of each key frame's superblocks, those with the most source texture (8x8 luma standard deviation per sample, in quantizer steps), coded with the regular settings; the rest take the light.* settings (1: every key superblock regular): lower spends the key frame's intra search on fewer superblocks",
        key_regular_proxy: 0.0, [0.0, 16.0],
            "a key superblock whose texture proxy (steps) is at least this is regular whatever its rank (0: rank only)",
        key_regular_fraction_ln_interval: 0.0, [-1.0, 1.0],
            "with `effort.key_regular_fraction` below 1, added to it per unit of ln(key period / 300 frames) (open-ended GOPs count as 10 s; within 0..1): positive codes more of a long GOP's key with the regular settings, less of a short one's (0: constant)",
        light_nonbase_only: 0.0, [0.0, 1.0],
            "1 keeps every superblock of base frames (key, cadence base) regular, as SVT runs regular PD1 on its base frames",
    }
}

param_group! {
    /// Trellis quantisation of the coded block (`trellis.rs`), in backends
    /// that provide a coefficient rate model.
    pub struct QuantParams ("quant") {
        // On with one survivor in every codec's Default: each had adopted
        // exactly this in its own `DEFAULT_PARAMS` (evidence there and in
        // docs/handoff/trellis.md), so it is the shared default (CLAUDE.md
        // "Shared first"); every Fast preset pins `quant.trellis` 0.
        trellis: 1.0, [0.0, 1.0],
            "trellis quantisation (0 off, 1 the winning block's coefficients after mode decision): 1 spends a rate-distortion search per coded transform block to round levels down or to zero where the bits are worth more",
        trellis_lambda_scale: 1.0, [0.25, 4.0],
            "multiple of the mode-decision λ the trellis trades bits at: higher drops more levels",
        // 0 (chroma left to the plain quantiser) in every codec: H.264,
        // HEVC, VVC and VP9 had adopted it; AV1 at 0.25 measured worse
        // (pool levels of draw 2026-11-15, L3 J -0.46% [-0.90, -0.03] for 0,
        // no guard) and AV2 is screened in the audit doc
        // (docs/analysis/shared-vs-specific-audit-2026-11-15.md).
        trellis_chroma: 0.0, [0.0, 4.0],
            "multiple of the trellis λ for chroma (0 leaves chroma to the plain quantiser): lower keeps more chroma levels",
        trellis_key: 1.0, [0.0, 1.0],
            "1 also trellises key frames (0: P frames only): 0 keeps the key frame every later frame predicts from at the plain quantiser's quality",
        trellis_key_lambda_scale: 1.0, [0.1, 2.0],
            "with `quant.trellis` and `quant.trellis_key`, further multiple of trellis λ on key frames (1 = same as inter; lower keeps more key levels for subsequent frames to inherit)",
        trellis_states: 1.0, [1.0, 16.0],
            "entropy-context states kept per scan position: higher searches more level combinations",
        trellis_key_states: 0.0, [0.0, 16.0],
            "entropy-context states kept per scan position on key frames (0: `quant.trellis_states`): a wider search on the one frame every later frame predicts from",
        trellis_csf: 0.0, [0.0, 2.0],
            "psychovisual frequency weighting (CSF tilt) in trellis quantisation (0 = off): weights low-frequency AC distortion higher and high-frequency diagonal distortion lower, preserving structure (MS-SSIM, VMAF) at equal bitrate with zero syntax overhead",
        // Off: the cheap trellis substitute for rungs without the trellis
        // (`rate_trim.rs`, docs/handoff/cheap-rdoq.md), adopted per preset.
        rd_trim: 0.0, [0.0, 1.0],
            "rate-aware trimming of the plain quantiser's levels where the trellis is off (0 off, 1 on): ±1 levels whose static bit estimate is worth more than the error they remove go to zero; a walk over the nonzero levels, no entropy contexts",
        rd_trim_lambda_scale: 1.0, [0.25, 4.0],
            "with `quant.rd_trim`, multiple of the mode-decision λ it trades bits at: higher drops more levels",
        rd_trim_trailing: 1.0, [0.0, 1.0],
            "with `quant.rd_trim`, 1 drops trailing ±1 levels (last first) while their bits, the zeros before them and the shorter end of block are worth more than their error",
        rd_trim_interior_bits: 0.0, [0.0, 8.0],
            "with `quant.rd_trim`, bits charged to a ±1 before the end of block at the first scan position (0 with `quant.rd_trim_interior_hf_bits` 0: interior levels untouched): higher drops more low-frequency ones",
        rd_trim_interior_hf_bits: 0.0, [0.0, 8.0],
            "with `quant.rd_trim`, bits charged to a ±1 before the end of block at the last scan position (linear in between): higher drops more high-frequency ones",
        rd_trim_block: 0.0, [0.0, 1.0],
            "with `quant.rd_trim`, 1 empties a transform block whose levels' static bit estimate (end of block included) is worth more than the error they remove",
        rd_trim_key: 0.0, [0.0, 1.0],
            "with `quant.rd_trim`, 1 also trims key frames (0: P frames only)",
        rd_trim_chroma: 0.0, [0.0, 4.0],
            "multiple of the mode-decision λ, over chroma error's PSNR-YUV worth (4/6 of the last frame's `MSE_Y` / `MSE_C`), at which the plain quantiser's inter chroma levels must pay for themselves (`rate_trim.rs` trailing and whole-block rules; 0 off, the default): higher drops more chroma residual",
        rd_trim_csf: 0.0, [0.0, 2.0],
            "with `quant.rd_trim`, psychovisual CSF frequency tilt (0 = flat/off): weights low-frequency AC distortion higher and high-frequency diagonal distortion lower (MS-SSIM, VMAF)",
    }
}

param_group! {
    /// The engine's chroma policy (`chroma_policy.rs`): one luma/chroma
    /// balance for every codec, mapped by each backend to its own syntax.
    pub struct ChromaParams ("chroma") {
        policy: 0.0, [0.0, 2.0],
            "1 quantises chroma at the engine policy's step (luma's up to QP-eq 36, then up to 3 QP finer, the JVET CTC map), 2 at luma's step times 2^`chroma.octaves` at every rate, each weighing chroma error by the squared step ratio; 0 keeps the codec's own chroma offsets and weights",
        /// -1 (chroma 1 QP finer than the CTC map at every rate): better
        /// than 0 in every codec screened at both (staged TRAIN `J_real`,
        /// k 0.1: AV1 -0.3% -> -0.4%, H.264 +0.1% -> -0.2%, VVC +0.3% ->
        /// +0.1%, VP9 +0.2% -> +0.1%; docs/handoff/chroma-policy.md).
        offset: -1.0, [-6.0, 6.0],
            "QP-equivalent shift of the policy's chroma step (6 doubles it): higher codes chroma more coarsely",
        /// -0.67 (free test 2026-12-01, 150-frame CBR ladder windows, policy 2
        /// against each codec's own settings, BD-J of PSNR-YUV / VMAF v1 /
        /// MS-SSIM; medium 20 clips, end rungs 12): H.264 -0.55 / -0.37 /
        /// -0.44 %, HEVC -0.07 / +0.39 / -0.23, VVC -0.16 / +0.51 / -0.17,
        /// AV1 -0.12 / +0.33 / +1.06 (medium / fast end / slow end); -0.5 is
        /// +0.1 to +1.7 worse everywhere. With the shared error gap and
        /// adaptive weight below: AV1 -1.03 / -0.35 / +0.07, VP9 -0.10 / -0.01
        /// / -1.04, AV2 -0.06 / +1.03 / -0.25 (without them VP9 +0.7..+1.5,
        /// AV2 +4..+5; `docs/analysis/chroma-octaves-2026-12-01.md`).
        octaves: -0.67, [-2.0, 1.0],
            "`chroma.policy` 2: chroma's quantiser step over luma's, in octaves (log2), at every rate: negative codes chroma finer",
        /// AV2's `chroma_delta_gap_slope` 2 qindex per dB in octaves (its
        /// step doubles every 24 qindex); pivot and limit as AV2's.
        gap_slope: 0.083, [0.0, 0.25],
            "`chroma.policy` 2, codecs that measure plane errors (AV1, VP9, AV2): octaves of chroma step per dB that the previous frame's chroma was cleaner than its luma beyond `chroma.gap_pivot` (finer above, coarser below, at most 2/3 octave; 0 off)",
        gap_pivot: 10.0, [0.0, 30.0],
            "`chroma.policy` 2: luma-chroma PSNR gap (dB) at which `chroma.gap_slope` leaves the step ratio unchanged",
        /// AV2's `chroma_weight_adapt` (PSNR-YUV's marginal value of chroma
        /// error per unit of `MSE_Y / MSE_C`, `nc_encoder::PSNR_YUV_CHROMA_GAIN`).
        weight_adapt: 0.67, [0.0, 4.0],
            "`chroma.policy` 2, codecs that measure plane errors (VP9, AV2): chroma error weight from the previous frame's `MSE_Y / MSE_C` times this gain in place of the squared step ratio (0: the step weight)",
    }
}

param_group! {
    /// Adaptive coded resolution (`resolution.rs`): half size per dimension
    /// while rate control plans past the codec's largest quantizer and the
    /// measured error says the half size wins, for codecs with scaled
    /// references (AV1), switched without key frames.
    pub struct ResolutionParams ("resolution") {
        adaptive: 0.0, [0.0, 1.0],
            "1 codes at half size per dimension (no key frame; players still display the stream size) while rate control's level plans past the largest quantizer and the measured luma error says the half size shows a better picture, and back at full size when the rate allows or it no longer does; codecs with scaled references only (AV1)",
        down_step_ratio: 1.25, [1.0, 8.0],
            "switch down when the full-size level's planned step averages this multiple of the largest quantizer's step",
        up_step_ratio: 0.8, [0.25, 1.0],
            "switch up when the half-size level's step times `half_step_gain` averages below this multiple of the largest step",
        half_step_gain: 2.0, [1.0, 8.0],
            "ratio of the full-size to the half-size planned step at the same rate (moves the average at a switch, and maps half-size levels for switching up)",
        window_seconds: 1.0, [0.1, 10.0],
            "time constant of the moving average of the planned step",
        dwell_seconds: 2.0, [0.0, 30.0],
            "shortest time at one size before switching again",
        down_floor_ratio: 0.3, [0.0, 2.0],
            "switch down only when the half size's floor (the source halved and shown upscaled) averages at most this fraction of the full size's displayed luma error: lower switches on less content",
        up_floor_ratio: 0.4, [0.0, 2.0],
            "switch back up when the half size's floor averages at least this fraction of its own displayed luma error (the half size is no longer winning): higher keeps the half size longer",
    }
}

param_group! {
    /// Spatial scalability (`spatial.rs`): a scaled base layer (`spatial_id = 0`)
    /// plus up to two enhancement layers (`spatial_id = 1, 2`) in one stream,
    /// for codecs that support it (AV1 and VP9: up to 3 layers).
    pub struct SpatialParams ("spatial") {
        layers: 1.0, [1.0, 3.0],
            "number of spatial layers (1 = single layer; 2 = S0 + full-size S1; 3 = quarter S0 + half S1 + full-size S2 on AV1 and VP9)",
        base_scale: 0.5, [0.25, 1.0],
            "two-layer base spatial layer size relative to the stream dimensions (0.5 = 2:1; e.g. 0.6667 = 720p->480p via polyphase Lanczos-3)",
        s0_scale: 0.25, [0.0625, 1.0],
            "three-layer S0 spatial layer size relative to the stream dimensions (0.25 with `s1_scale=0.5` = cascaded 2:1 steps, 1280x720->640x360->320x180)",
        s1_scale: 0.5, [0.125, 1.0],
            "three-layer S1 spatial layer size relative to the stream dimensions (0.5 = 2:1 step from full-size S2, 1280x720->640x360)",
        base_rate_share: 0.35, [0.1, 0.8],
            "two-layer fraction of the total CBR target capped to the base spatial layer S0: higher strengthens the base operating point, lower leaves more bits for S1",
        s0_rate_share: 0.08, [0.05, 0.6],
            "three-layer fraction of the total CBR target capped to the lowest spatial layer S0 (180p); unspent inter bits flow upward to S1 and S2",
        s1_rate_share: 0.26, [0.1, 0.7],
            "three-layer fraction of the total CBR target capped to the middle spatial layer S1 (360p); unspent inter bits flow upward to S2",
        // K-SVC nominal rate shares (`spatial.inter_layer = 2`, 3-clip J_real
        // screen on static_otw_homes390, pan_jaad_0101, crowd_pp22_051):
        // - 2-layer `0.32` (vs `0.35` / `0.28`): 720p view +5.50% (+5.90% / +5.23%),
        //   360p view -13.44% (-13.32% / -12.11%), total vs simulcast -18.58%
        //   (-18.18% / -19.01%).
        // - 3-layer `(0.08, 0.24)` (vs `(0.08, 0.26)` / `(0.07, 0.22)`): 720p view
        //   +4.21% (+3.76% / +6.76%), 360p view -8.43% (-7.53% / -7.00%), 180p view
        //   -1.62% (-1.77% / +0.93%), total vs simulcast3 -11.59% (-10.50% / -11.55%).
        key_base_rate_share: 0.32, [0.1, 0.8],
            "two-layer K-SVC (`inter_layer = 2`) fraction of the total CBR target capped to S0: without P-frame inter-layer prediction S1 does not amortise S0 inter bits, so a slightly lower cap than full SVC balances the 360p and 720p views",
        key_s0_rate_share: 0.08, [0.05, 0.6],
            "three-layer K-SVC (`inter_layer = 2`) fraction of the total CBR target capped to S0 (180p); unspent static inter bits flow upward to S1 and S2",
        key_s1_rate_share: 0.24, [0.1, 0.7],
            "three-layer K-SVC (`inter_layer = 2`) fraction of the total CBR target capped to S1 (360p), which a 360p K-SVC viewer receives without S0 on non-key units",
        inter_layer: 1.0, [0.0, 2.0],
            "inter-layer prediction mode: 1 = full SVC (every TU, AV1 §7.11.3.3); 2 = KEY / K-SVC (key TUs only, single-layer temporal on P-frames); 0 = independent layers",
        // Speed lever (svc-fast, 2026-11-12): the proxy is a search aid only
        // (the backend predicts from the base picture by AV1 §7.11.3.3), and
        // the Lanczos-3 upscale was ~10% of an AV1 L2 Fast encode's instructions.
        // Speed lever (svc-fast, 2026-11-12): the Lanczos-3 base downscale was
        // ~14% of an AV1 L2 Fast encode's instructions; the 2x2 mean is the
        // analysis pyramid's SIMD kernel.
        base_box_downscale: 0.0, [0.0, 1.0],
            "1 makes the base layer's source with the 2x2 mean instead of Lanczos-3 (exact 2:1 base only): much cheaper, softer and more aliased base pictures",
        proxy_bilinear: 0.0, [0.0, 1.0],
            "1 builds the enhancement layer's search proxy of the upscaled base picture with a [1 3]/4 bilinear 2:1 upscale instead of Lanczos-3 (exact 2:1 base only): cheaper, slightly blurrier proxy for motion and mode search",
        enhancement_interval: 1.0, [1.0, 30.0],
            "code the enhancement spatial layer in every Nth temporal unit only (1 = every unit; 6 with a 30 fps base = a 5 fps enhancement): higher concentrates enhancement bits into fewer full-size frames",
        // Speed / quality heuristic of VP9 spatial SVC (VP9 L2 Medium, 2026-11-12;
        // on by default for VP9 only, through its DEFAULT_PARAMS): the
        // enhancement layer's inter frames predict from the upscaled base
        // picture, which already carries the low frequencies an intra block
        // would add, so the DC intra test is skipped and intra is gated by
        // at least the engine's default variance. Not separately screened:
        // VP9 SVC's measured results (docs/handoff/spatial-svc.md §7.5)
        // include it.
        enhancement_intra_gate: 0.0, [0.0, 1.0],
            "1 skips the DC intra test on enhancement-layer inter frames and gates their intra by at least the engine default variance: faster, fewer intra blocks where the upscaled base predicts well",
    }
}

param_group! {
    /// Informative stream content (`encoder_info.rs`): never changes the
    /// decoded pictures.
    pub struct StreamParams ("stream") {
        encoder_info: 1.0, [0.0, 1.0],
            "1 writes the encoder information message (name, release and settings: H.264/HEVC/VVC `user_data_unregistered` SEI, AV1/AV2 metadata OBU; VP9 has no syntax for it) with the sequence headers of every key frame; 0 writes none",
    }
}

param_group! {
    /// Test-only modes (`random_decisions.rs`); never set in real encodes.
    pub struct DebugParams ("debug") {
        random_decisions: 0.0, [0.0, 16_777_215.0],
            "nonzero: seed for random legal partition/mode/vector/block-QP choices (syntax-coverage stress test; compression is meaningless); 0 = normal decisions",
        recode_identity: 0.0, [0.0, 1.0],
            "1 codes every frame of a backend that supports re-coding twice, first at the other end of the quantizer range, keeping the second (the recode contract's test: the stream must be byte-identical to 0)",
        stop_identity: 0.0, [0.0, 1.0],
            "1 stops the first coding of every frame of a backend that supports re-coding halfway (as an early re-code would) and codes it again at the same plan (the stopped coding's contract test: the stream must be byte-identical to 0)",
        replay_identity: 0.0, [0.0, 1.0],
            "1 codes every frame of a backend that supports re-coding twice, the second coding replaying the first's decisions at the same plan (`rate.recode_replay`'s test: the stream must be byte-identical to 0)",
    }
}

/// Every engine parameter group's specs.
#[must_use]
pub fn engine_specs() -> Vec<&'static [ParamSpec]> {
    vec![
        DecisionParams::SPECS,
        PlannerParams::SPECS,
        AnalysisParams::SPECS,
        StillParams::SPECS,
        RateParams::SPECS,
        PersistParams::SPECS,
        LayerParams::SPECS,
        SceneParams::SPECS,
        HoldParams::SPECS,
        RefreshParams::SPECS,
        LtrParams::SPECS,
        RefParams::SPECS,
        StructureParams::SPECS,
        QuantParams::SPECS,
        EffortParams::SPECS,
        FilterParams::SPECS,
        AdaptParams::SPECS,
        crate::work_gate::GateParams::SPECS,
        crate::psy_rd::PsyParams::SPECS,
        ChromaParams::SPECS,
        ResolutionParams::SPECS,
        SpatialParams::SPECS,
        StreamParams::SPECS,
        DebugParams::SPECS,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_in_range_and_names_unique() {
        let specs: Vec<&ParamSpec> = engine_specs().into_iter().flatten().collect();
        for s in &specs {
            assert!((s.min..=s.max).contains(&s.default), "{}", s.name);
        }
        let mut names: Vec<&str> = specs.iter().map(|s| s.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), specs.len());
    }

    #[test]
    fn overrides_apply_and_validate() {
        let mut o = ParamOverrides::default();
        o.set("planner.lambda_scale", 3.0);
        assert_eq!(PlannerParams::from_overrides(&o).lambda_scale, 3.0);
        assert!(o.validate(&engine_specs()).is_ok());
        o.set("planner.lambda_scale", 100.0);
        assert!(matches!(
            o.validate(&engine_specs()),
            Err(ParamError::OutOfRange { .. })
        ));
        let mut u = ParamOverrides::default();
        u.set("planner.nope", 1.0);
        assert!(matches!(
            u.validate(&engine_specs()),
            Err(ParamError::Unknown(_))
        ));
    }

    #[test]
    fn prefix_split_and_overlay() {
        let mut o = ParamOverrides::default();
        o.set("planner.lambda_scale", 3.0);
        o.set("nonbase.planner.lambda_scale", 4.0);
        o.set("nonbase.decision.lambda_scale", 1.5);
        let (nonbase, rest) = o.split_prefix("nonbase.");
        assert_eq!(rest.names().collect::<Vec<_>>(), ["planner.lambda_scale"]);
        assert_eq!(
            nonbase.names().collect::<Vec<_>>(),
            ["decision.lambda_scale", "planner.lambda_scale"]
        );
        let overlay = rest.overlaid_with(&nonbase);
        assert_eq!(PlannerParams::from_overrides(&overlay).lambda_scale, 4.0);
        assert_eq!(DecisionParams::from_overrides(&overlay).lambda_scale, 1.5);
        assert_eq!(PlannerParams::from_overrides(&rest).lambda_scale, 3.0);
    }
}
