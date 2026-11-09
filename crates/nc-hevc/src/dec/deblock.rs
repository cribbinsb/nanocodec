//! The deblocking filter for whole pictures of any slice and tile
//! structure (H.265 §8.7.2): edge selection with the slice, tile and
//! disable flags (§8.7.2.3), boundary strengths (§8.7.2.4), per-edge QP
//! and offsets (§8.7.2.5.3), and the PCM / lossless exemptions
//! (`nDp = nDq = 0`, §8.7.2.5.7).
//!
//! Vertical edges of the whole picture are filtered first, then horizontal
//! ones (§8.7.2.1). Decisions and sample filtering are nc-dsp kernels;
//! exempt samples are restored after the kernel ran.

#![allow(
    clippy::many_single_char_names,
    reason = "H.265 sample and block variables keep their specification names (x, y, w, h, n)"
)]

use nc_common::{PlaneIndex, PlaneViewMut};
use nc_dsp::Dsp;

use super::picture::{BlockInfo, GRID_LOG2, PictureState, PuMotion, RefPic, flag};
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

/// Deblock the picture. `chroma_offsets` are `pps_cb_qp_offset` and
/// `pps_cr_qp_offset`; `tiles_cross` is `loop_filter_across_tiles_enabled_flag`.
pub(super) fn deblock(
    dsp: &Dsp,
    pic: &mut PictureState,
    chroma_offsets: [i32; 2],
    tiles_cross: bool,
) {
    if pic.slices.iter().all(|s| s.deblock_disabled) {
        return;
    }
    for vertical in [true, false] {
        let strengths = boundary_strengths(pic, vertical, tiles_cross);
        filter_luma(dsp, pic, &strengths, vertical);
        filter_chroma(dsp, pic, &strengths, vertical, chroma_offsets);
    }
}

/// bS of every 4-sample segment on the 8x8 grid, indexed by the 4x4 block
/// on the q side; 0 where nothing is filtered.
fn boundary_strengths(pic: &PictureState, vertical: bool, tiles_cross: bool) -> Vec<u8> {
    let mut bs = vec![0u8; pic.info.len()];
    let (gw, gh) = (pic.width >> GRID_LOG2, pic.height >> GRID_LOG2);
    let step = EDGE_GRID >> GRID_LOG2;
    let layout = &pic.layout;
    for by in 0..gh {
        for bx in 0..gw {
            let on_grid = if vertical {
                bx % step == 0 && bx > 0
            } else {
                by % step == 0 && by > 0
            };
            if !on_grid {
                continue;
            }
            let qi = by * pic.stride + bx;
            let pi = if vertical { qi - 1 } else { qi - pic.stride };
            let (q, p) = (pic.info[qi], pic.info[pi]);
            let (tu_edge, pu_edge) = if vertical {
                (flag::TU_EDGE_LEFT, flag::PU_EDGE_LEFT)
            } else {
                (flag::TU_EDGE_TOP, flag::PU_EDGE_TOP)
            };
            if q.flags & (tu_edge | pu_edge) == 0 {
                continue;
            }
            let slice = &pic.slices[usize::from(q.slice - 1)];
            if slice.deblock_disabled {
                continue;
            }
            let (x, y) = (bx << GRID_LOG2, by << GRID_LOG2);
            let (px, py) = if vertical { (x - 1, y) } else { (x, y - 1) };
            if p.slice != q.slice && !slice.loop_filter_across_slices {
                continue;
            }
            if !tiles_cross
                && layout.tile_of[layout.ctb_of(x, y)] != layout.tile_of[layout.ctb_of(px, py)]
            {
                continue;
            }
            bs[qi] = strength(pic, (p, pi), (q, qi), q.flags & tu_edge != 0);
        }
    }
    bs
}

/// §8.7.2.4 for one segment.
fn strength(
    pic: &PictureState,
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
    let refs = |b: BlockInfo, m: &PuMotion| -> [Option<u64>; 2] {
        let lists = &pic.slices[usize::from(b.slice - 1)].lists;
        [0, 1].map(|l| {
            m.uses(l)
                .then(|| lists[l].get(m.ref_idx[l] as usize).map(|r: &RefPic| r.id))
                .flatten()
        })
    };
    let (mp, mq) = (pic.motion[pi], pic.motion[qi]);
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
    let far = |a: nc_encoder::Mv, b: nc_encoder::Mv| {
        (i32::from(a.x) - i32::from(b.x)).abs() >= MV_THRESHOLD
            || (i32::from(a.y) - i32::from(b.y)).abs() >= MV_THRESHOLD
    };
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

/// The q-side block, p-side block and slice of the segment at q-side
/// luma `(x, y)`.
fn sides(pic: &PictureState, (x, y): (usize, usize), vertical: bool) -> (BlockInfo, BlockInfo) {
    let qi = pic.block(x, y);
    let pi = if vertical { qi - 1 } else { qi - pic.stride };
    (pic.info[pi], pic.info[qi])
}

fn exempt(b: BlockInfo) -> bool {
    b.flags & flag::NO_FILTER != 0
}

fn filter_luma(dsp: &Dsp, pic: &mut PictureState, bs: &[u8], vertical: bool) {
    let (w, h) = (pic.width, pic.height);
    let edges = |n: usize| (EDGE_GRID..n).step_by(EDGE_GRID);
    let along = |n: usize| (0..n).step_by(LUMA_LINES);
    let positions: Vec<(usize, usize)> = if vertical {
        edges(w)
            .flat_map(|x| along(h).map(move |y| (x, y)))
            .collect()
    } else {
        edges(h)
            .flat_map(|y| along(w).map(move |x| (x, y)))
            .collect()
    };
    // Decide every edge first, then filter (the decisions read the block
    // state, the filter writes the samples).
    let mut work = Vec::new();
    for (x, y) in positions {
        let segment = |k: usize| {
            if vertical {
                (x, y + 4 * k)
            } else {
                (x + 4 * k, y)
            }
        };
        let s = [segment(0), segment(1)].map(|(sx, sy)| bs[pic.block(sx, sy)]);
        if s == [0, 0] {
            continue;
        }
        let (p, q) = sides(pic, (x, y), vertical);
        let slice = &pic.slices[usize::from(q.slice - 1)];
        let qp = (i32::from(p.qp) + i32::from(q.qp) + 1) >> 1;
        let beta = BETA[(qp + 2 * slice.beta_offset_div2).clamp(0, 51) as usize];
        let tc = s.map(|b| {
            if b == 0 {
                0
            } else {
                TC[(qp + 2 * (i32::from(b) - 1) + 2 * slice.tc_offset_div2).clamp(0, 53) as usize]
            }
        });
        work.push(((x, y), tc, beta, [exempt(p), exempt(q)]));
    }
    let mut view = pic.samples.plane_mut(PlaneIndex::Y).view_mut();
    for ((x, y), tc, beta, sides) in work {
        let saved =
            (sides[0] || sides[1]).then(|| Saved::take(&view, (x, y), vertical, LUMA_LINES, sides));
        dsp.hevc_deblock_luma_edge(&mut view, (x, y), vertical, tc, beta);
        if let Some(saved) = saved {
            saved.restore(&mut view);
        }
    }
}

fn filter_chroma(dsp: &Dsp, pic: &mut PictureState, bs: &[u8], vertical: bool, offsets: [i32; 2]) {
    let (w, h) = (pic.width, pic.height);
    let edges = |n: usize| (CHROMA_GRID_LUMA..n).step_by(CHROMA_GRID_LUMA);
    let along = |n: usize| (0..n).step_by(CHROMA_GRID_LUMA);
    let positions: Vec<(usize, usize)> = if vertical {
        edges(w)
            .flat_map(|x| along(h).map(move |y| (x, y)))
            .collect()
    } else {
        edges(h)
            .flat_map(|y| along(w).map(move |x| (x, y)))
            .collect()
    };
    for (c, plane) in [PlaneIndex::U, PlaneIndex::V].into_iter().enumerate() {
        let mut work = Vec::new();
        for &(x, y) in &positions {
            // Four 4-luma-sample segments, each covering two chroma lines.
            let length = if vertical { h - y } else { w - x }.min(CHROMA_GRID_LUMA);
            let segments = length / 4;
            let mut tc = [0u8; 4];
            let mut exempt_sides = [[false; 2]; 4];
            for (k, t) in tc.iter_mut().enumerate().take(segments) {
                let at = if vertical {
                    (x, y + 4 * k)
                } else {
                    (x + 4 * k, y)
                };
                if bs[pic.block(at.0, at.1)] != CHROMA_BS {
                    continue;
                }
                let (p, q) = sides(pic, at, vertical);
                let slice = &pic.slices[usize::from(q.slice - 1)];
                let qpi = ((i32::from(p.qp) + i32::from(q.qp) + 1) >> 1) + offsets[c];
                let qpc = chroma_qp(qpi);
                *t = TC[(qpc + 2 + 2 * slice.tc_offset_div2).clamp(0, 53) as usize];
                exempt_sides[k] = [exempt(p), exempt(q)];
            }
            if tc == [0; 4] {
                continue;
            }
            work.push(((x / 2, y / 2), segments, tc, exempt_sides));
        }
        let mut view = pic.samples.plane_mut(plane).view_mut();
        for ((cx, cy), segments, tc, exempt_sides) in work {
            let lines = segments * 2;
            // Each segment is two chroma lines; save its exempt sides.
            let saved: Vec<Saved> = exempt_sides[..segments]
                .iter()
                .enumerate()
                .filter(|(_, s)| s[0] || s[1])
                .map(|(k, &s)| {
                    let at = if vertical {
                        (cx, cy + 2 * k)
                    } else {
                        (cx + 2 * k, cy)
                    };
                    Saved::take(&view, at, vertical, 2, s)
                })
                .collect();
            dsp.hevc_deblock_chroma_edge(&mut view, (cx, cy), vertical, lines, tc);
            for s in saved {
                s.restore(&mut view);
            }
        }
    }
}
