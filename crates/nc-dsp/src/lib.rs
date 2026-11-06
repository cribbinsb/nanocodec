//! Pixel and sample kernels with runtime-selected SIMD implementations.
//!
//! This is the only crate (besides the C ABI) allowed to use `unsafe`, and it
//! is confined to the per-ISA kernel modules under `pixel` and `sample` plus the
//! dispatch calls in [`Dsp`]. Everything is exposed through safe methods on
//! [`Dsp`] that take [`PlaneView`](nc_common::PlaneView)s.
//!
//! Conventions (see `docs/ARCHITECTURE.md` for the full story):
//!
//! - Every kernel has a scalar reference in `pixel::scalar`. SIMD versions
//!   must return *bit-identical* results; `nc-checkasm` verifies this for
//!   every kernel, block size and ISA.
//! - A [`Dsp`] instance owns its function table; there is no global state.
//!   Pick the best implementation with [`Dsp::new`], or a specific one with
//!   [`Dsp::with_isa`] (used by tests and benchmarks).
//! - SIMD modules contain kernels only, never control logic.

mod block;
mod cpu;
mod dispatch;
mod pixel;
mod sample;

pub use block::BlockSize;
pub use cpu::Isa;
pub use dispatch::Dsp;
pub use pixel::{GRID_BLOCKS, GridBest, GridRows};
pub use sample::Moments;
