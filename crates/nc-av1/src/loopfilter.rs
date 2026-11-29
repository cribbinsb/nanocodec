//! AV1 loop filter (deblocking, AV1 §7.14): which edges of the frame are
//! filtered, with which length and thresholds, and the frame-header syntax
//! (`loop_filter_params()`, §5.9.11). The filters are nc-dsp's
//! [`Dsp::av1_loop_filter_runs`], one call per plane and direction.
//!
//! In our subset every transform covers its whole block (`TX_MODE_LARGEST`,
//! square blocks of 8x8 and up), so every transform edge is a block edge
//! and the "both sides skipped" exemption (which applies only inside a
//! block) never fires. There are no segments, no `delta_lf` and
//! `loop_filter_delta_enabled = 0`, so a plane/direction has one level for
//! the whole frame. The filter runs on the reconstruction before CDEF; for
//! each plane all vertical edges are filtered first, then all horizontal
//! ones (§7.14.1).
//!
//! The edge rules follow the specification; libaom's
//! `av1/common/av1_loopfilter.c` (BSD-2-Clause, see `THIRD_PARTY.md`) served
//! as the readable reference.

use nc_common::{BitWriter, Picture, PlaneIndex};
use nc_dsp::{AV1_EDGE_LINES, Av1EdgeFilter, Av1FilterLength, Dsp, EdgeRun, LoopFilterLanes};

use crate::modeinfo::{MI_LOG2, ModeInfo, ModeInfoGrid};

/// `MAX_LOOP_FILTER`: largest filter level.
pub const MAX_LOOP_FILTER: u8 = 63;
/// Smallest transform side (4x4) and the edge spacing the filter visits.
const EDGE_STEP: usize = 4;
/// Level bits (`loop_filter_level[i]`, f(6)) and sharpness bits (f(3)).
const LEVEL_BITS: u32 = 6;
const SHARPNESS_BITS: u32 = 3;
/// `blimit = 2 · (level + 2) + limit` (AV1 §7.14.4).
const BLIMIT_LEVEL_OFFSET: u32 = 2;
/// `thresh = level >> 4`.
const THRESH_SHIFT: u32 = 4;
/// Sharpness above which the inner limit is shifted by two, not one.
const SHARPNESS_DOUBLE_SHIFT: u8 = 4;
/// `limit` is capped at `9 − sharpness` when sharpness is nonzero.
const SHARPNESS_LIMIT_BASE: u8 = 9;

/// The frame's loop filter levels and sharpness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LoopFilterParams {
    /// `loop_filter_level[0..4]`: luma vertical edges, luma horizontal
    /// edges, U, V.
    pub level: [u8; 4],
    /// `loop_filter_sharpness` (0..=7).
    pub sharpness: u8,
}

impl LoopFilterParams {
    /// No filtering.
    pub const OFF: Self = Self {
        level: [0; 4],
        sharpness: 0,
    };

    /// With both luma levels zero nothing is filtered, chroma included
    /// (the chroma levels are not even coded).
    #[must_use]
    pub fn is_on(self) -> bool {
        self.level[0] != 0 || self.level[1] != 0
    }

    /// `loop_filter_params()` (AV1 §5.9.11) for a 4:2:0 stream, with
    /// `loop_filter_delta_enabled = 0`.
    pub fn write(self, w: &mut BitWriter) {
        w.put_bits(u32::from(self.level[0]), LEVEL_BITS);
        w.put_bits(u32::from(self.level[1]), LEVEL_BITS);
        if self.is_on() {
            w.put_bits(u32::from(self.level[2]), LEVEL_BITS);
            w.put_bits(u32::from(self.level[3]), LEVEL_BITS);
        }
        w.put_bits(u32::from(self.sharpness), SHARPNESS_BITS);
        w.put_bit(false); // loop_filter_delta_enabled
    }

    /// The level of `plane` for edges of direction `vertical`.
    fn plane_level(self, plane: PlaneIndex, vertical: bool) -> u8 {
        match plane {
            PlaneIndex::Y if vertical => self.level[0],
            PlaneIndex::Y => self.level[1],
            PlaneIndex::U => self.level[2],
            PlaneIndex::V => self.level[3],
        }
    }

    /// `limit`, `blimit` and `thresh` of `level` (AV1 §7.14.4).
    fn thresholds(self, level: u8, length: Av1FilterLength) -> Av1EdgeFilter {
        let shift =
            u32::from(self.sharpness > 0) + u32::from(self.sharpness > SHARPNESS_DOUBLE_SHIFT);
        let mut limit = level >> shift;
        if self.sharpness > 0 {
            limit = limit.min(SHARPNESS_LIMIT_BASE - self.sharpness);
        }
        let limit = limit.max(1);
        Av1EdgeFilter {
            length,
            limit,
            blimit: (2 * (u32::from(level) + BLIMIT_LEVEL_OFFSET) + u32::from(limit)) as u8,
            thresh: level >> THRESH_SHIFT,
        }
    }
}

/// libaom's `LPF_PICK_FROM_Q` level fit for 8-bit video
/// (`av1/encoder/picklpf.c`, BSD-2-Clause): `round(q · m + c)` in 18-bit
/// fixed point, from the frame's AC quantiser step `q`. Inter frames use
/// libaom's real-time slope (0.0459, "boosted").
const PICK_FROM_Q_SHIFT: u32 = 18;
const KEY_SLOPE: i64 = 17_563;
const KEY_OFFSET: i64 = -421_574;
const INTER_SLOPE: i64 = 12_034;
const INTER_OFFSET: i64 = 650_707;

/// Filter level for a frame whose AC quantiser step is `ac_q`.
#[must_use]
pub fn level_from_q(ac_q: i32, key: bool) -> u8 {
    let (slope, offset) = if key {
        (KEY_SLOPE, KEY_OFFSET)
    } else {
        (INTER_SLOPE, INTER_OFFSET)
    };
    let fixed = i64::from(ac_q) * slope + offset;
    let level = (fixed + (1 << (PICK_FROM_Q_SHIFT - 1))) >> PICK_FROM_Q_SHIFT;
    level.clamp(0, i64::from(MAX_LOOP_FILTER)) as u8
}

/// The loop filter's buffers, kept between frames: one pass's edge runs
/// and the lane kernels' table.
#[derive(Debug, Default)]
pub struct FilterScratch {
    runs: Vec<EdgeRun<Av1EdgeFilter>>,
    vertical_runs: Vec<usize>,
    lanes: LoopFilterLanes,
}

/// Filter `recon` in place. `width` x `height` is the frame size: edges
/// at or beyond it are not filtered.
pub fn apply(
    dsp: &Dsp,
    recon: &mut Picture,
    grid: &ModeInfoGrid,
    params: LoopFilterParams,
    (width, height): (usize, usize),
    scratch: &mut FilterScratch,
) {
    if !params.is_on() {
        return;
    }
    // The transforms' positions depend only on the subsampling: found once
    // for luma and once for both chroma planes, and used by both passes.
    let mut chroma = None;
    let luma = transform_starts(grid, 0, (width, height));
    for plane in PlaneIndex::ALL {
        if plane != PlaneIndex::Y && params.plane_level(plane, true) == 0 {
            continue;
        }
        let starts = if plane == PlaneIndex::Y {
            &luma
        } else {
            chroma.get_or_insert_with(|| transform_starts(grid, 1, (width, height)))
        };
        for vertical in [true, false] {
            filter_plane_edges(
                dsp,
                recon,
                grid,
                params,
                plane,
                vertical,
                starts,
                (width, height),
                scratch,
            );
        }
    }
}

/// The top-left sample and side of every transform of a plane with
/// subsampling `ss`, in the filtering order: 4-line stripes from the top,
/// left to right, each transform at the stripe holding its top row.
/// Transforms tile the plane and are aligned to their size, so the walk
/// meets each one once at its top-left stripe.
fn transform_starts(
    grid: &ModeInfoGrid,
    ss: usize,
    (width, height): (usize, usize),
) -> Vec<TransformStart> {
    let (plane_width, plane_height) = ((width + ss) >> ss, (height + ss) >> ss);
    let mut starts = Vec::new();
    for y in (0..plane_height).step_by(EDGE_STEP) {
        let mut x = 0;
        while x < plane_width {
            let (w, h) = transform_dims(block_at(grid, x, y, ss), ss);
            if y % h == 0 {
                starts.push(TransformStart { x, y, w, h });
            }
            x += w;
        }
    }
    starts
}

/// A transform of a plane: its top-left sample and its width and height.
#[derive(Debug, Clone, Copy)]
struct TransformStart {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

/// One pass (all vertical or all horizontal edges) over one plane: the
/// left (top) side of every transform in `starts`, in runs of equal filter
/// length, filtered together (edges of one pass do not interact, §7.14.1)
/// so the kernel shares vectors between them.
fn filter_plane_edges(
    dsp: &Dsp,
    recon: &mut Picture,
    grid: &ModeInfoGrid,
    params: LoopFilterParams,
    plane: PlaneIndex,
    vertical: bool,
    starts: &[TransformStart],
    (width, height): (usize, usize),
    scratch: &mut FilterScratch,
) {
    let ss = usize::from(plane != PlaneIndex::Y);
    let (plane_width, plane_height) = ((width + ss) >> ss, (height + ss) >> ss);
    let level = params.plane_level(plane, vertical);
    if level == 0 {
        return;
    }
    // Level and sharpness are fixed for the plane and orientation.
    let thresholds = params.thresholds(level, Av1FilterLength::Four);
    let mut view = recon.plane_mut(plane).view_mut_to_end();
    scratch.runs.clear();
    if vertical {
        scratch.vertical_runs.clear();
        scratch
            .vertical_runs
            .resize(plane_width.div_ceil(EDGE_STEP), usize::MAX);
    }
    for &TransformStart { x, y, w, h } in starts {
        let on_edge = if vertical { x > 0 } else { y > 0 };
        if !on_edge {
            continue;
        }
        // The span along the edge, and this transform's side across it.
        let (start, end, across) = if vertical {
            (y, (y + h).min(plane_height), w)
        } else {
            (x, (x + w).min(plane_width), h)
        };
        // The neighbouring transform at position `along`: its side across
        // the edge and its extent along it.
        let neighbour = |along: usize| {
            let previous = if vertical {
                block_at(grid, x - 1, along, ss)
            } else {
                block_at(grid, along, y - 1, ss)
            };
            let (pw, ph) = transform_dims(previous, ss);
            if vertical { (pw, ph) } else { (ph, pw) }
        };
        // Vertical runs from different columns are interleaved. Track
        // the last run at each column. Horizontal runs arrive in order.
        let mut previous_horizontal = scratch.runs.len().wrapping_sub(1);
        let last = if vertical {
            &mut scratch.vertical_runs[x / EDGE_STEP]
        } else {
            &mut previous_horizontal
        };
        for (run_start, run_end, length) in filter_runs(start..end, across, plane, neighbour) {
            let lines = (run_end - run_start).next_multiple_of(EDGE_STEP);
            if let Some(previous) = scratch.runs.get_mut(*last)
                && previous.filter.length == length
                && if vertical {
                    previous.y + previous.lines == run_start
                } else {
                    previous.y == y && previous.x + previous.lines == run_start
                }
            {
                previous.lines += lines;
                continue;
            }

            let (x, y) = if vertical {
                (x, run_start)
            } else {
                (run_start, y)
            };
            *last = scratch.runs.len();
            scratch.runs.push(EdgeRun {
                x,
                y,
                lines,
                filter: Av1EdgeFilter {
                    length,
                    ..thresholds
                },
            });
        }
    }
    dsp.av1_loop_filter_runs(&mut view, vertical, &scratch.runs, &mut scratch.lanes);
}

/// Runs of equal filter length along a transform edge. A neighbouring
/// transform's aligned end is the only position where the length can
/// change, so the walk makes one lookup per neighbour.
#[inline]
fn filter_runs(
    span: core::ops::Range<usize>,
    across: usize,
    plane: PlaneIndex,
    neighbour: impl Fn(usize) -> (usize, usize),
) -> impl Iterator<Item = (usize, usize, Av1FilterLength)> {
    let length_of = move |previous: usize| filter_length(plane, across.min(previous));
    let (previous, mut extent) = neighbour(span.start);
    let mut run_length = length_of(previous);
    let mut along = span.start;
    core::iter::from_fn(move || {
        if along == span.end {
            return None;
        }

        let start = along;
        let length = run_length;
        loop {
            // Transform extents are powers of two. Set the low bits
            // before advancing to the next aligned sample.
            let next = ((along | (extent - 1)) + 1).min(span.end);
            along = next;
            if next == span.end {
                return Some((start, next, length));
            }

            let (previous, next_extent) = neighbour(next);
            extent = next_extent;
            run_length = length_of(previous);
            if run_length != length {
                return Some((start, next, length));
            }
        }
    })
}

/// The mode info covering plane sample (`x`, `y`). Chroma reads the
/// bottom-right 4x4 of the co-located 8x8 (§7.14.2: `MiRow | ssy`).
fn block_at(grid: &ModeInfoGrid, x: usize, y: usize, ss: usize) -> &ModeInfo {
    let mi_row = ss | ((y << ss) >> MI_LOG2);
    let mi_col = ss | ((x << ss) >> MI_LOG2);
    grid.at(mi_row.min(grid.mi_rows - 1), mi_col.min(grid.mi_cols - 1))
}

/// Transform width and height in plane samples: the cell's luma transform
/// (the block, or a leaf of its inter transform tree), and for 4:2:0
/// chroma half the block (`get_max_uv_txsize`), never below 4.
fn transform_dims(info: &ModeInfo, ss: usize) -> (usize, usize) {
    if ss == 0 {
        (1 << info.tx.width(), 1 << info.tx.height())
    } else {
        let side = |mi: usize| ((mi << MI_LOG2) >> ss).max(EDGE_STEP);
        (side(info.width_mi()), side(info.height_mi()))
    }
}

/// Filter length from the smaller transform side across the edge
/// (AV1 §7.14.3): luma 4 / 8 / 14 taps for 4 / 8 / 16+ samples, chroma
/// 4 / 6 for 4 / 8+.
fn filter_length(plane: PlaneIndex, side: usize) -> Av1FilterLength {
    const SIDE_4: usize = 4;
    const SIDE_8: usize = 8;
    match (plane == PlaneIndex::Y, side) {
        (_, SIDE_4) => Av1FilterLength::Four,
        (false, _) => Av1FilterLength::Six,
        (true, SIDE_8) => Av1FilterLength::Eight,
        (true, _) => Av1FilterLength::Fourteen,
    }
}

/// Lines one edge call filters, as the plane-walk step.
const _: () = assert!(AV1_EDGE_LINES == EDGE_STEP);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_from_q_matches_the_libaom_fit() {
        // Inter: round(140 * 12034 + 650707 >> 18) = round(8.91) = 9.
        assert_eq!(level_from_q(140, false), 9);
        // Key frames at fine quantisers round down to zero.
        assert_eq!(level_from_q(20, true), 0);
        assert_eq!(level_from_q(4000, false), MAX_LOOP_FILTER);
    }

    #[test]
    fn thresholds_follow_the_sharpness_rules() {
        let p = LoopFilterParams {
            level: [10; 4],
            sharpness: 0,
        };
        let t = p.thresholds(10, Av1FilterLength::Four);
        assert_eq!((t.limit, t.blimit, t.thresh), (10, 34, 0));
        let p = LoopFilterParams {
            level: [40; 4],
            sharpness: 5,
        };
        // 40 >> 2 = 10, capped at 9 - 5 = 4.
        let t = p.thresholds(40, Av1FilterLength::Four);
        assert_eq!((t.limit, t.blimit, t.thresh), (4, 88, 2));
        let t = p.thresholds(1, Av1FilterLength::Four);
        assert_eq!(t.limit, 1);
    }

    #[test]
    fn chroma_levels_are_coded_only_when_luma_filters() {
        let mut off = BitWriter::new();
        LoopFilterParams::OFF.write(&mut off);
        let mut on = BitWriter::new();
        LoopFilterParams {
            level: [5, 6, 7, 8],
            sharpness: 1,
        }
        .write(&mut on);
        assert_eq!(off.bit_len(), 6 + 6 + 3 + 1);
        assert_eq!(on.bit_len(), 4 * 6 + 3 + 1);
    }
}
