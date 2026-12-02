//! H.264 prediction generic over [`I16Lanes`]: the six-tap luma half and
//! quarter samples (horizontal, vertical and centre) and the bilinear chroma
//! filter, with their window checks.

use super::super::{
    H264_CHROMA_CLASS_CAP, H264_CHROMA_COPY, H264_CHROMA_HORIZONTAL, H264_CHROMA_VERTICAL,
    h264_slot,
};
use crate::simd::I16Lanes;
use nc_common::BitDepth;

/// H.264's six-tap `[1, -5, 20, 20, -5, 1]` filter, unrounded, of six
/// vectors, using the filter's symmetry: `(x0 + x5) - 5·(x1 + x4) +
/// 20·(x2 + x3)` (spec eq. 8-241). Three adds and two multiplies instead of
/// six multiplies and five adds; the integer result is identical, and no
/// intermediate leaves the 16-bit range for 8-bit samples (|sum| < 2^14).
#[inline(always)]
fn six_tap<V: I16Lanes>(x: [V; 6]) -> V {
    let outer = x[0].add(x[5]);
    let inner = x[1].add(x[4]);
    let centre = x[2].add(x[3]);
    outer
        .sub(inner.mul(V::splat(5)))
        .add(centre.mul(V::splat(20)))
}

/// Pixel IO for the shared six-tap scheduler. Word inputs subtract 512
/// from the implied sample origin so their unrounded sums fit i16.
pub(super) trait H264LumaSample: Copy {
    const BIAS: i16;

    /// Read or write a complete vector at the checked pixel address.
    unsafe fn load_at<V: I16Lanes>(p: *const Self) -> V;
    unsafe fn store_at<V: I16Lanes>(p: *mut Self, value: V, limit: V);
    fn clip<V: I16Lanes>(value: V, limit: V) -> V;
}

impl H264LumaSample for u8 {
    const BIAS: i16 = 0;

    #[inline(always)]
    unsafe fn load_at<V: I16Lanes>(p: *const Self) -> V {
        // SAFETY: the scheduler has checked the source footprint.
        unsafe { V::load_u8_at(p) }
    }
    #[inline(always)]
    unsafe fn store_at<V: I16Lanes>(p: *mut Self, value: V, _limit: V) {
        // SAFETY: the scheduler has checked the output footprint.
        unsafe { value.store_u8_sat_at(p) }
    }
    #[inline(always)]
    fn clip<V: I16Lanes>(value: V, _limit: V) -> V {
        value.clamp_u8()
    }
}

impl H264LumaSample for u16 {
    const BIAS: i16 = 512;

    #[inline(always)]
    unsafe fn load_at<V: I16Lanes>(p: *const Self) -> V {
        // SAFETY: the scheduler has checked V::LANES readable samples.
        unsafe { V::load_u16_at(p) }
    }
    #[inline(always)]
    unsafe fn store_at<V: I16Lanes>(p: *mut Self, value: V, limit: V) {
        // SAFETY: the scheduler has checked V::LANES writable samples.
        unsafe { Self::clip(value, limit).store_u16_at(p) };
    }
    #[inline(always)]
    fn clip<V: I16Lanes>(value: V, limit: V) -> V {
        value.max(V::splat(0)).min(limit)
    }
}

#[inline(always)]
fn centered_six_tap<T: H264LumaSample, V: I16Lanes>(samples: [V; 6]) -> V {
    // The vector doubles and products are modular. The final centered sum
    // lies in [-26614, 26582] for samples in 0..=1023.
    six_tap(samples).sub(V::splat(32 * T::BIAS))
}

/// The six-tap sum at p, two samples left of the integer position.
///
/// # Safety
/// The pointer covers `V::LANES` + 5 samples and V's ISA is enabled.
#[inline(always)]
unsafe fn six_tap_at<T: H264LumaSample, V: I16Lanes>(p: *const T) -> V {
    // SAFETY: each load covers a complete vector inside that footprint.
    unsafe {
        centered_six_tap::<T, V>([
            T::load_at(p),
            T::load_at(p.add(1)),
            T::load_at(p.add(2)),
            T::load_at(p.add(3)),
            T::load_at(p.add(4)),
            T::load_at(p.add(5)),
        ])
    }
}

/// Restore the sample origin after rounding one centered raw sum.
#[inline(always)]
fn half_unclipped<T: H264LumaSample, V: I16Lanes>(sum: V) -> V {
    sum.add(V::splat(16)).sra(5).add(V::splat(T::BIAS))
}

/// Checks the module's kernel contract for an H.264 kernel once, so the
/// row loops can run on raw pointers: the window covers `h + extra` rows of
/// `w + extra` samples at `src_stride`, and `dst` covers `h` rows of `w`.
/// [`crate::Dsp::predict`] guarantees this; the assertion makes a broken
/// caller panic instead of reading out of bounds.
#[inline(always)]
pub(crate) fn check_h264_window<T>(
    src: &[T],
    src_stride: usize,
    dst: &[T],
    dst_stride: usize,
    (w, h, extra): (usize, usize, usize),
) {
    assert!(
        crate::bounds::covers_rect(src.len(), src_stride, w + extra, h + extra)
            && crate::bounds::covers_rect(dst.len(), dst_stride, w, h),
        "H.264 prediction window or destination too small"
    );
}

/// H.264 luma prediction of a `w`x`h` block (window 2 up, 2 left). The
/// centre sample `j` filters a rolling window of six unrounded horizontal
/// sums per column of outputs, kept in registers.
///
/// The window and destination are checked once ([`check_h264_window`]); the
/// row loops then address them through raw pointers, with no per-row or
/// per-load bounds checks (`w` is a constant in each instantiation).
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
    check_h264_window(src, src_stride, dst, dst_stride, (w, h, 5));
    // SAFETY: both footprints were checked for the scheduler and V is enabled.
    unsafe {
        h264_luma_samples::<u8, V>(
            src,
            src_stride,
            dst,
            dst_stride,
            w,
            h,
            (frac_x, frac_y),
            255,
        );
    };
}

/// H.264 luma up to High 10, with exact scalar fallback outside the narrow range.
///
/// # Safety
/// V's ISA is enabled.
#[inline(always)]
pub(crate) unsafe fn h264_word_luma<V: I16Lanes, const W: usize>(
    src: &[u16],
    src_stride: usize,
    dst: &mut [u16],
    dst_stride: usize,
    h: usize,
    frac: (usize, usize),
    depth: BitDepth,
) {
    check_h264_window(src, src_stride, dst, dst_stride, (W, h, 5));
    let limit = depth.max() as u16;
    if depth.bits() > 10
        || (frac != (0, 0)
            && src.chunks(src_stride).take(h + 5).any(|row| {
                row[..W + 5]
                    .iter()
                    .copied()
                    .fold(0, |mask, word| mask | word)
                    > limit
            }))
    {
        crate::mc::scalar::h264_luma_at::<u16, W>(src, src_stride, dst, dst_stride, h, frac, depth);
        return;
    }
    // SAFETY: the same scheduler handles byte and word windows. The word
    // accumulation bounds hold for all samples admitted by the test.
    unsafe {
        h264_luma_samples::<u16, V>(src, src_stride, dst, dst_stride, W, h, frac, limit as i16);
    };
}

#[inline(always)]
unsafe fn h264_luma_samples<T: H264LumaSample, V: I16Lanes>(
    src: &[T],
    src_stride: usize,
    dst: &mut [T],
    dst_stride: usize,
    w: usize,
    h: usize,
    (frac_x, frac_y): (usize, usize),
    max_sample: i16,
) {
    let limit = V::splat(max_sample);
    let (src_ptr, dst_ptr) = (src.as_ptr(), dst.as_mut_ptr());
    // SAFETY: all pointer arithmetic below stays inside the checked area: every source access is in rows
    // `0..h + 5` at columns `0..w + 5` of the window and every store in rows
    // `0..h` at columns `0..w` of `dst`, which `check_h264_window` verified.
    unsafe {
        match (frac_x, frac_y) {
            (0, 0) => {
                for r in 0..h {
                    core::ptr::copy_nonoverlapping(
                        src_ptr.add((r + 2) * src_stride + 2),
                        dst_ptr.add(r * dst_stride),
                        w,
                    );
                }
            }
            (_, 0) => {
                // `b`, averaged with `G` (1) or its right neighbour (3).
                for r in 0..h {
                    let row = src_ptr.add((r + 2) * src_stride);
                    let out = dst_ptr.add(r * dst_stride);
                    for c0 in (0..w).step_by(V::LANES) {
                        let sum = six_tap_at::<T, V>(row.add(c0));
                        let value = match frac_x {
                            1 => avg(T::load_at(row.add(c0 + 2)), half::<T, V>(sum, limit)),
                            3 => avg(T::load_at(row.add(c0 + 3)), half::<T, V>(sum, limit)),
                            _ => half_unclipped::<T, V>(sum),
                        };
                        T::store_at(out.add(c0), value, limit);
                    }
                }
            }
            (0, _) => {
                // `h`, averaged with `G` (1) or the sample below it (3): a
                // rolling window of six rows per column of outputs.
                for c0 in (0..w).step_by(V::LANES) {
                    let col = src_ptr.add(c0 + 2);
                    let mut rows: [V; 6] = [V::splat(0); 6];
                    for (t, row) in rows.iter_mut().enumerate() {
                        *row = T::load_at(col.add(t * src_stride));
                    }
                    for r in 0..h {
                        let sum = centered_six_tap::<T, V>(rows);
                        let value = match frac_y {
                            1 => avg(rows[2], half::<T, V>(sum, limit)),
                            3 => avg(rows[3], half::<T, V>(sum, limit)),
                            _ => half_unclipped::<T, V>(sum),
                        };
                        T::store_at(dst_ptr.add(r * dst_stride + c0), value, limit);
                        if r + 1 < h {
                            rows =
                                advance_six_rows(rows, T::load_at(col.add((r + 6) * src_stride)));
                        }
                    }
                }
            }
            (2, _) => h264_luma_2d::<T, V, true, false>(
                src_ptr,
                src_stride,
                dst_ptr,
                dst_stride,
                w,
                h,
                (frac_x, frac_y),
                limit,
            ),
            (_, 2) => h264_luma_2d::<T, V, true, true>(
                src_ptr,
                src_stride,
                dst_ptr,
                dst_stride,
                w,
                h,
                (frac_x, frac_y),
                limit,
            ),
            _ => h264_luma_2d::<T, V, false, true>(
                src_ptr,
                src_stride,
                dst_ptr,
                dst_stride,
                w,
                h,
                (frac_x, frac_y),
                limit,
            ),
        }
    }
}

/// Two-dimensional positions of [`h264_luma`]. The centre uses a rolling
/// window of unrounded horizontal sums. The vertical half uses a separate
/// window of raw samples. Odd-odd positions only need one horizontal sum
/// per output, so they compute it directly.
///
/// # Safety
///
/// `V`'s ISA must be available, and `s`/`d` must satisfy
/// [`check_h264_window`] for `(w, h, 5)` (as `src_ptr`/`dst_ptr`).
#[inline(always)]
unsafe fn h264_luma_2d<T: H264LumaSample, V: I16Lanes, const CENTRE: bool, const VERTICAL: bool>(
    src_ptr: *const T,
    src_stride: usize,
    dst_ptr: *mut T,
    dst_stride: usize,
    w: usize,
    h: usize,
    (frac_x, frac_y): (usize, usize),
    limit: V,
) {
    let vertical_dx = frac_x >> 1;
    // No closures in here: they would not inherit the kernel's target
    // features (docs/ARCHITECTURE.md).
    // SAFETY: rows `0..h + 5`, columns `0..w + 5` of the window and the
    // `h`x`w` destination, as the caller guarantees.
    unsafe {
        for c0 in (0..w).step_by(V::LANES) {
            let col = src_ptr.add(c0 + 2 + vertical_dx);
            let horizontal = src_ptr.add(c0);
            let mut sums: [V; 6] = [V::splat(0); 6];
            let mut samples: [V; 6] = [V::splat(0); 6];
            for t in 0..6 {
                if CENTRE {
                    sums[t] = six_tap_at::<T, V>(horizontal.add(t * src_stride));
                }
                if VERTICAL {
                    samples[t] = T::load_at(col.add(t * src_stride));
                }
            }
            for r in 0..h {
                let value = if CENTRE {
                    let j = centre::<T, V>(&sums, limit);
                    if VERTICAL {
                        avg(j, vertical_half::<T, V>(&samples, limit))
                    } else if frac_y == 2 {
                        j
                    } else {
                        let adjacent = if frac_y == 1 { sums[2] } else { sums[3] };
                        avg(j, half::<T, V>(adjacent, limit))
                    }
                } else {
                    let sum =
                        six_tap_at::<T, V>(horizontal.add((r + 2 + (frac_y >> 1)) * src_stride));
                    avg(
                        half::<T, V>(sum, limit),
                        vertical_half::<T, V>(&samples, limit),
                    )
                };
                T::store_at(dst_ptr.add(r * dst_stride + c0), value, limit);
                if r + 1 < h {
                    if CENTRE {
                        let next = six_tap_at::<T, V>(horizontal.add((r + 6) * src_stride));
                        sums = advance_six_rows(sums, next);
                    }
                    if VERTICAL {
                        samples =
                            advance_six_rows(samples, T::load_at(col.add((r + 6) * src_stride)));
                    }
                }
            }
        }
    }
}

#[inline(always)]
fn advance_six_rows<V: Copy>(rows: [V; 6], next: V) -> [V; 6] {
    [rows[1], rows[2], rows[3], rows[4], rows[5], next]
}

/// The vertical half sample (rounded, clipped) of six rows of samples.
#[inline(always)]
fn vertical_half<T: H264LumaSample, V: I16Lanes>(rows: &[V; 6], limit: V) -> V {
    half::<T, V>(centered_six_tap::<T, V>(*rows), limit)
}

/// H.264 rounded average of two samples.
#[inline(always)]
fn avg<V: I16Lanes>(p: V, q: V) -> V {
    p.add(q).add(V::splat(1)).sra(1)
}

/// `Clip1((sum + 16) >> 5)`: a half sample from its 6-tap sum.
#[inline(always)]
fn half<T: H264LumaSample, V: I16Lanes>(sum: V, limit: V) -> V {
    T::clip(half_unclipped::<T, V>(sum), limit)
}

/// Centre sample `j` from six unrounded horizontal sums, top to bottom.
#[inline(always)]
pub(super) fn centre<T: H264LumaSample, V: I16Lanes>(sums: &[V; 6], limit: V) -> V {
    let acc = if T::BIAS == 0 {
        // The pair sums fit signed words for byte inputs.
        let outer = sums[0].add(sums[5]);
        let inner = sums[1].add(sums[4]);
        let middle = sums[2].add(sums[3]);
        let acc = V::acc_mul_add2(V::acc_zero(), outer, 1, inner, -5);
        V::acc_mul_add2(acc, middle, 20, V::splat(0), 0)
    } else {
        // For High 10, pair only after widening each centered sum.
        let acc = V::acc_mul_add2(V::acc_zero(), sums[0], 1, sums[5], 1);
        let acc = V::acc_mul_add2(acc, sums[1], -5, sums[4], -5);
        V::acc_mul_add2(acc, sums[2], 20, sums[3], 20)
    };
    T::clip(
        V::acc_round_shift_narrow(acc, 512 + 1024 * i32::from(T::BIAS), 10),
        limit,
    )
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
    // horizontal pass `(8 - dx)·A + dx·B` per row (at most 2040, one
    // byte-pair multiply-add), then `((8 - dy)·top + dy·bottom + 32) >> 6`
    // between consecutive rows. The products distribute exactly, so the
    // result is identical, and each source row is filtered once instead of
    // twice. With one offset zero the weights of the other direction are
    // 8 and 0, so the sum is 8 times a one-dimensional one and
    // `(8·s + 32) >> 6 = (s + 4) >> 3`: one pass, no second multiply; with
    // both zero the block is a copy. The window is checked once; the loops
    // run on raw pointers.
    let class = h264_slot(frac_x, frac_y, H264_CHROMA_CLASS_CAP);
    // SAFETY: forwarded.
    unsafe {
        h264_chroma_of_class::<V>(
            src, src_stride, dst, dst_stride, w, h, frac_x, frac_y, class,
        );
    }
}

/// [`h264_chroma`] of the offsets' class (`H264_CHROMA_*`, which
/// [`h264_slot`] gives): a constant `class` compiles to one path.
///
/// # Safety
///
/// `V`'s ISA must be available.
#[inline(always)]
pub(crate) unsafe fn h264_chroma_of_class<V: I16Lanes>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    w: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
    class: usize,
) {
    check_h264_window(src, src_stride, dst, dst_stride, (w, h, 1));
    // SAFETY: both windows were checked and V's ISA is enabled.
    unsafe {
        h264_chroma_samples::<u8, V>(
            src, src_stride, dst, dst_stride, w, h, frac_x, frac_y, class,
        );
    }
}

/// High 10 bilinear prediction, with scalar arithmetic for larger samples.
///
/// # Safety
///
/// V's ISA must be available.
#[inline(always)]
pub(crate) unsafe fn h264_word_chroma<V: I16Lanes, const W: usize>(
    src: &[u16],
    src_stride: usize,
    dst: &mut [u16],
    dst_stride: usize,
    h: usize,
    (frac_x, frac_y): (usize, usize),
    depth: BitDepth,
) {
    check_h264_window(src, src_stride, dst, dst_stride, (W, h, 1));
    let class = h264_slot(frac_x, frac_y, H264_CHROMA_CLASS_CAP);
    if class != H264_CHROMA_COPY
        && (depth.bits() > 10
            || src
                .chunks(src_stride)
                .take(h + 1)
                .any(|row| row[..=W].iter().copied().fold(0, |mask, word| mask | word) > 1023))
    {
        crate::mc::scalar::h264_chroma_at::<u16, W>(
            src,
            src_stride,
            dst,
            dst_stride,
            h,
            (frac_x, frac_y),
            depth,
        );
        return;
    }
    // SAFETY: both windows are valid and every fraction uses at most
    // 64*1023 + 32 = 65,504, which fits an unsigned word.
    unsafe {
        h264_chroma_samples::<u16, V>(
            src, src_stride, dst, dst_stride, W, h, frac_x, frac_y, class,
        );
    }
}

trait H264BilinearSample: Copy {
    unsafe fn weighted_pair<V: I16Lanes>(a: *const Self, b: *const Self, weight: u8) -> V;
    unsafe fn store_shifted<V: I16Lanes>(dst: *mut Self, value: V, shift: u32);
}

impl H264BilinearSample for u8 {
    #[inline(always)]
    unsafe fn weighted_pair<V: I16Lanes>(a: *const Self, b: *const Self, weight: u8) -> V {
        // SAFETY: the driver checked V::LANES readable samples at both taps.
        unsafe { V::mul_add_u8_pair_at(a, b, 8 - weight, weight) }
    }
    #[inline(always)]
    unsafe fn store_shifted<V: I16Lanes>(dst: *mut Self, value: V, shift: u32) {
        // SAFETY: the driver checked V::LANES writable samples.
        unsafe { value.sra(shift).store_u8_sat_at(dst) };
    }
}

impl H264BilinearSample for u16 {
    #[inline(always)]
    unsafe fn weighted_pair<V: I16Lanes>(a: *const Self, b: *const Self, weight: u8) -> V {
        let weight = i16::from(weight);
        // SAFETY: the driver checked V::LANES readable samples at both taps.
        unsafe {
            V::load_u16_at(a)
                .mul(V::splat(8 - weight))
                .add(V::load_u16_at(b).mul(V::splat(weight)))
        }
    }
    #[inline(always)]
    unsafe fn store_shifted<V: I16Lanes>(dst: *mut Self, value: V, shift: u32) {
        // SAFETY: the driver checked V::LANES writable samples.
        unsafe { value.srl(shift).store_u16_at(dst) };
    }
}

#[inline(always)]
unsafe fn h264_chroma_samples<T: H264BilinearSample, V: I16Lanes>(
    src: &[T],
    src_stride: usize,
    dst: &mut [T],
    dst_stride: usize,
    w: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
    class: usize,
) {
    debug_assert_eq!(class, h264_slot(frac_x, frac_y, H264_CHROMA_CLASS_CAP));
    let (src_ptr, dst_ptr) = (src.as_ptr(), dst.as_mut_ptr());
    let (dx, dy) = (frac_x as u8, frac_y as u8);
    // SAFETY: rows `0..h + 1` at columns `0..w + 1` of the window and the
    // `h`x`w` destination, verified by `check_h264_window`.
    unsafe {
        match class {
            H264_CHROMA_COPY => {
                for r in 0..h {
                    core::ptr::copy_nonoverlapping(
                        src_ptr.add(r * src_stride),
                        dst_ptr.add(r * dst_stride),
                        w,
                    );
                }
            }
            H264_CHROMA_HORIZONTAL | H264_CHROMA_VERTICAL => {
                // The second tap is the next column, or the next row.
                let (step, weight) = if class == H264_CHROMA_HORIZONTAL {
                    (1, dx)
                } else {
                    (src_stride, dy)
                };
                for r in 0..h {
                    let row = src_ptr.add(r * src_stride);
                    for c0 in (0..w).step_by(V::LANES) {
                        let a = row.add(c0);
                        let sum = T::weighted_pair::<V>(a, a.add(step), weight).add(V::splat(4));
                        T::store_shifted(dst_ptr.add(r * dst_stride + c0), sum, 3);
                    }
                }
            }
            _ => {
                let (wy0, wy1) = (V::splat(8 - i16::from(dy)), V::splat(i16::from(dy)));
                for c0 in (0..w).step_by(V::LANES) {
                    let mut top = T::weighted_pair::<V>(src_ptr.add(c0), src_ptr.add(c0 + 1), dx);
                    for r in 0..h {
                        let row = src_ptr.add((r + 1) * src_stride + c0);
                        let bottom = T::weighted_pair::<V>(row, row.add(1), dx);
                        let sum = top.mul(wy0).add(bottom.mul(wy1)).add(V::splat(32));
                        T::store_shifted(dst_ptr.add(r * dst_stride + c0), sum, 6);
                        top = bottom;
                    }
                }
            }
        }
    }
}
