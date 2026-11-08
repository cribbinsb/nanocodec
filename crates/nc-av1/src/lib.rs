//! nanocodec's AV1 backend.
//!
//! Implements [`nc_encoder::CodecBackend`] for AV1 Main profile, 8-bit
//! 4:2:0. Current scope (`ENCODER_PLAN.md` §5, inter bring-up): shown key
//! frames of DC-predicted blocks, and shown inter frames predicted from one
//! reference slot (`LAST_FRAME` only; the previous frame in a flat chain, or
//! the engine's hierarchical-P reference with temporal-layer OBU extensions)
//! with whole-sample vectors or DC intra;
//! `DCT_DCT` at block size, fixed quantiser; CDEF on, loop restoration and
//! deblocking off.
//!
//! Module map:
//! - `backend`: block and frame syntax, reconstruction — [`Av1Backend`];
//! - `obu`: OBU framing (temporal-layer extensions), sequence header
//!   (operating points) and frame headers (reference slots);
//! - `modeinfo`: per-4x4 state of coded blocks (contexts, neighbours);
//! - `mvref`: the reference motion-vector list (`find_mv_stack`);
//! - `mvcoding`: motion-vector difference coding and its bit cost;
//! - `inter`: motion-compensated prediction;
//! - `cdef`: the CDEF loop filter and its strength choice;
//! - `cdf`: adaptive CDFs and the per-frame CDF context;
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
mod cdef;
mod cdf;
mod cfl;
mod coeff;
mod decoder_range;
mod inter;
pub mod ivf;
mod loopfilter;
mod mds3;
mod modeinfo;
mod mvcoding;
mod mvref;
mod obu;
mod predict;
mod quant;
mod range_coder;
mod tables;
mod transform;
mod txsize;

pub use backend::Av1Backend;
pub use backend::decoder::{Decoder, temporal_unit_layer};
