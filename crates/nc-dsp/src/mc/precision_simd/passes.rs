//! The one-dimensional passes of the high-precision interpolation: horizontal
//! sums of one, two or four rows into `i16` lanes, and the vertical sums over
//! registers or pointers with their rounding.

use super::super::scalar::SECOND_PASS_SHIFT;
use super::{BIAS, BIAS_PRE_SHIFT, OutScale, finish_acc, horiz_ptr_acc, splat_horiz_pairs};
use crate::simd::{I16FilterLanes, I16Lanes, I16Pairs, I32Lanes, SimdSample};

#[inline(always)]
pub(in crate::mc) fn horiz_vec_round<const N: usize, L: I16Lanes>(
    src: &[u16],
    x: usize,
    cx: &[i16; N],
    round: i32,
    shift: u32,
) -> L {
    let p = src[x..x + L::LANES + N - 1].as_ptr();
    let six_x = N == 8 && cx[0] == 0 && cx[7] == 0;
    // SAFETY: `src[x..x + L::LANES + N - 1]` bounds-checked once above.
    unsafe { horiz_ptr_acc::<N, u16, L>(p, six_x, cx, round, shift) }
}

#[inline(always)]
pub(super) unsafe fn horiz_ptr_pair_round<const N: usize, S: SimdSample, L: I16Pairs>(
    p: *const S,
    six_x: bool,
    tx: &[L; 4],
    cx: &[i16; N],
    round: i32,
    shift: u32,
) -> L {
    if !L::FAST_PAIR_DOT {
        if N == 8 && S::BYTES == 2 {
            let taps: &[i16; 8] = cx.as_slice().try_into().unwrap();
            // SAFETY: Sample's only two-byte implementation is u16. The caller
            // checked the readable row, and the SVE2 entry limits depth to 12.
            if let Some(pred) = unsafe { L::horizontal_dot_8tap(p.cast(), *taps, round, shift) } {
                return pred;
            }
        }
        // SAFETY: caller validated `p` covers `L::LANES + N - 1` readable samples.
        return unsafe { horiz_ptr_acc::<N, S, L>(p, six_x, cx, round, shift) };
    }
    // SAFETY: caller validated `p` covers `L::LANES + N - 1` readable samples.
    let (mut even, mut odd) = unsafe {
        if N == 4 {
            let e = S::load_lanes::<L>(p)
                .pair_dot(tx[0])
                .add(S::load_lanes::<L>(p.add(2)).pair_dot(tx[1]));
            let o = S::load_lanes::<L>(p.add(1))
                .pair_dot(tx[0])
                .add(S::load_lanes::<L>(p.add(3)).pair_dot(tx[1]));
            (e, o)
        } else if six_x {
            let e = S::load_lanes::<L>(p.add(1))
                .pair_dot(tx[0])
                .add(S::load_lanes::<L>(p.add(3)).pair_dot(tx[1]))
                .add(S::load_lanes::<L>(p.add(5)).pair_dot(tx[2]));
            let o = S::load_lanes::<L>(p.add(2))
                .pair_dot(tx[0])
                .add(S::load_lanes::<L>(p.add(4)).pair_dot(tx[1]))
                .add(S::load_lanes::<L>(p.add(6)).pair_dot(tx[2]));
            (e, o)
        } else {
            let e = S::load_lanes::<L>(p)
                .pair_dot(tx[0])
                .add(S::load_lanes::<L>(p.add(2)).pair_dot(tx[1]))
                .add(S::load_lanes::<L>(p.add(4)).pair_dot(tx[2]))
                .add(S::load_lanes::<L>(p.add(6)).pair_dot(tx[3]));
            let o = S::load_lanes::<L>(p.add(1))
                .pair_dot(tx[0])
                .add(S::load_lanes::<L>(p.add(3)).pair_dot(tx[1]))
                .add(S::load_lanes::<L>(p.add(5)).pair_dot(tx[2]))
                .add(S::load_lanes::<L>(p.add(7)).pair_dot(tx[3]));
            (e, o)
        }
    };
    if round != 0 {
        let r_vec = L::Pairs::splat(round);
        even = even.add(r_vec);
        odd = odd.add(r_vec);
    }
    if shift == 0 {
        L::interleave_pairs(even, odd)
    } else {
        L::interleave_pairs(even.sra(shift), odd.sra(shift))
    }
}

#[inline(always)]
pub(in crate::mc) fn horiz_pair_vec_round<const N: usize, L: I16Pairs>(
    src: &[u16],
    x: usize,
    cx: &[i16; N],
    round: i32,
    shift: u32,
) -> L {
    let p = src[x..x + L::LANES + N - 1].as_ptr();
    let six_x = N == 8 && cx[0] == 0 && cx[7] == 0;
    let tx = splat_horiz_pairs::<N, L>(cx);
    // SAFETY: `src[x..x + L::LANES + N - 1]` bounds-checked once above.
    unsafe { horiz_ptr_pair_round::<N, u16, L>(p, six_x, &tx, cx, round, shift) }
}

#[inline(always)]
unsafe fn horiz_2rows_acc<const N: usize, S: SimdSample, L: I16FilterLanes>(
    p0: *const S,
    p1: *const S,
    six_x: bool,
    cx: &[i16; N],
    shift1: u32,
) -> L {
    let mut acc = L::acc_zero();
    // SAFETY: caller validated `p0` and `p1` cover `L::LANES / 2 + N - 1` samples.
    unsafe {
        if N == 4 {
            acc = L::acc_mul_add2(
                acc,
                S::load_2rows(p0, p1, 0),
                cx[0],
                S::load_2rows(p0, p1, 1),
                cx[1],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_2rows(p0, p1, 2),
                cx[2],
                S::load_2rows(p0, p1, 3),
                cx[3],
            );
        } else if six_x {
            acc = L::acc_mul_add2(
                acc,
                S::load_2rows(p0, p1, 1),
                cx[1],
                S::load_2rows(p0, p1, 2),
                cx[2],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_2rows(p0, p1, 3),
                cx[3],
                S::load_2rows(p0, p1, 4),
                cx[4],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_2rows(p0, p1, 5),
                cx[5],
                S::load_2rows(p0, p1, 6),
                cx[6],
            );
        } else {
            acc = L::acc_mul_add2(
                acc,
                S::load_2rows(p0, p1, 0),
                cx[0],
                S::load_2rows(p0, p1, 1),
                cx[1],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_2rows(p0, p1, 2),
                cx[2],
                S::load_2rows(p0, p1, 3),
                cx[3],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_2rows(p0, p1, 4),
                cx[4],
                S::load_2rows(p0, p1, 5),
                cx[5],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_2rows(p0, p1, 6),
                cx[6],
                S::load_2rows(p0, p1, 7),
                cx[7],
            );
        }
    }
    L::acc_round_shift_narrow(acc, 0, shift1)
}

#[inline(always)]
pub(super) unsafe fn horiz_ptr_2rows<
    const N: usize,
    S: SimdSample,
    L: I16FilterLanes + I16Pairs,
>(
    p0: *const S,
    p1: *const S,
    six_x: bool,
    tx: &[L; 4],
    cx: &[i16; N],
    shift1: u32,
) -> L {
    if !L::FAST_PAIR_DOT {
        // SAFETY: caller validated `p0` and `p1` cover `L::LANES / 2 + N - 1` samples.
        return unsafe { horiz_2rows_acc::<N, S, L>(p0, p1, six_x, cx, shift1) };
    }
    // SAFETY: caller validated `p0` and `p1` cover `L::LANES / 2 + N - 1` samples.
    let (even, odd) = unsafe {
        if N == 4 {
            let e = S::load_2rows::<L>(p0, p1, 0)
                .pair_dot(tx[0])
                .add(S::load_2rows::<L>(p0, p1, 2).pair_dot(tx[1]));
            let o = S::load_2rows::<L>(p0, p1, 1)
                .pair_dot(tx[0])
                .add(S::load_2rows::<L>(p0, p1, 3).pair_dot(tx[1]));
            (e, o)
        } else if six_x {
            let e = S::load_2rows::<L>(p0, p1, 1)
                .pair_dot(tx[0])
                .add(S::load_2rows::<L>(p0, p1, 3).pair_dot(tx[1]))
                .add(S::load_2rows::<L>(p0, p1, 5).pair_dot(tx[2]));
            let o = S::load_2rows::<L>(p0, p1, 2)
                .pair_dot(tx[0])
                .add(S::load_2rows::<L>(p0, p1, 4).pair_dot(tx[1]))
                .add(S::load_2rows::<L>(p0, p1, 6).pair_dot(tx[2]));
            (e, o)
        } else {
            let e = S::load_2rows::<L>(p0, p1, 0)
                .pair_dot(tx[0])
                .add(S::load_2rows::<L>(p0, p1, 2).pair_dot(tx[1]))
                .add(S::load_2rows::<L>(p0, p1, 4).pair_dot(tx[2]))
                .add(S::load_2rows::<L>(p0, p1, 6).pair_dot(tx[3]));
            let o = S::load_2rows::<L>(p0, p1, 1)
                .pair_dot(tx[0])
                .add(S::load_2rows::<L>(p0, p1, 3).pair_dot(tx[1]))
                .add(S::load_2rows::<L>(p0, p1, 5).pair_dot(tx[2]))
                .add(S::load_2rows::<L>(p0, p1, 7).pair_dot(tx[3]));
            (e, o)
        }
    };
    if shift1 == 0 {
        L::interleave_pairs(even, odd)
    } else {
        L::interleave_pairs(even.sra(shift1), odd.sra(shift1))
    }
}

#[inline(always)]
unsafe fn horiz_4rows_acc<const N: usize, S: SimdSample, L: I16FilterLanes>(
    r: [*const S; 4],
    six_x: bool,
    cx: &[i16; N],
    shift1: u32,
) -> L {
    let mut acc = L::acc_zero();
    // SAFETY: caller validated each `r[k]` covers `L::LANES / 4 + N - 1` samples.
    unsafe {
        if N == 4 {
            acc = L::acc_mul_add2(acc, S::load_4rows(r, 0), cx[0], S::load_4rows(r, 1), cx[1]);
            acc = L::acc_mul_add2(acc, S::load_4rows(r, 2), cx[2], S::load_4rows(r, 3), cx[3]);
        } else if six_x {
            acc = L::acc_mul_add2(acc, S::load_4rows(r, 1), cx[1], S::load_4rows(r, 2), cx[2]);
            acc = L::acc_mul_add2(acc, S::load_4rows(r, 3), cx[3], S::load_4rows(r, 4), cx[4]);
            acc = L::acc_mul_add2(acc, S::load_4rows(r, 5), cx[5], S::load_4rows(r, 6), cx[6]);
        } else {
            acc = L::acc_mul_add2(acc, S::load_4rows(r, 0), cx[0], S::load_4rows(r, 1), cx[1]);
            acc = L::acc_mul_add2(acc, S::load_4rows(r, 2), cx[2], S::load_4rows(r, 3), cx[3]);
            acc = L::acc_mul_add2(acc, S::load_4rows(r, 4), cx[4], S::load_4rows(r, 5), cx[5]);
            acc = L::acc_mul_add2(acc, S::load_4rows(r, 6), cx[6], S::load_4rows(r, 7), cx[7]);
        }
    }
    L::acc_round_shift_narrow(acc, 0, shift1)
}

#[inline(always)]
pub(super) unsafe fn horiz_ptr_4rows<
    const N: usize,
    S: SimdSample,
    L: I16FilterLanes + I16Pairs,
>(
    r: [*const S; 4],
    six_x: bool,
    tx: &[L; 4],
    cx: &[i16; N],
    shift1: u32,
) -> L {
    if !L::FAST_PAIR_DOT {
        // SAFETY: caller validated each `r[k]` covers `L::LANES / 4 + N - 1` samples.
        return unsafe { horiz_4rows_acc::<N, S, L>(r, six_x, cx, shift1) };
    }
    // SAFETY: caller validated each `r[k]` covers `L::LANES / 4 + N - 1` samples.
    let (even, odd) = unsafe {
        if N == 4 {
            let e = S::load_4rows::<L>(r, 0)
                .pair_dot(tx[0])
                .add(S::load_4rows::<L>(r, 2).pair_dot(tx[1]));
            let o = S::load_4rows::<L>(r, 1)
                .pair_dot(tx[0])
                .add(S::load_4rows::<L>(r, 3).pair_dot(tx[1]));
            (e, o)
        } else if six_x {
            let e = S::load_4rows::<L>(r, 1)
                .pair_dot(tx[0])
                .add(S::load_4rows::<L>(r, 3).pair_dot(tx[1]))
                .add(S::load_4rows::<L>(r, 5).pair_dot(tx[2]));
            let o = S::load_4rows::<L>(r, 2)
                .pair_dot(tx[0])
                .add(S::load_4rows::<L>(r, 4).pair_dot(tx[1]))
                .add(S::load_4rows::<L>(r, 6).pair_dot(tx[2]));
            (e, o)
        } else {
            let e = S::load_4rows::<L>(r, 0)
                .pair_dot(tx[0])
                .add(S::load_4rows::<L>(r, 2).pair_dot(tx[1]))
                .add(S::load_4rows::<L>(r, 4).pair_dot(tx[2]))
                .add(S::load_4rows::<L>(r, 6).pair_dot(tx[3]));
            let o = S::load_4rows::<L>(r, 1)
                .pair_dot(tx[0])
                .add(S::load_4rows::<L>(r, 3).pair_dot(tx[1]))
                .add(S::load_4rows::<L>(r, 5).pair_dot(tx[2]))
                .add(S::load_4rows::<L>(r, 7).pair_dot(tx[3]));
            (e, o)
        }
    };
    if shift1 == 0 {
        L::interleave_pairs(even, odd)
    } else {
        L::interleave_pairs(even.sra(shift1), odd.sra(shift1))
    }
}

#[inline(always)]
pub(in crate::mc) fn vert_u16_vec_round<const N: usize, L: I16Lanes>(
    rows: &[&[u16]; N],
    x: usize,
    cy: &[i16; N],
    round: i32,
    shift: u32,
) -> L {
    let mut acc = L::acc_zero();
    if N == 4 {
        acc = L::acc_mul_add2(
            acc,
            L::load_u16(&rows[0][x..]),
            cy[0],
            L::load_u16(&rows[1][x..]),
            cy[1],
        );
        acc = L::acc_mul_add2(
            acc,
            L::load_u16(&rows[2][x..]),
            cy[2],
            L::load_u16(&rows[3][x..]),
            cy[3],
        );
    } else if cy[0] == 0 && cy[7] == 0 {
        acc = L::acc_mul_add2(
            acc,
            L::load_u16(&rows[1][x..]),
            cy[1],
            L::load_u16(&rows[2][x..]),
            cy[2],
        );
        acc = L::acc_mul_add2(
            acc,
            L::load_u16(&rows[3][x..]),
            cy[3],
            L::load_u16(&rows[4][x..]),
            cy[4],
        );
        acc = L::acc_mul_add2(
            acc,
            L::load_u16(&rows[5][x..]),
            cy[5],
            L::load_u16(&rows[6][x..]),
            cy[6],
        );
    } else {
        acc = L::acc_mul_add2(
            acc,
            L::load_u16(&rows[0][x..]),
            cy[0],
            L::load_u16(&rows[1][x..]),
            cy[1],
        );
        acc = L::acc_mul_add2(
            acc,
            L::load_u16(&rows[2][x..]),
            cy[2],
            L::load_u16(&rows[3][x..]),
            cy[3],
        );
        acc = L::acc_mul_add2(
            acc,
            L::load_u16(&rows[4][x..]),
            cy[4],
            L::load_u16(&rows[5][x..]),
            cy[5],
        );
        acc = L::acc_mul_add2(
            acc,
            L::load_u16(&rows[6][x..]),
            cy[6],
            L::load_u16(&rows[7][x..]),
            cy[7],
        );
    }
    L::acc_round_shift_narrow(acc, round, shift)
}

#[inline(always)]
pub(in crate::mc) fn vert_i16_vec<const N: usize, L: I16Lanes>(
    rows: &[&[i16]; N],
    x: usize,
    cy: &[i16; N],
) -> L {
    let mut acc = L::acc_zero();
    if N == 4 {
        acc = L::acc_mul_add2(
            acc,
            L::load(&rows[0][x..]),
            cy[0],
            L::load(&rows[1][x..]),
            cy[1],
        );
        acc = L::acc_mul_add2(
            acc,
            L::load(&rows[2][x..]),
            cy[2],
            L::load(&rows[3][x..]),
            cy[3],
        );
    } else if cy[0] == 0 && cy[7] == 0 {
        acc = L::acc_mul_add2(
            acc,
            L::load(&rows[1][x..]),
            cy[1],
            L::load(&rows[2][x..]),
            cy[2],
        );
        acc = L::acc_mul_add2(
            acc,
            L::load(&rows[3][x..]),
            cy[3],
            L::load(&rows[4][x..]),
            cy[4],
        );
        acc = L::acc_mul_add2(
            acc,
            L::load(&rows[5][x..]),
            cy[5],
            L::load(&rows[6][x..]),
            cy[6],
        );
    } else {
        acc = L::acc_mul_add2(
            acc,
            L::load(&rows[0][x..]),
            cy[0],
            L::load(&rows[1][x..]),
            cy[1],
        );
        acc = L::acc_mul_add2(
            acc,
            L::load(&rows[2][x..]),
            cy[2],
            L::load(&rows[3][x..]),
            cy[3],
        );
        acc = L::acc_mul_add2(
            acc,
            L::load(&rows[4][x..]),
            cy[4],
            L::load(&rows[5][x..]),
            cy[5],
        );
        acc = L::acc_mul_add2(
            acc,
            L::load(&rows[6][x..]),
            cy[6],
            L::load(&rows[7][x..]),
            cy[7],
        );
    }
    L::acc_round_shift_narrow(acc, BIAS_PRE_SHIFT, SECOND_PASS_SHIFT).add(L::splat(BIAS))
}

#[inline(always)]
pub(super) unsafe fn vert_ptr_vec<const N: usize, S: SimdSample, L: I16Lanes>(
    base: *const S,
    w: usize,
    six_tap: bool,
    cy: &[i16; N],
    scale: OutScale,
) -> L {
    let mut acc = L::acc_zero();
    // SAFETY: caller validated `base` across the active rows of `w` stride.
    unsafe {
        if N == 4 {
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(base),
                cy[0],
                S::load_lanes::<L>(base.add(w)),
                cy[1],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(base.add(2 * w)),
                cy[2],
                S::load_lanes::<L>(base.add(3 * w)),
                cy[3],
            );
        } else if six_tap {
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(base),
                cy[1],
                S::load_lanes::<L>(base.add(w)),
                cy[2],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(base.add(2 * w)),
                cy[3],
                S::load_lanes::<L>(base.add(3 * w)),
                cy[4],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(base.add(4 * w)),
                cy[5],
                S::load_lanes::<L>(base.add(5 * w)),
                cy[6],
            );
        } else {
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(base),
                cy[0],
                S::load_lanes::<L>(base.add(w)),
                cy[1],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(base.add(2 * w)),
                cy[2],
                S::load_lanes::<L>(base.add(3 * w)),
                cy[3],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(base.add(4 * w)),
                cy[4],
                S::load_lanes::<L>(base.add(5 * w)),
                cy[5],
            );
            acc = L::acc_mul_add2(
                acc,
                S::load_lanes::<L>(base.add(6 * w)),
                cy[6],
                S::load_lanes::<L>(base.add(7 * w)),
                cy[7],
            );
        }
    }
    finish_acc::<L>(acc, scale)
}

#[inline(always)]
pub(super) fn vert_regs_4_pre<L: I16FilterLanes>(
    r: [L; 4],
    ty: &[[L; 2]; 4],
    scale: OutScale,
) -> L {
    let mut acc = L::acc_zero();
    acc = L::acc_alf_linear_pair(acc, r[0], r[1], ty[0]);
    acc = L::acc_alf_linear_pair(acc, r[2], r[3], ty[1]);
    finish_acc::<L>(acc, scale)
}

#[inline(always)]
pub(super) fn vert_regs_6_pre<L: I16FilterLanes>(
    r: [L; 6],
    ty: &[[L; 2]; 4],
    scale: OutScale,
) -> L {
    let mut acc = L::acc_zero();
    acc = L::acc_alf_linear_pair(acc, r[0], r[1], ty[0]);
    acc = L::acc_alf_linear_pair(acc, r[2], r[3], ty[1]);
    acc = L::acc_alf_linear_pair(acc, r[4], r[5], ty[2]);
    finish_acc::<L>(acc, scale)
}

#[inline(always)]
pub(super) fn vert_regs_8_pre<L: I16FilterLanes>(
    r: [L; 8],
    ty: &[[L; 2]; 4],
    scale: OutScale,
) -> L {
    let mut acc = L::acc_zero();
    acc = L::acc_alf_linear_pair(acc, r[0], r[1], ty[0]);
    acc = L::acc_alf_linear_pair(acc, r[2], r[3], ty[1]);
    acc = L::acc_alf_linear_pair(acc, r[4], r[5], ty[2]);
    acc = L::acc_alf_linear_pair(acc, r[6], r[7], ty[3]);
    finish_acc::<L>(acc, scale)
}
