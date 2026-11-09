//! Scalar H.266 deblocking kernels for 8-bit square DCT-II blocks.
//! Equations checked against `VVenC` `LoopFilter` (BSD-3-Clause-Clear;
//! `THIRD_PARTY.md`). Codec control derives strengths and gathers edge samples.

fn clip(value: i32, original: i32, limit: i32) -> u8 {
    value
        .clamp(original - limit, original + limit)
        .clamp(0, 255) as u8
}
fn derivative(side: &[i32]) -> i32 {
    (side[2] - 2 * side[1] + side[0]).abs()
}
fn smooth(p: &[i32], q: &[i32], activity: i32, beta: i32, tc: i32, lengths: [usize; 2]) -> bool {
    let long = lengths.iter().any(|&n| n > 3);
    if activity >= beta >> if long { 4 } else { 2 } || (p[0] - q[0]).abs() >= (5 * tc + 1) >> 1 {
        return false;
    }
    let spread = |side: &[i32], length: usize| {
        let mut value = (side[3] - side[0]).abs();
        if length > 3 {
            value += (side[4] - side[5] - side[6] + side[7]).abs();
            value = (value + (side[3] - side[7]).abs() + 1) >> 1;
        }
        value
    };
    spread(p, lengths[0]) + spread(q, lengths[1]) < if long { (beta * 3) >> 5 } else { beta >> 3 }
}
fn sides(row: &[u8; 16]) -> ([i32; 8], [i32; 8]) {
    (
        std::array::from_fn(|i| i32::from(row[7 - i])),
        std::array::from_fn(|i| i32::from(row[8 + i])),
    )
}
fn long_filter(row: &mut [u8; 16], tc: i32, lengths: [usize; 2]) {
    let (p, q) = sides(row);
    let middle = if lengths == [7, 7] {
        (2 * (p[0] + q[0]) + p[1..7].iter().sum::<i32>() + q[1..7].iter().sum::<i32>() + 8) >> 4
    } else {
        let (large, small) = if lengths[0] == 7 { (&p, &q) } else { (&q, &p) };
        (2 * (large[0] + small[0])
            + small[0]
            + 2 * (small[1] + small[2])
            + large[1]
            + small[1]
            + large[2..7].iter().sum::<i32>()
            + 8)
            >> 4
    };
    for (which, side) in [p, q].iter().enumerate() {
        let length = lengths[which];
        let far = (side[length - 1] + side[length] + 1) >> 1;
        let weights: &[i32] = if length == 7 {
            &[59, 50, 41, 32, 23, 14, 5]
        } else {
            &[53, 32, 11]
        };
        let limits: &[i32] = if length == 7 {
            &[6, 5, 4, 3, 2, 1, 1]
        } else {
            &[6, 4, 2]
        };
        for i in 0..length {
            let value = (middle * weights[i] + far * (64 - weights[i]) + 32) >> 6;
            let index = if which == 0 { 7 - i } else { 8 + i };
            row[index] = clip(value, side[i], (tc * limits[i]) >> 1);
        }
    }
}
fn short_filter(row: &mut [u8; 16], tc: i32, strong: bool, second: [bool; 2]) {
    let (p, q) = sides(row);
    if strong {
        for (which, (near, far)) in [(&p, &q), (&q, &p)].into_iter().enumerate() {
            let values = [
                (near[2] + 2 * near[1] + 2 * near[0] + 2 * far[0] + far[1] + 4) >> 3,
                (near[2] + near[1] + near[0] + far[0] + 2) >> 2,
                (2 * near[3] + 3 * near[2] + near[1] + near[0] + far[0] + 4) >> 3,
            ];
            for i in 0..3 {
                row[if which == 0 { 7 - i } else { 8 + i }] =
                    clip(values[i], near[i], (3 - i as i32) * tc);
            }
        }
    } else {
        let delta = (9 * (q[0] - p[0]) - 3 * (q[1] - p[1]) + 8) >> 4;
        if delta.abs() >= 10 * tc {
            return;
        }
        let delta = delta.clamp(-tc, tc);
        row[7] = (p[0] + delta).clamp(0, 255) as u8;
        row[8] = (q[0] - delta).clamp(0, 255) as u8;
        for (which, side) in [p, q].iter().enumerate() {
            if second[which] {
                let correction = ((((side[2] + side[0] + 1) >> 1) - side[1]
                    + if which == 0 { delta } else { -delta })
                    >> 1)
                    .clamp(-(tc >> 1), tc >> 1);
                row[if which == 0 { 6 } else { 9 }] = (side[1] + correction).clamp(0, 255) as u8;
            }
        }
    }
}

/// Filter four rows across a luma edge. Each row is p7..p0,q0..q7.
/// `lengths` contains the maximum P/Q reach (3 or 7 samples).
/// # Panics
/// If a reach is outside the supported square-block subset.
pub fn vvc_deblock_luma(edge: &mut [[u8; 16]; 4], beta: i32, tc: i32, lengths: [usize; 2]) {
    assert!(lengths.iter().all(|&n| n == 3 || n == 7));
    let endpoints = [sides(&edge[0]), sides(&edge[3])];
    let activity = endpoints.map(|(p, q)| [derivative(&p), derivative(&q)]);
    if lengths.iter().any(|&n| n > 3) {
        let long_activity = endpoints.map(|(p, q)| {
            [p, q]
                .iter()
                .enumerate()
                .map(|(i, side)| {
                    if lengths[i] > 3 {
                        (derivative(side) + derivative(&side[3..]) + 1) >> 1
                    } else {
                        derivative(side)
                    }
                })
                .sum::<i32>()
        });
        if long_activity.iter().sum::<i32>() < beta
            && endpoints
                .iter()
                .zip(long_activity)
                .all(|((p, q), d)| smooth(p, q, 2 * d, beta, tc, lengths))
        {
            for row in edge {
                long_filter(row, tc, lengths);
            }
            return;
        }
    }
    let dp = activity[0][0] + activity[1][0];
    let dq = activity[0][1] + activity[1][1];
    if dp + dq >= beta {
        return;
    }
    let strong = endpoints
        .iter()
        .zip(activity)
        .all(|((p, q), d)| smooth(p, q, 2 * (d[0] + d[1]), beta, tc, [3, 3]));
    let threshold = (beta + (beta >> 1)) >> 3;
    for row in edge {
        short_filter(row, tc, strong, [dp < threshold, dq < threshold]);
    }
}

/// Filter two rows of a 4:2:0 chroma edge, p3..p0,q0..q3.
/// `large` requires at least 8 chroma samples on both sides. `ctu_boundary`
/// restricts the P-side reads/writes at a horizontal CTU boundary.
pub fn vvc_deblock_chroma(
    edge: &mut [[u8; 8]; 2],
    beta: i32,
    tc: i32,
    large: bool,
    ctu_boundary: bool,
) {
    let endpoint = edge.map(|row| {
        let p = std::array::from_fn::<_, 4, _>(|i| i32::from(row[3 - i]));
        let q = std::array::from_fn::<_, 4, _>(|i| i32::from(row[4 + i]));
        let dp = if ctu_boundary {
            (p[1] - p[0]).abs()
        } else {
            derivative(&p)
        };
        let d = dp + derivative(&q);
        (p, q, d)
    });
    let strong = large
        && endpoint.iter().map(|(_, _, d)| d).sum::<i32>() < beta
        && endpoint.iter().all(|(p, q, d)| {
            let spread = (p[if ctu_boundary { 1 } else { 3 }] - p[0]).abs() + (q[3] - q[0]).abs();
            2 * d < beta >> 2 && (p[0] - q[0]).abs() < (5 * tc + 1) >> 1 && spread < beta >> 3
        });
    for (row, (p, q, _)) in edge.iter_mut().zip(endpoint) {
        if !strong {
            let delta = ((4 * (q[0] - p[0]) + p[1] - q[1] + 4) >> 3).clamp(-tc, tc);
            row[3] = (p[0] + delta).clamp(0, 255) as u8;
            row[4] = (q[0] - delta).clamp(0, 255) as u8;
        } else if ctu_boundary {
            let values = [
                (3 * p[1] + 2 * p[0] + q[0] + q[1] + q[2] + 4) >> 3,
                (2 * p[1] + p[0] + 2 * q[0] + q[1] + q[2] + q[3] + 4) >> 3,
                (p[1] + p[0] + q[0] + 2 * q[1] + q[2] + 2 * q[3] + 4) >> 3,
                (p[0] + q[0] + q[1] + 2 * q[2] + 3 * q[3] + 4) >> 3,
            ];
            for i in 0..4 {
                row[3 + i] = clip(values[i], i32::from(row[3 + i]), tc);
            }
        } else {
            for (which, (near, far)) in [(&p, &q), (&q, &p)].into_iter().enumerate() {
                let values = [
                    (near[3] + near[2] + near[1] + 2 * near[0] + far[0] + far[1] + far[2] + 4) >> 3,
                    (2 * near[3] + near[2] + 2 * near[1] + near[0] + far[0] + far[1] + 4) >> 3,
                    (3 * near[3] + 2 * near[2] + near[1] + near[0] + far[0] + 4) >> 3,
                ];
                for i in 0..3 {
                    row[if which == 0 { 3 - i } else { 4 + i }] = clip(values[i], near[i], tc);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flat_fields_and_zero_threshold_are_unchanged() {
        for value in [0, 64, 128, 255] {
            let mut luma = [[value; 16]; 4];
            let original = luma;
            vvc_deblock_luma(&mut luma, 88, 100, [7, 3]);
            assert_eq!(luma, original);
            let mut chroma = [[value; 8]; 2];
            let original = chroma;
            vvc_deblock_chroma(&mut chroma, 88, 100, true, true);
            assert_eq!(chroma, original);
        }
        let mut edge = std::array::from_fn(|y| std::array::from_fn(|x| (x * 7 + y * 11) as u8));
        let original = edge;
        vvc_deblock_luma(&mut edge, 0, 0, [3, 3]);
        assert_eq!(edge, original);
    }
}
