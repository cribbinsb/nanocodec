//! Separable VP9 driver shared by ISA row filters; temporary samples are bytes.
//! Kernels are generic over the table's tap-sign layout ([`layout`]), so one
//! row kernel serves the regular, smooth, sharp and bilinear tables.
#![allow(clippy::inline_always)]
use super::MAX_SIDE;
use crate::vp9_mc::{VP9_TAPS, VP9_TAPS_BEFORE, Vp9Filter};
const MAX_ROWS: usize = MAX_SIDE + VP9_TAPS - 1;
pub(super) const ROUND: i16 = 1 << (crate::vp9_mc::FILTER_BITS - 1);
pub(super) const SHIFT: u32 = ROUND.ilog2() + 1;

/// Tap-sign layouts of the VP9 tables: bit `k` is set when tap `k` is never
/// positive in any phase. Kernels that multiply pixels by tap magnitudes need
/// the signs at compile time; `tables_match_their_layouts` checks every phase.
pub(super) mod layout {
    /// Regular and sharp: taps 0, 2, 5 and 7 are negative.
    pub(crate) const ALTERNATING: u8 = 0b1010_0101;
    /// Smooth: the outer taps 0, 1, 6 and 7 are negative.
    pub(crate) const OUTER: u8 = 0b1100_0011;
    /// Bilinear: no negative taps, and only the centre taps 3 and 4 are nonzero.
    pub(crate) const BILINEAR: u8 = 0;

    /// Whether tap `k` is negative (or zero) in tables with this layout.
    /// The AVX2 kernel multiplies by signed taps and needs only BILINEAR.
    #[cfg(any(test, not(target_arch = "x86_64")))]
    #[inline(always)]
    pub(crate) const fn negative(layout: u8, k: usize) -> bool {
        layout >> k & 1 == 1
    }
}

const fn layout_of(kind: Vp9Filter) -> u8 {
    match kind {
        Vp9Filter::Regular | Vp9Filter::Sharp => layout::ALTERNATING,
        Vp9Filter::Smooth => layout::OUTER,
        Vp9Filter::Bilinear => layout::BILINEAR,
    }
}

pub(super) trait RowKernel {
    type Filters;
    const LANES: usize;
    /// `taps` is a nonidentity phase: every magnitude is at most 127.
    unsafe fn prepare(taps: &[i16; VP9_TAPS]) -> Self::Filters;
    /// N is 4, 8 or 16; the caller supplies N outputs and all eight input taps.
    /// `LAYOUT` is the [`layout`] of the table `prepare` was given.
    unsafe fn run<const N: usize, const HORIZONTAL: bool, const LAYOUT: u8>(
        src: *const u8,
        dst: *mut u8,
        step: usize,
        filters: &Self::Filters,
    );
}

#[inline(always)]
pub(super) unsafe fn entry<K: RowKernel>(
    kind: Vp9Filter,
    src: &[u8],
    stride: usize,
    phase: (usize, usize),
    size: (usize, usize),
    dst: &mut [u8],
    dst_stride: usize,
) {
    // SAFETY: Dsp validated dimensions, phases, source footprint and destination;
    // the ISA entry point enables K's instruction set.
    unsafe {
        match layout_of(kind) {
            layout::ALTERNATING => {
                by_width::<K, { layout::ALTERNATING }>(
                    kind, src, stride, phase, size, dst, dst_stride,
                );
            }
            layout::OUTER => {
                by_width::<K, { layout::OUTER }>(kind, src, stride, phase, size, dst, dst_stride);
            }
            _ => {
                by_width::<K, { layout::BILINEAR }>(
                    kind, src, stride, phase, size, dst, dst_stride,
                );
            }
        }
    }
}

// One out-of-line body per layout keeps each stack frame and register set to
// a single table's paths (measured: small blocks lost ~4 ns when all inlined).
#[inline(never)]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2"))]
#[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
#[cfg_attr(target_arch = "wasm32", target_feature(enable = "simd128"))]
unsafe fn by_width<K: RowKernel, const LAYOUT: u8>(
    kind: Vp9Filter,
    src: &[u8],
    stride: usize,
    phase: (usize, usize),
    size: (usize, usize),
    dst: &mut [u8],
    dst_stride: usize,
) {
    // SAFETY: as for `entry`; N divides the width in every SIMD case.
    unsafe {
        if size.0 == 0 || size.1 == 0 || !size.0.is_multiple_of(4) {
            // Non-codec widths retain the scalar oracle; four-wide chroma is vectorised.
            crate::vp9_mc::vp9_convolve(kind, src, stride, phase, size, dst, dst_stride);
        } else if K::LANES == 16 && size.0.is_multiple_of(16) {
            convolve::<K, 16, LAYOUT>(kind, src, stride, phase, size, dst, dst_stride);
        } else if size.0.is_multiple_of(8) {
            convolve::<K, 8, LAYOUT>(kind, src, stride, phase, size, dst, dst_stride);
        } else {
            convolve::<K, 4, LAYOUT>(kind, src, stride, phase, size, dst, dst_stride);
        }
    }
}

#[inline(always)]
unsafe fn convolve<K: RowKernel, const N: usize, const LAYOUT: u8>(
    kind: Vp9Filter,
    src: &[u8],
    stride: usize,
    (fx, fy): (usize, usize),
    (w, h): (usize, usize),
    dst: &mut [u8],
    dst_stride: usize,
) {
    let taps = kind.kernel();
    // Identity passes can be skipped because rounding 128*x by seven is exact.
    // SAFETY: all pointers below remain inside the window and output validated
    // by Dsp. Temporary rows include the full vertical support; N divides w.
    unsafe {
        if fx == 0 && fy == 0 {
            for y in 0..h {
                dst[y * dst_stride..][..w]
                    .copy_from_slice(&src[(y + VP9_TAPS_BEFORE) * stride + VP9_TAPS_BEFORE..][..w]);
            }
        } else if fy == 0 {
            let filter = K::prepare(&taps[fx]);
            for y in 0..h {
                for chunk in 0..w / N {
                    let x = chunk * N;
                    K::run::<N, true, LAYOUT>(
                        src.as_ptr().add((y + VP9_TAPS_BEFORE) * stride + x),
                        dst.as_mut_ptr().add(y * dst_stride + x),
                        1,
                        &filter,
                    );
                }
            }
        } else if fx == 0 {
            let filter = K::prepare(&taps[fy]);
            for y in 0..h {
                for chunk in 0..w / N {
                    let x = chunk * N;
                    K::run::<N, false, LAYOUT>(
                        src.as_ptr().add(y * stride + x + VP9_TAPS_BEFORE),
                        dst.as_mut_ptr().add(y * dst_stride + x),
                        stride,
                        &filter,
                    );
                }
            }
        } else {
            // Every byte read below is first written by the horizontal pass.
            let mut temp = [core::mem::MaybeUninit::<u8>::uninit(); MAX_SIDE * MAX_ROWS];
            let horizontal = K::prepare(&taps[fx]);
            let vertical = K::prepare(&taps[fy]);
            for y in 0..h + VP9_TAPS - 1 {
                for chunk in 0..w / N {
                    let x = chunk * N;
                    K::run::<N, true, LAYOUT>(
                        src.as_ptr().add(y * stride + x),
                        temp.as_mut_ptr().cast::<u8>().add(y * w + x),
                        1,
                        &horizontal,
                    );
                }
            }
            for y in 0..h {
                for chunk in 0..w / N {
                    let x = chunk * N;
                    K::run::<N, false, LAYOUT>(
                        temp.as_ptr().cast::<u8>().add(y * w + x),
                        dst.as_mut_ptr().add(y * dst_stride + x),
                        w,
                        &vertical,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) const KINDS: [Vp9Filter; 4] = [
        Vp9Filter::Regular,
        Vp9Filter::Smooth,
        Vp9Filter::Sharp,
        Vp9Filter::Bilinear,
    ];

    /// Sums of the positive and of the negated negative taps of one phase.
    pub(crate) fn magnitudes(taps: &[i16]) -> (i32, i32) {
        let positive = taps.iter().map(|&t| i32::from(t.max(0))).sum();
        let negative = taps.iter().map(|&t| -i32::from(t.min(0))).sum();
        (positive, negative)
    }

    #[test]
    fn tables_match_their_layouts() {
        for kind in KINDS {
            let layout = layout_of(kind);
            for taps in &kind.kernel()[1..] {
                for (k, &tap) in taps.iter().enumerate() {
                    assert!(
                        tap.unsigned_abs() <= 127,
                        "{kind:?} tap exceeds a signed byte"
                    );
                    if layout::negative(layout, k) {
                        assert!(tap <= 0, "{kind:?} tap {k} should be negative");
                    } else {
                        assert!(tap >= 0, "{kind:?} tap {k} should be positive");
                    }
                    if layout == layout::BILINEAR && k != 3 && k != 4 {
                        assert_eq!(tap, 0, "bilinear uses only the centre taps");
                    }
                }
            }
        }
    }

    /// Magnitude kernels sum the positive and the negative products separately
    /// in u16 and take their saturating difference: each sum, plus rounding,
    /// must fit u16. (A negative difference saturates to 0, exactly the clip.)
    #[test]
    fn positive_and_negative_sums_fit_u16() {
        for kind in KINDS {
            for taps in &kind.kernel()[1..] {
                let (positive, negative) = magnitudes(taps);
                for sum in [positive, negative] {
                    assert!(sum * 255 + i32::from(ROUND) <= i32::from(u16::MAX));
                }
            }
        }
    }
}
