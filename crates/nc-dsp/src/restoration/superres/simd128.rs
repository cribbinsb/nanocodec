//! Four AV1 super-resolution outputs per SIMD128 packet.
use core::arch::wasm32::{
    i8x16_add, i8x16_max, i8x16_min, i8x16_shuffle, i8x16_splat, i8x16_swizzle, i16x8_add,
    i16x8_extmul_high_i8x16, i16x8_extmul_low_i8x16, i16x8_splat, i32x4, i32x4_add,
    i32x4_dot_i16x8, i32x4_extadd_pairwise_i16x8, i32x4_min, i32x4_shr, i32x4_shuffle, i32x4_splat,
    i32x4_sub, i64x2_shuffle, i64x2_splat, u8x16_narrow_i16x8, u16x8_narrow_i32x4, v128, v128_load,
    v128_load64_lane, v128_load64_zero, v128_store32_lane, v128_store64_lane, v128_xor,
};
use nc_common::{BitDepth, Sample};

use super::{
    BYTE_TAPS, EXTRA_BITS, FILTER_BITS, SCALE_BITS, TAPS_BEFORE, UPSCALE_FILTERS, scalar_row,
};

pub(super) const SOURCE_WINDOW: usize = 16;
const SAMPLE_LAST: i32 = SOURCE_WINDOW as i32 - 1;
const ROUND: i32 = 1 << (FILTER_BITS - 1);
const CENTERING: i32 = 128 << FILTER_BITS;

#[inline]
fn index_pack(grid: v128, origin: i32, edge: bool) -> (v128, v128) {
    let offsets = i32x4_sub(
        i32x4_shr(grid, SCALE_BITS),
        i32x4_splat(origin + TAPS_BEFORE as i32),
    );
    let offsets = if edge {
        i32x4_min(offsets, i32x4_splat(SAMPLE_LAST))
    } else {
        offsets
    };
    let repeats =
        i8x16_shuffle::<0, 0, 0, 0, 4, 4, 4, 4, 8, 8, 8, 8, 12, 12, 12, 12>(offsets, offsets);
    let left = i8x16_add(repeats, i32x4_splat(0x0302_0100));
    let right = i8x16_add(left, i8x16_splat(4));
    let clamp = |idx| {
        i8x16_max(
            i8x16_min(idx, i8x16_splat(SAMPLE_LAST as i8)),
            i8x16_splat(0),
        )
    };
    if edge {
        (clamp(left), clamp(right))
    } else {
        (left, right)
    }
}

#[inline]
fn weights(pos: i32, step: i32) -> (v128, v128) {
    let filter = |p: i32| BYTE_TAPS[((p >> EXTRA_BITS) & 63) as usize].as_ptr().cast();
    // SAFETY: each masked phase has eight readable tap bytes.
    let lo = unsafe { v128_load64_lane::<1>(v128_load64_zero(filter(pos)), filter(pos + step)) };
    // SAFETY: both masked phases have eight readable tap bytes.
    let hi = unsafe {
        v128_load64_lane::<1>(
            v128_load64_zero(filter(pos + 2 * step)),
            filter(pos + 3 * step),
        )
    };
    (
        i32x4_shuffle::<0, 2, 4, 6>(lo, hi),
        i32x4_shuffle::<1, 3, 5, 7>(lo, hi),
    )
}

#[inline]
fn dot(row: v128, indices: (v128, v128), taps: (v128, v128)) -> v128 {
    let samples = v128_xor(row, i8x16_splat(-128));
    let a = i8x16_swizzle(samples, indices.0);
    let b = i8x16_swizzle(samples, indices.1);
    // Each corresponding pair of taps has combined magnitude at most 255.
    // Both products fit in one signed word before the widening pair sum.
    let pairs = |x, y| i32x4_extadd_pairwise_i16x8(i16x8_add(x, y));
    let lo = pairs(
        i16x8_extmul_low_i8x16(a, taps.0),
        i16x8_extmul_low_i8x16(b, taps.1),
    );
    let hi = pairs(
        i16x8_extmul_high_i8x16(a, taps.0),
        i16x8_extmul_high_i8x16(b, taps.1),
    );
    i32x4_add(
        i32x4_shuffle::<0, 2, 4, 6>(lo, hi),
        i32x4_shuffle::<1, 3, 5, 7>(lo, hi),
    )
}

/// # Safety
/// The SIMD128 tier is available. A readable 16-sample window fits in src.
/// Q14 positions stay in i32 and each step is at most one source sample.
#[target_feature(enable = "simd128")]
pub(super) unsafe fn run<T: Sample>(
    src: &[T],
    dst: &mut [T],
    mut pos: i32,
    step: i32,
    depth: BitDepth,
) {
    if T::BYTES == 2 {
        // SAFETY: forwarded contract, with two-byte sample storage.
        unsafe { word_row(src, dst, pos, step, depth) };
        return;
    }
    let max = i32x4_splat(depth.max());
    let mut grid = i32x4(pos, pos + step, pos + 2 * step, pos + 3 * step);
    let advance = i32x4_splat(4 * step);
    let limit = (src.len() - SOURCE_WINDOW) as i32;
    let (packets, tail) = dst.as_chunks_mut::<4>();
    for out in packets {
        let first = (pos >> SCALE_BITS) - TAPS_BEFORE as i32;
        let origin = first.clamp(0, limit);
        let idx = index_pack(grid, origin, origin != first);
        // SAFETY: the clamped origin covers a full sample window and out
        // holds four samples for the fixed-width store.
        unsafe {
            let tap = weights(pos, step);
            let src = src.as_ptr().add(origin as usize).cast::<v128>();
            let a = v128_load(src);
            let sum = i32x4_sub(i32x4_splat(ROUND + CENTERING), dot(a, idx, tap));
            let levels = i32x4_min(i32x4_shr(sum, FILTER_BITS), max);
            let words = u16x8_narrow_i32x4(levels, levels);
            v128_store32_lane::<0>(u8x16_narrow_i16x8(words, words), out.as_mut_ptr().cast());
        }
        grid = i32x4_add(grid, advance);
        pos += 4 * step;
    }
    if !tail.is_empty() {
        scalar_row(src, tail, i64::from(pos), i64::from(step), depth);
    }
}

#[inline]
fn word_indices<const HIGH: bool>(offsets: v128, edge: bool) -> v128 {
    let offsets = if edge {
        i32x4_min(offsets, i32x4_splat(7))
    } else {
        offsets
    };
    let col = if HIGH {
        i8x16_shuffle::<8, 8, 8, 8, 8, 8, 8, 8, 12, 12, 12, 12, 12, 12, 12, 12>(offsets, offsets)
    } else {
        i8x16_shuffle::<0, 0, 0, 0, 0, 0, 0, 0, 4, 4, 4, 4, 4, 4, 4, 4>(offsets, offsets)
    };
    let idx = i8x16_add(i8x16_add(col, col), i64x2_splat(0x0706_0504_0302_0100));
    if edge {
        i8x16_max(i8x16_min(idx, i16x8_splat(0x0f0e)), i16x8_splat(0x0100))
    } else {
        idx
    }
}

#[inline]
fn word_taps(pos: i32) -> v128 {
    let ptr = UPSCALE_FILTERS[((pos >> EXTRA_BITS) & 63) as usize].as_ptr();
    // SAFETY: the masked phase contains eight signed tap words.
    unsafe { v128_load(ptr.cast()) }
}

#[inline]
fn two_word_outputs(left: v128, right: v128, li: v128, ri: v128, a: v128, b: v128) -> v128 {
    i32x4_add(
        i32x4_dot_i16x8(i8x16_swizzle(left, li), i64x2_shuffle::<0, 2>(a, b)),
        i32x4_dot_i16x8(i8x16_swizzle(right, ri), i64x2_shuffle::<1, 3>(a, b)),
    )
}

#[target_feature(enable = "simd128")]
unsafe fn word_row<T: Sample>(src: &[T], dst: &mut [T], mut pos: i32, step: i32, depth: BitDepth) {
    let (packets, tail) = dst.as_chunks_mut::<4>();
    let mut grid = i32x4(pos, pos + step, pos + 2 * step, pos + 3 * step);
    let advance = i32x4_splat(4 * step);
    let bias = i16x8_splat(i16::MIN);
    let limit = src.len() as i32 - 8;
    let max = i32x4_splat(depth.max());
    // The signed sample offset is 32768 and every phase sums to 128.
    let rounding = i32x4_splat(ROUND + (32768 << FILTER_BITS));
    for out in packets {
        let first = (pos >> SCALE_BITS) - TAPS_BEFORE as i32;
        let left_start = first.clamp(0, limit);
        let right_start = (first + 4).clamp(0, limit);
        let edge = left_start != first || right_start != first + 4;
        // SAFETY: both origins provide eight readable words. Each output
        // packet has four writable words.
        unsafe {
            let ptr = src.as_ptr();
            let left = v128_xor(v128_load(ptr.add(left_start as usize).cast()), bias);
            let right = v128_xor(v128_load(ptr.add(right_start as usize).cast()), bias);
            let cols = i32x4_shr(grid, SCALE_BITS);
            let al = i32x4_sub(cols, i32x4_splat(left_start + TAPS_BEFORE as i32));
            let bl = if edge {
                i32x4_sub(cols, i32x4_splat(right_start + TAPS_BEFORE as i32 - 4))
            } else {
                al
            };
            let i0 = word_indices::<false>(al, edge);
            let i1 = word_indices::<true>(al, edge);
            let j0 = if edge {
                word_indices::<false>(bl, true)
            } else {
                i0
            };
            let j1 = if edge {
                word_indices::<true>(bl, true)
            } else {
                i1
            };
            let a = two_word_outputs(left, right, i0, j0, word_taps(pos), word_taps(pos + step));
            let b = two_word_outputs(
                left,
                right,
                i1,
                j1,
                word_taps(pos + 2 * step),
                word_taps(pos + 3 * step),
            );
            let sum = i32x4_add(
                i32x4_shuffle::<0, 2, 4, 6>(a, b),
                i32x4_shuffle::<1, 3, 5, 7>(a, b),
            );
            let scaled = i32x4_shr(i32x4_add(sum, rounding), FILTER_BITS);
            let clipped = i32x4_min(scaled, max);
            v128_store64_lane::<0>(
                u16x8_narrow_i32x4(clipped, clipped),
                out.as_mut_ptr().cast(),
            );
        }
        pos += 4 * step;
        grid = i32x4_add(grid, advance);
    }
    if !tail.is_empty() {
        scalar_row(src, tail, i64::from(pos), i64::from(step), depth);
    }
}
