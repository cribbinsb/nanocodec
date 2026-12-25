//! SIMD128 AV1 and AV2 warp, the byte kernel of its family (`warp_avx2`,
//! `warp_neon`; dav1d 1.5.4 `warp_affine_8x8_8bpc_neon`, `src/arm/64/mc.S`,
//! BSD-2-Clause, see `THIRD_PARTY.md`).
//!
//! Every output sample has its own filter, so both passes transpose the
//! filters of a row of outputs rather than sum each product horizontally,
//! which SIMD128 has no instruction for:
//!
//! - horizontally by single taps. A sum of bytes times taps lies within
//!   `-47 * 255 ..= 175 * 255`, too wide for a signed word but not for an
//!   unsigned one from [`BIAS`] up, so words that wrap hold it exactly
//!   (asserted beside it). Unlike NEON's centred samples this needs no
//!   byte shuffles, whose constants the engines build again at every use;
//! - vertically by pairs of taps, for the word-pair multiply-add into 32
//!   bits over interleaved intermediate rows. The bias is still in those:
//!   every filter sums to 128, so one constant takes it out.

#![allow(unsafe_code, clippy::inline_always)]

use core::arch::wasm32::{
    i8x16_shuffle, i16x8_add, i16x8_extend_high_i8x16, i16x8_extend_low_i8x16,
    i16x8_load_extend_u8x8, i16x8_mul, i16x8_narrow_i32x4, i16x8_shuffle, i16x8_splat, i32x4_add,
    i32x4_dot_i16x8, i32x4_shr, i32x4_shuffle, i32x4_splat, u8x16_narrow_i16x8, u16x8_shr, v128,
    v128_load, v128_load64_lane, v128_load64_zero, v128_store, v128_store64_lane,
};

use super::warp::{PHASE_ROUND, PHASE_SHIFT, WARPED_FILTERS, warp_filter_index};
use super::warp_kernels::{WARP_BLOCK, WINDOW_SIDE, WINDOW_STRIDE, WarpOut, WarpPhases};
use super::{FILTER_BITS, INTER_ROUND0};
use crate::av2_dec::mc_tables::WARP_FILTER;

/// Filter taps.
const TAPS: usize = 8;
/// Added to a horizontal sum to keep it within an unsigned word (a multiple
/// of its rounding's step).
const BIAS: i32 = 1 << 14;
/// The bias in a rounded horizontal sum.
const ROUNDED_BIAS: i32 = BIAS >> INTER_ROUND0;
/// Most bits of the second rounding ([`super::warp_kernels::WarpFn`]).
const MAX_ROUND1: u32 = 11;
/// Half of the horizontal rounding's step.
const HORIZONTAL_HALF: i32 = 1 << (INTER_ROUND0 - 1);

/// The kernel's lanes hold every sum of 8-bit samples under `filters`: the
/// biased horizontal sums in an unsigned word, once rounded in a signed one,
/// and the vertical sums of those in 32 bits, before and after the bias and
/// the largest second rounding.
const fn assert_sums_fit(filters: &[[i8; TAPS]]) {
    let mut phase = 0;
    while phase < filters.len() {
        let (mut up, mut down) = (0, 0);
        let mut tap = 0;
        while tap < TAPS {
            let weight = filters[phase][tap] as i32;
            if weight > 0 {
                up += weight;
            } else {
                down -= weight;
            }
            tap += 1;
        }
        // The bias comes out as one constant.
        assert!(up - down == 1 << FILTER_BITS);
        let sample = u8::MAX as i32;
        assert!(BIAS + HORIZONTAL_HALF - sample * down >= 0);
        let highest = BIAS + HORIZONTAL_HALF + sample * up;
        assert!(highest <= u16::MAX as i32);
        let row = highest >> INTER_ROUND0;
        assert!(row <= i16::MAX as i32);
        let offset = ((ROUNDED_BIAS as i64) << FILTER_BITS) + (1 << (MAX_ROUND1 - 1));
        assert!(row as i64 * (up + down) as i64 + offset <= i32::MAX as i64);
        phase += 1;
    }
}

const _: () = {
    assert!(BIAS % (1 << INTER_ROUND0) == 0);
    assert_sums_fit(&WARPED_FILTERS);
    assert_sums_fit(&WARP_FILTER);
};

/// The filters of the outputs `0 .. 8` of one row, output `c` at phase
/// `start + c * step`, two in a register: `c` low and `c + 4` high.
///
/// # Safety
///
/// `filter` must accept each of those phases.
#[inline(always)]
unsafe fn filters(
    (start, step): (i32, i32),
    filter: impl Fn(i32) -> &'static [i8; TAPS],
) -> [v128; 4] {
    core::array::from_fn(|c| {
        let phase = start + c as i32 * step;
        let (low, high) = (filter(phase), filter(phase + 4 * step));
        // SAFETY: each filter is eight readable bytes.
        unsafe {
            let low = v128_load64_zero(low.as_ptr().cast());
            v128_load64_lane::<1>(low, high.as_ptr().cast())
        }
    })
}

/// The low and high halves of `a` and `b` interleaved by bytes, words and
/// double words.
#[inline(always)]
fn zip_bytes(a: v128, b: v128) -> (v128, v128) {
    (
        i8x16_shuffle::<0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23>(a, b),
        i8x16_shuffle::<8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31>(a, b),
    )
}

#[inline(always)]
fn zip_words(a: v128, b: v128) -> (v128, v128) {
    (
        i16x8_shuffle::<0, 8, 1, 9, 2, 10, 3, 11>(a, b),
        i16x8_shuffle::<4, 12, 5, 13, 6, 14, 7, 15>(a, b),
    )
}

#[inline(always)]
fn zip_doubles(a: v128, b: v128) -> (v128, v128) {
    (
        i32x4_shuffle::<0, 4, 1, 5>(a, b),
        i32x4_shuffle::<2, 6, 3, 7>(a, b),
    )
}

/// [`filters`] by tap: register `t` holds tap `2t` of outputs `0 .. 8` low
/// and tap `2t + 1` high.
#[inline(always)]
fn by_tap(f: [v128; 4]) -> [v128; 4] {
    // The outputs in twos, fours and eights.
    let ((c01, c45), (c23, c67)) = (zip_bytes(f[0], f[1]), zip_bytes(f[2], f[3]));
    let ((early_low, late_low), (early_high, late_high)) =
        (zip_words(c01, c23), zip_words(c45, c67));
    let (t01, t23) = zip_doubles(early_low, early_high);
    let (t45, t67) = zip_doubles(late_low, late_high);
    [t01, t23, t45, t67]
}

/// [`filters`] by pair of taps: for outputs `0 .. 4` (first) and `4 .. 8`,
/// register `p` holds taps `2p, 2p + 1` of each output, as words.
#[inline(always)]
fn by_tap_pair(f: [v128; 4]) -> [[v128; TAPS / 2]; 2] {
    let ((c01, c45), (c23, c67)) = (zip_words(f[0], f[1]), zip_words(f[2], f[3]));
    [zip_doubles(c01, c23), zip_doubles(c45, c67)].map(|(early, late)| {
        [
            i16x8_extend_low_i8x16(early),
            i16x8_extend_high_i8x16(early),
            i16x8_extend_low_i8x16(late),
            i16x8_extend_high_i8x16(late),
        ]
    })
}

/// One row of the horizontal pass over the samples of `row`, [`BIAS`]ed,
/// whose outputs `0 .. 8` have the filters `taps` ([`by_tap`]).
#[inline(always)]
fn horizontal(row: &[u8; WINDOW_STRIDE], taps: [v128; TAPS / 2]) -> v128 {
    let mut sum = i16x8_splat((BIAS + HORIZONTAL_HALF) as i16);
    for (pair, taps) in taps.into_iter().enumerate() {
        let halves = [i16x8_extend_low_i8x16(taps), i16x8_extend_high_i8x16(taps)];
        for (tap, taps) in halves.into_iter().enumerate() {
            let first = 2 * pair + tap;
            // SAFETY: the eight samples from `first` (at most 7) lie in `row`.
            let samples = unsafe { i16x8_load_extend_u8x8(row.as_ptr().add(first)) };
            sum = i16x8_add(sum, i16x8_mul(samples, taps));
        }
    }
    u16x8_shr(sum, INTER_ROUND0)
}

/// The AV1 kernel ([`super::warp_kernels::WarpFn`]).
///
/// # Safety
///
/// SIMD128 must be available (it is enabled for the whole module).
///
/// # Panics
///
/// If the window is too short or a phase leaves the filter table.
pub(super) unsafe fn warp8x8(
    window: (&[u8], usize),
    phases: &WarpPhases,
    round1: u32,
    out: &mut WarpOut,
) {
    assert!(phases.in_table(PHASE_ROUND, PHASE_SHIFT, WARPED_FILTERS.len()));
    // SAFETY: the phase extrema checked above cover every output's phase.
    unsafe {
        filter8x8(window, phases, round1, out, |phase| {
            WARPED_FILTERS.get_unchecked(warp_filter_index(phase))
        });
    }
}

/// The AV2 kernel: the same filter over AV2's table.
///
/// # Safety
///
/// SIMD128 must be available, and every phase in AV2's table.
///
/// # Panics
///
/// If the window is too short.
pub(crate) unsafe fn warp8x8_av2(
    window: (&[u8], usize),
    phases: &WarpPhases,
    round1: u32,
    out: &mut WarpOut,
) {
    // SAFETY: the caller checked the phases.
    unsafe {
        filter8x8(window, phases, round1, out, |phase| {
            crate::av2_dec::warp::taps_unchecked(phase)
        });
    }
}

/// One row of outputs clipped to 8-bit samples.
#[inline(always)]
pub(super) fn store_row(line: &mut [u8; WARP_BLOCK], values: &[i32; WARP_BLOCK]) {
    // SAFETY: `values` holds two registers, `line` the eight bytes stored.
    unsafe {
        let values = values.as_ptr();
        let left = v128_load(values.cast());
        let right = v128_load(values.add(WARP_BLOCK / 2).cast());
        let words = i16x8_narrow_i32x4(left, right);
        v128_store64_lane::<0>(u8x16_narrow_i16x8(words, words), line.as_mut_ptr().cast());
    }
}

/// # Safety
///
/// `filter` must accept every phase of `phases`.
#[inline(always)]
unsafe fn filter8x8(
    (window, stride): (&[u8], usize),
    phases: &WarpPhases,
    round1: u32,
    out: &mut WarpOut,
    filter: impl Fn(i32) -> &'static [i8; TAPS] + Copy,
) {
    assert!((1..=MAX_ROUND1).contains(&round1));
    let (x_start, alpha, beta) = phases.x;
    let (y_start, gamma, delta) = phases.y;
    let mut rows = [i16x8_splat(0); WINDOW_SIDE];
    for (i, row) in rows.iter_mut().enumerate() {
        let samples = window[i * stride..]
            .first_chunk()
            .expect("a window row is readable whole");
        // SAFETY: the phases are the caller's.
        let filters = unsafe { filters((x_start + beta * (i as i32 - 3), alpha), filter) };
        *row = horizontal(samples, by_tap(filters));
    }
    // The rounding's half, less the rows' bias times the taps' sum.
    let offset = i32x4_splat((1 << (round1 - 1)) - (ROUNDED_BIAS << FILTER_BITS));
    for ((r, out), rows) in out
        .as_chunks_mut::<WARP_BLOCK>()
        .0
        .iter_mut()
        .enumerate()
        .zip(rows.windows(TAPS))
    {
        // SAFETY: the phases are the caller's.
        let filters = unsafe { filters((y_start + delta * r as i32, gamma), filter) };
        let [left_taps, right_taps] = by_tap_pair(filters);
        let (mut left, mut right) = (offset, offset);
        for (p, pair) in rows.as_chunks::<2>().0.iter().enumerate() {
            let (left_rows, right_rows) = zip_words(pair[0], pair[1]);
            left = i32x4_add(left, i32x4_dot_i16x8(left_rows, left_taps[p]));
            right = i32x4_add(right, i32x4_dot_i16x8(right_rows, right_taps[p]));
        }
        // SAFETY: `out` holds eight values.
        unsafe {
            let out = out.as_mut_ptr();
            v128_store(out.cast(), i32x4_shr(left, round1));
            v128_store(out.add(WARP_BLOCK / 2).cast(), i32x4_shr(right, round1));
        }
    }
}
