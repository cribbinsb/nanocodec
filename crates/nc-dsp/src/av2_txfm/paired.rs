//! AV2 DCTs whose odd-half products run on 16-bit pairs ([`WordPairLanes`]:
//! AVX2 `vpmaddwd`, SIMD128 `i32x4.dot_i16x8_s`): one instruction per two
//! multiply-adds instead of a 32-bit multiply and an add per product.
//! Mirrors the butterflies and drivers of [`super::generic`] (the scalar
//! reference) exactly; only the product grouping differs, which is exact
//! because every product sum stays in `i32` and each paired value fits `i16`
//! (ranges below). Passes whose inputs can exceed `i16` keep 32-bit
//! products. Both transforms serve AVX2 and SIMD128.
//!
//! # Ranges (16-bit pairs)
//!
//! - Inverse, both passes: the odd inputs are 16-bit coefficients (row
//!   pass) or row outputs clamped to 16 bits (column pass).
//! - Forward column pass: residuals have `|r| <= 255`. The level of size `2H`
//!   folds sums of `N / (2H)` residuals, so its differences are at most
//!   `255 · N / H <= 255 · 64 = 16320`.
//! - Forward row pass: its inputs reach `255 · 5760 >> 3` (module docs of
//!   `av2_txfm`). Large odd levels check their folded differences before
//!   packing, with 32-bit products when a difference exceeds `i16`.
//!
//! Matrix entries are at most 90 in magnitude, so every weight fits `i16`.

#![allow(clippy::inline_always)]

use core::mem::MaybeUninit;

use super::MAX_CODED_SIDE;
use super::generic::{Av2Basis, CornerBound, RESIDUAL_MAX, RESIDUAL_MIN, corner_bound};
use crate::codec_txfm::butterfly::{
    DctBasis,
    paired::{NO_PAIRS, pack, pair_up, paired_dot},
};
use crate::codec_txfm::generic::written;
use crate::simd::WordPairLanes;
use crate::txfm::generic::store_pass_sat16;

#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
pub(crate) use forward_pass::forward;
#[cfg(target_arch = "x86_64")]
pub(super) use forward_pass::forward_with_dots;

/// Each level's odd matrix (`codec_txfm::butterfly`).
const ODD2: [[i32; 1]; 1] = Av2Basis::ODD2;
const ODD4: [[i32; 2]; 2] = Av2Basis::ODD4;
const ODD8: [[i32; 4]; 4] = Av2Basis::ODD8;
const ODD16: [[i32; 8]; 8] = Av2Basis::ODD16;
const ODD32: [[i32; 16]; 16] = Av2Basis::ODD32;

/// Coded coefficients of the largest transform.
const MAX_CODED_AREA: usize = MAX_CODED_SIDE * MAX_CODED_SIDE;

/// The shared paired inverse with AV2's basis and exact arithmetic.
#[inline(always)]
pub(crate) fn inverse_dct<V: WordPairLanes, const N: usize>(
    c: &[V; N],
    inputs: usize,
    y: &mut [V; N],
    dot_add: impl Copy + Fn(V, V::Pairs, i32) -> V,
) {
    crate::codec_txfm::butterfly::paired::inverse_dct::<Av2Basis, V, N>(c, inputs, y, dot_add);
}

/// Ordinary word-pair product and add, inlined into each ISA's inverse.
#[inline(always)]
pub(crate) fn add_pair_dot<V: WordPairLanes>(acc: V, pairs: V::Pairs, weight: i32) -> V {
    acc.add(V::pair_dot(pairs, weight))
}

/// `generic::inverse` on paired butterflies, skipping as it does the row
/// groups from `nonzero` on (all-zero coefficient rows) and the products of
/// zero inputs.
///
/// # Safety
///
/// `V`'s ISA must be available; `V::LANES <= C`.
#[inline(always)]
pub(crate) unsafe fn inverse<V: WordPairLanes, const C: usize>(
    coeffs: &[i16],
    nonzero: usize,
    shifts: (u32, u32),
    out: &mut [i16],
) {
    // SAFETY: forwarded contract.
    unsafe {
        match corner_bound::<C>(nonzero) {
            CornerBound::Quarter => {
                inverse_within::<V, C, false>(
                    coeffs,
                    nonzero,
                    (C / 4, C / 4),
                    shifts,
                    out,
                    add_pair_dot::<V>,
                );
            }
            CornerBound::Half => {
                inverse_within::<V, C, false>(
                    coeffs,
                    nonzero,
                    (C / 2, C / 2),
                    shifts,
                    out,
                    add_pair_dot::<V>,
                );
            }
            CornerBound::Full => {
                inverse_within::<V, C, false>(
                    coeffs,
                    nonzero,
                    (C, C),
                    shifts,
                    out,
                    add_pair_dot::<V>,
                );
            }
        }
    }
}

/// Apply the paired butterflies to the decoder's column-major input.
/// Only `rows` can contribute to the second pass.
///
/// # Safety
/// As [`inverse`], with `0 < rows <= C` and column-major coefficients.
/// With `narrow`, live coefficients are in the first quarter of columns.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub(super) unsafe fn inverse_from_columns<V: WordPairLanes, const C: usize>(
    coeffs: &[i16],
    rows: usize,
    narrow: bool,
    shifts: (u32, u32),
    out: &mut [i16],
    dot_add: impl Copy + Fn(V, V::Pairs, i32) -> V,
) {
    // SAFETY: forwarded contract.
    unsafe {
        match (narrow, corner_bound::<C>(rows)) {
            (true, CornerBound::Quarter) => {
                inverse_within::<V, C, true>(coeffs, rows, (C / 4, C / 4), shifts, out, dot_add);
            }
            (true, CornerBound::Half) => {
                inverse_within::<V, C, true>(coeffs, rows, (C / 4, C / 2), shifts, out, dot_add);
            }
            (false, CornerBound::Quarter) => {
                inverse_within::<V, C, true>(coeffs, rows, (C, C / 4), shifts, out, dot_add);
            }
            (false, CornerBound::Half) => {
                inverse_within::<V, C, true>(coeffs, rows, (C, C / 2), shifts, out, dot_add);
            }
            (_, CornerBound::Full) => {
                inverse_within::<V, C, true>(coeffs, rows, (C, C), shifts, out, dot_add);
            }
        }
    }
}

/// Compile the row and column passes at their known input bounds.
///
/// # Safety
///
/// As [`inverse`].
#[inline(always)]
unsafe fn inverse_within<V: WordPairLanes, const C: usize, const COLUMN_MAJOR: bool>(
    coeffs: &[i16],
    nonzero: usize,
    (horizontal, vertical): (usize, usize),
    shifts: (u32, u32),
    out: &mut [i16],
    dot_add: impl Copy + Fn(V, V::Pairs, i32) -> V,
) {
    debug_assert!(nonzero <= vertical);
    let lanes = V::LANES;
    let mut x = [V::splat(0); C];
    let mut y = [V::splat(0); C];
    // Clamped to 16 bits by the saturating store (AVM `clamp_buf`).
    let mut m = [MaybeUninit::<i16>::uninit(); MAX_CODED_AREA];
    for r0 in (0..C).step_by(lanes) {
        if r0 < nonzero {
            if COLUMN_MAJOR {
                for (column, lane) in x[..horizontal].iter_mut().enumerate() {
                    *lane = V::load_i16(&coeffs[column * C + r0..]);
                }
            } else {
                // The transpose feeds the first pass directly, avoiding a
                // complete second coefficient plane between load and transform.
                let mut tile = [V::splat(0); 16];
                let tile = &mut tile[..lanes];
                for k0 in (0..nonzero).step_by(lanes) {
                    for (row, lane) in tile.iter_mut().enumerate() {
                        *lane = V::load_i16(&coeffs[(r0 + row) * C + k0..]);
                    }
                    V::transpose_registers(tile, &mut x[k0..k0 + lanes]);
                }
            }
            inverse_dct(&x, horizontal, &mut y, dot_add);
            for lane in &mut y {
                *lane = lane.round_shift(shifts.0);
            }
        } else {
            y = [V::splat(0); C];
        }
        store_pass_sat16::<V>(&y, r0, C, &mut m);
    }
    // SAFETY: rows r0..r0 + LANES of `m` were written for every r0.
    let m = unsafe { written(&m, C * C) };
    let (low, high) = (V::splat(RESIDUAL_MIN), V::splat(RESIDUAL_MAX));
    let rows = if COLUMN_MAJOR { nonzero } else { C };
    if COLUMN_MAJOR {
        // A partial last vector may have held coefficients from rows past
        // the decoder's scan bound. Those rows remain zero in pass two.
        x[rows..].fill(V::splat(0));
    }
    for x0 in (0..C).step_by(lanes) {
        for (r, lane) in x[..rows].iter_mut().enumerate() {
            *lane = V::load_i16(&m[r * C + x0..]);
        }
        inverse_dct(&x, vertical, &mut y, dot_add);
        for (r, lane) in y.iter().enumerate() {
            let sample = lane.round_shift(shifts.1).max(low).min(high);
            sample.store_sat16(&mut out[r * C + x0..]);
        }
    }
}

/// 64x64 inverse via the 32x32 paired transform at the 64x64 scale.
///
/// # Safety
///
/// As [`inverse`] for the retained 32x32 input and an output of 64x64 samples.
#[inline(always)]
pub(crate) unsafe fn inverse64<V: WordPairLanes>(
    coeffs: &[i16],
    nonzero: usize,
    shifts: (u32, u32),
    out: &mut [i16],
) {
    let mut coded = [0; MAX_CODED_AREA];
    // SAFETY: the input covers the retained coefficients; V's ISA is enabled.
    unsafe { inverse::<V, MAX_CODED_SIDE>(coeffs, nonzero, shifts, &mut coded) };
    super::generic::repeat_inverse64(&coded, out);
}

/// The forward DCT with paired products in the column pass.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
mod forward_pass {
    use core::mem::MaybeUninit;

    use super::super::DC_WEIGHT;
    use super::super::generic::Av2Basis;
    use super::{
        NO_PAIRS, ODD2, ODD4, ODD8, ODD16, ODD32, add_pair_dot, pack, pair_up, paired_dot,
    };
    use crate::codec_txfm::butterfly::DctBasis;

    /// The 64-point level's odd matrix.
    const ODD64: [[i32; 32]; 32] = Av2Basis::ODD64.unwrap();
    use crate::codec_txfm::generic::written;
    use crate::simd::WordPairLanes;
    use crate::txfm::generic::store_pass;

    /// Packed weights of the forward level of `odd_matrix`: entry `[r][p]`
    /// pairs samples `2p` and `2p + 1` of row `r`.
    const fn forward_weights<const H: usize>(odd_matrix: &[[i32; H]; H]) -> [[i32; H]; H] {
        let mut packed = [[0; H]; H];
        let mut r = 0;
        while r < H {
            let mut p = 0;
            while 2 * p + 1 < H {
                packed[r][p] = pack(odd_matrix[r][2 * p], odd_matrix[r][2 * p + 1]);
                p += 1;
            }
            r += 1;
        }
        packed
    }

    const FORWARD4: [[i32; 2]; 2] = forward_weights(&ODD4);
    const FORWARD8: [[i32; 4]; 4] = forward_weights(&ODD8);
    const FORWARD16: [[i32; 8]; 8] = forward_weights(&ODD16);
    const FORWARD32: [[i32; 16]; 16] = forward_weights(&ODD32);
    const FORWARD64: [[i32; 32]; 32] = forward_weights(&ODD64);

    /// Independent accumulators for the longer, already word-bounded dots.
    #[inline(always)]
    fn independent_dot<V: WordPairLanes, const H: usize, const CHAINS: usize>(
        pairs: &[V::Pairs; H],
        weights: &[i32; H],
        dot_add: impl Fn(V, V::Pairs, i32) -> V,
    ) -> V {
        debug_assert!(CHAINS > 0 && H / 2 >= CHAINS && (H / 2).is_multiple_of(CHAINS));
        let mut chains: [V; CHAINS] = core::array::from_fn(|p| V::pair_dot(pairs[p], weights[p]));
        for start in (CHAINS..H / 2).step_by(CHAINS) {
            for (p, sum) in chains.iter_mut().enumerate() {
                *sum = dot_add(*sum, pairs[start + p], weights[start + p]);
            }
        }
        chains[1..]
            .iter()
            .fold(chains[0], |sum, &chain| sum.add(chain))
    }

    /// `generic::forward_level`, with paired products when `PAIRED` and
    /// `H >= 2` (`packed` from [`forward_weights`]).
    #[inline(always)]
    fn forward_level<V: WordPairLanes, const H: usize, const PAIRED: bool, const FUSED: bool>(
        odd_matrix: &[[i32; H]; H],
        packed: &[[i32; H]; H],
        sums: &mut [V],
        step: usize,
        outputs: usize,
        y: &mut [V],
        dot_add: impl Fn(V, V::Pairs, i32) -> V,
    ) {
        let mut differences = [V::splat(0); H];
        for (i, difference) in differences.iter_mut().enumerate() {
            let (a, b) = (sums[i], sums[2 * H - 1 - i]);
            sums[i] = a.add(b);
            *difference = a.sub(b);
        }
        let pairs = if PAIRED && H >= 2 {
            Some(pair_up(&differences))
        } else if H == 8 || H == 16 {
            V::checked_word_pairs(&differences)
        } else {
            None
        };
        if let Some(pairs) = pairs {
            for (r, weights) in packed.iter().enumerate() {
                let k = (2 * r + 1) * step;
                if k >= outputs {
                    break;
                }
                y[k] = match (FUSED, H) {
                    // These are the levels reached often enough to benefit
                    // from independent VNNI chains on Ice Lake.
                    (true, 32) => independent_dot::<V, H, 4>(&pairs, weights, &dot_add),
                    (true, 16) => independent_dot::<V, H, 2>(&pairs, weights, &dot_add),
                    _ => paired_dot::<V, H>(&pairs, weights, H / 2, add_pair_dot::<V>),
                };
            }
            return;
        }
        for (r, row) in odd_matrix.iter().enumerate() {
            let k = (2 * r + 1) * step;
            if k >= outputs {
                break;
            }
            let mut acc = differences[0].mul_scalar(row[0]);
            for j in 1..H {
                acc = acc.add(differences[j].mul_scalar(row[j]));
            }
            y[k] = acc;
        }
    }

    /// `butterfly::forward_dct`, paired when `PAIRED`.
    #[inline(always)]
    fn forward_dct<V: WordPairLanes, const N: usize, const PAIRED: bool, const FUSED: bool>(
        x: &[V; N],
        y: &mut [V; N],
        outputs: usize,
        dot_add: impl Copy + Fn(V, V::Pairs, i32) -> V,
    ) {
        let mut sums = *x;
        if N >= 64 {
            forward_level::<V, 32, PAIRED, FUSED>(
                &ODD64,
                &FORWARD64,
                &mut sums,
                N / 64,
                outputs,
                y,
                dot_add,
            );
        }
        if N >= 32 {
            forward_level::<V, 16, PAIRED, FUSED>(
                &ODD32,
                &FORWARD32,
                &mut sums,
                N / 32,
                outputs,
                y,
                dot_add,
            );
        }
        if N >= 16 {
            forward_level::<V, 8, PAIRED, FUSED>(
                &ODD16,
                &FORWARD16,
                &mut sums,
                N / 16,
                outputs,
                y,
                dot_add,
            );
        }
        if N >= 8 {
            forward_level::<V, 4, PAIRED, FUSED>(
                &ODD8,
                &FORWARD8,
                &mut sums,
                N / 8,
                outputs,
                y,
                dot_add,
            );
        }
        if N >= 4 {
            forward_level::<V, 2, PAIRED, FUSED>(
                &ODD4,
                &FORWARD4,
                &mut sums,
                N / 4,
                outputs,
                y,
                dot_add,
            );
        }
        forward_level::<V, 1, PAIRED, FUSED>(
            &ODD2,
            &NO_PAIRS,
            &mut sums,
            N / 2,
            outputs,
            y,
            dot_add,
        );
        y[0] = sums[0].mul_scalar(DC_WEIGHT);
    }

    /// `generic::forward`: paired columns and checked row products.
    ///
    /// # Safety
    ///
    /// `V`'s ISA must be available. The caller checked the complete
    /// `N`×`N` residual block at `stride` and the `C`×`C` output.
    #[inline(always)]
    pub(crate) unsafe fn forward<V: WordPairLanes, const N: usize, const C: usize>(
        residual: &[i16],
        stride: usize,
        shifts: (u32, u32),
        out: &mut [i32],
    ) {
        // SAFETY: the wrapper has the same ISA and row extent contract.
        unsafe {
            forward_with_dots::<V, N, C, false>(residual, stride, shifts, out, add_pair_dot::<V>);
        }
    }

    /// The same passes with optional fused word-dot accumulation.
    ///
    /// # Safety
    /// Same input contract as `forward`. The ISA must support `dot_add`.
    #[inline(always)]
    pub(crate) unsafe fn forward_with_dots<
        V: WordPairLanes,
        const N: usize,
        const C: usize,
        const FUSED: bool,
    >(
        residual: &[i16],
        stride: usize,
        shifts: (u32, u32),
        out: &mut [i32],
        dot_add: impl Copy + Fn(V, V::Pairs, i32) -> V,
    ) {
        const { assert!(V::LANES <= C && N.is_multiple_of(V::LANES)) };
        let lanes = V::LANES;
        let mut x = [V::splat(0); N];
        let mut y = [V::splat(0); N];
        let mut g = [[MaybeUninit::<i32>::uninit(); C]; N];
        let g = g.as_flattened_mut();
        for x0 in (0..N).step_by(lanes) {
            for (r, lane) in x.iter_mut().enumerate() {
                let start = r * stride + x0;
                // SAFETY: x0..x0 + LANES is within row r of the checked block.
                let row = unsafe { residual.get_unchecked(start..start + lanes) };
                *lane = V::load_i16(row);
            }
            forward_dct::<V, N, true, FUSED>(&x, &mut y, C, dot_add);
            for lane in &mut y[..C] {
                *lane = lane.round_shift(shifts.0);
            }
            store_pass::<V>(&y[..C], x0, C, g);
        }
        // SAFETY: rows x0..x0 + LANES of `g` were written for every x0.
        let g = unsafe { written(g, N * C) };
        #[cfg(not(target_arch = "wasm32"))]
        forward_rows::<V, N, C, FUSED>(g, shifts.1, out, dot_add);
        #[cfg(target_arch = "wasm32")]
        forward_rows::<V, N, C>(g, shifts.1, out);
    }

    /// The row pass of [`forward`], from the column pass's column-major
    /// coded outputs: paired when the row values fit words
    /// ([`WordPairLanes::checked_word_pairs`]).
    #[cfg(not(target_arch = "wasm32"))]
    #[inline(always)]
    fn forward_rows<V: WordPairLanes, const N: usize, const C: usize, const FUSED: bool>(
        columns: &[i32],
        shift: u32,
        out: &mut [i32],
        dot_add: impl Copy + Fn(V, V::Pairs, i32) -> V,
    ) {
        use crate::codec_txfm::generic::as_uninit;

        let mut x = [V::splat(0); N];
        let mut y = [V::splat(0); N];
        let out = as_uninit(&mut out[..C * C]);
        for k0 in (0..C).step_by(V::LANES) {
            for (column, lane) in x.iter_mut().enumerate() {
                *lane = V::load(&columns[column * C + k0..]);
            }
            forward_dct::<V, N, false, FUSED>(&x, &mut y, C, dot_add);
            for lane in &mut y[..C] {
                *lane = lane.round_shift(shift);
            }
            store_pass::<V>(&y[..C], k0, C, out);
        }
    }

    /// The row pass of [`forward`] on SIMD128, which has no checked word
    /// pairs: exactly the wide row pass of `generic::forward`.
    ///
    /// It is a separate function, and not this module's copy of the row
    /// loop, to avoid an LLVM 23 crash (rustc 1.99.1, 1.100.1 and 1.102
    /// nightly, 2026-11-28): with the row loop here, inlined or not, `EarlyCSE`
    /// crashes with SIGSEGV on the 16x16 instance, at random under parallel
    /// code generation and always with one codegen thread. SIMD128 is enabled
    /// for the whole wasm build, so the call boundary costs one call per block.
    #[cfg(target_arch = "wasm32")]
    #[inline(never)]
    fn forward_rows<V: WordPairLanes, const N: usize, const C: usize>(
        columns: &[i32],
        shift: u32,
        out: &mut [i32],
    ) {
        let mut x = [V::splat(0); N];
        let mut y = [V::splat(0); N];
        super::super::generic::forward_rows::<V, N, C>(columns, &mut x, &mut y, shift, out);
    }
}
