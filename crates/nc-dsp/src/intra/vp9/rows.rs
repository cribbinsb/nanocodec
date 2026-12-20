//! VP9 intra predictors as borders and row slices (same results as
//! [`super::reference`]). With `A(i)` the above samples (`A(−1)` the
//! corner) and `L(i)` the left ones:
//!
//! - D45: `B[j] = avg3(A(j), A(j+1), A(j+2))`, the last entry `A(2s−1)`;
//!   row `r` is `B[r..r+s]`. Past the side the row above repeats its last
//!   sample (except for 4x4), so the reference's padding is this average.
//! - D63: `E[j] = avg2(A(j), A(j+1))`, `O[j] = avg3(...)`; row `r` is `E` or
//!   `O` (even or odd `r`) from `r/2`, the padding again an average.
//! - D117: even rows are a column of left averages (bottom-up) followed by
//!   the 2-tap row above, each row starting one earlier; odd rows likewise
//!   with the 3-tap row.
//! - D135: the reference's border, every row starting one earlier.
//! - D153: the left averages of columns 0 and 1, interleaved bottom-up,
//!   then row 0's 3-tap tail; each row starts two earlier.
//! - D207: columns 0 and 1 interleaved top-down, then the last left sample;
//!   each row starts two later.

#![allow(
    clippy::inline_always,
    reason = "the predictors must inline into each ISA entry point to vectorise"
)]

use nc_common::{BitDepth, Sample};

use super::{Vp9IntraEdges, Vp9IntraMode, avg2, avg3, dc_value};

/// Longest border: D153's `2s` interleaved left averages plus `s − 2`.
pub(super) const BORDER_STRIPS: usize = 3;

/// Predict into `out` (row stride `side`), dispatching `side` to a compile-time
/// constant so row copies, fills, and border buffers specialize cleanly.
#[inline(always)]
pub(super) fn predict<T: Sample>(
    mode: Vp9IntraMode,
    side: usize,
    n: &Vp9IntraEdges<T>,
    out: &mut [T],
    depth: BitDepth,
) {
    match side {
        4 => predict_rows::<T, { BORDER_STRIPS * 4 }>(mode, 4, n, out, depth),
        8 => predict_rows::<T, { BORDER_STRIPS * 8 }>(mode, 8, n, out, depth),
        16 => predict_rows::<T, { BORDER_STRIPS * 16 }>(mode, 16, n, out, depth),
        32 => predict_rows::<T, { BORDER_STRIPS * 32 }>(mode, 32, n, out, depth),
        _ => unreachable!("validated VP9 intra side"),
    }
}

#[inline(always)]
pub(super) fn predict_rows<T: Sample, const BORDER: usize>(
    mode: Vp9IntraMode,
    side: usize,
    n: &Vp9IntraEdges<T>,
    out: &mut [T],
    depth: BitDepth,
) {
    let out = &mut out[..side * side];
    match mode {
        Vp9IntraMode::Dc => out.fill(dc_value(side, n, depth)),
        Vp9IntraMode::V => {
            for row in out.chunks_exact_mut(side) {
                row.copy_from_slice(&n.above[1..=side]);
            }
        }
        Vp9IntraMode::H => {
            for (row, &value) in out.chunks_exact_mut(side).zip(&n.left) {
                row.fill(value);
            }
        }
        Vp9IntraMode::Tm => tm(n, side, out, depth),
        Vp9IntraMode::D45 => d45::<T, BORDER>(n, side, out),
        Vp9IntraMode::D63 => d63::<T, BORDER>(n, side, out),
        Vp9IntraMode::D117 => d117::<T, BORDER>(n, side, out),
        Vp9IntraMode::D135 => d135::<T, BORDER>(n, side, out),
        Vp9IntraMode::D153 => d153::<T, BORDER>(n, side, out),
        Vp9IntraMode::D207 => d207::<T, BORDER>(n, side, out),
    }
}

/// Fixed word extents expose full-vector row reads and writes.
#[inline(always)]
pub(super) fn predict_high(
    mode: Vp9IntraMode,
    side: usize,
    edges: &Vp9IntraEdges<u16>,
    out: &mut [u16],
    depth: BitDepth,
) {
    predict(mode, side, edges, out, depth);
}

/// Row `r` is `border[start(r)..start(r) + side]`.
#[inline(always)]
fn rows_from<T: Sample>(border: &[T], side: usize, out: &mut [T], start: impl Fn(usize) -> usize) {
    for (r, row) in out.chunks_exact_mut(side).enumerate() {
        row.copy_from_slice(&border[start(r)..start(r) + side]);
    }
}

#[inline(always)]
fn tm<T: Sample>(n: &Vp9IntraEdges<T>, side: usize, out: &mut [T], depth: BitDepth) {
    let corner = n.above[0].to_i32();
    let above = &n.above[1..=side];
    let max = depth.max();
    for (row, &left) in out.chunks_exact_mut(side).zip(&n.left) {
        let offset = left.to_i32() - corner;
        let positive = offset.max(0) as u16;
        let negative = (-offset).max(0) as u16;
        for (sample, &a) in row.iter_mut().zip(above) {
            let value = if T::BYTES == 1 {
                i32::from((a.to_i32() as i16 + offset as i16).clamp(0, i16::from(u8::MAX)))
            } else {
                // Only one offset is nonzero. Saturating the additions
                // keeps the full 16-bit input exact before the coded clip.
                let word = a.to_i32() as u16;
                i32::from(
                    word.saturating_add(positive)
                        .saturating_sub(negative)
                        .min(max as u16),
                )
            };
            *sample = T::from_i32(value);
        }
    }
}

#[inline(always)]
fn d45<T: Sample, const BORDER: usize>(n: &Vp9IntraEdges<T>, side: usize, out: &mut [T]) {
    let a = &n.above[1..=2 * side];
    let mut border = [T::default(); BORDER];
    if T::BYTES == 2 && side > 4 {
        // The wider VP9 predictor reads one above-right sample before
        // extending the last above sample across the remaining diagonals.
        for (j, sample) in border[..side - 1].iter_mut().enumerate() {
            *sample = avg3(a[j], a[j + 1], a[j + 2]);
        }
        border[side - 1..2 * side - 1].fill(a[side - 1]);
    } else {
        for (j, sample) in border[..2 * side - 2].iter_mut().enumerate() {
            *sample = avg3(a[j], a[j + 1], a[j + 2]);
        }
        border[2 * side - 2] = a[2 * side - 1];
    }
    rows_from(&border, side, out, |r| r);
}

#[inline(always)]
fn d63<T: Sample, const BORDER: usize>(n: &Vp9IntraEdges<T>, side: usize, out: &mut [T]) {
    let a = &n.above[1..=2 * side];
    // Rows read up to index (s − 1) + (s − 1) / 2 of each border.
    let len = side + side / 2;
    let (mut even, mut odd) = ([T::default(); BORDER], [T::default(); BORDER]);
    let mut remaining = out;
    if T::BYTES == 2 && side > 4 {
        let last = a[side - 1];
        for j in 0..side - 1 {
            even[j] = avg2(a[j], a[j + 1]);
            odd[j] = avg3(a[j], a[j + 1], a[j + 2]);
        }
        // Only the first two rows use the unpadded final average.
        even[side - 1] = avg2(last, a[side]);
        odd[side - 1] = avg3(last, a[side], a[side + 1]);
        remaining[..side].copy_from_slice(&even[..side]);
        remaining[side..2 * side].copy_from_slice(&odd[..side]);
        even[side - 1..len].fill(last);
        odd[side - 1..len].fill(last);
        remaining = &mut remaining[2 * side..];
    } else {
        for j in 0..len {
            even[j] = avg2(a[j], a[j + 1]);
            odd[j] = avg3(a[j], a[j + 1], a[j + 2]);
        }
    }
    let first_shift = usize::from(T::BYTES == 2 && side > 4);
    for (r, row) in remaining.chunks_exact_mut(side).enumerate() {
        let border = if r % 2 == 0 { &even } else { &odd };
        let start = first_shift + r / 2;
        row.copy_from_slice(&border[start..start + side]);
    }
}

#[inline(always)]
fn d117<T: Sample, const BORDER: usize>(n: &Vp9IntraEdges<T>, side: usize, out: &mut [T]) {
    let (a, l, corner) = (&n.above[1..=side], &n.left, n.above[0]);
    let half = side / 2;
    // Column 0 of rows 2.. : C[2] = avg3(X, L0, L1), C[r] = avg3(L(r−3..r)).
    let column = |r: usize| {
        if r == 2 {
            avg3(corner, l[0], l[1])
        } else {
            avg3(l[r - 3], l[r - 2], l[r - 1])
        }
    };
    let (mut even, mut odd) = ([T::default(); BORDER], [T::default(); BORDER]);
    // even = [C[2(h−1)], .., C[2], row 0]; odd = [C[2(h−1)+1], .., C[3], row 1].
    for k in 1..half {
        even[half - 1 - k] = column(2 * k);
        odd[half - 1 - k] = column(2 * k + 1);
    }
    let (row0, row1) = (
        &mut even[half - 1..half - 1 + side],
        &mut odd[half - 1..half - 1 + side],
    );
    row0[0] = avg2(corner, a[0]);
    row1[0] = avg3(l[0], corner, a[0]);
    row1[1] = avg3(corner, a[0], a[1]);
    for c in 1..side {
        row0[c] = avg2(a[c - 1], a[c]);
    }
    for c in 2..side {
        row1[c] = avg3(a[c - 2], a[c - 1], a[c]);
    }
    for (r, row) in out.chunks_exact_mut(side).enumerate() {
        let border = if r % 2 == 0 { &even } else { &odd };
        let start = half - 1 - r / 2;
        row.copy_from_slice(&border[start..start + side]);
    }
}

#[inline(always)]
fn d135<T: Sample, const BORDER: usize>(n: &Vp9IntraEdges<T>, side: usize, out: &mut [T]) {
    let (a, l, corner) = (&n.above[1..=side], &n.left, n.above[0]);
    let mut border = [T::default(); BORDER];
    for i in 0..side - 2 {
        border[i] = avg3(l[side - 3 - i], l[side - 2 - i], l[side - 1 - i]);
    }
    border[side - 2] = avg3(corner, l[0], l[1]);
    border[side - 1] = avg3(l[0], corner, a[0]);
    border[side] = avg3(corner, a[0], a[1]);
    for i in 0..side - 2 {
        border[side + 1 + i] = avg3(a[i], a[i + 1], a[i + 2]);
    }
    rows_from(&border, side, out, |r| side - 1 - r);
}

#[inline(always)]
fn d153<T: Sample, const BORDER: usize>(n: &Vp9IntraEdges<T>, side: usize, out: &mut [T]) {
    let (a, l, corner) = (&n.above[1..=side], &n.left, n.above[0]);
    let mut border = [T::default(); BORDER];
    // [C0[s−1], C1[s−1], .., C0[0], C1[0], row 0 from column 2].
    for r in 0..side {
        let (c0, c1) = match r {
            0 => (avg2(corner, l[0]), avg3(l[0], corner, a[0])),
            1 => (avg2(l[0], l[1]), avg3(corner, l[0], l[1])),
            _ => (avg2(l[r - 1], l[r]), avg3(l[r - 2], l[r - 1], l[r])),
        };
        border[2 * (side - 1 - r)] = c0;
        border[2 * (side - 1 - r) + 1] = c1;
    }
    let tail = &mut border[2 * side..3 * side - 2];
    tail[0] = avg3(corner, a[0], a[1]);
    for c in 1..side - 2 {
        tail[c] = avg3(a[c - 1], a[c], a[c + 1]);
    }
    rows_from(&border, side, out, |r| 2 * (side - 1 - r));
}

#[inline(always)]
fn d207<T: Sample, const BORDER: usize>(n: &Vp9IntraEdges<T>, side: usize, out: &mut [T]) {
    let l = &n.left[..side];
    let last = l[side - 1];
    let mut border = [last; BORDER];
    // [C0[0], C1[0], C0[1], C1[1], .., then `last`].
    if T::BYTES == 2 && side > 4 {
        let pairs = border[..2 * (side - 1)].as_chunks_mut::<2>().0;
        let (tail, pairs) = pairs.split_last_mut().expect("VP9 predictor side");
        for (pair, samples) in pairs.iter_mut().zip(l.windows(3)) {
            *pair = [
                avg2(samples[0], samples[1]),
                avg3(samples[0], samples[1], samples[2]),
            ];
        }
        *tail = [avg2(l[side - 2], last), avg3(l[side - 2], last, last)];
    } else {
        for r in 0..side - 1 {
            border[2 * r] = avg2(l[r], l[r + 1]);
        }
        for r in 0..side - 2 {
            border[2 * r + 1] = avg3(l[r], l[r + 1], l[r + 2]);
        }
        border[2 * (side - 2) + 1] = avg3(l[side - 2], last, last);
    }
    rows_from(&border, side, out, |r| 2 * r);
}
