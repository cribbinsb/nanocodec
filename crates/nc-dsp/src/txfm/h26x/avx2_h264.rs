//! H.264 pixel subtraction and packed 4x4 forward transforms.
//! The packed low-bit-depth schedule follows `OpenH264`
//! `WelsDctT4_avx2` and `WelsDctFourT4_avx2` (BSD-2-Clause, see `THIRD_PARTY.md`).

use super::generic::{H264Fdct8Paired, Line};
use super::{CodecTxfmFns, H264Quantizer};
use crate::simd::I32Lanes;
use crate::simd::avx2::{I32x4, I32x8, transpose_i32x8};
use core::arch::x86_64::{
    __m128i, __m256i, _mm_cvtsi32_si128, _mm_loadl_epi64, _mm_loadu_si32, _mm_loadu_si128,
    _mm_shuffle_epi8, _mm_storeu_si128, _mm_unpacklo_epi32, _mm_unpacklo_epi64, _mm256_abs_epi16,
    _mm256_add_epi16, _mm256_blend_epi32, _mm256_broadcastq_epi64, _mm256_castsi128_si256,
    _mm256_castsi256_si128, _mm256_cmpeq_epi16, _mm256_cmpgt_epi16, _mm256_cvtepu8_epi16,
    _mm256_cvtepu8_epi32, _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_madd_epi16,
    _mm256_mulhi_epu16, _mm256_mullo_epi16, _mm256_permute4x64_epi64, _mm256_set1_epi16,
    _mm256_set1_epi32, _mm256_setr_epi16, _mm256_setzero_si256, _mm256_shuffle_epi8,
    _mm256_shuffle_epi32, _mm256_sign_epi16, _mm256_slli_epi16, _mm256_srl_epi16,
    _mm256_storeu_si256, _mm256_sub_epi16, _mm256_sub_epi32, _mm256_unpackhi_epi64,
    _mm256_unpacklo_epi64, _mm256_xor_si256,
};
use nc_common::PlaneView;

/// One block's vertical butterfly packs row pairs (0, 3) and (1, 2)
/// into the two lanes. The raster-packed predictor needs one load.
///
/// # Safety
/// AVX2 is enabled and `src` covers 4x4.
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn h264_forward_4x4_pixels(
    src: &PlaneView<'_>,
    pred: &[u8; 16],
    out: &mut [i16; 16],
) {
    // Reorder both axes for the packed butterflies. The source row
    // loads are four bytes, including at the right edge of a plane.
    const SOURCE_ORDER: [i8; 16] = [0, 3, 1, 2, 4, 7, 5, 6, 8, 11, 9, 10, 12, 15, 13, 14];
    const PRED_ORDER: [i8; 16] = [0, 3, 1, 2, 12, 15, 13, 14, 4, 7, 5, 6, 8, 11, 9, 10];
    let (source, stride) = (src.data().as_ptr(), src.stride());
    // SAFETY: the caller checked each source row and the predictor is 16 bytes.
    let (source, prediction) = unsafe {
        let row = |y| _mm_loadu_si32(source.add(y * stride));
        let s03 = _mm_unpacklo_epi32(row(0), row(3));
        let s12 = _mm_unpacklo_epi32(row(1), row(2));
        (
            _mm_shuffle_epi8(
                _mm_unpacklo_epi64(s03, s12),
                _mm_loadu_si128(SOURCE_ORDER.as_ptr().cast()),
            ),
            _mm_shuffle_epi8(
                _mm_loadu_si128(pred.as_ptr().cast()),
                _mm_loadu_si128(PRED_ORDER.as_ptr().cast()),
            ),
        )
    };
    let pixels = _mm256_sub_epi16(
        _mm256_cvtepu8_epi16(source),
        _mm256_cvtepu8_epi16(prediction),
    );
    let signs = _mm256_setr_epi16(1, 1, 1, 1, -1, -1, -1, -1, 1, 1, 1, 1, -1, -1, -1, -1);
    let weights = _mm256_setr_epi16(1, 1, 1, 1, 2, 2, 2, 2, -1, -1, -1, -1, -2, -2, -2, -2);
    let pairs = _mm256_add_epi16(
        _mm256_sign_epi16(pixels, signs),
        _mm256_shuffle_epi32::<0x4e>(pixels),
    );
    let rows = _mm256_add_epi16(
        _mm256_permute4x64_epi64::<0x4e>(pairs),
        _mm256_mullo_epi16(pairs, weights),
    );
    // SAFETY: the destination contains exactly one vector of coefficients.
    unsafe { _mm256_storeu_si256(out.as_mut_ptr().cast(), horizontal_pairs(rows)) };
}

/// Transform the four 4x4 blocks of an 8x8 pixel difference.
///
/// # Safety
/// AVX2 is enabled and both views cover 8x8.
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn h264_forward_chroma_pixels(
    src: &PlaneView<'_>,
    pred: &PlaneView<'_>,
    out: &mut [[i16; 16]; 4],
) {
    let [top, bottom] = <&mut [_; 2]>::try_from(out.as_chunks_mut::<2>().0).expect("four blocks");
    // SAFETY: both views cover 8x8 and AVX2 is enabled.
    unsafe {
        forward_four_pixels(
            (src.data().as_ptr(), src.stride()),
            (pred.data().as_ptr(), pred.stride()),
            [top, bottom],
        );
    }
}

/// Subtract and transform the luma macroblock's sixteen 4x4 blocks.
///
/// # Safety
/// Both views cover 16x16 and AVX2 is enabled.
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn h264_forward_luma_pixels(
    src: &PlaneView<'_>,
    pred: &PlaneView<'_>,
    out: &mut [[i16; 16]; 16],
) {
    // SAFETY: forwarded ISA and view contracts.
    unsafe { super::generic::h264_forward_luma_pixels(src, pred, out, forward_four_pixels) };
}

#[inline]
#[target_feature(enable = "avx2")]
unsafe fn forward_four_pixels(
    (s, ss): (*const u8, usize),
    (p, ps): (*const u8, usize),
    [top, bottom]: [&mut [[i16; 16]; 2]; 2],
) {
    // Expand bytes to words in butterfly order (0, 3, 1, 2) for each block.
    const EXTEND: [i8; 32] = [
        0, -128, 3, -128, 1, -128, 2, -128, 4, -128, 7, -128, 5, -128, 6, -128, 0, -128, 3, -128,
        1, -128, 2, -128, 4, -128, 7, -128, 5, -128, 6, -128,
    ];
    // SAFETY: each constant contains one full vector.
    let extend = unsafe { _mm256_loadu_si256(EXTEND.as_ptr().cast()) };
    // SAFETY: the two views contain all eight rows. Each load reads eight bytes.
    let rows = core::array::from_fn(|r| unsafe {
        _mm256_sub_epi16(
            load_paired_rows(s, ss, r, extend),
            load_paired_rows(p, ps, r, extend),
        )
    });
    // The vertical butterfly operates on rows r and r+4 in separate halves.
    // The horizontal butterfly pairs neighbours in each reordered group.
    let coeffs = vertical(rows).map(|row| horizontal_pairs(row));
    for (i, [a, b]) in coeffs.as_chunks::<2>().0.iter().enumerate() {
        let left = _mm256_unpacklo_epi64(*a, *b);
        let right = _mm256_unpackhi_epi64(*a, *b);
        // SAFETY: each store fills eight coefficients of a complete block.
        unsafe {
            _mm_storeu_si128(
                top[0].as_mut_ptr().add(8 * i).cast(),
                _mm256_castsi256_si128(left),
            );
            _mm_storeu_si128(
                top[1].as_mut_ptr().add(8 * i).cast(),
                _mm256_castsi256_si128(right),
            );
            _mm_storeu_si128(
                bottom[0].as_mut_ptr().add(8 * i).cast(),
                _mm256_extracti128_si256::<1>(left),
            );
            _mm_storeu_si128(
                bottom[1].as_mut_ptr().add(8 * i).cast(),
                _mm256_extracti128_si256::<1>(right),
            );
        }
    }
}

/// Each four-word group holds pixels in butterfly order (0, 3, 1, 2).
#[inline]
#[target_feature(enable = "avx2")]
fn horizontal_pairs(row: __m256i) -> __m256i {
    const SWAP_PAIRS: [i8; 32] = [
        2, 3, 0, 1, 6, 7, 4, 5, 10, 11, 8, 9, 14, 15, 12, 13, 2, 3, 0, 1, 6, 7, 4, 5, 10, 11, 8, 9,
        14, 15, 12, 13,
    ];
    // SAFETY: the indices contain one vector.
    let swap = unsafe { _mm256_loadu_si256(SWAP_PAIRS.as_ptr().cast()) };
    let signs = _mm256_set1_epi32(-65_535); // Repeated words (1, -1).
    let weights = _mm256_setr_epi16(1, 2, -1, -2, 1, 2, -1, -2, 1, 2, -1, -2, 1, 2, -1, -2);
    let pairs = _mm256_add_epi16(
        _mm256_sign_epi16(row, signs),
        _mm256_shuffle_epi8(row, swap),
    );
    _mm256_add_epi16(
        _mm256_shuffle_epi32::<0xb1>(pairs),
        _mm256_mullo_epi16(pairs, weights),
    )
}

#[inline]
#[target_feature(enable = "avx2")]
unsafe fn load_paired_rows(base: *const u8, stride: usize, r: usize, mask: __m256i) -> __m256i {
    // SAFETY: the caller validated all eight rows. The loads are unaligned.
    let top = unsafe { _mm_loadl_epi64(base.add(r * stride).cast()) };
    // SAFETY: the same footprint in the lower four rows.
    let bottom =
        _mm256_broadcastq_epi64(unsafe { _mm_loadl_epi64(base.add((r + 4) * stride).cast()) });
    _mm256_shuffle_epi8(
        _mm256_blend_epi32::<0xf0>(_mm256_castsi128_si256(top), bottom),
        mask,
    )
}

#[inline]
#[target_feature(enable = "avx2")]
fn vertical([a, b, c, d]: [__m256i; 4]) -> [__m256i; 4] {
    let (s03, d03) = (_mm256_add_epi16(a, d), _mm256_sub_epi16(a, d));
    let (s12, d12) = (_mm256_add_epi16(b, c), _mm256_sub_epi16(b, c));
    [
        _mm256_add_epi16(s03, s12),
        _mm256_add_epi16(_mm256_slli_epi16::<1>(d03), d12),
        _mm256_sub_epi16(s03, s12),
        _mm256_sub_epi16(d03, _mm256_slli_epi16::<1>(d12)),
    ]
}

/// Transform and quantise the 8x8 pixel difference for chroma coding, with
/// the 16-bit quantiser ([`quantize_chroma_words`]).
///
/// # Safety
/// As for [`h264_forward_chroma_pixels`].
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn h264_forward_quantize_chroma_pixels(
    src: &PlaneView<'_>,
    pred: &PlaneView<'_>,
    q: &H264Quantizer,
    ac: &mut [[i16; 16]; 4],
) -> ([i16; 4], u32) {
    // SAFETY: forwarded view and ISA contract.
    unsafe { h264_forward_chroma_pixels(src, pred, ac) };
    quantize_chroma_words(q, ac)
}

/// Install the same paired-column transform for individual blocks, the
/// shared macroblock quantizer and the 16-bit 4x4 quantisers.
pub(super) fn install(table: &mut CodecTxfmFns) {
    table.h264_forward_8x8 = h264_forward_8x8;
    table.h264_forward_quantize_mb = h264_forward_quantize_mb;
    table.h264_quantize_8x8 = quantize8_words;
    table.h264_quantize_luma = quantize_luma_words;
    table.h264_quantize_luma_from = quantize_luma_from_words;
    table.h264_forward_quantize_chroma = forward_quantize_chroma;
}

/// The per-QP terms of a 16-bit quantiser of `|c| · mf + offset >> qbits`
/// (`qbits >= 16`) kept as words: the product's high word, plus the
/// offset's high word, plus the carry out of the low words, shifted by
/// `qbits − 16`. `OpenH264`'s `WelsQuantFour4x4_avx2` keeps 16 coefficients
/// in words; the explicit carry preserves this encoder's post-multiply
/// offset exactly.
#[derive(Clone, Copy)]
struct WordQuantizer {
    rounding: __m256i,
    threshold: __m256i,
    unsigned: __m256i,
    shift: __m128i,
}

impl WordQuantizer {
    #[inline]
    #[target_feature(enable = "avx2")]
    fn new(qbits: u32, offset: i32) -> Self {
        debug_assert!(qbits >= 16, "the high word holds the level");
        Self {
            rounding: _mm256_set1_epi16((offset >> 16) as i16),
            // The low words carry when `low + offset_low >= 2^16`, compared
            // signed after flipping both sign bits.
            threshold: _mm256_set1_epi16(i16::MAX.wrapping_sub(offset as i16)),
            unsigned: _mm256_set1_epi16(i16::MIN),
            shift: _mm_cvtsi32_si128(qbits as i32 - 16),
        }
    }

    /// The signed levels of the sixteen `coefficients` with the multipliers
    /// `factors`. Every magnitude times its multiplier stays below `2^31`,
    /// so the level fits a signed word.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn levels(&self, coefficients: &[i16; 16], factors: &[u16; 16]) -> __m256i {
        // SAFETY: each array is one full vector.
        let (raw, scale) = unsafe {
            (
                _mm256_loadu_si256(coefficients.as_ptr().cast()),
                _mm256_loadu_si256(factors.as_ptr().cast()),
            )
        };
        let magnitude = _mm256_abs_epi16(raw);
        let low = _mm256_mullo_epi16(magnitude, scale);
        let high = _mm256_mulhi_epu16(magnitude, scale);
        let carry = _mm256_cmpgt_epi16(_mm256_xor_si256(low, self.unsigned), self.threshold);
        let rounded = _mm256_sub_epi16(_mm256_add_epi16(high, self.rounding), carry);
        _mm256_sign_epi16(_mm256_srl_epi16(rounded, self.shift), raw)
    }

    /// Quantise each 16-coefficient group in place with the multipliers
    /// `scales` yields for it; returns the number of non-zero levels.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn quantize<'a>(
        &self,
        groups: &mut [[i16; 16]],
        scales: impl Iterator<Item = &'a [u16; 16]>,
    ) -> u32 {
        let zero = _mm256_setzero_si256();
        let mut zeros = zero;
        let count = groups.len() * 16;
        for (group, factors) in groups.iter_mut().zip(scales) {
            let level = self.levels(group, factors);
            zeros = _mm256_sub_epi16(zeros, _mm256_cmpeq_epi16(level, zero));
            // SAFETY: the group has sixteen writable words.
            unsafe { _mm256_storeu_si256(group.as_mut_ptr().cast(), level) };
        }
        // Each lane counts one zero per group at most: callers pass fewer
        // than 2^15 groups (the signed word sum below).
        let zeros = _mm256_madd_epi16(zeros, _mm256_set1_epi16(1));
        count as u32 - crate::simd::avx2::sum_i32x8(zeros) as u32
    }
}

/// The 8x8 quantiser on words (`qbits >= 16` at 8x8 precision).
#[target_feature(enable = "avx2")]
unsafe fn quantize8_words(block: &mut [i16; 64], q: &H264Quantizer) -> u32 {
    let (qbits, offset) = q.forward_terms(1);
    let groups = block.as_chunks_mut::<16>().0;
    WordQuantizer::new(qbits, offset)
        .quantize(groups, q.quant_mf_8x8_words().as_chunks::<16>().0.iter())
}

/// 4x4 blocks quantised in place on words.
#[target_feature(enable = "avx2")]
unsafe fn quantize_luma_words(blocks: &mut [[i16; 16]], q: &H264Quantizer) -> u32 {
    let (mf16, qbits, offset) = q.words_4x4();
    // A batch of blocks counts its zeros per lane in words, one per block.
    let mut nonzero = 0;
    for batch in blocks.chunks_mut(i16::MAX as usize) {
        nonzero += WordQuantizer::new(qbits, offset).quantize(batch, core::iter::repeat(mf16));
    }
    nonzero
}

/// A macroblock's sixteen 4x4 blocks quantised on words, keeping `input`.
#[target_feature(enable = "avx2")]
unsafe fn quantize_luma_from_words(
    input: &[[i16; 16]; 16],
    out: &mut [[i16; 16]; 16],
    q: &H264Quantizer,
) {
    let (mf16, qbits, offset) = q.words_4x4();
    let quantizer = WordQuantizer::new(qbits, offset);
    for (block, levels) in input.iter().zip(out) {
        let level = quantizer.levels(block, mf16);
        // SAFETY: the block has sixteen writable words.
        unsafe { _mm256_storeu_si256(levels.as_mut_ptr().cast(), level) };
    }
}

/// [`super::generic::h264_quantize_chroma`] with the AC on words.
#[inline]
#[target_feature(enable = "avx2")]
fn quantize_chroma_words(q: &H264Quantizer, ac: &mut [[i16; 16]; 4]) -> ([i16; 4], u32) {
    let dc = super::generic::h264_quantize_chroma_dc(q, ac);
    let (mf16, qbits, offset) = q.words_4x4();
    let nonzero = WordQuantizer::new(qbits, offset).quantize(ac, core::iter::repeat(mf16));
    (dc, nonzero)
}

/// [`super::generic::h264_forward_quantize_chroma`] with the AC on words.
#[target_feature(enable = "avx2")]
unsafe fn forward_quantize_chroma(
    residual: &[i16],
    stride: usize,
    q: &H264Quantizer,
    ac: &mut [[i16; 16]; 4],
) -> ([i16; 4], u32) {
    // SAFETY: the caller validated the 8x8 residual; AVX2 is enabled.
    unsafe { super::generic::h264_forward_4x4::<I32x4>(residual, stride, 2, ac) };
    quantize_chroma_words(q, ac)
}

/// Exact H.264 forward at the ordinary encoder scale. Each tile is
/// transposed in registers. The odd terms use the same signed-word
/// products as the AVX-512 macroblock path.
///
/// # Safety
/// AVX2 is enabled and `residual` covers 8x8 samples at `stride`.
/// Residuals are differences of two 8-bit samples.
#[inline(never)]
#[target_feature(enable = "avx2")]
unsafe fn h264_forward_8x8(residual: &[i16], stride: usize, out: &mut [i16; 64]) {
    let mut rows = [I32x8::splat(0); 8];
    for (r, row) in rows.iter_mut().enumerate() {
        // SAFETY: each of the eight rows holds eight checked samples.
        let input = unsafe { core::slice::from_raw_parts(residual.as_ptr().add(r * stride), 8) };
        *row = I32x8::load_i16(input);
    }
    h264_forward_8x8_rows(&rows, out);
}

/// # Safety
/// AVX2 is enabled and the source view covers eight rows of eight samples.
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn h264_forward_8x8_pixels(
    src: &PlaneView<'_>,
    pred: &[u8; 64],
    out: &mut [i16; 64],
) {
    let source = src.data().as_ptr();
    let stride = src.stride();
    let mut rows = [I32x8::splat(0); 8];
    for (r, row) in rows.iter_mut().enumerate() {
        // SAFETY: each source and predictor row contains eight bytes.
        let (source_row, prediction_row) = unsafe {
            (
                _mm_loadl_epi64(source.add(r * stride).cast()),
                _mm_loadl_epi64(pred.as_ptr().add(r * 8).cast()),
            )
        };
        *row = I32x8(_mm256_sub_epi32(
            _mm256_cvtepu8_epi32(source_row),
            _mm256_cvtepu8_epi32(prediction_row),
        ));
    }
    h264_forward_8x8_rows(&rows, out);
}

#[allow(
    clippy::inline_always,
    reason = "keep the input rows in transform registers"
)]
#[inline(always)]
fn h264_forward_8x8_rows(rows: &[I32x8; 8], out: &mut [i16; 64]) {
    let columns = transpose_i32x8(rows);
    let mut coefficients = [I32x8::splat(0); 8];
    H264Fdct8Paired::apply(&columns, &mut coefficients);
    let rows = transpose_i32x8(&coefficients);
    H264Fdct8Paired::apply(&rows, &mut coefficients);
    for (row, dst) in coefficients.into_iter().zip(out.as_chunks_mut::<8>().0) {
        row.round_shift(6).store_sat16(dst);
    }
}

#[target_feature(enable = "avx2")]
unsafe fn h264_forward_quantize_mb(
    residual: &[i16],
    stride: usize,
    zero_mask: u8,
    q: &H264Quantizer,
    out: &mut [[i16; 64]; 4],
) -> [u32; 4] {
    for (i, block) in out.iter_mut().enumerate() {
        if zero_mask & (1 << i) != 0 {
            block.fill(0);
        } else {
            let start = (i / 2) * 8 * stride + (i % 2) * 8;
            // SAFETY: the caller validates all four macroblock quadrants.
            unsafe { h264_forward_8x8(&residual[start..], stride, block) };
        }
    }
    let mut counts = [0; 4];
    // Keep quantiser constants live across blocks without any transform call.
    for (i, block) in out.iter_mut().enumerate() {
        if zero_mask & (1 << i) == 0 {
            // SAFETY: AVX2 is enabled here.
            counts[i] = unsafe { quantize8_words(block, q) };
        }
    }
    counts
}
