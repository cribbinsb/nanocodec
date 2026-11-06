//! H.264 integer transforms, quantisation and the normative scaling process.
//!
//! Blocks are `[i32; 16]` in raster order (`row * 4 + column`); 2x2 chroma
//! DC blocks are `[i32; 4]`.
//!
//! The inverse side (scaling, inverse transforms) is the normative decoding
//! process of H.264 §8.5 and must be bit-exact. The forward side (core
//! transform, quantisation with rounding offsets) is an encoder choice; it
//! follows the reference encoder's conventions.

use crate::tables::{level_scale_4x4, quant_mf_4x4};

/// Quantisation rounding offset as a fraction of the step, by prediction
/// type: 1/3 for intra and 1/6 for inter blocks, the reference encoder's
/// deadzones (inter residuals are noisier, so small values are dropped more
/// readily).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rounding {
    /// Intra-predicted blocks: offset 1/3.
    Intra,
    /// Inter-predicted blocks: offset 1/6.
    Inter,
}

impl Rounding {
    const fn divisor(self) -> i32 {
        match self {
            Self::Intra => 3,
            Self::Inter => 6,
        }
    }
}

/// Forward 4x4 core transform `Cf · X · Cfᵀ` (no scaling).
pub fn forward_4x4(block: &[i32; 16]) -> [i32; 16] {
    let mut tmp = [0i32; 16];
    for r in 0..4 {
        let [a, b, c, d] = [
            block[r * 4],
            block[r * 4 + 1],
            block[r * 4 + 2],
            block[r * 4 + 3],
        ];
        let (s03, d03, s12, d12) = (a + d, a - d, b + c, b - c);
        tmp[r * 4] = s03 + s12;
        tmp[r * 4 + 1] = 2 * d03 + d12;
        tmp[r * 4 + 2] = s03 - s12;
        tmp[r * 4 + 3] = d03 - 2 * d12;
    }
    let mut out = [0i32; 16];
    for c in 0..4 {
        let [a, b, cc, d] = [tmp[c], tmp[4 + c], tmp[8 + c], tmp[12 + c]];
        let (s03, d03, s12, d12) = (a + d, a - d, b + cc, b - cc);
        out[c] = s03 + s12;
        out[4 + c] = 2 * d03 + d12;
        out[8 + c] = s03 - s12;
        out[12 + c] = d03 - 2 * d12;
    }
    out
}

/// Inverse 4x4 transform of scaled coefficients `d` into residuals
/// (H.264 §8.5.12.2, eq. 8-338..8-354, including the final `(x + 32) >> 6`).
pub fn inverse_4x4(d: &[i32; 16]) -> [i32; 16] {
    let mut f = [0i32; 16];
    for i in 0..4 {
        let row = &d[i * 4..i * 4 + 4];
        let e0 = row[0] + row[2];
        let e1 = row[0] - row[2];
        let e2 = (row[1] >> 1) - row[3];
        let e3 = row[1] + (row[3] >> 1);
        f[i * 4] = e0 + e3;
        f[i * 4 + 1] = e1 + e2;
        f[i * 4 + 2] = e1 - e2;
        f[i * 4 + 3] = e0 - e3;
    }
    let mut r = [0i32; 16];
    for j in 0..4 {
        let g0 = f[j] + f[8 + j];
        let g1 = f[j] - f[8 + j];
        let g2 = (f[4 + j] >> 1) - f[12 + j];
        let g3 = f[4 + j] + (f[12 + j] >> 1);
        r[j] = (g0 + g3 + 32) >> 6;
        r[4 + j] = (g1 + g2 + 32) >> 6;
        r[8 + j] = (g1 - g2 + 32) >> 6;
        r[12 + j] = (g0 - g3 + 32) >> 6;
    }
    r
}

/// 4x4 Hadamard transform `H · C · H` with the matrix of H.264 eq. 8-320
/// (symmetric, so it serves both directions).
pub fn hadamard_4x4(c: &[i32; 16]) -> [i32; 16] {
    let mut tmp = [0i32; 16];
    for r in 0..4 {
        let [a, b, cc, d] = [c[r * 4], c[r * 4 + 1], c[r * 4 + 2], c[r * 4 + 3]];
        tmp[r * 4] = a + b + cc + d;
        tmp[r * 4 + 1] = a + b - cc - d;
        tmp[r * 4 + 2] = a - b - cc + d;
        tmp[r * 4 + 3] = a - b + cc - d;
    }
    let mut out = [0i32; 16];
    for col in 0..4 {
        let [a, b, cc, d] = [tmp[col], tmp[4 + col], tmp[8 + col], tmp[12 + col]];
        out[col] = a + b + cc + d;
        out[4 + col] = a + b - cc - d;
        out[8 + col] = a - b - cc + d;
        out[12 + col] = a - b + cc - d;
    }
    out
}

/// 2x2 Hadamard transform of a chroma DC block (H.264 eq. 8-328).
pub fn hadamard_2x2(c: &[i32; 4]) -> [i32; 4] {
    [
        c[0] + c[1] + c[2] + c[3],
        c[0] - c[1] + c[2] - c[3],
        c[0] + c[1] - c[2] - c[3],
        c[0] - c[1] - c[2] + c[3],
    ]
}

/// Quantiser state for one QP (luma or chroma).
#[derive(Debug, Clone, Copy)]
pub struct Quantizer {
    /// `qP / 6`.
    per: i32,
    /// `qP % 6`.
    rem: usize,
}

impl Quantizer {
    /// Quantiser for `qp` (0..=51).
    pub fn new(qp: u8) -> Self {
        Self {
            per: i32::from(qp / 6),
            rem: usize::from(qp % 6),
        }
    }

    /// `qbits` of forward quantisation: `15 + qP / 6`.
    fn qbits(self) -> i32 {
        15 + self.per
    }

    /// Quantise one transform coefficient at raster position `pos`.
    pub fn quantize(self, coeff: i32, pos: usize, rounding: Rounding) -> i32 {
        let qbits = self.qbits();
        let offset = (1 << qbits) / rounding.divisor();
        signed(
            (coeff.abs() * quant_mf_4x4(self.rem, pos) + offset) >> qbits,
            coeff,
        )
    }

    /// Quantise one coefficient of a Hadamard-transformed DC block (luma
    /// after halving, chroma as is): one more bit of precision than AC.
    pub fn quantize_dc(self, coeff: i32, rounding: Rounding) -> i32 {
        let qbits = self.qbits() + 1;
        let offset = (1 << qbits) / rounding.divisor();
        signed(
            (coeff.abs() * quant_mf_4x4(self.rem, 0) + offset) >> qbits,
            coeff,
        )
    }

    /// Scaling of a 4x4 block's coefficient levels (H.264 §8.5.12.1); `dc`
    /// replaces position 0 for Intra16x16 and chroma blocks, whose DC comes
    /// from a separately scaled DC transform.
    pub fn dequantize_4x4(self, levels: &[i32; 16], dc: Option<i32>) -> [i32; 16] {
        let mut d = [0i32; 16];
        for (pos, (out, &c)) in d.iter_mut().zip(levels).enumerate() {
            let scaled = c * level_scale_4x4(self.rem, pos);
            *out = if self.per >= 4 {
                scaled << (self.per - 4)
            } else {
                (scaled + (1 << (3 - self.per))) >> (4 - self.per)
            };
        }
        if let Some(dc) = dc {
            d[0] = dc;
        }
        d
    }

    /// Luma Intra16x16 DC: inverse Hadamard then scaling (H.264 §8.5.10).
    pub fn dequantize_luma_dc(self, levels: &[i32; 16]) -> [i32; 16] {
        let f = hadamard_4x4(levels);
        let scale = level_scale_4x4(self.rem, 0);
        f.map(|v| {
            if self.per >= 6 {
                (v * scale) << (self.per - 6)
            } else {
                (v * scale + (1 << (5 - self.per))) >> (6 - self.per)
            }
        })
    }

    /// Chroma DC (4:2:0): inverse 2x2 transform then scaling (H.264
    /// §8.5.11.1–8.5.11.2, eq. 8-330).
    pub fn dequantize_chroma_dc(self, levels: &[i32; 4]) -> [i32; 4] {
        let f = hadamard_2x2(levels);
        let scale = level_scale_4x4(self.rem, 0);
        f.map(|v| ((v * scale) << self.per) >> 5)
    }
}

/// `magnitude` with the sign of `like`.
fn signed(magnitude: i32, like: i32) -> i32 {
    if like < 0 { -magnitude } else { magnitude }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hadamard_is_its_own_inverse_up_to_scale() {
        let c: [i32; 16] = core::array::from_fn(|i| (i as i32 * 7) % 11 - 5);
        let back = hadamard_4x4(&hadamard_4x4(&c));
        assert!(back.iter().zip(&c).all(|(b, x)| *b == 16 * x));
        let c2 = [3, -1, 4, 1];
        let back2 = hadamard_2x2(&hadamard_2x2(&c2));
        assert!(back2.iter().zip(&c2).all(|(b, x)| *b == 4 * x));
    }

    #[test]
    fn transform_round_trip_is_close() {
        // Forward, quantise at a low QP, dequantise, inverse: residual comes
        // back within a couple of levels.
        let residual: [i32; 16] = core::array::from_fn(|i| ((i as i32 * 37) % 61) - 30);
        let q = Quantizer::new(4);
        let coeffs = forward_4x4(&residual);
        let levels: [i32; 16] =
            core::array::from_fn(|pos| q.quantize(coeffs[pos], pos, Rounding::Intra));
        let back = inverse_4x4(&q.dequantize_4x4(&levels, None));
        for (a, b) in back.iter().zip(&residual) {
            assert!((a - b).abs() <= 2, "{a} vs {b}");
        }
    }
}
