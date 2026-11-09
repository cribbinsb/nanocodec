//! WebAssembly SIMD128 conversion kernels.
//!
//! Deinterleave: one `i8x16_shuffle` of two 16-byte loads gathers the even
//! (Cb) bytes, another the odd (Cr) bytes; 16 pairs per iteration, with the
//! scalar row function for the tail.
//!
//! I420 to RGBA: 16 pixels per iteration. Samples widen to 16-bit lanes with
//! their offsets removed (|Y'| < 2^8, |Cb'|, |Cr'| <= 128), chroma is
//! duplicated per pixel pair by one shuffle, and the products and sums are
//! taken in 32-bit lanes (`extmul`), exactly as the scalar code does in
//! `i32`. The arithmetic shift matches `>>` on `i32`; the two saturating
//! narrows (i32 to i16, then i16 to unsigned u8) are the scalar clamp to
//! 0..=255. Three shuffle levels interleave R, G, B and opaque alpha.
//!
//! Kernel contract: see the `convert` module docs.

use core::arch::wasm32::{
    i8x16_shuffle, i16x8_narrow_i32x4, i16x8_splat, i16x8_sub, i32x4_add, i32x4_extmul_high_i16x8,
    i32x4_extmul_low_i16x8, i32x4_shr, i32x4_splat, i32x4_sub, u8x16_narrow_i16x8, u8x16_splat,
    u16x8_extend_high_u8x16, u16x8_extend_low_u8x16, v128, v128_load, v128_load64_zero, v128_store,
};

use super::{ALPHA_OPAQUE, ConvertFns, bt601, scalar};

/// Pairs split per iteration of the deinterleave loop.
const DEINTERLEAVE_STEP: usize = 16;

/// Pixels converted per iteration of the I420 to RGBA loop.
const RGBA_STEP: usize = 16;

/// The SIMD128 kernel table (SIMD128 is a compile-time feature).
pub(crate) fn convert_fns() -> ConvertFns {
    ConvertFns {
        deinterleave_uv,
        i420_to_rgba_row,
    }
}

/// # Safety
///
/// Kernel contract (`convert` module docs).
#[allow(clippy::too_many_arguments, reason = "matches DeinterleaveUvFn")]
#[target_feature(enable = "simd128")]
unsafe fn deinterleave_uv(
    src: &[u8],
    src_stride: usize,
    dst_u: &mut [u8],
    u_stride: usize,
    dst_v: &mut [u8],
    v_stride: usize,
    w: usize,
    h: usize,
) {
    let simd_width = w - w % DEINTERLEAVE_STEP;
    for y in 0..h {
        let pairs = &src[y * src_stride..y * src_stride + 2 * w];
        let cb_row = &mut dst_u[y * u_stride..y * u_stride + w];
        let cr_row = &mut dst_v[y * v_stride..y * v_stride + w];
        for x in (0..simd_width).step_by(DEINTERLEAVE_STEP) {
            // SAFETY: source bytes 2x .. 2x + 32 lie inside the 2w-byte row
            // and outputs x .. x + 16 inside the w-sample rows, since
            // x + 16 <= w (kernel contract).
            unsafe {
                let start = pairs.as_ptr().add(2 * x);
                let (low, high) = (v128_load(start.cast()), v128_load(start.add(16).cast()));
                let cb = i8x16_shuffle::<0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30>(
                    low, high,
                );
                let cr = i8x16_shuffle::<1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23, 25, 27, 29, 31>(
                    low, high,
                );
                v128_store(cb_row.as_mut_ptr().add(x).cast(), cb);
                v128_store(cr_row.as_mut_ptr().add(x).cast(), cr);
            }
        }
        scalar::deinterleave_uv_row(
            &pairs[2 * simd_width..],
            &mut cb_row[simd_width..],
            &mut cr_row[simd_width..],
        );
    }
}

/// # Safety
///
/// Kernel contract (`convert` module docs).
#[target_feature(enable = "simd128")]
unsafe fn i420_to_rgba_row(luma: &[u8], cb: &[u8], cr: &[u8], rgba: &mut [u8]) {
    let w = luma.len();
    let simd_width = w - w % RGBA_STEP;
    for x in (0..simd_width).step_by(RGBA_STEP) {
        // SAFETY: x + 16 <= w, so luma bytes x .. x + 16, chroma bytes
        // x / 2 .. x / 2 + 8 (inside w.div_ceil(2)) and RGBA bytes
        // 4x .. 4x + 64 (inside 4w) are in bounds (kernel contract).
        unsafe {
            let y = v128_load(luma.as_ptr().add(x).cast());
            let cb_pairs = pair_up(v128_load64_zero(cb.as_ptr().add(x / 2).cast()));
            let cr_pairs = pair_up(v128_load64_zero(cr.as_ptr().add(x / 2).cast()));
            let [red, green, blue] = rgb16(y, cb_pairs, cr_pairs);
            let out = rgba.as_mut_ptr().add(4 * x);
            let alpha = u8x16_splat(ALPHA_OPAQUE);
            let rg_low =
                i8x16_shuffle::<0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23>(red, green);
            let rg_high =
                i8x16_shuffle::<8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31>(
                    red, green,
                );
            let ba_low = i8x16_shuffle::<0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23>(
                blue, alpha,
            );
            let ba_high =
                i8x16_shuffle::<8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31>(
                    blue, alpha,
                );
            for (i, (rg, ba)) in [(rg_low, ba_low), (rg_high, ba_high)]
                .into_iter()
                .enumerate()
            {
                let first =
                    i8x16_shuffle::<0, 1, 16, 17, 2, 3, 18, 19, 4, 5, 20, 21, 6, 7, 22, 23>(rg, ba);
                let second =
                    i8x16_shuffle::<8, 9, 24, 25, 10, 11, 26, 27, 12, 13, 28, 29, 14, 15, 30, 31>(
                        rg, ba,
                    );
                v128_store(out.add(32 * i).cast(), first);
                v128_store(out.add(32 * i + 16).cast(), second);
            }
        }
    }
    let chroma = simd_width / 2;
    scalar::i420_to_rgba_row(
        &luma[simd_width..],
        &cb[chroma..],
        &cr[chroma..],
        &mut rgba[4 * simd_width..],
    );
}

/// The low 8 chroma bytes of `c`, each repeated for its two pixels.
#[inline]
#[target_feature(enable = "simd128")]
fn pair_up(c: v128) -> v128 {
    i8x16_shuffle::<0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7>(c, c)
}

/// R, G and B bytes of 16 pixels from per-pixel Y, Cb and Cr bytes.
#[inline]
#[target_feature(enable = "simd128")]
fn rgb16(luma: v128, cb: v128, cr: v128) -> [v128; 3] {
    let luma_offset = i16x8_splat(bt601::LUMA_OFFSET as i16);
    let chroma_offset = i16x8_splat(bt601::CHROMA_OFFSET as i16);
    let half = |bytes: v128, high: bool, offset: v128| {
        let wide = if high {
            u16x8_extend_high_u8x16(bytes)
        } else {
            u16x8_extend_low_u8x16(bytes)
        };
        i16x8_sub(wide, offset)
    };
    let mut low = [u8x16_splat(0); 3];
    let mut high = [u8x16_splat(0); 3];
    for (upper, out) in [(false, &mut low), (true, &mut high)] {
        *out = rgb8(
            half(luma, upper, luma_offset),
            half(cb, upper, chroma_offset),
            half(cr, upper, chroma_offset),
        );
    }
    [0, 1, 2].map(|c| u8x16_narrow_i16x8(low[c], high[c]))
}

/// R, G and B of 8 pixels as saturated 16-bit lanes, from offset-free
/// 16-bit Y', Cb' and Cr'.
#[inline]
#[target_feature(enable = "simd128")]
fn rgb8(luma: v128, cb: v128, cr: v128) -> [v128; 3] {
    let [low, high] = [false, true].map(|upper| rgb4(luma, cb, cr, upper));
    [0, 1, 2].map(|c| i16x8_narrow_i32x4(low[c], high[c]))
}

/// R, G and B in 32-bit lanes for the low or `upper` 4 of 8 pixels.
#[inline]
#[target_feature(enable = "simd128")]
fn rgb4(luma: v128, cb: v128, cr: v128, upper: bool) -> [v128; 3] {
    let mul = |a: v128, weight: i32| {
        let weight = i16x8_splat(weight as i16);
        if upper {
            i32x4_extmul_high_i16x8(a, weight)
        } else {
            i32x4_extmul_low_i16x8(a, weight)
        }
    };
    let base = i32x4_add(mul(luma, bt601::Y), i32x4_splat(bt601::ROUND));
    let red = i32x4_add(base, mul(cr, bt601::R_CR));
    let green = i32x4_sub(i32x4_sub(base, mul(cb, bt601::G_CB)), mul(cr, bt601::G_CR));
    let blue = i32x4_add(base, mul(cb, bt601::B_CB));
    [red, green, blue].map(|c| i32x4_shr(c, bt601::SHIFT))
}
