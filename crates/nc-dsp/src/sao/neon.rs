//! NEON SAO: byte-wide edge classification for statistics, generic application.
//!
//! On Orin, full64 rows are about11% faster than the8-lane kernel. Chroma and
//! partial rows retain the old path: a blanket16-lane replacement regressed
//! encoder time. Three paired150-frame HEVC runs with identical streams save
//! 0.47% CPU on bodycam; crowd is neutral (-0.04%). See docs/handoff/dsp.md.

use super::{Rect, SaoFns, SaoStats, generic};
use crate::simd::neon::I16x8;
use core::arch::aarch64::{
    int16x8_t, uint8x16_t, vaddlvq_s16, vaddlvq_u8, vaddq_s16, vaddq_u8, vandq_s16, vceqq_u8,
    vcgtq_u8, vcltq_u8, vdupq_n_s16, vdupq_n_u8, vget_low_u8, vld1q_u8, vmovl_high_s8, vmovl_s8,
    vreinterpret_s8_u8, vreinterpretq_s8_u8, vreinterpretq_s16_u16, vsubl_high_u8, vsubl_u8,
    vsubq_u8,
};

/// The NEON table.
///
/// NEON is always present on `AArch64`.
pub(crate) fn sao_fns() -> SaoFns {
    SaoFns { stats, apply }
}

#[target_feature(enable = "neon")]
unsafe fn stats(
    src: &[u8],
    src_stride: usize,
    rec: &[u8],
    rec_stride: usize,
    offs: (isize, isize),
    rect: Rect,
) -> SaoStats {
    // Each signed difference is at most255. Flush after128 vectors so the
    // 16-bit difference lanes cannot overflow; byte counts are at most128.
    const FLUSH: usize = 128;
    // Native Orin measurements: full64 rows gain about11%;32-wide chroma
    // and partial31/63 rows regress. Preserve the8-lane path for those shapes.
    const MIN_BYTE_STATS_WIDTH: usize = 64;
    let width = rect.x1 - rect.x0;
    if width < MIN_BYTE_STATS_WIDTH || !width.is_multiple_of(16) {
        // SAFETY: same checked rectangle and NEON dispatch contract.
        return unsafe { generic::stats::<I16x8>(src, src_stride, rec, rec_stride, offs, rect) };
    }
    // SAFETY: dispatch enables NEON. Every load takes an explicitly checked
    // 16-byte slice; neighbour ranges follow the checked SAO rectangle contract.
    unsafe {
        let mut sums = [[vdupq_n_s16(0); 2]; 4];
        let mut counts = [vdupq_n_u8(0); 4];
        let mut steps = 0;
        let mut out = SaoStats::default();
        for y in (rect.y0..rect.y1).step_by(rect.row_step) {
            let base = y * rec_stride + rect.x0;
            let a = base
                .checked_add_signed(offs.0)
                .expect("SAO neighbour inside plane");
            let b = base
                .checked_add_signed(offs.1)
                .expect("SAO neighbour inside plane");
            let center = &rec[base..base + width];
            let left = &rec[a..a + width];
            let right = &rec[b..b + width];
            let source_base = y * src_stride + rect.x0;
            let source = &src[source_base..source_base + width];
            let mut x = 0;
            while x + 16 <= width {
                let c = vld1q_u8(center[x..x + 16].as_ptr());
                let a = vld1q_u8(left[x..x + 16].as_ptr());
                let b = vld1q_u8(right[x..x + 16].as_ptr());
                let src = vld1q_u8(source[x..x + 16].as_ptr());
                // Comparison masks are0/255. Subtracting modulo256 represents
                // sign(c-neighbour) as0,1,255; adding gives signed edges-2..2.
                let edge = vaddq_u8(
                    vsubq_u8(vcltq_u8(c, a), vcgtq_u8(c, a)),
                    vsubq_u8(vcltq_u8(c, b), vcgtq_u8(c, b)),
                );
                let lo = vreinterpretq_s16_u16(vsubl_u8(vget_low_u8(src), vget_low_u8(c)));
                let hi = vreinterpretq_s16_u16(vsubl_high_u8(src, c));
                for (k, value) in [254, 255, 1, 2].into_iter().enumerate() {
                    let mask = vceqq_u8(edge, vdupq_n_u8(value));
                    // Signed widening preserves each all-ones mask as-1.
                    let lo_mask = vmovl_s8(vreinterpret_s8_u8(vget_low_u8(mask)));
                    let hi_mask = vmovl_high_s8(vreinterpretq_s8_u8(mask));
                    sums[k][0] = vaddq_s16(sums[k][0], vandq_s16(lo, lo_mask));
                    sums[k][1] = vaddq_s16(sums[k][1], vandq_s16(hi, hi_mask));
                    counts[k] = vsubq_u8(counts[k], mask);
                }
                steps += 1;
                if steps == FLUSH {
                    flush(&mut sums, &mut counts, &mut out);
                    steps = 0;
                }
                x += 16;
            }
            super::scalar::stats_row(
                src,
                src_stride,
                rec,
                rec_stride,
                offs,
                y,
                (rect.x0 + x, rect.x1),
                &mut out,
            );
        }
        flush(&mut sums, &mut counts, &mut out);
        out
    }
}

/// Reduce only after bounded accumulation, keeping horizontal reductions out
/// of the pixel loop. Widening reductions also cover extreme differences.
#[target_feature(enable = "neon")]
unsafe fn flush(sums: &mut [[int16x8_t; 2]; 4], counts: &mut [uint8x16_t; 4], out: &mut SaoStats) {
    for k in 0..4 {
        out.sum[k] += i64::from(vaddlvq_s16(sums[k][0])) + i64::from(vaddlvq_s16(sums[k][1]));
        out.count[k] += i64::from(vaddlvq_u8(counts[k]));
        sums[k] = [vdupq_n_s16(0); 2];
        counts[k] = vdupq_n_u8(0);
    }
}

#[target_feature(enable = "neon")]
unsafe fn apply(
    input: &[u8],
    in_stride: usize,
    out: &mut [u8],
    out_stride: usize,
    offs: (isize, isize),
    offsets: [i8; 4],
    rect: Rect,
) {
    // SAFETY: NEON is enabled for this function (dispatch contract).
    unsafe { generic::apply::<I16x8>(input, in_stride, out, out_stride, offs, offsets, rect) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_stats_match_scalar_across_tails_flushes_and_sampling() {
        let stride = 137;
        let mut src = vec![0; stride * 132];
        let mut rec = vec![0; stride * 132];
        for pattern in 0..3 {
            for i in 0..src.len() {
                rec[i] = match pattern {
                    0 => ((i * 73 + i / 7) % 256) as u8,
                    _ => {
                        if i % 2 == 0 {
                            0
                        } else {
                            255
                        }
                    }
                };
                src[i] = match pattern {
                    0 => ((i * 31 + i / 13) % 256) as u8,
                    1 => 255,
                    _ => 0,
                };
            }
            for width in [1, 7, 8, 15, 16, 17, 31, 32, 33, 63, 64, 65, 129] {
                for height in [1, 17, 64, 129] {
                    for step in [1, 2, 4] {
                        let rect = Rect {
                            x0: 1,
                            x1: 1 + width,
                            y0: 1,
                            y1: 1 + height,
                            row_step: step,
                        };
                        for off in [1, stride, stride + 1, stride - 1] {
                            let offs = (-(off as isize), off as isize);
                            // SAFETY: all samples and neighbours fit in both planes;
                            // AArch64 always has NEON.
                            unsafe {
                                let want = (super::super::scalar::sao_fns().stats)(
                                    &src, stride, &rec, stride, offs, rect,
                                );
                                assert_eq!(
                                    stats(&src, stride, &rec, stride, offs, rect),
                                    want,
                                    "pattern{pattern} width{width} height{height} step{step} off{off}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "native microbenchmark; run on an idle fixed-frequency core"]
    fn compare_byte_stats_with_generic_kernel() {
        use std::{hint::black_box, time::Instant};
        let stride = 96;
        let src: Vec<u8> = (0..stride * 68)
            .map(|i| ((i * 31 + i / 13) % 256) as u8)
            .collect();
        let rec: Vec<u8> = (0..stride * 68)
            .map(|i| ((i * 73 + i / 7) % 256) as u8)
            .collect();
        for width in [31, 32, 63, 64] {
            for step in [1, 2, 4] {
                for off in [1, stride, stride + 1, stride - 1] {
                    let rect = Rect {
                        x0: 1,
                        x1: 1 + width,
                        y0: 1,
                        y1: 1 + width,
                        row_step: step,
                    };
                    let offs = (-(off as isize), off as isize);
                    let mut timings = [0.0; 2];
                    for (variant, time) in timings.iter_mut().enumerate() {
                        let start = Instant::now();
                        for _ in 0..5000 {
                            // SAFETY: valid neighbour rectangle and NEON is present.
                            let result = unsafe {
                                if variant == 0 {
                                    generic::stats::<I16x8>(
                                        black_box(&src),
                                        stride,
                                        black_box(&rec),
                                        stride,
                                        offs,
                                        rect,
                                    )
                                } else {
                                    stats(
                                        black_box(&src),
                                        stride,
                                        black_box(&rec),
                                        stride,
                                        offs,
                                        rect,
                                    )
                                }
                            };
                            black_box(result);
                        }
                        *time = start.elapsed().as_secs_f64();
                    }
                    println!(
                        "SAO width={width} step={step} off={off} generic={} byte={} ratio={}",
                        timings[0],
                        timings[1],
                        timings[1] / timings[0]
                    );
                }
            }
        }
    }
}
