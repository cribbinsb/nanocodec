//! Wavefront AV1 byte filter intra, using the 4×2 patch schedule and VNNI
//! groups of dav1d 1.5.4 (BSD-2-Clause, `src/x86/ipred_avx512.asm`).

use crate::intra::shared::filter::FILTER_TAPS;
use core::arch::x86_64::{
    __m128i, _mm_blend_epi32, _mm_cvtsi32_si128, _mm_cvtsi128_si32, _mm_extract_epi32,
    _mm_loadu_si128, _mm_mask_mov_epi8, _mm_mask_mov_epi32, _mm_or_si128, _mm_packus_epi16,
    _mm_set_epi8, _mm_set1_epi32, _mm_setzero_si128, _mm_shuffle_epi8, _mm_storel_epi64,
    _mm_storeu_si128, _mm256_broadcast_i32x4, _mm256_castsi256_si128, _mm256_cvtsepi32_epi16,
    _mm256_dpbusd_epi32, _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_packs_epi32,
    _mm256_packus_epi16, _mm256_permutevar8x32_epi32, _mm256_set1_epi32, _mm256_setr_epi32,
    _mm256_srai_epi16, _mm256_srai_epi32, _mm512_broadcast_i32x4, _mm512_castsi128_si512,
    _mm512_castsi512_si128, _mm512_dpbusd_epi32, _mm512_extracti32x4_epi32, _mm512_packs_epi32,
    _mm512_packus_epi16, _mm512_permutexvar_epi32, _mm512_set1_epi32, _mm512_setr_epi32,
    _mm512_srai_epi16,
};
use nc_common::PlaneViewMut;

const PATCH_WIDTH: usize = 4;
const PATCH_HEIGHT: usize = 2;
const ROUND: i32 = 8;
const SCALE: i32 = 4;

const fn weights() -> [[[i32; 8]; 2]; 5] {
    let mut modes = [[[0; 8]; 2]; 5];
    let mut m = 0;
    while m < modes.len() {
        let mut i = 0;
        while i < 8 {
            let w = FILTER_TAPS[m][i];
            modes[m][0][i] = i32::from_le_bytes([w[1] as u8, w[2] as u8, w[3] as u8, w[4] as u8]);
            modes[m][1][i] = i32::from_le_bytes([w[0] as u8, w[5] as u8, w[6] as u8, 0]);
            i += 1;
        }
        m += 1;
    }
    modes
}

static WEIGHTS: [[[i32; 8]; 2]; 5] = weights();

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
#[inline]
unsafe fn skinny(
    (above, left, corner): (&[u8], &[u8], u8),
    (dst, stride, height): (*mut u8, usize, usize),
    weights: &[[i32; 8]; 2],
) {
    // SAFETY: the caller provides the entire width-four output and both
    // edges. Two rows are written per iteration.
    unsafe {
        let top = _mm256_loadu_si256(weights[0].as_ptr().cast());
        let side = _mm256_loadu_si256(weights[1].as_ptr().cast());
        let round = _mm256_set1_epi32(ROUND);
        let mut upper = above.as_ptr().cast::<i32>().read_unaligned();
        let mut tl = corner;
        for y in (0..height).step_by(PATCH_HEIGHT) {
            let left_pair = left.as_ptr().add(y).cast::<u16>().read_unaligned();
            let neighbours = i32::from(tl) | (i32::from(left_pair) << 8);
            let sum = _mm256_dpbusd_epi32(round, _mm256_set1_epi32(upper), top);
            let sum = _mm256_dpbusd_epi32(sum, _mm256_set1_epi32(neighbours), side);
            let words = _mm256_cvtsepi32_epi16(_mm256_srai_epi32::<SCALE>(sum));
            let v = _mm_packus_epi16(words, words);
            let first = _mm_cvtsi128_si32(v);
            let second = _mm_extract_epi32::<1>(v);
            let out = dst.add(y * stride);
            out.cast::<i32>().write_unaligned(first);
            out.add(stride).cast::<i32>().write_unaligned(second);
            upper = second;
            tl = (left_pair >> 8) as u8;
        }
    }
}

/// Four bytes of a patch row occupy one dword. A strip keeps two
/// consecutive diagonals in registers, with each dword at its patch
/// column. This makes top and left the preceding diagonal, and the
/// corner the one before that.
///
/// Always inlined into [`try_predict`], whose target features its
/// intrinsics then use: as a `#[target_feature]` function of its own it was
/// called out of line from there (twice for 32-wide blocks).
#[allow(clippy::inline_always)]
#[inline(always)]
unsafe fn strip<const COLS: usize>(
    (above, left, corner, left_step): (*const u8, *const u8, u8, usize),
    (dst, stride, height): (*mut u8, usize, usize),
    weights: &[[i32; 8]; 2],
) {
    // SAFETY: both edges and the output cover the strip. Each stored
    // tile lies on a valid diagonal and is four bytes by two rows.
    unsafe {
        let pick_corner =
            _mm_set_epi8(-1, -1, -1, 11, -1, -1, -1, 7, -1, -1, -1, 3, -1, -1, -1, -1);
        let pick_left0 = _mm_set_epi8(-1, -1, 11, -1, -1, -1, 7, -1, -1, -1, 3, -1, -1, -1, -1, -1);
        let pick_left1 = _mm_set_epi8(-1, 11, -1, -1, -1, 7, -1, -1, -1, 3, -1, -1, -1, -1, -1, -1);
        let top0 = _mm_loadu_si128(weights[0].as_ptr().cast());
        let top1 = _mm_loadu_si128(weights[0].as_ptr().add(4).cast());
        let side0 = _mm_loadu_si128(weights[1].as_ptr().cast());
        let side1 = _mm_loadu_si128(weights[1].as_ptr().add(4).cast());
        let mut last_corner = _mm_setzero_si128();
        let mut prev_a = last_corner;
        let mut prev_b = last_corner;
        let mut lag2_a = last_corner;
        let mut lag3_a = last_corner;
        let mut lag3_b = last_corner;
        let mut left_corner = corner;
        for diagonal in 0..height / PATCH_HEIGHT + COLS - 1 {
            let mut top = prev_b;
            let mut side = _mm_or_si128(
                _mm_shuffle_epi8(last_corner, pick_corner),
                _mm_or_si128(
                    _mm_shuffle_epi8(prev_a, pick_left0),
                    _mm_shuffle_epi8(prev_b, pick_left1),
                ),
            );
            if diagonal < COLS {
                let top_edge = above.add(diagonal * PATCH_WIDTH);
                let mask = 1u8 << diagonal;
                top = _mm_mask_mov_epi32(
                    top,
                    mask,
                    _mm_set1_epi32(top_edge.cast::<i32>().read_unaligned()),
                );
                if diagonal != 0 {
                    let upper_left = _mm_set1_epi32(i32::from(*top_edge.sub(1)));
                    side = _mm_mask_mov_epi8(side, 1 << (diagonal * PATCH_WIDTH), upper_left);
                }
            }
            if diagonal < height / PATCH_HEIGHT {
                let edge = left.add(diagonal * PATCH_HEIGHT * left_step);
                let b = *edge.add(left_step);
                let boundary = _mm_cvtsi32_si128(i32::from_le_bytes([left_corner, *edge, b, 0]));
                side = _mm_mask_mov_epi32(side, 1, boundary);
                left_corner = b;
            }
            let (next_a, next_b) = rows::<COLS>(top, side, (top0, top1, side0, side1));
            // A row has its last patch on diagonal row + COLS - 1.
            // Collect the preceding patches before issuing the two full stores.
            if diagonal + 1 >= COLS {
                let out = dst.add((diagonal + 1 - COLS) * PATCH_HEIGHT * stride);
                if COLS == 2 {
                    _mm_storel_epi64(out.cast(), _mm_blend_epi32::<0b10>(prev_a, next_a));
                    _mm_storel_epi64(
                        out.add(stride).cast(),
                        _mm_blend_epi32::<0b10>(prev_b, next_b),
                    );
                } else {
                    let join = |a, b, c, d| {
                        let lo = _mm_blend_epi32::<0b0010>(a, b);
                        let hi = _mm_blend_epi32::<0b1000>(c, d);
                        _mm_blend_epi32::<0b1100>(lo, hi)
                    };
                    _mm_storeu_si128(out.cast(), join(lag3_a, lag2_a, prev_a, next_a));
                    _mm_storeu_si128(
                        out.add(stride).cast(),
                        join(lag3_b, last_corner, prev_b, next_b),
                    );
                }
            }
            lag3_a = lag2_a;
            lag3_b = last_corner;
            lag2_a = prev_a;
            last_corner = prev_b;
            (prev_a, prev_b) = (next_a, next_b);
        }
    }
}

#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
fn rows<const COLS: usize>(
    top: __m128i,
    side: __m128i,
    (top0, top1, side0, side1): (__m128i, __m128i, __m128i, __m128i),
) -> (__m128i, __m128i) {
    if COLS == 2 {
        let repeat = _mm256_setr_epi32(0, 0, 0, 0, 1, 1, 1, 1);
        let t = _mm256_permutevar8x32_epi32(_mm256_broadcast_i32x4(top), repeat);
        let s = _mm256_permutevar8x32_epi32(_mm256_broadcast_i32x4(side), repeat);
        let row = |wt, ws| {
            let dot = _mm256_dpbusd_epi32(_mm256_set1_epi32(ROUND), t, _mm256_broadcast_i32x4(wt));
            _mm256_dpbusd_epi32(dot, s, _mm256_broadcast_i32x4(ws))
        };
        let words =
            _mm256_srai_epi16::<SCALE>(_mm256_packs_epi32(row(top0, side0), row(top1, side1)));
        let bytes = _mm256_packus_epi16(words, words);
        let order = _mm256_setr_epi32(0, 4, 0, 0, 1, 5, 1, 1);
        let bytes = _mm256_permutevar8x32_epi32(bytes, order);
        (
            _mm256_castsi256_si128(bytes),
            _mm256_extracti128_si256::<1>(bytes),
        )
    } else {
        let repeat = _mm512_setr_epi32(0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3);
        let t = _mm512_permutexvar_epi32(repeat, _mm512_castsi128_si512(top));
        let s = _mm512_permutexvar_epi32(repeat, _mm512_castsi128_si512(side));
        let row = |wt, ws| {
            let dot = _mm512_dpbusd_epi32(_mm512_set1_epi32(ROUND), t, _mm512_broadcast_i32x4(wt));
            _mm512_dpbusd_epi32(dot, s, _mm512_broadcast_i32x4(ws))
        };
        let words = _mm512_srai_epi16::<{ SCALE as u32 }>(_mm512_packs_epi32(
            row(top0, side0),
            row(top1, side1),
        ));
        let bytes = _mm512_packus_epi16(words, words);
        let order = _mm512_setr_epi32(0, 4, 8, 12, 1, 5, 9, 13, 0, 0, 0, 0, 0, 0, 0, 0);
        let bytes = _mm512_permutexvar_epi32(order, bytes);
        (
            _mm512_castsi512_si128(bytes),
            _mm512_extracti32x4_epi32::<1>(bytes),
        )
    }
}

/// The caller must hold an Ice Lake DSP table. Nonstandard geometry uses
/// the shared grid so the existing public contract remains intact.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
pub(crate) unsafe fn try_predict(
    (above, left, corner): (&[u8], &[u8], u8),
    (width, height): (usize, usize),
    mode: usize,
    dst: &mut PlaneViewMut<'_>,
) -> bool {
    if !matches!(width, 4 | 8 | 16 | 32)
        || height == 0
        || height > 32
        || !height.is_multiple_of(PATCH_HEIGHT)
        || dst.width() != width
        || dst.height() != height
        || above.len() < width
        || left.len() < height
    {
        return false;
    }
    let stride = dst.stride();
    let dst = dst.data_mut().as_mut_ptr();
    let weights = &WEIGHTS[mode];
    // SAFETY: the caller enables ICL, and the bounds above check each edge.
    // PlaneViewMut ensures every output row fits its backing slice.
    unsafe {
        let edges = (above.as_ptr(), left.as_ptr(), corner, 1);
        match width {
            4 => skinny((above, left, corner), (dst, stride, height), weights),
            8 => strip::<2>(edges, (dst, stride, height), weights),
            _ => {
                strip::<4>(edges, (dst, stride, height), weights);
                if width == 32 {
                    let middle = (
                        above.as_ptr().add(16),
                        dst.add(15).cast_const(),
                        above[15],
                        stride,
                    );
                    strip::<4>(middle, (dst.add(16), stride, height), weights);
                }
            }
        }
    }
    true
}
