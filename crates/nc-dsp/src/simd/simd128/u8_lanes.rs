//! SIMD128 byte lanes ([`U8Lanes`]): [`U8x16`]. Byte shifts are a masked
//! 16-bit shift, which V8 lowers to two instructions where its byte shift
//! widens to six.

use super::super::{U8Lanes, layout};
use core::arch::wasm32::{
    i8x16_add_sat, i8x16_eq, i8x16_max, i8x16_min, i8x16_sub_sat, u8x16_add, u8x16_add_sat,
    u8x16_avgr, u8x16_max, u8x16_min, u8x16_splat, u8x16_sub, u8x16_sub_sat, u16x8_shr, v128,
    v128_and, v128_andnot, v128_bitselect, v128_load, v128_or, v128_store, v128_xor,
};

/// Sixteen byte lanes, laid out as `LAYOUT` (`simd::layout`).
#[derive(Clone, Copy)]
pub(crate) struct U8x16<const LAYOUT: u8 = { layout::FULL }>(pub(crate) v128);

#[allow(clippy::inline_always)] // lane operations inline into the kernels
impl<const LAYOUT: u8> U8Lanes for U8x16<LAYOUT> {
    const LANES: usize = 16;
    #[inline(always)]
    fn splat(v: u8) -> Self {
        Self(u8x16_splat(v))
    }
    #[inline(always)]
    unsafe fn load(p: *const u8) -> Self {
        // SAFETY: the caller provides sixteen readable bytes.
        unsafe { Self(v128_load(p.cast())) }
    }
    #[inline(always)]
    unsafe fn store(self, p: *mut u8) {
        // SAFETY: the caller provides sixteen writable bytes.
        unsafe { v128_store(p.cast(), self.0) }
    }
    #[inline(always)]
    fn and(self, b: Self) -> Self {
        Self(v128_and(self.0, b.0))
    }
    #[inline(always)]
    fn or(self, b: Self) -> Self {
        Self(v128_or(self.0, b.0))
    }
    #[inline(always)]
    fn xor(self, b: Self) -> Self {
        Self(v128_xor(self.0, b.0))
    }
    #[inline(always)]
    fn and_not(self, b: Self) -> Self {
        Self(v128_andnot(self.0, b.0))
    }
    #[inline(always)]
    fn select(self, if_set: Self, if_clear: Self) -> Self {
        Self(v128_bitselect(if_set.0, if_clear.0, self.0))
    }
    #[inline(always)]
    fn eq(self, b: Self) -> Self {
        Self(i8x16_eq(self.0, b.0))
    }
    #[inline(always)]
    fn max(self, b: Self) -> Self {
        Self(u8x16_max(self.0, b.0))
    }
    #[inline(always)]
    fn min(self, b: Self) -> Self {
        Self(u8x16_min(self.0, b.0))
    }
    #[inline(always)]
    fn add(self, b: Self) -> Self {
        Self(u8x16_add(self.0, b.0))
    }
    #[inline(always)]
    fn sub(self, b: Self) -> Self {
        Self(u8x16_sub(self.0, b.0))
    }
    #[inline(always)]
    fn add_sat(self, b: Self) -> Self {
        Self(u8x16_add_sat(self.0, b.0))
    }
    #[inline(always)]
    fn sub_sat(self, b: Self) -> Self {
        Self(u8x16_sub_sat(self.0, b.0))
    }
    #[inline(always)]
    fn signed_add(self, b: Self) -> Self {
        Self(i8x16_add_sat(self.0, b.0))
    }
    #[inline(always)]
    fn signed_sub(self, b: Self) -> Self {
        Self(i8x16_sub_sat(self.0, b.0))
    }
    #[inline(always)]
    fn signed_max(self, b: Self) -> Self {
        Self(i8x16_max(self.0, b.0))
    }
    #[inline(always)]
    fn signed_min(self, b: Self) -> Self {
        Self(i8x16_min(self.0, b.0))
    }
    #[inline(always)]
    fn avg_round(self, b: Self) -> Self {
        Self(u8x16_avgr(self.0, b.0))
    }
    #[inline(always)]
    fn shr<const N: i32>(self) -> Self {
        Self(v128_and(
            u16x8_shr(self.0, N as u32),
            u8x16_splat(u8::MAX >> N),
        ))
    }
}
