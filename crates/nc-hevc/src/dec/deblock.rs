//! The deblocking filter for whole pictures of any slice and tile
//! structure (H.265 §8.7.2): edge selection with the slice, tile and
//! disable flags (§8.7.2.3), boundary strengths (§8.7.2.4), per-edge QP
//! and offsets (§8.7.2.5.3), and the PCM / lossless exemptions
//! (`nDp = nDq = 0`, §8.7.2.5.7).
//!
//! The specification filters the vertical edges of the whole picture first,
//! then the horizontal ones (§8.7.2.1). The decoder filters bands of CTB
//! rows as they are decoded (`loop_filter`): a band's vertical edges, then
//! its horizontal edges (those whose q side lies in the band). That is the
//! same: a vertical edge reads and writes only its own band's rows, and a
//! horizontal edge at the band's top reads the rows above it after their
//! vertical edges were filtered with their own band. Decisions and sample
//! filtering are nc-dsp kernels; exempt samples are restored after the
//! kernel ran.

#![allow(
    clippy::many_single_char_names,
    reason = "H.265 sample and block variables keep their specification names (x, y, w, h, n)"
)]

use std::ops::Range;

use nc_common::{Picture, PlaneIndex, PlaneViewMut};
use nc_dsp::Dsp;

use super::picture::{BlockInfo, Blocks, GRID_LOG2, PictureState, PuMotion, RefPic, flag};
use crate::quant::chroma_qp;

/// Luma edges lie on the 8x8 grid.
const EDGE_GRID: usize = 8;
/// Luma lines per kernel call (two 4-line segments).
const LUMA_LINES: usize = 8;
/// Chroma edges lie on the 8x8 chroma grid: every 16 luma samples.
const CHROMA_GRID_LUMA: usize = 16;
/// Only intra edges (bS 2) filter chroma (§8.7.2.5.5).
const CHROMA_BS: u8 = 2;
/// A vector difference of one sample (quarter units) gives bS 1.
const MV_THRESHOLD: i32 = 4;
/// Samples a filter may modify on each side of an edge.
const MODIFIED: usize = 3;

/// `β′` by Q (Table 8-12).
#[rustfmt::skip]
const BETA: [u8; 52] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
    20, 22, 24, 26, 28, 30, 32, 34, 36, 38, 40, 42, 44, 46, 48, 50, 52, 54, 56, 58, 60, 62, 64,
];
/// `tC′` by Q (Table 8-12).
#[rustfmt::skip]
const TC: [u8; 54] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3,
    3, 3, 3, 4, 4, 4, 5, 5, 6, 6, 7, 8, 9, 10, 11, 13, 14, 16, 18, 20, 22, 24,
];

/// Deblock the luma rows `band` (a range of whole 16-row units: CTB rows)
/// of the picture, whose blocks are all decoded, as do the rows above it
/// (see the module docs). `chroma_offsets` are `pps_cb_qp_offset` and
/// `pps_cr_qp_offset`; `tiles_cross` is
/// `loop_filter_across_tiles_enabled_flag`. `strengths` is working memory
/// kept between calls.
pub(super) fn deblock_band(
    dsp: &Dsp,
    pic: &mut PictureState,
    chroma_offsets: [i32; 2],
    tiles_cross: bool,
    strengths: &mut Vec<u8>,
    band: Range<usize>,
) {
    if pic.slices.iter().all(|s| s.deblock_disabled) {
        return;
    }
    let (samples, blocks) = pic.split();
    let tables: Vec<SliceTables> = blocks
        .slices
        .iter()
        .map(|s| SliceTables::new(s.beta_offset_div2, s.tc_offset_div2, chroma_offsets))
        .collect();
    let rows = Rows {
        start: band.start >> GRID_LOG2,
        end: band.end.min(blocks.height) >> GRID_LOG2,
    };
    for vertical in [true, false] {
        let strengths_seen = boundary_strengths(&blocks, vertical, tiles_cross, rows, strengths);
        if strengths_seen == 0 {
            continue;
        }
        let edges = Edges {
            blocks: &blocks,
            tables: &tables,
            bs: strengths,
            rows,
        };
        filter_luma(dsp, samples, &edges, vertical);
        if strengths_seen & CHROMA_BS != 0 {
            filter_chroma(dsp, samples, &edges, vertical);
        }
    }
}

/// A band of 4x4 block rows, `start..end`; boundary strengths are indexed
/// from its first row.
#[derive(Debug, Clone, Copy)]
struct Rows {
    start: usize,
    end: usize,
}

impl Rows {
    /// Index into the band's strengths of block `(bx, by)`.
    fn index(self, stride: usize, (bx, by): (usize, usize)) -> usize {
        (by - self.start) * stride + bx
    }
}

/// What filtering a band's edges reads.
struct Edges<'a, 'b> {
    blocks: &'a Blocks<'b>,
    tables: &'a [SliceTables],
    bs: &'a [u8],
    rows: Rows,
}

/// QP range of `QpL` (the average of two luma QPs).
const QP_COUNT: usize = 52;

/// One slice's filter parameters by `QpL` (§8.7.2.5.3, §8.7.2.5.5): `β`,
/// luma `tC` for bS 1 and 2, and chroma `tC` (bS 2) for Cb and Cr.
struct SliceTables {
    beta: [u8; QP_COUNT],
    tc: [[u8; QP_COUNT]; 2],
    tc_chroma: [[u8; QP_COUNT]; 2],
}

impl SliceTables {
    fn new(beta_offset_div2: i32, tc_offset_div2: i32, chroma_offsets: [i32; 2]) -> Self {
        let at = |table: &[u8], q: i32| table[q.clamp(0, table.len() as i32 - 1) as usize];
        Self {
            beta: std::array::from_fn(|qp| at(&BETA, qp as i32 + 2 * beta_offset_div2)),
            tc: std::array::from_fn(|b| {
                std::array::from_fn(|qp| at(&TC, qp as i32 + 2 * b as i32 + 2 * tc_offset_div2))
            }),
            tc_chroma: std::array::from_fn(|c| {
                std::array::from_fn(|qp| {
                    at(
                        &TC,
                        chroma_qp(qp as i32 + chroma_offsets[c]) + 2 + 2 * tc_offset_div2,
                    )
                })
            }),
        }
    }
}

/// bS of every 4-sample segment on the 8x8 grid in block rows `rows` into
/// `bs`, indexed by the 4x4 block on the q side ([`Rows::index`]); 0 where
/// nothing is filtered. Returns the OR of all strengths: 0 when nothing is
/// filtered (mostly skipped pictures), bit [`CHROMA_BS`] set when chroma
/// is (only intra edges filter it).
fn boundary_strengths(
    b: &Blocks<'_>,
    vertical: bool,
    tiles_cross: bool,
    rows: Rows,
    bs: &mut Vec<u8>,
) -> u8 {
    bs.clear();
    bs.resize((rows.end - rows.start) * b.stride, 0);
    let gw = b.width >> GRID_LOG2;
    let step = EDGE_GRID >> GRID_LOG2;
    let mut any = 0;
    // One slice with deblocking on and no tile restriction (every stream
    // nanocodec writes): no per-segment slice or tile checks are needed.
    let uniform =
        b.slices.len() == 1 && !b.slices[0].deblock_disabled && (tiles_cross || !b.layout.tiled);
    let filter = Filter {
        vertical,
        tiles_cross,
        uniform,
    };
    if vertical {
        // Each row's edge columns 2, 4, ...: the pairs (p, q) = (bx - 1, bx).
        for by in rows.start..rows.end {
            let row = by * b.stride;
            let info = &b.info[row + 1..row + gw];
            let at = rows.index(b.stride, (0, by));
            let out = &mut bs[at + 1..at + gw];
            for (k, (pair, o)) in info
                .chunks_exact(step)
                .zip(out.chunks_exact_mut(step))
                .enumerate()
            {
                let qi = row + step * (k + 1);
                o[1] = segment(b, filter, (qi - 1, pair[0]), (qi, pair[1]));
                any |= o[1];
            }
        }
    } else {
        // The band starts on the 8x8 grid; the picture's top edge is none.
        for by in (rows.start.max(step)..rows.end).step_by(step) {
            let row = by * b.stride;
            let (above, below) = b.info[row - b.stride..row + gw].split_at(b.stride);
            let at = rows.index(b.stride, (0, by));
            for (bx, ((&p, &q), o)) in above
                .iter()
                .zip(below)
                .zip(&mut bs[at..at + gw])
                .enumerate()
            {
                *o = segment(b, filter, (row - b.stride + bx, p), (row + bx, q));
                any |= *o;
            }
        }
    }
    any
}

/// What the strength pass checks besides the blocks.
#[derive(Debug, Clone, Copy)]
struct Filter {
    vertical: bool,
    tiles_cross: bool,
    /// Every segment lies in one deblocked slice without tile limits.
    uniform: bool,
}

/// bS of the segment between blocks `p` and `q` (indices `pi`, `qi`): 0
/// unless an edge runs there that the slice and tile flags let filter.
#[allow(
    clippy::inline_always,
    reason = "per-segment work of the strength pass"
)]
#[inline(always)]
fn segment(
    b: &Blocks<'_>,
    filter: Filter,
    (pi, p): (usize, BlockInfo),
    (qi, q): (usize, BlockInfo),
) -> u8 {
    let (tu_edge, pu_edge) = if filter.vertical {
        (flag::TU_EDGE_LEFT, flag::PU_EDGE_LEFT)
    } else {
        (flag::TU_EDGE_TOP, flag::PU_EDGE_TOP)
    };
    if q.flags & (tu_edge | pu_edge) == 0 {
        return 0;
    }
    if !filter.uniform {
        let slice = &b.slices[usize::from(q.slice - 1)];
        if slice.deblock_disabled || (p.slice != q.slice && !slice.loop_filter_across_slices) {
            return 0;
        }
        if !filter.tiles_cross && b.layout.tiled && tile_boundary(b, pi, qi) {
            return 0;
        }
    }
    strength(b, (p, pi), (q, qi), q.flags & tu_edge != 0)
}

/// Whether the blocks `pi` and `qi` lie in different tiles.
fn tile_boundary(b: &Blocks<'_>, pi: usize, qi: usize) -> bool {
    let at = |i: usize| ((i % b.stride) << GRID_LOG2, (i / b.stride) << GRID_LOG2);
    let ((px, py), (qx, qy)) = (at(pi), at(qi));
    let layout = b.layout;
    layout.tile_of[layout.ctb_of(px, py)] != layout.tile_of[layout.ctb_of(qx, qy)]
}

/// A vector difference of a sample or more in either component.
fn far(a: nc_encoder::Mv, b: nc_encoder::Mv) -> bool {
    (i32::from(a.x) - i32::from(b.x)).abs() >= MV_THRESHOLD
        || (i32::from(a.y) - i32::from(b.y)).abs() >= MV_THRESHOLD
}

/// §8.7.2.4 for one segment.
#[allow(clippy::inline_always, reason = "per-edge work of the strength pass")]
#[inline(always)]
fn strength(
    b: &Blocks<'_>,
    (p, pi): (BlockInfo, usize),
    (q, qi): (BlockInfo, usize),
    tu_edge: bool,
) -> u8 {
    if (p.flags | q.flags) & flag::INTRA != 0 {
        return 2;
    }
    if tu_edge && (p.flags | q.flags) & flag::CODED != 0 {
        return 1;
    }
    let (mp, mq) = (b.motion[pi], b.motion[qi]);
    if p.slice == q.slice && mp.ref_idx == mq.ref_idx {
        // Same lists and indices: the same pictures in the same roles.
        if mp == mq {
            return 0;
        }
        if !(mp.uses(0) && mp.uses(1)) {
            // One vector each, to the same picture.
            let l = usize::from(!mp.uses(0));
            return u8::from(far(mp.mv[l], mq.mv[l]));
        }
    }
    let refs = |blk: BlockInfo, m: &PuMotion| -> [Option<u64>; 2] {
        let lists = &b.slices[usize::from(blk.slice - 1)].lists;
        [0, 1].map(|l| {
            m.uses(l)
                .then(|| lists[l].get(m.ref_idx[l] as usize).map(|r: &RefPic| r.id))
                .flatten()
        })
    };
    u8::from(motion_differs(refs(p, &mp), &mp, refs(q, &mq), &mq))
}

/// The prediction part of §8.7.2.4: different pictures or vector counts,
/// or a vector difference of a sample or more.
fn motion_differs(
    rp: [Option<u64>; 2],
    mp: &PuMotion,
    rq: [Option<u64>; 2],
    mq: &PuMotion,
) -> bool {
    let count = |r: &[Option<u64>; 2]| r.iter().flatten().count();
    if count(&rp) != count(&rq) {
        return true;
    }
    if count(&rp) == 1 {
        let (lp, lq) = (usize::from(rp[0].is_none()), usize::from(rq[0].is_none()));
        return rp[lp] != rq[lq] || far(mp.mv[lp], mq.mv[lq]);
    }
    let (p0, p1, q0, q1) = (rp[0], rp[1], rq[0], rq[1]);
    if !((p0 == q0 && p1 == q1) || (p0 == q1 && p1 == q0)) {
        return true;
    }
    if p0 == p1 {
        // Both vectors refer to one picture: either pairing may match.
        (far(mp.mv[0], mq.mv[0]) || far(mp.mv[1], mq.mv[1]))
            && (far(mp.mv[0], mq.mv[1]) || far(mp.mv[1], mq.mv[0]))
    } else if p0 == q0 {
        far(mp.mv[0], mq.mv[0]) || far(mp.mv[1], mq.mv[1])
    } else {
        far(mp.mv[0], mq.mv[1]) || far(mp.mv[1], mq.mv[0])
    }
}

/// Samples of the exempt side(s) of an edge, to restore after filtering.
struct Saved {
    samples: Vec<(usize, usize, u8)>,
}

impl Saved {
    fn take(
        view: &PlaneViewMut<'_>,
        (x, y): (usize, usize),
        vertical: bool,
        lines: usize,
        sides: [bool; 2],
    ) -> Self {
        let mut samples = Vec::new();
        for line in 0..lines {
            for k in 0..MODIFIED {
                for (side, &exempt) in sides.iter().enumerate() {
                    if !exempt {
                        continue;
                    }
                    // side 0: p (before the edge), 1: q.
                    let offset = if side == 0 {
                        -(k as isize) - 1
                    } else {
                        k as isize
                    };
                    let (sx, sy) = if vertical {
                        ((x as isize + offset) as usize, y + line)
                    } else {
                        (x + line, (y as isize + offset) as usize)
                    };
                    samples.push((sx, sy, view.as_view().row(sy)[sx]));
                }
            }
        }
        Self { samples }
    }

    fn restore(self, view: &mut PlaneViewMut<'_>) {
        for (x, y, v) in self.samples {
            view.row_mut(y)[x] = v;
        }
    }
}

fn exempt(b: BlockInfo) -> bool {
    b.flags & flag::NO_FILTER != 0
}

/// The p- and q-side blocks of the segment whose first q sample is luma
/// `(x, y)`.
fn sides(b: &Blocks<'_>, (x, y): (usize, usize), vertical: bool) -> (BlockInfo, BlockInfo) {
    let qi = b.block(x, y);
    let pi = if vertical { qi - 1 } else { qi - b.stride };
    (b.info[pi], b.info[qi])
}

/// The luma edges of a band, eight lines (two segments) per kernel call:
/// the pairs of 4x4 blocks on the q side along each 8-sample piece.
fn filter_luma(dsp: &Dsp, samples: &mut Picture, edges: &Edges<'_, '_>, vertical: bool) {
    let (b, rows, bs) = (edges.blocks, edges.rows, edges.bs);
    let mut view = samples.plane_mut(PlaneIndex::Y).view_mut();
    let gw = b.width >> GRID_LOG2;
    let step = EDGE_GRID >> GRID_LOG2;
    let mut edge = |bx: usize, by: usize, s: [u8; 2]| {
        let (x, y) = (bx << GRID_LOG2, by << GRID_LOG2);
        let (p, q) = sides(b, (x, y), vertical);
        let t = &edges.tables[usize::from(q.slice - 1)];
        let qp = usize::from((p.qp as u8 + q.qp as u8 + 1) >> 1);
        let beta = t.beta[qp];
        let tc = s.map(|v| {
            if v == 0 {
                0
            } else {
                t.tc[usize::from(v) - 1][qp]
            }
        });
        let exempt_sides = [exempt(p), exempt(q)];
        let saved = (exempt_sides[0] || exempt_sides[1])
            .then(|| Saved::take(&view, (x, y), vertical, LUMA_LINES, exempt_sides));
        dsp.hevc_deblock_luma_edge(&mut view, (x, y), vertical, tc, beta);
        if let Some(saved) = saved {
            saved.restore(&mut view);
        }
    };
    if vertical {
        // Two block rows form the eight lines of each piece.
        for by in (rows.start..rows.end).step_by(2) {
            let at = rows.index(b.stride, (0, by));
            let (top, bottom) = bs[at..at + 2 * b.stride].split_at(b.stride);
            for bx in (step..gw).step_by(step) {
                let s = [top[bx], bottom[bx]];
                if s != [0, 0] {
                    edge(bx, by, s);
                }
            }
        }
    } else {
        for by in (rows.start.max(step)..rows.end).step_by(step) {
            let at = rows.index(b.stride, (0, by));
            let row = &bs[at..at + gw];
            for (pair, &s) in row.as_chunks::<2>().0.iter().enumerate() {
                if s != [0, 0] {
                    edge(2 * pair, by, s);
                }
            }
        }
    }
}

/// The chroma edges (bS 2 only) of a band on the 8x8 chroma grid, eight
/// chroma lines per kernel call where the picture allows. Cb and Cr share
/// each edge's decisions; only `tC` differs by their QP offsets.
fn filter_chroma(dsp: &Dsp, samples: &mut Picture, edges: &Edges<'_, '_>, vertical: bool) {
    let (b, rows, bs) = (edges.blocks, edges.rows, edges.bs);
    let [_, cb, cr] = samples.planes_mut();
    let mut views = [cb.view_mut(), cr.view_mut()];
    let gw = b.width >> GRID_LOG2;
    // Chroma edges every 16 luma samples; a kernel call covers 16 luma
    // samples along the edge: four 4x4 blocks on the q side. Bands start
    // on that grid.
    let grid = CHROMA_GRID_LUMA >> GRID_LOG2;
    let (edge_lines, runs) = if vertical {
        (
            (grid..gw).step_by(grid),
            (rows.start..rows.end).step_by(grid),
        )
    } else {
        (
            (rows.start.max(grid)..rows.end).step_by(grid),
            (0..gw).step_by(grid),
        )
    };
    let run_end = if vertical { rows.end } else { gw };
    for e in edge_lines {
        for r in runs.clone() {
            let segments = (run_end - r).min(grid);
            let block = |k: usize| {
                if vertical { (e, r + k) } else { (r + k, e) }
            };
            // Most runs of inter pictures have no intra edge: test the
            // strengths before anything else.
            let mut intra = [false; 4];
            for (k, flag) in intra[..segments].iter_mut().enumerate() {
                *flag = bs[rows.index(b.stride, block(k))] == CHROMA_BS;
            }
            if !intra.contains(&true) {
                continue;
            }
            let mut tc = [[0u8; 4]; 2];
            let mut exempt_sides = [[false; 2]; 4];
            for k in (0..segments).filter(|&k| intra[k]) {
                let (bx, by) = block(k);
                let qi = by * b.stride + bx;
                let pi = if vertical { qi - 1 } else { qi - b.stride };
                let (p, q) = (b.info[pi], b.info[qi]);
                let t = &edges.tables[usize::from(q.slice - 1)];
                let qp = usize::from((p.qp as u8 + q.qp as u8 + 1) >> 1);
                for (plane_tc, table) in tc.iter_mut().zip(&t.tc_chroma) {
                    plane_tc[k] = table[qp];
                }
                exempt_sides[k] = [exempt(p), exempt(q)];
            }
            let any_exempt = exempt_sides.iter().flatten().any(|&e| e);
            let (bx, by) = block(0);
            let (cx, cy) = ((bx << GRID_LOG2) / 2, (by << GRID_LOG2) / 2);
            for (view, tc) in views.iter_mut().zip(tc) {
                if tc == [0; 4] {
                    // tC 0 (low QP) leaves the samples unchanged.
                    continue;
                }
                if !any_exempt {
                    dsp.hevc_deblock_chroma_edge(view, (cx, cy), vertical, segments * 2, tc);
                    continue;
                }
                // Each segment is two chroma lines; save its exempt sides.
                let saved: Vec<Saved> = exempt_sides[..segments]
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s[0] || s[1])
                    .map(|(k, &s)| {
                        let start = if vertical {
                            (cx, cy + 2 * k)
                        } else {
                            (cx + 2 * k, cy)
                        };
                        Saved::take(view, start, vertical, 2, s)
                    })
                    .collect();
                dsp.hevc_deblock_chroma_edge(view, (cx, cy), vertical, segments * 2, tc);
                for s in saved {
                    s.restore(view);
                }
            }
        }
    }
}
