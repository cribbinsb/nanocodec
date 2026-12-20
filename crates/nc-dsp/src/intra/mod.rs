//! Intra prediction, one family: the shared kernels every codec calls
//! ([`shared`]: DC, axis-aligned, smooth, Paeth and the reconstructed edges;
//! `runs`: the interpolation run of directional prediction; `estimate`:
//! the engine's directional estimate), then one module per codec for what its
//! syntax does differently (`h264`, `hevc`, `av1`, `av2`, `vp9`, `vvc`), each
//! stating in its module doc why it is not shared, plus chroma-from-luma error
//! ([`cfl`]) and palette expansion (`palette`).

pub(crate) mod av1;
pub(crate) mod av2;
#[allow(unsafe_code)]
pub mod cfl;
pub(crate) mod estimate;
pub(crate) mod h264;
pub(crate) mod hevc;
#[allow(unsafe_code)]
pub(crate) mod palette;
pub(crate) mod runs;
pub mod shared;
pub(crate) mod vp9;
pub(crate) mod vvc;
