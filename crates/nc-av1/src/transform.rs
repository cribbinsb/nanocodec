//! AV1 `DCT_DCT` transforms for 4x4 to 64x64.
//!
//! The *inverse* transform must match AV1 §7.13.3 bit-exactly, because the
//! decoder runs it too. It is ported from libaom's reference C
//! (`av1/common/av1_inv_txfm1d.c`, `av1_inv_txfm2d.c`; BSD-2-Clause,
//! Alliance for Open Media), including its intermediate clamping.
//!
//! The *forward* transform is encoder-only and need not be exact; it uses
//! libaom's integer butterflies (`fdct`, `dct_large`) so its scale is the
//! one the quantiser tables assume.
//!
//! The 32- and 64-point 1-D transforms are generated from libaom
//! (`dct_large`). A 64x64 transform only ever codes its top-left 32x32
//! coefficients (AV1 §5.11.39: the rest are zero), so callers see 64x64
//! transforms as 32x32 arrays of coefficients ([`TxSize::coded_size`]).
//!
//! Coefficient layout follows libaom throughout this crate: coefficient
//! (row `r`, column `c`) of an `n`×`n` block is stored at `c * n + r`.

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

    /// Row-pass rounding shift of the inverse transform
    /// (libaom `inv_shift_*[0]`, negated).
    fn inverse_row_shift(self) -> u32 {
        match self {
            Self::Tx4x4 => 0,
            Self::Tx8x8 => 1,
            Self::Tx16x16 | Self::Tx32x32 | Self::Tx64x64 => 2,
        }
    }
}

/// Column-pass rounding shift of the inverse transform, for every square size
/// up to 16x16 (libaom `inv_shift_*[1]`).
const INVERSE_COLUMN_SHIFT: u32 = 4;
/// Intermediate precision of the inverse transform at 8-bit depth: inputs to
/// both passes and every butterfly output are clamped to this many signed
/// bits (libaom `clamp_buf(bd + 8)`, `max(bd + 6, 16)` and stage ranges).
const INVERSE_RANGE_BITS: u32 = 16;
/// Fixed-point precision of the inverse transform's cosine table.
const INVERSE_COS_BIT: u32 = 12;
/// libaom's `cospi` table for 12 bits: `round(4096 * cos(i * π / 128))`.
const COSPI_12: [i32; 64] = [
    4096, 4095, 4091, 4085, 4076, 4065, 4052, 4036, 4017, 3996, 3973, 3948, 3920, 3889, 3857, 3822,
    3784, 3745, 3703, 3659, 3612, 3564, 3513, 3461, 3406, 3349, 3290, 3229, 3166, 3102, 3035, 2967,
    2896, 2824, 2751, 2675, 2598, 2520, 2440, 2359, 2276, 2191, 2106, 2019, 1931, 1842, 1751, 1660,
    1567, 1474, 1380, 1285, 1189, 1092, 995, 897, 799, 700, 601, 501, 401, 301, 201, 101,
];
/// Forward 2-D DCT of an `n`×`n` residual given in row-major order;
/// `out` receives coefficients in column-major (libaom) layout. Integer
/// butterflies ported from libaom (see `fdct`).
///
/// For 64x64 only the coded top-left 32x32 coefficients are returned (`out`
/// holds `coded_size()²` values, in the 32x32 layout).
pub fn forward_dct(tx: TxSize, residual: &[i16], out: &mut [i32]) {
    let n = tx.size();
    let coded = tx.coded_size();
    assert!(residual.len() >= n * n && out.len() >= coded * coded);
    if tx == TxSize::Tx64x64 {
        let mut full = vec![0i32; n * n];
        crate::fdct::forward_dct_2d(n, residual, &mut full);
        for c in 0..coded {
            out[c * coded..(c + 1) * coded].copy_from_slice(&full[c * n..c * n + coded]);
        }
    } else {
        crate::fdct::forward_dct_2d(n, residual, out);
    }
}

/// Inverse 2-D DCT of `coeffs` (column-major, dequantised), added to the
/// prediction already in `dst` (row-major with `stride`), with 8-bit clipping.
/// Bit-exact with AV1 §7.13.3 (libaom `inv_txfm2d_add_c`).
pub fn inverse_dct_add(tx: TxSize, coeffs: &[i32], dst: &mut [u8], stride: usize) {
    let n = tx.size();
    let coded = tx.coded_size();
    let coeff = |r: usize, c: usize| -> i32 {
        if r < coded && c < coded {
            coeffs[c * coded + r]
        } else {
            0
        }
    };
    let mut rows = vec![0i32; n * n];
    let mut input = [0i32; 64];
    let mut output = [0i32; 64];
    for r in 0..n {
        for (c, v) in input[..n].iter_mut().enumerate() {
            *v = clamp_signed(coeff(r, c), INVERSE_RANGE_BITS);
        }
        idct(n, &input[..n], &mut output[..n]);
        for c in 0..n {
            rows[r * n + c] = round_shift(output[c], tx.inverse_row_shift());
        }
    }
    for c in 0..n {
        for r in 0..n {
            input[r] = clamp_signed(rows[r * n + c], INVERSE_RANGE_BITS);
        }
        idct(n, &input[..n], &mut output[..n]);
        for r in 0..n {
            let residual = round_shift(output[r], INVERSE_COLUMN_SHIFT);
            let px = &mut dst[r * stride + c];
            *px = (i32::from(*px) + residual).clamp(0, 255) as u8;
        }
    }
}

fn idct(n: usize, input: &[i32], output: &mut [i32]) {
    match n {
        4 => idct4(input, output),
        8 => idct8(input, output),
        16 => idct16(input, output),
        32 => crate::dct_large::idct32(input, output, &COSPI_12, INVERSE_COS_BIT),
        64 => crate::dct_large::idct64(input, output, &COSPI_12, INVERSE_COS_BIT),
        _ => unreachable!("unsupported inverse DCT size {n}"),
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

fn cl(value: i32) -> i32 {
    clamp_stage(value)
}

/// `round(w0 * in0 + w1 * in1) >> cos_bit` (libaom `half_btf`).
pub(crate) fn half_btf(w0: i32, in0: i32, w1: i32, in1: i32, cos_bit: u32) -> i32 {
    let sum = i64::from(w0) * i64::from(in0) + i64::from(w1) * i64::from(in1);
    ((sum + (1 << (cos_bit - 1))) >> cos_bit) as i32
}

/// [`half_btf`] at the inverse transform's precision.
fn btf(w0: i32, in0: i32, w1: i32, in1: i32) -> i32 {
    half_btf(w0, in0, w1, in1, INVERSE_COS_BIT)
}

fn idct4(input: &[i32], out: &mut [i32]) {
    let cp = &COSPI_12;
    let a = [input[0], input[2], input[1], input[3]];
    let s = [
        btf(cp[32], a[0], cp[32], a[1]),
        btf(cp[32], a[0], -cp[32], a[1]),
        btf(cp[48], a[2], -cp[16], a[3]),
        btf(cp[16], a[2], cp[48], a[3]),
    ];
    out[0] = cl(s[0] + s[3]);
    out[1] = cl(s[1] + s[2]);
    out[2] = cl(s[1] - s[2]);
    out[3] = cl(s[0] - s[3]);
}

fn idct8(input: &[i32], out: &mut [i32]) {
    let cp = &COSPI_12;
    // stage 1: bit-reversal permutation
    let b = [
        input[0], input[4], input[2], input[6], input[1], input[5], input[3], input[7],
    ];
    // stage 2
    let s2 = [
        b[0],
        b[1],
        b[2],
        b[3],
        btf(cp[56], b[4], -cp[8], b[7]),
        btf(cp[24], b[5], -cp[40], b[6]),
        btf(cp[40], b[5], cp[24], b[6]),
        btf(cp[8], b[4], cp[56], b[7]),
    ];
    // stage 3
    let s3 = [
        btf(cp[32], s2[0], cp[32], s2[1]),
        btf(cp[32], s2[0], -cp[32], s2[1]),
        btf(cp[48], s2[2], -cp[16], s2[3]),
        btf(cp[16], s2[2], cp[48], s2[3]),
        cl(s2[4] + s2[5]),
        cl(s2[4] - s2[5]),
        cl(-s2[6] + s2[7]),
        cl(s2[6] + s2[7]),
    ];
    // stage 4
    let s4 = [
        cl(s3[0] + s3[3]),
        cl(s3[1] + s3[2]),
        cl(s3[1] - s3[2]),
        cl(s3[0] - s3[3]),
        s3[4],
        btf(-cp[32], s3[5], cp[32], s3[6]),
        btf(cp[32], s3[5], cp[32], s3[6]),
        s3[7],
    ];
    // stage 5
    for i in 0..4 {
        out[i] = cl(s4[i] + s4[7 - i]);
        out[7 - i] = cl(s4[i] - s4[7 - i]);
    }
}

/// Input order of the 16-point inverse DCT's first stage (bit reversal).
const IDCT16_PERM: [usize; 16] = [0, 8, 4, 12, 2, 10, 6, 14, 1, 9, 5, 13, 3, 11, 7, 15];

fn idct16(input: &[i32], out: &mut [i32]) {
    let cp = &COSPI_12;
    // stage 1: bit-reversal permutation
    let b: [i32; 16] = std::array::from_fn(|i| input[IDCT16_PERM[i]]);
    // stage 2
    let mut s2 = b;
    s2[8] = btf(cp[60], b[8], -cp[4], b[15]);
    s2[9] = btf(cp[28], b[9], -cp[36], b[14]);
    s2[10] = btf(cp[44], b[10], -cp[20], b[13]);
    s2[11] = btf(cp[12], b[11], -cp[52], b[12]);
    s2[12] = btf(cp[52], b[11], cp[12], b[12]);
    s2[13] = btf(cp[20], b[10], cp[44], b[13]);
    s2[14] = btf(cp[36], b[9], cp[28], b[14]);
    s2[15] = btf(cp[4], b[8], cp[60], b[15]);
    // stage 3
    let mut s3 = s2;
    s3[4] = btf(cp[56], s2[4], -cp[8], s2[7]);
    s3[5] = btf(cp[24], s2[5], -cp[40], s2[6]);
    s3[6] = btf(cp[40], s2[5], cp[24], s2[6]);
    s3[7] = btf(cp[8], s2[4], cp[56], s2[7]);
    s3[8] = cl(s2[8] + s2[9]);
    s3[9] = cl(s2[8] - s2[9]);
    s3[10] = cl(-s2[10] + s2[11]);
    s3[11] = cl(s2[10] + s2[11]);
    s3[12] = cl(s2[12] + s2[13]);
    s3[13] = cl(s2[12] - s2[13]);
    s3[14] = cl(-s2[14] + s2[15]);
    s3[15] = cl(s2[14] + s2[15]);
    // stage 4
    let mut s4 = s3;
    s4[0] = btf(cp[32], s3[0], cp[32], s3[1]);
    s4[1] = btf(cp[32], s3[0], -cp[32], s3[1]);
    s4[2] = btf(cp[48], s3[2], -cp[16], s3[3]);
    s4[3] = btf(cp[16], s3[2], cp[48], s3[3]);
    s4[4] = cl(s3[4] + s3[5]);
    s4[5] = cl(s3[4] - s3[5]);
    s4[6] = cl(-s3[6] + s3[7]);
    s4[7] = cl(s3[6] + s3[7]);
    s4[9] = btf(-cp[16], s3[9], cp[48], s3[14]);
    s4[10] = btf(-cp[48], s3[10], -cp[16], s3[13]);
    s4[13] = btf(-cp[16], s3[10], cp[48], s3[13]);
    s4[14] = btf(cp[48], s3[9], cp[16], s3[14]);
    // stage 5
    let mut s5 = s4;
    s5[0] = cl(s4[0] + s4[3]);
    s5[1] = cl(s4[1] + s4[2]);
    s5[2] = cl(s4[1] - s4[2]);
    s5[3] = cl(s4[0] - s4[3]);
    s5[5] = btf(-cp[32], s4[5], cp[32], s4[6]);
    s5[6] = btf(cp[32], s4[5], cp[32], s4[6]);
    s5[8] = cl(s4[8] + s4[11]);
    s5[9] = cl(s4[9] + s4[10]);
    s5[10] = cl(s4[9] - s4[10]);
    s5[11] = cl(s4[8] - s4[11]);
    s5[12] = cl(-s4[12] + s4[15]);
    s5[13] = cl(-s4[13] + s4[14]);
    s5[14] = cl(s4[13] + s4[14]);
    s5[15] = cl(s4[12] + s4[15]);
    // stage 6
    let mut s6 = s5;
    for i in 0..4 {
        s6[i] = cl(s5[i] + s5[7 - i]);
        s6[7 - i] = cl(s5[i] - s5[7 - i]);
    }
    s6[10] = btf(-cp[32], s5[10], cp[32], s5[13]);
    s6[11] = btf(-cp[32], s5[11], cp[32], s5[12]);
    s6[12] = btf(cp[32], s5[11], cp[32], s5[12]);
    s6[13] = btf(cp[32], s5[10], cp[32], s5[13]);
    // stage 7
    for i in 0..8 {
        out[i] = cl(s6[i] + s6[15 - i]);
        out[15 - i] = cl(s6[i] - s6[15 - i]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Forward then inverse with no quantisation must reproduce the residual
    /// to within rounding, for every size.
    #[test]
    fn forward_inverse_round_trip() {
        for tx in [
            TxSize::Tx4x4,
            TxSize::Tx8x8,
            TxSize::Tx16x16,
            TxSize::Tx32x32,
        ] {
            let n = tx.size();
            let residual: Vec<i16> = (0..n * n)
                .map(|i| ((i * 37 + 11) % 61) as i16 - 30)
                .collect();
            let mut coeffs = vec![0i32; n * n];
            forward_dct(tx, &residual, &mut coeffs);
            let mut dst = vec![128u8; n * n];
            inverse_dct_add(tx, &coeffs, &mut dst, n);
            for (i, (&d, &r)) in dst.iter().zip(&residual).enumerate() {
                let got = i32::from(d) - 128;
                assert!(
                    (got - i32::from(r)).abs() <= 1,
                    "{tx:?} sample {i}: {got} vs {r}"
                );
            }
        }
    }

    /// A 64x64 transform keeps only its low frequencies: a smooth residual
    /// survives the round trip closely.
    #[test]
    fn transform_64_round_trip_of_smooth_residual() {
        let tx = TxSize::Tx64x64;
        let residual: Vec<i16> = (0..64 * 64)
            .map(|i| ((i / 64) as i16 - 32) / 2 + ((i % 64) as i16 - 32) / 4)
            .collect();
        let mut coeffs = vec![0i32; 32 * 32];
        forward_dct(tx, &residual, &mut coeffs);
        let mut dst = vec![128u8; 64 * 64];
        inverse_dct_add(tx, &coeffs, &mut dst, 64);
        let worst = dst
            .iter()
            .zip(&residual)
            .map(|(&d, &r)| (i32::from(d) - 128 - i32::from(r)).abs())
            .max()
            .unwrap();
        assert!(worst <= 2, "worst error {worst}");
    }

    /// A DC-only coefficient produces a flat block (AV1 DC gain check).
    #[test]
    fn dc_coefficient_is_flat() {
        let tx = TxSize::Tx8x8;
        let mut coeffs = vec![0i32; 64];
        coeffs[0] = 8 * 8 * 10; // orthonormal DC of a flat +10 block, ×8
        let mut dst = vec![100u8; 64];
        inverse_dct_add(tx, &coeffs, &mut dst, 8);
        assert!(dst.iter().all(|&v| v == 110), "{dst:?}");
    }
}
