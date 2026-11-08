//! VP9 scalar 8/16/32-point DCT adapters over the existing AV1 butterfly graphs.
//!
//! Only cosine precision, pass scaling and inverse wrapping differ here.
//! Checked against libvpx v1.16.0 forward/inverse C (BSD-3-Clause) by nc-vp9's
//! independent golden vectors. AV1 retains its clamp policy and SIMD dispatch.
use crate::txfm::{dct, inverse_lanes::InverseLanes};

/// VP9 `cospi_k_64` (`vpx_dsp/txfm_common.h`), the 14-bit cosines of
/// k*pi/64. The shared graphs index cos(j*pi/128), hence doubled indices;
/// the 8/16/32-point graphs read only even indices.
const VP9_COSPI_64: [i32; 32] = [
    16384, 16364, 16305, 16207, 16069, 15893, 15679, 15426, 15137, 14811, 14449, 14053, 13623,
    13160, 12665, 12140, 11585, 11003, 10394, 9760, 9102, 8423, 7723, 7005, 6270, 5520, 4756, 3981,
    3196, 2404, 1606, 804,
];
const COSINE: [i32; 64] = {
    let mut values = [0; 64];
    let mut k = 0;
    while k < 32 {
        values[2 * k] = VP9_COSPI_64[k];
        k += 1;
    }
    values
};
/// Cosine precision of every VP9 rotation.
const COS_BIT: u32 = 14;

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

/// Forward graph of one size: columns then rows, `pre` multiplies the input
/// for precision and `post` maps the output to VP9's coefficient scale.
macro_rules! forward_dct {
    ($name:ident, $graph:path, $n:literal, $pre:literal, $post:expr) => {
        fn $name(input: &[i16], output: &mut [i32]) {
            const N: usize = $n;
            let mut columns = [0; N * N];
            for x in 0..N {
                let line: [i32; N] = std::array::from_fn(|y| i32::from(input[y * N + x]) * $pre);
                let mut transformed = [0; N];
                $graph(&line, &mut transformed, &COSINE, COS_BIT);
                for y in 0..N {
                    columns[y * N + x] = transformed[y];
                }
            }
            for y in 0..N {
                let line: [i32; N] = std::array::from_fn(|x| columns[y * N + x]);
                let mut transformed = [0; N];
                $graph(&line, &mut transformed, &COSINE, COS_BIT);
                for x in 0..N {
                    output[y * N + x] = $post(transformed[x]);
                }
            }
        }
    };
}

/// Inverse graph of one size: rows then columns with VP9's 16-bit stage
/// wrap, then the normative final rounding shift.
macro_rules! inverse_dct {
    ($name:ident, $graph:path, $n:literal, $shift:literal) => {
        fn $name(input: &[i32], output: &mut [i32]) {
            const N: usize = $n;
            let mut rows = [Wrapped(0); N * N];
            for y in 0..N {
                let line: [Wrapped; N] =
                    std::array::from_fn(|x| Wrapped(i32::from(input[y * N + x] as i16)));
                let mut transformed = [Wrapped(0); N];
                $graph(&line, &mut transformed, &COSINE, COS_BIT);
                rows[y * N..(y + 1) * N].copy_from_slice(&transformed);
            }
            for x in 0..N {
                let line: [Wrapped; N] = std::array::from_fn(|y| rows[y * N + x]);
                let mut transformed = [Wrapped(0); N];
                $graph(&line, &mut transformed, &COSINE, COS_BIT);
                for y in 0..N {
                    output[y * N + x] = (transformed[y].0 + (1 << ($shift - 1))) >> $shift;
                }
            }
        }
    };
}

/// Divide by `d`, rounding half away from zero (encoder-side scaling only).
const fn divide_round(value: i32, d: i32) -> i32 {
    if value < 0 {
        -((-value + d / 2) / d)
    } else {
        (value + d / 2) / d
    }
}

// The graphs gain sqrt(N/2) per pass. VP9 coefficients are 8x the orthonormal
// DCT up to 16x16 and 4x for 32x32 (whose dequantizer halves).
// VP9 truncates the final 8x8 divide toward zero, not arithmetic shift.
forward_dct!(forward8, dct::fdct8, 8, 4, |v: i32| v / 2);
forward_dct!(forward16, dct::fdct16, 16, 4, |v: i32| divide_round(v, 4));
forward_dct!(forward32, dct::fdct32, 32, 4, |v: i32| divide_round(v, 16));
inverse_dct!(inverse8, dct::idct8, 8, 5);
inverse_dct!(inverse16, dct::idct16, 16, 6);
inverse_dct!(inverse32, dct::idct32, 32, 6);

/// VP9 forward DCT of an `N`x`N` raster residual, `N = 1 << log2` in 8..=32,
/// returning raster coefficients at VP9's scale. Encoder-side only: any
/// accurate DCT at this scale is a valid encoder choice.
///
/// # Panics
///
/// If `log2` is outside 3..=5 or a slice is shorter than `N * N`.
pub fn vp9_forward_dct(log2: u8, input: &[i16], output: &mut [i32]) {
    match log2 {
        3 => forward8(input, output),
        4 => forward16(input, output),
        5 => forward32(input, output),
        _ => panic!("VP9 DCT size 1 << {log2} outside 8..=32"),
    }
}

/// VP9 inverse DCT of `N`x`N` dequantized raster coefficients (`N = 1 << log2`
/// in 8..=32), returning residuals before addition and clipping, with VP9's
/// normative arithmetic (`vpx_idctNxN_*_add_c`).
///
/// # Panics
///
/// If `log2` is outside 3..=5 or a slice is shorter than `N * N`.
pub fn vp9_inverse_dct(log2: u8, input: &[i32], output: &mut [i32]) {
    match log2 {
        3 => inverse8(input, output),
        4 => inverse16(input, output),
        5 => inverse32(input, output),
        _ => panic!("VP9 DCT size 1 << {log2} outside 8..=32"),
    }
}

/// VP9 8×8 forward DCT (see [`vp9_forward_dct`]).
#[must_use]
pub fn vp9_forward_dct8(input: &[i16; 64]) -> [i32; 64] {
    let mut output = [0; 64];
    forward8(input, &mut output);
    output
}

/// VP9 8×8 inverse DCT of 16-bit coefficients (see [`vp9_inverse_dct`]).
#[must_use]
pub fn vp9_inverse_dct8(input: &[i16; 64]) -> [i32; 64] {
    let mut output = [0; 64];
    inverse8(&input.map(i32::from), &mut output);
    output
}
