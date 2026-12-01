//! Two-pass (horizontal then vertical) high-precision interpolation by block
//! width: the sliding 4/6/8-row vertical strips, the 2-, 4- and 8-wide
//! register forms, the small-block fallback and the lane-generic driver.

use super::super::SeparableTaps;
use super::passes::{
    horiz_ptr_2rows, horiz_ptr_4rows, horiz_ptr_pair_round, vert_ptr_vec, vert_regs_4_pre,
    vert_regs_6_pre, vert_regs_8_pre,
};
use super::{OutScale, horiz_ptr_acc, splat_horiz_pairs, splat_vert_pairs};
use crate::simd::{I16FilterLanes, I16Lanes, I16Pairs, SimdSample};
use core::mem::MaybeUninit;
use nc_common::PlaneView;

#[inline(always)]
unsafe fn strip_n4<const N: usize, S: SimdSample, L: I16FilterLanes + I16Pairs>(
    (w, h): (usize, usize),
    (mut src_p, stride): (*const S, usize),
    six_x: bool,
    (tx, cx, ty): (&[L; 4], &[i16; N], &[[L; 2]; 4]),
    shift1: u32,
    scale: OutScale,
    mut dst_p: *mut u16,
) {
    // SAFETY: caller validated `src_p` across `(h + 3) * stride` and `dst_p` across `h * w`.
    unsafe {
        let mut r0 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
        src_p = src_p.add(stride);
        let mut r1 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
        src_p = src_p.add(stride);
        let mut r2 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
        for _ in 0..h {
            src_p = src_p.add(stride);
            let r3 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
            vert_regs_4_pre([r0, r1, r2, r3], ty, scale).store_u16_at(dst_p);
            dst_p = dst_p.add(w);
            (r0, r1, r2) = (r1, r2, r3);
        }
    }
}

#[inline(always)]
unsafe fn strip_n6<const N: usize, S: SimdSample, L: I16FilterLanes + I16Pairs>(
    (w, h): (usize, usize),
    (mut src_p, stride): (*const S, usize),
    six_x: bool,
    (tx, cx, ty): (&[L; 4], &[i16; N], &[[L; 2]; 4]),
    shift1: u32,
    scale: OutScale,
    mut dst_p: *mut u16,
) {
    // SAFETY: caller validated `src_p` across `(h + 5) * stride` and `dst_p` across `h * w`.
    unsafe {
        let mut r1 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
        src_p = src_p.add(stride);
        let mut r2 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
        src_p = src_p.add(stride);
        let mut r3 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
        src_p = src_p.add(stride);
        let mut r4 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
        src_p = src_p.add(stride);
        let mut r5 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
        for _ in 0..h {
            src_p = src_p.add(stride);
            let r6 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
            vert_regs_6_pre([r1, r2, r3, r4, r5, r6], ty, scale).store_u16_at(dst_p);
            dst_p = dst_p.add(w);
            (r1, r2, r3, r4, r5) = (r2, r3, r4, r5, r6);
        }
    }
}

#[inline(always)]
unsafe fn strip_n8<const N: usize, S: SimdSample, L: I16FilterLanes + I16Pairs>(
    (w, h): (usize, usize),
    (mut src_p, stride): (*const S, usize),
    six_x: bool,
    (tx, cx, ty): (&[L; 4], &[i16; N], &[[L; 2]; 4]),
    shift1: u32,
    scale: OutScale,
    mut dst_p: *mut u16,
) {
    // SAFETY: caller validated `src_p` across `(h + 7) * stride` and `dst_p` across `h * w`.
    unsafe {
        let mut r0 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
        src_p = src_p.add(stride);
        let mut r1 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
        src_p = src_p.add(stride);
        let mut r2 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
        src_p = src_p.add(stride);
        let mut r3 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
        src_p = src_p.add(stride);
        let mut r4 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
        src_p = src_p.add(stride);
        let mut r5 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
        src_p = src_p.add(stride);
        let mut r6 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
        for _ in 0..h {
            src_p = src_p.add(stride);
            let r7 = horiz_ptr_pair_round::<N, S, L>(src_p, six_x, tx, cx, 0, shift1);
            vert_regs_8_pre([r0, r1, r2, r3, r4, r5, r6, r7], ty, scale).store_u16_at(dst_p);
            dst_p = dst_p.add(w);
            (r0, r1, r2, r3, r4, r5, r6) = (r1, r2, r3, r4, r5, r6, r7);
        }
    }
}

/// Zero-stack register-sliding 2-D interpolation of one `L::LANES`-wide strip at `x_off`.
#[inline(always)]
fn two_pass_strip_1vec<const N: usize, S: SimdSample, L: I16FilterLanes + I16Pairs>(
    (w, h, x_off): (usize, usize, usize),
    source: &PlaneView<'_, S>,
    (cx, cy): (&[i16; N], &[i16; N]),
    (tx, ty): (&[L; 4], &[[L; 2]; 4]),
    shift1: u32,
    scale: OutScale,
    out: &mut [i16],
) {
    if h == 0 {
        return;
    }
    let six_x = N == 8 && cx[0] == 0 && cx[7] == 0;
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
    let req_src = (y_off + h + active - 2) * stride + x_off + L::LANES + N - 1;
    let src_data = &source.data()[..req_src];
    let dst_data = &mut out[..w * h];
    debug_assert!(x_off + L::LANES <= w);
    // SAFETY: `src_data` and `dst_data` lengths checked once above.
    unsafe {
        let src_p = src_data.as_ptr().add(y_off * stride + x_off);
        let dst_p = dst_data.as_mut_ptr().add(x_off).cast::<u16>();
        if N == 4 {
            strip_n4::<N, S, L>(
                (w, h),
                (src_p, stride),
                six_x,
                (tx, cx, ty),
                shift1,
                scale,
                dst_p,
            );
        } else if six_y {
            strip_n6::<N, S, L>(
                (w, h),
                (src_p, stride),
                six_x,
                (tx, cx, ty),
                shift1,
                scale,
                dst_p,
            );
        } else {
            strip_n8::<N, S, L>(
                (w, h),
                (src_p, stride),
                six_x,
                (tx, cx, ty),
                shift1,
                scale,
                dst_p,
            );
        }
    }
}

#[inline(always)]
pub(super) fn horiz_row<
    const N: usize,
    S: SimdSample,
    W: I16Pairs,
    M: I16Pairs,
    V: I16Pairs,
    H: I16Lanes,
>(
    src: &[S],
    cx: &[i16; N],
    shift1: u32,
    dst: &mut [i16],
) {
    let w = dst.len();
    let six_x = N == 8 && cx[0] == 0 && cx[7] == 0;
    let p = src[..w + N - 1].as_ptr();
    let (tx_w, tx_m, tx_v) = (
        splat_horiz_pairs::<N, W>(cx),
        splat_horiz_pairs::<N, M>(cx),
        splat_horiz_pairs::<N, V>(cx),
    );
    let mut x = 0;
    // SAFETY: `src[..w + N - 1]` validated once above.
    unsafe {
        while x + W::LANES <= w {
            horiz_ptr_pair_round::<N, S, W>(p.add(x), six_x, &tx_w, cx, 0, shift1)
                .store(&mut dst[x..]);
            x += W::LANES;
        }
        if M::LANES < W::LANES && x + M::LANES <= w {
            horiz_ptr_pair_round::<N, S, M>(p.add(x), six_x, &tx_m, cx, 0, shift1)
                .store(&mut dst[x..]);
            x += M::LANES;
        }
        if V::LANES < M::LANES && x + V::LANES <= w {
            horiz_ptr_pair_round::<N, S, V>(p.add(x), six_x, &tx_v, cx, 0, shift1)
                .store(&mut dst[x..]);
            x += V::LANES;
        }
        if x + H::LANES <= w {
            horiz_ptr_acc::<N, S, H>(p.add(x), six_x, cx, 0, shift1).store(&mut dst[x..]);
            x += H::LANES;
        }
        if x < w && w >= H::LANES {
            let tail = w - H::LANES;
            horiz_ptr_acc::<N, S, H>(p.add(tail), six_x, cx, 0, shift1).store(&mut dst[tail..]);
            return;
        }
    }
    while x < w {
        let mut sum = 0i32;
        for k in 0..N {
            sum += i32::from(cx[k]) * src[x + k].to_i32();
        }
        dst[x] = (sum >> shift1) as i16;
        x += 1;
    }
}

#[inline(always)]
pub(super) fn horiz_w2x4<S: SimdSample, V: I16Lanes>(
    rows: [&[S]; 4],
    cx: &[i16; 4],
    shift1: u32,
) -> V {
    let mut acc = V::acc_zero();
    acc = V::acc_mul_add2(
        acc,
        S::load_w2x4::<V>(rows, 0),
        cx[0],
        S::load_w2x4::<V>(rows, 1),
        cx[1],
    );
    acc = V::acc_mul_add2(
        acc,
        S::load_w2x4::<V>(rows, 2),
        cx[2],
        S::load_w2x4::<V>(rows, 3),
        cx[3],
    );
    V::acc_round_shift_narrow(acc, 0, shift1)
}

#[inline(always)]
fn two_pass_w2<S: SimdSample, V: I16FilterLanes>(
    h: usize,
    source: &PlaneView<'_, S>,
    (cx, cy): (&[i16; 4], &[i16; 4]),
    shift1: u32,
    scale: OutScale,
    out: &mut [i16],
) {
    let ty = splat_vert_pairs::<4, V>(cy);
    let last = h + 2;
    let mut q0 = horiz_w2x4::<S, V>(
        [source.row(0), source.row(1), source.row(2), source.row(3)],
        cx,
        shift1,
    );
    let mut oy = 0;
    while oy + 4 <= h {
        let q1 = horiz_w2x4::<S, V>(
            [
                source.row(oy + 4),
                source.row((oy + 5).min(last)),
                source.row((oy + 6).min(last)),
                source.row((oy + 7).min(last)),
            ],
            cx,
            shift1,
        );
        let r1234 = q0.shift_quarter(q1);
        let r2345 = q0.combine_mid_halves(q1);
        let r3456 = r2345.shift_quarter(q1.combine_mid_halves(q1));
        vert_regs_4_pre([q0, r1234, r2345, r3456], &ty, scale).store(&mut out[oy * 2..]);
        q0 = q1;
        oy += 4;
    }
    if oy < h {
        let q1 = horiz_w2x4::<S, V>(
            [
                source.row((oy + 4).min(last)),
                source.row((oy + 5).min(last)),
                source.row((oy + 6).min(last)),
                source.row((oy + 7).min(last)),
            ],
            cx,
            shift1,
        );
        let r1234 = q0.shift_quarter(q1);
        let r2345 = q0.combine_mid_halves(q1);
        let r3456 = r2345.shift_quarter(q1.combine_mid_halves(q1));
        let mut tmp = [0i16; 8];
        vert_regs_4_pre([q0, r1234, r2345, r3456], &ty, scale).store(&mut tmp);
        let rem = (h - oy) * 2;
        out[oy * 2..oy * 2 + rem].copy_from_slice(&tmp[..rem]);
    }
}

#[inline(always)]
fn two_pass_w4_n4_regs<const N: usize, S: SimdSample, M: I16FilterLanes + I16Pairs>(
    h: usize,
    source: &PlaneView<'_, S>,
    (cx, cy): (&[i16; N], &[i16; N]),
    shift1: u32,
    scale: OutScale,
    out: &mut [i16],
) {
    let stride = source.stride();
    let last = h + 2;
    let src = source.data()[..last * stride + 4 + N - 1].as_ptr();
    let tx = splat_horiz_pairs::<N, M>(cx);
    let ty = splat_vert_pairs::<N, M>(cy);
    // SAFETY: `src` bounds-checked up to row `last` (`4 + N - 1` cols) once above.
    unsafe {
        let mut q0 = horiz_ptr_4rows::<N, S, M>(
            [
                src,
                src.add(stride),
                src.add(2 * stride),
                src.add(3 * stride),
            ],
            false,
            &tx,
            cx,
            shift1,
        );
        let mut oy = 0;
        while oy + 4 <= h {
            let q1 = horiz_ptr_4rows::<N, S, M>(
                [
                    src.add((oy + 4) * stride),
                    src.add((oy + 5).min(last) * stride),
                    src.add((oy + 6).min(last) * stride),
                    src.add((oy + 7).min(last) * stride),
                ],
                false,
                &tx,
                cx,
                shift1,
            );
            let r1234 = q0.shift_quarter(q1);
            let r2345 = q0.combine_mid_halves(q1);
            let r3456 = r2345.shift_quarter(q1.combine_mid_halves(q1));
            vert_regs_4_pre([q0, r1234, r2345, r3456], &ty, scale).store(&mut out[oy * 4..]);
            q0 = q1;
            oy += 4;
        }
        if oy < h {
            let q1 = horiz_ptr_4rows::<N, S, M>(
                [
                    src.add((oy + 4).min(last) * stride),
                    src.add((oy + 5).min(last) * stride),
                    src.add((oy + 6).min(last) * stride),
                    src.add((oy + 7).min(last) * stride),
                ],
                false,
                &tx,
                cx,
                shift1,
            );
            let r1234 = q0.shift_quarter(q1);
            let r2345 = q0.combine_mid_halves(q1);
            let r3456 = r2345.shift_quarter(q1.combine_mid_halves(q1));
            let mut tmp = [0i16; 16];
            vert_regs_4_pre([q0, r1234, r2345, r3456], &ty, scale).store(&mut tmp);
            let rem = (h - oy) * 4;
            out[oy * 4..oy * 4 + rem].copy_from_slice(&tmp[..rem]);
        }
    }
}

#[inline(always)]
fn two_pass_w4<
    const N: usize,
    S: SimdSample,
    M: I16FilterLanes + I16Pairs,
    V: I16FilterLanes + I16Pairs,
    H: I16Lanes,
>(
    h: usize,
    source: &PlaneView<'_, S>,
    (cx, cy): (&[i16; N], &[i16; N]),
    shift1: u32,
    scale: OutScale,
    out: &mut [i16],
) {
    if N == 4 && M::LANES == 16 && h >= 2 {
        two_pass_w4_n4_regs::<N, S, M>(h, source, (cx, cy), shift1, scale, out);
        return;
    }
    let six_x = N == 8 && cx[0] == 0 && cx[7] == 0;
    let six_tap = N == 8 && cy[0] == 0 && cy[7] == 0;
    let y_off = usize::from(six_tap);
    let rows = h + N - 1 - 2 * y_off;
    let stride = source.stride();
    let src_base = source.data()[..(y_off + rows - 1) * stride + 4 + N - 1]
        .as_ptr()
        .wrapping_add(y_off * stride);
    let (tx_m, tx_v) = (splat_horiz_pairs::<N, M>(cx), splat_horiz_pairs::<N, V>(cx));
    let mut scratch = [MaybeUninit::<i16>::uninit(); 39 * 4];
    // SAFETY: `h <= 32` so `rows <= 39`; every element in `0..rows * 4` is written
    // in the horizontal loop below before the vertical pass reads it.
    let horiz =
        unsafe { core::slice::from_raw_parts_mut(scratch.as_mut_ptr().cast::<i16>(), rows * 4) };
    let mut y = 0;
    // SAFETY: `src_base` covers `rows` rows of `4 + N - 1` samples; `horiz` holds `rows * 4`.
    unsafe {
        while M::LANES == 16 && y + 4 <= rows {
            let p = src_base.add(y * stride);
            let r = [p, p.add(stride), p.add(2 * stride), p.add(3 * stride)];
            horiz_ptr_4rows::<N, S, M>(r, six_x, &tx_m, cx, shift1).store(&mut horiz[y * 4..]);
            y += 4;
        }
        while V::LANES == 8 && y + 2 <= rows {
            let p = src_base.add(y * stride);
            horiz_ptr_2rows::<N, S, V>(p, p.add(stride), six_x, &tx_v, cx, shift1)
                .store(&mut horiz[y * 4..]);
            y += 2;
        }
        while y < rows {
            let p = src_base.add(y * stride);
            horiz_ptr_acc::<N, S, H>(p, six_x, cx, 0, shift1).store(&mut horiz[y * 4..]);
            y += 1;
        }
        let hp = horiz.as_ptr().cast::<u16>();
        let mut oy = 0;
        while M::LANES == 16 && oy + 4 <= h {
            vert_ptr_vec::<N, u16, M>(hp.add(oy * 4), 4, six_tap, cy, scale)
                .store(&mut out[oy * 4..]);
            oy += 4;
        }
        while V::LANES == 8 && oy + 2 <= h {
            vert_ptr_vec::<N, u16, V>(hp.add(oy * 4), 4, six_tap, cy, scale)
                .store(&mut out[oy * 4..]);
            oy += 2;
        }
        while oy < h {
            vert_ptr_vec::<N, u16, H>(hp.add(oy * 4), 4, six_tap, cy, scale)
                .store(&mut out[oy * 4..]);
            oy += 1;
        }
    }
}

#[inline(always)]
unsafe fn w8_regs_n4<const N: usize, S: SimdSample, M: I16FilterLanes + I16Pairs>(
    h: usize,
    (src, stride, last): (*const S, usize, usize),
    six_x: bool,
    (tx, cx, ty): (&[M; 4], &[i16; N], &[[M; 2]; 4]),
    shift1: u32,
    scale: OutScale,
    out: &mut [i16],
) {
    // SAFETY: caller validated `src` up to row `last` (`8 + N - 1` cols).
    unsafe {
        let mut p01 = horiz_ptr_2rows::<N, S, M>(src, src.add(stride), six_x, tx, cx, shift1);
        let mut p23 = horiz_ptr_2rows::<N, S, M>(
            src.add(2 * stride),
            src.add(3 * stride),
            six_x,
            tx,
            cx,
            shift1,
        );
        let mut oy = 0;
        while oy + 2 <= h {
            let p45 = horiz_ptr_2rows::<N, S, M>(
                src.add((oy + 4) * stride),
                src.add((oy + 5).min(last) * stride),
                six_x,
                tx,
                cx,
                shift1,
            );
            vert_regs_4_pre(
                [
                    p01,
                    p01.combine_mid_halves(p23),
                    p23,
                    p23.combine_mid_halves(p45),
                ],
                ty,
                scale,
            )
            .store(&mut out[oy * 8..]);
            (p01, p23) = (p23, p45);
            oy += 2;
        }
        if oy < h {
            let mut tmp = [0i16; 16];
            vert_regs_4_pre(
                [
                    p01,
                    p01.combine_mid_halves(p23),
                    p23,
                    p23.combine_mid_halves(p23),
                ],
                ty,
                scale,
            )
            .store(&mut tmp);
            out[oy * 8..oy * 8 + 8].copy_from_slice(&tmp[..8]);
        }
    }
}

#[inline(always)]
unsafe fn w8_regs_n6<const N: usize, S: SimdSample, M: I16FilterLanes + I16Pairs>(
    h: usize,
    (src, stride, last): (*const S, usize, usize),
    six_x: bool,
    (tx, cx, ty): (&[M; 4], &[i16; N], &[[M; 2]; 4]),
    shift1: u32,
    scale: OutScale,
    out: &mut [i16],
) {
    // SAFETY: caller validated `src` up to row `last` (`8 + N - 1` cols).
    unsafe {
        let mut p01 =
            horiz_ptr_2rows::<N, S, M>(src.add(stride), src.add(2 * stride), six_x, tx, cx, shift1);
        let mut p23 = horiz_ptr_2rows::<N, S, M>(
            src.add(3 * stride),
            src.add(4 * stride),
            six_x,
            tx,
            cx,
            shift1,
        );
        let mut p45 = horiz_ptr_2rows::<N, S, M>(
            src.add(5 * stride),
            src.add(6 * stride),
            six_x,
            tx,
            cx,
            shift1,
        );
        let mut oy = 0;
        while oy + 2 <= h {
            let p67 = horiz_ptr_2rows::<N, S, M>(
                src.add((oy + 7) * stride),
                src.add((oy + 8).min(last) * stride),
                six_x,
                tx,
                cx,
                shift1,
            );
            vert_regs_6_pre(
                [
                    p01,
                    p01.combine_mid_halves(p23),
                    p23,
                    p23.combine_mid_halves(p45),
                    p45,
                    p45.combine_mid_halves(p67),
                ],
                ty,
                scale,
            )
            .store(&mut out[oy * 8..]);
            (p01, p23, p45) = (p23, p45, p67);
            oy += 2;
        }
        if oy < h {
            let mut tmp = [0i16; 16];
            vert_regs_6_pre(
                [
                    p01,
                    p01.combine_mid_halves(p23),
                    p23,
                    p23.combine_mid_halves(p45),
                    p45,
                    p45.combine_mid_halves(p45),
                ],
                ty,
                scale,
            )
            .store(&mut tmp);
            out[oy * 8..oy * 8 + 8].copy_from_slice(&tmp[..8]);
        }
    }
}

#[inline(always)]
unsafe fn w8_regs_n8<const N: usize, S: SimdSample, M: I16FilterLanes + I16Pairs>(
    h: usize,
    (src, stride, last): (*const S, usize, usize),
    six_x: bool,
    (tx, cx, ty): (&[M; 4], &[i16; N], &[[M; 2]; 4]),
    shift1: u32,
    scale: OutScale,
    out: &mut [i16],
) {
    // SAFETY: caller validated `src` up to row `last` (`8 + N - 1` cols).
    unsafe {
        let mut p01 = horiz_ptr_2rows::<N, S, M>(src, src.add(stride), six_x, tx, cx, shift1);
        let mut p23 = horiz_ptr_2rows::<N, S, M>(
            src.add(2 * stride),
            src.add(3 * stride),
            six_x,
            tx,
            cx,
            shift1,
        );
        let mut p45 = horiz_ptr_2rows::<N, S, M>(
            src.add(4 * stride),
            src.add(5 * stride),
            six_x,
            tx,
            cx,
            shift1,
        );
        let mut p67 = horiz_ptr_2rows::<N, S, M>(
            src.add(6 * stride),
            src.add(7 * stride),
            six_x,
            tx,
            cx,
            shift1,
        );
        let mut oy = 0;
        while oy + 2 <= h {
            let p89 = horiz_ptr_2rows::<N, S, M>(
                src.add((oy + 8) * stride),
                src.add((oy + 9).min(last) * stride),
                six_x,
                tx,
                cx,
                shift1,
            );
            vert_regs_8_pre(
                [
                    p01,
                    p01.combine_mid_halves(p23),
                    p23,
                    p23.combine_mid_halves(p45),
                    p45,
                    p45.combine_mid_halves(p67),
                    p67,
                    p67.combine_mid_halves(p89),
                ],
                ty,
                scale,
            )
            .store(&mut out[oy * 8..]);
            (p01, p23, p45, p67) = (p23, p45, p67, p89);
            oy += 2;
        }
        if oy < h {
            let mut tmp = [0i16; 16];
            vert_regs_8_pre(
                [
                    p01,
                    p01.combine_mid_halves(p23),
                    p23,
                    p23.combine_mid_halves(p45),
                    p45,
                    p45.combine_mid_halves(p67),
                    p67,
                    p67.combine_mid_halves(p67),
                ],
                ty,
                scale,
            )
            .store(&mut tmp);
            out[oy * 8..oy * 8 + 8].copy_from_slice(&tmp[..8]);
        }
    }
}

#[inline(always)]
fn two_pass_w8_regs<const N: usize, S: SimdSample, M: I16FilterLanes + I16Pairs>(
    h: usize,
    source: &PlaneView<'_, S>,
    (cx, cy): (&[i16; N], &[i16; N]),
    shift1: u32,
    scale: OutScale,
    out: &mut [i16],
) {
    let six_x = N == 8 && cx[0] == 0 && cx[7] == 0;
    let six_tap = N == 8 && cy[0] == 0 && cy[7] == 0;
    let last = if N == 4 {
        h + 2
    } else if six_tap {
        h + 5
    } else {
        h + 6
    };
    let stride = source.stride();
    let src = source.data()[..last * stride + 8 + N - 1].as_ptr();
    let tx = splat_horiz_pairs::<N, M>(cx);
    let ty = splat_vert_pairs::<N, M>(cy);
    // SAFETY: `src` bounds-checked up to row `last` (`8 + N - 1` cols) once above.
    unsafe {
        if N == 4 {
            w8_regs_n4::<N, S, M>(
                h,
                (src, stride, last),
                six_x,
                (&tx, cx, &ty),
                shift1,
                scale,
                out,
            );
        } else if six_tap {
            w8_regs_n6::<N, S, M>(
                h,
                (src, stride, last),
                six_x,
                (&tx, cx, &ty),
                shift1,
                scale,
                out,
            );
        } else {
            w8_regs_n8::<N, S, M>(
                h,
                (src, stride, last),
                six_x,
                (&tx, cx, &ty),
                shift1,
                scale,
                out,
            );
        }
    }
}

#[inline(always)]
fn two_pass_w8<
    const N: usize,
    S: SimdSample,
    W: I16FilterLanes + I16Pairs,
    M: I16FilterLanes + I16Pairs,
    V: I16FilterLanes + I16Pairs,
>(
    h: usize,
    source: &PlaneView<'_, S>,
    (cx, cy): (&[i16; N], &[i16; N]),
    shift1: u32,
    scale: OutScale,
    out: &mut [i16],
) {
    if M::LANES == 16 && W::LANES == 16 && h >= 2 {
        two_pass_w8_regs::<N, S, M>(h, source, (cx, cy), shift1, scale, out);
        return;
    }
    let six_x = N == 8 && cx[0] == 0 && cx[7] == 0;
    let six_tap = N == 8 && cy[0] == 0 && cy[7] == 0;
    let y_off = usize::from(six_tap);
    let rows = h + N - 1 - 2 * y_off;
    let stride = source.stride();
    let src_base = source.data()[..(y_off + rows - 1) * stride + 8 + N - 1]
        .as_ptr()
        .wrapping_add(y_off * stride);
    let (tx_w, tx_m, tx_v) = (
        splat_horiz_pairs::<N, W>(cx),
        splat_horiz_pairs::<N, M>(cx),
        splat_horiz_pairs::<N, V>(cx),
    );
    let mut scratch = [MaybeUninit::<i16>::uninit(); 39 * 8];
    // SAFETY: `h <= 32` so `rows <= 39`; every element in `0..rows * 8` is written
    // in the horizontal loop below before the vertical pass reads it.
    let horiz =
        unsafe { core::slice::from_raw_parts_mut(scratch.as_mut_ptr().cast::<i16>(), rows * 8) };
    let mut y = 0;
    // SAFETY: `src_base` covers `rows` rows of `8 + N - 1` samples; `horiz` holds `rows * 8`.
    unsafe {
        while W::LANES == 32 && y + 4 <= rows {
            let p = src_base.add(y * stride);
            let r = [p, p.add(stride), p.add(2 * stride), p.add(3 * stride)];
            horiz_ptr_4rows::<N, S, W>(r, six_x, &tx_w, cx, shift1).store(&mut horiz[y * 8..]);
            y += 4;
        }
        while M::LANES == 16 && y + 2 <= rows {
            let p = src_base.add(y * stride);
            horiz_ptr_2rows::<N, S, M>(p, p.add(stride), six_x, &tx_m, cx, shift1)
                .store(&mut horiz[y * 8..]);
            y += 2;
        }
        while y < rows {
            let p = src_base.add(y * stride);
            horiz_ptr_pair_round::<N, S, V>(p, six_x, &tx_v, cx, 0, shift1)
                .store(&mut horiz[y * 8..]);
            y += 1;
        }
        let hp = horiz.as_ptr().cast::<u16>();
        let mut oy = 0;
        while W::LANES == 32 && oy + 4 <= h {
            vert_ptr_vec::<N, u16, W>(hp.add(oy * 8), 8, six_tap, cy, scale)
                .store(&mut out[oy * 8..]);
            oy += 4;
        }
        while M::LANES == 16 && oy + 2 <= h {
            vert_ptr_vec::<N, u16, M>(hp.add(oy * 8), 8, six_tap, cy, scale)
                .store(&mut out[oy * 8..]);
            oy += 2;
        }
        while oy < h {
            vert_ptr_vec::<N, u16, V>(hp.add(oy * 8), 8, six_tap, cy, scale)
                .store(&mut out[oy * 8..]);
            oy += 1;
        }
    }
}

#[inline(always)]
fn two_pass_small_fallback<
    const N: usize,
    S: SimdSample,
    W: I16Pairs,
    M: I16Pairs,
    V: I16Pairs,
    H: I16Lanes,
>(
    (w, h): (usize, usize),
    source: &PlaneView<'_, S>,
    (cx, cy): (&[i16; N], &[i16; N]),
    shift1: u32,
    scale: OutScale,
    out: &mut [i16],
) {
    let six_tap = N == 8 && cy[0] == 0 && cy[7] == 0;
    let y_off = usize::from(six_tap);
    let active = if N == 4 {
        4
    } else if six_tap {
        6
    } else {
        8
    };
    let mut ring = [[0i16; 8]; 8];
    for (k, slot) in ring.iter_mut().enumerate().take(active - 1) {
        horiz_row::<N, S, W, M, V, H>(source.row(y_off + k), cx, shift1, &mut slot[..w]);
    }
    for (y, dst) in out.chunks_exact_mut(w).take(h).enumerate() {
        let new_idx = (y + active - 1) & 7;
        horiz_row::<N, S, W, M, V, H>(
            source.row(y_off + y + active - 1),
            cx,
            shift1,
            &mut ring[new_idx][..w],
        );
        for (x, out_x) in dst.iter_mut().enumerate() {
            let mut sum = 0i32;
            for k in 0..active {
                sum += i32::from(cy[y_off + k]) * i32::from(ring[(y + k) & 7][x]);
            }
            *out_x = (((sum + scale.0) >> scale.1) as i16).wrapping_add(scale.2);
        }
    }
}

#[inline(always)]
pub(super) fn two_pass_lanes_of<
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
    shift1: u32,
    scale: OutScale,
    out: &mut [i16],
) {
    let cx = &T::TABLE[fx];
    let cy = &T::TABLE[fy];
    if w == 2 && N == 4 && V::LANES == 8 && h >= 2 {
        let cx4: &[i16; 4] = cx.as_slice().try_into().unwrap();
        let cy4: &[i16; 4] = cy.as_slice().try_into().unwrap();
        two_pass_w2::<S, V>(h, source, (cx4, cy4), shift1, scale, out);
        return;
    }
    if w == 4 && h <= 32 {
        two_pass_w4::<N, S, M, V, H>(h, source, (cx, cy), shift1, scale, out);
        return;
    }
    if w == 8 && V::LANES == 8 && W::LANES > 8 && h <= 32 {
        two_pass_w8::<N, S, W, M, V>(h, source, (cx, cy), shift1, scale, out);
        return;
    }
    if w >= V::LANES {
        let mut sx = 0;
        if w >= W::LANES {
            let tx_w = splat_horiz_pairs::<N, W>(cx);
            let ty_w = splat_vert_pairs::<N, W>(cy);
            while sx + W::LANES <= w {
                two_pass_strip_1vec::<N, S, W>(
                    (w, h, sx),
                    source,
                    (cx, cy),
                    (&tx_w, &ty_w),
                    shift1,
                    scale,
                    out,
                );
                sx += W::LANES;
            }
        }
        if M::LANES < W::LANES && sx + M::LANES <= w {
            let tx_m = splat_horiz_pairs::<N, M>(cx);
            let ty_m = splat_vert_pairs::<N, M>(cy);
            two_pass_strip_1vec::<N, S, M>(
                (w, h, sx),
                source,
                (cx, cy),
                (&tx_m, &ty_m),
                shift1,
                scale,
                out,
            );
            sx += M::LANES;
        }
        if sx < w {
            let tx_v = splat_horiz_pairs::<N, V>(cx);
            let ty_v = splat_vert_pairs::<N, V>(cy);
            if sx + V::LANES <= w {
                two_pass_strip_1vec::<N, S, V>(
                    (w, h, sx),
                    source,
                    (cx, cy),
                    (&tx_v, &ty_v),
                    shift1,
                    scale,
                    out,
                );
                sx += V::LANES;
            }
            if sx < w {
                two_pass_strip_1vec::<N, S, V>(
                    (w, h, w - V::LANES),
                    source,
                    (cx, cy),
                    (&tx_v, &ty_v),
                    shift1,
                    scale,
                    out,
                );
            }
        }
        return;
    }
    two_pass_small_fallback::<N, S, W, M, V, H>((w, h), source, (cx, cy), shift1, scale, out);
}

#[inline(always)]
pub(in crate::mc) fn two_pass_lanes<
    T: SeparableTaps<N>,
    const N: usize,
    W: I16FilterLanes + I16Pairs,
    M: I16FilterLanes + I16Pairs,
    V: I16FilterLanes + I16Pairs,
    H: I16Lanes,
>(
    size: (usize, usize),
    source: &PlaneView<'_, u16>,
    phases: (usize, usize),
    shift1: u32,
    scale: OutScale,
    out: &mut [i16],
) {
    two_pass_lanes_of::<T, N, u16, W, M, V, H>(size, source, phases, shift1, scale, out);
}
