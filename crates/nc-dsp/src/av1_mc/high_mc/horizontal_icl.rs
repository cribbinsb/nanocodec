//! Ice Lake horizontal 16bpc AV1 after dav1d 1.5.4 `mc16_avx512.asm`
//! (BSD-2-Clause). One 32-word stripe uses paired word dots in each
//! 128-bit lane and packs the first and second four samples together.

use super::vertical_icl::dot_word;
use super::{
    AV1_FILTER_BEFORE, AV1_FILTER_TAPS, BitDepth, FILTER_BITS, av1_compound_bias, inter_round0,
    tap_pair_count, tap_pairs,
};
use core::arch::x86_64::{
    __m512i, _mm512_castpd_si512, _mm512_castsi512_pd, _mm512_loadu_si512, _mm512_min_epu16,
    _mm512_packs_epi32, _mm512_packus_epi32, _mm512_set1_epi16, _mm512_set1_epi32,
    _mm512_shuffle_epi8, _mm512_shuffle_pd, _mm512_srai_epi32, _mm512_storeu_si512,
};

/// The 128-bit shuffle indexes the two words of each adjacent pair for
/// four successive outputs. The two masks start at words 0 and 2.
const fn shuffle_words(offset: usize) -> [u8; 64] {
    let mut mask = [0; 64];
    let mut i = 0;
    while i < 64 {
        let lane = i % 16;
        mask[i] = (2 * (offset + lane / 4) + lane % 4) as u8;
        i += 1;
    }
    mask
}

const A: [u8; 64] = shuffle_words(0);
const B: [u8; 64] = shuffle_words(2);

/// # Safety
/// The verified eight-tap window and destination cover the block and the
/// selected CPU supports Ice Lake's word dots.
#[inline(always)]
pub(super) unsafe fn try_filter<const W: usize, const PUT: bool>(
    src: (*const u16, usize),
    dst: (*mut u16, usize),
    h: usize,
    fx: &[i16; AV1_FILTER_TAPS],
    depth: BitDepth,
) -> bool {
    let pairs = tap_pair_count(fx);
    if !matches!(W, 32 | 64) || pairs < 3 || !matches!(depth.bits(), 10 | 12) {
        return false;
    }
    let r0 = inter_round0(depth);
    // SAFETY: checked rectangles above. Width is one or two complete stripes.
    unsafe {
        if PUT {
            let round = (1 << (FILTER_BITS - 1)) + (1 << (r0 - 1));
            if pairs == 3 {
                rows::<3, true, FILTER_BITS>(src, dst, (W, h), fx, round, depth);
            } else {
                rows::<4, true, FILTER_BITS>(src, dst, (W, h), fx, round, depth);
            }
        } else {
            let round = (1 << (r0 - 1)) - (av1_compound_bias(depth) << r0);
            match (pairs, r0) {
                (3, 5) => rows::<3, false, 5>(src, dst, (W, h), fx, round, depth),
                (4, 5) => rows::<4, false, 5>(src, dst, (W, h), fx, round, depth),
                (3, _) => rows::<3, false, 3>(src, dst, (W, h), fx, round, depth),
                _ => rows::<4, false, 3>(src, dst, (W, h), fx, round, depth),
            }
        }
    }
    true
}

#[inline(never)]
#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn rows<const PAIRS: usize, const PUT: bool, const SHIFT: u32>(
    (src, ss): (*const u16, usize),
    (dst, ds): (*mut u16, usize),
    (width, h): (usize, usize),
    taps: &[i16; AV1_FILTER_TAPS],
    round: i32,
    depth: BitDepth,
) {
    // SAFETY: the original validated window has h + 7 rows; this pass
    // reads rows 3 through h + 2. The last 8-tap load overlaps one extra
    // word, still inside the padded source even on the last output row.
    unsafe {
        let round = _mm512_set1_epi32(round);
        let max = _mm512_set1_epi16(depth.max() as i16);
        let coeff = tap_pairs::<PAIRS>(taps)
            .map(|(a, b)| _mm512_set1_epi32(crate::simd::packed_pair(a, b)));
        let a = _mm512_loadu_si512(A.as_ptr().cast());
        let b = _mm512_loadu_si512(B.as_ptr().cast());
        let first = AV1_FILTER_TAPS / 2 - PAIRS;
        for y in 0..h {
            let row = src.add((AV1_FILTER_BEFORE + y) * ss + first);
            let out = dst.add(y * ds);
            for x in (0..width).step_by(32) {
                let ptr = row.add(x);
                let first = _mm512_loadu_si512(ptr.cast());
                let fa = _mm512_shuffle_epi8(first, a);
                let fb = _mm512_shuffle_epi8(first, b);
                let (left, right): (__m512i, __m512i) = if PAIRS == 3 {
                    let last = _mm512_loadu_si512(ptr.add(6).cast());
                    let la = _mm512_shuffle_epi8(last, a);
                    let lb = _mm512_shuffle_epi8(last, b);
                    let cross = _mm512_castpd_si512(_mm512_shuffle_pd::<0x55>(
                        _mm512_castsi512_pd(fb),
                        _mm512_castsi512_pd(la),
                    ));
                    let left = dot_word(round, fa, coeff[0]);
                    let left = dot_word(left, fb, coeff[1]);
                    let right = dot_word(round, cross, coeff[0]);
                    let right = dot_word(right, la, coeff[1]);
                    (
                        dot_word(left, cross, coeff[2]),
                        dot_word(right, lb, coeff[2]),
                    )
                } else {
                    let mid = _mm512_loadu_si512(ptr.add(4).cast());
                    let last = _mm512_loadu_si512(ptr.add(8).cast());
                    let ma = _mm512_shuffle_epi8(mid, a);
                    let mb = _mm512_shuffle_epi8(mid, b);
                    let la = _mm512_shuffle_epi8(last, a);
                    let lb = _mm512_shuffle_epi8(last, b);
                    let left = dot_word(round, fa, coeff[0]);
                    let left = dot_word(left, fb, coeff[1]);
                    let left = dot_word(left, ma, coeff[2]);
                    let right = dot_word(round, ma, coeff[0]);
                    let right = dot_word(right, mb, coeff[1]);
                    let right = dot_word(right, la, coeff[2]);
                    (dot_word(left, mb, coeff[3]), dot_word(right, lb, coeff[3]))
                };
                let left = _mm512_srai_epi32::<SHIFT>(left);
                let right = _mm512_srai_epi32::<SHIFT>(right);
                let packed = if PUT {
                    _mm512_min_epu16(_mm512_packus_epi32(left, right), max)
                } else {
                    _mm512_packs_epi32(left, right)
                };
                _mm512_storeu_si512(out.add(x).cast(), packed);
            }
        }
    }
}
