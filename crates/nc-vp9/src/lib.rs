//! Native VP9 intra keyframes, matching subset decoding and bitstream primitives.
//!
//! Experimental: DC prediction, 4x4 transforms, one tile and no loop filter.
#![forbid(unsafe_code)]

mod backend;
pub use backend::Vp9Backend;
pub mod bool_coder;
pub mod header;
pub mod inter;
pub mod intra;
pub mod motion;
pub mod stream;

mod coeff;
mod dct;
pub mod filter;
mod hybrid;
mod lossless;
mod prediction;
mod search;
mod tables;
