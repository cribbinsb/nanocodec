//! nanocodec's HEVC backend.
//!
//! Implements [`nc_encoder::CodecBackend`] for HEVC Main profile, 8-bit
//! 4:2:0. Current scope (intra bring-up, `ENCODER_PLAN.md` §5): every frame
//! is an IDR picture of one I slice; CUs are 2Nx2N, DC-predicted and coded
//! with one DCT transform unit at a fixed QP; deblocking and SAO are off.
//!
//! Module map:
//! - `backend`: CTU and CU syntax, reconstruction — [`HevcBackend`];
//! - `headers`: NAL unit headers, VPS/SPS/PPS, slice header;
//! - `cabac`, `contexts`: the arithmetic coder and its context variables;
//! - `residual`, `scan`: `residual_coding()` and coefficient scans;
//! - `transform`, `quant`, `predict`: the signal path.
//!
//! Ported algorithms and tables keep kvazaar attribution (BSD-3-Clause,
//! Tampere University) in their module docs; see `THIRD_PARTY.md`.

#![forbid(unsafe_code)]

mod backend;
mod cabac;
mod contexts;
mod headers;
mod predict;
mod quant;
mod residual;
mod scan;
mod transform;

pub use backend::HevcBackend;
