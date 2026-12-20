//! Main10 self-guided stripes after dav1d 1.5.4
//! (`src/x86/looprestoration16_avx512.asm`, `sgr_filter_5x5_16bpc` and `sgr_filter_mix_16bpc`,
//! BSD-2-Clause, see `docs/licenses/dav1d`). The caller's padded window
//! supplies the stripe edges.

#![allow(unsafe_code)]

use core::arch::x86_64::{
    __m512i, _mm512_add_epi16, _mm512_add_epi32, _mm512_alignr_epi8, _mm512_avg_epu16,
    _mm512_dpwssd_epi32, _mm512_loadu_si512, _mm512_madd_epi16, _mm512_maskz_loadu_epi16,
    _mm512_max_epi16, _mm512_min_epi16, _mm512_min_epi32, _mm512_min_epu32, _mm512_mulhrs_epi16,
    _mm512_mullo_epi32, _mm512_packs_epi32, _mm512_permutex2var_epi64, _mm512_set1_epi16,
    _mm512_set1_epi32, _mm512_setr_epi64, _mm512_setzero_si512, _mm512_shuffle_i32x4,
    _mm512_slli_epi16, _mm512_slli_epi32, _mm512_srai_epi32, _mm512_srli_epi16, _mm512_srli_epi32,
    _mm512_storeu_si512, _mm512_sub_epi32, _mm512_unpackhi_epi16, _mm512_unpacklo_epi16,
};
use nc_common::PlaneViewMut;

use super::self_guided::{SgrStripe, SgrStripeScratch};
use super::sgr_avx2::{lookup_complement, lookup_complement_words};
use super::{AV1_LR_BORDER, grow};

const STEP: usize = 32;

#[derive(Clone, Copy)]
struct Sums {
    words: __m512i,
    lo: __m512i,
    hi: __m512i,
}

impl Sums {
    #[inline]
    #[target_feature(enable = "avx512f,avx512bw")]
    fn add(self, other: Self) -> Self {
        Self {
            words: _mm512_add_epi16(self.words, other.words),
            lo: _mm512_add_epi32(self.lo, other.lo),
            hi: _mm512_add_epi32(self.hi, other.hi),
        }
    }
}

#[derive(Clone, Copy)]
struct Row {
    words: *mut i16,
    dwords: *mut i32,
}

impl Row {
    #[inline]
    #[target_feature(enable = "avx512f")]
    unsafe fn load(self, column: usize) -> Sums {
        // SAFETY: each checked row has room for its whole packet.
        unsafe {
            Sums {
                words: _mm512_loadu_si512(self.words.add(column).cast()),
                lo: _mm512_loadu_si512(self.dwords.add(column).cast()),
                hi: _mm512_loadu_si512(self.dwords.add(column + 16).cast()),
            }
        }
    }

    #[inline]
    #[target_feature(enable = "avx512f")]
    unsafe fn store(self, column: usize, value: Sums) {
        // SAFETY: each checked row has room for its whole packet.
        unsafe {
            _mm512_storeu_si512(self.words.add(column).cast(), value.words);
            _mm512_storeu_si512(self.dwords.add(column).cast(), value.lo);
            _mm512_storeu_si512(self.dwords.add(column + 16).cast(), value.hi);
        }
    }
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vnni")]
unsafe fn taps<const DIRECT: bool>(src: *const u16, tail: bool) -> [__m512i; 5] {
    let zero = _mm512_setzero_si512();
    if DIRECT {
        // SAFETY: the full-load entry checked the right-hand packet too.
        unsafe { core::array::from_fn(|tap| _mm512_loadu_si512(src.add(tap).cast())) }
    } else {
        // SAFETY: full packets have 40 readable words. Only the first
        // two columns of the masked right-hand packet are used.
        let (first, offset) = unsafe {
            if tail {
                (_mm512_maskz_loadu_epi16(0xff, src.cast()), zero)
            } else {
                (
                    _mm512_loadu_si512(src.cast()),
                    _mm512_loadu_si512(src.add(8).cast()),
                )
            }
        };
        [
            first,
            _mm512_alignr_epi8::<2>(offset, first),
            _mm512_alignr_epi8::<4>(offset, first),
            _mm512_alignr_epi8::<6>(offset, first),
            _mm512_alignr_epi8::<8>(offset, first),
        ]
    }
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vnni")]
unsafe fn horizontal<const DIRECT: bool>(src: *const u16, tail: bool) -> Sums {
    let zero = _mm512_setzero_si512();
    // SAFETY: the caller validated the complete five-tap span.
    let [first, second, third, fourth, fifth] = unsafe { taps::<DIRECT>(src, tail) };
    let sums_even = _mm512_add_epi16(_mm512_add_epi16(first, third), fifth);
    let sums_odd = _mm512_add_epi16(second, fourth);
    let words = _mm512_add_epi16(sums_even, sums_odd);
    let even_lo = _mm512_unpacklo_epi16(first, fifth);
    let even_hi = _mm512_unpackhi_epi16(first, fifth);
    let odd_lo = _mm512_unpacklo_epi16(second, fourth);
    let odd_hi = _mm512_unpackhi_epi16(second, fourth);
    let centre_lo = _mm512_unpacklo_epi16(third, zero);
    let centre_hi = _mm512_unpackhi_epi16(third, zero);
    let lo = _mm512_dpwssd_epi32(_mm512_madd_epi16(even_lo, even_lo), odd_lo, odd_lo);
    let hi = _mm512_dpwssd_epi32(_mm512_madd_epi16(even_hi, even_hi), odd_hi, odd_hi);
    Sums {
        words,
        lo: _mm512_dpwssd_epi32(lo, centre_lo, centre_lo),
        hi: _mm512_dpwssd_epi32(hi, centre_hi, centre_hi),
    }
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vnni")]
fn index_half<const COUNT: i32>(sum8: __m512i, square: __m512i, scale: __m512i) -> __m512i {
    let square8 = _mm512_srli_epi32::<4>(_mm512_add_epi32(square, _mm512_set1_epi32(8)));
    let negative_variance = _mm512_min_epi32(
        _mm512_dpwssd_epi32(
            _mm512_mullo_epi32(square8, _mm512_set1_epi32(-COUNT)),
            sum8,
            sum8,
        ),
        _mm512_setzero_si512(),
    );
    _mm512_min_epu32(
        _mm512_srli_epi32::<20>(_mm512_add_epi32(
            _mm512_mullo_epi32(negative_variance, scale),
            _mm512_set1_epi32(1 << 19),
        )),
        _mm512_set1_epi32(255),
    )
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw")]
fn mean_half<const RECIP: i32>(sum: __m512i, x: __m512i) -> __m512i {
    _mm512_srli_epi32::<12>(_mm512_add_epi32(
        _mm512_mullo_epi32(_mm512_madd_epi16(sum, _mm512_set1_epi32(RECIP)), x),
        _mm512_set1_epi32((1 << 11) + (8 << 12)),
    ))
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vnni")]
fn statistics_packed<const COUNT: i32, const RECIP: i32>(sums: Sums, scale: __m512i) -> Sums {
    let zero = _mm512_setzero_si512();
    let sum8 = _mm512_avg_epu16(_mm512_srli_epi16::<1>(sums.words), zero);
    let z0 = index_half::<COUNT>(_mm512_unpacklo_epi16(sum8, zero), sums.lo, scale);
    let z1 = index_half::<COUNT>(_mm512_unpackhi_epi16(sum8, zero), sums.hi, scale);
    let words = lookup_complement_words(_mm512_packs_epi32(z0, z1));
    let b0 = mean_half::<RECIP>(
        _mm512_unpacklo_epi16(sums.words, zero),
        _mm512_unpacklo_epi16(words, zero),
    );
    let b1 = mean_half::<RECIP>(
        _mm512_unpackhi_epi16(sums.words, zero),
        _mm512_unpackhi_epi16(words, zero),
    );
    let lo = _mm512_permutex2var_epi64(b0, _mm512_setr_epi64(0, 1, 8, 9, 2, 3, 10, 11), b1);
    let hi = _mm512_permutex2var_epi64(b0, _mm512_setr_epi64(4, 5, 12, 13, 6, 7, 14, 15), b1);
    Sums { words, lo, hi }
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vnni")]
fn ab_five(sum: __m512i, sum8: __m512i, square: __m512i, scale: __m512i) -> (__m512i, __m512i) {
    let x = lookup_complement(index_half::<25>(sum8, square, scale));
    (x, mean_half::<164>(sum, x))
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vnni")]
fn statistics_five(sums: Sums, scale: __m512i) -> Sums {
    let zero = _mm512_setzero_si512();
    let sum8 = _mm512_avg_epu16(_mm512_srli_epi16::<1>(sums.words), zero);
    let (x0, b0) = ab_five(
        _mm512_unpacklo_epi16(sums.words, zero),
        _mm512_unpacklo_epi16(sum8, zero),
        sums.lo,
        scale,
    );
    let (x1, b1) = ab_five(
        _mm512_unpackhi_epi16(sums.words, zero),
        _mm512_unpackhi_epi16(sum8, zero),
        sums.hi,
        scale,
    );
    let lo = _mm512_permutex2var_epi64(b0, _mm512_setr_epi64(0, 1, 8, 9, 2, 3, 10, 11), b1);
    let hi = _mm512_permutex2var_epi64(b0, _mm512_setr_epi64(4, 5, 12, 13, 6, 7, 14, 15), b1);
    Sums {
        words: _mm512_packs_epi32(x0, x1),
        lo,
        hi,
    }
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw")]
unsafe fn neighbours(raw: Row, j: usize) -> Sums {
    // SAFETY: the raw row includes two box columns beyond the output row.
    let [left, centre, right] = unsafe { [raw.load(j), raw.load(j + 1), raw.load(j + 2)] };
    let triplet = left.add(centre).add(right);
    Sums {
        words: _mm512_add_epi16(
            _mm512_add_epi16(triplet.words, _mm512_slli_epi16::<2>(triplet.words)),
            centre.words,
        ),
        lo: _mm512_add_epi32(
            _mm512_add_epi32(triplet.lo, _mm512_slli_epi32::<2>(triplet.lo)),
            centre.lo,
        ),
        hi: _mm512_add_epi32(
            _mm512_add_epi32(triplet.hi, _mm512_slli_epi32::<2>(triplet.hi)),
            centre.hi,
        ),
    }
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw")]
fn difference<const SHIFT: u32>(src: __m512i, stats: Sums) -> __m512i {
    let zero = _mm512_setzero_si512();
    let col_lo = _mm512_unpacklo_epi16(src, zero);
    let col_hi = _mm512_unpackhi_epi16(src, zero);
    let x_lo = _mm512_unpacklo_epi16(stats.words, zero);
    let x_hi = _mm512_unpackhi_epi16(stats.words, zero);
    let b_lo = _mm512_shuffle_i32x4::<0x88>(stats.lo, stats.hi);
    let b_hi = _mm512_shuffle_i32x4::<0xdd>(stats.lo, stats.hi);
    let lo = _mm512_srai_epi32::<SHIFT>(_mm512_sub_epi32(b_lo, _mm512_madd_epi16(x_lo, col_lo)));
    let hi = _mm512_srai_epi32::<SHIFT>(_mm512_sub_epi32(b_hi, _mm512_madd_epi16(x_hi, col_hi)));
    // The filter minus the source at four extra bits fits a signed
    // word in Main10. pmulhrsw applies the exact eleven-bit projection.
    _mm512_packs_epi32(lo, hi)
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw")]
fn project<const SHIFT: u32>(src: __m512i, stats: Sums, weight: __m512i) -> __m512i {
    let zero = _mm512_setzero_si512();
    let difference = difference::<SHIFT>(src, stats);
    let output = _mm512_add_epi16(src, _mm512_mulhrs_epi16(difference, weight));
    _mm512_min_epi16(_mm512_max_epi16(output, zero), _mm512_set1_epi16(1023))
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw")]
unsafe fn output<const BETWEEN: bool>(
    src: *const u16,
    dst: *mut u16,
    (raw, kept): (Row, Row),
    w: usize,
    weight: __m512i,
) {
    // SAFETY: checked destination and source have w samples, a whole
    // number of packets. Statistics rows include the extra box columns.
    unsafe {
        for j in (0..w).step_by(STEP) {
            let input = _mm512_loadu_si512(src.add(j).cast());
            let previous = kept.load(j);
            let pixels = if BETWEEN {
                let next = neighbours(raw, j);
                kept.store(j, next);
                project::<9>(input, previous.add(next), weight)
            } else {
                project::<8>(input, previous, weight)
            };
            _mm512_storeu_si512(dst.add(j).cast(), pixels);
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vnni")]
pub(super) unsafe fn stripe(
    params: SgrStripe,
    (window, stride): (&[u16], usize),
    (width, height): (usize, usize),
    scratch: &mut SgrStripeScratch,
    (dst, dst_x, dst_y): (&mut PlaneViewMut<'_, u16>, usize, usize),
) -> bool {
    if !(STEP..=384).contains(&width) || !width.is_multiple_of(STEP) || !(1..=64).contains(&height)
    {
        return false;
    }
    let rows = height + 2 * AV1_LR_BORDER;
    let Some(last_row) = (rows - 1).checked_mul(stride) else {
        return false;
    };
    let readable = stride.min(window.len().saturating_sub(last_row));
    if readable < width + 8
        || dst_x.checked_add(width).is_none_or(|n| dst.width() < n)
        || dst_y.checked_add(height).is_none_or(|n| dst.height() < n)
    {
        return false;
    }
    let dst_stride = dst.stride();
    let dst = dst.data_mut().as_mut_ptr();
    let size = (width, height);
    let input = (window.as_ptr(), stride);
    // SAFETY: both the window and destination were checked above.
    let output = unsafe { (dst.add(dst_y * dst_stride + dst_x), dst_stride) };
    if params.scales[1] != 0 {
        // SAFETY: input includes the masked right-hand statistics packet.
        unsafe { mixed::stripe_mixed(params, input, size, scratch, output) };
    } else {
        let pitch = width + STEP;
        let words = grow(&mut scratch.words, pitch * 5).as_mut_ptr();
        let dwords = grow(&mut scratch.dwords, pitch * 5).as_mut_ptr();
        // SAFETY: both rows and scratch sets are fully readable.
        unsafe {
            if (width == 32 || (128..256).contains(&width)) && readable >= width + 36 {
                stripe_rows::<true>(params, input, size, (words, dwords), output);
            } else {
                stripe_rows::<false>(params, input, size, (words, dwords), output);
            }
        }
    }
    true
}

#[inline(never)]
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vnni")]
unsafe fn stripe_rows<const DIRECT: bool>(
    params: SgrStripe,
    (src, stride): (*const u16, usize),
    (width, height): (usize, usize),
    (words, dwords): (*mut i16, *mut i32),
    (dst, dst_stride): (*mut u16, usize),
) {
    let pitch = width + STEP;
    let scale = _mm512_set1_epi32(-(params.scales[0] as i32));
    let weight = _mm512_set1_epi16((params.weights[0] * 16) as i16);
    // SAFETY: checked input window includes the six halo rows, packet
    // reads and destination rows. Scratch rows are disjoint padded spans.
    unsafe {
        let [mut older, mut newer, last, raw, kept] = core::array::from_fn(|set| Row {
            words: words.add(set * pitch),
            dwords: dwords.add(set * pitch),
        });
        for j in (0..=width).step_by(STEP) {
            let tail = j == width;
            let first_pair = horizontal::<DIRECT>(src.add(j), tail)
                .add(horizontal::<DIRECT>(src.add(stride + j), tail));
            let second_pair = horizontal::<DIRECT>(src.add(2 * stride + j), tail)
                .add(horizontal::<DIRECT>(src.add(3 * stride + j), tail));
            let recent = horizontal::<DIRECT>(src.add(4 * stride + j), tail);
            older.store(j, first_pair);
            newer.store(j, second_pair);
            last.store(j, recent);
            raw.store(
                j,
                statistics_five(first_pair.add(second_pair).add(recent), scale),
            );
        }
        for j in (0..width).step_by(STEP) {
            kept.store(j, neighbours(raw, j));
        }
        for row in (0..height).step_by(2) {
            let penultimate = src.add((row + 5) * stride);
            let current = src.add((row + 6) * stride);
            for j in (0..=width).step_by(STEP) {
                let tail = j == width;
                let pair = last
                    .load(j)
                    .add(horizontal::<DIRECT>(penultimate.add(j), tail));
                let fresh = horizontal::<DIRECT>(current.add(j), tail);
                raw.store(
                    j,
                    statistics_five(newer.load(j).add(pair).add(fresh), scale),
                );
                older.store(j, pair);
                last.store(j, fresh);
            }
            core::mem::swap(&mut older, &mut newer);
            let input = src.add((row + AV1_LR_BORDER) * stride + AV1_LR_BORDER);
            let out = dst.add(row * dst_stride);
            output::<true>(input, out, (raw, kept), width, weight);
            if row + 1 < height {
                output::<false>(
                    input.add(stride),
                    out.add(dst_stride),
                    (raw, kept),
                    width,
                    weight,
                );
            }
        }
    }
}

mod mixed;
