//! Four independent 8x8 Hadamard tiles in AVX-512's 128-bit sublanes.
//! Shares the AVX2 butterfly and reduces the last stage by absolute maxima.
//! The tiles' AC energies (`ac_energies`) run the same graph on samples,
//! with each tile's DC from a `vpsadbw` sum of its rows. The tiles'
//! transforms (`hadamard_tiles`) run the full graph and keep every
//! coefficient.

use super::HadamardTile8x8;
use core::arch::x86_64::{
    __m512i, _mm_loadu_si128, _mm256_add_epi64, _mm256_loadu_si256, _mm256_sad_epu8,
    _mm256_set_m128i, _mm256_setr_epi64x, _mm256_setzero_si256, _mm256_storeu_si256,
    _mm512_abs_epi16, _mm512_add_epi16, _mm512_add_epi32, _mm512_cvtepu8_epi16, _mm512_madd_epi16,
    _mm512_set1_epi16, _mm512_setzero_si512, _mm512_storeu_si512, _mm512_sub_epi16,
};

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
pub(super) unsafe fn tiles(src: &[u8], ss: usize, rf: &[u8], rs: usize, w: usize, h: usize) -> u32 {
    if w == 16 && h >= 16 {
        // SAFETY: each iteration covers one checked 16x16 group.
        return unsafe {
            (0..h)
                .step_by(16)
                .map(|y| {
                    quads(&src[y * ss..], ss, &rf[y * rs..], rs)
                        .into_iter()
                        .sum::<u32>()
                })
                .sum()
        };
    }
    // Narrow tile gathering loses on Zen 5 / SPR (0.46–0.75x at 16x16/8x32).
    if w < 32 || w * h < 256 {
        // SAFETY: the same block contract, and AVX2 is part of this tier.
        return unsafe { super::avx2::satd_8x8_tiles(src, ss, rf, rs, w, h) };
    }
    // SAFETY: the same block contract, with four complete tiles per batch.
    unsafe { wide_tiles(src, ss, rf, rs, w, h) }
}

// Keep the wide body's register saves off the narrow AVX2 fallback path.
#[inline(never)]
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn wide_tiles(src: &[u8], ss: usize, rf: &[u8], rs: usize, w: usize, h: usize) -> u32 {
    let count = w * h / 64;
    let mut total = 0;
    for first in (0..count).step_by(4) {
        let mut rows = [_mm512_setzero_si512(); 8];
        for (y, row) in rows.iter_mut().enumerate() {
            // SAFETY: four full tiles remain (power-of-two block area >=256).
            let (a, b) = unsafe {
                (
                    load_tiles(src, ss, w, first, y),
                    load_tiles(rf, rs, w, first, y),
                )
            };
            *row = _mm512_sub_epi16(a, b);
        }
        // SAFETY: this function enables the same AVX-512 features.
        total += unsafe { transform_quads(rows) }.into_iter().sum::<u32>();
    }
    total
}

/// One row of four successive tiles, widened into four independent sublanes.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn load_tiles(
    data: &[u8],
    stride: usize,
    width: usize,
    first: usize,
    row: usize,
) -> __m512i {
    let tiles_per_row = width / 8;
    if width >= 32 {
        let offset = (first / tiles_per_row * 8 + row) * stride + first % tiles_per_row * 8;
        // SAFETY: a four-tile group is contiguous and cannot cross a row
        // for power-of-two widths >=32; all 32 bytes belong to this group.
        return unsafe {
            _mm512_cvtepu8_epi16(_mm256_loadu_si256(data.as_ptr().add(offset).cast()))
        };
    }
    let mut words = [0i64; 4];
    for (i, word) in words.iter_mut().enumerate() {
        let tile = first + i;
        let offset = (tile / tiles_per_row * 8 + row) * stride + tile % tiles_per_row * 8;
        // SAFETY: tile is one of the four complete 8x8 tiles in this call.
        *word = unsafe { data.as_ptr().add(offset).cast::<i64>().read_unaligned() };
    }
    _mm512_cvtepu8_epi16(_mm256_setr_epi64x(words[0], words[1], words[2], words[3]))
}

/// Pack two 16-byte rows into four 128-bit transform lanes, avoiding the
/// general narrow-tile gather. Each input view covers exactly 16x16 or more.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
pub(super) unsafe fn quads(src: &[u8], ss: usize, rf: &[u8], rs: usize) -> [u32; 4] {
    let mut rows = [_mm512_setzero_si512(); 8];
    for (y, row) in rows.iter_mut().enumerate() {
        // SAFETY: both complete 16-byte rows lie in each checked view.
        let (a, b) = unsafe {
            let a = _mm256_set_m128i(
                _mm_loadu_si128(src.as_ptr().add((y + 8) * ss).cast()),
                _mm_loadu_si128(src.as_ptr().add(y * ss).cast()),
            );
            let b = _mm256_set_m128i(
                _mm_loadu_si128(rf.as_ptr().add((y + 8) * rs).cast()),
                _mm_loadu_si128(rf.as_ptr().add(y * rs).cast()),
            );
            (_mm512_cvtepu8_epi16(a), _mm512_cvtepu8_epi16(b))
        };
        *row = _mm512_sub_epi16(a, b);
    }
    // SAFETY: this function enables the same AVX-512 features.
    unsafe { transform_quads(rows) }
}

/// Shared Hadamard graph; normalization remains independent per tile.
#[allow(
    clippy::large_types_passed_by_value,
    reason = "the linked AVX-512 callers inline the register array"
)]
#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn transform_quads(rows: [__m512i; 8]) -> [u32; 4] {
    // SAFETY: this function enables the same AVX-512 features.
    unsafe { quad_abs_sums(rows) }.map(super::normalise_satd_8x8)
}

/// The unnormalised Hadamard absolute sum of each of the four sublane tiles.
#[allow(
    clippy::large_types_passed_by_value,
    reason = "the linked AVX-512 callers inline the register array"
)]
#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn quad_abs_sums(rows: [__m512i; 8]) -> [u32; 4] {
    let half = super::satd_x86::satd_half(rows.map(crate::simd::avx512_i16::I16x32)).0;
    let sum = _mm512_madd_epi16(half, _mm512_set1_epi16(2));
    let mut partial = [0u32; 16];
    // SAFETY: partial holds 64 writable bytes.
    unsafe { _mm512_storeu_si512(partial.as_mut_ptr().cast(), sum) };
    let mut sums = [0; 4];
    for (total, tile) in sums.iter_mut().zip(partial.as_chunks::<4>().0) {
        *total = tile.iter().sum();
    }
    sums
}

/// AC energy of each 8x8 tile (`ac_energy_8x8`), four tiles per register:
/// a 16-wide block as 16x16 quads (the `quads` layout), a block whose
/// width is a multiple of 32 as four consecutive tiles of a row; other
/// widths take the AVX2 pairs (narrow gathers lose, as for the SATD).
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
pub(super) unsafe fn ac_energies(src: &[u8], ss: usize, w: usize, h: usize, out: &mut [u32]) {
    if w == 16 && h.is_multiple_of(16) {
        for (group, energies) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            // SAFETY: the 16x16 group at row 16 group is inside the block.
            *energies = unsafe { quad_energies::<true>(src.as_ptr().add(group * 16 * ss), ss) };
        }
        return;
    }
    if !w.is_multiple_of(32) {
        // SAFETY: the same block contract, and AVX2 is part of this tier.
        return unsafe { super::avx2::ac_energy_8x8_tiles(src, ss, w, h, out) };
    }
    let columns = w / 8;
    for (i, energies) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (ty, tx) = (i * 4 / columns, i * 4 % columns);
        // SAFETY: the four tiles at (8 tx, 8 ty) lie in one row of the block.
        *energies = unsafe { quad_energies::<false>(src.as_ptr().add(ty * 8 * ss + tx * 8), ss) };
    }
}

/// AC energies of four tiles: with `QUADS` the 16x16 block at `src` in
/// raster quadrant order, otherwise the four consecutive tiles of the 32x8
/// region at `src`. Each register row holds one 8-byte row of every tile.
///
/// # Safety
///
/// The 16x16 (`QUADS`) or 32x8 region at `src` must be readable.
#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn quad_energies<const QUADS: bool>(src: *const u8, ss: usize) -> [u32; 4] {
    let mut rows = [_mm512_setzero_si512(); 8];
    let mut dc = _mm256_setzero_si256();
    for (y, widened) in rows.iter_mut().enumerate() {
        // SAFETY: the rows read lie in the region (caller contract).
        let samples = unsafe {
            if QUADS {
                _mm256_set_m128i(
                    _mm_loadu_si128(src.add((y + 8) * ss).cast()),
                    _mm_loadu_si128(src.add(y * ss).cast()),
                )
            } else {
                _mm256_loadu_si256(src.add(y * ss).cast())
            }
        };
        dc = _mm256_add_epi64(dc, _mm256_sad_epu8(samples, _mm256_setzero_si256()));
        *widened = _mm512_cvtepu8_epi16(samples);
    }
    let mut sums = [0u64; 4];
    // SAFETY: sums holds 32 writable bytes.
    unsafe { _mm256_storeu_si256(sums.as_mut_ptr().cast(), dc) };
    // SAFETY: this function enables the same AVX-512 features.
    let abs = unsafe { quad_abs_sums(rows) };
    std::array::from_fn(|i| super::ac_energy_8x8(abs[i], sums[i] as u32))
}

/// The transform of each 8x8 tile (`hadamard_tile`), four tiles per
/// register for a 16-wide block (its 16x16 quads, the `quads` layout, which
/// are also four consecutive raster tiles); other widths take the AVX2
/// pairs, which cover a 16x16 block in two calls of half the width.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
pub(super) unsafe fn hadamard_tiles(
    src: &[u8],
    ss: usize,
    w: usize,
    h: usize,
    out: &mut [HadamardTile8x8],
) {
    if w != 16 || !h.is_multiple_of(16) {
        // SAFETY: the same block contract, and AVX2 is part of this tier.
        return unsafe { super::avx2::hadamard_8x8_tiles(src, ss, w, h, out) };
    }
    for (group, tiles) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        // SAFETY: the 16x16 group at row 16 group is inside the block.
        unsafe { hadamard_quad(src.as_ptr().add(group * 16 * ss), ss, tiles) };
    }
}

/// The transforms of the four 8x8 tiles of the 16x16 block at `src`, in
/// raster order: each register row holds one 8-byte row of every tile.
///
/// # Safety
///
/// The 16x16 region at `src` must be readable.
#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn hadamard_quad(src: *const u8, ss: usize, out: &mut [HadamardTile8x8; 4]) {
    let mut rows = [crate::simd::avx512_i16::I16x32(_mm512_setzero_si512()); 8];
    for (y, row) in rows.iter_mut().enumerate() {
        // SAFETY: rows y and y + 8 lie in the region (caller contract).
        let samples = unsafe {
            _mm256_set_m128i(
                _mm_loadu_si128(src.add((y + 8) * ss).cast()),
                _mm_loadu_si128(src.add(y * ss).cast()),
            )
        };
        row.0 = _mm512_cvtepu8_epi16(samples);
    }
    let transformed = super::hadamard_tile::lanes::transform_groups(rows);
    let columns = transformed.map(|c| c.0);
    // Two magnitudes of at most 64 * 255 still fit a signed word.
    let pair = |a: __m512i, b: __m512i| {
        _mm512_madd_epi16(
            _mm512_add_epi16(_mm512_abs_epi16(a), _mm512_abs_epi16(b)),
            _mm512_set1_epi16(1),
        )
    };
    let sum = _mm512_add_epi32(
        _mm512_add_epi32(pair(columns[0], columns[1]), pair(columns[2], columns[3])),
        _mm512_add_epi32(pair(columns[4], columns[5]), pair(columns[6], columns[7])),
    );
    let mut partial = [0u32; 16];
    // SAFETY: partial holds 64 writable bytes.
    unsafe { _mm512_storeu_si512(partial.as_mut_ptr().cast(), sum) };
    for (tile, lanes) in out.iter_mut().zip(partial.as_chunks::<4>().0) {
        tile.abs_sum = lanes.iter().sum();
    }
    super::hadamard_tile::lanes::store_lines(&transformed, out);
}
