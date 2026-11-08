//! VP9 reversible 4x4 Walsh-Hadamard transform (lossless reconstruction).
//!
//! Reimplemented from libvpx v1.16.0 `vp9_fwht4x4_c` and
//! `vpx_iwht4x4_16_add_c` (BSD-3-Clause; see `THIRD_PARTY.md`).
//! The forward result is already quantized: the reference's factor of four
//! cancels its lossless dequantizer, and the inverse consumes these units.

pub(crate) use nc_dsp::reversible_wht4::{forward, inverse};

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
