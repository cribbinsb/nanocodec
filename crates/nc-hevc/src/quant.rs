//! Quantisation (encoder choice) and scaling (normative, HEVC §8.6.2–8.6.3).
//!
//! Scaling lists are off, so the scaling factor `m` is 16 everywhere. The
//! forward quantiser is the HM dead-zone quantiser: the rounding offset is
//! 171/512 of a step for intra blocks and 85/512 for inter blocks.

use crate::transform::{COEFF_MAX, COEFF_MIN};

/// Bit depth of every sample (Main profile).
const BIT_DEPTH: i32 = 8;
/// `levelScale` of HEVC §8.6.3, indexed by `qP % 6`.
const LEVEL_SCALE: [i64; 6] = [40, 45, 51, 57, 64, 72];
/// Forward scale matching `LEVEL_SCALE` (`quantScales` of HM): the product
/// of the two is `2^20` within rounding.
const QUANT_SCALE: [i64; 6] = [26214, 23302, 20560, 18396, 16384, 14564];
/// The flat scaling factor `m` when scaling lists are disabled (§8.6.3).
const FLAT_SCALING_FACTOR: i64 = 16;
/// Base shift of the forward quantiser (HM `QUANT_SHIFT`).
const QUANT_SHIFT: i32 = 14;
/// Dynamic range of transform coefficients (HM `MAX_TR_DYNAMIC_RANGE`).
const TRANSFORM_RANGE: i32 = 15;
/// Intra rounding offset, in 1/512 of a quantisation step.
const INTRA_ROUNDING_512THS: i64 = 171;
/// Inter rounding offset: a wider dead zone, as residuals after motion
/// compensation are mostly noise.
const INTER_ROUNDING_512THS: i64 = 85;

/// Chroma QP for a luma QP when `ChromaArrayType == 1` (HEVC Table 8-10),
/// with zero chroma QP offsets.
#[must_use]
pub fn chroma_qp(luma_qp: i32) -> i32 {
    const TABLE_30_TO_43: [i32; 14] = [29, 30, 31, 32, 33, 33, 34, 34, 35, 35, 36, 36, 37, 37];
    let qpi = luma_qp.clamp(0, 57);
    match qpi {
        ..30 => qpi,
        30..=43 => TABLE_30_TO_43[(qpi - 30) as usize],
        _ => qpi - 6,
    }
}

/// The largest coefficient magnitude that [`quantize`] maps to level 0.
#[must_use]
pub fn largest_zero_coefficient(qp: i32, log2: u8, intra: bool) -> u64 {
    let (qbits, scale, offset) = quant_params(qp, log2, intra);
    // Level 0 while c * scale + offset < 2^qbits.
    (((1i64 << qbits) - offset - 1) / scale).max(0) as u64
}

/// `(qbits, scale, rounding offset)` of the forward quantiser.
fn quant_params(qp: i32, log2: u8, intra: bool) -> (i32, i64, i64) {
    let transform_shift = TRANSFORM_RANGE - BIT_DEPTH - i32::from(log2);
    let qbits = QUANT_SHIFT + qp / 6 + transform_shift;
    let rounding = if intra {
        INTRA_ROUNDING_512THS
    } else {
        INTER_ROUNDING_512THS
    };
    (
        qbits,
        QUANT_SCALE[(qp % 6) as usize],
        rounding << (qbits - 9),
    )
}

/// Quantise transform coefficients in place into levels.
pub fn quantize(coeffs: &mut [i32], qp: i32, log2: u8, intra: bool) {
    let (qbits, scale, offset) = quant_params(qp, log2, intra);
    for c in coeffs {
        let magnitude = (i64::from(c.unsigned_abs()) * scale + offset) >> qbits;
        let level = magnitude.min(i64::from(COEFF_MAX)) as i32;
        *c = if *c < 0 { -level } else { level };
    }
}

/// Scale levels back to transform coefficients (HEVC §8.6.3, eq. 8-309).
pub fn dequantize(levels: &[i32], qp: i32, log2: u8, out: &mut [i32]) {
    let bd_shift = BIT_DEPTH + i32::from(log2) - 5;
    let scale = FLAT_SCALING_FACTOR * LEVEL_SCALE[(qp % 6) as usize];
    let round = 1i64 << (bd_shift - 1);
    for (o, &l) in out.iter_mut().zip(levels) {
        let v = ((i64::from(l) * scale) << (qp / 6)) + round;
        *o = (v >> bd_shift).clamp(i64::from(COEFF_MIN), i64::from(COEFF_MAX)) as i32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chroma_qp_follows_table_8_10() {
        assert_eq!(chroma_qp(29), 29);
        assert_eq!(chroma_qp(30), 29);
        assert_eq!(chroma_qp(37), 34);
        assert_eq!(chroma_qp(43), 37);
        assert_eq!(chroma_qp(51), 45);
    }

    #[test]
    fn quantise_then_scale_errs_by_less_than_one_step() {
        // QP 4, 8x8: the step in the coefficient domain is 2^(15-8-3) = 16,
        // and the dead zone (offset 171/512) bounds the error below one step.
        let mut c = vec![100, -37, 0, 5];
        let orig = c.clone();
        quantize(&mut c, 4, 3, true);
        let mut d = vec![0; 4];
        dequantize(&c, 4, 3, &mut d);
        for (a, b) in orig.iter().zip(&d) {
            assert!((a - b).abs() < 16, "{orig:?} -> {d:?}");
        }
    }
}
