//! NEON ALF kernels: sixteen samples per step.
//!
//! The filter keeps one 32-bit accumulator per 4x4 block (four samples)
//! and multiplies by coefficient lanes (`smlal` by element), so it needs no
//! coefficient vectors. The Laplacians select the checkerboard's rows per
//! byte, take `|2c − (a + b)|` as an unsigned absolute difference, reduce
//! with pairwise adds and store the groups interleaved (`st4`).

use super::{
    VVC_ALF_BLOCK, VVC_ALF_GRAM_ALIGN, VVC_ALF_GRAM_COLUMNS, VVC_ALF_REACH, VVC_ALF_SAMPLES,
    VVC_ALF_TAP_OFFSETS, VVC_ALF_TAPS, filter_row_from, gram_blocks, laplacians_from,
};
use core::arch::aarch64::{
    int16x4_t, int16x8_t, int32x4_t, uint8x16_t, uint16x4x4_t, uint16x8_t, vabdq_u16,
    vaddl_high_u8, vaddl_u8, vaddq_s16, vbslq_u8, vcombine_s16, vcombine_u8, vdupq_n_s32,
    vget_high_s16, vget_high_u16, vget_low_s16, vget_low_u8, vget_low_u16, vld1_s16, vld1q_s16,
    vld1q_u8, vld4q_u8, vmlal_high_s16, vmlal_lane_s16, vmlal_laneq_s16, vmlal_s16, vmovl_high_u8,
    vmovl_u8, vpaddq_s32, vpaddq_u16, vqaddq_s16, vqmovn_s32, vqmovun_s16, vreinterpretq_s16_u16,
    vrshlq_s32, vshll_high_n_u8, vshll_n_u8, vst1q_s16, vst1q_s32, vst1q_u8, vst4_u16, vsubq_s16,
    vsubq_u16,
};

/// Samples per step.
const LANES: usize = 16;
/// Samples one vector of filter output reads from each row.
const WINDOW: usize = LANES + 2 * VVC_ALF_REACH;

/// Sixteen samples of `row` from `at`.
#[target_feature(enable = "neon")]
fn load(row: &[u8], at: usize) -> uint8x16_t {
    let samples: &[u8; LANES] = row[at..at + LANES].try_into().expect("sixteen samples");
    // SAFETY: NEON is enabled; the load reads exactly `samples`.
    unsafe { vld1q_u8(samples.as_ptr()) }
}

/// Sixteen samples of `row` from `at`, widened to two 16-bit halves.
#[target_feature(enable = "neon")]
fn load_wide(row: &[u8], at: usize) -> [int16x8_t; 2] {
    let samples = load(row, at);
    [
        vreinterpretq_s16_u16(vmovl_u8(vget_low_u8(samples))),
        vreinterpretq_s16_u16(vmovl_high_u8(samples)),
    ]
}

/// `acc + Σ_k c[k] · sums[k]` over one block's four samples.
#[target_feature(enable = "neon")]
fn block_sum(
    acc: int32x4_t,
    sums: &[int16x4_t; VVC_ALF_TAPS],
    c: &[i16; VVC_ALF_TAPS],
) -> int32x4_t {
    // SAFETY: NEON is enabled; the loads read 16 and 8 bytes of `c`.
    let (c0, c1) = unsafe { (vld1q_s16(c.as_ptr()), vld1_s16(c[8..].as_ptr())) };
    let mut acc = vmlal_laneq_s16::<0>(acc, sums[0], c0);
    acc = vmlal_laneq_s16::<1>(acc, sums[1], c0);
    acc = vmlal_laneq_s16::<2>(acc, sums[2], c0);
    acc = vmlal_laneq_s16::<3>(acc, sums[3], c0);
    acc = vmlal_laneq_s16::<4>(acc, sums[4], c0);
    acc = vmlal_laneq_s16::<5>(acc, sums[5], c0);
    acc = vmlal_laneq_s16::<6>(acc, sums[6], c0);
    acc = vmlal_laneq_s16::<7>(acc, sums[7], c0);
    acc = vmlal_lane_s16::<0>(acc, sums[8], c1);
    acc = vmlal_lane_s16::<1>(acc, sums[9], c1);
    acc = vmlal_lane_s16::<2>(acc, sums[10], c1);
    vmlal_lane_s16::<3>(acc, sums[11], c1)
}

/// NEON [`super::FilterRowFn`].
#[target_feature(enable = "neon")]
pub(super) unsafe fn filter_row(
    rows: &[&[u8]; 7],
    coefficients: &[[i16; VVC_ALF_TAPS]],
    shift: u32,
    out: &mut [u8],
) {
    // `vrshl` by −shift is the rounding right shift `(v + 2^(s−1)) >> s`.
    let shift_right = vdupq_n_s32(-(shift as i32));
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
        let centre = load_wide(windows[3], x);
        let twice = centre.map(|c| vaddq_s16(c, c));
        let sums: [[int16x8_t; 2]; VVC_ALF_TAPS] = std::array::from_fn(|k| {
            let (dx, dy) = VVC_ALF_TAP_OFFSETS[k];
            let a = load_wide(windows[(3 + dy) as usize], (x as isize + dx) as usize);
            let b = load_wide(windows[(3 - dy) as usize], (x as isize - dx) as usize);
            [0, 1].map(|h| vsubq_s16(vaddq_s16(a[h], b[h]), twice[h]))
        });
        // Block b's four samples: half b / 2, low or high four lanes.
        let block: [int32x4_t; 4] = std::array::from_fn(|b| {
            let lanes: [int16x4_t; VVC_ALF_TAPS] = std::array::from_fn(|k| {
                let half = sums[k][b / 2];
                if b % 2 == 0 {
                    vget_low_s16(half)
                } else {
                    vget_high_s16(half)
                }
            });
            vrshlq_s32(block_sum(vdupq_n_s32(0), &lanes, &blocks[b]), shift_right)
        });
        let offsets =
            [0, 1].map(|h| vcombine_s16(vqmovn_s32(block[2 * h]), vqmovn_s32(block[2 * h + 1])));
        // Saturating to 16 bits keeps every out-of-range result out of
        // range after adding the centre, so the final clamp is exact.
        let filtered = [0, 1].map(|h| vqmovun_s16(vqaddq_s16(centre[h], offsets[h])));
        // SAFETY: NEON is enabled; the store writes exactly `out`.
        unsafe { vst1q_u8(out.as_mut_ptr(), vcombine_u8(filtered[0], filtered[1])) };
    }
    filter_row_from(rows, coefficients, shift, out, whole);
}

/// `|2c − (a + b)|` for sixteen columns, as two 16-bit halves.
#[target_feature(enable = "neon")]
fn laplacian(centre: uint8x16_t, a: uint8x16_t, b: uint8x16_t) -> [uint16x8_t; 2] {
    [
        vabdq_u16(
            vshll_n_u8::<1>(vget_low_u8(centre)),
            vaddl_u8(vget_low_u8(a), vget_low_u8(b)),
        ),
        vabdq_u16(vshll_high_n_u8::<1>(centre), vaddl_high_u8(a, b)),
    ]
}

/// NEON [`super::LaplacianFn`]: four groups (sixteen columns) per step.
#[target_feature(enable = "neon")]
pub(super) unsafe fn laplacians(rows: &[&[u8]; 4], out: &mut [[u16; 4]]) {
    // Odd columns (centred one row down) take the next row.
    let odd: [u8; LANES] = std::array::from_fn(|k| if k % 2 == 1 { 0xff } else { 0 });
    // SAFETY: NEON is enabled; the load reads the sixteen bytes of `odd`.
    let odd = unsafe { vld1q_u8(odd.as_ptr()) };
    let (steps, _) = out.as_chunks_mut::<4>();
    let whole = steps.len() * 4;
    for (step, out) in steps.iter_mut().enumerate() {
        let x = 16 * step + 1;
        let pick =
            |row: usize, at: usize| vbslq_u8(odd, load(rows[row + 1], at), load(rows[row], at));
        let [up, centre, down] = [0, 1, 2].map(|row| [x - 1, x, x + 1].map(|at| pick(row, at)));
        let pair_sums = |[low, high]: [uint16x8_t; 2]| vpaddq_u16(low, high);
        let vertical = pair_sums(laplacian(centre[1], up[1], down[1]));
        let horizontal = pair_sums(laplacian(centre[1], centre[0], centre[2]));
        let diagonal0 = pair_sums(laplacian(centre[1], up[0], down[2]));
        let diagonal1 = pair_sums(laplacian(centre[1], down[0], up[2]));
        // [v of groups 0..4, h of groups 0..4] and the same for the diagonals.
        let straight = vpaddq_u16(vertical, horizontal);
        let diagonal = vpaddq_u16(diagonal0, diagonal1);
        let groups = uint16x4x4_t(
            vget_low_u16(straight),
            vget_high_u16(straight),
            vget_low_u16(diagonal),
            vget_high_u16(diagonal),
        );
        // SAFETY: NEON is enabled; the interleaved store writes exactly the
        // sixteen values of `out`.
        unsafe { vst4_u16(out.as_mut_ptr().cast(), groups) };
    }
    laplacians_from(rows, out, whole);
}

/// Bytes of a row a full [`super::TapSumsFn`] call reads: two 64-byte
/// deinterleaving loads, 4 bytes apart.
const SAMPLED_WINDOW: usize = 4 * VVC_ALF_SAMPLES + 4;

/// NEON [`super::TapSumsFn`]: sixteen samples per call, each row's columns
/// deinterleaved by four with two `ld4`; partial calls take the scalar code.
#[target_feature(enable = "neon")]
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
    let phases: [[uint8x16_t; 8]; 7] = std::array::from_fn(|r| {
        let row: &[u8; SAMPLED_WINDOW] = rows[r][..SAMPLED_WINDOW].try_into().expect("window");
        // SAFETY: NEON is enabled; each `ld4` reads 64 bytes of `row`, from
        // offsets 0 and 4.
        let (a, b) = unsafe { (vld4q_u8(row.as_ptr()), vld4q_u8(row[4..].as_ptr())) };
        [a.0, a.1, a.2, a.3, b.0, b.1, b.2, b.3]
    });
    let at = |dy: isize, dx: isize| phases[(3 + dy) as usize][(dx + 3) as usize];
    let centre = at(0, 0);
    // Built as an array so that every phase index is a constant (unused
    // phases are never computed).
    let sums: [[uint16x8_t; 2]; VVC_ALF_TAPS] = std::array::from_fn(|k| {
        let (dx, dy) = VVC_ALF_TAP_OFFSETS[k];
        let (a, b) = (at(dy, dx), at(-dy, -dx));
        // a + b − 2c, wrapping in u16: the i16 bit pattern of the sum.
        [
            vsubq_u16(
                vaddl_u8(vget_low_u8(a), vget_low_u8(b)),
                vshll_n_u8::<1>(vget_low_u8(centre)),
            ),
            vsubq_u16(vaddl_high_u8(a, b), vshll_high_n_u8::<1>(centre)),
        ]
    });
    for (out, [low, high]) in out.iter_mut().zip(sums) {
        // SAFETY: NEON is enabled; the stores write the 16 values of `out`.
        unsafe {
            vst1q_s16(out.as_mut_ptr(), vreinterpretq_s16_u16(low));
            vst1q_s16(out[8..].as_mut_ptr(), vreinterpretq_s16_u16(high));
        }
    }
}

/// NEON [`super::GramFn`]: widening multiply-adds per column pair, four
/// pairs sharing each load of the row's column; every entry fits 32 bits.
#[target_feature(enable = "neon")]
pub(super) unsafe fn gram(
    columns: &[&[i16]; VVC_ALF_GRAM_COLUMNS],
    out: &mut [[i64; VVC_ALF_GRAM_COLUMNS]; VVC_ALF_GRAM_COLUMNS],
) {
    let len = columns[0].len();
    let load = |column: &[i16], at: usize| {
        let values: &[i16; 8] = column[at..at + 8].try_into().expect("eight values");
        // SAFETY: NEON is enabled; the load reads exactly `values`.
        unsafe { vld1q_s16(values.as_ptr()) }
    };
    for (i, js) in gram_blocks() {
        let mut sums = [vdupq_n_s32(0); 4];
        for at in (0..len).step_by(VVC_ALF_GRAM_ALIGN / 2) {
            let a = load(columns[i], at);
            for (sum, &j) in sums.iter_mut().zip(&js) {
                let b = load(columns[j], at);
                *sum = vmlal_high_s16(vmlal_s16(*sum, vget_low_s16(a), vget_low_s16(b)), a, b);
            }
        }
        let totals = vpaddq_s32(vpaddq_s32(sums[0], sums[1]), vpaddq_s32(sums[2], sums[3]));
        let mut values = [0; 4];
        // SAFETY: NEON is enabled; the store writes exactly `values`.
        unsafe { vst1q_s32(values.as_mut_ptr(), totals) };
        for (&j, total) in js.iter().zip(values) {
            out[i][j] = i64::from(total);
            out[j][i] = i64::from(total);
        }
    }
}
