//! SIMD128 ALF kernels: eight samples per vector in 16-bit lanes.
//!
//! The filter interleaves two taps' sums so that each half of the vector
//! holds one 4x4 block's four samples, then multiplies by the block's
//! coefficient pair with `i32x4.dot_i16x8_s`. The Laplacians select the
//! checkerboard's rows per lane and reduce groups of four columns with
//! even/odd shuffles.

use super::{
    VVC_ALF_BLOCK, VVC_ALF_GRAM_ALIGN, VVC_ALF_GRAM_COLUMNS, VVC_ALF_REACH, VVC_ALF_SAMPLES,
    VVC_ALF_TAP_OFFSETS, VVC_ALF_TAPS, filter_row_from, gram_blocks, laplacians_from,
};
use core::arch::wasm32::{
    i16x8_abs, i16x8_add, i16x8_add_sat, i16x8_narrow_i32x4, i16x8_shuffle, i16x8_sub, i32x4_add,
    i32x4_dot_i16x8, i32x4_shr, i32x4_shuffle, i32x4_splat, u8x16_narrow_i16x8, u8x16_shuffle,
    u16x8_extend_high_u8x16, u16x8_extend_low_u8x16, u16x8_load_extend_u8x8, u64x2_shuffle, v128,
    v128_load, v128_store, v128_store64_lane,
};

/// Samples per vector.
const LANES: usize = 8;
/// Samples one vector of filter output reads from each row.
const WINDOW: usize = LANES + 2 * VVC_ALF_REACH;

/// Eight samples of `row` from `at`, widened to 16 bits.
#[target_feature(enable = "simd128")]
fn load(row: &[u8], at: usize) -> v128 {
    let samples: &[u8; LANES] = row[at..at + LANES].try_into().expect("eight samples");
    // SAFETY: SIMD128 is enabled; the load reads exactly `samples`.
    unsafe { u16x8_load_extend_u8x8(samples.as_ptr()) }
}

/// Coefficients `k` and `k + 1` as one 32-bit pair, broadcast.
#[target_feature(enable = "simd128")]
fn pair(c: &[i16; VVC_ALF_TAPS], k: usize) -> v128 {
    i32x4_splat(i32::from(c[k] as u16) | i32::from(c[k + 1]) << 16)
}

/// SIMD128 [`super::FilterRowFn`].
#[target_feature(enable = "simd128")]
pub(super) unsafe fn filter_row(
    rows: &[&[u8]; 7],
    coefficients: &[[i16; VVC_ALF_TAPS]],
    shift: u32,
    out: &mut [u8],
) {
    let round = i32x4_splat(1 << (shift - 1));
    let (vectors, _) = out.as_chunks_mut::<LANES>();
    let whole = vectors.len() * LANES;
    let (block_groups, _) = coefficients.as_chunks::<{ LANES / VVC_ALF_BLOCK }>();
    for (i, (out, blocks)) in vectors.iter_mut().zip(block_groups).enumerate() {
        // Each row's window once (one bounds check); taps index it at
        // constant offsets.
        let windows: [&[u8; WINDOW]; 7] = rows.map(|row| {
            row[i * LANES..i * LANES + WINDOW]
                .try_into()
                .expect("window")
        });
        let x = VVC_ALF_REACH;
        let centre = load(windows[3], x);
        let twice = i16x8_add(centre, centre);
        let sums: [v128; VVC_ALF_TAPS] = std::array::from_fn(|k| {
            let (dx, dy) = VVC_ALF_TAP_OFFSETS[k];
            let a = load(windows[(3 + dy) as usize], (x as isize + dx) as usize);
            let b = load(windows[(3 - dy) as usize], (x as isize - dx) as usize);
            i16x8_sub(i16x8_add(a, b), twice)
        });
        let mut low = round;
        let mut high = round;
        for k in (0..VVC_ALF_TAPS).step_by(2) {
            let (a, b) = (sums[k], sums[k + 1]);
            // Block 0's samples interleaved, then block 1's.
            let first = i16x8_shuffle::<0, 8, 1, 9, 2, 10, 3, 11>(a, b);
            let second = i16x8_shuffle::<4, 12, 5, 13, 6, 14, 7, 15>(a, b);
            low = i32x4_add(low, i32x4_dot_i16x8(first, pair(&blocks[0], k)));
            high = i32x4_add(high, i32x4_dot_i16x8(second, pair(&blocks[1], k)));
        }
        // Saturating to 16 bits keeps every out-of-range result out of
        // range after adding the centre, so the final clamp is exact.
        let offsets = i16x8_narrow_i32x4(i32x4_shr(low, shift), i32x4_shr(high, shift));
        let filtered = i16x8_add_sat(centre, offsets);
        let bytes = u8x16_narrow_i16x8(filtered, filtered);
        // SAFETY: SIMD128 is enabled; the store writes exactly `out`.
        unsafe { v128_store64_lane::<0>(bytes, out.as_mut_ptr().cast()) };
    }
    filter_row_from(rows, coefficients, shift, out, whole);
}

/// Lane-wise sums of the even and odd lanes of `a` then `b`: `[a0 + a1,
/// a2 + a3, ..., b6 + b7]`.
#[target_feature(enable = "simd128")]
fn pair_sums(a: v128, b: v128) -> v128 {
    i16x8_add(
        i16x8_shuffle::<0, 2, 4, 6, 8, 10, 12, 14>(a, b),
        i16x8_shuffle::<1, 3, 5, 7, 9, 11, 13, 15>(a, b),
    )
}

/// SIMD128 [`super::LaplacianFn`]: two groups (eight columns) per step.
#[target_feature(enable = "simd128")]
pub(super) unsafe fn laplacians(rows: &[&[u8]; 4], out: &mut [[u16; 4]]) {
    let (steps, _) = out.as_chunks_mut::<2>();
    let whole = steps.len() * 2;
    for (step, out) in steps.iter_mut().enumerate() {
        let x = 8 * step + 1;
        // Even columns are centred on row 1, odd ones on row 2.
        let pick = |row: usize, at: usize| {
            i16x8_shuffle::<0, 9, 2, 11, 4, 13, 6, 15>(load(rows[row], at), load(rows[row + 1], at))
        };
        let [up, centre, down] = [0, 1, 2].map(|row| [x - 1, x, x + 1].map(|at| pick(row, at)));
        let twice = i16x8_add(centre[1], centre[1]);
        let laplacian = |a, b| i16x8_abs(i16x8_sub(twice, i16x8_add(a, b)));
        let straight = pair_sums(laplacian(up[1], down[1]), laplacian(centre[0], centre[2]));
        let diagonal = pair_sums(laplacian(up[0], down[2]), laplacian(down[0], up[2]));
        // [v0, v1, h0, h1, d0_0, d0_1, d1_0, d1_1] into [v0, h0, d0_0, d1_0, v1, ...].
        let sums = pair_sums(straight, diagonal);
        let groups = i16x8_shuffle::<0, 2, 4, 6, 1, 3, 5, 7>(sums, sums);
        // SAFETY: SIMD128 is enabled; the store writes exactly the 16 bytes of `out`.
        unsafe { v128_store(out.as_mut_ptr().cast(), groups) };
    }
    laplacians_from(rows, out, whole);
}

/// Bytes of a row a full [`super::TapSumsFn`] call reads: two 64-byte
/// deinterleaving loads, 4 bytes apart.
const SAMPLED_WINDOW: usize = 4 * VVC_ALF_SAMPLES + 4;

/// The sixteen bytes at every fourth column of 64-byte `chunks`, for each
/// phase 0..4: per phase, two shuffles take eight bytes from each 32-byte
/// half and a third joins them.
#[target_feature(enable = "simd128")]
fn deinterleave4(chunks: &[v128; 4]) -> [v128; 4] {
    let join = |low, high| u64x2_shuffle::<0, 2>(low, high);
    macro_rules! phase {
        ($p0:literal, $p1:literal, $p2:literal, $p3:literal, $p4:literal, $p5:literal, $p6:literal, $p7:literal) => {{
            let pick = |a, b| {
                u8x16_shuffle::<$p0, $p1, $p2, $p3, $p4, $p5, $p6, $p7, 0, 0, 0, 0, 0, 0, 0, 0>(
                    a, b,
                )
            };
            join(pick(chunks[0], chunks[1]), pick(chunks[2], chunks[3]))
        }};
    }
    [
        phase!(0, 4, 8, 12, 16, 20, 24, 28),
        phase!(1, 5, 9, 13, 17, 21, 25, 29),
        phase!(2, 6, 10, 14, 18, 22, 26, 30),
        phase!(3, 7, 11, 15, 19, 23, 27, 31),
    ]
}

/// SIMD128 [`super::TapSumsFn`]: sixteen samples per call, as two halves
/// of eight; partial calls take the scalar code.
#[target_feature(enable = "simd128")]
pub(super) unsafe fn tap_sums(
    rows: &[&[u8]; 7],
    count: usize,
    out: &mut [[i16; VVC_ALF_SAMPLES]; VVC_ALF_TAPS],
) {
    if count < VVC_ALF_SAMPLES {
        super::tap_sums(rows, count, out);
        return;
    }
    // Per row, the columns 4i + dx for dx −3..=4 (index dx + 3).
    let phases: [[v128; 8]; 7] = std::array::from_fn(|r| {
        let row: &[u8; SAMPLED_WINDOW] = rows[r][..SAMPLED_WINDOW].try_into().expect("window");
        let [a, b] = [0, 4].map(|base| {
            let chunks: [v128; 4] = std::array::from_fn(|c| {
                let bytes: &[u8; 16] = row[base + 16 * c..base + 16 * c + 16]
                    .try_into()
                    .expect("chunk");
                // SAFETY: SIMD128 is enabled; the load reads exactly `bytes`.
                unsafe { v128_load(bytes.as_ptr().cast()) }
            });
            deinterleave4(&chunks)
        });
        [a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3]]
    });
    let at = |dy: isize, dx: isize| phases[(3 + dy) as usize][(dx + 3) as usize];
    let centre = at(0, 0);
    let halves = |v| [u16x8_extend_low_u8x16(v), u16x8_extend_high_u8x16(v)];
    let twice = halves(centre).map(|c| i16x8_add(c, c));
    // Built as an array so that every phase index is a constant (unused
    // phases are never computed).
    let sums: [[v128; 2]; VVC_ALF_TAPS] = std::array::from_fn(|k| {
        let (dx, dy) = VVC_ALF_TAP_OFFSETS[k];
        let (a, b) = (halves(at(dy, dx)), halves(at(-dy, -dx)));
        [0, 1].map(|h| i16x8_sub(i16x8_add(a[h], b[h]), twice[h]))
    });
    for (out, halves) in out.iter_mut().zip(sums) {
        for (h, sum) in halves.into_iter().enumerate() {
            // SAFETY: SIMD128 is enabled; the store writes eight values of `out`.
            unsafe { v128_store(out[8 * h..].as_mut_ptr().cast(), sum) };
        }
    }
}

/// The lane sums of four vectors of 32-bit lanes.
#[target_feature(enable = "simd128")]
fn sum_lanes4(v: [v128; 4]) -> v128 {
    // [v0 lanes 0+2, v1 lanes 0+2, v0 lanes 1+3, v1 lanes 1+3], then v2, v3.
    let halves = |a, b| {
        i32x4_add(
            i32x4_shuffle::<0, 4, 1, 5>(a, b),
            i32x4_shuffle::<2, 6, 3, 7>(a, b),
        )
    };
    let (first, second) = (halves(v[0], v[1]), halves(v[2], v[3]));
    i32x4_add(
        i32x4_shuffle::<0, 1, 4, 5>(first, second),
        i32x4_shuffle::<2, 3, 6, 7>(first, second),
    )
}

/// SIMD128 [`super::GramFn`]: `i32x4.dot_i16x8_s` per column pair, four
/// pairs sharing each load of the row's column; every entry fits 32 bits.
#[target_feature(enable = "simd128")]
pub(super) unsafe fn gram(
    columns: &[&[i16]; VVC_ALF_GRAM_COLUMNS],
    out: &mut [[i64; VVC_ALF_GRAM_COLUMNS]; VVC_ALF_GRAM_COLUMNS],
) {
    let len = columns[0].len();
    let load = |column: &[i16], at: usize| {
        let values: &[i16; 8] = column[at..at + 8].try_into().expect("eight values");
        // SAFETY: SIMD128 is enabled; the load reads exactly `values`.
        unsafe { v128_load(values.as_ptr().cast()) }
    };
    for (i, js) in gram_blocks() {
        let mut sums = [i32x4_splat(0); 4];
        for at in (0..len).step_by(VVC_ALF_GRAM_ALIGN / 2) {
            let a = load(columns[i], at);
            for (sum, &j) in sums.iter_mut().zip(&js) {
                *sum = i32x4_add(*sum, i32x4_dot_i16x8(a, load(columns[j], at)));
            }
        }
        let mut values = [0i32; 4];
        // SAFETY: SIMD128 is enabled; the store writes exactly `values`.
        unsafe { v128_store(values.as_mut_ptr().cast(), sum_lanes4(sums)) };
        for (&j, total) in js.iter().zip(values) {
            out[i][j] = i64::from(total);
            out[j][i] = i64::from(total);
        }
    }
}
