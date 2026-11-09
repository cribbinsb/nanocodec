//! HEVC deblocking written once over [`I16x8Shuffles`]: one lane per line
//! across the edge, 8 lines per call. Every value fits 16 bits (at most
//! `12 * 255` before a shift).
//!
//! A horizontal edge's lines are contiguous columns: one vector load per
//! position across the edge. A vertical edge's lines are rows: each row's
//! eight samples p3..q3 are loaded as one vector and the eight rows
//! transposed into position vectors (and back for the store).
//!
//! The luma decisions of a 4-line segment read its lines 0 and 3: their
//! inputs are computed in every lane, the two lanes' values are taken out to
//! decide per segment, and the decisions are spread back over the
//! segment's lanes as all-ones masks, applied with `blend` (no multiplies).
//! The strong filter is only computed when a segment chose it.

use super::{HEVC_LINES, HEVC_SEGMENT, HevcEdge};
use crate::simd::{I16FilterLanes, I16x8Shuffles};

/// Lanes per vector, lines per call.
const LANES: usize = HEVC_LINES;
/// Positions loaded across the edge: p3..q3.
const POSITIONS: usize = 8;
/// Segments per call.
const SEGMENTS: usize = HEVC_LINES / HEVC_SEGMENT;

/// −1 in the lanes where `a < b`, else 0.
#[allow(clippy::inline_always)] // must inline into `#[target_feature]` kernels
#[inline(always)]
fn less<V: I16FilterLanes>(a: V, b: V) -> V {
    b.gt_mask(a)
}

/// The lane mask value of a decision: −1 (all bits set) if taken, else 0.
fn lane_mask(taken: bool) -> i16 {
    -i16::from(taken)
}

/// `Clip3(−t, t, x)` per lane.
#[allow(clippy::inline_always)]
#[inline(always)]
fn clip<V: I16x8Shuffles>(x: V, t: V) -> V {
    x.max(V::splat(0).sub(t)).min(t)
}

/// Index of sample `pos` across the edge (p3 = −4 … q3 = 3) of line `line`.
#[allow(clippy::inline_always)]
#[inline(always)]
fn index(e: &HevcEdge, line: usize, pos: isize) -> usize {
    (e.base + line * e.along)
        .checked_add_signed(pos * e.across as isize)
        .expect("deblocking sample inside the plane")
}

/// The 8x8 transpose of `rows` (three rounds of interleaving row `k` with
/// row `k + 4`).
#[allow(clippy::inline_always)]
#[inline(always)]
pub(super) fn transpose<V: I16x8Shuffles>(rows: [V; LANES]) -> [V; LANES] {
    let mut m = rows;
    for _ in 0..3 {
        let mut next = m;
        for k in 0..LANES / 2 {
            next[2 * k] = m[k].zip_lo(m[k + 4]);
            next[2 * k + 1] = m[k].zip_hi(m[k + 4]);
        }
        m = next;
    }
    m
}

/// Positions p3..q3 of the edge's lines, one vector per position (lanes
/// past `e.lines` are unspecified).
#[allow(clippy::inline_always)]
#[inline(always)]
fn load<V: I16x8Shuffles>(plane: &[u8], e: &HevcEdge) -> [V; POSITIONS] {
    let mut out = [V::splat(0); POSITIONS];
    if e.along == 1 {
        for (k, v) in out.iter_mut().enumerate() {
            let at = index(e, 0, k as isize - 4);
            *v = if e.lines == LANES {
                V::load_u8(&plane[at..])
            } else {
                let mut bytes = [0u8; LANES];
                bytes[..e.lines].copy_from_slice(&plane[at..at + e.lines]);
                V::load_u8(&bytes)
            };
        }
    } else {
        for (line, v) in out.iter_mut().enumerate().take(e.lines) {
            *v = V::load_u8(&plane[index(e, line, -4)..]);
        }
        out = transpose(out);
    }
    out
}

/// Store positions p3..q3 (clamped to 8 bits) of the edge's lines; for a
/// horizontal edge only positions `from..to` are written.
#[allow(clippy::inline_always)]
#[inline(always)]
fn store<V: I16x8Shuffles>(
    plane: &mut [u8],
    e: &HevcEdge,
    values: [V; POSITIONS],
    (from, to): (usize, usize),
) {
    if e.along == 1 {
        for (k, v) in values.iter().enumerate().take(to).skip(from) {
            let at = index(e, 0, k as isize - 4);
            if e.lines == LANES {
                v.store_u8_sat(&mut plane[at..]);
            } else {
                let mut bytes = [0u8; LANES];
                v.store_u8_sat(&mut bytes);
                plane[at..at + e.lines].copy_from_slice(&bytes[..e.lines]);
            }
        }
    } else {
        let rows = transpose(values);
        for (line, v) in rows.iter().enumerate().take(e.lines) {
            v.store_u8_sat(&mut plane[index(e, line, -4)..]);
        }
    }
}

/// The segments' luma decisions as per-lane masks (−1 taken, 0 not):
/// strong filter, normal filter, normal filter of p1, of q1; and `tC`.
#[derive(Clone, Copy, Default)]
struct Decisions {
    /// Some segment takes the strong filter.
    any_strong: bool,
    strong: [i16; LANES],
    normal: [i16; LANES],
    filter_p1: [i16; LANES],
    filter_q1: [i16; LANES],
    tc: [i16; LANES],
}

/// Per-lane inputs of the luma decisions (§8.7.2.5.3).
struct DecisionInputs {
    /// `|p2 − 2p1 + p0|`.
    dp: [i16; LANES],
    /// `|q2 − 2q1 + q0|`.
    dq: [i16; LANES],
    /// `|p3 − p0| + |q0 − q3|`.
    ends: [i16; LANES],
    /// `|p0 − q0|`.
    step: [i16; LANES],
}

/// Decide every segment; `None` if no segment is filtered.
fn decide(e: &HevcEdge, inputs: &DecisionInputs) -> Option<Decisions> {
    let beta = i32::from(e.beta);
    let mut out = Decisions::default();
    let mut any = false;
    for segment in 0..SEGMENTS {
        let tc = i32::from(e.tc[segment]);
        if tc == 0 {
            continue;
        }
        let (a, b) = (
            segment * HEVC_SEGMENT,
            segment * HEVC_SEGMENT + HEVC_SEGMENT - 1,
        );
        let value = |v: &[i16; LANES], lane: usize| i32::from(v[lane]);
        let (dp0, dp3) = (value(&inputs.dp, a), value(&inputs.dp, b));
        let (dq0, dq3) = (value(&inputs.dq, a), value(&inputs.dq, b));
        let (dpq0, dpq3) = (dp0 + dq0, dp3 + dq3);
        if dpq0 + dpq3 >= beta {
            continue;
        }
        let strong_line = |dpq: i32, lane: usize| {
            2 * dpq < (beta >> 2)
                && value(&inputs.ends, lane) < (beta >> 3)
                && value(&inputs.step, lane) < ((5 * tc + 1) >> 1)
        };
        let strong = strong_line(dpq0, a) && strong_line(dpq3, b);
        let side_threshold = (beta + (beta >> 1)) >> 3;
        let lanes = a..=b;
        out.any_strong |= strong;
        out.strong[lanes.clone()].fill(lane_mask(strong));
        out.normal[lanes.clone()].fill(lane_mask(!strong));
        out.filter_p1[lanes.clone()].fill(lane_mask(dp0 + dp3 < side_threshold));
        out.filter_q1[lanes.clone()].fill(lane_mask(dq0 + dq3 < side_threshold));
        out.tc[lanes].fill(e.tc[segment]);
        any = true;
    }
    any.then_some(out)
}

/// The strong filter's output of one side (§8.7.2.5.7): (x0, x1, x2) for
/// x = p (or q, with the sides swapped), each clipped to `±2tC` of its input.
#[allow(clippy::inline_always)]
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn strong_side<V: I16FilterLanes>([x3, x2, x1, x0]: [V; 4], [y0, y1]: [V; 2], tc2: V) -> [V; 3] {
    let (two, four) = (V::splat(2), V::splat(4));
    let limit = |v: V, orig: V| v.max(orig.sub(tc2)).min(orig.add(tc2));
    [
        limit(
            x2.add(x1.mul(two))
                .add(x0.mul(two))
                .add(y0.mul(two))
                .add(y1)
                .add(four)
                .sra(3),
            x0,
        ),
        limit(x2.add(x1).add(x0).add(y0).add(two).sra(2), x1),
        limit(
            x3.mul(two)
                .add(x2.mul(V::splat(3)))
                .add(x1)
                .add(x0)
                .add(y0)
                .add(four)
                .sra(3),
            x2,
        ),
    ]
}

/// HEVC luma: decisions (§8.7.2.5.3) and filtering (§8.7.2.5.6, .7) of the
/// two segments of an 8-line edge.
#[allow(clippy::inline_always)]
#[inline(always)]
#[allow(clippy::similar_names)]
pub(crate) unsafe fn luma<V: I16x8Shuffles + I16FilterLanes>(plane: &mut [u8], e: &HevcEdge) {
    let samples = load::<V>(plane, e);
    let [p3, p2, p1, p0, q0, q1, q2, q3] = samples;
    let two = V::splat(2);
    let mut inputs = DecisionInputs {
        dp: [0; LANES],
        dq: [0; LANES],
        ends: [0; LANES],
        step: [0; LANES],
    };
    p2.sub(p1.mul(two)).add(p0).abs().store(&mut inputs.dp);
    q2.sub(q1.mul(two)).add(q0).abs().store(&mut inputs.dq);
    p3.sub(p0)
        .abs()
        .add(q0.sub(q3).abs())
        .store(&mut inputs.ends);
    p0.sub(q0).abs().store(&mut inputs.step);
    let Some(d) = decide(e, &inputs) else {
        return;
    };
    let (strong, normal) = (V::load(&d.strong), V::load(&d.normal));
    let (filter_p1, filter_q1) = (V::load(&d.filter_p1), V::load(&d.filter_q1));
    let tc = V::load(&d.tc);

    let raw = q0
        .sub(p0)
        .mul(V::splat(9))
        .sub(q1.sub(p1).mul(V::splat(3)))
        .add(V::splat(8))
        .sra(4);
    let normal = normal.and(less(raw.abs(), tc.mul(V::splat(10))));
    let delta = clip(raw, tc);
    let half = tc.sra(1);
    let np1 = p1.add(clip(
        p2.add(p0).add(V::splat(1)).sra(1).sub(p1).add(delta).sra(1),
        half,
    ));
    let nq1 = q1.add(clip(
        q2.add(q0).add(V::splat(1)).sra(1).sub(q1).sub(delta).sra(1),
        half,
    ));
    let (normal_p1, normal_q1) = (normal.and(filter_p1), normal.and(filter_q1));
    let mut out = [
        p3,
        p2,
        normal_p1.blend(np1, p1),
        normal.blend(p0.add(delta), p0),
        normal.blend(q0.sub(delta), q0),
        normal_q1.blend(nq1, q1),
        q2,
        q3,
    ];
    if d.any_strong {
        let [sp0, sp1, sp2] = strong_side([p3, p2, p1, p0], [q0, q1], tc.add(tc));
        let [sq0, sq1, sq2] = strong_side([q3, q2, q1, q0], [p0, p1], tc.add(tc));
        for (k, filtered) in [(1, sp2), (2, sp1), (3, sp0), (4, sq0), (5, sq1), (6, sq2)] {
            out[k] = strong.blend(filtered, out[k]);
        }
    }
    // Positions p2..q2 (1..7) change.
    store(plane, e, out, (1, POSITIONS - 1));
}

/// HEVC chroma (§8.7.2.5.5): p0 and q0 of up to 8 lines; lanes with a zero
/// `tC` get a zero delta and stay unchanged.
#[allow(clippy::inline_always)]
#[inline(always)]
pub(crate) unsafe fn chroma<V: I16x8Shuffles>(plane: &mut [u8], e: &HevcEdge) {
    let mut tc_lanes = [0i16; LANES];
    for (lane, tc) in tc_lanes.iter_mut().enumerate() {
        *tc = e.tc[lane / 2];
    }
    let mut samples = load::<V>(plane, e);
    let [_, _, p1, p0, q0, q1, _, _] = samples;
    let delta = clip(
        q0.sub(p0)
            .mul(V::splat(4))
            .add(p1)
            .sub(q1)
            .add(V::splat(4))
            .sra(3),
        V::load(&tc_lanes),
    );
    samples[3] = p0.add(delta);
    samples[4] = q0.sub(delta);
    // Positions p0, q0 (3, 4) change.
    store(plane, e, samples, (3, 5));
}
