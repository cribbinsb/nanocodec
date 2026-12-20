//! SAO's byte operations ([`Bytes`]) on the NEON byte lanes; scheduling and
//! scalar tails are shared (`sao::bytes`).
#![allow(clippy::inline_always)]
use super::bytes::Bytes;
use crate::simd::neon::U8x16;
use core::arch::aarch64::{vcgtq_u8, vld1q_u8, vqtbl1q_u8};

impl Bytes for U8x16 {
    #[inline(always)]
    fn gt(self, b: Self) -> Self {
        // SAFETY: inlined only into the corresponding target-feature entry.
        unsafe { Self(vcgtq_u8(self.0, b.0)) }
    }
    #[inline(always)]
    fn table(values: [u8; 16]) -> Self {
        // SAFETY: the NEON entry is active, and the table is a full 16 bytes.
        unsafe { Self(vld1q_u8(values.as_ptr())) }
    }
    #[inline(always)]
    fn lookup(self, table: Self) -> Self {
        // SAFETY: inlined into the NEON entry.
        unsafe { Self(vqtbl1q_u8(table.0, self.0)) }
    }
}
