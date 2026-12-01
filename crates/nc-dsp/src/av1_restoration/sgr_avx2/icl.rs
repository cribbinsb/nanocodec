//! Packed byte-table statistics from the dav1d 1.5.4 Ice Lake stripe
//! kernel (`src/x86/looprestoration_avx512.asm`, BSD-2-Clause).

use super::{
    B_ROUND, BLEND_SHIFT, Kept, MTABLE_BITS, ONE_ROW_SHIFT, PACKED_X_BITS, STEP, Single,
    Statistics, Sums, TWO_ROW_SHIFT, X_BITS,
};
use crate::av1_restoration::self_guided::{RECIP_BITS, SGR_PARAMS, x_by_xplus1};
use core::arch::x86_64::{
    __m512i, _mm_loadu_si128, _mm_mask_storeu_epi8, _mm_storeu_si128, _mm512_add_epi32,
    _mm512_and_si512, _mm512_broadcast_i64x4, _mm512_castsi256_si512, _mm512_castsi512_si256,
    _mm512_cvtepi32_epi16, _mm512_cvtepu8_epi32, _mm512_cvtepu16_epi32, _mm512_cvtusepi32_epi8,
    _mm512_dpbusd_epi32, _mm512_dpwssd_epi32, _mm512_extracti64x4_epi64, _mm512_inserti64x4,
    _mm512_loadu_si512, _mm512_madd_epi16, _mm512_mask_blend_epi16, _mm512_mask_blend_epi32,
    _mm512_maskz_loadu_epi8, _mm512_max_epi32, _mm512_min_epu16, _mm512_min_epu32,
    _mm512_mullo_epi32, _mm512_or_si512, _mm512_packus_epi32, _mm512_permutex2var_epi8,
    _mm512_permutexvar_epi8, _mm512_set1_epi8, _mm512_set1_epi16, _mm512_set1_epi32,
    _mm512_setzero_si512, _mm512_slli_epi32, _mm512_srai_epi32, _mm512_srli_epi32,
    _mm512_storeu_si512, _mm512_sub_epi32, _mm512_test_epi16_mask, _mm512_test_epi32_mask,
    _mm512_unpackhi_epi16, _mm512_unpacklo_epi16, _mm512_xor_si512,
};

const FACTORS: [u8; 256] = {
    let mut table = [0; 256];
    let mut z = 0;
    while z < table.len() {
        table[z] = (256 - x_by_xplus1(z as u32)) as u8;
        z += 1;
    }
    table
};

// The largest stencil has total weight 32. Its 32 * 255 factors
// fit 13 bits, leaving a signed 19-bit field for the projected delta.

const MAX_STENCIL_WEIGHT: u64 = 32;

const fn projection_fits() -> bool {
    let reciprocal_unit = 1_u64 << RECIP_BITS;
    let mut set = 0;
    while set < SGR_PARAMS.len() {
        let [r5, s5, r3, s3] = SGR_PARAMS[set];
        let mut pass = 0;
        while pass < 2 {
            let (radius, scale) = if pass == 0 { (r5, s5) } else { (r3, s3) };
            if radius != 0 {
                let side = (2 * radius + 1) as u64;
                let count = side * side;
                let reciprocal = (reciprocal_unit + count / 2) / count;
                // Bound the difference between rounded B and x * mean,
                // including the per-box projection bias and the floor.
                let error = (255 * 255 * (reciprocal * count).abs_diff(reciprocal_unit)
                    + B_ROUND as u64)
                    .div_ceil(reciprocal_unit)
                    + 1;
                let limit = (1_u64 << (31 - PACKED_X_BITS)) / MAX_STENCIL_WEIGHT - error;
                let mut z = 0;
                while z < 255 {
                    // Each contributing box contains the projected pixel q.
                    // Cauchy–Schwarz gives (sum - n*q)^2 <= (n-1)*p.
                    // Also p*s < (z + 1/2)*2^MTABLE_BITS. At z=255,
                    // the factor is zero irrespective of the variance.
                    // The AVX2 reciprocal error can move the rounded
                    // factor by at most one. Its explicit cap is 255.
                    let factor = FACTORS[z];
                    let x = factor.saturating_add(1) as u64;
                    let scaled_p = (2 * z as u64 + 1) << (MTABLE_BITS - 1);
                    if x * x * (count - 1) * scaled_p
                        >= limit * limit * count * count * scale as u64
                    {
                        return false;
                    }
                    z += 1;
                }
            }
            pass += 1;
        }
        set += 1;
    }
    true
}

const _: () = assert!(projection_fits());

/// Exact `256 - A` for sixteen clipped 8-bit indices in dwords.
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi")]
#[inline]
pub(in crate::av1_restoration) fn lookup_complement(z: __m512i) -> __m512i {
    // SAFETY: the table has four complete 64-byte chunks.
    unsafe {
        let table = FACTORS.as_ptr();
        let lo0 = _mm512_loadu_si512(table.cast());
        let lo1 = _mm512_loadu_si512(table.add(64).cast());
        let hi0 = _mm512_loadu_si512(table.add(128).cast());
        let hi1 = _mm512_loadu_si512(table.add(192).cast());
        let lo = _mm512_permutex2var_epi8(lo0, z, lo1);
        let hi = _mm512_permutex2var_epi8(hi0, z, hi1);
        let top = _mm512_test_epi32_mask(z, _mm512_set1_epi32(128));
        _mm512_and_si512(_mm512_mask_blend_epi32(top, lo, hi), _mm512_set1_epi32(255))
    }
}

const SOURCE_BYTES: usize = STEP + 8;
const SOURCE_MASK: u64 = (1 << SOURCE_BYTES) - 1;

/// Each dword holds one column's taps and zero for any spare byte.
const fn tap_indices<const N: usize>(offsets: [u8; N]) -> [u8; 64] {
    let mut indices = [SOURCE_BYTES as u8; 64];
    let mut lane = 0;
    while lane < STEP {
        let mut tap = 0;
        while tap < N {
            indices[4 * lane + tap] = lane as u8 + offsets[tap];
            tap += 1;
        }
        lane += 1;
    }
    indices
}

const INNER: [u8; 64] = tap_indices([1, 2, 3]);
const OUTER: [u8; 64] = tap_indices([0, 4]);

#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vnni")]
#[inline]
unsafe fn box_sums<const FIVE: bool>(src: *const u8) -> (Sums, Sums) {
    // SAFETY: the row provides SOURCE_BYTES readable pixels and each
    // permutation table provides a complete vector.
    unsafe {
        let pixels = _mm512_maskz_loadu_epi8(SOURCE_MASK, src.cast());
        let gather = |indices: &[u8; 64]| {
            _mm512_permutexvar_epi8(_mm512_loadu_si512(indices.as_ptr().cast()), pixels)
        };
        let middle = gather(&INNER);
        let zero = _mm512_setzero_si512();
        let ones = _mm512_set1_epi8(1);
        let bias = _mm512_set1_epi8(i8::MIN);
        // XOR maps byte x to signed x - 128. Keep the biased squares
        // through both rolling sums and correct the variance once.
        let sum3 = _mm512_dpbusd_epi32(zero, middle, ones);
        let dot3 = _mm512_dpbusd_epi32(zero, middle, _mm512_xor_si512(middle, bias));
        let make = |sum, squares| Sums {
            sum: _mm512_cvtepi32_epi16(sum),
            squares: [
                _mm512_castsi512_si256(squares),
                _mm512_extracti64x4_epi64::<1>(squares),
            ],
        };
        let three = make(sum3, dot3);
        let five = if FIVE {
            let ends = gather(&OUTER);
            make(
                _mm512_dpbusd_epi32(sum3, ends, ones),
                _mm512_dpbusd_epi32(dot3, ends, _mm512_xor_si512(ends, bias)),
            )
        } else {
            three
        };
        (three, five)
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vnni")]
#[inline]
pub(super) unsafe fn sums3(src: *const u8) -> Sums {
    // SAFETY: the shared stripe provides the source step.
    unsafe { box_sums::<false>(src).0 }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vnni")]
#[inline]
pub(super) unsafe fn sums5(src: *const u8) -> Sums {
    // SAFETY: the shared stripe provides the source step.
    unsafe { box_sums::<true>(src).1 }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vnni")]
#[inline]
pub(super) unsafe fn sums35(src: *const u8) -> (Sums, Sums) {
    // SAFETY: the shared stripe provides the source step.
    unsafe { box_sums::<true>(src) }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vnni")]
#[inline]
fn box_index(stats: Statistics, sums: Sums) -> (__m512i, __m512i) {
    let sum = _mm512_cvtepu16_epi32(sums.sum);
    let square = _mm512_inserti64x4::<1>(_mm512_castsi256_si512(sums.squares[0]), sums.squares[1]);
    let scale = _mm512_broadcast_i64x4(stats.scale);
    let reciprocal = _mm512_broadcast_i64x4(stats.reciprocal);
    // n * sum(x * (x - 128)) + sum(x) * (128 * n - sum(x)).
    // The unsigned sum and centered difference both fit signed words.
    let p = _mm512_dpwssd_epi32(
        _mm512_mullo_epi32(square, _mm512_set1_epi32(stats.count)),
        sum,
        _mm512_sub_epi32(_mm512_set1_epi32(128 * stats.count), sum),
    );
    let z = _mm512_srli_epi32::<MTABLE_BITS>(_mm512_add_epi32(
        _mm512_mullo_epi32(p, scale),
        _mm512_set1_epi32(1 << (MTABLE_BITS - 1)),
    ));
    (z, _mm512_madd_epi16(sum, reciprocal))
}

#[target_feature(enable = "avx512f,avx512bw")]
#[inline]
fn pack_factor(product: __m512i, factor: __m512i) -> __m512i {
    let b = _mm512_add_epi32(
        _mm512_mullo_epi32(product, factor),
        _mm512_set1_epi32(B_ROUND << (PACKED_X_BITS - X_BITS)),
    );
    _mm512_or_si512(
        _mm512_and_si512(b, _mm512_set1_epi32(-1 << PACKED_X_BITS)),
        factor,
    )
}

#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vnni")]
#[inline]
pub(super) unsafe fn store_packed(stats: Statistics, sums: Sums, dst: *mut i32) {
    let (z, product) = box_index(stats, sums);
    let factor = lookup_complement(_mm512_min_epu32(z, _mm512_set1_epi32(255)));
    // SAFETY: the packed statistics row reserves sixteen columns.
    unsafe { _mm512_storeu_si512(dst.cast(), pack_factor(product, factor)) };
}

#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vnni")]
#[inline]
pub(super) unsafe fn store_packed_pair(
    [stat0, stat1]: [Statistics; 2],
    [sums0, sums1]: [Sums; 2],
    [dst0, dst1]: [*mut i32; 2],
) {
    let (z0, product0) = box_index(stat0, sums0);
    let (z1, product1) = box_index(stat1, sums1);
    // The indices have at most 12 bits. Pair both groups in words
    // for one lookup, then restore the dword order within each group.
    let indices = _mm512_min_epu16(_mm512_packus_epi32(z0, z1), _mm512_set1_epi16(255));
    let factors = lookup_complement_words(indices);
    let zero = _mm512_setzero_si512();
    let factor0 = _mm512_unpacklo_epi16(factors, zero);
    let factor1 = _mm512_unpackhi_epi16(factors, zero);
    // SAFETY: each destination reserves sixteen columns.
    unsafe {
        _mm512_storeu_si512(dst0.cast(), pack_factor(product0, factor0));
        _mm512_storeu_si512(dst1.cast(), pack_factor(product1, factor1));
    }
}

// Projection from the packed horizontal neighborhoods. Each full vector
// covers sixteen consecutive output columns and the same kept rows as AVX2.

#[target_feature(enable = "avx512f")]
#[inline]
unsafe fn neighbours(packed: *const i32, col: usize) -> [__m512i; 3] {
    // SAFETY: a stripe row reserves the sixteen columns and their halo.
    unsafe {
        [
            _mm512_loadu_si512(packed.add(col).cast()),
            _mm512_loadu_si512(packed.add(col + 1).cast()),
            _mm512_loadu_si512(packed.add(col + 2).cast()),
        ]
    }
}

#[target_feature(enable = "avx512f")]
#[inline]
unsafe fn radius1(packed: *const i32, (ab222, ab343): Kept, col: usize) -> __m512i {
    // SAFETY: the stripe layout reserves space for every 16-column step.
    unsafe {
        let [left, centre, right] = neighbours(packed, col);
        let outer = _mm512_add_epi32(left, right);
        let sum = _mm512_add_epi32(outer, centre);
        let new222 = _mm512_add_epi32(sum, sum);
        let new343 = _mm512_sub_epi32(_mm512_add_epi32(new222, new222), outer);
        let p222 = ab222.add(col).cast();
        let p343 = ab343.add(col).cast();
        let old222 = _mm512_loadu_si512(p222);
        let doubled = _mm512_add_epi32(old222, old222);
        let sides = _mm512_add_epi32(_mm512_loadu_si512(p343), new343);
        _mm512_storeu_si512(p222, new222);
        _mm512_storeu_si512(p343, new343);
        _mm512_add_epi32(doubled, sides)
    }
}

#[target_feature(enable = "avx512f")]
#[inline]
fn weigh565([left, centre, right]: [__m512i; 3]) -> __m512i {
    let sum = _mm512_add_epi32(_mm512_add_epi32(left, right), centre);
    _mm512_add_epi32(_mm512_add_epi32(_mm512_slli_epi32::<2>(sum), sum), centre)
}

#[target_feature(enable = "avx512f")]
#[inline]
pub(super) unsafe fn radius2_start(packed: *const i32, (ab565, _): Kept, w: usize) {
    // SAFETY: the stripe layout reserves space for every 16-column step.
    unsafe {
        for col in (0..w).step_by(STEP) {
            _mm512_storeu_si512(ab565.add(col).cast(), weigh565(neighbours(packed, col)));
        }
    }
}

#[target_feature(enable = "avx512f")]
#[inline]
unsafe fn radius2<const BETWEEN: bool>(
    packed: *const i32,
    (ab565, _): Kept,
    col: usize,
) -> __m512i {
    // SAFETY: the stripe layout reserves space for every 16-column step.
    unsafe {
        let row = ab565.add(col).cast();
        let kept = _mm512_loadu_si512(row);
        if !BETWEEN {
            return kept;
        }
        let next = weigh565(neighbours(packed, col));
        _mm512_storeu_si512(row, next);
        _mm512_add_epi32(next, kept)
    }
}

/// Leave B − x*q in the high field, modulo its width. Its exact signed
/// value fits that field by `projection_fits`.
#[target_feature(enable = "avx512f,avx512bw")]
#[inline]
fn project_packed(values: __m512i, pixels: __m512i) -> __m512i {
    let x = _mm512_and_si512(values, _mm512_set1_epi32((1 << PACKED_X_BITS) - 1));
    let product = _mm512_madd_epi16(x, pixels);
    _mm512_sub_epi32(
        values,
        _mm512_slli_epi32::<{ PACKED_X_BITS as u32 }>(product),
    )
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
#[inline]
unsafe fn write_bytes(dst: &mut [u8], col: usize, values: __m512i) {
    let unclipped = _mm512_max_epi32(values, _mm512_setzero_si512());
    let bytes = _mm512_cvtusepi32_epi8(unclipped);
    let len = dst.len() - col;
    // SAFETY: both forms write only the bytes inside the output row.
    unsafe {
        let ptr = dst.as_mut_ptr().add(col);
        if len >= STEP {
            _mm_storeu_si128(ptr.cast(), bytes);
        } else {
            _mm_mask_storeu_epi8(ptr.cast(), (1 << len) - 1, bytes);
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
#[inline]
pub(super) unsafe fn mix_row<const BETWEEN: bool>(
    src: &[u8],
    dst: &mut [u8],
    (packed5, five): (*const i32, Kept),
    (packed3, three): (*const i32, Kept),
    [w5, w3]: [i32; 2],
) {
    assert!(src.len() >= dst.len().next_multiple_of(STEP));
    let weights = _mm512_set1_epi32(((w3 << 2) << 16) | ((w5 << 2) & 0xffff));
    let rounding = _mm512_set1_epi32(1 << (BLEND_SHIFT + 1));
    // SAFETY: the input check and stripe layout cover every full load.
    unsafe {
        for col in (0..dst.len()).step_by(STEP) {
            let pixels = _mm512_cvtepu8_epi32(_mm_loadu_si128(src.as_ptr().add(col).cast()));
            let factors5 = radius2::<BETWEEN>(packed5, five, col);
            let factors3 = radius1(packed3, three, col);
            let d5 = project_packed(factors5, pixels);
            let d5 = if BETWEEN {
                _mm512_srai_epi32::<{ (PACKED_X_BITS + TWO_ROW_SHIFT) as u32 }>(d5)
            } else {
                _mm512_srai_epi32::<{ (PACKED_X_BITS + ONE_ROW_SHIFT) as u32 }>(d5)
            };
            let d3 = _mm512_srai_epi32::<{ (PACKED_X_BITS + TWO_ROW_SHIFT) as u32 }>(
                project_packed(factors3, pixels),
            );
            let d3 = _mm512_slli_epi32::<16>(d3);
            let pair = _mm512_mask_blend_epi16(0xaaaa_aaaa, d5, d3);
            let delta = _mm512_srai_epi32::<{ (BLEND_SHIFT + 2) as u32 }>(_mm512_add_epi32(
                _mm512_madd_epi16(pair, weights),
                rounding,
            ));
            write_bytes(dst, col, _mm512_add_epi32(pixels, delta));
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
#[inline]
pub(super) unsafe fn single_row(
    src: &[u8],
    dst: &mut [u8],
    weight: i32,
    (kind, packed, kept): (Single, *const i32, Kept),
) {
    assert!(src.len() >= dst.len().next_multiple_of(STEP));
    let weight = _mm512_set1_epi32(weight);
    let round = _mm512_set1_epi32(1 << (BLEND_SHIFT - 1));
    // SAFETY: the input check and stripe layout cover every full load.
    unsafe {
        for col in (0..dst.len()).step_by(STEP) {
            let pixels = _mm512_cvtepu8_epi32(_mm_loadu_si128(src.as_ptr().add(col).cast()));
            let factors = match kind {
                Single::FiveBetween => radius2::<true>(packed, kept, col),
                Single::FiveOn => radius2::<false>(packed, kept, col),
                Single::Three => radius1(packed, kept, col),
            };
            let delta = project_packed(factors, pixels);
            let delta = if kind == Single::FiveOn {
                _mm512_srai_epi32::<{ (PACKED_X_BITS + ONE_ROW_SHIFT) as u32 }>(delta)
            } else {
                _mm512_srai_epi32::<{ (PACKED_X_BITS + TWO_ROW_SHIFT) as u32 }>(delta)
            };
            let proj = _mm512_srai_epi32::<{ BLEND_SHIFT as u32 }>(_mm512_add_epi32(
                round,
                _mm512_mullo_epi32(delta, weight),
            ));
            write_bytes(dst, col, _mm512_add_epi32(pixels, proj));
        }
    }
}

/// Thirty-two clipped indices in words, with the complement in each low byte.
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi")]
#[inline]
pub(in crate::av1_restoration) fn lookup_complement_words(z: __m512i) -> __m512i {
    // SAFETY: all four complete 64-byte tables are readable.
    unsafe {
        let table = FACTORS.as_ptr();
        let lo = _mm512_permutex2var_epi8(
            _mm512_loadu_si512(table.cast()),
            z,
            _mm512_loadu_si512(table.add(64).cast()),
        );
        let hi = _mm512_permutex2var_epi8(
            _mm512_loadu_si512(table.add(128).cast()),
            z,
            _mm512_loadu_si512(table.add(192).cast()),
        );
        let top = _mm512_test_epi16_mask(z, _mm512_set1_epi16(128));
        _mm512_and_si512(_mm512_mask_blend_epi16(top, lo, hi), _mm512_set1_epi16(255))
    }
}
