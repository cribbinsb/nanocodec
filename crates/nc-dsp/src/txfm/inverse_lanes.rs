//! Minimal inverse-butterfly operations: what the generated inverse DCT
//! graphs (`dct.rs`) need from a lane type. Every [`I32Lanes`] type provides
//! them with libaom's exact 32-bit arithmetic; the guarded NEON inverse
//! (`neon_inverse.rs`) provides them on 16-bit lanes for blocks whose input
//! L1 norm proves that no stage leaves the 16-bit range.

use crate::simd::I32Lanes;

/// Largest input L1 norm (sum of absolute values of one 1-D transform's
/// inputs) for which every node of the 32- and 64-point inverse graphs, and
/// every equal-weight pre-add of the 16-bit `half_btf`, fits `i16`. Then
/// every 8-bit stage clamp is the identity and wrapping 16-bit arithmetic is
/// exact. An integer-overflow envelope, not an RD control: the
/// outward-rounded interval test in `range_probe` checks every stage.
#[cfg(any(target_arch = "aarch64", test))]
pub(super) const NARROW_INVERSE_L1_LIMIT: u16 = 23_000;

pub(crate) trait InverseLanes: Copy {
    fn splat(value: i32) -> Self;
    fn add(self, other: Self) -> Self;
    fn sub(self, other: Self) -> Self;
    /// libaom `half_btf`: `round_shift(w0 * a + w1 * b, bit)`.
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self;
    /// `half_btf` whose second input is a structural zero:
    /// `round_shift(w * a, bit)`.
    fn mul_round(w: i32, a: Self, bit: u32) -> Self;
    /// Clamp to the 8-bit stage range (16 bits).
    fn clamp16(self) -> Self;
}

// Plain `#[inline]`: in unoptimised builds every `inline(always)` wrapper
// level gets its own stack slots at each of the thousands of butterfly sites
// (the scalar 64-point inverse frame grew from 12 KiB to 45 KiB). Optimised
// builds inline these one-instruction forwards anyway.
impl<V: I32Lanes> InverseLanes for V {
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
    fn clamp16(self) -> Self {
        I32Lanes::clamp16(self)
    }
}
