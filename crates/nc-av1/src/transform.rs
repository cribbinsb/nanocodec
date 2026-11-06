//! AV1 `DCT_DCT` transforms for 4x4, 8x8 and 16x16.
//!
//! The *inverse* transform must match AV1 §7.13.3 bit-exactly, because the
//! decoder runs it too. It is ported from libaom's reference C
//! (`av1/common/av1_inv_txfm1d.c`, `av1_inv_txfm2d.c`; BSD-2-Clause,
//! Alliance for Open Media), including its intermediate clamping.
//!
//! The *forward* transform is encoder-only and need not be exact; it only
//! has to use the same scale as libaom's so the quantiser tables mean the
//! same thing. libaom's integer forward 2-D DCT for these sizes equals
//! 8 × the orthonormal DCT-II, so we compute that in floating point.
//!
//! Coefficient layout follows libaom throughout this crate: coefficient
//! (row `r`, column `c`) of an `n`×`n` block is stored at `c * n + r`.

use std::f64::consts::PI;

/// Square transform sizes supported during intra bring-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxSize {
    /// 4x4.
    Tx4x4,
    /// 8x8.
    Tx8x8,
    /// 16x16.
    Tx16x16,
}

impl TxSize {
    /// The transform for an `n`×`n` block, `n = 1 << log2`.
    #[must_use]
    pub fn from_log2(log2: u8) -> Option<Self> {
        match log2 {
            2 => Some(Self::Tx4x4),
            3 => Some(Self::Tx8x8),
            4 => Some(Self::Tx16x16),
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

    /// Row-pass rounding shift of the inverse transform
    /// (libaom `inv_shift_*[0]`, negated).
    fn inverse_row_shift(self) -> u32 {
        match self {
            Self::Tx4x4 => 0,
            Self::Tx8x8 => 1,
            Self::Tx16x16 => 2,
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
/// libaom forward-transform scale relative to the orthonormal 2-D DCT.
const FORWARD_SCALE: f64 = 8.0;

/// Forward 2-D DCT of an `n`×`n` residual given in row-major order;
/// `out` receives coefficients in column-major (libaom) layout.
pub fn forward_dct(tx: TxSize, residual: &[i16], out: &mut [i32]) {
    let n = tx.size();
    assert!(residual.len() >= n * n && out.len() >= n * n);
    let basis = dct_basis(n);
    // Separable: rows first into `tmp[r][k]`, then columns.
    let mut tmp = vec![0f64; n * n];
    for r in 0..n {
        for k in 0..n {
            tmp[r * n + k] = (0..n)
                .map(|c| f64::from(residual[r * n + c]) * basis[k * n + c])
                .sum();
        }
    }
    for kc in 0..n {
        for kr in 0..n {
            let v: f64 = (0..n).map(|r| tmp[r * n + kc] * basis[kr * n + r]).sum();
            out[kc * n + kr] = (v * FORWARD_SCALE).round() as i32;
        }
    }
}

/// Orthonormal DCT-II basis: `basis[k * n + i] = c(k) cos((2i + 1) k π / 2n)`.
fn dct_basis(n: usize) -> Vec<f64> {
    let nf = n as f64;
    let mut basis = vec![0f64; n * n];
    for k in 0..n {
        let scale = if k == 0 {
            (1.0 / nf).sqrt()
        } else {
            (2.0 / nf).sqrt()
        };
        for i in 0..n {
            basis[k * n + i] = scale * (((2 * i + 1) * k) as f64 * PI / (2.0 * nf)).cos();
        }
    }
    basis
}

/// Inverse 2-D DCT of `coeffs` (column-major, dequantised), added to the
/// prediction already in `dst` (row-major with `stride`), with 8-bit clipping.
/// Bit-exact with AV1 §7.13.3 (libaom `inv_txfm2d_add_c`).
pub fn inverse_dct_add(tx: TxSize, coeffs: &[i32], dst: &mut [u8], stride: usize) {
    let n = tx.size();
    let mut rows = vec![0i32; n * n];
    let mut input = [0i32; 16];
    let mut output = [0i32; 16];
    for r in 0..n {
        for c in 0..n {
            input[c] = clamp_signed(coeffs[c * n + r], INVERSE_RANGE_BITS);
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

/// Clamp a butterfly sum to the stage range.
fn cl(value: i32) -> i32 {
    clamp_signed(value, INVERSE_RANGE_BITS)
}

/// `round(w0 * in0 + w1 * in1) >> cos_bit` (libaom `half_btf`).
fn half_btf(w0: i32, in0: i32, w1: i32, in1: i32) -> i32 {
    let sum = i64::from(w0) * i64::from(in0) + i64::from(w1) * i64::from(in1);
    ((sum + (1 << (INVERSE_COS_BIT - 1))) >> INVERSE_COS_BIT) as i32
}

fn idct4(input: &[i32], out: &mut [i32]) {
    let cp = &COSPI_12;
    let a = [input[0], input[2], input[1], input[3]];
    let s = [
        half_btf(cp[32], a[0], cp[32], a[1]),
        half_btf(cp[32], a[0], -cp[32], a[1]),
        half_btf(cp[48], a[2], -cp[16], a[3]),
        half_btf(cp[16], a[2], cp[48], a[3]),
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
        half_btf(cp[56], b[4], -cp[8], b[7]),
        half_btf(cp[24], b[5], -cp[40], b[6]),
        half_btf(cp[40], b[5], cp[24], b[6]),
        half_btf(cp[8], b[4], cp[56], b[7]),
    ];
    // stage 3
    let s3 = [
        half_btf(cp[32], s2[0], cp[32], s2[1]),
        half_btf(cp[32], s2[0], -cp[32], s2[1]),
        half_btf(cp[48], s2[2], -cp[16], s2[3]),
        half_btf(cp[16], s2[2], cp[48], s2[3]),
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
        half_btf(-cp[32], s3[5], cp[32], s3[6]),
        half_btf(cp[32], s3[5], cp[32], s3[6]),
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
    s2[8] = half_btf(cp[60], b[8], -cp[4], b[15]);
    s2[9] = half_btf(cp[28], b[9], -cp[36], b[14]);
    s2[10] = half_btf(cp[44], b[10], -cp[20], b[13]);
    s2[11] = half_btf(cp[12], b[11], -cp[52], b[12]);
    s2[12] = half_btf(cp[52], b[11], cp[12], b[12]);
    s2[13] = half_btf(cp[20], b[10], cp[44], b[13]);
    s2[14] = half_btf(cp[36], b[9], cp[28], b[14]);
    s2[15] = half_btf(cp[4], b[8], cp[60], b[15]);
    // stage 3
    let mut s3 = s2;
    s3[4] = half_btf(cp[56], s2[4], -cp[8], s2[7]);
    s3[5] = half_btf(cp[24], s2[5], -cp[40], s2[6]);
    s3[6] = half_btf(cp[40], s2[5], cp[24], s2[6]);
    s3[7] = half_btf(cp[8], s2[4], cp[56], s2[7]);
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
    s4[0] = half_btf(cp[32], s3[0], cp[32], s3[1]);
    s4[1] = half_btf(cp[32], s3[0], -cp[32], s3[1]);
    s4[2] = half_btf(cp[48], s3[2], -cp[16], s3[3]);
    s4[3] = half_btf(cp[16], s3[2], cp[48], s3[3]);
    s4[4] = cl(s3[4] + s3[5]);
    s4[5] = cl(s3[4] - s3[5]);
    s4[6] = cl(-s3[6] + s3[7]);
    s4[7] = cl(s3[6] + s3[7]);
    s4[9] = half_btf(-cp[16], s3[9], cp[48], s3[14]);
    s4[10] = half_btf(-cp[48], s3[10], -cp[16], s3[13]);
    s4[13] = half_btf(-cp[16], s3[10], cp[48], s3[13]);
    s4[14] = half_btf(cp[48], s3[9], cp[16], s3[14]);
    // stage 5
    let mut s5 = s4;
    s5[0] = cl(s4[0] + s4[3]);
    s5[1] = cl(s4[1] + s4[2]);
    s5[2] = cl(s4[1] - s4[2]);
    s5[3] = cl(s4[0] - s4[3]);
    s5[5] = half_btf(-cp[32], s4[5], cp[32], s4[6]);
    s5[6] = half_btf(cp[32], s4[5], cp[32], s4[6]);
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
    s6[10] = half_btf(-cp[32], s5[10], cp[32], s5[13]);
    s6[11] = half_btf(-cp[32], s5[11], cp[32], s5[12]);
    s6[12] = half_btf(cp[32], s5[11], cp[32], s5[12]);
    s6[13] = half_btf(cp[32], s5[10], cp[32], s5[13]);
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
        for tx in [TxSize::Tx4x4, TxSize::Tx8x8, TxSize::Tx16x16] {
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
