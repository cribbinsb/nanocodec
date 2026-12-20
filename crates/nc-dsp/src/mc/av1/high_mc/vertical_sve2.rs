//! Rolling four-row transposes and halfword dot products for a full vertical
//! filter, following dav1d 1.5.4's `mc16_sve.S` (BSD-2-Clause, `THIRD_PARTY.md`).

use core::arch::aarch64::{
    int16x8_t, uint8x16_t, uint8x16x2_t, vdupq_n_s16, vdupq_n_s64, vld1q_s16, vld1q_u8, vminq_u16,
    vqrshrun_high_n_s32, vqrshrun_n_s32, vqtbl2q_u8, vreinterpretq_s16_u8, vreinterpretq_s32_s16,
    vreinterpretq_s32_s64, vreinterpretq_u8_s32, vreinterpretq_u16_s16, vrshrn_high_n_s32,
    vrshrn_n_s32, vst1q_u16, vsubq_s16, vuzp1q_s32, vzip1q_s16, vzip1q_s32, vzip2q_s16, vzip2q_s32,
};

use crate::mc::av1::filter::AV1_FILTER_BEFORE;
use crate::simd::sve2::dot_halfwords;

const DROP_FIRST: [u8; 16] = [2, 3, 4, 5, 6, 7, 16, 17, 10, 11, 12, 13, 14, 15, 24, 25];
const APPEND_ROW: [[u8; 16]; 4] = [
    [2, 3, 4, 5, 6, 7, 16, 17, 10, 11, 12, 13, 14, 15, 18, 19],
    [2, 3, 4, 5, 6, 7, 20, 21, 10, 11, 12, 13, 14, 15, 22, 23],
    [2, 3, 4, 5, 6, 7, 24, 25, 10, 11, 12, 13, 14, 15, 26, 27],
    [2, 3, 4, 5, 6, 7, 28, 29, 10, 11, 12, 13, 14, 15, 30, 31],
];

#[inline(always)]
unsafe fn transpose4([a, b, c, d]: [int16x8_t; 4]) -> [uint8x16_t; 4] {
    // SAFETY: the caller enables NEON as part of the SVE2 tier.
    unsafe {
        let ab0 = vreinterpretq_s32_s16(vzip1q_s16(a, b));
        let ab1 = vreinterpretq_s32_s16(vzip2q_s16(a, b));
        let cd0 = vreinterpretq_s32_s16(vzip1q_s16(c, d));
        let cd1 = vreinterpretq_s32_s16(vzip2q_s16(c, d));
        [
            vreinterpretq_u8_s32(vzip1q_s32(ab0, cd0)),
            vreinterpretq_u8_s32(vzip2q_s32(ab0, cd0)),
            vreinterpretq_u8_s32(vzip1q_s32(ab1, cd1)),
            vreinterpretq_u8_s32(vzip2q_s32(ab1, cd1)),
        ]
    }
}

#[inline(always)]
unsafe fn row<const PUT: bool, const SHIFT: i32>(
    first: [uint8x16_t; 4],
    last: [uint8x16_t; 4],
    taps: int16x8_t,
    offset: int16x8_t,
) -> core::arch::aarch64::uint16x8_t {
    // SAFETY: each 64-bit lane accumulates four products at a time.
    // Eight AV1 tap products of samples up to 12 bits fit i32.
    unsafe {
        let sums: [_; 4] = core::array::from_fn(|i| {
            let lo = dot_halfwords::<0>(vdupq_n_s64(0), vreinterpretq_s16_u8(first[i]), taps);
            vreinterpretq_s32_s64(dot_halfwords::<1>(lo, vreinterpretq_s16_u8(last[i]), taps))
        });
        let lo = vuzp1q_s32(sums[0], sums[1]);
        let hi = vuzp1q_s32(sums[2], sums[3]);
        if PUT {
            let rounded = vqrshrun_high_n_s32::<SHIFT>(vqrshrun_n_s32::<SHIFT>(lo), hi);
            vminq_u16(rounded, vreinterpretq_u16_s16(offset))
        } else {
            let rounded = vrshrn_high_n_s32::<SHIFT>(vrshrn_n_s32::<SHIFT>(lo), hi);
            vreinterpretq_u16_s16(vsubq_s16(rounded, offset))
        }
    }
}

/// Evaluate the vertical filter in eight-column strips.
/// The destination holds u16 pixels for put or the bits of i16 for prep.
///
/// # Safety
/// The caller's dispatch table enables SVE2. Source rows include the AV1
/// top and bottom padding, and the destination covers the full rectangle.
// a..d: the four row-append shuffles, named as in dav1d's `mc16_sve.S`.
#[allow(clippy::many_single_char_names)]
#[inline(never)]
pub(super) unsafe fn filter<const PUT: bool, const SHIFT: i32>(
    (src, ss): (&[u16], usize),
    (dst, ds): (*mut u16, usize),
    (width, height): (usize, usize),
    taps: &[i16; 8],
    limit_or_bias: i16,
) {
    // SAFETY: the caller checks the padded window and destination. Every
    // row reads and writes exactly eight samples within its current strip.
    unsafe {
        let taps = vld1q_s16(taps.as_ptr());
        let mut skip = vld1q_u8(DROP_FIRST.as_ptr());
        let [mut a, mut b, mut c, mut d] = APPEND_ROW.map(|indices| vld1q_u8(indices.as_ptr()));
        // Keep the five shuffle vectors live across rows. Otherwise LLVM
        // rematerializes them as five constant loads in the row loop.
        core::arch::asm!(
            "// {skip:v} {a:v} {b:v} {c:v} {d:v}",
            skip = inout(vreg) skip, a = inout(vreg) a, b = inout(vreg) b,
            c = inout(vreg) c, d = inout(vreg) d,
            options(pure, nomem, nostack, preserves_flags),
        );
        let append = [a, b, c, d];
        let offset = vdupq_n_s16(limit_or_bias);
        for strip in 0..width / 8 {
            let x = 8 * strip;
            let src = src.as_ptr().add(AV1_FILTER_BEFORE + x).cast::<i16>();
            let dst = dst.add(x);
            let mut first = transpose4(core::array::from_fn(|i| vld1q_s16(src.add(i * ss))));
            let mut last = transpose4(core::array::from_fn(|i| vld1q_s16(src.add((i + 4) * ss))));

            for y in 0..height - 1 {
                vst1q_u16(
                    dst.add(y * ds),
                    row::<PUT, SHIFT>(first, last, taps, offset),
                );
                let next = vld1q_u8(src.add((y + 8) * ss).cast());
                for i in 0..4 {
                    first[i] = vqtbl2q_u8(uint8x16x2_t(first[i], last[i]), skip);
                    last[i] = vqtbl2q_u8(uint8x16x2_t(last[i], next), append[i]);
                }
            }
            vst1q_u16(
                dst.add((height - 1) * ds),
                row::<PUT, SHIFT>(first, last, taps, offset),
            );
        }
    }
}
