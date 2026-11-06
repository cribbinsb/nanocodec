//! The H.264 deblocking filter (§8.7), applied to a whole reconstructed
//! picture in place after its last macroblock.
//!
//! Macroblocks are filtered in raster order; within one, the four vertical
//! luma edges left to right, then the four horizontal edges top to bottom,
//! then the same for each chroma plane (two edges each way for 4:2:0). Each
//! edge is filtered in 4-sample segments with a boundary strength `bS`
//! derived per segment (§8.7.2.1). The picture's own left and top edges are
//! not filtered; filter offsets are zero (`slice_alpha_c0_offset_div2` and
//! `slice_beta_offset_div2` are 0).

use nc_common::{Picture, PlaneIndex};

use crate::mbinfo::MbInfo;
use crate::tables::{DEBLOCK_ALPHA, DEBLOCK_BETA, DEBLOCK_TC0, chroma_qp};

/// Vertical motion difference (quarter samples) from which bS is 1
/// (§8.7.2.1: "greater than or equal to 4 in units of quarter luma frame
/// samples"); the same threshold applies horizontally.
const MV_DIFF_STRENGTH_THRESHOLD: i32 = 4;

/// Which way an edge runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    /// A vertical edge between horizontally adjacent samples.
    Vertical,
    /// A horizontal edge between vertically adjacent samples.
    Horizontal,
}

/// Deblock `recon` (coded size, `mb_cols` x `mb_rows` macroblocks, every
/// macroblock at luma QP `qp`) using the per-macroblock state `mbs`.
pub fn deblock_picture(recon: &mut Picture, mbs: &[Option<MbInfo>], mb_cols: usize, qp: u8) {
    let chroma = chroma_qp(qp);
    for (index, mb) in mbs.iter().enumerate() {
        let mb = mb
            .as_ref()
            .expect("every macroblock is coded before deblocking");
        let (col, row) = (index % mb_cols, index / mb_cols);
        let left = (col > 0).then(|| mbs[index - 1].as_ref()).flatten();
        let above = (row > 0).then(|| mbs[index - mb_cols].as_ref()).flatten();
        for dir in [Direction::Vertical, Direction::Horizontal] {
            let neighbour = if dir == Direction::Vertical {
                left
            } else {
                above
            };
            // bS of the four 4-sample segments of each of the four luma edges.
            let strengths: [[u8; 4]; 4] = core::array::from_fn(|edge| {
                core::array::from_fn(|seg| boundary_strength(mb, neighbour, dir, edge, seg))
            });
            for (edge, bs) in strengths.iter().enumerate() {
                // With the 8x8 transform the internal luma edges 1 and 3 are
                // not transform block edges and are not filtered (§8.7).
                if mb.transform_8x8 && edge % 2 == 1 {
                    continue;
                }
                filter_luma_edge(recon, col, row, dir, edge, *bs, qp);
            }
            // Chroma edges 0 and 1 (4 chroma samples apart) sit on luma
            // edges 0 and 2; chroma sample k of an edge takes the bS of luma
            // segment k / 2.
            for plane in [PlaneIndex::U, PlaneIndex::V] {
                for chroma_edge in 0..2 {
                    filter_chroma_edge(
                        recon,
                        plane,
                        col,
                        row,
                        dir,
                        chroma_edge,
                        strengths[2 * chroma_edge],
                        chroma,
                    );
                }
            }
        }
    }
}

/// bS of segment `seg` of luma edge `edge` (0..=3) of `mb` (§8.7.2.1).
/// `neighbour` is the macroblock across edge 0; `None` at the picture edge
/// (bS 0: not filtered).
fn boundary_strength(
    mb: &MbInfo,
    neighbour: Option<&MbInfo>,
    dir: Direction,
    edge: usize,
    seg: usize,
) -> u8 {
    // Blocks on the q side (current macroblock) and p side, as (bx, by).
    let q_blk = match dir {
        Direction::Vertical => (edge, seg),
        Direction::Horizontal => (seg, edge),
    };
    let (p_mb, p_blk) = if edge == 0 {
        let Some(n) = neighbour else {
            return 0;
        };
        (
            n,
            match dir {
                Direction::Vertical => (3, seg),
                Direction::Horizontal => (seg, 3),
            },
        )
    } else {
        (
            mb,
            match dir {
                Direction::Vertical => (edge - 1, seg),
                Direction::Horizontal => (seg, edge - 1),
            },
        )
    };
    if mb.is_intra() || p_mb.is_intra() {
        return if edge == 0 { 4 } else { 3 };
    }
    if mb.luma_block_coded(q_blk.0, q_blk.1) || p_mb.luma_block_coded(p_blk.0, p_blk.1) {
        return 2;
    }
    let (dx, dy) = (
        i32::from(mb.mv.x) - i32::from(p_mb.mv.x),
        i32::from(mb.mv.y) - i32::from(p_mb.mv.y),
    );
    u8::from(dx.abs() >= MV_DIFF_STRENGTH_THRESHOLD || dy.abs() >= MV_DIFF_STRENGTH_THRESHOLD)
}

/// Thresholds of one edge at the (equal) QP of both sides (§8.7.2.2).
#[derive(Debug, Clone, Copy)]
struct Thresholds {
    alpha: i32,
    beta: i32,
    index_a: usize,
}

impl Thresholds {
    fn at(qp: u8) -> Self {
        // qPav = (qPp + qPq + 1) >> 1 = qp; indexA/B = Clip3(0, 51, qPav + 0).
        let index = usize::from(qp.min(51));
        Self {
            alpha: i32::from(DEBLOCK_ALPHA[index]),
            beta: i32::from(DEBLOCK_BETA[index]),
            index_a: index,
        }
    }

    fn tc0(self, bs: u8) -> i32 {
        i32::from(DEBLOCK_TC0[self.index_a][usize::from(bs) - 1])
    }
}

/// Positions of the samples across an edge: `(x, y)` of q0 for line `k`,
/// and the step from q0 towards q1 (p side is the opposite direction).
fn line_origin(dir: Direction, edge_pos: usize, along: usize) -> (usize, usize) {
    match dir {
        Direction::Vertical => (edge_pos, along),
        Direction::Horizontal => (along, edge_pos),
    }
}

/// Read the 8 samples p3..p0, q0..q3 across the edge at `(x, y)` = q0.
fn read_line(
    plane: &nc_common::Plane,
    dir: Direction,
    x: usize,
    y: usize,
    count: usize,
) -> [i32; 8] {
    let view = plane.view();
    core::array::from_fn(|i| {
        let offset = i as isize - 4; // p3 = -4 … q3 = +3
        let (sx, sy) = match dir {
            Direction::Vertical => ((x as isize + offset) as usize, y),
            Direction::Horizontal => (x, (y as isize + offset) as usize),
        };
        if (offset < -(count as isize)) || offset >= count as isize {
            0 // not read by this filter
        } else {
            i32::from(view.row(sy)[sx])
        }
    })
}

fn write_samples(
    plane: &mut nc_common::Plane,
    dir: Direction,
    x: usize,
    y: usize,
    samples: &[(isize, i32)],
) {
    let mut view = plane.view_mut();
    for &(offset, v) in samples {
        let (sx, sy) = match dir {
            Direction::Vertical => ((x as isize + offset) as usize, y),
            Direction::Horizontal => (x, (y as isize + offset) as usize),
        };
        view.row_mut(sy)[sx] = v.clamp(0, 255) as u8;
    }
}

fn filter_luma_edge(
    recon: &mut Picture,
    col: usize,
    row: usize,
    dir: Direction,
    edge: usize,
    bs: [u8; 4],
    qp: u8,
) {
    let t = Thresholds::at(qp);
    let plane = recon.plane_mut(PlaneIndex::Y);
    let (mb_x, mb_y) = (col * 16, row * 16);
    for (seg, &strength) in bs.iter().enumerate() {
        if strength == 0 {
            continue;
        }
        for k in 0..4 {
            let along = seg * 4 + k;
            let (dx, dy) = line_origin(dir, edge * 4, along);
            let (x, y) = (mb_x + dx, mb_y + dy);
            let s = read_line(plane, dir, x, y, 4);
            if let Some(out) = filter_luma_line(&s, strength, t) {
                // p2..q2: the only samples the luma filters change.
                write_samples(
                    plane,
                    dir,
                    x,
                    y,
                    &[
                        (-3, out[1]),
                        (-2, out[2]),
                        (-1, out[3]),
                        (0, out[4]),
                        (1, out[5]),
                        (2, out[6]),
                    ],
                );
            }
        }
    }
}

/// Luma sample filtering (§8.7.2.3, 8.7.2.4); `s` = p3..p0, q0..q3.
/// Returns the filtered line (only p2..q2 can change), or `None` if the
/// edge is not filtered here.
fn filter_luma_line(s: &[i32; 8], bs: u8, t: Thresholds) -> Option<[i32; 8]> {
    let [p3, p2, p1, p0, q0, q1, q2, q3] = *s;
    if (p0 - q0).abs() >= t.alpha || (p1 - p0).abs() >= t.beta || (q1 - q0).abs() >= t.beta {
        return None;
    }
    let ap = (p2 - p0).abs();
    let aq = (q2 - q0).abs();
    let mut out = *s;
    if bs < 4 {
        let tc0 = t.tc0(bs);
        let tc = tc0 + i32::from(ap < t.beta) + i32::from(aq < t.beta);
        let delta = ((((q0 - p0) << 2) + (p1 - q1) + 4) >> 3).clamp(-tc, tc);
        set(&mut out, -1, p0 + delta);
        set(&mut out, 0, q0 - delta);
        if ap < t.beta {
            let p1_new = p1 + ((p2 + ((p0 + q0 + 1) >> 1) - (p1 << 1)) >> 1).clamp(-tc0, tc0);
            set(&mut out, -2, p1_new);
        }
        if aq < t.beta {
            let q1_new = q1 + ((q2 + ((p0 + q0 + 1) >> 1) - (q1 << 1)) >> 1).clamp(-tc0, tc0);
            set(&mut out, 1, q1_new);
        }
    } else {
        let strong = (p0 - q0).abs() < ((t.alpha >> 2) + 2);
        if ap < t.beta && strong {
            set(&mut out, -1, (p2 + 2 * p1 + 2 * p0 + 2 * q0 + q1 + 4) >> 3);
            set(&mut out, -2, (p2 + p1 + p0 + q0 + 2) >> 2);
            set(&mut out, -3, (2 * p3 + 3 * p2 + p1 + p0 + q0 + 4) >> 3);
        } else {
            set(&mut out, -1, (2 * p1 + p0 + q1 + 2) >> 2);
        }
        if aq < t.beta && strong {
            set(&mut out, 0, (p1 + 2 * p0 + 2 * q0 + 2 * q1 + q2 + 4) >> 3);
            set(&mut out, 1, (p0 + q0 + q1 + q2 + 2) >> 2);
            set(&mut out, 2, (2 * q3 + 3 * q2 + q1 + q0 + p0 + 4) >> 3);
        } else {
            set(&mut out, 0, (2 * q1 + q0 + p1 + 2) >> 2);
        }
    }
    Some(out)
}

/// Store `v` at `offset` from q0 (p3 = -4 … q3 = 3) of a line.
fn set(line: &mut [i32; 8], offset: isize, v: i32) {
    line[(offset + 4) as usize] = v;
}

fn filter_chroma_edge(
    recon: &mut Picture,
    plane: PlaneIndex,
    col: usize,
    row: usize,
    dir: Direction,
    chroma_edge: usize,
    bs: [u8; 4],
    chroma_qp: u8,
) {
    let t = Thresholds::at(chroma_qp);
    let plane = recon.plane_mut(plane);
    let (mb_x, mb_y) = (col * 8, row * 8);
    for k in 0..8 {
        let strength = bs[k / 2];
        if strength == 0 {
            continue;
        }
        let (dx, dy) = line_origin(dir, chroma_edge * 4, k);
        let (x, y) = (mb_x + dx, mb_y + dy);
        let s = read_line(plane, dir, x, y, 2);
        let [_, _, p1, p0, q0, q1, _, _] = s;
        if (p0 - q0).abs() >= t.alpha || (p1 - p0).abs() >= t.beta || (q1 - q0).abs() >= t.beta {
            continue;
        }
        let out = if strength < 4 {
            let tc = t.tc0(strength) + 1;
            let delta = ((((q0 - p0) << 2) + (p1 - q1) + 4) >> 3).clamp(-tc, tc);
            [(-1, p0 + delta), (0, q0 - delta)]
        } else {
            [
                (-1, (2 * p1 + p0 + q1 + 2) >> 2),
                (0, (2 * q1 + q0 + p1 + 2) >> 2),
            ]
        };
        write_samples(plane, dir, x, y, &out);
    }
}
