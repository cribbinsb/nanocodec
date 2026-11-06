//! nanocodec's H.264 backend.
//!
//! Implements [`nc_encoder::CodecBackend`] for H.264 High profile, 8-bit
//! 4:2:0, CABAC. Current scope (intra bring-up, `ENCODER_PLAN.md` §5): every
//! frame is an IDR picture with one slice; every macroblock is `I_16x16`
//! with DC prediction (luma and chroma) at a fixed QP; the deblocking filter
//! is disabled in the slice header. Pictures that are not whole macroblocks
//! are padded and cropped (SPS frame cropping).
//!
//! Module map:
//! - `backend`: access units, slice data loop — [`H264Backend`];
//! - `params`: SPS, PPS, slice header, level selection;
//! - `macroblock`: the `I_16x16` signal path and macroblock syntax;
//! - `residual`: CABAC residual block coding;
//! - `cabac`: the arithmetic encoder and context variables;
//! - `transform`, `predict`: integer transforms, scaling, DC prediction;
//! - `tables`: constants; the CABAC tables are generated from openh264.
//!
//! The generated CABAC tables keep openh264 attribution (BSD-2-Clause,
//! Cisco Systems); see `THIRD_PARTY.md`.

#![forbid(unsafe_code)]

mod backend;
mod cabac;
mod macroblock;
mod params;
mod predict;
mod residual;
mod tables;
mod transform;

pub use backend::H264Backend;
