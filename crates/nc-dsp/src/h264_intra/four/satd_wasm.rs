//! All nine H.264 4×4 intra costs in one call, WebAssembly SIMD128 (module
//! docs of `four`: one mode per 16-bit lane, one register per sample
//! position), as the NEON kernel: one gathered byte vector holds positions
//! `k` and `k + 8`, and sixteen registers hold the block. `i8x16.swizzle`
//! reads 16 bytes, so the gather ORs one swizzle per source table (an index
//! past a table's 16 bytes yields zero).

#![allow(
    clippy::inline_always,
    reason = "helpers inlined into the target-feature kernels"
)]

use core::arch::wasm32::{
    i8x16_shuffle, i8x16_swizzle, i16x8_abs, i16x8_add, i16x8_max, i16x8_shuffle, i16x8_splat,
    i16x8_sub, i32x4_add, u8x16_splat, u16x8_extend_high_u8x16, u16x8_extend_low_u8x16,
    u32x4_extadd_pairwise_u16x8, u32x4_extend_high_u16x8, u32x4_extend_low_u16x8,
    u32x4_extract_lane, v128, v128_load, v128_or, v128_store,
};

use super::{COUNT, LANE_SOURCES, LANES, PositionLanes, hadamard_two_rows, mode_order};

/// Sample positions of a block.
const POSITIONS: usize = 16;
/// Positions in each half (rows 0–1, rows 2–3).
const HALF: usize = POSITIONS / 2;
/// Source tables of the gather: the line, the pairs, the triples.
const TABLES: usize = 3;
/// A swizzle index that yields zero.
const ZERO: u8 = 0x80;

/// Swizzle indices per table of register pair `k`: position `k` in the low
/// eight bytes, `k + 8` in the high eight, one byte per lane mode.
const GATHER: [[[u8; 16]; TABLES]; HALF] = {
    let mut masks = [[[ZERO; 16]; TABLES]; HALF];
    let mut k = 0;
    while k < HALF {
        let mut b = 0;
        while b < 16 {
            let index = LANE_SOURCES[b % LANES][k + HALF * (b / LANES)];
            masks[k][(index / 16) as usize][b] = index % 16;
            b += 1;
        }
        k += 1;
    }
    masks
};

/// Swizzle indices that repeat the source sample of each gathered byte.
const SOURCE: [[u8; 16]; HALF] = {
    let mut masks = [[0; 16]; HALF];
    let mut k = 0;
    while k < HALF {
        let mut b = 0;
        while b < 16 {
            masks[k][b] = (k + HALF * (b / LANES)) as u8;
            b += 1;
        }
        k += 1;
    }
    masks
};

#[inline(always)]
fn load(bytes: &[u8]) -> v128 {
    // SAFETY: the slice is indexed to 16 readable bytes first.
    unsafe { v128_load(bytes[..16].as_ptr().cast()) }
}

/// `pred − src` of the low (`high` false) or high eight bytes, widened.
#[inline(always)]
fn difference(pred: v128, src: v128, high: bool) -> v128 {
    if high {
        i16x8_sub(u16x8_extend_high_u8x16(pred), u16x8_extend_high_u8x16(src))
    } else {
        i16x8_sub(u16x8_extend_low_u8x16(pred), u16x8_extend_low_u8x16(src))
    }
}

impl PositionLanes for v128 {
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        i16x8_add(self, other)
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        i16x8_sub(self, other)
    }
}

/// The sum of the eight 16-bit lanes.
#[inline(always)]
fn lane_sum(v: v128) -> u32 {
    let words = u32x4_extadd_pairwise_u16x8(v);
    let words = i32x4_add(
        words,
        i8x16_shuffle::<8, 9, 10, 11, 12, 13, 14, 15, 0, 1, 2, 3, 4, 5, 6, 7>(words, words),
    );
    let words = i32x4_add(
        words,
        i8x16_shuffle::<4, 5, 6, 7, 0, 1, 2, 3, 12, 13, 14, 15, 8, 9, 10, 11>(words, words),
    );
    u32x4_extract_lane::<0>(words)
}

/// The SATD of the constant prediction `dc`, as the NEON kernel's: the y
/// stages between rows, the first x stage by lane shuffles, the second as
/// a max.
#[inline(always)]
fn dc_cost(src: v128, dc: u8) -> u32 {
    let dc = u8x16_splat(dc);
    let upper = difference(src, dc, false);
    let lower = difference(src, dc, true);
    let (sum, diff) = (i16x8_add(upper, lower), i16x8_sub(upper, lower));
    let even = i16x8_shuffle::<0, 1, 2, 3, 8, 9, 10, 11>(sum, diff);
    let odd = i16x8_shuffle::<4, 5, 6, 7, 12, 13, 14, 15>(sum, diff);
    let (rows_even, rows_odd) = (i16x8_add(even, odd), i16x8_sub(even, odd));
    let (left_pairs, right_pairs) = (
        i16x8_shuffle::<0, 8, 2, 10, 4, 12, 6, 14>(rows_even, rows_odd),
        i16x8_shuffle::<1, 9, 3, 11, 5, 13, 7, 15>(rows_even, rows_odd),
    );
    let (sums, differences) = (
        i16x8_abs(i16x8_add(left_pairs, right_pairs)),
        i16x8_abs(i16x8_sub(left_pairs, right_pairs)),
    );
    // Pair lanes 0-1 with 2-3 of each group of four.
    let first = i16x8_shuffle::<0, 1, 8, 9, 4, 5, 12, 13>(sums, differences);
    let second = i16x8_shuffle::<2, 3, 10, 11, 6, 7, 14, 15>(sums, differences);
    lane_sum(i16x8_max(first, second))
}

/// The nine costs in mode order (`four::SatdAllFn`).
#[target_feature(enable = "simd128")]
pub(super) unsafe fn satd_all(
    src: &[u8; 16],
    line: &[u8; 16],
    table: &[u8; 32],
    dc: u8,
) -> [u32; COUNT as usize] {
    let tables = [load(line), load(&table[..16]), load(&table[16..])];
    let source = load(src);
    let (mut upper, mut lower) = ([i16x8_splat(0); HALF], [i16x8_splat(0); HALF]);
    for k in 0..HALF {
        let [from_line, from_pairs, from_triples] = &GATHER[k];
        let pred = v128_or(
            v128_or(
                i8x16_swizzle(tables[0], load(from_line)),
                i8x16_swizzle(tables[1], load(from_pairs)),
            ),
            i8x16_swizzle(tables[2], load(from_triples)),
        );
        let beside = i8x16_swizzle(source, load(&SOURCE[k]));
        upper[k] = difference(pred, beside, false);
        lower[k] = difference(pred, beside, true);
    }
    // `upper[k]` holds position k = 4y + x of rows 0–1, `lower[k]` of rows
    // 2–3; the y stage across them is the max of magnitudes.
    let (upper, lower) = (hadamard_two_rows(upper), hadamard_two_rows(lower));
    let mut sum = i16x8_splat(0);
    for k in 0..HALF {
        sum = i16x8_add(sum, i16x8_max(i16x8_abs(upper[k]), i16x8_abs(lower[k])));
    }
    let mut lanes = [0u32; LANES];
    // SAFETY: `lanes` holds two vectors of four words.
    unsafe {
        v128_store(lanes.as_mut_ptr().cast(), u32x4_extend_low_u16x8(sum));
        v128_store(
            lanes.as_mut_ptr().add(4).cast(),
            u32x4_extend_high_u16x8(sum),
        );
    }
    mode_order(lanes, dc_cost(source, dc))
}
