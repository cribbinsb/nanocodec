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
/// DC edge smoothing applies to luma blocks smaller than this (§8.4.4.2.5).
const EDGE_FILTER_MAX_SIZE: usize = 32;

/// DC prediction of the `n`x`n` block at `(x, y)` of `plane` into `out`
/// (row-major). `luma` enables the luma-only edge filter.
pub fn predict_dc(plane: &Plane, x: usize, y: usize, n: usize, luma: bool, out: &mut [u8]) {
    let view = plane.view();
    let (top, left): (Vec<u8>, Vec<u8>) = match (y > 0, x > 0) {
        (true, true) => (
            view.row(y - 1)[x..x + n].to_vec(),
            (y..y + n).map(|r| view.row(r)[x - 1]).collect(),
        ),
        (true, false) => {
            let top = view.row(y - 1)[x..x + n].to_vec();
            let fill = top[0];
            (top, vec![fill; n])
        }
        (false, true) => {
            let left: Vec<u8> = (y..y + n).map(|r| view.row(r)[x - 1]).collect();
            (vec![left[0]; n], left)
        }
        (false, false) => (vec![NO_NEIGHBOURS; n], vec![NO_NEIGHBOURS; n]),
    };

    let sum: u32 = top.iter().chain(&left).map(|&v| u32::from(v)).sum();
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
