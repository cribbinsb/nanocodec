//! Shared DC, axis-aligned, AV1 smooth and Paeth intra prediction.
//! The AV2 kernels (all modes, AVM edge rules) are in [`av2`].
//!
//! Prediction formulas, edge defaults and smooth weights follow libaom
//! `aom_dsp/intrapred.c`, `intrapred_common.h` and `av1/common/reconintra.c`
//! (BSD-2-Clause, Copyright (c) 2016, Alliance for Open Media;
//! see `THIRD_PARTY.md`).

pub mod av2;

use nc_common::{Plane, PlaneViewMut};

/// Base value when no neighbours are available: `1 << (BitDepth - 1)`.
const DC_NO_NEIGHBOURS: u8 = 128;
/// Largest square AV1 intra block in our subset.
const MAX_INTRA_SIZE: usize = 64;
/// Smooth weights have eight fractional bits (AV1 §7.11.2).
const SMOOTH_SHIFT: u32 = 8;
const SMOOTH_SCALE: u32 = 1 << SMOOTH_SHIFT;

/// The DC prediction value of the `size`×`size` block at `(x, y)` of
/// `plane`, from the already-reconstructed row above and column to the
/// left. `have_above` / `have_left` say whether those neighbours exist
/// (they do not at the top or left edge of the tile).
#[must_use]
pub fn dc_value(
    plane: &Plane,
    x: usize,
    y: usize,
    size: usize,
    have_above: bool,
    have_left: bool,
) -> u8 {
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
    match (have_above, have_left) {
        // (w + h) = 2 * size, so the spec's division is an exact shift here.
        (true, true) => ((above_sum() + left_sum() + size as u32) >> (log2 + 1)) as u8,
        (true, false) => ((above_sum() + half) >> log2) as u8,
        (false, true) => ((left_sum() + half) >> log2) as u8,
        (false, false) => DC_NO_NEIGHBOURS,
    }
}

/// The supported AV1 luma intra modes, with their standard symbol values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum IntraMode {
    /// Mean of the available above/left edges.
    #[default]
    Dc = 0,
    /// Copy the above edge down each column (90 degrees).
    Vertical = 1,
    /// Copy the left edge across each row (180 degrees).
    Horizontal = 2,
    /// Blend both edges toward the opposite corner estimates.
    Smooth = 9,
    /// Smooth interpolation down each column.
    SmoothVertical = 10,
    /// Smooth interpolation across each row.
    SmoothHorizontal = 11,
    /// Choose the edge sample nearest a planar extrapolation.
    Paeth = 12,
}

impl IntraMode {
    /// Modes requiring no directional-angle syntax.
    pub const NON_DIRECTIONAL: [Self; 5] = [
        Self::Dc,
        Self::Smooth,
        Self::SmoothVertical,
        Self::SmoothHorizontal,
        Self::Paeth,
    ];
    /// The non-directional set plus vertical and horizontal prediction.
    pub const EXTENDED: [Self; 7] = [
        Self::Dc,
        Self::Vertical,
        Self::Horizontal,
        Self::Smooth,
        Self::SmoothVertical,
        Self::SmoothHorizontal,
        Self::Paeth,
    ];

    /// The mode's `YMode` symbol.
    #[must_use]
    pub const fn symbol(self) -> usize {
        self as usize
    }

    /// Directional-mode CDF index for the zero angle delta, if needed.
    #[must_use]
    pub const fn angle_context(self) -> Option<usize> {
        match self {
            Self::Vertical => Some(0),
            Self::Horizontal => Some(1),
            _ => None,
        }
    }
}

/// Reconstructed neighbours for a square prediction, extended exactly as
/// AV1 specifies when the above or left tile edge is missing.
#[derive(Debug)]
pub struct IntraEdges {
    above: [u8; MAX_INTRA_SIZE],
    left: [u8; MAX_INTRA_SIZE],
    corner: u8,
    dc: u8,
    size: usize,
}

impl IntraEdges {
    /// Read the available neighbours of the square at `(x, y)`.
    ///
    /// # Panics
    ///
    /// If `size` is not 4/8/16/32/64 or the block lies outside `plane`.
    #[must_use]
    pub fn new(plane: &Plane, x: usize, y: usize, size: usize) -> Self {
        assert!([4, 8, 16, 32, 64].contains(&size));
        let view = plane.view();
        assert!(x + size <= view.width() && y + size <= view.height());
        let mut edges = Self {
            above: [DC_NO_NEIGHBOURS - 1; MAX_INTRA_SIZE],
            left: [DC_NO_NEIGHBOURS + 1; MAX_INTRA_SIZE],
            corner: DC_NO_NEIGHBOURS,
            dc: dc_value(plane, x, y, size, y > 0, x > 0),
            size,
        };
        if y > 0 {
            edges.above[..size].copy_from_slice(&view.row(y - 1)[x..x + size]);
        }
        if x > 0 {
            for (r, sample) in edges.left[..size].iter_mut().enumerate() {
                *sample = view.row(y + r)[x - 1];
            }
        }
        if y == 0 && x > 0 {
            edges.above.fill(edges.left[0]);
        }
        if x == 0 && y > 0 {
            edges.left.fill(edges.above[0]);
        }
        edges.corner = match (y > 0, x > 0) {
            (true, true) => view.row(y - 1)[x - 1],
            (true, false) => edges.above[0],
            (false, true) => edges.left[0],
            (false, false) => DC_NO_NEIGHBOURS,
        };
        edges
    }

    /// Fill a square destination using the selected mode.
    ///
    /// # Panics
    ///
    /// If the destination does not match the square edge size.
    pub fn predict(&self, mode: IntraMode, dst: &mut PlaneViewMut<'_>) {
        let n = self.size;
        assert!(dst.width() == n && dst.height() == n);
        if mode == IntraMode::Dc {
            dst.fill(self.dc);
            return;
        }
        let weights = &SMOOTH_WEIGHTS[n - 4..2 * n - 4];
        for y in 0..n {
            let row = &mut dst.row_mut(y)[..n];
            match mode {
                IntraMode::Vertical => row.copy_from_slice(&self.above[..n]),
                IntraMode::Horizontal => row.fill(self.left[y]),
                IntraMode::Paeth => {
                    for (x, pixel) in row.iter_mut().enumerate() {
                        *pixel = paeth(self.left[y], self.above[x], self.corner);
                    }
                }
                IntraMode::Smooth | IntraMode::SmoothVertical | IntraMode::SmoothHorizontal => {
                    let wy = u32::from(weights[y]);
                    for (x, pixel) in row.iter_mut().enumerate() {
                        let wx = u32::from(weights[x]);
                        let vertical = wy * u32::from(self.above[x])
                            + (SMOOTH_SCALE - wy) * u32::from(self.left[n - 1]);
                        let horizontal = wx * u32::from(self.left[y])
                            + (SMOOTH_SCALE - wx) * u32::from(self.above[n - 1]);
                        *pixel = match mode {
                            IntraMode::Smooth => {
                                ((vertical + horizontal + SMOOTH_SCALE) >> (SMOOTH_SHIFT + 1)) as u8
                            }
                            IntraMode::SmoothVertical => {
                                ((vertical + SMOOTH_SCALE / 2) >> SMOOTH_SHIFT) as u8
                            }
                            _ => ((horizontal + SMOOTH_SCALE / 2) >> SMOOTH_SHIFT) as u8,
                        };
                    }
                }
                IntraMode::Dc => unreachable!("DC handled above"),
            }
        }
    }
}

fn paeth(left: u8, top: u8, corner: u8) -> u8 {
    let base = i32::from(left) + i32::from(top) - i32::from(corner);
    let dl = (base - i32::from(left)).abs();
    let dt = (base - i32::from(top)).abs();
    let dc = (base - i32::from(corner)).abs();
    if dl <= dt && dl <= dc {
        left
    } else if dt <= dc {
        top
    } else {
        corner
    }
}

/// AV1 smooth weights for sizes 4, 8, 16, 32 and 64, concatenated.
const SMOOTH_WEIGHTS: [u8; 124] = [
    255, 149, 85, 64, 255, 197, 146, 105, 73, 50, 37, 32, 255, 225, 196, 170, 145, 123, 102, 84,
    68, 54, 43, 33, 26, 20, 17, 16, 255, 240, 225, 210, 196, 182, 169, 157, 145, 133, 122, 111,
    101, 92, 83, 74, 66, 59, 52, 45, 39, 34, 29, 25, 21, 17, 14, 12, 10, 9, 8, 8, 255, 248, 240,
    233, 225, 218, 210, 203, 196, 189, 182, 176, 169, 163, 156, 150, 144, 138, 133, 127, 121, 116,
    111, 106, 101, 96, 91, 86, 82, 77, 73, 69, 65, 61, 57, 54, 50, 47, 44, 41, 38, 35, 32, 29, 27,
    25, 22, 20, 18, 16, 15, 13, 12, 10, 9, 8, 7, 6, 6, 5, 5, 4, 4, 4,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_edges_stay_flat_with_either_neighbour_missing() {
        for n in [4, 8, 16, 32, 64] {
            let mut plane = Plane::new(2 * n, 2 * n, 0).unwrap();
            plane.view_mut().fill(73);
            for (x, y) in [(n, n), (0, n), (n, 0)] {
                let edges = IntraEdges::new(&plane, x, y, n);
                for mode in IntraMode::EXTENDED {
                    let mut dst = Plane::new(n, n, 0).unwrap();
                    edges.predict(mode, &mut dst.view_mut());
                    for row in 0..n {
                        assert!(
                            dst.view().row(row).iter().all(|&pixel| pixel == 73),
                            "{mode:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn tile_corner_defaults_and_smooth_rounding() {
        let plane = Plane::new(8, 8, 0).unwrap();
        let edges = IntraEdges::new(&plane, 0, 0, 8);
        let mut dst = Plane::new(8, 8, 0).unwrap();
        for (mode, value) in [
            (IntraMode::Dc, 128),
            (IntraMode::Vertical, 127),
            (IntraMode::Horizontal, 129),
            (IntraMode::Paeth, 128),
        ] {
            edges.predict(mode, &mut dst.view_mut());
            assert!((0..8).all(|y| dst.view().row(y).iter().all(|&v| v == value)));
        }
        edges.predict(IntraMode::SmoothVertical, &mut dst.view_mut());
        assert_eq!(dst.view().row(0)[0], 127);
        assert_eq!(dst.view().row(7)[0], 129);
        edges.predict(IntraMode::SmoothHorizontal, &mut dst.view_mut());
        assert_eq!(dst.view().row(0)[0], 129);
        assert_eq!(dst.view().row(0)[7], 127);
    }

    #[test]
    fn smooth_four_by_four_has_known_corner_values() {
        let mut plane = Plane::new(8, 8, 0).unwrap();
        plane.view_mut().row_mut(3)[4..8].copy_from_slice(&[10, 20, 30, 40]);
        for (row, value) in [50, 60, 70, 80].into_iter().enumerate() {
            plane.view_mut().row_mut(4 + row)[3] = value;
        }
        let edges = IntraEdges::new(&plane, 4, 4, 4);
        let mut dst = Plane::new(4, 4, 0).unwrap();
        edges.predict(IntraMode::Smooth, &mut dst.view_mut());
        assert_eq!(
            [
                dst.view().row(0)[0],
                dst.view().row(0)[3],
                dst.view().row(3)[0],
                dst.view().row(3)[3]
            ],
            [30, 41, 71, 60]
        );
    }

    #[test]
    fn paeth_ties_prefer_left_then_above() {
        assert_eq!(paeth(0, 30, 20), 0);
        assert_eq!(paeth(30, 0, 20), 0);
        assert_eq!(paeth(50, 10, 30), 30);
    }
}
