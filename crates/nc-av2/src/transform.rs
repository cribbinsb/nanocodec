//! Final AV2 8-bit transforms, quantization and reconstruction: square
//! `DCT_DCT` from 4×4 to 64×64 and the 4×4 lossless WHT.
//!
//! Audited against AVM v1.0.0 `hybrid_fwd_txfm.c`, `idct.c`,
//! `av2_inv_txfm2d.c`, `common_data.h`, `txb_common.c`, `quant_common.c` and
//! `decodetxb.c` (Alliance for Open Media, BSD-3-Clause-Clear and separate
//! AOM patent terms; see `THIRD_PARTY.md`). The DCT kernels live in `nc-dsp`
//! (`Dsp::av2_forward` / `Dsp::av2_inverse`, module `av2_txfm`); this module
//! adds the lossless path, quantization and dequantization. Only `DCT_DCT`
//! (WHT at qindex zero, 4×4 only), equal AC/DC steps, zero component deltas,
//! no matrices, TCQ or secondary transforms are supported. Quantization is
//! nearest-step, not an RD search.
//!
//! Coefficient blocks are row-major at the coded side
//! ([`TxSize::coded_width`]): a 64×64 transform codes only its top-left 32×32
//! coefficients. Residual blocks are row-major at the full side.

use nc_common::decode::{DecodeError, Result};
use nc_dsp::{Av2TxSize, Dsp};

pub use crate::tx_size::TxSize;

const QUANT_BITS: u32 = 3;
/// One quantizer step in [`quantize`]'s rounding offsets (1/128 step).
pub const ROUNDING_Q7_ONE: i32 = 128;
/// Round-to-nearest offset: no deadzone.
pub const NEAREST_ROUNDING_Q7: i32 = ROUNDING_Q7_ONE / 2;
const UNIT_QUANT: i32 = 1 << QUANT_BITS;
const MAX_LEVEL: i32 = (1 << 20) - 1;
const DEQUANT_MASK: u32 = 0x00ff_ffff;
const COEFF_MIN: i32 = -32768;
const COEFF_MAX: i32 = 32767;
/// Largest residual magnitude: the difference of two 8-bit samples.
const RESIDUAL_LIMIT: i32 = 255;
/// Scratch capacities, one per transform area (4×4 to 64×64).
const SCRATCH_CLASSES: [usize; 5] = [16, 64, 256, 1024, 4096];
const WHT_AREA: usize = 16;
const QUANT_BASE: [u16; 25] = [
    64, 40, 41, 43, 44, 45, 47, 48, 49, 51, 52, 54, 55, 57, 59, 60, 62, 64, 66, 68, 70, 72, 74, 76,
    78,
];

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

/// AVM `av2_get_tx_scale`: the extra dequantization shift of transforms
/// above 256 samples (one bit) and above 1024 samples (two bits), which
/// compensates their smaller forward scaling.
fn dequant_shift(size: TxSize) -> u32 {
    match size {
        TxSize::Tx4 | TxSize::Tx8 | TxSize::Tx16 => 0,
        TxSize::Tx32 => 1,
        TxSize::Tx64 => 2,
    }
}

/// The `nc-dsp` kernel size of `size` (both follow AVM's `TX_SIZE` order).
fn kernel_size(size: TxSize) -> Av2TxSize {
    Av2TxSize::ALL[size.index()]
}

/// Whether `qindex` selects the lossless WHT, which exists only at 4×4.
fn is_lossless(size: TxSize, qindex: u8) -> Result<bool> {
    match (qindex, size) {
        (0, TxSize::Tx4) => Ok(true),
        (0, _) => Err(DecodeError::Unsupported(
            "AV2 lossless coding uses only the 4x4 WHT",
        )),
        _ => Ok(false),
    }
}

// The unscaled lifting stages are shared with VP9. AV2's normative forward
// factor is eight, and its inverse discards those three fractional bits.
fn wht_forward(input: &[i32; WHT_AREA]) -> [i32; WHT_AREA] {
    nc_dsp::reversible_wht4::forward(input).map(|value| value * UNIT_QUANT)
}

fn wht_inverse(input: &[i32; WHT_AREA]) -> [i32; WHT_AREA] {
    nc_dsp::reversible_wht4::inverse(&input.map(|value| value >> QUANT_BITS))
}

fn wht_block(values: &[i32]) -> &[i32; WHT_AREA] {
    values[..WHT_AREA]
        .try_into()
        .expect("slice has the 4x4 length")
}

/// Forward transform of a row-major `side × side` 8-bit residual into the
/// coded coefficients: the reversible WHT at qindex zero (4×4 only),
/// otherwise AVM's forward `DCT_DCT`.
///
/// # Errors
/// Rejects residuals outside the difference range of two 8-bit samples and
/// lossless coding above 4×4.
///
/// # Panics
/// If `residual` holds fewer than `side²` or `coefficients` fewer than
/// `size.coded_len()` values.
pub fn forward(
    dsp: &Dsp,
    size: TxSize,
    residual: &[i32],
    qindex: u8,
    coefficients: &mut [i32],
) -> Result<()> {
    let area = size.width() * size.width();
    with_scratch(area, |samples: &mut [i16]| {
        for (sample, &value) in samples.iter_mut().zip(&residual[..area]) {
            *sample = i16::try_from(value)
                .ok()
                .filter(|v| i32::from(*v).abs() <= RESIDUAL_LIMIT)
                .ok_or(DecodeError::Unsupported(
                    "AV2 transform requires an 8-bit residual",
                ))?;
        }
        forward_samples(dsp, size, samples, qindex, coefficients)
    })
}

/// [`forward`] of a residual already known to be a difference of two 8-bit
/// samples (as `Dsp::residual` produces), without the range check.
///
/// # Errors
/// Rejects lossless coding above 4×4.
///
/// # Panics
/// As [`forward`].
fn forward_samples(
    dsp: &Dsp,
    size: TxSize,
    residual: &[i16],
    qindex: u8,
    coefficients: &mut [i32],
) -> Result<()> {
    if is_lossless(size, qindex)? {
        let block: [i32; WHT_AREA] = std::array::from_fn(|i| i32::from(residual[i]));
        coefficients[..WHT_AREA].copy_from_slice(&wht_forward(&block));
    } else {
        dsp.av2_forward(kernel_size(size), residual, size.width(), coefficients);
    }
    Ok(())
}

/// Run `body` on `len` zeroed stack values, clearing only the smallest
/// [`SCRATCH_CLASSES`] capacity that holds them. Clearing a 64×64 maximum
/// for every transform was ~60% of AV2 encoder instructions (libc memset,
/// callgrind), since nearly all transforms are 4×4 or 8×8.
///
/// # Panics
/// If `len` exceeds the largest class.
fn with_scratch<T: Copy + Default, R>(len: usize, body: impl FnOnce(&mut [T]) -> R) -> R {
    let zero = T::default();
    match SCRATCH_CLASSES.iter().position(|&capacity| len <= capacity) {
        Some(0) => body(&mut [zero; SCRATCH_CLASSES[0]][..len]),
        Some(1) => body(&mut [zero; SCRATCH_CLASSES[1]][..len]),
        Some(2) => body(&mut [zero; SCRATCH_CLASSES[2]][..len]),
        Some(3) => body(&mut [zero; SCRATCH_CLASSES[3]][..len]),
        Some(4) => body(&mut [zero; SCRATCH_CLASSES[4]][..len]),
        _ => panic!("AV2 transform scratch of {len} values exceeds 64x64"),
    }
}

/// Quantization of coded coefficients into signed levels, the inverse of
/// [`dequantize`]'s scaling (`|c| · 2^(3 + shift) / step`, with the size's
/// dequantization shift), capped at the 20-bit level limit.
///
/// `rounding_q7` (in 1/128 step, below one step) is added before truncation:
/// [`NEAREST_ROUNDING_Q7`] rounds to nearest, smaller values form an
/// encoder-side deadzone (as libaom's / nc-av1's rounding offset). The
/// choice is not normative. Lossless magnitudes are exact multiples of the
/// step, so any offset keeps them exact.
///
/// # Panics
/// If `coefficients` or `levels` holds fewer than `size.coded_len()` values.
pub fn quantize(
    size: TxSize,
    coefficients: &[i32],
    (qindex, rounding_q7): (u8, i32),
    levels: &mut [i32],
) {
    let quantizer = LevelQuantizer::new(size, qindex, rounding_q7);
    let area = size.coded_len();
    for (level, &value) in levels[..area].iter_mut().zip(&coefficients[..area]) {
        *level = quantizer.level(value);
    }
}

/// [`quantize`]'s scaling for one transform size and quantizer.
#[derive(Debug, Clone, Copy)]
struct LevelQuantizer {
    shift: u32,
    divisor: i64,
    offset: i64,
    /// Magnitudes below this quantize to zero: the exact condition
    /// `scaled + offset < divisor` solved for the magnitude, so that the
    /// common zero level costs one comparison (most coefficients of a
    /// low-rate residual are zero).
    zero_below: u32,
}

impl LevelQuantizer {
    fn new(size: TxSize, qindex: u8, rounding_q7: i32) -> Self {
        debug_assert!((0..ROUNDING_Q7_ONE).contains(&rounding_q7));
        let step = i64::from(quantizer_step_q3(qindex));
        let divisor = step * i64::from(ROUNDING_Q7_ONE);
        let offset = step * i64::from(rounding_q7);
        let shift = QUANT_BITS + dequant_shift(size);
        // `scaled = magnitude · unit` is below `divisor − offset` exactly when
        // the magnitude is below the ceiling of their quotient.
        let unit = i64::from(ROUNDING_Q7_ONE) << shift;
        let zero_below = (divisor - offset + unit - 1) / unit;
        Self {
            shift,
            divisor,
            offset,
            zero_below: u32::try_from(zero_below).expect("bounded by the quantizer step"),
        }
    }

    fn level(self, value: i32) -> i32 {
        if value.unsigned_abs() < self.zero_below {
            return 0;
        }
        let scaled = (i64::from(value.unsigned_abs()) << self.shift) * i64::from(ROUNDING_Q7_ONE);
        let magnitude = (scaled + self.offset) / self.divisor;
        magnitude.min(i64::from(MAX_LEVEL)) as i32 * value.signum()
    }
}

/// [`forward`] then [`quantize`]: the coded levels of a residual.
///
/// # Errors
/// As [`forward`].
///
/// # Panics
/// As [`forward`], with `levels` in place of `coefficients`.
pub fn quantize_residual(
    dsp: &Dsp,
    size: TxSize,
    residual: &[i32],
    (qindex, rounding_q7): (u8, i32),
    levels: &mut [i32],
) -> Result<()> {
    with_scratch(size.coded_len(), |coefficients: &mut [i32]| {
        forward(dsp, size, residual, qindex, coefficients)?;
        quantize(size, coefficients, (qindex, rounding_q7), levels);
        Ok(())
    })
}

/// [`quantize_residual`] of a residual already known to be a difference of
/// two 8-bit samples (as `Dsp::residual` produces): the coefficients are
/// transformed into `levels` and quantized in place, with no scratch.
///
/// # Errors
/// Rejects lossless coding above 4×4.
///
/// # Panics
/// If `residual` holds fewer than `side²` or `levels` fewer than
/// `size.coded_len()` values.
pub fn quantize_samples(
    dsp: &Dsp,
    size: TxSize,
    residual: &[i16],
    (qindex, rounding_q7): (u8, i32),
    levels: &mut [i32],
) -> Result<()> {
    forward_samples(dsp, size, residual, qindex, levels)?;
    let quantizer = LevelQuantizer::new(size, qindex, rounding_q7);
    let levels = &mut levels[..size.coded_len()];
    // One vectorized pass settles the common all-zero transform.
    let largest = levels.iter().map(|c| c.unsigned_abs()).max().unwrap_or(0);
    if largest < quantizer.zero_below {
        levels.fill(0);
        return Ok(());
    }
    for level in levels {
        *level = quantizer.level(*level);
    }
    Ok(())
}

/// Apply AV2's no-TCQ, no-matrix dequantization to coded levels.
///
/// Magnitudes are multiplied, masked to 24 bits, rounded from Q3, shifted by
/// the size's dequantization shift (AVM `av2_read_coeffs_txb`) and clipped
/// with their sign to the normative 8-bit coefficient range.
///
/// # Errors
/// Rejects coded levels exceeding AV2's 20-bit limit, including `i32::MIN`.
///
/// # Panics
/// If `levels` or `out` holds fewer than `size.coded_len()` values.
pub fn dequantize(size: TxSize, levels: &[i32], qindex: u8, out: &mut [i32]) -> Result<()> {
    let area = size.coded_len();
    let levels = &levels[..area];
    // A maximum rather than `any`: no early exit, so the check vectorizes.
    let largest = levels.iter().map(|c| c.unsigned_abs()).max().unwrap_or(0);
    if largest > MAX_LEVEL.unsigned_abs() {
        return Err(DecodeError::Malformed(
            "AV2 coefficient exceeds 20-bit level range",
        ));
    }
    let step = quantizer_step_q3(qindex).unsigned_abs();
    let shift = dequant_shift(size);
    for (coefficient, &value) in out[..area].iter_mut().zip(levels) {
        // Only the low 24 bits of the product survive the mask, so a
        // wrapping 32-bit product is exact (and vectorizes, unlike 64 bits).
        let product = value.unsigned_abs().wrapping_mul(step) & DEQUANT_MASK;
        let magnitude = (((product + 4) >> QUANT_BITS) >> shift) as i32;
        *coefficient = (magnitude * value.signum()).clamp(COEFF_MIN, COEFF_MAX);
    }
    Ok(())
}

/// Reconstruct the row-major `side × side` residual of coded levels; the
/// caller adds its predictor and clips to 0..255.
///
/// # Errors
/// Rejects coded levels outside the normative bounded range and lossless
/// coding above 4×4.
///
/// # Panics
/// If `levels` holds fewer than `size.coded_len()` or `residual` fewer than
/// `side²` values.
pub fn reconstruct(
    dsp: &Dsp,
    size: TxSize,
    levels: &[i32],
    qindex: u8,
    residual: &mut [i32],
) -> Result<()> {
    let lossless = is_lossless(size, qindex)?;
    with_scratch(size.coded_len(), |coefficients: &mut [i32]| {
        dequantize(size, levels, qindex, coefficients)?;
        if lossless {
            residual[..WHT_AREA].copy_from_slice(&wht_inverse(wht_block(coefficients)));
        } else {
            dsp.av2_inverse(kernel_size(size), coefficients, residual);
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_dsp::Isa;
    /// Coded coefficients of the largest transform (64×64 codes 32×32).
    const MAX_CODED_AREA: usize = 32 * 32;

    /// Every kernel set this machine runs: the scalar reference and the best.
    fn dsps() -> [Dsp; 2] {
        [Dsp::with_isa(Isa::Scalar).unwrap(), Dsp::new()]
    }

    fn levels_of(dsp: &Dsp, size: TxSize, residual: &[i32], qindex: u8) -> Vec<i32> {
        let mut levels = vec![0; size.coded_len()];
        quantize_residual(
            dsp,
            size,
            residual,
            (qindex, NEAREST_ROUNDING_Q7),
            &mut levels,
        )
        .unwrap();
        levels
    }

    fn reconstruct_of(dsp: &Dsp, size: TxSize, levels: &[i32], qindex: u8) -> Vec<i32> {
        let mut residual = vec![0; size.width() * size.width()];
        reconstruct(dsp, size, levels, qindex, &mut residual).unwrap();
        residual
    }

    fn hash(hash: &mut u64, values: &[i32]) {
        for &value in values {
            *hash = (*hash ^ u64::from(value as u32)).wrapping_mul(1_099_511_628_211);
        }
    }

    const FNV_OFFSET: u64 = 14_695_981_039_346_656_037;

    /// `tools/codegen/check_av2_dct.py` (original AVM `fwd_txfm_c`,
    /// `inv_txfm_c` and decoder dequant), by size: forward, levels, dequant,
    /// reconstruction, clipped extreme levels, all-qindex dequant. The 8×8
    /// row equals the earlier standalone TX8 oracle's hashes.
    const DCT_HASHES: [[u64; 6]; 5] = [
        [
            9_102_275_776_819_511_632,
            15_382_130_019_203_076_871,
            14_976_315_994_595_328_546,
            5_848_680_624_197_813_388,
            5_455_307_702_738_382_849,
            530_158_922_434_143_729,
        ],
        [
            7_394_461_545_706_306_953,
            13_470_341_489_985_369_725,
            17_945_927_254_867_994_320,
            834_658_859_093_866_737,
            11_172_653_938_983_297_178,
            530_158_922_434_143_729,
        ],
        [
            8_949_498_047_874_491_295,
            926_883_795_850_287_007,
            10_146_913_358_275_822_781,
            2_519_957_390_725_468_903,
            3_602_894_678_082_665_994,
            530_158_922_434_143_729,
        ],
        [
            5_327_027_826_085_476_935,
            12_288_279_349_139_452_451,
            5_432_341_847_771_408_680,
            13_584_179_198_312_964_650,
            2_348_052_779_513_892_033,
            2_331_820_005_946_854_674,
        ],
        [
            4_068_628_199_328_138_521,
            4_519_847_499_956_397_172,
            959_808_737_485_194_618,
            460_946_408_838_823_053,
            2_704_284_973_351_323_761,
            6_701_961_739_401_030_818,
        ],
    ];

    /// The oracle's residual patterns: zero, ±255 flat, a ±255 alternation,
    /// single first/last impulses and LCG noise.
    fn pattern(n: usize, qindex: u8, kind: u32) -> Vec<i32> {
        let mut state = u32::from(qindex) * 7919 + kind * 104_729;
        (0..n * n)
            .map(|i| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                match kind {
                    1 => 255,
                    2 => -255,
                    3 => [-255, 255][i % 2],
                    4 => i32::from(i == 0) * 255,
                    5 => i32::from(i == n * n - 1) * -255,
                    6 | 7 => (state % 511) as i32 - 255,
                    _ => 0,
                }
            })
            .collect()
    }

    #[test]
    fn dct_matches_original_avm_all_sizes_and_quantizers() {
        for dsp in dsps() {
            for (size, expected) in TxSize::ALL.into_iter().zip(DCT_HASHES) {
                let (n, area) = (size.width(), size.coded_len());
                let mut hashes = [FNV_OFFSET; 6];
                let mut coefficients = vec![0; area];
                let mut dequantized = vec![0; area];
                for q in 1..=255u8 {
                    for kind in 0..8 {
                        let residual = pattern(n, q, kind);
                        forward(&dsp, size, &residual, q, &mut coefficients).unwrap();
                        hash(&mut hashes[0], &coefficients);
                        let levels = levels_of(&dsp, size, &residual, q);
                        hash(&mut hashes[1], &levels);
                        dequantize(size, &levels, q, &mut dequantized).unwrap();
                        hash(&mut hashes[2], &dequantized);
                        hash(&mut hashes[3], &reconstruct_of(&dsp, size, &levels, q));
                    }
                    let extreme: Vec<i32> = (0..area)
                        .map(|i| {
                            let magnitude = [1_048_575, 32767, 1][i % 3];
                            if i % 2 == 1 { -magnitude } else { magnitude }
                        })
                        .collect();
                    hash(&mut hashes[4], &reconstruct_of(&dsp, size, &extreme, q));
                }
                let mut one = [0];
                for q in 0..=255u8 {
                    for i in 0..16 {
                        let magnitude = [0, 1, 2, 17, 1023, 32767, 65535, 1_048_575][i / 2];
                        let level = if i % 2 == 1 { -magnitude } else { magnitude };
                        let mut levels = [0; MAX_CODED_AREA];
                        levels[0] = level;
                        let mut out = [0; MAX_CODED_AREA];
                        dequantize(size, &levels, q, &mut out).unwrap();
                        one[0] = out[0];
                        hash(&mut hashes[5], &one);
                    }
                }
                assert_eq!(hashes, expected, "{size:?} on {:?}", dsp.isa());
            }
        }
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
        for dsp in dsps() {
            let mut coefficients = [0; 16];
            forward(&dsp, TxSize::Tx4, &SOURCE, 1, &mut coefficients).unwrap();
            assert_eq!(coefficients, DCT_FORWARD);
            for (index, qindex) in [0, 1, 2, 24, 25, 100, 255].into_iter().enumerate() {
                assert_eq!(levels_of(&dsp, TxSize::Tx4, &SOURCE, qindex), LEVELS[index]);
                let mut dequantized = [0; 16];
                dequantize(TxSize::Tx4, &LEVELS[index], qindex, &mut dequantized).unwrap();
                assert_eq!(dequantized, DEQUANT[index]);
                assert_eq!(
                    reconstruct_of(&dsp, TxSize::Tx4, &LEVELS[index], qindex),
                    RECON[index]
                );
            }
        }
        let extremes = [
            0, 1, -1, 2, -2, 17, -17, 1023, -1023, 32767, -32767, 65535, -65535, 1_048_575,
            -1_048_575, 123_456,
        ];
        for (index, qindex) in [0, 2, 255].into_iter().enumerate() {
            let mut dequantized = [0; 16];
            dequantize(TxSize::Tx4, &extremes, qindex, &mut dequantized).unwrap();
            assert_eq!(dequantized, EXTREME_DEQUANT[index]);
        }
        let mut hash = FNV_OFFSET;
        for qindex in 0..=255 {
            for byte in quantizer_step_q3(qindex).to_le_bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(1_099_511_628_211);
            }
        }
        assert_eq!([hash], QUANT_HASH);
    }

    #[test]
    fn kernel_sizes_have_the_same_geometry() {
        for size in TxSize::ALL {
            let kernel = kernel_size(size);
            assert_eq!(
                (kernel.side(), kernel.coded_area()),
                (size.width(), size.coded_len())
            );
        }
    }

    #[test]
    fn lossless_is_exact_for_extremes_and_texture() {
        let dsp = Dsp::new();
        let round_trip = |source: &[i32; 16]| {
            reconstruct_of(
                &dsp,
                TxSize::Tx4,
                &levels_of(&dsp, TxSize::Tx4, source, 0),
                0,
            )
        };
        for value in [-255, 0, 255] {
            assert_eq!(round_trip(&[value; 16]), [value; 16]);
        }
        let mut state = 0x7a15_3b91u32;
        for _ in 0..2048 {
            let source = std::array::from_fn(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state % 511) as i32 - 255
            });
            assert_eq!(round_trip(&source), source);
        }
    }

    #[test]
    fn rejects_hostile_ranges_before_arithmetic() {
        let dsp = Dsp::new();
        let mut out = [0; 4096];
        assert!(forward(&dsp, TxSize::Tx4, &[256; 16], 1, &mut out).is_err());
        assert!(forward(&dsp, TxSize::Tx4, &[i32::MIN; 16], 0, &mut out).is_err());
        assert!(forward(&dsp, TxSize::Tx64, &[-256; 4096], 9, &mut out).is_err());
        for size in TxSize::ALL {
            for value in [i32::MIN, i32::MAX, MAX_LEVEL + 1, -MAX_LEVEL - 1] {
                assert!(reconstruct(&dsp, size, &[value; 1024], 255, &mut out).is_err());
            }
            for qindex in 1..=255 {
                reconstruct(&dsp, size, &[0; 1024], qindex, &mut out).unwrap();
                assert!(out.iter().all(|&v| v == 0));
            }
        }
        for size in [TxSize::Tx8, TxSize::Tx16, TxSize::Tx32, TxSize::Tx64] {
            assert!(forward(&dsp, size, &[0; 4096], 0, &mut out).is_err());
            assert!(reconstruct(&dsp, size, &[0; 1024], 0, &mut out).is_err());
        }
        assert_eq!(reconstruct_of(&dsp, TxSize::Tx4, &[0; 16], 0), [0; 16]);
    }
}
