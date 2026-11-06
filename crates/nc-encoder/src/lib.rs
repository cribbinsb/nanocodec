//! The shared nanocodec encoder engine.
//!
//! One engine drives all three codecs (H.264, HEVC, AV1). It owns everything
//! that is codec-independent — configuration, the frame loop, the square
//! block-partition walk, block decisions, the reconstruction buffer — and
//! reaches each codec only through the [`CodecBackend`] trait. Codec crates
//! sit one layer above this crate (see `docs/ARCHITECTURE.md`); this crate
//! never depends on any of them.
//!
//! Current scope is intra bring-up (`ENCODER_PLAN.md` §5, phase 2): every frame
//! is an intra (key/IDR) frame, every leaf block is coded at one fixed size
//! with DC prediction, at a fixed quantiser. The trait is deliberately
//! shaped to grow towards `ENCODER_PLAN.md` §2.6 (candidate generation, rate
//! estimation, inter prediction) without changing how backends are driven.
//!
//! - [`EncoderConfig`]: what to encode.
//! - [`CodecBackend`]: what a codec implements.
//! - [`Encoder`]: the frame loop; returns an [`EncodedFrame`] per input.

#![forbid(unsafe_code)]

mod backend;
mod config;
mod encoder;
mod partition;

pub use backend::{BlockDecision, CodecBackend, FramePlan, FrameType, PredictionMode};
pub use config::{Codec, ConfigError, EncoderConfig, FrameRate};
pub use encoder::{EncodedFrame, Encoder, FrameMetadata};
pub use partition::Block;
