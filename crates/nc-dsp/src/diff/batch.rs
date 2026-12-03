//! Joint bilinear residual statistics for groups of four candidate vectors.

#![allow(clippy::inline_always)] // Inlined into the ISA-specific wrappers.

use super::{Variance, generic::bilinear_blend};
use crate::simd::I16Lanes;

/// Each candidate supplies its validated byte offset and its horizontal and
/// vertical phases in eighths of a sample.
pub(crate) type Kernel =
    unsafe fn(&[u8], usize, &[u8], usize, usize, [(usize, usize, usize); 4]) -> [Variance; 4];

/// Enable the selected vector implementation around the shared row loop.
macro_rules! kernels {
    ($isa:literal, $narrow:ty, $wide:ty) => {
        super::batch::kernels!(@one batch8, $isa, $narrow, 8);
        super::batch::kernels!(@one batch16, $isa, $wide, 16);
    };
    (@one $name:ident, $isa:literal, $v:ty, $w:literal) => {
        #[target_feature(enable = $isa)]
        unsafe fn $name(src: &[u8], ss: usize, rf: &[u8], rs: usize, height: usize, taps: [(usize, usize, usize); 4]) -> [Variance; 4] {
            // SAFETY: dispatch validated all four windows and the source.
            unsafe { super::batch::measure::<$v, $w>(src, ss, rf, rs, height, taps) }
        }
    };
}
pub(super) use kernels;

type Taps = [(usize, usize, usize); 4];

/// Storage offsets (already checked in dispatch) identify the shared rows.
enum Cross {
    Whole { centre: usize, phase: usize },
    Horizontal { centre: usize, half_step: bool },
    Vertical { centre: usize, half_step: bool },
    Independent,
}

fn shape(taps: Taps, stride: usize) -> Cross {
    let [
        (left, lx, ly),
        (right, rx, ry),
        (above, ax, ay),
        (below, bx, by),
    ] = taps;
    let adjacent_rows = above.checked_add(stride) == Some(below);
    let adjacent_columns = left.checked_add(1) == Some(right);
    match (lx, ly, rx, ry, ax, ay, bx, by) {
        (2, 0, 6, 0, 4, 6, 4, 2) if adjacent_rows && left == below && right == below => {
            Cross::Horizontal {
                centre: below,
                half_step: false,
            }
        }
        (0, 0, 0, 0, 4, 4, 4, 4) if adjacent_rows && adjacent_columns && left == below => {
            Cross::Horizontal {
                centre: below,
                half_step: true,
            }
        }
        (6, 4, 2, 4, 0, 2, 0, 6) if adjacent_columns && above == right && below == right => {
            Cross::Vertical {
                centre: right,
                half_step: false,
            }
        }
        (4, 4, 4, 4, 0, 0, 0, 0) if adjacent_columns && adjacent_rows && above == right => {
            Cross::Vertical {
                centre: right,
                half_step: true,
            }
        }
        (_, 0, _, 0, 0, _, 0, _)
            if adjacent_columns
                && adjacent_rows
                && right == below
                && lx + rx == 8
                && lx == ay
                && rx == by =>
        {
            Cross::Whole {
                centre: right,
                phase: rx,
            }
        }
        _ => Cross::Independent,
    }
}

#[inline(always)]
fn half<V: I16Lanes>(a: V, b: V) -> V {
    a.add(b).add(V::splat(1)).sra(1)
}

#[inline(always)]
fn quarter<V: I16Lanes>(a: V, b: V) -> V {
    bilinear_blend(a, b, V::splat(1 << 13))
}

/// A cross around a horizontal half-sample. Both vertical neighbours reuse
/// the same rounded horizontal half-samples from three consecutive rows.
#[inline(always)]
fn horizontal<V: I16Lanes, const HALF: bool>(
    base: usize,
    stride: usize,
    height: usize,
    load: impl Fn(usize) -> V,
    mut update: impl FnMut(usize, [V; 4]),
) {
    let pair = |pos| (load(pos), load(pos + 1));
    let (left, right) = pair(base - stride);
    let mut top = half(left, right);
    let (mut left, mut right) = pair(base);
    let mut mid = half(left, right);
    for y in 0..height {
        let (next_left, next_right) = pair(base + (y + 1) * stride);
        let bottom = half(next_left, next_right);
        let pred = if HALF {
            [left, right, half(top, mid), half(mid, bottom)]
        } else {
            [
                quarter(left, right),
                quarter(right, left),
                quarter(mid, top),
                quarter(mid, bottom),
            ]
        };
        update(y, pred);
        (top, mid, left, right) = (mid, bottom, next_left, next_right);
    }
}

/// For a vertical half-sample the horizontal pass must still round first.
/// Carry both horizontally interpolated neighbours into the next output row.
#[inline(always)]
fn vertical<V: I16Lanes, const HALF: bool>(
    base: usize,
    rs: usize,
    h: usize,
    load: impl Fn(usize) -> V,
    mut update: impl FnMut(usize, [V; 4]),
) {
    let row = |pos| {
        let mid = load(pos);
        let (l, r) = (load(pos - 1), load(pos + 1));
        if HALF {
            (mid, half(mid, l), half(mid, r))
        } else {
            (mid, quarter(mid, l), quarter(mid, r))
        }
    };
    let mut upper = row(base);
    for y in 0..h {
        let lower = row(base + (y + 1) * rs);
        let (a, b) = if HALF {
            (upper.0, lower.0)
        } else {
            (quarter(upper.0, lower.0), quarter(lower.0, upper.0))
        };
        update(y, [half(upper.1, lower.1), half(upper.2, lower.2), a, b]);
        upper = lower;
    }
}

#[inline(always)]
fn independent<V: I16Lanes>(
    taps: Taps,
    rs: usize,
    h: usize,
    load: impl Fn(usize) -> V,
    mut update: impl FnMut(usize, [V; 4]),
) {
    let weight = |phase: usize| V::splat((phase << 12) as i16);
    let wx = taps.map(|(_, fx, _)| weight(fx));
    let wy = taps.map(|(_, _, fy)| weight(fy));
    let horizontal = |i: usize, row: usize| {
        let pos = taps[i].0 + row * rs;
        bilinear_blend(load(pos), load(pos + 1), wx[i])
    };
    let mut previous = core::array::from_fn::<_, 4, _>(|i| horizontal(i, 0));
    for y in 0..h {
        let next = core::array::from_fn(|i| horizontal(i, y + 1));
        update(
            y,
            core::array::from_fn(|i| bilinear_blend(previous[i], next[i], wy[i])),
        );
        previous = next;
    }
}

/// Squares widen immediately. Each sum lane holds at most 2 * 64 signed
/// byte differences, which fit i16 even for a rectangular block.
#[inline(always)]
pub(super) unsafe fn measure<V: I16Lanes, const W: usize>(
    src: &[u8],
    ss: usize,
    rf: &[u8],
    rs: usize,
    height: usize,
    taps: Taps,
) -> [Variance; 4] {
    let mut sums = [V::splat(0); 4];
    let mut squares = [V::acc_zero(); 4];
    let shape = shape(taps, rs);
    for col in (0..W).step_by(V::LANES) {
        // SAFETY: dispatch checked every (W+1) by (height+1) window
        // and the W by height source. W is divisible by V::LANES.
        let load = |i| unsafe { V::load_u8_at(rf.as_ptr().add(i + col)) };
        let mut update = |y, preds: [V; 4]| {
            // SAFETY: each traversal emits one result per validated source row.
            let source = unsafe { V::load_u8_at(src.as_ptr().add(y * ss + col)) };
            for (i, pred) in preds.into_iter().enumerate() {
                let diff = source.sub(pred);
                sums[i] = sums[i].add(diff);
                squares[i] = V::acc_add_sq(squares[i], diff);
            }
        };
        match shape {
            Cross::Whole { centre, phase } => {
                let weight = V::splat((phase << 12) as i16);
                let mut top = load(centre - rs);
                let mut mid = load(centre);
                for y in 0..height {
                    let pos = centre + y * rs;
                    let bottom = load(pos + rs);
                    update(
                        y,
                        [load(pos - 1), load(pos + 1), top, bottom]
                            .map(|v| bilinear_blend(mid, v, weight)),
                    );
                    top = mid;
                    mid = bottom;
                }
            }
            Cross::Horizontal {
                centre,
                half_step: true,
            } => horizontal::<V, true>(centre, rs, height, load, update),
            Cross::Horizontal {
                centre,
                half_step: false,
            } => horizontal::<V, false>(centre, rs, height, load, update),
            Cross::Vertical {
                centre,
                half_step: true,
            } => vertical::<V, true>(centre, rs, height, load, update),
            Cross::Vertical {
                centre,
                half_step: false,
            } => vertical::<V, false>(centre, rs, height, load, update),
            Cross::Independent => independent(taps, rs, height, load, update),
        }
    }
    core::array::from_fn(|i| Variance {
        sum: V::acc_sum(V::acc_add(V::acc_zero(), sums[i])) as i32,
        sse: V::acc_sum(squares[i]) as u32,
    })
}
