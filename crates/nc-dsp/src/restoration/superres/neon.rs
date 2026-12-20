//! Four AV1 super-resolution outputs with NEON table lookups. The
//! shared negative tap table serves ordinary NEON and dot-product CPUs.
//! Deinterleaving both byte planes of word input keeps full-range exactness.

use core::arch::aarch64::{
    int8x16_t, int32x4_t, uint8x16_t, vaddq_s32, vaddq_u8, vcombine_s32, vcombine_u16, vdup_n_u16,
    vdupq_n_s8, vdupq_n_s32, vdupq_n_u8, vdupq_n_u32, veorq_u8, vget_lane_u32, vget_lane_u64,
    vget_low_s8, vld1_s32, vld1q_s32, vld1q_u8, vld2q_u8, vmaxq_s8, vmin_u16, vminq_s8, vminq_s32,
    vmlaq_n_s32, vmull_high_s8, vmull_s8, vpaddlq_s16, vpaddq_s32, vqmovn_u16, vqmovun_s32,
    vqtbl1q_u8, vreinterpret_u32_u8, vreinterpret_u64_u16, vreinterpretq_s8_s32,
    vreinterpretq_s8_u8, vreinterpretq_u8_s8, vreinterpretq_u8_s32, vreinterpretq_u8_u32,
    vshlq_n_s32, vshrq_n_s32, vsubq_s32, vuzp1q_s32, vuzp2q_s32,
};
use nc_common::{BitDepth, Sample};

use super::{BYTE_TAPS, EXTRA_BITS, FILTER_BITS, SCALE_BITS, TAPS_BEFORE, UPSCALE_POSITIONS};
use crate::simd::neon_dot::sdot;

const LANES: usize = 4;
pub(super) const SOURCE_WINDOW: usize = 16;
const LAST_SAMPLE: i32 = SOURCE_WINDOW as i32 - 1;
const CENTERING: i32 = 128 << FILTER_BITS;
const ROUND: i32 = 1 << (FILTER_BITS - 1);

type Indices = (uint8x16_t, uint8x16_t);
type Weights = (int8x16_t, int8x16_t);

#[inline]
#[target_feature(enable = "neon")]
unsafe fn weights(pos: i32, step: i32) -> Weights {
    let table = BYTE_TAPS.as_ptr().cast::<i32>();
    let phase = |x: i32| ((x >> EXTRA_BITS) as usize) & (UPSCALE_POSITIONS - 1);
    // SAFETY: each masked phase contains two consecutive dwords.
    unsafe {
        let a = vld1_s32(table.add(2 * phase(pos)));
        let b = vld1_s32(table.add(2 * phase(pos + step)));
        let c = vld1_s32(table.add(2 * phase(pos + 2 * step)));
        let d = vld1_s32(table.add(2 * phase(pos + 3 * step)));
        let ab = vcombine_s32(a, b);
        let cd = vcombine_s32(c, d);
        (
            vreinterpretq_s8_s32(vuzp1q_s32(ab, cd)),
            vreinterpretq_s8_s32(vuzp2q_s32(ab, cd)),
        )
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn indices(positions: int32x4_t, origin: i32, edge: bool) -> Indices {
    let offsets = vsubq_s32(
        vshrq_n_s32::<{ SCALE_BITS as i32 }>(positions),
        vdupq_n_s32(origin + TAPS_BEFORE as i32),
    );
    let offsets = if edge {
        vminq_s32(offsets, vdupq_n_s32(LAST_SAMPLE))
    } else {
        offsets
    };
    let expand = [0, 0, 0, 0, 4, 4, 4, 4, 8, 8, 8, 8, 12, 12, 12, 12];
    // SAFETY: expand contains sixteen readable bytes.
    let expand = unsafe { vld1q_u8(expand.as_ptr()) };
    let add = vreinterpretq_u8_u32(vdupq_n_u32(0x0302_0100));
    let a = vaddq_u8(vqtbl1q_u8(vreinterpretq_u8_s32(offsets), expand), add);
    let b = vaddq_u8(a, vdupq_n_u8(4));
    let clamp = |v| {
        vreinterpretq_u8_s8(vminq_s8(
            vmaxq_s8(vreinterpretq_s8_u8(v), vdupq_n_s8(0)),
            vdupq_n_s8(LAST_SAMPLE as i8),
        ))
    };
    if edge { (clamp(a), clamp(b)) } else { (a, b) }
}

#[inline]
#[target_feature(enable = "neon")]
fn dot_neon(a: int8x16_t, b: int8x16_t) -> int32x4_t {
    let first = vmull_s8(vget_low_s8(a), vget_low_s8(b));
    let last = vmull_high_s8(a, b);
    vpaddq_s32(vpaddlq_s16(first), vpaddlq_s16(last))
}

#[inline]
#[target_feature(enable = "neon")]
unsafe fn convolve<const DOT: bool>(row: uint8x16_t, i: Indices, w: Weights) -> int32x4_t {
    let centered = veorq_u8(row, vdupq_n_u8(128));
    let a = vreinterpretq_s8_u8(vqtbl1q_u8(centered, i.0));
    let b = vreinterpretq_s8_u8(vqtbl1q_u8(centered, i.1));
    if DOT {
        // SAFETY: DOT is enabled only by the dotprod entry point.
        unsafe { sdot(sdot(vdupq_n_s32(0), a, w.0), b, w.1) }
    } else {
        vaddq_s32(dot_neon(a, w.0), dot_neon(b, w.1))
    }
}

#[inline]
#[target_feature(enable = "neon")]
unsafe fn store(mut value: u64, dst: *mut u8, len: usize) {
    let mut dst = dst;
    // SAFETY: the caller provides len writable bytes, and each store fits in len.
    unsafe {
        if len == 8 {
            dst.cast::<u64>().write_unaligned(value);
            return;
        }
        if len & 4 != 0 {
            dst.cast::<u32>().write_unaligned(value as u32);
            dst = dst.add(4);
            value >>= 32;
        }
        if len & 2 != 0 {
            dst.cast::<u16>().write_unaligned(value as u16);
            dst = dst.add(2);
            value >>= 16;
        }
        if len & 1 != 0 {
            dst.write(value as u8);
        }
    }
}

#[inline]
#[target_feature(enable = "neon")]
unsafe fn row<T: Sample, const DOT: bool>(
    src: &[T],
    dst: &mut [T],
    initial: i32,
    step: i32,
    max: i32,
) {
    let mut pos = initial;
    let cols = [0, 1, 2, 3];
    // SAFETY: cols contains four readable i32 values.
    let cols = unsafe { vld1q_s32(cols.as_ptr()) };
    let mut grid = vmlaq_n_s32(vdupq_n_s32(initial), cols, step);
    let advance = vdupq_n_s32(LANES as i32 * step);
    let max_src = (src.len() - SOURCE_WINDOW) as i32;
    // SAFETY: each clamped origin covers sixteen complete samples.
    unsafe {
        for out in dst.chunks_mut(LANES) {
            let natural = (pos >> SCALE_BITS) - TAPS_BEFORE as i32;
            let origin = natural.max(0).min(max_src);
            let i = indices(grid, origin, origin != natural);
            let w = weights(pos, step);
            let source = src.as_ptr().add(origin as usize).cast::<u8>();
            let sum = if T::BYTES == 2 {
                let split = vld2q_u8(source);
                let low = convolve::<DOT>(split.0, i, w);
                let high = convolve::<DOT>(split.1, i, w);
                vsubq_s32(
                    vdupq_n_s32(ROUND + CENTERING * 257),
                    vaddq_s32(low, vshlq_n_s32::<8>(high)),
                )
            } else {
                vsubq_s32(
                    vdupq_n_s32(ROUND + CENTERING),
                    convolve::<DOT>(vld1q_u8(source), i, w),
                )
            };
            let rounded = vqmovun_s32(vshrq_n_s32::<{ FILTER_BITS as i32 }>(sum));
            let value = if T::BYTES == 2 {
                vget_lane_u64::<0>(vreinterpret_u64_u16(vmin_u16(
                    rounded,
                    vdup_n_u16(max as u16),
                )))
            } else {
                let bytes = vqmovn_u16(vcombine_u16(rounded, vdup_n_u16(0)));
                u64::from(vget_lane_u32::<0>(vreinterpret_u32_u8(bytes)))
            };
            store(value, out.as_mut_ptr().cast(), out.len() * T::BYTES);
            pos += LANES as i32 * step;
            grid = vaddq_s32(grid, advance);
        }
    }
}

/// The caller validates the NEON tier, complete source windows and
/// dword phase positions.
pub(super) unsafe fn run<T: Sample>(
    src: &[T],
    dst: &mut [T],
    initial: i32,
    step: i32,
    depth: BitDepth,
) {
    // SAFETY: dispatch covers NEON; check the optional dot instruction
    // before selecting the specialized row.
    unsafe {
        if std::arch::is_aarch64_feature_detected!("dotprod") {
            dotprod(src, dst, initial, step, depth.max());
        } else {
            row::<T, false>(src, dst, initial, step, depth.max());
        }
    }
}

#[target_feature(enable = "neon,dotprod")]
unsafe fn dotprod<T: Sample>(src: &[T], dst: &mut [T], initial: i32, step: i32, max: i32) {
    // SAFETY: complete source windows and dword phases are preconditions.
    unsafe { row::<T, true>(src, dst, initial, step, max) }
}
