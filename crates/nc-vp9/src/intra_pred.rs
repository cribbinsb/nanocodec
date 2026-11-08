//! VP9 intra prediction of one transform block from the unfiltered
//! reconstruction (VP9 §8.5.1; libvpx `vp9_reconintra.c`
//! `build_intra_predictors`, BSD-3-Clause, see `THIRD_PARTY.md`).
//!
//! Implemented modes: DC, V, H and TM, which read only the row above, the
//! column to the left and the above-left sample. Unavailable edges take
//! VP9's fixed values: 127 above (and above-left), 129 to the left.
//! Coded blocks always lie inside the 8-aligned frame, so the reference's
//! beyond-the-edge replication never applies.

use nc_common::PlaneView;

use crate::types::IntraMode;

/// Fixed value of an unavailable above row.
const BASE_ABOVE: u8 = 127;
/// Fixed value of an unavailable left column (and of above-left when only
/// the row above is available).
const BASE_LEFT: u8 = 129;

/// Which neighbours of the transform block are available.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Edges {
    pub top: bool,
    pub left: bool,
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
    let mut above = [BASE_ABOVE; 32];
    let mut left = [BASE_LEFT; 32];
    let mut above_left = BASE_ABOVE;
    if edges.top {
        above[..side].copy_from_slice(&recon.row(y - 1)[x..x + side]);
        above_left = if edges.left {
            recon.row(y - 1)[x - 1]
        } else {
            BASE_LEFT
        };
    }
    if edges.left {
        for (i, sample) in left[..side].iter_mut().enumerate() {
            *sample = recon.row(y + i)[x - 1];
        }
    }
    let (above, left) = (&above[..side], &left[..side]);
    match mode {
        IntraMode::Dc => {
            let dc = dc_value(edges, above, left, side);
            out[..side * side].fill(dc);
        }
        IntraMode::V => {
            for row in out.chunks_exact_mut(side).take(side) {
                row.copy_from_slice(above);
            }
        }
        IntraMode::H => {
            for (row, &value) in out.chunks_exact_mut(side).zip(left) {
                row.fill(value);
            }
        }
        IntraMode::Tm => {
            for (row, &l) in out.chunks_exact_mut(side).zip(left) {
                for (sample, &a) in row.iter_mut().zip(above) {
                    *sample =
                        (i32::from(l) + i32::from(a) - i32::from(above_left)).clamp(0, 255) as u8;
                }
            }
        }
        _ => unreachable!("directional intra modes are not coded"),
    }
}

/// `dc_pred[left][top]`: the rounded mean of the available edges, 128 if none.
fn dc_value(edges: Edges, above: &[u8], left: &[u8], side: usize) -> u8 {
    let sum = |edge: &[u8]| edge.iter().map(|&s| u32::from(s)).sum::<u32>();
    let (total, count) = match (edges.top, edges.left) {
        (true, true) => (sum(above) + sum(left), 2 * side as u32),
        (true, false) => (sum(above), side as u32),
        (false, true) => (sum(left), side as u32),
        (false, false) => return 128,
    };
    ((total + count / 2) / count) as u8
}
