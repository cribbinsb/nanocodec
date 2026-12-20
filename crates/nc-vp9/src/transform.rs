//! VP9 transform sizes and types, forward transforms, quantization,
//! dequantization and the normative inverse (VP9 §8.7; libvpx
//! `vp9_idct.c`, `vp9_detokenize.c`; BSD-3-Clause, see `THIRD_PARTY.md`).
//!
//! Coefficients are at VP9's scale: 8x the orthonormal DCT up to 16x16 and
//! 4x for 32x32, whose dequantizer halves (`dq_shift`). Lossless frames use
//! the reversible 4x4 Walsh-Hadamard transform, whose forward output is
//! already in quantized units.

use crate::hybrid;
use crate::tables::{AC_QUANT, AC_QUANT_10, AC_QUANT_12, DC_QUANT, DC_QUANT_10, DC_QUANT_12};

pub(crate) use hybrid::Transform as TxType;

/// Square transform sizes (`TX_SIZE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum TxSize {
    Tx4 = 0,
    Tx8 = 1,
    Tx16 = 2,
    Tx32 = 3,
}

impl TxSize {
    /// log2 of the side in samples.
    pub(crate) const fn log2(self) -> u8 {
        self as u8 + 2
    }

    /// Side in samples.
    pub(crate) const fn side(self) -> usize {
        4 << self as usize
    }

    /// Samples (and coefficients) in one transform block.
    pub(crate) const fn area(self) -> usize {
        self.side() * self.side()
    }

    /// Side in 4x4 units (entropy-context entries it covers).
    pub(crate) const fn units(self) -> usize {
        1 << self as usize
    }

    pub(crate) fn from_log2(log2: u8) -> Self {
        [Self::Tx4, Self::Tx8, Self::Tx16, Self::Tx32][usize::from(log2 - 2)]
    }

    /// The dequantizer's right shift (`dq_shift`): 32x32 halves.
    pub(crate) const fn dequant_shift(self) -> u32 {
        (self as u32 == Self::Tx32 as u32) as u32
    }
}

/// Quantizer steps of one plane type at one qindex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Steps {
    pub dc: i32,
    pub ac: i32,
}

impl Steps {
    /// Steps at `qindex` with the frame's DC/AC deltas (VP9 §8.6.1:
    /// `dc_q(qindex + delta)`, clamped to the table).
    pub(crate) fn new(qindex: u8, dc_delta: i8, ac_delta: i8) -> Self {
        Self::at(qindex, (dc_delta, ac_delta), nc_common::BitDepth::EIGHT)
    }

    /// [`Self::new`] for samples of `depth` (`vp9_dc_quant`, `vp9_ac_quant`:
    /// 10- and 12-bit streams have their own tables).
    pub(crate) fn at(
        qindex: u8,
        (dc_delta, ac_delta): (i8, i8),
        depth: nc_common::BitDepth,
    ) -> Self {
        let at = |delta: i8| (i32::from(qindex) + i32::from(delta)).clamp(0, 255) as usize;
        let (dc, ac) = match depth.bits() {
            10 => (&DC_QUANT_10, &AC_QUANT_10),
            12 => (&DC_QUANT_12, &AC_QUANT_12),
            _ => (&DC_QUANT, &AC_QUANT),
        };
        Self {
            dc: dc[at(dc_delta)],
            ac: ac[at(ac_delta)],
        }
    }

    pub(crate) fn step(self, index: usize) -> i32 {
        if index == 0 { self.dc } else { self.ac }
    }
}

/// Rounding offset of the deadzone quantizer, as a fraction of the step.
/// Nearest-integer rounding (1/2) keeps many expensive +-1 levels; these
/// are the classic HM intra/inter offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rounding {
    /// Intra blocks: offset 1/3 of the step.
    Intra,
    /// Inter residuals: offset 1/6 of the step.
    Inter,
    /// Nearest integer: offset 1/2 of the step.
    Nearest,
    /// Offset 1/n of the step (a tuned inter rounding).
    Fraction(u8),
}

impl Rounding {
    pub(crate) const fn divisor(self) -> i32 {
        match self {
            Self::Intra => 3,
            Self::Inter => 6,
            Self::Nearest => 2,
            Self::Fraction(n) => n as i32,
        }
    }
}

/// The column and row passes of an 8x8 or larger transform (32x32 is DCT
/// only: `get_tx_type` never gives it an ADST).
pub(crate) fn passes(ty: TxType) -> (nc_dsp::Vp9Pass, nc_dsp::Vp9Pass) {
    let pass = |adst: bool| {
        if adst {
            nc_dsp::Vp9Pass::Adst
        } else {
            nc_dsp::Vp9Pass::Dct
        }
    };
    (pass(ty.columns_adst()), pass(ty.rows_adst()))
}

/// Forward transform of a raster residual (`tx.area()` samples) into 16-bit
/// coefficients. The 8..32-point DCT runs on the shared AV1 kernels (SIMD
/// where available): libaom's forward DCT has VP9's coefficient scale at
/// every size (8x the orthonormal transform, 4x at 32x32), only its
/// rounding differs, which any encoder may choose; its raster form stores
/// VP9's layout.
pub(crate) fn forward(
    dsp: &nc_dsp::Dsp,
    tx: TxSize,
    ty: TxType,
    lossless: bool,
    residual: &[i16],
    out: &mut [i16],
) {
    let area = tx.area();
    if lossless || tx == TxSize::Tx4 {
        let input: [i32; 16] = std::array::from_fn(|i| i32::from(residual[i]));
        let coefficients = if lossless {
            nc_dsp::txfm::reversible_wht4::forward(&input)
        } else {
            hybrid::forward(&input, ty)
        };
        // 4x4 coefficients of 8-bit residuals fit 16 bits easily (at most
        // 8x the orthonormal scale, 8 * 255 * 4; the WHT's are smaller), so
        // the narrowing is exact.
        for (o, &c) in out[..16].iter_mut().zip(&coefficients) {
            debug_assert!(i16::try_from(c).is_ok(), "4x4 coefficient {c}");
            *o = c as i16;
        }
        return;
    }
    if ty == TxType::DctDct {
        let side = tx.side();
        let size = [
            nc_dsp::DctSize::N8,
            nc_dsp::DctSize::N16,
            nc_dsp::DctSize::N32,
        ][tx as usize - 1];
        dsp.av1_forward_dct_raster(size, &residual[..area], side, &mut out[..area]);
        return;
    }
    let (columns, rows) = passes(ty);
    nc_dsp::vp9_forward_transform(
        tx.log2(),
        columns,
        rows,
        &residual[..area],
        &mut out[..area],
    );
}

/// The smallest coefficient magnitude (before the 32x32 shift) that
/// quantizes to `min_level` with the smaller of the DC and AC steps: a
/// level reaches `min_level` only from `min_level` steps less the rounding
/// offset.
fn level_threshold(steps: Steps, (rounding, min_level): (Rounding, i32)) -> i32 {
    let step = steps.dc.min(steps.ac);
    min_level * step - step / rounding.divisor()
}

/// Transform coefficients per orthonormal-DCT coefficient, in residual
/// sample units, of the 4x4 to 16x16 transforms (the 32x32 one is 4x,
/// quantized at twice the value: [`TxSize::dequant_shift`]).
pub(crate) const ORTHONORMAL_GAIN: f32 = 8.0;

/// The levels of a transform block that codes nothing, for callers whose
/// level buffer was left unspecified ([`quantize`]).
pub(crate) static ZERO_LEVELS: [i32; TxSize::Tx32.area()] = [0; TxSize::Tx32.area()];

/// Margin for the forward transform's integer rounding in
/// [`PlaneQuantization::dct_levels_are_zero`] (each stage rounds; a few
/// units at most).
const ROUNDING_MARGIN: u32 = 16;

/// Smallest level magnitude a frame planned past qindex 255 keeps
/// (`FramePlan::lambda_scale`: its planned step is √scale times the coded
/// one): a level survives only if its coefficient reaches `(1 − 1/divisor)
/// · √scale` coded steps. 1 (every level) at or below the planned step.
pub(crate) fn planned_min_level(rounding: Rounding, lambda_scale: f32) -> i32 {
    let keep = 1.0 - 1.0 / rounding.divisor() as f32;
    nc_encoder::planned_min_level(keep, lambda_scale.sqrt())
}

/// Zero the levels below `min_level` ([`planned_min_level`]), the ones a
/// quantiser at the planned step past qindex 255 would zero
/// ([`nc_encoder::apply_planned_dead_zone`]). Returns whether any level is
/// left.
pub(crate) fn apply_planned_dead_zone(tx: TxSize, min_level: i32, levels: &mut [i32]) -> bool {
    nc_encoder::apply_planned_dead_zone(&mut levels[..tx.area()], min_level) > 0
}

/// Quantize raster `coefficients` into `levels`; returns whether any level
/// of at least `min_level` ([`planned_min_level`]; 1 counts every nonzero
/// level) may be left; when it returns false `levels` is unspecified (the
/// caller codes [`ZERO_LEVELS`]): zero-filling every skipped block cost a
/// memset per block. Lossless coefficients are copied (already quantized).
pub(crate) fn quantize(
    dsp: &nc_dsp::Dsp,
    tx: TxSize,
    lossless: bool,
    coefficients: &[i16],
    steps: Steps,
    quantization: (Rounding, i32),
    levels: &mut [i32],
) -> bool {
    PlaneQuantization::new(tx, steps, quantization).quantize(dsp, lossless, coefficients, levels)
}

/// [`quantize`], then the planned step's dead zone ([`apply_planned_dead_zone`])
/// past qindex 255 (`quantization.1` > 1): the levels as the coding path leaves
/// them, for estimates priced like the block is coded.
pub(crate) fn quantize_planned(
    dsp: &nc_dsp::Dsp,
    tx: TxSize,
    lossless: bool,
    coefficients: &[i16],
    steps: Steps,
    quantization: (Rounding, i32),
    levels: &mut [i32],
) -> bool {
    let min_level = quantization.1;
    quantize(dsp, tx, lossless, coefficients, steps, quantization, levels)
        && (min_level <= 1 || apply_planned_dead_zone(tx, min_level, levels))
}

/// One plane's quantization of one transform size: its steps, rounding and
/// dead zone with every per-block constant (the zero tests' thresholds and
/// the DC and AC quantizers) derived once. A plane of a block codes up to
/// 256 transform blocks at the same quantization, and each derivation
/// takes integer divisions: per plane rather than per transform block,
/// quantisation's instructions -7.2% (VP9 Default crowd 720p, 30 f).
pub(crate) struct PlaneQuantization {
    tx: TxSize,
    threshold: i32,
    dc: nc_dsp::Vp9QuantStep,
    ac: nc_dsp::Vp9QuantStep,
}

impl PlaneQuantization {
    pub(crate) fn new(tx: TxSize, steps: Steps, (rounding, min_level): (Rounding, i32)) -> Self {
        let shift = tx.dequant_shift();
        Self {
            tx,
            threshold: level_threshold(steps, (rounding, min_level)),
            dc: nc_dsp::Vp9QuantStep::new(steps.dc, rounding.divisor(), shift),
            ac: nc_dsp::Vp9QuantStep::new(steps.ac, rounding.divisor(), shift),
        }
    }

    /// Whether a DCT block with residual absolute sum `sad` certainly codes no
    /// level of at least `min_level` (1, or the planned step's dead zone,
    /// [`planned_min_level`]), so the transform can be skipped. Every 2-D DCT
    /// basis function is at most 2/N in magnitude, and coefficients are 8x the
    /// orthonormal transform (32x32: 4x, but quantized at twice the value), so
    /// no coefficient exceeds 16 * sad / N (plus rounding); a level reaches
    /// `min_level` only from `min_level` steps less the rounding offset.
    ///
    /// `scale` above 1 (`vp9.pre_transform_zero_scale`, inter blocks only)
    /// widens the bound into a speed heuristic: residual up to `scale` times
    /// the proof's limit is dropped without a transform.
    pub(crate) fn dct_levels_are_zero(&self, sad: u32, scale: f32) -> bool {
        let threshold = self.threshold as u32;
        let bound = 16 * sad / self.tx.side() as u32 + ROUNDING_MARGIN;
        if scale <= 1.0 {
            bound < threshold
        } else {
            (bound as f32) < scale * threshold as f32
        }
    }

    /// The largest coefficient magnitude that quantizes below `min_level`
    /// (so is zero after the planned step's dead zone), compared after the
    /// 32x32 doubling shift.
    pub(crate) fn zero_limit(&self) -> u32 {
        (self.threshold.max(1) - 1) as u32 >> self.tx.dequant_shift()
    }

    /// A DC-only transform still uses the block's zero threshold.
    pub(crate) fn quantize_dc(&self, dsp: &nc_dsp::Dsp, dc: i16, level: &mut i32) -> bool {
        if u32::from(dc.unsigned_abs()) <= self.zero_limit() {
            return false;
        }
        dsp.vp9_quantize(&[dc], &self.dc, &self.ac, std::slice::from_mut(level))
    }

    /// [`quantize`] at this quantization.
    pub(crate) fn quantize(
        &self,
        dsp: &nc_dsp::Dsp,
        lossless: bool,
        coefficients: &[i16],
        levels: &mut [i32],
    ) -> bool {
        let area = self.tx.area();
        if lossless {
            for (level, &c) in levels[..area].iter_mut().zip(&coefficients[..area]) {
                *level = i32::from(c);
            }
            return levels[..area].iter().any(|&l| l != 0);
        }
        // Exact shortcut: below the smallest magnitude that rounds to
        // `min_level` with the smaller step, every level is zero or below the
        // dead zone that zeroes it next. On the Jetson this scan
        // is cheaper than the vector quantizer for the many all-zero blocks
        // (without it: +2.3% encode CPU, crowd 720p q230), although x86
        // callgrind counts it, with the zero fill, as a loss.
        if dsp.vp9_coefficients_within_limit(&coefficients[..area], self.zero_limit()) {
            return false;
        }
        dsp.vp9_quantize(
            &coefficients[..area],
            &self.dc,
            &self.ac,
            &mut levels[..area],
        )
    }
}

/// Dequantize one coefficient level as the reference decoder does
/// (`(|level| * step) >> dq_shift`, sign applied after).
pub(crate) fn dequantize_level(tx: TxSize, index: usize, level: i32, steps: Steps) -> i32 {
    let magnitude = (level.unsigned_abs() as i32 * steps.step(index)) >> tx.dequant_shift();
    if level < 0 { -magnitude } else { magnitude }
}

/// Squared error of quantizing `coefficients` to `levels`, in residual
/// sample units: coefficients are 8x orthonormal (32x32: 4x and quantized
/// at twice their value), so the error divides by the squared scale.
pub(crate) fn coefficient_sse(
    tx: TxSize,
    coefficients: &[i16],
    levels: Option<&[i32]>,
    steps: Steps,
) -> u64 {
    let area = tx.area();
    let coefficients = &coefficients[..area];
    let shift = tx.dequant_shift();
    let error = match levels {
        None => coefficients
            .iter()
            .map(|&c| u64::from((i32::from(c) * i32::from(c)) as u32))
            .sum(),
        Some(levels) => {
            // The DC step applies once. The tail has a uniform step and
            // one compile-time dequant shift, so it can widen and square
            // without a per-lane DC test or magnitude conversion.
            let dc =
                i64::from(i32::from(coefficients[0]) - dequantize_level(tx, 0, levels[0], steps));
            let ac = (&coefficients[1..], &levels[1..area]);
            (dc * dc) as u64
                + if shift == 0 {
                    ac_sse::<false>(ac, steps.ac)
                } else {
                    ac_sse::<true>(ac, steps.ac)
                }
        }
    };
    error >> (2 * coefficient_scale_log2(tx))
}

/// Log2 of the coefficients' scale over the orthonormal transform: 8x up to
/// 16x16, 4x at 32x32.
fn coefficient_scale_log2(tx: TxSize) -> u32 {
    if tx == TxSize::Tx32 { 2 } else { 3 }
}

/// The residual-sample amplitude of one coefficient unit: the square root
/// of [`coefficient_sse`]'s factor from squared coefficient error to sample
/// SSE, one over the coefficient scale.
pub(crate) fn coefficient_amplitude(tx: TxSize) -> f32 {
    1.0 / (1u32 << coefficient_scale_log2(tx)) as f32
}

/// The coded 8-bit VP9 levels and quantizer steps produce signed 32-bit
/// differences. Divide a half-step toward zero, as sign-after-shift does.
fn ac_sse<const HALF: bool>((coefficients, levels): (&[i16], &[i32]), step: i32) -> u64 {
    coefficients
        .iter()
        .zip(levels)
        .map(|(&c, &level)| {
            let product = level * step;
            let dequantized = if HALF { product / 2 } else { product };
            let error = i64::from(i32::from(c) - dequantized);
            (error * error) as u64
        })
        .sum()
}

/// `cospi_16_64` and the DCT's 14-bit fixed point.
const COSPI_16_64: i32 = 11_585;
const DCT_ROUND_BITS: u32 = 14;

/// The constant residual of a DCT block whose only coefficient is DC
/// (libvpx `vpx_idctNxN_1_add`): every stage of both passes carries the
/// DC product unchanged, so the full transform gives this value
/// everywhere. Exact; most coded blocks at low rates are DC-only.
pub(crate) fn dc_only_residual(tx: TxSize, dc: i16) -> i16 {
    // A 16-bit value times the 14-bit cosine fits i32.
    let rotate = |value: i32| {
        i32::from(((value * COSPI_16_64 + (1 << (DCT_ROUND_BITS - 1))) >> DCT_ROUND_BITS) as i16)
    };
    let columns = rotate(rotate(i32::from(dc)));
    let shift = inverse_output_shift(tx);
    ((columns + (1 << (shift - 1))) >> shift) as i16
}

/// Final rounding shift of the 8x8 (5) and larger (6) inverse transforms.
fn inverse_output_shift(tx: TxSize) -> u32 {
    if tx == TxSize::Tx8 { 5 } else { 6 }
}

/// Normative inverse transform of dequantized raster coefficients (16-bit,
/// §8.6.2) into a residual, before adding the prediction and clipping.
pub(crate) fn inverse(
    dsp: &nc_dsp::Dsp,
    tx: TxSize,
    ty: TxType,
    lossless: bool,
    dequantized: &[i16],
    residual: &mut [i16],
) {
    let area = tx.area();
    if lossless {
        // The reference dequantizer multiplies by 4 and its WHT shifts it
        // back out (`UNIT_QUANT_SHIFT`). A lossless residual is a sample
        // difference, so a valid stream's fits 16 bits.
        let levels: [i32; 16] = std::array::from_fn(|i| i32::from(dequantized[i]) >> 2);
        let wht = nc_dsp::txfm::reversible_wht4::inverse(&levels);
        for (value, &r) in residual[..16].iter_mut().zip(&wht) {
            *value = r as i16;
        }
        return;
    }
    if tx == TxSize::Tx4 {
        residual[..16].copy_from_slice(&hybrid::inverse(dequantized[..16].try_into().unwrap(), ty));
        return;
    }
    if ty == TxType::DctDct && dequantized[1..area].iter().all(|&c| c == 0) {
        residual[..area].fill(dc_only_residual(tx, dequantized[0]));
        return;
    }
    let (columns, rows) = passes(ty);
    dsp.vp9_inverse_transform(
        tx.log2(),
        columns,
        rows,
        &dequantized[..area],
        &mut residual[..area],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dc_only_shortcut_equals_the_full_inverse() {
        let dsp = nc_dsp::Dsp::new();
        for tx in [TxSize::Tx8, TxSize::Tx16, TxSize::Tx32] {
            let area = tx.area();
            for dc in (i16::MIN..=i16::MAX).step_by(13) {
                let mut input = vec![0; area];
                input[0] = dc;
                let mut full = vec![0; area];
                dsp.vp9_inverse_transform(
                    tx.log2(),
                    nc_dsp::Vp9Pass::Dct,
                    nc_dsp::Vp9Pass::Dct,
                    &input,
                    &mut full,
                );
                assert!(
                    full.iter().all(|&r| r == dc_only_residual(tx, dc)),
                    "{tx:?} {dc}"
                );
            }
        }
    }

    #[test]
    fn dc_only_blocks_round_trip_close_to_the_residual() {
        for tx in [TxSize::Tx4, TxSize::Tx8, TxSize::Tx16, TxSize::Tx32] {
            let area = tx.area();
            let residual = vec![37i16; area];
            let mut coefficients = vec![0; area];
            forward(
                &nc_dsp::Dsp::new(),
                tx,
                TxType::DctDct,
                false,
                &residual,
                &mut coefficients,
            );
            let steps = Steps::new(1, 0, 0);
            let mut levels = vec![0; area];
            assert!(quantize(
                &nc_dsp::Dsp::new(),
                tx,
                false,
                &coefficients,
                steps,
                (Rounding::Intra, 1),
                &mut levels
            ));
            let dequantized: Vec<i16> = levels
                .iter()
                .enumerate()
                .map(|(i, &l)| i16::try_from(dequantize_level(tx, i, l, steps)).unwrap())
                .collect();
            let mut output = vec![0; area];
            inverse(
                &nc_dsp::Dsp::new(),
                tx,
                TxType::DctDct,
                false,
                &dequantized,
                &mut output,
            );
            assert!(
                output.iter().all(|&r| (r - 37).abs() <= 1),
                "{tx:?}: {output:?}"
            );
        }
    }

    #[test]
    fn levels_never_overflow_the_sixteen_bit_dequantizer() {
        for tx in [TxSize::Tx8, TxSize::Tx32] {
            let area = tx.area();
            let mut coefficients = vec![0; area];
            forward(
                &nc_dsp::Dsp::new(),
                tx,
                TxType::DctDct,
                false,
                &vec![255; area],
                &mut coefficients,
            );
            let steps = Steps::new(1, 0, 0);
            let mut levels = vec![0; area];
            quantize(
                &nc_dsp::Dsp::new(),
                tx,
                false,
                &coefficients,
                steps,
                (Rounding::Intra, 1),
                &mut levels,
            );
            assert!(dequantize_level(tx, 0, levels[0], steps) <= i32::from(i16::MAX));
        }
    }

    #[test]
    fn lossless_is_exact() {
        let residual: Vec<i16> = (0..16).map(|i| (i * 37 % 511 - 255) as i16).collect();
        let mut coefficients = [0; 16];
        forward(
            &nc_dsp::Dsp::new(),
            TxSize::Tx4,
            TxType::DctDct,
            true,
            &residual,
            &mut coefficients,
        );
        let mut levels = [0; 16];
        quantize(
            &nc_dsp::Dsp::new(),
            TxSize::Tx4,
            true,
            &coefficients,
            Steps::new(0, 0, 0),
            (Rounding::Intra, 1),
            &mut levels,
        );
        let dequantized: Vec<i16> = levels
            .iter()
            .map(|&l| i16::try_from(l * 4).unwrap())
            .collect();
        let mut output = [0; 16];
        inverse(
            &nc_dsp::Dsp::new(),
            TxSize::Tx4,
            TxType::DctDct,
            true,
            &dequantized,
            &mut output,
        );
        assert_eq!(output.to_vec(), residual);
    }
}
