//! Sixteen-byte bilinear prediction and dot-product distortion accumulation.
//! Half-pixel filtering uses the exact rounded byte average; other offsets
//! retain both normative rounding stages. Installed only with dotprod support.
//! Five paired Orin runs: HEVC CPU -5.91%/-5.66%, AV1 -7.02%/-6.28%
//! on bodycam/crowd, with identical streams and independent decoder gates.

use super::Variance;
use core::arch::aarch64::{
    uint8x16_t, uint32x4_t, vabdq_u8, vaddvq_u32, vcombine_u8, vdup_n_u8, vdupq_n_u8, vdupq_n_u32,
    vget_high_u8, vget_low_u8, vld1q_u8, vmlal_u8, vmull_u8, vrhaddq_u8, vrshrn_n_u16,
};

#[inline]
#[target_feature(enable = "neon,dotprod")]
unsafe fn dot(mut sum: uint32x4_t, a: uint8x16_t, b: uint8x16_t) -> uint32x4_t {
    // SAFETY: dotprod is enabled; this instruction only accesses its registers.
    // Inline assembly preserves support for the project's Rust1.90 MSRV.
    unsafe {
        core::arch::asm!(
            "udot {sum:v}.4s, {a:v}.16b, {b:v}.16b",
            sum = inout(vreg) sum, a = in(vreg) a, b = in(vreg) b,
            options(pure, nomem, nostack, preserves_flags),
        );
    }
    sum
}

#[inline]
#[target_feature(enable = "neon")]
unsafe fn blend(a: uint8x16_t, b: uint8x16_t, offset: usize) -> uint8x16_t {
    if offset == 4 {
        return vrhaddq_u8(a, b);
    }
    // Divide the bilinear coefficients by16: (a*(8-k)+b*k+4)>>3.
    // The largest unrounded sum is2040, so unsigned16 cannot overflow.
    let left = vdup_n_u8((8 - offset) as u8);
    let right = vdup_n_u8(offset as u8);
    let low = vmlal_u8(vmull_u8(vget_low_u8(a), left), vget_low_u8(b), right);
    let high = vmlal_u8(vmull_u8(vget_high_u8(a), left), vget_high_u8(b), right);
    vcombine_u8(vrshrn_n_u16::<3>(low), vrshrn_n_u16::<3>(high))
}

/// The checked reference window holds W+1 bytes per row for h+1 rows;
/// source holds W bytes per row for h rows. W is16,32 or64.
#[target_feature(enable = "neon,dotprod")]
pub(super) unsafe fn subpel<const W: usize>(
    rf: &[u8],
    ref_stride: usize,
    xo: usize,
    yo: usize,
    src: &[u8],
    src_stride: usize,
    h: usize,
) -> Variance {
    assert!(xo < 8 && yo < 8 && h > 0);
    assert!(rf.len() > h * ref_stride + W);
    assert!(src.len() >= (h - 1) * src_stride + W);
    // SAFETY: the assertions cover every16-byte load, including the one-byte
    // shifted horizontal taps and the extra bottom row. ISA is enabled here.
    unsafe {
        match (xo, yo) {
            (_, 0) => block::<W, true, false>(rf, ref_stride, xo, yo, src, src_stride, h),
            (0, _) => block::<W, false, true>(rf, ref_stride, xo, yo, src, src_stride, h),
            _ => block::<W, true, true>(rf, ref_stride, xo, yo, src, src_stride, h),
        }
    }
}

#[inline]
#[target_feature(enable = "neon,dotprod")]
unsafe fn block<const W: usize, const H: bool, const V: bool>(
    rf: &[u8],
    rs: usize,
    xo: usize,
    yo: usize,
    src: &[u8],
    ss: usize,
    h: usize,
) -> Variance {
    let mut squares = vdupq_n_u32(0);
    let mut source_sum = vdupq_n_u32(0);
    let mut pred_sum = vdupq_n_u32(0);
    let ones = vdupq_n_u8(1);
    // Keep each column's previous filtered row in a register across rows.
    // SAFETY: subpel validated both windows; c+16 never exceeds W.
    unsafe {
        for c in (0..W).step_by(16) {
            let mut previous = vdupq_n_u8(0);
            if V {
                previous = vld1q_u8(rf.as_ptr().add(c));
                if H {
                    previous = blend(previous, vld1q_u8(rf.as_ptr().add(c + 1)), xo);
                }
            }
            for r in 0..h {
                let index = (r + usize::from(V)) * rs + c;
                let mut next = vld1q_u8(rf.as_ptr().add(index));
                if H {
                    next = blend(next, vld1q_u8(rf.as_ptr().add(index + 1)), xo);
                }
                let prediction = if V { blend(previous, next, yo) } else { next };
                previous = next;
                let source = vld1q_u8(src.as_ptr().add(r * ss + c));
                let difference = vabdq_u8(source, prediction);
                squares = dot(squares, difference, difference);
                source_sum = dot(source_sum, source, ones);
                pred_sum = dot(pred_sum, prediction, ones);
            }
        }
    }
    Variance {
        sse: vaddvq_u32(squares),
        sum: vaddvq_u32(source_sum) as i32 - vaddvq_u32(pred_sum) as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::subpel;

    #[test]
    fn all_offsets_tight_windows_match_scalar() {
        if !std::arch::is_aarch64_feature_detected!("dotprod") {
            return;
        }
        let scalar = crate::diff::scalar::diff_fns();
        for (index, w) in [(2, 16), (3, 32), (4, 64)] {
            for h in [1, 4, 16, 64] {
                for pattern in 0..4 {
                    let rf: Vec<u8> = (0..(h + 1) * (w + 1))
                        .map(|i| match pattern {
                            0 => 255,
                            1 => 0,
                            2 => (i % 2 * 255) as u8,
                            _ => ((i * 73 + i / 17) % 256) as u8,
                        })
                        .collect();
                    let src: Vec<u8> = (0..h * w)
                        .map(|i| {
                            if pattern == 0 {
                                0
                            } else {
                                ((i * 101 + 255) % 256) as u8
                            }
                        })
                        .collect();
                    for xo in 0..8 {
                        for yo in 0..8 {
                            // SAFETY: feature checked; both tightly sized windows
                            // cover their complete blocks and extra filter taps.
                            let (got, want) = unsafe {
                                let got = match w {
                                    16 => subpel::<16>(&rf, w + 1, xo, yo, &src, w, h),
                                    32 => subpel::<32>(&rf, w + 1, xo, yo, &src, w, h),
                                    _ => subpel::<64>(&rf, w + 1, xo, yo, &src, w, h),
                                };
                                (
                                    got,
                                    (scalar.sub_pixel_variance[index])(
                                        &rf,
                                        w + 1,
                                        xo,
                                        yo,
                                        &src,
                                        w,
                                        h,
                                    ),
                                )
                            };
                            assert_eq!(got, want, "{w}x{h} pattern{pattern} offset{xo},{yo}");
                        }
                    }
                }
            }
        }
    }
}
