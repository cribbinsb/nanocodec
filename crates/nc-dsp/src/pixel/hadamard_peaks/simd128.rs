//! WebAssembly SIMD128 half-resolution Hadamard peaks (module docs:
//! `hadamard_peaks`).
//!
//! As the NEON kernel: a 16-byte load of each row is two cells, pairwise
//! widening adds and a rounding shift give two tiles of 16-bit half-level
//! samples a register, the vertical butterflies run across the four half
//! rows, and each horizontal stage is a lane swap inside the tile with a
//! multiply by the stage's signs.

use core::arch::wasm32::{
    i16x8, i16x8_abs, i16x8_add, i16x8_mul, i16x8_shuffle, i16x8_sub, u16x8, u16x8_add,
    u16x8_extadd_pairwise_u8x16, u16x8_extract_lane, u16x8_max, u16x8_shr, u16x8_splat, v128,
    v128_and, v128_andnot, v128_load, v128_load64_zero,
};

use super::{CELL, HadamardPeaks};

/// Cells of one 16-byte step.
const STEP_CELLS: usize = 2;
/// Half of a box of four samples, and the shift that divides by it: the
/// rounded mean.
const BOX_ROUND: u16 = 2;
const BOX_SHIFT: u32 = 2;

/// Half-level row `y` of `cells` (1 or 2) cells at `plane`: the rounded
/// 2x2 means of its rows `2y` and `2y + 1`; the lanes past the cells are
/// zero.
///
/// # Safety
///
/// Rows `2y` and `2y + 1` hold `8 * cells` readable bytes at the pointer.
#[target_feature(enable = "simd128")]
#[inline]
unsafe fn half_row((plane, stride): (*const u8, usize), y: usize, cells: usize) -> v128 {
    let load = |row: *const u8| {
        // SAFETY: the caller covers 16 bytes of the row for two cells and
        // 8 for one.
        unsafe {
            if cells == STEP_CELLS {
                v128_load(row.cast())
            } else {
                v128_load64_zero(row.cast())
            }
        }
    };
    // SAFETY: both rows are inside the block.
    let (top, bottom) = unsafe {
        (
            load(plane.add(2 * y * stride)),
            load(plane.add((2 * y + 1) * stride)),
        )
    };
    let boxes = u16x8_add(
        u16x8_extadd_pairwise_u8x16(top),
        u16x8_extadd_pairwise_u8x16(bottom),
    );
    u16x8_shr(u16x8_add(boxes, u16x8_splat(BOX_ROUND)), BOX_SHIFT)
}

/// The horizontal 4-point transform of each tile's four lanes.
#[target_feature(enable = "simd128")]
#[inline]
fn across(v: v128) -> v128 {
    let swapped = i16x8_shuffle::<1, 0, 3, 2, 5, 4, 7, 6>(v, v);
    // (x0 + x1, x0 - x1, x2 + x3, x2 - x3)
    let pairs = i16x8_add(i16x8_mul(v, i16x8(1, -1, 1, -1, 1, -1, 1, -1)), swapped);
    let swapped = i16x8_shuffle::<2, 3, 0, 1, 6, 7, 4, 5>(pairs, pairs);
    i16x8_add(i16x8_mul(pairs, i16x8(1, 1, -1, -1, 1, 1, -1, -1)), swapped)
}

/// The magnitudes of two tiles' rows `d`, folded into `peaks`
/// (`[dc, ac]`).
#[target_feature(enable = "simd128")]
#[inline]
fn fold(d: [v128; 4], peaks: [v128; 2]) -> [v128; 2] {
    let (sum_top, diff_top) = (i16x8_add(d[0], d[1]), i16x8_sub(d[0], d[1]));
    let (sum_low, diff_low) = (i16x8_add(d[2], d[3]), i16x8_sub(d[2], d[3]));
    let first = i16x8_abs(across(i16x8_add(sum_top, sum_low)));
    let rest = [
        i16x8_add(diff_top, diff_low),
        i16x8_sub(sum_top, sum_low),
        i16x8_sub(diff_top, diff_low),
    ]
    .map(|row| i16x8_abs(across(row)));
    let dc_lanes = u16x8(0xFFFF, 0, 0, 0, 0xFFFF, 0, 0, 0);
    let ac = u16x8_max(
        u16x8_max(v128_andnot(first, dc_lanes), rest[0]),
        u16x8_max(rest[1], rest[2]),
    );
    [
        u16x8_max(peaks[0], v128_and(first, dc_lanes)),
        u16x8_max(peaks[1], ac),
    ]
}

/// The largest unsigned 16-bit lane.
#[target_feature(enable = "simd128")]
#[inline]
fn largest_lane(v: v128) -> u16 {
    let halves = u16x8_max(v, i16x8_shuffle::<4, 5, 6, 7, 0, 1, 2, 3>(v, v));
    let pairs = u16x8_max(
        halves,
        i16x8_shuffle::<2, 3, 0, 1, 2, 3, 0, 1>(halves, halves),
    );
    u16x8_extract_lane::<0>(pairs).max(u16x8_extract_lane::<1>(pairs))
}

/// SIMD128: two cells a step, then one.
///
/// # Safety
///
/// The module's kernel contract.
#[target_feature(enable = "simd128")]
pub(crate) unsafe fn row_peaks(
    src: &[u8],
    ss: usize,
    rf: &[u8],
    rs: usize,
    cells: usize,
) -> HadamardPeaks {
    let mut peaks = [u16x8_splat(0); 2];
    let mut cell = 0;
    while cell < cells {
        let step = (cells - cell).min(STEP_CELLS);
        // SAFETY: cells `cell..cell + step` are inside the row, eight rows
        // deep, in both slices.
        let rows = unsafe {
            let ours = (src.as_ptr().add(CELL * cell), ss);
            let theirs = (rf.as_ptr().add(CELL * cell), rs);
            let row = |y| i16x8_sub(half_row(ours, y, step), half_row(theirs, y, step));
            [row(0), row(1), row(2), row(3)]
        };
        peaks = fold(rows, peaks);
        cell += step;
    }
    HadamardPeaks {
        dc: largest_lane(peaks[0]),
        ac: largest_lane(peaks[1]),
    }
}
