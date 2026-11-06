//! nanocodec's HEVC backend.
//!
//! Implements [`nc_encoder::CodecBackend`] for HEVC Main profile, 8-bit
//! 4:2:0. Current scope: IDR pictures and single-reference P pictures of
//! 2Nx2N CUs (8x8 to 64x64) — DC intra, skip, merge and AMVP inter with
//! quarter-sample motion — at a fixed QP per picture, with the deblocking
//! filter on and SAO off.
//!
//! Module map:
//! - `backend`: CTU and CU syntax, reconstruction — [`HevcBackend`];
//! - `grid`: per-picture state of coded blocks (contexts, MV prediction,
//!   deblocking);
//! - `mvpred`, `inter`: merge/AMVP candidate lists and motion compensation;
//! - `deblock`: the deblocking filter;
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
mod deblock;
mod grid;
mod headers;
mod inter;
mod mvpred;
mod predict;
mod quant;
mod residual;
mod scan;
mod transform;

pub use backend::HevcBackend;
