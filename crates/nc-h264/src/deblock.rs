//! The H.264 deblocking filter (§8.7), applied to a whole reconstructed
//! picture in place after its last macroblock.
//!
//! Macroblocks are filtered in raster order; within one, the four vertical
//! luma edges left to right, then the four horizontal edges top to bottom,
//! then the same for each chroma plane (two edges each way for 4:2:0). Each
//! edge is filtered in 4-sample segments with a boundary strength `bS`
//! derived per segment (§8.7.2.1). The picture's own left and top edges are
//! not filtered. The slice header's [`DeblockControl`] can switch the filter
//! off or move its thresholds (`FilterOffsetA`/`FilterOffsetB`, §8.7.2.2);
//! normal encodes use [`DeblockControl::DEFAULT`] (on, zero offsets).
//!
//! The boundary strengths are derived here; the sample filtering of each
//! edge (§8.7.2.3, §8.7.2.4) is `nc_dsp::Dsp::h264_deblock_luma_edge` /
//! `h264_deblock_chroma_edge` (SIMD across the lines of an edge).

use nc_common::{Picture, PlaneIndex, PlaneViewMut};
use nc_dsp::Dsp;
use nc_encoder::Mv;

use crate::mbinfo::MbInfo;
use crate::tables::{DEBLOCK_ALPHA, DEBLOCK_BETA, DEBLOCK_TC0, chroma_qp};

/// Vertical motion difference (quarter samples) from which bS is 1
/// (§8.7.2.1: "greater than or equal to 4 in units of quarter luma frame
/// samples"); the same threshold applies horizontally.
const MV_DIFF_STRENGTH_THRESHOLD: i32 = 4;

/// `disable_deblocking_filter_idc` values (§7.4.3).
pub const DEBLOCK_IDC_ON: u8 = 0;
/// The filter is off for the slice.
pub const DEBLOCK_IDC_OFF: u8 = 1;
/// On, except across slice edges (with one slice per picture: everywhere).
pub const DEBLOCK_IDC_NO_SLICE_EDGES: u8 = 2;
/// Range of `slice_alpha_c0_offset_div2` and `slice_beta_offset_div2`:
/// -6..=6 (§7.4.3).
pub const DEBLOCK_OFFSET_DIV2_MAX: i8 = 6;

/// The slice header's deblocking control (§7.3.3, §7.4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeblockControl {
    /// `disable_deblocking_filter_idc`.
    pub disable_idc: u8,
    /// `slice_alpha_c0_offset_div2` (`FilterOffsetA / 2`).
    pub alpha_offset_div2: i8,
    /// `slice_beta_offset_div2` (`FilterOffsetB / 2`).
    pub beta_offset_div2: i8,
}

impl DeblockControl {
    /// Filter on everywhere with zero offsets.
    pub const DEFAULT: Self = Self {
        disable_idc: DEBLOCK_IDC_ON,
        alpha_offset_div2: 0,
        beta_offset_div2: 0,
    };

    /// Whether the slice is filtered at all. With one slice per picture,
    /// idc 2 filters exactly the edges idc 0 does.
    pub fn filters(self) -> bool {
        self.disable_idc != DEBLOCK_IDC_OFF
    }

    /// Whether the offsets are coded: not when the filter is off (§7.3.3).
    pub fn offsets_coded(self) -> bool {
        self.filters()
    }
}

/// Which way an edge runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    /// A vertical edge between horizontally adjacent samples.
    Vertical,
    /// A horizontal edge between vertically adjacent samples.
    Horizontal,
}

/// Deblock `recon` (coded size, `mb_cols` x `mb_rows` macroblocks) using
/// the per-macroblock state `mbs`, including each macroblock's `QP_Y`.
/// `chroma_offset` is the PPS `chroma_qp_index_offset` (§8.7.2.2: `QPc` of
/// each side); `control` the slice header's deblocking control.
pub fn deblock_picture(
    recon: &mut Picture,
    mbs: &[Option<MbInfo>],
    mb_cols: usize,
    chroma_offset: i8,
    control: DeblockControl,
) {
    if !control.filters() {
        return;
    }
    let dsp = Dsp::new();
    // Boundary strengths of every macroblock first (`None`: all zero), then
    // each plane filtered in one pass with one view. Planes do not interact,
    // and within a plane the order (macroblocks in raster order, vertical
    // edges before horizontal ones) is the standard's.
    let strengths: Vec<Option<MbStrengths>> = (0..mbs.len())
        .map(|index| mb_strengths(mbs, mb_cols, index))
        .collect();
    let mut view = recon.plane_mut(PlaneIndex::Y).view_mut();
    for (index, (bs, mb)) in strengths.iter().zip(mbs).enumerate() {
        let (Some(bs), Some(mb)) = (bs, mb) else {
            continue;
        };
        let (col, row) = (index % mb_cols, index / mb_cols);
        for (d, dir) in [Direction::Vertical, Direction::Horizontal]
            .into_iter()
            .enumerate()
        {
            for (edge, &edge_bs) in bs[d].iter().enumerate() {
                // With the 8x8 transform the internal luma edges 1 and 3 are
                // not transform block edges and are not filtered (§8.7).
                if mb.transform_8x8 && edge % 2 == 1 {
                    continue;
                }
                let qp = edge_qps(mbs, mb_cols, index, dir, edge);
                let luma = Thresholds::at(average_qp(qp), control);
                filter_luma_edge(&dsp, &mut view, (col, row), dir, edge, edge_bs, luma);
            }
        }
    }
    for plane in [PlaneIndex::U, PlaneIndex::V] {
        let mut view = recon.plane_mut(plane).view_mut();
        for (index, bs) in strengths.iter().enumerate() {
            let Some(bs) = bs else {
                continue;
            };
            let (col, row) = (index % mb_cols, index / mb_cols);
            for (d, dir) in [Direction::Vertical, Direction::Horizontal]
                .into_iter()
                .enumerate()
            {
                // Chroma edges 0 and 1 (4 chroma samples apart) sit on luma
                // edges 0 and 2; chroma sample k of an edge takes the bS of
                // luma segment k / 2.
                for chroma_edge in 0..2 {
                    let edge_bs = bs[d][2 * chroma_edge];
                    // Each side's QPc, then averaged (§8.7.2.2, chromaEdgeFlag 1).
                    let (p, q) = edge_qps(mbs, mb_cols, index, dir, 2 * chroma_edge);
                    let chroma = Thresholds::at(
                        average_qp((chroma_qp(p, chroma_offset), chroma_qp(q, chroma_offset))),
                        control,
                    );
                    filter_chroma_edge(
                        &dsp,
                        &mut view,
                        (col, row),
                        dir,
                        chroma_edge,
                        edge_bs,
                        chroma,
                    );
                }
            }
        }
    }
}

/// `QP_Y` of the p and q sides of luma edge `edge` of macroblock `index`:
/// the neighbouring macroblock's across the macroblock edge (edge 0), the
/// macroblock's own inside it.
fn edge_qps(
    mbs: &[Option<MbInfo>],
    mb_cols: usize,
    index: usize,
    dir: Direction,
    edge: usize,
) -> (u8, u8) {
    let qp_of = |i: usize| mbs[i].as_ref().map_or(0, |mb| mb.qp);
    let q = qp_of(index);
    let p_index = match (edge, dir) {
        (0, Direction::Vertical) if !index.is_multiple_of(mb_cols) => index - 1,
        (0, Direction::Horizontal) if index >= mb_cols => index - mb_cols,
        _ => index, // internal edge, or a picture edge (never filtered)
    };
    (qp_of(p_index), q)
}

/// `qPav = (qPp + qPq + 1) >> 1` (§8.7.2.2).
fn average_qp((p, q): (u8, u8)) -> u8 {
    ((u16::from(p) + u16::from(q) + 1) >> 1) as u8
}

/// Boundary strengths of one macroblock: per direction (vertical edges,
/// then horizontal), per luma edge, per 4-sample segment.
type MbStrengths = [[[u8; 4]; 4]; 2];

/// [`MbStrengths`] of macroblock `index`, or `None` when every one is zero.
fn mb_strengths(mbs: &[Option<MbInfo>], mb_cols: usize, index: usize) -> Option<MbStrengths> {
    let mb = mbs[index]
        .as_ref()
        .expect("every macroblock is coded before deblocking");
    let (col, row) = (index % mb_cols, index / mb_cols);
    let left = (col > 0).then(|| mbs[index - 1].as_ref()).flatten();
    let above = (row > 0).then(|| mbs[index - mb_cols].as_ref()).flatten();
    let uniform_inter = is_uniform_inter(mb);
    // A uniform inter macroblock whose left and top neighbours are uniform
    // inter with the same vector (or absent) has bS 0 on every edge: most
    // of a P picture.
    if uniform_inter {
        let quiet = |n: Option<&MbInfo>| {
            n.is_none_or(|n| is_uniform_inter(n) && mv_strength(mb.mvs[0], n.mvs[0]) == 0)
        };
        if quiet(left) && quiet(above) {
            return None;
        }
    }
    Some([Direction::Vertical, Direction::Horizontal].map(|dir| {
        let neighbour = if dir == Direction::Vertical {
            left
        } else {
            above
        };
        core::array::from_fn(|edge| {
            // These are not 8x8 transform boundaries. Luma skips them and
            // chroma only uses strengths from edges 0 and 2.
            if mb.transform_8x8 && edge % 2 == 1 {
                return [0; 4];
            }
            // The internal edges of an inter macroblock with no coded luma
            // and one vector are all bS 0 (§8.7.2.1: same vector, no
            // coefficients on either side), so they are not derived one by
            // one.
            if edge > 0 && uniform_inter {
                return [0; 4];
            }
            // Between two uniform inter macroblocks with no coded luma every
            // segment of edge 0 has the same bS: only their single vectors
            // differ or not.
            if edge == 0
                && uniform_inter
                && let Some(n) = neighbour.filter(|n| is_uniform_inter(n))
            {
                return [mv_strength(mb.mvs[0], n.mvs[0]); 4];
            }
            core::array::from_fn(|seg| boundary_strength(mb, neighbour, dir, edge, seg))
        })
    }))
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

/// Thresholds of one edge at its average QP `qPav` (§8.7.2.2).
#[derive(Debug, Clone, Copy)]
struct Thresholds {
    alpha: u8,
    beta: u8,
    index_a: usize,
}

/// Largest `indexA` / `indexB` (§8.7.2.2, eqs. 8-461 and 8-462).
const MAX_THRESHOLD_INDEX: i32 = 51;

impl Thresholds {
    fn at(qp: u8, control: DeblockControl) -> Self {
        // indexA = Clip3(0, 51, qPav + FilterOffsetA), indexB likewise with
        // FilterOffsetB; each offset is twice its `_div2` syntax element.
        let index = |offset_div2: i8| {
            (i32::from(qp) + 2 * i32::from(offset_div2)).clamp(0, MAX_THRESHOLD_INDEX) as usize
        };
        let index_a = index(control.alpha_offset_div2);
        Self {
            alpha: DEBLOCK_ALPHA[index_a],
            beta: DEBLOCK_BETA[index(control.beta_offset_div2)],
            index_a,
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
    plane: &mut PlaneViewMut<'_>,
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
    dsp.h264_deblock_luma_edge(
        plane,
        (x, y),
        dir == Direction::Vertical,
        bs,
        t.tc0s(bs),
        (t.alpha, t.beta),
    );
}

/// Filter chroma edge `chroma_edge` (0..=1) of the chroma `plane` of the
/// macroblock at (`col`, `row`); chroma line `k` takes the bS of luma
/// segment `k / 2`.
fn filter_chroma_edge(
    dsp: &Dsp,
    plane: &mut PlaneViewMut<'_>,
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
    dsp.h264_deblock_chroma_edge(
        plane,
        (x, y),
        dir == Direction::Vertical,
        bs,
        t.tc0s(bs),
        (t.alpha, t.beta),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_move_and_clip_the_threshold_indices() {
        let control = |alpha_offset_div2, beta_offset_div2| DeblockControl {
            alpha_offset_div2,
            beta_offset_div2,
            ..DeblockControl::DEFAULT
        };
        // indexA = Clip3(0, 51, qPav + 2 * alpha_div2), indexB likewise (§8.7.2.2).
        let t = Thresholds::at(30, control(3, -2));
        assert_eq!(t.index_a, 36);
        assert_eq!(t.alpha, DEBLOCK_ALPHA[36]);
        assert_eq!(t.beta, DEBLOCK_BETA[26]);
        let high = Thresholds::at(48, control(6, 6));
        assert_eq!((high.index_a, high.beta), (51, DEBLOCK_BETA[51]));
        let low = Thresholds::at(4, control(-6, -6));
        assert_eq!((low.index_a, low.beta), (0, DEBLOCK_BETA[0]));
    }
}
