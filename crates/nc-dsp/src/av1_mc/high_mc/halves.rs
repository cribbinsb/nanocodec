//! The two-rows-per-vector (`2 * W == LANES`) tier of the high-bit-depth AV1
//! motion-compensation kernels: narrow blocks packed two rows to a vector, with
//! their sinks, row sources and horizontal, vertical and 2-D passes.

use super::super::convolve::{KERNEL_EDGE, unscaled_prep_at, unscaled_put_at};
use super::super::filter::{AV1_FILTER_BEFORE, AV1_FILTER_TAPS};
use super::super::{
    FILTER_BITS, INTER_ROUND1_COMPOUND, av1_compound_bias, inter_post_round, inter_round0,
};
#[cfg(target_arch = "x86_64")]
#[cfg(target_arch = "x86_64")]
use super::try_icl;
use super::{
    IDENTITY_TAPS, h_convolve_halves, load_halves_u16, splat_fx_pairs, store_halves_i16,
    store_halves_u16, store_i16, store_u16, tap_pair_count, tap_pairs,
};
use crate::high_depth::Av1Taps;
use crate::simd::{I16FilterLanes, I16Pairs};
use nc_common::BitDepth;

trait McHalvesSink<V: I16FilterLanes>: Copy {
    fn round_shift(self) -> (i32, u32);
    unsafe fn write_pair_narrow(self, out: V, r: usize);
    #[inline(always)]
    unsafe fn write_pair(self, acc: V::Acc, r: usize) {
        let (round, shift) = self.round_shift();
        // SAFETY: forwarded from caller.
        unsafe { self.write_pair_narrow(V::acc_round_shift_narrow(acc, round, shift), r) };
    }
}

#[derive(Clone, Copy)]
struct PutHalvesSink<V, const W: usize, const SHIFT: u32, const AVG: bool = false> {
    dst_p: *mut u16,
    ds: usize,
    round: i32,
    zero: V,
    max_v: V,
}

impl<V: I16FilterLanes, const W: usize, const SHIFT: u32, const AVG: bool> McHalvesSink<V>
    for PutHalvesSink<V, W, SHIFT, AVG>
{
    #[inline(always)]
    fn round_shift(self) -> (i32, u32) {
        (self.round, SHIFT)
    }

    #[inline(always)]
    unsafe fn write_pair_narrow(self, out: V, r: usize) {
        let clamped = out.max(self.zero).min(self.max_v);
        // SAFETY: caller validated `dst` covers rows `r` and `r + 1` of width `W`.
        unsafe {
            let clamped = if AVG {
                let first = self.dst_p.add(r * self.ds);
                let prior = load_halves_u16::<V>(first, first.add(self.ds));
                // Both predictions are at most 4095 for the averaging caller.
                clamped.add(prior).add(V::splat(1)).sra(1)
            } else {
                clamped
            };
            if self.ds == W {
                store_u16(clamped, self.dst_p.add(r * W));
            } else {
                store_halves_u16(
                    clamped,
                    self.dst_p.add(r * self.ds),
                    self.dst_p.add((r + 1) * self.ds),
                );
            }
        }
    }
}

#[derive(Clone, Copy)]
struct PrepHalvesSink<const W: usize, const SHIFT: u32> {
    dst_p: *mut i16,
    ds: usize,
    round: i32,
}

impl<V: I16FilterLanes, const W: usize, const SHIFT: u32> McHalvesSink<V>
    for PrepHalvesSink<W, SHIFT>
{
    #[inline(always)]
    fn round_shift(self) -> (i32, u32) {
        (self.round, SHIFT)
    }

    #[inline(always)]
    unsafe fn write_pair_narrow(self, out: V, r: usize) {
        // SAFETY: caller validated `dst` covers rows `r` and `r + 1` of width `W`.
        unsafe {
            if self.ds == W {
                store_i16(out, self.dst_p.add(r * W));
            } else {
                store_halves_i16(
                    out,
                    self.dst_p.add(r * self.ds),
                    self.dst_p.add((r + 1) * self.ds),
                );
            }
        }
    }
}

trait PairRowSource<V: I16FilterLanes>: Copy {
    unsafe fn pair(self, ya: usize, yb: usize) -> V;
}

#[derive(Clone, Copy)]
struct DirectPairRow {
    src_p: *const u16,
    ss: usize,
}

impl<V: I16FilterLanes> PairRowSource<V> for DirectPairRow {
    #[inline(always)]
    unsafe fn pair(self, ya: usize, yb: usize) -> V {
        // SAFETY: `ya, yb < h + 7` and `3 + V::LANES / 2 <= W + 7`.
        unsafe {
            load_halves_u16::<V>(
                self.src_p.add(ya * self.ss + AV1_FILTER_BEFORE),
                self.src_p.add(yb * self.ss + AV1_FILTER_BEFORE),
            )
        }
    }
}

#[derive(Clone, Copy)]
struct HorizPairRow<V, const HP: usize, const R0: u32> {
    src_p: *const u16,
    ss: usize,
    fx: [(i16, i16); HP],
    fx_vec: [V; HP],
}

impl<V: I16FilterLanes + I16Pairs, const HP: usize, const R0: u32> PairRowSource<V>
    for HorizPairRow<V, HP, R0>
{
    #[inline(always)]
    unsafe fn pair(self, ya: usize, yb: usize) -> V {
        // SAFETY: `ya, yb < h + 7` and `V::LANES / 2 + 7 == W + 7`.
        unsafe {
            h_convolve_halves::<V, HP>(
                self.src_p.add(ya * self.ss),
                self.src_p.add(yb * self.ss),
                self.fx,
                self.fx_vec,
                1 << (R0 - 1),
                R0,
            )
        }
    }
}

#[inline(always)]
unsafe fn h_pass_halves<V: I16FilterLanes + I16Pairs, S: McHalvesSink<V>, const PAIRS: usize>(
    src_p: *const u16,
    ss: usize,
    fx: &[i16; AV1_FILTER_TAPS],
    h: usize,
    sink: S,
) {
    let pairs = tap_pairs::<PAIRS>(fx);
    let fx_vec = splat_fx_pairs::<V, PAIRS>(pairs);
    let (round, shift) = sink.round_shift();
    for r in (0..h).step_by(2) {
        // SAFETY: `r + 4 <= h + 2 < h + 7`, inside the validated window.
        unsafe {
            let row_a = src_p.add((r + AV1_FILTER_BEFORE) * ss);
            let row_b = row_a.add(ss);
            let out = h_convolve_halves::<V, PAIRS>(row_a, row_b, pairs, fx_vec, round, shift);
            sink.write_pair_narrow(out, r);
        }
    }
}

#[inline(always)]
unsafe fn v_halves_1<V: I16FilterLanes, R: PairRowSource<V>, S: McHalvesSink<V>>(
    rows: R,
    sink: S,
    fy: [(i16, i16); 1],
    h: usize,
) {
    let (f0, f1) = fy[0];
    // SAFETY: reads rows `3..=h + 3` inside `0..h + 7`.
    unsafe {
        let mut prev = rows.pair(3, 3);
        for r in (0..h).step_by(2) {
            let new = rows.pair(r + 4, r + 5);
            let u0 = prev.combine_hi_lo(new);
            sink.write_pair(V::acc_mul_add2(V::acc_zero(), u0, f0, new, f1), r);
            prev = new;
        }
    }
}

#[inline(always)]
unsafe fn v_halves_2<V: I16FilterLanes, R: PairRowSource<V>, S: McHalvesSink<V>>(
    rows: R,
    sink: S,
    fy: [(i16, i16); 2],
    h: usize,
) {
    let ((f0, f1), (f2, f3)) = (fy[0], fy[1]);
    // SAFETY: reads rows `2..=h + 4` inside `0..h + 7`.
    unsafe {
        let (mut u0, mut prev) = (rows.pair(2, 3), rows.pair(4, 4));
        for r in (0..h).step_by(2) {
            let new = rows.pair(r + 5, r + 6);
            let u1 = prev.combine_hi_lo(new);
            let v0 = u0.combine_hi_lo(u1);
            let acc = V::acc_mul_add2(V::acc_zero(), u0, f0, v0, f1);
            let acc = V::acc_mul_add2(acc, u1, f2, new, f3);
            sink.write_pair(acc, r);
            (u0, prev) = (u1, new);
        }
    }
}

#[inline(always)]
unsafe fn v_halves_3<V: I16FilterLanes, R: PairRowSource<V>, S: McHalvesSink<V>>(
    rows: R,
    sink: S,
    fy: [(i16, i16); 3],
    h: usize,
) {
    let ((f0, f1), (f2, f3), (f4, f5)) = (fy[0], fy[1], fy[2]);
    // SAFETY: reads rows `1..=h + 5` inside `0..h + 7`.
    unsafe {
        let (mut u0, mut u1, mut prev) = (rows.pair(1, 2), rows.pair(3, 4), rows.pair(5, 5));
        let mut v0 = u0.combine_hi_lo(u1);
        for r in (0..h).step_by(2) {
            let new = rows.pair(r + 6, r + 7);
            let u2 = prev.combine_hi_lo(new);
            let v1 = u1.combine_hi_lo(u2);
            let acc = V::acc_mul_add2(V::acc_zero(), u0, f0, v0, f1);
            let acc = V::acc_mul_add2(acc, u1, f2, v1, f3);
            let acc = V::acc_mul_add2(acc, u2, f4, new, f5);
            sink.write_pair(acc, r);
            (u0, v0, u1, prev) = (u1, v1, u2, new);
        }
    }
}

#[inline(always)]
unsafe fn v_halves_4<V: I16FilterLanes, R: PairRowSource<V>, S: McHalvesSink<V>>(
    rows: R,
    sink: S,
    fy: [(i16, i16); 4],
    h: usize,
) {
    let ((f0, f1), (f2, f3), (f4, f5), (f6, f7)) = (fy[0], fy[1], fy[2], fy[3]);
    // SAFETY: reads rows `0..=h + 6` inside `0..h + 7`.
    unsafe {
        let (mut u0, mut u1, mut u2) = (rows.pair(0, 1), rows.pair(2, 3), rows.pair(4, 5));
        let (mut v0, mut v1) = (u0.combine_hi_lo(u1), u1.combine_hi_lo(u2));
        let mut prev = rows.pair(6, 6);
        for r in (0..h).step_by(2) {
            let new = rows.pair(r + 7, r + 8);
            let u3 = prev.combine_hi_lo(new);
            let v2 = u2.combine_hi_lo(u3);
            let acc = V::acc_mul_add2(V::acc_zero(), u0, f0, v0, f1);
            let acc = V::acc_mul_add2(acc, u1, f2, v1, f3);
            let acc = V::acc_mul_add2(acc, u2, f4, v2, f5);
            let acc = V::acc_mul_add2(acc, u3, f6, new, f7);
            sink.write_pair(acc, r);
            (u0, v0, u1, v1, u2, prev) = (u1, v1, u2, v2, u3, new);
        }
    }
}

#[inline(always)]
unsafe fn v_pass_halves<V: I16FilterLanes, R: PairRowSource<V>, S: McHalvesSink<V>>(
    rows: R,
    sink: S,
    fy: &[i16; AV1_FILTER_TAPS],
    h: usize,
) {
    // SAFETY: caller validated window and even height `h`.
    unsafe {
        match tap_pair_count(fy) {
            1 => v_halves_1(rows, sink, tap_pairs::<1>(fy), h),
            2 => v_halves_2(rows, sink, tap_pairs::<2>(fy), h),
            3 => v_halves_3(rows, sink, tap_pairs::<3>(fy), h),
            _ => v_halves_4(rows, sink, tap_pairs::<4>(fy), h),
        }
    }
}

/// One filtered axis, with two output rows in each vector. The caller
/// supplies single-axis rounding and selects rounded pixel averaging.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub(crate) unsafe fn mono_put_halves<
    V: I16FilterLanes + I16Pairs,
    const W: usize,
    const AVG: bool,
>(
    (src_p, ss): (*const u16, usize),
    (dst_p, ds): (*mut u16, usize),
    h: usize,
    (taps, horizontal): (&[i16; AV1_FILTER_TAPS], bool),
    depth: BitDepth,
    round: i32,
) {
    debug_assert_eq!(2 * W, V::LANES);
    let sink = PutHalvesSink::<V, W, FILTER_BITS, AVG> {
        dst_p,
        ds,
        round,
        zero: V::splat(0),
        max_v: V::splat(depth.max() as i16),
    };
    // SAFETY: the caller enables V's ISA and validates the padded source,
    // both destination halves, the sample depth and the even height.
    unsafe {
        if horizontal {
            match tap_pair_count(taps) {
                1 => h_pass_halves::<V, _, 1>(src_p, ss, taps, h, sink),
                2 => h_pass_halves::<V, _, 2>(src_p, ss, taps, h, sink),
                3 => h_pass_halves::<V, _, 3>(src_p, ss, taps, h, sink),
                _ => h_pass_halves::<V, _, 4>(src_p, ss, taps, h, sink),
            }
        } else {
            v_pass_halves::<V, _, _>(DirectPairRow { src_p, ss }, sink, taps, h);
        }
    }
}

#[inline(always)]
unsafe fn hv_pass_halves<V: I16FilterLanes + I16Pairs, S: McHalvesSink<V>, const R0: u32>(
    src_p: *const u16,
    ss: usize,
    (fx, fy): Av1Taps<'_>,
    h: usize,
    sink: S,
) {
    // SAFETY: caller validated window and even height `h`.
    unsafe {
        match tap_pair_count(fx) {
            1 => {
                let pairs = tap_pairs::<1>(fx);
                v_pass_halves::<V, _, _>(
                    HorizPairRow::<V, 1, R0> {
                        src_p,
                        ss,
                        fx: pairs,
                        fx_vec: splat_fx_pairs::<V, 1>(pairs),
                    },
                    sink,
                    fy,
                    h,
                );
            }
            2 => {
                let pairs = tap_pairs::<2>(fx);
                v_pass_halves::<V, _, _>(
                    HorizPairRow::<V, 2, R0> {
                        src_p,
                        ss,
                        fx: pairs,
                        fx_vec: splat_fx_pairs::<V, 2>(pairs),
                    },
                    sink,
                    fy,
                    h,
                );
            }
            3 => {
                let pairs = tap_pairs::<3>(fx);
                v_pass_halves::<V, _, _>(
                    HorizPairRow::<V, 3, R0> {
                        src_p,
                        ss,
                        fx: pairs,
                        fx_vec: splat_fx_pairs::<V, 3>(pairs),
                    },
                    sink,
                    fy,
                    h,
                );
            }
            _ => {
                let pairs = tap_pairs::<4>(fx);
                v_pass_halves::<V, _, _>(
                    HorizPairRow::<V, 4, R0> {
                        src_p,
                        ss,
                        fx: pairs,
                        fx_vec: splat_fx_pairs::<V, 4>(pairs),
                    },
                    sink,
                    fy,
                    h,
                );
            }
        }
    }
}

/// Unscaled `put` over `V: I16FilterLanes + I16Pairs` packing two rows per vector (`2 * W == V::LANES`).
#[inline(always)]
pub(crate) unsafe fn unscaled_put_halves<
    V: I16FilterLanes + I16Pairs,
    const W: usize,
    const ICL: bool,
>(
    (src, ss): (&[u16], usize),
    (dst, ds): (&mut [u16], usize),
    h: usize,
    (fx, fy): Av1Taps<'_>,
    depth: BitDepth,
) {
    assert!(
        h > 0
            && h <= KERNEL_EDGE
            && crate::bounds::holds_rect(
                src.len(),
                ss,
                W + AV1_FILTER_TAPS - 1,
                h + AV1_FILTER_TAPS - 1
            )
            && crate::bounds::holds_rect(dst.len(), ds, W, h),
        "AV1 u16 put window or destination too small"
    );
    debug_assert_eq!(2 * W, V::LANES);
    if !h.is_multiple_of(2) {
        unscaled_put_at::<u16, W>((src, ss), (dst, ds), h, (fx, fy), depth);
        return;
    }
    let (src_p, dst_p) = (src.as_ptr(), dst.as_mut_ptr());
    let (hx_id, vy_id) = (*fx == IDENTITY_TAPS, *fy == IDENTITY_TAPS);
    if hx_id && vy_id {
        for r in (0..h).step_by(2) {
            // SAFETY: validated window and destination cover rows `r` and `r + 1` of width `W`.
            unsafe {
                let row_a = src_p.add((r + AV1_FILTER_BEFORE) * ss + AV1_FILTER_BEFORE);
                let v = load_halves_u16::<V>(row_a, row_a.add(ss));
                if ds == W {
                    store_u16(v, dst_p.add(r * W));
                } else {
                    store_halves_u16(v, dst_p.add(r * ds), dst_p.add((r + 1) * ds));
                }
            }
        }
        return;
    }

    #[cfg(target_arch = "x86_64")]
    if ICL
        // SAFETY: the entry validated the padded source and output.
        && unsafe {
            try_icl::<W, true>(
                (src_p, ss), (dst_p.cast(), ds), h, (fx, fy), (hx_id, vy_id), depth,
            )
        }
    {
        return;
    }
    let (zero, max_v) = (V::splat(0), V::splat(depth.max() as i16));
    let r0 = inter_round0(depth);
    if vy_id {
        let pairs = tap_pair_count(fx);
        let sink = PutHalvesSink::<V, W, FILTER_BITS> {
            dst_p,
            ds,
            round: (1 << (FILTER_BITS - 1)) + (1 << (r0 - 1)),
            zero,
            max_v,
        };
        // SAFETY: window and even height `h` validated above.
        unsafe {
            match pairs {
                1 => h_pass_halves::<V, _, 1>(src_p, ss, fx, h, sink),
                2 => h_pass_halves::<V, _, 2>(src_p, ss, fx, h, sink),
                3 => h_pass_halves::<V, _, 3>(src_p, ss, fx, h, sink),
                _ => h_pass_halves::<V, _, 4>(src_p, ss, fx, h, sink),
            }
        }
        return;
    }
    if hx_id {
        let sink = PutHalvesSink::<V, W, FILTER_BITS> {
            dst_p,
            ds,
            round: 1 << (FILTER_BITS - 1),
            zero,
            max_v,
        };
        // SAFETY: window and even height `h` validated above.
        unsafe { v_pass_halves::<V, _, _>(DirectPairRow { src_p, ss }, sink, fy, h) };
        return;
    }

    // SAFETY: window and even height `h` validated above.
    unsafe {
        if depth.bits() == 12 {
            let sink = PutHalvesSink::<V, W, 9> {
                dst_p,
                ds,
                round: 1 << 8,
                zero,
                max_v,
            };
            hv_pass_halves::<V, _, 5>(src_p, ss, (fx, fy), h, sink);
        } else {
            let sink = PutHalvesSink::<V, W, 11> {
                dst_p,
                ds,
                round: 1 << 10,
                zero,
                max_v,
            };
            hv_pass_halves::<V, _, 3>(src_p, ss, (fx, fy), h, sink);
        }
    }
}

#[inline(always)]
unsafe fn h_dispatch_halves<V: I16FilterLanes + I16Pairs, S: McHalvesSink<V>>(
    src_p: *const u16,
    ss: usize,
    fx: &[i16; AV1_FILTER_TAPS],
    h: usize,
    sink: S,
) {
    // SAFETY: forwarded from caller.
    unsafe {
        match tap_pair_count(fx) {
            1 => h_pass_halves::<V, _, 1>(src_p, ss, fx, h, sink),
            2 => h_pass_halves::<V, _, 2>(src_p, ss, fx, h, sink),
            3 => h_pass_halves::<V, _, 3>(src_p, ss, fx, h, sink),
            _ => h_pass_halves::<V, _, 4>(src_p, ss, fx, h, sink),
        }
    }
}

/// Unscaled `prep` over `V: I16FilterLanes + I16Pairs` packing two rows per vector (`2 * W == V::LANES`).
#[inline(always)]
pub(crate) unsafe fn unscaled_prep_halves<
    V: I16FilterLanes + I16Pairs,
    const W: usize,
    const ICL: bool,
>(
    (src, ss): (&[u16], usize),
    (dst, ds): (&mut [i16], usize),
    h: usize,
    (fx, fy): Av1Taps<'_>,
    depth: BitDepth,
) {
    assert!(
        h > 0
            && h <= KERNEL_EDGE
            && crate::bounds::holds_rect(
                src.len(),
                ss,
                W + AV1_FILTER_TAPS - 1,
                h + AV1_FILTER_TAPS - 1
            )
            && crate::bounds::holds_rect(dst.len(), ds, W, h),
        "AV1 u16 prep window or destination too small"
    );
    debug_assert_eq!(2 * W, V::LANES);
    if !h.is_multiple_of(2) {
        unscaled_prep_at::<u16, W>((src, ss), (dst, ds), h, (fx, fy), depth);
        return;
    }
    let (src_p, dst_p) = (src.as_ptr(), dst.as_mut_ptr());
    let bias = av1_compound_bias(depth);
    let post = inter_post_round(depth);
    let (hx_id, vy_id) = (*fx == IDENTITY_TAPS, *fy == IDENTITY_TAPS);
    if hx_id && vy_id {
        let (scale_v, bias_v) = (V::splat(1 << post), V::splat(bias as i16));
        for r in (0..h).step_by(2) {
            // SAFETY: validated window and destination cover rows `r` and `r + 1` of width `W`.
            unsafe {
                let row_a = src_p.add((r + AV1_FILTER_BEFORE) * ss + AV1_FILTER_BEFORE);
                let v = load_halves_u16::<V>(row_a, row_a.add(ss))
                    .mul(scale_v)
                    .sub(bias_v);
                if ds == W {
                    store_i16(v, dst_p.add(r * W));
                } else {
                    store_halves_i16(v, dst_p.add(r * ds), dst_p.add((r + 1) * ds));
                }
            }
        }
        return;
    }

    #[cfg(target_arch = "x86_64")]
    if ICL
        // SAFETY: the entry validated the padded source and output.
        && unsafe {
            try_icl::<W, false>(
                (src_p, ss), (dst_p.cast(), ds), h, (fx, fy), (hx_id, vy_id), depth,
            )
        }
    {
        return;
    }
    let r0 = inter_round0(depth);
    let round = (1 << (r0 - 1)) - (bias << r0);
    if vy_id {
        // SAFETY: window and even height `h` validated above.
        unsafe {
            if depth.bits() == 12 {
                let s = PrepHalvesSink::<W, 5> { dst_p, ds, round };
                h_dispatch_halves::<V, _>(src_p, ss, fx, h, s);
            } else {
                let s = PrepHalvesSink::<W, 3> { dst_p, ds, round };
                h_dispatch_halves::<V, _>(src_p, ss, fx, h, s);
            }
        }
        return;
    }
    if hx_id {
        // SAFETY: window and even height `h` validated above.
        unsafe {
            if depth.bits() == 12 {
                let s = PrepHalvesSink::<W, 5> { dst_p, ds, round };
                v_pass_halves::<V, _, _>(DirectPairRow { src_p, ss }, s, fy, h);
            } else {
                let s = PrepHalvesSink::<W, 3> { dst_p, ds, round };
                v_pass_halves::<V, _, _>(DirectPairRow { src_p, ss }, s, fy, h);
            }
        }
        return;
    }

    let sink_2d = PrepHalvesSink::<W, INTER_ROUND1_COMPOUND> {
        dst_p,
        ds,
        round: (1 << (INTER_ROUND1_COMPOUND - 1)) - (bias << INTER_ROUND1_COMPOUND),
    };
    // SAFETY: window and even height `h` validated above.
    unsafe {
        if depth.bits() == 12 {
            hv_pass_halves::<V, _, 5>(src_p, ss, (fx, fy), h, sink_2d);
        } else {
            hv_pass_halves::<V, _, 3>(src_p, ss, (fx, fy), h, sink_2d);
        }
    }
}
