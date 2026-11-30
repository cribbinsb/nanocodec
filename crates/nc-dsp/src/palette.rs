//! Palette expansion for AV1's byte indices and AV2's packed indices.
//!
//! The SIMD lookup follows dav1d 1.5.4 and dav2d 237229e
//! (`src/x86/ipred_avx512.asm`, `ipred16_avx512.asm`, and dav1d's
//! `src/arm/64/ipred.S` and `ipred16.S`, BSD-2-Clause, see
//! `docs/licenses/dav1d` and `docs/licenses/dav2d`).

use nc_common::{PlaneViewMut, Sample};

use crate::Isa;

#[cfg(target_arch = "x86_64")]
mod avx2;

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
    #[cfg(target_arch = "x86_64")]
    if isa == Isa::Avx2 && T::BYTES == 1 && (!PACKED || height.is_multiple_of(4)) {
        let dst_stride = dst.stride();
        // SAFETY: AVX2 is available and the views validate every active row.
        // Sample is sealed, and this route is selected only for u8.
        if unsafe {
            avx2::expand_bytes::<PACKED>(
                dst.data_mut().as_mut_ptr().cast(),
                width,
                height,
                dst_stride,
                colors.as_ptr().cast(),
                data.as_ptr(),
                stride,
            )
        } {
            return;
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        let arm = isa == Isa::Neon;
        #[cfg(target_os = "linux")]
        let arm = arm || isa == Isa::Sve2;
        if arm && (!PACKED || height.is_multiple_of(4)) {
            let dst_stride = dst.stride();
            // SAFETY: Arm dispatch enables NEON and both views cover all active rows.
            if unsafe {
                neon::expand::<T, PACKED>(
                    dst.data_mut().as_mut_ptr(),
                    width,
                    height,
                    dst_stride,
                    colors,
                    data.as_ptr(),
                    stride,
                )
            } {
                return;
            }
        }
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

#[cfg(target_arch = "aarch64")]
mod neon {
    use core::arch::aarch64::{
        uint8x16_t, vaddq_u8, vaddq_u16, vandq_u8, vcombine_u8, vcreate_u8, vdup_n_u8, vdupq_n_u8,
        vdupq_n_u16, vld1_u8, vld1q_u8, vqtbl1q_u8, vreinterpretq_u8_u16, vreinterpretq_u16_u8,
        vreinterpretq_u32_u8, vreinterpretq_u64_u8, vshrq_n_u8, vst1q_lane_u32, vst1q_lane_u64,
        vst1q_u8, vzip1q_u8, vzip2q_u8,
    };

    use nc_common::Sample;

    #[inline]
    #[target_feature(enable = "neon")]
    unsafe fn load<const N: usize>(src: *const u8) -> uint8x16_t {
        // SAFETY: the caller supplies exactly N bytes inside the checked map.
        unsafe {
            if N == 16 {
                vld1q_u8(src)
            } else {
                let low = if N == 8 {
                    vld1_u8(src)
                } else {
                    vcreate_u8(u64::from(src.cast::<u32>().read_unaligned()))
                };
                vcombine_u8(low, vdup_n_u8(0))
            }
        }
    }

    #[inline]
    #[target_feature(enable = "neon")]
    unsafe fn store<T: Sample, const W: usize, const N: usize>(
        dst: *mut T,
        stride: usize,
        pixels: uint8x16_t,
    ) {
        // SAFETY: all N output pixels are inside the validated view.
        unsafe {
            if N * T::BYTES == 4 {
                vst1q_lane_u32::<0>(dst.cast(), vreinterpretq_u32_u8(pixels));
            } else if N * T::BYTES == 8 {
                vst1q_lane_u64::<0>(dst.cast(), vreinterpretq_u64_u8(pixels));
            } else if W * T::BYTES == 4 {
                let rows = vreinterpretq_u32_u8(pixels);
                vst1q_lane_u32::<0>(dst.cast(), rows);
                vst1q_lane_u32::<1>(dst.add(stride).cast(), rows);
                vst1q_lane_u32::<2>(dst.add(2 * stride).cast(), rows);
                vst1q_lane_u32::<3>(dst.add(3 * stride).cast(), rows);
            } else if W * T::BYTES == 8 {
                let rows = vreinterpretq_u64_u8(pixels);
                vst1q_lane_u64::<0>(dst.cast(), rows);
                vst1q_lane_u64::<1>(dst.add(stride).cast(), rows);
            } else {
                vst1q_u8(dst.cast(), pixels);
            }
        }
    }

    #[inline]
    #[target_feature(enable = "neon")]
    unsafe fn lookup<T: Sample, const W: usize, const N: usize>(
        dst: *mut T,
        stride: usize,
        indices: uint8x16_t,
        table: uint8x16_t,
    ) {
        // SAFETY: the caller checked the output span for N indices.
        unsafe {
            if T::BYTES == 1 {
                store::<T, W, N>(dst, stride, vqtbl1q_u8(table, indices));
            } else {
                // Each word index i selects the two byte indices 2*i and 2*i+1.
                let twice = vaddq_u8(indices, indices);
                let offsets = vdupq_n_u16(0x0100);
                let first = vreinterpretq_u8_u16(vaddq_u16(
                    vreinterpretq_u16_u8(vzip1q_u8(twice, twice)),
                    offsets,
                ));
                let first = vqtbl1q_u8(table, first);
                if N == 4 {
                    store::<T, W, 4>(dst, stride, first);
                } else {
                    store::<T, W, 8>(dst, stride, first);
                }
                if N == 16 {
                    let second = vreinterpretq_u8_u16(vaddq_u16(
                        vreinterpretq_u16_u8(vzip2q_u8(twice, twice)),
                        offsets,
                    ));
                    let dst = dst.add(8 / W * stride + 8 % W);
                    store::<T, W, 8>(dst, stride, vqtbl1q_u8(table, second));
                }
            }
        }
    }

    #[inline]
    #[target_feature(enable = "neon")]
    unsafe fn rows<T: Sample, const PACKED: bool, const W: usize>(
        dst: *mut T,
        height: usize,
        dst_stride: usize,
        src: *const u8,
        stride: usize,
        table: uint8x16_t,
    ) {
        // SAFETY: full groups are present in the checked packed input. Byte
        // input reads only active indices of a single row at a time.
        unsafe {
            if PACKED {
                let group = match (T::BYTES, W) {
                    (1, 64) | (2, 32) => 2,
                    (2, 64) => 1,
                    _ => 4,
                };
                let low_mask = vdupq_n_u8(7);
                for block in 0..height / group {
                    let y = block * group;
                    let start = src.add(y * (W / 2));
                    let out = dst.add(y * dst_stride);
                    if W == 4 {
                        let packed = load::<8>(start);
                        let ix = vzip1q_u8(vandq_u8(packed, low_mask), vshrq_n_u8::<4>(packed));
                        lookup::<T, W, 16>(out, dst_stride, ix, table);
                    } else {
                        for x in (0..group * W).step_by(32) {
                            let packed = load::<16>(start.add(x / 2));
                            let low = vandq_u8(packed, low_mask);
                            let high = vshrq_n_u8::<4>(packed);
                            let first = out.add(x / W * dst_stride + x % W);
                            let second = out.add((x + 16) / W * dst_stride + (x + 16) % W);
                            lookup::<T, W, 16>(first, dst_stride, vzip1q_u8(low, high), table);
                            lookup::<T, W, 16>(second, dst_stride, vzip2q_u8(low, high), table);
                        }
                    }
                }
            } else {
                for y in 0..height {
                    let src = src.add(y * stride);
                    let dst = dst.add(y * dst_stride);
                    match W {
                        4 => lookup::<T, W, 4>(dst, dst_stride, load::<4>(src), table),
                        8 => lookup::<T, W, 8>(dst, dst_stride, load::<8>(src), table),
                        _ => {
                            for x in (0..W).step_by(16) {
                                lookup::<T, W, 16>(
                                    dst.add(x),
                                    dst_stride,
                                    load::<16>(src.add(x)),
                                    table,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[target_feature(enable = "neon")]
    pub(super) unsafe fn expand<T: Sample, const PACKED: bool>(
        dst: *mut T,
        width: usize,
        height: usize,
        dst_stride: usize,
        colors: &[T; 8],
        src: *const u8,
        stride: usize,
    ) -> bool {
        // SAFETY: the entry bounds and validates all rows. Sample is sealed
        // to u8 and u16, and the palette contains exactly eight entries.
        unsafe {
            let table = if T::BYTES == 1 {
                load::<8>(colors.as_ptr().cast())
            } else {
                load::<16>(colors.as_ptr().cast())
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
