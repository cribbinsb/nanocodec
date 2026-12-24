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
//! AV1 and the shared 2-D driver validate full footprints once, then use
//! the same pointer-lane access pattern as our H.264 driver. dav1d 1.5.4
//! `mc_tmpl.c` (VideoLAN/dav1d and Two Orioles, BSD-2-Clause) was reviewed
//! for separate copy/h/v paths; the filter graphs and rounding remain ours.
//!
//! The functions are `unsafe` only because `V`'s instructions need its ISA
//! (see the `simd` module docs).

#![allow(clippy::inline_always)]

#[cfg(target_arch = "aarch64")]
use super::{Av1Family, TAP_CENTRE, TAPS};
use crate::simd::I16Lanes;
mod h264;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(crate) use h264::check_h264_window;
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
pub(crate) use h264::h264_chroma_of_class;
pub(crate) use h264::{h264_chroma, h264_luma, h264_word_chroma, h264_word_luma};

/// Validate a rectangular footprint once before pointer-based lane accesses.
/// Pixel and compound outputs use the same element-count contract.
#[inline(always)]
pub(crate) fn check_plane<T>(data: &[T], stride: usize, w: usize, h: usize) {
    assert!(
        w > 0 && crate::bounds::covers_rect(data.len(), stride, w, h),
        "prediction plane footprint too small"
    );
}

/// Horizontal filter at a pointer within a validated source footprint.
///
/// # Safety
/// `row` covers `V::LANES + taps.len() - 1` bytes and V's ISA is enabled.
#[inline(always)]
unsafe fn filter_row_at<V: I16Lanes>(row: *const u8, taps: &[i16]) -> V {
    let mut sum = V::splat(0);
    for (t, &tap) in taps.iter().enumerate() {
        // SAFETY: the caller validates every tap's complete vector load.
        sum = sum.add(unsafe { V::load_u8_at(row.add(t)) }.mul(V::splat(tap)));
    }
    sum
}

/// Store compound lanes to a validated destination footprint.
#[inline(always)]
unsafe fn store_words<V: I16Lanes>(value: V, dst: *mut i16) {
    // SAFETY: the caller provides V::LANES writable words.
    value.store(unsafe { core::slice::from_raw_parts_mut(dst, V::LANES) });
}

/// AV1 prediction of a `w`x`h` block from its window (module contract)
/// with filter family `F`.
///
/// # Safety
///
/// `V`'s ISA must be available.
// x86-64 and wasm32 run `av1_avx2` and `av1_simd128` instead.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub(crate) unsafe fn av1_convolve<V: I16Lanes, F: Av1Family>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    w: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
) {
    // Families whose outer taps are identically zero (regular, smooth) keep
    // the original window origin but never load or multiply those samples.
    if F::OUTER_ZERO {
        av1_taps::<V, F, 6>(src, src_stride, dst, dst_stride, (w, h), (frac_x, frac_y));
    } else {
        av1_taps::<V, F, TAPS>(src, src_stride, dst, dst_stride, (w, h), (frac_x, frac_y));
    }
}

/// [`av1_convolve`] over the central `N` taps of each filter (`N` is 6 or
/// 8): the window's first `(8 - N) / 2` rows and columns are skipped.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn av1_taps<V: I16Lanes, F: Av1Family, const N: usize>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    (w, h): (usize, usize),
    (frac_x, frac_y): (usize, usize),
) {
    check_plane(src, src_stride, w + TAPS - 1, h + TAPS - 1);
    check_plane(dst, dst_stride, w, h);
    assert!(w.is_multiple_of(V::LANES), "partial prediction vector");
    let (input, output) = (src.as_ptr(), dst.as_mut_ptr());

    // Whole-sample vectors (most blocks of static content) copy the window
    // centre; the filter set-up below would be wasted on them.
    if (frac_x, frac_y) == (0, 0) {
        // SAFETY: both rectangles were checked above.
        unsafe {
            crate::block_copy::scalar::copy::<false>(
                &src[TAP_CENTRE * (src_stride + 1)..],
                src_stride,
                dst,
                dst_stride,
                w,
                h,
            );
        };
        return;
    }
    let lead = (TAPS - N) / 2;
    let (taps_x, taps_y) = (F::taps(w, frac_x), F::taps(h, frac_y));
    let mut fx = [0_i16; N];
    let mut fy = [0_i16; N];
    for ((x, y), (&tx, &ty)) in fx
        .iter_mut()
        .zip(&mut fy)
        .zip(taps_x[lead..].iter().zip(&taps_y[lead..]))
    {
        (*x, *y) = (tx / 2, ty / 2);
    }
    match (frac_x, frac_y) {
        (_, 0) => {
            for r in 0..h {
                // SAFETY: this complete tap row lies in the checked source footprint.
                let row = unsafe { input.add((r + TAP_CENTRE) * src_stride + lead) };
                for c0 in (0..w).step_by(V::LANES) {
                    // SAFETY: c0..c0+LANES and all N taps fit the checked row.
                    let sum = unsafe { filter_row_at::<V>(row.add(c0), &fx) };
                    let first = sum.add(V::splat(2)).sra(2);
                    // SAFETY: the checked output footprint covers this complete vector.
                    unsafe {
                        first
                            .add(V::splat(8))
                            .sra(4)
                            .store_u8_sat_at(output.add(r * dst_stride + c0));
                    }
                }
            }
        }
        (0, _) => {
            for r in 0..h {
                for c0 in (0..w).step_by(V::LANES) {
                    let mut sum = V::splat(0);
                    for (t, &tap) in fy.iter().enumerate() {
                        // SAFETY: the checked footprint includes every vertical tap row.
                        let s = unsafe {
                            V::load_u8_at(input.add((r + t + lead) * src_stride + c0 + TAP_CENTRE))
                        };
                        sum = sum.add(s.mul(V::splat(tap)));
                    }
                    // SAFETY: the checked output footprint covers this complete vector.
                    unsafe {
                        sum.add(V::splat(32))
                            .sra(6)
                            .store_u8_sat_at(output.add(r * dst_stride + c0));
                    }
                }
            }
        }
        _ => separable_2d::<V, N>(
            &src[lead * src_stride + lead..],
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

/// AV1 prediction of a `w`x`h` block from its window (module contract)
/// with filter family `F` at compound precision (`InterRound1` = 7, AV1
/// §7.11.3.4): one of a compound block's two predictions, unclipped, for
/// [`av1_average`]. With halved taps the passes round `(sum + 2) >> 2` and
/// `(sum + 32) >> 6`; a pass whose offset is zero is the identity, scaling
/// by 16 (`<< 4`) when both are.
///
/// # Safety
///
/// `V`'s ISA must be available.
#[cfg(target_arch = "aarch64")] // NEON without dot products only
#[inline(always)]
pub(crate) unsafe fn av1_prep<V: I16Lanes, F: Av1Family>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [i16],
    dst_stride: usize,
    w: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
) {
    if F::OUTER_ZERO {
        av1_prep_taps::<V, F, 6>(src, src_stride, dst, dst_stride, (w, h), (frac_x, frac_y));
    } else {
        av1_prep_taps::<V, F, TAPS>(src, src_stride, dst, dst_stride, (w, h), (frac_x, frac_y));
    }
}

/// [`av1_prep`] over the central `N` taps of each filter, as
/// [`av1_taps`].
#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn av1_prep_taps<V: I16Lanes, F: Av1Family, const N: usize>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [i16],
    dst_stride: usize,
    (w, h): (usize, usize),
    (frac_x, frac_y): (usize, usize),
) {
    check_plane(src, src_stride, w + TAPS - 1, h + TAPS - 1);
    check_plane(dst, dst_stride, w, h);
    assert!(w.is_multiple_of(V::LANES), "partial prediction vector");
    let (input, output) = (src.as_ptr(), dst.as_mut_ptr());

    if (frac_x, frac_y) == (0, 0) {
        // SAFETY: both rectangles were checked; byte samples <<4 fit i16.
        unsafe {
            crate::block_copy::scalar::prep_unbiased(
                &src[TAP_CENTRE * (src_stride + 1)..],
                src_stride,
                dst,
                dst_stride,
                (w, h),
            );
        };
        return;
    }
    let lead = (TAPS - N) / 2;
    let (taps_x, taps_y) = (F::taps(w, frac_x), F::taps(h, frac_y));
    let mut fx = [0_i16; N];
    let mut fy = [0_i16; N];
    for ((x, y), (&tx, &ty)) in fx
        .iter_mut()
        .zip(&mut fy)
        .zip(taps_x[lead..].iter().zip(&taps_y[lead..]))
    {
        (*x, *y) = (tx / 2, ty / 2);
    }
    match (frac_x, frac_y) {
        (_, 0) => {
            for r in 0..h {
                // SAFETY: this complete tap row lies in the checked source footprint.
                let row = unsafe { input.add((r + TAP_CENTRE) * src_stride + lead) };
                for c0 in (0..w).step_by(V::LANES) {
                    // SAFETY: all horizontal taps and this output vector fit the checked footprints.
                    unsafe {
                        store_words(
                            filter_row_at::<V>(row.add(c0), &fx).add(V::splat(2)).sra(2),
                            output.add(r * dst_stride + c0),
                        );
                    }
                }
            }
        }
        (0, _) => {
            for r in 0..h {
                for c0 in (0..w).step_by(V::LANES) {
                    let mut sum = V::splat(0);
                    for (t, &tap) in fy.iter().enumerate() {
                        // SAFETY: every vertical tap fits the checked source footprint.
                        let s = unsafe {
                            V::load_u8_at(input.add((r + t + lead) * src_stride + c0 + TAP_CENTRE))
                        };
                        sum = sum.add(s.mul(V::splat(tap)));
                    }
                    // SAFETY: the checked output footprint covers this complete vector.
                    unsafe {
                        store_words(sum.add(V::splat(2)).sra(2), output.add(r * dst_stride + c0));
                    }
                }
            }
        }
        _ => separable_2d_with::<V, N, _>(
            &src[lead * src_stride + lead..],
            src_stride,
            (w, h),
            &fx,
            &fy,
            (2, 2),
            &mut CompoundOutput {
                dst,
                stride: dst_stride,
            },
        ),
    }
}

/// How a codec rounds the equal-weight average of two compound predictions to
/// samples.
pub(crate) trait AverageRounding {
    /// The samples of `sum`, before the clip to 8 bits.
    fn round<V: I16Lanes>(a: V, b: V) -> V;
}

/// AV1 §7.11.3.15 at equal weights: `Round2(p0 + p1, 5)`. Two predictions sum
/// within 16 bits (each below `2^14` in magnitude).
pub(crate) struct Av1Average;

impl AverageRounding for Av1Average {
    #[inline(always)]
    fn round<V: I16Lanes>(a: V, b: V) -> V {
        a.add(b).add(V::splat(16)).sra(5)
    }
}

/// HEVC default bi-prediction (eq. 8-251 at 8-bit depth) of two centred
/// predictions: `(a + b + 64 + 2 * 8192) >> 7` is
/// `((a + b + 64) >> 7) + 128`. A sum past 16 bits saturates, which moves only
/// samples the clip sets to 0 or 255 anyway.
pub(crate) struct HevcAverage;

/// What centring two HEVC predictions takes off their average.
const HEVC_AVERAGE_CENTRE: i16 = ((2 * super::HEVC_PREP_OFFSET as i32) >> HEVC_BI_SHIFT) as i16;

impl AverageRounding for HevcAverage {
    #[inline(always)]
    fn round<V: I16Lanes>(a: V, b: V) -> V {
        a.add_sat(b)
            .add_sat(V::splat(HEVC_BI_ROUND))
            .sra(HEVC_BI_SHIFT)
            .add(V::splat(HEVC_AVERAGE_CENTRE))
    }
}

/// The rounded average of two compound predictions of a `w`x`h` block, clipped:
/// `p0` and `p1` at `src_stride`, `dst` at `dst_stride`.
///
/// # Safety
///
/// `V`'s ISA must be available.
#[inline(always)]
pub(crate) unsafe fn compound_average<V: I16Lanes, R: AverageRounding>(
    p0: &[i16],
    p1: &[i16],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    w: usize,
    h: usize,
) {
    check_plane(p0, src_stride, w, h);
    check_plane(p1, src_stride, w, h);
    check_plane(dst, dst_stride, w, h);
    assert!(w.is_multiple_of(V::LANES), "partial prediction vector");
    for r in 0..h {
        for c0 in (0..w).step_by(V::LANES) {
            let at = r * src_stride + c0;
            // SAFETY: all three footprints cover these complete vectors;
            // exact-length slices fold the lane helpers' bounds checks away.
            unsafe {
                let a = core::slice::from_raw_parts(p0.as_ptr().add(at), V::LANES);
                let b = core::slice::from_raw_parts(p1.as_ptr().add(at), V::LANES);
                R::round(V::load(a), V::load(b))
                    .store_u8_sat_at(dst.as_mut_ptr().add(r * dst_stride + c0));
            }
        }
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
#[cfg(target_arch = "aarch64")] // x86 and SIMD128 run the byte multiply-add kernels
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
    first: (i16, u32),
    (last_round, last_shift): (i32, u32),
) {
    let mut output = ByteOutput {
        dst,
        stride: dst_stride,
        round: last_round,
        shift: last_shift,
    };
    separable_2d_with::<V, N, _>(src, src_stride, (w, h), fx, fy, first, &mut output);
}

/// Where [`separable_2d_with`] puts each vertical accumulator of
/// `V::LANES` outputs (a trait rather than a closure so that the store
/// always inlines: as a call it cost ~4% of AV2 P-frame instructions).
trait VerticalOutput<V: I16Lanes> {
    fn check(&self, w: usize, h: usize);
    /// Safety: `check` covered this row and `V::LANES` outputs at c0.
    unsafe fn store(&mut self, acc: V::Acc, row: usize, c0: usize);
}

#[cfg(target_arch = "aarch64")] // x86 and SIMD128 run the byte multiply-add kernels
/// Final 8-bit samples: `clamp((acc + round) >> shift)`.
struct ByteOutput<'a> {
    dst: &'a mut [u8],
    stride: usize,
    round: i32,
    shift: u32,
}

#[cfg(target_arch = "aarch64")] // x86 and SIMD128 run the byte multiply-add kernels
impl<V: I16Lanes> VerticalOutput<V> for ByteOutput<'_> {
    #[inline(always)]
    fn check(&self, w: usize, h: usize) {
        check_plane(self.dst, self.stride, w, h);
    }
    #[inline(always)]
    unsafe fn store(&mut self, acc: V::Acc, row: usize, c0: usize) {
        // SAFETY: caller checked this complete vector in the output footprint.
        let dst = unsafe {
            core::slice::from_raw_parts_mut(
                self.dst.as_mut_ptr().add(row * self.stride + c0),
                V::LANES,
            )
        };
        V::acc_round_shift_store_u8(acc, self.round, self.shift, dst);
    }
}

/// Compound-precision samples: `(acc + 32) >> 6` in 16 bits.
#[cfg(target_arch = "aarch64")]
struct CompoundOutput<'a> {
    dst: &'a mut [i16],
    stride: usize,
}

#[cfg(target_arch = "aarch64")]
impl<V: I16Lanes> VerticalOutput<V> for CompoundOutput<'_> {
    #[inline(always)]
    fn check(&self, w: usize, h: usize) {
        check_plane(self.dst, self.stride, w, h);
    }
    #[inline(always)]
    unsafe fn store(&mut self, acc: V::Acc, row: usize, c0: usize) {
        // SAFETY: caller checked this complete vector in the output footprint.
        unsafe {
            store_words(
                V::acc_round_shift_narrow(acc, 32, 6),
                self.dst.as_mut_ptr().add(row * self.stride + c0),
            );
        }
    }
}

/// [`separable_2d`]'s passes, handing each vertical accumulator of
/// `V::LANES` outputs, with its row and first column, to `output`.
#[inline(always)]
fn separable_2d_with<V: I16Lanes, const N: usize, O: VerticalOutput<V>>(
    src: &[u8],
    src_stride: usize,
    (w, h): (usize, usize),
    fx: &[i16; N],
    fy: &[i16; N],
    (first_round, first_shift): (i16, u32),
    output: &mut O,
) {
    check_plane(src, src_stride, w + N - 1, h + N - 1);
    output.check(w, h);
    assert!(w.is_multiple_of(V::LANES), "partial prediction vector");
    let source = src.as_ptr();
    for c0 in (0..w).step_by(V::LANES) {
        let mut window = [V::splat(0); N];
        for (t, row) in window.iter_mut().enumerate().take(N - 1) {
            // SAFETY: every tap lies inside the checked source footprint.
            *row = unsafe {
                first_pass_at::<V>(
                    source.add(t * src_stride + c0),
                    fx,
                    first_round,
                    first_shift,
                )
            };
        }
        for r in 0..h {
            // SAFETY: the final rolling-window row lies in the checked footprint.
            window[N - 1] = unsafe {
                first_pass_at::<V>(
                    source.add((r + N - 1) * src_stride + c0),
                    fx,
                    first_round,
                    first_shift,
                )
            };
            let mut acc = V::acc_zero();
            for t in (0..N).step_by(2) {
                acc = V::acc_mul_add2(acc, window[t], fy[t], window[t + 1], fy[t + 1]);
            }
            // SAFETY: output.check validated every row and w is a multiple of LANES.
            unsafe {
                output.store(acc, r, c0);
            }
            window.copy_within(1.., 0);
        }
    }
}

/// Keep the horizontal graph in the ISA-enabled caller. An outlined closure
/// otherwise calls individual vector intrinsics across a target-feature boundary.
#[inline(always)]
unsafe fn first_pass_at<V: I16Lanes>(row: *const u8, taps: &[i16], round: i16, shift: u32) -> V {
    // SAFETY: the caller checked the complete tap window for these lanes.
    let sum = unsafe { filter_row_at::<V>(row, taps) };
    if shift == 0 {
        sum
    } else {
        sum.add(V::splat(round)).sra(shift)
    }
}

/// HEVC vertical sums retain their full range by centering before the
/// shared accumulator narrows to signed sample lanes. Unlike AV1 compound
/// output, HEVC has no rounding term before its six-bit precision shift.
struct HevcOutput<'a> {
    dst: &'a mut [i16],
    stride: usize,
}

impl<V: I16Lanes> VerticalOutput<V> for HevcOutput<'_> {
    #[inline(always)]
    fn check(&self, w: usize, h: usize) {
        check_plane(self.dst, self.stride, w, h);
    }
    #[inline(always)]
    unsafe fn store(&mut self, acc: V::Acc, row: usize, c0: usize) {
        let value = V::acc_round_shift_narrow(acc, -(i32::from(super::HEVC_PREP_OFFSET) << 6), 6);
        // SAFETY: the shared driver checked every destination lane.
        unsafe {
            store_words(value, self.dst.as_mut_ptr().add(row * self.stride + c0));
        }
    }
}

/// HEVC 14-bit prediction for weighted/bi-prediction (HEVC §8.5.3.3):
/// copy pixels scaled by 64, unrounded one-dimensional tap sums, or the
/// two-dimensional sum shifted by six without AV1's compound rounding.
/// Every result is centered by 8192 before narrowing to preserve overshoot.
///
/// # Safety
/// `V`'s ISA must be enabled. Whole footprints are checked before accesses.
#[inline(always)]
pub(crate) unsafe fn hevc_prep<V: I16Lanes, const N: usize>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [i16],
    dst_stride: usize,
    w: usize,
    h: usize,
    fx: &[i16; N],
    fy: &[i16; N],
    (frac_x, frac_y): (usize, usize),
) {
    check_plane(src, src_stride, w + N - 1, h + N - 1);
    check_plane(dst, dst_stride, w, h);
    assert!(w.is_multiple_of(V::LANES), "partial prediction vector");
    let centre = N / 2 - 1;
    let (input, output) = (src.as_ptr(), dst.as_mut_ptr());
    match (frac_x, frac_y) {
        (0, 0) => {
            // SAFETY: complete source/output footprints were checked above.
            unsafe {
                crate::block_copy::scalar::prep(
                    &src[centre * (src_stride + 1)..],
                    src_stride,
                    dst,
                    dst_stride,
                    (w, h),
                    (6, super::HEVC_PREP_OFFSET),
                );
            }
        }
        (_, 0) => {
            for r in 0..h {
                for c in (0..w).step_by(V::LANES) {
                    // SAFETY: every horizontal tap and output lane lies in the checked footprint.
                    unsafe {
                        store_words(
                            filter_row_at::<V>(input.add((r + centre) * src_stride + c), fx)
                                .sub(V::splat(super::HEVC_PREP_OFFSET)),
                            output.add(r * dst_stride + c),
                        );
                    }
                }
            }
        }
        (0, _) => {
            for r in 0..h {
                for c in (0..w).step_by(V::LANES) {
                    let mut sum = V::splat(0);
                    for (t, &tap) in fy.iter().enumerate() {
                        // SAFETY: every vertical tap row covers these complete lanes.
                        let value =
                            unsafe { V::load_u8_at(input.add((r + t) * src_stride + c + centre)) };
                        sum = sum.add(value.mul(V::splat(tap)));
                    }
                    // SAFETY: the checked destination includes this complete vector.
                    unsafe {
                        store_words(
                            sum.sub(V::splat(super::HEVC_PREP_OFFSET)),
                            output.add(r * dst_stride + c),
                        );
                    }
                }
            }
        }
        _ => separable_2d_with::<V, N, _>(
            src,
            src_stride,
            (w, h),
            fx,
            fy,
            (0, 0),
            &mut HevcOutput {
                dst,
                stride: dst_stride,
            },
        ),
    }
}

/// `first + 8192 + 64`, with the first prediction centred: the bias of
/// HEVC default bi-prediction (HEVC eq. 8-251 at 8-bit depth: `shift2 = 7`,
/// `offset2 = 64`) once the centring offset is restored.
const HEVC_BI_BIAS: i16 = super::HEVC_PREP_OFFSET + HEVC_BI_ROUND;
/// `offset2` of default bi-prediction.
const HEVC_BI_ROUND: i16 = 64;
/// `shift2` of default bi-prediction.
const HEVC_BI_SHIFT: u32 = 7;

/// Default-weight HEVC bi-prediction of the 2-D case: the second list's
/// vertical sum (before its `>> 6`) and the first list's centred
/// prediction, averaged into 8-bit samples. Rounding
/// `((acc >> 6) + first + bias) >> 7` is one floor shift:
/// `(acc + 64·(first + bias)) >> 13`.
struct HevcBiOutput<'a> {
    first: &'a [i16],
    first_stride: usize,
    dst: &'a mut [u8],
    stride: usize,
}

impl<V: I16Lanes> VerticalOutput<V> for HevcBiOutput<'_> {
    #[inline(always)]
    fn check(&self, w: usize, h: usize) {
        check_plane(self.first, self.first_stride, w, h);
        check_plane(self.dst, self.stride, w, h);
    }
    #[inline(always)]
    unsafe fn store(&mut self, acc: V::Acc, row: usize, c0: usize) {
        let first = V::load(&self.first[row * self.first_stride + c0..]);
        let scale = 1 << 6;
        let sum = V::acc_mul_add2(acc, first, scale, V::splat(HEVC_BI_BIAS), scale);
        V::acc_round_shift_store_u8(
            sum,
            0,
            HEVC_BI_SHIFT + 6,
            &mut self.dst[row * self.stride + c0..],
        );
    }
}

/// One vector of default-weight bi-prediction from an uncentred
/// one-dimensional or whole-sample prediction `second` (which fits i16) and
/// the first list's centred prediction at row `r`, column `c`, averaged in
/// 32-bit lanes. A function, not a closure: an outlined closure would call
/// the vector intrinsics across the target-feature boundary.
#[inline(always)]
fn hevc_bi_average<V: I16Lanes>(
    second: V,
    (first, first_stride): (&[i16], usize),
    (dst, dst_stride): (&mut [u8], usize),
    r: usize,
    c: usize,
) {
    let first = V::load(&first[r * first_stride + c..]);
    let sum = V::acc_mul_add2(V::acc_zero(), second, 1, first, 1);
    V::acc_round_shift_store_u8(
        sum,
        i32::from(HEVC_BI_BIAS),
        HEVC_BI_SHIFT,
        &mut dst[r * dst_stride + c..],
    );
}

/// Default-weight HEVC bi-prediction (HEVC §8.5.3.3.4.2, eq. 8-251) of a
/// `w`x`h` block: the second list's prediction from `src`, computed as
/// [`hevc_prep`] does but kept in registers, averaged with the first
/// list's centred prediction `first` straight into 8-bit samples (no
/// 16-bit store and reload of the second prediction). The average takes
/// the paired 32-bit sum of `VVdeC`'s `addAvg` (BSD-3-Clause-Clear).
///
/// # Safety
/// `V`'s ISA must be enabled. Whole footprints are checked before accesses.
#[inline(always)]
pub(crate) unsafe fn hevc_bi<V: I16Lanes, const N: usize>(
    src: &[u8],
    src_stride: usize,
    (first, first_stride): (&[i16], usize),
    dst: &mut [u8],
    dst_stride: usize,
    (w, h): (usize, usize),
    (fx, fy): (&[i16; N], &[i16; N]),
    (frac_x, frac_y): (usize, usize),
) {
    check_plane(src, src_stride, w + N - 1, h + N - 1);
    check_plane(first, first_stride, w, h);
    check_plane(dst, dst_stride, w, h);
    assert!(w.is_multiple_of(V::LANES), "partial prediction vector");
    let centre = N / 2 - 1;
    let input = src.as_ptr();
    match (frac_x, frac_y) {
        (0, 0) => {
            for r in 0..h {
                for c in (0..w).step_by(V::LANES) {
                    // SAFETY: the checked source contains this vector.
                    let s =
                        unsafe { V::load_u8_at(input.add((r + centre) * src_stride + c + centre)) };
                    hevc_bi_average::<V>(
                        s.mul(V::splat(64)),
                        (first, first_stride),
                        (dst, dst_stride),
                        r,
                        c,
                    );
                }
            }
        }
        (_, 0) => {
            for r in 0..h {
                for c in (0..w).step_by(V::LANES) {
                    // SAFETY: every horizontal tap lies in the checked footprint.
                    let s =
                        unsafe { filter_row_at::<V>(input.add((r + centre) * src_stride + c), fx) };
                    hevc_bi_average::<V>(s, (first, first_stride), (dst, dst_stride), r, c);
                }
            }
        }
        (0, _) => {
            for r in 0..h {
                for c in (0..w).step_by(V::LANES) {
                    let mut sum = V::splat(0);
                    for (t, &tap) in fy.iter().enumerate() {
                        // SAFETY: every vertical tap row covers these complete lanes.
                        let value =
                            unsafe { V::load_u8_at(input.add((r + t) * src_stride + c + centre)) };
                        sum = sum.add(value.mul(V::splat(tap)));
                    }
                    hevc_bi_average::<V>(sum, (first, first_stride), (dst, dst_stride), r, c);
                }
            }
        }
        _ => separable_2d_with::<V, N, _>(
            src,
            src_stride,
            (w, h),
            fx,
            fy,
            (0, 0),
            &mut HevcBiOutput {
                first,
                first_stride,
                dst,
                stride: dst_stride,
            },
        ),
    }
}

/// HEVC prediction (luma `fL` or chroma `fC`, `taps.len()` = 8 or 4) of a
/// `w`x`h` block.
///
/// # Safety
///
/// `V`'s ISA must be available.
#[cfg(target_arch = "aarch64")] // x86 and SIMD128 run the byte multiply-add kernels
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
            if h == 0 {
                return;
            }
            check_plane(src, src_stride, w + N - 1, h + centre);
            check_plane(dst, dst_stride, w, h);
            assert!(w.is_multiple_of(V::LANES), "partial prediction vector");
            for r in 0..h {
                // SAFETY: the checked rows cover every tap and every output lane.
                unsafe {
                    let row = src.as_ptr().add((r + centre) * src_stride);
                    let out = dst.as_mut_ptr().add(r * dst_stride);
                    for c in (0..w).step_by(V::LANES) {
                        store_hevc_sample::<V>(filter_row_at::<V>(row.add(c), fx), out.add(c));
                    }
                }
            }
        }
        (0, _) => {
            if h == 0 {
                return;
            }
            check_plane(src, src_stride, w + centre, h + N - 1);
            check_plane(dst, dst_stride, w, h);
            assert!(w.is_multiple_of(V::LANES), "partial prediction vector");
            for c in (0..w).step_by(V::LANES) {
                // SAFETY: all N taps fit in the checked source rows and
                // each output vector fits in the checked destination.
                unsafe {
                    let col = src.as_ptr().add(c + centre);
                    let out = dst.as_mut_ptr().add(c);
                    let mut window = [V::splat(0); N];
                    for (i, sample) in window.iter_mut().enumerate().take(N - 1) {
                        *sample = V::load_u8_at(col.add(i * src_stride));
                    }
                    for r in 0..h {
                        window[N - 1] = V::load_u8_at(col.add((r + N - 1) * src_stride));
                        let mut sum = V::splat(0);
                        for i in 0..N {
                            sum = sum.add(window[i].mul(V::splat(fy[i])));
                        }
                        store_hevc_sample::<V>(sum, out.add(r * dst_stride));
                        // Reuse the overlapping rows just like the shared two-pass driver.
                        window.copy_within(1..N, 0);
                    }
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

/// Round and clip one vector of single-pass HEVC/VVC prediction.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
unsafe fn store_hevc_sample<V: I16Lanes>(sum: V, dst: *mut u8) {
    // SAFETY: the caller validated all output lanes at this pointer.
    unsafe { sum.add(V::splat(32)).sra(6).store_u8_sat_at(dst) }
}

/// The 16 kernel slots ([`super::h264_slot`] order: `frac_x + 4 · frac_y`)
/// of one H.264 luma shape, `H264_LUMA_SHAPES[$shape]`, from `$kernel::<
/// lanes, width, height, frac_x, frac_y>`.
// Used by the ISAs whose H.264 kernels are resolved per shape and phase
// (AVX2, SIMD128); NEON keeps its width kernels.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
macro_rules! h264_luma_phases {
    ($kernel:ident, $lanes:ty, $shape:literal) => {
        h264_luma_phases!(@row $kernel, $lanes, $shape, [0, 1, 2, 3])
    };
    (@row $kernel:ident, $lanes:ty, $shape:literal, [$($fy:literal),*]) => {
        [$(
            $kernel::<$lanes, { H264_LUMA_SHAPES[$shape].0 }, { H264_LUMA_SHAPES[$shape].1 }, 0, $fy>,
            $kernel::<$lanes, { H264_LUMA_SHAPES[$shape].0 }, { H264_LUMA_SHAPES[$shape].1 }, 1, $fy>,
            $kernel::<$lanes, { H264_LUMA_SHAPES[$shape].0 }, { H264_LUMA_SHAPES[$shape].1 }, 2, $fy>,
            $kernel::<$lanes, { H264_LUMA_SHAPES[$shape].0 }, { H264_LUMA_SHAPES[$shape].1 }, 3, $fy>,
        )*]
    };
}
// Used by the ISAs whose H.264 kernels are resolved per shape and phase
// (AVX2, SIMD128); NEON keeps its width kernels.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
pub(crate) use h264_luma_phases;

/// The four class kernels (`H264_CHROMA_*` order) of one H.264 chroma
/// shape, `H264_CHROMA_SHAPES[$shape]`, from `$kernel::<lanes, width,
/// height, class>`.
// Used by the ISAs whose H.264 kernels are resolved per shape and phase
// (AVX2, SIMD128); NEON keeps its width kernels.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
macro_rules! h264_chroma_classes {
    ($kernel:ident, $lanes:ty, $shape:literal) => {
        [
            $kernel::<
                $lanes,
                { H264_CHROMA_SHAPES[$shape].0 },
                { H264_CHROMA_SHAPES[$shape].1 },
                { H264_CHROMA_COPY },
            >,
            $kernel::<
                $lanes,
                { H264_CHROMA_SHAPES[$shape].0 },
                { H264_CHROMA_SHAPES[$shape].1 },
                { H264_CHROMA_HORIZONTAL },
            >,
            $kernel::<
                $lanes,
                { H264_CHROMA_SHAPES[$shape].0 },
                { H264_CHROMA_SHAPES[$shape].1 },
                { H264_CHROMA_VERTICAL },
            >,
            $kernel::<
                $lanes,
                { H264_CHROMA_SHAPES[$shape].0 },
                { H264_CHROMA_SHAPES[$shape].1 },
                { H264_CHROMA_BOTH },
            >,
        ]
    };
}
// Used by the ISAs whose H.264 kernels are resolved per shape and phase
// (AVX2, SIMD128); NEON keeps its width kernels.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
pub(crate) use h264_chroma_classes;

/// Defines one ISA's width kernels that every SIMD tier spells the same
/// way: the HEVC compound-precision (`hevc_prep_w4`..`w64`) and default
/// bi-prediction (`hevc_bi_*`) kernels, the AV1 compound average
/// (`average_*`), HEVC's default bi-prediction of two made predictions
/// (`hevc_average_*`) and H.264 chroma (`h264_chroma_*`), each the generic
/// kernel above on `$four` lanes for 4-wide blocks, `$eight` for 8-wide
/// and `$wide` otherwise, in a function carrying the ISA's attributes
/// (`#[target_feature(enable = "avx2")]`; none for SIMD128, which the whole
/// build enables), plus the `hevc_prep_family` and `hevc_bi_family` tables
/// over them. The AV1, HEVC/VVC luma and H.264 luma kernels differ per ISA
/// and stay in its module.
macro_rules! isa_width_kernels {
    ($(#[$isa:meta])*; $four:ty, $eight:ty, $wide:ty) => {
        /// HEVC compound-precision kernels by width class.
        fn hevc_prep_family<T: SeparableTaps<N>, const N: usize>() -> [PrepFn; 5] {
            [
                hevc_prep_w4::<T, N>,
                hevc_prep_w8::<T, N>,
                hevc_prep_w16::<T, N>,
                hevc_prep_w32::<T, N>,
                hevc_prep_w64::<T, N>,
            ]
        }

        /// HEVC default bi-prediction kernels by width class.
        fn hevc_bi_family<T: SeparableTaps<N>, const N: usize>() -> [BiFn; 5] {
            [
                hevc_bi_w4::<T, N>,
                hevc_bi_w8::<T, N>,
                hevc_bi_w16::<T, N>,
                hevc_bi_w32::<T, N>,
                hevc_bi_w64::<T, N>,
            ]
        }

        $crate::mc::generic::isa_width_kernels!(@width $(#[$isa])*; $four, 4,
            average_w4, hevc_average_w4, hevc_prep_w4, hevc_bi_w4, h264_chroma_w4);
        $crate::mc::generic::isa_width_kernels!(@width $(#[$isa])*; $eight, 8,
            average_w8, hevc_average_w8, hevc_prep_w8, hevc_bi_w8, h264_chroma_w8);
        $crate::mc::generic::isa_width_kernels!(@width $(#[$isa])*; $wide, 16,
            average_w16, hevc_average_w16, hevc_prep_w16, hevc_bi_w16, h264_chroma_w16);
        $crate::mc::generic::isa_width_kernels!(@width $(#[$isa])*; $wide, 32,
            average_w32, hevc_average_w32, hevc_prep_w32, hevc_bi_w32, h264_chroma_w32);
        $crate::mc::generic::isa_width_kernels!(@width $(#[$isa])*; $wide, 64,
            average_w64, hevc_average_w64, hevc_prep_w64, hevc_bi_w64, h264_chroma_w64);
    };
    (@width $(#[$isa:meta])*; $lanes:ty, $width:literal, $average:ident,
        $hevc_average:ident, $hevc_prep:ident, $hevc_bi:ident, $h264_chroma:ident) => {
        $(#[$isa])*
        unsafe fn $hevc_prep<T: SeparableTaps<N>, const N: usize>(
            src: &[u8],
            ss: usize,
            dst: &mut [i16],
            ds: usize,
            h: usize,
            fx: usize,
            fy: usize,
        ) {
            let (tx, ty) = (&T::TABLE[fx], &T::TABLE[fy]);
            // SAFETY: the ISA is enabled (by `$isa`, or for SIMD128 by the whole
            // build).
            unsafe {
                $crate::mc::generic::hevc_prep::<$lanes, N>(
                    src, ss, dst, ds, $width, h, tx, ty, (fx, fy),
                )
            }
        }

        $(#[$isa])*
        unsafe fn $average(p0: &[i16], p1: &[i16], ss: usize, dst: &mut [u8], ds: usize, h: usize) {
            // SAFETY: the ISA is enabled for this function.
            unsafe {
                $crate::mc::generic::compound_average::<$lanes, $crate::mc::generic::Av1Average>(
                    p0, p1, ss, dst, ds, $width, h,
                )
            }
        }

        $(#[$isa])*
        unsafe fn $hevc_average(
            p0: &[i16],
            p1: &[i16],
            ss: usize,
            dst: &mut [u8],
            ds: usize,
            h: usize,
        ) {
            // SAFETY: the ISA is enabled for this function.
            unsafe {
                $crate::mc::generic::compound_average::<$lanes, $crate::mc::generic::HevcAverage>(
                    p0, p1, ss, dst, ds, $width, h,
                )
            }
        }

        $(#[$isa])*
        unsafe fn $hevc_bi<T: SeparableTaps<N>, const N: usize>(
            src: &[u8],
            ss: usize,
            first: &[i16],
            fs: usize,
            dst: &mut [u8],
            ds: usize,
            h: usize,
            fx: usize,
            fy: usize,
        ) {
            let taps = (&T::TABLE[fx], &T::TABLE[fy]);
            // SAFETY: the ISA is enabled for this function.
            unsafe {
                $crate::mc::generic::hevc_bi::<$lanes, N>(
                    src,
                    ss,
                    (first, fs),
                    dst,
                    ds,
                    ($width, h),
                    taps,
                    (fx, fy),
                )
            }
        }

        $(#[$isa])*
        pub(super) unsafe fn $h264_chroma(
            src: &[u8],
            ss: usize,
            dst: &mut [u8],
            ds: usize,
            h: usize,
            fx: usize,
            fy: usize,
        ) {
            // SAFETY: the ISA is enabled for this function.
            unsafe {
                $crate::mc::generic::h264_chroma::<$lanes>(src, ss, dst, ds, $width, h, fx, fy)
            }
        }
    };
}
pub(crate) use isa_width_kernels;
