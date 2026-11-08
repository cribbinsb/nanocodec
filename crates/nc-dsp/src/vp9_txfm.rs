//! VP9 scalar 8×8 adapters over the existing AV1 DCT butterfly graphs.
//!
//! Only cosine precision, pass scaling and inverse wrapping differ here.
//! Checked against libvpx v1.16.0 forward/inverse C (BSD-3-Clause) by nc-vp9's
//! independent golden vectors. AV1 retains its clamp policy and SIMD dispatch.
use crate::txfm::{dct, inverse_lanes::InverseLanes};

// The eight-point graph reads only these seven weights. VP9 uses cos(k*pi/64)
// at 14 bits; the shared graph indexes cos(k*pi/128), hence doubled indices.
const COSINE: [i32; 64] = {
    let mut values = [0; 64];
    values[8] = 16069;
    values[16] = 15137;
    values[24] = 13623;
    values[32] = 11585;
    values[40] = 9102;
    values[48] = 6270;
    values[56] = 3196;
    values
};

#[derive(Clone, Copy)]
struct Wrapped(i32);
impl InverseLanes for Wrapped {
    fn splat(value: i32) -> Self {
        Self(value)
    }
    fn add(self, other: Self) -> Self {
        Self(self.0 + other.0)
    }
    fn sub(self, other: Self) -> Self {
        Self(self.0 - other.0)
    }
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self {
        let value =
            (i64::from(w0) * i64::from(a.0) + i64::from(w1) * i64::from(b.0) + (1 << (bit - 1)))
                >> bit;
        Self(i32::from(value as i16))
    }
    fn mul_round(w: i32, a: Self, bit: u32) -> Self {
        Self::half_btf(w, a, 0, Self(0), bit)
    }
    fn clamp16(self) -> Self {
        Self(i32::from(self.0 as i16))
    }
}

/// VP9 8×8 forward DCT of raster-order residuals, returning raster coefficients.
/// Intended inputs are differences of 8-bit samples; no AV1 pass scaling applies.
#[must_use]
pub fn vp9_forward_dct8(input: &[i16; 64]) -> [i32; 64] {
    let mut columns = [0; 64];
    for x in 0..8 {
        let line = std::array::from_fn(|y| i32::from(input[y * 8 + x]) * 4);
        let mut output = [0; 8];
        dct::fdct8(&line, &mut output, &COSINE, 14);
        for y in 0..8 {
            columns[y * 8 + x] = output[y];
        }
    }
    let mut result = [0; 64];
    for y in 0..8 {
        let line = std::array::from_fn(|x| columns[y * 8 + x]);
        let mut output = [0; 8];
        dct::fdct8(&line, &mut output, &COSINE, 14);
        // VP9 truncates the final divide toward zero, not arithmetic shift.
        for x in 0..8 {
            result[y * 8 + x] = output[x] / 2;
        }
    }
    result
}

/// VP9 8×8 inverse DCT of 16-bit dequantized raster coefficients.
/// Returns residuals before addition/clipping, with VP9's normative wrap policy.
#[must_use]
pub fn vp9_inverse_dct8(input: &[i16; 64]) -> [i32; 64] {
    let mut rows = [Wrapped(0); 64];
    for y in 0..8 {
        let line = std::array::from_fn(|x| Wrapped(i32::from(input[y * 8 + x])));
        let mut output = [Wrapped(0); 8];
        dct::idct8(&line, &mut output, &COSINE, 14);
        rows[y * 8..y * 8 + 8].copy_from_slice(&output);
    }
    let mut result = [0; 64];
    for x in 0..8 {
        let line = std::array::from_fn(|y| rows[y * 8 + x]);
        let mut output = [Wrapped(0); 8];
        dct::idct8(&line, &mut output, &COSINE, 14);
        for y in 0..8 {
            result[y * 8 + x] = (output[y].0 + 16) >> 5;
        }
    }
    result
}
