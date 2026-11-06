//! AVX2 pixel kernels (x86-64).
//!
//! SAD packs rows into 256-bit registers and uses `vpsadbw`. Widths 4 and 8
//! gather several rows per register, and width 64 is two width-32 columns.
//! SATD runs the vertical Hadamard stages as butterflies across row
//! registers, then the horizontal stages with `phaddw`/`phsubw` on pairs of
//! rows. That gives the full transform without a transpose.
//!
//! Kernel contract: see the `pixel` module docs. Arithmetic intrinsics are
//! safe inside `#[target_feature(enable = "avx2")]` functions; only the
//! loads need `unsafe`.

use core::arch::x86_64::{
    __m128i, __m256i, _mm_abs_epi16, _mm_add_epi16, _mm_add_epi32, _mm_cvtepu8_epi16,
    _mm_cvtsi32_si128, _mm_cvtsi128_si32, _mm_hadd_epi16, _mm_hsub_epi16, _mm_loadl_epi64,
    _mm_madd_epi16, _mm_set1_epi16, _mm_setr_epi32, _mm_setzero_si128, _mm_shuffle_epi32,
    _mm_sub_epi16, _mm_unpacklo_epi64, _mm256_add_epi64, _mm256_castsi256_si128,
    _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_loadu2_m128i, _mm256_sad_epu8,
    _mm256_setr_epi64x, _mm256_setzero_si256, _mm256_zextsi128_si256,
};

use super::{PixelFns, normalise_satd_4x4, normalise_satd_8x8};

/// The AVX2 kernel table.
///
/// # Safety
///
/// The CPU must support AVX2 (`Isa::Avx2.is_supported()`).
pub(crate) unsafe fn pixel_fns() -> PixelFns {
    PixelFns {
        sad: [sad::<4>, sad::<8>, sad::<16>, sad::<32>, sad_w64],
        sad_x4: [
            sad_x4::<4>,
            sad_x4::<8>,
            sad_x4::<16>,
            sad_x4::<32>,
            sad_x4_w64,
        ],
        satd_4x4: satd_4x4_tiles,
        satd_8x8: satd_8x8_tiles,
    }
}

// ---------------------------------------------------------------- loads ----

/// Rows of a `W`-wide block that fill one register (`W` = 4, 8, 16 or 32).
const fn rows_per_group(width: usize) -> usize {
    match width {
        4 | 8 => 4,
        16 => 2,
        _ => 1,
    }
}

/// Load one row group of a `W`-wide block starting at `p` (width 4 fills
/// only the low 128 bits; the rest is zero).
///
/// # Safety
///
/// `rows_per_group(W)` rows of `W` bytes, `stride` apart, must be readable at `p`.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn load_group<const W: usize>(p: *const u8, stride: usize) -> __m256i {
    // SAFETY: the caller guarantees every row read here is in bounds; all
    // loads are unaligned-tolerant.
    unsafe {
        match W {
            4 => _mm256_zextsi128_si256(_mm_setr_epi32(
                read_i32(p),
                read_i32(p.add(stride)),
                read_i32(p.add(2 * stride)),
                read_i32(p.add(3 * stride)),
            )),
            8 => _mm256_setr_epi64x(
                read_i64(p),
                read_i64(p.add(stride)),
                read_i64(p.add(2 * stride)),
                read_i64(p.add(3 * stride)),
            ),
            16 => _mm256_loadu2_m128i(p.add(stride).cast(), p.cast()),
            _ => _mm256_loadu_si256(p.cast()),
        }
    }
}

/// # Safety
///
/// Four bytes must be readable at `p`.
#[inline]
unsafe fn read_i32(p: *const u8) -> i32 {
    // SAFETY: guaranteed by the caller.
    unsafe { p.cast::<i32>().read_unaligned() }
}

/// # Safety
///
/// Eight bytes must be readable at `p`.
#[inline]
unsafe fn read_i64(p: *const u8) -> i64 {
    // SAFETY: guaranteed by the caller.
    unsafe { p.cast::<i64>().read_unaligned() }
}

// ------------------------------------------------------------------ SAD ----

/// SAD for widths 4, 8, 16 and 32.
#[target_feature(enable = "avx2")]
unsafe fn sad<const W: usize>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    h: usize,
) -> u32 {
    let mut acc = _mm256_setzero_si256();
    for y in (0..h).step_by(rows_per_group(W)) {
        // SAFETY: rows y..y + rows_per_group(W) are inside the block, which
        // the kernel contract guarantees both slices cover.
        let (a, b) = unsafe {
            (
                load_group::<W>(src.as_ptr().add(y * src_stride), src_stride),
                load_group::<W>(rf.as_ptr().add(y * ref_stride), ref_stride),
            )
        };
        acc = _mm256_add_epi64(acc, _mm256_sad_epu8(a, b));
    }
    sum_u64_lanes(acc)
}

/// SAD for width 64: two width-32 columns.
#[target_feature(enable = "avx2")]
unsafe fn sad_w64(src: &[u8], src_stride: usize, rf: &[u8], ref_stride: usize, h: usize) -> u32 {
    // SAFETY: each 32-wide column lies inside the 64-wide block.
    unsafe {
        sad::<32>(src, src_stride, rf, ref_stride, h)
            + sad::<32>(&src[32..], src_stride, &rf[32..], ref_stride, h)
    }
}

/// Four-candidate SAD for widths 4, 8, 16 and 32.
#[target_feature(enable = "avx2")]
unsafe fn sad_x4<const W: usize>(
    src: &[u8],
    src_stride: usize,
    refs: [&[u8]; 4],
    ref_stride: usize,
    h: usize,
) -> [u32; 4] {
    let mut acc = [_mm256_setzero_si256(); 4];
    for y in (0..h).step_by(rows_per_group(W)) {
        // SAFETY: rows y..y + rows_per_group(W) are inside the block.
        let a = unsafe { load_group::<W>(src.as_ptr().add(y * src_stride), src_stride) };
        for (sum, rf) in acc.iter_mut().zip(refs) {
            // SAFETY: as above, for each candidate.
            let b = unsafe { load_group::<W>(rf.as_ptr().add(y * ref_stride), ref_stride) };
            *sum = _mm256_add_epi64(*sum, _mm256_sad_epu8(a, b));
        }
    }
    // Closures do not inherit target features, so no `map` here.
    [
        sum_u64_lanes(acc[0]),
        sum_u64_lanes(acc[1]),
        sum_u64_lanes(acc[2]),
        sum_u64_lanes(acc[3]),
    ]
}

/// Four-candidate SAD for width 64: two width-32 columns.
#[target_feature(enable = "avx2")]
unsafe fn sad_x4_w64(
    src: &[u8],
    src_stride: usize,
    refs: [&[u8]; 4],
    ref_stride: usize,
    h: usize,
) -> [u32; 4] {
    // SAFETY: each 32-wide column lies inside the 64-wide block.
    let (left, right) = unsafe {
        (
            sad_x4::<32>(src, src_stride, refs, ref_stride, h),
            sad_x4::<32>(
                &src[32..],
                src_stride,
                refs.map(|r| &r[32..]),
                ref_stride,
                h,
            ),
        )
    };
    [0, 1, 2, 3].map(|i| left[i] + right[i])
}

#[target_feature(enable = "avx2")]
#[inline]
fn sum_u64_lanes(v: __m256i) -> u32 {
    let sum = _mm_add_epi32(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v));
    // Each 64-bit lane holds a value < 2^32; add the two lanes' low words.
    let high = _mm_shuffle_epi32::<0b10_10_10_10>(sum);
    _mm_cvtsi128_si32(_mm_add_epi32(sum, high)) as u32
}

// ----------------------------------------------------------------- SATD ----

#[target_feature(enable = "avx2")]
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

#[target_feature(enable = "avx2")]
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
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn hadamard_4x4_abs_sum(
    src: *const u8,
    src_stride: usize,
    rf: *const u8,
    ref_stride: usize,
) -> u32 {
    let mut d = [_mm_setzero_si128(); 4];
    for (y, row) in d.iter_mut().enumerate() {
        // SAFETY: row y of the tile is readable (caller contract).
        let (a, b) = unsafe {
            (
                read_i32(src.add(y * src_stride)),
                read_i32(rf.add(y * ref_stride)),
            )
        };
        *row = _mm_sub_epi16(
            _mm_cvtepu8_epi16(_mm_cvtsi32_si128(a)),
            _mm_cvtepu8_epi16(_mm_cvtsi32_si128(b)),
        );
    }
    butterflies(&mut d, 1);
    butterflies(&mut d, 2);
    // Two rows per register; two pairwise add/sub stages complete each row.
    let (a, b) = (
        _mm_unpacklo_epi64(d[0], d[1]),
        _mm_unpacklo_epi64(d[2], d[3]),
    );
    let (s1, d1) = (_mm_hadd_epi16(a, b), _mm_hsub_epi16(a, b));
    let (s2, d2) = (_mm_hadd_epi16(s1, d1), _mm_hsub_epi16(s1, d1));
    sum_i32_lanes(_mm_add_epi32(abs_sum_pairs(s2), abs_sum_pairs(d2)))
}

/// Unnormalised Hadamard absolute sum of one 8x8 difference tile.
///
/// # Safety
///
/// Eight rows of eight bytes must be readable at `src` and `rf`.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn hadamard_8x8_abs_sum(
    src: *const u8,
    src_stride: usize,
    rf: *const u8,
    ref_stride: usize,
) -> u32 {
    let mut d = [_mm_setzero_si128(); 8];
    for (y, row) in d.iter_mut().enumerate() {
        // SAFETY: row y of the tile is readable (caller contract).
        let (a, b) = unsafe {
            (
                _mm_loadl_epi64(src.add(y * src_stride).cast()),
                _mm_loadl_epi64(rf.add(y * ref_stride).cast()),
            )
        };
        *row = _mm_sub_epi16(_mm_cvtepu8_epi16(a), _mm_cvtepu8_epi16(b));
    }
    butterflies(&mut d, 1);
    butterflies(&mut d, 2);
    butterflies(&mut d, 4);
    // Values stay below 8 * 8 * 255 = 16320, well inside i16.
    let mut sum = _mm_setzero_si128();
    for pair in d.as_chunks::<2>().0 {
        let (a, b) = (pair[0], pair[1]);
        let (s1, d1) = (_mm_hadd_epi16(a, b), _mm_hsub_epi16(a, b));
        let (s2, d2) = (_mm_hadd_epi16(s1, d1), _mm_hsub_epi16(s1, d1));
        let (s3, d3) = (_mm_hadd_epi16(s2, d2), _mm_hsub_epi16(s2, d2));
        sum = _mm_add_epi32(sum, _mm_add_epi32(abs_sum_pairs(s3), abs_sum_pairs(d3)));
    }
    sum_i32_lanes(sum)
}

/// One butterfly stage across row registers: rows `i` and `i + half`.
#[target_feature(enable = "avx2")]
#[inline]
fn butterflies<const N: usize>(rows: &mut [__m128i; N], half: usize) {
    for start in (0..N).step_by(2 * half) {
        for i in start..start + half {
            let (a, b) = (rows[i], rows[i + half]);
            rows[i] = _mm_add_epi16(a, b);
            rows[i + half] = _mm_sub_epi16(a, b);
        }
    }
}

/// |x| summed in pairs of i16 lanes, giving four i32 lanes.
#[target_feature(enable = "avx2")]
#[inline]
fn abs_sum_pairs(x: __m128i) -> __m128i {
    _mm_madd_epi16(_mm_abs_epi16(x), _mm_set1_epi16(1))
}

#[target_feature(enable = "avx2")]
#[inline]
fn sum_i32_lanes(v: __m128i) -> u32 {
    let v = _mm_add_epi32(v, _mm_shuffle_epi32::<0b01_00_11_10>(v));
    let v = _mm_add_epi32(v, _mm_shuffle_epi32::<0b10_11_00_01>(v));
    _mm_cvtsi128_si32(v) as u32
}
