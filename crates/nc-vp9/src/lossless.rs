//! VP9 reversible 4x4 Walsh-Hadamard transform (lossless reconstruction).
//!
//! Reimplemented from libvpx v1.16.0 `vp9_fwht4x4_c` and
//! `vpx_iwht4x4_16_add_c` (BSD-3-Clause; see `THIRD_PARTY.md`).
//! The forward result is already quantized: the reference's factor of four
//! cancels its lossless dequantizer, and the inverse consumes these units.

fn forward_1d([mut a, mut b, mut c, mut d]: [i32; 4]) -> [i32; 4] {
    a += b;
    d -= c;
    let half = (a - d) >> 1;
    b = half - b;
    c = half - c;
    a -= c;
    d += b;
    [a, c, d, b]
}

fn inverse_1d([mut a, mut c, mut d, mut b]: [i32; 4]) -> [i32; 4] {
    a += c;
    d -= b;
    let half = (a - d) >> 1;
    b = half - b;
    c = half - c;
    a -= b;
    d += c;
    [a, b, c, d]
}

pub(crate) fn forward(input: &[i32; 16]) -> [i32; 16] {
    let mut columns = [0; 16];
    for x in 0..4 {
        let column = forward_1d(std::array::from_fn(|y| input[y * 4 + x]));
        for y in 0..4 {
            columns[y * 4 + x] = column[y];
        }
    }
    let mut output = [0; 16];
    for y in 0..4 {
        let row = forward_1d(std::array::from_fn(|x| columns[y * 4 + x]));
        output[y * 4..y * 4 + 4].copy_from_slice(&row);
    }
    output
}

pub(crate) fn inverse(input: &[i32; 16]) -> [i32; 16] {
    let mut rows = [0; 16];
    for y in 0..4 {
        let row = inverse_1d(std::array::from_fn(|x| input[y * 4 + x]));
        rows[y * 4..y * 4 + 4].copy_from_slice(&row);
    }
    let mut output = [0; 16];
    for x in 0..4 {
        let column = inverse_1d(std::array::from_fn(|y| rows[y * 4 + x]));
        for y in 0..4 {
            output[y * 4 + x] = column[y];
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversible_for_extreme_and_noisy_residuals() {
        let mut state = 17u32;
        for _ in 0..1024 {
            let residual = std::array::from_fn(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state % 511) as i32 - 255
            });
            assert_eq!(inverse(&forward(&residual)), residual);
        }
        for value in [-255, 0, 255] {
            assert_eq!(inverse(&forward(&[value; 16])), [value; 16]);
        }
    }
}
