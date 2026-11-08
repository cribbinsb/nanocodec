//! VP9 intra prediction of one transform block from the unfiltered
//! reconstruction (VP9 §8.5.1; libvpx `vp9_reconintra.c`
//! `build_intra_predictors` and `vpx_dsp/intrapred.c`, BSD-3-Clause, see
//! `THIRD_PARTY.md`).
//!
//! All ten modes. Unavailable edges take VP9's fixed values: 127 above (and
//! above-left), 129 to the left. The above-right samples are real only for
//! 4x4 transform blocks that are not in the rightmost column of their
//! block; otherwise the last above sample is repeated (libvpx's
//! `have_right` rule, which every VP9 decoder follows). Coded blocks always
//! lie inside the 8-aligned frame, so the frame-edge extension paths of
//! libvpx never apply.

use nc_common::PlaneView;

use crate::types::IntraMode;

/// Fixed value of an unavailable above row.
const BASE_ABOVE: u8 = 127;
/// Fixed value of an unavailable left column (and of above-left when only
/// the row above is available).
const BASE_LEFT: u8 = 129;
/// Largest transform side.
const MAX_SIDE: usize = 32;

/// Which neighbours of the transform block are available.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Edges {
    pub top: bool,
    pub left: bool,
    /// The transform block is not in the rightmost column of its block.
    pub right: bool,
}

/// The edge samples a predictor reads: `above[0]` is the above-left
/// sample, `above[1..]` the row above extended to twice the side.
struct Neighbours {
    above: [u8; 2 * MAX_SIDE + 1],
    left: [u8; MAX_SIDE],
}

impl Neighbours {
    fn gather(recon: &PlaneView<'_>, x: usize, y: usize, side: usize, edges: Edges) -> Self {
        let mut above = [BASE_ABOVE; 2 * MAX_SIDE + 1];
        let mut left = [BASE_LEFT; MAX_SIDE];
        if edges.top {
            let row = recon.row(y - 1);
            above[1..=side].copy_from_slice(&row[x..x + side]);
            // Real above-right samples only for inner 4x4 transform blocks.
            if side == 4 && edges.right {
                above[side + 1..=2 * side].copy_from_slice(&row[x + side..x + 2 * side]);
            } else {
                let last = above[side];
                above[side + 1..=2 * side].fill(last);
            }
            above[0] = if edges.left { row[x - 1] } else { BASE_LEFT };
        }
        if edges.left {
            for (i, sample) in left[..side].iter_mut().enumerate() {
                *sample = recon.row(y + i)[x - 1];
            }
        }
        Self { above, left }
    }

    /// Above sample `i`, where -1 is the above-left corner.
    fn a(&self, i: isize) -> i32 {
        i32::from(self.above[(i + 1) as usize])
    }

    fn l(&self, i: usize) -> i32 {
        i32::from(self.left[i])
    }
}

fn avg2(a: i32, b: i32) -> u8 {
    ((a + b + 1) >> 1) as u8
}

fn avg3(a: i32, b: i32, c: i32) -> u8 {
    ((a + 2 * b + c + 2) >> 2) as u8
}

/// Predict the `side`x`side` block at plane position `(x, y)` of `recon`
/// into `out` (row stride `side`).
pub(crate) fn predict(
    recon: &PlaneView<'_>,
    x: usize,
    y: usize,
    side: usize,
    mode: IntraMode,
    edges: Edges,
    out: &mut [u8],
) {
    let n = Neighbours::gather(recon, x, y, side, edges);
    let out = &mut out[..side * side];
    match mode {
        IntraMode::Dc => out.fill(dc_value(edges, &n, side)),
        IntraMode::V => {
            for row in out.chunks_exact_mut(side) {
                row.copy_from_slice(&n.above[1..=side]);
            }
        }
        IntraMode::H => {
            for (row, &value) in out.chunks_exact_mut(side).zip(&n.left) {
                row.fill(value);
            }
        }
        IntraMode::Tm => {
            for (r, row) in out.chunks_exact_mut(side).enumerate() {
                for (c, sample) in row.iter_mut().enumerate() {
                    *sample = (n.l(r) + n.a(c as isize) - n.a(-1)).clamp(0, 255) as u8;
                }
            }
        }
        IntraMode::D45 if side == 4 => d45_4x4(&n, out),
        IntraMode::D45 => d45(&n, side, out),
        IntraMode::D63 if side == 4 => d63_4x4(&n, out),
        IntraMode::D63 => d63(&n, side, out),
        IntraMode::D117 => d117(&n, side, out),
        IntraMode::D135 => d135(&n, side, out),
        IntraMode::D153 => d153(&n, side, out),
        IntraMode::D207 => d207(&n, side, out),
    }
}

/// `dc_pred[left][top]`: the rounded mean of the available edges, 128 if none.
fn dc_value(edges: Edges, n: &Neighbours, side: usize) -> u8 {
    let sum = |edge: &[u8]| edge.iter().map(|&s| u32::from(s)).sum::<u32>();
    let (above, left) = (&n.above[1..=side], &n.left[..side]);
    let (total, count) = match (edges.top, edges.left) {
        (true, true) => (sum(above) + sum(left), 2 * side as u32),
        (true, false) => (sum(above), side as u32),
        (false, true) => (sum(left), side as u32),
        (false, false) => return 128,
    };
    ((total + count / 2) / count) as u8
}

/// Down-left from the row above (`d45_predictor`): diagonals of the
/// smoothed row, the last sample repeated past its end.
fn d45(n: &Neighbours, side: usize, out: &mut [u8]) {
    let above_right = n.above[side];
    let mut first = [0u8; MAX_SIDE];
    for (c, sample) in first[..side - 1].iter_mut().enumerate() {
        let c = c as isize;
        *sample = avg3(n.a(c), n.a(c + 1), n.a(c + 2));
    }
    first[side - 1] = above_right;
    for (r, row) in out.chunks_exact_mut(side).enumerate() {
        for (c, sample) in row.iter_mut().enumerate() {
            *sample = if r + c < side {
                first[r + c]
            } else {
                above_right
            };
        }
    }
}

/// The 4x4 form reads the full above-right (`vpx_d45_predictor_4x4_c`).
fn d45_4x4(n: &Neighbours, out: &mut [u8]) {
    let (rows, _) = out.as_chunks_mut::<4>();
    for (r, row) in rows.iter_mut().enumerate() {
        for (c, sample) in row.iter_mut().enumerate() {
            let i = (r + c) as isize;
            *sample = if r + c == 6 {
                n.above[8]
            } else {
                avg3(n.a(i), n.a(i + 1), n.a(i + 2))
            };
        }
    }
}

/// Steep down-left (`d63_predictor`): rows 0/1 are the 2- and 3-tap
/// averages of the row above, each further row pair shifts them by one,
/// padded with the last above sample.
fn d63(n: &Neighbours, side: usize, out: &mut [u8]) {
    let last = n.above[side];
    for (r, row) in out.chunks_exact_mut(side).enumerate() {
        let shift = r >> 1;
        let valid = side - 1 - shift;
        for (c, sample) in row.iter_mut().enumerate() {
            *sample = if r < 2 || c < valid {
                let i = (c + shift) as isize;
                if r % 2 == 0 {
                    avg2(n.a(i), n.a(i + 1))
                } else {
                    avg3(n.a(i), n.a(i + 1), n.a(i + 2))
                }
            } else {
                last
            };
        }
    }
}

/// The 4x4 form continues the averages into the above-right
/// (`vpx_d63_predictor_4x4_c`).
fn d63_4x4(n: &Neighbours, out: &mut [u8]) {
    let (rows, _) = out.as_chunks_mut::<4>();
    for (r, row) in rows.iter_mut().enumerate() {
        for (c, sample) in row.iter_mut().enumerate() {
            let i = (c + (r >> 1)) as isize;
            *sample = if r % 2 == 0 {
                avg2(n.a(i), n.a(i + 1))
            } else {
                avg3(n.a(i), n.a(i + 1), n.a(i + 2))
            };
        }
    }
}

/// Steep down-right (`d117_predictor`): row 0 is the 2-tap row above, row
/// 1 the 3-tap one, column 0 from the left edge; every further sample
/// repeats the one two rows up and one column left.
fn d117(n: &Neighbours, side: usize, out: &mut [u8]) {
    for c in 0..side {
        let i = c as isize;
        out[c] = avg2(n.a(i - 1), n.a(i));
        out[side + c] = if c == 0 {
            avg3(n.l(0), n.a(-1), n.a(0))
        } else {
            avg3(n.a(i - 2), n.a(i - 1), n.a(i))
        };
    }
    if side > 2 {
        out[2 * side] = avg3(n.a(-1), n.l(0), n.l(1));
    }
    for r in 3..side {
        out[r * side] = avg3(n.l(r - 3), n.l(r - 2), n.l(r - 1));
    }
    for r in 2..side {
        for c in 1..side {
            out[r * side + c] = out[(r - 2) * side + c - 1];
        }
    }
}

/// Down-right diagonal (`d135_predictor`): every row is the outer border,
/// from the bottom-left up to the top-right, shifted by one.
fn d135(n: &Neighbours, side: usize, out: &mut [u8]) {
    let mut border = [0u8; 2 * MAX_SIDE - 1];
    for (i, sample) in border[..side - 2].iter_mut().enumerate() {
        *sample = avg3(n.l(side - 3 - i), n.l(side - 2 - i), n.l(side - 1 - i));
    }
    border[side - 2] = avg3(n.a(-1), n.l(0), n.l(1));
    border[side - 1] = avg3(n.l(0), n.a(-1), n.a(0));
    border[side] = avg3(n.a(-1), n.a(0), n.a(1));
    for i in 0..side - 2 {
        let c = i as isize;
        border[side + 1 + i] = avg3(n.a(c), n.a(c + 1), n.a(c + 2));
    }
    for (r, row) in out.chunks_exact_mut(side).enumerate() {
        row.copy_from_slice(&border[side - 1 - r..2 * side - 1 - r]);
    }
}

/// Shallow down-right (`d153_predictor`): columns 0/1 from the left edge,
/// row 0 from the row above; every further sample repeats the one a row up
/// and two columns left.
fn d153(n: &Neighbours, side: usize, out: &mut [u8]) {
    out[0] = avg2(n.a(-1), n.l(0));
    for r in 1..side {
        out[r * side] = avg2(n.l(r - 1), n.l(r));
    }
    out[1] = avg3(n.l(0), n.a(-1), n.a(0));
    out[side + 1] = avg3(n.a(-1), n.l(0), n.l(1));
    for r in 2..side {
        out[r * side + 1] = avg3(n.l(r - 2), n.l(r - 1), n.l(r));
    }
    for c in 0..side - 2 {
        let i = c as isize;
        out[2 + c] = avg3(n.a(i - 1), n.a(i), n.a(i + 1));
    }
    for r in 1..side {
        for c in 2..side {
            out[r * side + c] = out[(r - 1) * side + c - 2];
        }
    }
}

/// Up-right from the left edge (`d207_predictor`): columns 0/1 are the 2-
/// and 3-tap left averages, the bottom row the last left sample; every
/// further sample repeats the one a row down and two columns left.
fn d207(n: &Neighbours, side: usize, out: &mut [u8]) {
    let last = n.left[side - 1];
    for r in 0..side - 1 {
        out[r * side] = avg2(n.l(r), n.l(r + 1));
    }
    out[(side - 1) * side] = last;
    for r in 0..side - 2 {
        out[r * side + 1] = avg3(n.l(r), n.l(r + 1), n.l(r + 2));
    }
    out[(side - 2) * side + 1] = avg3(n.l(side - 2), n.l(side - 1), n.l(side - 1));
    out[(side - 1) * side + 1] = last;
    for c in 2..side {
        out[(side - 1) * side + c] = last;
    }
    for r in (0..side - 1).rev() {
        for c in 2..side {
            out[r * side + c] = out[(r + 1) * side + c - 2];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn neighbours(seed: u32) -> Neighbours {
        let mut state = seed;
        let mut next = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) as u8
        };
        let mut n = Neighbours {
            above: [0; 2 * MAX_SIDE + 1],
            left: [0; MAX_SIDE],
        };
        n.above.iter_mut().for_each(|s| *s = next());
        n.left.iter_mut().for_each(|s| *s = next());
        n
    }

    /// The 4x4 forms of libvpx for D207/D117/D135/D153 are the generic
    /// predictors at side 4; check that against their closed forms.
    #[test]
    #[allow(clippy::many_single_char_names, reason = "libvpx's edge names")]
    fn generic_predictors_match_libvpx_4x4_closed_forms() {
        for seed in 0..50 {
            let n = neighbours(seed);
            let (i, j, k, l) = (n.l(0), n.l(1), n.l(2), n.l(3));
            let (x, a, b, c, d) = (n.a(-1), n.a(0), n.a(1), n.a(2), n.a(3));
            let mut out = [0u8; 16];
            let at = |out: &[u8; 16], col: usize, row: usize| out[row * 4 + col];

            d207(&n, 4, &mut out);
            assert_eq!(at(&out, 0, 0), avg2(i, j));
            assert_eq!(at(&out, 2, 0), avg2(j, k));
            assert_eq!(at(&out, 0, 1), avg2(j, k));
            assert_eq!(at(&out, 3, 1), avg3(k, l, l));
            assert_eq!(at(&out, 1, 2), avg3(k, l, l));
            assert_eq!(at(&out, 3, 2), l as u8);

            d117(&n, 4, &mut out);
            assert_eq!(at(&out, 1, 2), avg2(x, a));
            assert_eq!(at(&out, 3, 0), avg2(c, d));
            assert_eq!(at(&out, 0, 3), avg3(k, j, i));
            assert_eq!(at(&out, 0, 2), avg3(j, i, x));
            assert_eq!(at(&out, 1, 3), avg3(i, x, a));
            assert_eq!(at(&out, 3, 3), avg3(a, b, c));

            d135(&n, 4, &mut out);
            assert_eq!(at(&out, 0, 3), avg3(j, k, l));
            assert_eq!(at(&out, 3, 3), avg3(a, x, i));
            assert_eq!(at(&out, 3, 0), avg3(d, c, b));

            d153(&n, 4, &mut out);
            assert_eq!(at(&out, 2, 1), avg2(i, x));
            assert_eq!(at(&out, 0, 3), avg2(l, k));
            assert_eq!(at(&out, 3, 0), avg3(a, b, c));
            assert_eq!(at(&out, 3, 3), avg3(k, j, i));
            assert_eq!(at(&out, 1, 3), avg3(l, k, j));
        }
    }

    /// `vpx_d63_predictor_4x4_c` / `vpx_d45_predictor_4x4_c` closed forms.
    #[test]
    fn four_by_four_diagonals_match_libvpx() {
        for seed in 0..50 {
            let n = neighbours(seed);
            let p: Vec<i32> = (0..8).map(|i| n.a(i)).collect();
            let mut out = [0u8; 16];
            d63_4x4(&n, &mut out);
            assert_eq!(out[3], avg2(p[3], p[4]));
            assert_eq!(out[2 * 4 + 3], avg2(p[4], p[5]));
            assert_eq!(out[3 * 4 + 3], avg3(p[4], p[5], p[6]));
            d45_4x4(&n, &mut out);
            assert_eq!(out[0], avg3(p[0], p[1], p[2]));
            assert_eq!(out[2 * 4 + 3], avg3(p[5], p[6], p[7]));
            assert_eq!(out[15], p[7] as u8);
        }
    }
}
