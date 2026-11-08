//! Final AV2 8-bit 4×4 WHT/DCT and 8×8 DCT, quantization and reconstruction.
//!
//! Audited against AVM v1.0.0 `hybrid_fwd_txfm.c`, `idct.c`,
//! `av2_inv_txfm2d.c`, `common_data.h`, `txb_common.c`, `quant_common.c` and
//! `decodetxb.c` (Alliance for Open Media, BSD-3-Clause-Clear and separate
//! AOM patent terms; see `THIRD_PARTY.md`). These are final AV2 processes,
//! with shared lifting only where exact equivalence is independently verified. Only `DCT_DCT` (WHT at qindex zero),
//! equal AC/DC steps, zero component deltas, no matrices, TCQ or secondary
//! transforms are supported. Quantization is nearest-step, not an RD search.

use nc_common::decode::{DecodeError, Result};

const BLOCK: usize = 4;
const QUANT_BITS: u32 = 3;
const UNIT_QUANT: i32 = 1 << QUANT_BITS;
const MAX_LEVEL: i32 = (1 << 20) - 1;
const DEQUANT_MASK: i64 = 0x00ff_ffff;
const COEFF_MIN: i32 = -32768;
const COEFF_MAX: i32 = 32767;
const QUANT_BASE: [u16; 25] = [
    64, 40, 41, 43, 44, 45, 47, 48, 49, 51, 52, 54, 55, 57, 59, 60, 62, 64, 66, 68, 70, 72, 74, 76,
    78,
];
const DCT: [[i32; BLOCK]; BLOCK] = [
    [64, 64, 64, 64],
    [83, 35, -35, -83],
    [64, -64, -64, 64],
    [35, -83, 83, -35],
];

// AV2's even TX8 subtransform is exactly its existing TX4 matrix. HEVC's
// even subtransform uses 36 instead of 35, so its kernel cannot be substituted.
const DCT8_ODD: [[i32; 4]; 4] = [
    [89, 75, 50, 18],
    [75, -18, -89, -50],
    [50, -89, 18, 75],
    [18, -50, 75, -89],
];

fn dct8_forward_1d(input: [i32; 8]) -> [i32; 8] {
    let even: [i32; 4] = std::array::from_fn(|i| input[i] + input[7 - i]);
    let odd: [i32; 4] = std::array::from_fn(|i| input[i] - input[7 - i]);
    let mut output = [0; 8];
    for i in 0..4 {
        output[2 * i] = DCT[i].iter().zip(even).map(|(&a, b)| a * b).sum();
        output[2 * i + 1] = DCT8_ODD[i].iter().zip(odd).map(|(&a, b)| a * b).sum();
    }
    output
}

fn dct8_inverse_1d(input: [i32; 8]) -> [i32; 8] {
    let mut output = [0; 8];
    for i in 0..4 {
        let even: i32 = (0..4).map(|k| DCT[k][i] * input[2 * k]).sum();
        let odd: i32 = (0..4).map(|k| DCT8_ODD[k][i] * input[2 * k + 1]).sum();
        output[i] = even + odd;
        output[7 - i] = even - odd;
    }
    output
}

fn dct8_forward(input: &[i32; 64]) -> [i32; 64] {
    let mut columns = [0; 64];
    for x in 0..8 {
        let output = dct8_forward_1d(std::array::from_fn(|y| input[y * 8 + x]));
        for y in 0..8 {
            columns[y * 8 + x] = (output[y] + 2) >> 2;
        }
    }
    let mut output = [0; 64];
    for y in 0..8 {
        let row = dct8_forward_1d(std::array::from_fn(|x| columns[y * 8 + x]));
        for x in 0..8 {
            output[y * 8 + x] = (row[x] + 512) >> 10;
        }
    }
    output
}

fn dct8_inverse(input: &[i32; 64]) -> [i32; 64] {
    let mut rows = [0; 64];
    for y in 0..8 {
        let row = dct8_inverse_1d(std::array::from_fn(|x| input[y * 8 + x]));
        for x in 0..8 {
            rows[y * 8 + x] = ((row[x] + 64) >> 7).clamp(COEFF_MIN, COEFF_MAX);
        }
    }
    let mut output = [0; 64];
    for x in 0..8 {
        let column = dct8_inverse_1d(std::array::from_fn(|y| rows[y * 8 + x]));
        for y in 0..8 {
            output[y * 8 + x] = ((column[y] + 1024) >> 11).clamp(-256, 255);
        }
    }
    output
}

/// Quantize an 8×8 lossy DCT residual; lossless coding uses the 4×4 WHT API.
/// # Errors
/// Rejects qindex zero or residuals outside the 8-bit difference range.
pub fn quantize8(residual: &[i32; 64], qindex: u8) -> Result<[i32; 64]> {
    if qindex == 0 || residual.iter().any(|v| !(-255..=255).contains(v)) {
        return Err(DecodeError::Unsupported(
            "AV2 TX8 requires lossy 8-bit residuals",
        ));
    }
    let step = quantizer_step_q3(qindex);
    Ok(dct8_forward(residual)
        .map(|value| value.signum() * ((value.abs() * UNIT_QUANT + step / 2) / step)))
}

/// Reconstruct an 8×8 lossy DCT residual with normative per-pass clipping.
/// # Errors
/// Rejects qindex zero and coefficient magnitudes above the 20-bit limit.
pub fn reconstruct8(coefficients: &[i32; 64], qindex: u8) -> Result<[i32; 64]> {
    if qindex == 0 {
        return Err(DecodeError::Unsupported("AV2 lossless TX8 DCT"));
    }
    Ok(dct8_inverse(&dequantize(coefficients, qindex)?))
}

/// Native equal-DC/AC quantizer in Q3 units for an 8-bit frame without deltas.
/// Qindex zero is the special lossless value 64, not the curve extrapolation.
#[must_use]
pub fn quantizer_step_q3(qindex: u8) -> i32 {
    let q = usize::from(qindex);
    if q < QUANT_BASE.len() {
        i32::from(QUANT_BASE[q])
    } else {
        i32::from(QUANT_BASE[(q - 1) % 24 + 1]) << ((q - 1) / 24)
    }
}

// The unscaled lifting stages are shared with VP9. AV2's normative forward
// factor is eight, and its inverse discards those three fractional bits.
fn wht_forward(input: &[i32; 16]) -> [i32; 16] {
    nc_dsp::reversible_wht4::forward(input).map(|value| value * UNIT_QUANT)
}

fn wht_inverse(input: &[i32; 16]) -> [i32; 16] {
    nc_dsp::reversible_wht4::inverse(&input.map(|value| value >> QUANT_BITS))
}

fn dct_forward(input: &[i32; 16]) -> [i32; 16] {
    let mut columns = [0; 16];
    for x in 0..BLOCK {
        for (frequency, basis) in DCT.iter().enumerate() {
            let sum: i32 = basis
                .iter()
                .enumerate()
                .map(|(y, &weight)| input[y * BLOCK + x] * weight)
                .sum();
            // Final AV2 TX4 first pass has shift 1, second pass shift 10.
            columns[frequency * BLOCK + x] = (sum + 1) >> 1;
        }
    }
    let mut output = [0; 16];
    for y in 0..BLOCK {
        for (frequency, basis) in DCT.iter().enumerate() {
            let sum: i32 = basis
                .iter()
                .enumerate()
                .map(|(x, &weight)| columns[y * BLOCK + x] * weight)
                .sum();
            output[y * BLOCK + frequency] = (sum + 512) >> 10;
        }
    }
    output
}

fn dct_inverse(input: &[i32; 16]) -> [i32; 16] {
    let mut rows = [0; 16];
    for y in 0..BLOCK {
        for x in 0..BLOCK {
            let sum: i32 = DCT
                .iter()
                .enumerate()
                .map(|(frequency, basis)| input[y * BLOCK + frequency] * basis[x])
                .sum();
            // AV2 clips after each pass; it does not wrap to i16 as VP9 does.
            rows[y * BLOCK + x] = ((sum + 64) >> 7).clamp(COEFF_MIN, COEFF_MAX);
        }
    }
    let mut output = [0; 16];
    for y in 0..BLOCK {
        for x in 0..BLOCK {
            let sum: i32 = DCT
                .iter()
                .enumerate()
                .map(|(frequency, basis)| rows[frequency * BLOCK + x] * basis[y])
                .sum();
            output[y * BLOCK + x] = ((sum + 512) >> 10).clamp(-256, 255);
        }
    }
    output
}

/// Encode a raster-order 4×4 8-bit residual into signed quantized coefficients.
/// Uses reversible WHT for zero qindex and `DCT_DCT` otherwise.
/// # Errors
/// Rejects residuals outside the difference range of two 8-bit samples.
pub fn quantize(residual: &[i32; 16], qindex: u8) -> Result<[i32; 16]> {
    if residual.iter().any(|value| !(-255..=255).contains(value)) {
        return Err(DecodeError::Unsupported(
            "AV2 transform requires an 8-bit residual",
        ));
    }
    let transformed = if qindex == 0 {
        wht_forward(residual)
    } else {
        dct_forward(residual)
    };
    let step = quantizer_step_q3(qindex);
    Ok(transformed.map(|value| value.signum() * ((value.abs() * UNIT_QUANT + step / 2) / step)))
}

/// Apply AV2's no-TCQ, no-matrix dequantization to raster-order coefficients.
///
/// Magnitudes are multiplied, masked to 24 bits and rounded from Q3 before
/// restoring signs and clipping to the normative 8-bit coefficient range.
/// # Errors
/// Rejects coded levels exceeding AV2's 20-bit limit, including `i32::MIN`.
pub fn dequantize<const N: usize>(coefficients: &[i32; N], qindex: u8) -> Result<[i32; N]> {
    if coefficients
        .iter()
        .any(|value| !(-MAX_LEVEL..=MAX_LEVEL).contains(value))
    {
        return Err(DecodeError::Malformed(
            "AV2 coefficient exceeds 20-bit level range",
        ));
    }
    let step = i64::from(quantizer_step_q3(qindex));
    Ok(coefficients.map(|value| {
        let product = (i64::from(value.abs()) * step) & DEQUANT_MASK;
        let magnitude = ((product + 4) >> QUANT_BITS) as i32;
        (magnitude * value.signum()).clamp(COEFF_MIN, COEFF_MAX)
    }))
}

/// Reconstruct a 4×4 residual; the caller adds its predictor and clips to 0..255.
/// # Errors
/// Rejects coded levels outside the normative bounded range.
pub fn reconstruct(coefficients: &[i32; 16], qindex: u8) -> Result<[i32; 16]> {
    let dequantized = dequantize(coefficients, qindex)?;
    Ok(if qindex == 0 {
        wht_inverse(&dequantized)
    } else {
        dct_inverse(&dequantized)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TX8_HASHES: [u64; 5] = [
        7_394_461_545_706_306_953,
        13_470_341_489_985_369_725,
        17_945_927_254_867_994_320,
        834_658_859_093_866_737,
        11_172_653_938_983_297_178,
    ];
    fn hash8(hash: &mut u64, values: &[i32; 64]) {
        for &value in values {
            *hash = (*hash ^ u64::from(value as u32)).wrapping_mul(1_099_511_628_211);
        }
    }
    #[test]
    fn tx8_matches_original_c_all_quantizers_and_clipping() {
        let mut hashes = [14_695_981_039_346_656_037; 5];
        for q in 1..=255u8 {
            for kind in 0..8 {
                let mut state = u32::from(q) * 7919 + kind * 104_729;
                let residual = std::array::from_fn(|i| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    match kind {
                        0 => 0,
                        1 => 255,
                        2 => -255,
                        3 => {
                            if i % 2 == 1 {
                                255
                            } else {
                                -255
                            }
                        }
                        4 => {
                            if i == 0 {
                                255
                            } else {
                                0
                            }
                        }
                        5 => {
                            if i == 63 {
                                -255
                            } else {
                                0
                            }
                        }
                        _ => (state % 511) as i32 - 255,
                    }
                });
                hash8(&mut hashes[0], &dct8_forward(&residual));
                let coefficients = quantize8(&residual, q).unwrap();
                hash8(&mut hashes[1], &coefficients);
                hash8(&mut hashes[2], &dequantize(&coefficients, q).unwrap());
                hash8(&mut hashes[3], &reconstruct8(&coefficients, q).unwrap());
            }
            let extreme = std::array::from_fn(|i| {
                let magnitude = match i % 3 {
                    0 => 1_048_575,
                    1 => 32767,
                    _ => 1,
                };
                if i % 2 == 1 { -magnitude } else { magnitude }
            });
            hash8(&mut hashes[4], &reconstruct8(&extreme, q).unwrap());
        }
        assert_eq!(hashes, TX8_HASHES);
        assert!(quantize8(&[0; 64], 0).is_err());
        assert!(reconstruct8(&[0; 64], 0).is_err());
        assert!(quantize8(&[256; 64], 100).is_err());
        assert!(reconstruct8(&[i32::MIN; 64], 100).is_err());
    }

    const SOURCE: [i32; 16] = [
        17, -23, 55, -101, 37, 0, -7, 85, -92, 41, 5, -64, 3, 72, -18, 29,
    ];
    const WHT_FORWARD: [i32; 16] = [
        88, 136, -424, -80, 168, -144, 472, 640, 56, 272, -136, 392, -728, 48, -856, 600,
    ];
    const DCT_FORWARD: [i32; 16] = [
        78, 102, -422, -125, -112, 200, 118, 799, 58, 402, -130, 264, -734, 212, -961, 255,
    ];
    const LEVELS: [[i32; 16]; 7] = [
        [
            11, 17, -53, -10, 21, -18, 59, 80, 7, 34, -17, 49, -91, 6, -107, 75,
        ],
        [
            16, 20, -84, -25, -22, 40, 24, 160, 12, 80, -26, 53, -147, 42, -192, 51,
        ],
        [
            15, 20, -82, -24, -22, 39, 23, 156, 11, 78, -25, 52, -143, 41, -188, 50,
        ],
        [
            8, 10, -43, -13, -11, 21, 12, 82, 6, 41, -13, 27, -75, 22, -99, 26,
        ],
        [
            8, 10, -42, -13, -11, 20, 12, 80, 6, 40, -13, 26, -73, 21, -96, 26,
        ],
        [1, 1, -5, -1, -1, 2, 1, 9, 1, 5, -1, 3, -8, 2, -11, 3],
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    ];
    const DEQUANT: [[i32; 16]; 7] = [
        [
            88, 136, -424, -80, 168, -144, 472, 640, 56, 272, -136, 392, -728, 48, -856, 600,
        ],
        [
            80, 100, -420, -125, -110, 200, 120, 800, 60, 400, -130, 265, -735, 210, -960, 255,
        ],
        [
            77, 103, -420, -123, -113, 200, 118, 800, 56, 400, -128, 267, -733, 210, -964, 256,
        ],
        [
            78, 98, -419, -127, -107, 205, 117, 800, 59, 400, -127, 263, -731, 215, -965, 254,
        ],
        [
            80, 100, -420, -130, -110, 200, 120, 800, 60, 400, -130, 260, -730, 210, -960, 260,
        ],
        [
            88, 88, -440, -88, -88, 176, 88, 792, 88, 440, -88, 264, -704, 176, -968, 264,
        ],
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    ];
    const RECON: [[i32; 16]; 7] = [
        [
            17, -23, 55, -101, 37, 0, -7, 85, -92, 41, 5, -64, 3, 72, -18, 29,
        ],
        [
            17, -22, 54, -99, 37, 0, -7, 84, -91, 41, 5, -63, 3, 71, -17, 28,
        ],
        [
            16, -23, 55, -100, 37, 0, -7, 84, -91, 41, 5, -63, 3, 71, -17, 28,
        ],
        [
            17, -22, 54, -100, 37, 0, -7, 84, -91, 41, 5, -63, 3, 71, -18, 29,
        ],
        [
            16, -22, 54, -99, 37, 0, -7, 84, -91, 40, 5, -63, 3, 72, -18, 29,
        ],
        [
            18, -21, 59, -97, 33, 0, -5, 81, -95, 39, 11, -62, 9, 68, -19, 26,
        ],
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    ];
    const EXTREME_DEQUANT: [[i32; 16]; 3] = [
        [
            0, 8, -8, 16, -16, 136, -136, 8184, -8184, 32767, -32768, 32767, -32768, 32767, -32768,
            32767,
        ],
        [
            0, 5, -5, 10, -10, 87, -87, 5243, -5243, 32767, -32768, 32767, -32768, 32767, -32768,
            32767,
        ],
        [
            0, 7680, -7680, 15360, -15360, 32767, -32768, 32767, -32768, 32767, -32768, 32767,
            -32768, 32767, -32768, 32767,
        ],
    ];
    const QUANT_HASH: [u64; 1] = [0xaa57_e874_9ce9_9364];

    #[test]
    fn matches_original_avm_transforms_and_dequantization() {
        assert_eq!(wht_forward(&SOURCE), WHT_FORWARD);
        assert_eq!(dct_forward(&SOURCE), DCT_FORWARD);
        for (index, qindex) in [0, 1, 2, 24, 25, 100, 255].into_iter().enumerate() {
            assert_eq!(quantize(&SOURCE, qindex).unwrap(), LEVELS[index]);
            assert_eq!(dequantize(&LEVELS[index], qindex).unwrap(), DEQUANT[index]);
            assert_eq!(reconstruct(&LEVELS[index], qindex).unwrap(), RECON[index]);
        }
        let extremes = [
            0, 1, -1, 2, -2, 17, -17, 1023, -1023, 32767, -32767, 65535, -65535, 1_048_575,
            -1_048_575, 123_456,
        ];
        for (index, qindex) in [0, 2, 255].into_iter().enumerate() {
            assert_eq!(
                dequantize(&extremes, qindex).unwrap(),
                EXTREME_DEQUANT[index]
            );
        }
        let mut hash = 14_695_981_039_346_656_037_u64;
        for qindex in 0..=255 {
            for byte in quantizer_step_q3(qindex).to_le_bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(1_099_511_628_211);
            }
        }
        assert_eq!([hash], QUANT_HASH);
    }

    #[test]
    fn lossless_is_exact_for_extremes_and_texture() {
        for value in [-255, 0, 255] {
            let source = [value; 16];
            assert_eq!(
                reconstruct(&quantize(&source, 0).unwrap(), 0).unwrap(),
                source
            );
        }
        let mut state = 0x7a15_3b91u32;
        for _ in 0..2048 {
            let source = std::array::from_fn(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state % 511) as i32 - 255
            });
            assert_eq!(
                reconstruct(&quantize(&source, 0).unwrap(), 0).unwrap(),
                source
            );
        }
    }

    #[test]
    fn rejects_hostile_ranges_before_arithmetic() {
        assert!(quantize(&[256; 16], 1).is_err());
        assert!(quantize(&[i32::MIN; 16], 0).is_err());
        for value in [i32::MIN, i32::MAX, MAX_LEVEL + 1, -MAX_LEVEL - 1] {
            assert!(reconstruct(&[value; 16], 255).is_err());
        }
        for qindex in 0..=255 {
            assert_eq!(reconstruct(&[0; 16], qindex).unwrap(), [0; 16]);
        }
    }
}
