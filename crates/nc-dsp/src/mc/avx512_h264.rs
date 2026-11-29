//! H.264 16×16 central half-pel interpolation on Ice Lake.
//! The two-row six-tap schedule extends the libavc-based AVX2 narrow path.
//! Byte gathers follow dav1d's AVX-512 interpolation (see `THIRD_PARTY.md`).
//!
//! Each horizontal sum is in −2,550..=10,710 for byte inputs. The six
//! vertical word products accumulate in dwords before the final rounding.

use core::arch::x86_64::{
    __m128i, __m256i, __m512i, _mm_avg_epu8, _mm_loadu_si128, _mm_setzero_si128, _mm_shuffle_epi32,
    _mm_storeu_si128, _mm_unpackhi_epi8, _mm_unpacklo_epi8, _mm256_castsi256_si128,
    _mm256_cvtusepi16_epi8, _mm256_extracti128_si256, _mm256_maskz_loadu_epi8, _mm256_max_epi16,
    _mm256_mulhrs_epi16, _mm256_set_m128i, _mm256_set1_epi16, _mm256_setzero_si256,
    _mm256_unpackhi_epi16, _mm256_unpacklo_epi16, _mm512_add_epi16, _mm512_castsi256_si512,
    _mm512_castsi512_si256, _mm512_cvtusepi16_epi8, _mm512_cvtusepi32_epi8, _mm512_dpwssds_epi32,
    _mm512_extracti64x4_epi64, _mm512_inserti64x4, _mm512_loadu_si512, _mm512_maddubs_epi16,
    _mm512_max_epi16, _mm512_max_epi32, _mm512_mulhrs_epi16, _mm512_permutexvar_epi8,
    _mm512_set1_epi16, _mm512_set1_epi32, _mm512_setzero_si512, _mm512_srai_epi32,
};

use super::{H264_LUMA_PHASE_CAP, H264_LUMA_SHAPES, H264_TAPS, McFns, h264_slot};

const WIDTH: usize = 16;
const HEIGHT: usize = 16;
const EXTRA_TAPS: usize = H264_TAPS.len() - 1;
const SPAN: usize = WIDTH + EXTRA_TAPS;

pub(super) fn install(table: &mut McFns) {
    if let Some(phases) = &mut table.h264_phases {
        let shape = H264_LUMA_SHAPES
            .iter()
            .position(|&size| size == (WIDTH, HEIGHT))
            .expect("16×16 H.264 phase slots");
        for (fx, fy, kernel) in [
            (2, 1, predict::<2, 1> as super::ConvolveFn),
            (2, 2, predict::<2, 2>),
            (2, 3, predict::<2, 3>),
            (1, 2, predict::<1, 2>),
            (3, 2, predict::<3, 2>),
        ] {
            phases.luma[shape][h264_slot(fx, fy, H264_LUMA_PHASE_CAP)] = kernel;
        }
    }
}

const fn byte_pair(pair: usize) -> i16 {
    i16::from_le_bytes([H264_TAPS[2 * pair] as u8, H264_TAPS[2 * pair + 1] as u8])
}

const fn word_pair(pair: usize) -> i32 {
    (H264_TAPS[2 * pair] as i32 & 0xffff) | ((H264_TAPS[2 * pair + 1] as i32) << 16)
}

const fn indices(pair: usize) -> [u8; 64] {
    let mut output = [0; 64];
    let mut i = 0;
    while i < output.len() {
        let word = i / 2;
        output[i] = (32 * (word / WIDTH) + word % WIDTH + 2 * pair + i % 2) as u8;
        i += 1;
    }
    output
}

static GATHERS: [[u8; 64]; 3] = [indices(0), indices(1), indices(2)];

#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vbmi")]
#[inline]
unsafe fn horizontal(first: *const u8, second: *const u8) -> (__m256i, __m256i) {
    let mask = (1u32 << SPAN) - 1;
    // SAFETY: both pointers cover the exactly masked six-tap row span.
    unsafe {
        let data = _mm512_inserti64x4::<1>(
            _mm512_castsi256_si512(_mm256_maskz_loadu_epi8(mask, first.cast())),
            _mm256_maskz_loadu_epi8(mask, second.cast()),
        );
        let a = _mm512_loadu_si512(GATHERS[0].as_ptr().cast());
        let b = _mm512_loadu_si512(GATHERS[1].as_ptr().cast());
        let c = _mm512_loadu_si512(GATHERS[2].as_ptr().cast());
        let s0 = _mm512_maddubs_epi16(
            _mm512_permutexvar_epi8(a, data),
            _mm512_set1_epi16(byte_pair(0)),
        );
        let s1 = _mm512_maddubs_epi16(
            _mm512_permutexvar_epi8(b, data),
            _mm512_set1_epi16(byte_pair(1)),
        );
        let s2 = _mm512_maddubs_epi16(
            _mm512_permutexvar_epi8(c, data),
            _mm512_set1_epi16(byte_pair(2)),
        );
        let sum = _mm512_add_epi16(_mm512_add_epi16(s0, s1), s2);
        (
            _mm512_castsi512_si256(sum),
            _mm512_extracti64x4_epi64::<1>(sum),
        )
    }
}

#[target_feature(enable = "avx2,avx512f,avx512bw")]
#[inline]
fn adjacent(a: __m256i, b: __m256i) -> __m512i {
    let low = _mm256_unpacklo_epi16(a, b);
    let high = _mm256_unpackhi_epi16(a, b);
    _mm512_inserti64x4::<1>(_mm512_castsi256_si512(low), high)
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vnni")]
#[inline]
fn vertical(a: __m512i, b: __m512i, c: __m512i) -> __m128i {
    let sum = _mm512_dpwssds_epi32(_mm512_set1_epi32(512), a, _mm512_set1_epi32(word_pair(0)));
    let sum = _mm512_dpwssds_epi32(sum, b, _mm512_set1_epi32(word_pair(1)));
    let sum = _mm512_dpwssds_epi32(sum, c, _mm512_set1_epi32(word_pair(2)));
    let pixels = _mm512_cvtusepi32_epi8(_mm512_max_epi32(
        _mm512_srai_epi32::<10>(sum),
        _mm512_setzero_si512(),
    ));
    _mm_shuffle_epi32::<0xd8>(pixels)
}

/// One tap pair for each of two consecutive output rows.
#[target_feature(enable = "avx2,avx512f,avx512bw")]
#[inline]
fn byte_adjacent(a: __m128i, b: __m128i, c: __m128i) -> __m512i {
    let first = _mm256_set_m128i(_mm_unpackhi_epi8(a, b), _mm_unpacklo_epi8(a, b));
    let second = _mm256_set_m128i(_mm_unpackhi_epi8(b, c), _mm_unpacklo_epi8(b, c));
    _mm512_inserti64x4::<1>(_mm512_castsi256_si512(first), second)
}

/// Six-tap vertical half pels directly from the source bytes, two rows at once.
#[target_feature(enable = "avx2,avx512f,avx512bw")]
#[inline]
fn vertical_bytes(a: __m512i, b: __m512i, c: __m512i) -> (__m128i, __m128i) {
    let a = _mm512_maddubs_epi16(a, _mm512_set1_epi16(byte_pair(0)));
    let b = _mm512_maddubs_epi16(b, _mm512_set1_epi16(byte_pair(1)));
    let c = _mm512_maddubs_epi16(c, _mm512_set1_epi16(byte_pair(2)));
    let sum = _mm512_add_epi16(_mm512_add_epi16(a, b), c);
    let words = _mm512_mulhrs_epi16(sum, _mm512_set1_epi16(1024));
    let bytes = _mm512_cvtusepi16_epi8(_mm512_max_epi16(words, _mm512_setzero_si512()));
    (
        _mm256_castsi256_si128(bytes),
        _mm256_extracti128_si256::<1>(bytes),
    )
}

/// The centre half pel and the four neighbouring quarter pels.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
unsafe fn predict<const FX: usize, const FY: usize>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    height: usize,
    fx: usize,
    fy: usize,
) {
    debug_assert_eq!((height, fx, fy), (HEIGHT, FX, FY));
    super::generic::check_h264_window(
        src,
        src_stride,
        dst,
        dst_stride,
        (WIDTH, HEIGHT, EXTRA_TAPS),
    );
    let output = dst.as_mut_ptr();
    // SAFETY: the checked footprint covers the six taps and every full-width
    // store. The last pair repeats the final source row instead of reading past it.
    unsafe {
        let row = |y| src.as_ptr().add(y * src_stride);
        let (r0, r1) = horizontal(row(0), row(1));
        let (mut r2, mut r3) = horizontal(row(2), row(3));
        let (mut r4, mut r5) = horizontal(row(4), row(5));
        let mut p0 = adjacent(r0, r1);
        let mut p1 = adjacent(r1, r2);
        let mut p2 = adjacent(r2, r3);
        let mut p3 = adjacent(r3, r4);
        let mut p4 = adjacent(r4, r5);
        let source_byte_row = |y| _mm_loadu_si128(row(y).add(2 + FX / 2).cast());
        let (mut q0, mut q1, mut raw) = if FX == 2 {
            (
                _mm512_setzero_si512(),
                _mm512_setzero_si512(),
                _mm_setzero_si128(),
            )
        } else {
            let centre = source_byte_row(2);
            let end = source_byte_row(4);
            (
                byte_adjacent(source_byte_row(0), source_byte_row(1), centre),
                byte_adjacent(centre, source_byte_row(3), end),
                end,
            )
        };
        for y in (0..HEIGHT).step_by(2) {
            let last = (y + 7).min(HEIGHT + EXTRA_TAPS - 1);
            let (r6, r7) = horizontal(row(y + 6), row(last));
            let p5 = adjacent(r5, r6);
            let out = output.add(y * dst_stride);
            let mut a = vertical(p0, p2, p4);
            let mut b = vertical(p1, p3, p5);
            if FY != 2 {
                let (h0, h1) = if FY == 1 { (r2, r3) } else { (r3, r4) };
                let rounded = |row| {
                    let words = _mm256_mulhrs_epi16(row, _mm256_set1_epi16(1024));
                    _mm256_cvtusepi16_epi8(_mm256_max_epi16(words, _mm256_setzero_si256()))
                };
                a = _mm_avg_epu8(a, rounded(h0));
                b = _mm_avg_epu8(b, rounded(h1));
            } else if FX != 2 {
                let end = source_byte_row(y + 6);
                let q2 = byte_adjacent(raw, source_byte_row(y + 5), end);
                let (va, vb) = vertical_bytes(q0, q1, q2);
                (q0, q1, raw) = (q1, q2, end);
                a = _mm_avg_epu8(a, va);
                b = _mm_avg_epu8(b, vb);
            }
            _mm_storeu_si128(out.cast(), a);
            _mm_storeu_si128(out.add(dst_stride).cast(), b);
            [p0, p1, p2, p3, p4] = [p2, p3, p4, p5, adjacent(r6, r7)];
            (r2, r3, r4, r5) = (r4, r5, r6, r7);
        }
    }
}
