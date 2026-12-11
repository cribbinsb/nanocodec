//! AV1 loop filter (deblocking, AV1 §7.14): which edges of the frame are
//! filtered, with which length and thresholds, and the frame-header syntax
//! (`loop_filter_params()`, §5.9.11). The filters are nc-dsp's
//! [`Dsp::av1_loop_filter_runs`], one call per plane and direction.
//!
//! Transform edges inside a block come only from an inter block's transform
//! tree, which a skipped block never codes (§5.11.15: its transform is the
//! whole block), so the "both sides skipped" exemption (which applies only
//! inside a block) never fires. Segments carry only `SEG_LVL_ALT_Q`, there
//! is no `delta_lf` and `loop_filter_delta_enabled = 0`, so a
//! plane/direction has one level for the whole frame. The filter runs on the reconstruction before CDEF; for
//! each plane all vertical edges are filtered first, then all horizontal
//! ones (§7.14.1).
//!
//! [`apply`] filters one band of rows (a superblock row behind coding, as
//! dav1d filters superblock rows behind decoding): the vertical edges of
//! the band, then its horizontal edges, top edge included. That is the
//! frame order restricted to the band: a vertical edge reads and writes
//! only its own lines, the top edge reads the band above after all of its
//! filtering and the band's lines after their vertical edges, and every
//! other edge reads only lines of its own transforms, inside the band.
//! The top edge changes up to six lines of the band above (the `p` samples
//! of the 13-tap luma filter, §7.14.6.4).
//!
//! The edge rules follow the specification; libaom's
//! `av1/common/av1_loopfilter.c` (BSD-2-Clause, see `THIRD_PARTY.md`) served
//! as the readable reference.

use core::ops::Range;

use nc_common::{BitWriter, Picture, PlaneIndex};
use nc_dsp::{AV1_EDGE_LINES, Av1EdgeFilter, Av1FilterLength, Dsp, EdgeRun, LoopFilterLanes};

use crate::cdef::FilteredPlanes;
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

/// The loop filter's buffers, kept between frames: transform starts, one
/// pass's edge runs and the lane kernels' table.
#[derive(Debug, Default)]
pub struct FilterScratch {
    luma_starts: Vec<TransformStart>,
    chroma_starts: Vec<TransformStart>,
    runs: Vec<EdgeRun<Av1EdgeFilter>>,
    lanes: LoopFilterLanes,
}

/// Filter the transform edges of the luma rows `rows` of `recon` (and the
/// chroma rows they cover) in place, bands from the top down. `width` x
/// `height` is the frame size: edges at or beyond it are not filtered.
/// `planes`: luma alone for a picture whose deblocked chroma nothing reads
/// (the encoder's unread picture, `Av1Backend::deblocked_planes`); the
/// frame header's chroma levels are signalled either way.
pub fn apply(
    dsp: &Dsp,
    recon: &mut Picture,
    grid: &ModeInfoGrid,
    (params, planes): (LoopFilterParams, FilteredPlanes),
    (width, height): (usize, usize),
    rows: Range<usize>,
    scratch: &mut FilterScratch,
) {
    if !params.is_on() {
        return;
    }
    // The transforms' positions depend only on the subsampling: found once
    // for luma and once for both chroma planes, and used by both passes.
    fill_transform_starts(grid, 0, (width, height), &rows, &mut scratch.luma_starts);
    let mut chroma_ready = false;
    for plane in PlaneIndex::ALL {
        let chroma_left_out = planes == FilteredPlanes::LumaOnly;
        if plane != PlaneIndex::Y && (chroma_left_out || params.plane_level(plane, true) == 0) {
            continue;
        }
        if plane != PlaneIndex::Y && !chroma_ready {
            fill_transform_starts(grid, 1, (width, height), &rows, &mut scratch.chroma_starts);
            chroma_ready = true;
        }
        for vertical in [true, false] {
            filter_plane_edges(
                dsp,
                recon,
                grid,
                params,
                plane,
                vertical,
                (width, height),
                scratch,
            );
        }
    }
}

/// Fill `starts` with the top-left sample and side of every transform of a
/// plane with subsampling `ss` whose top row is in the luma rows `rows`, in
/// the filtering order: 4-line stripes from the top, left to right, each
/// transform at the stripe holding its top row. Transforms tile the plane
/// and are aligned to their size (no larger than a band), so the walk meets
/// each one once at its top-left stripe.
fn fill_transform_starts(
    grid: &ModeInfoGrid,
    ss: usize,
    (width, height): (usize, usize),
    rows: &Range<usize>,
    starts: &mut Vec<TransformStart>,
) {
    starts.clear();
    let (plane_width, plane_height) = ((width + ss) >> ss, (height + ss) >> ss);
    let plane_rows = (rows.start >> ss)..((rows.end + ss) >> ss).min(plane_height);
    for y in plane_rows.step_by(EDGE_STEP) {
        let mut x = 0;
        while x < plane_width {
            let (w, h) = transform_dims(block_at(grid, x, y, ss), ss);
            debug_assert!(h.is_power_of_two());
            if y & (h - 1) == 0 {
                starts.push(TransformStart {
                    x: x as u16,
                    y: y as u16,
                    w: w as u8,
                    h: h as u8,
                });
            }
            x += w;
        }
    }
}

/// A transform of a plane: its top-left sample and its width and height.
#[derive(Debug, Clone, Copy)]
struct TransformStart {
    x: u16,
    y: u16,
    w: u8,
    h: u8,
}

/// One pass (all vertical or all horizontal edges) over one plane: the
/// left (top) side of every transform in `starts`, in runs of equal filter
/// length, filtered together (edges of one pass do not interact, §7.14.1)
/// so the kernel shares vectors between them.
#[allow(clippy::too_many_arguments)]
fn filter_plane_edges(
    dsp: &Dsp,
    recon: &mut Picture,
    grid: &ModeInfoGrid,
    params: LoopFilterParams,
    plane: PlaneIndex,
    vertical: bool,
    (width, height): (usize, usize),
    scratch: &mut FilterScratch,
) {
    let ss = usize::from(plane != PlaneIndex::Y);
    let (plane_width, plane_height) = ((width + ss) >> ss, (height + ss) >> ss);
    let level = params.plane_level(plane, vertical);
    if level == 0 {
        return;
    }
    let base_filter = params.thresholds(level, Av1FilterLength::Four);
    let mut view = recon.plane_mut(plane).view_mut_to_end();
    let FilterScratch {
        luma_starts,
        chroma_starts,
        runs,
        lanes,
    } = scratch;
    let starts = if plane == PlaneIndex::Y {
        luma_starts.as_slice()
    } else {
        chroma_starts.as_slice()
    };
    runs.clear();
    for &TransformStart { x, y, w, h } in starts {
        let (x, y, w, h) = (
            usize::from(x),
            usize::from(y),
            usize::from(w),
            usize::from(h),
        );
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
        let mut filter_run = |run_start: usize, run_end: usize, length| {
            let origin = if vertical {
                (x, run_start)
            } else {
                (run_start, y)
            };
            let run = EdgeRun {
                x: origin.0,
                y: origin.1,
                lines: (run_end - run_start).next_multiple_of(EDGE_STEP),
                filter: Av1EdgeFilter {
                    length,
                    ..base_filter
                },
            };
            // Starts in a horizontal stripe already arrive in x order.
            // Merge equal neighbors so dispatch validates their combined span.
            if !vertical
                && let Some(previous) = runs.last_mut()
                && previous.y == run.y
                && previous.x + previous.lines == run.x
                && previous.filter == run.filter
            {
                previous.lines += run.lines;
            } else {
                runs.push(run);
            }
        };
        for_each_run(start..end, across, plane, neighbour, &mut filter_run);
    }
    dsp.av1_loop_filter_runs(&mut view, vertical, runs, lanes);
}

/// Call `filter_run(start, end, length)` for each run of equal filter
/// length along the edge `span` of a transform of side `side`. The length
/// depends on the smaller transform side across the edge, and neighbouring
/// transforms are aligned to their size, so it can only change where a
/// neighbour ends: one lookup per neighbouring transform, not per 4 lines.
fn for_each_run(
    span: core::ops::Range<usize>,
    across: usize,
    plane: PlaneIndex,
    neighbour: impl Fn(usize) -> (usize, usize),
    filter_run: &mut impl FnMut(usize, usize, Av1FilterLength),
) {
    let length_of = |previous: usize| filter_length(plane, across.min(previous));
    let (mut previous, mut extent) = neighbour(span.start);
    let (mut run_start, mut run_length) = (span.start, length_of(previous));
    let mut along = span.start;
    loop {
        debug_assert!(extent.is_power_of_two());
        // The end of the neighbouring transform covering `along`.
        let next = ((along & !(extent - 1)) + extent).min(span.end);
        if next == span.end {
            filter_run(run_start, span.end, run_length);
            return;
        }
        (previous, extent) = neighbour(next);
        let length = length_of(previous);
        if length != run_length {
            filter_run(run_start, next, run_length);
            (run_start, run_length) = (next, length);
        }
        along = next;
    }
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
