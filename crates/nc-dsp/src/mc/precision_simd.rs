//! Multi-tier `u8` and `u16` SIMD kernels for [`crate::Dsp::predict_high_precision`]
//! (H.266 §8.5.6.3.2, HEVC §8.5.3.3.3.1).
//!
//! At every bit depth `8..=12`, `shift1 = min(4, depth - 8)` scales horizontal
//! sums `(Σ cx[k] * s[x + k]) >> shift1` into `-6143..=22522`, which fits
//! signed `i16` lanes without saturation. In 2-D interpolation, vertical sums
//! `(Σ cy[k] * h[y + k]) >> 6` lie in `-12000..=33247`; subtracting `8192 << 6`
//! before narrowing keeps `-20192..=25055` strictly inside `i16`, and a
//! wrapping `+ 8192` reproduces `(sum >> 6) as i16` bit-for-bit.
//!
//! Blocks of width `>= 8` decompose into `W`/`M`/`V`-lane vertical strips that
//! slide the active 4, 6, or 8 horizontal rows in SIMD registers with pre-splatted
//! tap-pair vectors and zero stack scratch; `4`- and `8`-wide blocks pack 2 or 4
//! rows per vector (`VVdeC` `InterpolationFilterX86` strip/register layout,
//! BSD-3-Clause-Clear; see `THIRD_PARTY.md`).

#![allow(unsafe_code, clippy::inline_always)]

use super::precision::HalfLumaTaps;
use super::scalar::{SECOND_PASS_SHIFT, interpolation_shifts};
use crate::simd::{I16FilterLanes, I16Lanes, I16Pairs, SimdSample};
use nc_common::{BitDepth, PlaneView};
use passes::{
    horiz_ptr_pair_round, vert_ptr_vec, vert_regs_4_pre, vert_regs_6_pre, vert_regs_8_pre,
};
use two_pass::{horiz_row, horiz_w2x4, two_pass_lanes_of};

use super::{
    HevcChromaTaps, HevcLumaTaps, SeparableTaps, VvcAffineLumaTaps, VvcChromaTaps, VvcLumaTaps,
};
mod passes;
mod two_pass;
pub(super) use passes::{horiz_pair_vec_round, horiz_vec_round, vert_i16_vec, vert_u16_vec_round};
pub(super) use two_pass::two_pass_lanes;

const BIAS: i16 = 8192;
const BIAS_PRE_SHIFT: i32 = -(8192 << SECOND_PASS_SHIFT);
pub(super) type OutScale = (i32, u32, i16);
const PRECISION_SCALE: OutScale = (BIAS_PRE_SHIFT, SECOND_PASS_SHIFT, BIAS);
pub(super) const PREP_SCALE: OutScale = (BIAS_PRE_SHIFT, SECOND_PASS_SHIFT, 0);

#[inline(always)]
fn finish_acc<L: I16Lanes>(acc: L::Acc, (round, shift, bias): OutScale) -> L {
    let v = L::acc_round_shift_narrow(acc, round, shift);
    if bias == 0 { v } else { v.add(L::splat(bias)) }
}

#[inline(always)]
fn splat_horiz_pairs<const N: usize, L: I16Pairs>(cx: &[i16; N]) -> [L; 4] {
    if N == 4 {
        let (t01, t23) = (L::splat_pair(cx[0], cx[1]), L::splat_pair(cx[2], cx[3]));
        [t01, t23, t01, t23]
    } else if cx[0] == 0 && cx[7] == 0 {
        let t12 = L::splat_pair(cx[1], cx[2]);
        let t34 = L::splat_pair(cx[3], cx[4]);
        let t56 = L::splat_pair(cx[5], cx[6]);
        [t12, t34, t56, t56]
    } else {
        [
            L::splat_pair(cx[0], cx[1]),
            L::splat_pair(cx[2], cx[3]),
            L::splat_pair(cx[4], cx[5]),
            L::splat_pair(cx[6], cx[7]),
        ]
    }
}

#[inline(always)]
fn splat_vert_pairs<const N: usize, L: I16FilterLanes>(cy: &[i16; N]) -> [[L; 2]; 4] {
    if N == 4 {
        let (t01, t23) = (
            L::splat_alf_pair(cy[0], cy[1]),
            L::splat_alf_pair(cy[2], cy[3]),
        );
        [t01, t23, t01, t23]
    } else if cy[0] == 0 && cy[7] == 0 {
        let t12 = L::splat_alf_pair(cy[1], cy[2]);
        let t34 = L::splat_alf_pair(cy[3], cy[4]);
        let t56 = L::splat_alf_pair(cy[5], cy[6]);
        [t12, t34, t56, t56]
    } else {
        [
            L::splat_alf_pair(cy[0], cy[1]),
            L::splat_alf_pair(cy[2], cy[3]),
            L::splat_alf_pair(cy[4], cy[5]),
            L::splat_alf_pair(cy[6], cy[7]),
        ]
    }
}

#[inline(always)]
unsafe fn horiz_ptr_acc<const N: usize, S: SimdSample, L: I16Lanes>(
    p: *const S,
    six_x: bool,
    cx: &[i16; N],
    round: i32,
    shift: u32,
) -> L {
    if L::FAST_HORIZ_EXT && (N == 4 || N == 8) {
        // SAFETY: caller validated `p` covers `L::LANES + N - 1` readable samples,
        // so `p[0..L::LANES]` and `p[N - 1..L::LANES + N - 1]` are both in bounds.
        let (s0, s_last) = unsafe { (S::load_lanes::<L>(p), S::load_lanes::<L>(p.add(N - 1))) };
        let acc = L::horiz_taps_acc::<N>(s0, s_last, six_x, cx);
        return L::acc_round_shift_narrow(acc, round, shift);
    }
    let mut acc = L::acc_zero();
    // SAFETY: caller validated `p` covers `L::LANES + N - 1` readable samples.
    unsafe {
        if N == 4 {
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(p),
                cx[0],
                S::load_lanes::<L>(p.add(1)),
                cx[1],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(p.add(2)),
                cx[2],
                S::load_lanes::<L>(p.add(3)),
                cx[3],
            );
        } else if six_x {
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(p.add(1)),
                cx[1],
                S::load_lanes::<L>(p.add(2)),
                cx[2],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(p.add(3)),
                cx[3],
                S::load_lanes::<L>(p.add(4)),
                cx[4],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(p.add(5)),
                cx[5],
                S::load_lanes::<L>(p.add(6)),
                cx[6],
            );
        } else {
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(p),
                cx[0],
                S::load_lanes::<L>(p.add(1)),
                cx[1],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(p.add(2)),
                cx[2],
                S::load_lanes::<L>(p.add(3)),
                cx[3],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(p.add(4)),
                cx[4],
                S::load_lanes::<L>(p.add(5)),
                cx[5],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(p.add(6)),
                cx[6],
                S::load_lanes::<L>(p.add(7)),
                cx[7],
            );
        }
    }
    L::acc_round_shift_narrow(acc, round, shift)
}

#[inline(always)]
unsafe fn vert_strip_1vec<const N: usize, S: SimdSample, L: I16FilterLanes>(
    (w, h, x_off): (usize, usize, usize),
    source: &PlaneView<'_, S>,
    before: usize,
    cy: &[i16; N],
    ty: &[[L; 2]; 4],
    scale: OutScale,
    out: &mut [i16],
) {
    if h == 0 {
        return;
    }
    let six_y = N == 8 && cy[0] == 0 && cy[7] == 0;
    let y_off = usize::from(six_y);
    let active = if N == 4 {
        4
    } else if six_y {
        6
    } else {
        8
    };
    let stride = source.stride();
    let req_src = (y_off + h + active - 2) * stride + before + x_off + L::LANES;
    let src_data = &source.data()[..req_src];
    let dst_data = &mut out[..w * h];
    // SAFETY: `src_data` and `dst_data` validated once above.
    unsafe {
        let mut src_p = src_data.as_ptr().add(y_off * stride + before + x_off);
        let mut dst_p = dst_data.as_mut_ptr().add(x_off).cast::<u16>();
        if N == 4 {
            let mut r0 = S::load_lanes::<L>(src_p);
            src_p = src_p.add(stride);
            let mut r1 = S::load_lanes::<L>(src_p);
            src_p = src_p.add(stride);
            let mut r2 = S::load_lanes::<L>(src_p);
            for _ in 0..h {
                src_p = src_p.add(stride);
                let r3 = S::load_lanes::<L>(src_p);
                vert_regs_4_pre([r0, r1, r2, r3], ty, scale).store_u16_at(dst_p);
                dst_p = dst_p.add(w);
                (r0, r1, r2) = (r1, r2, r3);
            }
        } else if six_y {
            let mut r1 = S::load_lanes::<L>(src_p);
            src_p = src_p.add(stride);
            let mut r2 = S::load_lanes::<L>(src_p);
            src_p = src_p.add(stride);
            let mut r3 = S::load_lanes::<L>(src_p);
            src_p = src_p.add(stride);
            let mut r4 = S::load_lanes::<L>(src_p);
            src_p = src_p.add(stride);
            let mut r5 = S::load_lanes::<L>(src_p);
            for _ in 0..h {
                src_p = src_p.add(stride);
                let r6 = S::load_lanes::<L>(src_p);
                vert_regs_6_pre([r1, r2, r3, r4, r5, r6], ty, scale).store_u16_at(dst_p);
                dst_p = dst_p.add(w);
                (r1, r2, r3, r4, r5) = (r2, r3, r4, r5, r6);
            }
        } else {
            let mut r0 = S::load_lanes::<L>(src_p);
            src_p = src_p.add(stride);
            let mut r1 = S::load_lanes::<L>(src_p);
            src_p = src_p.add(stride);
            let mut r2 = S::load_lanes::<L>(src_p);
            src_p = src_p.add(stride);
            let mut r3 = S::load_lanes::<L>(src_p);
            src_p = src_p.add(stride);
            let mut r4 = S::load_lanes::<L>(src_p);
            src_p = src_p.add(stride);
            let mut r5 = S::load_lanes::<L>(src_p);
            src_p = src_p.add(stride);
            let mut r6 = S::load_lanes::<L>(src_p);
            for _ in 0..h {
                src_p = src_p.add(stride);
                let r7 = S::load_lanes::<L>(src_p);
                vert_regs_8_pre([r0, r1, r2, r3, r4, r5, r6, r7], ty, scale).store_u16_at(dst_p);
                dst_p = dst_p.add(w);
                (r0, r1, r2, r3, r4, r5, r6) = (r1, r2, r3, r4, r5, r6, r7);
            }
        }
    }
}

#[inline(always)]
fn vert_only_lanes_of<
    const N: usize,
    S: SimdSample,
    W: I16FilterLanes,
    M: I16FilterLanes,
    V: I16FilterLanes,
    H: I16Lanes,
>(
    (w, h): (usize, usize),
    source: &PlaneView<'_, S>,
    before: usize,
    cy: &[i16; N],
    scale: OutScale,
    out: &mut [i16],
) {
    if h == 0 || w == 0 {
        return;
    }
    if w >= V::LANES {
        let mut sx = 0;
        // SAFETY: `vert_strip_1vec` checks `source` and `out` bounds before raw loads/stores.
        unsafe {
            if w >= W::LANES {
                let ty_w = splat_vert_pairs::<N, W>(cy);
                while sx + W::LANES <= w {
                    vert_strip_1vec::<N, S, W>((w, h, sx), source, before, cy, &ty_w, scale, out);
                    sx += W::LANES;
                }
            }
            if M::LANES < W::LANES && sx + M::LANES <= w {
                let ty_m = splat_vert_pairs::<N, M>(cy);
                vert_strip_1vec::<N, S, M>((w, h, sx), source, before, cy, &ty_m, scale, out);
                sx += M::LANES;
            }
            if sx < w {
                let ty_v = splat_vert_pairs::<N, V>(cy);
                if sx + V::LANES <= w {
                    vert_strip_1vec::<N, S, V>((w, h, sx), source, before, cy, &ty_v, scale, out);
                    sx += V::LANES;
                }
                if sx < w {
                    vert_strip_1vec::<N, S, V>(
                        (w, h, w - V::LANES),
                        source,
                        before,
                        cy,
                        &ty_v,
                        scale,
                        out,
                    );
                }
            }
        }
        return;
    }
    let six_y = N == 8 && cy[0] == 0 && cy[7] == 0;
    let y_off = usize::from(six_y);
    let stride = source.stride();
    let active = if N == 4 {
        4
    } else if six_y {
        6
    } else {
        8
    };
    let req_src = (y_off + h + active - 2) * stride + before + w;
    let src_data = &source.data()[..req_src];
    if w == 4 {
        // SAFETY: `src_data` validated across `(y_off + h + active - 1)` rows of `before + 4`.
        unsafe {
            let mut src_p = src_data.as_ptr().add(y_off * stride + before);
            for dst in out.as_chunks_mut::<4>().0.iter_mut().take(h) {
                vert_ptr_vec::<N, S, H>(src_p, stride, six_y, cy, scale).store(dst);
                src_p = src_p.add(stride);
            }
        }
        return;
    }
    for (y, dst) in out.chunks_exact_mut(w).take(h).enumerate() {
        for (x, out_x) in dst.iter_mut().enumerate() {
            let mut sum = 0i32;
            for k in 0..active {
                sum += i32::from(cy[y_off + k])
                    * src_data[(y_off + y + k) * stride + before + x].to_i32();
            }
            *out_x = (((sum + scale.0) >> scale.1) as i16).wrapping_add(scale.2);
        }
    }
}

#[inline(always)]
pub(super) fn vert_only_lanes<
    const N: usize,
    W: I16FilterLanes,
    M: I16FilterLanes,
    V: I16FilterLanes,
    H: I16Lanes,
>(
    size: (usize, usize),
    source: &PlaneView<'_, u16>,
    before: usize,
    cy: &[i16; N],
    scale: OutScale,
    out: &mut [i16],
) {
    vert_only_lanes_of::<N, u16, W, M, V, H>(size, source, before, cy, scale, out);
}

#[inline(always)]
fn copy_scaled<S: SimdSample, W: I16Lanes, M: I16Lanes, V: I16Lanes, H: I16Lanes>(
    (w, h): (usize, usize),
    source: &PlaneView<'_, S>,
    before: usize,
    shift3: u32,
    out: &mut [i16],
) {
    if w == 0 || h == 0 {
        return;
    }
    let stride = source.stride();
    let src_data = &source.data()[..(before + h - 1) * stride + before + w];
    let scale = 1i16 << shift3;
    let (sw, sm, sv, sh) = (
        W::splat(scale),
        M::splat(scale),
        V::splat(scale),
        H::splat(scale),
    );
    for (y, dst) in out.chunks_exact_mut(w).take(h).enumerate() {
        let src = &src_data[(y + before) * stride + before..][..w];
        let mut x = 0;
        while x + W::LANES <= w {
            S::load_slice::<W>(&src[x..]).mul(sw).store(&mut dst[x..]);
            x += W::LANES;
        }
        if M::LANES < W::LANES && x + M::LANES <= w {
            S::load_slice::<M>(&src[x..]).mul(sm).store(&mut dst[x..]);
            x += M::LANES;
        }
        if V::LANES < M::LANES && x + V::LANES <= w {
            S::load_slice::<V>(&src[x..]).mul(sv).store(&mut dst[x..]);
            x += V::LANES;
        }
        if x + H::LANES <= w {
            S::load_slice::<H>(&src[x..]).mul(sh).store(&mut dst[x..]);
            x += H::LANES;
        }
        if x < w && w >= H::LANES {
            let tail = w - H::LANES;
            S::load_slice::<H>(&src[tail..])
                .mul(sh)
                .store(&mut dst[tail..]);
            continue;
        }
        while x < w {
            dst[x] = (src[x].to_i32() << shift3) as i16;
            x += 1;
        }
    }
}

#[inline(always)]
fn horiz_only_lanes<
    const N: usize,
    S: SimdSample,
    W: I16Pairs,
    M: I16Pairs,
    V: I16Pairs,
    H: I16Lanes,
>(
    (w, h): (usize, usize),
    source: &PlaneView<'_, S>,
    before: usize,
    cx: &[i16; N],
    shift1: u32,
    out: &mut [i16],
) {
    if w == 0 || h == 0 {
        return;
    }
    if w == 2 && N == 4 && V::LANES == 8 && h >= 4 {
        let cx4: &[i16; 4] = cx.as_slice().try_into().unwrap();
        let mut y = 0;
        while y + 4 <= h {
            horiz_w2x4::<S, V>(
                [
                    source.row(y + before),
                    source.row(y + before + 1),
                    source.row(y + before + 2),
                    source.row(y + before + 3),
                ],
                cx4,
                shift1,
            )
            .store(&mut out[y * 2..]);
            y += 4;
        }
        for (dy, dst) in out[y * 2..].as_chunks_mut::<2>().0.iter_mut().enumerate() {
            horiz_row::<N, S, W, M, V, H>(source.row(y + dy + before), cx, shift1, dst);
        }
        return;
    }
    let six_x = N == 8 && cx[0] == 0 && cx[7] == 0;
    let stride = source.stride();
    let req_src = (before + h - 1) * stride + w + N - 1;
    let src_data = &source.data()[..req_src];
    let (tx_w, tx_m, tx_v) = (
        splat_horiz_pairs::<N, W>(cx),
        splat_horiz_pairs::<N, M>(cx),
        splat_horiz_pairs::<N, V>(cx),
    );
    // SAFETY: `src_data` validated across `(before + h)` rows of `w + N - 1` samples.
    unsafe {
        let mut row_p = src_data.as_ptr().add(before * stride);
        for dst in out.chunks_exact_mut(w).take(h) {
            let mut x = 0;
            while x + W::LANES <= w {
                horiz_ptr_pair_round::<N, S, W>(row_p.add(x), six_x, &tx_w, cx, 0, shift1)
                    .store(&mut dst[x..]);
                x += W::LANES;
            }
            if M::LANES < W::LANES && x + M::LANES <= w {
                horiz_ptr_pair_round::<N, S, M>(row_p.add(x), six_x, &tx_m, cx, 0, shift1)
                    .store(&mut dst[x..]);
                x += M::LANES;
            }
            if V::LANES < M::LANES && x + V::LANES <= w {
                horiz_ptr_pair_round::<N, S, V>(row_p.add(x), six_x, &tx_v, cx, 0, shift1)
                    .store(&mut dst[x..]);
                x += V::LANES;
            }
            if x + H::LANES <= w {
                horiz_ptr_acc::<N, S, H>(row_p.add(x), six_x, cx, 0, shift1).store(&mut dst[x..]);
                x += H::LANES;
            }
            if x < w && w >= H::LANES {
                let tail = w - H::LANES;
                horiz_ptr_acc::<N, S, H>(row_p.add(tail), six_x, cx, 0, shift1)
                    .store(&mut dst[tail..]);
            } else {
                while x < w {
                    let mut sum = 0i32;
                    for (k, &tap) in cx.iter().enumerate() {
                        sum += i32::from(tap) * (*row_p.add(x + k)).to_i32();
                    }
                    dst[x] = (sum >> shift1) as i16;
                    x += 1;
                }
            }
            row_p = row_p.add(stride);
        }
    }
}

#[inline(always)]
pub(super) fn interpolate_lanes<
    T: SeparableTaps<N>,
    const N: usize,
    S: SimdSample,
    W: I16FilterLanes + I16Pairs,
    M: I16FilterLanes + I16Pairs,
    V: I16FilterLanes + I16Pairs,
    H: I16Lanes,
>(
    (w, h): (usize, usize),
    source: &PlaneView<'_, S>,
    (fx, fy): (usize, usize),
    out: &mut [i16],
    depth: BitDepth,
) {
    let depth = depth.of::<S>();
    let out = &mut out[..w * h];
    let (shift1, shift3) = interpolation_shifts(depth);
    debug_assert_eq!(shift1 + shift3, SECOND_PASS_SHIFT);
    let before = N / 2 - 1;
    if fx == 0 && fy == 0 {
        copy_scaled::<S, W, M, V, H>((w, h), source, before, shift3, out);
        return;
    }
    if fy == 0 {
        horiz_only_lanes::<N, S, W, M, V, H>((w, h), source, before, &T::TABLE[fx], shift1, out);
        return;
    }
    if fx == 0 {
        vert_only_lanes_of::<N, S, W, M, V, H>(
            (w, h),
            source,
            before,
            &T::TABLE[fy],
            (0, shift1, 0),
            out,
        );
        return;
    }
    two_pass_lanes_of::<T, N, S, W, M, V, H>(
        (w, h),
        source,
        (fx, fy),
        shift1,
        PRECISION_SCALE,
        out,
    );
}

macro_rules! isa_high_precision {
    ($mod_name:ident, $w:ty, $m:ty, $v:ty, $h:ty, $feature:literal) => {
        pub(crate) mod $mod_name {
            use nc_common::{BitDepth, PlaneView};

            use crate::Filter;
            use crate::simd::SimdSample;

            use super::{
                HalfLumaTaps, HevcChromaTaps, HevcLumaTaps, VvcAffineLumaTaps, VvcChromaTaps,
                VvcLumaTaps, interpolate_lanes,
            };

            macro_rules! filter_fn {
                ($fn_name:ident, $taps:ty, $n:literal) => {
                    #[target_feature(enable = $feature)]
                    unsafe fn $fn_name<S: SimdSample>(
                        size: (usize, usize),
                        window: &PlaneView<'_, S>,
                        phases: (usize, usize),
                        out: &mut [i16],
                        depth: BitDepth,
                    ) {
                        interpolate_lanes::<$taps, $n, S, $w, $m, $v, $h>(
                            size, window, phases, out, depth,
                        );
                    }
                };
            }

            filter_fn!(hevc_luma, HevcLumaTaps, 8);
            filter_fn!(hevc_chroma, HevcChromaTaps, 4);
            filter_fn!(vvc_luma_half, HalfLumaTaps, 8);
            filter_fn!(vvc_luma, VvcLumaTaps, 8);
            filter_fn!(vvc_affine, VvcAffineLumaTaps, 8);
            filter_fn!(vvc_chroma, VvcChromaTaps, 4);

            #[target_feature(enable = $feature)]
            pub(crate) unsafe fn high_precision<S: SimdSample>(
                filter: Filter,
                size: (usize, usize),
                window: &PlaneView<'_, S>,
                phases: (usize, usize),
                alternate_half: bool,
                out: &mut [i16],
                depth: BitDepth,
            ) {
                // SAFETY: caller verified `$feature` and checked window/phases.
                unsafe {
                    match filter {
                        Filter::HevcLuma => hevc_luma(size, window, phases, out, depth),
                        Filter::HevcChroma => hevc_chroma(size, window, phases, out, depth),
                        Filter::VvcLuma if alternate_half => {
                            vvc_luma_half(size, window, phases, out, depth);
                        }
                        Filter::VvcLuma => vvc_luma(size, window, phases, out, depth),
                        Filter::VvcAffineLuma => vvc_affine(size, window, phases, out, depth),
                        Filter::VvcChroma => vvc_chroma(size, window, phases, out, depth),
                        _ => panic!("filter has no six-bit prediction precision"),
                    }
                }
            }
        }
    };
}

#[cfg(target_arch = "x86_64")]
isa_high_precision!(
    avx2,
    crate::simd::avx2::I16x16,
    crate::simd::avx2::I16x16,
    crate::simd::avx2::I16x8,
    crate::simd::avx2::I16x4,
    "avx2"
);

#[cfg(target_arch = "x86_64")]
isa_high_precision!(
    avx512,
    crate::simd::avx512_i16::I16x32,
    crate::simd::avx2::I16x16,
    crate::simd::avx2::I16x8,
    crate::simd::avx2::I16x4,
    "avx512f,avx512bw,avx512vl"
);

#[cfg(target_arch = "aarch64")]
isa_high_precision!(
    neon,
    crate::simd::neon::I16x8,
    crate::simd::neon::I16x8,
    crate::simd::neon::I16x8,
    crate::simd::neon::I16x4,
    "neon"
);

/// The SVE2 horizontal halfword dot also serves VVC's signed-precision
/// luma predictor. The existing two-pass driver keeps VVC's scale.
#[cfg(all(target_arch = "aarch64", target_os = "linux"))]
pub(crate) mod sve2 {
    use nc_common::{BitDepth, PlaneView};

    use crate::Filter;
    use crate::mc::SeparableTaps;
    use crate::simd::neon::{I16x4, I16x8Sve2};

    use super::{HalfLumaTaps, VvcLumaTaps, interpolate_lanes};

    #[target_feature(enable = "neon")]
    unsafe fn luma<T: SeparableTaps<8>>(
        size: (usize, usize),
        window: &PlaneView<'_, u16>,
        phases: (usize, usize),
        out: &mut [i16],
        depth: BitDepth,
    ) {
        interpolate_lanes::<T, 8, u16, I16x8Sve2, I16x8Sve2, I16x8Sve2, I16x4>(
            size, window, phases, out, depth,
        );
    }

    /// # Safety
    /// The CPU must support SVE2 and the caller must check the windows and phases.
    pub(crate) unsafe fn high_precision(
        filter: Filter,
        size: (usize, usize),
        window: &PlaneView<'_, u16>,
        phases: (usize, usize),
        alternate_half: bool,
        out: &mut [i16],
        depth: BitDepth,
    ) {
        // SAFETY: the selected table requires SVE2. Guard the halfword sum
        // range, and let NEON handle the shapes that have no full row dot.
        unsafe {
            if filter == Filter::VvcLuma
                && phases.0 != 0
                && size.0 >= 8
                && size.0.is_multiple_of(8)
                && depth.bits() <= 12
            {
                if alternate_half {
                    luma::<HalfLumaTaps>(size, window, phases, out, depth);
                } else {
                    luma::<VvcLumaTaps>(size, window, phases, out, depth);
                }
            } else {
                super::neon::high_precision(
                    filter,
                    size,
                    window,
                    phases,
                    alternate_half,
                    out,
                    depth,
                );
            }
        }
    }
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
isa_high_precision!(
    simd128,
    crate::simd::simd128::I16x8,
    crate::simd::simd128::I16x8,
    crate::simd::simd128::I16x8,
    crate::simd::simd128::I16x4,
    "simd128"
);
