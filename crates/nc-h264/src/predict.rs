//! Intra DC prediction (H.264 §8.3.3.3 luma `Intra_16x16` DC, §8.3.4.1–3
//! chroma DC).
//!
//! Neighbours are reconstructed samples of the current picture. With a single
//! slice and no constrained intra prediction, a neighbour is available
//! exactly when it lies inside the (coded) picture.

use nc_common::PlaneView;

/// Value used when no neighbour is available: `1 << (BitDepth - 1)`.
const NO_NEIGHBOUR_DC: u8 = 128;

/// Sum of the `len` samples above `(x, y)`, if that row exists.
fn sum_above(recon: &PlaneView<'_>, x: usize, y: usize, len: usize) -> Option<u32> {
    (y > 0).then(|| {
        recon.row(y - 1)[x..x + len]
            .iter()
            .map(|&s| u32::from(s))
            .sum()
    })
}

/// Sum of the `len` samples left of `(x, y)`, if that column exists.
fn sum_left(recon: &PlaneView<'_>, x: usize, y: usize, len: usize) -> Option<u32> {
    (x > 0).then(|| (y..y + len).map(|r| u32::from(recon.row(r)[x - 1])).sum())
}

/// `Intra_16x16` DC predictor of the macroblock at `(x, y)` (§8.3.3.3).
pub fn luma_dc_16x16(recon: &PlaneView<'_>, x: usize, y: usize) -> u8 {
    match (sum_above(recon, x, y, 16), sum_left(recon, x, y, 16)) {
        (Some(top), Some(left)) => ((top + left + 16) >> 5) as u8,
        (Some(one), None) | (None, Some(one)) => ((one + 8) >> 4) as u8,
        (None, None) => NO_NEIGHBOUR_DC,
    }
}

/// Chroma DC predictors of the four 4x4 blocks of the 8x8 chroma block at
/// `(x, y)`, in raster order (§8.3.4.1–8.3.4.3). The rule depends on the
/// block's position: the top-right block prefers the samples above, the
/// bottom-left block the samples to the left, the other two average both.
pub fn chroma_dc_8x8(recon: &PlaneView<'_>, x: usize, y: usize) -> [u8; 4] {
    let mut out = [NO_NEIGHBOUR_DC; 4];
    for (blk, dc) in out.iter_mut().enumerate() {
        let (xo, yo) = (x + 4 * (blk % 2), y + 4 * (blk / 2));
        // Neighbours of a 4x4 chroma block are only those of the whole 8x8
        // block: the samples above row y and left of column x.
        let top = sum_above(recon, xo, y, 4);
        let left = sum_left(recon, x, yo, 4);
        let avg4 = |s: u32| ((s + 2) >> 2) as u8;
        *dc = match (blk, top, left) {
            (0 | 3, Some(t), Some(l)) => ((t + l + 4) >> 3) as u8,
            // Top-right block: above first, then left.
            (1, Some(t), _) | (0 | 2 | 3, Some(t), None) => avg4(t),
            // Bottom-left block: left first, then above.
            (2, _, Some(l)) | (0 | 1 | 3, None, Some(l)) => avg4(l),
            _ => NO_NEIGHBOUR_DC,
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plane(width: usize, height: usize, f: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .map(|(x, y)| f(x, y))
            .collect()
    }

    #[test]
    fn luma_dc_cases() {
        let data = plane(32, 32, |x, y| {
            if y < 16 {
                100
            } else if x < 16 {
                50
            } else {
                0
            }
        });
        let view = PlaneView::new(&data, 32, 32, 32).unwrap();
        assert_eq!(luma_dc_16x16(&view, 0, 0), 128);
        // Bottom-right MB: above = 100s, left = 50s.
        assert_eq!(luma_dc_16x16(&view, 16, 16), 75);
        // Top-right MB: only the left (100s) is available.
        assert_eq!(luma_dc_16x16(&view, 16, 0), 100);
    }

    #[test]
    fn chroma_dc_position_rules() {
        // Above row = 40, left column = 80.
        let data = plane(16, 16, |x, y| {
            if y == 7 {
                40
            } else if x == 7 {
                80
            } else {
                0
            }
        });
        let view = PlaneView::new(&data, 16, 16, 16).unwrap();
        assert_eq!(chroma_dc_8x8(&view, 8, 8), [60, 40, 80, 60]);
        // Top-left of the picture: only the left neighbour of the block below.
        assert_eq!(chroma_dc_8x8(&view, 0, 0), [128; 4]);
    }
}
