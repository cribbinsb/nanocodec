//! The dependent-quantisation search's path shuffles in WebAssembly SIMD
//! (`i8x16.swizzle`): 16 bytes (four positions of the four paths) per
//! shuffle; an index past 15, as [`super::lanes::ZERO`], writes zero.
use core::arch::wasm32::{u8x16_swizzle, v128_load, v128_store};

use super::lanes::{LANES, Permute};
use super::{VVC_DQ_GROUP, VvcDqBlock, VvcDqRates, VvcDqScratch};

/// Bytes of one per-position, per-path array.
const BYTES: usize = VVC_DQ_GROUP * LANES;

/// `i8x16.swizzle`.
struct Simd128;

impl Permute for Simd128 {
    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn permute(source: &[u8; BYTES], select: &[u8; 16]) -> [u8; BYTES] {
        let mut out = [0u8; BYTES];
        // SAFETY: SIMD128 is enabled for this build; every load and store
        // is of 16 bytes inside the 64-byte arrays.
        unsafe {
            let select = v128_load(select.as_ptr().cast());
            for (chunk, from) in out
                .as_chunks_mut::<16>()
                .0
                .iter_mut()
                .zip(source.as_chunks::<16>().0)
            {
                let bytes = v128_load(from.as_ptr().cast());
                v128_store(chunk.as_mut_ptr().cast(), u8x16_swizzle(bytes, select));
            }
        }
        out
    }
}

/// The SIMD128 search.
pub(super) fn search(
    block: &VvcDqBlock<'_>,
    rates: &VvcDqRates,
    scratch: &mut VvcDqScratch,
    levels: &mut [u16],
) -> Option<i64> {
    super::lanes::search::<Simd128>(block, rates, scratch, levels)
}
