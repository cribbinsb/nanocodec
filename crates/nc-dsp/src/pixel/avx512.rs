//! AVX-512F/BW/VL motion costs. A 64-byte row supplies eight independent
//! 8x8 SAD columns. Four candidates share each source load and fold
//! completed tile rows into the motion-search hierarchy. Strict-less
//! updates retain the original candidate on ties.
//!
//! Layout ideas: SVT-AV1 v4.3.0 `compute_sad_intrin_avx512.c` (Intel,
//! BSD-2-Clause/AOM patent licence) and libaom v3.15.3 `sad_hwy.h`
//! (Alliance for Open Media, BSD-2-Clause/AOM patent licence). Reimplemented
//! with Rust intrinsics and our existing block/visibility contracts.

use super::{GRID_SMALL_BLOCKS, GridBest, GridCosts, PixelFns};
use core::arch::x86_64::{
    __m128i, __m256i, __m512i, _mm_add_epi16, _mm_add_epi32, _mm_cmplt_epu32_mask,
    _mm_cvtsi128_si32, _mm_hadd_epi16, _mm_hadd_epi32, _mm_loadu_si128, _mm_mask_mov_epi32,
    _mm_mask_storeu_epi32, _mm_min_epu32, _mm_set1_epi32, _mm_setzero_si128, _mm_shuffle_epi32,
    _mm_storeu_si128, _mm_unpacklo_epi64, _mm256_and_si256, _mm256_castsi256_si128,
    _mm256_cmplt_epu16_mask, _mm256_cvtepu16_epi32, _mm256_extracti128_si256, _mm256_loadu_si256,
    _mm256_min_epu16, _mm256_set_m128i, _mm256_slli_epi16, _mm256_storeu_si256, _mm512_add_epi64,
    _mm512_broadcast_i32x4, _mm512_cvtepi64_epi16, _mm512_inserti32x4, _mm512_loadu_si512,
    _mm512_mask_mov_epi32, _mm512_mask_storeu_epi32, _mm512_reduce_add_epi64, _mm512_sad_epu8,
    _mm512_set1_epi32, _mm512_setzero_si512, _mm512_storeu_si512, _mm512_zextsi128_si512,
};

/// Override only implemented kernels, retaining AVX2 for narrower shapes.
pub(crate) fn install(table: &mut PixelFns) {
    table.satd_8x8 = super::avx512_satd::tiles;
    table.satd_8x8_quads = Some(super::avx512_satd::quads);
    table.ac_energy_8x8 = super::avx512_satd::ac_energies;
    table.hadamard_8x8 = super::avx512_satd::hadamard_tiles;
    table.half_hadamard_row_peaks = super::hadamard_peaks::x86::row_peaks_avx512;
    table.sad[4] = sad64;
    // Hardware timing: 8-wide x4 loses on SPR (0.63x); retain AVX2.
    table.sad_x4[0] = sad_narrow_x4::<4>;
    table.sad_x4[2..].copy_from_slice(&[sad_narrow_x4::<16>, sad32_x4, sad64_x4]);
    table.sad_grid_best_64x64 = [grid::<1>, grid::<2>];
    table.sad_grid_best_x4 = Some([grid_x4::<1>, grid_x4::<2>]);
    // Keep AVX2 quads: measured AVX-512 speedup was only 0.55x.
    table.sad_scan_16x16_even_rows = super::avx2::sad_scan_16x16_even_rows_icl;
    table.sad_scan_bounded = Some(super::avx2::sad_scan_bounded_icl);
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn sad64(src: &[u8], ss: usize, rf: &[u8], rs: usize, h: usize) -> u32 {
    let mut sum = _mm512_setzero_si512();
    for y in 0..h {
        // SAFETY: the dispatcher validates all 64 bytes of each row.
        let (a, b) = unsafe {
            (
                _mm512_loadu_si512(src.as_ptr().add(y * ss).cast()),
                _mm512_loadu_si512(rf.as_ptr().add(y * rs).cast()),
            )
        };
        sum = _mm512_add_epi64(sum, _mm512_sad_epu8(a, b));
    }
    _mm512_reduce_add_epi64(sum) as u32
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn sad64_x4(src: &[u8], ss: usize, refs: [&[u8]; 4], rs: usize, h: usize) -> [u32; 4] {
    let mut sums = [_mm512_setzero_si512(); 4];
    for y in 0..h {
        // SAFETY: source and all references cover 64 bytes per row.
        let a = unsafe { _mm512_loadu_si512(src.as_ptr().add(y * ss).cast()) };
        for (sum, rf) in sums.iter_mut().zip(refs) {
            // SAFETY: as above, for this reference.
            let b = unsafe { _mm512_loadu_si512(rf.as_ptr().add(y * rs).cast()) };
            *sum = _mm512_add_epi64(*sum, _mm512_sad_epu8(a, b));
        }
    }
    let mut out = [0; 4];
    for (dst, sum) in out.iter_mut().zip(sums) {
        *dst = _mm512_reduce_add_epi64(sum) as u32;
    }
    out
}

/// One block row of eight SADs per candidate. Each lane is at most
/// 8*8*255, so narrowing the completed 64-bit sums to u16 is exact.
#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn block_row<const STEP: usize, const C: usize>(
    src: &[u8],
    ss: usize,
    refs: [&[u8]; C],
    rs: usize,
    by: usize,
) -> [__m128i; C] {
    let mut sums = [_mm512_setzero_si512(); C];
    for y in (by * 8..by * 8 + 8).step_by(STEP) {
        // SAFETY: all blocks cover the complete 64x64 grid.
        let a = unsafe { _mm512_loadu_si512(src.as_ptr().add(y * ss).cast()) };
        for (sum, rf) in sums.iter_mut().zip(refs) {
            // SAFETY: each reference covers row y's 64 bytes.
            let b = unsafe { _mm512_loadu_si512(rf.as_ptr().add(y * rs).cast()) };
            *sum = _mm512_add_epi64(*sum, _mm512_sad_epu8(a, b));
        }
    }
    sums.map(|sum| _mm512_cvtepi64_epi16(sum))
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn grid<const STEP: usize>(
    src: &[u8],
    ss: usize,
    rf: &[u8],
    rs: usize,
    visible: &[u16; 64],
    best: &mut GridBest,
    tag: u32,
) {
    let mut grid = [0; 64];
    for (by, eight) in grid.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        // SAFETY: both windows cover the grid and the output holds eight SADs.
        unsafe {
            let [row] = block_row::<STEP, 1>(src, ss, [rf], rs, by);
            _mm_storeu_si128(eight.as_mut_ptr().cast(), row);
        }
    }
    keep_min(
        best,
        &super::grid_costs::<super::avx2::Pairs>(&grid, visible, STEP as u16),
        tag,
    );
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn grid_x4<const STEP: usize>(
    src: &[u8],
    ss: usize,
    refs: [&[u8]; 4],
    rs: usize,
    visible: &[u16; 64],
    best: &mut GridBest,
    tags: [u32; 4],
) {
    let tag_vectors = [
        _mm512_set1_epi32(tags[0] as i32),
        _mm512_set1_epi32(tags[1] as i32),
        _mm512_set1_epi32(tags[2] as i32),
        _mm512_set1_epi32(tags[3] as i32),
    ];

    // Fold rows and parent groups as they finish, as in the NEON traversal.
    let mut top = [_mm_setzero_si128(); 4];
    let mut previous_pair = top;
    let mut parents = [[_mm_setzero_si128(); 4]; 2];
    let mut large = parents;
    for by in 0..8 {
        // SAFETY: block rows 0..8 are inside all the validated windows.
        let row = unsafe { block_row::<STEP, 4>(src, ss, refs, rs, by) };
        if by % 2 == 0 {
            top = row;
            continue;
        }

        let start = 8 * (by - 1);
        // SAFETY: two rows of eight masks starting at `start` are in bounds.
        let mask = unsafe { _mm256_loadu_si256(visible.as_ptr().add(start).cast()) };
        let values = core::array::from_fn(|i| {
            let raw = _mm256_set_m128i(row[i], top[i]);
            let raw = if STEP == 2 {
                _mm256_slli_epi16::<1>(raw)
            } else {
                raw
            };
            _mm256_and_si256(raw, mask)
        });
        // SAFETY: both rows of leaf SADs and tags are within the grid.
        unsafe { keep_min_small_x4(best, start, values, tag_vectors) };
        let pair = values.map(|rows| {
            _mm_add_epi16(
                _mm256_castsi256_si128(rows),
                _mm256_extracti128_si256::<1>(rows),
            )
        });
        if by % 4 == 1 {
            previous_pair = pair;
            continue;
        }

        let band = by / 4;
        for (i, parent) in parents[band].iter_mut().enumerate() {
            // The pairwise sum of four 8x8 SADs fits a word. Widen before
            // adding the four 16x16 SADs that make up each 32x32 block.
            *parent = _mm_hadd_epi16(previous_pair[i], pair[i]);
            let wide = _mm256_cvtepu16_epi32(*parent);
            let two_rows = _mm_add_epi32(
                _mm256_castsi256_si128(wide),
                _mm256_extracti128_si256::<1>(wide),
            );
            large[band][i] = _mm_hadd_epi32(two_rows, two_rows);
        }
    }

    let values = core::array::from_fn(|i| _mm256_set_m128i(parents[1][i], parents[0][i]));
    // SAFETY: the remaining 16 small entries are the 16x16 blocks.
    unsafe { keep_min_small_x4(best, 64, values, tag_vectors) };
    keep_min_large_x4(best, large, tags);
}

/// Fold the four 32x32 parents together, then the single 64x64 parent.
#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
fn keep_min_large_x4(best: &mut GridBest, bands: [[__m128i; 4]; 2], tags: [u32; 4]) {
    // SAFETY: the 32x32 costs and tags each cover four lanes.
    unsafe {
        let cost_ptr = best.large.as_mut_ptr();
        let tag_ptr = best.tag.as_mut_ptr().add(GRID_SMALL_BLOCKS);
        let old = _mm_loadu_si128(cost_ptr.cast());
        let mut values = old;
        let mut winners = _mm_setzero_si128();
        let mut total = best.large[4];
        let mut total_tag = best.tag[GRID_SMALL_BLOCKS + 4];
        for (i, tag) in tags.into_iter().enumerate() {
            let next = _mm_unpacklo_epi64(bands[0][i], bands[1][i]);
            let lower = _mm_cmplt_epu32_mask(next, values);
            values = _mm_min_epu32(values, next);
            winners = _mm_mask_mov_epi32(winners, lower, _mm_set1_epi32(tag as i32));
            let pair = _mm_add_epi32(next, _mm_shuffle_epi32::<0x4e>(next));
            let sum =
                _mm_cvtsi128_si32(_mm_add_epi32(pair, _mm_shuffle_epi32::<0xb1>(pair))) as u32;
            if sum < total {
                total = sum;
                total_tag = tag;
            }
        }
        let lower = _mm_cmplt_epu32_mask(values, old);
        _mm_storeu_si128(cost_ptr.cast(), values);
        if lower != 0 {
            _mm_mask_storeu_epi32(tag_ptr.cast(), lower, winners);
        }
        best.large[4] = total;
        best.tag[GRID_SMALL_BLOCKS + 4] = total_tag;
    }
}

/// Store consecutive minima in full so the next evaluation can forward the store. Ties keep the earlier minimum.
#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn keep_min_small_x4(
    best: &mut GridBest,
    start: usize,
    costs: [__m256i; 4],
    tags: [__m512i; 4],
) {
    // SAFETY: the caller provides a full group of sixteen SADs and tags.
    unsafe {
        let dst = best.small.as_mut_ptr().add(start);
        let old = _mm256_loadu_si256(dst.cast());
        let mut values = old;
        let mut winners = _mm512_setzero_si512();
        for (next, tag) in costs.into_iter().zip(tags) {
            let lower = _mm256_cmplt_epu16_mask(next, values);
            values = _mm256_min_epu16(values, next);
            winners = _mm512_mask_mov_epi32(winners, lower, tag);
        }
        let lower = _mm256_cmplt_epu16_mask(values, old);
        _mm256_storeu_si256(dst.cast(), values);
        if lower != 0 {
            _mm512_mask_storeu_epi32(best.tag.as_mut_ptr().add(start).cast(), lower, winners);
        }
    }
}

/// Keep-minimum over a grid update: full stores of the u16 SADs and strict-less
/// masked stores of their u32 tags, sixteen blocks per step, then the five large
/// blocks.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
fn keep_min(best: &mut GridBest, cost: &GridCosts, tag: u32) {
    const LANES: usize = 16;
    let fresh = _mm512_set1_epi32(tag as i32);
    for i in (0..GRID_SMALL_BLOCKS).step_by(LANES) {
        // SAFETY: elements i..i + 16 are inside the 80-element SAD arrays
        // and the 85-element tag array.
        unsafe {
            let old = _mm256_loadu_si256(best.small.as_ptr().add(i).cast());
            let new = _mm256_loadu_si256(cost.small.as_ptr().add(i).cast());
            let better = _mm256_cmplt_epu16_mask(new, old);
            _mm256_storeu_si256(
                best.small.as_mut_ptr().add(i).cast(),
                _mm256_min_epu16(old, new),
            );
            if better != 0 {
                _mm512_mask_storeu_epi32(best.tag.as_mut_ptr().add(i).cast(), better, fresh);
            }
        }
    }
    super::scalar::keep_min_large(best, cost, tag);
}

/// Four narrow candidates occupy independent 128-bit sublanes. Masked
/// row loads read exactly W bytes, including 4/8-wide blocks at allocation
/// boundaries; zero padding contributes no SAD.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn sad_narrow_x4<const W: usize>(
    src: &[u8],
    ss: usize,
    refs: [&[u8]; 4],
    rs: usize,
    h: usize,
) -> [u32; 4] {
    let mask = (u32::MAX >> (32 - W)) as u16;
    let mut sum = _mm512_setzero_si512();
    for y in 0..h {
        // SAFETY: the mask reads W bytes from each validated source row.
        let a = unsafe {
            _mm512_broadcast_i32x4(core::arch::x86_64::_mm_maskz_loadu_epi8(
                mask,
                src.as_ptr().add(y * ss).cast(),
            ))
        };
        // SAFETY: every reference has W valid bytes on row y; masks omit padding.
        let b = unsafe {
            let b = _mm512_zextsi128_si512(core::arch::x86_64::_mm_maskz_loadu_epi8(
                mask,
                refs[0].as_ptr().add(y * rs).cast(),
            ));
            let b = _mm512_inserti32x4::<1>(
                b,
                core::arch::x86_64::_mm_maskz_loadu_epi8(mask, refs[1].as_ptr().add(y * rs).cast()),
            );
            let b = _mm512_inserti32x4::<2>(
                b,
                core::arch::x86_64::_mm_maskz_loadu_epi8(mask, refs[2].as_ptr().add(y * rs).cast()),
            );
            _mm512_inserti32x4::<3>(
                b,
                core::arch::x86_64::_mm_maskz_loadu_epi8(mask, refs[3].as_ptr().add(y * rs).cast()),
            )
        };
        sum = _mm512_add_epi64(sum, _mm512_sad_epu8(a, b));
    }
    let mut lanes = [0u64; 8];
    // SAFETY: eight writable u64 lanes.
    unsafe {
        _mm512_storeu_si512(lanes.as_mut_ptr().cast(), sum);
    }
    [
        (lanes[0] + lanes[1]) as u32,
        (lanes[2] + lanes[3]) as u32,
        (lanes[4] + lanes[5]) as u32,
        (lanes[6] + lanes[7]) as u32,
    ]
}

/// Two width-32 candidates per register, with a shared source broadcast.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn sad32_x4(src: &[u8], ss: usize, refs: [&[u8]; 4], rs: usize, h: usize) -> [u32; 4] {
    use core::arch::x86_64::{
        _mm256_loadu_si256, _mm512_broadcast_i64x4, _mm512_inserti64x4, _mm512_zextsi256_si512,
    };
    let mut sums = [_mm512_setzero_si512(); 2];
    for y in 0..h {
        // SAFETY: 32 readable source bytes per row.
        let a =
            unsafe { _mm512_broadcast_i64x4(_mm256_loadu_si256(src.as_ptr().add(y * ss).cast())) };
        for (pair, sum) in sums.iter_mut().enumerate() {
            // SAFETY: both references cover 32 readable bytes per row.
            let b = unsafe {
                _mm512_inserti64x4::<1>(
                    _mm512_zextsi256_si512(_mm256_loadu_si256(
                        refs[2 * pair].as_ptr().add(y * rs).cast(),
                    )),
                    _mm256_loadu_si256(refs[2 * pair + 1].as_ptr().add(y * rs).cast()),
                )
            };
            *sum = _mm512_add_epi64(*sum, _mm512_sad_epu8(a, b));
        }
    }
    let mut out = [0; 4];
    for (pair, sum) in sums.into_iter().enumerate() {
        let mut lanes = [0u64; 8];
        // SAFETY: eight writable u64 lanes.
        unsafe {
            _mm512_storeu_si512(lanes.as_mut_ptr().cast(), sum);
        }
        out[2 * pair] = lanes[..4].iter().sum::<u64>() as u32;
        out[2 * pair + 1] = lanes[4..].iter().sum::<u64>() as u32;
    }
    out
}
