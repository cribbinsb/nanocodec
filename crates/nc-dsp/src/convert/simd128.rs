//! WebAssembly SIMD128 conversion kernels.
//!
//! Deinterleave: one `i8x16_shuffle` of two 16-byte loads gathers the even
//! (Cb) bytes, another the odd (Cr) bytes; 16 pairs per iteration, with the
//! scalar row function for the tail.
//!
//! I420 to RGBA: 16 pixels per iteration. Samples widen to 16-bit lanes with
//! their offsets removed (|Y'| < 2^8, |Cb'|, |Cr'| <= 128), chroma is
//! duplicated per pixel pair by one shuffle, and the products and sums are
//! taken in 32-bit lanes (`dot_i16x8_s` of Y' paired with Cb' or Cr'),
//! exactly as the scalar code does in `i32`. The arithmetic shift matches `>>` on `i32`; the two saturating
//! narrows (i32 to i16, then i16 to unsigned u8) are the scalar clamp to
//! 0..=255. Three shuffle levels interleave R, G, B and opaque alpha.
//!
//! RGBA to I420: 16 pixels of two rows per iteration, each pixel loaded
//! once for its luma and its 2x2 group's chroma. A mask and a 16-bit shift
//! split each pixel's 32 bits into 16-bit lanes `[R, B]` and `[G, alpha]`;
//! two `dot_i16x8_s` with weight pairs (alpha weighs zero) give the exact
//! `i32` weighted sum, which is rounded, offset and shifted as the scalar
//! code does in `i32`. The chroma groups add both rows' lanes (at most
//! 510), then adjacent pixels by even/odd 32-bit lane shuffles (at most
//! 1020), and round the means as the scalar `(sum + 2) / 4`. Results lie
//! inside 16..=240 (`convert` module docs): the saturating narrows never
//! clamp.
//!
//! Row SSE: 16 samples per iteration. `|a - b|` is `max - min` in unsigned
//! bytes; widened to 16-bit lanes, `dot_i16x8_s` squares and pairs them
//! (at most `2 * 255^2` per lane). Each 32-bit accumulator lane gains at
//! most `4 * 255^2` per iteration, so a row of `MAX_SSE_ROW` samples
//! (4096 iterations) stays below `2^31`; the scalar function takes the tail.
//!
//! Kernel contract: see the `convert` module docs.

use core::arch::wasm32::{
    i8x16_shuffle, i16x8_narrow_i32x4, i16x8_shuffle, i16x8_splat, i16x8_sub, i32x4_add,
    i32x4_dot_i16x8, i32x4_extract_lane, i32x4_shr, i32x4_shuffle, i32x4_splat, u8x16_max,
    u8x16_min, u8x16_narrow_i16x8, u8x16_splat, u8x16_sub, u16x8_add, u16x8_extend_high_u8x16,
    u16x8_extend_low_u8x16, u16x8_shr, u16x8_splat, v128, v128_and, v128_load, v128_load64_zero,
    v128_store, v128_store64_lane,
};

use super::{ALPHA_OPAQUE, ConvertFns, bt601, bt601_forward, scalar};

/// Pairs split per iteration of the deinterleave loop.
const DEINTERLEAVE_STEP: usize = 16;

/// Pixels converted per iteration of the I420 to RGBA loop.
const RGBA_STEP: usize = 16;

/// The SIMD128 kernel table (SIMD128 is a compile-time feature).
pub(crate) fn convert_fns() -> ConvertFns {
    ConvertFns {
        deinterleave_uv,
        i420_to_rgba_row,
        rgba_to_i420,
        sse_row,
    }
}

/// Samples summed per iteration of the row SSE loop.
const SSE_STEP: usize = 16;

/// # Safety
///
/// Kernel contract (`convert` module docs).
#[target_feature(enable = "simd128")]
unsafe fn sse_row(a: &[u8], b: &[u8]) -> u32 {
    let n = a.len();
    let simd_width = n - n % SSE_STEP;
    let mut sums = i32x4_splat(0);
    for x in (0..simd_width).step_by(SSE_STEP) {
        // SAFETY: x + 16 <= n = a.len() = b.len() (kernel contract).
        let (va, vb) = unsafe {
            (
                v128_load(a.as_ptr().add(x).cast()),
                v128_load(b.as_ptr().add(x).cast()),
            )
        };
        let diff = u8x16_sub(u8x16_max(va, vb), u8x16_min(va, vb));
        let (low, high) = (u16x8_extend_low_u8x16(diff), u16x8_extend_high_u8x16(diff));
        sums = i32x4_add(sums, i32x4_dot_i16x8(low, low));
        sums = i32x4_add(sums, i32x4_dot_i16x8(high, high));
    }
    let lanes = [
        i32x4_extract_lane::<0>(sums),
        i32x4_extract_lane::<1>(sums),
        i32x4_extract_lane::<2>(sums),
        i32x4_extract_lane::<3>(sums),
    ];
    // Each lane is below 2^31 (module docs), so the casts are exact.
    let simd_sum: u32 = lanes.iter().map(|&lane| lane as u32).sum();
    simd_sum + scalar::sse_row(&a[simd_width..], &b[simd_width..])
}

/// Pixels converted per iteration of the RGBA to I420 loop.
const I420_STEP: usize = 16;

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

/// R, G and B in 32-bit lanes for the low or `upper` 4 of 8 pixels. Each
/// pixel's Y' sits in a 16-bit pair with its Cb' or Cr' (or with 1, to fold
/// in the rounding), and one `dot_i16x8_s` forms two products and their sum.
/// The weights fit `i16` (at most 516) and every product is below 2^17, so
/// the dots are exact.
#[inline]
#[target_feature(enable = "simd128")]
fn rgb4(luma: v128, cb: v128, cr: v128, upper: bool) -> [v128; 3] {
    let pairs = |a: v128, b: v128| {
        if upper {
            i16x8_shuffle::<4, 12, 5, 13, 6, 14, 7, 15>(a, b)
        } else {
            i16x8_shuffle::<0, 8, 1, 9, 2, 10, 3, 11>(a, b)
        }
    };
    let weights = |first: i32, second: i32| i32x4_splat((first & 0xFFFF) | (second << 16));
    let luma_cr = pairs(luma, cr);
    let luma_cb = pairs(luma, cb);
    let cr_one = pairs(cr, i16x8_splat(1));
    let round = i32x4_splat(bt601::ROUND);
    let red = i32x4_add(
        i32x4_dot_i16x8(luma_cr, weights(bt601::Y, bt601::R_CR)),
        round,
    );
    let green = i32x4_add(
        i32x4_dot_i16x8(luma_cb, weights(bt601::Y, -bt601::G_CB)),
        i32x4_dot_i16x8(cr_one, weights(-bt601::G_CR, bt601::ROUND)),
    );
    let blue = i32x4_add(
        i32x4_dot_i16x8(luma_cb, weights(bt601::Y, bt601::B_CB)),
        round,
    );
    [red, green, blue].map(|c| i32x4_shr(c, bt601::SHIFT))
}

/// Two 16-bit lanes `[low, high]` in each 32-bit lane: one `dot_i16x8_s`
/// weight pair.
const fn weight_pair(low: i32, high: i32) -> i32 {
    (low as u16 as i32) | ((high as u16 as i32) << 16)
}

/// Bytes of the R, B pair and of the G, alpha pair in each pixel's 32 bits.
const RED_BLUE_MASK: i32 = 0x00ff_00ff;

/// Four RGBA pixels as 16-bit lanes: `[R, B]` and `[G, alpha]` per pixel.
#[derive(Clone, Copy)]
struct Channels {
    red_blue: v128,
    green_alpha: v128,
}

/// Weighted sums `w_r R + w_g G + w_b B` of the four pixels in `c`, in
/// 32-bit lanes (alpha weighs zero).
#[inline]
#[target_feature(enable = "simd128")]
fn weighted4(c: Channels, [w_red, w_green, w_blue]: [i32; 3]) -> v128 {
    i32x4_add(
        i32x4_dot_i16x8(c.red_blue, i32x4_splat(weight_pair(w_red, w_blue))),
        i32x4_dot_i16x8(c.green_alpha, i32x4_splat(weight_pair(w_green, 0))),
    )
}

/// The rounded, offset result `offset + ((sum + ROUND) >> SHIFT)` of four
/// weighted sums: the offset is folded into the rounding term as
/// `offset << SHIFT`, exact under the arithmetic shift.
#[inline]
#[target_feature(enable = "simd128")]
fn scaled4(sum: v128, offset: i32) -> v128 {
    let bias = i32x4_splat(bt601_forward::ROUND + (offset << bt601_forward::SHIFT));
    i32x4_shr(i32x4_add(sum, bias), bt601_forward::SHIFT)
}

/// The 16 packed RGBA pixels at `src` as four [`Channels`].
///
/// # Safety
///
/// `src` must be valid for reading 64 bytes.
#[inline]
#[target_feature(enable = "simd128")]
unsafe fn load_channels(src: *const u8) -> [Channels; 4] {
    let mask = i32x4_splat(RED_BLUE_MASK);
    [0, 16, 32, 48].map(|offset| {
        // SAFETY: the caller guarantees 64 readable bytes.
        let pixels = unsafe { v128_load(src.add(offset).cast()) };
        Channels {
            red_blue: v128_and(pixels, mask),
            green_alpha: u16x8_shr(pixels, 8),
        }
    })
}

/// Luma bytes of 16 pixels.
#[inline]
#[target_feature(enable = "simd128")]
fn luma16(pixels: [Channels; 4]) -> v128 {
    let [a, b, c, d] =
        pixels.map(|p| scaled4(weighted4(p, bt601_forward::Y), bt601_forward::LUMA_OFFSET));
    u8x16_narrow_i16x8(i16x8_narrow_i32x4(a, b), i16x8_narrow_i32x4(c, d))
}

/// Mean R, B and G (alpha) of the four 2x2 groups covered by 8 pixels of
/// two rows (`upper`, `lower`): the vertical sums of each pixel, then
/// adjacent pixels (adjacent 32-bit lanes) paired by even/odd lane
/// shuffles, rounded as the scalar `(sum + 2) / 4`.
#[inline]
#[target_feature(enable = "simd128")]
fn group_means(upper: [Channels; 2], lower: [Channels; 2]) -> Channels {
    let mean = |pick: fn(Channels) -> v128| {
        let a = u16x8_add(pick(upper[0]), pick(lower[0]));
        let b = u16x8_add(pick(upper[1]), pick(lower[1]));
        let sums = u16x8_add(
            i32x4_shuffle::<0, 2, 4, 6>(a, b),
            i32x4_shuffle::<1, 3, 5, 7>(a, b),
        );
        u16x8_shr(u16x8_add(sums, u16x8_splat(2)), 2)
    };
    Channels {
        red_blue: mean(|c| c.red_blue),
        green_alpha: mean(|c| c.green_alpha),
    }
}

/// Cb and Cr of the four 2x2 groups of `means`, in 32-bit lanes.
#[inline]
#[target_feature(enable = "simd128")]
fn chroma4(means: Channels) -> [v128; 2] {
    let offset = bt601_forward::CHROMA_OFFSET;
    [
        scaled4(weighted4(means, bt601_forward::CB), offset),
        scaled4(weighted4(means, bt601_forward::CR), offset),
    ]
}

/// Luma of one packed RGBA row: 16 pixels per iteration, the scalar row
/// function for the tail.
#[target_feature(enable = "simd128")]
fn luma_row(row: &[u8], out: &mut [u8]) {
    let simd_width = out.len() - out.len() % I420_STEP;
    for x in (0..simd_width).step_by(I420_STEP) {
        // SAFETY: x + 16 <= out.len(): RGBA bytes 4x .. 4x + 64 and luma
        // samples x .. x + 16 lie inside the row.
        unsafe {
            let pixels = load_channels(row.as_ptr().add(4 * x));
            v128_store(out.as_mut_ptr().add(x).cast(), luma16(pixels));
        }
    }
    scalar::rgba_to_luma_row(&row[4 * simd_width..], &mut out[simd_width..]);
}

/// # Safety
///
/// Kernel contract (`convert` module docs).
#[allow(clippy::too_many_arguments, reason = "matches RgbaToI420Fn")]
#[target_feature(enable = "simd128")]
unsafe fn rgba_to_i420(
    rgba: &[u8],
    luma: &mut [u8],
    luma_stride: usize,
    cb: &mut [u8],
    cr: &mut [u8],
    chroma_stride: usize,
    w: usize,
    h: usize,
) {
    let simd_width = w - w % I420_STEP;
    let (groups, simd_groups) = (w / 2, simd_width / 2);
    for y in 0..h / 2 {
        let rows = &rgba[8 * w * y..][..8 * w];
        let (top, bottom) = rows.split_at(4 * w);
        let (luma_top, luma_bottom) = luma[2 * y * luma_stride..].split_at_mut(luma_stride);
        let (luma_top, luma_bottom) = (&mut luma_top[..w], &mut luma_bottom[..w]);
        let cb_row = &mut cb[chroma_stride * y..][..groups];
        let cr_row = &mut cr[chroma_stride * y..][..groups];
        for x in (0..simd_width).step_by(I420_STEP) {
            // SAFETY: x + 16 <= w: RGBA bytes 4x .. 4x + 64 of both rows,
            // luma samples x .. x + 16 of both rows and chroma samples
            // x / 2 .. x / 2 + 8 (inside w / 2) are in bounds.
            unsafe {
                let upper = load_channels(top.as_ptr().add(4 * x));
                let lower = load_channels(bottom.as_ptr().add(4 * x));
                v128_store(luma_top.as_mut_ptr().add(x).cast(), luma16(upper));
                v128_store(luma_bottom.as_mut_ptr().add(x).cast(), luma16(lower));
                let [cb_low, cr_low] =
                    chroma4(group_means([upper[0], upper[1]], [lower[0], lower[1]]));
                let [cb_high, cr_high] =
                    chroma4(group_means([upper[2], upper[3]], [lower[2], lower[3]]));
                let bytes = u8x16_narrow_i16x8(
                    i16x8_narrow_i32x4(cb_low, cb_high),
                    i16x8_narrow_i32x4(cr_low, cr_high),
                );
                v128_store64_lane::<0>(bytes, cb_row.as_mut_ptr().add(x / 2).cast());
                v128_store64_lane::<1>(bytes, cr_row.as_mut_ptr().add(x / 2).cast());
            }
        }
        scalar::rgba_to_luma_row(&top[4 * simd_width..], &mut luma_top[simd_width..]);
        scalar::rgba_to_luma_row(&bottom[4 * simd_width..], &mut luma_bottom[simd_width..]);
        scalar::rgba_to_chroma_row(
            rows,
            simd_groups,
            &mut cb_row[simd_groups..],
            &mut cr_row[simd_groups..],
        );
    }
    if h % 2 == 1 {
        let y = h - 1;
        luma_row(
            &rgba[4 * w * y..][..4 * w],
            &mut luma[luma_stride * y..][..w],
        );
    }
}
