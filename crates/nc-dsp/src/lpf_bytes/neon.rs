//! NEON byte and word lanes of the packed loop filters (`lpf_bytes`).

use super::{Bytes, Words};
use core::arch::aarch64::{
    int16x8_t, uint8x8_t, vaddq_s16, vand_u8, vceq_u8, vdup_n_u8, vdupq_n_s16, veor_u8, vld1_u8,
    vmax_u8, vmaxv_u8, vmovl_u8, vqadd_s8, vqadd_u8, vqmovun_s16, vqsub_s8, vqsub_u8,
    vreinterpret_s8_u8, vreinterpret_u8_s8, vreinterpretq_s16_u16, vshr_n_s8, vshr_n_u8,
    vshrq_n_s16, vst1_u8, vsubq_s16, vzip1_u8, vzip2_u8,
};
#[derive(Clone, Copy)]
pub(crate) struct B(uint8x8_t);
#[derive(Clone, Copy)]
pub(crate) struct W(int16x8_t);
impl Bytes for B {
    type W = W;
    #[inline(always)]
    fn splat(v: u8) -> Self {
        // SAFETY: the ISA entry point enables these instructions.
        unsafe { Self(vdup_n_u8(v)) }
    }
    #[inline(always)]
    unsafe fn load(p: *const u8) -> Self {
        // SAFETY: the caller provides eight readable bytes and enables the ISA.
        unsafe { Self(vld1_u8(p)) }
    }
    #[inline(always)]
    unsafe fn store(self, p: *mut u8) {
        // SAFETY: the caller provides eight writable bytes and enables the ISA.
        unsafe {
            vst1_u8(p, self.0);
        }
    }
    #[inline(always)]
    fn max(self, b: Self) -> Self {
        // SAFETY: the ISA entry point enables these instructions.
        unsafe { Self(vmax_u8(self.0, b.0)) }
    }
    #[inline(always)]
    fn sub_sat(self, b: Self) -> Self {
        // SAFETY: the ISA entry point enables these instructions.
        unsafe { Self(vqsub_u8(self.0, b.0)) }
    }
    #[inline(always)]
    fn add_sat(self, b: Self) -> Self {
        // SAFETY: the ISA entry point enables these instructions.
        unsafe { Self(vqadd_u8(self.0, b.0)) }
    }
    #[inline(always)]
    fn signed_add(self, b: Self) -> Self {
        // SAFETY: the ISA entry point enables these instructions.
        unsafe {
            Self(vreinterpret_u8_s8(vqadd_s8(
                vreinterpret_s8_u8(self.0),
                vreinterpret_s8_u8(b.0),
            )))
        }
    }
    #[inline(always)]
    fn signed_sub(self, b: Self) -> Self {
        // SAFETY: the ISA entry point enables these instructions.
        unsafe {
            Self(vreinterpret_u8_s8(vqsub_s8(
                vreinterpret_s8_u8(self.0),
                vreinterpret_s8_u8(b.0),
            )))
        }
    }
    #[inline(always)]
    fn and(self, b: Self) -> Self {
        // SAFETY: the ISA entry point enables these instructions.
        unsafe { Self(vand_u8(self.0, b.0)) }
    }
    #[inline(always)]
    fn xor(self, b: Self) -> Self {
        // SAFETY: the ISA entry point enables these instructions.
        unsafe { Self(veor_u8(self.0, b.0)) }
    }
    #[inline(always)]
    fn eq(self, b: Self) -> Self {
        // SAFETY: the ISA entry point enables these instructions.
        unsafe { Self(vceq_u8(self.0, b.0)) }
    }
    #[inline(always)]
    fn shr<const N: i32>(self) -> Self {
        // SAFETY: the ISA entry point enables these instructions.
        unsafe { Self(vshr_n_u8::<N>(self.0)) }
    }
    #[inline(always)]
    fn signed_shr<const N: i32>(self) -> Self {
        // SAFETY: the ISA entry point enables these instructions.
        unsafe {
            Self(vreinterpret_u8_s8(vshr_n_s8::<N>(vreinterpret_s8_u8(
                self.0,
            ))))
        }
    }
    #[inline(always)]
    fn zip_lo(self, b: Self) -> Self {
        // SAFETY: the ISA entry point enables these instructions.
        unsafe { Self(vzip1_u8(self.0, b.0)) }
    }
    #[inline(always)]
    fn zip_hi(self, b: Self) -> Self {
        // SAFETY: the ISA entry point enables these instructions.
        unsafe { Self(vzip2_u8(self.0, b.0)) }
    }
    #[inline(always)]
    fn any(self) -> bool {
        // SAFETY: the ISA entry point enables these instructions.
        unsafe { vmaxv_u8(self.0) != 0 }
    }
    #[inline(always)]
    fn widen(self) -> W {
        // SAFETY: the ISA entry point enables these instructions.
        unsafe { W(vreinterpretq_s16_u16(vmovl_u8(self.0))) }
    }
    #[inline(always)]
    fn narrow(v: W) -> Self {
        // SAFETY: the ISA entry point enables these instructions.
        unsafe { Self(vqmovun_s16(v.0)) }
    }
}
impl Words for W {
    #[inline(always)]
    fn splat(v: i16) -> Self {
        // SAFETY: only reached through the ISA entry point.
        unsafe { Self(vdupq_n_s16(v)) }
    }
    #[inline(always)]
    fn add(self, b: Self) -> Self {
        // SAFETY: only reached through the ISA entry point.
        unsafe { Self(vaddq_s16(self.0, b.0)) }
    }
    #[inline(always)]
    fn sub(self, b: Self) -> Self {
        // SAFETY: only reached through the ISA entry point.
        unsafe { Self(vsubq_s16(self.0, b.0)) }
    }
    #[inline(always)]
    fn shr<const N: i32>(self) -> Self {
        // SAFETY: only reached through the ISA entry point.
        unsafe { Self(vshrq_n_s16::<N>(self.0)) }
    }
}
