//! nanocodec's HEVC backend and independent packet subset decoder.
//!
//! Implements [`nc_encoder::CodecBackend`] for HEVC Main profile, 8-bit
//! 4:2:0. Current scope: IDR pictures and single-reference P pictures (in a
//! flat chain or hierarchical-P temporal sub-layers) of
//! 2Nx2N CUs (8x8 to 64x64; 8x8 intra CUs may be `PART_NxN`, intra transform
//! trees reach 4x4 with the DST) — angular intra, skip, merge and AMVP inter with
//! quarter-sample motion — at a fixed QP per picture, with the deblocking
//! filter and SAO (edge offset) on.
//!
//! [`Decoder`] reconstructs Annex-B frame packets by parsing their headers,
//! CABAC syntax and coefficients; it shares only normative reconstruction helpers.
//!
//! Module map:
//! - `backend`: CTU and CU syntax, reconstruction — [`HevcBackend`];
//! - `grid`: per-picture state of coded blocks (contexts, MV prediction,
//!   deblocking);
//! - `mvpred`, `inter`: merge/AMVP candidate lists and motion compensation;
//! - `collocated`: TMVP collocated motion per reference slot, POC scaling;
//! - `deblock`, `sao`: the in-loop filters;
//! - `syntax`: entropy coding of the recorded slice data;
//! - `headers`: NAL unit headers, VPS/SPS/PPS (temporal sub-layers and
//!   reference picture sets), slice header;
//! - `decoder_dpb`: the decoder's POC, reference picture sets and DPB;
//! - `cabac`, `contexts`: the arithmetic coder and its context variables;
//! - `rate`: CABAC rate estimates for the encoder's coding trials;
//! - `residual`, `scan`: `residual_coding()` and coefficient scans;
//! - `transform`, `quant`, `predict`: the signal path.
//!
//! Ported algorithms and tables keep kvazaar attribution (BSD-3-Clause,
//! Tampere University) in their module docs; see `THIRD_PARTY.md`.

#![forbid(unsafe_code)]

mod backend;
mod cabac;
mod collocated;
mod contexts;
mod deblock;
mod decoder;
mod decoder_cabac;
mod decoder_dpb;
mod decoder_headers;
mod decoder_residual;
mod grid;
mod headers;
mod inter;
mod mvpred;
mod predict;
mod quant;
mod rate;
mod residual;
mod sao;
mod scan;
mod syntax;
mod transform;

pub use backend::HevcBackend;

pub use decoder::Decoder;
pub use headers::access_unit_layer;
