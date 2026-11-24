//! Fixed-size SVE2 operations on the low 128 bits of each register.
//! These lane-local operations are valid at any supported SVE vector length.
//!
//! Rust 1.90 exposes ASIMD registers. The SVE2 operations use assembly. A
//! scoped assembler alias maps each allocator-selected v register to its
//! corresponding z register. The wrapper ABI uses fixed-size Rust SIMD types.

#![allow(
    clippy::inline_always,
    reason = "These operations stay in their caller's ISA context."
)]

use core::arch::aarch64::{int16x8_t, int32x4_t, uint32x4_t};
use core::arch::asm;

macro_rules! aliases {
    ($($reg:ident),+ $(,)?) => {
        concat!(
            ".arch_extension sve2\n",
            ".irp i,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31\n",
            $(concat!(".ifc v\\i,{", stringify!($reg), ":v}\n",
                      "nc_sve_", stringify!($reg), " .req z\\i\n.endif\n"),)+
            ".endr",
        )
    };
}

macro_rules! unalias {
    ($($reg:ident),+ $(,)?) => {
        concat!($(concat!(".unreq nc_sve_", stringify!($reg), "\n"),)+)
    };
}

/// High halves of four unsigned 32×32 products.
///
/// # Safety
/// The CPU and operating system must support SVE2.
#[inline(always)]
pub(crate) unsafe fn mul_high(left: uint32x4_t, right: uint32x4_t) -> uint32x4_t {
    let out;
    // SAFETY: one register-only SVE2 instruction, with no cross-lane effects.
    unsafe {
        asm!(
            aliases!(out, left, right),
            "umulh nc_sve_out.s, nc_sve_left.s, nc_sve_right.s",
            unalias!(out, left, right),
            out = lateout(vreg) out, left = in(vreg) left, right = in(vreg) right,
            options(pure, nomem, nostack, preserves_flags),
        );
    }
    out
}

/// Add each group of four squared 16-bit differences to a 64-bit sum.
///
/// # Safety
/// The CPU and operating system must support SVE2. The accumulators and
/// their updated values fit in 32 bits each, with the high words zero.
#[inline(always)]
pub(crate) unsafe fn add_squares(mut sum: int32x4_t, diff: int16x8_t) -> int32x4_t {
    // SAFETY: SDOT groups four adjacent lanes without crossing 128 bits.
    unsafe {
        asm!(
            aliases!(sum, diff),
            "sdot nc_sve_sum.d, nc_sve_diff.h, nc_sve_diff.h",
            unalias!(sum, diff),
            sum = inout(vreg) sum, diff = in(vreg) diff,
            options(pure, nomem, nostack, preserves_flags),
        );
    }
    sum
}

/// Widen, multiply-accumulate and round 8 signed halfword rotations.
/// SVE2's adjacent-lane narrowing mirrors its even/odd widening.
///
/// # Safety
/// The CPU and operating system must support SVE2. The rounded results
/// must fit in an i16.
#[inline(always)]
pub(crate) unsafe fn rotate<const BITS: u32>(
    a: int16x8_t,
    b: int16x8_t,
    w0: int16x8_t,
    w1: int16x8_t,
) -> int16x8_t {
    let out;
    // SAFETY: four widening products, then rounding and narrowing each pair.
    unsafe {
        asm!(
            aliases!(out, even, odd, a, b, w0, w1),
            "smullb nc_sve_even.s, nc_sve_a.h, nc_sve_w0.h",
            "smullt nc_sve_odd.s, nc_sve_a.h, nc_sve_w0.h",
            "smlalb nc_sve_even.s, nc_sve_b.h, nc_sve_w1.h",
            "smlalt nc_sve_odd.s, nc_sve_b.h, nc_sve_w1.h",
            "rshrnb nc_sve_out.h, nc_sve_even.s, #{bits}",
            "rshrnt nc_sve_out.h, nc_sve_odd.s, #{bits}",
            unalias!(out, even, odd, a, b, w0, w1),
            bits = const BITS,
            out = lateout(vreg) out, even = out(vreg) _, odd = out(vreg) _,
            a = in(vreg) a, b = in(vreg) b, w0 = in(vreg) w0, w1 = in(vreg) w1,
            options(pure, nomem, nostack, preserves_flags),
        );
    }
    out
}
