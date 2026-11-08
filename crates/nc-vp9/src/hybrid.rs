//! VP9 4×4 hybrid DCT/ADST transforms for directional intra prediction.
//!
//! Integer sine stages and pass order follow libvpx v1.16.0
//! `vp9/encoder/vp9_dct.c`, `vp9/common/vp9_idct.c` and
//! `vpx_dsp/inv_txfm.c` (`WebM` Project, BSD-3-Clause; see `THIRD_PARTY.md`).
//! Chroma and inter residuals still use `DCT_DCT`; lossless uses the WHT path.

use nc_common::decode::{DecodeError, Result};

use crate::dct::{forward_1d, inverse_1d};
use crate::tables::{AC_QUANT, DC_QUANT};

const SIN1: i64 = 5283;
const SIN2: i64 = 9929;
const SIN3: i64 = 13377;
const SIN4: i64 = 15212;

/// Column/row transform pair, in VP9's normative transform-type order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transform {
    /// DC intra, chroma, or inter prediction.
    DctDct,
    /// Vertical intra prediction: sine columns and cosine rows.
    AdstDct,
    /// Horizontal intra prediction: cosine columns and sine rows.
    DctAdst,
    /// True-motion prediction: sine in both dimensions.
    AdstAdst,
}

fn round(value: i64) -> i32 {
    ((value + (1 << 13)) >> 14) as i32
}

fn wrap(value: i32) -> i32 {
    i32::from(value as i16)
}

fn forward_adst(input: [i32; 4]) -> [i32; 4] {
    let [a, b, c, d] = input.map(i64::from);
    let first = SIN1 * a + SIN2 * b + SIN4 * d;
    let middle = SIN3 * (a + b - d);
    let last = SIN4 * a - SIN1 * b + SIN2 * d;
    let third = SIN3 * c;
    [
        round(first + third),
        round(middle),
        round(last - third),
        round(last - first + third),
    ]
}

fn inverse_adst(input: [i32; 4]) -> [i32; 4] {
    let [a, b, c, d] = input.map(i64::from);
    let first = SIN1 * a + SIN4 * c + SIN2 * d;
    let second = SIN2 * a - SIN1 * c - SIN4 * d;
    let middle = SIN3 * b;
    let difference = i64::from(wrap((a - c + d) as i32));
    [
        wrap(round(first + middle)),
        wrap(round(second + middle)),
        wrap(round(SIN3 * difference)),
        wrap(round(first + second - middle)),
    ]
}

impl Transform {
    fn columns_adst(self) -> bool {
        matches!(self, Self::AdstDct | Self::AdstAdst)
    }
    fn rows_adst(self) -> bool {
        matches!(self, Self::DctAdst | Self::AdstAdst)
    }
}

fn forward(input: &[i32; 16], transform: Transform) -> [i32; 16] {
    let mut columns = [0; 16];
    for x in 0..4 {
        let mut column = std::array::from_fn(|y| input[y * 4 + x] * 16);
        if x == 0 && column[0] != 0 {
            column[0] += 1;
        }
        let transformed = if transform.columns_adst() {
            forward_adst(column)
        } else {
            forward_1d(column)
        };
        for y in 0..4 {
            columns[y * 4 + x] = transformed[y];
        }
    }
    let mut output = [0; 16];
    for y in 0..4 {
        let row = std::array::from_fn(|x| columns[y * 4 + x]);
        let transformed = if transform.rows_adst() {
            forward_adst(row)
        } else {
            forward_1d(row)
        };
        for x in 0..4 {
            output[y * 4 + x] = (transformed[x] + 1) >> 2;
        }
    }
    output
}

fn inverse(input: &[i32; 16], transform: Transform) -> [i32; 16] {
    let mut rows = [0; 16];
    for y in 0..4 {
        let row = std::array::from_fn(|x| input[y * 4 + x]);
        let transformed = if transform.rows_adst() {
            inverse_adst(row)
        } else {
            inverse_1d(row)
        };
        rows[y * 4..y * 4 + 4].copy_from_slice(&transformed);
    }
    let mut output = [0; 16];
    for x in 0..4 {
        let column = std::array::from_fn(|y| rows[y * 4 + x]);
        let transformed = if transform.columns_adst() {
            inverse_adst(column)
        } else {
            inverse_1d(column)
        };
        for y in 0..4 {
            output[y * 4 + x] = (transformed[y] + 8) >> 4;
        }
    }
    output
}

/// Quantize an 8-bit residual with the selected hybrid transform and native qindex.
pub(crate) fn quantize(input: &[i32; 16], qindex: u8, transform: Transform) -> [i32; 16] {
    let transformed = forward(input, transform);
    std::array::from_fn(|i| {
        let step = if i == 0 {
            DC_QUANT[usize::from(qindex)]
        } else {
            AC_QUANT[usize::from(qindex)]
        };
        let value = transformed[i];
        value.signum() * ((value.abs() + step / 2) / step)
    })
}

/// Dequantize and reconstruct a 4×4 residual; add to prediction and clip afterwards.
pub(crate) fn reconstruct(
    coefficients: &[i32; 16],
    qindex: u8,
    transform: Transform,
) -> Result<[i32; 16]> {
    let mut dequantized = [0; 16];
    for (index, &coefficient) in coefficients.iter().enumerate() {
        let step = if index == 0 {
            DC_QUANT[usize::from(qindex)]
        } else {
            AC_QUANT[usize::from(qindex)]
        };
        let value = coefficient
            .checked_mul(step)
            .filter(|&v| i16::try_from(v).is_ok())
            .ok_or(DecodeError::Unsupported(
                "VP9 hybrid coefficient exceeds 16-bit subset",
            ))?;
        dequantized[index] = value;
    }
    Ok(inverse(&dequantized, transform))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_original_libvpx_forward_and_inverse() {
        // Original vp9_fht4x4_c and vp9_iht4x4_16_add_c from pinned v1.16.0.
        // Inverse outputs use a 128 predictor; none clips, so subtracting 128
        // gives the exact residual and tests both axis order and rounding.
        let input = [
            17, -23, 55, -101, 37, 0, -7, 85, -92, 41, 5, -64, 3, 72, -18, 29,
        ];
        let coefficients = [
            45, -31, 17, -9, 83, -22, 6, 33, -66, 14, -20, 7, 11, -3, 24, -40,
        ];
        let forward_expected = [
            [
                78, 101, -422, -126, -117, 209, 113, 807, 58, 405, -130, 263, -738, 215, -967, 251,
            ],
            [
                122, 0, -409, -399, -53, 89, 81, 606, 160, 413, 7, 385, -724, 294, -984, 353,
            ],
            [
                69, 245, -342, -169, -199, 72, 7, 822, -72, 406, -60, 282, -712, 245, -1006, 88,
            ],
            [
                147, 179, -303, -442, -95, 3, -10, 612, 11, 395, 65, 429, -725, 320, -1019, 193,
            ],
        ];
        let inverse_expected = [
            [2, 1, 4, 5, 3, 1, 7, 6, 2, 3, -2, 8, -5, -2, -5, -5],
            [1, 0, 2, 2, 4, 1, 9, 6, 3, 4, 1, 10, -4, -2, -4, -3],
            [1, 0, 4, 6, 2, 0, 7, 7, 0, 3, -2, 8, -3, -2, -5, -6],
            [0, 0, 1, 3, 2, -1, 8, 7, 1, 4, 0, 11, -3, -1, -4, -4],
        ];
        for (index, transform) in [
            Transform::DctDct,
            Transform::AdstDct,
            Transform::DctAdst,
            Transform::AdstAdst,
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(forward(&input, transform), forward_expected[index]);
            assert_eq!(inverse(&coefficients, transform), inverse_expected[index]);
        }
    }

    #[test]
    fn dct_path_matches_existing_kernel() {
        for seed in 0..32 {
            let input = std::array::from_fn(|i| ((i * 17 + seed * 31) % 511) as i32 - 255);
            for qindex in [1, 33, 100, 255] {
                let coefficients = quantize(&input, qindex, Transform::DctDct);
                assert_eq!(coefficients, crate::dct::quantize(&input, qindex));
                assert_eq!(
                    reconstruct(&coefficients, qindex, Transform::DctDct).unwrap(),
                    crate::dct::reconstruct(&coefficients, qindex).unwrap()
                );
            }
        }
    }

    #[test]
    fn oversized_coefficients_are_rejected_without_overflow() {
        for transform in [
            Transform::DctDct,
            Transform::AdstDct,
            Transform::DctAdst,
            Transform::AdstAdst,
        ] {
            assert_eq!(reconstruct(&[0; 16], 255, transform).unwrap(), [0; 16]);
            assert!(reconstruct(&[i32::MAX; 16], 255, transform).is_err());
            assert!(reconstruct(&[i32::MIN; 16], 255, transform).is_err());
        }
    }
}
