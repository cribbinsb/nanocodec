//! Whole-cache-line border stores. Preserve AVX2's streaming policy and
//! caller-owned fence; only the aligned body is non-temporal.
use core::arch::x86_64::{_mm512_loadu_si512, _mm512_set1_epi8, _mm512_stream_si512};
const LINE: usize = 64;

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
pub(super) unsafe fn fill(dst: &mut [u8], value: u8) {
    let head = dst.as_ptr().align_offset(LINE).min(dst.len());
    let end = head + (dst.len() - head) / LINE * LINE;
    dst[..head].fill(value);
    dst[end..].fill(value);
    let value = _mm512_set1_epi8(value as i8);
    for row in dst[head..end].as_chunks_mut::<LINE>().0 {
        // SAFETY: complete, 64-byte aligned writable cache line.
        unsafe {
            _mm512_stream_si512(row.as_mut_ptr().cast(), value);
        }
    }
}
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
pub(super) unsafe fn copy(dst: &mut [u8], src: &[u8]) {
    assert_eq!(dst.len(), src.len());
    let head = dst.as_ptr().align_offset(LINE).min(dst.len());
    let end = head + (dst.len() - head) / LINE * LINE;
    dst[..head].copy_from_slice(&src[..head]);
    dst[end..].copy_from_slice(&src[end..]);
    for (out, input) in dst[head..end]
        .as_chunks_mut::<LINE>()
        .0
        .iter_mut()
        .zip(src[head..end].as_chunks::<LINE>().0)
    {
        // SAFETY: complete input line; output line is 64-byte aligned.
        unsafe {
            _mm512_stream_si512(
                out.as_mut_ptr().cast(),
                _mm512_loadu_si512(input.as_ptr().cast()),
            );
        }
    }
}
