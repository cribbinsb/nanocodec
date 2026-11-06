//! Coefficient scan orders (HEVC §6.5.3, §7.3.8.11).
//!
//! Intra DC blocks always use the up-right diagonal scan (`scanIdx` 0): a
//! transform block is split into 4x4 sub-blocks visited in diagonal order,
//! and each sub-block's coefficients are visited in the same 4x4 diagonal
//! order.

use crate::transform::{MAX_LOG2, MIN_LOG2};

/// Coefficients per 4x4 sub-block.
pub const SUB_BLOCK_COEFFS: usize = 16;
/// log2 of the sub-block side.
pub const SUB_BLOCK_LOG2: u8 = 2;

/// The up-right diagonal scan of a `size`-square array (HEVC §6.5.3):
/// `(x, y)` positions in scan order.
#[must_use]
pub fn up_right_diagonal(size: usize) -> Vec<(usize, usize)> {
    let mut order = Vec::with_capacity(size * size);
    let (mut x, mut y) = (0isize, 0isize);
    while order.len() < size * size {
        while y >= 0 {
            if (x as usize) < size && (y as usize) < size {
                order.push((x as usize, y as usize));
            }
            y -= 1;
            x += 1;
        }
        y = x;
        x = 0;
    }
    order
}

/// Scan order of one transform size.
#[derive(Debug, Clone)]
pub struct Scan {
    /// log2 of the transform side.
    pub log2: u8,
    /// Sub-block positions `(xS, yS)` in scan order.
    pub sub_blocks: Vec<(usize, usize)>,
    /// Raster index (`y * size + x`) of each coefficient, in scan order:
    /// sub-block `i` covers entries `16 * i .. 16 * i + 16`.
    pub positions: Vec<usize>,
}

impl Scan {
    /// The diagonal scan of a `2^log2`-square transform block.
    #[must_use]
    pub fn diagonal(log2: u8) -> Self {
        let size = 1usize << log2;
        let sub_blocks = up_right_diagonal(size >> SUB_BLOCK_LOG2);
        let in_block = up_right_diagonal(1 << SUB_BLOCK_LOG2);
        let positions = sub_blocks
            .iter()
            .flat_map(|&(xs, ys)| {
                in_block.iter().map(move |&(x, y)| {
                    ((ys << SUB_BLOCK_LOG2) + y) * size + (xs << SUB_BLOCK_LOG2) + x
                })
            })
            .collect();
        Self {
            log2,
            sub_blocks,
            positions,
        }
    }
}

/// Diagonal scans of every transform size, indexed by `log2 - MIN_LOG2`.
#[derive(Debug, Clone)]
pub struct Scans(Vec<Scan>);

impl Scans {
    /// Build all scans once per encoder.
    #[must_use]
    pub fn new() -> Self {
        Self((MIN_LOG2..=MAX_LOG2).map(Scan::diagonal).collect())
    }

    /// The scan of a `2^log2` transform.
    #[must_use]
    pub fn get(&self, log2: u8) -> &Scan {
        &self.0[usize::from(log2 - MIN_LOG2)]
    }
}

impl Default for Scans {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_by_four_diagonal_matches_the_specification() {
        // HEVC §6.5.3: (0,0) (0,1) (1,0) (0,2) (1,1) (2,0) ...
        let order = up_right_diagonal(4);
        assert_eq!(
            &order[..6],
            &[(0, 0), (0, 1), (1, 0), (0, 2), (1, 1), (2, 0)]
        );
        assert_eq!(order[15], (3, 3));
    }

    #[test]
    fn block_scan_visits_every_coefficient_once() {
        for log2 in MIN_LOG2..=MAX_LOG2 {
            let scan = Scan::diagonal(log2);
            let mut seen = scan.positions.clone();
            seen.sort_unstable();
            assert_eq!(seen, (0..1usize << (2 * log2)).collect::<Vec<_>>());
        }
    }
}
