//! Spatial scalability (`spatial.*`): scheduling, reference-slot allocation,
//! operating-point descriptors and CBR rate splitting for two-layer spatial
//! SVC streams (`spatial_id = 0` scaled base, `spatial_id = 1` full-size
//! enhancement).
//!
//! # Reference-Slot Map (AV1's 8 slots, AV1 §7.20)
//!
//! Slots are partitioned once with named constants so the base operating point
//! never depends on enhancement pictures:
//!
//! - Slots `0..=1` ([`BASE_TEMPORAL_SLOTS`]): base spatial layer's temporal
//!   pattern (slot `0` for `L2T1`/`L2T2`; slots `0, 1` for `L2T3`).
//! - Slots `2..=3` ([`ENHANCEMENT_TEMPORAL_SLOTS`]): enhancement spatial
//!   layer's temporal pattern (slot `2` for `L2T1`/`L2T2` and decimated
//!   enhancement `enhancement_interval > 1`; slots `2, 3` for `L2T3`).
//! - Slot `4` ([`INTER_LAYER_SCRATCH_SLOT`]): refreshed by disposable base
//!   pictures (`S0` top temporal layer) in temporal units that also code `S1`
//!   with `spatial.inter_layer = 1`, so `S1` can predict from the same
//!   instant's `S0` picture without disturbing `S0`'s temporal slots `0, 1`.
//! - Slots `5..=6`: unused, kept free for per-layer long-term
//!   references. `ltr.interval > 0` is currently rejected with
//!   [`ConfigError::LongTermReference`] when `spatial.layers > 1` because
//!   [`crate::Encoder::acknowledge`] and [`crate::Encoder::report_loss`] take
//!   single-layer frame indices rather than `(tu, spatial_id)` pairs.
//!
//! # Key Temporal Units and Display Semantics
//!
//! On a key temporal unit (`tu_index == 0`, periodic `intra_period`, scene
//! cut, or [`crate::Encoder::request_keyframe`]):
//!
//! - `S0` is a standard `KEY_FRAME` (`frame_type = 0`, refreshing all 8 slots
//!   with `S0`, AV1 §5.9.2 / §7.20).
//! - When `spatial.inter_layer = 1`, `S1` is a standard `INTER_FRAME`
//!   (`frame_type = 1`) whose sole reference is the same temporal unit's `S0`
//!   picture upscaled via AV1 §7.11.3.3, refreshing only
//!   [`ENHANCEMENT_TEMPORAL_SLOTS`]. Any receiver can therefore start cleanly
//!   from any key temporal unit.
//! - When `spatial.inter_layer = 0`, `S1` is an `INTRA_ONLY_FRAME`
//!   (`frame_type = 2`, AV1 §5.9.2 / §6.8.2) refreshing only
//!   [`ENHANCEMENT_TEMPORAL_SLOTS`], leaving `S0` in slots `0, 1` intact.
//!
//! Both `S0` and `S1` carry `show_frame = 1`: per AV1 §7.5 ("Ordering of
//! OBUs") and §7.18 ("Choosing an operating point"), an operating point that
//! drops `S1` outputs `S0`, while an operating point that includes both
//! spatial layers outputs only the highest spatial layer present in each
//! temporal unit (so `480p30 + 720p5` outputs five `480p` frames followed by
//! one `720p` frame).

use std::collections::VecDeque;

use nc_analysis::link::{MAX_REFERENCE_SLOTS, ReferenceLink, SlotMask};

use crate::backend::FrameType;
use crate::config::{ConfigError, EncoderConfig, FrameRate};
use crate::feedback::ReferencedFrames;
use crate::layer::LayerPosition;
use crate::params::{LtrParams, RefParams, RefreshParams, ResolutionParams, SpatialParams};
use crate::rate_control::{KeyAnchor, LayerShare, RateControlConfig, RateControlError};
use crate::resolution::half_size;
use crate::structure::{FrameReferences, MAX_TEMPORAL_LAYERS, TemporalStructure};

/// First reference slot belonging to the base spatial layer (`spatial_id = 0`).
pub const BASE_SLOT_OFFSET: usize = 0;
/// Reference slots used by the base spatial layer's temporal hierarchy (`0, 1`).
pub const BASE_TEMPORAL_SLOTS: SlotMask = SlotMask(0b0000_0011);
/// First reference slot belonging to the enhancement spatial layer (`spatial_id = 1`).
pub const ENHANCEMENT_SLOT_OFFSET: usize = 2;
/// Reference slots used by the enhancement spatial layer's temporal hierarchy (`2, 3`).
pub const ENHANCEMENT_TEMPORAL_SLOTS: SlotMask = SlotMask(0b0000_1100);
/// Scratch slot refreshed by a non-reference `S0` picture when `S1` predicts from it.
pub const INTER_LAYER_SCRATCH_SLOT: usize = 4;
/// Mask containing only [`INTER_LAYER_SCRATCH_SLOT`].
pub const INTER_LAYER_SCRATCH_MASK: SlotMask = SlotMask(1 << INTER_LAYER_SCRATCH_SLOT);
/// Active reference-pool slots kept by two-layer spatial SVC (`0..=4`).
pub const SPATIAL_POOL_SLOTS: usize = 5;

/// `operating_point_idc` spatial-layer mask for `S0` only (`AV1 §6.4.1`).
const SPATIAL_LAYER_0_IDC: u16 = 0b0001 << 8;
/// `operating_point_idc` spatial-layer mask for `S0 + S1` (`AV1 §6.4.1`).
const SPATIAL_LAYERS_0_AND_1_IDC: u16 = 0b0011 << 8;
/// Minimum allowed `spatial.base_rate_share`.
const MIN_BASE_RATE_SHARE: f64 = 0.1;
/// Default `spatial.base_rate_share` cap (`0.35`).
const DEFAULT_BASE_RATE_SHARE: f32 = 0.35;
/// Maximum allowed `spatial.base_rate_share`.
const MAX_BASE_RATE_SHARE: f64 = 0.8;
/// Maximum allowed `spatial.enhancement_interval` (`1..=30` TUs).
const MAX_ENHANCEMENT_INTERVAL: f32 = 30.0;

/// Maximum reference downscale (`RefWidth <= 2 * FrameWidth`, AV1 §7.11.3.3).
const AV1_MAX_REF_DOWNSCALE: usize = 2;
/// Maximum reference upscale (`FrameWidth <= 16 * RefWidth`, AV1 §7.11.3.3).
const AV1_MAX_REF_UPSCALE: usize = 16;

/// WebRTC-style scalability mode identifiers (`--scalability`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalabilityMode {
    /// 1 spatial layer, 1 temporal layer (flat single-layer).
    L1T1,
    /// 1 spatial layer, 2 temporal layers.
    L1T2,
    /// 1 spatial layer, 3 temporal layers.
    L1T3,
    /// 2 spatial layers, 1 temporal layer.
    L2T1,
    /// 2 spatial layers, 2 temporal layers.
    L2T2,
    /// 2 spatial layers, 3 temporal layers.
    L2T3,
}

impl ScalabilityMode {
    /// Parse a case-insensitive mode name (`L1T1`..`L2T3`).
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_uppercase().as_str() {
            "L1T1" => Some(Self::L1T1),
            "L1T2" => Some(Self::L1T2),
            "L1T3" => Some(Self::L1T3),
            "L2T1" => Some(Self::L2T1),
            "L2T2" => Some(Self::L2T2),
            "L2T3" => Some(Self::L2T3),
            _ => None,
        }
    }

    /// Number of spatial layers (`1` or `2`).
    #[must_use]
    pub const fn spatial_layers(self) -> u8 {
        match self {
            Self::L1T1 | Self::L1T2 | Self::L1T3 => 1,
            Self::L2T1 | Self::L2T2 | Self::L2T3 => 2,
        }
    }

    /// Number of temporal layers (`1`, `2`, or `3`).
    #[must_use]
    pub const fn temporal_layers(self) -> u8 {
        match self {
            Self::L1T1 | Self::L2T1 => 1,
            Self::L1T2 | Self::L2T2 => 2,
            Self::L1T3 | Self::L2T3 => 3,
        }
    }

    /// Canonical uppercase mode name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::L1T1 => "L1T1",
            Self::L1T2 => "L1T2",
            Self::L1T3 => "L1T3",
            Self::L2T1 => "L2T1",
            Self::L2T2 => "L2T2",
            Self::L2T3 => "L2T3",
        }
    }
}

/// One AV1 operating point in the sequence header (`AV1 §5.5.1`, `§6.4.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperatingPointSpec {
    /// `operating_point_idc`: bits `0..=7` select temporal layers, bits
    /// `8..=11` select spatial layers (`AV1 §6.4.1`).
    pub idc: u16,
    /// Highest `spatial_id` included in this operating point (`0` or `1`).
    pub max_spatial_id: u8,
    /// Highest `temporal_id` included in this operating point (`0..=2`).
    pub max_temporal_id: u8,
    /// Maximum visible width of any picture decoded at this operating point.
    pub width: usize,
    /// Maximum visible height of any picture decoded at this operating point.
    pub height: usize,
    /// Effective output frame rate of this operating point, for `seq_level_idx`.
    pub frame_rate: FrameRate,
}

/// The intra search of enhancement-layer (`S1`) inter frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnhancementIntra {
    /// The frame's own decision parameters.
    AsFrame,
    /// No DC intra test, and intra gated by at least the engine's default
    /// variance (`spatial.enhancement_intra_gate`): the upscaled base
    /// picture already predicts the low frequencies an intra block adds.
    Gated,
}

/// Validated spatial scalability configuration (`spatial.layers == 2`).
#[derive(Debug, Clone, PartialEq)]
pub struct SpatialConfig {
    /// Visible dimensions `(width, height)` of the base layer (`spatial_id = 0`).
    pub base_size: (usize, usize),
    /// Visible dimensions `(width, height)` of the enhancement layer (`spatial_id = 1`).
    pub full_size: (usize, usize),
    /// Base layer's share of total CBR target bitrate (`[0.1, 0.8]`).
    pub base_rate_share: f32,
    /// Whether `S1` predicts from the same temporal unit's `S0` picture.
    pub inter_layer: bool,
    /// `S1` is coded in every `enhancement_interval`-th temporal unit (`1..=30`).
    pub enhancement_interval: u32,
    /// The `S1` search proxy of the upscaled `S0` picture is a bilinear 2:1
    /// upscale (`spatial.proxy_bilinear`, exact 2:1 bases only) instead of Lanczos-3.
    pub proxy_bilinear: bool,
    /// The base layer's source is the 2x2 mean of the full-size source
    /// (`spatial.base_box_downscale`, exact 2:1 bases only) instead of Lanczos-3.
    pub base_box_downscale: bool,
    /// The intra search of enhancement-layer inter frames
    /// (`spatial.enhancement_intra_gate`).
    pub enhancement_intra: EnhancementIntra,
    /// Temporal layer count of the base layer (`1..=3`).
    pub temporal_layers: u8,
    /// Operating points ordered from highest quality (`0`) to lowest (`AV1 §5.5.1`).
    pub operating_points: Vec<OperatingPointSpec>,
}

impl SpatialConfig {
    /// Parse and validate `spatial.*` from `config`; returns `Ok(None)` when
    /// `spatial.layers == 1` so single-layer streams take their untouched path.
    ///
    /// # Errors
    ///
    /// Rejects unsupported codecs, incompatible engine tools (`ltr.interval`,
    /// `refresh.period`, `refs.second`, `resolution.adaptive`), or dimensions
    /// outside AV1's reference-scaling limits.
    pub fn from_encoder_config(
        config: &EncoderConfig,
        supports_spatial_layers: bool,
    ) -> Result<Option<Self>, ConfigError> {
        let params = SpatialParams::from_overrides(&config.params);
        let layers = params.layers.round() as u8;
        if layers <= 1 {
            return Ok(None);
        }
        if layers != 2 {
            return Err(ConfigError::SpatialScalability(
                "only 1 or 2 spatial layers are supported",
            ));
        }
        if !supports_spatial_layers {
            return Err(ConfigError::SpatialScalability(
                "not supported by this codec yet",
            ));
        }
        if !(1..=MAX_TEMPORAL_LAYERS).contains(&config.temporal_layers) {
            return Err(ConfigError::TemporalLayers(config.temporal_layers));
        }
        if LtrParams::from_overrides(&config.params).interval.round() as u32 > 0 {
            return Err(ConfigError::LongTermReference(
                "not supported with spatial layers",
            ));
        }
        if RefreshParams::from_overrides(&config.params).period > 0.0 {
            return Err(ConfigError::IntraRefresh(
                "not supported with spatial layers",
            ));
        }
        if RefParams::from_overrides(&config.params).second >= 0.5 {
            return Err(ConfigError::SecondReference(
                "not supported with spatial layers (inter-layer prediction uses the second reference)",
            ));
        }
        if ResolutionParams::from_overrides(&config.params).adaptive >= 0.5 {
            return Err(ConfigError::SpatialScalability(
                "not supported with adaptive coded resolution (resolution.adaptive)",
            ));
        }
        let full_size = (config.width, config.height);
        let base_size = base_layer_size(full_size, params.base_scale)?;
        let inter_layer = params.inter_layer >= 0.5;
        let enhancement_interval = params
            .enhancement_interval
            .round()
            .clamp(1.0, MAX_ENHANCEMENT_INTERVAL) as u32;
        let operating_points = build_operating_points(
            base_size,
            full_size,
            config.frame_rate,
            config.temporal_layers,
            enhancement_interval,
            inter_layer,
        );
        Ok(Some(Self {
            base_size,
            full_size,
            base_rate_share: params.base_rate_share,
            inter_layer,
            enhancement_interval,
            proxy_bilinear: params.proxy_bilinear >= 0.5
                && (base_size.0 * 2, base_size.1 * 2) == full_size,
            base_box_downscale: params.base_box_downscale >= 0.5
                && (base_size.0 * 2, base_size.1 * 2) == full_size,
            enhancement_intra: if params.enhancement_intra_gate >= 0.5 {
                EnhancementIntra::Gated
            } else {
                EnhancementIntra::AsFrame
            },
            temporal_layers: config.temporal_layers,
            operating_points,
        }))
    }
}

/// Even 4:2:0 base-layer dimensions for `full_size` at `base_scale`, checked
/// against AV1's `[1/2x, 16x]` reference-scaling bounds (`AV1 §7.11.3.3`).
///
/// Exact `0.5` uses [`half_size`] so 2:1 spatial SVC matches adaptive
/// resolution's half-size grid (`1280x720 -> 640x360`); other scales round to
/// the nearest even sample count (`1280x720` at `2/3 -> 854x480`, at
/// `0.8 -> 1024x576`).
///
/// # Errors
///
/// Returns [`ConfigError::SpatialScalability`] if the scaled dimensions violate
/// 4:2:0 alignment or AV1's reference-scaling ratio limits.
pub fn base_layer_size(
    (full_w, full_h): (usize, usize),
    base_scale: f32,
) -> Result<(usize, usize), ConfigError> {
    if full_w < 4 || full_h < 4 || !full_w.is_multiple_of(2) || !full_h.is_multiple_of(2) {
        return Err(ConfigError::SpatialScalability(
            "stream dimensions must be even and at least 4x4 for spatial layers",
        ));
    }
    let scale = f64::from(base_scale);
    let (base_w, base_h) = if (scale - 0.5).abs() < 1e-6 {
        half_size(full_w, full_h)
    } else {
        let even = |full: usize| {
            let min_even = full
                .div_ceil(AV1_MAX_REF_UPSCALE)
                .next_multiple_of(2)
                .max(2);
            (((full as f64 * scale) / 2.0).round() as usize * 2).clamp(min_even, full)
        };
        (even(full_w), even(full_h))
    };
    let legal = |base: usize, full: usize| {
        base >= 2
            && base.is_multiple_of(2)
            && base <= AV1_MAX_REF_DOWNSCALE * full
            && full <= AV1_MAX_REF_UPSCALE * base
    };
    if !legal(base_w, full_w) || !legal(base_h, full_h) {
        return Err(ConfigError::SpatialScalability(
            "base_scale produces dimensions outside AV1 §7.11.3.3 scaling bounds",
        ));
    }
    Ok((base_w, base_h))
}

/// Minimum `temporal_id` that `S1` pictures carry when `enhancement_interval > 1`:
/// if `S1` predicts from `S0` (`inter_layer`), any operating point that keeps
/// `S1` must also keep every `S0` picture at `k * enhancement_interval`.
#[must_use]
pub const fn decimated_enhancement_temporal_id(
    temporal_layers: u8,
    enhancement_interval: u32,
    inter_layer: bool,
) -> u8 {
    if !inter_layer || temporal_layers <= 1 {
        return 0;
    }
    match temporal_layers {
        2 => {
            if enhancement_interval.is_multiple_of(2) {
                0
            } else {
                1
            }
        }
        _ => {
            // 3-layer dyadic pattern `[T0, T2, T1, T2]`: multiples of 4 hit T0
            // only; even multiples hit `{T0, T1}`; odd intervals hit `T2`.
            if enhancement_interval.is_multiple_of(4) {
                0
            } else if enhancement_interval.is_multiple_of(2) {
                1
            } else {
                2
            }
        }
    }
}

/// Build all valid `(spatial, temporal)` operating points ordered highest
/// quality first (`AV1 §5.5.1`, `§6.4.1`).
#[must_use]
pub fn build_operating_points(
    base_size: (usize, usize),
    full_size: (usize, usize),
    frame_rate: FrameRate,
    temporal_layers: u8,
    enhancement_interval: u32,
    inter_layer: bool,
) -> Vec<OperatingPointSpec> {
    let mut points = Vec::with_capacity(usize::from(temporal_layers) * 2);
    let min_enh_t = if enhancement_interval == 1 {
        0
    } else {
        decimated_enhancement_temporal_id(temporal_layers, enhancement_interval, inter_layer)
    };
    let subset_rate = |max_t: u8| {
        let drop_levels = temporal_layers.saturating_sub(1).saturating_sub(max_t);
        FrameRate {
            num: frame_rate.num,
            den: frame_rate.den.saturating_mul(1u32 << drop_levels),
        }
    };
    // Full spatial (`S0 + S1`, spatial bits `0b11 << 8`), highest frame rate first.
    for max_t in (min_enh_t..temporal_layers).rev() {
        let t_mask = (1u16 << (max_t + 1)) - 1;
        points.push(OperatingPointSpec {
            idc: SPATIAL_LAYERS_0_AND_1_IDC | t_mask,
            max_spatial_id: 1,
            max_temporal_id: max_t,
            width: full_size.0,
            height: full_size.1,
            frame_rate: subset_rate(max_t),
        });
    }
    // Base spatial only (`S0`, spatial bit `0b01 << 8`), highest frame rate first.
    for max_t in (0..temporal_layers).rev() {
        let t_mask = (1u16 << (max_t + 1)) - 1;
        points.push(OperatingPointSpec {
            idc: SPATIAL_LAYER_0_IDC | t_mask,
            max_spatial_id: 0,
            max_temporal_id: max_t,
            width: base_size.0,
            height: base_size.1,
            frame_rate: subset_rate(max_t),
        });
    }
    points
}

/// Planned coding metadata for one spatial layer within a temporal unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpatialLayerPlan {
    /// Spatial layer (`0` = base, `1` = enhancement).
    pub spatial_id: u8,
    /// `temporal_id` carried in `obu_extension_header()` (`AV1 §5.3.3`).
    pub temporal_id: u8,
    /// Monotone index among coded layer pictures across the whole stream.
    pub picture_index: u64,
    /// Layer-local coded picture index (`0, 1, 2, ...` within this spatial layer).
    pub layer_frame_index: u64,
    /// Engine frame type (`Key` for `S0` keys and `S1` `IntraOnly`; `Inter` otherwise).
    pub frame_type: FrameType,
    /// True when `frame_type == Key` represents an AV1 `INTRA_ONLY_FRAME`
    /// (`frame_type = 2`, refreshing only `references.refresh`, `AV1 §5.9.2`).
    pub intra_only: bool,
    /// True when `spatial_id == 1` is an enhancement-only repair picture
    /// triggered by [`SpatialStructure::request_enhancement_repair`].
    pub enhancement_repair: bool,
    /// Reference slot links and refresh mask in the 8-slot DPB (`0..8`).
    pub references: FrameReferences,
    /// Earlier coded `picture_index` values this picture predicts from.
    pub referenced_pictures: ReferencedFrames,
}

/// Planned coding schedule for one multi-layer temporal unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TemporalUnitPlan {
    /// Capture-order index among coded temporal units.
    pub tu_index: u64,
    /// Whether this temporal unit starts a random-access GOP (`SequenceHeader` + `S0` key).
    pub key_unit: bool,
    /// Whether this temporal unit repairs `S1` without forcing an `S0` keyframe.
    pub enhancement_repair: bool,
    /// Base spatial layer (`spatial_id = 0`), always present in a coded TU.
    pub base: SpatialLayerPlan,
    /// Enhancement spatial layer (`spatial_id = 1`), present when scheduled and not dropped.
    pub enhancement: Option<SpatialLayerPlan>,
}

/// Recent non-reference picture or TU indices remembered for loss-repair filtering.
const NON_REFERENCE_MEMORY: usize = 256;

/// Stateful scheduler and slot tracker for two-layer spatial SVC, testable in
/// isolation without a codec backend.
#[derive(Debug, Clone)]
pub struct SpatialStructure {
    base: TemporalStructure,
    enhancement: TemporalStructure,
    temporal_layers: u8,
    enhancement_interval: u32,
    inter_layer: bool,
    s1_min_temporal_id: u8,
    tu_index: u64,
    last_key_tu: u64,
    next_picture_index: u64,
    base_coded_count: u64,
    enhancement_coded_count: u64,
    slot_picture: [Option<u64>; MAX_REFERENCE_SLOTS],
    repaired_from: u64,
    non_reference: VecDeque<u64>,
    s0_repaired_from_tu: u64,
    s1_repaired_from_tu: u64,
    s0_non_reference_tus: VecDeque<u64>,
    s1_non_reference_tus: VecDeque<u64>,
    enhancement_repair_pending: bool,
}

impl SpatialStructure {
    /// Create a two-layer spatial scheduler for `temporal_layers`,
    /// `enhancement_interval` (`1..=30`), `inter_layer`, and optional adaptive
    /// temporal rule on the base layer.
    #[must_use]
    pub fn new(
        temporal_layers: u8,
        enhancement_interval: u32,
        inter_layer: bool,
        adaptive_rule: Option<crate::structure::AdaptiveRule>,
    ) -> Self {
        let enh_temporal_layers = if enhancement_interval == 1 {
            temporal_layers
        } else {
            1
        };
        let base = match adaptive_rule {
            Some(rule) if enhancement_interval == 1 => {
                TemporalStructure::adaptive(temporal_layers, rule)
            }
            _ => TemporalStructure::new(temporal_layers),
        };
        let enhancement = match adaptive_rule {
            Some(rule) if enhancement_interval == 1 => {
                TemporalStructure::adaptive(enh_temporal_layers, rule)
            }
            _ => TemporalStructure::new(enh_temporal_layers),
        };
        Self {
            base,
            enhancement,
            temporal_layers,
            enhancement_interval: enhancement_interval.max(1),
            inter_layer,
            s1_min_temporal_id: decimated_enhancement_temporal_id(
                temporal_layers,
                enhancement_interval.max(1),
                inter_layer,
            ),
            tu_index: 0,
            last_key_tu: 0,
            next_picture_index: 0,
            base_coded_count: 0,
            enhancement_coded_count: 0,
            slot_picture: [None; MAX_REFERENCE_SLOTS],
            repaired_from: 0,
            non_reference: VecDeque::with_capacity(NON_REFERENCE_MEMORY),
            s0_repaired_from_tu: 0,
            s1_repaired_from_tu: 0,
            s0_non_reference_tus: VecDeque::with_capacity(NON_REFERENCE_MEMORY),
            s1_non_reference_tus: VecDeque::with_capacity(NON_REFERENCE_MEMORY),
            enhancement_repair_pending: false,
        }
    }

    /// Configured temporal layer count on the base layer (`1..=3`).
    #[must_use]
    pub const fn temporal_layers(&self) -> u8 {
        self.temporal_layers
    }

    /// Whether adaptive temporal gating reads repeat detection on the base analyzer.
    #[must_use]
    pub fn reads_repeats(&self) -> bool {
        self.base.reads_repeats()
    }

    /// Whether losing `picture_index` breaks a later temporal unit's references.
    #[must_use]
    pub fn needs_repair(&self, picture_index: u64) -> bool {
        picture_index >= self.repaired_from
            && picture_index < self.next_picture_index
            && !self.non_reference.contains(&picture_index)
    }

    /// Whether losing the base picture (`spatial_id = 0`) of `tu_index` breaks
    /// future base references and therefore requires a full key temporal unit.
    #[must_use]
    pub fn needs_base_repair(&self, tu_index: u64) -> bool {
        tu_index >= self.s0_repaired_from_tu
            && tu_index < self.tu_index
            && !self.s0_non_reference_tus.contains(&tu_index)
    }

    /// Whether losing the enhancement picture (`spatial_id = 1`) of `tu_index`
    /// breaks future enhancement references and therefore requires an
    /// enhancement repair unit.
    #[must_use]
    pub fn needs_enhancement_repair(&self, tu_index: u64) -> bool {
        !self.enhancement_repair_pending
            && tu_index >= self.s1_repaired_from_tu
            && tu_index < self.tu_index
            && !self.s1_non_reference_tus.contains(&tu_index)
    }

    /// Schedule an enhancement-only repair on the next coded temporal unit:
    /// `S0` codes normally as an inter frame while `S1` codes without
    /// referencing earlier `S1` pictures (predicting only from the same
    /// temporal unit's upscaled `S0` when `inter_layer` is active, or
    /// `INTRA_ONLY_FRAME` otherwise) and refreshes [`ENHANCEMENT_TEMPORAL_SLOTS`].
    pub fn request_enhancement_repair(&mut self) {
        self.enhancement_repair_pending = true;
    }

    /// Whether an enhancement-only repair is pending for the next temporal unit.
    #[must_use]
    pub const fn enhancement_repair_pending(&self) -> bool {
        self.enhancement_repair_pending
    }

    /// Next temporal unit's index.
    #[must_use]
    pub const fn next_tu_index(&self) -> u64 {
        self.tu_index
    }

    /// Coded-frame count of `spatial_id` (`0` or `1`) so far.
    #[must_use]
    pub const fn layer_coded_count(&self, spatial_id: u8) -> u64 {
        if spatial_id == 0 {
            self.base_coded_count
        } else {
            self.enhancement_coded_count
        }
    }

    /// Whether `S1` is scheduled in the next temporal unit if coded (`key_unit`
    /// and a pending enhancement repair always schedule `S1`).
    #[must_use]
    pub const fn enhancement_due(&self, key_unit: bool) -> bool {
        if key_unit || self.tu_index == 0 || self.enhancement_repair_pending {
            return true;
        }
        (self.tu_index - self.last_key_tu).is_multiple_of(self.enhancement_interval as u64)
    }

    /// Preview the base layer's references for the next temporal unit (for
    /// pre-analysis / scene-cut detection before committing the TU).
    #[must_use]
    pub fn peek_base(&self, key_unit: bool) -> FrameReferences {
        let key = key_unit || self.tu_index == 0;
        if !key && self.enhancement_repair_pending && self.temporal_layers > 1 {
            let mut refs = self.base.peek(self.base_coded_count, true);
            refs.refresh = BASE_TEMPORAL_SLOTS;
            return refs;
        }
        self.base.peek(self.base_coded_count, key)
    }

    /// Preview the enhancement layer's temporal references (with slots shifted
    /// into [`ENHANCEMENT_TEMPORAL_SLOTS`]) when `S1` is coded as an inter frame.
    #[must_use]
    pub fn peek_enhancement_temporal(&self) -> FrameReferences {
        shift_references(
            self.enhancement.peek(self.enhancement_coded_count, false),
            ENHANCEMENT_SLOT_OFFSET,
        )
    }

    /// Whether `S1` (if due on this non-key TU) may be dropped by rate control
    /// without breaking later `S1` references.
    #[must_use]
    pub fn enhancement_is_droppable(&self, key_unit: bool) -> bool {
        !key_unit
            && !self.enhancement_repair_pending
            && self.tu_index > 0
            && self.enhancement.next_is_droppable()
    }

    /// Protected frames after `S1` in `S1`'s temporal structure.
    #[must_use]
    pub fn enhancement_protected_after_next(&self) -> u32 {
        self.enhancement.protected_after_next()
    }

    /// Whether the entire temporal unit (`S0`, after `S1` is absent or dropped)
    /// may be dropped by rate control.
    #[must_use]
    pub fn base_is_droppable(&self, key_unit: bool) -> bool {
        !key_unit
            && !self.enhancement_repair_pending
            && self.tu_index > 0
            && self.base.next_is_droppable()
    }

    /// Protected frames after `S0` in `S0`'s temporal structure.
    #[must_use]
    pub fn base_protected_after_next(&self) -> u32 {
        self.base.protected_after_next()
    }

    /// Feed motion observation into adaptive temporal gating when enabled.
    pub fn observe_motion(&mut self, motion: crate::structure::MotionSignal) {
        self.base.observe(motion);
        self.enhancement.observe(motion);
    }

    /// Drop the entire temporal unit (only valid when `!key_unit`, `S1` is not
    /// coded, and [`Self::base_is_droppable`]): returns the dropped `temporal_id`.
    pub fn drop_temporal_unit(&mut self) -> u8 {
        let dropped_tu = self.tu_index;
        push_bounded(&mut self.s0_non_reference_tus, dropped_tu);
        push_bounded(&mut self.s1_non_reference_tus, dropped_tu);
        if self.enhancement_due(false) && self.enhancement_interval == 1 {
            let _ = self.enhancement.drop_next();
        }
        let layer = self.base.drop_next().unwrap_or(0);
        self.tu_index += 1;
        layer
    }

    /// Advance the schedule by one coded temporal unit and return its layer plans.
    ///
    /// If `drop_enhancement` is true on a non-key TU where `S1` was due, `S1`
    /// is omitted (dropping `S1` before ever dropping `S0`, §2.3) while `S0`
    /// still codes normally.
    pub fn next_temporal_unit(
        &mut self,
        key_unit: bool,
        drop_enhancement: bool,
    ) -> TemporalUnitPlan {
        let key = key_unit || self.tu_index == 0;
        let enh_repair = !key && std::mem::take(&mut self.enhancement_repair_pending);
        if key {
            self.enhancement_repair_pending = false;
            self.last_key_tu = self.tu_index;
        }
        let s1_due = enh_repair || self.enhancement_due(key);
        let can_drop_s1 =
            drop_enhancement && !key && !enh_repair && self.enhancement.next_is_droppable();
        let code_s1 = s1_due && !can_drop_s1;
        if s1_due && !code_s1 && self.enhancement_interval == 1 {
            // Keep S1's dyadic mini-GOP aligned with S0 when a top-layer S1
            // picture is dropped; flat S1 chains (`L2T1` or `interval > 1`)
            // simply reuse the previous enhancement slot on the next S1 TU.
            let _ = self.enhancement.drop_next();
        }

        let (base, base_slot_for_s1) = self.advance_base_layer(key, enh_repair, code_s1);
        let enhancement = code_s1.then(|| {
            self.advance_enhancement_layer(key, enh_repair, base.temporal_id, base_slot_for_s1)
        });
        let current_tu = self.tu_index;
        self.record_repair_tracking(current_tu, key, enh_repair, &base, enhancement.as_ref());
        self.tu_index += 1;
        TemporalUnitPlan {
            tu_index: current_tu,
            key_unit: key,
            enhancement_repair: enh_repair,
            base,
            enhancement,
        }
    }

    fn advance_base_layer(
        &mut self,
        key: bool,
        enh_repair: bool,
        code_s1: bool,
    ) -> (SpatialLayerPlan, usize) {
        let base_layer_index = self.base_coded_count;
        self.base_coded_count += 1;
        let restart_base = key || (enh_repair && self.temporal_layers > 1);
        let mut base_refs = self.base.next(base_layer_index, restart_base);
        if key {
            base_refs.refresh = SlotMask::ALL;
        } else if enh_repair && self.temporal_layers > 1 {
            base_refs.refresh = BASE_TEMPORAL_SLOTS;
        } else if code_s1 && self.inter_layer && base_refs.refresh.is_empty() {
            // Disposable S0 frame needed as S1's inter-layer reference in this TU:
            // place it in the dedicated scratch slot so slots 0..=1 stay untouched.
            base_refs.refresh = INTER_LAYER_SCRATCH_MASK;
        }
        let base_picture_index = self.next_picture_index;
        self.next_picture_index += 1;
        let base_referenced = if key {
            ReferencedFrames::NONE
        } else {
            ReferencedFrames::from_pair(self.slot_picture[base_refs.reference.slot], None)
        };
        for (slot, held) in self.slot_picture.iter_mut().enumerate() {
            if key || base_refs.refresh.contains(slot) {
                *held = Some(base_picture_index);
            }
        }
        let base_slot_for_s1 = if key {
            BASE_SLOT_OFFSET
        } else {
            first_slot(base_refs.refresh).unwrap_or(BASE_SLOT_OFFSET)
        };
        let plan = SpatialLayerPlan {
            spatial_id: 0,
            temporal_id: base_refs.position.layer,
            picture_index: base_picture_index,
            layer_frame_index: base_layer_index,
            frame_type: if key {
                FrameType::Key
            } else {
                FrameType::Inter
            },
            intra_only: false,
            enhancement_repair: false,
            references: base_refs,
            referenced_pictures: base_referenced,
        };
        (plan, base_slot_for_s1)
    }

    fn advance_enhancement_layer(
        &mut self,
        key: bool,
        enh_repair: bool,
        base_temporal_id: u8,
        base_slot_for_s1: usize,
    ) -> SpatialLayerPlan {
        let s1_reset = key || enh_repair;
        let enh_layer_index = self.enhancement_coded_count;
        self.enhancement_coded_count += 1;
        let raw_enh = self.enhancement.next(enh_layer_index, s1_reset);
        let shifted_refresh = if s1_reset {
            ENHANCEMENT_TEMPORAL_SLOTS
        } else {
            shift_mask(raw_enh.refresh, ENHANCEMENT_SLOT_OFFSET)
        };
        let enh_temporal_id = if self.enhancement_interval == 1 {
            raw_enh.position.layer
        } else {
            self.s1_min_temporal_id.max(if self.inter_layer {
                base_temporal_id
            } else {
                0
            })
        };
        let position = LayerPosition {
            layer: enh_temporal_id,
            ..raw_enh.position
        };
        let (frame_type, intra_only, references, referenced_pictures) =
            if s1_reset && self.inter_layer {
                let refs = FrameReferences {
                    position,
                    reference: ReferenceLink {
                        slot: base_slot_for_s1,
                        distance: 1,
                    },
                    refresh: ENHANCEMENT_TEMPORAL_SLOTS,
                    secondary: None,
                };
                let dep = ReferencedFrames::from_pair(self.slot_picture[base_slot_for_s1], None);
                (FrameType::Inter, false, refs, dep)
            } else if s1_reset {
                let refs = FrameReferences {
                    position,
                    reference: ReferenceLink {
                        slot: ENHANCEMENT_SLOT_OFFSET,
                        distance: 1,
                    },
                    refresh: ENHANCEMENT_TEMPORAL_SLOTS,
                    secondary: None,
                };
                (FrameType::Key, true, refs, ReferencedFrames::NONE)
            } else {
                let primary_slot = raw_enh.reference.slot + ENHANCEMENT_SLOT_OFFSET;
                let primary_distance = raw_enh
                    .reference
                    .distance
                    .saturating_mul(self.enhancement_interval);
                let secondary = self.inter_layer.then_some(ReferenceLink {
                    slot: base_slot_for_s1,
                    distance: 0,
                });
                let refs = FrameReferences {
                    position,
                    reference: ReferenceLink {
                        slot: primary_slot,
                        distance: primary_distance,
                    },
                    refresh: shifted_refresh,
                    secondary,
                };
                let dep = ReferencedFrames::from_pair(
                    self.slot_picture[primary_slot],
                    secondary.and_then(|s| self.slot_picture[s.slot]),
                );
                (FrameType::Inter, false, refs, dep)
            };
        let enh_picture_index = self.next_picture_index;
        self.next_picture_index += 1;
        for (slot, held) in self.slot_picture.iter_mut().enumerate() {
            if references.refresh.contains(slot) {
                *held = Some(enh_picture_index);
            }
        }
        SpatialLayerPlan {
            spatial_id: 1,
            temporal_id: enh_temporal_id,
            picture_index: enh_picture_index,
            layer_frame_index: enh_layer_index,
            frame_type,
            intra_only,
            enhancement_repair: enh_repair,
            references,
            referenced_pictures,
        }
    }

    fn record_repair_tracking(
        &mut self,
        current_tu: u64,
        key: bool,
        enh_repair: bool,
        base: &SpatialLayerPlan,
        enhancement: Option<&SpatialLayerPlan>,
    ) {
        if key {
            self.repaired_from = base.picture_index;
            self.s0_repaired_from_tu = current_tu;
            self.s1_repaired_from_tu = current_tu;
        } else if enh_repair {
            self.s1_repaired_from_tu = current_tu;
        }
        let enh_ref = enhancement
            .is_some_and(|e| (e.references.refresh.0 & ENHANCEMENT_TEMPORAL_SLOTS.0) != 0);
        let base_ref = key || (base.references.refresh.0 & BASE_TEMPORAL_SLOTS.0) != 0;
        if !base_ref {
            push_bounded(&mut self.s0_non_reference_tus, current_tu);
        }
        if !enh_ref {
            push_bounded(&mut self.s1_non_reference_tus, current_tu);
        }
        let base_pic_ref = base_ref || (self.inter_layer && enh_ref);
        for (idx, is_ref) in [
            (Some(base.picture_index), base_pic_ref),
            (enhancement.map(|e| e.picture_index), enh_ref),
        ] {
            if let (Some(idx), false) = (idx, is_ref) {
                push_bounded(&mut self.non_reference, idx);
            }
        }
    }
}

fn push_bounded(queue: &mut VecDeque<u64>, value: u64) {
    if queue.len() == NON_REFERENCE_MEMORY {
        queue.pop_front();
    }
    queue.push_back(value);
}

// Start-up settings of the enhancement controller ([`split_rate_control`]),
// tuned by Gemini so `TU 0` and `TU 1` bootstrap at a balanced step ratio
// (an unscaled start left `TU 0` `S1` above qindex 240); not measured one by
// one.

/// Bits per pixel a controller starts from when the stream sets none.
const DEFAULT_INITIAL_BITS_PER_PIXEL: f64 = 0.03;
/// Every-unit inter-layer `S1`: its key boost is this share of the stream's...
const ENHANCEMENT_KEY_BOOST_SCALE: f64 = 0.5;
/// ...its initial key complexity this share...
const ENHANCEMENT_KEY_COMPLEXITY_SCALE: f64 = 0.35;
/// ...and its initial bits per pixel this share.
const ENHANCEMENT_BPP_SCALE: f64 = 0.60;
/// A decimated `S1` (every `N`-th unit) starts at `N` to this power times
/// the base bits per pixel: its reference is `N` units old.
const DECIMATED_BPP_EXPONENT: f64 = 0.85;

/// Per-layer CBR controller configuration produced by [`split_rate_control`].
#[derive(Debug, Clone, Copy)]
pub struct LayerRateBudget {
    /// Layer CBR rate-control settings.
    pub config: RateControlConfig,
    /// Layer nominal frame rate (`frame_rate / N` for decimated enhancement).
    pub frame_rate: FrameRate,
    /// Layer intra period in layer frames.
    pub intra_period: u32,
}

/// Split a stream CBR `RateControlConfig` across the base (`spatial_id = 0`)
/// and enhancement (`spatial_id = 1`) controllers.
///
/// When `enhancement_interval > 1` (e.g. `6` for `480p30 + 720p5`), the
/// enhancement controller's nominal frame rate is `frame_rate / N` (`5 fps`)
/// and its intra period is `ceil(intra_period / N)`, so its per-picture budget
/// is `enh_bps / 5` rather than `enh_bps / 30` (§2.6).
///
/// # Errors
///
/// Returns [`RateControlError`] if `total.target_bps < 2` or `buffer_ms == 0`.
pub fn split_rate_control(
    total: RateControlConfig,
    base_rate_share: f32,
    frame_rate: FrameRate,
    intra_period: u32,
    enhancement_interval: u32,
    inter_layer: bool,
) -> Result<(LayerRateBudget, LayerRateBudget), RateControlError> {
    if total.target_bps < 2 {
        return Err(RateControlError(
            "spatial CBR target_bps must be at least 2 bps",
        ));
    }
    if total.buffer_ms == 0 {
        return Err(RateControlError("buffer_ms must be non-zero"));
    }
    let share = f64::from(base_rate_share).clamp(MIN_BASE_RATE_SHARE, MAX_BASE_RATE_SHARE);
    let base_bps =
        ((total.target_bps as f64 * share).round() as u64).clamp(1, total.target_bps - 1);
    let enh_bps = total.target_bps - base_bps;

    let split_peak = |layer_bps: u64| {
        total.peak_bps.map(|peak| {
            let ratio = layer_bps as f64 / total.target_bps as f64;
            ((peak as f64 * ratio).round() as u64).max(layer_bps)
        })
    };

    let mut base_cfg = total;
    base_cfg.target_bps = base_bps;
    base_cfg.peak_bps = split_peak(base_bps);

    let interval = enhancement_interval.max(1);
    let mut enh_cfg = total;
    enh_cfg.target_bps = enh_bps;
    // The same proportional peak as the base: a decimated S1 controller runs
    // at `frame_rate / N`, so its peak bucket already drains `N` TUs of peak
    // rate per S1 picture and absorbs the periodic burst without borrowing
    // the base layer's share of the stream peak.
    enh_cfg.peak_bps = split_peak(enh_bps);
    if inter_layer {
        let base_bpp = total
            .initial_bits_per_pixel
            .unwrap_or(DEFAULT_INITIAL_BITS_PER_PIXEL);
        if interval == 1 {
            // An every-TU inter-layer enhancement picture (`L2T1`/`L2T2`/`L2T3`)
            // predicts from the upscaled same-instant S0 picture on key TUs and
            // reuses that 720p high-frequency detail across the GOP via S1's
            // temporal reference slots; scale keyframe_boost, initial_key_complexity
            // and initial_bits_per_pixel together so TU 0 and TU 1 bootstrap at
            // a balanced step ratio rather than starving TU 0 (`qindex > 240`).
            enh_cfg.keyframe_boost = (total.keyframe_boost * ENHANCEMENT_KEY_BOOST_SCALE).max(1.0);
            enh_cfg.initial_key_complexity =
                (total.initial_key_complexity * ENHANCEMENT_KEY_COMPLEXITY_SCALE).max(1.0);
            enh_cfg.initial_bits_per_pixel = Some(base_bpp * ENHANCEMENT_BPP_SCALE);
        } else {
            // A decimated enhancement layer (`480p30 + 720p5`, `interval = N > 1`)
            // runs at `frame_rate / N`, so its uniform per-picture budget already
            // spans `N` temporal units (`keyframe_boost = 1.0`), while its temporal
            // inter reference is `N` units old (`bpp` scales with `N^0.85`).
            let n = f64::from(interval);
            enh_cfg.keyframe_boost = 1.0;
            enh_cfg.initial_key_complexity = 1.0;
            enh_cfg.initial_bits_per_pixel = Some(base_bpp * n.powf(DECIMATED_BPP_EXPONENT));
        }
    }
    let enh_rate = FrameRate {
        num: frame_rate.num,
        den: frame_rate.den.saturating_mul(interval),
    };
    let enh_intra_period = intra_period.div_ceil(interval).max(1);

    Ok((
        LayerRateBudget {
            config: base_cfg,
            frame_rate,
            intra_period,
        },
        LayerRateBudget {
            config: enh_cfg,
            frame_rate: enh_rate,
            intra_period: enh_intra_period,
        },
    ))
}

/// Minimum adaptive `S0` share of the total stream bitrate on static inter
/// temporal units when `spatial.base_rate_share` acts as a cap (§2.1).
const MIN_ADAPTIVE_BASE_SHARE: f64 = 0.15;

/// Nominal base-layer bits/pixel/frame threshold below which the adaptive `S0`
/// share floor is raised to guard base-only (`op 1`) quality at low rungs.
const LOW_RATE_GUARD_BPP: f64 = 0.015;

/// Initial EMA estimate of `S1`'s inter-layer reference area fraction before
/// the first dual-reference `S1` frame is observed.
const INITIAL_INTER_LAYER_HIT_RATE: f64 = 0.05;

/// EMA smoothing weight for `S1`'s inter-layer reference area hit rate.
const INTER_LAYER_HIT_EMA: f64 = 0.35;

// The adaptive base share ([`CombinedCbrBuffer::plan_s0_inter_constraints`]).
// Tuned together by Gemini on a 10-clip stratified pool draw (3 rates, 150
// frames): with the rest of the split, L2T1 vs single-layer full went from
// +22.9% to +19.0% BD-rate (PSNR-YUV, `docs/handoff/spatial-svc.md` §4).
// The individual constants were not measured one by one.

/// A temporal unit is a static scene from this static fraction on.
const STATIC_SCENE_FRACTION: f32 = 0.50;
/// `S1`'s inter-layer hit rate at which its reliance on `S0` starts...
const RELIANCE_HIT_RATE_START: f64 = 0.06;
/// ...and the span over which it grows to full reliance.
const RELIANCE_HIT_RATE_SPAN: f64 = 0.10;
/// Weight of the active (non-static) area in a static scene's base share.
const STATIC_ACTIVITY_WEIGHT: f64 = 1.4;
/// Weight of the active area in a moving scene's base share...
const MOVING_ACTIVITY_WEIGHT: f64 = 0.35;
/// ...and of `S1`'s reliance on `S0`.
const MOVING_RELIANCE_WEIGHT: f64 = 0.85;
/// Below [`LOW_RATE_GUARD_BPP`], the share floor rises by up to this...
const LOW_RATE_SHARE_RAISE: f64 = 0.08;
/// ...the active area's weight by up to this on static scenes...
const STATIC_LOW_RATE_ACTIVITY: f64 = 0.25;
/// ...and on moving ones by up to this.
const MOVING_LOW_RATE_ACTIVITY: f64 = 0.20;
/// The base budget never drops below this share of its nominal budget.
const MIN_BASE_BUDGET_SCALE: f64 = 0.1;
/// `S0`'s quantizer is floored near `S1`'s only while `S1`'s reliance on
/// it stays below this.
const RELIANCE_FLOOR_LIMIT: f64 = 0.50;
/// Most qindex units `S0` may code finer than `S1` on a static scene...
const STATIC_MAX_LEAD: f64 = 16.0;
/// ...and on a moving scene.
const MOVING_BASE_LEAD: f64 = 14.0;
/// Further lead at full reliance on `S0`...
const RELIANCE_LEAD: f64 = 12.0;
/// ...and at the deepest low-rate guard.
const LOW_RATE_LEAD: f64 = 6.0;

/// Combined temporal-unit CBR bucket (`S0 + S1` together) drained at the total
/// target bitrate, enforcing stream-level buffer compliance, tracking peak
/// temporal-unit size (§2.3, §2.6), and modeling the static-aware `S0 -> S1`
/// rate split where `spatial.base_rate_share` is a cap for `S0` (`docs/handoff/spatial-svc.md`).
#[derive(Debug, Clone)]
pub struct CombinedCbrBuffer {
    target_bps: u64,
    capacity_bits: f64,
    occupancy_bits: f64,
    nominal_dt: f64,
    base_share_cap: f64,
    inter_layer_hit_rate: f64,
    elapsed: f64,
    total_bits: u64,
    tu_count: u64,
    buffer_overflows: u64,
    peak_tu_bits: u64,
}

impl CombinedCbrBuffer {
    /// Create a combined CBR bucket for `config` at `frame_rate`.
    #[must_use]
    pub fn new(config: RateControlConfig, frame_rate: FrameRate) -> Self {
        Self::with_base_share_cap(config, frame_rate, DEFAULT_BASE_RATE_SHARE)
    }

    /// Create a combined CBR bucket with explicit `base_rate_share` cap.
    #[must_use]
    pub fn with_base_share_cap(
        config: RateControlConfig,
        frame_rate: FrameRate,
        base_rate_share: f32,
    ) -> Self {
        let capacity_bits =
            (config.target_bps as f64 * f64::from(config.buffer_ms) / 1000.0).max(1.0);
        let nominal_dt = f64::from(frame_rate.den.max(1)) / f64::from(frame_rate.num.max(1));
        let base_share_cap =
            f64::from(base_rate_share).clamp(MIN_BASE_RATE_SHARE, MAX_BASE_RATE_SHARE);
        Self {
            target_bps: config.target_bps,
            capacity_bits,
            occupancy_bits: 0.0,
            nominal_dt,
            base_share_cap,
            inter_layer_hit_rate: INITIAL_INTER_LAYER_HIT_RATE,
            elapsed: 0.0,
            total_bits: 0,
            tu_count: 0,
            buffer_overflows: 0,
            peak_tu_bits: 0,
        }
    }

    /// Reconfigure target bitrate and buffer duration mid-stream.
    pub fn reconfigure(&mut self, config: RateControlConfig) {
        self.target_bps = config.target_bps;
        self.capacity_bits =
            (config.target_bps as f64 * f64::from(config.buffer_ms) / 1000.0).max(1.0);
        if self.occupancy_bits > self.capacity_bits {
            self.buffer_overflows += 1;
            self.occupancy_bits = self.capacity_bits;
        }
    }

    /// Update the smoothed fraction of `S1` dual-reference leaf area predicted
    /// from the upscaled `S0` inter-layer reference.
    pub fn observe_inter_layer_hit_rate(&mut self, inter_layer_area: u64, total_area: u64) {
        if total_area == 0 {
            return;
        }
        let hit = (inter_layer_area as f64 / total_area as f64).clamp(0.0, 1.0);
        self.inter_layer_hit_rate += INTER_LAYER_HIT_EMA * (hit - self.inter_layer_hit_rate);
    }

    /// Adaptive `S0` inter-frame share (`[min_share, base_share_cap]`), budget
    /// scale factor (`effective_share / base_share_cap`), and optional finest
    /// quantizer floor for `S0` on static scenes:
    ///
    /// - `spatial.base_rate_share` is a cap for `S0` on inter TUs (`enhancement_interval == 1`).
    /// - On static/camera scenes (`static_fraction` near `1.0`), `S0` already
    ///   holds its stationary background from the key TU, so its effective share
    ///   drops toward `MIN_ADAPTIVE_BASE_SHARE` (`0.15`) and its quantizer is
    ///   floored near `S1`'s inter level (`s1_inter_level`) rather than spending
    ///   `35%` of total bits refining `25%` of the pixels (`360p`) 40+ qindex
    ///   units finer than `720p` `S1`.
    /// - At low bitrates (`base_bpp < LOW_RATE_GUARD_BPP`), the share floor and
    ///   quantizer lead are raised to guard base-only (`op 1`) quality.
    #[must_use]
    pub fn plan_s0_inter_constraints(
        &self,
        static_fraction: f32,
        base_pixels: usize,
        s1_inter_level: Option<u32>,
    ) -> (f64, f64, Option<u32>) {
        let cap = self.base_share_cap;
        let min_floor = MIN_ADAPTIVE_BASE_SHARE.min(cap);
        let active_fraction = (1.0 - f64::from(static_fraction)).clamp(0.0, 1.0);
        let nominal_base_bits_per_tu = self.target_bps as f64 * cap * self.nominal_dt;
        let base_bpp = nominal_base_bits_per_tu / (base_pixels.max(1) as f64);
        let low_rate_guard =
            (LOW_RATE_GUARD_BPP / base_bpp.max(f64::MIN_POSITIVE) - 1.0).clamp(0.0, 1.0);
        let min_share = (min_floor + LOW_RATE_SHARE_RAISE * low_rate_guard).min(cap);
        let static_scene = static_fraction >= STATIC_SCENE_FRACTION;

        // On stationary scenes, scale S0 down toward `min_share` while S1
        // predicts mostly from its own temporal reference. On moving or
        // panning scenes, pure camera translation gives non-zero vectors
        // even when S1 still predicts 95%+ temporally, so S0 keeps more of
        // its share and follows S1's reliance on it.
        let il_reliance = ((self.inter_layer_hit_rate - RELIANCE_HIT_RATE_START)
            / RELIANCE_HIT_RATE_SPAN)
            .clamp(0.0, 1.0);
        let activity_weight = if static_scene {
            active_fraction * STATIC_ACTIVITY_WEIGHT
                + il_reliance
                + STATIC_LOW_RATE_ACTIVITY * low_rate_guard * active_fraction
        } else {
            active_fraction * MOVING_ACTIVITY_WEIGHT
                + il_reliance * MOVING_RELIANCE_WEIGHT
                + MOVING_LOW_RATE_ACTIVITY * low_rate_guard * active_fraction
        }
        .clamp(0.0, 1.0);
        let effective_share =
            (min_share + (cap - min_share) * activity_weight).clamp(min_share, cap);
        let budget_scale = (effective_share / cap).clamp(MIN_BASE_BUDGET_SCALE, 1.0);

        // How much finer than S1 S0 may code while S1 does not rely on it.
        let lead = if il_reliance >= RELIANCE_FLOOR_LIMIT {
            None
        } else if static_scene {
            // A fully static scene needs no S0 finer than S1; at the static
            // threshold S0 may lead by STATIC_MAX_LEAD.
            let motion = ((1.0 - f64::from(static_fraction))
                / (1.0 - f64::from(STATIC_SCENE_FRACTION)))
            .clamp(0.0, 1.0);
            Some(STATIC_MAX_LEAD * motion)
        } else {
            Some(MOVING_BASE_LEAD)
        };
        let min_q = lead.zip(s1_inter_level).map(|(lead, q_s1)| {
            let lead = lead + RELIANCE_LEAD * il_reliance + LOW_RATE_LEAD * low_rate_guard;
            q_s1.saturating_sub(lead.round() as u32)
        });
        (effective_share, budget_scale, min_q)
    }

    /// One layer frame's share of the temporal unit: the single place the
    /// combined buffer's rate split is decided.
    ///
    /// - `S1` may fill what `S0` left of the unit's room
    ///   ([`Self::remaining_tu_room`]); an inter `S1` also gets the bits `S0`
    ///   left unspent ([`Self::reallocate_unspent_s0_bits`]).
    /// - An inter-layer `S1` key or repair picture predicts from the upscaled
    ///   same-instant `S0`: its quantizer is anchored to `S0`'s
    ///   ([`enhancement_key_anchor`]).
    /// - An inter `S0` of an every-unit inter-layer stream gets the adaptive
    ///   base share ([`Self::plan_s0_inter_constraints`]).
    #[must_use]
    pub(crate) fn plan_share(&self, request: &ShareRequest) -> LayerShare {
        let mut share = LayerShare::WHOLE;
        if request.spatial_id == 1 {
            share.room_bits =
                self.remaining_tu_room(request.interval, request.ceiling, request.base_bits);
            if !request.key && request.reallocated_bits > 0.0 {
                share.reallocated_bits = request.reallocated_bits;
            } else if request.key && request.inter_layer {
                let (anchor, clear_key_loan) = enhancement_key_anchor(request);
                share.key_anchor = Some(anchor);
                share.clear_key_loan = clear_key_loan;
            }
        } else if !request.key && request.inter_layer && request.enhancement_interval == 1 {
            let enhancement_level = request.enhancement_inter_level.unwrap_or(
                request
                    .base_quantizer
                    .saturating_add(ASSUMED_ENHANCEMENT_QUANTIZER_LEAD),
            );
            let (_, budget_scale, min_q) = self.plan_s0_inter_constraints(
                request.static_fraction,
                request.base_pixels,
                Some(enhancement_level),
            );
            share.budget_scale = budget_scale;
            share.min_inter_quantizer = min_q;
        }
        share
    }

    /// Unspent `S0` inter bits to forfeit from `S0` and credit to `S1` on the
    /// same temporal unit when `S0` undershoots `s0_nominal_budget`, preserving
    /// `s0_drain + s1_drain == total_bps * dt`.
    #[must_use]
    pub fn reallocate_unspent_s0_bits(&self, s0_nominal_budget: f64, s0_actual_bits: u64) -> f64 {
        if s0_nominal_budget <= 0.0 {
            return 0.0;
        }
        let min_share = MIN_ADAPTIVE_BASE_SHARE.min(self.base_share_cap);
        let max_reallocate = ((1.0 - min_share / self.base_share_cap) * s0_nominal_budget).max(0.0);
        (s0_nominal_budget - s0_actual_bits as f64).clamp(0.0, max_reallocate)
    }

    /// Remaining bits available in the current temporal unit before the
    /// combined buffer exceeds `ceiling * capacity_bits` after draining
    /// `target_bps * dt` and accounting for `already_spent_tu_bits`.
    #[must_use]
    pub fn remaining_tu_room(
        &self,
        interval: Option<f64>,
        ceiling: f64,
        already_spent_tu_bits: u64,
    ) -> f64 {
        let eff_ceiling = if ceiling > 0.0 { ceiling } else { 1.0 };
        let room_tu = eff_ceiling * self.capacity_bits - self.drained_occupancy(interval);
        (room_tu - already_spent_tu_bits as f64).max(1.0)
    }

    /// Whether adding `tu_bits` on a TU of duration `interval` seconds would
    /// exceed `ceiling * capacity_bits` after draining `target_bps * dt`.
    #[must_use]
    pub fn would_exceed_ceiling(&self, tu_bits: u64, interval: Option<f64>, ceiling: f64) -> bool {
        if ceiling <= 0.0 {
            return false;
        }
        self.drained_occupancy(interval) + tu_bits as f64 > ceiling * self.capacity_bits
    }

    /// Whether `tu_bits` (a prediction, so fractional) on a TU of duration
    /// `interval` would overflow the strict-CBR buffer.
    #[must_use]
    pub fn would_overflow(&self, tu_bits: f64, interval: Option<f64>) -> bool {
        self.drained_occupancy(interval) + tu_bits > self.capacity_bits
    }

    /// Occupancy after a TU of duration `interval` drains at the target rate.
    fn drained_occupancy(&self, interval: Option<f64>) -> f64 {
        let dt = interval.unwrap_or(self.nominal_dt).max(0.0);
        (self.occupancy_bits - self.target_bps as f64 * dt).max(0.0)
    }

    /// Record a coded, dropped (`0` bits), or held (`0` bits) temporal unit.
    pub fn observe_tu(&mut self, tu_bits: u64, interval: Option<f64>, coded: bool) {
        let dt = interval.unwrap_or(self.nominal_dt).max(0.0);
        self.elapsed += dt;
        if coded {
            self.tu_count += 1;
            self.total_bits += tu_bits;
            self.peak_tu_bits = self.peak_tu_bits.max(tu_bits);
        }
        let next = (self.occupancy_bits + tu_bits as f64 - self.target_bps as f64 * dt).max(0.0);
        if next > self.capacity_bits {
            self.buffer_overflows += 1;
            self.occupancy_bits = self.capacity_bits;
        } else {
            self.occupancy_bits = next;
        }
    }

    /// Total target bitrate in bits/second.
    #[must_use]
    pub const fn target_bps(&self) -> u64 {
        self.target_bps
    }

    /// Fraction of the modeled receiver buffer currently occupied (`[0.0, 1.0]`).
    #[must_use]
    pub fn buffer_fullness(&self) -> f64 {
        (self.occupancy_bits / self.capacity_bits).clamp(0.0, 1.0)
    }

    /// Mean achieved bitrate across elapsed stream time.
    #[must_use]
    pub fn actual_bps(&self) -> f64 {
        if self.elapsed > 0.0 {
            self.total_bits as f64 / self.elapsed
        } else {
            0.0
        }
    }

    /// Total bits emitted across all temporal units.
    #[must_use]
    pub const fn total_bits(&self) -> u64 {
        self.total_bits
    }

    /// Number of coded temporal units observed.
    #[must_use]
    pub const fn coded_tus(&self) -> u64 {
        self.tu_count
    }

    /// Number of temporal units that overflowed `capacity_bits`.
    #[must_use]
    pub const fn buffer_overflows(&self) -> u64 {
        self.buffer_overflows
    }

    /// Largest single temporal unit (`S0 + S1`) in bits observed so far.
    #[must_use]
    pub const fn peak_tu_bits(&self) -> u64 {
        self.peak_tu_bits
    }
}

/// What [`CombinedCbrBuffer::plan_share`] plans one layer frame's share from.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ShareRequest {
    /// The layer: `0` (`S0`) or `1` (`S1`).
    pub spatial_id: u8,
    /// Planned as a key picture (an `S0` key, or an `S1` key or repair
    /// picture).
    pub key: bool,
    /// The frame's index within its layer.
    pub layer_index: u64,
    /// `spatial.inter_layer`.
    pub inter_layer: bool,
    /// `spatial.enhancement_interval`.
    pub enhancement_interval: u32,
    /// This temporal unit's duration (`None`: the nominal one).
    pub interval: Option<f64>,
    /// Share of the combined buffer the unit may fill
    /// (`rate.recode_overflow`, or its inter-frame variant).
    pub ceiling: f64,
    /// Bits `S0` coded in this unit (planning `S1`; 0 for `S0`).
    pub base_bits: u64,
    /// `S0`'s quantizer: of this unit when planning `S1`, of the previous
    /// unit when planning `S0`.
    pub base_quantizer: u32,
    /// `S0` bits reallocated to this unit's `S1`.
    pub reallocated_bits: f64,
    /// Static fraction of the picture being planned.
    pub static_fraction: f32,
    /// Luma samples of an `S0` picture.
    pub base_pixels: usize,
    /// `S1`'s inter quantizer level, once it has one.
    pub enhancement_inter_level: Option<u32>,
    /// Start-up `(peak displacement, static fraction)` measured on `TU 0`.
    pub startup_profile: Option<(f64, f32)>,
}

/// `S1`'s inter quantizer assumed this far above `S0`'s until `S1` has coded
/// an inter frame (the base share's quantizer floor needs one).
const ASSUMED_ENHANCEMENT_QUANTIZER_LEAD: u32 = 16;

/// A decimated `S1` key picture (`enhancement_interval > 1`) may code this
/// much finer than the same-instant `S0` key...
const DECIMATED_KEY_FINER: u32 = 12;
/// ...or this much coarser.
const DECIMATED_KEY_COARSER: u32 = 8;
/// A decimated `S1` with no inter level yet starts it this far above its key.
const DECIMATED_KEY_INTER_SEED: u32 = 8;
/// Start-up profile of a scene that moves from its first frame: a static
/// fraction below this...
const MOVING_STARTUP_MAX_STATIC: f32 = 0.20;
/// ...or a peak camera displacement (full-resolution luma samples per frame)
/// of at least this.
const MOVING_STARTUP_MIN_PEAK: f64 = 1.5;
/// A moving start-up's first `S1` codes at least this much coarser than
/// `S0`: its detail translates away by the next unit, so it gets no key
/// burst...
const MOVING_STARTUP_KEY_MIN_LEAD: u32 = 28;
/// ...and at most this much coarser.
const MOVING_STARTUP_KEY_MAX_LEAD: u32 = 56;
/// Any other inter-layer `S1` key codes at most this much finer than `S0`.
const KEY_MAX_FINER_THAN_BASE: u32 = 4;

/// Quantizer anchor of an inter-layer `S1` key or repair picture predicted
/// from the upscaled same-instant `S0`, and whether it drops the key loan
/// (`docs/handoff/spatial-svc.md` §1.3). A stationary start-up's first `S1`
/// may code fine: its detail persists across the GOP through `S1`'s
/// temporal references.
fn enhancement_key_anchor(request: &ShareRequest) -> (KeyAnchor, bool) {
    let base_q = request.base_quantizer;
    let moving_startup = request.layer_index == 0
        && request
            .startup_profile
            .is_some_and(|(peak, static_fraction)| {
                static_fraction < MOVING_STARTUP_MAX_STATIC || peak >= MOVING_STARTUP_MIN_PEAK
            });
    let anchor = |min: u32, max: u32, seed_inter_offset| KeyAnchor {
        min,
        max: max.max(min),
        seed_inter_offset,
    };
    if request.enhancement_interval > 1 {
        let anchor = anchor(
            base_q.saturating_sub(DECIMATED_KEY_FINER),
            base_q.saturating_add(DECIMATED_KEY_COARSER),
            Some(DECIMATED_KEY_INTER_SEED),
        );
        (anchor, false)
    } else if moving_startup {
        let anchor = anchor(
            base_q.saturating_add(MOVING_STARTUP_KEY_MIN_LEAD),
            base_q.saturating_add(MOVING_STARTUP_KEY_MAX_LEAD),
            Some(0),
        );
        (anchor, true)
    } else {
        let anchor = anchor(
            base_q.saturating_sub(KEY_MAX_FINER_THAN_BASE),
            u32::MAX,
            None,
        );
        (anchor, false)
    }
}

/// What rate control drops from the next temporal unit
/// ([`decide_unit_drop`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitDrop {
    /// Code every scheduled layer.
    Nothing,
    /// Omit `S1`; `S0` is still coded.
    Enhancement,
    /// Skip the whole temporal unit (`S1` absent or dropped first).
    Unit,
}

/// One layer's rate-control facts for the next temporal unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerDropFacts {
    /// The layer's picture may be dropped without breaking later references.
    pub droppable: bool,
    /// The layer's own controller would drop it ([`crate::RateController::should_drop`]).
    pub controller_drop: bool,
    /// Predicted bits at the maximum quantizer (`None` before any inter model).
    pub floor_bits: Option<f64>,
}

/// Enhancement-first frame dropping for one temporal unit (brief §2.3).
///
/// Only with `frame_drop` on, like single-layer streams, and never on a key
/// unit. `S1` is dropped when its own controller asks, or when the combined
/// strict-CBR buffer would overflow even with both layers at the maximum
/// quantizer; only a unit without `S1` (not due, or just dropped) may then
/// drop `S0`, when its controller asks or `S0` alone would overflow the
/// combined buffer. A base picture is therefore never dropped while an
/// enhancement picture of the same unit is coded.
#[must_use]
pub fn decide_unit_drop(
    frame_drop: bool,
    key_unit: bool,
    s1_due: bool,
    (s0, s1): (LayerDropFacts, LayerDropFacts),
    overflows: impl Fn(f64) -> bool,
) -> UnitDrop {
    if !frame_drop || key_unit {
        return UnitDrop::Nothing;
    }
    let s0_floor = s0.floor_bits.unwrap_or(0.0);
    let s1_floor = s1.floor_bits.unwrap_or(0.0);
    let drop_s1 = s1_due && s1.droppable && (s1.controller_drop || overflows(s0_floor + s1_floor));
    let s1_coded = s1_due && !drop_s1;
    if !s1_coded && s0.droppable && (s0.controller_drop || overflows(s0_floor)) {
        UnitDrop::Unit
    } else if drop_s1 {
        UnitDrop::Enhancement
    } else {
        UnitDrop::Nothing
    }
}

/// Time since the last coded (or rate-control-dropped) `S1` picture: the
/// interval `S1`'s controller budgets one picture over when
/// `enhancement_interval > 1` (a 720p5 picture spends six 30 fps units of
/// enhancement rate, §2.6).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EnhancementClock {
    elapsed_sec: f64,
    units: u32,
    timed: bool,
}

impl EnhancementClock {
    /// One temporal unit of `interval` seconds (`None` = the nominal
    /// `nominal_dt`, untimed input) passed.
    pub fn advance(&mut self, interval: Option<f64>, nominal_dt: f64) {
        self.units += 1;
        if let Some(dt) = interval {
            self.elapsed_sec += dt;
            self.timed = true;
        } else {
            self.elapsed_sec += nominal_dt;
        }
    }

    /// `S1`'s frame interval if its picture were coded now: `None` (the
    /// controller's nominal `frame_rate / N`) when exactly `expected_units`
    /// untimed units passed, else the elapsed seconds.
    #[must_use]
    pub fn interval(&self, expected_units: u32) -> Option<f64> {
        (self.timed || self.units != expected_units)
            .then_some(self.elapsed_sec.max(MIN_INTERVAL_SEC))
    }

    /// [`Self::interval`], then restart the clock (an `S1` picture was coded
    /// or dropped by rate control).
    pub fn take(&mut self, expected_units: u32) -> Option<f64> {
        let interval = self.interval(expected_units);
        *self = Self::default();
        interval
    }
}

/// Shortest `S1` frame interval passed to its controller (guards `1 / dt`).
const MIN_INTERVAL_SEC: f64 = 1e-6;

fn shift_mask(mask: SlotMask, offset: usize) -> SlotMask {
    SlotMask(mask.0 << offset)
}

fn shift_references(refs: FrameReferences, offset: usize) -> FrameReferences {
    FrameReferences {
        position: refs.position,
        reference: ReferenceLink {
            slot: refs.reference.slot + offset,
            distance: refs.reference.distance,
        },
        refresh: shift_mask(refs.refresh, offset),
        secondary: refs.secondary.map(|s| ReferenceLink {
            slot: s.slot + offset,
            distance: s.distance,
        }),
    }
}

fn first_slot(mask: SlotMask) -> Option<usize> {
    (0..MAX_REFERENCE_SLOTS).find(|&slot| mask.contains(slot))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Codec, StreamSignal};
    use crate::params::ParamOverrides;
    use std::collections::HashSet;

    fn sample_config() -> EncoderConfig {
        let mut params = ParamOverrides::default();
        params.set("spatial.layers", 2.0);
        EncoderConfig {
            codec: Codec::Av1,
            width: 1280,
            height: 720,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 120,
            intra_period: 30,
            temporal_layers: 1,
            block_log2: 6,
            key_qp_offset: None,
            signal: StreamSignal::default(),
            params,
        }
    }

    #[test]
    fn scalability_modes_parse_and_map_layers() {
        for (name, s, t) in [
            ("L1T1", 1, 1),
            ("l1t2", 1, 2),
            ("L1T3", 1, 3),
            ("L2T1", 2, 1),
            ("l2t2", 2, 2),
            ("L2T3", 2, 3),
        ] {
            let mode = ScalabilityMode::parse(name).unwrap();
            assert_eq!((mode.spatial_layers(), mode.temporal_layers()), (s, t));
        }
        assert!(ScalabilityMode::parse("L3T1").is_none());
        assert!(ScalabilityMode::parse("L2T4").is_none());
    }

    #[test]
    fn base_dimensions_cover_half_and_non_dyadic_ratios() {
        assert_eq!(base_layer_size((1280, 720), 0.5).unwrap(), (640, 360));
        assert_eq!(base_layer_size((1280, 720), 2.0 / 3.0).unwrap(), (854, 480));
        assert_eq!(base_layer_size((1280, 720), 0.6667).unwrap(), (854, 480));
        assert_eq!(base_layer_size((1280, 720), 0.8).unwrap(), (1024, 576));
        assert_eq!(base_layer_size((1280, 720), 1.0).unwrap(), (1280, 720));
        assert!(base_layer_size((2, 720), 0.5).is_err());
    }

    #[test]
    fn spatial_config_rejects_incompatible_tools() {
        let base = sample_config();
        assert!(
            SpatialConfig::from_encoder_config(&base, true)
                .unwrap()
                .is_some()
        );
        assert!(matches!(
            SpatialConfig::from_encoder_config(&base, false),
            Err(ConfigError::SpatialScalability(_))
        ));
        for (param, value) in [
            ("ltr.interval", 10.0),
            ("refresh.period", 30.0),
            ("refs.second", 1.0),
            ("resolution.adaptive", 1.0),
        ] {
            let mut cfg = base.clone();
            cfg.params.set(param, value);
            assert!(
                SpatialConfig::from_encoder_config(&cfg, true).is_err(),
                "{param}={value} must be rejected with spatial layers"
            );
        }
    }

    /// Verify that for EVERY operating point advertised in `operating_points`,
    /// filtering coded layer pictures by `idc` leaves a self-contained stream
    /// whose `referenced_pictures` were all kept earlier!
    fn assert_all_operating_points_reference_closed(
        temporal_layers: u8,
        enhancement_interval: u32,
        inter_layer: bool,
    ) {
        let mut s = SpatialStructure::new(temporal_layers, enhancement_interval, inter_layer, None);
        let ops = build_operating_points(
            (854, 480),
            (1280, 720),
            FrameRate { num: 30, den: 1 },
            temporal_layers,
            enhancement_interval,
            inter_layer,
        );
        let mut tus = Vec::new();
        for tu in 0..36 {
            tus.push(s.next_temporal_unit(tu == 0 || tu == 18, false));
        }
        // Highest quality first: OP 0 is always full spatial + full temporal.
        assert_eq!(ops[0].max_spatial_id, 1);
        assert_eq!(ops[0].max_temporal_id, temporal_layers - 1);
        // Last OP is always base spatial + T0.
        assert_eq!(ops.last().unwrap().idc, 0x0101);

        for op in &ops {
            let in_op = |p: &SpatialLayerPlan| {
                ((op.idc >> p.temporal_id) & 1 != 0) && ((op.idc >> (8 + p.spatial_id)) & 1 != 0)
            };
            let mut decoded: HashSet<u64> = HashSet::new();
            for tu in &tus {
                if in_op(&tu.base) {
                    for dep in tu.base.referenced_pictures.iter() {
                        assert!(
                            decoded.contains(&dep),
                            "OP {:#x} missing S0 dep {dep} at TU {}",
                            op.idc,
                            tu.tu_index
                        );
                    }
                    decoded.insert(tu.base.picture_index);
                }
                if let Some(enh) = &tu.enhancement
                    && in_op(enh)
                {
                    for dep in enh.referenced_pictures.iter() {
                        assert!(
                            decoded.contains(&dep),
                            "OP {:#x} missing S1 dep {dep} at TU {} (interval={enhancement_interval}, T={temporal_layers}, inter={inter_layer})",
                            op.idc,
                            tu.tu_index
                        );
                    }
                    decoded.insert(enh.picture_index);
                }
            }
        }
    }

    #[test]
    fn operating_points_are_closed_across_all_modes_and_intervals() {
        for temporal_layers in 1..=3 {
            for inter_layer in [false, true] {
                for interval in [1, 2, 3, 4, 5, 6, 8] {
                    assert_all_operating_points_reference_closed(
                        temporal_layers,
                        interval,
                        inter_layer,
                    );
                }
            }
        }
    }

    #[test]
    fn l2t1_l2t2_l2t3_slot_isolation_and_key_units() {
        // Key TU with inter_layer=1: S0 is Key (SlotMask::ALL), S1 is Inter from S0 slot 0.
        let mut s = SpatialStructure::new(3, 1, true, None);
        let tu0 = s.next_temporal_unit(true, false);
        assert_eq!(
            (tu0.base.frame_type, tu0.base.intra_only),
            (FrameType::Key, false)
        );
        assert_eq!(tu0.base.references.refresh, SlotMask::ALL);
        let enh0 = tu0.enhancement.unwrap();
        assert_eq!(
            (enh0.frame_type, enh0.intra_only),
            (FrameType::Inter, false)
        );
        assert_eq!(enh0.references.reference.slot, BASE_SLOT_OFFSET);
        assert_eq!(enh0.references.secondary, None);
        assert_eq!(enh0.references.refresh, ENHANCEMENT_TEMPORAL_SLOTS);
        assert_eq!(
            enh0.referenced_pictures.iter().collect::<Vec<_>>(),
            vec![tu0.base.picture_index]
        );

        // TU 1 in L2T3 is T2 (disposable): S0 refreshes scratch slot 4 so S1 can
        // predict from it without touching S0's temporal slots 0..=1!
        let tu1 = s.next_temporal_unit(false, false);
        assert_eq!(tu1.base.temporal_id, 2);
        assert_eq!(tu1.base.references.refresh, INTER_LAYER_SCRATCH_MASK);
        let enh1 = tu1.enhancement.unwrap();
        assert_eq!(enh1.temporal_id, 2);
        assert_eq!(enh1.references.refresh, SlotMask::NONE);
        assert!(ENHANCEMENT_TEMPORAL_SLOTS.contains(enh1.references.reference.slot));
        assert_eq!(
            enh1.references.secondary,
            Some(ReferenceLink {
                slot: INTER_LAYER_SCRATCH_SLOT,
                distance: 0,
            })
        );

        // Key TU with inter_layer=0: S1 is IntraOnly refreshing only slots 2..=3.
        let mut indep = SpatialStructure::new(2, 1, false, None);
        let k0 = indep.next_temporal_unit(true, false);
        let e0 = k0.enhancement.unwrap();
        assert_eq!((e0.frame_type, e0.intra_only), (FrameType::Key, true));
        assert_eq!(e0.references.refresh, ENHANCEMENT_TEMPORAL_SLOTS);
        assert_eq!(e0.referenced_pictures, ReferencedFrames::NONE);
    }

    #[test]
    fn decimated_enhancement_cadence_and_enhancement_first_drops() {
        let mut s = SpatialStructure::new(1, 6, true, None);
        let mut coded_s1 = Vec::new();
        for tu in 0..19 {
            // Drop S1 on TU 12 while keeping S0!
            let drop_s1 = tu == 12;
            let plan = s.next_temporal_unit(tu == 0, drop_s1);
            if let Some(enh) = plan.enhancement {
                coded_s1.push((tu, enh.references.reference.distance));
            }
        }
        // Scheduled at 0, 6, 12 (dropped!), 18.
        assert_eq!(coded_s1, vec![(0, 1), (6, 6), (18, 6)]);
    }

    #[test]
    fn rate_split_and_combined_cbr_buffer_handle_720p5_bursts() {
        let mut total = RateControlConfig::new(500_000);
        total.buffer_ms = 1000;
        let (base, enh) =
            split_rate_control(total, 0.40, FrameRate { num: 30, den: 1 }, 300, 6, true).unwrap();
        assert_eq!(base.config.target_bps, 200_000);
        assert_eq!(enh.config.target_bps, 300_000);
        assert_eq!(base.frame_rate, FrameRate { num: 30, den: 1 });
        assert_eq!(enh.frame_rate, FrameRate { num: 30, den: 6 }); // 5 fps!
        assert_eq!((base.intra_period, enh.intra_period), (300, 50));
        assert_eq!(enh.config.keyframe_boost, 1.0);

        // Simulate 5 seconds (150 TUs) of 480p30 (6666 bits/TU = 200 kbps) +
        // 720p5 (60000 bits every 6th TU = 300 kbps): zero overflows!
        let mut cbr = CombinedCbrBuffer::new(total, FrameRate { num: 30, den: 1 });
        for tu in 0..150 {
            let s0_bits = 6_666;
            let s1_bits = if tu % 6 == 0 { 60_000 } else { 0 };
            cbr.observe_tu(s0_bits + s1_bits, None, true);
        }
        assert_eq!(cbr.buffer_overflows(), 0);
        assert_eq!(cbr.peak_tu_bits(), 66_666);
        assert!((cbr.actual_bps() - 500_000.0).abs() < 100.0);
    }

    #[test]
    fn layer_peaks_split_in_proportion_to_their_targets() {
        let mut total = RateControlConfig::new(600_000);
        total.peak_bps = Some(1_200_000);
        for interval in [1, 6] {
            let (base, enh) = split_rate_control(
                total,
                0.35,
                FrameRate { num: 30, den: 1 },
                300,
                interval,
                true,
            )
            .unwrap();
            assert_eq!(base.config.peak_bps, Some(420_000));
            assert_eq!(enh.config.peak_bps, Some(780_000));
        }
    }

    fn facts(droppable: bool, controller_drop: bool, floor: f64) -> LayerDropFacts {
        LayerDropFacts {
            droppable,
            controller_drop,
            floor_bits: Some(floor),
        }
    }

    #[test]
    fn unit_drop_drops_enhancement_before_base() {
        let room = |limit: f64| move |bits: f64| bits > limit;
        let calm = (facts(true, false, 1_000.0), facts(true, false, 4_000.0));
        // Off, key units and room in the buffer: nothing.
        assert_eq!(
            decide_unit_drop(false, false, true, calm, room(0.0)),
            UnitDrop::Nothing
        );
        assert_eq!(
            decide_unit_drop(true, true, true, calm, room(0.0)),
            UnitDrop::Nothing
        );
        assert_eq!(
            decide_unit_drop(true, false, true, calm, room(10_000.0)),
            UnitDrop::Nothing
        );
        // Both layers' floors overflow, the base alone fits: S1 only.
        assert_eq!(
            decide_unit_drop(true, false, true, calm, room(2_000.0)),
            UnitDrop::Enhancement
        );
        // Even the base floor overflows: the whole unit.
        assert_eq!(
            decide_unit_drop(true, false, true, calm, room(500.0)),
            UnitDrop::Unit
        );
        // A base controller asking to drop never drops S0 while S1 is coded.
        let base_wants = (facts(true, true, 1_000.0), facts(true, false, 4_000.0));
        assert_eq!(
            decide_unit_drop(true, false, true, base_wants, room(10_000.0)),
            UnitDrop::Nothing
        );
        assert_eq!(
            decide_unit_drop(true, false, false, base_wants, room(10_000.0)),
            UnitDrop::Unit
        );
        // A non-droppable S1 (it is referenced) protects the base too.
        let pinned = (facts(true, true, 1_000.0), facts(false, true, 4_000.0));
        assert_eq!(
            decide_unit_drop(true, false, true, pinned, room(0.0)),
            UnitDrop::Nothing
        );
        // The enhancement controller alone drops S1.
        let enh_wants = (facts(true, false, 1_000.0), facts(true, true, 4_000.0));
        assert_eq!(
            decide_unit_drop(true, false, true, enh_wants, room(10_000.0)),
            UnitDrop::Enhancement
        );
    }

    #[test]
    fn enhancement_clock_reports_explicit_intervals_only_off_cadence() {
        let nominal = 1.0 / 30.0;
        let mut clock = EnhancementClock::default();
        for _ in 0..6 {
            clock.advance(None, nominal);
        }
        // Exactly six untimed units: the controller's nominal 5 fps interval.
        assert_eq!(clock.take(6), None);
        // A postponed picture (seven units) budgets over all seven.
        for _ in 0..7 {
            clock.advance(None, nominal);
        }
        let seven = clock.take(6).expect("off cadence");
        assert!((seven - 7.0 * nominal).abs() < 1e-12);
        // Timestamped input always reports its elapsed time.
        clock.advance(Some(0.1), nominal);
        assert_eq!(clock.take(1), Some(0.1));
    }

    #[test]
    fn per_layer_loss_distinguishes_s0_key_s1_repair_and_non_reference_tus() {
        // L2T3 with inter_layer=1: TU 0 is Key (T0), TU 1 is T2 (non-reference), TU 2 is T1 (reference).
        let mut s = SpatialStructure::new(3, 1, true, None);
        let _tu0 = s.next_temporal_unit(true, false);
        let _tu1 = s.next_temporal_unit(false, false);
        let _tu2 = s.next_temporal_unit(false, false);

        // Losing a non-reference T2 picture (TU 1) needs no repair on either layer.
        assert!(!s.needs_base_repair(1));
        assert!(!s.needs_enhancement_repair(1));

        // Losing S1 on TU 2 (T1 reference) needs an S1 repair, not a base keyframe.
        assert!(s.needs_base_repair(2));
        assert!(s.needs_enhancement_repair(2));
        s.request_enhancement_repair();
        assert!(!s.needs_enhancement_repair(2));
        assert!(!s.enhancement_is_droppable(false));
        assert!(!s.base_is_droppable(false));

        // TU 3 codes S0 as a normal T0 Inter frame and S1 as an enhancement repair
        // predicting only from TU 3's S0 picture, refreshing ENHANCEMENT_TEMPORAL_SLOTS.
        let tu3 = s.next_temporal_unit(false, true);
        assert!(!tu3.key_unit);
        assert!(tu3.enhancement_repair);
        assert_eq!(tu3.base.frame_type, FrameType::Inter);
        assert_eq!(tu3.base.temporal_id, 0);
        let enh3 = tu3
            .enhancement
            .expect("repair forces S1 even if drop_enhancement=true");
        assert!(enh3.enhancement_repair);
        assert_eq!(
            (enh3.frame_type, enh3.intra_only),
            (FrameType::Inter, false)
        );
        assert_eq!(enh3.references.secondary, None);
        assert_eq!(enh3.references.refresh, ENHANCEMENT_TEMPORAL_SLOTS);
        assert_eq!(
            enh3.referenced_pictures.iter().collect::<Vec<_>>(),
            vec![tu3.base.picture_index]
        );

        // Stale S1 loss reports before TU 3 are now already repaired, while S0 on TU 2
        // still requires a full key TU if S0 was lost.
        assert!(!s.needs_enhancement_repair(2));
        assert!(!s.needs_enhancement_repair(0));
        assert!(s.needs_base_repair(2));

        // Independent layers (inter_layer=0) repair S1 with an INTRA_ONLY_FRAME.
        let mut indep = SpatialStructure::new(1, 6, false, None);
        let _ = indep.next_temporal_unit(true, false); // TU 0: S0 + S1
        let _ = indep.next_temporal_unit(false, false); // TU 1: S0 only
        assert!(!indep.needs_enhancement_repair(1));
        assert!(indep.needs_enhancement_repair(0));
        indep.request_enhancement_repair();
        let repair_tu = indep.next_temporal_unit(false, false); // TU 2: immediate S1 repair!
        assert!(!repair_tu.key_unit);
        assert!(repair_tu.enhancement_repair);
        let enh_rep = repair_tu
            .enhancement
            .expect("immediate S1 repair on off-cadence TU");
        assert_eq!(
            (enh_rep.frame_type, enh_rep.intra_only),
            (FrameType::Key, true)
        );
        assert_eq!(enh_rep.references.refresh, ENHANCEMENT_TEMPORAL_SLOTS);
        assert_eq!(enh_rep.referenced_pictures, ReferencedFrames::NONE);
    }

    fn share_request(spatial_id: u8, key: bool) -> ShareRequest {
        ShareRequest {
            spatial_id,
            key,
            layer_index: 0,
            inter_layer: true,
            enhancement_interval: 1,
            interval: None,
            ceiling: 1.0,
            base_bits: 0,
            base_quantizer: 100,
            reallocated_bits: 0.0,
            static_fraction: 0.0,
            base_pixels: 640 * 360,
            enhancement_inter_level: None,
            startup_profile: None,
        }
    }

    #[test]
    fn layer_shares_follow_the_combined_buffer_plan() {
        let cbr = CombinedCbrBuffer::with_base_share_cap(
            RateControlConfig::new(500_000),
            FrameRate { num: 30, den: 1 },
            0.35,
        );
        assert_eq!(cbr.plan_share(&share_request(0, true)), LayerShare::WHOLE);

        // An inter S1 fills what S0 left of the unit and gets its unspent bits.
        let inter_s1 = ShareRequest {
            base_bits: 4_000,
            reallocated_bits: 1_500.0,
            ..share_request(1, false)
        };
        let share = cbr.plan_share(&inter_s1);
        assert_eq!(share.reallocated_bits, 1_500.0);
        assert_eq!(share.room_bits, cbr.remaining_tu_room(None, 1.0, 4_000));
        assert_eq!(share.key_anchor, None);

        // A moving start-up's first S1 codes coarser than S0, without a key loan.
        let moving = ShareRequest {
            startup_profile: Some((4.0, 0.05)),
            ..share_request(1, true)
        };
        let share = cbr.plan_share(&moving);
        assert!(share.clear_key_loan);
        assert_eq!(
            share.key_anchor.map(|a| (a.min, a.max)),
            Some((
                100 + MOVING_STARTUP_KEY_MIN_LEAD,
                100 + MOVING_STARTUP_KEY_MAX_LEAD
            ))
        );
        // A stationary one may code up to KEY_MAX_FINER_THAN_BASE finer.
        let still = ShareRequest {
            startup_profile: Some((0.2, 0.9)),
            ..share_request(1, true)
        };
        let share = cbr.plan_share(&still);
        assert!(!share.clear_key_loan);
        assert_eq!(
            share.key_anchor.map(|a| a.min),
            Some(100 - KEY_MAX_FINER_THAN_BASE)
        );
    }

    #[test]
    fn static_aware_rate_split_caps_s0_and_reallocates_unspent_bits_to_s1() {
        let mut total = RateControlConfig::new(500_000);
        total.buffer_ms = 1000;
        let mut cbr =
            CombinedCbrBuffer::with_base_share_cap(total, FrameRate { num: 30, den: 1 }, 0.35);
        // Low inter-layer hit rate on a static camera scene (static_fraction = 0.95):
        for _ in 0..10 {
            cbr.observe_inter_layer_hit_rate(5, 100);
        }
        let base_pixels = 640 * 360;
        let (static_share, static_scale, min_q) =
            cbr.plan_s0_inter_constraints(0.95, base_pixels, Some(160));
        assert!(
            (0.15..=0.21).contains(&static_share),
            "static share should drop near the 0.15 floor, got {static_share}"
        );
        assert!(static_scale < 0.60);
        assert!(
            min_q.unwrap() >= 156,
            "static S0 quantizer should be floored near S1 (160), got {min_q:?}"
        );

        // Unspent S0 bits are reallocated to S1 up to the (cap - min_share) ceiling,
        // conserving the combined TU drain:
        let s0_nominal = 500_000.0 * 0.35 / 30.0;
        let s1_nominal = 500_000.0 * 0.65 / 30.0;
        let s0_actual = 2_000u64;
        let reallocated = cbr.reallocate_unspent_s0_bits(s0_nominal, s0_actual);
        assert!(reallocated > 2_500.0);
        let combined_drain = (s0_nominal - reallocated) + (s1_nominal + reallocated);
        assert!((combined_drain - 500_000.0 / 30.0).abs() < 1e-6);

        // Low-bitrate guard (150 kbps total -> 52.5 kbps S0 at 360p30) raises the
        // adaptive share floor and allows S0 to lead S1 by up to 6 qindex units:
        let low_cbr = CombinedCbrBuffer::with_base_share_cap(
            RateControlConfig::new(150_000),
            FrameRate { num: 30, den: 1 },
            0.35,
        );
        let (low_share, _, low_min_q) =
            low_cbr.plan_s0_inter_constraints(0.95, base_pixels, Some(160));
        assert!(
            low_share > static_share,
            "low-bitrate guard should raise S0 floor ({low_share} vs {static_share})"
        );
        assert!(low_min_q.unwrap() < min_q.unwrap());

        // High-motion / dense-texture scene (static_fraction = 0.05, high inter-layer hit):
        for _ in 0..10 {
            cbr.observe_inter_layer_hit_rate(40, 100);
        }
        let (active_share, active_scale, active_min_q) =
            cbr.plan_s0_inter_constraints(0.05, base_pixels, Some(160));
        assert!((active_share - 0.35).abs() < 1e-6);
        assert!((active_scale - 1.0).abs() < 1e-6);
        assert_eq!(active_min_q, None);
    }
}
