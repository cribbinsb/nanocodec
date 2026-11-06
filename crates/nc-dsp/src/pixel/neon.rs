//! NEON pixel kernels (`AArch64`, where Advanced SIMD is always present).
//!
//! SAD uses `vabd` with pairwise widening accumulation (`vpadal`). Each
//! row's partial sums are widened to 32 bits before the next row, so no
//! 16-bit lane can overflow at any block size. SATD mirrors the AVX2
//! structure: vertical butterflies across row registers, then horizontal
//! stages on pairs of rows. Here pairwise add/sub is built from `uzp1`/`uzp2`
//! (even/odd lanes), which yields exactly the lane order of x86 `phaddw`.
//!
//! Kernel contract: see the `pixel` module docs. Every function carries
//! `#[target_feature(enable = "neon")]` (NEON is baseline on `AArch64`, but
//! intrinsics are only safe to call from functions that list it); then only
//! loads need `unsafe`.

use core::arch::aarch64::{
    int16x8_t, uint8x8_t, uint32x4_t, vabd_u8, vabdq_u8, vabsq_s16, vaddq_s16, vaddq_u32,
    vaddv_u32, vaddvq_u32, vcombine_s16, vcreate_u8, vdup_n_u32, vdupq_n_u16, vdupq_n_u32,
    vget_low_s16, vld1_u8, vld1q_u8, vpadal_u16, vpadalq_u8, vpadalq_u16, vpaddl_u8, vpaddlq_u16,
    vreinterpretq_s16_u16, vreinterpretq_u16_s16, vsubl_u8, vsubq_s16, vuzp1q_s16, vuzp2q_s16,
};

use super::{PixelFns, normalise_satd_4x4, normalise_satd_8x8};

/// The NEON kernel table. NEON is always available on `AArch64`.
pub(crate) fn pixel_fns() -> PixelFns {
    PixelFns {
        sad: [
            sad_w4,
            sad_w8,
            sad_wide::<16>,
            sad_wide::<32>,
            sad_wide::<64>,
        ],
        sad_x4: [
            sad_x4_narrow::<4>,
            sad_x4_narrow::<8>,
            sad_x4_wide::<16>,
            sad_x4_wide::<32>,
            sad_x4_wide::<64>,
        ],
        satd_4x4: satd_4x4_tiles,
        satd_8x8: satd_8x8_tiles,
    }
}

// ---------------------------------------------------------------- loads ----

/// Two 4-byte rows packed into one 8-lane vector.
///
/// # Safety
///
/// Rows 0 and 1 (4 bytes each, `stride` apart) must be readable at `p`.
#[inline]
#[target_feature(enable = "neon")]
unsafe fn load_4x2(p: *const u8, stride: usize) -> uint8x8_t {
    // SAFETY: guaranteed by the caller; unaligned reads.
    let (lo, hi) = unsafe {
        (
            p.cast::<u32>().read_unaligned(),
            p.add(stride).cast::<u32>().read_unaligned(),
        )
    };
    vcreate_u8(u64::from(lo) | (u64::from(hi) << 32))
}

/// A `W`-wide row group for the narrow widths: two rows of 4, or one row of 8.
///
/// # Safety
///
/// The rows read must be in bounds (see `load_4x2` and `vld1_u8`).
#[inline]
#[target_feature(enable = "neon")]
unsafe fn load_narrow<const W: usize>(p: *const u8, stride: usize) -> uint8x8_t {
    // SAFETY: forwarded caller guarantee.
    unsafe {
        if W == 4 {
            load_4x2(p, stride)
        } else {
            vld1_u8(p)
        }
    }
}

const fn narrow_rows_per_load(width: usize) -> usize {
    if width == 4 { 2 } else { 1 }
}

// ------------------------------------------------------------------ SAD ----

#[target_feature(enable = "neon")]
unsafe fn sad_w4(src: &[u8], src_stride: usize, rf: &[u8], ref_stride: usize, h: usize) -> u32 {
    // SAFETY: forwarded kernel contract.
    unsafe { sad_narrow::<4>(src, src_stride, rf, ref_stride, h) }
}

#[target_feature(enable = "neon")]
unsafe fn sad_w8(src: &[u8], src_stride: usize, rf: &[u8], ref_stride: usize, h: usize) -> u32 {
    // SAFETY: forwarded kernel contract.
    unsafe { sad_narrow::<8>(src, src_stride, rf, ref_stride, h) }
}

/// SAD for widths 4 and 8 (one 8-lane vector per load).
#[target_feature(enable = "neon")]
unsafe fn sad_narrow<const W: usize>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    h: usize,
) -> u32 {
    let mut acc = vdup_n_u32(0);
    for y in (0..h).step_by(narrow_rows_per_load(W)) {
        // SAFETY: the rows loaded are inside the block (kernel contract).
        let (a, b) = unsafe {
            (
                load_narrow::<W>(src.as_ptr().add(y * src_stride), src_stride),
                load_narrow::<W>(rf.as_ptr().add(y * ref_stride), ref_stride),
            )
        };
        acc = vpadal_u16(acc, vpaddl_u8(vabd_u8(a, b)));
    }
    vaddv_u32(acc)
}

/// SAD for widths 16, 32 and 64.
#[target_feature(enable = "neon")]
unsafe fn sad_wide<const W: usize>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    h: usize,
) -> u32 {
    let mut acc = vdupq_n_u32(0);
    for y in 0..h {
        // SAFETY: row y is inside the block (kernel contract).
        acc = unsafe { accumulate_row::<W>(acc, src, y * src_stride, rf, y * ref_stride) };
    }
    vaddvq_u32(acc)
}

/// Add one `W`-wide row's SAD into `acc`. Per-lane row sums are at most
/// (W / 16) * 2 * 255 = 2040, so the 16-bit stage cannot overflow.
///
/// # Safety
///
/// `W` bytes must be readable at `src[src_off..]` and `rf[ref_off..]`.
#[inline]
#[target_feature(enable = "neon")]
unsafe fn accumulate_row<const W: usize>(
    acc: uint32x4_t,
    src: &[u8],
    src_off: usize,
    rf: &[u8],
    ref_off: usize,
) -> uint32x4_t {
    let mut row = vdupq_n_u16(0);
    for x in (0..W).step_by(16) {
        // SAFETY: bytes x..x + 16 of the row are in bounds (caller contract).
        let (a, b) = unsafe {
            (
                vld1q_u8(src.as_ptr().add(src_off + x)),
                vld1q_u8(rf.as_ptr().add(ref_off + x)),
            )
        };
        row = vpadalq_u8(row, vabdq_u8(a, b));
    }
    vpadalq_u16(acc, row)
}

/// Four-candidate SAD for widths 4 and 8.
#[target_feature(enable = "neon")]
unsafe fn sad_x4_narrow<const W: usize>(
    src: &[u8],
    src_stride: usize,
    refs: [&[u8]; 4],
    ref_stride: usize,
    h: usize,
) -> [u32; 4] {
    let mut acc = [vdup_n_u32(0); 4];
    for y in (0..h).step_by(narrow_rows_per_load(W)) {
        // SAFETY: the rows loaded are inside the block (kernel contract).
        let a = unsafe { load_narrow::<W>(src.as_ptr().add(y * src_stride), src_stride) };
        for (sum, rf) in acc.iter_mut().zip(refs) {
            // SAFETY: as above, for each candidate.
            let b = unsafe { load_narrow::<W>(rf.as_ptr().add(y * ref_stride), ref_stride) };
            *sum = vpadal_u16(*sum, vpaddl_u8(vabd_u8(a, b)));
        }
    }
    // Closures do not inherit target features, so no `map` here.
    [
        vaddv_u32(acc[0]),
        vaddv_u32(acc[1]),
        vaddv_u32(acc[2]),
        vaddv_u32(acc[3]),
    ]
}

/// Four-candidate SAD for widths 16, 32 and 64.
#[target_feature(enable = "neon")]
unsafe fn sad_x4_wide<const W: usize>(
    src: &[u8],
    src_stride: usize,
    refs: [&[u8]; 4],
    ref_stride: usize,
    h: usize,
) -> [u32; 4] {
    let mut acc = [vdupq_n_u32(0); 4];
    for y in 0..h {
        for (sum, rf) in acc.iter_mut().zip(refs) {
            // SAFETY: row y is inside the block (kernel contract).
            *sum = unsafe { accumulate_row::<W>(*sum, src, y * src_stride, rf, y * ref_stride) };
        }
    }
    // Closures do not inherit target features, so no `map` here.
    [
        vaddvq_u32(acc[0]),
        vaddvq_u32(acc[1]),
        vaddvq_u32(acc[2]),
        vaddvq_u32(acc[3]),
    ]
}

// ----------------------------------------------------------------- SATD ----

#[target_feature(enable = "neon")]
unsafe fn satd_4x4_tiles(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    w: usize,
    h: usize,
) -> u32 {
    let mut total = 0;
    for ty in (0..h).step_by(4) {
        for tx in (0..w).step_by(4) {
            // SAFETY: the 4x4 tile at (tx, ty) is inside the block.
            let sum = unsafe {
                hadamard_4x4_abs_sum(
                    src.as_ptr().add(ty * src_stride + tx),
                    src_stride,
                    rf.as_ptr().add(ty * ref_stride + tx),
                    ref_stride,
                )
            };
            total += normalise_satd_4x4(sum);
        }
    }
    total
}

#[target_feature(enable = "neon")]
unsafe fn satd_8x8_tiles(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    w: usize,
    h: usize,
) -> u32 {
    let mut total = 0;
    for ty in (0..h).step_by(8) {
        for tx in (0..w).step_by(8) {
            // SAFETY: the 8x8 tile at (tx, ty) is inside the block.
            let sum = unsafe {
                hadamard_8x8_abs_sum(
                    src.as_ptr().add(ty * src_stride + tx),
                    src_stride,
                    rf.as_ptr().add(ty * ref_stride + tx),
                    ref_stride,
                )
            };
            total += normalise_satd_8x8(sum);
        }
    }
    total
}

/// Unnormalised Hadamard absolute sum of one 4x4 difference tile.
///
/// # Safety
///
/// Four rows of four bytes must be readable at `src` and `rf`.
#[inline]
#[target_feature(enable = "neon")]
unsafe fn hadamard_4x4_abs_sum(
    src: *const u8,
    src_stride: usize,
    rf: *const u8,
    ref_stride: usize,
) -> u32 {
    let mut d = [vreinterpretq_s16_u16(vdupq_n_u16(0)); 4];
    for (y, row) in d.iter_mut().enumerate() {
        // SAFETY: row y of the tile is readable (caller contract). Reading
        // 4 bytes and zero-extending keeps the upper lanes zero.
        let (a, b) = unsafe {
            (
                src.add(y * src_stride).cast::<u32>().read_unaligned(),
                rf.add(y * ref_stride).cast::<u32>().read_unaligned(),
            )
        };
        *row = vreinterpretq_s16_u16(vsubl_u8(vcreate_u8(u64::from(a)), vcreate_u8(u64::from(b))));
    }
    butterflies(&mut d, 1);
    butterflies(&mut d, 2);
    let a = vcombine_s16(vget_low_s16(d[0]), vget_low_s16(d[1]));
    let b = vcombine_s16(vget_low_s16(d[2]), vget_low_s16(d[3]));
    let (s1, d1) = pairwise_add_sub(a, b);
    let (s2, d2) = pairwise_add_sub(s1, d1);
    vaddvq_u32(vaddq_u32(abs_widen(s2), abs_widen(d2)))
}

/// Unnormalised Hadamard absolute sum of one 8x8 difference tile.
///
/// # Safety
///
/// Eight rows of eight bytes must be readable at `src` and `rf`.
#[inline]
#[target_feature(enable = "neon")]
unsafe fn hadamard_8x8_abs_sum(
    src: *const u8,
    src_stride: usize,
    rf: *const u8,
    ref_stride: usize,
) -> u32 {
    let mut d = [vreinterpretq_s16_u16(vdupq_n_u16(0)); 8];
    for (y, row) in d.iter_mut().enumerate() {
        // SAFETY: row y of the tile is readable (caller contract).
        let (a, b) = unsafe {
            (
                vld1_u8(src.add(y * src_stride)),
                vld1_u8(rf.add(y * ref_stride)),
            )
        };
        *row = vreinterpretq_s16_u16(vsubl_u8(a, b));
    }
    butterflies(&mut d, 1);
    butterflies(&mut d, 2);
    butterflies(&mut d, 4);
    // Values stay below 8 * 8 * 255 = 16320, well inside i16.
    let mut acc = vdupq_n_u32(0);
    for pair in d.as_chunks::<2>().0 {
        let (s1, d1) = pairwise_add_sub(pair[0], pair[1]);
        let (s2, d2) = pairwise_add_sub(s1, d1);
        let (s3, d3) = pairwise_add_sub(s2, d2);
        acc = vaddq_u32(acc, vaddq_u32(abs_widen(s3), abs_widen(d3)));
    }
    vaddvq_u32(acc)
}

/// One butterfly stage across row registers: rows `i` and `i + half`.
#[inline]
#[target_feature(enable = "neon")]
fn butterflies<const N: usize>(rows: &mut [int16x8_t; N], half: usize) {
    for start in (0..N).step_by(2 * half) {
        for i in start..start + half {
            let (a, b) = (rows[i], rows[i + half]);
            rows[i] = vaddq_s16(a, b);
            rows[i + half] = vsubq_s16(a, b);
        }
    }
}

/// Sums and differences of adjacent lanes of `a` then `b`; the same lane
/// order as x86 `phaddw` / `phsubw`.
#[inline]
#[target_feature(enable = "neon")]
fn pairwise_add_sub(a: int16x8_t, b: int16x8_t) -> (int16x8_t, int16x8_t) {
    let (even, odd) = (vuzp1q_s16(a, b), vuzp2q_s16(a, b));
    (vaddq_s16(even, odd), vsubq_s16(even, odd))
}

/// |x| widened and summed in lane pairs to four u32 lanes.
#[inline]
#[target_feature(enable = "neon")]
fn abs_widen(x: int16x8_t) -> uint32x4_t {
    vpaddlq_u16(vreinterpretq_u16_s16(vabsq_s16(x)))
}
