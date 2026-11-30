//! AVX2 palette lookup for byte pixels with packed or byte indices.
//!
//! Packed row schedules follow dav1d 1.5.4's `pal_pred_8bpc_avx2`
//! (`src/x86/ipred_avx2.asm`, BSD-2-Clause, see `docs/licenses/dav1d`).

use core::arch::x86_64::{
    __m128i, _mm_cvtsi32_si128, _mm_loadl_epi64, _mm_loadu_si128, _mm_set1_epi64x,
    _mm_shuffle_epi8, _mm_srli_epi16, _mm_storel_epi64, _mm_storeu_si128, _mm_unpackhi_epi8,
    _mm_unpacklo_epi8, _mm256_broadcastsi128_si256, _mm256_castsi256_si128,
    _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_permute4x64_epi64, _mm256_shuffle_epi8,
    _mm256_srli_epi16, _mm256_storeu_si256, _mm256_unpackhi_epi8, _mm256_unpacklo_epi8,
};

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
unsafe fn rows<const PACKED: bool, const W: usize>(
    dst: *mut u8,
    height: usize,
    dst_stride: usize,
    src: *const u8,
    stride: usize,
    table: __m128i,
) {
    // SAFETY: both routes use the whole checked footprint for this width.
    unsafe {
        if PACKED {
            packed_rows::<W>(dst, height, dst_stride, src, table);
        } else {
            byte_rows::<W>(dst, height, dst_stride, src, stride, table);
        }
    }
}

/// Return whether this width has a byte palette kernel.
///
/// # Safety
/// AVX2 is enabled, the palette has eight entries, and the checked input
/// and output views span every row. Packed heights are multiples of four.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn expand_bytes<const PACKED: bool>(
    dst: *mut u8,
    width: usize,
    height: usize,
    dst_stride: usize,
    colors: *const u8,
    src: *const u8,
    stride: usize,
) -> bool {
    // SAFETY: the caller checks the map span and destination view.
    unsafe {
        let table = _mm_set1_epi64x(colors.cast::<i64>().read_unaligned());
        match width {
            4 => rows::<PACKED, 4>(dst, height, dst_stride, src, stride, table),
            8 => rows::<PACKED, 8>(dst, height, dst_stride, src, stride, table),
            16 => rows::<PACKED, 16>(dst, height, dst_stride, src, stride, table),
            32 => rows::<PACKED, 32>(dst, height, dst_stride, src, stride, table),
            64 => rows::<PACKED, 64>(dst, height, dst_stride, src, stride, table),
            _ => return false,
        }
    }
    true
}
