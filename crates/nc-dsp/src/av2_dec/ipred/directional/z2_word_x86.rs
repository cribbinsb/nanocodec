//! AV2 high-depth mixed directional tiles. The two directional predictions,
//! left transpose and final selection follow AVM v1.0.0's
//! `avm_dsp/x86/intrapred_avx2.c` (BSD-3-Clause-Clear; see `THIRD_PARTY.md`).
//! A shared 8×8 transpose keeps the tile in vector registers.

#![allow(unsafe_code, clippy::inline_always)]

use core::arch::x86_64::{
    __m128i, _mm_add_epi16, _mm_add_epi32, _mm_alignr_epi8, _mm_blendv_epi8, _mm_cmpgt_epi16,
    _mm_loadl_epi64, _mm_loadu_si128, _mm_madd_epi16, _mm_min_epu16, _mm_packus_epi32,
    _mm_set1_epi16, _mm_set1_epi32, _mm_setr_epi8, _mm_setr_epi16, _mm_setzero_si128,
    _mm_shuffle_epi8, _mm_shufflelo_epi16, _mm_srai_epi32, _mm_storel_epi64, _mm_storeu_si128,
    _mm_unpacklo_epi64, _mm256_add_epi32, _mm256_castsi256_si128, _mm256_extracti128_si256,
    _mm256_loadu_si256, _mm256_madd_epi16, _mm256_permute4x64_epi64, _mm256_set_m128i,
    _mm256_set1_epi32, _mm256_setr_epi8, _mm256_shuffle_epi8, _mm256_srai_epi32,
};

use nc_common::{BitDepth, PlaneViewMut};

use super::Block;
use crate::deblock::samples::transpose;
use crate::intra_prediction::av2::{FOUR_TAP, FOUR_TAP_BITS};
use crate::simd::avx2::I16x8;

const TILE: usize = 8;
const LEAD: isize = 9;
const EDGE: usize = 64 + LEAD as usize + TILE + 3;

/// The prepared corner and one forward side at offsets -1 and 0..side.
/// Repeat the two endpoint samples so a vector can start up to eight samples
/// before the corner and extend two taps beyond the side.
#[inline(always)]
fn padded<const REVERSED: bool>(side: &[u16], corner: u16) -> [u16; EDGE] {
    let far = if REVERSED {
        side[0]
    } else {
        side[side.len() - 1]
    };
    let mut edge = [far; EDGE];
    edge[..LEAD as usize].fill(corner);
    let active = &mut edge[LEAD as usize..][..side.len()];
    if REVERSED {
        for (dst, &sample) in active.iter_mut().zip(side.iter().rev()) {
            *dst = sample;
        }
    } else {
        active.copy_from_slice(side);
    }
    edge
}

/// Pair tap coefficients once per phase for a signed word dot product.
const fn tap_pairs() -> [[i32; 2]; FOUR_TAP.len()] {
    let mut pairs = [[0; 2]; FOUR_TAP.len()];
    let mut phase = 0;
    while phase < pairs.len() {
        let [a, b, c, d] = FOUR_TAP[phase];
        pairs[phase] = [(a & 0xffff) | (b << 16), (c & 0xffff) | (d << 16)];
        phase += 1;
    }
    pairs
}

static TAP_PAIRS: [[i32; 2]; FOUR_TAP.len()] = tap_pairs();

/// Four word outputs from two rows of adjacent sample pairs.
#[inline(always)]
unsafe fn dot4(ab: __m128i, cd: __m128i, taps: [i32; 2], peak: __m128i) -> I16x8 {
    // SAFETY: AVX2 is enabled and each dword contains both signed taps.
    unsafe {
        let a = _mm_madd_epi16(ab, _mm_set1_epi32(taps[0]));
        let b = _mm_madd_epi16(cd, _mm_set1_epi32(taps[1]));
        let r = _mm_add_epi32(
            _mm_add_epi32(a, b),
            _mm_set1_epi32(1 << (FOUR_TAP_BITS - 1)),
        );
        let w = _mm_srai_epi32::<{ FOUR_TAP_BITS as i32 }>(r);
        I16x8(_mm_min_epu16(_mm_packus_epi32(w, w), peak))
    }
}

/// Four or eight results with the same phase. Lanes whose base is before the
/// corner will be replaced by the other direction and need no exact value.
#[inline(always)]
unsafe fn run<const N: usize>(line: &[u16; EDGE], position: i32, peak: __m128i) -> I16x8 {
    let base = (position >> 6).max(-(TILE as i32));
    let phase = ((position & 0x3f) >> 1) as usize;
    // SAFETY: the tile stays in the prepared side. The clamped offset
    // and both padding regions cover every tap pair.
    unsafe {
        let source = line.as_ptr().offset(LEAD + base as isize - 1);
        run_from_source::<N, false>(source, phase, peak)
    }
}

/// Consecutive samples at one AV2 interpolation phase.
///
/// # Safety
/// Enable AVX2 and supply eight initialized words for four outputs,
/// or twelve for eight outputs (sixteen when `FULL` is enabled),
/// starting one sample before the base.
#[inline(always)]
pub(super) unsafe fn run_from_source<const N: usize, const FULL: bool>(
    source: *const u16,
    phase: usize,
    peak: __m128i,
) -> I16x8 {
    let [ab, cd] = TAP_PAIRS[phase];
    // SAFETY: the caller validates the fixed forward loads.
    unsafe {
        if N == 4 {
            let lo = _mm_loadu_si128(source.cast());
            let pairs_ab = _mm_setr_epi8(0, 1, 2, 3, 2, 3, 4, 5, 4, 5, 6, 7, 6, 7, 8, 9);
            let pairs_cd = _mm_setr_epi8(4, 5, 6, 7, 6, 7, 8, 9, 8, 9, 10, 11, 10, 11, 12, 13);
            let a = _mm_madd_epi16(_mm_shuffle_epi8(lo, pairs_ab), _mm_set1_epi32(ab));
            let b = _mm_madd_epi16(_mm_shuffle_epi8(lo, pairs_cd), _mm_set1_epi32(cd));
            let r = _mm_add_epi32(
                _mm_add_epi32(a, b),
                _mm_set1_epi32(1 << (FOUR_TAP_BITS - 1)),
            );
            let w = _mm_srai_epi32::<{ FOUR_TAP_BITS as i32 }>(r);
            return I16x8(_mm_min_epu16(_mm_packus_epi32(w, w), peak));
        }
        let samples = if FULL {
            // Lanes hold words 0–7 and 4–11 for the two sets of taps.
            _mm256_permute4x64_epi64::<0x94>(_mm256_loadu_si256(source.cast()))
        } else {
            let lo = _mm_loadu_si128(source.cast());
            let hi = _mm_loadu_si128(source.add(4).cast());
            _mm256_set_m128i(hi, lo)
        };
        let pairs_ab = _mm256_setr_epi8(
            0, 1, 2, 3, 2, 3, 4, 5, 4, 5, 6, 7, 6, 7, 8, 9, 0, 1, 2, 3, 2, 3, 4, 5, 4, 5, 6, 7, 6,
            7, 8, 9,
        );
        let pairs_cd = _mm256_setr_epi8(
            4, 5, 6, 7, 6, 7, 8, 9, 8, 9, 10, 11, 10, 11, 12, 13, 4, 5, 6, 7, 6, 7, 8, 9, 8, 9, 10,
            11, 10, 11, 12, 13,
        );
        let a = _mm256_madd_epi16(
            _mm256_shuffle_epi8(samples, pairs_ab),
            _mm256_set1_epi32(ab),
        );
        let b = _mm256_madd_epi16(
            _mm256_shuffle_epi8(samples, pairs_cd),
            _mm256_set1_epi32(cd),
        );
        let rounded = _mm256_add_epi32(
            _mm256_add_epi32(a, b),
            _mm256_set1_epi32(1 << (FOUR_TAP_BITS - 1)),
        );
        let words = _mm256_srai_epi32::<{ FOUR_TAP_BITS as i32 }>(rounded);
        let clipped = _mm_packus_epi32(
            _mm256_castsi256_si128(words),
            _mm256_extracti128_si256::<1>(words),
        );
        I16x8(_mm_min_epu16(clipped, peak))
    }
}

/// The 4×4 block starts at negative positions in both directions.
const fn small_pairs() -> [[[u8; 16]; 2]; 4] {
    let mut masks = [[[0; 16]; 2]; 4];
    let mut base = 0;
    while base < masks.len() {
        let mut pair = 0;
        while pair < 2 {
            let mut word = 0;
            while word < 8 {
                // Table index 2 is the first sample of the side.
                let index = base as i32 + (word / 2 + word % 2 + 2 * pair) as i32 - 3;
                let index = if index < 0 { 0 } else { index };
                masks[base][pair][2 * word] = (2 * index) as u8;
                masks[base][pair][2 * word + 1] = (2 * index + 1) as u8;
                word += 1;
            }
            pair += 1;
        }
        base += 1;
    }
    masks
}

static SMALL_PAIRS: [[[u8; 16]; 2]; 4] = small_pairs();

#[inline(always)]
unsafe fn small_edge<const REVERSE: bool>(side: &[u16], corner: u16) -> __m128i {
    // SAFETY: the source is the four-word side and AVX2 is enabled.
    unsafe {
        let words = _mm_loadl_epi64(side.as_ptr().cast());
        let words = if REVERSE {
            _mm_shufflelo_epi16::<0x1b>(words)
        } else {
            words
        };
        let tail = _mm_shufflelo_epi16::<0xff>(words);
        let padded = _mm_unpacklo_epi64(words, tail);
        _mm_alignr_epi8::<12>(padded, _mm_set1_epi16(corner as i16))
    }
}

#[inline(always)]
unsafe fn small_run(line: __m128i, position: i32, peak: __m128i) -> I16x8 {
    let base = ((position >> 6).max(-4) + 4) as usize;
    let taps = TAP_PAIRS[((position & 0x3f) >> 1) as usize];
    // SAFETY: both derivatives are positive, so positions in the
    // single 4×4 block are negative and base is in 0..4. Both masks
    // cover one complete 128-bit vector.
    unsafe {
        let masks = SMALL_PAIRS.get_unchecked(base);
        let ab = _mm_loadu_si128(masks[0].as_ptr().cast());
        let cd = _mm_loadu_si128(masks[1].as_ptr().cast());
        dot4(
            _mm_shuffle_epi8(line, ab),
            _mm_shuffle_epi8(line, cd),
            taps,
            peak,
        )
    }
}

#[target_feature(enable = "avx2")]
#[inline(never)]
unsafe fn small(
    above: &[u16],
    left: &[u16],
    corner: u16,
    (dx, dy): (i32, i32),
    depth: BitDepth,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    let stride = dst.stride();
    let output = dst.data_mut().as_mut_ptr();
    // SAFETY: this entry predicts a checked 4×4 destination. Each
    // prepared edge includes all four side samples.
    unsafe {
        let top = small_edge::<false>(above, corner);
        let left = small_edge::<true>(left, corner);
        let peak = _mm_set1_epi16(depth.max() as i16);
        let zero = I16x8(_mm_setzero_si128());
        let rows = transpose([
            small_run(left, -dy, peak),
            small_run(left, -2 * dy, peak),
            small_run(left, -3 * dy, peak),
            small_run(left, -4 * dy, peak),
            zero,
            zero,
            zero,
            zero,
        ]);
        for (row, left) in rows.into_iter().take(4).enumerate() {
            let pos = -(row as i32 + 1) * dx;
            let top = small_run(top, pos, peak);
            store::<4>(top, left, pos, output.add(row * stride));
        }
    }
}

/// Predict the checked block from its filtered word edges.
pub(super) fn predict(
    dst: &mut Block<'_, u16>,
    above: &[u16],
    left: &[u16],
    (corner, dx, dy): (u16, i32, i32),
    (width, height): (usize, usize),
    depth: BitDepth,
) {
    let mut view = PlaneViewMut::new(&mut dst.buf[dst.offset..], dst.stride, width, height)
        .expect("AV2 block destination covers the transform");
    // SAFETY: the caller selects this entry for supported AVX2 hosts,
    // power-of-two transform sides and native 10/12-bit pixels.
    unsafe { z2_word(above, left, corner, (dx, dy), depth, &mut view) };
}

/// A mixed luma prediction of legal width and height, from already filtered
/// forward word edges with their common corner. No reference line offset.
#[target_feature(enable = "avx2")]
unsafe fn z2_word(
    above: &[u16],
    left: &[u16],
    corner: u16,
    (dx, dy): (i32, i32),
    depth: BitDepth,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    if dst.width() == 4 && dst.height() == 4 {
        // SAFETY: both four-word edges and the destination are validated.
        return unsafe { small(above, left, corner, (dx, dy), depth, dst) };
    }
    let top = padded::<false>(above, corner);
    let left = padded::<true>(left, corner);
    // SAFETY: each dimension is either four or a multiple of eight.
    // The width and height choose the corresponding fixed-size tile.
    unsafe {
        match (dst.width() == 4, dst.height() == 4) {
            (true, true) => unreachable!("4×4 has its own register edge table"),
            (true, false) => tiles::<4, 8>(&top, &left, (dx, dy), depth, dst),
            (false, true) => tiles::<8, 4>(&top, &left, (dx, dy), depth, dst),
            (false, false) => tiles::<8, 8>(&top, &left, (dx, dy), depth, dst),
        }
    }
}

#[inline(always)]
unsafe fn store<const W: usize>(top: I16x8, left: I16x8, pos: i32, dest: *mut u16) {
    // SAFETY: the caller's output row has at least W available samples.
    unsafe {
        let columns = _mm_setr_epi16(0, 1, 2, 3, 4, 5, 6, 7);
        let bases = _mm_add_epi16(_mm_set1_epi16((pos >> 6) as i16), columns);
        let mask = _mm_cmpgt_epi16(_mm_set1_epi16(-1), bases);
        let result = _mm_blendv_epi8(top.0, left.0, mask);
        if W == 4 {
            _mm_storel_epi64(dest.cast(), result);
        } else {
            _mm_storeu_si128(dest.cast(), result);
        }
    }
}

#[inline(always)]
unsafe fn merge<const W: usize>(
    line: &[u16; EDGE],
    pos: i32,
    peak: __m128i,
    left: I16x8,
    dest: *mut u16,
) {
    // SAFETY: the source line includes the clamped extension and the
    // caller's output row has at least W available samples.
    unsafe {
        let top = run::<W>(line, pos, peak);
        let columns = _mm_setr_epi16(0, 1, 2, 3, 4, 5, 6, 7);
        let bases = _mm_add_epi16(_mm_set1_epi16((pos >> 6) as i16), columns);
        let mask = _mm_cmpgt_epi16(_mm_set1_epi16(-1), bases);
        let result = _mm_blendv_epi8(top.0, left.0, mask);
        if W == 4 {
            _mm_storel_epi64(dest.cast(), result);
        } else {
            _mm_storeu_si128(dest.cast(), result);
        }
    }
}

#[target_feature(enable = "avx2")]
#[inline(never)]
unsafe fn tiles<const W: usize, const H: usize>(
    top: &[u16; EDGE],
    left: &[u16; EDGE],
    (dx, dy): (i32, i32),
    depth: BitDepth,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    let width = dst.width();
    let height = dst.height();
    let stride = dst.stride();
    let output = dst.data_mut().as_mut_ptr();
    // SAFETY: AV1-style directions and the supplied AV2 transform
    // dimensions keep every vector load in its padded array. Width and
    // height are valid 4/8/16/32/64 sizes and the view covers every row.
    unsafe {
        let peak = _mm_set1_epi16(depth.max() as i16);
        for y in (0..height).step_by(H) {
            for x in (0..width).step_by(W) {
                let mut left_columns = [I16x8(_mm_setzero_si128()); TILE];
                let ypos = ((y as i32) << 6) - (x as i32 + 1) * dy;
                for (column, sample) in left_columns[..W].iter_mut().enumerate() {
                    *sample = run::<H>(left, ypos - column as i32 * dy, peak);
                }
                let left_rows = transpose(left_columns);
                let xp = ((x as i32) << 6) - (y as i32 + 1) * dx;
                let dest = output.add(y * stride + x);
                if W == TILE && H == TILE {
                    for (row, &left) in left_rows.iter().enumerate() {
                        merge::<W>(
                            top,
                            xp - row as i32 * dx,
                            peak,
                            left,
                            dest.add(row * stride),
                        );
                    }
                    continue;
                }
                let [row0, row1, row2, row3, row4, row5, row6, row7] = left_rows;
                merge::<W>(top, xp, peak, row0, dest);
                merge::<W>(top, xp - dx, peak, row1, dest.add(stride));
                merge::<W>(top, xp - 2 * dx, peak, row2, dest.add(2 * stride));
                merge::<W>(top, xp - 3 * dx, peak, row3, dest.add(3 * stride));
                if H == TILE {
                    merge::<W>(top, xp - 4 * dx, peak, row4, dest.add(4 * stride));
                    merge::<W>(top, xp - 5 * dx, peak, row5, dest.add(5 * stride));
                    merge::<W>(top, xp - 6 * dx, peak, row6, dest.add(6 * stride));
                    merge::<W>(top, xp - 7 * dx, peak, row7, dest.add(7 * stride));
                }
            }
        }
    }
}
