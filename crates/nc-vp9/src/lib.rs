//! Native VP9 Profile 0 forward video and matching emitted-subset decoding.
//!
//! Supports 8×8/16×16 inter blocks, basic intra modes with 4×4 hybrid transforms,
//! lossless WHT, lossy inter 8×8 DCT, quarter-pel motion, skip and deblocking.
//! Shared encoder integration supplies GOP and realtime rate control. This is an
//! experimental subset, not a general VP9 decoder or a reference-parity claim.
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
mod dct8;
pub mod filter;
mod hybrid;
mod lossless;
mod prediction;
mod search;
mod tables;
