//! Palette expansion for AV1's byte indices and AV2's packed indices.
//!
//! The SIMD lookup follows dav1d 1.5.4 and dav2d 237229e
//! (`src/x86/ipred_avx512.asm` and `ipred16_avx512.asm`, BSD-2-Clause,
//! see `docs/licenses/dav1d` and `docs/licenses/dav2d`).

use nc_common::{PlaneViewMut, Sample};

use crate::Isa;

/// Source indices for an eight-colour palette prediction.
#[derive(Clone, Copy, Debug)]
pub enum PaletteIndices<'a> {
    /// One index per byte and a row stride in bytes.
    Bytes(&'a [u8], usize),
    /// Consecutive rows, with the left index in each byte's low nibble.
    Packed(&'a [u8]),
}

pub(crate) fn expand<T: Sample>(
    isa: Isa,
    dst: &mut PlaneViewMut<'_, T>,
    colors: &[T; 8],
    indices: PaletteIndices<'_>,
) {
    match indices {
        PaletteIndices::Bytes(data, stride) => {
            expand_rows::<T, false>(isa, dst, colors, data, stride);
        }
        PaletteIndices::Packed(data) => {
            assert!(dst.width().is_multiple_of(2));
            expand_rows::<T, true>(isa, dst, colors, data, dst.width() / 2);
        }
    }
}

fn expand_rows<T: Sample, const PACKED: bool>(
    isa: Isa,
    dst: &mut PlaneViewMut<'_, T>,
    colors: &[T; 8],
    data: &[u8],
    stride: usize,
) {
    let (width, height) = (dst.width(), dst.height());
    if width == 0 || height == 0 {
        return;
    }
    let row_bytes = if PACKED { width / 2 } else { width };
    assert!(stride >= row_bytes);
    let end = (height - 1)
        .checked_mul(stride)
        .and_then(|start| start.checked_add(row_bytes))
        .expect("palette map span");
    let data = &data[..end];
    #[cfg(target_arch = "x86_64")]
    if isa == Isa::Avx512 && width <= 64 {
        let dst_stride = dst.stride();
        // SAFETY: dispatch validated the ISA. Both views cover all rows.
        unsafe {
            x86::expand::<T, PACKED>(
                dst.data_mut().as_mut_ptr(),
                (width, height, dst_stride),
                colors,
                data,
                stride,
            );
        }
        return;
    }
    let _ = isa;
    for y in 0..height {
        expand_row::<T, PACKED>(dst.row_mut(y), colors, &data[y * stride..][..row_bytes]);
    }
}

pub(crate) fn expand_row<T: Sample, const PACKED: bool>(
    dst: &mut [T],
    colors: &[T; 8],
    indices: &[u8],
) {
    if PACKED {
        for (pair, &index) in dst.as_chunks_mut::<2>().0.iter_mut().zip(indices) {
            pair[0] = colors[usize::from(index & 7)];
            pair[1] = colors[usize::from(index >> 4)];
        }
    } else {
        for (pixel, &index) in dst.iter_mut().zip(indices) {
            *pixel = colors[usize::from(index)];
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use core::arch::x86_64::{
        __m128i, __m256i, __m512i, _mm_loadu_si128, _mm_maskz_loadu_epi8, _mm_storeu_si128,
        _mm256_loadu_si256, _mm256_maskz_loadu_epi8, _mm256_storeu_si256, _mm512_broadcast_i32x4,
        _mm512_cvtepu8_epi16, _mm512_cvtepu16_epi64, _mm512_cvtepu32_epi64,
        _mm512_mask_storeu_epi8, _mm512_mask_storeu_epi16, _mm512_maskz_loadu_epi8,
        _mm512_multishift_epi64_epi8, _mm512_or_si512, _mm512_permutexvar_epi8,
        _mm512_permutexvar_epi16, _mm512_set1_epi64, _mm512_slli_epi16, _mm512_storeu_si512,
    };
    use nc_common::Sample;

    /// Spread each packed dword or word into one qword and select the
    /// successive four-bit indices with a single multi-shift.
    ///
    /// # Safety
    /// The Ice Lake tier is available, and `src` covers `count / 2` bytes.
    /// `count` is even and at most 64 byte or 32 word output lanes.
    #[inline]
    #[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vbmi")]
    unsafe fn packed<T: Sample>(src: *const u8, count: usize, table: __m512i) -> __m512i {
        // SAFETY: the mask enables only bytes inside the checked input.
        unsafe {
            if T::BYTES == 1 {
                let data = _mm256_maskz_loadu_epi8(u32::MAX >> (32 - count / 2), src.cast());
                let groups = _mm512_cvtepu32_epi64(data);
                let shifts = _mm512_set1_epi64(0x1c18_1410_0c08_0400);
                _mm512_permutexvar_epi8(_mm512_multishift_epi64_epi8(shifts, groups), table)
            } else {
                let data = _mm_maskz_loadu_epi8(u16::MAX >> (16 - count / 2), src.cast());
                let groups = _mm512_cvtepu16_epi64(data);
                let shifts = _mm512_set1_epi64(0x000c_0008_0004_0000);
                _mm512_permutexvar_epi16(_mm512_multishift_epi64_epi8(shifts, groups), table)
            }
        }
    }

    /// The references process several adjacent rows from the compact map
    /// before writing strided output. AV2's map fits the same grouping.
    ///
    /// # Safety
    /// The Ice Lake tier is available. Rows are valid and `height` is a
    /// multiple of four. `W` is 4, 8, 16, 32 or 64.
    #[inline]
    #[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vbmi")]
    unsafe fn packed_rows<T: Sample, const W: usize>(
        dst: *mut T,
        stride: usize,
        src: *const u8,
        height: usize,
        table: __m512i,
    ) {
        let row_bytes = T::BYTES * W;
        let rows = match row_bytes {
            4 | 8 | 16 => 4,
            32 => 2,
            _ => 1,
        };
        for y in (0..height).step_by(rows) {
            // SAFETY: the selected lane group contains complete source
            // rows. Each store fits one output row, including odd strides.
            unsafe {
                let indices = src.add(y * W / 2);
                let first = dst.add(y * stride);
                if row_bytes == 128 {
                    let left = packed::<T>(indices, 32, table);
                    let right = packed::<T>(indices.add(16), 32, table);
                    _mm512_storeu_si512(first.cast(), left);
                    _mm512_storeu_si512(first.add(32).cast(), right);
                    continue;
                }
                let pixels = if T::BYTES == 1 && W == 64 {
                    let pairs = _mm512_cvtepu8_epi16(_mm256_loadu_si256(indices.cast()));
                    let indices = _mm512_or_si512(pairs, _mm512_slli_epi16::<4>(pairs));
                    _mm512_permutexvar_epi8(indices, table)
                } else {
                    packed::<T>(indices, rows * W, table)
                };
                match row_bytes {
                    4 => {
                        let lanes: [u32; 16] = core::mem::transmute(pixels);
                        for (row, &lane) in lanes[..4].iter().enumerate() {
                            first.add(row * stride).cast::<u32>().write_unaligned(lane);
                        }
                    }
                    8 => {
                        let lanes: [u64; 8] = core::mem::transmute(pixels);
                        for (row, &lane) in lanes[..4].iter().enumerate() {
                            first.add(row * stride).cast::<u64>().write_unaligned(lane);
                        }
                    }
                    16 => {
                        let lanes: [__m128i; 4] = core::mem::transmute(pixels);
                        for (row, lane) in lanes.into_iter().enumerate() {
                            _mm_storeu_si128(first.add(row * stride).cast(), lane);
                        }
                    }
                    32 => {
                        let lanes: [__m256i; 2] = core::mem::transmute(pixels);
                        _mm256_storeu_si256(first.cast(), lanes[0]);
                        _mm256_storeu_si256(first.add(stride).cast(), lanes[1]);
                    }
                    _ => _mm512_storeu_si512(first.cast(), pixels),
                }
            }
        }
    }

    /// Expand one or two vectors per checked row.
    /// # Safety
    /// The processor supports the Ice Lake tier. The block is nonempty and
    /// at most 64 samples wide. Each input row contains all its indices.
    #[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vbmi")]
    pub(super) unsafe fn expand<T: Sample, const PACKED: bool>(
        dst: *mut T,
        (width, height, dst_stride): (usize, usize, usize),
        colors: &[T; 8],
        data: &[u8],
        stride: usize,
    ) {
        // SAFETY: every input and output uses only its validated active
        // lanes. Sample is sealed to u8 and u16, with the stated sizes.
        unsafe {
            let table = if T::BYTES == 1 {
                _mm512_set1_epi64(colors.as_ptr().cast::<i64>().read_unaligned())
            } else {
                _mm512_broadcast_i32x4(_mm_loadu_si128(colors.as_ptr().cast()))
            };
            if PACKED && height.is_multiple_of(4) {
                match width {
                    4 => return packed_rows::<T, 4>(dst, dst_stride, data.as_ptr(), height, table),
                    8 => return packed_rows::<T, 8>(dst, dst_stride, data.as_ptr(), height, table),
                    16 => {
                        return packed_rows::<T, 16>(dst, dst_stride, data.as_ptr(), height, table);
                    }
                    32 => {
                        return packed_rows::<T, 32>(dst, dst_stride, data.as_ptr(), height, table);
                    }
                    64 => {
                        return packed_rows::<T, 64>(dst, dst_stride, data.as_ptr(), height, table);
                    }
                    _ => {}
                }
            }
            if T::BYTES == 1 {
                let pixels = u64::MAX >> (64 - width);
                for y in 0..height {
                    let src = data.as_ptr().add(y * stride);
                    let colors = if PACKED {
                        packed::<T>(src, width, table)
                    } else {
                        _mm512_permutexvar_epi8(_mm512_maskz_loadu_epi8(pixels, src.cast()), table)
                    };
                    _mm512_mask_storeu_epi8(dst.add(y * dst_stride).cast(), pixels, colors);
                }
            } else {
                for y in 0..height {
                    for x in (0..width).step_by(32) {
                        let n = (width - x).min(32);
                        let pixels = u32::MAX >> (32 - n);
                        let src = data.as_ptr().add(y * stride);
                        let colors = if PACKED {
                            packed::<T>(src.add(x / 2), n, table)
                        } else {
                            let indices = _mm256_maskz_loadu_epi8(pixels, src.add(x).cast());
                            _mm512_permutexvar_epi16(_mm512_cvtepu8_epi16(indices), table)
                        };
                        _mm512_mask_storeu_epi16(
                            dst.add(y * dst_stride + x).cast(),
                            pixels,
                            colors,
                        );
                    }
                }
            }
        }
    }
}
