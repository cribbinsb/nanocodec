//! NEON byte lanes ([`U8Lanes`]): 64-bit [`U8x8`] and 128-bit [`U8x16`],
//! written once over each width's intrinsic names (`d`, `q`). NEON has
//! every byte operation natively, including the absolute difference
//! (`uabd`) and byte shifts, so no layout changes an implementation.

use super::super::U8Lanes;
use core::arch::aarch64::{uint8x8_t, uint8x16_t};

/// Eight byte lanes in a 64-bit register.
#[derive(Clone, Copy)]
pub(crate) struct U8x8(pub(crate) uint8x8_t);

/// Sixteen byte lanes in a 128-bit register.
#[derive(Clone, Copy)]
pub(crate) struct U8x16(pub(crate) uint8x16_t);

/// [`U8Lanes`] over one width's intrinsics. The signed saturating forms
/// reinterpret their bytes as `i8` and back (no instruction).
macro_rules! neon_u8_lanes {
    ($ty:ident, $reg:ty, $to_signed:ident, $to_unsigned:ident, {
        $splat:ident, $load:ident, $store:ident, $and:ident, $or:ident, $xor:ident,
        $bic:ident, $bsl:ident, $eq:ident, $max:ident, $min:ident, $add:ident, $sub:ident,
        $qadd:ident, $qsub:ident, $qadd_s:ident, $qsub_s:ident, $max_s:ident, $min_s:ident,
        $rhadd:ident, $abd:ident,
        $shr:ident $(,)?
    }) => {
        // SAFETY (every intrinsic below): NEON is baseline on AArch64 and
        // the kernels using these lanes enable it; register-only intrinsics
        // have no further precondition, and memory ones state theirs.
        #[allow(clippy::inline_always)] // lane operations inline into the kernels
        impl U8Lanes for $ty {
            const LANES: usize = core::mem::size_of::<$reg>();
            #[inline(always)]
            fn splat(v: u8) -> Self {
                // SAFETY: register-only (see above).
                unsafe { Self(core::arch::aarch64::$splat(v)) }
            }
            #[inline(always)]
            unsafe fn load(p: *const u8) -> Self {
                // SAFETY: the caller provides `LANES` readable bytes.
                unsafe { Self(core::arch::aarch64::$load(p)) }
            }
            #[inline(always)]
            unsafe fn store(self, p: *mut u8) {
                // SAFETY: the caller provides `LANES` writable bytes.
                unsafe { core::arch::aarch64::$store(p, self.0) }
            }
            #[inline(always)]
            fn and(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self(core::arch::aarch64::$and(self.0, b.0)) }
            }
            #[inline(always)]
            fn or(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self(core::arch::aarch64::$or(self.0, b.0)) }
            }
            #[inline(always)]
            fn xor(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self(core::arch::aarch64::$xor(self.0, b.0)) }
            }
            #[inline(always)]
            fn and_not(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self(core::arch::aarch64::$bic(self.0, b.0)) }
            }
            #[inline(always)]
            fn select(self, if_set: Self, if_clear: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self(core::arch::aarch64::$bsl(self.0, if_set.0, if_clear.0)) }
            }
            #[inline(always)]
            fn eq(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self(core::arch::aarch64::$eq(self.0, b.0)) }
            }
            #[inline(always)]
            fn max(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self(core::arch::aarch64::$max(self.0, b.0)) }
            }
            #[inline(always)]
            fn min(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self(core::arch::aarch64::$min(self.0, b.0)) }
            }
            #[inline(always)]
            fn add(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self(core::arch::aarch64::$add(self.0, b.0)) }
            }
            #[inline(always)]
            fn sub(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self(core::arch::aarch64::$sub(self.0, b.0)) }
            }
            #[inline(always)]
            fn add_sat(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self(core::arch::aarch64::$qadd(self.0, b.0)) }
            }
            #[inline(always)]
            fn sub_sat(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self(core::arch::aarch64::$qsub(self.0, b.0)) }
            }
            #[inline(always)]
            fn signed_add(self, b: Self) -> Self {
                use core::arch::aarch64::{$qadd_s, $to_signed, $to_unsigned};
                // SAFETY: register-only.
                unsafe { Self($to_unsigned($qadd_s($to_signed(self.0), $to_signed(b.0)))) }
            }
            #[inline(always)]
            fn signed_sub(self, b: Self) -> Self {
                use core::arch::aarch64::{$qsub_s, $to_signed, $to_unsigned};
                // SAFETY: register-only.
                unsafe { Self($to_unsigned($qsub_s($to_signed(self.0), $to_signed(b.0)))) }
            }
            #[inline(always)]
            fn signed_max(self, b: Self) -> Self {
                use core::arch::aarch64::{$max_s, $to_signed, $to_unsigned};
                // SAFETY: register-only.
                unsafe { Self($to_unsigned($max_s($to_signed(self.0), $to_signed(b.0)))) }
            }
            #[inline(always)]
            fn signed_min(self, b: Self) -> Self {
                use core::arch::aarch64::{$min_s, $to_signed, $to_unsigned};
                // SAFETY: register-only.
                unsafe { Self($to_unsigned($min_s($to_signed(self.0), $to_signed(b.0)))) }
            }
            #[inline(always)]
            fn avg_round(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self(core::arch::aarch64::$rhadd(self.0, b.0)) }
            }
            #[inline(always)]
            fn abs_diff(self, b: Self) -> Self {
                // SAFETY: register-only.
                unsafe { Self(core::arch::aarch64::$abd(self.0, b.0)) }
            }
            #[inline(always)]
            fn shr<const N: i32>(self) -> Self {
                // SAFETY: register-only.
                unsafe { Self(core::arch::aarch64::$shr::<N>(self.0)) }
            }
        }
    };
}

neon_u8_lanes!(U8x8, uint8x8_t, vreinterpret_s8_u8, vreinterpret_u8_s8, {
    vdup_n_u8, vld1_u8, vst1_u8, vand_u8, vorr_u8, veor_u8, vbic_u8, vbsl_u8, vceq_u8,
    vmax_u8, vmin_u8, vadd_u8, vsub_u8, vqadd_u8, vqsub_u8, vqadd_s8, vqsub_s8, vmax_s8, vmin_s8, vrhadd_u8,
    vabd_u8, vshr_n_u8,
});
neon_u8_lanes!(U8x16, uint8x16_t, vreinterpretq_s8_u8, vreinterpretq_u8_s8, {
    vdupq_n_u8, vld1q_u8, vst1q_u8, vandq_u8, vorrq_u8, veorq_u8, vbicq_u8, vbslq_u8, vceqq_u8,
    vmaxq_u8, vminq_u8, vaddq_u8, vsubq_u8, vqaddq_u8, vqsubq_u8, vqaddq_s8, vqsubq_s8, vmaxq_s8, vminq_s8,
    vrhaddq_u8,
    vabdq_u8, vshrq_n_u8,
});
