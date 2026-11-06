//! Prediction generic over [`I16Lanes`]: `V::LANES` output samples of a row
//! per step.
//!
//! - AV1 taps are halved (module docs), so the rounding shifts are one less:
//!   horizontal `(sum + 2) >> 2`, vertical `(sum + 512) >> 10`, and the
//!   single-pass forms `((x + 2) >> 2 + 8) >> 4` and `(y + 32) >> 6`.
//! - HEVC sums stay below `2^15` horizontally (at most `112 * 255`); the
//!   2-D form `((v >> 6) + 32) >> 6` equals `(v + 2048) >> 12`.
//! - H.264 half-sample sums stay below `2^15` (at most `52 * 255`); the
//!   centre sample `j` filters them again in 32 bits.
//!
//! The functions are `unsafe` only because `V`'s instructions need its ISA
//! (see the `simd` module docs).

#![allow(clippy::inline_always)]

use super::{H264_TAPS, TAP_CENTRE, TAPS, av1_filter, halved};
use crate::simd::I16Lanes;

/// AV1 prediction of a `w`x`h` block from its window (module contract).
///
/// # Safety
///
/// `V`'s ISA must be available.
#[inline(always)]
pub(crate) unsafe fn av1_convolve<V: I16Lanes>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    w: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
) {
    let fx = halved(av1_filter(w, frac_x));
    let fy = halved(av1_filter(h, frac_y));
    match (frac_x, frac_y) {
        (0, 0) => {
            for r in 0..h {
                let from = (r + TAP_CENTRE) * src_stride + TAP_CENTRE;
                dst[r * dst_stride..r * dst_stride + w].copy_from_slice(&src[from..from + w]);
            }
        }
        (_, 0) => {
            for r in 0..h {
                let row = &src[(r + TAP_CENTRE) * src_stride..];
                for c0 in (0..w).step_by(V::LANES) {
                    let sum = filter_row::<V>(row, c0, &fx);
                    let first = sum.add(V::splat(2)).sra(2);
                    first
                        .add(V::splat(8))
                        .sra(4)
                        .store_u8_sat(&mut dst[r * dst_stride + c0..]);
                }
            }
        }
        (0, _) => {
            for r in 0..h {
                for c0 in (0..w).step_by(V::LANES) {
                    let mut sum = V::splat(0);
                    for (t, &tap) in fy.iter().enumerate() {
                        let s = V::load_u8(&src[(r + t) * src_stride + c0 + TAP_CENTRE..]);
                        sum = sum.add(s.mul(V::splat(tap)));
                    }
                    sum.add(V::splat(32))
                        .sra(6)
                        .store_u8_sat(&mut dst[r * dst_stride + c0..]);
                }
            }
        }
        _ => separable_2d::<V, TAPS>(
            src,
            src_stride,
            dst,
            dst_stride,
            w,
            h,
            &fx,
            &fy,
            (2, 2),
            (512, 10),
        ),
    }
}

/// Two-pass filter of a `w`x`h` block: horizontal sums rounded by
/// `first = (round, shift)` (no rounding when `shift` is 0), then the
/// vertical filter in 32 bits, rounded by `last` and clipped to 8 bits. Each
/// column of `V::LANES` outputs keeps a rolling window of its last
/// `fy.len()` horizontally filtered rows in registers, so no scratch buffer
/// is cleared or written per call.
///
/// `N` (the tap count) is a constant so that the window is a fixed set of
/// registers and every tap loop unrolls.
#[inline(always)]
fn separable_2d<V: I16Lanes, const N: usize>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    w: usize,
    h: usize,
    fx: &[i16; N],
    fy: &[i16; N],
    (first_round, first_shift): (i16, u32),
    (last_round, last_shift): (i32, u32),
) {
    let first = (first_round, first_shift);
    for c0 in (0..w).step_by(V::LANES) {
        let mut window = [V::splat(0); N];
        for (t, row) in window.iter_mut().enumerate().take(N - 1) {
            *row = first_pass::<V>(&src[t * src_stride..], c0, fx, first);
        }
        for r in 0..h {
            let last = &src[(r + N - 1) * src_stride..];
            window[N - 1] = first_pass::<V>(last, c0, fx, first);
            let mut acc = V::acc_zero();
            // Every filter here has an even number of taps (8 or 4).
            for t in (0..N).step_by(2) {
                acc = V::acc_mul_add2(acc, window[t], fy[t], window[t + 1], fy[t + 1]);
            }
            let out = &mut dst[r * dst_stride + c0..];
            V::acc_round_shift_store_u8(acc, last_round, last_shift, out);
            window.copy_within(1.., 0);
        }
    }
}

/// HEVC prediction (luma `fL` or chroma `fC`, `taps.len()` = 8 or 4) of a
/// `w`x`h` block.
///
/// # Safety
///
/// `V`'s ISA must be available.
#[inline(always)]
pub(crate) unsafe fn hevc<V: I16Lanes, const N: usize>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    w: usize,
    h: usize,
    fx: &[i16; N],
    fy: &[i16; N],
    (frac_x, frac_y): (usize, usize),
) {
    let centre = N / 2 - 1;
    match (frac_x, frac_y) {
        (0, 0) => {
            for r in 0..h {
                let from = (r + centre) * src_stride + centre;
                dst[r * dst_stride..r * dst_stride + w].copy_from_slice(&src[from..from + w]);
            }
        }
        (_, 0) => {
            for r in 0..h {
                let row = &src[(r + centre) * src_stride..];
                for c0 in (0..w).step_by(V::LANES) {
                    filter_row::<V>(row, c0, fx)
                        .add(V::splat(32))
                        .sra(6)
                        .store_u8_sat(&mut dst[r * dst_stride + c0..]);
                }
            }
        }
        (0, _) => {
            for r in 0..h {
                for c0 in (0..w).step_by(V::LANES) {
                    let mut sum = V::splat(0);
                    for (t, &tap) in fy.iter().enumerate() {
                        let s = V::load_u8(&src[(r + t) * src_stride + c0 + centre..]);
                        sum = sum.add(s.mul(V::splat(tap)));
                    }
                    sum.add(V::splat(32))
                        .sra(6)
                        .store_u8_sat(&mut dst[r * dst_stride + c0..]);
                }
            }
        }
        _ => separable_2d::<V, N>(
            src,
            src_stride,
            dst,
            dst_stride,
            w,
            h,
            fx,
            fy,
            (0, 0),
            (2048, 12),
        ),
    }
}

/// One horizontally filtered row of `V::LANES` samples, rounded by
/// `(round, shift)` unless `shift` is 0.
#[inline(always)]
fn first_pass<V: I16Lanes>(row: &[u8], c0: usize, taps: &[i16], (round, shift): (i16, u32)) -> V {
    let sum = filter_row::<V>(row, c0, taps);
    if shift == 0 {
        sum
    } else {
        sum.add(V::splat(round)).sra(shift)
    }
}

/// Unrounded filter sum of `V::LANES` outputs from column `c0` of a row.
#[inline(always)]
fn filter_row<V: I16Lanes>(row: &[u8], c0: usize, taps: &[i16]) -> V {
    let mut sum = V::splat(0);
    for (t, &tap) in taps.iter().enumerate() {
        sum = sum.add(V::load_u8(&row[c0 + t..]).mul(V::splat(tap)));
    }
    sum
}

/// H.264 luma prediction of a `w`x`h` block (window 2 up, 2 left). The
/// centre sample `j` filters a rolling window of six unrounded horizontal
/// sums per column of outputs, kept in registers.
///
/// # Safety
///
/// `V`'s ISA must be available.
#[inline(always)]
pub(crate) unsafe fn h264_luma<V: I16Lanes>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    w: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
) {
    // One-dimensional positions have their own loops (each row read once,
    // no per-row position dispatch): most predictions are full-sample,
    // horizontal-only or vertical-only.
    match (frac_x, frac_y) {
        (0, 0) => return h264_luma_copy(src, src_stride, dst, dst_stride, w, h),
        (_, 0) => return h264_luma_horizontal::<V>(src, src_stride, dst, dst_stride, w, h, frac_x),
        (0, _) => return h264_luma_vertical::<V>(src, src_stride, dst, dst_stride, w, h, frac_y),
        _ => {}
    }
    let needs_centre = frac_x == 2 && frac_y != 0 || frac_y == 2 && frac_x != 0;
    for c0 in (0..w).step_by(V::LANES) {
        let mut sums = [V::splat(0); 6];
        if needs_centre {
            for (t, sum) in sums.iter_mut().enumerate().take(5) {
                *sum = filter_row::<V>(&src[t * src_stride..], c0, &H264_TAPS);
            }
        }
        for r in 0..h {
            let j = if needs_centre {
                sums[5] = filter_row::<V>(&src[(r + 5) * src_stride..], c0, &H264_TAPS);
                let value = centre::<V>(&sums);
                sums.copy_within(1..6, 0);
                value
            } else {
                V::splat(0)
            };
            let at = Window {
                src,
                stride: src_stride,
                r,
                c0,
            };
            let value = match (frac_x, frac_y) {
                (0, 0) => at.g::<V>(0, 0),
                (1, 0) => avg(at.g::<V>(0, 0), at.b::<V>(0)),
                (2, 0) => at.b::<V>(0),
                (3, 0) => avg(at.g::<V>(1, 0), at.b::<V>(0)),
                (0, 1) => avg(at.g::<V>(0, 0), at.h::<V>(0)),
                (0, 2) => at.h::<V>(0),
                (0, 3) => avg(at.g::<V>(0, 1), at.h::<V>(0)),
                (1, 1) => avg(at.b::<V>(0), at.h::<V>(0)),
                (3, 1) => avg(at.b::<V>(0), at.h::<V>(1)),
                (1, 3) => avg(at.h::<V>(0), at.b::<V>(1)),
                (3, 3) => avg(at.h::<V>(1), at.b::<V>(1)),
                (2, 1) => avg(at.b::<V>(0), j),
                (2, 3) => avg(j, at.b::<V>(1)),
                (1, 2) => avg(at.h::<V>(0), j),
                (3, 2) => avg(j, at.h::<V>(1)),
                _ => j,
            };
            value.store_u8_sat(&mut dst[r * dst_stride + c0..]);
        }
    }
}

/// H.264 luma at a full-sample position: a copy of the window's centre.
#[inline(always)]
fn h264_luma_copy(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    w: usize,
    h: usize,
) {
    for r in 0..h {
        let from = (r + 2) * src_stride + 2;
        dst[r * dst_stride..r * dst_stride + w].copy_from_slice(&src[from..from + w]);
    }
}

/// H.264 luma at `(frac_x, 0)`, `frac_x` 1..=3: the horizontal half sample
/// `b`, averaged with `G` (1) or its right neighbour (3).
#[inline(always)]
fn h264_luma_horizontal<V: I16Lanes>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    w: usize,
    h: usize,
    frac_x: usize,
) {
    for r in 0..h {
        let row = &src[(r + 2) * src_stride..(r + 2) * src_stride + w + 5];
        let out = &mut dst[r * dst_stride..r * dst_stride + w];
        for c0 in (0..w).step_by(V::LANES) {
            let b = half(filter_row::<V>(row, c0, &H264_TAPS));
            let value = match frac_x {
                1 => avg(V::load_u8(&row[c0 + 2..]), b),
                3 => avg(V::load_u8(&row[c0 + 3..]), b),
                _ => b,
            };
            value.store_u8_sat(&mut out[c0..]);
        }
    }
}

/// H.264 luma at `(0, frac_y)`, `frac_y` 1..=3: the vertical half sample
/// `h`, averaged with `G` (1) or the sample below it (3). A rolling window
/// of six rows per column of outputs: each source row is loaded once.
#[inline(always)]
fn h264_luma_vertical<V: I16Lanes>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    w: usize,
    h: usize,
    frac_y: usize,
) {
    for c0 in (0..w).step_by(V::LANES) {
        let col = c0 + 2;
        let load =
            |r: usize| V::load_u8(&src[r * src_stride + col..r * src_stride + col + V::LANES]);
        let mut rows: [V; 6] = core::array::from_fn(load);
        for r in 0..h {
            let mut sum = V::splat(0);
            for (row, &tap) in rows.iter().zip(&H264_TAPS) {
                sum = sum.add(row.mul(V::splat(tap)));
            }
            let half_v = half(sum);
            let value = match frac_y {
                1 => avg(rows[2], half_v),
                3 => avg(rows[3], half_v),
                _ => half_v,
            };
            value.store_u8_sat(&mut dst[r * dst_stride + c0..r * dst_stride + c0 + V::LANES]);
            if r + 1 < h {
                rows.copy_within(1..6, 0);
                rows[5] = load(r + 6);
            }
        }
    }
}

/// H.264 rounded average of two samples.
#[inline(always)]
fn avg<V: I16Lanes>(p: V, q: V) -> V {
    p.add(q).add(V::splat(1)).sra(1)
}

/// The output position (`r`, `c0`) of an H.264 luma window.
#[derive(Clone, Copy)]
struct Window<'a> {
    src: &'a [u8],
    stride: usize,
    r: usize,
    c0: usize,
}

impl Window<'_> {
    /// Integer sample `G`, or its right (`dx = 1`) / lower (`dy = 1`)
    /// neighbour.
    #[inline(always)]
    fn g<V: I16Lanes>(self, dx: usize, dy: usize) -> V {
        V::load_u8(&self.src[(self.r + 2 + dy) * self.stride + self.c0 + 2 + dx..])
    }

    /// Horizontal half sample `b` (`dy = 0`) or `s` (`dy = 1`).
    #[inline(always)]
    fn b<V: I16Lanes>(self, dy: usize) -> V {
        let row = &self.src[(self.r + 2 + dy) * self.stride..];
        half(filter_row::<V>(row, self.c0, &H264_TAPS))
    }

    /// Vertical half sample `h` (`dx = 0`) or `m` (`dx = 1`).
    #[inline(always)]
    fn h<V: I16Lanes>(self, dx: usize) -> V {
        let mut sum = V::splat(0);
        for (t, &tap) in H264_TAPS.iter().enumerate() {
            let s = V::load_u8(&self.src[(self.r + t) * self.stride + self.c0 + 2 + dx..]);
            sum = sum.add(s.mul(V::splat(tap)));
        }
        half(sum)
    }
}

/// `Clip1((sum + 16) >> 5)`: a half sample from its 6-tap sum.
#[inline(always)]
fn half<V: I16Lanes>(sum: V) -> V {
    sum.add(V::splat(16)).sra(5).clamp_u8()
}

/// Centre sample `j` from six unrounded horizontal sums, top to bottom.
#[inline(always)]
fn centre<V: I16Lanes>(sums: &[V; 6]) -> V {
    let mut acc = V::acc_zero();
    for t in (0..6).step_by(2) {
        acc = V::acc_mul_add2(acc, sums[t], H264_TAPS[t], sums[t + 1], H264_TAPS[t + 1]);
    }
    V::acc_round_shift_narrow(acc, 512, 10).clamp_u8()
}

/// H.264 chroma prediction: bilinear at eighth-sample offsets.
///
/// # Safety
///
/// `V`'s ISA must be available.
#[inline(always)]
pub(crate) unsafe fn h264_chroma<V: I16Lanes>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    w: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
) {
    // Separable form of the standard's 2-D weights (eq. 8-266): a
    // horizontal pass `(8 - dx)·A + dx·B` per row (at most 2040), then
    // `((8 - dy)·top + dy·bottom + 32) >> 6` between consecutive rows. The
    // products distribute exactly, so the result is identical, and each
    // source row is filtered once instead of twice. Rows are sliced once per
    // vector, so the loads need no further checks.
    let (dx, dy) = (frac_x as i16, frac_y as i16);
    let (wx0, wx1) = (V::splat(8 - dx), V::splat(dx));
    let (wy0, wy1) = (V::splat(8 - dy), V::splat(dy));
    let horizontal = |row: &[u8]| {
        V::load_u8(&row[..V::LANES])
            .mul(wx0)
            .add(V::load_u8(&row[1..]).mul(wx1))
    };
    let span = V::LANES + 1;
    for c0 in (0..w).step_by(V::LANES) {
        let mut top = horizontal(&src[c0..c0 + span]);
        for r in 0..h {
            let start = (r + 1) * src_stride + c0;
            let bottom = horizontal(&src[start..start + span]);
            top.mul(wy0)
                .add(bottom.mul(wy1))
                .add(V::splat(32))
                .sra(6)
                .store_u8_sat(&mut dst[r * dst_stride + c0..r * dst_stride + c0 + V::LANES]);
            top = bottom;
        }
    }
}
