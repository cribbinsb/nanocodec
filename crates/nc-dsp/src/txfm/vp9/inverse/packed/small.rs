//! VP9 byte 4x4 inverse-add on two packed pairs of rows, following
//! libvpx v1.16.0's `idct4_sse2`, `iadst4_sse2`, and
//! `recon_and_store4x4_sse2` (BSD-3-Clause, see `THIRD_PARTY.md`).
//!
//! Each first pass transposes its output for the second pass. VP9 wraps
//! after Q14 conversion, and the final shift rounds before adding pixels.

#![allow(clippy::inline_always)]

use super::COS_BITS;
use crate::Vp9Pass;
use crate::simd::{I16Pairs, I16x8Shuffles, I32Lanes};
use crate::txfm::vp9::{COS8, COS16, COS24, SHIFT4, SIN1, SIN2, SIN3, SIN4};

const SIDE: usize = 4;
const SWAP_HALVES: [u8; 16] = [8, 9, 10, 11, 12, 13, 14, 15, 0, 1, 2, 3, 4, 5, 6, 7];
const SECOND_WORDS: [u8; 16] = [
    2, 3, 0x80, 0x80, 6, 7, 0x80, 0x80, 10, 11, 0x80, 0x80, 14, 15, 0x80, 0x80,
];

#[inline(always)]
fn dot<V: I16Pairs>(values: V, w0: i32, w1: i32) -> V::Pairs {
    values.pair_dot(V::splat_pair(w0 as i16, w1 as i16))
}

/// Gather both vectors of Q14 results as wrapping words, with the four
/// values from `low` first. Sign-extension makes the final pack exact.
#[inline(always)]
fn round_pair<V: I16Pairs>(low: V::Pairs, high: V::Pairs) -> V {
    let to_word = |value: V::Pairs| value.round_shift(COS_BITS).shl(8).shl(8).sra(16);
    V::narrow_pairs(to_word(low), to_word(high))
}

#[inline(always)]
fn idct4<V: I16Pairs + I16x8Shuffles>([first, second]: [V; 2]) -> [V; 2] {
    let low = first.zip_lo(second);
    let high = first.zip_hi(second);
    let first_columns = low.zip_lo(high);
    let last_columns = low.zip_hi(high);
    let even = first_columns.zip_lo(last_columns);
    let odd = first_columns.zip_hi(last_columns);
    let even = round_pair::<V>(dot(even, COS16, COS16), dot(even, COS16, -COS16));
    let odd = round_pair::<V>(dot(odd, COS8, COS24), dot(odd, COS24, -COS8));
    [even.add(odd), even.sub(odd).shuffle_bytes(&SWAP_HALVES)]
}

#[inline(always)]
fn iadst4<V: I16Pairs + I16x8Shuffles>([first, second]: [V; 2]) -> [V; 2] {
    let low = first.zip_pairs_lo(second);
    let high = first.zip_pairs_hi(second);
    let left = low.zip_pairs_lo(high);
    let right = low.zip_pairs_hi(high);
    let first = dot(left, SIN1, SIN3);
    let second = dot(right, SIN4, SIN2);
    let third = dot(left, SIN2, SIN3);
    let fourth = dot(right, SIN1, SIN4);
    let last = dot(left, SIN1 + SIN2, -SIN3);
    let difference = left.sub(right).add(right.shuffle_bytes(&SECOND_WORDS));
    [
        round_pair::<V>(first.add(second), third.sub(fourth)),
        round_pair::<V>(dot(difference, SIN3, 0), second.sub(fourth).add(last)),
    ]
}

#[inline(always)]
fn axis<V: I16Pairs + I16x8Shuffles>(pass: Vp9Pass, rows: [V; 2]) -> [V; 2] {
    match pass {
        Vp9Pass::Dct => idct4(rows),
        Vp9Pass::Adst => iadst4(rows),
    }
}

/// Fused inverse-add through the checked VP9 table. `input` holds a
/// complete 4x4 raster, with zeros beyond the nonzero extent.
#[inline(always)]
pub(super) fn inverse_add<V: I16Pairs + I16x8Shuffles>(
    (columns, rows): (Vp9Pass, Vp9Pass),
    input: &[i16; SIDE * SIDE],
    nonzero: (usize, usize),
    dst: &mut [u8],
    stride: usize,
) {
    let [top, bottom] = if nonzero == (1, 1) && (columns, rows) == (Vp9Pass::Dct, Vp9Pass::Dct) {
        let round = |value: i32, bits| (value + (1 << (bits - 1))) >> bits;
        let horizontal = round(i32::from(input[0]) * COS16, COS_BITS);
        let vertical = round(horizontal * COS16, COS_BITS);
        [V::splat(round(vertical, SHIFT4) as i16); 2]
    } else {
        let coefficients = [V::load(input), V::load(&input[8..])];
        axis(columns, axis(rows, coefficients)).map(I16x8Shuffles::rounded_shr::<4>)
    };
    let base = dst.as_mut_ptr();
    // SAFETY: the public entry checked all four four-byte rows and stride.
    unsafe {
        reconstruct(top, base, stride);
        reconstruct(bottom, base.add(2 * stride), stride);
    }
}

/// Add eight residuals to two four-byte rows. The temporary represents
/// their packed byte value and inlines to the ISA's row loads and stores.
#[inline(always)]
unsafe fn reconstruct<V: I16x8Shuffles>(residual: V, dst: *mut u8, stride: usize) {
    // SAFETY: both rows have four valid bytes, separated by `stride`.
    unsafe {
        let first = dst.cast::<[u8; SIDE]>();
        let second = dst.add(stride).cast::<[u8; SIDE]>();
        let mut pixels = [0u8; 2 * SIDE];
        pixels[..SIDE].copy_from_slice(&first.read_unaligned());
        pixels[SIDE..].copy_from_slice(&second.read_unaligned());
        residual.add(V::load_u8(&pixels)).store_u8_sat(&mut pixels);
        first.write_unaligned(pixels[..SIDE].try_into().expect("four residual bytes"));
        second.write_unaligned(pixels[SIDE..].try_into().expect("four residual bytes"));
    }
}
