//! dav1d 1.5.4 `mc_dotprod.S` vertical schedule: two transposed four-row
//! groups per four columns, SDOT, then TBL2 to retain three rows and append
//! the next. BSD-2-Clause, VideoLAN/dav1d authors; see `THIRD_PARTY.md`.
//! Exact four/eight/sixteen-byte reads preserve nc-dsp's unpadded contract.

#![allow(
    clippy::inline_always,
    reason = "keep register shuffles in the ISA loop"
)]

use super::{Output, TAP_CENTRE, short_dot_taps};
use crate::mc::neon_dotprod::{DOT_PIXEL_BIAS, dot_lane, transpose_four_rows, unsigned_dot_lane};
use core::arch::aarch64::{
    uint8x16_t, uint8x16x2_t, vcombine_u8, vcreate_u8, vdupq_n_s32, vdupq_n_u8, veorq_u8, vld1_u8,
    vld1q_s16, vld1q_u8, vmovn_s16, vqtbl2q_u8, vreinterpretq_s8_u8, vreinterpretq_s16_s32,
    vuzp1q_s16,
};

/// Shift one row within each transposed four-column group.
const SHIFT: [u8; 16] = [1, 2, 3, 16, 5, 6, 7, 20, 9, 10, 11, 24, 13, 14, 15, 28];
/// The new row is untransposed; each group selects its four columns.
const APPEND: [[u8; 16]; 4] = [
    [1, 2, 3, 16, 5, 6, 7, 17, 9, 10, 11, 18, 13, 14, 15, 19],
    [1, 2, 3, 20, 5, 6, 7, 21, 9, 10, 11, 22, 13, 14, 15, 23],
    [1, 2, 3, 24, 5, 6, 7, 25, 9, 10, 11, 26, 13, 14, 15, 27],
    [1, 2, 3, 28, 5, 6, 7, 29, 9, 10, 11, 30, 13, 14, 15, 31],
];

#[inline(always)]
unsafe fn load<const W: usize>(src: *const u8) -> uint8x16_t {
    // SAFETY: the parent validated W readable pixels at this row/column.
    unsafe {
        if W >= 16 {
            vld1q_u8(src)
        } else {
            let row = if W == 4 {
                vcreate_u8(u64::from(src.cast::<u32>().read_unaligned()))
            } else {
                vld1_u8(src)
            };
            vcombine_u8(row, row)
        }
    }
}

/// Load and transpose four rows, shifting the pixel origin only for SDOT.
#[inline(always)]
unsafe fn read_four_rows<const W: usize, const I8MM: bool>(
    src: *const u8,
    ss: usize,
) -> [uint8x16_t; 4] {
    // SAFETY: the caller validated four rows of W pixels and enables NEON.
    unsafe {
        let rows = [
            load::<W>(src),
            load::<W>(src.add(ss)),
            load::<W>(src.add(2 * ss)),
            load::<W>(src.add(3 * ss)),
        ];
        if I8MM {
            transpose_four_rows::<false>(rows)
        } else {
            transpose_four_rows::<true>(rows)
        }
    }
}

/// Eight signed-byte coefficients sum to 64. The SDOT entry restores the
/// shifted pixel origin in its initial accumulator. USDOT uses the source
/// bytes directly as in libaom v3.15.3's `av1_convolve_y_sr_neon_i8mm`.
#[inline]
#[target_feature(enable = "neon,dotprod")]
pub(super) unsafe fn filter<const W: usize, O: Output, const I8MM: bool>(
    src: *const u8,
    ss: usize,
    h: usize,
    taps: &[i16; 8],
    out: &mut O,
) {
    if h == 0 {
        return;
    }
    let groups = W.min(16) / 4;
    // SAFETY: the parent validated h+7 source rows and every output row.
    // The coefficients fit signed bytes and the caller checked I8MM
    // whenever that form is selected.
    unsafe {
        let coefficients = vmovn_s16(vld1q_s16(taps.as_ptr()));
        let bias = vdupq_n_s32(if I8MM { 0 } else { DOT_PIXEL_BIAS });
        let shift = vld1q_u8(SHIFT.as_ptr());
        let mut append = [shift; 4];
        for g in 0..groups {
            append[g] = vld1q_u8(APPEND[g].as_ptr());
        }
        for col in (0..W).step_by(W.min(16)) {
            let origin = src.add(TAP_CENTRE + col);
            let mut first = read_four_rows::<W, I8MM>(origin, ss);
            let mut last = read_four_rows::<W, I8MM>(origin.add(4 * ss), ss);
            for row in 0..h {
                let mut sums = [bias; 4];
                for g in 0..groups {
                    sums[g] = if I8MM {
                        let low = unsigned_dot_lane::<0>(bias, first[g], coefficients);
                        unsigned_dot_lane::<1>(low, last[g], coefficients)
                    } else {
                        let low = dot_lane::<0>(bias, vreinterpretq_s8_u8(first[g]), coefficients);
                        dot_lane::<1>(low, vreinterpretq_s8_u8(last[g]), coefficients)
                    };
                }
                let low = vuzp1q_s16(
                    vreinterpretq_s16_s32(sums[0]),
                    vreinterpretq_s16_s32(sums[1]),
                );
                out.vertical(row, col, low);
                if W >= 16 {
                    let high = vuzp1q_s16(
                        vreinterpretq_s16_s32(sums[2]),
                        vreinterpretq_s16_s32(sums[3]),
                    );
                    out.vertical(row, col + 8, high);
                }
                // Avoid dav1d's padded-read assumption at the final row.
                if row + 1 < h {
                    let next = load::<W>(origin.add((row + 8) * ss));
                    let next = if I8MM {
                        next
                    } else {
                        veorq_u8(next, vdupq_n_u8(128))
                    };
                    for g in 0..groups {
                        first[g] = vqtbl2q_u8(uint8x16x2_t(first[g], last[g]), shift);
                        last[g] = vqtbl2q_u8(uint8x16x2_t(last[g], next), append[g]);
                    }
                }
            }
        }
    }
}

#[inline(always)]
unsafe fn transposed_4x4<const I8MM: bool>(origin: *const u8, ss: usize) -> uint8x16_t {
    // SAFETY: the caller validated four input rows and enables NEON.
    unsafe { read_four_rows::<4, I8MM>(origin, ss)[0] }
}

#[inline(always)]
unsafe fn dot_group<const I8MM: bool, const LANE: usize>(
    sum: core::arch::aarch64::int32x4_t,
    pixels: uint8x16_t,
    coeff: core::arch::aarch64::int8x8_t,
) -> core::arch::aarch64::int32x4_t {
    // SAFETY: the caller enables the selected dot instruction.
    unsafe {
        if I8MM {
            unsigned_dot_lane::<LANE>(sum, pixels, coeff)
        } else {
            dot_lane::<LANE>(sum, vreinterpretq_s8_u8(pixels), coeff)
        }
    }
}

/// The four-line AV1 filter uses only the middle four taps. Transpose the
/// first four rows once, append three rows, and dot one group per output.
#[inline]
#[target_feature(enable = "neon,dotprod")]
pub(super) unsafe fn short_4x4<O: Output, const I8MM: bool>(
    src: *const u8,
    ss: usize,
    taps: &[i16; 8],
    out: &mut O,
) {
    let sign = vdupq_n_u8(128);
    let bias = vdupq_n_s32(O::VERTICAL_PAIR_BIAS + if I8MM { 0 } else { DOT_PIXEL_BIAS });
    // SAFETY: the caller validated all seven input and four output rows,
    // and selected the dot-product ISA.
    unsafe {
        let coeff = short_dot_taps(taps);
        let append = vld1q_u8(APPEND[0].as_ptr());
        let origin = src.add(2 * ss + TAP_CENTRE);
        let mut window = transposed_4x4::<I8MM>(origin, ss);
        let sums: [_; 4] = std::array::from_fn(|row| {
            if row != 0 {
                let last = load::<4>(origin.add((row + 3) * ss));
                let last = if I8MM { last } else { veorq_u8(last, sign) };
                window = vqtbl2q_u8(uint8x16x2_t(window, last), append);
            }
            dot_group::<I8MM, 0>(bias, window, coeff)
        });
        for row in [0, 2] {
            let packed = vuzp1q_s16(
                vreinterpretq_s16_s32(sums[row]),
                vreinterpretq_s16_s32(sums[row + 1]),
            );
            out.short_pair(row, packed);
        }
    }
}

/// Four-wide rolling dot pairs follow the four-wide vertical loop in dav1d's
/// `mc_dotprod.S`. The last pair reads only the row it needs.
#[inline]
#[target_feature(enable = "neon,dotprod")]
pub(super) unsafe fn paired_4x_n<O: Output, const I8MM: bool>(
    src: *const u8,
    ss: usize,
    h: usize,
    taps: &[i16; 8],
    out: &mut O,
) {
    use core::arch::aarch64::vshrn_n_s16;
    let sign = vdupq_n_u8(128);
    let bias = vdupq_n_s32(O::VERTICAL_PAIR_BIAS + if I8MM { 0 } else { DOT_PIXEL_BIAS });
    // SAFETY: the caller validated the h+7 rows and width-four output.
    // Any new byte row comes from exactly four source samples.
    unsafe {
        let coeff = vshrn_n_s16::<1>(vld1q_s16(taps.as_ptr()));
        let shift = vld1q_u8(SHIFT.as_ptr());
        let append = vld1q_u8(APPEND[0].as_ptr());
        let origin = src.add(TAP_CENTRE);
        let mut first = transposed_4x4::<I8MM>(origin, ss);
        let mut last = transposed_4x4::<I8MM>(origin.add(4 * ss), ss);
        for row in (0..h).step_by(2) {
            let next = origin.add((row + 8) * ss);
            let a = dot_group::<I8MM, 0>(bias, first, coeff);
            let a = dot_group::<I8MM, 1>(a, last, coeff);
            let extra = load::<4>(next);
            let extra = if I8MM { extra } else { veorq_u8(extra, sign) };
            let second = vqtbl2q_u8(uint8x16x2_t(first, last), shift);
            let penultimate = vqtbl2q_u8(uint8x16x2_t(last, extra), append);
            let b = dot_group::<I8MM, 0>(bias, second, coeff);
            let b = dot_group::<I8MM, 1>(b, penultimate, coeff);
            let packed = vuzp1q_s16(vreinterpretq_s16_s32(a), vreinterpretq_s16_s32(b));
            out.short_pair(row, packed);
            if row + 2 < h {
                let extra = load::<4>(next.add(ss));
                let extra = if I8MM { extra } else { veorq_u8(extra, sign) };
                first = vqtbl2q_u8(uint8x16x2_t(second, penultimate), shift);
                last = vqtbl2q_u8(uint8x16x2_t(penultimate, extra), append);
            }
        }
    }
}
