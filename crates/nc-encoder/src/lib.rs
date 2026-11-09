//! The shared nanocodec encoder engine.
//!
//! One engine drives all three codecs (H.264, HEVC, AV1). It owns everything
//! that is codec-independent — configuration, the frame loop, the square
//! block-partition walk, block decisions, the reconstruction buffer — and
//! reaches each codec only through the [`CodecBackend`] trait. Codec crates
//! sit one layer above this crate (see `docs/ARCHITECTURE.md`); this crate
//! never depends on any of them.
//!
//! Current scope (`ENCODER_PLAN.md` §5, phase 3 bring-up): key frames every
//! `intra_period` frames, single-reference inter frames in between, in a
//! flat chain or a hierarchical-P structure of up to three temporal layers
//! (the `structure` module); every
//! leaf block is coded at one fixed size and fixed quantiser. Key-frame
//! blocks are DC intra; inter-frame blocks choose between whole-sample
//! motion vectors and DC intra (see the `decision` module). The trait grows
//! towards `ENCODER_PLAN.md` §2.6 without changing how backends are driven.
//!
//! - [`EncoderConfig`]: what to encode.
//! - [`CodecBackend`]: what a codec implements.
//! - [`Encoder`]: the frame loop; returns an [`EncodedFrame`] per input.
//! - [`ParamOverrides`]: tunable heuristic parameters (see `params`).
//! - [`RateControlConfig`]: optional runtime target/peak/buffer control, enabled
//!   by [`Encoder::set_rate_control`], with measured [`RateControlStats`].
//!   Fixed-QP remains the default. Targets are best-effort at quantizer limits
//!   and scene cuts; no padding conceals missed budgets, and frames are
//!   dropped only with the opt-in `RateControlConfig::frame_drop`.

#![forbid(unsafe_code)]

mod aq;
mod backend;
mod cdef_model;
mod cdef_search;
mod chroma_offset;
mod config;
mod decision;
mod encoder;
mod frame_role;
mod input;
mod intra_candidates;
mod key_plan;
mod layer;
mod ltr;
mod mv;
// Public so `param_group!` (which names `$crate::params::…`) works in backend crates.
pub mod params;
mod partition;
mod partition_plan;
mod pre_tx_skip;
mod psy;
mod qp_cadence;
mod quality_cap;
mod random_decisions;
mod rate_control;
mod references;
mod refinement_gain;
mod refresh;
mod scene;
mod shape;
mod startup_lookahead;
mod still_skip;
mod structure;
pub mod symbol_cost;
mod timeline;
mod trellis;
mod zero_residual;

pub use backend::{
    BlockDecision, CodecBackend, DEFAULT_LOOP_FILTER_REACH, FramePlan, FrameType, PredictionMode,
};
pub use cdef_model::{CDEF_MODEL_MAX_Q, cdef_strengths_from_q};
pub use cdef_search::{StrengthSelection, select_strength_sets};
pub use chroma_offset::noise_attenuated_chroma_offset;
pub use config::{Codec, ConfigError, EncoderConfig, FrameRate, StreamSignal, TimingSignal};
pub use encoder::{EncodedFrame, Encoder, FrameMetadata};
pub use frame_role::{FRAME_PARAM_SPECS, FrameRole, NONBASE_PREFIX};
pub use intra_candidates::{
    IntraModeSet, directions_by_orientation, shortlist_intra, with_neighbours,
};
pub use layer::LayerPosition;
pub use ltr::long_term_slot;
pub use mv::{MV_UNITS_PER_SAMPLE, Mv};
pub use nc_analysis::link::{MAX_REFERENCE_SLOTS, ReferenceLink, SlotMask};
pub use nc_common::{ColourDescription, ColourInfo};
pub use params::{
    AnalysisParams, DebugParams, DecisionParams, LayerParams, LtrParams, ParamError,
    ParamOverrides, ParamSpec, PlannerParams, QuantParams, RateParams, RefreshParams, SceneParams,
    StillParams, engine_specs,
};
pub use partition::Block;
pub use pre_tx_skip::{QuantizerBand, pre_tx_skip_score};
pub use psy::{ac_energy, psy_penalty};
pub use random_decisions::DebugRng;
pub use refresh::{IntraRefresh, MIN_REFRESH_PERIOD, RefreshRegion, RefreshWindow};
pub use shape::{MAX_SHAPE_PARTS, PartitionShape, ShapeSet};
pub use still_skip::{
    MIN_STILL_SKIP_SIZE, PlaneZeroLimits, copy_zero_vector_prediction, zero_vector_residual_is_zero,
};
pub use structure::{FrameReferences, MAX_TEMPORAL_LAYERS, reference_slots};
pub use timeline::MICROS_PER_SECOND;
pub use trellis::{
    Candidates, CoeffRateModel, ForwardCoeffRateModel, ForwardTrellis, MAX_CANDIDATES, Trellis,
    ZERO_CANDIDATE_MAX_LEVEL,
};
pub use zero_residual::{ZeroLimits, residual_quantises_to_zero};

pub use rate_control::{RateControlConfig, RateControlError, RateControlStats, RateModel};
