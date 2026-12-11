//! Four independent blocks per ordinary SIMD128 vector, with contiguous
//! loads and byte/dword shuffles matching the native statistics graph.

#![allow(
    clippy::inline_always,
    reason = "ISA primitives and the shared graph must inline into their target-feature wrapper"
)]

use super::generic::{self, Lanes};
use super::{AnalysisBlock, BlockSads, Moments};
use core::arch::wasm32::{
    i32x4_add, i32x4_mul, i32x4_shl, i32x4_shuffle, i32x4_splat, i32x4_sub,
    u32x4_load_extend_u16x4, u32x4_shr, v128, v128_load, v128_store,
};

#[derive(Clone, Copy)]
struct Wasm(v128);

impl Lanes for Wasm {
    const LANES: usize = 4;
    #[inline(always)]
    fn splat(value: i32) -> Self {
        Self(i32x4_splat(value))
    }
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        Self(i32x4_add(self.0, other.0))
    }
    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        Self(i32x4_sub(self.0, other.0))
    }
    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        Self(i32x4_mul(self.0, other.0))
    }
    #[inline(always)]
    fn shr6(self) -> Self {
        Self(u32x4_shr(self.0, 6))
    }
    #[inline(always)]
    fn shl16(self) -> Self {
        Self(i32x4_shl(self.0, 16))
    }
    #[inline(always)]
    unsafe fn store_records(header: Self, spread: Self, out: *mut AnalysisBlock) {
        // SAFETY: each store covers two complete eight-byte records.
        unsafe {
            v128_store(out.cast(), i32x4_shuffle::<0, 4, 1, 5>(header.0, spread.0));
            v128_store(
                out.add(2).cast(),
                i32x4_shuffle::<2, 6, 3, 7>(header.0, spread.0),
            );
        }
    }
    #[inline(always)]
    unsafe fn moments(src: *const Moments) -> (Self, Self) {
        // SAFETY: a complete batch of four repr(C) moment pairs.
        unsafe {
            let low = v128_load(src.cast());
            let high = v128_load(src.add(2).cast());
            (
                Self(i32x4_shuffle::<0, 2, 4, 6>(low, high)),
                Self(i32x4_shuffle::<1, 3, 5, 7>(low, high)),
            )
        }
    }
    #[inline(always)]
    unsafe fn block_sads(sads: *const u16) -> Self {
        // SAFETY: a complete batch of four block SADs.
        unsafe { Self(u32x4_load_extend_u16x4(sads)) }
    }
}

#[target_feature(enable = "simd128")]
pub(super) unsafe fn stats(m: &[Moments], luma: Option<BlockSads<'_>>, out: &mut [AnalysisBlock]) {
    // SAFETY: only compiled with SIMD128 and the caller checks row extents.
    unsafe { generic::run::<Wasm>(m, luma, out) }
}
