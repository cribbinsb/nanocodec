//! VP9 high-depth kernels against the scalar table: motion compensation,
//! deblocking and inverse transforms.

use super::{ROUNDS, SIDES, samples_at};
use crate::check::CheckReport;
use crate::rng::Rng;
use nc_common::BitDepth;
use nc_dsp::{DepthKernels, VP9_TAPS, Vp9Filter, Vp9FilterLimits, Vp9FilterWidth, Vp9Pass};

/// VP9 interpolation filters.
const VP9_FILTERS: [Vp9Filter; 4] = [
    Vp9Filter::Regular,
    Vp9Filter::Smooth,
    Vp9Filter::Sharp,
    Vp9Filter::Bilinear,
];

/// VP9 prediction at 10 and 12 bits (whole-row kernels of every width; the
/// height and phases random, zero and 1-D phases included).
pub(super) fn check_vp9_mc(
    depth: BitDepth,
    (cand, refer): (DepthKernels<'_>, DepthKernels<'_>),
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    for kind in VP9_FILTERS {
        for (i, &w) in SIDES.iter().enumerate() {
            let h = SIDES[(i + rng.below(3)) % SIDES.len()];
            let (span_w, span_h) = (w + VP9_TAPS - 1, h + VP9_TAPS - 1);
            for round in 0..ROUNDS {
                let source = samples_at(depth, span_w * span_h, round, rng);
                let phase = (rng.below(16) * rng.below(2), rng.below(16) * rng.below(2));
                let base = samples_at(depth, w * h, round, rng);
                let average = rng.below(2) == 0;
                let mut out = [base.clone(), base];
                for (k, kernels) in [cand, refer].into_iter().enumerate() {
                    kernels.vp9_convolve(
                        kind,
                        (&source, span_w),
                        phase,
                        (w, h),
                        (&mut out[k], w),
                        average,
                    );
                }
                report.cases += 1;
                if out[0] != out[1] {
                    report.failures.push(format!(
                        "u16 VP9 {depth:?} {kind:?} {w}x{h} {phase:?} average {average}: prediction differs"
                    ));
                }
            }
        }
    }
}

/// VP9 deblocking at 10 and 12 bits (every width, both directions, random and
/// flat-step samples, line counts up to 40 covering 4/8/16/32 groups + tails).
pub(super) fn check_vp9_deblock(
    depth: BitDepth,
    (cand, refer): (DepthKernels<'_>, DepthKernels<'_>),
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    const STRIDE: usize = 56;
    let max = depth.max();
    let flat_step = 1_i32 << depth.above_eight();
    for width in [
        Vp9FilterWidth::Four,
        Vp9FilterWidth::Eight,
        Vp9FilterWidth::Sixteen,
    ] {
        for vertical in [false, true] {
            for round in 0..ROUNDS * 4 {
                let base: Vec<u16> = if round % 2 == 0 {
                    let mid = (max / 2) + (rng.below(65) as i32 - 32);
                    let jump = rng.below(24) as i32 - 12;
                    (0..STRIDE * STRIDE)
                        .map(|idx| {
                            let (r, c) = (idx / STRIDE, idx % STRIDE);
                            let across_pos = if vertical { c } else { r };
                            let side_base = if across_pos < 8 { mid } else { mid + jump };
                            let jitter = rng.below((2 * flat_step + 1) as usize) as i32 - flat_step;
                            (side_base + jitter).clamp(0, max) as u16
                        })
                        .collect()
                } else {
                    samples_at(depth, STRIDE * STRIDE, round % ROUNDS, rng)
                };
                let limits =
                    Vp9FilterLimits::with_sharpness(1 + rng.below(63) as u8, rng.below(8) as u8);
                let lines = 1 + rng.below(40);
                let (step, along) = if vertical { (1, STRIDE) } else { (STRIDE, 1) };
                let at = (8 * STRIDE + 8, step, along);
                let mut out = [base.clone(), base];
                for (k, kernels) in [cand, refer].into_iter().enumerate() {
                    kernels.vp9_filter_edge(&mut out[k], at, lines, width, limits);
                }
                report.cases += 1;
                if out[0] != out[1] {
                    report.failures.push(format!(
                        "u16 VP9 deblocking {depth:?} {width:?} vertical {vertical} {lines} lines: differs"
                    ));
                }
            }
        }
    }
}

/// VP9 inverse transforms (`4x4..32x32` DCT/ADST) at 10 and 12 bits: DC-only,
/// EOB corners, asymmetric extents, in-range, boundary, and extreme inputs.
pub(super) fn check_vp9_inverse_high(
    depth: BitDepth,
    (cand, refer): (DepthKernels<'_>, DepthKernels<'_>),
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    let all_passes = [
        (Vp9Pass::Dct, Vp9Pass::Dct),
        (Vp9Pass::Dct, Vp9Pass::Adst),
        (Vp9Pass::Adst, Vp9Pass::Dct),
        (Vp9Pass::Adst, Vp9Pass::Adst),
    ];
    for log2 in 2..=5_u8 {
        let side = 1_usize << log2;
        let stride = side + 8;
        let passes_list: &[_] = if log2 == 5 {
            &all_passes[..1]
        } else {
            &all_passes
        };
        for &passes in passes_list {
            for mode in 0..6 {
                let (nz_r, nz_c) = match mode {
                    0 => (0, 0),
                    1 => (1, 1),
                    2 => (1 + rng.below(4.min(side)), 1 + rng.below(4.min(side))),
                    3 => (1 + rng.below(8.min(side)), 1 + rng.below(8.min(side))),
                    4 => (1 + rng.below(side), 1 + rng.below(side)),
                    _ => (side, side),
                };
                let coeff_lim = (1_i32 << (7 + depth.bits())) - 1;
                let coeffs: Vec<i32> = (0..side * side)
                    .map(|idx| {
                        if idx / side >= nz_r || idx % side >= nz_c {
                            return 0;
                        }
                        match mode {
                            1 if rng.below(3) == 0 => 0,
                            2 | 3 => rng.below(4097) as i32 - 2048,
                            4 => rng.below(24_001) as i32 - 12_000,
                            _ => {
                                rng.below((2 * coeff_lim + 1).min(500_000) as usize) as i32
                                    - coeff_lim.min(250_000)
                            }
                        }
                    })
                    .collect();
                let base = samples_at(depth, side * stride, mode, rng);
                let mut out = [base.clone(), base];
                for (k, kernels) in [cand, refer].into_iter().enumerate() {
                    kernels.vp9_inverse_add(
                        log2,
                        passes,
                        &coeffs,
                        (nz_r, nz_c),
                        (&mut out[k], stride),
                    );
                }
                report.cases += 1;
                if out[0] != out[1] {
                    report.failures.push(format!(
                        "u16 VP9 inverse {depth:?} {side}x{side} {passes:?} extent ({nz_r},{nz_c}): differs"
                    ));
                }
            }
        }
    }
}
