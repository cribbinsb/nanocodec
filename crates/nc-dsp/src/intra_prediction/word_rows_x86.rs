//! Shared grouped rows for AV1 word prediction. The narrow layouts follow
//! dav1d 1.5.4's word intra predictors (BSD-2-Clause, see `THIRD_PARTY.md`).

use core::arch::x86_64::{
    __m256i, __m512i, _mm_loadu_si128, _mm_srli_si128, _mm_storel_epi64, _mm_storeu_si128,
    _mm256_broadcastsi128_si256, _mm256_castsi256_si128, _mm256_extracti128_si256,
    _mm256_loadu_si256, _mm256_set1_epi16, _mm256_set1_epi32, _mm256_set1_epi64x,
    _mm256_shuffle_epi8, _mm256_storeu_si256, _mm512_broadcast_i32x4, _mm512_broadcast_i64x4,
    _mm512_castsi512_si256, _mm512_extracti32x4_epi32, _mm512_extracti64x4_epi64,
    _mm512_loadu_si512, _mm512_set1_epi16, _mm512_set1_epi32, _mm512_set1_epi64,
    _mm512_shuffle_epi8, _mm512_storeu_si512,
};

const fn left_order<const WIDTH: usize, const BYTES: usize>() -> [u8; BYTES] {
    let mut order = [0; BYTES];
    let mut byte = 0;
    while byte < BYTES {
        order[byte] = ((byte / (2 * WIDTH)) * 2 + byte % 2) as u8;
        byte += 1;
    }
    order
}

#[target_feature(enable = "avx2")]
#[inline]
pub(super) unsafe fn above_avx2<const WIDTH: usize>(p: *const u16) -> __m256i {
    // SAFETY: the caller supplies a complete row of WIDTH samples.
    unsafe {
        match WIDTH {
            4 => _mm256_set1_epi64x(p.cast::<i64>().read_unaligned()),
            8 => _mm256_broadcastsi128_si256(_mm_loadu_si128(p.cast())),
            _ => _mm256_loadu_si256(p.cast()),
        }
    }
}

#[target_feature(enable = "avx2")]
#[inline]
pub(super) unsafe fn left_avx2<const WIDTH: usize>(p: *const u16) -> __m256i {
    // SAFETY: the caller supplies one sample per grouped row.
    unsafe {
        let order = const { left_order::<WIDTH, 32>() };
        let order = _mm256_loadu_si256(order.as_ptr().cast());
        match WIDTH {
            4 => _mm256_shuffle_epi8(_mm256_set1_epi64x(p.cast::<i64>().read_unaligned()), order),
            8 => _mm256_shuffle_epi8(_mm256_set1_epi32(p.cast::<i32>().read_unaligned()), order),
            _ => _mm256_set1_epi16(*p as i16),
        }
    }
}

#[target_feature(enable = "avx2")]
#[inline]
pub(super) unsafe fn store_avx2<const WIDTH: usize>(dst: *mut u16, stride: usize, value: __m256i) {
    // SAFETY: dst covers the full grouped rows, or sixteen samples of a wide row.
    unsafe {
        match WIDTH {
            4 => {
                let lo = _mm256_castsi256_si128(value);
                let hi = _mm256_extracti128_si256::<1>(value);
                _mm_storel_epi64(dst.cast(), lo);
                _mm_storel_epi64(dst.add(stride).cast(), _mm_srli_si128::<8>(lo));
                _mm_storel_epi64(dst.add(2 * stride).cast(), hi);
                _mm_storel_epi64(dst.add(3 * stride).cast(), _mm_srli_si128::<8>(hi));
            }
            8 => {
                _mm_storeu_si128(dst.cast(), _mm256_castsi256_si128(value));
                _mm_storeu_si128(dst.add(stride).cast(), _mm256_extracti128_si256::<1>(value));
            }
            _ => _mm256_storeu_si256(dst.cast(), value),
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw")]
#[inline]
pub(super) unsafe fn above_icl<const WIDTH: usize>(p: *const u16) -> __m512i {
    // SAFETY: the caller supplies a complete row of WIDTH samples.
    unsafe {
        match WIDTH {
            4 => _mm512_set1_epi64(p.cast::<i64>().read_unaligned()),
            8 => _mm512_broadcast_i32x4(_mm_loadu_si128(p.cast())),
            16 => _mm512_broadcast_i64x4(_mm256_loadu_si256(p.cast())),
            _ => _mm512_loadu_si512(p.cast()),
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw")]
#[inline]
pub(super) unsafe fn left_icl<const WIDTH: usize>(p: *const u16) -> __m512i {
    // SAFETY: the caller supplies one sample per grouped row.
    unsafe {
        let raw = match WIDTH {
            4 => _mm512_broadcast_i32x4(_mm_loadu_si128(p.cast())),
            8 => _mm512_set1_epi64(p.cast::<i64>().read_unaligned()),
            16 => _mm512_set1_epi32(p.cast::<i32>().read_unaligned()),
            _ => _mm512_set1_epi16(*p as i16),
        };
        if WIDTH < 32 {
            let order = const { left_order::<WIDTH, 64>() };
            _mm512_shuffle_epi8(raw, _mm512_loadu_si512(order.as_ptr().cast()))
        } else {
            raw
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw")]
#[inline]
pub(super) unsafe fn store_icl<const WIDTH: usize>(dst: *mut u16, stride: usize, value: __m512i) {
    // SAFETY: dst covers the full grouped rows, or 32 samples of a wide row.
    unsafe {
        match WIDTH {
            4 => {
                let a = _mm512_extracti32x4_epi32::<0>(value);
                let b = _mm512_extracti32x4_epi32::<1>(value);
                let c = _mm512_extracti32x4_epi32::<2>(value);
                let d = _mm512_extracti32x4_epi32::<3>(value);
                _mm_storel_epi64(dst.cast(), a);
                _mm_storel_epi64(dst.add(stride).cast(), _mm_srli_si128::<8>(a));
                _mm_storel_epi64(dst.add(2 * stride).cast(), b);
                _mm_storel_epi64(dst.add(3 * stride).cast(), _mm_srli_si128::<8>(b));
                _mm_storel_epi64(dst.add(4 * stride).cast(), c);
                _mm_storel_epi64(dst.add(5 * stride).cast(), _mm_srli_si128::<8>(c));
                _mm_storel_epi64(dst.add(6 * stride).cast(), d);
                _mm_storel_epi64(dst.add(7 * stride).cast(), _mm_srli_si128::<8>(d));
            }
            8 => {
                _mm_storeu_si128(dst.cast(), _mm512_extracti32x4_epi32::<0>(value));
                _mm_storeu_si128(
                    dst.add(stride).cast(),
                    _mm512_extracti32x4_epi32::<1>(value),
                );
                _mm_storeu_si128(
                    dst.add(2 * stride).cast(),
                    _mm512_extracti32x4_epi32::<2>(value),
                );
                _mm_storeu_si128(
                    dst.add(3 * stride).cast(),
                    _mm512_extracti32x4_epi32::<3>(value),
                );
            }
            16 => {
                _mm256_storeu_si256(dst.cast(), _mm512_castsi512_si256(value));
                _mm256_storeu_si256(
                    dst.add(stride).cast(),
                    _mm512_extracti64x4_epi64::<1>(value),
                );
            }
            _ => _mm512_storeu_si512(dst.cast(), value),
        }
    }
}
