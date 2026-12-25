//! The HEVC deblocking filter (HEVC §8.7.2) for one slice and no tiles,
//! with the PPS `beta`/`tc` offsets and chroma QP offset. Each edge piece
//! filters at the mean `QpY` of its two sides (§8.7.2.5.3), read from the
//! grid (one QP per picture unless block QP is on).
//!
//! All vertical edges of the picture are filtered first, then all
//! horizontal edges on the result (§8.7.2.1). The encoder filters one CTB
//! row at a time, behind coding ([`deblock_ctb_row`]): its vertical edges,
//! then its horizontal edges, its top edge included. That is the picture
//! order's result: a horizontal edge reads at most four lines each side and
//! changes at most three, so the top edge of a row reads only lines the row
//! above has finished with its vertical edges, and no edge of a row reaches
//! samples another row's later filtering reads. Edges lie on the 8x8 luma
//! grid where a CU (= prediction unit) or a luma transform block ends;
//! luma is filtered in 4-sample segments, chroma (4:2:0) only on the 8x8
//! chroma grid and only where the boundary strength is 2.
//!
//! The boundary strengths are derived here; the decisions and filtering of
//! the samples are `nc_dsp` kernels (`Dsp::hevc_deblock_luma_edge`, 8 luma
//! lines at a time, and `Dsp::hevc_deblock_chroma_edge`).

use std::ops::Range;

use nc_common::{Picture, PlaneIndex};
use nc_dsp::Dsp;

use crate::grid::{Cell, Grid};
use crate::headers::LOG2_CTB;
use crate::mvpred::Motion;
use crate::quant::chroma_qp_table;
use nc_encoder::Mv;

/// Luma lines above a CTB row's first line its filtering can change: the
/// `p0..p2` samples of a luma edge on its top boundary (§8.7.2.5.7; chroma
/// changes one chroma line, two luma lines).
pub const REACH_ABOVE: usize = 3;
/// Luma edges are on this grid (`8x8`).
const EDGE_SPACING: usize = 1 << EDGE_SPACING_LOG2;
const EDGE_SPACING_LOG2: usize = 3;
/// Luma decisions and filtering work on 4-sample segments.
const SEGMENT: usize = 4;
/// Chroma edges are filtered on the 8x8 chroma grid: every 16 luma samples.
const CHROMA_EDGE_SPACING_LUMA: usize = 16;
/// Chroma lines per kernel call (16 luma lines: four luma segments).
const CHROMA_PIECE: usize = 8;
/// Only this boundary strength filters chroma (§8.7.2.5.5).
const CHROMA_BS: u8 = 2;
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

/// What the filter strength depends on besides the boundary strengths and
/// the blocks' QPs.
#[derive(Debug, Clone, Copy)]
pub struct Strength {
    /// `cQpPicOffset` (`pps_cb_qp_offset`, equal for Cr).
    pub chroma_qp_offset: i32,
    /// `slice_beta_offset_div2`.
    pub beta_offset_div2: i32,
    /// `slice_tc_offset_div2`.
    pub tc_offset_div2: i32,
}

impl Strength {
    /// `β` at `qPL` `qp` (§8.7.2.5.3).
    fn beta(&self, qp: i32) -> u8 {
        BETA_TABLE[(qp + 2 * self.beta_offset_div2).clamp(0, 51) as usize] as u8
    }

    /// `tC` of a segment of boundary strength `bs` at QP `qp` (0 for none:
    /// the segment is not filtered).
    fn tc(&self, bs: u8, qp: i32) -> u8 {
        if bs == 0 {
            return 0;
        }
        let index = qp + 2 * (i32::from(bs) - 1) + 2 * self.tc_offset_div2;
        TC_TABLE[index.clamp(0, 53) as usize] as u8
    }

    /// Chroma `tC` at the average luma QP `qp` of an edge: `QpC` of
    /// `qPi = qPL + cQpPicOffset` by Table 8-10 with `qPi` unclipped
    /// (§8.7.2.5.5), at boundary strength 2, the only one filtering chroma.
    fn chroma_tc(&self, qp: i32) -> u8 {
        self.tc(CHROMA_BS, chroma_qp_table(qp + self.chroma_qp_offset))
    }
}

/// Deblock CTB row `ctb_row` of `recon` in place using the coding
/// information in `grid`: the row's vertical edges, then its horizontal
/// edges (the module doc). The rows above are deblocked; the row's lines
/// below its last three luma lines are final.
pub fn deblock_ctb_row(
    dsp: &Dsp,
    recon: &mut Picture,
    grid: &Grid,
    strength: &Strength,
    ctb_row: usize,
) {
    let side = 1usize << (LOG2_CTB as usize - EDGE_SPACING_LOG2);
    let rows = ctb_row * side..((ctb_row + 1) * side).min(grid.rows());
    for dir in [Direction::Vertical, Direction::Horizontal] {
        let strengths = EdgeStrengths::new(grid, dir, rows.clone());
        if strengths.edge_rows != 0 {
            filter_luma(dsp, recon, dir, &strengths, strength);
        }
        if strengths.any_chroma {
            filter_chroma(dsp, recon, dir, &strengths, strength);
        }
    }
}

/// Boundary strength of every 8-sample edge piece on the 8x8 grid in one
/// direction, over a band of grid rows. The grid's cells are 8x8, so both 4-sample segments of a
/// piece share their strength; storing one value per cell (rather than
/// per segment) lets the filters skip unfiltered pieces with one load.
struct EdgeStrengths {
    /// `bS` of the left (vertical) or top (horizontal) edge of each cell,
    /// indexed `[(row - rows.start) * cols + col]`; 0 on the picture
    /// boundary.
    bs: Vec<u8>,
    /// `qPL = (QpQ + QpP + 1) >> 1` of the same edge pieces (§8.7.2.5.3).
    qp: Vec<i8>,
    cols: usize,
    /// The grid rows covered.
    rows: Range<usize>,
    /// Bit `r` set: band row `r` has a piece of nonzero strength. Mostly
    /// skipped pictures often have none, so their filtering passes skip
    /// the empty rows, or the whole band, without reading the strengths.
    edge_rows: u64,
    /// Some piece has [`CHROMA_BS`], the only strength filtering chroma
    /// (intra edges only, so rare in inter pictures).
    any_chroma: bool,
}

/// Grid rows of a CTB row, at most one bit each of [`EdgeStrengths::edge_rows`].
const CTB_GRID_ROWS: usize = 1 << (LOG2_CTB as usize - EDGE_SPACING_LOG2);
const _: () = assert!(CTB_GRID_ROWS <= u64::BITS as usize);

impl EdgeStrengths {
    /// Most edge pieces lie inside one CU and one transform block (bS 0),
    /// so the buffers start at 0 and only pieces between two units are
    /// written, their `qPL` only where bS is nonzero (the filters read it
    /// nowhere else). Exact; HEVC Faster x86 instructions -0.2..-0.4%
    /// (callgrind, chart clips).
    fn new(grid: &Grid, dir: Direction, rows: Range<usize>) -> Self {
        debug_assert!(rows.len() <= CTB_GRID_ROWS);
        let cols = grid.cols();
        let mut edges = Self {
            bs: vec![0u8; cols * rows.len()],
            qp: vec![0i8; cols * rows.len()],
            cols,
            rows: rows.clone(),
            edge_rows: 0,
            any_chroma: false,
        };
        let mut chroma = false;
        for row in rows.clone() {
            let r = row - rows.start;
            let (bs, qp) = (
                &mut edges.bs[r * cols..(r + 1) * cols],
                &mut edges.qp[r * cols..(r + 1) * cols],
            );
            // Each piece's own cell `q` and the cell `p` across its edge;
            // the picture's left column and top row have no piece.
            let cells = grid.row(row);
            let mut any = 0;
            match dir {
                Direction::Vertical => {
                    for (pair, (bs, qp)) in cells.windows(2).zip(bs.iter_mut().zip(qp).skip(1)) {
                        any |= set_piece(&pair[0], &pair[1], bs, qp);
                    }
                }
                Direction::Horizontal if row > 0 => {
                    let above = grid.row(row - 1);
                    for ((p, q), (bs, qp)) in above.iter().zip(cells).zip(bs.iter_mut().zip(qp)) {
                        any |= set_piece(p, q, bs, qp);
                    }
                }
                Direction::Horizontal => {}
            }
            edges.edge_rows |= u64::from(any != 0) << r;
            chroma |= any & CHROMA_BS != 0;
        }
        edges.any_chroma = chroma;
        edges
    }

    /// `bS` of the edge piece of the cell containing luma sample `(x, y)`.
    fn at(&self, x: usize, y: usize) -> u8 {
        self.bs[self.index(x, y)]
    }

    /// `qPL` of the edge piece of the cell containing luma sample `(x, y)`.
    fn qp_at(&self, x: usize, y: usize) -> i32 {
        i32::from(self.qp[self.index(x, y)])
    }

    /// The piece of the cell containing luma sample `(x, y)`.
    fn index(&self, x: usize, y: usize) -> usize {
        (y / EDGE_SPACING - self.rows.start) * self.cols + x / EDGE_SPACING
    }
}

/// Set the piece between cells `p` and `q` (its `bs` and `qp` start at 0);
/// returns its bS. Pieces inside one CU and one transform block are left
/// without deriving a strength.
#[inline]
fn set_piece(p: &Cell, q: &Cell, bs: &mut u8, qp: &mut i8) -> u8 {
    if p.cu == q.cu && p.tu == q.tu {
        return 0;
    }
    let strength = strength(p, q);
    if strength != 0 {
        *bs = strength;
        *qp = ((i16::from(p.qp) + i16::from(q.qp) + 1) >> 1) as i8;
    }
    strength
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
    u8::from(prediction_edge && motion_differs(&p.motion(), &q.motion()))
}

/// The prediction part of §8.7.2.4: different reference pictures or vector
/// counts, or a vector difference of a whole sample or more. Both lists
/// hold the same pictures, so a reference index names one picture in
/// either list (distinct indices are distinct pictures).
fn motion_differs(p: &Motion, q: &Motion) -> bool {
    let far = |a: Mv, b: Mv| {
        (i32::from(a.x) - i32::from(b.x)).abs() >= MV_DIFF_THRESHOLD
            || (i32::from(a.y) - i32::from(b.y)).abs() >= MV_DIFF_THRESHOLD
    };
    match (p.l1, q.l1) {
        // One vector each (every P-slice unit).
        (None, None) => p.ref_idx != q.ref_idx || far(p.mv, q.mv),
        (Some(p1), Some(q1)) => {
            let (p0, q0) = (p.ref_idx, q.ref_idx);
            if !((p0 == q0 && p1.ref_idx == q1.ref_idx) || (p0 == q1.ref_idx && p1.ref_idx == q0)) {
                return true;
            }
            if p0 == p1.ref_idx {
                // Both vectors refer to one picture: either pairing may match.
                (far(p.mv, q.mv) || far(p1.mv, q1.mv)) && (far(p.mv, q1.mv) || far(p1.mv, q.mv))
            } else if p0 == q0 {
                far(p.mv, q.mv) || far(p1.mv, q1.mv)
            } else {
                far(p.mv, q1.mv) || far(p1.mv, q.mv)
            }
        }
        // Different numbers of vectors.
        _ => true,
    }
}

/// Parallel edges on HEVC's eight-sample grid have disjoint p3..q3
/// footprints. Preserve the cache-friendly raster walk while batching each
/// row's active pieces; vertical-before-horizontal scheduling stays intact.
fn filter_luma(
    dsp: &Dsp,
    recon: &mut Picture,
    dir: Direction,
    bs: &EdgeStrengths,
    strength: &Strength,
) {
    let mut view = recon.plane_mut(PlaneIndex::Y).view_mut();
    let vertical = dir == Direction::Vertical;
    let mut runs = Vec::new();
    for row in bs.rows.clone() {
        if bs.edge_rows >> (row - bs.rows.start) & 1 == 0 {
            continue;
        }
        runs.clear();
        let base = (row - bs.rows.start) * bs.cols;
        let range = base..base + bs.cols;
        for (col, (&b, &qp)) in bs.bs[range.clone()].iter().zip(&bs.qp[range]).enumerate() {
            let qp = i32::from(qp);
            let tc = strength.tc(b, qp);
            if tc != 0 {
                runs.push(nc_dsp::EdgeRun {
                    x: col * EDGE_SPACING,
                    y: row * EDGE_SPACING,
                    lines: EDGE_SPACING,
                    filter: nc_dsp::HevcLumaFilter {
                        beta: strength.beta(qp),
                        tc,
                    },
                });
            }
        }
        if !runs.is_empty() {
            dsp.hevc_deblock_luma_runs(&mut view, vertical, &runs);
        }
    }
}

fn filter_chroma(
    dsp: &Dsp,
    recon: &mut Picture,
    dir: Direction,
    bs: &EdgeStrengths,
    strength: &Strength,
) {
    let w = bs.cols * EDGE_SPACING;
    let (top, h) = (bs.rows.start * EDGE_SPACING, bs.rows.end * EDGE_SPACING);
    let tc_at = |x: usize, y: usize| strength.chroma_tc(bs.qp_at(x, y));
    let vertical = dir == Direction::Vertical;
    // Kernel calls cover up to CHROMA_PIECE chroma lines (two per luma
    // segment) of an edge on the chroma grid.
    let piece = 2 * CHROMA_PIECE;
    let (xs, ys) = if vertical {
        (
            (CHROMA_EDGE_SPACING_LUMA..w).step_by(CHROMA_EDGE_SPACING_LUMA),
            (top..h).step_by(piece),
        )
    } else {
        (
            (0..w).step_by(piece),
            (top.max(CHROMA_EDGE_SPACING_LUMA)..h).step_by(CHROMA_EDGE_SPACING_LUMA),
        )
    };
    let mut calls = Vec::new();
    for y in ys {
        for x in xs.clone() {
            let along = if vertical { h - y } else { w - x };
            let segments = along.min(piece) / SEGMENT;
            let mut tcs = [0u8; 4];
            for (s, t) in tcs.iter_mut().enumerate().take(segments) {
                let (sx, sy) = if vertical {
                    (x, y + s * SEGMENT)
                } else {
                    (x + s * SEGMENT, y)
                };
                if bs.at(sx, sy) == CHROMA_BS {
                    *t = tc_at(sx, sy);
                }
            }
            if tcs != [0; 4] {
                calls.push(((x / 2, y / 2), 2 * segments, tcs));
            }
        }
    }
    for plane in [PlaneIndex::U, PlaneIndex::V] {
        let mut view = recon.plane_mut(plane).view_mut();
        for &(at, lines, tcs) in &calls {
            dsp.hevc_deblock_chroma_edge(&mut view, at, vertical, lines, tcs);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `qPi` above 57 maps through Table 8-10 unclipped (§8.7.2.5.5), as
    /// the decoder does; the encoder used to clip it (as for dequantisation,
    /// eq. 8-257), a weaker filter than the decoder's at a negative tC
    /// offset.
    #[test]
    fn chroma_tc_does_not_clip_qpi() {
        let strength = Strength {
            chroma_qp_offset: 12,
            beta_offset_div2: 0,
            tc_offset_div2: -3,
        };
        // qPi 63: QpC 57, against 51 when clipped.
        assert_eq!(strength.chroma_tc(51), strength.tc(CHROMA_BS, 57));
        assert_ne!(strength.chroma_tc(51), strength.tc(CHROMA_BS, 51));
    }

    /// The edge between the halves of a CU (§8.7.2.3, §8.7.2.4): inside one
    /// transform block, so filtered for their motion alone, coded or not.
    #[test]
    fn the_edge_between_halves_is_filtered_where_their_motion_differs() {
        let mv = Mv { x: 8, y: 8 };
        let near = Mv { x: 11, y: 8 };
        let far = Mv { x: 12, y: 8 };
        for shape in [
            nc_encoder::PartitionShape::Horizontal,
            nc_encoder::PartitionShape::Vertical,
        ] {
            let [_, second, _] = shape.parts(&nc_encoder::Block::square(0, 0, 4));
            let between = |motion: Motion| {
                let mut grid = Grid::new(16, 16);
                let cu = Cell {
                    mv,
                    luma_coded: true,
                    cu: 1,
                    tu: 1,
                    ..Cell::default()
                };
                grid.fill(0, 0, 16, cu);
                grid.set_unit(&second, motion, 2);
                strength(grid.at(0, 0), grid.at(second.x, second.y))
            };
            assert_eq!(between(Motion::uni(near, 0)), 0, "{shape:?}");
            assert_eq!(between(Motion::uni(far, 0)), 1, "{shape:?}");
            assert_eq!(between(Motion::uni(mv, 1)), 1, "{shape:?}");
        }
    }
}
