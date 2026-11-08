//! SIMD128 byte lanes for the shared VP9 edge-filter schedule.

use super::{Bytes, Words};
use crate::{Vp9FilterLimits, Vp9FilterWidth};
use core::arch::wasm32::{
    i8x16_add_sat, i8x16_bitmask, i8x16_eq, i8x16_shr, i8x16_shuffle, i8x16_sub_sat, i16x8_add,
    i16x8_extend_low_u8x16, i16x8_shr, i16x8_splat, i16x8_sub, u8x16_add_sat, u8x16_max,
    u8x16_narrow_i16x8, u8x16_shr, u8x16_splat, u8x16_sub_sat, v128, v128_and, v128_load64_zero,
    v128_store64_lane, v128_xor,
};
#[derive(Clone, Copy)]
struct B(v128);
#[derive(Clone, Copy)]
struct W(v128);
impl Bytes for B {
    type W = W;
    #[inline(always)]
    fn splat(v: u8) -> Self {
        Self(u8x16_splat(v))
    }
    #[inline(always)]
    unsafe fn load(p: *const u8) -> Self {
        // SAFETY: the caller provides eight readable bytes and enables the ISA.
        unsafe { Self(v128_load64_zero(p.cast())) }
    }
    #[inline(always)]
    unsafe fn store(self, p: *mut u8) {
        // SAFETY: the caller provides eight writable bytes and enables the ISA.
        unsafe {
            v128_store64_lane::<0>(self.0, p.cast());
        }
    }
    #[inline(always)]
    fn max(self, b: Self) -> Self {
        Self(u8x16_max(self.0, b.0))
    }
    #[inline(always)]
    fn sub_sat(self, b: Self) -> Self {
        Self(u8x16_sub_sat(self.0, b.0))
    }
    #[inline(always)]
    fn add_sat(self, b: Self) -> Self {
        Self(u8x16_add_sat(self.0, b.0))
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
    fn and(self, b: Self) -> Self {
        Self(v128_and(self.0, b.0))
    }
    #[inline(always)]
    fn xor(self, b: Self) -> Self {
        Self(v128_xor(self.0, b.0))
    }
    #[inline(always)]
    fn eq(self, b: Self) -> Self {
        Self(i8x16_eq(self.0, b.0))
    }
    #[inline(always)]
    fn shr<const N: i32>(self) -> Self {
        Self(u8x16_shr(self.0, N as u32))
    }
    #[inline(always)]
    fn signed_shr<const N: i32>(self) -> Self {
        Self(i8x16_shr(self.0, N as u32))
    }
    #[inline(always)]
    fn zip_lo(self, b: Self) -> Self {
        Self(i8x16_shuffle::<
            0,
            16,
            1,
            17,
            2,
            18,
            3,
            19,
            8,
            8,
            8,
            8,
            8,
            8,
            8,
            8,
        >(self.0, b.0))
    }
    #[inline(always)]
    fn zip_hi(self, b: Self) -> Self {
        Self(i8x16_shuffle::<
            4,
            20,
            5,
            21,
            6,
            22,
            7,
            23,
            8,
            8,
            8,
            8,
            8,
            8,
            8,
            8,
        >(self.0, b.0))
    }
    #[inline(always)]
    fn any(self) -> bool {
        i8x16_bitmask(self.0) & 255 != 0
    }
    #[inline(always)]
    fn widen(self) -> W {
        W(i16x8_extend_low_u8x16(self.0))
    }
    #[inline(always)]
    fn narrow(v: W) -> Self {
        Self(u8x16_narrow_i16x8(v.0, v.0))
    }
}
impl Words for W {
    #[inline(always)]
    fn splat(v: i16) -> Self {
        Self(i16x8_splat(v))
    }
    #[inline(always)]
    fn add(self, b: Self) -> Self {
        Self(i16x8_add(self.0, b.0))
    }
    #[inline(always)]
    fn sub(self, b: Self) -> Self {
        Self(i16x8_sub(self.0, b.0))
    }
    #[inline(always)]
    fn shr<const N: i32>(self) -> Self {
        Self(i16x8_shr(self.0, N as u32))
    }
}
#[target_feature(enable = "simd128")]
pub(crate) unsafe fn filter(
    data: &mut [u8],
    edge: usize,
    step: usize,
    along: usize,
    lines: usize,
    width: Vp9FilterWidth,
    limits: Vp9FilterLimits,
) {
    // SAFETY: dispatch validated the full footprint and this function enables the ISA.
    unsafe {
        match width {
            Vp9FilterWidth::Four => {
                super::run::<B, 4>(data, edge, step, along, lines, width, limits);
            }
            Vp9FilterWidth::Eight => {
                super::run::<B, 8>(data, edge, step, along, lines, width, limits);
            }
            Vp9FilterWidth::Sixteen => {
                super::run::<B, 16>(data, edge, step, along, lines, width, limits);
            }
        }
    }
}
