//! The self-guided filter of loop restoration (AV1 §7.17.3): up to two
//! box-filter passes (radius 2 on every other row, radius 1 on every row)
//! whose outputs are blended with the source by the unit's projection
//! weights.
//!
//! The arithmetic follows libaom's `av1_selfguided_restoration_c` and
//! `av1_apply_selfguided_restoration_c`, with `av1_sgr_params`,
//! `av1_x_by_xplus1` and `av1_one_by_x` (BSD-2-Clause, see
//! `THIRD_PARTY.md`).

use nc_common::{PlaneView, PlaneViewMut};

use super::{AV1_LR_BORDER, Av1SgrProj};

/// `SGRPROJ_RST_BITS`: extra precision of the filtered samples.
const RST_BITS: u32 = 4;
/// `SGRPROJ_PRJ_BITS`: precision of the projection weights.
const PRJ_BITS: u32 = 7;
/// `SGRPROJ_SGR_BITS`: precision of the blend factor `A`.
const SGR_BITS: u32 = 8;
/// `SGRPROJ_MTABLE_BITS`: precision of the scale `s`.
const MTABLE_BITS: u32 = 20;
/// `SGRPROJ_RECIP_BITS`: precision of `1 / n`.
const RECIP_BITS: u32 = 12;

/// `Sgr_Params` (AV1 §7.17.3): radius and scale of pass 0 and pass 1 by
/// set; radius 0 skips that pass.
const SGR_PARAMS: [[u32; 4]; 16] = [
    [2, 140, 1, 3236],
    [2, 112, 1, 2158],
    [2, 93, 1, 1618],
    [2, 80, 1, 1438],
    [2, 70, 1, 1295],
    [2, 58, 1, 1177],
    [2, 47, 1, 1079],
    [2, 37, 1, 996],
    [2, 30, 1, 925],
    [2, 25, 1, 863],
    [0, 0, 1, 2589],
    [0, 0, 1, 1618],
    [0, 0, 1, 1177],
    [0, 0, 1, 925],
    [2, 56, 0, 0],
    [2, 22, 0, 0],
];

/// Whether pass 0 (radius 2) and pass 1 (radius 1) of parameter set
/// `set` run: a set with a zero radius skips that pass.
pub(super) fn passes(set: u8) -> [bool; 2] {
    let [r0, _, r1, _] = SGR_PARAMS[usize::from(set)];
    [r0 > 0, r1 > 0]
}

/// `x / (x + 1)` in 1/256, with 0 mapped to 1 (libaom
/// `av1_x_by_xplus1`; equals the spec's `((z << 8) + z / 2) / (z + 1)`
/// formula for `0 < z < 255`).
fn x_by_xplus1(z: u32) -> u32 {
    match z {
        0 => 1,
        255.. => 256,
        _ => ((z << SGR_BITS) + z / 2) / (z + 1),
    }
}

/// `round(2^12 / n)` (`av1_one_by_x`).
fn one_by_x(n: u32) -> u32 {
    ((1 << RECIP_BITS) + n / 2) / n
}

/// The `A` (blend factor) and `B` (scaled mean) of one box-filter pass of
/// radius `radius` and scale `scale`, for the region's samples and a
/// 1-sample ring around them, on every row or (`every_other_row`) on rows
/// -1, 1, 3, ... only. Returned as `(w + 2) x (h + 2)` arrays.
fn box_statistics(
    window: &PlaneView<'_>,
    (w, h): (usize, usize),
    radius: usize,
    scale: u32,
    every_other_row: bool,
) -> (Vec<u32>, Vec<u32>) {
    let stride = w + 2;
    let mut factors = vec![0u32; stride * (h + 2)];
    let mut means = vec![0u32; stride * (h + 2)];
    let count = ((2 * radius + 1) * (2 * radius + 1)) as u32;
    let step = if every_other_row { 2 } else { 1 };
    for i in (0..h + 2).step_by(step) {
        // Window row of the box centre: region row i - 1.
        let centre_row = i + AV1_LR_BORDER - 1;
        for j in 0..w + 2 {
            let centre_col = j + AV1_LR_BORDER - 1;
            let (mut sum, mut squares) = (0u32, 0u32);
            for row in centre_row - radius..=centre_row + radius {
                for &sample in &window.row(row)[centre_col - radius..=centre_col + radius] {
                    sum += u32::from(sample);
                    squares += u32::from(sample) * u32::from(sample);
                }
            }
            let variance = (squares * count).saturating_sub(sum * sum);
            let z = (variance * scale + (1 << (MTABLE_BITS - 1))) >> MTABLE_BITS;
            let factor = x_by_xplus1(z);
            factors[i * stride + j] = factor;
            means[i * stride + j] = (((1 << SGR_BITS) - factor) * sum * one_by_x(count)
                + (1 << (RECIP_BITS - 1)))
                >> RECIP_BITS;
        }
    }
    (factors, means)
}

/// Filter output of the radius-2 pass (`flt0`): rows with box statistics
/// (odd rows of the ring-extended arrays) weigh their own neighbours 6/5;
/// the rows between weigh the rows above and below.
fn radius2_pass(window: &PlaneView<'_>, (w, h): (usize, usize), scale: u32) -> Vec<i32> {
    let (factors, means) = box_statistics(window, (w, h), 2, scale, true);
    let stride = w + 2;
    let mut out = vec![0i32; w * h];
    for i in 0..h {
        let source = &window.row(i + AV1_LR_BORDER)[AV1_LR_BORDER..];
        for j in 0..w {
            let k = (i + 1) * stride + j + 1;
            let (weighted_a, weighted_b, bits) = if i % 2 == 0 {
                let cross = |v: &[u32]| {
                    (v[k - stride] + v[k + stride]) * 6
                        + (v[k - 1 - stride]
                            + v[k - 1 + stride]
                            + v[k + 1 - stride]
                            + v[k + 1 + stride])
                            * 5
                };
                (cross(&factors), cross(&means), 5)
            } else {
                let row = |v: &[u32]| v[k] * 6 + (v[k - 1] + v[k + 1]) * 5;
                (row(&factors), row(&means), 4)
            };
            let v = weighted_a * u32::from(source[j]) + weighted_b;
            let shift = SGR_BITS + bits - RST_BITS;
            out[i * w + j] = ((v + (1 << (shift - 1))) >> shift) as i32;
        }
    }
    out
}

/// Filter output of the radius-1 pass (`flt1`).
fn radius1_pass(window: &PlaneView<'_>, (w, h): (usize, usize), scale: u32) -> Vec<i32> {
    let (factors, means) = box_statistics(window, (w, h), 1, scale, false);
    let stride = w + 2;
    let mut out = vec![0i32; w * h];
    for i in 0..h {
        let source = &window.row(i + AV1_LR_BORDER)[AV1_LR_BORDER..];
        for j in 0..w {
            let k = (i + 1) * stride + j + 1;
            let weigh = |v: &[u32]| {
                (v[k] + v[k - 1] + v[k + 1] + v[k - stride] + v[k + stride]) * 4
                    + (v[k - 1 - stride]
                        + v[k - 1 + stride]
                        + v[k + 1 - stride]
                        + v[k + 1 + stride])
                        * 3
            };
            let v = weigh(&factors) * u32::from(source[j]) + weigh(&means);
            let shift = SGR_BITS + 5 - RST_BITS;
            out[i * w + j] = ((v + (1 << (shift - 1))) >> shift) as i32;
        }
    }
    out
}

/// Self-guided-filter a `w`x`h` region (AV1 §7.17.3). `window` holds the
/// region with [`AV1_LR_BORDER`] source samples on every side; the result
/// goes to `dst`.
pub(crate) fn self_guided(
    params: Av1SgrProj,
    window: &PlaneView<'_>,
    (w, h): (usize, usize),
    dst: &mut PlaneViewMut<'_>,
) {
    let [r0, s0, r1, s1] = SGR_PARAMS[usize::from(params.set)];
    let flt0 = (r0 > 0).then(|| radius2_pass(window, (w, h), s0));
    let flt1 = (r1 > 0).then(|| radius1_pass(window, (w, h), s1));
    // The projection weights (libaom `av1_decode_xq`).
    let [xqd0, xqd1] = params.xqd.map(i32::from);
    let one = 1 << PRJ_BITS;
    let (xq0, xq1) = match (r0, r1) {
        (0, _) => (0, one - xqd1),
        (_, 0) => (xqd0, 0),
        _ => (xqd0, one - xqd0 - xqd1),
    };
    for i in 0..h {
        let source = &window.row(i + AV1_LR_BORDER)[AV1_LR_BORDER..];
        let out = dst.row_mut(i);
        for j in 0..w {
            let u = i32::from(source[j]) << RST_BITS;
            let mut v = u << PRJ_BITS;
            if let Some(f) = &flt0 {
                v += xq0 * (f[i * w + j] - u);
            }
            if let Some(f) = &flt1 {
                v += xq1 * (f[i * w + j] - u);
            }
            let shift = PRJ_BITS + RST_BITS;
            out[j] = ((v + (1 << (shift - 1))) >> shift).clamp(0, 255) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The formula equals libaom's `av1_x_by_xplus1` table at its samples.
    #[test]
    fn x_by_xplus1_matches_libaom_samples() {
        for (z, want) in [
            (0, 1),
            (1, 128),
            (2, 171),
            (3, 192),
            (14, 239),
            (100, 253),
            (254, 255),
            (255, 256),
            (4000, 256),
        ] {
            assert_eq!(x_by_xplus1(z), want, "z = {z}");
        }
    }

    /// `one_by_x` equals libaom's `av1_one_by_x` for the two box sizes.
    #[test]
    fn one_by_x_matches_libaom() {
        assert_eq!(one_by_x(9), 455);
        assert_eq!(one_by_x(25), 164);
    }
}
