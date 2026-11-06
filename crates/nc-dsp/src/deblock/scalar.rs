//! Scalar H.264 deblocking: the per-line reference (and the kernels of
//! builds without SIMD), written directly from §8.7.2.3 / §8.7.2.4.

use super::{CHROMA_LINES, DeblockFns, Edge, LUMA_LINES};

/// The scalar table.
pub(crate) fn deblock_fns() -> DeblockFns {
    DeblockFns {
        luma: luma_edge,
        chroma: chroma_edge,
    }
}

/// Index of the sample `offset` (p3 = −4 … q3 = 3) across the edge from
/// q0 of the line starting at `q0`.
fn at(q0: usize, across: usize, offset: isize) -> usize {
    q0.checked_add_signed(offset * across as isize)
        .expect("deblocking sample inside the plane")
}

fn luma_edge(plane: &mut [u8], e: &Edge) {
    let (alpha, beta) = (i32::from(e.alpha), i32::from(e.beta));
    for line in 0..LUMA_LINES {
        let bs = e.bs[line / 4];
        if bs == 0 {
            continue;
        }
        let q0i = e.base + line * e.along;
        let s: [i32; 8] =
            core::array::from_fn(|i| i32::from(plane[at(q0i, e.across, i as isize - 4)]));
        let [p3, p2, p1, p0, q0, q1, q2, q3] = s;
        if (p0 - q0).abs() >= alpha || (p1 - p0).abs() >= beta || (q1 - q0).abs() >= beta {
            continue;
        }
        let (ap, aq) = ((p2 - p0).abs(), (q2 - q0).abs());
        let mut out = s;
        if bs < 4 {
            let tc0 = i32::from(e.tc0[line / 4]);
            let tc = tc0 + i32::from(ap < beta) + i32::from(aq < beta);
            let delta = ((((q0 - p0) << 2) + (p1 - q1) + 4) >> 3).clamp(-tc, tc);
            out[3] = p0 + delta;
            out[4] = q0 - delta;
            if ap < beta {
                out[2] = p1 + ((p2 + ((p0 + q0 + 1) >> 1) - (p1 << 1)) >> 1).clamp(-tc0, tc0);
            }
            if aq < beta {
                out[5] = q1 + ((q2 + ((p0 + q0 + 1) >> 1) - (q1 << 1)) >> 1).clamp(-tc0, tc0);
            }
        } else {
            let strong = (p0 - q0).abs() < ((alpha >> 2) + 2);
            if ap < beta && strong {
                out[3] = (p2 + 2 * p1 + 2 * p0 + 2 * q0 + q1 + 4) >> 3;
                out[2] = (p2 + p1 + p0 + q0 + 2) >> 2;
                out[1] = (2 * p3 + 3 * p2 + p1 + p0 + q0 + 4) >> 3;
            } else {
                out[3] = (2 * p1 + p0 + q1 + 2) >> 2;
            }
            if aq < beta && strong {
                out[4] = (p1 + 2 * p0 + 2 * q0 + 2 * q1 + q2 + 4) >> 3;
                out[5] = (p0 + q0 + q1 + q2 + 2) >> 2;
                out[6] = (2 * q3 + 3 * q2 + q1 + q0 + p0 + 4) >> 3;
            } else {
                out[4] = (2 * q1 + q0 + p1 + 2) >> 2;
            }
        }
        // p2..q2: the only samples the luma filters change.
        for i in 1..7 {
            plane[at(q0i, e.across, i as isize - 4)] = out[i].clamp(0, 255) as u8;
        }
    }
}

fn chroma_edge(plane: &mut [u8], e: &Edge) {
    let (alpha, beta) = (i32::from(e.alpha), i32::from(e.beta));
    for line in 0..CHROMA_LINES {
        let bs = e.bs[line / 2];
        if bs == 0 {
            continue;
        }
        let q0i = e.base + line * e.along;
        let s: [i32; 4] =
            core::array::from_fn(|i| i32::from(plane[at(q0i, e.across, i as isize - 2)]));
        let [p1, p0, q0, q1] = s;
        if (p0 - q0).abs() >= alpha || (p1 - p0).abs() >= beta || (q1 - q0).abs() >= beta {
            continue;
        }
        let (p0n, q0n) = if bs < 4 {
            let tc = i32::from(e.tc0[line / 2]) + 1;
            let delta = ((((q0 - p0) << 2) + (p1 - q1) + 4) >> 3).clamp(-tc, tc);
            (p0 + delta, q0 - delta)
        } else {
            ((2 * p1 + p0 + q1 + 2) >> 2, (2 * q1 + q0 + p1 + 2) >> 2)
        };
        plane[at(q0i, e.across, -1)] = p0n.clamp(0, 255) as u8;
        plane[at(q0i, e.across, 0)] = q0n.clamp(0, 255) as u8;
    }
}
