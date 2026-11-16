//! AVX2 AV1 prediction at pixel precision (`put`) and compound precision
//! (`prep`), after dav1d's `put_8tap` / `prep_8tap` (`src/x86/mc_avx2.asm`, BSD-2-Clause, Copyright (c) 2018,
//! `VideoLAN` and dav1d authors; see `THIRD_PARTY.md`), reimplemented: the
//! horizontal pass multiplies unsigned pixels by signed tap pairs
//! (`vpmaddubsw`, pixels gathered by `vpshufb`), the vertical pass of a
//! 2-D filter multiplies 16-bit intermediates by tap pairs (`vpmaddwd`), and
//! roundings by powers of two are one `vpmulhrsw`.
//!
//! Arithmetic (module `mc` docs): every AV1 tap is even, so the taps are
//! halved (they then fit signed bytes, at most 64) and the shifts drop by
//! one. With halved taps a pair's products stay within ±32130 and a full
//! sum within ±30600 (`halved_sums_fit_i16`), so the 16-bit horizontal sums
//! are exact. The passes round as the reference does:
//! - horizontal only: `((sum + 2) >> 2 + 8) >> 4`;
//! - vertical only: `(sum + 32) >> 6`;
//! - both: `t = (sum + 2) >> 2`, then `(Σ t·tap + 512) >> 10`;
//!
//! each clipped to 8 bits. `prep` keeps 16-bit words (AV1 §7.11.3.4,
//! `InterRound1` = 7): `(sum + 2) >> 2` horizontally, `(sum + 32) >> 6`
//! vertically, `(Σ t·tap + 32) >> 6` after a horizontal pass, and a whole-
//! sample copy scales by 16. One `Sink` per precision does the stores, so
//! the filter paths are shared. `vpmulhrsw(x, 2^(15-k))` is
//! `(x + 2^(k-1)) >> k`.
//!
//! Layout: blocks 16 or more wide filter 16 outputs of one row per vector
//! (a 16-column strip at a time). Blocks 4 or 8 wide put two rows in one
//! vector, row `k` in the low lane and row `k + 1` in the high one; a
//! vertical tap pair then interleaves vectors `k` and `k + 1`, whose low
//! lane pairs rows (k, k+1) for output row `r` and whose high lane pairs
//! rows (k+1, k+2) for output row `r + 1`: two output rows per step. The
//! vertical pass of wide blocks also makes two rows per step, from an even
//! and an odd window of interleaved row pairs, so every new row is
//! interleaved once.
//!
//! Families whose outer taps are zero (regular and smooth, and every
//! 4-tap filter) filter six taps from one sample in, never loading the
//! outer samples.
//!
//! Kernel contract: see the `mc` module docs; the window and destination
//! are checked once on entry and the row loops then use raw pointers.

#![allow(
    clippy::inline_always,
    reason = "the rounding schemes must inline into the AVX2 kernels"
)]

use super::{
    AnyTaps, Av1Family, Av1MixedFns, ConvolveFn, OuterTaps, PrepFn, SeparableTaps, TAP_CENTRE,
    TAPS, TapPair, slide,
};
use core::arch::x86_64::{
    __m128i, __m256i, _mm_cvtsi32_si128, _mm_cvtsi128_si32, _mm_loadl_epi64, _mm_loadu_si128,
    _mm_or_si128, _mm_slli_si128, _mm_storel_epi64, _mm_storeu_si128, _mm_unpackhi_epi8,
    _mm_unpacklo_epi8, _mm256_add_epi16, _mm256_add_epi32, _mm256_castsi128_si256,
    _mm256_castsi256_si128, _mm256_cvtepu8_epi16, _mm256_extracti128_si256,
    _mm256_inserti128_si256, _mm256_loadu_si256, _mm256_madd_epi16, _mm256_maddubs_epi16,
    _mm256_mulhrs_epi16, _mm256_packs_epi32, _mm256_packus_epi16, _mm256_permute2x128_si256,
    _mm256_set1_epi16, _mm256_set1_epi32, _mm256_shuffle_epi8, _mm256_slli_epi16, _mm256_sra_epi32,
    _mm256_storeu_si256, _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
};

/// Taps of HEVC and VVC chroma filters, and the window column of their
/// centre sample.
const SHORT_TAPS: usize = 4;
const SHORT_CENTRE: usize = 1;
/// Outputs of one vector (16 lanes of 16 bits).
const LANES: usize = 16;
/// Outputs of one 128-bit lane.
const HALF: usize = 8;
/// `vpmulhrsw` multipliers: `(x + 2) >> 2`, `(x + 8) >> 4`, `(x + 32) >> 6`.
pub(super) const ROUND_2: i16 = 1 << 13;
const ROUND_4: i16 = 1 << 11;
pub(super) const ROUND_6: i16 = 1 << 9;
/// The vertical pass of a 2-D AV1 filter at compound precision: `(acc +
/// 32) >> 6` (`InterRound1` 7, less the halving).
pub(super) const PREP_LAST_ROUND: i32 = 1 << 5;
pub(super) const PREP_LAST_SHIFT: i32 = 6;

/// A codec's taps and roundings on these kernels (`docs/analysis/
/// encode-kernel-sharing.md` section 5): the passes are the same byte and
/// word multiply-adds; what differs is whether the taps are halved and how
/// each pass rounds. Stated as constants so the AVX-512 rows
/// (`av1_avx512`) round exactly as these kernels do.
pub(super) trait Rounding {
    /// Taps are halved before use (AV1: every tap is even).
    const HALVED: bool;
    /// `put`'s vertical pass of a 2-D filter: `(acc + LAST_ROUND) >>
    /// LAST_SHIFT`.
    const LAST_ROUND: i32;
    const LAST_SHIFT: i32;
    /// The `vpmulhrsw` multiplier rounding the horizontal sums of a 2-D
    /// filter (and of `prep`'s horizontal-only filter); `None`: they pass
    /// unrounded.
    const FIRST: Option<i16>;
    /// The further `vpmulhrsw` multiplier of `put`'s horizontal-only
    /// filter, after `FIRST`.
    const HORIZONTAL_PUT: i16;
}

/// AV1 (module docs): halved taps; `(sum + 2) >> 2` first, `(acc + 512) >>
/// 10` last, `((sum + 2) >> 2 + 8) >> 4` horizontally.
pub(super) struct Av1Rounding;

impl Rounding for Av1Rounding {
    const HALVED: bool = true;
    const LAST_ROUND: i32 = 1 << 9;
    const LAST_SHIFT: i32 = 10;
    const FIRST: Option<i16> = Some(ROUND_2);
    const HORIZONTAL_PUT: i16 = ROUND_4;
}

/// HEVC and VVC at 8 bits (H.265 §8.5.3.3.3, H.266 §8.5.6.3.2: `shift1`
/// 0, `shift2` 6, `shift3` 6): full taps (every HEVC/VVC tap fits a signed
/// byte; `separable_sums_fit_i16` bounds the sums); the horizontal sums
/// pass unrounded, `(acc + 2048) >> 12` last (`((acc >> 6) + 32) >> 6` by
/// nested floors), `(sum + 32) >> 6` in one direction. Only `put`.
pub(super) struct SeparableRounding;

impl Rounding for SeparableRounding {
    const HALVED: bool = false;
    const LAST_ROUND: i32 = 1 << 11;
    const LAST_SHIFT: i32 = 12;
    const FIRST: Option<i16> = None;
    const HORIZONTAL_PUT: i16 = ROUND_6;
}

/// The rounded horizontal sums of a 2-D filter ([`Rounding::FIRST`]).
#[target_feature(enable = "avx2")]
#[inline]
fn first<R: Rounding>(sum: __m256i) -> __m256i {
    match R::FIRST {
        Some(m) => round(sum, m),
        None => sum,
    }
}

/// A horizontal-only filter's 16-bit results for sink `S`.
#[target_feature(enable = "avx2")]
#[inline]
fn horizontal<R: Rounding, S: Sink>(sum: __m256i) -> __m256i {
    debug_assert!(
        !S::PREP || R::HALVED,
        "HEVC/VVC compound runs the generic kernels"
    );
    let t = first::<R>(sum);
    if S::PREP {
        t
    } else {
        round(t, R::HORIZONTAL_PUT)
    }
}

/// The passes of blocks 16 or more wide: this module's 16-output strips
/// ([`Avx2Wide`]) or the AVX-512 tier's 32-output rows
/// (`av1_avx512::Avx512Wide`, blocks 32 and 64 wide). Blocks 4 and 8 wide
/// always take this module's two-row passes.
pub(super) trait WidePasses {
    /// Horizontal only (see [`horizontal_wide`]).
    ///
    /// # Safety
    ///
    /// As [`put_taps`]; the CPU must support the passes' ISA.
    unsafe fn horizontal<const W: usize, const P: usize, S: Sink, R: Rounding, const C: usize>(
        window: Window,
        lead: usize,
        out: S,
        h: usize,
        taps: &[i16],
    );
    /// Vertical only (see [`vertical_wide`]).
    ///
    /// # Safety
    ///
    /// As [`WidePasses::horizontal`].
    unsafe fn vertical<const W: usize, const P: usize, S: Sink, R: Rounding, const C: usize>(
        window: Window,
        lead: usize,
        out: S,
        h: usize,
        taps: &[i16],
    );
    /// Both directions (see [`both_wide`]).
    ///
    /// # Safety
    ///
    /// As [`WidePasses::horizontal`].
    unsafe fn both<const W: usize, const P: usize, S: Sink, R: Rounding, const C: usize>(
        window: Window,
        lead: usize,
        out: S,
        h: usize,
        taps: (&[i16], &[i16]),
    );
}

/// The AVX2 passes of 16-output strips.
pub(super) struct Avx2Wide;

impl WidePasses for Avx2Wide {
    #[inline(always)]
    unsafe fn horizontal<const W: usize, const P: usize, S: Sink, R: Rounding, const C: usize>(
        window: Window,
        lead: usize,
        out: S,
        h: usize,
        taps: &[i16],
    ) {
        // SAFETY: forwarded from the caller.
        unsafe { horizontal_wide::<W, P, S, R, C>(window, lead, out, h, taps) }
    }
    #[inline(always)]
    unsafe fn vertical<const W: usize, const P: usize, S: Sink, R: Rounding, const C: usize>(
        window: Window,
        lead: usize,
        out: S,
        h: usize,
        taps: &[i16],
    ) {
        // SAFETY: forwarded from the caller.
        unsafe { vertical_wide::<W, P, S, R, C>(window, lead, out, h, taps) }
    }
    #[inline(always)]
    unsafe fn both<const W: usize, const P: usize, S: Sink, R: Rounding, const C: usize>(
        window: Window,
        lead: usize,
        out: S,
        h: usize,
        taps: (&[i16], &[i16]),
    ) {
        // SAFETY: forwarded from the caller.
        unsafe { both_wide::<W, P, S, R, C>(window, lead, out, h, taps) }
    }
}

/// `prep` scales whole samples by 16 (`<< 4`).
const PREP_COPY_SHIFT: i32 = 4;

/// The AV1 compound-precision kernels of filter family `F` by width class.
pub(super) fn prep_family<F: Av1Family>() -> [PrepFn; 5] {
    [
        prep::<F, 4, Avx2Wide>,
        prep::<F, 8, Avx2Wide>,
        prep::<F, 16, Avx2Wide>,
        prep::<F, 32, Avx2Wide>,
        prep::<F, 64, Avx2Wide>,
    ]
}

/// The AV1 kernels of filter family `F` by width class (4 to 64).
pub(super) fn family<F: Av1Family>() -> [ConvolveFn; 5] {
    [
        put::<F, 4, Avx2Wide>,
        put::<F, 8, Avx2Wide>,
        put::<F, 16, Avx2Wide>,
        put::<F, 32, Avx2Wide>,
        put::<F, 64, Avx2Wide>,
    ]
}

/// The mixed-family kernels by width class (4 to 64).
pub(super) fn mixed_fns() -> Av1MixedFns {
    Av1MixedFns {
        put: [
            put_mixed::<4, Avx2Wide>,
            put_mixed::<8, Avx2Wide>,
            put_mixed::<16, Avx2Wide>,
            put_mixed::<32, Avx2Wide>,
            put_mixed::<64, Avx2Wide>,
        ],
        prep: [
            prep_mixed::<4, Avx2Wide>,
            prep_mixed::<8, Avx2Wide>,
            prep_mixed::<16, Avx2Wide>,
            prep_mixed::<32, Avx2Wide>,
            prep_mixed::<64, Avx2Wide>,
        ],
    }
}

/// `P` tap pairs of a filter from tap `first`, halved for `R::HALVED` (a
/// halved tap is even, so halving is a shift): `(t[2j], t[2j+1])`.
#[inline]
pub(super) fn tap_pairs<R: Rounding, const P: usize>(
    taps: &[i16],
    first: usize,
) -> [(i16, i16); P] {
    let shift = u32::from(R::HALVED);
    core::array::from_fn(|j| {
        (
            taps[first + 2 * j] >> shift,
            taps[first + 2 * j + 1] >> shift,
        )
    })
}

/// Tap pairs as signed byte pairs in every 16-bit lane (`vpmaddubsw`).
#[target_feature(enable = "avx2")]
#[inline]
fn byte_pairs<const P: usize>(pairs: [(i16, i16); P]) -> [__m256i; P] {
    pairs.map(|(lo, hi)| _mm256_set1_epi16(i16::from_le_bytes([lo as i8 as u8, hi as i8 as u8])))
}

/// Tap pairs as 16-bit pairs in every 32-bit lane (`vpmaddwd`).
#[target_feature(enable = "avx2")]
#[inline]
fn word_pairs<const P: usize>(pairs: [(i16, i16); P]) -> [__m256i; P] {
    pairs.map(|(lo, hi)| {
        _mm256_set1_epi32((u32::from(lo as u16) | u32::from(hi as u16) << 16) as i32)
    })
}

/// `vpshufb` masks gathering the pixels of tap pair `p` for 8 outputs per
/// lane: output `o` of a lane takes bytes `o + 2p` and `o + 2p + 1`, from
/// lane byte `high_start` on in the high lane (8 or 16 outputs a row).
const fn masks<const P: usize>(high_offset: usize) -> [[u8; 32]; P] {
    let mut out = [[0; 32]; P];
    let mut p = 0;
    while p < P {
        let mut i = 0;
        while i < 32 {
            let output = i % 16 / 2;
            let shift = if i >= 16 { high_offset } else { 0 };
            out[p][i] = (output + 2 * p + i % 2 + shift) as u8;
            i += 1;
        }
        p += 1;
    }
    out
}

/// Source bytes `n` outputs of a row read with `P` tap pairs.
pub(super) const fn span(n: usize, pairs: usize) -> usize {
    n + 2 * pairs - 1
}

/// Masks of one 16-output row: the high lane is loaded from byte
/// `span(16, P) - 16`, outputs 8..16 start 8 bytes in, so its masks start
/// `8 - (span - 16)` bytes in.
const MASKS_ROW_4: [[u8; 32]; 2] = masks::<2>(HALF + 16 - span(LANES, 2));
const MASKS_ROW_6: [[u8; 32]; 3] = masks::<3>(HALF + 16 - span(LANES, 3));
const MASKS_ROW_8: [[u8; 32]; 4] = masks::<4>(HALF + 16 - span(LANES, 4));
/// Masks of two rows of up to 8 outputs, one per lane.
const MASKS_TWO_4: [[u8; 32]; 2] = masks::<2>(0);
const MASKS_TWO_6: [[u8; 32]; 3] = masks::<3>(0);
const MASKS_TWO_8: [[u8; 32]; 4] = masks::<4>(0);

/// The filter sum of the pixels in `pixels` gathered by `masks`.
#[target_feature(enable = "avx2")]
#[inline]
fn pair_sums<const P: usize>(pixels: __m256i, masks: &[[u8; 32]], taps: &[__m256i; P]) -> __m256i {
    let mut sum = _mm256_set1_epi16(0);
    for (mask, weight) in masks.iter().zip(taps) {
        // SAFETY: `mask` is 32 readable bytes.
        let mask = unsafe { _mm256_loadu_si256(mask.as_ptr().cast()) };
        let product = _mm256_maddubs_epi16(_mm256_shuffle_epi8(pixels, mask), *weight);
        sum = _mm256_add_epi16(sum, product);
    }
    sum
}

/// Unrounded horizontal sums of 16 outputs of the row at `src`, reading
/// exactly `span(16, P)` bytes.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn row_16<const P: usize>(src: *const u8, taps: &[__m256i; P]) -> __m256i {
    // SAFETY: the caller provides span(16, P) readable bytes; both 16-byte
    // loads lie inside them.
    let pixels = unsafe {
        _mm256_inserti128_si256::<1>(
            _mm256_castsi128_si256(_mm_loadu_si128(src.cast())),
            _mm_loadu_si128(src.add(span(LANES, P) - 16).cast()),
        )
    };
    let masks = match P {
        2 => &MASKS_ROW_4[..],
        3 => &MASKS_ROW_6[..],
        _ => &MASKS_ROW_8[..],
    };
    pair_sums(pixels, masks, taps)
}

/// The `span(N, P)` bytes (7 to 15) of a row at `src`, from two
/// overlapping 8-byte loads (4-byte loads for 7).
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn short_row<const P: usize, const N: usize>(src: *const u8) -> __m128i {
    let bytes = span(N, P);
    // SAFETY: the caller provides `bytes` readable bytes.
    unsafe {
        if bytes == 7 {
            let low = _mm_cvtsi32_si128(src.cast::<i32>().read_unaligned());
            let high = _mm_cvtsi32_si128(src.add(3).cast::<i32>().read_unaligned());
            return _mm_or_si128(low, _mm_slli_si128::<3>(high));
        }
        let low = _mm_loadl_epi64(src.cast());
        let high = _mm_loadl_epi64(src.add(bytes - 8).cast());
        let high = match bytes {
            9 => _mm_slli_si128::<1>(high),
            11 => _mm_slli_si128::<3>(high),
            13 => _mm_slli_si128::<5>(high),
            _ => _mm_slli_si128::<7>(high),
        };
        _mm_or_si128(low, high)
    }
}

/// Unrounded horizontal sums of `N` (4 or 8) outputs of two rows, `a` in
/// the low lane and `b` in the high one.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn two_rows<const P: usize, const N: usize>(
    a: *const u8,
    b: *const u8,
    taps: &[__m256i; P],
) -> __m256i {
    // SAFETY: forwarded from the caller.
    let pixels = unsafe {
        _mm256_inserti128_si256::<1>(
            _mm256_castsi128_si256(short_row::<P, N>(a)),
            short_row::<P, N>(b),
        )
    };
    let masks = match P {
        2 => &MASKS_TWO_4[..],
        3 => &MASKS_TWO_6[..],
        _ => &MASKS_TWO_8[..],
    };
    pair_sums(pixels, masks, taps)
}

/// `vpmulhrsw` by `m`: `(x + m') >> k` for `m = 2^(15 - k)`.
#[target_feature(enable = "avx2")]
#[inline]
fn round(x: __m256i, m: i16) -> __m256i {
    _mm256_mulhrs_epi16(x, _mm256_set1_epi16(m))
}

/// The vertical pass of a 2-D filter over `P` interleaved row pairs (low
/// and high halves of each lane's outputs), rounded for `put` or `prep`:
/// per lane, outputs 0..8 as 16-bit words.
#[target_feature(enable = "avx2")]
#[inline]
fn vertical_words<R: Rounding, const P: usize>(
    low: &[__m256i; P],
    high: &[__m256i; P],
    taps: &[__m256i; P],
    prep: bool,
) -> __m256i {
    let round = if prep { PREP_LAST_ROUND } else { R::LAST_ROUND };
    let mut lo = _mm256_set1_epi32(round);
    let mut hi = lo;
    for j in 0..P {
        lo = _mm256_add_epi32(lo, _mm256_madd_epi16(low[j], taps[j]));
        hi = _mm256_add_epi32(hi, _mm256_madd_epi16(high[j], taps[j]));
    }
    if prep {
        let shift = _mm_cvtsi32_si128(PREP_LAST_SHIFT);
        _mm256_packs_epi32(_mm256_sra_epi32(lo, shift), _mm256_sra_epi32(hi, shift))
    } else {
        let shift = _mm_cvtsi32_si128(R::LAST_SHIFT);
        _mm256_packs_epi32(_mm256_sra_epi32(lo, shift), _mm256_sra_epi32(hi, shift))
    }
}

/// Store the low `N` bytes of each lane of `bytes` to rows `dst` and
/// `dst + stride`.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn store_two<const N: usize>(dst: *mut u8, stride: usize, bytes: __m256i) {
    let (a, b) = (
        _mm256_castsi256_si128(bytes),
        _mm256_extracti128_si256::<1>(bytes),
    );
    // SAFETY: the caller provides N writable bytes in both rows.
    unsafe {
        if N == 4 {
            dst.cast::<i32>().write_unaligned(_mm_cvtsi128_si32(a));
            dst.add(stride)
                .cast::<i32>()
                .write_unaligned(_mm_cvtsi128_si32(b));
        } else {
            _mm_storel_epi64(dst.cast(), a);
            _mm_storel_epi64(dst.add(stride).cast(), b);
        }
    }
}

/// Store 16 outputs packed per lane (bytes 0..8 of each lane).
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn store_16(dst: *mut u8, bytes: __m256i) {
    let row = core::arch::x86_64::_mm_unpacklo_epi64(
        _mm256_castsi256_si128(bytes),
        _mm256_extracti128_si256::<1>(bytes),
    );
    // SAFETY: the caller provides 16 writable bytes.
    unsafe { _mm_storeu_si128(dst.cast(), row) };
}

/// Load `N` pixels of a row (4, 8 or 16) into the low bytes of a vector.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn load_pixels<const N: usize>(src: *const u8) -> __m128i {
    // SAFETY: the caller provides N readable bytes.
    unsafe {
        match N {
            4 => _mm_cvtsi32_si128(src.cast::<i32>().read_unaligned()),
            8 => _mm_loadl_epi64(src.cast()),
            _ => _mm_loadu_si128(src.cast()),
        }
    }
}

/// A raw window: its first used sample and row stride.
#[derive(Clone, Copy)]
pub(super) struct Window {
    src: *const u8,
    stride: usize,
}

impl Window {
    /// The sample `col` columns in on row `row`.
    ///
    /// # Safety
    ///
    /// The sample must lie inside the window the caller checked.
    #[inline]
    pub(super) unsafe fn at(self, row: usize, col: usize) -> *const u8 {
        // SAFETY: forwarded from the caller.
        unsafe { self.src.add(row * self.stride + col) }
    }
}

/// AV1 prediction of a `W`x`h` block (module and `mc` contract).
///
/// # Safety
///
/// The CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn put<F: Av1Family, const W: usize, X: WidePasses>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
) {
    let taps = || (F::taps(W, frac_x), F::taps(h, frac_y));
    // SAFETY: AVX2 is enabled; the contract is the caller's.
    unsafe {
        put_with::<W, F, X>(src, src_stride, dst, dst_stride, h, (frac_x, frac_y), taps);
    }
}

/// [`put`] with the caller's taps per direction (`mc::Av1MixedFn`).
///
/// # Safety
///
/// The CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn put_mixed<const W: usize, X: WidePasses>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    h: usize,
    fracs: (usize, usize),
    taps: TapPair<'_>,
) {
    // SAFETY: AVX2 is enabled; the contract is the caller's.
    unsafe { put_with::<W, AnyTaps, X>(src, src_stride, dst, dst_stride, h, fracs, || taps) };
}

/// [`put`] with the taps `taps` gives (asked only when the block is
/// filtered), whose outer taps are known zero when `Z` says so.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn put_with<'t, const W: usize, Z: OuterTaps, X: WidePasses>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    h: usize,
    (frac_x, frac_y): (usize, usize),
    taps: impl FnOnce() -> TapPair<'t>,
) {
    assert!(
        h > 0
            && h.is_multiple_of(2)
            && src.len() >= (h + TAPS - 2) * src_stride + W + TAPS - 1
            && dst.len() >= (h - 1) * dst_stride + W,
        "AV1 prediction window or destination too small"
    );
    let window = Window {
        src: src.as_ptr(),
        stride: src_stride,
    };
    let out = PutOut {
        dst: dst.as_mut_ptr(),
        stride: dst_stride,
    };
    if (frac_x, frac_y) == (0, 0) {
        for r in 0..h {
            // SAFETY: row r + 3 of the window from column 3 (W samples) and
            // row r of the destination (W samples) lie inside what was
            // checked above; the two buffers do not overlap (`&` and
            // `&mut`).
            unsafe {
                core::ptr::copy_nonoverlapping(
                    window.at(r + TAP_CENTRE, TAP_CENTRE),
                    out.dst.add(r * dst_stride),
                    W,
                );
            }
        }
        return;
    }
    // SAFETY: AVX2 is enabled; the window covers h + 7 rows of W + 7
    // samples and the destination h rows of W (checked above). Each path
    // reads rows lead..lead + h + 2P - 1 and columns lead..lead + W + 2P
    // - 1 of the window (or the centre column/row of a one-direction
    // filter), and writes rows 0..h, columns 0..W. Taps with zero outer
    // taps use 3 pairs from tap 1, others 4 from tap 0.
    unsafe {
        if Z::OUTER_ZERO {
            put_taps::<X, W, 3, _, Av1Rounding, TAP_CENTRE>(
                window,
                1,
                out,
                h,
                (frac_x, frac_y),
                av1_taps(taps()),
            );
        } else {
            put_taps::<X, W, 4, _, Av1Rounding, TAP_CENTRE>(
                window,
                0,
                out,
                h,
                (frac_x, frac_y),
                av1_taps(taps()),
            );
        }
    }
}

/// The AV1 taps of both directions as slices ([`put_taps`] takes any
/// filter length).
#[inline]
fn av1_taps((h_taps, v_taps): TapPair<'_>) -> (&[i16], &[i16]) {
    (h_taps, v_taps)
}

/// The HEVC/VVC separable prediction (`T`'s `N`-tap table, `N` 8 or 4) of
/// a `W`x`h` block at pixel precision, on the same passes as AV1's `put`
/// (`SeparableRounding`): the `ConvolveFn` contract with an `N`-tap
/// window (`h + N - 1` rows of `W + N - 1` samples, the block at row and
/// column `N / 2 - 1`).
///
/// # Safety
///
/// The CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn separable<
    T: SeparableTaps<N>,
    const N: usize,
    const W: usize,
    X: WidePasses,
>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
) {
    assert!(
        (N == TAPS || N == SHORT_TAPS)
            && h > 0
            && h.is_multiple_of(2)
            && src.len() >= (h + N - 2) * src_stride + W + N - 1
            && dst.len() >= (h - 1) * dst_stride + W,
        "separable prediction window or destination too small"
    );
    let window = Window {
        src: src.as_ptr(),
        stride: src_stride,
    };
    let out = PutOut {
        dst: dst.as_mut_ptr(),
        stride: dst_stride,
    };
    let taps = (&T::TABLE[frac_x][..], &T::TABLE[frac_y][..]);
    // SAFETY: AVX2 is enabled; the window covers h + N - 1 rows of W + N -
    // 1 samples and the destination h rows of W (checked above); every
    // path reads rows and columns 0..h + N - 1 / 0..W + N - 1 of the
    // window (the centre ones for one direction) and writes the block.
    unsafe {
        if (frac_x, frac_y) == (0, 0) {
            for r in 0..h {
                core::ptr::copy_nonoverlapping(
                    window.at(r + N / 2 - 1, N / 2 - 1),
                    out.dst.add(r * dst_stride),
                    W,
                );
            }
        } else if N == TAPS {
            put_taps::<X, W, 4, _, SeparableRounding, TAP_CENTRE>(
                window,
                0,
                out,
                h,
                (frac_x, frac_y),
                taps,
            );
        } else {
            put_taps::<X, W, 2, _, SeparableRounding, SHORT_CENTRE>(
                window,
                0,
                out,
                h,
                (frac_x, frac_y),
                taps,
            );
        }
    }
}

/// AV1 prediction of a `W`x`h` block at compound precision (`prep`, the
/// module table's right column; module and `mc` contract).
///
/// # Safety
///
/// The CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn prep<F: Av1Family, const W: usize, X: WidePasses>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [i16],
    dst_stride: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
) {
    let taps = || (F::taps(W, frac_x), F::taps(h, frac_y));
    // SAFETY: AVX2 is enabled; the contract is the caller's.
    unsafe {
        prep_with::<W, F, X>(src, src_stride, dst, dst_stride, h, (frac_x, frac_y), taps);
    }
}

/// [`prep`] with the caller's taps per direction (`mc::Av1MixedFn`).
///
/// # Safety
///
/// The CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn prep_mixed<const W: usize, X: WidePasses>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [i16],
    dst_stride: usize,
    h: usize,
    fracs: (usize, usize),
    taps: TapPair<'_>,
) {
    // SAFETY: AVX2 is enabled; the contract is the caller's.
    unsafe { prep_with::<W, AnyTaps, X>(src, src_stride, dst, dst_stride, h, fracs, || taps) };
}

/// [`prep`] with taps `(h_taps, v_taps)`, as [`put_with`].
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn prep_with<'t, const W: usize, Z: OuterTaps, X: WidePasses>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [i16],
    dst_stride: usize,
    h: usize,
    (frac_x, frac_y): (usize, usize),
    taps: impl FnOnce() -> TapPair<'t>,
) {
    assert!(
        h > 0
            && h.is_multiple_of(2)
            && src.len() >= (h + TAPS - 2) * src_stride + W + TAPS - 1
            && dst.len() >= (h - 1) * dst_stride + W,
        "AV1 prediction window or destination too small"
    );
    let window = Window {
        src: src.as_ptr(),
        stride: src_stride,
    };
    let out = PrepOut {
        dst: dst.as_mut_ptr(),
        stride: dst_stride,
    };
    // SAFETY: as in `put_with`, with `i16` outputs.
    unsafe {
        if (frac_x, frac_y) == (0, 0) {
            copy_scaled::<W>(window, out, h);
        } else if Z::OUTER_ZERO {
            put_taps::<X, W, 3, _, Av1Rounding, TAP_CENTRE>(
                window,
                1,
                out,
                h,
                (frac_x, frac_y),
                av1_taps(taps()),
            );
        } else {
            put_taps::<X, W, 4, _, Av1Rounding, TAP_CENTRE>(
                window,
                0,
                out,
                h,
                (frac_x, frac_y),
                av1_taps(taps()),
            );
        }
    }
}

/// The `prep` of a whole-sample block: every sample `<< 4`.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn copy_scaled<const W: usize>(window: Window, out: PrepOut, h: usize) {
    for r in 0..h {
        for c0 in (0..W).step_by(LANES) {
            // SAFETY: row r + 3 from column c0 + 3 (`W.min(16)` samples) and
            // its outputs lie inside what `prep` checked.
            unsafe {
                let samples = load_pixels::<W>(window.at(r + TAP_CENTRE, c0 + TAP_CENTRE));
                let words = _mm256_slli_epi16::<PREP_COPY_SHIFT>(_mm256_cvtepu8_epi16(samples));
                let at = out.dst.add(r * out.stride + c0);
                match W {
                    4 => _mm_storel_epi64(at.cast(), _mm256_castsi256_si128(words)),
                    8 => _mm_storeu_si128(at.cast(), _mm256_castsi256_si128(words)),
                    _ => _mm256_storeu_si256(at.cast(), words),
                }
            }
        }
    }
}

/// A vector of one row's consecutive 16-bit results: 16 (`__m256i`, here)
/// or 32 (`__m512i`, `av1_avx512`).
pub(super) trait Words: Copy {
    /// Store the results clipped to bytes.
    ///
    /// # Safety
    ///
    /// `dst` must have one writable byte per result; the CPU must support
    /// the vector's ISA.
    unsafe fn store_bytes(self, dst: *mut u8);
    /// Store the results as they are.
    ///
    /// # Safety
    ///
    /// As [`Words::store_bytes`], one word per result.
    unsafe fn store_words(self, dst: *mut i16);
}

impl Words for __m256i {
    #[inline]
    unsafe fn store_bytes(self, dst: *mut u8) {
        // SAFETY: forwarded from the caller (AVX2 enabled, 16 bytes).
        unsafe { store_16(dst, _mm256_packus_epi16(self, self)) };
    }
    #[inline]
    unsafe fn store_words(self, dst: *mut i16) {
        // SAFETY: forwarded from the caller (AVX2 enabled, 16 words).
        unsafe { _mm256_storeu_si256(dst.cast(), self) };
    }
}

/// Where a pass's 16-bit results go: final 8-bit samples (`put`) or
/// compound-precision samples (`prep`).
pub(super) trait Sink: Copy {
    /// Compound precision: the `prep` roundings of the module table.
    const PREP: bool;
    /// A vector of consecutive results of row `r` from column `c`.
    ///
    /// # Safety
    ///
    /// The outputs must lie inside the destination the caller checked.
    unsafe fn wide<V: Words>(self, r: usize, c: usize, words: V);
    /// `N` (4 or 8) results of rows `r` (low lane) and `r + 1` (high lane).
    ///
    /// # Safety
    ///
    /// Both rows' `N` outputs must lie inside the checked destination.
    unsafe fn two<const N: usize>(self, r: usize, words: __m256i);
}

/// `put`: words clipped to bytes.
#[derive(Clone, Copy)]
pub(super) struct PutOut {
    dst: *mut u8,
    stride: usize,
}

impl Sink for PutOut {
    const PREP: bool = false;
    #[inline]
    unsafe fn wide<V: Words>(self, r: usize, c: usize, words: V) {
        // SAFETY: the vector's ISA is enabled in every caller; the outputs
        // are the caller's.
        unsafe { words.store_bytes(self.dst.add(r * self.stride + c)) };
    }
    #[inline]
    unsafe fn two<const N: usize>(self, r: usize, words: __m256i) {
        // SAFETY: as for `wide`.
        unsafe {
            store_two::<N>(
                self.dst.add(r * self.stride),
                self.stride,
                _mm256_packus_epi16(words, words),
            );
        }
    }
}

/// `prep`: words stored as they are.
#[derive(Clone, Copy)]
pub(super) struct PrepOut {
    dst: *mut i16,
    stride: usize,
}

impl Sink for PrepOut {
    const PREP: bool = true;
    #[inline]
    unsafe fn wide<V: Words>(self, r: usize, c: usize, words: V) {
        // SAFETY: as for `PutOut::wide`, in words.
        unsafe { words.store_words(self.dst.add(r * self.stride + c)) };
    }
    #[inline]
    unsafe fn two<const N: usize>(self, r: usize, words: __m256i) {
        // SAFETY: as for `wide`: N outputs of rows r and r + 1.
        unsafe {
            let (a, b) = (
                _mm256_castsi256_si128(words),
                _mm256_extracti128_si256::<1>(words),
            );
            let (first, second) = (
                self.dst.add(r * self.stride),
                self.dst.add((r + 1) * self.stride),
            );
            if N == 4 {
                _mm_storel_epi64(first.cast(), a);
                _mm_storel_epi64(second.cast(), b);
            } else {
                _mm_storeu_si128(first.cast(), a);
                _mm_storeu_si128(second.cast(), b);
            }
        }
    }
}

/// [`put`] with `P` tap pairs, the first tap `lead` samples into the
/// window.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn put_taps<
    X: WidePasses,
    const W: usize,
    const P: usize,
    S: Sink,
    R: Rounding,
    const C: usize,
>(
    window: Window,
    lead: usize,
    out: S,
    h: usize,
    (frac_x, frac_y): (usize, usize),
    (h_taps, v_taps): (&[i16], &[i16]),
) {
    // SAFETY: each path keeps to the window and destination `put` checked.
    unsafe {
        match (frac_x, frac_y, W <= HALF) {
            (_, 0, true) => horizontal_narrow::<W, P, S, R, C>(window, lead, out, h, h_taps),
            (_, 0, false) => X::horizontal::<W, P, S, R, C>(window, lead, out, h, h_taps),
            (0, _, true) => vertical_narrow::<W, P, S, R, C>(window, lead, out, h, v_taps),
            (0, _, false) => X::vertical::<W, P, S, R, C>(window, lead, out, h, v_taps),
            (_, _, true) => both_narrow::<W, P, S, R, C>(window, lead, out, h, (h_taps, v_taps)),
            (_, _, false) => X::both::<W, P, S, R, C>(window, lead, out, h, (h_taps, v_taps)),
        }
    }
}

/// Horizontal only, 4 or 8 wide: two rows per vector.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn horizontal_narrow<
    const W: usize,
    const P: usize,
    S: Sink,
    R: Rounding,
    const C: usize,
>(
    window: Window,
    lead: usize,
    out: S,
    h: usize,
    taps: &[i16],
) {
    let taps = byte_pairs::<P>(tap_pairs::<R, P>(taps, lead));
    for r in (0..h).step_by(2) {
        // SAFETY: rows r + 3 and r + 4 from column `lead` (see `put`).
        unsafe {
            let sum = two_rows::<P, W>(window.at(r + C, lead), window.at(r + 1 + C, lead), &taps);
            out.two::<W>(r, horizontal::<R, S>(sum));
        }
    }
}

/// Horizontal only, 16 or more wide: a row of 16 outputs per vector.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn horizontal_wide<const W: usize, const P: usize, S: Sink, R: Rounding, const C: usize>(
    window: Window,
    lead: usize,
    out: S,
    h: usize,
    taps: &[i16],
) {
    let taps = byte_pairs::<P>(tap_pairs::<R, P>(taps, lead));
    for r in 0..h {
        for c0 in (0..W).step_by(LANES) {
            // SAFETY: row r + 3, columns c0 + lead.. (see `put`).
            unsafe {
                let sum = row_16::<P>(window.at(r + C, c0 + lead), &taps);
                out.wide(r, c0, horizontal::<R, S>(sum));
            }
        }
    }
}

/// Vertical only, 4 or 8 wide: output rows `r` (low lane) and `r + 1`
/// (high lane) from byte-interleaved row pairs.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn vertical_narrow<const W: usize, const P: usize, S: Sink, R: Rounding, const C: usize>(
    window: Window,
    lead: usize,
    out: S,
    h: usize,
    taps: &[i16],
) {
    let taps = byte_pairs::<P>(tap_pairs::<R, P>(taps, lead));
    // SAFETY: rows lead.. at the centre column (see `put`).
    let load = |k: usize| unsafe { load_pixels::<W>(window.at(lead + k, C)) };
    // Rows r..r + 2P of the step (2P + 1 rows).
    let mut rows: [__m128i; 9] = [_mm_cvtsi32_si128(0); 9];
    for (k, row) in rows.iter_mut().enumerate().take(2 * P - 1) {
        *row = load(k);
    }
    for r in (0..h).step_by(2) {
        rows[2 * P - 1] = load(r + 2 * P - 1);
        rows[2 * P] = load(r + 2 * P);
        let mut sum = _mm256_set1_epi16(0);
        for (j, weight) in taps.iter().enumerate() {
            let pairs = _mm256_inserti128_si256::<1>(
                _mm256_castsi128_si256(_mm_unpacklo_epi8(rows[2 * j], rows[2 * j + 1])),
                _mm_unpacklo_epi8(rows[2 * j + 1], rows[2 * j + 2]),
            );
            sum = _mm256_add_epi16(sum, _mm256_maddubs_epi16(pairs, *weight));
        }
        let words = round(sum, if S::PREP { ROUND_2 } else { ROUND_6 });
        // SAFETY: output rows r and r + 1 (see `put`).
        unsafe { out.two::<W>(r, words) };
        slide(&mut rows, 2, 2 * P - 1);
    }
}

/// Vertical only, 16 or more wide: a row of 16 outputs per vector, from
/// byte-interleaved row pairs (low lane: outputs 0..8, high: 8..16).
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn vertical_wide<const W: usize, const P: usize, S: Sink, R: Rounding, const C: usize>(
    window: Window,
    lead: usize,
    out: S,
    h: usize,
    taps: &[i16],
) {
    let taps = byte_pairs::<P>(tap_pairs::<R, P>(taps, lead));
    for c0 in (0..W).step_by(LANES) {
        // SAFETY: rows lead.. at columns c0 + 3.. (see `put`).
        let load = |k: usize| unsafe { load_pixels::<LANES>(window.at(lead + k, c0 + C)) };
        let mut rows: [__m128i; 8] = [_mm_cvtsi32_si128(0); 8];
        for (k, row) in rows.iter_mut().enumerate().take(2 * P - 1) {
            *row = load(k);
        }
        for r in 0..h {
            rows[2 * P - 1] = load(r + 2 * P - 1);
            let mut sum = _mm256_set1_epi16(0);
            for (j, weight) in taps.iter().enumerate() {
                let (a, b) = (rows[2 * j], rows[2 * j + 1]);
                let pairs = _mm256_inserti128_si256::<1>(
                    _mm256_castsi128_si256(_mm_unpacklo_epi8(a, b)),
                    _mm_unpackhi_epi8(a, b),
                );
                sum = _mm256_add_epi16(sum, _mm256_maddubs_epi16(pairs, *weight));
            }
            // The byte pairs put outputs 0..8 in the low lane and 8..16 in
            // the high one: the order `wide` takes.
            let words = round(sum, if S::PREP { ROUND_2 } else { ROUND_6 });
            // SAFETY: output row r, columns c0..c0 + 16 (see `put`).
            unsafe { out.wide(r, c0, words) };
            slide(&mut rows, 1, 2 * P - 1);
        }
    }
}

/// Both directions, 4 or 8 wide. Vector `k` holds the rounded horizontal
/// rows `k` (low lane) and `k + 1` (high lane); the even vectors are
/// filtered, the odd ones assembled from their neighbours' lanes.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn both_narrow<const W: usize, const P: usize, S: Sink, R: Rounding, const C: usize>(
    window: Window,
    lead: usize,
    out: S,
    h: usize,
    (h_taps, v_taps): (&[i16], &[i16]),
) {
    let h_taps = byte_pairs::<P>(tap_pairs::<R, P>(h_taps, lead));
    let v_taps = word_pairs::<P>(tap_pairs::<R, P>(v_taps, lead));
    // The window's last row the vertical taps reach.
    let last = h + 2 * P - 2;
    // Rows k and k + 1 (k + 1 clamped to the window: the last step's high
    // lane is never used).
    let pair = |k: usize| {
        // SAFETY: rows lead + k and lead + min(k + 1, last) from column
        // `lead` (see `put`).
        let sum = unsafe {
            two_rows::<P, W>(
                window.at(lead + k, lead),
                window.at(lead + (k + 1).min(last), lead),
                &h_taps,
            )
        };
        first::<R>(sum)
    };
    // even[j] = vector r + 2j; `next` = vector r + 2P.
    let mut even: [__m256i; P] = core::array::from_fn(|j| pair(2 * j));
    for r in (0..h).step_by(2) {
        let next = pair(r + 2 * P);
        let odd: [__m256i; P] = core::array::from_fn(|j| {
            let following = if j + 1 < P { even[j + 1] } else { next };
            _mm256_permute2x128_si256::<0x21>(even[j], following)
        });
        let low = core::array::from_fn(|j| _mm256_unpacklo_epi16(even[j], odd[j]));
        let high = core::array::from_fn(|j| _mm256_unpackhi_epi16(even[j], odd[j]));
        let words = vertical_words::<R, P>(&low, &high, &v_taps, S::PREP);
        // SAFETY: output rows r and r + 1 (see `put`).
        unsafe { out.two::<W>(r, words) };
        even = core::array::from_fn(|j| if j + 1 < P { even[j + 1] } else { next });
    }
}

/// Both directions, 16 or more wide: rounded horizontal rows of 16
/// outputs, interleaved in pairs once each into an even window (rows r,
/// r+1; r+2, r+3; ...) and an odd one (r+1, r+2; ...), giving two output
/// rows per step.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn both_wide<const W: usize, const P: usize, S: Sink, R: Rounding, const C: usize>(
    window: Window,
    lead: usize,
    out: S,
    h: usize,
    (h_taps, v_taps): (&[i16], &[i16]),
) {
    let h_taps = byte_pairs::<P>(tap_pairs::<R, P>(h_taps, lead));
    let v_taps = word_pairs::<P>(tap_pairs::<R, P>(v_taps, lead));
    for c0 in (0..W).step_by(LANES) {
        // SAFETY: row lead + k, columns c0 + lead.. (see `put`).
        let row = |k: usize| {
            // SAFETY: row lead + k, columns c0 + lead.. (see `put`).
            first::<R>(unsafe { row_16::<P>(window.at(lead + k, c0 + lead), &h_taps) })
        };
        let interleave =
            |a: __m256i, b: __m256i| (_mm256_unpacklo_epi16(a, b), _mm256_unpackhi_epi16(a, b));
        // Rows 0..2P-1, interleaved: even pairs (0,1), (2,3), ...; odd
        // pairs (1,2), (3,4), ...; the last of each is made in the loop.
        let zero = _mm256_set1_epi16(0);
        let mut rows = [zero; 8];
        for (k, slot) in rows.iter_mut().enumerate().take(2 * P - 1) {
            *slot = row(k);
        }
        let mut even: [(__m256i, __m256i); P] = [(zero, zero); P];
        let mut odd = even;
        for j in 0..P - 1 {
            even[j] = interleave(rows[2 * j], rows[2 * j + 1]);
            odd[j] = interleave(rows[2 * j + 1], rows[2 * j + 2]);
        }
        let mut previous = rows[2 * P - 2];
        for r in (0..h).step_by(2) {
            let (a, b) = (row(r + 2 * P - 1), row(r + 2 * P));
            even[P - 1] = interleave(previous, a);
            odd[P - 1] = interleave(a, b);
            previous = b;
            for (k, set) in [&even, &odd].into_iter().enumerate() {
                let low = core::array::from_fn(|j| set[j].0);
                let high = core::array::from_fn(|j| set[j].1);
                let words = vertical_words::<R, P>(&low, &high, &v_taps, S::PREP);
                // SAFETY: output row r + k, columns c0..c0 + 16 (see `put`).
                unsafe { out.wide(r + k, c0, words) };
            }
            even = core::array::from_fn(|j| if j + 1 < P { even[j + 1] } else { even[j] });
            odd = core::array::from_fn(|j| if j + 1 < P { odd[j + 1] } else { odd[j] });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        HEVC_CHROMA, HEVC_LUMA, REGULAR_4, REGULAR_8, SHARP_8, SMOOTH_4, SMOOTH_8, VVC_AFFINE_LUMA,
        VVC_CHROMA, VVC_LUMA,
    };

    /// Every HEVC/VVC tap fits a signed byte, and every byte pair's and
    /// every whole filter's sums over 8-bit samples fit i16 (the exactness
    /// of `SeparableRounding`'s unhalved `vpmaddubsw` sums).
    #[test]
    fn separable_sums_fit_i16() {
        let tables: [&[i16]; 5] = [
            HEVC_LUMA.as_flattened(),
            VVC_LUMA.as_flattened(),
            VVC_AFFINE_LUMA.as_flattened(),
            HEVC_CHROMA.as_flattened(),
            VVC_CHROMA.as_flattened(),
        ];
        for (table, n) in tables.into_iter().zip([8, 8, 8, 4, 4]) {
            for taps in table.chunks(n) {
                assert!(taps.iter().all(|&t| i8::try_from(t).is_ok()));
                let fits = |set: &[i16]| {
                    let pos: i32 = set.iter().filter(|&&t| t > 0).map(|&t| i32::from(t)).sum();
                    let neg: i32 = set.iter().filter(|&&t| t < 0).map(|&t| i32::from(t)).sum();
                    pos * 255 <= i32::from(i16::MAX) && neg * 255 >= i32::from(i16::MIN)
                };
                assert!(taps.chunks(2).all(fits) && fits(taps));
            }
        }
    }

    #[test]
    fn halved_sums_fit_i16() {
        for table in [&REGULAR_4, &REGULAR_8, &SHARP_8, &SMOOTH_4, &SMOOTH_8] {
            for taps in table {
                let half: Vec<i32> = taps.iter().map(|&t| i32::from(t / 2)).collect();
                assert!(taps.iter().all(|t| t % 2 == 0));
                for pair in half.chunks(2).chain(half[1..7].chunks(2)) {
                    let pos: i32 = pair.iter().filter(|&&t| t > 0).sum();
                    let neg: i32 = pair.iter().filter(|&&t| t < 0).sum();
                    assert!(pos * 255 <= i32::from(i16::MAX) && neg * 255 >= i32::from(i16::MIN));
                }
                let pos: i32 = half.iter().filter(|&&t| t > 0).sum();
                let neg: i32 = half.iter().filter(|&&t| t < 0).sum();
                assert!(pos * 255 <= i32::from(i16::MAX) && neg * 255 >= i32::from(i16::MIN));
            }
        }
    }
}
