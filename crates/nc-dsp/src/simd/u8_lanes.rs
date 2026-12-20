//! Byte lanes: the one `u8` vector abstraction of the byte-domain kernels,
//! the loop filters' packed bytes (`deblock::bytes`), H.264's byte-lane
//! deblocking (`deblock::h264_bytes`) and SAO's byte apply (`sao::bytes`).
//!
//! [`U8Lanes`] holds the lane-wise operations those families share, each
//! written once per register type. A family adds only what depends on its
//! own layout or arithmetic, in an extension trait over [`U8Lanes`]: group
//! loads and stores, widening, transposes, filter sums. The register types
//! live with their ISA: `simd::avx2::{U8x16, U8x32}`, `simd::avx512_u8::U8x64`,
//! `simd::neon::{U8x8, U8x16}` and `simd::simd128::U8x16`.
//!
//! # Layouts
//!
//! A register type's `LAYOUT` parameter says which of its bytes are lanes:
//! [`layout::FULL`], every byte; [`layout::HALVES`], the low eight bytes of
//! each 128-bit lane (one eight-line loop-filter group per 128 bits, which
//! byte unpacks widen in place). Lane-wise operations do not depend on it:
//! it lets a family implement its memory and widening operations
//! differently for the same register. Bytes outside the lanes hold
//! unspecified values.
//!
//! # Soundness
//!
//! Unlike the other lane traits, the memory operations take raw pointers,
//! since the loop filters address both sides of an edge across a stride:
//! they are `unsafe fn`s whose callers guarantee the bytes. The ISA
//! precondition is the `simd` module's: these methods are only called from
//! kernels running under the register type's `#[target_feature]`.

/// The `LAYOUT` parameter of the byte register types (see the module docs;
/// NEON has a register type per width instead).
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
pub(crate) mod layout {
    /// Every byte is a lane.
    pub(crate) const FULL: u8 = 0;
    /// The low eight bytes of each 128-bit lane are lanes.
    pub(crate) const HALVES: u8 = 1;
}

/// A vector of `LANES` unsigned bytes. Masks are all ones or zero per lane.
pub(crate) trait U8Lanes: Copy {
    /// Bytes per register.
    const LANES: usize;
    /// Every lane `v`.
    fn splat(v: u8) -> Self;
    /// The `LANES` bytes at `p`.
    ///
    /// # Safety
    ///
    /// `p` points to `LANES` readable bytes; the ISA is enabled.
    unsafe fn load(p: *const u8) -> Self;
    /// Store all `LANES` bytes at `p`.
    ///
    /// # Safety
    ///
    /// `p` points to `LANES` writable bytes; the ISA is enabled.
    unsafe fn store(self, p: *mut u8);
    fn and(self, b: Self) -> Self;
    fn or(self, b: Self) -> Self;
    fn xor(self, b: Self) -> Self;
    /// `self & !b`.
    fn and_not(self, b: Self) -> Self;
    /// Per lane, `if_set` where the mask `self` is set, else `if_clear`.
    fn select(self, if_set: Self, if_clear: Self) -> Self;
    /// Mask of `self == b`.
    fn eq(self, b: Self) -> Self;
    /// Unsigned maximum.
    fn max(self, b: Self) -> Self;
    /// Unsigned minimum.
    fn min(self, b: Self) -> Self;
    /// Wrapping `self + b`.
    fn add(self, b: Self) -> Self;
    /// Wrapping `self − b`.
    fn sub(self, b: Self) -> Self;
    /// Unsigned saturating `self + b`.
    fn add_sat(self, b: Self) -> Self;
    /// Unsigned saturating `self − b`.
    fn sub_sat(self, b: Self) -> Self;
    /// Signed (`i8`) saturating `self + b`.
    fn signed_add(self, b: Self) -> Self;
    /// Signed (`i8`) saturating `self − b`.
    fn signed_sub(self, b: Self) -> Self;
    /// Signed (`i8`) maximum.
    fn signed_max(self, b: Self) -> Self;
    /// Signed (`i8`) minimum.
    fn signed_min(self, b: Self) -> Self;
    /// `(self + b + 1) >> 1`.
    fn avg_round(self, b: Self) -> Self;
    /// `|self − b|`: of the two saturating differences one is zero. NEON
    /// overrides it with its single absolute-difference instruction.
    #[allow(clippy::inline_always)] // a kernel building block, as the impls
    #[inline(always)]
    fn abs_diff(self, b: Self) -> Self {
        self.sub_sat(b).or(b.sub_sat(self))
    }
    /// Logical right shift of every byte by `N` (0..=7).
    fn shr<const N: i32>(self) -> Self;
}
