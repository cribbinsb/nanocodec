//! VP9 4x4 DCT and scalar quantization for the initial DC-intra subset.
//!
//! Integer transforms follow libvpx v1.16.0 `vpx_dsp/fwd_txfm.c` and
//! `vpx_dsp/inv_txfm.c` (BSD-3-Clause; see `THIRD_PARTY.md`).
//! Quantization is a simple nearest-integer baseline, not a tuned RD decision.

use crate::tables::{AC_QUANT, DC_QUANT};
use nc_common::decode::{DecodeError, Result};

const COS8: i32 = 15137;
const COS16: i32 = 11585;
const COS24: i32 = 6270;
const FRACTION_BITS: u32 = 14;

fn round(value: i32) -> i32 {
    (value + (1 << (FRACTION_BITS - 1))) >> FRACTION_BITS
}
fn wrap(value: i32) -> i32 {
    i32::from(value as i16)
}

pub(crate) fn forward_1d([a, b, c, d]: [i32; 4]) -> [i32; 4] {
    let (sum0, sum1, diff0, diff1) = (a + d, b + c, b - c, a - d);
    [
        round((sum0 + sum1) * COS16),
        round(diff0 * COS24 + diff1 * COS8),
        round((sum0 - sum1) * COS16),
        round(-diff0 * COS8 + diff1 * COS24),
    ]
}

pub(crate) fn inverse_1d([a, b, c, d]: [i32; 4]) -> [i32; 4] {
    let even0 = wrap(round((a + c) * COS16));
    let even1 = wrap(round((a - c) * COS16));
    let odd0 = wrap(round(b * COS24 - d * COS8));
    let odd1 = wrap(round(b * COS8 + d * COS24));
    [
        wrap(even0 + odd1),
        wrap(even1 + odd0),
        wrap(even1 - odd0),
        wrap(even0 - odd1),
    ]
}

fn forward(input: &[i32; 16]) -> [i32; 16] {
    let mut columns = [0; 16];
    for x in 0..4 {
        let mut column = std::array::from_fn(|y| input[y * 4 + x] * 16);
        if x == 0 && column[0] != 0 {
            column[0] += 1;
        }
        let transformed = forward_1d(column);
        for y in 0..4 {
            columns[y * 4 + x] = transformed[y];
        }
    }
    let mut output = [0; 16];
    for y in 0..4 {
        let transformed = forward_1d(std::array::from_fn(|x| columns[y * 4 + x]));
        for x in 0..4 {
            output[y * 4 + x] = (transformed[x] + 1) >> 2;
        }
    }
    output
}

pub(crate) fn quantize(input: &[i32; 16], qindex: u8) -> [i32; 16] {
    let transformed = forward(input);
    std::array::from_fn(|i| {
        let step = if i == 0 {
            DC_QUANT[usize::from(qindex)]
        } else {
            AC_QUANT[usize::from(qindex)]
        };
        let value = transformed[i];
        value.signum() * ((value.abs() + step / 2) / step)
    })
}

pub(crate) fn reconstruct(coefficients: &[i32; 16], qindex: u8) -> Result<[i32; 16]> {
    let mut dequant = [0; 16];
    for (i, &coefficient) in coefficients.iter().enumerate() {
        let step = if i == 0 {
            DC_QUANT[usize::from(qindex)]
        } else {
            AC_QUANT[usize::from(qindex)]
        };
        let value = coefficient * step;
        if i16::try_from(value).is_err() {
            return Err(DecodeError::Unsupported(
                "VP9 dequantized coefficient exceeds initial subset",
            ));
        }
        dequant[i] = value;
    }
    let mut rows = [0; 16];
    for y in 0..4 {
        let row = inverse_1d(std::array::from_fn(|x| dequant[y * 4 + x]));
        rows[y * 4..y * 4 + 4].copy_from_slice(&row);
    }
    let mut output = [0; 16];
    for x in 0..4 {
        let column = inverse_1d(std::array::from_fn(|y| rows[y * 4 + x]));
        for y in 0..4 {
            output[y * 4 + x] = (column[y] + 8) >> 4;
        }
    }
    Ok(output)
}
