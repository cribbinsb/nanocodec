//! Rolling mixed Main10 schedule in dav1d 1.5.4
//! (`looprestoration16_avx512.asm`, BSD-2-Clause).

use core::arch::x86_64::{
    _mm512_add_epi16, _mm512_dpwssd_epi32, _mm512_loadu_si512, _mm512_madd_epi16, _mm512_max_epi16,
    _mm512_min_epi16, _mm512_packs_epi32, _mm512_set1_epi16, _mm512_set1_epi32,
    _mm512_setzero_si512, _mm512_slli_epi16, _mm512_slli_epi32, _mm512_srai_epi32,
    _mm512_storeu_si512, _mm512_sub_epi16, _mm512_sub_epi32, _mm512_unpackhi_epi16,
    _mm512_unpacklo_epi16,
};

use super::{
    AV1_LR_BORDER, Row, STEP, SgrStripe, SgrStripeScratch, Sums, difference, grow, horizontal,
    neighbours, statistics_packed, taps,
};

#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vnni")]
unsafe fn horizontal_both(src: *const u16, tail: bool) -> (Sums, Sums) {
    // SAFETY: the parent checked the padded window.
    let [first, second, middle, fourth, fifth] = unsafe { taps::<false>(src, tail) };
    let zero = _mm512_setzero_si512();
    let words3 = _mm512_add_epi16(_mm512_add_epi16(second, fourth), middle);
    let words5 = _mm512_add_epi16(words3, _mm512_add_epi16(first, fifth));
    let odd_lo = _mm512_unpacklo_epi16(second, fourth);
    let odd_hi = _mm512_unpackhi_epi16(second, fourth);
    let mid_lo = _mm512_unpacklo_epi16(middle, zero);
    let mid_hi = _mm512_unpackhi_epi16(middle, zero);
    let even_lo = _mm512_unpacklo_epi16(first, fifth);
    let even_hi = _mm512_unpackhi_epi16(first, fifth);
    let lo3 = _mm512_dpwssd_epi32(_mm512_madd_epi16(odd_lo, odd_lo), mid_lo, mid_lo);
    let hi3 = _mm512_dpwssd_epi32(_mm512_madd_epi16(odd_hi, odd_hi), mid_hi, mid_hi);
    (
        Sums {
            words: words3,
            lo: lo3,
            hi: hi3,
        },
        Sums {
            words: words5,
            lo: _mm512_dpwssd_epi32(lo3, even_lo, even_lo),
            hi: _mm512_dpwssd_epi32(hi3, even_hi, even_hi),
        },
    )
}

#[derive(Clone, Copy)]
struct Neighbours3 {
    outer: Row,
    centre: Row,
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw")]
unsafe fn weight3(raw: Row, dst: Neighbours3, j: usize) -> Sums {
    // SAFETY: the raw statistics cover the two extra box columns,
    // and both output rows contain this complete packet.
    unsafe {
        let sides = raw.load(j).add(raw.load(j + 2));
        let all = sides.add(raw.load(j + 1));
        let centre = Sums {
            words: _mm512_slli_epi16::<2>(all.words),
            lo: _mm512_slli_epi32::<2>(all.lo),
            hi: _mm512_slli_epi32::<2>(all.hi),
        };
        let outer = Sums {
            words: _mm512_sub_epi16(centre.words, sides.words),
            lo: _mm512_sub_epi32(centre.lo, sides.lo),
            hi: _mm512_sub_epi32(centre.hi, sides.hi),
        };
        dst.centre.store(j, centre);
        dst.outer.store(j, outer);
        outer
    }
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw")]
unsafe fn prepare3(raw: Row, dst: Neighbours3, width: usize) {
    // SAFETY: these are the complete packets of a checked row.
    unsafe {
        for j in (0..width).step_by(STEP) {
            weight3(raw, dst, j);
        }
    }
}

#[inline(never)]
#[target_feature(enable = "avx512f,avx512bw,avx512vnni")]
unsafe fn output_mixed<const BETWEEN: bool>(
    src: *const u16,
    dst: *mut u16,
    (raw5, kept5): (Row, Row),
    rows3: [Neighbours3; 2],
    fresh3: (Row, Neighbours3),
    width: usize,
    weights: i32,
) {
    let weights = _mm512_set1_epi32(weights);
    let round = _mm512_set1_epi32(1 << 10);
    let zero = _mm512_setzero_si512();
    let max = _mm512_set1_epi16(1023);
    // SAFETY: all outputs are complete 32-sample packets.
    unsafe {
        for j in (0..width).step_by(STEP) {
            let input = _mm512_loadu_si512(src.add(j).cast());
            let previous = kept5.load(j);
            let delta5 = if BETWEEN {
                let next = neighbours(raw5, j);
                kept5.store(j, next);
                difference::<9>(input, previous.add(next))
            } else {
                difference::<8>(input, previous)
            };
            let sum3 = rows3[0]
                .outer
                .load(j)
                .add(rows3[1].centre.load(j))
                .add(weight3(fresh3.0, fresh3.1, j));
            let delta3 = difference::<9>(input, sum3);
            let lo = _mm512_dpwssd_epi32(round, _mm512_unpacklo_epi16(delta5, delta3), weights);
            let hi = _mm512_dpwssd_epi32(round, _mm512_unpackhi_epi16(delta5, delta3), weights);
            let delta =
                _mm512_packs_epi32(_mm512_srai_epi32::<11>(lo), _mm512_srai_epi32::<11>(hi));
            let result =
                _mm512_min_epi16(_mm512_max_epi16(_mm512_add_epi16(input, delta), zero), max);
            _mm512_storeu_si512(dst.add(j).cast(), result);
        }
    }
}

#[inline(never)]
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vnni")]
unsafe fn advance(
    penultimate: *const u16,
    current: *const u16,
    width: usize,
    [older5, newer5, last5, raw5]: [Row; 4],
    [prev3, last3, upper_raw3, lower_raw3]: [Row; 4],
    scales: [u32; 2],
) {
    let scale5 = _mm512_set1_epi32(-(scales[0] as i32));
    let scale3 = _mm512_set1_epi32(-(scales[1] as i32));
    // SAFETY: every scratch row and both padded sources were checked.
    unsafe {
        for j in (0..=width).step_by(STEP) {
            let tail = j == width;
            let (pen3, pen5) = horizontal_both(penultimate.add(j), tail);
            let (cur3, cur5) = horizontal_both(current.add(j), tail);
            let pair5 = last5.load(j).add(pen5);
            raw5.store(
                j,
                statistics_packed::<25, 164>(newer5.load(j).add(pair5).add(cur5), scale5),
            );
            older5.store(j, pair5);
            last5.store(j, cur5);
            let rolling3 = last3.load(j).add(pen3);
            upper_raw3.store(
                j,
                statistics_packed::<9, 455>(prev3.load(j).add(rolling3), scale3),
            );
            lower_raw3.store(j, statistics_packed::<9, 455>(rolling3.add(cur3), scale3));
            prev3.store(j, pen3);
            last3.store(j, cur3);
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vnni")]
pub(super) unsafe fn stripe_mixed(
    params: SgrStripe,
    (src, stride): (*const u16, usize),
    (width, height): (usize, usize),
    scratch: &mut SgrStripeScratch,
    (dst, dst_stride): (*mut u16, usize),
) {
    let pitch = width + STEP;
    // Five radius-two rows, four radius-one statistics rows and
    // four pairs of weighted radius-one neighbourhoods.
    let len = pitch * 17;
    let words = grow(&mut scratch.words, len).as_mut_ptr();
    let dwords = grow(&mut scratch.dwords, len).as_mut_ptr();
    let scale5 = _mm512_set1_epi32(-(params.scales[0] as i32));
    let scale3 = _mm512_set1_epi32(-(params.scales[1] as i32));
    let [weight5, weight3] = params.weights.map(|weight| i32::from(weight as u16));
    let weights = weight5 | (weight3 << 16);
    // SAFETY: the guards cover every padded row and output. All scratch
    // row pointers are distinct.
    unsafe {
        let mut row_index: usize = 0;
        let mut row = || {
            let out = Row {
                words: words.add(row_index * pitch),
                dwords: dwords.add(row_index * pitch),
            };
            row_index += 1;
            out
        };
        let (mut older5, mut newer5, last5, raw5, kept5) = (row(), row(), row(), row(), row());
        let (prev3, last3, upper_raw3, lower_raw3) = (row(), row(), row(), row());
        let mut weighted3: [Neighbours3; 4] = core::array::from_fn(|_| Neighbours3 {
            outer: row(),
            centre: row(),
        });
        for j in (0..=width).step_by(STEP) {
            let tail = j == width;
            let first5 = horizontal::<false>(src.add(j), tail);
            let (second3, second5) = horizontal_both(src.add(stride + j), tail);
            let first_pair5 = first5.add(second5);
            older5.store(j, first_pair5);
            let (third3, third5) = horizontal_both(src.add(2 * stride + j), tail);
            let (fourth3, fourth5) = horizontal_both(src.add(3 * stride + j), tail);
            let second_pair5 = third5.add(fourth5);
            newer5.store(j, second_pair5);
            upper_raw3.store(
                j,
                statistics_packed::<9, 455>(second3.add(third3).add(fourth3), scale3),
            );
            let (fifth3, fifth5) = horizontal_both(src.add(4 * stride + j), tail);
            lower_raw3.store(
                j,
                statistics_packed::<9, 455>(third3.add(fourth3).add(fifth3), scale3),
            );
            prev3.store(j, fourth3);
            last3.store(j, fifth3);
            last5.store(j, fifth5);
            raw5.store(
                j,
                statistics_packed::<25, 164>(first_pair5.add(second_pair5).add(fifth5), scale5),
            );
        }
        for j in (0..width).step_by(STEP) {
            kept5.store(j, neighbours(raw5, j));
        }
        prepare3(upper_raw3, weighted3[0], width);
        prepare3(lower_raw3, weighted3[1], width);

        for y in (0..height).step_by(2) {
            let penultimate = src.add((y + 5) * stride);
            let current = src.add((y + 6) * stride);
            advance(
                penultimate,
                current,
                width,
                [older5, newer5, last5, raw5],
                [prev3, last3, upper_raw3, lower_raw3],
                params.scales,
            );
            core::mem::swap(&mut older5, &mut newer5);
            let input = src.add((y + AV1_LR_BORDER) * stride + AV1_LR_BORDER);
            let out = dst.add(y * dst_stride);
            let [above, centre, below, after] = weighted3;
            output_mixed::<true>(
                input,
                out,
                (raw5, kept5),
                [above, centre],
                (upper_raw3, below),
                width,
                weights,
            );
            if y + 1 < height {
                output_mixed::<false>(
                    input.add(stride),
                    out.add(dst_stride),
                    (raw5, kept5),
                    [centre, below],
                    (lower_raw3, after),
                    width,
                    weights,
                );
            }
            weighted3.rotate_left(2);
        }
    }
}
