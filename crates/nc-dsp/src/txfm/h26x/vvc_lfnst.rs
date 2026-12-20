//! H.266 low-frequency non-separable inverse transform in shared DSP.
//! Normative tables and rearrangement follow BSD-Clear `VVdeC` (`THIRD_PARTY.md`).
use nc_common::BitDepth;

use super::vvc_primary::VvcTransformKind;
use crate::Dsp;
#[path = "vvc_lfnst_tables.rs"]
mod tables;

/// Low-frequency transform selection and the associated intra prediction mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VvcLfnst {
    /// Signalled nonzero LFNST index (one or two).
    pub index: u8,
    /// Ordinary intra direction, or planar for matrix prediction.
    pub direction: u8,
    /// Prediction block dimensions; ISP uses its CU size for wide angles.
    pub prediction_size: (usize, usize),
}

/// The inverse LFNST of `coefficients` in place, 16-bit (§8.7.4.2).
pub(super) fn inverse(size: (usize, usize), transform: VvcLfnst, coefficients: &mut [i16]) {
    inverse_clipped(size, transform, coefficients, |value| {
        value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
    });
}

/// The kernel of one LFNST block: its matrix, how many of its 16 inputs
/// are coded, the side of the region it covers and whether that region is
/// transposed (§8.7.4.2, §8.7.4.3).
struct Kernel {
    /// One row per region position (the region's raster order, its
    /// bottom-right 4x4 left out when 8 wide), one weight per input.
    matrix: &'static [[i8; 16]],
    /// Coded inputs: 8 for 4x4 and 8x8 blocks, 16 otherwise.
    active: usize,
    /// Region side: 8 when both block sides are at least 8, else 4.
    side: usize,
    transpose: bool,
}

impl Kernel {
    fn of(size: (usize, usize), transform: VvcLfnst) -> Self {
        let (width, height) = size;
        let (pred_width, pred_height) = transform.prediction_size;
        let wide = crate::intra::vvc::rectangular::wide_angle(
            pred_width,
            pred_height,
            transform.direction,
        );
        // The spectral wide-angle numbering uses a 67-mode subtraction for
        // tall blocks; prediction uses 65. Preserve that two-mode difference.
        let wide = if transform.direction > 1 && wide < i32::from(transform.direction) {
            wide - 2
        } else {
            wide
        };
        let mode = if wide < 0 {
            wide + 81
        } else if wide >= 67 {
            wide + 14
        } else {
            wide
        } as usize;
        let set = usize::from(tables::MODE_SET[mode]);
        let index = usize::from(transform.index - 1);
        let large = width >= 8 && height >= 8;
        Self {
            matrix: if large {
                &tables::LFNST8[set][index]
            } else {
                &tables::LFNST4[set][index]
            },
            active: if width == height && [4, 8].contains(&width) {
                8
            } else {
                16
            },
            side: if large { 8 } else { 4 },
            transpose: mode >= 81 || (mode < 67 && mode > 34),
        }
    }

    /// The block positions (raster, blocks `width` wide) of the region's
    /// positions, in the matrix's row order.
    fn region(&self, width: usize) -> impl Iterator<Item = usize> + '_ {
        let side = self.side;
        (0..side).flat_map(move |y| {
            (0..if y < 4 { side } else { 4 }).map(move |x| {
                if self.transpose {
                    x * width + y
                } else {
                    y * width + x
                }
            })
        })
    }
}

/// The block positions (raster, blocks `width` wide) of the LFNST
/// coefficients: the top-left 4x4 group in its diagonal scan.
fn inputs(width: usize) -> impl Iterator<Item = usize> {
    (0usize..7).flat_map(move |diagonal| {
        (diagonal.saturating_sub(3)..=diagonal.min(3)).map(move |x| (diagonal - x) * width + x)
    })
}

/// The inverse LFNST of `coefficients` in place, each output rounded by 7
/// bits and then `clip`ped (to 16 bits, or with extended precision to
/// `CoeffMin..=CoeffMax`, §8.7.4.2).
pub(super) fn inverse_clipped<C: Copy + Into<i32>>(
    size: (usize, usize),
    transform: VvcLfnst,
    coefficients: &mut [C],
    clip: impl Fn(i32) -> C,
) {
    let width = size.0;
    let kernel = Kernel::of(size, transform);
    let mut input = [0i32; 16];
    for (value, p) in input.iter_mut().zip(inputs(width)) {
        *value = coefficients[p].into();
    }
    let active = kernel.active;
    for (row, destination) in kernel.matrix.iter().zip(kernel.region(width)) {
        let sum: i32 = row[..active]
            .iter()
            .zip(&input[..active])
            .map(|(&basis, &value)| i32::from(basis) * value)
            .sum();
        coefficients[destination] = clip((sum + 64) >> 7);
    }
}

/// The forward LFNST of the primary coefficients of a `size` block in
/// place, the transpose of [`inverse_clipped`] (as `VVenC`'s
/// `fwdLfnstNxN`): the region's coefficients become the coded inputs,
/// rounded by 7 bits and clipped to 16 bits, and every other coefficient
/// zero, as §7.3.11.5 requires of a block with `lfnst_idx`.
pub(super) fn forward(size: (usize, usize), transform: VvcLfnst, coefficients: &mut [i16]) {
    let (width, height) = size;
    let kernel = Kernel::of(size, transform);
    let mut region = [0i32; 48];
    for (value, p) in region.iter_mut().zip(kernel.region(width)) {
        *value = i32::from(coefficients[p]);
    }
    let positions = if kernel.side == 8 { 48 } else { 16 };
    let mut output = [0i16; 16];
    for (i, out) in output[..kernel.active].iter_mut().enumerate() {
        let sum: i32 = kernel
            .matrix
            .iter()
            .zip(&region[..positions])
            .map(|(row, &value)| i32::from(row[i]) * value)
            .sum();
        *out = ((sum + 64) >> 7).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    }
    coefficients[..width * height].fill(0);
    for (&value, p) in output.iter().zip(inputs(width)) {
        coefficients[p] = value;
    }
}

impl Dsp {
    /// The forward LFNST of the DCT-II coefficients of a `size` block in
    /// place (§8.7.4.2 transposed): the encoder's side of
    /// [`Self::vvc_inverse_lfnst`].
    /// # Panics
    /// If the dimensions, the LFNST selection or the buffer are invalid.
    pub fn vvc_forward_lfnst(
        &self,
        size: (usize, usize),
        transform: VvcLfnst,
        coefficients: &mut [i16],
    ) {
        let valid = |n: usize| n.is_power_of_two() && (4..=64).contains(&n);
        assert!(valid(size.0) && valid(size.1) && coefficients.len() >= size.0 * size.1);
        assert!([1, 2].contains(&transform.index) && transform.direction <= 66);
        forward(size, transform, coefficients);
    }

    /// Apply inverse scaling, LFNST and DCT-II to an 8-bit VVC transform block.
    /// # Panics
    /// If dimensions, LFNST selection, QP or buffer sizes are invalid.
    pub fn vvc_inverse_lfnst(
        &self,
        size: (usize, usize),
        transform: VvcLfnst,
        levels: &[i32],
        qp: u8,
        dependent: bool,
        out: &mut [i16],
    ) {
        self.vvc_inverse_lfnst_at(
            size,
            transform,
            levels,
            (qp, dependent),
            out,
            BitDepth::EIGHT,
        );
    }

    /// [`Self::vvc_inverse_lfnst`] of a component at `depth`: `qp` (`Qp′`)
    /// reaches `63 + QpBdOffset`; the scaling and the primary transform's
    /// second stage shift by the depth (H.266 §8.7.3, §8.7.2). The LFNST
    /// stage itself (shift 7, 16-bit clip, §8.7.4.2) is depth independent.
    ///
    /// # Panics
    /// As [`Self::vvc_inverse_lfnst`], with the QP bound of `depth`.
    pub(crate) fn vvc_inverse_lfnst_at(
        &self,
        size: (usize, usize),
        transform: VvcLfnst,
        levels: &[i32],
        (qp, dependent): (u8, bool),
        out: &mut [i16],
        depth: BitDepth,
    ) {
        let (width, height) = size;
        let valid = |n: usize| n.is_power_of_two() && (4..=64).contains(&n);
        assert!(valid(width) && valid(height) && qp <= super::vvc_inverse::max_qp(depth));
        assert!([1, 2].contains(&transform.index) && transform.direction <= 66);
        assert!(valid(transform.prediction_size.0) && valid(transform.prediction_size.1));
        let length = width * height;
        assert!(levels.len() >= length && out.len() >= length);
        let scaling = super::vvc_inverse::scaling(size, qp, dependent, depth);
        super::generic::with_scratch::<_, _, { 64 * 64 }>(length, |scaled| {
            self.vvc_scale(&levels[..length], &scaling, &mut scaled[..length]);
            inverse(size, transform, &mut scaled[..length]);
            let kinds = [VvcTransformKind::Dct2; 2];
            self.vvc_inverse_kinds_at(size, kinds, &scaled[..length], out, depth);
        });
    }
}

#[cfg(test)]
#[path = "vvc_lfnst_tests.rs"]
mod tests;
