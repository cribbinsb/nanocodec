//! The 1-D inverse transforms of the general AV2 decoder's [`super::itx`]:
//! the DCT (4 to 32 points), the matrix ADST / flipped ADST and inter DDT /
//! flipped DDT (4 to 16), the identity (4 to 32) and the lossless WHT.
//!
//! The DCT uses the common AV2 butterfly. The other axes were ported from dav2d `src/itx_1d.c` (commit 237229e; Copyright © 2018-2026
//! `VideoLAN` and dav2d authors, BSD-2-Clause, see `docs/licenses/dav2d`),
//! bit-exact with AVM v1.0.0. dav2d transforms a strided column in place;
//! here every kernel takes one contiguous line (the 2-D caller gathers and
//! scatters columns), which keeps the arithmetic identical.
//!
//! All arithmetic is 32-bit, as dav2d's `int`. The 12-bit input and clamped
//! row output have magnitude at most `2^19`. The largest sum, a 32-point
//! DCT output, stays within `32 · 90 · 2^19 < 2^31`.

use crate::txfm::av2::generic::Av2Basis;
use crate::txfm::h26x::butterfly::inverse_dct;

use super::itx_kernels::{ADST4, ADST8, ADST16, DDT8, DDT16, FLIPADST4, FLIPADST16};

/// Largest number of points of one 1-D transform (a 64-point side is
/// inverted by the 32-point DCT, then upsampled).
pub(super) const MAX_POINTS: usize = 32;

/// Gains of the identity transforms by size (4, 8, 16, 32 points): `128`
/// times `sqrt(n / 4)`, the DCT's normalisation (dav2d
/// `inv_identity*_1d_c`).
const IDENTITY4_GAIN: i32 = 128;
const IDENTITY8_GAIN: i32 = 181;
const IDENTITY16_GAIN: i32 = 256;
const IDENTITY32_GAIN: i32 = 362;

/// One 1-D inverse transform of a whole line.
pub(super) type Transform1d = fn(&mut [i32]);

/// Inverse DCT with the same generated basis and butterfly as the other
/// AV2 transform paths. The selected axis supplies the complete coded line.
fn dct<const N: usize>(c: &mut [i32]) {
    let c: &mut [i32; N] = c.try_into().expect("complete AV2 DCT line");
    let mut out = [0; N];
    inverse_dct::<Av2Basis, i32, N>(c, N, &mut out);
    *c = out;
}

/// A dense inverse transform (dav2d `inv_dst_1d_c`). The dispatch knows
/// the axis length, so each entry uses a fixed row and its constant matrix.
/// Flipped eight-point ADST and the flipped DDTs reverse the output.
#[allow(clippy::inline_always)]
#[inline(always)]
fn dense<const N: usize>(c: &mut [i32], matrix: &[i8], flip: bool) {
    let output: &mut [i32; N] = c.try_into().expect("dense inverse transform length");
    let input = *output;
    for (sum, weights) in output.iter_mut().zip(matrix.as_chunks::<N>().0) {
        *sum = weights
            .iter()
            .zip(input)
            .map(|(&weight, value)| i32::from(weight) * value)
            .sum();
    }
    if flip {
        output.reverse();
    }
}

fn adst4(c: &mut [i32]) {
    dense::<4>(c, &ADST4, false);
}

fn adst8(c: &mut [i32]) {
    dense::<8>(c, &ADST8, false);
}

fn adst16(c: &mut [i32]) {
    dense::<16>(c, &ADST16, false);
}

fn flipadst4(c: &mut [i32]) {
    dense::<4>(c, &FLIPADST4, false);
}

fn flipadst8(c: &mut [i32]) {
    dense::<8>(c, &ADST8, true);
}

fn flipadst16(c: &mut [i32]) {
    dense::<16>(c, &FLIPADST16, false);
}

fn ddt8(c: &mut [i32]) {
    dense::<8>(c, &DDT8, false);
}

fn ddt16(c: &mut [i32]) {
    dense::<16>(c, &DDT16, false);
}

fn flipddt8(c: &mut [i32]) {
    dense::<8>(c, &DDT8, true);
}

fn flipddt16(c: &mut [i32]) {
    dense::<16>(c, &DDT16, true);
}

/// The identity: a per-size gain (dav2d `inv_identity*_1d_c`).
fn identity<const N: usize, const GAIN: i32>(c: &mut [i32]) {
    let c: &mut [i32; N] = c.try_into().expect("complete AV2 identity line");
    for v in c {
        *v *= GAIN;
    }
}

/// The 1-D transform of kind `kind` over `log2_side4` (log2 of the side in
/// 4-sample units: 0 for 4 points .. 4 for 64), as dav2d's `dav2d_tx1d_fns`;
/// `None` where dav2d has none. A 64-point side takes the 32-point DCT: AVM
/// codes only its 32 lowest frequencies and the caller upsamples.
pub(super) fn transform(kind: super::itx::Tx1d, log2_side4: u8) -> Option<Transform1d> {
    use super::itx::Tx1d::{Adst, Dct, Ddt, FlipAdst, FlipDdt, Identity};
    let f: Transform1d = match (kind, log2_side4) {
        (Dct, 0) => dct::<4>,
        (Dct, 1) => dct::<8>,
        (Dct, 2) => dct::<16>,
        (Dct, 3 | 4) => dct::<32>,
        (Identity, 0) => identity::<4, IDENTITY4_GAIN>,
        (Identity, 1) => identity::<8, IDENTITY8_GAIN>,
        (Identity, 2) => identity::<16, IDENTITY16_GAIN>,
        (Identity, 3) => identity::<32, IDENTITY32_GAIN>,
        (Adst, 0) => adst4,
        (Adst, 1) => adst8,
        (Adst, 2) => adst16,
        (FlipAdst, 0) => flipadst4,
        (FlipAdst, 1) => flipadst8,
        (FlipAdst, 2) => flipadst16,
        (Ddt, 1) => ddt8,
        (Ddt, 2) => ddt16,
        (FlipDdt, 1) => flipddt8,
        (FlipDdt, 2) => flipddt16,
        _ => return None,
    };
    Some(f)
}

/// The 4-point inverse Walsh-Hadamard transform of lossless blocks (dav2d
/// `dav2d_inv_wht4_1d_c`, AV1 §7.13.2.10's lifting steps).
pub(super) fn wht4(c: &mut [i32]) {
    let t0 = c[0] + c[1];
    let t2 = c[2] - c[3];
    let t4 = (t0 - t2) >> 1;
    let t3 = t4 - c[3];
    let t1 = t4 - c[1];
    c[0] = t0 - t3;
    c[1] = t3;
    c[2] = t1;
    c[3] = t2 + t1;
}
