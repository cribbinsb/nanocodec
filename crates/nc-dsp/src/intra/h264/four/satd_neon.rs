//! All nine H.264 4×4 intra costs in one call, NEON (module docs of
//! `four`: one mode per 16-bit lane, one register per sample position).
//!
//! One `tbl` over the 48-byte source gathers two positions' predictions,
//! `k` and `k + 8`, and `usubl` widens them against the source in the same
//! step. Sixteen registers then hold the block: positions 0–7 (rows 0–1)
//! and 8–15 (rows 2–3), every butterfly between registers.

#![allow(
    clippy::inline_always,
    reason = "helpers inlined into the target-feature kernels"
)]

use core::arch::aarch64::{
    int16x8_t, uint8x16x3_t, vabsq_s16, vaddq_s16, vaddq_u16, vaddvq_u16, vcombine_s16, vdupq_n_u8,
    vdupq_n_u16, vget_high_s16, vget_low_s16, vget_low_u8, vget_low_u16, vld1q_u8, vmaxq_s16,
    vmovl_high_u16, vmovl_u16, vqtbl1q_u8, vqtbl3q_u8, vreinterpretq_s16_s32,
    vreinterpretq_s16_u16, vreinterpretq_s32_s16, vreinterpretq_u16_s16, vst1q_u32, vsubl_high_u8,
    vsubl_u8, vsubq_s16, vtrn1q_s16, vtrn1q_s32, vtrn2q_s16, vtrn2q_s32,
};

use super::{COUNT, LANE_SOURCES, LANES, PositionLanes, hadamard_two_rows, mode_order};

/// Sample positions of a block.
const POSITIONS: usize = 16;
/// Positions in each half (rows 0–1, rows 2–3).
const HALF: usize = POSITIONS / 2;

/// `tbl` indices of register pair `k`: position `k` in the low eight bytes,
/// `k + 8` in the high eight, one byte per lane mode.
const GATHER: [[u8; 16]; HALF] = {
    let mut masks = [[0; 16]; HALF];
    let mut k = 0;
    while k < HALF {
        let mut b = 0;
        while b < 16 {
            masks[k][b] = LANE_SOURCES[b % LANES][k + HALF * (b / LANES)];
            b += 1;
        }
        k += 1;
    }
    masks
};

/// `tbl` indices that repeat the source sample of each gathered byte.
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
fn load(bytes: &[u8]) -> core::arch::aarch64::uint8x16_t {
    // SAFETY: the slice is indexed to 16 readable bytes first; NEON is
    // enabled in the caller.
    unsafe { vld1q_u8(bytes[..16].as_ptr()) }
}

impl PositionLanes for int16x8_t {
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: only called from the NEON kernel below.
        unsafe { vaddq_s16(self, other) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: only called from the NEON kernel below.
        unsafe { vsubq_s16(self, other) }
    }
}

/// The SATD of the constant prediction `dc`: the y stages between rows,
/// the first x stage by lane transposes, the second as a max.
#[inline(always)]
fn dc_cost(src: core::arch::aarch64::uint8x16_t, dc: u8) -> u32 {
    // SAFETY: NEON is enabled in the caller.
    unsafe {
        let dc = vdupq_n_u8(dc);
        let upper = vreinterpretq_s16_u16(vsubl_u8(vget_low_u8(src), vget_low_u8(dc)));
        let lower = vreinterpretq_s16_u16(vsubl_high_u8(src, dc));
        let (sum, difference) = (vaddq_s16(upper, lower), vsubq_s16(upper, lower));
        let even = vcombine_s16(vget_low_s16(sum), vget_low_s16(difference));
        let odd = vcombine_s16(vget_high_s16(sum), vget_high_s16(difference));
        let (rows_even, rows_odd) = (vaddq_s16(even, odd), vsubq_s16(even, odd));
        let (left_pairs, right_pairs) = (
            vtrn1q_s16(rows_even, rows_odd),
            vtrn2q_s16(rows_even, rows_odd),
        );
        let sums = vreinterpretq_s32_s16(vabsq_s16(vaddq_s16(left_pairs, right_pairs)));
        let differences = vreinterpretq_s32_s16(vabsq_s16(vsubq_s16(left_pairs, right_pairs)));
        let max = vmaxq_s16(
            vreinterpretq_s16_s32(vtrn1q_s32(sums, differences)),
            vreinterpretq_s16_s32(vtrn2q_s32(sums, differences)),
        );
        u32::from(vaddvq_u16(vreinterpretq_u16_s16(max)))
    }
}

/// The nine costs in mode order (`four::SatdAllFn`).
#[target_feature(enable = "neon")]
pub(super) unsafe fn satd_all(
    src: &[u8; 16],
    line: &[u8; 16],
    table: &[u8; 32],
    dc: u8,
) -> [u32; COUNT as usize] {
    let tables = uint8x16x3_t(load(line), load(&table[..16]), load(&table[16..]));
    let source = load(src);
    let zero = vreinterpretq_s16_u16(vdupq_n_u16(0));
    let (mut upper, mut lower) = ([zero; HALF], [zero; HALF]);
    for k in 0..HALF {
        let pred = vqtbl3q_u8(tables, load(&GATHER[k]));
        let beside = vqtbl1q_u8(source, load(&SOURCE[k]));
        upper[k] = vreinterpretq_s16_u16(vsubl_u8(vget_low_u8(pred), vget_low_u8(beside)));
        lower[k] = vreinterpretq_s16_u16(vsubl_high_u8(pred, beside));
    }
    // `upper[k]` holds position k = 4y + x of rows 0–1, `lower[k]` of rows
    // 2–3; the y stage across them is the max of magnitudes.
    let (upper, lower) = (hadamard_two_rows(upper), hadamard_two_rows(lower));
    let mut sum = vdupq_n_u16(0);
    for k in 0..HALF {
        let max = vmaxq_s16(vabsq_s16(upper[k]), vabsq_s16(lower[k]));
        sum = vaddq_u16(sum, vreinterpretq_u16_s16(max));
    }
    let mut lanes = [0u32; LANES];
    // SAFETY: `lanes` holds two vectors of four words.
    unsafe {
        vst1q_u32(lanes.as_mut_ptr(), vmovl_u16(vget_low_u16(sum)));
        vst1q_u32(lanes.as_mut_ptr().add(4), vmovl_high_u16(sum));
    }
    mode_order(lanes, dc_cost(source, dc))
}
