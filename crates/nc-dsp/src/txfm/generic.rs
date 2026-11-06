//! 2-D drivers of the AV1 DCTs, generic over [`I32Lanes`]: each 1-D pass
//! transforms `V::LANES` columns (or rows) at once, with one tile transpose
//! between the passes.
//!
//! Forward (libaom `fwd_txfm2d`): columns, then rows. With lanes running
//! along a row, the column pass is lane-parallel as loaded; its output is
//! transposed so the row pass is too, and the row pass then stores
//! coefficients straight into libaom's column-major layout.
//!
//! Inverse (libaom `inv_txfm2d_add_c`): rows, then columns, the mirror image:
//! column-major coefficients load lane-parallel for the row pass, whose
//! output is transposed for the column pass, which writes whole output rows.
//!
//! The functions are `unsafe` only because `V`'s instructions need its ISA
//! (see the `simd` module docs): call them from a `#[target_feature]`
//! function of that ISA, or with the scalar `i32` lane type.

#![allow(clippy::inline_always)]

use super::dct;
use super::{COSPI_12, cospi};
use crate::simd::I32Lanes;

/// Per-size forward configuration (libaom `fwd_shift_NxN`,
/// `av1_fwd_cos_bit_col/row` for square sizes).
struct ForwardConfig {
    input_shift: u32,
    mid_shift: u32,
    cos_bit_col: u32,
    cos_bit_row: u32,
}

const FORWARD_4: ForwardConfig = ForwardConfig {
    input_shift: 2,
    mid_shift: 0,
    cos_bit_col: 13,
    cos_bit_row: 13,
};
const FORWARD_8: ForwardConfig = ForwardConfig {
    input_shift: 2,
    mid_shift: 1,
    cos_bit_col: 13,
    cos_bit_row: 13,
};
const FORWARD_16: ForwardConfig = ForwardConfig {
    input_shift: 2,
    mid_shift: 2,
    cos_bit_col: 13,
    cos_bit_row: 12,
};
const FORWARD_32: ForwardConfig = ForwardConfig {
    input_shift: 2,
    mid_shift: 4,
    cos_bit_col: 12,
    cos_bit_row: 12,
};

/// Inverse transforms always use 12-bit cosines (libaom `INV_COS_BIT`).
const INVERSE_COS_BIT: u32 = 12;
/// Rounding shift after the inverse column pass, every square size
/// (libaom `inv_shift_NxN[1]`).
const INVERSE_COLUMN_SHIFT: u32 = 4;

/// `dst[c * n + r] = src[r * n + c]` for an `n`x`n` matrix, by
/// `V::LANES`-square tiles.
#[inline(always)]
fn transpose<V: I32Lanes>(n: usize, src: &[i32], dst: &mut [i32]) {
    let l = V::LANES;
    for r0 in (0..n).step_by(l) {
        for c0 in (0..n).step_by(l) {
            V::transpose_tile(&src[r0 * n + c0..], n, &mut dst[c0 * n + r0..], n);
        }
    }
}

/// Defines the forward and inverse 2-D DCT of one size.
macro_rules! dct_2d {
    ($forward:ident, $inverse:ident, $n:literal, $fdct:ident, $idct:ident, $cfg:ident,
     $row_shift:literal) => {
        /// Forward 2-D DCT of an `n`x`n` residual (row-major at `stride`)
        /// into column-major coefficients `out`.
        ///
        /// # Safety
        ///
        /// `V`'s ISA must be available (module docs).
        #[inline(always)]
        pub(crate) unsafe fn $forward<V: I32Lanes>(
            residual: &[i16],
            stride: usize,
            out: &mut [i32],
        ) {
            const N: usize = $n;
            let cfg = &$cfg;
            let mut columns = [0i32; N * N];
            let mut transposed = [0i32; N * N];
            let mut x = [V::splat(0); N];
            let mut y = [V::splat(0); N];
            for c0 in (0..N).step_by(V::LANES) {
                for (r, lane) in x.iter_mut().enumerate() {
                    *lane = V::load_i16(&residual[r * stride + c0..]).shl(cfg.input_shift);
                }
                dct::$fdct(&x, &mut y, cospi(cfg.cos_bit_col), cfg.cos_bit_col);
                for (r, lane) in y.iter().enumerate() {
                    lane.round_shift(cfg.mid_shift)
                        .store(&mut columns[r * N + c0..]);
                }
            }
            transpose::<V>(N, &columns, &mut transposed);
            for r0 in (0..N).step_by(V::LANES) {
                for (c, lane) in x.iter_mut().enumerate() {
                    *lane = V::load(&transposed[c * N + r0..]);
                }
                dct::$fdct(&x, &mut y, cospi(cfg.cos_bit_row), cfg.cos_bit_row);
                for (k, lane) in y.iter().enumerate() {
                    lane.store(&mut out[k * N + r0..]);
                }
            }
        }

        /// Inverse 2-D DCT of column-major `coeffs`, added to the `n`x`n`
        /// prediction in `dst` (at `dst_stride`) with 8-bit clipping.
        ///
        /// # Safety
        ///
        /// `V`'s ISA must be available (module docs).
        #[inline(always)]
        pub(crate) unsafe fn $inverse<V: I32Lanes>(
            coeffs: &[i32],
            dst: &mut [u8],
            dst_stride: usize,
        ) {
            const N: usize = $n;
            let mut rows = [0i32; N * N];
            let mut transposed = [0i32; N * N];
            let mut x = [V::splat(0); N];
            let mut y = [V::splat(0); N];
            for r0 in (0..N).step_by(V::LANES) {
                for (c, lane) in x.iter_mut().enumerate() {
                    *lane = V::load(&coeffs[c * N + r0..]).clamp16();
                }
                dct::$idct(&x, &mut y, &COSPI_12, INVERSE_COS_BIT);
                for (c, lane) in y.iter().enumerate() {
                    lane.round_shift($row_shift).store(&mut rows[c * N + r0..]);
                }
            }
            transpose::<V>(N, &rows, &mut transposed);
            for c0 in (0..N).step_by(V::LANES) {
                for (r, lane) in x.iter_mut().enumerate() {
                    *lane = V::load(&transposed[r * N + c0..]).clamp16();
                }
                dct::$idct(&x, &mut y, &COSPI_12, INVERSE_COS_BIT);
                for (r, lane) in y.iter().enumerate() {
                    lane.round_shift(INVERSE_COLUMN_SHIFT)
                        .add_to_u8(&mut dst[r * dst_stride + c0..]);
                }
            }
        }
    };
}

// Row shifts: libaom `inv_shift_NxN[0]`, negated.
dct_2d!(forward_4, inverse_4, 4, fdct4, idct4, FORWARD_4, 0);
dct_2d!(forward_8, inverse_8, 8, fdct8, idct8, FORWARD_8, 1);
dct_2d!(forward_16, inverse_16, 16, fdct16, idct16, FORWARD_16, 2);
dct_2d!(forward_32, inverse_32, 32, fdct32, idct32, FORWARD_32, 2);
