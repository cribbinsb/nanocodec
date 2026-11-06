//! H.264 deblocking (§8.7.2.3, §8.7.2.4): filtering one luma edge (16 lines)
//! or one 4:2:0 chroma edge (8 lines) of a macroblock, given the boundary
//! strengths and thresholds the codec derived.
//!
//! The lines across one edge are independent, so the kernels filter many
//! lines at once (one vector lane per line); the order in which a codec
//! visits *edges* is unchanged. Every decision of the standard (the
//! `filterSamplesFlag` test, `ap < β`, `aq < β`, the strong-filter test) is a
//! per-lane 0/1 mask, and each output is `old + mask · (new − old)`, so lanes
//! that are not filtered are written back unchanged.
//!
//! # Kernel contract
//!
//! Kernels are `unsafe fn`s called only from [`crate::Dsp`], which checks the
//! CPU and that every sample the edge reads (p3..q3 for luma, p1..q1 for
//! chroma) lies inside the plane. Loads and stores index their slices, so a
//! broken contract panics rather than reads out of bounds.

#[allow(unsafe_code)]
pub(crate) mod generic;
pub(crate) mod scalar;

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
pub(crate) mod avx2;

#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)]
pub(crate) mod neon;

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[allow(unsafe_code)]
pub(crate) mod simd128;

/// Lines across one luma edge of a macroblock.
pub(crate) const LUMA_LINES: usize = 16;
/// Lines across one chroma edge of a 4:2:0 macroblock.
pub(crate) const CHROMA_LINES: usize = 8;

/// One edge to filter.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Edge {
    /// Index of q0 of the first line.
    pub base: usize,
    /// Index step from one sample to the next across the edge (from p0 to
    /// q0): 1 for a vertical edge, the stride for a horizontal one.
    pub across: usize,
    /// Index step from one line to the next: the stride for a vertical
    /// edge, 1 for a horizontal one.
    pub along: usize,
    /// bS of each group of lines: 4 lines per entry for luma, 2 for chroma.
    pub bs: [u8; 4],
    /// α of the edge.
    pub alpha: i16,
    /// β of the edge.
    pub beta: i16,
    /// `tC0` per entry of `bs` (unused where bS is 0 or 4).
    pub tc0: [i16; 4],
}

/// An edge kernel.
pub(crate) type EdgeFn = unsafe fn(plane: &mut [u8], edge: &Edge);

/// The H.264 deblocking kernels of one ISA.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DeblockFns {
    pub luma: EdgeFn,
    pub chroma: EdgeFn,
}
