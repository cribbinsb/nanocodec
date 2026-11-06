//! nanocodec's AV1 backend.
//!
//! Implements [`nc_encoder::CodecBackend`] for AV1 Main profile, 8-bit
//! 4:2:0. Current scope (intra bring-up, `ENCODER_PLAN.md` §5): every frame is a
//! shown key frame; blocks are DC-predicted and `DCT_DCT`-coded at a fixed
//! quantiser; CDEF, loop restoration and deblocking are off.
//!
//! Module map:
//! - `backend`: block and frame syntax, reconstruction — [`Av1Backend`];
//! - `obu`: OBU framing, sequence and frame headers;
//! - `coeff`: coefficient coding and its contexts;
//! - `range_coder`: the symbol (range) encoder;
//! - `transform`, `quant`, `predict`: the signal path;
//! - `tables`: constants, mostly generated from libaom;
//! - [`ivf`]: the IVF container used to hand streams to decoders.
//!
//! Ported algorithms keep libaom attribution (BSD-2-Clause, Alliance for
//! Open Media) in their module docs; see `THIRD_PARTY.md`.

#![forbid(unsafe_code)]

mod backend;
mod coeff;
pub mod ivf;
mod obu;
mod predict;
mod quant;
mod range_coder;
mod tables;
mod transform;

pub use backend::Av1Backend;
