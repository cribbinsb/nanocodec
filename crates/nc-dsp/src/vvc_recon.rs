//! H.266 general intra reconstruction adapters to the shared residual kernels.
use crate::{BlockSize, Dsp};
use nc_common::PlaneViewMut;

/// H.266 joint `CbCr` inverse mixing (§8.7.2; mask 1: Cr coded, 2/3: Cb
/// coded). `coded` is an inverse-transform output, so within 16 bits for
/// any stream; the arithmetic is 32-bit like the spec's, so every input,
/// including `CoeffMin` = −32768 negated, mixes without overflow.
/// # Panics
/// If the mask is invalid or outputs are short.
pub fn vvc_joint_chroma(coded: &[i32], mask: u8, negative: bool, cb: &mut [i32], cr: &mut [i32]) {
    assert!((1..=3).contains(&mask) && cb.len() >= coded.len() && cr.len() >= coded.len());
    for ((&value, cb), cr) in coded.iter().zip(cb).zip(cr) {
        let signed = if negative {
            value.saturating_neg()
        } else {
            value
        };
        (*cb, *cr) = match mask {
            1 => (signed >> 1, value),
            2 => (value, signed >> 1),
            3 => (value, signed),
            _ => unreachable!(),
        };
    }
}

impl Dsp {
    /// Add an inverse VVC residual to a packed prediction. Rectangles whose
    /// edges are at least four use the existing dispatched residual adder;
    /// narrow ISP/chroma edges have a small scalar fallback.
    /// # Panics
    /// If dimensions are not powers of two in 1..=64 or buffers are short.
    pub fn vvc_add_residual(
        &self,
        (width, height): (usize, usize),
        prediction: &mut [u8],
        residual: &[i32],
    ) {
        let supported = |n: usize| n.is_power_of_two() && (1..=64).contains(&n);
        assert!(supported(width) && supported(height));
        let length = width * height;
        assert!(prediction.len() >= length && residual.len() >= length);
        if let Some(size) = BlockSize::new(width, height) {
            let mut scratch = [0i16; 64 * 64];
            // Values beyond this bound already saturate any byte prediction;
            // clamping also satisfies the SIMD adder's signed-add contract.
            for (dst, &src) in scratch[..length].iter_mut().zip(residual) {
                *dst = src.clamp(-32512, 32512) as i16;
            }
            let mut view = PlaneViewMut::new(prediction, width, width, height).unwrap();
            self.add_residual(size, &mut view, &scratch[..length], width);
        } else {
            for (dst, &src) in prediction[..length].iter_mut().zip(residual) {
                *dst = (i64::from(*dst) + i64::from(src)).clamp(0, 255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn joint_negative_odd_rounding() {
        let coded = [-7, -1, 0, 1, 7];
        let (mut cb, mut cr) = ([0; 5], [0; 5]);
        vvc_joint_chroma(&coded, 2, true, &mut cb, &mut cr);
        assert_eq!(cb, coded);
        assert_eq!(cr, [3, 0, 0, -1, -4]);
        vvc_joint_chroma(&coded, 1, false, &mut cb, &mut cr);
        assert_eq!(cb, [-4, -1, 0, 0, 3]);
        assert_eq!(cr, coded);
    }
    /// The 16-bit minimum is a legal inverse output (§8.7.4.1 clips to
    /// CoeffMin..CoeffMax); it once tripped an assertion.
    #[test]
    fn joint_mixing_accepts_the_16_bit_minimum() {
        let coded = [-32768, 32767, i32::MIN];
        let (mut cb, mut cr) = ([0; 3], [0; 3]);
        vvc_joint_chroma(&coded, 3, true, &mut cb, &mut cr);
        assert_eq!(cb, coded);
        assert_eq!(cr, [32768, -32767, i32::MAX]);
        vvc_joint_chroma(&coded, 2, true, &mut cb, &mut cr);
        assert_eq!(cr, [16384, -16384, i32::MAX >> 1]);
    }
    #[test]
    fn reconstruction_matches_wide_integer_clipping() {
        let dsp = Dsp::new();
        for width in [2, 4, 8, 16, 32] {
            for height in [2, 4, 8, 16, 32] {
                let length = width * height;
                let residual: Vec<_> = (0..length)
                    .map(|i| [i32::MIN, -32768, -128, 0, 127, 32767, i32::MAX][i % 7])
                    .collect();
                let mut actual: Vec<_> = (0..length).map(|i| (i * 53) as u8).collect();
                let expected: Vec<_> = actual
                    .iter()
                    .zip(&residual)
                    .map(|(&p, &r)| (i64::from(p) + i64::from(r)).clamp(0, 255) as u8)
                    .collect();
                dsp.vvc_add_residual((width, height), &mut actual, &residual);
                assert_eq!(actual, expected);
            }
        }
    }
}
