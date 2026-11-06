//! AV1 intra prediction. Bring-up implements `DC_PRED` only (AV1 §7.11.2.5).

use nc_common::Plane;

/// Base value when no neighbours are available: `1 << (BitDepth - 1)`.
const DC_NO_NEIGHBOURS: u8 = 128;

/// DC prediction of the `size`×`size` block at `(x, y)` of `plane`, from the
/// already-reconstructed row above and column to the left. `have_above` /
/// `have_left` say whether those neighbours exist (they do not at the top
/// or left edge of the tile). Writes `size * size` samples row-major.
pub fn predict_dc(
    plane: &Plane,
    x: usize,
    y: usize,
    size: usize,
    have_above: bool,
    have_left: bool,
    out: &mut [u8],
) {
    let view = plane.view();
    let log2 = size.trailing_zeros();
    let above_sum = || -> u32 {
        view.row(y - 1)[x..x + size]
            .iter()
            .map(|&v| u32::from(v))
            .sum()
    };
    let left_sum = || -> u32 { (y..y + size).map(|r| u32::from(view.row(r)[x - 1])).sum() };
    let half = (size / 2) as u32;
    let dc = match (have_above, have_left) {
        // (w + h) = 2 * size, so the spec's division is an exact shift here.
        (true, true) => ((above_sum() + left_sum() + size as u32) >> (log2 + 1)) as u8,
        (true, false) => ((above_sum() + half) >> log2) as u8,
        (false, true) => ((left_sum() + half) >> log2) as u8,
        (false, false) => DC_NO_NEIGHBOURS,
    };
    out[..size * size].fill(dc);
}
