//! HEVC inter prediction (HEVC §8.5.3.3): fractional sample interpolation
//! and default (uni-directional) weighted sample prediction.
//!
//! Luma uses the 8-tap filters of Table 8-12 at quarter-sample positions,
//! chroma the 4-tap filters of Table 8-13 at eighth-sample positions.
//! Reference samples outside the picture are clamped to its edge (the
//! `Clip3` in equations 8-228 and 8-229). For 8-bit video the intermediate
//! shifts are `shift1 = 0`, `shift2 = 6`, `shift3 = 6`, and the final
//! uni-prediction rounding is `(x + 32) >> 6`.
//!
//! These are plain scalar functions with slice inputs, so SIMD versions
//! from nc-dsp can replace them one-for-one.

use nc_common::Plane;
use nc_encoder::Mv;

/// Luma interpolation filter coefficients `fL[xFrac]` (Table 8-12).
const LUMA_FILTER: [[i32; 8]; 4] = [
    [0, 0, 0, 64, 0, 0, 0, 0],
    [-1, 4, -10, 58, 17, -5, 1, 0],
    [-1, 4, -11, 40, 40, -11, 4, -1],
    [0, 1, -5, 17, 58, -10, 4, -1],
];
/// Chroma interpolation filter coefficients `fC[xFrac]` (Table 8-13).
const CHROMA_FILTER: [[i32; 4]; 8] = [
    [0, 64, 0, 0],
    [-2, 58, 10, -2],
    [-4, 54, 16, -2],
    [-6, 46, 28, -4],
    [-4, 36, 36, -4],
    [-4, 28, 46, -6],
    [-2, 16, 54, -4],
    [-2, 10, 58, -2],
];
/// Taps before the integer position: 3 for luma, 1 for chroma.
const LUMA_TAPS_BEFORE: usize = 3;
const CHROMA_TAPS_BEFORE: usize = 1;
/// `shift2` of §8.5.3.3.3 (8-bit).
const SHIFT2: u32 = 6;
/// `shift3`: integer samples are scaled up by this to the intermediate
/// 14-bit precision.
const SHIFT3: u32 = 6;
/// Uni-prediction output shift and offset (§8.5.3.3.4.2, `shift1 = 14 −
/// BitDepth`).
const OUTPUT_SHIFT: u32 = 6;
const OUTPUT_OFFSET: i32 = 1 << (OUTPUT_SHIFT - 1);

/// Predict the `w`x`h` luma block at `(x, y)` from `reference` displaced by
/// `mv` (quarter samples), writing `w * h` samples row-major into `out`.
pub fn predict_luma(
    reference: &Plane,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    mv: Mv,
    out: &mut [u8],
) {
    let (int_x, frac_x) = split(i32::from(mv.x), 2);
    let (int_y, frac_y) = split(i32::from(mv.y), 2);
    interpolate::<8>(
        reference,
        x as i32 + int_x,
        y as i32 + int_y,
        w,
        h,
        &LUMA_FILTER[frac_x],
        &LUMA_FILTER[frac_y],
        LUMA_TAPS_BEFORE,
        frac_x != 0,
        frac_y != 0,
        out,
    );
}

/// Predict the `w`x`h` chroma block at chroma position `(x, y)`: the luma
/// vector `mv` in quarter luma samples is an eighth-sample chroma vector
/// for 4:2:0 (§8.5.3.2.10).
pub fn predict_chroma(
    reference: &Plane,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    mv: Mv,
    out: &mut [u8],
) {
    let (int_x, frac_x) = split(i32::from(mv.x), 3);
    let (int_y, frac_y) = split(i32::from(mv.y), 3);
    interpolate::<4>(
        reference,
        x as i32 + int_x,
        y as i32 + int_y,
        w,
        h,
        &CHROMA_FILTER[frac_x],
        &CHROMA_FILTER[frac_y],
        CHROMA_TAPS_BEFORE,
        frac_x != 0,
        frac_y != 0,
        out,
    );
}

/// Integer and fractional parts of a vector component with `frac_bits`
/// fractional bits.
fn split(v: i32, frac_bits: u32) -> (i32, usize) {
    (v >> frac_bits, (v & ((1 << frac_bits) - 1)) as usize)
}

/// Separable `TAPS`-tap interpolation of a `w`x`h` block whose integer
/// position is `(x0, y0)` (§8.5.3.3.3.1 / .2), with the specification's
/// four cases: integer, horizontal only, vertical only, and both (a
/// horizontal pass into 14-bit intermediates, then a vertical pass).
fn interpolate<const TAPS: usize>(
    reference: &Plane,
    x0: i32,
    y0: i32,
    w: usize,
    h: usize,
    fx: &[i32; TAPS],
    fy: &[i32; TAPS],
    before: usize,
    filter_x: bool,
    filter_y: bool,
    out: &mut [u8],
) {
    let span = w + TAPS - 1;
    let window = gather(
        reference,
        x0 - before as i32,
        y0 - before as i32,
        span,
        h + TAPS - 1,
    );
    let at = |r: usize, c: usize| i32::from(window[r * span + c]);
    let horizontal = |r: usize, c: usize| -> i32 { (0..TAPS).map(|i| fx[i] * at(r, c + i)).sum() };
    let vertical =
        |r: usize, c: usize| -> i32 { (0..TAPS).map(|i| fy[i] * at(r + i, c + before)).sum() };

    let mut put = |r: usize, c: usize, v: i32| {
        out[r * w + c] = ((v + OUTPUT_OFFSET) >> OUTPUT_SHIFT).clamp(0, 255) as u8;
    };
    match (filter_x, filter_y) {
        (false, false) => {
            for r in 0..h {
                for c in 0..w {
                    put(r, c, at(r + before, c + before) << SHIFT3);
                }
            }
        }
        (true, false) => {
            for r in 0..h {
                for c in 0..w {
                    put(r, c, horizontal(r + before, c));
                }
            }
        }
        (false, true) => {
            for r in 0..h {
                for c in 0..w {
                    put(r, c, vertical(r, c));
                }
            }
        }
        (true, true) => {
            let rows = h + TAPS - 1;
            let tmp: Vec<i32> = (0..rows * w).map(|i| horizontal(i / w, i % w)).collect();
            for r in 0..h {
                for c in 0..w {
                    let v: i32 = (0..TAPS).map(|i| fy[i] * tmp[(r + i) * w + c]).sum();
                    put(r, c, v >> SHIFT2);
                }
            }
        }
    }
}

/// The `w`x`h` reference window at `(x, y)` with coordinates clamped to the
/// picture (§8.5.3.3.3.1, equations 8-228/8-229).
fn gather(reference: &Plane, x: i32, y: i32, w: usize, h: usize) -> Vec<u8> {
    let view = reference.view();
    let max_x = reference.width() as i32 - 1;
    let max_y = reference.height() as i32 - 1;
    let mut window = vec![0u8; w * h];
    for (r, dst) in window.chunks_exact_mut(w).enumerate() {
        let row = view.row((y + r as i32).clamp(0, max_y) as usize);
        for (c, d) in dst.iter_mut().enumerate() {
            *d = row[(x + c as i32).clamp(0, max_x) as usize];
        }
    }
    window
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp_plane() -> Plane {
        let mut p = Plane::new(32, 32, 0).unwrap();
        let mut v = p.view_mut();
        for y in 0..32 {
            for (x, s) in v.row_mut(y).iter_mut().enumerate() {
                *s = (x * 4 + y * 2) as u8;
            }
        }
        p
    }

    #[test]
    fn integer_vectors_copy_the_reference() {
        let p = ramp_plane();
        let mut out = [0u8; 16];
        predict_luma(&p, 8, 8, 4, 4, Mv { x: 8, y: -4 }, &mut out);
        assert_eq!(out[0], ((8 + 2) * 4 + (8 - 1) * 2) as u8);
    }

    #[test]
    fn half_sample_of_a_linear_ramp_is_the_midpoint() {
        // The symmetric half-sample filter reproduces linear signals exactly.
        let p = ramp_plane();
        let mut out = [0u8; 16];
        predict_luma(&p, 8, 8, 4, 4, Mv { x: 2, y: 0 }, &mut out);
        assert_eq!(out[0], (8 * 4 + 2 + 8 * 2) as u8);
        predict_luma(&p, 8, 8, 4, 4, Mv { x: 2, y: 2 }, &mut out);
        assert_eq!(out[0], (8 * 4 + 2 + 8 * 2 + 1) as u8);
    }
}
