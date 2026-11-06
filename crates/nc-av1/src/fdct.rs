//! Forward 2-D DCT, integer butterflies (encoder side; not normative).
//!
//! Ported from libaom `av1_fdct4` / `av1_fdct8` / `av1_fdct16` and
//! `fwd_txfm2d_c` (`av1/encoder/av1_fwd_txfm1d.c`, `av1_fwd_txfm2d.c`;
//! BSD-2-Clause, Alliance for Open Media), so coefficients have exactly the
//! scale the quantiser tables assume. Replaces a floating-point matrix DCT
//! that cost an order of magnitude more. The 32- and 64-point butterflies are
//! generated (`dct_large`).

use crate::transform::half_btf;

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

/// Per-size configuration (libaom `fwd_shift_NxN`, `av1_fwd_cos_bit_col/row`).
struct Config {
    /// Left shift applied to the input.
    input_shift: u32,
    /// Rounding right shift after the column transform.
    mid_shift: u32,
    cos_bit_col: u32,
    cos_bit_row: u32,
    /// Rounding right shift after the row transform.
    final_shift: u32,
}

const CONFIG_4: Config = Config {
    input_shift: 2,
    mid_shift: 0,
    cos_bit_col: 13,
    cos_bit_row: 13,
    final_shift: 0,
};
const CONFIG_8: Config = Config {
    input_shift: 2,
    mid_shift: 1,
    cos_bit_col: 13,
    cos_bit_row: 13,
    final_shift: 0,
};
const CONFIG_16: Config = Config {
    input_shift: 2,
    mid_shift: 2,
    cos_bit_col: 13,
    cos_bit_row: 12,
    final_shift: 0,
};
const CONFIG_32: Config = Config {
    input_shift: 2,
    mid_shift: 4,
    cos_bit_col: 12,
    cos_bit_row: 12,
    final_shift: 0,
};
const CONFIG_64: Config = Config {
    input_shift: 0,
    mid_shift: 2,
    cos_bit_col: 13,
    cos_bit_row: 10,
    final_shift: 2,
};

/// Forward DCT of an `n`×`n` residual (row-major, `n` = 4 to 64) into
/// `out` in libaom's coefficient layout: index `col * n + row` for vertical
/// frequency `row` and horizontal frequency `col`.
pub fn forward_dct_2d(n: usize, residual: &[i16], out: &mut [i32]) {
    let cfg = match n {
        4 => &CONFIG_4,
        8 => &CONFIG_8,
        16 => &CONFIG_16,
        32 => &CONFIG_32,
        64 => &CONFIG_64,
        _ => panic!("unsupported forward DCT size {n}"),
    };
    let mut buf = vec![0i32; n * n];
    let mut col_in = [0i32; 64];
    let mut col_out = [0i32; 64];
    // Columns.
    for c in 0..n {
        for r in 0..n {
            col_in[r] = i32::from(residual[r * n + c]) << cfg.input_shift;
        }
        fdct(n, &col_in[..n], &mut col_out[..n], cfg.cos_bit_col);
        for r in 0..n {
            buf[r * n + c] = round_shift(col_out[r], cfg.mid_shift);
        }
    }
    // Rows.
    let mut row_out = [0i32; 64];
    for r in 0..n {
        let row = &buf[r * n..r * n + n];
        fdct(n, row, &mut row_out[..n], cfg.cos_bit_row);
        for c in 0..n {
            out[c * n + r] = round_shift(row_out[c], cfg.final_shift);
        }
    }
}

fn fdct(n: usize, input: &[i32], output: &mut [i32], cos_bit: u32) {
    let cospi = match cos_bit {
        10 => &COSPI_10,
        12 => &COSPI_12,
        _ => &COSPI_13,
    };
    match n {
        4 => fdct4(input, output, cospi, cos_bit),
        8 => fdct8(input, output, cospi, cos_bit),
        16 => fdct16(input, output, cospi, cos_bit),
        32 => crate::dct_large::fdct32(input, output, cospi, cos_bit),
        _ => crate::dct_large::fdct64(input, output, cospi, cos_bit),
    }
}

/// Rounding right shift (libaom `round_shift`); 0 leaves the value as is.
fn round_shift(value: i32, bits: u32) -> i32 {
    if bits == 0 {
        value
    } else {
        (value + (1 << (bits - 1))) >> bits
    }
}

fn fdct4(x: &[i32], out: &mut [i32], cospi: &[i32; 64], bit: u32) {
    let s = [x[0] + x[3], x[1] + x[2], x[1] - x[2], x[0] - x[3]];
    out[0] = half_btf(cospi[32], s[0], cospi[32], s[1], bit);
    out[2] = half_btf(-cospi[32], s[1], cospi[32], s[0], bit);
    out[1] = half_btf(cospi[48], s[2], cospi[16], s[3], bit);
    out[3] = half_btf(cospi[48], s[3], -cospi[16], s[2], bit);
}

fn fdct8(x: &[i32], out: &mut [i32], cospi: &[i32; 64], bit: u32) {
    let a = [
        x[0] + x[7],
        x[1] + x[6],
        x[2] + x[5],
        x[3] + x[4],
        x[3] - x[4],
        x[2] - x[5],
        x[1] - x[6],
        x[0] - x[7],
    ];
    let b = [
        a[0] + a[3],
        a[1] + a[2],
        a[1] - a[2],
        a[0] - a[3],
        a[4],
        half_btf(-cospi[32], a[5], cospi[32], a[6], bit),
        half_btf(cospi[32], a[6], cospi[32], a[5], bit),
        a[7],
    ];
    let c = [
        half_btf(cospi[32], b[0], cospi[32], b[1], bit),
        half_btf(-cospi[32], b[1], cospi[32], b[0], bit),
        half_btf(cospi[48], b[2], cospi[16], b[3], bit),
        half_btf(cospi[48], b[3], -cospi[16], b[2], bit),
        b[4] + b[5],
        b[4] - b[5],
        b[7] - b[6],
        b[7] + b[6],
    ];
    let d4 = half_btf(cospi[56], c[4], cospi[8], c[7], bit);
    let d5 = half_btf(cospi[24], c[5], cospi[40], c[6], bit);
    let d6 = half_btf(cospi[24], c[6], -cospi[40], c[5], bit);
    let d7 = half_btf(cospi[56], c[7], -cospi[8], c[4], bit);
    out.copy_from_slice(&[c[0], d4, c[2], d6, c[1], d5, c[3], d7]);
}

fn fdct16(input: &[i32], out: &mut [i32], cospi: &[i32; 64], bit: u32) {
    // Stage 1.
    let mut st1 = [0i32; 16];
    for i in 0..8 {
        st1[i] = input[i] + input[15 - i];
        st1[15 - i] = input[i] - input[15 - i];
    }
    // Stage 2.
    let mut st2 = [0i32; 16];
    for i in 0..4 {
        st2[i] = st1[i] + st1[7 - i];
        st2[7 - i] = st1[i] - st1[7 - i];
    }
    st2[8] = st1[8];
    st2[9] = st1[9];
    st2[10] = half_btf(-cospi[32], st1[10], cospi[32], st1[13], bit);
    st2[11] = half_btf(-cospi[32], st1[11], cospi[32], st1[12], bit);
    st2[12] = half_btf(cospi[32], st1[12], cospi[32], st1[11], bit);
    st2[13] = half_btf(cospi[32], st1[13], cospi[32], st1[10], bit);
    st2[14] = st1[14];
    st2[15] = st1[15];
    // Stage 3.
    let st3 = [
        st2[0] + st2[3],
        st2[1] + st2[2],
        st2[1] - st2[2],
        st2[0] - st2[3],
        st2[4],
        half_btf(-cospi[32], st2[5], cospi[32], st2[6], bit),
        half_btf(cospi[32], st2[6], cospi[32], st2[5], bit),
        st2[7],
        st2[8] + st2[11],
        st2[9] + st2[10],
        st2[9] - st2[10],
        st2[8] - st2[11],
        st2[15] - st2[12],
        st2[14] - st2[13],
        st2[14] + st2[13],
        st2[15] + st2[12],
    ];
    // Stage 4.
    let st4 = [
        half_btf(cospi[32], st3[0], cospi[32], st3[1], bit),
        half_btf(-cospi[32], st3[1], cospi[32], st3[0], bit),
        half_btf(cospi[48], st3[2], cospi[16], st3[3], bit),
        half_btf(cospi[48], st3[3], -cospi[16], st3[2], bit),
        st3[4] + st3[5],
        st3[4] - st3[5],
        st3[7] - st3[6],
        st3[7] + st3[6],
        st3[8],
        half_btf(-cospi[16], st3[9], cospi[48], st3[14], bit),
        half_btf(-cospi[48], st3[10], -cospi[16], st3[13], bit),
        st3[11],
        st3[12],
        half_btf(cospi[48], st3[13], -cospi[16], st3[10], bit),
        half_btf(cospi[16], st3[14], cospi[48], st3[9], bit),
        st3[15],
    ];
    // Stage 5.
    let st5 = [
        st4[0],
        st4[1],
        st4[2],
        st4[3],
        half_btf(cospi[56], st4[4], cospi[8], st4[7], bit),
        half_btf(cospi[24], st4[5], cospi[40], st4[6], bit),
        half_btf(cospi[24], st4[6], -cospi[40], st4[5], bit),
        half_btf(cospi[56], st4[7], -cospi[8], st4[4], bit),
        st4[8] + st4[9],
        st4[8] - st4[9],
        st4[11] - st4[10],
        st4[11] + st4[10],
        st4[12] + st4[13],
        st4[12] - st4[13],
        st4[15] - st4[14],
        st4[15] + st4[14],
    ];
    // Stage 6.
    let f8 = half_btf(cospi[60], st5[8], cospi[4], st5[15], bit);
    let f9 = half_btf(cospi[28], st5[9], cospi[36], st5[14], bit);
    let f10 = half_btf(cospi[44], st5[10], cospi[20], st5[13], bit);
    let f11 = half_btf(cospi[12], st5[11], cospi[52], st5[12], bit);
    let f12 = half_btf(cospi[12], st5[12], -cospi[52], st5[11], bit);
    let f13 = half_btf(cospi[44], st5[13], -cospi[20], st5[10], bit);
    let f14 = half_btf(cospi[28], st5[14], -cospi[36], st5[9], bit);
    let f15 = half_btf(cospi[60], st5[15], -cospi[4], st5[8], bit);
    // Stage 7: bit-reversed output order.
    out.copy_from_slice(&[
        st5[0], f8, st5[4], f12, st5[2], f10, st5[6], f14, st5[1], f9, st5[5], f13, st5[3], f11,
        st5[7], f15,
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The integer transform must agree with the orthonormal DCT scaled by 8
    /// (libaom's forward scale) to within its intermediate rounding (two
    /// rounding shifts and 12/13-bit cosines: a few units at 16x16).
    #[test]
    fn matches_scaled_orthonormal_dct() {
        for n in [4usize, 8, 16] {
            let residual: Vec<i16> = (0..n * n)
                .map(|i| ((i * 37 + 11) % 61) as i16 - 30)
                .collect();
            let mut out = vec![0i32; n * n];
            forward_dct_2d(n, &residual, &mut out);
            let nf = n as f64;
            let basis = |k: usize, i: usize| {
                let scale = if k == 0 {
                    (1.0 / nf).sqrt()
                } else {
                    (2.0 / nf).sqrt()
                };
                scale * (((2 * i + 1) * k) as f64 * std::f64::consts::PI / (2.0 * nf)).cos()
            };
            for kr in 0..n {
                for kc in 0..n {
                    let mut v = 0.0;
                    for r in 0..n {
                        for c in 0..n {
                            v += f64::from(residual[r * n + c]) * basis(kr, r) * basis(kc, c);
                        }
                    }
                    let got = f64::from(out[kc * n + kr]);
                    assert!(
                        (got - 8.0 * v).abs() <= 4.0,
                        "n={n} ({kr},{kc}): {got} vs {}",
                        8.0 * v
                    );
                }
            }
        }
    }
}
