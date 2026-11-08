//! VP9 in-loop deblocking of a finished frame (VP9 §8.8; libvpx
//! `vp9_loopfilter.c` `vp9_filter_block_plane_non420` and
//! `vpx_dsp/loopfilter.c`, BSD-3-Clause, see `THIRD_PARTY.md`).
//!
//! Edge masks are built per superblock from the mode-info grid: every
//! transform edge is filtered except inside skipped inter blocks, with the
//! filter width from the transform size (16-wide on 16x16/32x32 edges,
//! 8-wide on 8x8 edges and every 32-sample boundary, 4-wide otherwise).
//! Superblocks run in raster order, each plane filtering all vertical edges
//! before the horizontal ones. One filter level covers the frame
//! (segmentation and reference/mode deltas are off).

use nc_common::{Picture, Plane, PlaneIndex};

use crate::transform::TxSize;
use crate::types::{MI_PER_SUPERBLOCK, MI_SIZE, ModeInfo, ModeInfoGrid, uv_tx_size};

/// Largest filter level (6 bits).
pub(crate) const MAX_LEVEL: u8 = 63;

/// Per-level thresholds (`loop_filter_thresh`, sharpness 0).
#[derive(Clone, Copy)]
struct Limits {
    /// `lim`: largest step inside either side.
    inside: i32,
    /// `mblim`: largest weighted step across the edge.
    boundary: i32,
    /// `hev_thr`: high edge variance.
    variance: i32,
}

impl Limits {
    fn new(level: u8) -> Self {
        let inside = i32::from(level).max(1);
        Self {
            inside,
            boundary: 2 * (i32::from(level) + 2) + inside,
            variance: i32::from(level >> 4),
        }
    }
}

/// Filter width of one edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Width {
    Four,
    Eight,
    Sixteen,
}

/// `filter_mask` over `p[4..8]` (p3..p0) and `q[0..4]` (q0..q3).
fn filter_mask(p: &[i32; 8], q: &[i32; 8], limits: Limits) -> bool {
    let (p3, p2, p1, p0) = (p[4], p[5], p[6], p[7]);
    let (q0, q1, q2, q3) = (q[0], q[1], q[2], q[3]);
    let steps = [p3 - p2, p2 - p1, p1 - p0, q1 - q0, q2 - q1, q3 - q2];
    steps.iter().all(|d| d.abs() <= limits.inside)
        && 2 * (p0 - q0).abs() + (p1 - q1).abs() / 2 <= limits.boundary
}

/// Filter a line that passed [`filter_mask`], choosing the filter with
/// `flat_mask4` / `flat_mask5` over taps `p[0..8]` (p7..p0) and `q[0..8]`
/// (q0..q7); returns how many samples each side may have changed.
fn filter_samples(p: &mut [i32; 8], q: &mut [i32; 8], width: Width, limits: Limits) -> usize {
    let (p0, q0) = (p[7], q[0]);
    let flat = width != Width::Four
        && p[4..7].iter().all(|&s| (s - p0).abs() <= 1)
        && q[1..4].iter().all(|&s| (s - q0).abs() <= 1);
    let flat2 = width == Width::Sixteen
        && flat
        && p[..4].iter().all(|&s| (s - p0).abs() <= 1)
        && q[4..].iter().all(|&s| (s - q0).abs() <= 1);
    if flat2 {
        filter16(p, q);
        7
    } else if flat {
        filter8(p, q);
        3
    } else {
        filter4(p, q, limits);
        2
    }
}

/// 15-tap smoothing of 7 samples each side (`filter16`).
fn filter16(p: &mut [i32; 8], q: &mut [i32; 8]) {
    // Taps in order p7..p0, q0..q7.
    let taps: [i32; 16] = std::array::from_fn(|i| if i < 8 { p[i] } else { q[i - 8] });
    let mut out = taps;
    for (i, sample) in out.iter_mut().enumerate().take(15).skip(1) {
        // Window of 15 taps centred on i, replicating the outermost taps,
        // with the centre weighted twice: sum of 16 terms.
        let mut sum = taps[i];
        for offset in -7i32..=7 {
            let j = (i as i32 + offset).clamp(0, 15) as usize;
            sum += taps[j];
        }
        *sample = (sum + 8) >> 4;
    }
    p[1..].copy_from_slice(&out[1..8]);
    q[..7].copy_from_slice(&out[8..15]);
}

/// 7-tap smoothing of 3 samples each side (`filter8`).
fn filter8(p: &mut [i32; 8], q: &mut [i32; 8]) {
    let (p3, p2, p1, p0) = (p[4], p[5], p[6], p[7]);
    let (q0, q1, q2, q3) = (q[0], q[1], q[2], q[3]);
    p[5] = (3 * p3 + 2 * p2 + p1 + p0 + q0 + 4) >> 3;
    p[6] = (2 * p3 + p2 + 2 * p1 + p0 + q0 + q1 + 4) >> 3;
    p[7] = (p3 + p2 + p1 + 2 * p0 + q0 + q1 + q2 + 4) >> 3;
    q[0] = (p2 + p1 + p0 + 2 * q0 + q1 + q2 + q3 + 4) >> 3;
    q[1] = (p1 + p0 + q0 + 2 * q1 + q2 + 2 * q3 + 4) >> 3;
    q[2] = (p0 + q0 + q1 + 2 * q2 + 3 * q3 + 4) >> 3;
}

/// The narrow filter on p1..q1 (`filter4`), in signed-char arithmetic.
fn filter4(p: &mut [i32; 8], q: &mut [i32; 8], limits: Limits) {
    let clamp = |v: i32| v.clamp(-128, 127);
    let (p1, p0, q0, q1) = (p[6], p[7], q[0], q[1]);
    let high_variance = (p1 - p0).abs() > limits.variance || (q1 - q0).abs() > limits.variance;
    let outer = if high_variance { clamp(p1 - q1) } else { 0 };
    let filter = clamp(outer + 3 * (q0 - p0));
    let filter1 = clamp(filter + 4) >> 3;
    let filter2 = clamp(filter + 3) >> 3;
    q[0] = (q0 - filter1).clamp(0, 255);
    p[7] = (p0 + filter2).clamp(0, 255);
    if !high_variance {
        let adjust = (filter1 + 1) >> 1;
        q[1] = (q1 - adjust).clamp(0, 255);
        p[6] = (p1 + adjust).clamp(0, 255);
    }
}

/// Filter the (up to) 8 lines across the edge at plane sample `(x, y)`;
/// lines beyond the plane are skipped. The outer taps of 16-wide edges are
/// read only for lines that pass the filter mask.
fn filter_edge(
    plane: &mut Plane,
    x: usize,
    y: usize,
    vertical: bool,
    width: Width,
    limits: Limits,
) {
    let (plane_w, plane_h) = (plane.width(), plane.height());
    let mut view = plane.view_mut();
    let stride = view.stride();
    let data = view.data_mut();
    // Samples across the edge are `step` apart; lines `along` apart.
    let (step, along, lines) = if vertical {
        (1, stride, MI_SIZE.min(plane_h - y))
    } else {
        (stride, 1, MI_SIZE.min(plane_w - x))
    };
    let outer = if width == Width::Sixteen { 8 } else { 4 };
    for line in 0..lines {
        let edge = y * stride + x + line * along;
        let mut p = [0; 8];
        let mut q = [0; 8];
        for k in 0..4 {
            p[7 - k] = i32::from(data[edge - (k + 1) * step]);
            q[k] = i32::from(data[edge + k * step]);
        }
        if !filter_mask(&p, &q, limits) {
            continue;
        }
        for k in 4..outer {
            p[7 - k] = i32::from(data[edge - (k + 1) * step]);
            q[k] = i32::from(data[edge + k * step]);
        }
        let written = filter_samples(&mut p, &mut q, width, limits);
        for k in 0..written {
            data[edge - (k + 1) * step] = p[7 - k] as u8;
            data[edge + k * step] = q[k] as u8;
        }
    }
}

/// Edges of one 8x8 unit (in plane samples) in one direction.
#[derive(Default, Clone, Copy)]
struct UnitEdges {
    /// Filter at the unit's left/top edge, if any.
    edge: Option<Width>,
    /// 4-wide filter at the internal edge 4 samples in (4x4 transforms).
    internal: bool,
}

/// Masks of one direction for a unit, as `vp9_filter_block_plane_non420`
/// builds them. `c` is the unit index along the direction inside the
/// superblock (in plane 8x8 units), `skip_border` drops the internal
/// edge of a chroma unit in the frame's last 8x8 column/row.
fn unit_edges(
    info: &ModeInfo,
    tx: TxSize,
    c: usize,
    block_edge: bool,
    skip_border: bool,
) -> UnitEdges {
    let skip_inter = info.skip && info.is_inter();
    let skip_this = skip_inter && !block_edge;
    let edge = if skip_this {
        None
    } else {
        match tx {
            TxSize::Tx32 if c.is_multiple_of(4) => Some(if skip_border {
                Width::Eight
            } else {
                Width::Sixteen
            }),
            TxSize::Tx16 if c.is_multiple_of(2) => Some(if skip_border {
                Width::Eight
            } else {
                Width::Sixteen
            }),
            TxSize::Tx32 | TxSize::Tx16 => None,
            // Force 8-wide filtering on 32-sample boundaries.
            TxSize::Tx8 => Some(Width::Eight),
            TxSize::Tx4 => Some(if c.is_multiple_of(4) {
                Width::Eight
            } else {
                Width::Four
            }),
        }
    };
    UnitEdges {
        edge,
        internal: !skip_inter && tx == TxSize::Tx4 && !skip_border,
    }
}

/// Deblock `recon` in place with frame filter `level`.
pub(crate) fn apply(recon: &mut Picture, grid: &ModeInfoGrid, level: u8) {
    if level == 0 {
        return;
    }
    let limits = Limits::new(level);
    for sb_row in (0..grid.rows).step_by(MI_PER_SUPERBLOCK) {
        for sb_col in (0..grid.cols).step_by(MI_PER_SUPERBLOCK) {
            for plane in PlaneIndex::ALL {
                filter_superblock(recon.plane_mut(plane), plane, grid, sb_row, sb_col, limits);
            }
        }
    }
}

fn filter_superblock(
    plane: &mut Plane,
    index: PlaneIndex,
    grid: &ModeInfoGrid,
    sb_row: usize,
    sb_col: usize,
    limits: Limits,
) {
    let ss = usize::from(index != PlaneIndex::Y);
    let step = 1 << ss;
    let rows = (0..MI_PER_SUPERBLOCK)
        .step_by(step)
        .filter(|&r| sb_row + r < grid.rows);
    let cols = || {
        (0..MI_PER_SUPERBLOCK)
            .step_by(step)
            .filter(move |&c| sb_col + c < grid.cols)
    };
    // Masks per (r, c) in mode-info units relative to the superblock.
    let mut vertical = [[UnitEdges::default(); MI_PER_SUPERBLOCK]; MI_PER_SUPERBLOCK];
    let mut horizontal = vertical;
    for r in rows.clone() {
        for c in cols() {
            let (row, col) = (sb_row + r, sb_col + c);
            let info = grid.at(row, col);
            let units = 1usize << (info.size_log2 - 3);
            let tx = if ss == 0 {
                info.tx_size
            } else {
                uv_tx_size(info.size_log2, info.tx_size)
            };
            let block_left = col % units == 0;
            let block_top = row % units == 0;
            let skip_col = ss == 1 && col == grid.cols - 1;
            let skip_row = ss == 1 && row == grid.rows - 1;
            vertical[r][c] = unit_edges(info, tx, c >> ss, block_left, skip_col);
            horizontal[r][c] = unit_edges(info, tx, r >> ss, block_top, skip_row);
            // The internal 4x4 edges of both directions follow the column
            // rule of the source (`mask_4x4_int`), then the row border.
            horizontal[r][c].internal = vertical[r][c].internal && !skip_row;
        }
    }
    let to_plane = |units: usize| (units * MI_SIZE) >> ss;
    for r in rows.clone() {
        for c in cols() {
            let (x, y) = (to_plane(sb_col + c), to_plane(sb_row + r));
            let edges = vertical[r][c];
            if let Some(width) = edges.edge
                && x != 0
            {
                filter_edge(plane, x, y, true, width, limits);
            }
            if edges.internal {
                filter_edge(plane, x + 4, y, true, Width::Four, limits);
            }
        }
    }
    for r in rows {
        for c in cols() {
            let (x, y) = (to_plane(sb_col + c), to_plane(sb_row + r));
            let edges = horizontal[r][c];
            if let Some(width) = edges.edge
                && y != 0
            {
                filter_edge(plane, x, y, false, width, limits);
            }
            if edges.internal {
                filter_edge(plane, x, y + 4, false, Width::Four, limits);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_filter_matches_reference_weights() {
        // libvpx filter16 op6 and oq0 on a ramp.
        let mut p: [i32; 8] = std::array::from_fn(|i| 100 + i as i32);
        let mut q: [i32; 8] = std::array::from_fn(|i| 108 + i as i32);
        let (pp, qq) = (p, q);
        filter16(&mut p, &mut q);
        let op6 =
            (pp[0] * 7 + pp[1] * 2 + pp[2] + pp[3] + pp[4] + pp[5] + pp[6] + pp[7] + qq[0] + 8)
                >> 4;
        let oq0 = (pp[1..].iter().sum::<i32>() + qq[0] * 2 + qq[1..].iter().sum::<i32>() + 8) >> 4;
        assert_eq!((p[1], q[0]), (op6, oq0));
        assert_eq!((p[0], q[7]), (pp[0], qq[7]));
    }
}
