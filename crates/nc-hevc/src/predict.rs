//! HEVC intra prediction. Bring-up implements `INTRA_DC` only (HEVC
//! §8.4.4.2.5), including the reference sample substitution of §8.4.4.2.2
//! as it affects DC.
//!
//! DC reads only the `n` samples above and the `n` to the left. Those are
//! available exactly when the block is not on the top (left) picture edge:
//! with one slice and no tiles, everything above or to the left has already
//! been decoded. Substitution then gives:
//! - neither side: every reference sample is `1 << (BitDepth − 1)`;
//! - no left column: it is filled with the first sample above;
//! - no row above: it is filled with the top sample of the left column.
//!
//! Reference sample filtering (§8.4.4.2.3) never applies to DC.

use nc_common::Plane;

/// Reference value when no neighbour exists: `1 << (BitDepth − 1)`.
const NO_NEIGHBOURS: u8 = 128;
/// Largest transform block side, the largest DC prediction.
const MAX_SIZE: usize = crate::transform::MAX_SIZE;
/// DC edge smoothing applies to luma blocks smaller than this (§8.4.4.2.5).
const EDGE_FILTER_MAX_SIZE: usize = 32;

/// DC prediction of the `n`x`n` block at `(x, y)` of `plane` into `out`
/// (row-major). `luma` enables the luma-only edge filter.
pub fn predict_dc(plane: &Plane, x: usize, y: usize, n: usize, luma: bool, out: &mut [u8]) {
    let view = plane.view();
    // Reference samples after substitution (stack buffers: called per block).
    let (mut top, mut left) = ([NO_NEIGHBOURS; MAX_SIZE], [NO_NEIGHBOURS; MAX_SIZE]);
    let (top, left) = (&mut top[..n], &mut left[..n]);
    if y > 0 {
        top.copy_from_slice(&view.row(y - 1)[x..x + n]);
    }
    if x > 0 {
        for (l, r) in left.iter_mut().zip(y..) {
            *l = view.row(r)[x - 1];
        }
    }
    match (y > 0, x > 0) {
        (true, false) => left.fill(top[0]),
        (false, true) => top.fill(left[0]),
        _ => {}
    }

    let sum: u32 = top.iter().chain(left.iter()).map(|&v| u32::from(v)).sum();
    let log2 = n.trailing_zeros();
    let dc = ((sum + n as u32) >> (log2 + 1)) as u8;
    out[..n * n].fill(dc);

    if luma && n < EDGE_FILTER_MAX_SIZE {
        let dc = u32::from(dc);
        out[0] = ((u32::from(left[0]) + 2 * dc + u32::from(top[0]) + 2) >> 2) as u8;
        for i in 1..n {
            out[i] = ((u32::from(top[i]) + 3 * dc + 2) >> 2) as u8;
            out[i * n] = ((u32::from(left[i]) + 3 * dc + 2) >> 2) as u8;
        }
    }
}
