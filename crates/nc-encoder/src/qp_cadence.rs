//! Pseudo-layer quantizer cadence for flat low-delay P streams.
//!
//! SVT-AV1's real-time flat IPP gives every fourth frame "base" treatment and
//! its rate control spends more bits there (a virtual three-layer allocation,
//! `rc_rtc_cbr.c: calc_pframe_target_size`). Each P frame still references the
//! previous frame, so the stream stays plain IPP and standard-conformant: only
//! the frame (slice) quantizer changes. A finer base frame is inherited by the
//! following frames wherever they copy or skip (static background), which
//! costs fewer bits than refining every frame equally.
//!
//! Offsets are in *QP units*: one unit is a 2^(1/6) quantizer-step ratio, the
//! H.264/HEVC QP step. AV1 converts them through its qindex step table, so the
//! same parameter means the same step ratio in every codec.
//!
//! Positions count from the most recent key frame: position 0 is the key
//! itself, positions that are multiples of the period are base frames, odd
//! positions are leaf frames and the rest are middle frames.

use crate::layer::LayerPosition;
use crate::params::RateParams;
use crate::structure::MAX_TEMPORAL_LAYERS;

/// QP units per octave of quantizer step (H.264 §8.5.12.1: step doubles every 6 QP).
pub(crate) const QP_UNITS_PER_OCTAVE: f64 = 6.;

/// Pseudo-layer role of an inter frame within the cadence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CadenceRole {
    /// Every `period`th frame after a key: coded finer.
    Base,
    /// Even positions between base frames (period 4: position 2).
    Middle,
    /// Odd positions: never the reference of a base-level frame.
    Leaf,
}

impl CadenceRole {
    /// Number of roles, for per-role rate models.
    pub const COUNT: usize = 3;

    /// The role of a real temporal layer: T0 is the base, the top
    /// (non-reference) layer is the leaf, and T1 of three layers the middle.
    pub const fn of_layer(position: LayerPosition) -> Self {
        if position.layer == 0 {
            Self::Base
        } else if position.is_top_layer() {
            Self::Leaf
        } else {
            Self::Middle
        }
    }

    /// Dense index for per-role tables.
    pub const fn index(self) -> usize {
        match self {
            Self::Base => 0,
            Self::Middle => 1,
            Self::Leaf => 2,
        }
    }
}

/// The configured cadence: period and per-role QP offsets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct QpCadence {
    period: u64,
    /// QP units subtracted on base frames.
    base_boost: f64,
    /// QP units added on leaf frames.
    leaf_penalty: f64,
    /// 0: full offsets on every frame; 1: offsets scaled by the static share.
    static_scaling: f64,
}

impl QpCadence {
    pub fn from_params(params: &RateParams) -> Self {
        Self {
            period: (params.cadence_period.round() as u64).max(1),
            base_boost: f64::from(params.cadence_base_boost),
            leaf_penalty: f64::from(params.cadence_leaf_penalty),
            static_scaling: f64::from(params.cadence_static_scaling),
        }
    }

    /// The cadence with every offset multiplied by `scale` (a backend's
    /// `RateModel::cadence_scale`).
    pub fn scaled(self, scale: f64) -> Self {
        Self {
            base_boost: self.base_boost * scale,
            leaf_penalty: self.leaf_penalty * scale,
            ..self
        }
    }

    /// Whether every inter frame gets the same quantizer (the cadence is off).
    pub fn is_flat(&self) -> bool {
        self.period <= 1 || (self.base_boost == 0. && self.leaf_penalty == 0.)
    }

    /// Role of the inter frame `distance` frames after the last key (`distance >= 1`).
    pub fn role(&self, distance: u64) -> CadenceRole {
        if self.period > 1 && distance.is_multiple_of(self.period) {
            CadenceRole::Base
        } else if distance % 2 == 1 {
            CadenceRole::Leaf
        } else {
            CadenceRole::Middle
        }
    }

    /// Offset strength (0..1) for a frame with this share of static blocks.
    /// A finer base frame pays off only where later frames inherit it by
    /// copying; under camera motion every frame re-codes the picture.
    pub fn strength(&self, static_fraction: f64) -> f64 {
        static_strength(self.static_scaling, static_fraction)
    }

    /// Quantizer offset of `role` at `strength`, in QP units (negative is finer).
    pub fn offset(&self, role: CadenceRole, strength: f64) -> f64 {
        if self.is_flat() {
            return 0.;
        }
        strength
            * match role {
                CadenceRole::Base => -self.base_boost,
                CadenceRole::Middle => 0.,
                CadenceRole::Leaf => self.leaf_penalty,
            }
    }

    /// The roles of one full cadence cycle, in coding order.
    pub fn cycle(&self) -> Vec<CadenceRole> {
        (1..=self.period)
            .map(|distance| self.role(distance))
            .collect()
    }
}

/// Per-layer quantizer offsets of a hierarchical-P structure, in QP units,
/// from the `layers.*` step ratios. T0 keeps the level (configured)
/// quantizer and upper layers are coarser. Anchoring the ladder at T0
/// rather than at the top layer keeps the lowest rates reachable: with the
/// top layer at the maximum quantizer, T0 would be pinned eight QP finer
/// (H.264 L1T2 bodycam: 751 kbps at QP 51 vs 319 kbps flat).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LayerLadder {
    offsets: [f64; MAX_TEMPORAL_LAYERS as usize],
}

impl LayerLadder {
    /// The ladder of T0 and T1 step ratios `base` and `middle` (to the top
    /// layer's step) for a structure of `layers` layers.
    pub fn new((base, middle): (f32, f32), layers: u8) -> Self {
        let ratios = match layers {
            1 => [1.0, 1.0, 1.0],
            2 => [base, 1.0, 1.0],
            _ => [base, middle, 1.0],
        };
        Self {
            offsets: ratios
                .map(|r| QP_UNITS_PER_OCTAVE * (f64::from(r) / f64::from(ratios[0])).log2()),
        }
    }

    /// Offset of the frame at `position` (0 for T0, positive is coarser).
    pub fn offset(&self, position: LayerPosition) -> f64 {
        self.offsets[usize::from(position.layer)]
    }
}

/// Strength (0..1) of a static-content boost: `scaling` 0 applies it fully,
/// 1 in proportion to the share of static blocks.
pub(crate) fn static_strength(scaling: f64, static_fraction: f64) -> f64 {
    1. - scaling * (1. - static_fraction.clamp(0., 1.))
}

/// Quantizer-step multiplier for an offset in QP units.
pub(crate) fn step_ratio(offset: f64) -> f64 {
    (offset / QP_UNITS_PER_OCTAVE).exp2()
}

/// The quantizer in `bounds` whose step is nearest (in log step) to `step`.
/// `steps[q]` must be increasing over `bounds`.
pub(crate) fn nearest_quantizer(steps: &[f64], bounds: (u32, u32), step: f64) -> u32 {
    let distance = |q: u32| (steps[q as usize] / step).ln().abs();
    (bounds.0..=bounds.1)
        .min_by(|&a, &b| distance(a).total_cmp(&distance(b)))
        .unwrap_or(bounds.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::ParamOverrides;

    fn cadence(period: f32, boost: f32, penalty: f32) -> QpCadence {
        let mut o = ParamOverrides::default();
        o.set("rate.cadence_period", period);
        o.set("rate.cadence_base_boost", boost);
        o.set("rate.cadence_leaf_penalty", penalty);
        o.set("rate.cadence_static_scaling", 0.);
        QpCadence::from_params(&RateParams::from_overrides(&o))
    }

    #[test]
    fn default_is_the_static_scaled_four_frame_cadence() {
        let c = QpCadence::from_params(&RateParams::default());
        assert_eq!(c.cycle().len(), 4);
        assert_eq!(c.offset(CadenceRole::Base, c.strength(1.)), -3.);
        assert_eq!(c.offset(CadenceRole::Base, c.strength(0.)), 0.);
        let flat = cadence(1., 3., 1.);
        assert!(flat.is_flat());
        assert!((1..9).all(|d| flat.offset(flat.role(d), 1.) == 0.));
    }

    #[test]
    fn four_frame_roles_follow_svt_pseudo_layers() {
        use CadenceRole::{Base, Leaf, Middle};
        let c = cadence(4., 3., 1.);
        assert_eq!(c.cycle(), [Leaf, Middle, Leaf, Base]);
        assert_eq!(c.offset(Base, 1.), -3.);
        assert_eq!(c.offset(Leaf, 1.), 1.);
        assert_eq!(c.offset(Middle, 1.), 0.);
        assert_eq!(c.offset(Base, 0.5), -1.5);
    }

    #[test]
    fn static_scaling_fades_offsets_under_motion() {
        let mut c = cadence(4., 3., 1.);
        assert_eq!(c.strength(0.2), 1.);
        c.static_scaling = 1.;
        assert!((c.strength(0.2) - 0.2).abs() < 1e-12);
        assert_eq!(c.strength(1.), 1.);
    }

    #[test]
    fn svt_layer_ladder_in_qp_units() {
        let three = LayerLadder::new((0.4, 0.7), 3);
        let at = |layer| LayerPosition {
            layer,
            layers: 3,
            position: 0,
            period: 4,
        };
        assert_eq!(three.offset(at(0)), 0.);
        assert!((three.offset(at(1)) - 6. * (0.7f64 / 0.4).log2()).abs() < 1e-6);
        assert!((three.offset(at(2)) - 6. * (1f64 / 0.4).log2()).abs() < 1e-6);
        assert_eq!(CadenceRole::of_layer(at(1)), CadenceRole::Middle);
        assert_eq!(CadenceRole::of_layer(at(2)), CadenceRole::Leaf);
    }

    #[test]
    fn integer_offsets_are_exact_on_qp_tables() {
        let steps: Vec<f64> = (0..52).map(|q| step_ratio(f64::from(q))).collect();
        for q in 10..40u32 {
            let step = steps[q as usize] * step_ratio(-3.);
            assert_eq!(nearest_quantizer(&steps, (0, 51), step), q - 3);
        }
        assert_eq!(nearest_quantizer(&steps, (20, 30), steps[5]), 20);
    }
}
