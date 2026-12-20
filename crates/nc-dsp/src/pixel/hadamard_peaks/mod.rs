//! Hadamard peaks of a row of 8x8 cells at half resolution: each cell of
//! both blocks is downscaled 2:1 (the rounded mean of each 2x2 box, the
//! analysis pyramid's half level, `sample::downscale_2x`), and the kernel
//! returns the largest |DC| and the largest |AC| coefficient of the 4x4
//! Walsh-Hadamard transforms of the cells' downscaled differences.
//!
//! The static skip's band test (`nc_encoder` `static_test.rs`) reads it:
//! a block whose zero-vector residual, downscaled, has every low frequency
//! inside the quantizer's dead zone would be coded with no residual. Two
//! maxima a row of cells let the caller stop at the first row over its
//! bounds. The downscale is inside the kernel because the box sums come
//! out as the 16-bit lanes the transform needs: a separate downscale into
//! byte buffers cost more than the transform (callgrind, 2026-12-03).
//!
//! The SATD family (`pixel` module docs): the same Hadamard graph on
//! 16-bit differences, vertical butterflies across the four rows, then the
//! horizontal stages inside each tile's four lanes. Where SATD sums the
//! magnitudes, this keeps their maxima, the DC lane apart. Coefficients
//! are plain sums of the 16 downscaled differences (no normalisation): a
//! magnitude is at most `16 * 255 = 4080`, so every intermediate fits 16
//! bits.
//!
//! The four half rows of a step are written out one by one in every tier:
//! through `array::map` the row closure was called, not inlined (callgrind,
//! AVX2: 0.2 M of the kernel's 0.37 M instructions a 720p frame).
//!
//! # Kernel contract
//!
//! Each kernel is an `unsafe fn`. Callers (only [`crate::Dsp`]) guarantee
//! that both slices cover eight rows of `8 * cells` samples at their
//! strides and that the CPU supports the kernel's ISA. Any cell count is
//! taken: four cells a step, then two, then one (the chroma of a 16x16
//! block is one cell).

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
pub(crate) mod avx2;

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
pub(crate) mod avx512;

#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)]
pub(crate) mod neon;

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[allow(unsafe_code)]
pub(crate) mod simd128;

/// Side of a cell, and of its downscaled tile.
pub(crate) const CELL: usize = 8;
const TILE: usize = CELL / 2;
/// Samples of a tile.
const TILE_AREA: usize = TILE * TILE;

/// Cells of the next step of a SIMD kernel with `left` cells to go: a
/// 32-byte, a 16-byte or an 8-byte load of each row.
#[allow(dead_code, reason = "the scalar reference has no steps")]
#[inline]
pub(crate) const fn step_cells(left: usize) -> usize {
    match left {
        0..=1 => 1,
        2..=3 => 2,
        _ => 4,
    }
}

/// The largest coefficient magnitudes over a row of cells.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HadamardPeaks {
    /// The largest |DC|: a cell's DC is the sum of its 16 downscaled
    /// differences.
    pub dc: u16,
    /// The largest magnitude of any other coefficient.
    pub ac: u16,
}

impl HadamardPeaks {
    /// The peaks of both.
    #[must_use]
    pub fn max(self, other: Self) -> Self {
        Self {
            dc: self.dc.max(other.dc),
            ac: self.ac.max(other.ac),
        }
    }
}

/// The peaks of `cells` 8x8 cells along eight rows: cell i covers columns
/// 8i..8i+8.
pub(crate) type HalfHadamardPeaksFn = unsafe fn(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    cells: usize,
) -> HadamardPeaks;

/// The scalar reference.
pub(crate) fn row_peaks(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    cells: usize,
) -> HadamardPeaks {
    (0..cells).fold(HadamardPeaks::default(), |peaks, cell| {
        let x = CELL * cell;
        let ours = half_cell(&src[x..], src_stride);
        let theirs = half_cell(&rf[x..], ref_stride);
        let coefficients =
            super::scalar::hadamard_of_difference::<TILE, TILE_AREA>(&ours, TILE, &theirs, TILE);
        // A magnitude is at most 16 * 255.
        let magnitude = |c: &i32| c.unsigned_abs() as u16;
        let ac = coefficients[1..].iter().map(magnitude).max();
        peaks.max(HadamardPeaks {
            dc: magnitude(&coefficients[0]),
            ac: ac.unwrap_or(0),
        })
    })
}

/// The 8x8 cell at `cell`, downscaled 2:1 as the pyramid's half level.
fn half_cell(cell: &[u8], stride: usize) -> [u8; TILE_AREA] {
    let mut half = [0; TILE_AREA];
    for (y, out) in half.as_chunks_mut::<TILE>().0.iter_mut().enumerate() {
        crate::sample::scalar::downscale_2x_row(
            &cell[2 * y * stride..],
            &cell[(2 * y + 1) * stride..],
            out,
        );
    }
    half
}
