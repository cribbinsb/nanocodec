//! H.264 deblocking (§8.7.2.3, §8.7.2.4) on sixteen byte lanes: one lane
//! per line across the edge, so a whole luma edge (16 lines), or one chroma
//! edge of both 4:2:0 planes (8 lines each), is one pass. The 16-bit
//! kernels (`generic`) need two passes of eight lanes, each widened,
//! transposed and narrowed again.
//!
//! The filters stay in bytes wherever an exact byte form exists:
//!
//! - the decisions are absolute differences against α / β;
//! - the bS < 4 weak `p1` / `q1` update, `p1 + Clip3(−tC0, tC0, (p2 +
//!   ((p0 + q0 + 1) >> 1) − 2·p1) >> 1)`, equals `(p2 + avg) >> 1` (a
//!   floor average) clamped to `p1 ± tC0`, since `2·p1` is even and the
//!   result always lies between `p1` and that average;
//! - the bS == 4 non-strong `p0' = (2·p1 + p0 + q1 + 2) >> 2` equals
//!   `(((p0 + q1) >> 1) + p1 + 1) >> 1`: with `s = p0 + q1` odd the two
//!   numerators are `N` and `N + 1` for an even `N`, and `N + 1` (odd) is
//!   never a multiple of 4, so both floors agree.
//!
//! Only `delta` (signed, widened to 16 bits and narrowed with saturation:
//! the clip to ±tC ≤ 27 makes the saturation invisible) and the strong
//! filter's sums are computed wider, inside [`H264ByteLanes`]. The byte
//! lanes are the shared [`U8Lanes`]; [`H264ByteLanes`] adds the operations
//! this filter needs beyond them, and [`H264Math`] is the arithmetic the
//! filter graph is written over, shared with the high-depth word lanes.
//!
//! Vertical edges: a line's samples are a row, so the 16 rows' p3..q3
//! (luma) or p1..q1 (chroma) are transposed into lanes, in whatever way
//! suits each ISA.
//!
//! Jetson (Cortex-A78AE): a fully filtered luma macroblock (bS 2, the
//! checkasm bench) takes 342 ns, against 613 ns for the 16-bit kernels;
//! H.264 Fast encodes −2.2% (crowd QP 39) and −3.4% (bodycam QP 45)
//! cycles (jperf, 5 rounds), streams identical.

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(crate) mod chroma;
#[cfg(target_arch = "x86_64")]
pub(crate) mod grouped;
#[cfg(target_arch = "aarch64")]
pub(crate) mod neon;
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
pub(crate) mod simd128;
#[cfg(target_arch = "x86_64")]
pub(crate) mod wide;
pub(crate) mod words;
#[cfg(target_arch = "x86_64")]
pub(crate) mod x86;

use super::{CHROMA_LINES, Edge, LUMA_LINES};
use crate::simd::U8Lanes;

/// Lanes per vector: the lines of one luma edge, or of one chroma edge in
/// both planes.
const LANES: usize = 16;
/// Lanes holding one chroma plane's lines (U in lanes 0..8, V in 8..16).
const PLANE_LANES: usize = CHROMA_LINES;
/// Luma lines per bS / tC0 entry.
const LUMA_LINES_PER_ENTRY: usize = 4;
/// The bS value that selects the bS == 4 filters (§8.7.2.4).
const STRONG_BS: u8 = 4;
const _: () = assert!(LUMA_LINES == LANES && 2 * PLANE_LANES == LANES);

/// Lane arithmetic shared by the packed byte and high-depth word filters.
/// Masks are all-ones or zero.
pub(crate) trait H264Math: Copy {
    /// Every lane `v`.
    fn splat(v: u8) -> Self;
    /// `|a − b|`.
    fn abs_diff(self, b: Self) -> Self;
    /// Mask of `self < b`.
    fn less(self, b: Self) -> Self;
    fn and(self, b: Self) -> Self;
    /// `self & !b`, where `b` is a mask.
    fn and_not(self, b: Self) -> Self;
    /// `mask ? a : b` per lane (`self` is the mask).
    fn select(self, a: Self, b: Self) -> Self;
    /// Wrapping `self − b`.
    fn sub(self, b: Self) -> Self;
    fn add_sat(self, b: Self) -> Self;
    fn sub_sat(self, b: Self) -> Self;
    fn min(self, b: Self) -> Self;
    fn max(self, b: Self) -> Self;
    /// `(a + b + 1) >> 1`.
    fn avg_round(self, b: Self) -> Self;
    /// `(a + b) >> 1`.
    fn avg_floor(self, b: Self) -> Self;
    /// Whether any lane is nonzero.
    fn any(self) -> bool;
    /// `((q0 − p0)·4 + (p1 − q1) + 4) >> 3`, saturated for byte lanes.
    fn normal_delta(p1: Self, p0: Self, q0: Self, q1: Self) -> Self;
    /// `Clip3(−t, t, self)` with signed delta lanes.
    fn clip_signed(self, t: Self) -> Self;
    /// Add the signed delta, with sample clipping here or at the store.
    fn add_signed(self, delta: Self) -> Self;
    /// Subtract the signed delta, with sample clipping here or at the store.
    fn sub_signed(self, delta: Self) -> Self;
    /// The bS == 4 strong outputs `[x2', x1', x0']` of one side (§8.7.2.4,
    /// 8-475..8-477 for `x = p, y = q`).
    fn strong_side(x3: Self, x2: Self, x1: Self, x0: Self, y0: Self, y1: Self) -> [Self; 3];
}

/// [`H264Math`] on byte lanes: what the shared [`U8Lanes`] do not provide.
/// The defaults are the x86 and SIMD128 forms, which have no floor average
/// and no signed accumulate into unsigned bytes: the floor average is the
/// rounding one minus the dropped bit, and `p + delta` adds the positive and
/// subtracts the negative part of `delta` with unsigned saturation (one of
/// them is zero). NEON overrides them with `uhadd` and `usqadd`.
#[allow(clippy::inline_always)] // lane operations inline into the kernels
pub(crate) trait H264ByteLanes: U8Lanes {
    /// Mask of `self < b` (unsigned).
    fn less(self, b: Self) -> Self;
    /// Whether any lane is nonzero.
    fn any(self) -> bool;
    /// As [`H264Math::normal_delta`], saturated to `i8` lanes.
    fn normal_delta(p1: Self, p0: Self, q0: Self, q1: Self) -> Self;
    /// As [`H264Math::strong_side`].
    fn strong_side(x3: Self, x2: Self, x1: Self, x0: Self, y0: Self, y1: Self) -> [Self; 3];
    /// `(a + b) >> 1`: the rounding average exceeds it by one exactly where
    /// the sum is odd.
    #[inline(always)]
    fn avg_floor(self, b: Self) -> Self {
        let odd = self.xor(b).and(Self::splat(1));
        self.avg_round(b).sub(odd)
    }
    /// `Clip3(−t, t, self)` with signed lanes.
    #[inline(always)]
    fn clip_signed(self, t: Self) -> Self {
        self.signed_max(Self::splat(0).sub(t)).signed_min(t)
    }
    /// `self + delta` (signed `delta`), clipped to the sample range.
    #[inline(always)]
    fn add_signed(self, delta: Self) -> Self {
        let zero = Self::splat(0);
        let up = delta.signed_max(zero);
        let down = zero.sub(delta).signed_max(zero);
        self.add_sat(up).sub_sat(down)
    }
    /// `self − delta`, clipped; `delta > −128`, so its negation is exact.
    #[inline(always)]
    fn sub_signed(self, delta: Self) -> Self {
        self.add_signed(Self::splat(0).sub(delta))
    }
}

#[allow(clippy::inline_always)]
impl<B: H264ByteLanes> H264Math for B {
    #[inline(always)]
    fn splat(v: u8) -> Self {
        U8Lanes::splat(v)
    }
    #[inline(always)]
    fn abs_diff(self, b: Self) -> Self {
        U8Lanes::abs_diff(self, b)
    }
    #[inline(always)]
    fn less(self, b: Self) -> Self {
        H264ByteLanes::less(self, b)
    }
    #[inline(always)]
    fn and(self, b: Self) -> Self {
        U8Lanes::and(self, b)
    }
    #[inline(always)]
    fn and_not(self, b: Self) -> Self {
        U8Lanes::and_not(self, b)
    }
    #[inline(always)]
    fn select(self, a: Self, b: Self) -> Self {
        U8Lanes::select(self, a, b)
    }
    #[inline(always)]
    fn sub(self, b: Self) -> Self {
        U8Lanes::sub(self, b)
    }
    #[inline(always)]
    fn add_sat(self, b: Self) -> Self {
        U8Lanes::add_sat(self, b)
    }
    #[inline(always)]
    fn sub_sat(self, b: Self) -> Self {
        U8Lanes::sub_sat(self, b)
    }
    #[inline(always)]
    fn min(self, b: Self) -> Self {
        U8Lanes::min(self, b)
    }
    #[inline(always)]
    fn max(self, b: Self) -> Self {
        U8Lanes::max(self, b)
    }
    #[inline(always)]
    fn avg_round(self, b: Self) -> Self {
        U8Lanes::avg_round(self, b)
    }
    #[inline(always)]
    fn avg_floor(self, b: Self) -> Self {
        H264ByteLanes::avg_floor(self, b)
    }
    #[inline(always)]
    fn any(self) -> bool {
        H264ByteLanes::any(self)
    }
    #[inline(always)]
    fn normal_delta(p1: Self, p0: Self, q0: Self, q1: Self) -> Self {
        H264ByteLanes::normal_delta(p1, p0, q0, q1)
    }
    #[inline(always)]
    fn clip_signed(self, t: Self) -> Self {
        H264ByteLanes::clip_signed(self, t)
    }
    #[inline(always)]
    fn add_signed(self, delta: Self) -> Self {
        H264ByteLanes::add_signed(self, delta)
    }
    #[inline(always)]
    fn sub_signed(self, delta: Self) -> Self {
        H264ByteLanes::sub_signed(self, delta)
    }
    #[inline(always)]
    fn strong_side(x3: Self, x2: Self, x1: Self, x0: Self, y0: Self, y1: Self) -> [Self; 3] {
        H264ByteLanes::strong_side(x3, x2, x1, x0, y0, y1)
    }
}

/// The sixteen-line IO of the narrow tiers (sixteen-byte [`U8Lanes`]:
/// `load` and `store` move a whole edge position).
pub(crate) trait H264Bytes: H264ByteLanes {
    /// Bytes `0..8` from `lo`, `8..16` from `hi` (little-endian).
    fn from_halves(lo: u64, hi: u64) -> Self;
    /// Store bytes `0..8` at `lo`, `8..16` at `hi`.
    unsafe fn store_halves(self, lo: *mut u8, hi: *mut u8);
    /// Eight bytes of each of 16 rows, transposed: byte `j` of output `k`
    /// is byte `k` of row `j`.
    unsafe fn load_rows_8(rows: [*const u8; LANES]) -> [Self; 8];
    /// Inverse of [`Self::load_rows_8`].
    unsafe fn store_rows_8(columns: [Self; 8], rows: [*mut u8; LANES]);
}

/// Lane thresholds, materialized only when their filter stage is needed.
trait LumaParams<B: H264Math> {
    fn bs(&self) -> B;
    fn tc0(&self) -> B;
    fn alpha(&self) -> B;
    fn beta(&self) -> B;
    fn alpha_quarter(&self) -> B;
}
#[allow(clippy::inline_always)]
impl<B: H264Bytes> LumaParams<B> for Edge {
    #[inline(always)]
    fn bs(&self) -> B {
        luma_lanes(self.bs.map(i16::from))
    }
    #[inline(always)]
    fn tc0(&self) -> B {
        luma_lanes(self.tc0)
    }
    #[inline(always)]
    fn alpha(&self) -> B {
        B::splat(self.alpha as u8)
    }
    #[inline(always)]
    fn beta(&self) -> B {
        B::splat(self.beta as u8)
    }
    #[inline(always)]
    fn alpha_quarter(&self) -> B {
        B::splat(((self.alpha >> 2) + 2) as u8)
    }
}

/// Multiplier copying a byte into the low 4 bytes of a word.
const REPEAT_4: u64 = 0x0101_0101;

/// Per-lane bS and tC0 of a luma edge: lane `i` takes entry `i / 4`.
#[allow(clippy::inline_always)]
#[inline(always)]
fn luma_lanes<B: H264Bytes>(values: [i16; 4]) -> B {
    const _: () = assert!(LUMA_LINES_PER_ENTRY == 4);
    let v = values.map(|x| u64::from(x as u8) * REPEAT_4);
    B::from_halves(v[0] | (v[1] << 32), v[2] | (v[3] << 32))
}

/// Index of sample `pos` across the edge (p3 = −4 … q3 = 3) of line `line`.
/// Unchecked: [`crate::Dsp`] verified every sample the edge reads.
#[allow(clippy::inline_always)]
#[inline(always)]
fn index(e: &Edge, line: usize, pos: isize) -> usize {
    (e.base + line * e.along).wrapping_add_signed(pos * e.across as isize)
}

/// `(2·x1 + x0 + y1 + 2) >> 2`, the bS == 4 non-strong `x0'` (exact: see
/// the module docs).
#[allow(clippy::inline_always)]
#[inline(always)]
fn chroma_style<B: H264Math>(x1: B, x0: B, y1: B) -> B {
    x0.avg_floor(y1).avg_round(x1)
}

/// Filter one H.264 luma edge (16 lines).
///
/// # Safety
///
/// The ISA of `B` is enabled; every sample p3..q3 of every line lies in
/// `plane` (checked by [`crate::Dsp`]).
#[allow(clippy::inline_always)]
#[inline(always)]
pub(crate) unsafe fn luma<B: H264Bytes>(plane: &mut [u8], e: &Edge) {
    if e.bs.contains(&STRONG_BS) {
        // SAFETY: forwarded. An all-strong edge needs no normal masks.
        unsafe {
            if e.bs == [STRONG_BS; 4] {
                luma_edge::<B, true, false>(plane, e);
            } else {
                luma_edge::<B, true, true>(plane, e);
            }
        }
    } else {
        // SAFETY: forwarded.
        unsafe { luma_edge::<B, false, true>(plane, e) };
    }
}

/// [`luma`] with the filters for bS == 4 (`STRONG`) and bS < 4
/// (`NORMAL`) selected once per edge.
#[allow(clippy::inline_always)]
#[inline(always)]
unsafe fn luma_edge<B: H264Bytes, const STRONG: bool, const NORMAL: bool>(
    plane: &mut [u8],
    e: &Edge,
) {
    // Every access below is to a sample p3..q3 of one of the 16 lines,
    // which the caller guarantees lie inside `plane`.
    let ptr = plane.as_mut_ptr();
    let positions: [B; 8] = if e.along == 1 {
        let mut rows = [B::splat(0); 8];
        // p3 and q3 are only read by the strong filter.
        let used = if STRONG { 0..8 } else { 1..7 };
        for k in used {
            // SAFETY: position k − 4 of the 16 lines (see above).
            rows[k] = unsafe { B::load(ptr.add(index(e, 0, k as isize - 4))) };
        }
        rows
    } else {
        let rows = core::array::from_fn(|line| ptr.wrapping_add(index(e, line, -4)).cast_const());
        // SAFETY: p3..q3 of each line (see above).
        unsafe { B::load_rows_8(rows) }
    };
    let Some(out) = luma_filter::<B, STRONG, NORMAL>(e, positions) else {
        return;
    };
    if e.along == 1 {
        // The normal filter changes p1..q1 only.
        let changed = if STRONG { 0..6 } else { 1..5 };
        for k in changed {
            // SAFETY: position k − 3 of the 16 lines (see above).
            unsafe { out[k].store(ptr.add(index(e, 0, k as isize - 3))) };
        }
    } else {
        let [p2, p1, p0, q0, q1, q2] = out;
        let rows = core::array::from_fn(|line| ptr.wrapping_add(index(e, line, -4)));
        // SAFETY: p3..q3 of each line (see above); p3 and q3 are written
        // back unchanged.
        unsafe { B::store_rows_8([positions[0], p2, p1, p0, q0, q1, q2, positions[7]], rows) }
    }
}

/// The filtered p2..q2 of lines whose samples p3..q3 are `positions`, or
/// `None` when no line is filtered.
#[allow(clippy::inline_always)]
#[inline(always)]
#[allow(clippy::similar_names)]
fn luma_filter<B: H264Math, const STRONG: bool, const NORMAL: bool>(
    e: &impl LumaParams<B>,
    positions: [B; 8],
) -> Option<[B; 6]> {
    let [p3, p2, p1, p0, q0, q1, q2, q3] = positions;
    let bs = if NORMAL { e.bs() } else { B::splat(STRONG_BS) };
    let beta = e.beta();
    let flag = B::splat(0)
        .less(bs)
        .and(p0.abs_diff(q0).less(e.alpha()))
        .and(p1.abs_diff(p0).less(beta))
        .and(q1.abs_diff(q0).less(beta));
    if !flag.any() {
        return None;
    }
    let ap = p2.abs_diff(p0).less(beta);
    let aq = q2.abs_diff(q0).less(beta);
    let four = if !NORMAL {
        flag
    } else if STRONG {
        B::splat(STRONG_BS - 1).less(bs).and(flag)
    } else {
        B::splat(0)
    };
    let normal = flag.and_not(four);

    let (mut new_p2, mut new_p1, mut new_p0) = (p2, p1, p0);
    let (mut new_q0, mut new_q1, mut new_q2) = (q0, q1, q2);
    // Exact inactive-mask skip: strong-only edges have no normal outputs.
    // STRONG=false compiles away the mask test on ordinary inter edges.
    if NORMAL && (!STRONG || normal.any()) {
        [new_p1, new_p0, new_q0, new_q1] =
            normal_luma([p2, p1, p0], [q0, q1, q2], e.tc0(), ap, aq, normal);
    }

    if STRONG && (!NORMAL || four.any()) {
        // bS == 4 (§8.7.2.4).
        let alpha_quarter = e.alpha_quarter();
        let strong = p0.abs_diff(q0).less(alpha_quarter).and(four);
        let (strong_p, strong_q) = (ap.and(strong), aq.and(strong));
        new_p0 = four.select(chroma_style(p1, p0, q1), new_p0);
        new_q0 = four.select(chroma_style(q1, q0, p1), new_q0);
        // No strong output can change without this mask.
        if strong.any() {
            let [sp2, sp1, sp0] = B::strong_side(p3, p2, p1, p0, q0, q1);
            let [sq2, sq1, sq0] = B::strong_side(q3, q2, q1, q0, p0, p1);
            new_p0 = strong_p.select(sp0, new_p0);
            new_q0 = strong_q.select(sq0, new_q0);
            new_p1 = strong_p.select(sp1, new_p1);
            new_q1 = strong_q.select(sq1, new_q1);
            new_p2 = strong_p.select(sp2, p2);
            new_q2 = strong_q.select(sq2, q2);
        }
    }
    Some([new_p2, new_p1, new_p0, new_q0, new_q1, new_q2])
}

/// The normal luma outputs [p1,p0,q0,q1], with per-line active masks.
#[allow(clippy::inline_always)]
#[inline(always)]
fn normal_luma<B: H264Math>(
    [p2, p1, p0]: [B; 3],
    [q0, q1, q2]: [B; 3],
    tc0: B,
    ap: B,
    aq: B,
    normal: B,
) -> [B; 4] {
    // bS < 4 (§8.7.2.3): tC = tC0 + (ap < β) + (aq < β); the masks are −1.
    let tc = tc0.sub(ap).sub(aq);
    let delta = B::normal_delta(p1, p0, q0, q1).clip_signed(tc).and(normal);
    let new_p0 = p0.add_signed(delta);
    let new_q0 = q0.sub_signed(delta);
    let average = p0.avg_round(q0);
    let weak_p1 = p2
        .avg_floor(average)
        .max(p1.sub_sat(tc0))
        .min(p1.add_sat(tc0));
    let weak_q1 = q2
        .avg_floor(average)
        .max(q1.sub_sat(tc0))
        .min(q1.add_sat(tc0));
    let new_p1 = ap.and(normal).select(weak_p1, p1);
    let new_q1 = aq.and(normal).select(weak_q1, q1);
    [new_p1, new_p0, new_q0, new_q1]
}
