//! Minimal inverse-butterfly operations: what the generated inverse DCT
//! graphs (`dct.rs`) need from a lane type. The graph topology is generated
//! once; the lane type supplies the arithmetic policy:
//!
//! - every [`I32Lanes`] type: libaom's exact 32-bit AV1 arithmetic, whose
//!   stage clamps saturate to 16 bits;
//! - the guarded NEON and SIMD128 inverses (`narrow_inverse.rs`): the same
//!   results on 16-bit lanes, for blocks whose input L1 norm proves no stage
//!   leaves the 16-bit range;
//! - VP9's scalar adapter (`vp9_txfm.rs`): libvpx's normative arithmetic,
//!   which wraps intermediates to 16 bits instead of saturating.

use crate::simd::I32Lanes;

/// Largest input L1 norm (sum of absolute values of one 1-D transform's
/// inputs) for which every node of the 32- and 64-point inverse graphs, and
/// every equal-weight pre-add of the 16-bit `half_btf`, fits `i16`. Then
/// every 8-bit stage clamp is the identity and wrapping 16-bit arithmetic is
/// exact. An integer-overflow envelope, not an RD control: the
/// outward-rounded interval test in `range_probe` checks every stage.
#[cfg(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    target_arch = "wasm32",
    test
))]
pub(super) const NARROW_INVERSE_L1_LIMIT: u16 = 23_000;

pub(crate) trait InverseLanes: Copy {
    /// What a graph call carries for the stage clamp: `()` where the lane
    /// type fixes it (the 16-bit range of 8-bit depth, or a wrapping
    /// policy), the bounds where it is a runtime depth's
    /// (`txfm::av1_inverse::generic::RangeClamped`). One graph instantiation per
    /// lane type then serves every bit depth.
    type Range: Copy;
    fn splat(value: i32) -> Self;
    fn add(self, other: Self) -> Self;
    fn sub(self, other: Self) -> Self;
    /// libaom `half_btf`: `round_shift(w0 * a + w1 * b, bit)`.
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self;
    /// `half_btf` whose second input is a structural zero:
    /// `round_shift(w * a, bit)`.
    fn mul_round(w: i32, a: Self, bit: u32) -> Self;
    /// Full 32-point graph; lane implementations may choose an exact schedule.
    #[inline(always)]
    #[allow(clippy::inline_always)]
    fn idct32(
        input: &[Self; 32],
        output: &mut [Self; 32],
        cospi: &[i32; 64],
        bit: u32,
        range: Self::Range,
    ) {
        super::dct::idct32(input, output, cospi, bit, range);
    }
    /// The add/sub stage clamp (libaom `clamp_value(x, stage_range)`): 16
    /// bits at 8-bit depth.
    fn clamp_stage(self, range: Self::Range) -> Self;

    // The `*_live` forms are what the generated sparse graphs (`dct.rs`, the
    // `_low` graphs generic over `LIVE`) call where an input may be a
    // structural zero: a `false` flag says that input is zero and is not
    // read. The flags are constants after inlining, so each call folds to
    // one operation; the graphs never pass two `false` flags (that result
    // is itself zero and its statement is skipped).

    /// `a + b`, either input possibly zero.
    #[inline(always)]
    #[allow(clippy::inline_always)]
    fn add_live(a: Self, live_a: bool, b: Self, live_b: bool) -> Self {
        match (live_a, live_b) {
            (true, true) => a.add(b),
            (true, false) => a,
            (false, _) => b,
        }
    }

    /// `a - b`, either input possibly zero.
    #[inline(always)]
    #[allow(clippy::inline_always)]
    fn sub_live(a: Self, live_a: bool, b: Self, live_b: bool) -> Self {
        match (live_a, live_b) {
            (true, true) => a.sub(b),
            (true, false) => a,
            (false, _) => Self::splat(0).sub(b),
        }
    }

    /// `half_btf`, either input possibly zero: with one zero input it is
    /// [`Self::mul_round`] of the other, exactly (`w * 0` adds nothing
    /// before the rounding shift).
    #[inline(always)]
    #[allow(clippy::inline_always, clippy::too_many_arguments)]
    fn half_btf_live(
        w0: i32,
        a: Self,
        live_a: bool,
        w1: i32,
        b: Self,
        live_b: bool,
        bit: u32,
    ) -> Self {
        match (live_a, live_b) {
            (true, true) => Self::half_btf(w0, a, w1, b, bit),
            (true, false) => Self::mul_round(w0, a, bit),
            (false, _) => Self::mul_round(w1, b, bit),
        }
    }
}

// Plain `#[inline]`: in unoptimised builds every `inline(always)` wrapper
// level gets its own stack slots at each of the thousands of butterfly sites
// (the scalar 64-point inverse frame grew from 12 KiB to 45 KiB). Optimised
// builds inline these one-instruction forwards anyway.
impl<V: I32Lanes> InverseLanes for V {
    type Range = ();
    #[inline]
    fn splat(value: i32) -> Self {
        V::splat(value)
    }
    #[inline]
    fn add(self, other: Self) -> Self {
        I32Lanes::add(self, other)
    }
    #[inline]
    fn sub(self, other: Self) -> Self {
        I32Lanes::sub(self, other)
    }
    #[inline]
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self {
        V::half_btf(w0, a, w1, b, bit)
    }
    #[inline]
    fn mul_round(w: i32, a: Self, bit: u32) -> Self {
        a.mul_scalar(w).round_shift(bit)
    }
    #[inline]
    fn clamp_stage(self, (): ()) -> Self {
        I32Lanes::clamp16(self)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn av1_policy_matches_original_libaom_inverse8() {
        // Original libaom v3.15.3 av1_idct8, cos_bit=12, stage_range=16.
        // Full i16 inputs exercise clamps that must not become VP9 wrapping.
        let mut state = 17u32;
        let mut hash = nc_common::FNV1A_OFFSET;
        for _ in 0..200 {
            let input = std::array::from_fn(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state & 65535) as i32 - 32768
            });
            let mut output = [0; 8];
            crate::txfm::dct::idct8(&input, &mut output, &crate::txfm::COSPI_12, 12, ());
            for value in output {
                for byte in value.to_le_bytes() {
                    hash = nc_common::fnv1a_step(hash, u64::from(byte));
                }
            }
        }
        assert_eq!(hash, 0x4d22_0565_b03a_1ed4);
    }
}
