//! High-depth AV1 directional prediction. The width-specific grouped rows,
//! clamped edge extension, and rounded word interpolation follow dav1d
//! 1.5.4 `ipred_z1_16bpc` through `ipred_z3_16bpc` in `src/x86/ipred16_avx2.asm` and
//! `src/x86/ipred16_avx512.asm` (BSD-2-Clause, see `THIRD_PARTY.md`).

#![allow(clippy::inline_always)]

use core::arch::x86_64::{
    __m128i, __m256i, __m512i, _mm_add_epi16, _mm_castsi128_pd, _mm_cvtsi32_si128, _mm_loadl_epi64,
    _mm_loadu_si128, _mm_mulhrs_epi16, _mm_set1_epi16, _mm_setr_epi8, _mm_setzero_si128,
    _mm_shuffle_epi8, _mm_storeh_pd, _mm_storel_epi64, _mm_storeu_si128, _mm_sub_epi16,
    _mm_unpacklo_epi64, _mm256_add_epi16, _mm256_add_epi32, _mm256_blendv_epi8,
    _mm256_castsi256_si128, _mm256_cmpgt_epi16, _mm256_extracti128_si256, _mm256_i32gather_epi32,
    _mm256_loadu_si256, _mm256_madd_epi16, _mm256_max_epi16, _mm256_mulhrs_epi16,
    _mm256_mullo_epi16, _mm256_packus_epi32, _mm256_set_m128i, _mm256_set1_epi16,
    _mm256_set1_epi32, _mm256_setzero_si256, _mm256_slli_epi16, _mm256_srai_epi32,
    _mm256_storeu_si256, _mm256_sub_epi16, _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
    _mm512_add_epi16, _mm512_and_si512, _mm512_castsi512_si256, _mm512_cmpgt_epu16_mask,
    _mm512_cmplt_epi16_mask, _mm512_extracti64x4_epi64, _mm512_loadu_si512,
    _mm512_mask_blend_epi16, _mm512_mask_loadu_epi16, _mm512_min_epu16, _mm512_mulhrs_epi16,
    _mm512_mullo_epi16, _mm512_permutex2var_epi16, _mm512_permutexvar_epi16, _mm512_set1_epi16,
    _mm512_sll_epi16, _mm512_slli_epi16, _mm512_srai_epi16, _mm512_srli_epi16, _mm512_storeu_si512,
    _mm512_sub_epi16,
};
use core::mem::MaybeUninit;

use nc_common::PlaneViewMut;

use super::zones_avx2::{base, lane_grid, weight};
use crate::intra_prediction::av1_block::{
    BlockEdges, EdgeFilterCtx, ZONE_TABLE, Zone, ZoneBlock, with_both, with_one_edge,
};

const EDGE_SAMPLES: usize = 128;
const MAX_WIDTH: usize = 64;

/// One-edge prediction at every transform shape and zone 2 up to 16×16.
pub(super) unsafe fn predict<const ICL: bool>(
    edges: &BlockEdges<u16>,
    angle: u16,
    filter: Option<EdgeFilterCtx>,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    let (w, h) = edges.shape();
    assert_eq!(
        (w, h),
        (dst.width(), dst.height()),
        "intra destination size"
    );
    if angle > 180 {
        with_one_edge::<true>(
            edges,
            angle,
            filter,
            dst,
            |edge, last, dy, upsample, dst| {
                // SAFETY: the table selected this ISA, and the dimensions and
                // source edge were validated by the common prediction driver.
                unsafe { predict_left::<ICL>(edge, last, dy, upsample, dst) };
            },
        );
        return;
    }
    if angle > 90 {
        with_both(edges, angle, filter, dst, |block, dst| {
            // SAFETY: dispatch selected the ISA and the validated narrow
            // shape keeps the indices within the two prepared tables.
            unsafe {
                match w {
                    4 if ICL => both_icl::<4>(block, dst),
                    8 if ICL => both_icl::<8>(block, dst),
                    16 if ICL => both_icl::<16>(block, dst),
                    4 => both_avx2::<4>(block, dst),
                    8 => both_avx2::<8>(block, dst),
                    16 => both_avx2::<16>(block, dst),
                    _ => unreachable!("valid narrow AV1 transform width"),
                }
            }
        });
        return;
    }
    with_one_edge::<false>(
        edges,
        angle,
        filter,
        dst,
        |edge, last, dx, upsample, dst| {
            let width = dst.width();
            let height = dst.height();
            let access = width << usize::from(upsample);
            // SAFETY: dispatch selected AVX2 or Ice Lake, and the view covers
            // each width-specific store.
            unsafe {
                if dx == 64 && !upsample {
                    // At exactly 45 degrees every projection has zero
                    // weight and the final row ends at the edge's last sample.
                    return match width {
                        4 => above_diagonal::<4>(edge, dst),
                        8 => above_diagonal::<8>(edge, dst),
                        16 => above_diagonal::<16>(edge, dst),
                        32 => above_diagonal::<32>(edge, dst),
                        64 if ICL => above_diagonal_icl(edge, dst),
                        _ => above_diagonal::<64>(edge, dst),
                    };
                }
                if ICL && width <= 16 && last < 32 {
                    return match (width, upsample) {
                        (4, false) => single_icl_narrow::<4, false, false>(edge, last, dx, dst),
                        (4, true) => single_icl_narrow::<4, true, false>(edge, last, dx, dst),
                        (8, false) => single_icl_narrow::<8, false, false>(edge, last, dx, dst),
                        (8, true) => single_icl_narrow::<8, true, false>(edge, last, dx, dst),
                        _ => single_icl_narrow::<16, false, false>(edge, last, dx, dst),
                    };
                }

                let mut padded = [MaybeUninit::<u16>::uninit(); EDGE_SAMPLES + MAX_WIDTH];
                let projected_last = ((dx * height) << usize::from(upsample)) >> 6;
                let line = if projected_last + access <= last {
                    edge
                } else {
                    // Extend the prepared edge through the last possible
                    // shifted vector load. Only the used prefix is written.
                    let last_sample = edge[last];
                    let base = padded.as_mut_ptr().cast::<u16>();
                    core::ptr::copy_nonoverlapping(edge.as_ptr(), base, last);
                    let end = last + access + 1;
                    padded[last..end].fill(MaybeUninit::new(last_sample));
                    core::slice::from_raw_parts(base, end)
                };
                match (width, upsample) {
                    (4, false) => above_narrow::<4, false>(line, last, dx, dst),
                    (4, true) => above_narrow::<4, true>(line, last, dx, dst),
                    (8, false) => above_narrow::<8, false>(line, last, dx, dst),
                    (8, true) => above_narrow::<8, true>(line, last, dx, dst),
                    (16, false) => above_wide::<16>(line, last, dx, dst),
                    (32, false) if ICL => above_icl::<32>(line, last, dx, dst),
                    (64, false) if ICL => above_icl::<64>(line, last, dx, dst),
                    (32, false) => above_wide::<32>(line, last, dx, dst),
                    (64, false) => above_wide::<64>(line, last, dx, dst),
                    _ => unreachable!("valid AV1 transform shape and upsampling"),
                }
            }
        },
    );
}

#[target_feature(enable = "avx2")]
unsafe fn above_diagonal<const W: usize>(edge: &[u16], dst: &mut PlaneViewMut<'_, u16>) {
    let height = dst.height();
    let stride = dst.stride();
    let out = dst.data_mut().as_mut_ptr();
    // SAFETY: the input and output cannot alias. For the last row the
    // source starts at height and ends at height + W, the prepared span.
    unsafe {
        for row in 0..height {
            core::ptr::copy_nonoverlapping(edge.as_ptr().add(row + 1), out.add(row * stride), W);
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn above_diagonal_icl(edge: &[u16], dst: &mut PlaneViewMut<'_, u16>) {
    let height = dst.height();
    let stride = dst.stride();
    let out = dst.data_mut().as_mut_ptr();
    // SAFETY: each read is 64 samples from the validated prepared span
    // and each output row is exactly 64 samples wide.
    unsafe {
        for row in 0..height {
            let src = edge.as_ptr().add(row + 1);
            let out = out.add(row * stride);
            let a = _mm512_loadu_si512(src.cast());
            let b = _mm512_loadu_si512(src.add(32).cast());
            _mm512_storeu_si512(out.cast(), a);
            _mm512_storeu_si512(out.add(32).cast(), b);
        }
    }
}

/// Consecutive or upsampled word pairs for four or eight pixels.
#[inline(always)]
unsafe fn edge_pair<const W: usize, const UP: bool>(src: *const u16) -> (__m128i, __m128i) {
    // SAFETY: the staged edge covers the shifted and unshifted vector loads.
    unsafe {
        if UP {
            let even = _mm_setr_epi8(0, 1, 4, 5, 8, 9, 12, 13, -1, -1, -1, -1, -1, -1, -1, -1);
            let odd = _mm_setr_epi8(2, 3, 6, 7, 10, 11, 14, 15, -1, -1, -1, -1, -1, -1, -1, -1);
            let lo = _mm_loadu_si128(src.cast());
            let a = _mm_shuffle_epi8(lo, even);
            let b = _mm_shuffle_epi8(lo, odd);
            if W == 4 {
                (a, b)
            } else {
                let hi = _mm_loadu_si128(src.add(8).cast());
                (
                    _mm_unpacklo_epi64(a, _mm_shuffle_epi8(hi, even)),
                    _mm_unpacklo_epi64(b, _mm_shuffle_epi8(hi, odd)),
                )
            }
        } else if W == 4 {
            (
                _mm_loadl_epi64(src.cast()),
                _mm_loadl_epi64(src.add(1).cast()),
            )
        } else {
            (
                _mm_loadu_si128(src.cast()),
                _mm_loadu_si128(src.add(1).cast()),
            )
        }
    }
}

#[inline(always)]
unsafe fn narrow_row<const W: usize, const UP: bool>(
    line: *const u16,
    last: usize,
    position: usize,
) -> (__m128i, __m128i, __m128i) {
    let base = (position >> 6).min(last);
    // SAFETY: the caller staged this edge, including the clamped extension.
    unsafe {
        let (a, b) = edge_pair::<W, UP>(line.add(base));
        (a, b, _mm_set1_epi16(((position & 0x3e) << 9) as i16))
    }
}

#[target_feature(enable = "avx2")]
unsafe fn above_narrow<const W: usize, const UP: bool>(
    line: &[u16],
    last: usize,
    dx: usize,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    let height = dst.height();
    let stride = dst.stride();
    let target = dst.data_mut().as_mut_ptr();
    let step = dx << usize::from(UP);
    let line = line.as_ptr();
    let mut position = step;
    // SAFETY: prepared edge vector reads may extend past `last`, and the
    // exact-width stores cover four or two complete rows of the view.
    unsafe {
        for row in (0..height).step_by(16 / W) {
            let (a0, b0, f0) = narrow_row::<W, UP>(line, last, position);
            let (a1, b1, f1) = narrow_row::<W, UP>(line, last, position + step);
            let (a, b, f) = if W == 4 {
                let (a2, b2, f2) = narrow_row::<W, UP>(line, last, position + 2 * step);
                let (a3, b3, f3) = narrow_row::<W, UP>(line, last, position + 3 * step);
                (
                    _mm256_set_m128i(_mm_unpacklo_epi64(a2, a3), _mm_unpacklo_epi64(a0, a1)),
                    _mm256_set_m128i(_mm_unpacklo_epi64(b2, b3), _mm_unpacklo_epi64(b0, b1)),
                    _mm256_set_m128i(_mm_unpacklo_epi64(f2, f3), _mm_unpacklo_epi64(f0, f1)),
                )
            } else {
                (
                    _mm256_set_m128i(a1, a0),
                    _mm256_set_m128i(b1, b0),
                    _mm256_set_m128i(f1, f0),
                )
            };
            let pixels = _mm256_add_epi16(a, _mm256_mulhrs_epi16(_mm256_sub_epi16(b, a), f));
            store_avx2::<W>(pixels, target.add(row * stride), stride);
            position += (16 / W) * step;
        }
    }
}

#[target_feature(enable = "avx2")]
unsafe fn above_wide<const W: usize>(
    line: &[u16],
    last: usize,
    step: usize,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    let stride = dst.stride();
    let height = dst.height();
    let mut position = step;
    let dst = dst.data_mut().as_mut_ptr();
    let line = line.as_ptr();
    // SAFETY: the last sample repeats through the largest shifted vector
    // load. Each output row has W pixels and W is a multiple of 16.
    unsafe {
        for row in 0..height {
            let src = line.add((position >> 6).min(last));
            let out = dst.add(row * stride);
            let frac = _mm256_set1_epi16(((position & 0x3e) << 9) as i16);
            for x in (0..W).step_by(16) {
                let a = _mm256_loadu_si256(src.add(x).cast());
                let b = _mm256_loadu_si256(src.add(x + 1).cast());
                let pixels = _mm256_add_epi16(a, _mm256_mulhrs_epi16(_mm256_sub_epi16(b, a), frac));
                _mm256_storeu_si256(out.add(x).cast(), pixels);
            }
            position += step;
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn above_icl<const W: usize>(
    line: &[u16],
    last: usize,
    step: usize,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    let stride = dst.stride();
    let height = dst.height();
    let mut position = step;
    let dst = dst.data_mut().as_mut_ptr();
    let line = line.as_ptr();
    // SAFETY: the last sample repeats through the largest shifted vector
    // load. Each output row has W pixels and W is a multiple of 32.
    unsafe {
        for row in 0..height {
            let src = line.add((position >> 6).min(last));
            let out = dst.add(row * stride);
            let frac = _mm512_set1_epi16(((position & 0x3e) << 9) as i16);
            for x in (0..W).step_by(32) {
                let a = _mm512_loadu_si512(src.add(x).cast());
                let b = _mm512_loadu_si512(src.add(x + 1).cast());
                let pixels = _mm512_add_epi16(a, _mm512_mulhrs_epi16(_mm512_sub_epi16(b, a), frac));
                _mm512_storeu_si512(out.add(x).cast(), pixels);
            }
            position += step;
        }
    }
}

/// Positions of the first sample of each narrow row, before adding dx.
const fn narrow_positions<const W: usize, const UP: bool>() -> ([i16; 32], [i16; 32]) {
    let mut rows = [0; 32];
    let mut columns = [0; 32];
    let mut i = 0;
    while i < 32 {
        rows[i] = (i / W + 1) as i16;
        columns[i] = ((i % W) << (6 + UP as usize)) as i16;
        i += 1;
    }
    (rows, columns)
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn single_icl_narrow<const W: usize, const UP: bool, const LEFT: bool>(
    line: &[u16],
    last: usize,
    dx: usize,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    let (rows, columns) = const { narrow_positions::<W, UP>() };
    let step = dx << usize::from(UP);
    let height = dst.height();
    let stride = dst.stride();
    let target = dst.data_mut().as_mut_ptr();
    // SAFETY: masked loads read only the prepared edge prefix. The vector
    // indices clamp to its last sample and at most height rows are stored.
    unsafe {
        let valid = (1u32 << last) - 1;
        let tail = _mm512_set1_epi16(line[last] as i16);
        let a = _mm512_mask_loadu_epi16(tail, valid, line.as_ptr().cast());
        let b = _mm512_mask_loadu_epi16(tail, valid >> 1, line.as_ptr().add(1).cast());
        let columns = _mm512_loadu_si512(columns.as_ptr().cast());
        let rows = _mm512_loadu_si512(rows.as_ptr().cast());
        let last = _mm512_set1_epi16(last as i16);
        let delta = _mm512_set1_epi16(step as i16);
        let (mut position, batch_step) = if LEFT {
            let columns = if UP {
                _mm512_srli_epi16::<7>(columns)
            } else {
                _mm512_srli_epi16::<6>(columns)
            };
            let one = _mm512_set1_epi16(1);
            let leftward = _mm512_mullo_epi16(_mm512_add_epi16(columns, one), delta);
            let down = _mm512_sll_epi16(
                _mm512_sub_epi16(rows, one),
                _mm_cvtsi32_si128(6 + i32::from(UP)),
            );
            (
                _mm512_add_epi16(leftward, down),
                _mm512_set1_epi16(((32 / W) << (6 + usize::from(UP))) as i16),
            )
        } else {
            (
                _mm512_add_epi16(_mm512_mullo_epi16(rows, delta), columns),
                _mm512_set1_epi16(((32 / W) * step) as i16),
            )
        };
        let frac_mask = _mm512_set1_epi16(62);
        for row in (0..height).step_by(32 / W) {
            let index = _mm512_min_epu16(_mm512_srli_epi16::<6>(position), last);
            let fract = _mm512_slli_epi16::<9>(_mm512_and_si512(position, frac_mask));
            let left = _mm512_permutexvar_epi16(index, a);
            let right = _mm512_permutexvar_epi16(index, b);
            let pixels = _mm512_add_epi16(
                left,
                _mm512_mulhrs_epi16(_mm512_sub_epi16(right, left), fract),
            );
            let out = target.add(row * stride);
            store_icl::<W>(pixels, out, stride, height);
            position = _mm512_add_epi16(position, batch_step);
        }
    }
}

#[inline(always)]
unsafe fn store_avx2<const W: usize>(pixels: __m256i, out: *mut u16, stride: usize) {
    // SAFETY: the caller validated the output span for 16/W complete rows.
    unsafe {
        let low = _mm256_castsi256_si128(pixels);
        let high = _mm256_extracti128_si256::<1>(pixels);
        match W {
            4 => {
                _mm_storel_epi64(out.cast(), low);
                _mm_storeh_pd(out.add(stride).cast(), _mm_castsi128_pd(low));
                _mm_storel_epi64(out.add(2 * stride).cast(), high);
                _mm_storeh_pd(out.add(3 * stride).cast(), _mm_castsi128_pd(high));
            }
            8 => {
                _mm_storeu_si128(out.cast(), low);
                _mm_storeu_si128(out.add(stride).cast(), high);
            }
            _ => _mm256_storeu_si256(out.cast(), pixels),
        }
    }
}

#[inline(always)]
unsafe fn store_icl<const W: usize>(pixels: __m512i, out: *mut u16, stride: usize, height: usize) {
    // SAFETY: the caller validated the output span. A 4×4 block uses only
    // the first 16 lanes; every other supported block contains whole groups.
    unsafe {
        match W {
            4 => {
                store_avx2::<4>(_mm512_castsi512_si256(pixels), out, stride);
                if height > 4 {
                    store_avx2::<4>(
                        _mm512_extracti64x4_epi64::<1>(pixels),
                        out.add(4 * stride),
                        stride,
                    );
                }
            }
            8 => {
                store_avx2::<8>(_mm512_castsi512_si256(pixels), out, stride);
                store_avx2::<8>(
                    _mm512_extracti64x4_epi64::<1>(pixels),
                    out.add(2 * stride),
                    stride,
                );
            }
            _ => {
                _mm256_storeu_si256(out.cast(), _mm512_castsi512_si256(pixels));
                _mm256_storeu_si256(
                    out.add(stride).cast(),
                    _mm512_extracti64x4_epi64::<1>(pixels),
                );
            }
        }
    }
}

/// Gather both adjacent words of the chosen edge at once. Each output
/// packet uses a `pmaddwd` with its pair of five-bit weights.
#[inline(always)]
unsafe fn interpolate_pairs(table: *const u16, idx: __m256i, weights: __m256i) -> __m256i {
    // SAFETY: the index picks a pair wholly within one of the two tables.
    unsafe {
        let zero = _mm256_setzero_si256();
        let inverse = _mm256_sub_epi16(_mm256_set1_epi16(32), weights);
        let round = _mm256_set1_epi32(16);
        let lo = _mm256_unpacklo_epi16(idx, zero);
        let hi = _mm256_unpackhi_epi16(idx, zero);
        #[allow(
            clippy::cast_ptr_alignment,
            reason = "vpgatherdd accepts unaligned words"
        )]
        let src = table.cast::<i32>();
        let samples0 = _mm256_i32gather_epi32::<2>(src, lo);
        let samples1 = _mm256_i32gather_epi32::<2>(src, hi);
        let weighted0 = _mm256_madd_epi16(samples0, _mm256_unpacklo_epi16(inverse, weights));
        let weighted1 = _mm256_madd_epi16(samples1, _mm256_unpackhi_epi16(inverse, weights));
        _mm256_packus_epi32(
            _mm256_srai_epi32::<5>(_mm256_add_epi32(weighted0, round)),
            _mm256_srai_epi32::<5>(_mm256_add_epi32(weighted1, round)),
        )
    }
}

#[target_feature(enable = "avx2")]
unsafe fn both_avx2<const W: usize>(block: &ZoneBlock<'_, u16>, dst: &mut PlaneViewMut<'_, u16>) {
    let Zone::Both {
        dx,
        dy,
        upsample_above,
        upsample_left,
    } = block.zone
    else {
        unreachable!("the prepared block has both edges");
    };
    let mut table = [0; 2 * ZONE_TABLE];
    table[..ZONE_TABLE].copy_from_slice(&block.above[..ZONE_TABLE]);
    table[ZONE_TABLE..].copy_from_slice(&block.left[..ZONE_TABLE]);
    let height = dst.height();
    let stride = dst.stride();
    let target = dst.data_mut().as_mut_ptr();
    // SAFETY: rows and columns are at most 16, and the prepared tables
    // contain every chosen pair. Negative positions left of the corner on
    // a discarded edge are clamped before selection.
    unsafe {
        let (column, row) = lane_grid(W);
        let one = _mm256_set1_epi16(1);
        let mut x = _mm256_sub_epi16(
            _mm256_slli_epi16::<6>(column),
            _mm256_mullo_epi16(_mm256_add_epi16(row, one), _mm256_set1_epi16(dx as i16)),
        );
        let mut y = _mm256_sub_epi16(
            _mm256_slli_epi16::<6>(row),
            _mm256_mullo_epi16(_mm256_add_epi16(column, one), _mm256_set1_epi16(dy as i16)),
        );
        let left_weights = weight(y, upsample_left);
        let x_step = _mm256_set1_epi16((dx * (16 / W) as i32) as i16);
        let y_step = _mm256_set1_epi16(((16 / W) << 6) as i16);
        let margin = _mm256_set1_epi16(2);
        let lowest = _mm256_set1_epi16(-2);
        let left_offset = _mm256_set1_epi16((ZONE_TABLE + 2) as i16);
        for row in (0..height).step_by(16 / W) {
            let use_left = _mm256_cmpgt_epi16(_mm256_set1_epi16(-64), x);
            let above_index = _mm256_add_epi16(base(x, upsample_above), margin);
            let left_index = _mm256_add_epi16(
                _mm256_max_epi16(base(y, upsample_left), lowest),
                left_offset,
            );
            let index = _mm256_blendv_epi8(above_index, left_index, use_left);
            let frac = _mm256_blendv_epi8(weight(x, upsample_above), left_weights, use_left);
            let values = interpolate_pairs(table.as_ptr(), index, frac);
            store_avx2::<W>(values, target.add(row * stride), stride);
            x = _mm256_sub_epi16(x, x_step);
            y = _mm256_add_epi16(y, y_step);
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn both_icl<const W: usize>(block: &ZoneBlock<'_, u16>, dst: &mut PlaneViewMut<'_, u16>) {
    let Zone::Both {
        dx,
        dy,
        upsample_above,
        upsample_left,
    } = block.zone
    else {
        unreachable!("the prepared block has both edges");
    };
    let height = dst.height();
    let stride = dst.stride();
    let target = dst.data_mut().as_mut_ptr();
    let (rows, columns) = const { narrow_positions::<W, false>() };
    // SAFETY: both tables contain at least 32 words, and all selected
    // lanes read from their own prepared edge at or after its corner.
    unsafe {
        let above = _mm512_loadu_si512(block.above.as_ptr().cast());
        let left = _mm512_loadu_si512(block.left.as_ptr().cast());
        let rows = _mm512_loadu_si512(rows.as_ptr().cast());
        let columns = _mm512_loadu_si512(columns.as_ptr().cast());
        let one = _mm512_set1_epi16(1);
        let mut x = _mm512_sub_epi16(
            columns,
            _mm512_mullo_epi16(rows, _mm512_set1_epi16(dx as i16)),
        );
        let mut y = _mm512_sub_epi16(
            _mm512_slli_epi16::<6>(_mm512_sub_epi16(rows, one)),
            _mm512_mullo_epi16(
                _mm512_add_epi16(_mm512_srli_epi16::<6>(columns), one),
                _mm512_set1_epi16(dy as i16),
            ),
        );
        let x_shift = _mm_cvtsi32_si128(upsample_above as i32);
        let y_shift = _mm_cvtsi32_si128(upsample_left as i32);
        let frac_mask = _mm512_set1_epi16(62);
        let y_scaled = _mm512_sll_epi16(y, y_shift);
        let left_weights = _mm512_slli_epi16::<9>(_mm512_and_si512(y_scaled, frac_mask));
        let x_step = _mm512_set1_epi16((dx * (32 / W) as i32) as i16);
        let y_step = _mm512_set1_epi16(((32 / W) << 6) as i16);
        let margin = _mm512_set1_epi16(2);
        let left_offset = _mm512_set1_epi16((ZONE_TABLE + 2) as i16);
        for row in (0..height).step_by(32 / W) {
            let use_left = _mm512_cmplt_epi16_mask(x, _mm512_set1_epi16(-64));
            let x_scaled = _mm512_sll_epi16(x, x_shift);
            let y_scaled = _mm512_sll_epi16(y, y_shift);
            let above_index = _mm512_add_epi16(_mm512_srai_epi16::<6>(x_scaled), margin);
            let left_index = _mm512_add_epi16(_mm512_srai_epi16::<6>(y_scaled), left_offset);
            let index = _mm512_mask_blend_epi16(use_left, above_index, left_index);
            let above_weights = _mm512_slli_epi16::<9>(_mm512_and_si512(x_scaled, frac_mask));
            let frac = _mm512_mask_blend_epi16(use_left, above_weights, left_weights);
            let a = _mm512_permutex2var_epi16(above, index, left);
            let b = _mm512_permutex2var_epi16(above, _mm512_add_epi16(index, one), left);
            let values = _mm512_add_epi16(a, _mm512_mulhrs_epi16(_mm512_sub_epi16(b, a), frac));
            store_icl::<W>(values, target.add(row * stride), stride, height);
            x = _mm512_sub_epi16(x, x_step);
            y = _mm512_add_epi16(y, y_step);
        }
    }
}

/// Predict in 4×8 or 8×8 register tiles. Each column interpolates one
/// contiguous (or upsampled) run and the rows are stored after a transpose.
#[target_feature(enable = "avx2")]
unsafe fn left_tiles<const W: usize, const H: usize, const UP: bool>(
    line: &[u16],
    last: usize,
    step: usize,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    use crate::deblock::samples::transpose;
    use crate::simd::avx2::I16x8;

    let height = dst.height();
    let width = dst.width();
    let stride = dst.stride();
    let target = dst.data_mut().as_mut_ptr();
    // SAFETY: the source extends through each shifted eight-pixel load.
    // The destination offset and store width are inside the validated view.
    unsafe {
        for x in (0..width).step_by(W) {
            for y in (0..height).step_by(H) {
                let mut columns = [I16x8(_mm_setzero_si128()); 8];
                for (j, column) in columns[..W].iter_mut().enumerate() {
                    let position = (x + j + 1) * step;
                    let base = ((position >> 6) + (y << usize::from(UP))).min(last);
                    let (a, b) = edge_pair::<H, UP>(line.as_ptr().add(base));
                    let frac = _mm_set1_epi16(((position & 0x3e) << 9) as i16);
                    *column = I16x8(_mm_add_epi16(
                        a,
                        _mm_mulhrs_epi16(_mm_sub_epi16(b, a), frac),
                    ));
                }
                let rows = transpose(columns);
                let out = target.add(y * stride + x);
                for (r, values) in rows[..H].iter().enumerate() {
                    let out = out.add(r * stride).cast();
                    if W == 4 {
                        _mm_storel_epi64(out, values.0);
                    } else {
                        _mm_storeu_si128(out, values.0);
                    }
                }
            }
        }
    }
}

/// Read a word from up to 128 prepared samples, in two 64-word tables.
#[inline(always)]
unsafe fn left_sample<const WIDE: bool>(table: [__m512i; 4], index: __m512i) -> __m512i {
    // SAFETY: Ice Lake is enabled. The caller clamps the index.
    unsafe {
        let low = _mm512_permutex2var_epi16(table[0], index, table[1]);
        if WIDE {
            let high = _mm512_permutex2var_epi16(table[2], index, table[3]);
            let use_high = _mm512_cmpgt_epu16_mask(index, _mm512_set1_epi16(63));
            _mm512_mask_blend_epi16(use_high, low, high)
        } else {
            low
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn left_icl_wide<const W: usize, const WIDE: bool>(
    line: &[u16],
    last: usize,
    dy: usize,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    let height = dst.height();
    let stride = dst.stride();
    let out = dst.data_mut().as_mut_ptr();
    let rows_per_group = 32 / W.min(32);
    let (rows, columns) = const { narrow_positions::<W, false>() };
    // SAFETY: the table masks keep reads within the prepared edge. The
    // width- and height-specific stores write complete groups of rows.
    unsafe {
        let last_pixel = _mm512_set1_epi16(line[last] as i16);
        let mut table = [last_pixel; 4];
        for (chunk, samples) in table.iter_mut().enumerate().take(if WIDE { 4 } else { 2 }) {
            let start = 32 * chunk;
            let valid = (last + 1).saturating_sub(start).min(32);
            let mask = ((1u64 << valid) - 1) as u32;
            *samples = _mm512_mask_loadu_epi16(last_pixel, mask, line.as_ptr().add(start).cast());
        }
        let one = _mm512_set1_epi16(1);
        let rows = _mm512_sub_epi16(_mm512_loadu_si512(rows.as_ptr().cast()), one);
        let columns = _mm512_srli_epi16::<6>(_mm512_loadu_si512(columns.as_ptr().cast()));
        let last = _mm512_set1_epi16(last as i16);
        let delta = _mm512_set1_epi16(dy as i16);
        let next_group = _mm512_set1_epi16(rows_per_group as i16);
        for x in (0..W).step_by(32) {
            let cols = _mm512_add_epi16(columns, _mm512_set1_epi16((x + 1) as i16));
            let position = _mm512_mullo_epi16(cols, delta);
            let frac = _mm512_slli_epi16::<9>(_mm512_and_si512(position, _mm512_set1_epi16(0x3e)));
            let mut index = _mm512_add_epi16(_mm512_srli_epi16::<6>(position), rows);
            for y in (0..height).step_by(rows_per_group) {
                let index0 = _mm512_min_epu16(index, last);
                let index1 = _mm512_min_epu16(_mm512_add_epi16(index0, one), last);
                let a = left_sample::<WIDE>(table, index0);
                let b = left_sample::<WIDE>(table, index1);
                let values = _mm512_add_epi16(a, _mm512_mulhrs_epi16(_mm512_sub_epi16(b, a), frac));
                let row = out.add(y * stride + x);
                if W >= 32 {
                    _mm512_storeu_si512(row.cast(), values);
                } else {
                    store_icl::<W>(values, row, stride, height);
                }
                index = _mm512_add_epi16(index, next_group);
            }
        }
    }
}

/// Use one column edge for the whole block.
#[inline(always)]
unsafe fn predict_left<const ICL: bool>(
    edge: &[u16],
    last: usize,
    dy: usize,
    upsample: bool,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    let w = dst.width();
    let h = dst.height();
    // SAFETY: the caller checked the shape, edge and CPU.
    unsafe {
        if ICL && last < 32 {
            return match (w, upsample) {
                (4, false) => single_icl_narrow::<4, false, true>(edge, last, dy, dst),
                (4, true) => single_icl_narrow::<4, true, true>(edge, last, dy, dst),
                (8, false) => single_icl_narrow::<8, false, true>(edge, last, dy, dst),
                (8, true) => single_icl_narrow::<8, true, true>(edge, last, dy, dst),
                _ => single_icl_narrow::<16, false, true>(edge, last, dy, dst),
            };
        }
        if ICL {
            // Larger blocks do not upsample. A second 64-word table
            // covers the legal shapes whose edge extends past 64.
            return match (w, last >= 64) {
                (8, false) => left_icl_wide::<8, false>(edge, last, dy, dst),
                (16, false) => left_icl_wide::<16, false>(edge, last, dy, dst),
                (16, true) => left_icl_wide::<16, true>(edge, last, dy, dst),
                (32, false) => left_icl_wide::<32, false>(edge, last, dy, dst),
                (32, true) => left_icl_wide::<32, true>(edge, last, dy, dst),
                (64, true) => left_icl_wide::<64, true>(edge, last, dy, dst),
                _ => unreachable!("valid high-depth AV1 transform shape"),
            };
        }
        let up = usize::from(upsample);
        let step = dy << up;
        let mut padded = [MaybeUninit::<u16>::uninit(); EDGE_SAMPLES + 16];
        let final_load = ((step * w) >> 6) + ((h.max(8)) << up);
        let line = if final_load <= last {
            edge
        } else {
            let base = padded.as_mut_ptr().cast::<u16>();
            core::ptr::copy_nonoverlapping(edge.as_ptr(), base, last);
            let end = last + (8 << up) + 1;
            padded[last..end].fill(MaybeUninit::new(edge[last]));
            core::slice::from_raw_parts(base, end)
        };
        match (h == 4, upsample, w == 4) {
            (true, false, _) => left_tiles::<4, 4, false>(line, last, step, dst),
            (true, true, _) => left_tiles::<4, 4, true>(line, last, step, dst),
            (false, true, _) => left_tiles::<4, 8, true>(line, last, step, dst),
            (false, false, true) => left_tiles::<4, 8, false>(line, last, step, dst),
            (false, false, false) => left_tiles::<8, 8, false>(line, last, step, dst),
        }
    }
}
