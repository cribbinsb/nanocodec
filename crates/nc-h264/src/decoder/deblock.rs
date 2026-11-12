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

use nc_dsp::Dsp;
use nc_encoder::Mv;

use super::Planes;
use super::mbstate::{MbKind, MbState};
use crate::deblock::{DEBLOCK_IDC_NO_SLICE_EDGES, DeblockControl};
use crate::tables::{DEBLOCK_ALPHA, DEBLOCK_BETA, DEBLOCK_TC0, chroma_qp};

/// The luma edges (bits 0 and 2) that 4:2:0 chroma edges lie on.
const CHROMA_EDGE_MASK: u8 = 0b0101;
/// Vector difference (quarter samples) from which `bS` is 1 (§8.7.2.1).
const MV_THRESHOLD: i32 = 4;
/// Largest `indexA` / `indexB` (eqs. 8-461, 8-462).
const MAX_INDEX: i32 = 51;
/// QPs (luma and chroma) 0..=51, and so their averages.
const QP_COUNT: usize = 52;
/// `bS` of macroblock edges and internal edges next to intra samples.
const BS_INTRA_MB_EDGE: u8 = 4;
const BS_INTRA: u8 = 3;
const BS_COEFFICIENTS: u8 = 2;

/// The deblocking parameters of one slice.
#[derive(Debug, Clone)]
pub(super) struct SliceFilter {
    pub control: DeblockControl,
    pub chroma_qp_offset: [i8; 2],
    /// The thresholds at each average QP, under `control`'s offsets.
    thresholds: [Thresholds; QP_COUNT],
}

impl SliceFilter {
    pub fn new(control: DeblockControl, chroma_qp_offset: [i8; 2]) -> Self {
        Self {
            control,
            chroma_qp_offset,
            thresholds: core::array::from_fn(|average| Thresholds::at_average(average, control)),
        }
    }

    /// The thresholds of an edge between QPs `qp_p` and `qp_q` (eq.
    /// 8-460: their rounded average), by table.
    fn thresholds(&self, qp_p: u8, qp_q: u8) -> Thresholds {
        self.thresholds[(usize::from(qp_p) + usize::from(qp_q) + 1) >> 1]
    }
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
    /// The thresholds at the average QP `average` (eqs. 8-461, 8-462).
    fn at_average(average: usize, control: DeblockControl) -> Self {
        let average = average as i32;
        let index =
            |offset_div2: i8| (average + 2 * i32::from(offset_div2)).clamp(0, MAX_INDEX) as usize;
        let index_a = index(control.alpha_offset_div2);
        Self {
            alpha: DEBLOCK_ALPHA[index_a],
            beta: DEBLOCK_BETA[index(control.beta_offset_div2)],
            tc0: DEBLOCK_TC0[index_a],
        }
    }

    /// `tC0` of each segment's bS (unused for 0 and 4): a lookup by bS,
    /// not a branch per segment.
    fn tc0s(self, bs: [u8; 4]) -> [u8; 4] {
        let by_bs = [0, self.tc0[0], self.tc0[1], self.tc0[2], 0];
        bs.map(|b| by_bs[usize::from(b)])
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
    pub fn filter_through(
        &mut self,
        last: usize,
        planes: &mut Planes<'_>,
        ctx: &DeblockContext<'_>,
    ) {
        if last >= self.done {
            deblock_rows(ctx, planes, self.done..last + 1);
            self.done = last + 1;
        }
    }
}

/// What the filter of one picture reads.
pub(super) struct DeblockContext<'a> {
    pub dsp: &'a Dsp,
    pub mbs: &'a [MbState],
    pub width_mbs: usize,
    /// `MbState::slice` of `slices[0]`.
    pub first_slice: u32,
    pub slices: &'a [SliceFilter],
    pub monochrome: bool,
}

/// Filter the macroblock rows `rows` of `picture`.
fn deblock_rows(ctx: &DeblockContext<'_>, planes: &mut Planes<'_>, rows: Range<usize>) {
    let DeblockContext {
        dsp,
        mbs,
        width_mbs,
        first_slice,
        slices,
        monochrome,
    } = *ctx;
    if slices.iter().all(|s| !s.control.filters()) {
        return;
    }
    let [luma, cb, cr] = planes;
    for addr in rows.start * width_mbs..rows.end * width_mbs {
        let Some(bs) = strengths(mbs, width_mbs, (first_slice, slices), addr) else {
            continue;
        };
        let mb = &mbs[addr];
        let filter = &slices[(mb.slice - first_slice) as usize];
        let (mx, my) = (addr % width_mbs, addr / width_mbs);
        let neighbours = [addr.wrapping_sub(1), addr.wrapping_sub(width_mbs)];
        for (dir, (edges, &neighbour)) in bs.iter().zip(&neighbours).enumerate() {
            let vertical = dir == 0;
            // Luma: edge 0 averages with the neighbour, the internal
            // edges use the macroblock's own QP.
            let internal = filter.thresholds(filter_qp(mb), filter_qp(mb));
            // The edges with a strength, as a mask walked bit by bit: one
            // loop exit to predict instead of a branch per edge.
            let filtered = edges.iter().enumerate().fold(0u8, |mask, (edge, bs)| {
                mask | (u8::from(u32::from_ne_bytes(*bs) != 0) << edge)
            });
            let mut remaining = filtered;
            while remaining != 0 {
                let edge = remaining.trailing_zeros() as usize;
                remaining &= remaining - 1;
                let edge_bs = edges[edge];
                let t = if edge == 0 {
                    filter.thresholds(filter_qp(&mbs[neighbour]), filter_qp(mb))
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
                    luma,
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
            for (comp, plane) in [&mut *cb, &mut *cr].into_iter().enumerate() {
                let offset = filter.chroma_qp_offset[comp];
                // Chroma edges lie on luma edges 0 and 2.
                let mut remaining = filtered & CHROMA_EDGE_MASK;
                while remaining != 0 {
                    let luma_edge = remaining.trailing_zeros() as usize;
                    remaining &= remaining - 1;
                    let chroma_edge = luma_edge / 2;
                    let edge_bs = edges[luma_edge];
                    // Chroma edge 0 (filtered only when the neighbour
                    // exists) reads the neighbour's QP, edge 1 the
                    // macroblock's own: selected, not branched on.
                    let p = [mbs.get(neighbour).unwrap_or(mb), mb][chroma_edge];
                    let t = filter.thresholds(
                        chroma_qp(filter_qp(p), offset),
                        chroma_qp(filter_qp(mb), offset),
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
    (first_slice, slices): (u32, &[SliceFilter]),
    addr: usize,
) -> Option<Strengths> {
    let mb = &mbs[addr];
    let control = slices[(mb.slice - first_slice) as usize].control;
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
    let left = edge_neighbour(mx > 0, left_addr);
    let above = edge_neighbour(my > 0, above_addr);
    let mut out = [[[0u8; 4]; 4]; 2];
    let q_uniform = is_uniform_inter(mb);
    let [vertical, horizontal] = &mut out;
    direction_strengths::<0>(mb, left, q_uniform, vertical);
    direction_strengths::<1>(mb, above, q_uniform, horizontal);
    (out != [[[0; 4]; 4]; 2]).then_some(out)
}

/// The strengths of the four luma edges of direction `DIR` (0 vertical) of
/// `mb`, with `neighbour` across edge 0; only edge 0 when `mb` is a
/// uniform inter macroblock.
fn direction_strengths<const DIR: usize>(
    mb: &MbState,
    neighbour: Option<&MbState>,
    q_uniform: bool,
    out: &mut [[u8; 4]; 4],
) {
    if let Some(p_mb) = neighbour {
        out[0] = edge_strengths::<DIR>(p_mb, mb, 0);
    }
    if q_uniform {
        return;
    }
    // With the 8x8 transform the luma edges 1 and 3 are not transform
    // block edges and are not filtered (§8.7).
    let step = if mb.transform_8x8 { 2 } else { 1 };
    for edge in (step..4).step_by(step) {
        out[edge] = edge_strengths::<DIR>(mb, mb, edge);
    }
}

/// An inter macroblock without luma coefficients whose 4x4 blocks share one
/// vector and reference: its internal edges are bS 0 (most of a P
/// picture).
fn is_uniform_inter(mb: &MbState) -> bool {
    mb.single_motion && mb.nonzero == 0
}

/// The four segment strengths of luma edge `edge` of direction `dir` of
/// `mb` (`p_mb` across it: the neighbour for edge 0, else `mb`). The
/// coefficient rule is evaluated for all four segments at once on the
/// blocks' coded-bit masks; the motion rule only where it decides, and
/// once for the whole edge when both sides have a single vector.
fn edge_strengths<const DIR: usize>(p_mb: &MbState, mb: &MbState, edge: usize) -> [u8; 4] {
    if p_mb.is_intra() || mb.is_intra() {
        return [if edge == 0 {
            BS_INTRA_MB_EDGE
        } else {
            BS_INTRA
        }; 4];
    }
    let p_edge = (edge + 3) % 4;
    let coded = if DIR == 0 {
        column_bits(mb.nonzero, edge) | column_bits(p_mb.nonzero, p_edge)
    } else {
        row_bits(mb.nonzero, edge) | row_bits(p_mb.nonzero, p_edge)
    };
    if coded == SEGMENTS_ALL {
        return [BS_COEFFICIENTS; 4];
    }
    if p_mb.single_motion && mb.single_motion {
        // One vector each side: one motion test for the edge, and the
        // segments combine it with their coded bits arithmetically.
        let moved = u8::from(motion_differs(p_mb, (0, 0), mb, (0, 0)));
        return core::array::from_fn(|seg| {
            let coded = (coded >> seg) & 1;
            coded * BS_COEFFICIENTS + (moved & (coded ^ 1))
        });
    }
    core::array::from_fn(|seg| {
        if (coded >> seg) & 1 != 0 {
            BS_COEFFICIENTS
        } else {
            let (q, p) = if DIR == 0 {
                ((edge, seg), (p_edge, seg))
            } else {
                ((seg, edge), (seg, p_edge))
            };
            u8::from(motion_differs(p_mb, p, mb, q))
        }
    })
}

/// All four segments of an edge.
const SEGMENTS_ALL: u8 = 0b1111;

/// The coded bits (`MbState::nonzero`, bit `y * 4 + x`) of 4x4 row `y`,
/// by column.
fn row_bits(nonzero: u16, y: usize) -> u8 {
    ((nonzero >> (4 * y)) & 0xf) as u8
}

/// The coded bits of 4x4 column `x`, by row.
fn column_bits(nonzero: u16, x: usize) -> u8 {
    let column = (nonzero >> x) & 0x1111;
    // Rows 0..3 sit at bits 0, 4, 8, 12: gather them into bits 0..3.
    (((column & 1) | ((column >> 3) & 2) | ((column >> 6) & 4) | ((column >> 9) & 8)) & 0xf) as u8
}

/// bS 1 rule of inter blocks without coefficients (§8.7.2.1): different
/// reference pictures, or vectors a sample or more apart.
fn motion_differs(p_mb: &MbState, p: (usize, usize), q_mb: &MbState, q: (usize, usize)) -> bool {
    let (p_mv, q_mv) = (p_mb.mvs[p.1 * 4 + p.0], q_mb.mvs[q.1 * 4 + q.0]);
    let ref_of = |m: &MbState, (x, y): (usize, usize)| m.ref_pic[(y / 2) * 2 + x / 2];
    // Bitwise, not short-circuit: no branch per term.
    let far = |a: Mv, b: Mv| {
        ((i32::from(a.x) - i32::from(b.x)).abs() >= MV_THRESHOLD)
            | ((i32::from(a.y) - i32::from(b.y)).abs() >= MV_THRESHOLD)
    };
    (ref_of(p_mb, p) != ref_of(q_mb, q)) | far(p_mv, q_mv)
}
