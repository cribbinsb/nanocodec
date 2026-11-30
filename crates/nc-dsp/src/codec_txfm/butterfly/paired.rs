//! Partial inverse DCT butterflies with two signed-word products per dot.
//! HEVC and AV2 supply their own basis values and pass rounding. The caller
//! supplies lanes that fit i16. The basis weights have magnitude at most 90,
//! so the paired products and transform sums fit i32.

#![allow(clippy::inline_always)]

use super::{DctBasis, live_odd_inputs};
use crate::simd::WordPairLanes;

/// Two matrix entries as one packed weight pair
/// ([`WordPairLanes::pair_dot`]); every entry is within ±90, so the `i16`
/// casts are exact.
pub(crate) const fn pack(w0: i32, w1: i32) -> i32 {
    ((w1 as i16 as i32) << 16) | (w0 as i16 as u16 as i32)
}

/// Packed weights of the inverse level of `odd_matrix`: entry `[i][p]` pairs
/// rows `2p` and `2p + 1` at sample `i` (columns past `H / 2` unused).
const fn inverse_weights<const H: usize>(odd_matrix: &[[i32; H]; H]) -> [[i32; H]; H] {
    let mut packed = [[0; H]; H];
    let mut i = 0;
    while i < H {
        let mut p = 0;
        while 2 * p + 1 < H {
            packed[i][p] = pack(odd_matrix[2 * p][i], odd_matrix[2 * p + 1][i]);
            p += 1;
        }
        i += 1;
    }
    packed
}

struct Weights<B>(core::marker::PhantomData<B>);

impl<B: DctBasis> Weights<B> {
    const N4: [[i32; 2]; 2] = inverse_weights(&B::ODD4);
    const N8: [[i32; 4]; 4] = inverse_weights(&B::ODD8);
    const N16: [[i32; 8]; 8] = inverse_weights(&B::ODD16);
    const N32: [[i32; 16]; 16] = inverse_weights(&B::ODD32);
}

/// `Σ_p pairs[p] · weights[p]` over the first `live` pairs, with
/// `1 <= live <= H / 2`. Seed with the first product so a single
/// live pair needs no zero accumulator or fused dot.
#[inline(always)]
pub(crate) fn paired_dot<V: WordPairLanes, const H: usize>(
    pairs: &[V::Pairs; H],
    weights: &[i32; H],
    live: usize,
    dot_add: impl Fn(V, V::Pairs, i32) -> V,
) -> V {
    let mut acc = V::pair_dot(pairs[0], weights[0]);
    for p in 1..live {
        acc = dot_add(acc, pairs[p], weights[p]);
    }
    acc
}

/// Pairs `values[2p]` with `values[2p + 1]` (`H` even; slots past `H / 2`
/// are unused).
#[inline(always)]
pub(crate) fn pair_up<V: WordPairLanes, const H: usize>(values: &[V; H]) -> [V::Pairs; H] {
    let zero = V::splat(0).word_pairs(V::splat(0));
    core::array::from_fn(|p| {
        if 2 * p + 1 < H {
            values[2 * p].word_pairs(values[2 * p + 1])
        } else {
            zero
        }
    })
}

/// Unused packed weights of the single-input first level (32-bit product).
pub(crate) const NO_PAIRS: [[i32; 1]; 1] = [[0]];

/// `super::inverse_level` with paired products (`H >= 2`; `packed` from
/// [`inverse_weights`]), or a 32-bit product for the single-input level;
/// only the first `live` odd inputs can be nonzero.
#[inline(always)]
fn inverse_level<V: WordPairLanes, const H: usize>(
    odd_matrix: &[[i32; H]; H],
    packed: &[[i32; H]; H],
    c: &[V],
    step: usize,
    live: usize,
    y: &mut [V],
    dot_add: impl Fn(V, V::Pairs, i32) -> V,
) {
    let odd_inputs: [V; H] = core::array::from_fn(|r| c[(2 * r + 1) * step]);
    let pairs = pair_up(&odd_inputs);
    for i in 0..H {
        let odd = if live == 0 {
            V::splat(0)
        } else if H == 1 {
            odd_inputs[0].mul_scalar(odd_matrix[0][i])
        } else {
            paired_dot::<V, H>(&pairs, &packed[i], live.div_ceil(2), &dot_add)
        };
        let even = y[i];
        y[i] = even.add(odd);
        y[2 * H - 1 - i] = even.sub(odd);
    }
}

/// `super::inverse_dct` on paired levels, inputs from `inputs` on zero.
#[inline(always)]
pub(crate) fn inverse_dct<B: DctBasis, V: WordPairLanes, const N: usize>(
    c: &[V; N],
    inputs: usize,
    y: &mut [V; N],
    dot_add: impl Copy + Fn(V, V::Pairs, i32) -> V,
) {
    y[0] = c[0].mul_scalar(B::DC);
    let live = |h, step| live_odd_inputs(h, step, inputs);
    inverse_level(&B::ODD2, &NO_PAIRS, c, N / 2, live(1, N / 2), y, dot_add);
    if N >= 4 {
        inverse_level(
            &B::ODD4,
            &Weights::<B>::N4,
            c,
            N / 4,
            live(2, N / 4),
            y,
            dot_add,
        );
    }
    if N >= 8 {
        inverse_level(
            &B::ODD8,
            &Weights::<B>::N8,
            c,
            N / 8,
            live(4, N / 8),
            y,
            dot_add,
        );
    }
    if N >= 16 {
        inverse_level(
            &B::ODD16,
            &Weights::<B>::N16,
            c,
            N / 16,
            live(8, N / 16),
            y,
            dot_add,
        );
    }
    if N >= 32 {
        inverse_level(
            &B::ODD32,
            &Weights::<B>::N32,
            c,
            N / 32,
            live(16, N / 32),
            y,
            dot_add,
        );
    }
}
