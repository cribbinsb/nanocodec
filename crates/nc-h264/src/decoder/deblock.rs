//! The deblocking filter of a decoded picture (§8.7) with per-slice
//! control: `disable_deblocking_filter_idc` 1 (off) and 2 (no filtering
//! across slice edges), per-slice filter offsets and chroma QP offsets.
//!
//! Boundary strengths (§8.7.2.1) come from the macroblock states; the
//! sample filters of each edge (§8.7.2.3, §8.7.2.4) are the nc-dsp kernels.
//!
//! The filter runs a macroblock row behind decoding ([`RowDeblocker`]),
//! while the row is still in cache: filtering row `r` changes samples of
//! rows `r - 1` and `r` only, and the intra prediction of row `r + 1`
//! (which must see unfiltered samples) has read row `r` by the time row
//! `r + 1` is complete. Rows are filtered in order, so the result is the
//! standard's whole-picture raster order.

use core::ops::Range;

use nc_common::Picture;
use nc_dsp::Dsp;
use nc_encoder::Mv;

use super::mbstate::{MbKind, MbState};
use crate::deblock::{DEBLOCK_IDC_NO_SLICE_EDGES, DeblockControl};
use crate::tables::{DEBLOCK_ALPHA, DEBLOCK_BETA, DEBLOCK_TC0, chroma_qp};

/// Vector difference (quarter samples) from which `bS` is 1 (§8.7.2.1).
const MV_THRESHOLD: i32 = 4;
/// Largest `indexA` / `indexB` (eqs. 8-461, 8-462).
const MAX_INDEX: i32 = 51;
/// `bS` of macroblock edges and internal edges next to intra samples.
const BS_INTRA_MB_EDGE: u8 = 4;
const BS_INTRA: u8 = 3;
const BS_COEFFICIENTS: u8 = 2;

/// The deblocking parameters of one slice.
#[derive(Debug, Clone, Copy)]
pub(super) struct SliceFilter {
    pub control: DeblockControl,
    pub chroma_qp_offset: [i8; 2],
}

/// Boundary strengths of one macroblock: per direction (vertical edges,
/// horizontal edges), per luma edge, per 4-sample segment.
type Strengths = [[[u8; 4]; 4]; 2];

/// One edge's thresholds (§8.7.2.2): `alpha`, `beta` and `tC0` per bS.
#[derive(Debug, Clone, Copy)]
struct Thresholds {
    alpha: u8,
    beta: u8,
    tc0: [u8; 3],
}

impl Thresholds {
    /// The thresholds at the average of `qp_p` and `qp_q` (eqs. 8-460..8-462).
    fn at(qp_p: u8, qp_q: u8, control: DeblockControl) -> Self {
        let average = (i32::from(qp_p) + i32::from(qp_q) + 1) >> 1;
        let index =
            |offset_div2: i8| (average + 2 * i32::from(offset_div2)).clamp(0, MAX_INDEX) as usize;
        let index_a = index(control.alpha_offset_div2);
        Self {
            alpha: DEBLOCK_ALPHA[index_a],
            beta: DEBLOCK_BETA[index(control.beta_offset_div2)],
            tc0: DEBLOCK_TC0[index_a],
        }
    }

    /// `tC0` of each segment's bS (unused for 0 and 4).
    fn tc0s(self, bs: [u8; 4]) -> [u8; 4] {
        bs.map(|b| match b {
            1..=3 => self.tc0[usize::from(b) - 1],
            _ => 0,
        })
    }
}

/// Deblocking of a picture's macroblock rows as they complete.
#[derive(Debug, Default)]
pub(super) struct RowDeblocker {
    /// Rows filtered so far.
    done: usize,
    /// Macroblocks decoded so far, while they arrive in raster order.
    in_order: usize,
    /// A macroblock arrived out of raster order (not in conforming
    /// Constrained High streams): rows are filtered at the end only.
    scattered: bool,
}

impl RowDeblocker {
    /// Note that macroblock `addr` was decoded; returns the last row that
    /// can be filtered now (every row up to the one before `addr`'s is
    /// complete), if `addr` completes a row.
    pub fn decoded(&mut self, addr: usize, width_mbs: usize) -> Option<usize> {
        if self.scattered || addr != self.in_order {
            self.scattered = true;
            return None;
        }
        self.in_order += 1;
        let row = addr / width_mbs;
        (addr % width_mbs == width_mbs - 1 && row > 0).then(|| row - 1)
    }

    /// Filter every row not yet filtered up to `last` (inclusive).
    pub fn filter_through(&mut self, last: usize, picture: &mut Picture, ctx: &DeblockContext<'_>) {
        if last >= self.done {
            deblock_rows(ctx, picture, self.done..last + 1);
            self.done = last + 1;
        }
    }
}

/// What the filter of one picture reads.
pub(super) struct DeblockContext<'a> {
    pub dsp: &'a Dsp,
    pub mbs: &'a [MbState],
    pub width_mbs: usize,
    pub slices: &'a [SliceFilter],
    pub monochrome: bool,
}

/// Filter the macroblock rows `rows` of `picture`.
fn deblock_rows(ctx: &DeblockContext<'_>, picture: &mut Picture, rows: Range<usize>) {
    let DeblockContext {
        dsp,
        mbs,
        width_mbs,
        slices,
        monochrome,
    } = *ctx;
    if slices.iter().all(|s| !s.control.filters()) {
        return;
    }
    let [luma, cb, cr] = picture.planes_mut();
    let (mut luma, mut cb, mut cr) = (luma.view_mut(), cb.view_mut(), cr.view_mut());
    for addr in rows.start * width_mbs..rows.end * width_mbs {
        let Some(bs) = strengths(mbs, width_mbs, slices, addr) else {
            continue;
        };
        let mb = &mbs[addr];
        let filter = slices[mb.slice as usize - 1];
        let (mx, my) = (addr % width_mbs, addr / width_mbs);
        let neighbours = [addr.wrapping_sub(1), addr.wrapping_sub(width_mbs)];
        for (dir, (edges, &neighbour)) in bs.iter().zip(&neighbours).enumerate() {
            let vertical = dir == 0;
            // Luma: edge 0 averages with the neighbour, the internal
            // edges use the macroblock's own QP.
            let internal = Thresholds::at(filter_qp(mb), filter_qp(mb), filter.control);
            for (edge, &edge_bs) in edges.iter().enumerate() {
                if edge_bs == [0; 4] {
                    continue;
                }
                let t = if edge == 0 {
                    Thresholds::at(filter_qp(&mbs[neighbour]), filter_qp(mb), filter.control)
                } else {
                    internal
                };
                let along = edge * 4;
                let pos = if vertical {
                    (mx * 16 + along, my * 16)
                } else {
                    (mx * 16, my * 16 + along)
                };
                dsp.h264_deblock_luma_edge(
                    &mut luma,
                    pos,
                    vertical,
                    edge_bs,
                    t.tc0s(edge_bs),
                    (t.alpha, t.beta),
                );
            }
            if monochrome {
                continue;
            }
            // Chroma edges 0 and 1 (4 samples apart) lie on luma edges
            // 0 and 2 and take their bS.
            for (comp, plane) in [&mut cb, &mut cr].into_iter().enumerate() {
                let offset = filter.chroma_qp_offset[comp];
                for chroma_edge in 0..2 {
                    let edge_bs = edges[2 * chroma_edge];
                    if edge_bs == [0; 4] {
                        continue;
                    }
                    let p = if chroma_edge == 0 {
                        &mbs[neighbour]
                    } else {
                        mb
                    };
                    let t = Thresholds::at(
                        chroma_qp(filter_qp(p), offset),
                        chroma_qp(filter_qp(mb), offset),
                        filter.control,
                    );
                    let along = chroma_edge * 4;
                    let pos = if vertical {
                        (mx * 8 + along, my * 8)
                    } else {
                        (mx * 8, my * 8 + along)
                    };
                    dsp.h264_deblock_chroma_edge(
                        plane,
                        pos,
                        vertical,
                        edge_bs,
                        t.tc0s(edge_bs),
                        (t.alpha, t.beta),
                    );
                }
            }
        }
    }
}

/// `QP_Y` as the filter sees it: 0 for `I_PCM` (§8.7.2.2).
fn filter_qp(mb: &MbState) -> u8 {
    if mb.kind == MbKind::IPcm { 0 } else { mb.qp }
}

/// The boundary strengths of macroblock `addr`, or `None` when it is not
/// filtered or every strength is 0.
fn strengths(
    mbs: &[MbState],
    width_mbs: usize,
    slices: &[SliceFilter],
    addr: usize,
) -> Option<Strengths> {
    let mb = &mbs[addr];
    let control = slices[mb.slice as usize - 1].control;
    if !control.filters() {
        return None;
    }
    let (mx, my) = (addr % width_mbs, addr / width_mbs);
    // §8.7: a macroblock edge is filtered unless it is a picture edge, or
    // a slice edge with disable_deblocking_filter_idc 2.
    let edge_neighbour = |available: bool, n: usize| -> Option<&MbState> {
        let neighbour = available.then(|| &mbs[n])?;
        (control.disable_idc != DEBLOCK_IDC_NO_SLICE_EDGES || neighbour.slice == mb.slice)
            .then_some(neighbour)
    };
    let (left_addr, above_addr) = (addr.wrapping_sub(1), addr.wrapping_sub(width_mbs));
    let left = edge_neighbour(mx > 0, left_addr).map(|n| (n, is_uniform_inter(n)));
    let above = edge_neighbour(my > 0, above_addr).map(|n| (n, is_uniform_inter(n)));
    let mut out = [[[0u8; 4]; 4]; 2];
    let q_uniform = is_uniform_inter(mb);
    if q_uniform {
        // Only the macroblock edges can be filtered.
        for (dir, (neighbour, out_dir)) in [left, above].into_iter().zip(&mut out).enumerate() {
            if let Some((p_mb, p_uniform)) = neighbour {
                out_dir[0] = edge_strengths(p_mb, mb, dir, 0, p_uniform);
            }
        }
        return (out != [[[0; 4]; 4]; 2]).then_some(out);
    }
    for (dir, (neighbour, out_dir)) in [left, above].into_iter().zip(&mut out).enumerate() {
        for (edge, out_edge) in out_dir.iter_mut().enumerate() {
            // With the 8x8 transform the luma edges 1 and 3 are not
            // transform block edges and are not filtered (§8.7).
            if mb.transform_8x8 && edge % 2 == 1 {
                continue;
            }
            let (p_mb, p_uniform) = if edge == 0 {
                match neighbour {
                    Some(n) => n,
                    None => continue,
                }
            } else {
                (mb, false)
            };
            *out_edge = edge_strengths(p_mb, mb, dir, edge, p_uniform && q_uniform);
        }
    }
    (out != [[[0; 4]; 4]; 2]).then_some(out)
}

/// An inter macroblock without luma coefficients whose 4x4 blocks share one
/// vector and reference: its internal edges are bS 0, and an edge to
/// another such macroblock has one bS (most of a P picture).
fn is_uniform_inter(mb: &MbState) -> bool {
    mb.single_motion && mb.nonzero == 0
}

/// The four segment strengths of luma edge `edge` of direction `dir` of
/// `mb` (`p_mb` across it: the neighbour for edge 0, else `mb`);
/// `both_uniform` when both are uniform inter macroblocks.
fn edge_strengths(
    p_mb: &MbState,
    mb: &MbState,
    dir: usize,
    edge: usize,
    both_uniform: bool,
) -> [u8; 4] {
    if p_mb.is_intra() || mb.is_intra() {
        return [if edge == 0 {
            BS_INTRA_MB_EDGE
        } else {
            BS_INTRA
        }; 4];
    }
    if both_uniform {
        return [u8::from(motion_differs(p_mb, (0, 0), mb, (0, 0))); 4];
    }
    core::array::from_fn(|seg| {
        let (q, p) = if dir == 0 {
            ((edge, seg), ((edge + 3) % 4, seg))
        } else {
            ((seg, edge), (seg, (edge + 3) % 4))
        };
        let coded = |m: &MbState, (x, y): (usize, usize)| (m.nonzero >> (y * 4 + x)) & 1 != 0;
        if coded(p_mb, p) || coded(mb, q) {
            BS_COEFFICIENTS
        } else {
            u8::from(motion_differs(p_mb, p, mb, q))
        }
    })
}

/// bS 1 rule of inter blocks without coefficients (§8.7.2.1): different
/// reference pictures, or vectors a sample or more apart.
fn motion_differs(p_mb: &MbState, p: (usize, usize), q_mb: &MbState, q: (usize, usize)) -> bool {
    let (p_mv, q_mv) = (p_mb.mvs[p.1 * 4 + p.0], q_mb.mvs[q.1 * 4 + q.0]);
    let ref_of = |m: &MbState, (x, y): (usize, usize)| m.ref_pic[(y / 2) * 2 + x / 2];
    let far = |a: Mv, b: Mv| {
        (i32::from(a.x) - i32::from(b.x)).abs() >= MV_THRESHOLD
            || (i32::from(a.y) - i32::from(b.y)).abs() >= MV_THRESHOLD
    };
    ref_of(p_mb, p) != ref_of(q_mb, q) || far(p_mv, q_mv)
}
