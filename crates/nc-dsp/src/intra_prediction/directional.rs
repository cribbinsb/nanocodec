//! AV1 directional intra prediction at any angle (AV1 §7.11.2.4), without
//! the intra edge filter and edge upsampling (`enable_intra_edge_filter = 0`
//! in our sequence header): every sample interpolates two edge samples at
//! 1/32 precision.
//!
//! Scalar reference. The derivative table and the zone rules follow libaom
//! `av1/common/reconintra.{c,h}` (`dr_intra_derivative`,
//! `av1_dr_prediction_z{1,2,3}_c`; BSD-2-Clause, Copyright (c) 2016, Alliance
//! for Open Media; see `THIRD_PARTY.md`).

use nc_common::PlaneViewMut;

use super::IntraEdges;

/// Angle of pure vertical prediction (degrees).
const VERTICAL: u16 = 90;
/// Angle of pure horizontal prediction (degrees).
const HORIZONTAL: u16 = 180;
/// Directional angles lie strictly between zero and this.
const MAX_ANGLE: u16 = 270;
/// Fractional bits of an edge position.
const POSITION_BITS: u32 = 6;
/// Interpolation weights sum to `1 << WEIGHT_BITS`.
const WEIGHT_BITS: u32 = 5;
const WEIGHT_SCALE: i32 = 1 << WEIGHT_BITS;
/// Mask of a position's interpolation weight after dropping one bit.
const WEIGHT_MASK: i32 = WEIGHT_SCALE - 1;

/// Position step per unit distance, 64 × cot(angle), at the angles the
/// nominal directions and their deltas reach (`dr_intra_derivative`; the
/// zero entries are never read).
const DERIVATIVE: [i32; 90] = [
    0, 0, 0, 1023, 0, 0, 547, 0, 0, 372, 0, 0, 0, 0, 273, 0, 0, 215, 0, 0, 178, 0, 0, 151, 0, 0,
    132, 0, 0, 116, 0, 0, 102, 0, 0, 0, 90, 0, 0, 80, 0, 0, 71, 0, 0, 64, 0, 0, 57, 0, 0, 51, 0, 0,
    45, 0, 0, 0, 40, 0, 0, 35, 0, 0, 31, 0, 0, 27, 0, 0, 23, 0, 0, 19, 0, 0, 15, 0, 0, 0, 0, 11, 0,
    0, 7, 0, 0, 3, 0, 0,
];

impl IntraEdges {
    /// Predict the square from the edges at `angle` degrees (a nominal
    /// direction plus `3 * angle_delta`).
    ///
    /// # Panics
    ///
    /// If `angle` is not strictly between 0 and 270 degrees, or the
    /// destination does not match the edge size.
    pub fn predict_angle(&self, angle: u16, dst: &mut PlaneViewMut<'_>) {
        let n = self.size;
        assert!(dst.width() == n && dst.height() == n);
        assert!(angle > 0 && angle < MAX_ANGLE, "directional angle {angle}");
        match angle {
            VERTICAL => (0..n).for_each(|i| dst.row_mut(i)[..n].copy_from_slice(&self.above[..n])),
            HORIZONTAL => (0..n).for_each(|i| dst.row_mut(i)[..n].fill(self.left[i])),
            a if a < VERTICAL => self.zone1(DERIVATIVE[usize::from(a)], dst),
            a if a < HORIZONTAL => self.zone2(
                DERIVATIVE[usize::from(HORIZONTAL - a)],
                DERIVATIVE[usize::from(a - VERTICAL)],
                dst,
            ),
            a => self.zone3(DERIVATIVE[usize::from(MAX_ANGLE - a)], dst),
        }
    }

    /// `AboveRow[index]`, with index −1 the corner.
    fn above_at(&self, index: i32) -> i32 {
        usize::try_from(index).map_or(i32::from(self.corner), |i| i32::from(self.above[i]))
    }

    /// `LeftCol[index]`, with index −1 the corner.
    fn left_at(&self, index: i32) -> i32 {
        usize::try_from(index).map_or(i32::from(self.corner), |i| i32::from(self.left[i]))
    }

    /// Angles below 90: from the above row only, which ends at
    /// `AboveRow[2n − 1]`.
    fn zone1(&self, dx: i32, dst: &mut PlaneViewMut<'_>) {
        let n = self.size as i32;
        let max_base = 2 * n - 1;
        for i in 0..n {
            let position = (i + 1) * dx;
            let weight = (position >> 1) & WEIGHT_MASK;
            let row = &mut dst.row_mut(i as usize)[..n as usize];
            for (j, sample) in (0..n).zip(row.iter_mut()) {
                let base = (position >> POSITION_BITS) + j;
                *sample = if base < max_base {
                    interpolate(self.above_at(base), self.above_at(base + 1), weight)
                } else {
                    self.above[max_base as usize]
                };
            }
        }
    }

    /// Angles between 90 and 180: from the above row where the projection
    /// lands on it (or its corner), else from the left column.
    fn zone2(&self, dx: i32, dy: i32, dst: &mut PlaneViewMut<'_>) {
        let n = self.size as i32;
        for i in 0..n {
            let row = &mut dst.row_mut(i as usize)[..n as usize];
            for (j, sample) in (0..n).zip(row.iter_mut()) {
                let position = (j << POSITION_BITS) - (i + 1) * dx;
                let base = position >> POSITION_BITS;
                *sample = if base >= -1 {
                    let weight = (position >> 1) & WEIGHT_MASK;
                    interpolate(self.above_at(base), self.above_at(base + 1), weight)
                } else {
                    let position = (i << POSITION_BITS) - (j + 1) * dy;
                    let base = position >> POSITION_BITS;
                    let weight = (position >> 1) & WEIGHT_MASK;
                    interpolate(self.left_at(base), self.left_at(base + 1), weight)
                };
            }
        }
    }

    /// Angles above 180: from the left column only, which ends at
    /// `LeftCol[2n − 1]`.
    fn zone3(&self, dy: i32, dst: &mut PlaneViewMut<'_>) {
        let n = self.size as i32;
        let max_base = 2 * n - 1;
        for j in 0..n {
            let position = (j + 1) * dy;
            let weight = (position >> 1) & WEIGHT_MASK;
            for i in 0..n {
                let base = (position >> POSITION_BITS) + i;
                dst.row_mut(i as usize)[j as usize] = if base < max_base {
                    interpolate(self.left_at(base), self.left_at(base + 1), weight)
                } else {
                    self.left[max_base as usize]
                };
            }
        }
    }
}

/// `Round2(a * (32 − weight) + b * weight, 5)`.
fn interpolate(a: i32, b: i32, weight: i32) -> u8 {
    ((a * (WEIGHT_SCALE - weight) + b * weight + WEIGHT_SCALE / 2) >> WEIGHT_BITS) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intra_prediction::{EdgeExtension, IntraMode};
    use nc_common::Plane;

    /// A picture with distinct samples, so a wrong edge index shows.
    fn ramp(width: usize, height: usize) -> Plane {
        let mut plane = Plane::new(width, height, 0).unwrap();
        let mut view = plane.view_mut();
        for y in 0..height {
            for (x, sample) in view.row_mut(y)[..width].iter_mut().enumerate() {
                *sample = ((x * 7 + y * 13) % 251) as u8;
            }
        }
        plane
    }

    fn predict(edges: &IntraEdges, angle: u16, n: usize) -> Plane {
        let mut dst = Plane::new(n, n, 0).unwrap();
        edges.predict_angle(angle, &mut dst.view_mut());
        dst
    }

    #[test]
    fn exact_diagonals_copy_edge_samples() {
        // At 45 degrees dx = 64: sample (i, j) is AboveRow[i + j + 1].
        let plane = ramp(32, 32);
        let edges = IntraEdges::extended(
            &plane,
            8,
            8,
            8,
            EdgeExtension {
                above_right: true,
                below_left: true,
            },
        );
        let out = predict(&edges, 45, 8);
        for i in 0..8 {
            for j in 0..8 {
                let k = (i + j + 1).min(15);
                assert_eq!(out.view().row(i)[j], plane.view().row(7)[8 + k]);
            }
        }
        // At 135 degrees: (i, j) is AboveRow[j − i − 1], the corner on the
        // diagonal and LeftCol[i − j − 1] below it.
        let out = predict(&edges, 135, 8);
        for i in 0..8 {
            for j in 0..8 {
                let expected = match j.cmp(&i) {
                    std::cmp::Ordering::Greater => plane.view().row(7)[8 + j - i - 1],
                    std::cmp::Ordering::Equal => plane.view().row(7)[7],
                    std::cmp::Ordering::Less => plane.view().row(8 + i - j - 1)[7],
                };
                assert_eq!(out.view().row(i)[j], expected, "({i}, {j})");
            }
        }
    }

    #[test]
    fn missing_extensions_repeat_the_last_edge_sample() {
        let plane = ramp(32, 32);
        let edges = IntraEdges::new(&plane, 8, 8, 8);
        let last = plane.view().row(7)[15];
        // At 45 degrees the bottom-right sample reads past the block's edge.
        assert_eq!(predict(&edges, 45, 8).view().row(7)[7], last);
        let last = plane.view().row(15)[7];
        assert_eq!(predict(&edges, 203, 8).view().row(7)[7], last);
    }

    #[test]
    fn nominal_axis_angles_match_the_axis_modes() {
        let plane = ramp(32, 32);
        let edges = IntraEdges::new(&plane, 16, 8, 8);
        for (mode, angle) in [(IntraMode::Vertical, 90), (IntraMode::Horizontal, 180)] {
            let mut by_mode = Plane::new(8, 8, 0).unwrap();
            edges.predict(mode, &mut by_mode.view_mut());
            let by_angle = predict(&edges, angle, 8);
            for y in 0..8 {
                assert_eq!(by_mode.view().row(y)[..8], by_angle.view().row(y)[..8]);
            }
        }
    }

    #[test]
    fn flat_edges_stay_flat_at_every_reachable_angle() {
        let mut plane = Plane::new(128, 128, 0).unwrap();
        plane.view_mut().fill(91);
        for n in [4, 8, 16, 32, 64] {
            let edges = IntraEdges::extended(
                &plane,
                n,
                n,
                n,
                EdgeExtension {
                    above_right: true,
                    below_left: true,
                },
            );
            for mode in IntraMode::ALL {
                let Some(nominal) = mode.nominal_angle() else {
                    continue;
                };
                for delta in -3i16..=3 {
                    let angle = (i16::try_from(nominal).unwrap() + 3 * delta) as u16;
                    let out = predict(&edges, angle, n);
                    for y in 0..n {
                        assert!(out.view().row(y)[..n].iter().all(|&v| v == 91), "{angle}");
                    }
                }
            }
        }
    }
}
