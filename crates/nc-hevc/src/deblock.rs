//! The HEVC deblocking filter (HEVC §8.7.2) for one slice, no tiles, a
//! constant QP and zero `beta`/`tc` offsets.
//!
//! All vertical edges of the picture are filtered first, then all
//! horizontal edges on the result (§8.7.2.1). Edges lie on the 8x8 luma
//! grid where a CU (= prediction unit) or a luma transform block ends;
//! luma is filtered in 4-sample segments, chroma (4:2:0) only on the 8x8
//! chroma grid and only where the boundary strength is 2.
//!
//! The per-segment filters are plain scalar functions over a sample
//! accessor, so SIMD versions can be swapped in later.

use nc_common::{Picture, PlaneIndex};

use crate::grid::{Cell, Grid};
use crate::quant::chroma_qp;

/// Luma edges are on this grid (`8x8`).
const EDGE_SPACING: usize = 8;
/// Luma decisions and filtering work on 4-sample segments.
const SEGMENT: usize = 4;
/// Chroma edges are filtered on the 8x8 chroma grid: every 16 luma samples.
const CHROMA_EDGE_SPACING_LUMA: usize = 16;
/// A motion vector difference of one whole sample (quarter units) or more
/// across an edge gives boundary strength 1 (§8.7.2.4).
const MV_DIFF_THRESHOLD: i32 = 4;

/// `β′` by Q (Table 8-12 of the deblocking clause, 8-bit: β = β′).
#[rustfmt::skip]
const BETA_TABLE: [i32; 52] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
    20, 22, 24, 26, 28, 30, 32, 34, 36, 38, 40, 42, 44, 46, 48, 50, 52, 54, 56, 58, 60, 62, 64,
];
/// `tC′` by Q (8-bit: tC = tC′).
#[rustfmt::skip]
const TC_TABLE: [i32; 54] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3,
    3, 3, 3, 4, 4, 4, 5, 5, 6, 6, 7, 8, 9, 10, 11, 13, 14, 16, 18, 20, 22, 24,
];

/// Edge direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    /// A vertical edge: samples across it lie along a row.
    Vertical,
    /// A horizontal edge: samples across it lie along a column.
    Horizontal,
}

/// Deblock `recon` in place using the coding information in `grid`.
pub fn deblock(recon: &mut Picture, grid: &Grid, qp: i32) {
    for dir in [Direction::Vertical, Direction::Horizontal] {
        let strengths = boundary_strengths(grid, dir);
        filter_luma(recon, grid, dir, &strengths, qp);
        filter_chroma(recon, grid, dir, &strengths, qp);
    }
}

/// Boundary strength of every 4-sample segment of every edge on the 8x8
/// grid, indexed `[(y / 4) * (width / 4) + x / 4]` by the segment's first
/// sample on the Q side (0 where there is no edge).
fn boundary_strengths(grid: &Grid, dir: Direction) -> Vec<u8> {
    let (w, h) = (grid.width(), grid.height());
    let cols = w / SEGMENT;
    let mut bs = vec![0u8; cols * (h / SEGMENT)];
    let mut set = |x: usize, y: usize, v: u8| bs[(y / SEGMENT) * cols + x / SEGMENT] = v;
    match dir {
        Direction::Vertical => {
            for x in (EDGE_SPACING..w).step_by(EDGE_SPACING) {
                for y in (0..h).step_by(SEGMENT) {
                    set(x, y, strength(grid.at(x - 1, y), grid.at(x, y)));
                }
            }
        }
        Direction::Horizontal => {
            for y in (EDGE_SPACING..h).step_by(EDGE_SPACING) {
                for x in (0..w).step_by(SEGMENT) {
                    set(x, y, strength(grid.at(x, y - 1), grid.at(x, y)));
                }
            }
        }
    }
    bs
}

/// `bS` between the blocks containing `p0` and `q0` (§8.7.2.4).
fn strength(p: &Cell, q: &Cell) -> u8 {
    let transform_edge = p.tu != q.tu;
    let prediction_edge = p.cu != q.cu;
    if !transform_edge && !prediction_edge {
        return 0;
    }
    if p.intra || q.intra {
        return 2;
    }
    if transform_edge && (p.luma_coded || q.luma_coded) {
        return 1;
    }
    // One reference picture and one vector per prediction unit: only the
    // vector difference can make the motion "different".
    let differs = (i32::from(p.mv.x) - i32::from(q.mv.x)).abs() >= MV_DIFF_THRESHOLD
        || (i32::from(p.mv.y) - i32::from(q.mv.y)).abs() >= MV_DIFF_THRESHOLD;
    u8::from(prediction_edge && differs)
}

/// A line of samples across an edge: `p[i]` at offset `-1 - i` from the
/// edge, `q[i]` at offset `i`.
struct Line<'a> {
    data: &'a mut [u8],
    /// Index of `q0`.
    q0: usize,
    /// Distance between successive samples across the edge.
    step: usize,
}

impl Line<'_> {
    fn p(&self, i: usize) -> i32 {
        i32::from(self.data[self.q0 - (i + 1) * self.step])
    }
    fn q(&self, i: usize) -> i32 {
        i32::from(self.data[self.q0 + i * self.step])
    }
    fn set_p(&mut self, i: usize, v: i32) {
        self.data[self.q0 - (i + 1) * self.step] = v.clamp(0, 255) as u8;
    }
    fn set_q(&mut self, i: usize, v: i32) {
        self.data[self.q0 + i * self.step] = v.clamp(0, 255) as u8;
    }
}

fn filter_luma(recon: &mut Picture, grid: &Grid, dir: Direction, bs: &[u8], qp: i32) {
    let (w, h) = (grid.width(), grid.height());
    let cols = w / SEGMENT;
    let beta = BETA_TABLE[qp.clamp(0, 51) as usize];
    let mut view = recon.plane_mut(PlaneIndex::Y).view_mut();
    let stride = view.stride();
    // Starts at sample (0, 0); rows are `stride` apart. Only picture samples
    // are touched, never the bytes between rows.
    let data = view.data_mut();
    for sy in 0..h / SEGMENT {
        for sx in 0..cols {
            let strength = bs[sy * cols + sx];
            if strength == 0 {
                continue;
            }
            let tc = TC_TABLE[(qp + 2 * (i32::from(strength) - 1)).clamp(0, 53) as usize];
            let (x, y) = (sx * SEGMENT, sy * SEGMENT);
            // The four lines of the segment, each across the edge.
            let (start, along, across) = match dir {
                Direction::Vertical => (y * stride + x, stride, 1),
                Direction::Horizontal => (y * stride + x, 1, stride),
            };
            filter_luma_segment(data, start, along, across, beta, tc);
        }
    }
}

/// Decide and filter one 4-line luma segment (§8.7.2.5.3, .6, .7).
fn filter_luma_segment(
    data: &mut [u8],
    start: usize,
    along: usize,
    across: usize,
    beta: i32,
    tc: i32,
) {
    let line = |data: &mut [u8], k: usize| -> (i32, i32, i32, i32, i32, i32, i32, i32) {
        let l = Line {
            data,
            q0: start + k * along,
            step: across,
        };
        (
            l.p(0),
            l.p(1),
            l.p(2),
            l.p(3),
            l.q(0),
            l.q(1),
            l.q(2),
            l.q(3),
        )
    };
    let (p00, p10, p20, p30, q00, q10, q20, q30) = line(data, 0);
    let (p03, p13, p23, p33, q03, q13, q23, q33) = line(data, 3);
    let dp0 = (p20 - 2 * p10 + p00).abs();
    let dp3 = (p23 - 2 * p13 + p03).abs();
    let dq0 = (q20 - 2 * q10 + q00).abs();
    let dq3 = (q23 - 2 * q13 + q03).abs();
    let dpq0 = dp0 + dq0;
    let dpq3 = dp3 + dq3;
    let d = dpq0 + dpq3;
    if d >= beta {
        return;
    }
    let strong_line = |dpq: i32, p0: i32, p3: i32, q0: i32, q3: i32| {
        2 * dpq < (beta >> 2)
            && (p3 - p0).abs() + (q0 - q3).abs() < (beta >> 3)
            && (p0 - q0).abs() < ((5 * tc + 1) >> 1)
    };
    let strong = strong_line(dpq0, p00, p30, q00, q30) && strong_line(dpq3, p03, p33, q03, q33);
    let side_threshold = (beta + (beta >> 1)) >> 3;
    let filter_p1 = dp0 + dp3 < side_threshold;
    let filter_q1 = dq0 + dq3 < side_threshold;

    for k in 0..SEGMENT {
        let mut l = Line {
            data,
            q0: start + k * along,
            step: across,
        };
        let (p0, p1, p2, p3) = (l.p(0), l.p(1), l.p(2), l.p(3));
        let (q0, q1, q2, q3) = (l.q(0), l.q(1), l.q(2), l.q(3));
        if strong {
            let c = |v: i32, orig: i32| v.clamp(orig - 2 * tc, orig + 2 * tc);
            l.set_p(0, c((p2 + 2 * p1 + 2 * p0 + 2 * q0 + q1 + 4) >> 3, p0));
            l.set_p(1, c((p2 + p1 + p0 + q0 + 2) >> 2, p1));
            l.set_p(2, c((2 * p3 + 3 * p2 + p1 + p0 + q0 + 4) >> 3, p2));
            l.set_q(0, c((p1 + 2 * p0 + 2 * q0 + 2 * q1 + q2 + 4) >> 3, q0));
            l.set_q(1, c((p0 + q0 + q1 + q2 + 2) >> 2, q1));
            l.set_q(2, c((p0 + q0 + q1 + 3 * q2 + 2 * q3 + 4) >> 3, q2));
        } else {
            let mut delta = (9 * (q0 - p0) - 3 * (q1 - p1) + 8) >> 4;
            if delta.abs() >= tc * 10 {
                continue;
            }
            delta = delta.clamp(-tc, tc);
            l.set_p(0, p0 + delta);
            l.set_q(0, q0 - delta);
            let half = tc >> 1;
            if filter_p1 {
                let dp = ((((p2 + p0 + 1) >> 1) - p1 + delta) >> 1).clamp(-half, half);
                l.set_p(1, p1 + dp);
            }
            if filter_q1 {
                let dq = ((((q2 + q0 + 1) >> 1) - q1 - delta) >> 1).clamp(-half, half);
                l.set_q(1, q1 + dq);
            }
        }
    }
}

fn filter_chroma(recon: &mut Picture, grid: &Grid, dir: Direction, bs: &[u8], qp: i32) {
    let cols = grid.width() / SEGMENT;
    let rows = grid.height() / SEGMENT;
    // QpP == QpQ: QpC is the chroma QP of the slice QP (cQpPicOffset 0).
    let tc = TC_TABLE[(chroma_qp(qp) + 2).clamp(0, 53) as usize];
    for plane in [PlaneIndex::U, PlaneIndex::V] {
        let mut view = recon.plane_mut(plane).view_mut();
        let stride = view.stride();
        let data = view.data_mut();
        for sy in 0..rows {
            for sx in 0..cols {
                let (luma_x, luma_y) = (sx * SEGMENT, sy * SEGMENT);
                let on_chroma_grid = match dir {
                    Direction::Vertical => luma_x.is_multiple_of(CHROMA_EDGE_SPACING_LUMA),
                    Direction::Horizontal => luma_y.is_multiple_of(CHROMA_EDGE_SPACING_LUMA),
                };
                if bs[sy * cols + sx] != 2 || !on_chroma_grid {
                    continue;
                }
                // A 4-sample luma segment is 2 chroma lines.
                let (cx, cy) = (luma_x / 2, luma_y / 2);
                for k in 0..SEGMENT / 2 {
                    let (q0_index, step) = match dir {
                        Direction::Vertical => ((cy + k) * stride + cx, 1),
                        Direction::Horizontal => (cy * stride + cx + k, stride),
                    };
                    let mut line = Line {
                        data,
                        q0: q0_index,
                        step,
                    };
                    let (p0, p1) = (line.p(0), line.p(1));
                    let (q0, q1) = (line.q(0), line.q(1));
                    let delta = ((((q0 - p0) << 2) + p1 - q1 + 4) >> 3).clamp(-tc, tc);
                    line.set_p(0, p0 + delta);
                    line.set_q(0, q0 - delta);
                }
            }
        }
    }
}
