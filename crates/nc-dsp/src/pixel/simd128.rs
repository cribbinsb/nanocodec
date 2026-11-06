//! WebAssembly SIMD128 pixel kernels.
//!
//! Compiled only when the crate is built with `-C target-feature=+simd128`;
//! WebAssembly has no run-time feature detection. The structure follows the
//! NEON kernels:
//!
//! - **SAD:** absolute difference as `sat(a - b) | sat(b - a)`, then
//!   pairwise widening sums, widened to 32 bits after every row so no
//!   16-bit lane overflows.
//! - **SATD:** vertical butterflies across rows, then horizontal stages from
//!   even/odd lane shuffles. These give the same lane order as x86
//!   `phaddw`.
//!
//! Kernel contract: see the `pixel` module docs. Arithmetic intrinsics are
//! safe inside `#[target_feature(enable = "simd128")]` functions; only
//! loads need `unsafe`.

use core::arch::wasm32::{
    i16x8_abs, i16x8_add, i16x8_shuffle, i16x8_splat, i16x8_sub, i32x4_add, u8x16_sub_sat,
    u16x8_add, u16x8_extadd_pairwise_u8x16, u16x8_extend_low_u8x16, u16x8_splat, u32x4,
    u32x4_extadd_pairwise_u16x8, u32x4_extract_lane, u32x4_splat, u64x2, v128, v128_load, v128_or,
};

use super::{PixelFns, normalise_satd_4x4, normalise_satd_8x8};

/// The SIMD128 kernel table (SIMD128 is a compile-time feature).
pub(crate) fn pixel_fns() -> PixelFns {
    PixelFns {
        // 4x4 SAD uses the scalar kernel: with +simd128 the compiler already
        // vectorises it, and it measured 12.5 ns vs 16.3 ns for the explicit
        // SIMD128 version (node 22, Ryzen 5950X). The explicit version stays
        // in use for the 4-wide SAD x4 (on par) and every wider block.
        sad: [
            super::scalar::sad::<4>,
            sad::<8>,
            sad::<16>,
            sad::<32>,
            sad::<64>,
        ],
        sad_x4: [
            sad_x4::<4>,
            sad_x4::<8>,
            sad_x4::<16>,
            sad_x4::<32>,
            sad_x4::<64>,
        ],
        sad_x4_quarters_16x16,
        satd_4x4: satd_4x4_tiles,
        satd_8x8: satd_8x8_tiles,
    }
}

// ---------------------------------------------------------------- loads ----

/// Rows covered by one load group of a `W`-wide block.
const fn rows_per_group(width: usize) -> usize {
    match width {
        4 => 4,
        8 => 2,
        _ => 1,
    }
}

/// # Safety
///
/// `N` bytes must be readable at `p`.
#[inline]
unsafe fn read<const N: usize>(p: *const u8) -> u64 {
    // SAFETY: guaranteed by the caller; unaligned reads.
    unsafe {
        match N {
            4 => u64::from(p.cast::<u32>().read_unaligned()),
            _ => p.cast::<u64>().read_unaligned(),
        }
    }
}

/// Load 16 bytes of a row group of a `W`-wide block: four rows of 4 bytes,
/// two rows of 8, or 16 bytes of one row starting at column `x`.
///
/// # Safety
///
/// The bytes read must be inside the block (kernel contract).
#[target_feature(enable = "simd128")]
#[inline]
unsafe fn load_group<const W: usize>(p: *const u8, stride: usize, x: usize) -> v128 {
    // SAFETY: forwarded caller guarantee.
    unsafe {
        match W {
            4 => u32x4(
                read::<4>(p) as u32,
                read::<4>(p.add(stride)) as u32,
                read::<4>(p.add(2 * stride)) as u32,
                read::<4>(p.add(3 * stride)) as u32,
            ),
            8 => u64x2(read::<8>(p), read::<8>(p.add(stride))),
            _ => v128_load(p.add(x).cast()),
        }
    }
}

// ------------------------------------------------------------------ SAD ----

/// Per-lane |a - b| widened to eight u16 lanes.
#[target_feature(enable = "simd128")]
#[inline]
fn abs_diff_widened(a: v128, b: v128) -> v128 {
    u16x8_extadd_pairwise_u8x16(v128_or(u8x16_sub_sat(a, b), u8x16_sub_sat(b, a)))
}

/// SAD of one row group (all 16-byte chunks of it) widened to u32 lanes.
///
/// # Safety
///
/// The row group at `src`/`rf` must be inside the block.
#[target_feature(enable = "simd128")]
#[inline]
unsafe fn group_sad<const W: usize>(
    src: *const u8,
    src_stride: usize,
    rf: *const u8,
    ref_stride: usize,
) -> v128 {
    let mut row = u16x8_splat(0);
    let chunks = if W <= 16 { 1 } else { W / 16 };
    for c in 0..chunks {
        // SAFETY: forwarded caller guarantee.
        let (a, b) = unsafe {
            (
                load_group::<W>(src, src_stride, 16 * c),
                load_group::<W>(rf, ref_stride, 16 * c),
            )
        };
        // At most 4 chunks x 2 x 255 per lane: fits u16.
        row = u16x8_add(row, abs_diff_widened(a, b));
    }
    u32x4_extadd_pairwise_u16x8(row)
}

#[target_feature(enable = "simd128")]
unsafe fn sad<const W: usize>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    h: usize,
) -> u32 {
    let mut acc = u32x4_splat(0);
    for y in (0..h).step_by(rows_per_group(W)) {
        // SAFETY: rows y..y + rows_per_group(W) are inside the block.
        let part = unsafe {
            group_sad::<W>(
                src.as_ptr().add(y * src_stride),
                src_stride,
                rf.as_ptr().add(y * ref_stride),
                ref_stride,
            )
        };
        acc = i32x4_add(acc, part);
    }
    sum_u32_lanes(acc)
}

#[target_feature(enable = "simd128")]
unsafe fn sad_x4<const W: usize>(
    src: &[u8],
    src_stride: usize,
    refs: [&[u8]; 4],
    ref_stride: usize,
    h: usize,
) -> [u32; 4] {
    let mut acc = [u32x4_splat(0); 4];
    for y in (0..h).step_by(rows_per_group(W)) {
        for (sum, rf) in acc.iter_mut().zip(refs) {
            // SAFETY: rows y..y + rows_per_group(W) are inside the block.
            let part = unsafe {
                group_sad::<W>(
                    src.as_ptr().add(y * src_stride),
                    src_stride,
                    rf.as_ptr().add(y * ref_stride),
                    ref_stride,
                )
            };
            *sum = i32x4_add(*sum, part);
        }
    }
    // Closures do not inherit target features, so no `map` here.
    [
        sum_u32_lanes(acc[0]),
        sum_u32_lanes(acc[1]),
        sum_u32_lanes(acc[2]),
        sum_u32_lanes(acc[3]),
    ]
}

#[target_feature(enable = "simd128")]
#[inline]
fn sum_u32_lanes(v: v128) -> u32 {
    u32x4_extract_lane::<0>(v)
        + u32x4_extract_lane::<1>(v)
        + u32x4_extract_lane::<2>(v)
        + u32x4_extract_lane::<3>(v)
}

/// Per-quarter SADs of a 16x16 block against four candidates. The widened
/// absolute differences of a 16-byte row leave the left 8 bytes' pair sums
/// in u16 lanes 0..4 and the right 8 bytes' in lanes 4..8; each half of the
/// block (8 rows) accumulates separately: at most 8 * 510 = 4080 per lane.
#[target_feature(enable = "simd128")]
unsafe fn sad_x4_quarters_16x16(
    src: &[u8],
    src_stride: usize,
    refs: [&[u8]; 4],
    ref_stride: usize,
) -> [[u32; 4]; 4] {
    let mut acc = [[u16x8_splat(0); 2]; 4];
    for y in 0..16 {
        // SAFETY: row y (16 bytes) is inside the 16x16 block.
        let a = unsafe { v128_load(src.as_ptr().add(y * src_stride).cast()) };
        for (halves, rf) in acc.iter_mut().zip(refs) {
            // SAFETY: as above, for each candidate.
            let b = unsafe { v128_load(rf.as_ptr().add(y * ref_stride).cast()) };
            halves[y / 8] = u16x8_add(halves[y / 8], abs_diff_widened(a, b));
        }
    }
    // Closures do not inherit target features, so no `map` here.
    [
        quarter_sums(acc[0]),
        quarter_sums(acc[1]),
        quarter_sums(acc[2]),
        quarter_sums(acc[3]),
    ]
}

/// [top-left, top-right, bottom-left, bottom-right] from the two
/// half-block accumulators of [`sad_x4_quarters_16x16`].
#[target_feature(enable = "simd128")]
#[inline]
fn quarter_sums(halves: [v128; 2]) -> [u32; 4] {
    // Lanes of the u32 view: [left, left, right, right] pair sums.
    let top = u32x4_extadd_pairwise_u16x8(halves[0]);
    let bottom = u32x4_extadd_pairwise_u16x8(halves[1]);
    [
        u32x4_extract_lane::<0>(top) + u32x4_extract_lane::<1>(top),
        u32x4_extract_lane::<2>(top) + u32x4_extract_lane::<3>(top),
        u32x4_extract_lane::<0>(bottom) + u32x4_extract_lane::<1>(bottom),
        u32x4_extract_lane::<2>(bottom) + u32x4_extract_lane::<3>(bottom),
    ]
}

// ----------------------------------------------------------------- SATD ----

#[target_feature(enable = "simd128")]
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
                hadamard_abs_sum::<4>(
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

#[target_feature(enable = "simd128")]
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
                hadamard_abs_sum::<8>(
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

/// Unnormalised Hadamard absolute sum of one `N` x `N` tile (`N` = 4 or 8).
///
/// # Safety
///
/// `N` rows of `N` bytes must be readable at `src` and `rf`.
#[target_feature(enable = "simd128")]
#[inline]
unsafe fn hadamard_abs_sum<const N: usize>(
    src: *const u8,
    src_stride: usize,
    rf: *const u8,
    ref_stride: usize,
) -> u32 {
    let mut d = [i16x8_splat(0); 8];
    for (y, row) in d.iter_mut().take(N).enumerate() {
        // SAFETY: row y of the tile is readable (caller contract); the
        // 4-byte read zero-extends, keeping unused lanes zero.
        let (a, b) = unsafe {
            (
                read::<N>(src.add(y * src_stride)),
                read::<N>(rf.add(y * ref_stride)),
            )
        };
        *row = i16x8_sub(
            u16x8_extend_low_u8x16(u64x2(a, 0)),
            u16x8_extend_low_u8x16(u64x2(b, 0)),
        );
    }
    let mut half = 1;
    while half < N {
        butterflies(&mut d, N, half);
        half *= 2;
    }
    let mut acc = u32x4_splat(0);
    if N == 4 {
        // Two rows per register; two pairwise stages finish each row.
        let a = i16x8_shuffle::<0, 1, 2, 3, 8, 9, 10, 11>(d[0], d[1]);
        let b = i16x8_shuffle::<0, 1, 2, 3, 8, 9, 10, 11>(d[2], d[3]);
        let (s1, d1) = pairwise_add_sub(a, b);
        let (s2, d2) = pairwise_add_sub(s1, d1);
        acc = i32x4_add(abs_widen(s2), abs_widen(d2));
    } else {
        for pair in d.as_chunks::<2>().0 {
            let (s1, d1) = pairwise_add_sub(pair[0], pair[1]);
            let (s2, d2) = pairwise_add_sub(s1, d1);
            let (s3, d3) = pairwise_add_sub(s2, d2);
            acc = i32x4_add(acc, i32x4_add(abs_widen(s3), abs_widen(d3)));
        }
    }
    sum_u32_lanes(acc)
}

/// One butterfly stage across the first `n` row registers.
#[target_feature(enable = "simd128")]
#[inline]
fn butterflies(rows: &mut [v128; 8], n: usize, half: usize) {
    for start in (0..n).step_by(2 * half) {
        for i in start..start + half {
            let (a, b) = (rows[i], rows[i + half]);
            rows[i] = i16x8_add(a, b);
            rows[i + half] = i16x8_sub(a, b);
        }
    }
}

/// Sums and differences of adjacent lanes of `a` then `b` (x86 `phaddw` order).
#[target_feature(enable = "simd128")]
#[inline]
fn pairwise_add_sub(a: v128, b: v128) -> (v128, v128) {
    let even = i16x8_shuffle::<0, 2, 4, 6, 8, 10, 12, 14>(a, b);
    let odd = i16x8_shuffle::<1, 3, 5, 7, 9, 11, 13, 15>(a, b);
    (i16x8_add(even, odd), i16x8_sub(even, odd))
}

/// |x| widened and summed in lane pairs to four u32 lanes. Values are at
/// most 16320, so the absolute value is exact as u16.
#[target_feature(enable = "simd128")]
#[inline]
fn abs_widen(x: v128) -> v128 {
    u32x4_extadd_pairwise_u16x8(i16x8_abs(x))
}
