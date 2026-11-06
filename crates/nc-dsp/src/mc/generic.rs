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

/// Rows of horizontally filtered samples the vertical pass reads, per row
/// of output: the block plus the taps around it. A scratch buffer of
/// `INTERMEDIATE_ROWS * w` values covers any block height (`h <= 64`).
pub(crate) const INTERMEDIATE_ROWS: usize = 64 + TAPS - 1;

/// AV1 prediction of a `w`x`h` block from its window (module contract),
/// using `intermediate` (at least `(h + 7) * w` values) as scratch. Callers
/// size the scratch per width, so small blocks do not pay for clearing a
/// 64-wide buffer.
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
    intermediate: &mut [i16],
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
                    let sum = horizontal::<V>(row, c0, &fx);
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
        _ => {
            for r in 0..h + TAPS - 1 {
                let row = &src[r * src_stride..];
                for c0 in (0..w).step_by(V::LANES) {
                    horizontal::<V>(row, c0, &fx)
                        .add(V::splat(2))
                        .sra(2)
                        .store(&mut intermediate[r * w + c0..]);
                }
            }
            for r in 0..h {
                for c0 in (0..w).step_by(V::LANES) {
                    let mut acc = V::acc_zero();
                    for (t, &tap) in fy.iter().enumerate() {
                        let im = V::load(&intermediate[(r + t) * w + c0..]);
                        acc = V::acc_mul_add(acc, im, tap);
                    }
                    V::acc_round_shift_store_u8(acc, 512, 10, &mut dst[r * dst_stride + c0..]);
                }
            }
        }
    }
}

/// Halved-tap horizontal filter sum of `V::LANES` outputs starting at
/// column `c0` of a window row (fits 16 bits: at most `92 * 255`).
#[inline(always)]
fn horizontal<V: I16Lanes>(row: &[u8], c0: usize, taps: &[i16; TAPS]) -> V {
    let mut sum = V::splat(0);
    for (t, &tap) in taps.iter().enumerate() {
        sum = sum.add(V::load_u8(&row[c0 + t..]).mul(V::splat(tap)));
    }
    sum
}

/// HEVC prediction (luma `fL` or chroma `fC`, `taps.len()` = 8 or 4) of a
/// `w`x`h` block, using `scratch` (at least `(h + taps - 1) * w` values).
///
/// # Safety
///
/// `V`'s ISA must be available.
#[inline(always)]
pub(crate) unsafe fn hevc<V: I16Lanes>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    w: usize,
    h: usize,
    fx: &[i16],
    fy: &[i16],
    (frac_x, frac_y): (usize, usize),
    scratch: &mut [i16],
) {
    let taps = fx.len();
    let centre = taps / 2 - 1;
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
        _ => {
            for r in 0..h + taps - 1 {
                let row = &src[r * src_stride..];
                for c0 in (0..w).step_by(V::LANES) {
                    filter_row::<V>(row, c0, fx).store(&mut scratch[r * w + c0..]);
                }
            }
            for r in 0..h {
                for c0 in (0..w).step_by(V::LANES) {
                    let mut acc = V::acc_zero();
                    for (t, &tap) in fy.iter().enumerate() {
                        acc = V::acc_mul_add(acc, V::load(&scratch[(r + t) * w + c0..]), tap);
                    }
                    V::acc_round_shift_store_u8(acc, 2048, 12, &mut dst[r * dst_stride + c0..]);
                }
            }
        }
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

/// H.264 luma prediction of a `w`x`h` block (window 2 up, 2 left), using
/// `scratch` (at least `(h + 5) * w` values) for the centre sample `j`.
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
    scratch: &mut [i16],
) {
    let needs_centre = frac_x == 2 && frac_y != 0 || frac_y == 2 && frac_x != 0;
    if needs_centre {
        for r in 0..h + 5 {
            let row = &src[r * src_stride..];
            for c0 in (0..w).step_by(V::LANES) {
                filter_row::<V>(row, c0, &H264_TAPS).store(&mut scratch[r * w + c0..]);
            }
        }
    }
    for r in 0..h {
        for c0 in (0..w).step_by(V::LANES) {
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
                (2, 1) => avg(at.b::<V>(0), centre::<V>(scratch, w, r, c0)),
                (2, 3) => avg(centre::<V>(scratch, w, r, c0), at.b::<V>(1)),
                (1, 2) => avg(at.h::<V>(0), centre::<V>(scratch, w, r, c0)),
                (3, 2) => avg(centre::<V>(scratch, w, r, c0), at.h::<V>(1)),
                _ => centre::<V>(scratch, w, r, c0),
            };
            value.store_u8_sat(&mut dst[r * dst_stride + c0..]);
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

/// Centre sample `j` from the unrounded horizontal sums in `scratch`.
#[inline(always)]
fn centre<V: I16Lanes>(scratch: &[i16], w: usize, r: usize, c0: usize) -> V {
    let mut acc = V::acc_zero();
    for (t, &tap) in H264_TAPS.iter().enumerate() {
        acc = V::acc_mul_add(acc, V::load(&scratch[(r + t) * w + c0..]), tap);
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
    let (dx, dy) = (frac_x as i16, frac_y as i16);
    let [wa, wb, wc, wd] = [(8 - dx) * (8 - dy), dx * (8 - dy), (8 - dx) * dy, dx * dy];
    let weights = [V::splat(wa), V::splat(wb), V::splat(wc), V::splat(wd)];
    for r in 0..h {
        let (top, bottom) = (&src[r * src_stride..], &src[(r + 1) * src_stride..]);
        for c0 in (0..w).step_by(V::LANES) {
            let sum = V::load_u8(&top[c0..])
                .mul(weights[0])
                .add(V::load_u8(&top[c0 + 1..]).mul(weights[1]))
                .add(V::load_u8(&bottom[c0..]).mul(weights[2]))
                .add(V::load_u8(&bottom[c0 + 1..]).mul(weights[3]));
            sum.add(V::splat(32))
                .sra(6)
                .store_u8_sat(&mut dst[r * dst_stride + c0..]);
        }
    }
}
