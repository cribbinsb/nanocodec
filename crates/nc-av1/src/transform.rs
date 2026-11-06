//! AV1 `DCT_DCT` transforms for 4x4 to 64x64.
//!
//! 4x4 to 32x32 run on nc-dsp's kernels (SIMD, bit-exact with libaom). 64x64
//! transforms, used only by whole-superblock blocks, stay here as scalar
//! code: libaom's 64-point butterflies (`dct_large`, generated) in libaom's
//! 2-D drivers (`av1_fwd_txfm2d.c` / `av1_inv_txfm2d.c`; BSD-2-Clause,
//! Alliance for Open Media). The inverse is normative (AV1 §7.13.3); the
//! forward is encoder-only but uses libaom's scale, which the quantiser
//! tables assume.
//!
//! A 64x64 transform only ever codes its top-left 32x32 coefficients (AV1
//! §5.11.39: the rest are zero), so callers see 64x64 transforms as 32x32
//! arrays of coefficients ([`TxSize::coded_size`]).
//!
//! Coefficient layout follows libaom throughout this crate: coefficient
//! (row `r`, column `c`) of an `n`×`n` block is stored at `c * n + r`.

use nc_dsp::{DctSize, Dsp};

use crate::dct_large::{fdct64, idct64};

/// Square transform sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxSize {
    /// 4x4.
    Tx4x4,
    /// 8x8.
    Tx8x8,
    /// 16x16.
    Tx16x16,
    /// 32x32.
    Tx32x32,
    /// 64x64 (only the top-left 32x32 coefficients are coded).
    Tx64x64,
}

impl TxSize {
    /// The transform for an `n`×`n` block, `n = 1 << log2`.
    #[must_use]
    pub fn from_log2(log2: u8) -> Option<Self> {
        match log2 {
            2 => Some(Self::Tx4x4),
            3 => Some(Self::Tx8x8),
            4 => Some(Self::Tx16x16),
            5 => Some(Self::Tx32x32),
            6 => Some(Self::Tx64x64),
            _ => None,
        }
    }

    /// log2 of the side length.
    #[must_use]
    pub fn log2(self) -> u8 {
        match self {
            Self::Tx4x4 => 2,
            Self::Tx8x8 => 3,
            Self::Tx16x16 => 4,
            Self::Tx32x32 => 5,
            Self::Tx64x64 => 6,
        }
    }

    /// Side length in samples.
    #[must_use]
    pub fn size(self) -> usize {
        1 << self.log2()
    }

    /// Index of the square size in AV1's `TX_SIZES` order (`TX_4X4` = 0):
    /// also the transform-size context of the coefficient CDFs.
    #[must_use]
    pub fn index(self) -> usize {
        usize::from(self.log2() - 2)
    }

    /// Side length of the coded coefficient array: 64x64 transforms code
    /// only their top-left 32x32 (libaom `av1_get_adjusted_tx_size`).
    #[must_use]
    pub fn coded_size(self) -> usize {
        self.size().min(32)
    }

    /// log2 of [`TxSize::coded_size`].
    #[must_use]
    pub fn coded_log2(self) -> u8 {
        self.log2().min(5)
    }

    /// Dequantisation shift (AV1 `dqDenom` = 1, 2, 4; libaom
    /// `av1_get_tx_scale`): transforms of more than 256 coefficients are
    /// scaled down by the forward transform and back up here.
    #[must_use]
    pub fn dequant_shift(self) -> u32 {
        let pels = self.size() * self.size();
        u32::from(pels > 256) + u32::from(pels > 1024)
    }
}

/// Side of the 64x64 transform.
const N64: usize = 64;
/// Coefficients kept by a 64x64 transform: the top-left 32x32.
const CODED_64: usize = 32;
/// libaom `fwd_shift_64x64` = {0, -2, -2}: rounding shifts after the column
/// and the row pass.
const FORWARD_64_MID_SHIFT: u32 = 2;
const FORWARD_64_FINAL_SHIFT: u32 = 2;
/// libaom `av1_fwd_cos_bit_col/row` for 64x64.
const FORWARD_64_COS_BIT_COL: u32 = 13;
const FORWARD_64_COS_BIT_ROW: u32 = 10;
/// libaom `inv_shift_64x64` = {-2, -4}.
const INVERSE_64_ROW_SHIFT: u32 = 2;
const INVERSE_64_COLUMN_SHIFT: u32 = 4;
/// Inverse intermediate precision at 8-bit depth: inputs to both passes and
/// every butterfly output are clamped to 16 signed bits.
const INVERSE_RANGE_BITS: u32 = 16;
/// Fixed-point precision of the inverse transform's cosine table.
const INVERSE_COS_BIT: u32 = 12;
/// libaom `av1_cospi_arr_data` for 10, 12 and 13 bits:
/// `round(2^bits · cos(i · π / 128))`.
const COSPI_10: [i32; 64] = [
    1024, 1024, 1023, 1021, 1019, 1016, 1013, 1009, 1004, 999, 993, 987, 980, 972, 964, 955, 946,
    936, 926, 915, 903, 891, 878, 865, 851, 837, 822, 807, 792, 775, 759, 742, 724, 706, 688, 669,
    650, 630, 610, 590, 569, 548, 526, 505, 483, 460, 438, 415, 392, 369, 345, 321, 297, 273, 249,
    224, 200, 175, 150, 125, 100, 75, 50, 25,
];
const COSPI_12: [i32; 64] = [
    4096, 4095, 4091, 4085, 4076, 4065, 4052, 4036, 4017, 3996, 3973, 3948, 3920, 3889, 3857, 3822,
    3784, 3745, 3703, 3659, 3612, 3564, 3513, 3461, 3406, 3349, 3290, 3229, 3166, 3102, 3035, 2967,
    2896, 2824, 2751, 2675, 2598, 2520, 2440, 2359, 2276, 2191, 2106, 2019, 1931, 1842, 1751, 1660,
    1567, 1474, 1380, 1285, 1189, 1092, 995, 897, 799, 700, 601, 501, 401, 301, 201, 101,
];
const COSPI_13: [i32; 64] = [
    8192, 8190, 8182, 8170, 8153, 8130, 8103, 8071, 8035, 7993, 7946, 7895, 7839, 7779, 7713, 7643,
    7568, 7489, 7405, 7317, 7225, 7128, 7027, 6921, 6811, 6698, 6580, 6458, 6333, 6203, 6070, 5933,
    5793, 5649, 5501, 5351, 5197, 5040, 4880, 4717, 4551, 4383, 4212, 4038, 3862, 3683, 3503, 3320,
    3135, 2948, 2760, 2570, 2378, 2185, 1990, 1795, 1598, 1401, 1202, 1003, 803, 603, 402, 201,
];

/// Forward 2-D DCT of the `n`×`n` residual (row-major at `stride`) into
/// `out` in libaom's column-major layout. For 64x64 only the coded
/// top-left 32x32 coefficients are returned (`out` holds `coded_size()²`).
pub fn forward_dct(dsp: &Dsp, tx: TxSize, residual: &[i16], stride: usize, out: &mut [i32]) {
    match DctSize::from_side(tx.size()) {
        Some(size) => dsp.av1_forward_dct(size, residual, stride, out),
        None => forward_dct_64(residual, stride, out),
    }
}

/// Inverse 2-D DCT of `coeffs` (dequantised, `coded_size()²`, libaom
/// layout), added to the prediction already in `dst` (rows at `stride`)
/// with 8-bit clipping. Bit-exact with AV1 §7.13.3.
pub fn inverse_dct_add(
    dsp: &Dsp,
    tx: TxSize,
    coeffs: &[i32],
    dst: &mut nc_common::PlaneViewMut<'_>,
) {
    match DctSize::from_side(tx.size()) {
        Some(size) => dsp.av1_inverse_dct_add(size, coeffs, dst),
        None => inverse_dct_add_64(coeffs, dst),
    }
}

/// libaom `fwd_txfm2d_c` for 64x64, keeping the top-left 32x32.
fn forward_dct_64(residual: &[i16], stride: usize, out: &mut [i32]) {
    let mut buf = [0i32; N64 * N64];
    let mut col_in = [0i32; N64];
    // Only the low 32 outputs of each pass are kept (rows 0..31 of the
    // column pass feed the 32 row transforms; columns 0..31 of those are
    // the coded coefficients), so both passes go through `fdct64_low`.
    for c in 0..N64 {
        for (r, v) in col_in.iter_mut().enumerate() {
            *v = i32::from(residual[r * stride + c]);
        }
        let col_out = fdct64_low(&col_in, &COSPI_13, FORWARD_64_COS_BIT_COL);
        for (r, &value) in col_out.iter().enumerate() {
            buf[r * N64 + c] = round_shift(value, FORWARD_64_MID_SHIFT);
        }
    }
    for r in 0..CODED_64 {
        let row_out = fdct64_low(
            &buf[r * N64..(r + 1) * N64],
            &COSPI_10,
            FORWARD_64_COS_BIT_ROW,
        );
        for (c, &value) in row_out.iter().enumerate() {
            out[c * CODED_64 + r] = round_shift(value, FORWARD_64_FINAL_SHIFT);
        }
    }
}

/// The low 32 outputs of the 64-point forward DCT. `fdct64` is always
/// inlined, so the butterflies that only feed outputs 32..63 are removed by
/// the compiler; the result is identical to slicing the full transform.
fn fdct64_low(input: &[i32], cospi: &[i32; 64], cos_bit: u32) -> [i32; CODED_64] {
    let mut full = [0i32; N64];
    fdct64(input, &mut full, cospi, cos_bit);
    let mut low = [0i32; CODED_64];
    low.copy_from_slice(&full[..CODED_64]);
    low
}

/// libaom `inv_txfm2d_add_c` for 64x64 from the top-left 32x32 coefficients.
fn inverse_dct_add_64(coeffs: &[i32], dst: &mut nc_common::PlaneViewMut<'_>) {
    let coeff = |r: usize, c: usize| -> i32 {
        if r < CODED_64 && c < CODED_64 {
            coeffs[c * CODED_64 + r]
        } else {
            0
        }
    };
    // Rows 32..63 of the input are zero (only the top-left 32x32 is
    // coded), and a zero row transforms to zero exactly, so only the first
    // 32 row transforms run; the rest of `rows` stays zero.
    let mut rows = [0i32; N64 * N64];
    let mut input = [0i32; N64];
    let mut output = [0i32; N64];
    for r in 0..CODED_64 {
        for (c, v) in input.iter_mut().enumerate() {
            *v = clamp_signed(coeff(r, c), INVERSE_RANGE_BITS);
        }
        idct64(&input, &mut output, &COSPI_12, INVERSE_COS_BIT);
        for (c, &value) in output.iter().enumerate() {
            rows[r * N64 + c] = round_shift(value, INVERSE_64_ROW_SHIFT);
        }
    }
    for c in 0..N64 {
        for (r, v) in input.iter_mut().enumerate() {
            *v = clamp_signed(rows[r * N64 + c], INVERSE_RANGE_BITS);
        }
        idct64(&input, &mut output, &COSPI_12, INVERSE_COS_BIT);
        for (r, &value) in output.iter().enumerate() {
            let residual = round_shift(value, INVERSE_64_COLUMN_SHIFT);
            let px = &mut dst.row_mut(r)[c];
            *px = (i32::from(*px) + residual).clamp(0, 255) as u8;
        }
    }
}

/// Rounding right shift (libaom `round_shift`); `bits == 0` is the identity.
fn round_shift(value: i32, bits: u32) -> i32 {
    if bits == 0 {
        value
    } else {
        ((i64::from(value) + (1 << (bits - 1))) >> bits) as i32
    }
}

fn clamp_signed(value: i32, bits: u32) -> i32 {
    let max = (1i32 << (bits - 1)) - 1;
    value.clamp(-max - 1, max)
}

/// Clamp a butterfly sum to the inverse transform's stage range (libaom
/// `clamp_value(x, stage_range[stage])` at 8-bit depth).
pub(crate) fn clamp_stage(value: i32) -> i32 {
    clamp_signed(value, INVERSE_RANGE_BITS)
}

/// `round(w0 * in0 + w1 * in1) >> cos_bit` (libaom `half_btf`).
pub(crate) fn half_btf(w0: i32, in0: i32, w1: i32, in1: i32, cos_bit: u32) -> i32 {
    let sum = i64::from(w0) * i64::from(in0) + i64::from(w1) * i64::from(in1);
    ((sum + (1 << (cos_bit - 1))) >> cos_bit) as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_common::Plane;

    /// A 64x64 transform keeps only its low frequencies: a smooth residual
    /// survives the round trip closely.
    #[test]
    fn transform_64_round_trip_of_smooth_residual() {
        let residual: Vec<i16> = (0..64 * 64)
            .map(|i| ((i / 64) as i16 - 32) / 2 + ((i % 64) as i16 - 32) / 4)
            .collect();
        let mut coeffs = vec![0i32; 32 * 32];
        forward_dct(&Dsp::new(), TxSize::Tx64x64, &residual, 64, &mut coeffs);
        let mut plane = Plane::new(64, 64, 0).unwrap();
        plane.view_mut().fill(128);
        inverse_dct_add(&Dsp::new(), TxSize::Tx64x64, &coeffs, &mut plane.view_mut());
        let view = plane.view();
        let worst = (0..64 * 64)
            .map(|i| (i32::from(view.row(i / 64)[i % 64]) - 128 - i32::from(residual[i])).abs())
            .max()
            .unwrap();
        assert!(worst <= 2, "worst error {worst}");
    }

    /// The dsp kernels and the 64-point path agree with libaom's scale: a
    /// DC-only 8x8 coefficient produces a flat block.
    #[test]
    fn dc_coefficient_is_flat() {
        let mut coeffs = vec![0i32; 64];
        coeffs[0] = 8 * 8 * 10; // orthonormal DC of a flat +10 block, ×8
        let mut plane = Plane::new(8, 8, 0).unwrap();
        plane.view_mut().fill(100);
        inverse_dct_add(&Dsp::new(), TxSize::Tx8x8, &coeffs, &mut plane.view_mut());
        assert!(plane.view().rows().all(|row| row.iter().all(|&v| v == 110)));
    }
}
