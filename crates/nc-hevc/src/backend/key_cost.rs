//! The key-frame planning cost of an intra leaf
//! ([`nc_encoder::CodecBackend::intra_leaf_cost`], `hevc.intra_leaf_cost`):
//! what lets the engine's key-frame planner (`planner.intra_plan` 2) choose
//! HEVC key-frame CU sizes from transform cost instead of coding one fixed
//! size, so detail gets 8x8 CUs (where `PART_NxN` can then apply) and flat
//! areas 64x64 ones.
//!
//! Each luma transform block of the leaf is predicted by DC from
//! the *source* neighbours (the reconstruction does not exist yet; at key
//! quality the two are close), then transformed, quantised as
//! `code_residual` would and priced by the CABAC estimate; the remaining
//! distortion is measured on the coefficients. The mode syntax is priced as the cheapest
//! candidate-list code. This is the HEVC form of the AV1 backend's leaf
//! cost (SVT-AV1's I-frame "light PD0 with a transform").

use nc_common::{PlaneIndex, PlaneView, Source, SourcePlane};
use nc_dsp::{BlockSize, HevcTransform};
use nc_encoder::{Block, PsyRd, ac_magnitude};

use super::residual::transform_units;
use super::{HevcBackend, Scratch};
use crate::headers::LOG2_MIN_CB;
use crate::predict::{self, ModeCode};
use crate::scan::{ScanKind, coded_sub_blocks};

/// The forward transform's coefficients are `2^(7 − log2 n)` times the
/// orthonormal ones (HM scaling, 8-bit: `15 − BitDepth − log2 n`).
const FORWARD_GAIN_LOG2: u32 = 7;
/// Sample value of a prediction with no available neighbour (8-bit
/// `1 << (BitDepth − 1)`, §8.4.4.2.2).
const MID_SAMPLE: u32 = 128;
/// Raster index of the DC coefficient.
const DC_INDEX: usize = 0;
/// The texture-energy term's sample tiles (`nc_encoder::PsyRd::view_penalty`):
/// 8x8, or 4x4 for a 4x4 block.
const PSY_TILE: usize = 8;
const PSY_SMALL_TILE: usize = 4;

impl HevcBackend {
    /// [`nc_encoder::CodecBackend::intra_leaf_cost`] of `block`: luma only.
    /// Chroma follows the luma partition and adds little to its choice;
    /// leaving it out cut planning instructions by about a third.
    pub(super) fn key_leaf_cost(&self, source: &Source<'_>, block: &Block) -> f32 {
        let part_bits = if block.log2_size() == LOG2_MIN_CB as u8 {
            self.bin_bits(self.contexts.part_mode, true)
        } else {
            0.0
        };
        let mut bits = part_bits + self.intra_mode_bits(ModeCode::Mpm(0));
        let mut distortion = 0u64;
        for &(x, y, log2) in transform_units(block, self.info.max_transform_log2).as_slice() {
            let (d, b) = self.dc_luma_cost(source, (x, y, 1 << log2));
            distortion += d;
            bits += b;
        }
        distortion as f32 + self.rd_lambda() * bits
    }

    /// Distortion and bits of one luma block (`(x, y, n)`, n ≥ 8) coded with
    /// a DC prediction from the source neighbours.
    fn dc_luma_cost(&self, source: &Source<'_>, (x, y, n): (usize, usize, usize)) -> (u64, f32) {
        let src_plane = source.plane(PlaneIndex::Y);
        let src = src_plane.block(x, y, n, n);
        let dc = source_dc(src_plane, x, y, n);
        let flat = [dc; crate::transform::MAX_COEFFS];
        let pred = PlaneView::new(&flat, n, n, n).expect("flat prediction");
        self.luma_transform_cost(&src, &pred, predict::DC)
    }

    /// Distortion and bits of one `n`-square luma block (n ≥ 8) of source
    /// `src` coded as intra `mode` with prediction `pred`
    /// ([`Self::luma_residual_cost`]).
    pub(super) fn luma_transform_cost(
        &self,
        src: &PlaneView<'_>,
        pred: &PlaneView<'_>,
        mode: u8,
    ) -> (u64, f32) {
        let cost = self.luma_residual_cost(src, pred, Some(mode), None);
        (cost.distortion, cost.bits)
    }

    /// What coding the luma residual `src − pred` of one `n`-square
    /// transform block (8..32) costs, intra with `mode` or (`None`) inter:
    /// transformed, quantised as `code_residual` would without the trellis
    /// (the intra or inter rounding) and priced by the CABAC estimate
    /// (coded-block flag and levels). The distortion is measured on the
    /// coefficients (`Σ (c − c′)²` scaled back to samples by the forward
    /// transform's gain): HEVC's DCT is orthogonal to within rounding, and
    /// this saves the inverse transform. An inter residual the SAD bound
    /// proves zero (`pre_transform_sad_limit`, as `code_residual`) is not
    /// transformed.
    ///
    /// With `psy` (the frame's texture-energy term, final-stage pricing
    /// only) the cost also carries its penalty
    /// ([`PsyRd::coefficient_penalty`]) of the block's AC coefficients: the
    /// source residual's against the dequantised levels' (zero where nothing
    /// is coded). Without it nothing extra is computed.
    pub(super) fn luma_residual_cost(
        &self,
        src: &PlaneView<'_>,
        pred: &PlaneView<'_>,
        mode: Option<u8>,
        psy: Option<PsyRd>,
    ) -> LumaCost {
        let n = src.width();
        let log2 = n.trailing_zeros() as u8;
        let size = BlockSize::new(n, n).expect("transform sizes 8..32");
        let quantization = &self.frame_quantization.planes[0].transforms
            [usize::from(mode.is_some())][usize::from(log2 - 2)];
        let transform = HevcTransform::dct(log2).expect("transform sizes 8..32");
        let mut scratch = self.scratch.borrow_mut();
        let Scratch {
            residual,
            levels,
            coeffs,
            scaled,
            ..
        } = &mut *scratch;
        let area = n * n;
        // One coefficient unit is `2^-(7 − log2 n)` samples: the square root
        // of the `2^-2(7 − log2 n)` taking squared coefficient error to
        // sample SSE below (`FORWARD_GAIN_LOG2`).
        let amplitude = 1.0 / (1u32 << (FORWARD_GAIN_LOG2 - u32::from(log2))) as f32;
        let texture = |source: &[i16], recon_ac: u64| {
            psy.map_or(0.0, |psy| {
                psy.coefficient_penalty(ac_magnitude(source, DC_INDEX), recon_ac, amplitude)
            })
        };
        let abs_sum = self.dsp.residual_sad(size, src, pred, &mut residual[..], n);
        if mode.is_none() && abs_sum < quantization.pre_transform_sad_limit {
            // Nothing is coded, so the reconstruction is the prediction: the
            // term is measured on the samples, which spares the forward
            // transform the bound skipped (the transform-domain measure
            // would cost one per candidate).
            let tile = if n >= PSY_TILE {
                PSY_TILE
            } else {
                PSY_SMALL_TILE
            };
            let texture = psy.map_or(0.0, |psy| psy.view_penalty(&self.dsp, tile, src, pred));
            return LumaCost {
                distortion: i16_energy(&residual[..area]),
                bits: self.bin_bits(self.contexts.cbf_luma[1], false),
                coded: false,
                texture,
            };
        }
        self.dsp
            .hevc_forward(transform, &residual[..area], n, &mut coeffs[..area]);
        let nonzero = quantization.quantize(&self.dsp, &coeffs[..area], &mut levels[..area]);
        let mut bits = self.bin_bits(self.contexts.cbf_luma[1], nonzero > 0);
        let gain_shift = 2 * (FORWARD_GAIN_LOG2 - u32::from(log2));
        let (error, texture) = if nonzero == 0 {
            (i16_energy(&coeffs[..area]), texture(&coeffs[..area], 0))
        } else {
            let scan = mode.map_or(ScanKind::Diagonal, |mode| {
                ScanKind::for_intra(mode, log2, true)
            });
            let sub_blocks = coded_sub_blocks(&levels[..area], self.scans.get(log2, scan));
            bits += self.levels_bits((&levels[..area], sub_blocks), log2, scan, true);
            quantization.dequantize(&self.dsp, &levels[..area], &mut scaled[..area]);
            let error = i16_diff_sse(&coeffs[..area], &scaled[..area]);
            let texture = if psy.is_some() {
                texture(&coeffs[..area], ac_magnitude(&scaled[..area], DC_INDEX))
            } else {
                0.0
            };
            (error, texture)
        };
        LumaCost {
            distortion: error >> gain_shift,
            bits,
            coded: nonzero > 0,
            texture,
        }
    }
}

/// Sum of squared `i16` values over a block (multiple of 8 samples).
/// Uses `u32` products widened to `u64` in 8-element arrays so LLVM
/// auto-vectorizes with `vpmuludq` / `vmull_u32` instead of scalar `i64`.
fn i16_energy(values: &[i16]) -> u64 {
    let mut sum = 0u64;
    for chunk in values.as_chunks::<8>().0 {
        let mut acc = 0u64;
        for &v in chunk {
            let u = u64::from(v.unsigned_abs());
            acc += u * u;
        }
        sum += acc;
    }
    sum
}

/// Sum of squared differences `Σ (a[i] - b[i])^2` over two `i16` coefficient
/// blocks (multiple of 8 samples). `|a - b| <= 65535` fits in `u32`, so
/// widening `u32` to `u64` lets LLVM auto-vectorize cleanly.
fn i16_diff_sse(a: &[i16], b: &[i16]) -> u64 {
    let mut sum = 0u64;
    for (ca, cb) in a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0) {
        let mut acc = 0u64;
        for i in 0..8 {
            let d = (i32::from(ca[i]) - i32::from(cb[i])).unsigned_abs();
            let u = u64::from(d);
            acc += u * u;
        }
        sum += acc;
    }
    sum
}

/// [`HevcBackend::luma_residual_cost`] of one transform block.
#[derive(Debug, Clone, Copy)]
pub(super) struct LumaCost {
    /// Squared error left after coding, in samples.
    pub distortion: u64,
    /// Estimated bits: the coded-block flag and the levels.
    pub bits: f32,
    /// Whether any level is non-zero.
    pub coded: bool,
    /// The texture-energy penalty (`PsyRd`), in sample SSE units; 0 while
    /// the term is off.
    pub texture: f32,
}

/// The DC value (§8.4.4.2.5) of the `n`-square block at `(x, y)` predicted
/// from its source neighbours: the mean of the row above and the column to
/// the left, either side alone where the other is outside the picture, or
/// mid-grey at the picture's corner.
fn source_dc(plane: &SourcePlane<'_>, x: usize, y: usize, side: usize) -> u8 {
    let above = (y > 0).then(|| {
        plane.block(x, y - 1, side, 1).row(0)[..side]
            .iter()
            .map(|&s| u32::from(s))
            .sum::<u32>()
    });
    let left = (x > 0).then(|| {
        let column = plane.block(x - 1, y, 1, side);
        (0..side)
            .map(|row| u32::from(column.row(row)[0]))
            .sum::<u32>()
    });
    let count = side as u32;
    let dc = match (above, left) {
        (Some(above), Some(left)) => (above + left + count) / (2 * count),
        (Some(sum), None) | (None, Some(sum)) => (sum + count / 2) / count,
        (None, None) => MID_SAMPLE,
    };
    dc as u8
}

#[cfg(test)]
mod tests {
    use super::FORWARD_GAIN_LOG2;
    use nc_dsp::{Dsp, HevcTransform};

    /// The coefficient-domain energy, scaled by the forward gain, equals
    /// the residual's energy (the DCT is orthogonal to within rounding).
    #[test]
    fn forward_gain_maps_coefficient_energy_to_samples() {
        let dsp = Dsp::new();
        for log2 in 3..=5u8 {
            let n = 1usize << log2;
            let residual: Vec<i16> = (0..n * n)
                .map(|i| ((i * 7919 + i / n * 31) % 101) as i16 - 50)
                .collect();
            let mut coeffs = vec![0; n * n];
            let transform = HevcTransform::dct(log2).unwrap();
            dsp.hevc_forward(transform, &residual, n, &mut coeffs);
            let samples: u64 = residual
                .iter()
                .map(|&r| (i64::from(r) * i64::from(r)) as u64)
                .sum();
            let coefficients: u64 = coeffs
                .iter()
                .map(|&c| (i64::from(c) * i64::from(c)) as u64)
                .sum();
            let scaled = coefficients >> (2 * (FORWARD_GAIN_LOG2 - u32::from(log2)));
            let ratio = scaled as f64 / samples as f64;
            assert!((0.98..1.02).contains(&ratio), "log2 {log2}: ratio {ratio}");
        }
    }
}
