//! AV2 deblocking decisions ([`Av2DecideFn`]) generic over [`I32Lanes`]:
//! the scalar `choose_width` of `deblock::av2` for one segment per lane,
//! [`AV2_DECIDE_SEGMENTS`] consecutive segments of one edge line per call.
//!
//! Each early return of the scalar cascade is a "settle" step: the lanes
//! whose condition holds and that are still open take that step's width
//! and close. When every lane is closed the kernel returns, as the scalar
//! code does for one segment, and the 4- to 8-sample tests (the only ones
//! reading beyond p4..q3) load their samples only if a lane gets there.
//!
//! Lane values are a segment's first and last lines (the decision reads
//! only those) at one position across the edge:
//!
//! - Horizontal edge: the four lines of a segment are four consecutive
//!   bytes of each row, so one [`I32Lanes::load_u8_quads`] of a row gives
//!   every segment's lines at that position (line 0 in the low byte, the
//!   last line in the high byte).
//! - Vertical edge: each line's positions are consecutive bytes of a row;
//!   four positions of each segment's line are gathered into one quad per
//!   lane and split into position vectors by shifts.
//!
//! The segments' edge steps (`deblock::av2::edge_steps`, which the ramps
//! scale) come from the same kind of loads: p1..q1 of each line.
//!
//! The functions are `unsafe` only because `V`'s instructions need its ISA
//! (see the `simd` module docs).

#![allow(clippy::inline_always)]

use super::av2::{
    AV2_DECIDE_REACH, AV2_DECIDE_SEGMENTS, AV2_EDGE_LINES, Av2Decisions, Av2Segments,
    EDGE_STEP_SCALE, END_SHIFT, MAX_WIDTH, THREE_SAMPLE_DISTANCE, THREE_SAMPLE_SIDE_SHIFT,
    THREE_SAMPLE_TRANSITION, TWO_SAMPLE_SIDE_SHIFT, TWO_SAMPLE_TRANSITION, WIDE_TESTS,
    WIDE_TRANSITION_SHIFT, max_samples,
};
use crate::simd::I32Lanes;

/// Positions a decision may read across the edge: p8..q7.
const POSITIONS: usize = 2 * AV2_DECIDE_REACH;
/// Positions per quad (the bytes of one lane of a quad load).
const QUAD: usize = 4;
/// Quads of p4..q3: every test except the 4- to 8-sample ones reads only
/// these (curvatures p3..q2, straightness out to p4 and q3).
const INNER_QUADS: [usize; 2] = [1, 2];
/// Quads of p8..p5 and q4..q7, read by the 4- to 8-sample tests.
const OUTER_QUADS: [usize; 2] = [0, 3];
/// One sample of a quad lane.
const BYTE_MASK: i32 = 0xFF;
const BYTE_BITS: u32 = 8;
/// Shift of the last line's byte in a horizontal edge's quad lane.
const LAST_LINE_SHIFT: u32 = (AV2_EDGE_LINES as u32 - 1) * BYTE_BITS;
/// Mask lanes: every bit set.
const ALL_LANES: i32 = -1;
/// The edge step reads p1..q1: positions −2..2 relative to q0.
const STEP_FIRST: isize = -2;
/// Weight of `q0 − p0` in the edge step.
const STEP_CENTRE_WEIGHT: i32 = 3;

/// Where a batch's samples are: per quad of positions, the vectors of the
/// segments' first and last lines.
trait SegmentSamples<V> {
    /// `(first, last)` lines at positions `QUAD * quad − AV2_DECIDE_REACH`
    /// onwards (p8 is position 0 of quad 0).
    fn quad(&self, quad: usize) -> ([V; QUAD], [V; QUAD]);
    /// p1, p0, q0, q1 of line `line` of every lane's segment.
    fn step_samples(&self, line: usize) -> [V; QUAD];
}

/// The samples of a horizontal edge's segments (`along == 1`).
struct RowSamples<'a> {
    plane: &'a [u8],
    /// The first lane's first q0.
    q0: usize,
    across: usize,
}

impl<V: I32Lanes> SegmentSamples<V> for RowSamples<'_> {
    #[inline(always)]
    fn quad(&self, quad: usize) -> ([V; QUAD], [V; QUAD]) {
        let mut first = [V::splat(0); QUAD];
        let mut last = [V::splat(0); QUAD];
        for j in 0..QUAD {
            let position = (quad * QUAD + j) as isize - AV2_DECIDE_REACH as isize;
            let row = self.q0.wrapping_add_signed(position * self.across as isize);
            let lines = V::load_u8_quads(&self.plane[row..]);
            first[j] = lines.and(V::splat(BYTE_MASK));
            last[j] = lines.shr_logical(LAST_LINE_SHIFT);
        }
        (first, last)
    }

    #[inline(always)]
    fn step_samples(&self, line: usize) -> [V; QUAD] {
        core::array::from_fn(|j| {
            let position = j as isize + STEP_FIRST;
            let row = self.q0.wrapping_add_signed(position * self.across as isize);
            V::load_u8_quads(&self.plane[row..])
                .shr_logical(line as u32 * BYTE_BITS)
                .and(V::splat(BYTE_MASK))
        })
    }
}

/// The samples of a vertical edge's segments (`across == 1`).
struct ColumnSamples<'a> {
    plane: &'a [u8],
    /// The first lane's first q0.
    q0: usize,
    along: usize,
}

impl ColumnSamples<'_> {
    /// One quad of positions of line `line` of every lane's segment.
    #[inline(always)]
    fn gather<V: I32Lanes>(&self, quad: usize, line: usize) -> [V; QUAD] {
        self.gather_at((quad * QUAD) as isize - AV2_DECIDE_REACH as isize, line)
    }

    /// Four positions from `first` (relative to q0) of line `line` of every
    /// lane's segment.
    #[inline(always)]
    fn gather_at<V: I32Lanes>(&self, first: isize, line: usize) -> [V; QUAD] {
        let mut bytes = [0u8; QUAD * AV2_DECIDE_SEGMENTS];
        for (lane, lane_bytes) in bytes
            .as_chunks_mut::<QUAD>()
            .0
            .iter_mut()
            .take(V::LANES)
            .enumerate()
        {
            let start =
                (self.q0 + (lane * AV2_EDGE_LINES + line) * self.along).wrapping_add_signed(first);
            lane_bytes.copy_from_slice(&self.plane[start..start + QUAD]);
        }
        let quads = V::load_u8_quads(&bytes);
        let mut positions = [V::splat(0); QUAD];
        for (j, position) in positions.iter_mut().enumerate() {
            *position = quads
                .shr_logical(j as u32 * BYTE_BITS)
                .and(V::splat(BYTE_MASK));
        }
        positions
    }
}

impl<V: I32Lanes> SegmentSamples<V> for ColumnSamples<'_> {
    #[inline(always)]
    fn quad(&self, quad: usize) -> ([V; QUAD], [V; QUAD]) {
        (self.gather(quad, 0), self.gather(quad, AV2_EDGE_LINES - 1))
    }

    #[inline(always)]
    fn step_samples(&self, line: usize) -> [V; QUAD] {
        self.gather_at(STEP_FIRST, line)
    }
}

/// The first and last lines of the lanes' segments, by position (p8 = 0).
struct Lines<V> {
    first: [V; POSITIONS],
    last: [V; POSITIONS],
}

impl<V: I32Lanes> Lines<V> {
    #[inline(always)]
    fn new() -> Self {
        Self {
            first: [V::splat(0); POSITIONS],
            last: [V::splat(0); POSITIONS],
        }
    }

    #[inline(always)]
    fn load<S: SegmentSamples<V>>(&mut self, samples: &S, quads: [usize; 2]) {
        for quad in quads {
            let (first, last) = samples.quad(quad);
            self.first[quad * QUAD..][..QUAD].copy_from_slice(&first);
            self.last[quad * QUAD..][..QUAD].copy_from_slice(&last);
        }
    }

    /// Sample `i` across the edge (`q[i]` for `i ≥ 0`, `p[−i−1]` below) of
    /// the first and last lines.
    #[inline(always)]
    fn at(&self, i: isize) -> (V, V) {
        let index = (i + AV2_DECIDE_REACH as isize) as usize;
        (self.first[index], self.last[index])
    }

    /// The scalar `both(first, last, |l| l.second_derivative(first))`.
    #[inline(always)]
    fn curvature(&self, first: isize) -> V {
        let (a0, a1) = self.at(first);
        let (b0, b1) = self.at(first + 1);
        let (c0, c1) = self.at(first + 2);
        mean(second_derivative(a0, b0, c0), second_derivative(a1, b1, c1))
    }

    /// The scalar `both(first, last, |l| l.bend(distance, negative))`.
    #[inline(always)]
    fn bend(&self, distance: usize, negative: bool) -> V {
        let d = distance as isize;
        let ((edge0, edge1), (next0, next1), (far0, far1)) = if negative {
            (self.at(-1), self.at(-2), self.at(-d - 1))
        } else {
            (self.at(0), self.at(1), self.at(d))
        };
        mean(
            deviation(edge0, next0, far0, distance),
            deviation(edge1, next1, far1, distance),
        )
    }
}

/// `|a − 2b + c|` per lane (the vector bodies stay out of closures, which
/// would not inherit the kernel's target features).
#[inline(always)]
fn second_derivative<V: I32Lanes>(a: V, b: V, c: V) -> V {
    a.sub(b.shl(1)).add(c).abs()
}

/// Deviation of `far` from the straight line through `edge` and `next`,
/// `distance` samples out from `edge`.
#[inline(always)]
fn deviation<V: I32Lanes>(edge: V, next: V, far: V, distance: usize) -> V {
    edge.sub(far)
        .sub(edge.sub(next).mul_scalar(distance as i32))
        .abs()
}

/// `(a + b + 1) >> 1` of non-negative lanes.
#[inline(always)]
fn mean<V: I32Lanes>(a: V, b: V) -> V {
    a.add(b).add(V::splat(1)).sra(1)
}

/// The cascade's state: each lane's width and whether it is still open.
struct Cascade<V> {
    width: V,
    open: V,
}

impl<V: I32Lanes> Cascade<V> {
    #[inline(always)]
    fn new() -> Self {
        Self {
            width: V::splat(0),
            open: V::splat(ALL_LANES),
        }
    }

    /// The open lanes where `condition` holds take `width` and close.
    #[inline(always)]
    fn settle(&mut self, condition: V, width: usize) {
        let hit = condition.and(self.open);
        self.width = hit.select(V::splat(width as i32), self.width);
        self.open = self.open.and_not(hit);
    }

    #[inline(always)]
    fn done(&self) -> bool {
        self.open.count_nonzero() == 0
    }

    /// The widths, with `width` in the lanes still open.
    #[inline(always)]
    fn finish(self, width: usize) -> V {
        self.open.select(V::splat(width as i32), self.width)
    }
}

/// The lanes' filter parameters.
struct LaneFilters<V> {
    q: V,
    side: V,
    max_neg: V,
    max_pos: V,
}

impl<V: I32Lanes> LaneFilters<V> {
    /// Lanes `first..first + V::LANES` of `segments`.
    #[inline(always)]
    fn new(segments: &Av2Segments, first: usize) -> Self {
        let filters = &segments.filters[first..];
        let mut values = [[0i32; AV2_DECIDE_SEGMENTS]; 4];
        for (s, filter) in filters.iter().take(V::LANES).enumerate() {
            values[0][s] = i32::from(filter.q_threshold);
            values[1][s] = i32::from(filter.side_threshold);
            values[2][s] = max_samples(filter.length_neg) as i32;
            values[3][s] = max_samples(filter.length_pos) as i32;
        }
        let [q, side, max_neg, max_pos] = &values;
        Self {
            q: V::load(q),
            side: V::load(side),
            max_neg: V::load(max_neg),
            max_pos: V::load(max_pos),
        }
    }
}

/// `choose_width` of every lane.
#[inline(always)]
fn choose_widths<V: I32Lanes, S: SegmentSamples<V>>(samples: &S, f: &LaneFilters<V>) -> V {
    let mut lines = Lines::new();
    lines.load(samples, INNER_QUADS);
    let (zero, one) = (V::splat(0), V::splat(1));
    let mut cascade = Cascade::new();
    // Curvature just outside the edge on each side.
    let outer_p = lines.curvature(-3);
    let outer_q = lines.curvature(0);
    let off = f.q.eq(zero).or(f.side.eq(zero));
    let short = one.gt(f.max_pos).or(f.max_neg.gt(f.max_pos));
    let curved = outer_p.gt(f.side).or(outer_q.gt(f.side));
    cascade.settle(off.or(short).or(curved), 0);
    if cascade.done() {
        return cascade.width;
    }
    cascade.settle(f.max_pos.eq(one), 1);
    let side2 = f.side.sra(TWO_SAMPLE_SIDE_SHIFT);
    let transition = lines.curvature(-2).add(lines.curvature(-1));
    let two_limit = f.q.mul_scalar(TWO_SAMPLE_TRANSITION as i32);
    cascade.settle(
        outer_p
            .gt(side2)
            .or(outer_q.gt(side2))
            .or(transition.gt(two_limit)),
        1,
    );
    if cascade.done() {
        return cascade.width;
    }
    let side3 = f.side.sra(THREE_SAMPLE_SIDE_SHIFT);
    let three_limit = f.q.mul_scalar(THREE_SAMPLE_TRANSITION as i32);
    let three_bent = bent(&lines, f, THREE_SAMPLE_DISTANCE, THREE_SAMPLE_DISTANCE);
    cascade.settle(
        outer_p
            .gt(side3)
            .or(outer_q.gt(side3))
            .or(transition.gt(three_limit))
            .or(three_bent),
        2,
    );
    cascade.settle(
        f.max_pos.eq(V::splat(THREE_SAMPLE_DISTANCE as i32)),
        THREE_SAMPLE_DISTANCE,
    );
    if cascade.done() {
        return cascade.width;
    }
    lines.load(samples, OUTER_QUADS);
    let transition = transition.shl(WIDE_TRANSITION_SHIFT);
    for test in &WIDE_TESTS {
        let limit = f.q.mul_scalar(test.limit as i32);
        let wide_bent = bent(&lines, f, test.distance, test.tested);
        cascade.settle(transition.gt(limit).or(wide_bent), test.fallback);
        let wider = f.max_pos.gt(V::splat(test.distance as i32));
        cascade.settle(V::splat(ALL_LANES).and_not(wider), test.distance);
    }
    cascade.finish(MAX_WIDTH)
}

/// Lanes not straight out to `tested` samples (the p side only where it
/// may be modified that far), against the end threshold of `distance`.
#[inline(always)]
fn bent<V: I32Lanes>(lines: &Lines<V>, f: &LaneFilters<V>, distance: usize, tested: usize) -> V {
    let end = f.side.mul_scalar(distance as i32).sra(END_SHIFT);
    let p_tested = f.max_neg.gt(V::splat(tested as i32 - 1));
    p_tested
        .and(lines.bend(tested, true).gt(end))
        .or(lines.bend(tested, false).gt(end))
}

/// The edge steps `4 · (3 · (q0 − p0) − (q1 − p1))` of line `line` of
/// every lane's segment.
#[inline(always)]
fn edge_steps<V: I32Lanes, S: SegmentSamples<V>>(samples: &S, line: usize) -> V {
    let [p1, p0, q0, q1] = samples.step_samples(line);
    q0.sub(p0)
        .mul_scalar(STEP_CENTRE_WEIGHT)
        .sub(q1.sub(p1))
        .mul_scalar(EDGE_STEP_SCALE)
}

/// Widths and edge steps of all segments, `V::LANES` per step. Steps are
/// only computed for groups with a nonzero width (the others are never
/// ramped, so their steps are left zero).
#[inline(always)]
fn decide<V: I32Lanes, S: SegmentSamples<V>>(
    segments: &Av2Segments,
    samples_at: impl Fn(usize) -> S,
) -> Av2Decisions {
    let mut widths = [0i32; AV2_DECIDE_SEGMENTS];
    let mut steps_by_line = [[0i32; AV2_DECIDE_SEGMENTS]; AV2_EDGE_LINES];
    for first in (0..AV2_DECIDE_SEGMENTS).step_by(V::LANES) {
        let q0 = segments.q0 + first * AV2_EDGE_LINES * segments.along;
        let lanes = LaneFilters::new(segments, first);
        let samples = samples_at(q0);
        let group = choose_widths(&samples, &lanes);
        group.store(&mut widths[first..]);
        if group.count_nonzero() != 0 {
            for (line, steps) in steps_by_line.iter_mut().enumerate() {
                edge_steps(&samples, line).store(&mut steps[first..]);
            }
        }
    }
    Av2Decisions {
        widths: widths.map(|width| width as u8),
        steps: core::array::from_fn(|s| core::array::from_fn(|line| steps_by_line[line][s])),
    }
}

/// Decisions of a horizontal edge's segments (`along == 1`).
///
/// # Safety
///
/// `V`'s ISA must be available.
#[inline(always)]
pub(crate) unsafe fn horizontal<V: I32Lanes>(plane: &[u8], segments: &Av2Segments) -> Av2Decisions {
    debug_assert!(segments.along == 1 && AV2_DECIDE_SEGMENTS.is_multiple_of(V::LANES));
    decide::<V, _>(segments, |q0| RowSamples {
        plane,
        q0,
        across: segments.across,
    })
}

/// Decisions of a vertical edge's segments (`across == 1`).
///
/// # Safety
///
/// `V`'s ISA must be available.
#[inline(always)]
pub(crate) unsafe fn vertical<V: I32Lanes>(plane: &[u8], segments: &Av2Segments) -> Av2Decisions {
    debug_assert!(segments.across == 1 && AV2_DECIDE_SEGMENTS.is_multiple_of(V::LANES));
    decide::<V, _>(segments, |q0| ColumnSamples {
        plane,
        q0,
        along: segments.along,
    })
}
