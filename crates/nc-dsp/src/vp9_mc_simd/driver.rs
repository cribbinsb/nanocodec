//! Separable VP9 driver shared by ISA row filters; temporary samples are bytes.
#![allow(clippy::inline_always)]
use super::MAX_SIDE;
use crate::vp9_mc::{VP9_TAPS, VP9_TAPS_BEFORE, Vp9Filter};
const MAX_ROWS: usize = MAX_SIDE + VP9_TAPS - 1;
pub(super) const ROUND: i16 = 1 << (crate::vp9_mc::FILTER_BITS - 1);
pub(super) const SHIFT: u32 = ROUND.ilog2() + 1;

pub(super) trait RowKernel {
    type Filters;
    const LANES: usize;
    unsafe fn prepare(taps: &[i16; VP9_TAPS]) -> Self::Filters;
    /// N is 4, 8 or 16; the caller supplies N outputs and all eight input taps.
    unsafe fn run<const N: usize, const HORIZONTAL: bool, const BILINEAR: bool>(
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
) {
    // Non-codec widths retain the scalar oracle; four-wide chroma is
    // vectorised. The smooth and sharp kernels break the tap-sign layout
    // the accumulation order relies on: scalar until kernels cover them.
    if !size.0.is_multiple_of(4)
        || size.0 == 0
        || size.1 == 0
        || matches!(kind, Vp9Filter::Smooth | Vp9Filter::Sharp)
    {
        crate::vp9_mc::vp9_convolve(kind, src, stride, phase, size, dst);
        return;
    }
    // SAFETY: Dsp validated dimensions, phases, source footprint and destination;
    // the ISA entry point enables K's instruction set.
    unsafe {
        match (
            kind,
            size.0.is_multiple_of(K::LANES),
            size.0.is_multiple_of(8),
        ) {
            (Vp9Filter::Regular, true, _) if K::LANES == 16 => {
                convolve::<K, 16, false>(kind, src, stride, phase, size, dst);
            }
            (Vp9Filter::Bilinear, true, _) if K::LANES == 16 => {
                convolve::<K, 16, true>(kind, src, stride, phase, size, dst);
            }
            (Vp9Filter::Regular, _, true) => {
                convolve::<K, 8, false>(kind, src, stride, phase, size, dst);
            }
            (Vp9Filter::Bilinear, _, true) => {
                convolve::<K, 8, true>(kind, src, stride, phase, size, dst);
            }
            (Vp9Filter::Regular, _, false) => {
                convolve::<K, 4, false>(kind, src, stride, phase, size, dst);
            }
            (Vp9Filter::Bilinear, _, false) => {
                convolve::<K, 4, true>(kind, src, stride, phase, size, dst);
            }
            (Vp9Filter::Smooth | Vp9Filter::Sharp, _, _) => {
                crate::vp9_mc::vp9_convolve(kind, src, stride, phase, size, dst);
            }
        }
    }
}

#[inline(always)]
unsafe fn convolve<K: RowKernel, const N: usize, const B: bool>(
    kind: Vp9Filter,
    src: &[u8],
    stride: usize,
    (fx, fy): (usize, usize),
    (w, h): (usize, usize),
    dst: &mut [u8],
) {
    let taps = kind.kernel();
    // Identity passes can be skipped because rounding 128*x by seven is exact.
    // SAFETY: all pointers below remain inside the window and output validated
    // by Dsp. Temporary rows include the full vertical support; N divides w.
    unsafe {
        if fx == 0 && fy == 0 {
            for y in 0..h {
                dst[y * w..(y + 1) * w]
                    .copy_from_slice(&src[(y + VP9_TAPS_BEFORE) * stride + VP9_TAPS_BEFORE..][..w]);
            }
        } else if fy == 0 {
            let filter = K::prepare(&taps[fx]);
            for y in 0..h {
                for chunk in 0..w / N {
                    let x = chunk * N;
                    K::run::<N, true, B>(
                        src.as_ptr().add((y + VP9_TAPS_BEFORE) * stride + x),
                        dst.as_mut_ptr().add(y * w + x),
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
                    K::run::<N, false, B>(
                        src.as_ptr().add(y * stride + x + VP9_TAPS_BEFORE),
                        dst.as_mut_ptr().add(y * w + x),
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
                    K::run::<N, true, B>(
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
                    K::run::<N, false, B>(
                        temp.as_ptr().cast::<u8>().add(y * w + x),
                        dst.as_mut_ptr().add(y * w + x),
                        w,
                        &vertical,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_and_outer_accumulators_fit_before_final_saturation() {
        let fits = |values: &[i16], bias: i32| {
            let low: i32 = values.iter().map(|&v| i32::from(v.min(0)) * 255).sum();
            let high: i32 = values.iter().map(|&v| i32::from(v.max(0)) * 255).sum();
            assert!(low + bias >= i32::from(i16::MIN));
            assert!(high + bias <= i32::from(i16::MAX));
        };
        for kind in [Vp9Filter::Regular, Vp9Filter::Bilinear] {
            for taps in &kind.kernel()[1..] {
                for pair in taps.as_chunks::<2>().0 {
                    fits(pair, 0);
                }
                fits(&[taps[0], taps[1], taps[4], taps[5]], i32::from(ROUND));
                fits(&[taps[2], taps[3], taps[6], taps[7]], 0);
                fits(
                    &[taps[0], taps[1], taps[2], taps[5], taps[6], taps[7]],
                    i32::from(ROUND),
                );
                assert!([1, 3, 4, 6].into_iter().all(|i| taps[i] >= 0));
                assert!([0, 2, 5, 7].into_iter().all(|i| taps[i] <= 0));
            }
        }
    }
}
