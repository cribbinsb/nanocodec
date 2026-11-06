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
//!
//! The boundary strengths are derived here; the sample filtering of each
//! edge (§8.7.2.3, §8.7.2.4) is `nc_dsp::Dsp::h264_deblock_luma_edge` /
//! `h264_deblock_chroma_edge` (SIMD across the lines of an edge).

use nc_common::{Picture, PlaneIndex};
use nc_dsp::Dsp;
use nc_encoder::Mv;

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
    let dsp = Dsp::new();
    let luma = Thresholds::at(qp);
    let chroma = Thresholds::at(chroma_qp(qp));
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
            // The internal edges of an inter macroblock with no coded luma
            // and one vector are all bS 0 (§8.7.2.1: same vector, no
            // coefficients on either side), so they are not derived one by one.
            let uniform_inter = is_uniform_inter(mb);
            let strengths: [[u8; 4]; 4] = core::array::from_fn(|edge| {
                if edge > 0 && uniform_inter {
                    return [0; 4];
                }
                // Between two uniform inter macroblocks with no coded luma
                // (most of a P picture) every segment of edge 0 has the
                // same bS: only their single vectors differ or not.
                if edge == 0
                    && uniform_inter
                    && let Some(n) = neighbour.filter(|n| is_uniform_inter(n))
                {
                    return [mv_strength(mb.mvs[0], n.mvs[0]); 4];
                }
                core::array::from_fn(|seg| boundary_strength(mb, neighbour, dir, edge, seg))
            });
            for (edge, bs) in strengths.iter().enumerate() {
                // With the 8x8 transform the internal luma edges 1 and 3 are
                // not transform block edges and are not filtered (§8.7).
                if mb.transform_8x8 && edge % 2 == 1 {
                    continue;
                }
                filter_luma_edge(&dsp, recon, (col, row), dir, edge, *bs, luma);
            }
            // Chroma edges 0 and 1 (4 chroma samples apart) sit on luma
            // edges 0 and 2; chroma sample k of an edge takes the bS of luma
            // segment k / 2.
            for plane in [PlaneIndex::U, PlaneIndex::V] {
                for chroma_edge in 0..2 {
                    filter_chroma_edge(
                        &dsp,
                        recon,
                        plane,
                        (col, row),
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

/// An inter macroblock with no coded luma and one vector: all its internal
/// edges have bS 0 and its edges to another such macroblock one bS.
fn is_uniform_inter(mb: &MbInfo) -> bool {
    !mb.is_intra() && mb.luma_coded == 0 && mb.mvs.iter().all(|&mv| mv == mb.mvs[0])
}

/// bS 1 if two vectors differ by at least one sample in either component,
/// else 0 (§8.7.2.1, same reference picture).
fn mv_strength(q_mv: Mv, p_mv: Mv) -> u8 {
    let (dx, dy) = (
        i32::from(q_mv.x) - i32::from(p_mv.x),
        i32::from(q_mv.y) - i32::from(p_mv.y),
    );
    u8::from(dx.abs() >= MV_DIFF_STRENGTH_THRESHOLD || dy.abs() >= MV_DIFF_STRENGTH_THRESHOLD)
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
    // Vectors of the 8x8 quadrants holding the q and p blocks.
    mv_strength(
        mb.mvs[(q_blk.1 / 2) * 2 + q_blk.0 / 2],
        p_mb.mvs[(p_blk.1 / 2) * 2 + p_blk.0 / 2],
    )
}

/// Thresholds of one edge at the (equal) QP of both sides (§8.7.2.2).
#[derive(Debug, Clone, Copy)]
struct Thresholds {
    alpha: u8,
    beta: u8,
    index_a: usize,
}

impl Thresholds {
    fn at(qp: u8) -> Self {
        // qPav = (qPp + qPq + 1) >> 1 = qp; indexA/B = Clip3(0, 51, qPav + 0).
        let index = usize::from(qp.min(51));
        Self {
            alpha: DEBLOCK_ALPHA[index],
            beta: DEBLOCK_BETA[index],
            index_a: index,
        }
    }

    /// `tC0` of each bS (0 where bS is 0 or 4, where it is unused).
    fn tc0s(self, bs: [u8; 4]) -> [u8; 4] {
        bs.map(|b| match b {
            1..=3 => DEBLOCK_TC0[self.index_a][usize::from(b) - 1],
            _ => 0,
        })
    }
}

/// Filter luma edge `edge` (0..=3) of the macroblock at (`col`, `row`).
fn filter_luma_edge(
    dsp: &Dsp,
    recon: &mut Picture,
    (col, row): (usize, usize),
    dir: Direction,
    edge: usize,
    bs: [u8; 4],
    t: Thresholds,
) {
    if bs == [0; 4] {
        return; // includes the picture's own edges, which are never filtered
    }
    let (x, y) = match dir {
        Direction::Vertical => (col * 16 + edge * 4, row * 16),
        Direction::Horizontal => (col * 16, row * 16 + edge * 4),
    };
    let mut plane = recon.plane_mut(PlaneIndex::Y).view_mut();
    dsp.h264_deblock_luma_edge(
        &mut plane,
        (x, y),
        dir == Direction::Vertical,
        bs,
        t.tc0s(bs),
        (t.alpha, t.beta),
    );
}

/// Filter chroma edge `chroma_edge` (0..=1) of `plane` of the macroblock
/// at (`col`, `row`); chroma line `k` takes the bS of luma segment `k / 2`.
#[allow(clippy::too_many_arguments)]
fn filter_chroma_edge(
    dsp: &Dsp,
    recon: &mut Picture,
    plane: PlaneIndex,
    (col, row): (usize, usize),
    dir: Direction,
    chroma_edge: usize,
    bs: [u8; 4],
    t: Thresholds,
) {
    if bs == [0; 4] {
        return;
    }
    let (x, y) = match dir {
        Direction::Vertical => (col * 8 + chroma_edge * 4, row * 8),
        Direction::Horizontal => (col * 8, row * 8 + chroma_edge * 4),
    };
    let mut plane = recon.plane_mut(plane).view_mut();
    dsp.h264_deblock_chroma_edge(
        &mut plane,
        (x, y),
        dir == Direction::Vertical,
        bs,
        t.tc0s(bs),
        (t.alpha, t.beta),
    );
}
