//! Experimental H.266/VVC intra backend using the shared encoder engine.
//!
//! Native 8-bit 4:2:0, one slice per IDR picture, DC intra prediction and
//! DC-only DCT-II residuals. This is a conformance bring-up, not a quality preset.
#![forbid(unsafe_code)]
mod backend;
mod cabac;
mod contexts;
mod headers;
mod recon;
mod syntax;
pub use backend::VvcBackend;
mod decoder;
mod decoder_cabac;
pub use decoder::Decoder;
