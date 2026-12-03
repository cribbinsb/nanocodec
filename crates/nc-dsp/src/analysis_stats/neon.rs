//! Four independent blocks per NEON vector; structure loads deinterleave
//! moments, and widening loads take the block SADs, directly from their
//! existing row buffers.

#![allow(
    clippy::inline_always,
    reason = "ISA primitives and the shared graph must inline into their target-feature wrapper"
)]

use super::generic::{self, Lanes};
use super::{AnalysisBlock, BlockSads, Moments};
use core::arch::aarch64::{
    int32x4_t, int32x4x2_t, vaddq_s32, vdupq_n_s32, vld1_u16, vld2q_u32, vmovl_u16, vmulq_s32,
    vreinterpretq_s32_u32, vshlq_n_s32, vshrq_n_s32, vst2q_s32, vsubq_s32,
};

#[derive(Clone, Copy)]
struct Neon(int32x4_t);

impl Lanes for Neon {
    const LANES: usize = 4;
    #[inline(always)]
    fn splat(value: i32) -> Self {
        // SAFETY: AArch64 NEON, reached only from its wrapper.
        Self(unsafe { vdupq_n_s32(value) })
    }
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: AArch64 NEON, reached only from its wrapper.
        Self(unsafe { vaddq_s32(self.0, other.0) })
    }
    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: AArch64 NEON, reached only from its wrapper.
        Self(unsafe { vsubq_s32(self.0, other.0) })
    }
    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        // SAFETY: AArch64 NEON, reached only from its wrapper.
        Self(unsafe { vmulq_s32(self.0, other.0) })
    }
    #[inline(always)]
    fn shr6(self) -> Self {
        // SAFETY: AArch64 NEON; all shifted values are nonnegative.
        Self(unsafe { vshrq_n_s32::<6>(self.0) })
    }
    #[inline(always)]
    fn shl16(self) -> Self {
        // SAFETY: only instantiated inside the matching feature wrapper.
        Self(unsafe { vshlq_n_s32::<16>(self.0) })
    }
    #[inline(always)]
    unsafe fn store_records(header: Self, spread: Self, out: *mut AnalysisBlock) {
        // SAFETY: the structure store covers four full eight-byte records.
        unsafe { vst2q_s32(out.cast(), int32x4x2_t(header.0, spread.0)) }
    }
    #[inline(always)]
    unsafe fn moments(src: *const Moments) -> (Self, Self) {
        // SAFETY: a complete batch of four repr(C) u32 moment pairs.
        unsafe {
            let m = vld2q_u32(src.cast());
            (
                Self(vreinterpretq_s32_u32(m.0)),
                Self(vreinterpretq_s32_u32(m.1)),
            )
        }
    }
    #[inline(always)]
    unsafe fn block_sads(sads: *const u16) -> Self {
        // SAFETY: a complete batch of four block SADs.
        unsafe { Self(vreinterpretq_s32_u32(vmovl_u16(vld1_u16(sads)))) }
    }
}

#[target_feature(enable = "neon")]
pub(super) unsafe fn stats(m: &[Moments], luma: Option<BlockSads<'_>>, out: &mut [AnalysisBlock]) {
    // SAFETY: the table validates NEON and the caller checks row extents.
    unsafe { generic::run::<Neon>(m, luma, out) }
}
