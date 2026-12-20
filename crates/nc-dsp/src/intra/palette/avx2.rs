//! AVX2 palette lookup for packed or byte indices.
//!
//! Packed row schedules follow dav1d 1.5.4's byte and word AVX2 kernels
//! (`src/x86/ipred_avx2.asm` and `ipred16_avx2.asm`, BSD-2-Clause,
//! see `docs/licenses/dav1d`).

use core::arch::x86_64::{
    __m128i, __m256i, _mm_cvtsi32_si128, _mm_loadl_epi64, _mm_loadu_si128, _mm_set1_epi64x,
    _mm_setr_epi8, _mm_shuffle_epi8, _mm_srli_epi16, _mm_storel_epi64, _mm_storeu_si128,
    _mm_unpackhi_epi8, _mm_unpackhi_epi64, _mm_unpacklo_epi8, _mm_unpacklo_epi64,
    _mm256_broadcastsi128_si256, _mm256_castsi256_si128, _mm256_cvtepu8_epi16,
    _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_or_si256, _mm256_permute4x64_epi64,
    _mm256_shuffle_epi8, _mm256_shuffle_epi32, _mm256_slli_epi16, _mm256_srli_epi16,
    _mm256_storeu_si256, _mm256_unpackhi_epi8, _mm256_unpacklo_epi8,
};
use nc_common::Sample;

#[inline]
#[target_feature(enable = "avx2")]
unsafe fn packed_rows<const W: usize>(
    mut dst: *mut u8,
    height: usize,
    stride: usize,
    mut src: *const u8,
    table: __m128i,
) {
    let group = match W {
        64 => 1,
        32 => 2,
        _ => 4,
    };
    let wide = _mm256_broadcastsi128_si256(table);
    // SAFETY: each packet covers complete map and output rows. Valid 0..8
    // indices keep the high bit clear through both nibble selections.
    unsafe {
        for _ in 0..height / group {
            match W {
                4 => {
                    let packed = _mm_loadl_epi64(src.cast());
                    let indices = _mm_unpacklo_epi8(packed, _mm_srli_epi16::<4>(packed));
                    let rows: [u32; 4] = core::mem::transmute(_mm_shuffle_epi8(table, indices));
                    for (row, pixels) in rows.into_iter().enumerate() {
                        dst.add(row * stride).cast::<u32>().write_unaligned(pixels);
                    }
                }
                8 => {
                    let packed = _mm_loadu_si128(src.cast());
                    let left = _mm_shuffle_epi8(table, packed);
                    let right = _mm_shuffle_epi8(table, _mm_srli_epi16::<4>(packed));
                    let [a, b]: [u64; 2] = core::mem::transmute(_mm_unpacklo_epi8(left, right));
                    let [c, d]: [u64; 2] = core::mem::transmute(_mm_unpackhi_epi8(left, right));
                    dst.cast::<u64>().write_unaligned(a);
                    dst.add(stride).cast::<u64>().write_unaligned(b);
                    dst.add(2 * stride).cast::<u64>().write_unaligned(c);
                    dst.add(3 * stride).cast::<u64>().write_unaligned(d);
                }
                _ => {
                    let packed = _mm256_loadu_si256(src.cast());
                    let packed = if W == 16 {
                        packed
                    } else {
                        _mm256_permute4x64_epi64::<0xd8>(packed)
                    };
                    let left = _mm256_shuffle_epi8(wide, packed);
                    let right = _mm256_shuffle_epi8(wide, _mm256_srli_epi16::<4>(packed));
                    let top = _mm256_unpacklo_epi8(left, right);
                    let bottom = _mm256_unpackhi_epi8(left, right);
                    if W == 16 {
                        _mm_storeu_si128(dst.cast(), _mm256_castsi256_si128(top));
                        _mm_storeu_si128(dst.add(stride).cast(), _mm256_castsi256_si128(bottom));
                        _mm_storeu_si128(
                            dst.add(2 * stride).cast(),
                            _mm256_extracti128_si256::<1>(top),
                        );
                        _mm_storeu_si128(
                            dst.add(3 * stride).cast(),
                            _mm256_extracti128_si256::<1>(bottom),
                        );
                    } else {
                        _mm256_storeu_si256(dst.cast(), top);
                        let offset = if W == 32 { stride } else { 32 };
                        _mm256_storeu_si256(dst.add(offset).cast(), bottom);
                    }
                }
            }
            // The final destination advance can end past a cropped view.
            src = src.wrapping_add(W * group / 2);
            dst = dst.wrapping_add(group * stride);
        }
    }
}

#[inline]
#[target_feature(enable = "avx2")]
unsafe fn byte_rows<const W: usize>(
    dst: *mut u8,
    height: usize,
    dst_stride: usize,
    src: *const u8,
    stride: usize,
    table: __m128i,
) {
    let wide = _mm256_broadcastsi128_si256(table);
    // SAFETY: reads and writes are restricted to one validated row.
    unsafe {
        for y in 0..height {
            let src = src.add(y * stride);
            let dst = dst.add(y * dst_stride);
            match W {
                4 => {
                    let indices = _mm_cvtsi32_si128(src.cast::<i32>().read_unaligned());
                    let pixels: [u32; 4] = core::mem::transmute(_mm_shuffle_epi8(table, indices));
                    dst.cast::<u32>().write_unaligned(pixels[0]);
                }
                8 => _mm_storel_epi64(
                    dst.cast(),
                    _mm_shuffle_epi8(table, _mm_loadl_epi64(src.cast())),
                ),
                16 => _mm_storeu_si128(
                    dst.cast(),
                    _mm_shuffle_epi8(table, _mm_loadu_si128(src.cast())),
                ),
                _ => {
                    for x in (0..W).step_by(32) {
                        let indices = _mm256_loadu_si256(src.add(x).cast());
                        _mm256_storeu_si256(dst.add(x).cast(), _mm256_shuffle_epi8(wide, indices));
                    }
                }
            }
        }
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn lookup_words128(indices: __m128i, (low, high): (__m128i, __m128i)) -> (__m128i, __m128i) {
    let low = _mm_shuffle_epi8(low, indices);
    let high = _mm_shuffle_epi8(high, indices);
    (_mm_unpacklo_epi8(low, high), _mm_unpackhi_epi8(low, high))
}

#[inline]
#[target_feature(enable = "avx2")]
fn lookup_words256(indices: __m256i, (low, high): (__m256i, __m256i)) -> (__m256i, __m256i) {
    let low = _mm256_shuffle_epi8(low, indices);
    let high = _mm256_shuffle_epi8(high, indices);
    (
        _mm256_unpacklo_epi8(low, high),
        _mm256_unpackhi_epi8(low, high),
    )
}

#[inline]
#[target_feature(enable = "avx2")]
unsafe fn packed_word_rows<const W: usize>(
    mut dst: *mut u16,
    height: usize,
    stride: usize,
    mut src: *const u8,
    table: (__m128i, __m128i),
) {
    let group = match W {
        64 => 1,
        32 => 2,
        _ => 4,
    };
    let wide = (
        _mm256_broadcastsi128_si256(table.0),
        _mm256_broadcastsi128_si256(table.1),
    );
    // SAFETY: each read and store covers complete active rows.
    unsafe {
        for _ in 0..height / group {
            match W {
                4 => {
                    let packed = _mm_loadl_epi64(src.cast());
                    let indices = _mm_unpacklo_epi8(packed, _mm_srli_epi16::<4>(packed));
                    let (top, bottom) = lookup_words128(indices, table);
                    let [a, b]: [u64; 2] = core::mem::transmute(top);
                    let [c, d]: [u64; 2] = core::mem::transmute(bottom);
                    dst.cast::<u64>().write_unaligned(a);
                    dst.add(stride).cast::<u64>().write_unaligned(b);
                    dst.add(2 * stride).cast::<u64>().write_unaligned(c);
                    dst.add(3 * stride).cast::<u64>().write_unaligned(d);
                }
                8 => {
                    let packed = _mm256_cvtepu8_epi16(_mm_loadu_si128(src.cast()));
                    let indices = _mm256_or_si256(packed, _mm256_slli_epi16::<4>(packed));
                    let (top, bottom) = lookup_words256(indices, wide);
                    _mm_storeu_si128(dst.cast(), _mm256_castsi256_si128(top));
                    _mm_storeu_si128(dst.add(stride).cast(), _mm256_castsi256_si128(bottom));
                    _mm_storeu_si128(
                        dst.add(2 * stride).cast(),
                        _mm256_extracti128_si256::<1>(top),
                    );
                    _mm_storeu_si128(
                        dst.add(3 * stride).cast(),
                        _mm256_extracti128_si256::<1>(bottom),
                    );
                }
                _ => {
                    let packed = _mm256_shuffle_epi32::<0xd8>(_mm256_loadu_si256(src.cast()));
                    let packed = _mm256_permute4x64_epi64::<0xd8>(packed);
                    let high = _mm256_srli_epi16::<4>(packed);
                    let (a, b) = lookup_words256(_mm256_unpacklo_epi8(packed, high), wide);
                    let (c, d) = lookup_words256(_mm256_unpackhi_epi8(packed, high), wide);
                    let (second, third, fourth) = match W {
                        16 => (stride, 2 * stride, 3 * stride),
                        32 => (16, stride, stride + 16),
                        _ => (16, 32, 48),
                    };
                    _mm256_storeu_si256(dst.cast(), a);
                    _mm256_storeu_si256(dst.add(second).cast(), b);
                    _mm256_storeu_si256(dst.add(third).cast(), c);
                    _mm256_storeu_si256(dst.add(fourth).cast(), d);
                }
            }
            // The final destination advance can end past a cropped view.
            src = src.wrapping_add(W * group / 2);
            dst = dst.wrapping_add(group * stride);
        }
    }
}

#[inline]
#[target_feature(enable = "avx2")]
unsafe fn byte_index_word_rows<const W: usize>(
    dst: *mut u16,
    height: usize,
    dst_stride: usize,
    src: *const u8,
    stride: usize,
    table: (__m128i, __m128i),
) {
    // SAFETY: each iteration reads exactly the active byte indices
    // and fits every store inside the checked word row.
    unsafe {
        for y in 0..height {
            let src = src.add(y * stride);
            let dst = dst.add(y * dst_stride);
            for x in (0..W).step_by(16) {
                let indices = match W {
                    4 => _mm_cvtsi32_si128(src.cast::<i32>().read_unaligned()),
                    8 => _mm_loadl_epi64(src.cast()),
                    _ => _mm_loadu_si128(src.add(x).cast()),
                };
                let (low, high) = lookup_words128(indices, table);
                if W == 4 {
                    _mm_storel_epi64(dst.cast(), low);
                } else {
                    _mm_storeu_si128(dst.add(x).cast(), low);
                }
                if W >= 16 {
                    _mm_storeu_si128(dst.add(x + 8).cast(), high);
                }
            }
        }
    }
}

#[inline]
#[target_feature(enable = "avx2")]
unsafe fn rows<T: Sample, const PACKED: bool, const W: usize>(
    dst: *mut T,
    height: usize,
    dst_stride: usize,
    src: *const u8,
    stride: usize,
    table: __m128i,
) {
    // SAFETY: both routes use the whole checked footprint for this width.
    unsafe {
        if T::BYTES == 1 {
            if PACKED {
                packed_rows::<W>(dst.cast(), height, dst_stride, src, table);
            } else {
                byte_rows::<W>(dst.cast(), height, dst_stride, src, stride, table);
            }
        } else {
            let positions = _mm_setr_epi8(0, 2, 4, 6, 8, 10, 12, 14, 1, 3, 5, 7, 9, 11, 13, 15);
            let split = _mm_shuffle_epi8(table, positions);
            let table = (
                _mm_unpacklo_epi64(split, split),
                _mm_unpackhi_epi64(split, split),
            );
            if PACKED {
                packed_word_rows::<W>(dst.cast(), height, dst_stride, src, table);
            } else {
                byte_index_word_rows::<W>(dst.cast(), height, dst_stride, src, stride, table);
            }
        }
    }
}

/// Return whether this width has an AVX2 palette kernel.
///
/// # Safety
/// AVX2 is enabled, the palette has eight entries, and the checked input
/// and output views span every row. Packed heights are multiples of four.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn expand<T: Sample, const PACKED: bool>(
    dst: *mut T,
    width: usize,
    height: usize,
    dst_stride: usize,
    colors: &[T; 8],
    src: *const u8,
    stride: usize,
) -> bool {
    // SAFETY: the caller checks the map span and destination view.
    unsafe {
        let table = if T::BYTES == 1 {
            _mm_set1_epi64x(colors.as_ptr().cast::<i64>().read_unaligned())
        } else {
            _mm_loadu_si128(colors.as_ptr().cast())
        };
        match width {
            4 => rows::<T, PACKED, 4>(dst, height, dst_stride, src, stride, table),
            8 => rows::<T, PACKED, 8>(dst, height, dst_stride, src, stride, table),
            16 => rows::<T, PACKED, 16>(dst, height, dst_stride, src, stride, table),
            32 => rows::<T, PACKED, 32>(dst, height, dst_stride, src, stride, table),
            64 => rows::<T, PACKED, 64>(dst, height, dst_stride, src, stride, table),
            _ => return false,
        }
    }
    true
}
