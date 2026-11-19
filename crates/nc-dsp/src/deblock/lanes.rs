//! The AV1/VP9 loop filters (AV1 §7.14.6, VP9 §8.8.2) in dav1d's lane
//! layout: one byte lane per line across the edge and a whole vector of
//! lines (32 on AVX2) per group, each 4-line unit with its own thresholds
//! and filter width, so the units of one edge line (a column of vertical
//! edges or a row of horizontal ones) share vectors whatever their
//! transform sizes. A group branches only on its widest unit; narrower
//! units are masked per lane, as dav1d 1.5.4 `src/x86/loopfilter_avx2.asm`
//! (VideoLAN/dav1d authors and Two Orioles; BSD-2-Clause, see
//! `THIRD_PARTY.md`) does. Its techniques carried here: the lane layout
//! and transposes, thresholds and widths unpacked from per-unit entries,
//! running smoothing sums updated by byte-pair multiply-adds, and
//! `mulhrs` rounding.
//!
//! One family with the packed eight-line kernels (`av1_packed`,
//! `vp9_loop_filter::packed`): the masks and narrow filter are
//! [`crate::lpf_bytes`]'s, and the smoothing filters are the same box sums
//! (`av1_packed` module docs). The codecs differ only where their
//! filters do (`kernel::LanePolicy`): AV1 luma smooths with 8 and 14 taps
//! (p6..q6, writing p5..q5), AV1 chroma with 6, VP9 with 8 and 16 (p7..q7
//! with its 15-tap box, writing p6..q6, and `flat2` over p4..p7); and
//! VP9's narrow filter decides on p3..q3 (libvpx `filter4` takes the full
//! `filter_mask`), AV1's on p1..q1.
//!
//! Callers fill [`LoopFilterLanes`]: an entry per 4-line unit of every edge
//! line of one pass, and the kernel clears each entry it filters, so the
//! table never needs a full reset.
//!
//! ISA tiers: AVX2. AVX-512 keeps its ICL grouped kernels until the two are
//! compared under SDE; NEON and SIMD128 have no lane implementation yet and
//! keep the eight-line kernels (`Dsp::av1_loop_filter_runs` takes the runs
//! kernel when the table has no lane kernel; VP9's queued edges drain to its
//! per-edge kernel).

#[cfg(target_arch = "x86_64")]
pub(crate) mod kernel;

/// Lines of one entry (a 4x4 transform edge).
pub const UNIT_LINES: usize = 4;

/// No edge in the unit.
pub(crate) const WIDTH_NONE: u8 = 0;
/// The narrow 4-tap filter only.
pub(crate) const WIDTH_NARROW: u8 = 1;
/// Up to the policy's middle smoothing filter (6 or 8 taps).
pub(crate) const WIDTH_MID: u8 = 2;
/// Up to the policy's wide smoothing filter (14 or 16 taps).
pub(crate) const WIDTH_WIDE: u8 = 3;

/// One 4-line unit of an edge line: the level's thresholds (AV1 §7.14.4,
/// VP9 `loop_filter_thresh`) and the widest filter allowed, in dav1d's
/// 4-byte entry so one vector load covers a group's units.
#[repr(C, align(4))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LaneEdge {
    /// Largest step inside either side (`limit`).
    pub limit: u8,
    /// Largest weighted step across the edge (`blimit`).
    pub blimit: u8,
    /// High edge variance threshold (`thresh`).
    pub thresh: u8,
    /// [`WIDTH_NONE`] ..= [`WIDTH_WIDE`].
    pub width: u8,
}

/// The VP9 filter of an entry.
pub(crate) fn vp9_filter(edge: LaneEdge) -> (crate::Vp9FilterWidth, crate::Vp9FilterLimits) {
    use crate::{Vp9FilterLimits, Vp9FilterWidth};
    let width = match edge.width {
        WIDTH_NARROW => Vp9FilterWidth::Four,
        WIDTH_MID => Vp9FilterWidth::Eight,
        _ => Vp9FilterWidth::Sixteen,
    };
    let limits = Vp9FilterLimits {
        inside: i32::from(edge.limit),
        boundary: i32::from(edge.blimit),
        variance: i32::from(edge.thresh),
    };
    (width, limits)
}

/// Lines of a group of the widest lane type: planes with a narrower
/// stride take the per-edge path (a group's rows would overlap).
pub(crate) const GROUP_LINES: usize = GROUP_UNITS * UNIT_LINES;

/// An ISA's AV1 passes: `(plane, stride, vertical, chroma, lanes)`.
pub(crate) type Av1LanesFn = unsafe fn(&mut [u8], usize, bool, bool, &mut LoopFilterLanes);
/// An ISA's VP9 passes: `(plane, stride, lanes)`.
pub(crate) type Vp9LanesFn = unsafe fn(&mut [u8], usize, &mut LoopFilterLanes);

/// Units per group of the widest lane type (AVX2: 32 lines); every
/// edge line's entries are padded to a multiple of it.
const GROUP_UNITS: usize = 8;

/// The entries of one filter pass over a plane (all vertical or all
/// horizontal edges): [`LaneEdge`] per 4-line unit of each edge line,
/// lines 4 samples apart. Kept between passes and frames: the kernel
/// clears what it filters.
#[derive(Debug, Default)]
pub struct LoopFilterLanes {
    entries: Vec<LaneEdge>,
    /// Units per edge line (padded to [`GROUP_UNITS`]).
    units: usize,
    /// Edge lines holding entries, and each one's range of groups.
    touched: Vec<u32>,
    groups: Vec<(u32, u32)>,
    /// The pass being queued: edge lines, samples along each, direction.
    lines: usize,
    along: usize,
    vertical: bool,
}

impl LoopFilterLanes {
    /// Size for `lines` edge lines of `along` samples.
    fn reset(&mut self, lines: usize, along: usize) {
        // Between passes every entry is zero (the kernels clear what they
        // filter), so the table is reinterpreted, never cleared.
        self.units = along.div_ceil(UNIT_LINES).next_multiple_of(GROUP_UNITS);
        if self.entries.len() < lines * self.units {
            self.entries.resize(lines * self.units, LaneEdge::default());
        }
        if self.groups.len() < lines {
            self.groups.resize(lines, (u32::MAX, 0));
        }
        (self.lines, self.along) = (lines, along);
    }

    /// Start queueing one pass of VP9 edges over a `width` x `height`
    /// plane (`vertical` edges, or horizontal ones), to be filtered by
    /// [`crate::Dsp::vp9_filter_lanes`] in the order queued.
    pub fn begin(&mut self, (width, height): (usize, usize), vertical: bool) {
        self.vertical = vertical;
        if vertical {
            self.reset(width.div_ceil(UNIT_LINES), height);
        } else {
            self.reset(height.div_ceil(UNIT_LINES), width);
        }
    }

    /// Queue `lines` lines of the VP9 edge whose first q0 sample is at
    /// `(x, y)`. Returns `false`, queueing nothing, for an edge off the
    /// 4x4 grid or outside the plane: the caller filters it directly,
    /// after the queued edges.
    pub fn queue_vp9(
        &mut self,
        (x, y): (usize, usize),
        lines: usize,
        width: crate::Vp9FilterWidth,
        limits: crate::Vp9FilterLimits,
    ) -> bool {
        let (across, first) = if self.vertical { (x, y) } else { (y, x) };
        let on_grid = across.is_multiple_of(UNIT_LINES)
            && first.is_multiple_of(UNIT_LINES)
            && lines.is_multiple_of(UNIT_LINES)
            && lines != 0;
        let inside = across > 0
            && across / UNIT_LINES < self.lines
            && first
                .checked_add(lines)
                .is_some_and(|end| end <= self.along);
        // Thresholds of 8-bit levels fit the entry's bytes.
        let narrow = |v: i32| u8::try_from(v).ok();
        let (Some(limit), Some(blimit), Some(thresh)) = (
            narrow(limits.inside),
            narrow(limits.boundary),
            narrow(limits.variance),
        ) else {
            return false;
        };
        if !on_grid || !inside {
            return false;
        }
        let width = match width {
            crate::Vp9FilterWidth::Four => WIDTH_NARROW,
            crate::Vp9FilterWidth::Eight => WIDTH_MID,
            crate::Vp9FilterWidth::Sixteen => WIDTH_WIDE,
        };
        let edge = LaneEdge {
            limit,
            blimit,
            thresh,
            width,
        };
        self.set(
            across / UNIT_LINES,
            first / UNIT_LINES,
            lines / UNIT_LINES,
            edge,
        );
        true
    }

    /// Whether the pass queues vertical edges.
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn vertical(&self) -> bool {
        self.vertical
    }

    /// Hand every queued edge, in order, to `edge(q0, across, along,
    /// lines, entry)` as runs of equal entries, and clear the table: the
    /// path of ISAs and depths without a lane kernel.
    pub(crate) fn drain(
        &mut self,
        stride: usize,
        mut edge: impl FnMut(usize, usize, usize, usize, LaneEdge),
    ) {
        let (across, along) = if self.vertical {
            (1, stride)
        } else {
            (stride, 1)
        };
        let units = self.units;
        for line in self.touched.drain(..) {
            let line = line as usize;
            let (lo, hi) = core::mem::replace(&mut self.groups[line], (u32::MAX, 0));
            let entries = &mut self.entries[line * units..]
                [lo as usize * GROUP_UNITS..hi as usize * GROUP_UNITS];
            let base = lo as usize * GROUP_UNITS;
            let mut u = 0;
            while u < entries.len() {
                let entry = entries[u];
                let run = entries[u..].iter().take_while(|&&e| e == entry).count();
                if entry.width != WIDTH_NONE {
                    let first = (base + u) * UNIT_LINES;
                    let q0 = line * UNIT_LINES * across + first * along;
                    edge(q0, across, along, run * UNIT_LINES, entry);
                }
                u += run;
            }
            entries.fill(LaneEdge::default());
        }
    }

    /// Set the units `first..first + count` of edge line `line`.
    #[inline]
    fn set(&mut self, line: usize, first: usize, count: usize, edge: LaneEdge) {
        let start = line * self.units + first;
        self.entries[start..start + count].fill(edge);
        let (lo, hi) = &mut self.groups[line];
        if *lo == u32::MAX {
            self.touched.push(line as u32);
        }
        *lo = (*lo).min((first / GROUP_UNITS) as u32);
        *hi = (*hi).max((first + count).div_ceil(GROUP_UNITS) as u32);
    }

    /// The AV1 runs of one pass: `Some(chroma)`, whether they are
    /// chroma's (6-tap), or `None`, leaving the table unchanged, for a
    /// plane narrower than a group (its rows would overlap) or runs it
    /// cannot hold: off the 4x4 grid or outside the plane (the runs
    /// kernels take partial units and panic on the rest), or one pass
    /// mixing chroma's and luma's longer filters (no AV1 plane does).
    pub(crate) fn fill_av1(
        &mut self,
        plane: &super::runs::Plane,
        runs: &[super::runs::EdgeRun<super::av1::Av1EdgeFilter>],
    ) -> Option<bool> {
        use super::av1::Av1FilterLength;
        // A group's rows (horizontal edges) or tiles must not share bytes.
        if plane.stride < GROUP_LINES {
            return None;
        }
        let (lines, along) = if plane.vertical {
            (plane.width.div_ceil(UNIT_LINES), plane.height)
        } else {
            (plane.height.div_ceil(UNIT_LINES), plane.width)
        };
        let position = |run: &super::runs::EdgeRun<_>| {
            if plane.vertical {
                (run.x, run.y)
            } else {
                (run.y, run.x)
            }
        };
        let (mut six, mut longer) = (false, false);
        for run in runs.iter().filter(|run| run.lines != 0) {
            let (across, first) = position(run);
            let on_grid = across.is_multiple_of(UNIT_LINES)
                && first.is_multiple_of(UNIT_LINES)
                && run.lines.is_multiple_of(UNIT_LINES);
            let inside = across > 0
                && across / UNIT_LINES < lines
                && first.checked_add(run.lines).is_some_and(|end| end <= along);
            if !on_grid || !inside {
                return None;
            }
            six |= run.filter.length == Av1FilterLength::Six;
            longer |= matches!(
                run.filter.length,
                Av1FilterLength::Eight | Av1FilterLength::Fourteen
            );
        }
        if six && longer {
            return None;
        }
        self.vertical = plane.vertical;
        self.reset(lines, along);
        for run in runs.iter().filter(|run| run.lines != 0) {
            let f = run.filter;
            let width = match f.length {
                Av1FilterLength::Four => WIDTH_NARROW,
                Av1FilterLength::Six | Av1FilterLength::Eight => WIDTH_MID,
                Av1FilterLength::Fourteen => WIDTH_WIDE,
            };
            let (across, first) = position(run);
            let edge = LaneEdge {
                limit: f.limit,
                blimit: f.blimit,
                thresh: f.thresh,
                width,
            };
            self.set(
                across / UNIT_LINES,
                first / UNIT_LINES,
                run.lines / UNIT_LINES,
                edge,
            );
        }
        Some(six)
    }
}
