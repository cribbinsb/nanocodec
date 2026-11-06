//! Pixel-difference kernels: SAD, 4-candidate SAD and SATD.
//!
//! These are the cost functions of motion estimation and mode decision.
//!
//! - **SAD:** sum of absolute differences.
//! - **SAD x4:** the SAD of one source block against four candidate
//!   positions in the same reference plane. Motion search evaluates
//!   candidates in groups, so loading the source once pays.
//! - **SAD x4 quarters (16x16):** like SAD x4, but each candidate's SAD is
//!   reported per 8x8 quarter (top-left, top-right, bottom-left,
//!   bottom-right). A 16x16 motion search then knows, for free, how well
//!   every vector it tried fits each 8x8 child.
//! - **SATD:** sum of absolute Hadamard-transformed differences, a cheap
//!   estimate of coded residual cost. Computed on 8x8 tiles when both block
//!   edges are at least 8, otherwise on 4x4 tiles. Tile sums are normalised
//!   as in the HEVC reference software: `(sum + 1) >> 1` for 4x4 and
//!   `(sum + 2) >> 2` for 8x8, so costs are comparable across tile sizes.
//!
//! # Kernel contract
//!
//! Every kernel is an `unsafe fn`. Callers (only [`crate::Dsp`]) guarantee:
//!
//! 1. each slice holds at least `(h - 1) * stride + w` bytes, i.e. it covers
//!    the whole block (`PlaneView` guarantees this);
//! 2. `w` and `h` are supported block edges (4..=64, powers of two);
//! 3. the CPU supports the kernel's ISA ([`crate::Isa::is_supported`]).
//!
//! The Hadamard butterflies may be ordered differently per ISA: any ordering
//! yields the same coefficients up to sign and position, so the absolute sum
//! is identical. `nc-checkasm` verifies this.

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

/// SAD of a block whose width is fixed by the kernel; `h` rows.
pub(crate) type SadFn =
    unsafe fn(src: &[u8], src_stride: usize, rf: &[u8], ref_stride: usize, h: usize) -> u32;

/// SAD of one source block against four references sharing one stride.
pub(crate) type SadX4Fn = unsafe fn(
    src: &[u8],
    src_stride: usize,
    refs: [&[u8]; 4],
    ref_stride: usize,
    h: usize,
) -> [u32; 4];

/// Per-quarter SADs of one 16x16 source block against four references
/// sharing one stride: `result[candidate][quarter]`.
pub(crate) type SadX4QuartersFn =
    unsafe fn(src: &[u8], src_stride: usize, refs: [&[u8]; 4], ref_stride: usize) -> [[u32; 4]; 4];

/// SATD over a `w` x `h` block, tiled by the kernel's transform size.
pub(crate) type SatdFn = unsafe fn(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    w: usize,
    h: usize,
) -> u32;

/// One ISA's implementations of every pixel kernel.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PixelFns {
    /// Indexed by width class (4, 8, 16, 32, 64).
    pub sad: [SadFn; 5],
    /// Indexed by width class (4, 8, 16, 32, 64).
    pub sad_x4: [SadX4Fn; 5],
    pub sad_x4_quarters_16x16: SadX4QuartersFn,
    pub satd_4x4: SatdFn,
    pub satd_8x8: SatdFn,
}

/// Normalisation of a 4x4 Hadamard absolute sum (HEVC reference software).
#[inline]
pub(crate) const fn normalise_satd_4x4(sum: u32) -> u32 {
    (sum + 1) >> 1
}

/// Normalisation of an 8x8 Hadamard absolute sum (HEVC reference software).
#[inline]
pub(crate) const fn normalise_satd_8x8(sum: u32) -> u32 {
    (sum + 2) >> 2
}
