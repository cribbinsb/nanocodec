//! NEON half-resolution Hadamard peaks (module docs: `hadamard_peaks`).
//!
//! A 16-byte load of each row is two cells: a pairwise widening add sums
//! each horizontal pair, two rows add to the box sums and a rounding shift
//! gives the half level's samples, two tiles of four 16-bit lanes a
//! register. The vertical butterflies run across the four half rows; each
//! horizontal stage is a lane reversal inside the tile and one
//! multiply-accumulate by the stage's signs, so a tile's coefficients stay
//! in its own four lanes with the DC in the first lane of the first row.

use core::arch::aarch64::{
    int16x8_t, uint16x8_t, vabsq_s16, vaddq_s16, vaddq_u16, vandq_u16, vbicq_u16, vcombine_u8,
    vdup_n_u8, vdupq_n_u16, vld1_u8, vld1q_s16, vld1q_u8, vld1q_u16, vmaxq_u16, vmaxvq_u16,
    vmlaq_s16, vpaddlq_u8, vreinterpretq_s16_s32, vreinterpretq_s16_u16, vreinterpretq_s32_s16,
    vreinterpretq_u16_s16, vrev32q_s16, vrev64q_s32, vrshrq_n_u16, vsubq_s16,
};

use super::{CELL, HadamardPeaks};

/// Cells of one 16-byte step.
const STEP_CELLS: usize = 2;
/// The signs of the first and second horizontal stage, a tile's four
/// lanes twice.
const STAGE_1_SIGNS: [i16; 8] = [1, -1, 1, -1, 1, -1, 1, -1];
const STAGE_2_SIGNS: [i16; 8] = [1, 1, -1, -1, 1, 1, -1, -1];
/// The DC lane of each tile: its first.
const DC_LANES: [u16; 8] = [0xFFFF, 0, 0, 0, 0xFFFF, 0, 0, 0];

/// Half-level row `y` of `cells` (1 or 2) cells at `plane`: the rounded
/// 2x2 means of its rows `2y` and `2y + 1`; the lanes past the cells are
/// zero.
///
/// # Safety
///
/// Rows `2y` and `2y + 1` hold `8 * cells` readable bytes at the pointer.
#[target_feature(enable = "neon")]
#[inline]
unsafe fn half_row((plane, stride): (*const u8, usize), y: usize, cells: usize) -> int16x8_t {
    let load = |row: *const u8| {
        // SAFETY: the caller covers 16 bytes of the row for two cells and
        // 8 for one.
        unsafe {
            if cells == STEP_CELLS {
                vld1q_u8(row)
            } else {
                vcombine_u8(vld1_u8(row), vdup_n_u8(0))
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
    let boxes = vaddq_u16(vpaddlq_u8(top), vpaddlq_u8(bottom));
    vreinterpretq_s16_u16(vrshrq_n_u16::<2>(boxes))
}

/// The horizontal 4-point transform of each tile's four lanes.
#[target_feature(enable = "neon")]
#[inline]
fn across(v: int16x8_t) -> int16x8_t {
    // SAFETY: the sign tables hold eight lanes.
    let (first, second) = unsafe {
        (
            vld1q_s16(STAGE_1_SIGNS.as_ptr()),
            vld1q_s16(STAGE_2_SIGNS.as_ptr()),
        )
    };
    // (x0 + x1, x0 - x1, x2 + x3, x2 - x3)
    let pairs = vmlaq_s16(vrev32q_s16(v), v, first);
    let swapped = vreinterpretq_s16_s32(vrev64q_s32(vreinterpretq_s32_s16(pairs)));
    vmlaq_s16(swapped, pairs, second)
}

/// The magnitudes of two tiles' rows `d`, folded into `peaks`
/// (`[dc, ac]`).
#[target_feature(enable = "neon")]
#[inline]
fn fold(d: [int16x8_t; 4], peaks: [uint16x8_t; 2]) -> [uint16x8_t; 2] {
    let (sum_top, diff_top) = (vaddq_s16(d[0], d[1]), vsubq_s16(d[0], d[1]));
    let (sum_low, diff_low) = (vaddq_s16(d[2], d[3]), vsubq_s16(d[2], d[3]));
    let magnitudes = |row| vreinterpretq_u16_s16(vabsq_s16(across(row)));
    let first = magnitudes(vaddq_s16(sum_top, sum_low));
    let rest = [
        vaddq_s16(diff_top, diff_low),
        vsubq_s16(sum_top, sum_low),
        vsubq_s16(diff_top, diff_low),
    ]
    .map(magnitudes);
    // SAFETY: the table holds eight lanes.
    let dc_lanes = unsafe { vld1q_u16(DC_LANES.as_ptr()) };
    let ac = vmaxq_u16(
        vmaxq_u16(vbicq_u16(first, dc_lanes), rest[0]),
        vmaxq_u16(rest[1], rest[2]),
    );
    [
        vmaxq_u16(peaks[0], vandq_u16(first, dc_lanes)),
        vmaxq_u16(peaks[1], ac),
    ]
}

/// NEON: two cells a step, then one.
///
/// # Safety
///
/// The module's kernel contract.
#[target_feature(enable = "neon")]
pub(crate) unsafe fn row_peaks(
    src: &[u8],
    ss: usize,
    rf: &[u8],
    rs: usize,
    cells: usize,
) -> HadamardPeaks {
    let mut peaks = [vdupq_n_u16(0); 2];
    let mut cell = 0;
    while cell < cells {
        let step = (cells - cell).min(STEP_CELLS);
        // SAFETY: cells `cell..cell + step` are inside the row, eight rows
        // deep, in both slices.
        let rows = unsafe {
            let ours = (src.as_ptr().add(CELL * cell), ss);
            let theirs = (rf.as_ptr().add(CELL * cell), rs);
            let row = |y| vsubq_s16(half_row(ours, y, step), half_row(theirs, y, step));
            [row(0), row(1), row(2), row(3)]
        };
        peaks = fold(rows, peaks);
        cell += step;
    }
    HadamardPeaks {
        dc: vmaxvq_u16(peaks[0]),
        ac: vmaxvq_u16(peaks[1]),
    }
}
