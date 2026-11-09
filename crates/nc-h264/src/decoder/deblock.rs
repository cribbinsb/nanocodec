//! The deblocking filter of a decoded picture (§8.7) with per-slice
//! control: `disable_deblocking_filter_idc` 1 (off) and 2 (no filtering
//! across slice edges), per-slice filter offsets and chroma QP offsets.
//!
//! Boundary strengths (§8.7.2.1) come from the macroblock states; the
//! sample filters of each edge (§8.7.2.3, §8.7.2.4) are the nc-dsp kernels.

use nc_common::{Picture, PlaneIndex, PlaneViewMut};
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

/// Deblock `picture` (`width_mbs` macroblocks per row); `slices[i]` is the
/// filter of slice `i + 1` (`MbState::slice`).
pub(super) fn deblock_picture(
    dsp: &Dsp,
    picture: &mut Picture,
    mbs: &[MbState],
    width_mbs: usize,
    slices: &[SliceFilter],
    monochrome: bool,
) {
    if slices.iter().all(|s| !s.control.filters()) {
        return;
    }
    let strengths: Vec<Option<Strengths>> = (0..mbs.len())
        .map(|addr| strengths(mbs, width_mbs, slices, addr))
        .collect();
    let planes: &[PlaneIndex] = if monochrome {
        &[PlaneIndex::Y]
    } else {
        &PlaneIndex::ALL
    };
    for &plane in planes {
        let mut view = picture.plane_mut(plane).view_mut();
        for (addr, bs) in strengths.iter().enumerate() {
            let Some(bs) = bs else { continue };
            let filter = &slices[mbs[addr].slice as usize - 1];
            for (dir, edges) in bs.iter().enumerate() {
                filter_edges(
                    dsp, &mut view, plane, mbs, width_mbs, addr, dir, edges, *filter,
                );
            }
        }
    }
}

/// `QP_Y` as the filter sees it: 0 for `I_PCM` (§8.7.2.2).
fn filter_qp(mb: &MbState) -> u8 {
    if mb.kind == MbKind::IPcm { 0 } else { mb.qp }
}

/// Filter the edges of one direction (0 vertical, 1 horizontal) of
/// macroblock `addr` in `plane`.
#[allow(clippy::too_many_arguments)]
fn filter_edges(
    dsp: &Dsp,
    view: &mut PlaneViewMut<'_>,
    plane: PlaneIndex,
    mbs: &[MbState],
    width_mbs: usize,
    addr: usize,
    dir: usize,
    bs: &[[u8; 4]; 4],
    filter: SliceFilter,
) {
    let mb = &mbs[addr];
    let (mx, my) = (addr % width_mbs, addr / width_mbs);
    let neighbour = if dir == 0 {
        addr.wrapping_sub(1)
    } else {
        addr.wrapping_sub(width_mbs)
    };
    let vertical = dir == 0;
    let edges: &[usize] = if plane == PlaneIndex::Y {
        &[0, 1, 2, 3]
    } else {
        &[0, 2]
    };
    for &edge in edges {
        let edge_bs = bs[edge];
        if edge_bs == [0; 4] {
            continue;
        }
        let p = if edge == 0 { &mbs[neighbour] } else { mb };
        let (qp_p, qp_q) = match plane {
            PlaneIndex::Y => (filter_qp(p), filter_qp(mb)),
            PlaneIndex::U | PlaneIndex::V => {
                let offset = filter.chroma_qp_offset[plane as usize - 1];
                (
                    chroma_qp(filter_qp(p), offset),
                    chroma_qp(filter_qp(mb), offset),
                )
            }
        };
        // qPav and the threshold indices (eqs. 8-460..8-462).
        let average = (i32::from(qp_p) + i32::from(qp_q) + 1) >> 1;
        let index =
            |offset_div2: i8| (average + 2 * i32::from(offset_div2)).clamp(0, MAX_INDEX) as usize;
        let index_a = index(filter.control.alpha_offset_div2);
        let (alpha, beta) = (
            DEBLOCK_ALPHA[index_a],
            DEBLOCK_BETA[index(filter.control.beta_offset_div2)],
        );
        let tc0 = edge_bs.map(|b| match b {
            1..=3 => DEBLOCK_TC0[index_a][usize::from(b) - 1],
            _ => 0,
        });
        if plane == PlaneIndex::Y {
            let along = edge * 4;
            let (x, y) = if vertical {
                (mx * 16 + along, my * 16)
            } else {
                (mx * 16, my * 16 + along)
            };
            dsp.h264_deblock_luma_edge(view, (x, y), vertical, edge_bs, tc0, (alpha, beta));
        } else {
            // Chroma edges 0 and 1 (4 samples apart) lie on luma edges 0 and 2.
            let along = edge * 2;
            let (x, y) = if vertical {
                (mx * 8 + along, my * 8)
            } else {
                (mx * 8, my * 8 + along)
            };
            dsp.h264_deblock_chroma_edge(view, (x, y), vertical, edge_bs, tc0, (alpha, beta));
        }
    }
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
    let left = edge_neighbour(mx > 0, addr.wrapping_sub(1));
    let above = edge_neighbour(my > 0, addr.wrapping_sub(width_mbs));
    let mut out = [[[0u8; 4]; 4]; 2];
    let mut any = false;
    for (dir, (neighbour, out_dir)) in [left, above].into_iter().zip(&mut out).enumerate() {
        for (edge, out_edge) in out_dir.iter_mut().enumerate() {
            // With the 8x8 transform the luma edges 1 and 3 are not
            // transform block edges and are not filtered (§8.7).
            if mb.transform_8x8 && edge % 2 == 1 {
                continue;
            }
            let p_mb = if edge == 0 {
                match neighbour {
                    Some(n) => n,
                    None => continue,
                }
            } else {
                mb
            };
            for (seg, out_seg) in out_edge.iter_mut().enumerate() {
                let (q, p) = if dir == 0 {
                    ((edge, seg), ((edge + 3) % 4, seg))
                } else {
                    ((seg, edge), (seg, (edge + 3) % 4))
                };
                let bs = strength(p_mb, p, mb, q, edge == 0);
                *out_seg = bs;
                any |= bs != 0;
            }
        }
    }
    any.then_some(out)
}

/// `bS` between 4x4 block `p` (`x4`, `y4`) of `p_mb` and `q` of `q_mb`.
fn strength(
    p_mb: &MbState,
    p: (usize, usize),
    q_mb: &MbState,
    q: (usize, usize),
    mb_edge: bool,
) -> u8 {
    if p_mb.is_intra() || q_mb.is_intra() {
        return if mb_edge { BS_INTRA_MB_EDGE } else { BS_INTRA };
    }
    let coded = |m: &MbState, (x, y): (usize, usize)| (m.nonzero >> (y * 4 + x)) & 1 != 0;
    if coded(p_mb, p) || coded(q_mb, q) {
        return BS_COEFFICIENTS;
    }
    let (p_mv, q_mv) = (p_mb.mvs[p.1 * 4 + p.0], q_mb.mvs[q.1 * 4 + q.0]);
    let ref_of = |m: &MbState, (x, y): (usize, usize)| m.ref_pic[(y / 2) * 2 + x / 2];
    let far = |a: Mv, b: Mv| {
        (i32::from(a.x) - i32::from(b.x)).abs() >= MV_THRESHOLD
            || (i32::from(a.y) - i32::from(b.y)).abs() >= MV_THRESHOLD
    };
    u8::from(ref_of(p_mb, p) != ref_of(q_mb, q) || far(p_mv, q_mv))
}
