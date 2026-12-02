//! AVX2 shuffles eight positions of four paths at a time. Both halves of
//! each YMM register use the same four-position selection mask.
use core::arch::x86_64::{
    _mm_loadu_si128, _mm256_broadcastsi128_si256, _mm256_loadu_si256, _mm256_shuffle_epi8,
    _mm256_storeu_si256,
};

use super::lanes::{LANES, Permute};
use super::{VVC_DQ_GROUP, VvcDqBlock, VvcDqRates, VvcDqScratch};

/// Bytes of one per-position, per-path array.
const BYTES: usize = VVC_DQ_GROUP * LANES;

/// `pshufb`.
struct Avx2;

impl Permute for Avx2 {
    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn permute(source: &[u8; BYTES], select: &[u8; 16]) -> [u8; BYTES] {
        let mut out = [0u8; BYTES];
        // SAFETY: the kernel below runs with AVX2 enabled (its caller
        // checked the CPU); the mask has 16 bytes and the data chunks have 32.
        unsafe {
            let mask = _mm256_broadcastsi128_si256(_mm_loadu_si128(select.as_ptr().cast()));
            for (dst, src) in out
                .as_chunks_mut::<32>()
                .0
                .iter_mut()
                .zip(source.as_chunks::<32>().0)
            {
                let bytes = _mm256_loadu_si256(src.as_ptr().cast());
                _mm256_storeu_si256(dst.as_mut_ptr().cast(), _mm256_shuffle_epi8(bytes, mask));
            }
        }
        out
    }
}

/// The AVX2 search.
///
/// # Safety
///
/// The CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn search(
    block: &VvcDqBlock<'_>,
    rates: &VvcDqRates,
    scratch: &mut VvcDqScratch,
    levels: &mut [u16],
) -> Option<i64> {
    super::lanes::search::<Avx2>(block, rates, scratch, levels)
}
