//! The general AV2 decoder: single-tile 8-bit 4:2:0 streams of encoders
//! that follow AVM v1.0.0, not only the subset our own encoder writes. Not
//! decoded yet: 10-bit, monochrome, several tiles or tile groups, reference
//! scaling, multi-frame headers, bridge frames and layers
//! (docs/FAQ.md#conformance).
//!
//! Structure and arithmetic follow dav2d (commit 237229e; Copyright ©
//! 2018-2026 `VideoLAN` and dav2d authors, BSD-2-Clause, see
//! `docs/licenses/dav2d`), checked against AVM v1.0.0
//! (BSD-3-Clause-Clear plus the AOM patent licence, `docs/licenses/avm`),
//! reimplemented in Rust. See `THIRD_PARTY.md`.
//!
//! Frames may have any tile layout and come in several tile groups
//! ([`block::decode_tiles`], `decoder`); AVM's
//! `disable_loopfilters_across_tiles` is read but, as in dav2d, not
//! applied.

pub mod bits;
pub mod block;
pub mod cdfs;
pub mod decoder;
pub mod film_grain;
pub mod filters;
pub mod frame_header;
pub mod output;
pub mod references;
pub mod sequence;
mod subset;
pub mod tiles;
pub mod warp;
