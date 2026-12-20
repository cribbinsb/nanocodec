//! The NEON (and SVE2) instantiations of the high-bit-depth AV1
//! motion-compensation kernels and their function tables.

use super::halves::{unscaled_prep_halves, unscaled_put_halves};
use super::{
    Av1Filters, Av1McAxis, Av1Taps, BitDepth, HighAv1McFns, PlaneView, PlaneViewMut,
    scaled_prep_lanes, scaled_put_lanes, unscaled_prep_lanes, unscaled_put_lanes,
};
use crate::mc::av1::high_blend::neon::NEON_BLENDS;
#[cfg(target_os = "linux")]
use crate::simd::neon::I16x8Sve2;
use crate::simd::neon::{I16x4, I16x8};

#[inline(always)]
unsafe fn load_four_tap_row(src: *const u16) -> core::arch::aarch64::int16x8_t {
    // SAFETY: the NEON caller checked the eight-word footprint.
    unsafe {
        let mut samples = core::arch::aarch64::vld1q_s16(src.cast());
        // Read the row once. LLVM otherwise splits the load because
        // the eighth word does not contribute to the four outputs.
        core::arch::asm!(
            "// {samples:v}",
            samples = inout(vreg) samples,
            options(pure, nomem, nostack, preserves_flags),
        );
        samples
    }
}

/// 4x4 horizontal pass with the single-load lane multiply
/// schedule in dav1d 1.5.4 `src/arm/64/mc16.S` (BSD-2-Clause).
#[inline]
#[target_feature(enable = "neon")]
pub(super) unsafe fn put_horizontal_4x4(
    (src, ss): (*const u16, usize),
    (dst, ds): (*mut u16, usize),
    taps: &[i16; 8],
    depth: BitDepth,
) {
    use core::arch::aarch64::{
        vdup_n_u16, vdupq_n_s32, vextq_s16, vget_low_s16, vld1_s16, vmin_u16, vmlal_lane_s16,
        vqrshrun_n_s32, vst1_u16,
    };

    let first = super::AV1_FILTER_BEFORE;
    // SAFETY: the caller checked that its source and destination
    // cover eight input words and four output words per row.
    unsafe {
        let coeff = vld1_s16(taps.as_ptr().add(2));
        let limit = vdup_n_u16(depth.max() as u16);
        let round = vdupq_n_s32(1 << (super::inter_round0(depth) - 1));
        for y in 0..4 {
            let samples = load_four_tap_row(src.add((y + first) * ss + 2));
            let sum = vmlal_lane_s16::<0>(round, vget_low_s16(samples), coeff);
            let sum =
                vmlal_lane_s16::<1>(sum, vget_low_s16(vextq_s16::<1>(samples, samples)), coeff);
            let sum =
                vmlal_lane_s16::<2>(sum, vget_low_s16(vextq_s16::<2>(samples, samples)), coeff);
            let sum =
                vmlal_lane_s16::<3>(sum, vget_low_s16(vextq_s16::<3>(samples, samples)), coeff);
            let filtered = vmin_u16(vqrshrun_n_s32::<7>(sum), limit);
            vst1_u16(dst.add(y * ds), filtered);
        }
    }
}

/// Four-tap vertical schedule from dav1d 1.5.4's 4x2/4x4
/// `src/arm/64/mc16.S` (BSD-2-Clause). The seven input rows stay in
/// registers and contribute to four adjacent output rows.
#[inline]
#[target_feature(enable = "neon")]
pub(super) unsafe fn put_vertical_4x4(
    (src, ss): (*const u16, usize),
    (dst, ds): (*mut u16, usize),
    taps: &[i16; 8],
    depth: BitDepth,
) {
    use core::arch::aarch64::{
        int16x4_t, vdupq_n_u16, vget_high_u16, vget_low_u16, vld1_s16, vminq_u16,
        vqrshrun_high_n_s32, vqrshrun_n_s32, vst1_u16,
    };

    // SAFETY: the caller has NEON and validated all source and output rows.
    unsafe {
        let coeff = vld1_s16(taps.as_ptr().add(2));
        let rows: [int16x4_t; 7] = std::array::from_fn(|r| {
            vld1_s16(src.add((r + 2) * ss + super::AV1_FILTER_BEFORE).cast())
        });
        let limit = vdupq_n_u16(depth.max() as u16);
        for r in [0, 2] {
            let a = four_tap_sum(&rows[r..r + 4], coeff);
            let b = four_tap_sum(&rows[r + 1..r + 5], coeff);
            let narrowed = vqrshrun_high_n_s32::<7>(vqrshrun_n_s32::<7>(a), b);
            let out = vminq_u16(narrowed, limit);
            vst1_u16(dst.add(r * ds), vget_low_u16(out));
            vst1_u16(dst.add((r + 1) * ds), vget_high_u16(out));
        }
    }
}

#[inline(always)]
unsafe fn four_tap_sum(
    rows: &[core::arch::aarch64::int16x4_t],
    coeff: core::arch::aarch64::int16x4_t,
) -> core::arch::aarch64::int32x4_t {
    use core::arch::aarch64::{vmlal_lane_s16, vmull_lane_s16};
    // SAFETY: the caller enables NEON.
    unsafe {
        let sum = vmull_lane_s16::<0>(rows[0], coeff);
        let sum = vmlal_lane_s16::<1>(sum, rows[1], coeff);
        let sum = vmlal_lane_s16::<2>(sum, rows[2], coeff);
        vmlal_lane_s16::<3>(sum, rows[3], coeff)
    }
}

#[inline(always)]
unsafe fn horizontal_four_tap_sum(
    src: *const u16,
    coeff: core::arch::aarch64::int16x4_t,
) -> core::arch::aarch64::int32x4_t {
    use core::arch::aarch64::{vextq_s16, vget_low_s16};
    // SAFETY: NEON and the eight-word source row are required by the caller.
    unsafe {
        let samples = load_four_tap_row(src);
        let taps = [
            vget_low_s16(samples),
            vget_low_s16(vextq_s16::<1>(samples, samples)),
            vget_low_s16(vextq_s16::<2>(samples, samples)),
            vget_low_s16(vextq_s16::<3>(samples, samples)),
        ];
        four_tap_sum(&taps, coeff)
    }
}

/// dav1d 1.5.4's four-tap 4x4 two-axis schedule, with intermediate
/// four-word rows retained in NEON registers (`mc16.S`, BSD-2-Clause).
#[inline]
#[target_feature(enable = "neon")]
unsafe fn put_both_4x4<const R0: i32, const R1: i32>(
    (src, ss): (*const u16, usize),
    (dst, ds): (*mut u16, usize),
    (fx, fy): Av1Taps<'_>,
    depth: BitDepth,
) {
    use core::arch::aarch64::{
        int16x4_t, vdupq_n_u16, vextq_s16, vget_high_u16, vget_low_s16, vget_low_u16, vld1_s16,
        vminq_u16, vqrshrn_n_s32, vqrshrun_high_n_s32, vqrshrun_n_s32, vst1_u16,
    };
    // SAFETY: the fixed window includes seven rows and a full load per row.
    unsafe {
        let cx = vld1_s16(fx.as_ptr().add(2));
        let cy = vld1_s16(fy.as_ptr().add(2));
        let rows: [int16x4_t; 7] = std::array::from_fn(|r| {
            let samples = load_four_tap_row(src.add((r + 2) * ss + 2));
            let taps = [
                vget_low_s16(samples),
                vget_low_s16(vextq_s16::<1>(samples, samples)),
                vget_low_s16(vextq_s16::<2>(samples, samples)),
                vget_low_s16(vextq_s16::<3>(samples, samples)),
            ];
            vqrshrn_n_s32::<R0>(four_tap_sum(&taps, cx))
        });
        let limit = vdupq_n_u16(depth.max() as u16);
        for r in [0, 2] {
            let a = four_tap_sum(&rows[r..r + 4], cy);
            let b = four_tap_sum(&rows[r + 1..r + 5], cy);
            let words = vqrshrun_high_n_s32::<R1>(vqrshrun_n_s32::<R1>(a), b);
            let out = vminq_u16(words, limit);
            vst1_u16(dst.add(r * ds), vget_low_u16(out));
            vst1_u16(dst.add((r + 1) * ds), vget_high_u16(out));
        }
    }
}

#[inline]
fn check_4x4_put(
    (src, ss): (&[u16], usize),
    (dst, ds): (&mut [u16], usize),
) -> ((*const u16, usize), (*mut u16, usize)) {
    assert!(
        crate::bounds::holds_rect(
            src.len(),
            ss,
            4 + super::AV1_FILTER_TAPS - 1,
            4 + super::AV1_FILTER_TAPS - 1
        ) && crate::bounds::holds_rect(dst.len(), ds, 4, 4),
        "AV1 u16 put window or destination too small"
    );
    ((src.as_ptr(), ss), (dst.as_mut_ptr(), ds))
}

#[target_feature(enable = "neon")]
unsafe fn put_w4(
    src: (&[u16], usize),
    dst: (&mut [u16], usize),
    h: usize,
    taps: Av1Taps<'_>,
    depth: BitDepth,
) {
    if h == 4 {
        let (fx, fy) = taps;
        let center = super::AV1_FILTER_BEFORE;
        let can_be_identity = (fx[center] | fy[center]) & super::IDENTITY_TAPS[center] != 0;
        if can_be_identity {
            let horizontal_identity = *fx == super::IDENTITY_TAPS;
            let vertical_identity = *fy == super::IDENTITY_TAPS;
            if horizontal_identity != vertical_identity {
                let coefficients = if horizontal_identity { fy } else { fx };
                if super::tap_pair_count(coefficients) == 2 {
                    let (source, output) = check_4x4_put(src, dst);
                    // SAFETY: the one-axis width-four footprint was just checked.
                    unsafe {
                        if horizontal_identity {
                            put_vertical_4x4(source, output, coefficients, depth);
                        } else {
                            put_horizontal_4x4(source, output, coefficients, depth);
                        }
                    }
                    return;
                }
            }
        } else if super::tap_pair_count(fx) <= 2 && super::tap_pair_count(fy) <= 2 {
            let (source, output) = check_4x4_put(src, dst);
            // SAFETY: the checked footprint includes every tap of both axes.
            unsafe {
                if depth.bits() == 12 {
                    put_both_4x4::<5, 9>(source, output, taps, depth);
                } else {
                    put_both_4x4::<3, 11>(source, output, taps, depth);
                }
            }
            return;
        }
    }
    // SAFETY: NEON is enabled by this wrapper.
    unsafe { put_w4_general(src, dst, h, taps, depth) }
}

// Keep general filter scheduling and its stack frame outside 4x4 edges.
#[inline(never)]
#[target_feature(enable = "neon")]
unsafe fn put_w4_general(
    src: (&[u16], usize),
    dst: (&mut [u16], usize),
    h: usize,
    taps: Av1Taps<'_>,
    depth: BitDepth,
) {
    // SAFETY: NEON is enabled by this wrapper.
    unsafe { unscaled_put_halves::<I16x8, 4, false>(src, dst, h, taps, depth) }
}

/// Pack the four result rows using the dav1d 4x4 prep schedule.
/// Short-filter rounded results fit signed 16 bits before bias.
#[inline(always)]
unsafe fn store_prep_4x4<const ROUND: i32>(
    dst: *mut i16,
    [a, b, c, d]: [core::arch::aarch64::int32x4_t; 4],
    depth: BitDepth,
) {
    use core::arch::aarch64::{
        int16x8x2_t, vdupq_n_s16, vqrshrn_high_n_s32, vqrshrn_n_s32, vst1q_s16_x2, vsubq_s16,
    };
    // SAFETY: the caller validated the packed output and enables NEON.
    unsafe {
        let bias = vdupq_n_s16(super::av1_compound_bias(depth) as i16);
        let top = vqrshrn_high_n_s32::<ROUND>(vqrshrn_n_s32::<ROUND>(a), b);
        let bottom = vqrshrn_high_n_s32::<ROUND>(vqrshrn_n_s32::<ROUND>(c), d);
        vst1q_s16_x2(
            dst,
            int16x8x2_t(vsubq_s16(top, bias), vsubq_s16(bottom, bias)),
        );
    }
}

#[inline(always)]
unsafe fn vertical_four_tap_sums(
    rows: &[core::arch::aarch64::int16x4_t; 7],
    coeff: core::arch::aarch64::int16x4_t,
) -> [core::arch::aarch64::int32x4_t; 4] {
    // SAFETY: the caller enables NEON.
    unsafe { std::array::from_fn(|r| four_tap_sum(&rows[r..r + 4], coeff)) }
}

/// One-axis 4x4 prep follows dav1d 1.5.4's single-load horizontal and
/// seven-row vertical schedules (`src/arm/64/mc16.S`, BSD-2-Clause).
#[inline]
#[target_feature(enable = "neon")]
unsafe fn prep_single_4x4<const ROUND: i32, const VERTICAL: bool>(
    (src, ss): (*const u16, usize),
    dst: *mut i16,
    taps: &[i16; 8],
    depth: BitDepth,
) {
    use core::arch::aarch64::{int16x4_t, vld1_s16};
    // SAFETY: the caller checked the source and output footprint.
    unsafe {
        let coeff = vld1_s16(taps.as_ptr().add(2));
        let first = super::AV1_FILTER_BEFORE;
        let sums = if VERTICAL {
            let rows: [int16x4_t; 7] =
                std::array::from_fn(|r| vld1_s16(src.add((r + 2) * ss + first).cast()));
            vertical_four_tap_sums(&rows, coeff)
        } else {
            std::array::from_fn(|r| horizontal_four_tap_sum(src.add((r + first) * ss + 2), coeff))
        };
        store_prep_4x4::<ROUND>(dst, sums, depth);
    }
}

#[inline(never)]
#[target_feature(enable = "neon")]
unsafe fn prep_both_4x4<const R0: i32>(
    (src, ss): (*const u16, usize),
    dst: *mut i16,
    (fx, fy): Av1Taps<'_>,
    depth: BitDepth,
) {
    use core::arch::aarch64::{int16x4_t, vld1_s16, vqrshrn_n_s32};
    // SAFETY: the caller checked the padded source and packed output.
    unsafe {
        let cx = vld1_s16(fx.as_ptr().add(2));
        let cy = vld1_s16(fy.as_ptr().add(2));
        let first = src.add(2 * ss + 2);
        let rows: [int16x4_t; 7] = std::array::from_fn(|r| {
            vqrshrn_n_s32::<R0>(horizontal_four_tap_sum(first.add(r * ss), cx))
        });
        store_prep_4x4::<{ super::INTER_ROUND1_COMPOUND as i32 }>(
            dst,
            vertical_four_tap_sums(&rows, cy),
            depth,
        );
    }
}

#[inline]
fn prep_4x4_fits((src, ss): (&[u16], usize), dst_len: usize) -> bool {
    crate::bounds::holds_rect(
        src.len(),
        ss,
        4 + super::AV1_FILTER_TAPS - 1,
        4 + super::AV1_FILTER_TAPS - 1,
    ) && dst_len >= 16
}

#[target_feature(enable = "neon")]
unsafe fn prep_w4(
    src: (&[u16], usize),
    dst: (&mut [i16], usize),
    h: usize,
    taps: Av1Taps<'_>,
    depth: BitDepth,
) {
    if h == 4 && dst.1 == 4 && matches!(depth.bits(), 8 | 10 | 12) {
        let (fx, fy) = taps;
        let center = super::AV1_FILTER_BEFORE;
        let can_be_identity = (fx[center] | fy[center]) & super::IDENTITY_TAPS[center] != 0;
        if can_be_identity {
            let horizontal_identity = *fx == super::IDENTITY_TAPS;
            let vertical_identity = *fy == super::IDENTITY_TAPS;
            if horizontal_identity != vertical_identity {
                let coeff = if horizontal_identity { fy } else { fx };
                if super::tap_pair_count(coeff) == 2 && prep_4x4_fits(src, dst.0.len()) {
                    let source = (src.0.as_ptr(), src.1);
                    let output = dst.0.as_mut_ptr();
                    // SAFETY: the four-tap footprint was checked and output is packed.
                    unsafe {
                        match (horizontal_identity, depth.bits() == 12) {
                            (true, true) => {
                                prep_single_4x4::<5, true>(source, output, coeff, depth);
                            }
                            (true, false) => {
                                prep_single_4x4::<3, true>(source, output, coeff, depth);
                            }
                            (false, true) => {
                                prep_single_4x4::<5, false>(source, output, coeff, depth);
                            }
                            (false, false) => {
                                prep_single_4x4::<3, false>(source, output, coeff, depth);
                            }
                        }
                    }
                    return;
                }
            }
        } else if super::tap_pair_count(fx) <= 2
            && super::tap_pair_count(fy) <= 2
            && prep_4x4_fits(src, dst.0.len())
        {
            let source = (src.0.as_ptr(), src.1);
            let output = dst.0.as_mut_ptr();
            // SAFETY: the window includes both axes and the output is packed.
            unsafe {
                if depth.bits() == 12 {
                    prep_both_4x4::<5>(source, output, taps, depth);
                } else {
                    prep_both_4x4::<3>(source, output, taps, depth);
                }
            }
            return;
        }
    }
    // SAFETY: NEON is enabled. The general path validates all other windows.
    unsafe { prep_w4_general(src, dst, h, taps, depth) }
}

#[inline(never)]
#[target_feature(enable = "neon")]
unsafe fn prep_w4_general(
    src: (&[u16], usize),
    dst: (&mut [i16], usize),
    h: usize,
    taps: Av1Taps<'_>,
    depth: BitDepth,
) {
    // SAFETY: NEON is enabled by this wrapper.
    unsafe { unscaled_prep_halves::<I16x8, 4, false>(src, dst, h, taps, depth) }
}

macro_rules! neon_unscaled {
    ($put:ident, $prep:ident, $w:literal) => {
        #[target_feature(enable = "neon")]
        unsafe fn $put(
            src: (&[u16], usize),
            dst: (&mut [u16], usize),
            h: usize,
            taps: Av1Taps<'_>,
            depth: BitDepth,
        ) {
            // SAFETY: NEON is enabled by this wrapper.
            unsafe { unscaled_put_lanes::<I16x8, $w, false>(src, dst, h, taps, depth) }
        }

        #[target_feature(enable = "neon")]
        unsafe fn $prep(
            src: (&[u16], usize),
            dst: (&mut [i16], usize),
            h: usize,
            taps: Av1Taps<'_>,
            depth: BitDepth,
        ) {
            // SAFETY: NEON is enabled by this wrapper.
            unsafe { unscaled_prep_lanes::<I16x8, $w, false>(src, dst, h, taps, depth) }
        }
    };
}

neon_unscaled!(put_w8, prep_w8, 8);
neon_unscaled!(put_w16, prep_w16, 16);
neon_unscaled!(put_w32, prep_w32, 32);
neon_unscaled!(put_w64, prep_w64, 64);

// Keep the SVE2 loop's stack frame out of the width entry point so the
// common short filters branch straight to the existing NEON functions.
#[cfg(target_os = "linux")]
#[inline(never)]
#[target_feature(enable = "neon")]
unsafe fn put_full_taps_sve2<const W: usize>(
    src: (&[u16], usize),
    dst: (&mut [u16], usize),
    h: usize,
    taps: Av1Taps<'_>,
    depth: BitDepth,
) {
    // SAFETY: these functions are only reached from the SVE2 table.
    unsafe { unscaled_put_lanes::<I16x8Sve2, W, false>(src, dst, h, taps, depth) }
}

#[cfg(target_os = "linux")]
#[inline(never)]
#[target_feature(enable = "neon")]
unsafe fn prep_full_taps_sve2<const W: usize>(
    src: (&[u16], usize),
    dst: (&mut [i16], usize),
    h: usize,
    taps: Av1Taps<'_>,
    depth: BitDepth,
) {
    // SAFETY: these functions are only reached from the SVE2 table.
    unsafe { unscaled_prep_lanes::<I16x8Sve2, W, false>(src, dst, h, taps, depth) }
}

#[cfg(target_os = "linux")]
fn check_horizontal_sve2<const W: usize>(
    (src, ss): (&[u16], usize),
    (dst_len, ds): (usize, usize),
    h: usize,
) {
    assert!(
        h > 0
            && h <= super::KERNEL_EDGE
            && src.len()
                >= (h + super::AV1_FILTER_BEFORE - 1) * ss + W + super::AV1_FILTER_TAPS - 1
            && dst_len >= (h - 1) * ds + W,
        "AV1 u16 horizontal window or destination too small"
    );
}

#[cfg(target_os = "linux")]
fn check_vertical_sve2<const W: usize>(
    (src, ss): (&[u16], usize),
    (dst_len, ds): (usize, usize),
    h: usize,
) {
    assert!(
        h > 0
            && h <= super::KERNEL_EDGE
            && src.len() >= (h + super::AV1_FILTER_TAPS - 2) * ss + W + super::AV1_FILTER_BEFORE
            && dst_len >= (h - 1) * ds + W,
        "AV1 u16 vertical window or destination too small"
    );
}

#[cfg(target_os = "linux")]
macro_rules! neon_sve2_unscaled {
    ($put:ident, $prep:ident, $w:literal, $neon_put:ident, $neon_prep:ident) => {
        unsafe fn $put(
            src: (&[u16], usize),
            dst: (&mut [u16], usize),
            h: usize,
            taps: Av1Taps<'_>,
            depth: BitDepth,
        ) {
            // SAFETY: the SVE2 table also requires NEON.
            unsafe {
                if taps.0[0] != 0 || taps.0[7] != 0 {
                    if *taps.1 == super::IDENTITY_TAPS {
                        check_horizontal_sve2::<$w>(src, (dst.0.len(), dst.1), h);
                        let rounding = 1 << (super::inter_round0(depth) - 1);
                        super::horizontal_sve2::filter::<{ $w == 8 }, true, 7>(
                            src,
                            (dst.0.as_mut_ptr(), dst.1),
                            ($w, h),
                            taps.0,
                            depth.max() as i16,
                            rounding,
                        );
                    } else {
                        put_full_taps_sve2::<$w>(src, dst, h, taps, depth);
                    }
                } else if (taps.1[0] | taps.1[1] | taps.1[6] | taps.1[7]) != 0
                    && *taps.0 == super::IDENTITY_TAPS
                {
                    check_vertical_sve2::<$w>(src, (dst.0.len(), dst.1), h);
                    super::vertical_sve2::filter::<true, 7>(
                        src,
                        (dst.0.as_mut_ptr(), dst.1),
                        ($w, h),
                        taps.1,
                        depth.max() as i16,
                    );
                } else {
                    $neon_put(src, dst, h, taps, depth);
                }
            }
        }

        unsafe fn $prep(
            src: (&[u16], usize),
            dst: (&mut [i16], usize),
            h: usize,
            taps: Av1Taps<'_>,
            depth: BitDepth,
        ) {
            // SAFETY: the SVE2 table also requires NEON.
            unsafe {
                if taps.0[0] != 0 || taps.0[7] != 0 {
                    if *taps.1 == super::IDENTITY_TAPS {
                        check_horizontal_sve2::<$w>(src, (dst.0.len(), dst.1), h);
                        let out = (dst.0.as_mut_ptr().cast(), dst.1);
                        let bias = super::av1_compound_bias(depth) as i16;
                        if depth.bits() == 12 {
                            super::horizontal_sve2::filter::<{ $w == 8 }, false, 5>(
                                src,
                                out,
                                ($w, h),
                                taps.0,
                                bias,
                                0,
                            );
                        } else {
                            super::horizontal_sve2::filter::<{ $w == 8 }, false, 3>(
                                src,
                                out,
                                ($w, h),
                                taps.0,
                                bias,
                                0,
                            );
                        }
                    } else {
                        prep_full_taps_sve2::<$w>(src, dst, h, taps, depth);
                    }
                } else if (taps.1[0] != 0 || taps.1[7] != 0) && *taps.0 == super::IDENTITY_TAPS {
                    check_vertical_sve2::<$w>(src, (dst.0.len(), dst.1), h);
                    let out = (dst.0.as_mut_ptr().cast(), dst.1);
                    let bias = super::av1_compound_bias(depth) as i16;
                    if depth.bits() == 12 {
                        super::vertical_sve2::filter::<false, 5>(src, out, ($w, h), taps.1, bias);
                    } else {
                        super::vertical_sve2::filter::<false, 3>(src, out, ($w, h), taps.1, bias);
                    }
                } else {
                    $neon_prep(src, dst, h, taps, depth);
                }
            }
        }
    };
}

#[cfg(target_os = "linux")]
neon_sve2_unscaled!(put_sve2_w8, prep_sve2_w8, 8, put_w8, prep_w8);
#[cfg(target_os = "linux")]
neon_sve2_unscaled!(put_sve2_w16, prep_sve2_w16, 16, put_w16, prep_w16);
#[cfg(target_os = "linux")]
neon_sve2_unscaled!(put_sve2_w32, prep_sve2_w32, 32, put_w32, prep_w32);
#[cfg(target_os = "linux")]
neon_sve2_unscaled!(put_sve2_w64, prep_sve2_w64, 64, put_w64, prep_w64);

#[target_feature(enable = "neon")]
unsafe fn scaled_put_neon(
    filters: Av1Filters,
    window: &PlaneView<'_, u16>,
    size: (usize, usize),
    axes: (Av1McAxis, Av1McAxis),
    dst: &mut PlaneViewMut<'_, u16>,
    depth: BitDepth,
) {
    // SAFETY: NEON is enabled by this wrapper.
    unsafe { scaled_put_lanes::<I16x4, I16x8, I16x8>(filters, window, size, axes, dst, depth) }
}

#[target_feature(enable = "neon")]
unsafe fn scaled_prep_neon(
    filters: Av1Filters,
    window: &PlaneView<'_, u16>,
    size: (usize, usize),
    axes: (Av1McAxis, Av1McAxis),
    dst: (&mut [i16], usize),
    depth: BitDepth,
) {
    // SAFETY: NEON is enabled by this wrapper.
    unsafe { scaled_prep_lanes::<I16x4, I16x8, I16x8>(filters, window, size, axes, dst, depth) }
}

pub(super) const NEON_FNS: HighAv1McFns = HighAv1McFns {
    put: [put_w4, put_w8, put_w16, put_w32, put_w64],
    prep: [prep_w4, prep_w8, prep_w16, prep_w32, prep_w64],
    scaled_put: scaled_put_neon,
    scaled_prep: scaled_prep_neon,
    warp8x8: crate::mc::av1::warp_neon::word,
    blend: NEON_BLENDS,
};

#[cfg(target_os = "linux")]
pub(super) const SVE2_FNS: HighAv1McFns = HighAv1McFns {
    put: [
        put_w4,
        put_sve2_w8,
        put_sve2_w16,
        put_sve2_w32,
        put_sve2_w64,
    ],
    prep: [
        prep_w4,
        prep_sve2_w8,
        prep_sve2_w16,
        prep_sve2_w32,
        prep_sve2_w64,
    ],
    ..NEON_FNS
};
