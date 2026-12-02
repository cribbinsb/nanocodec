//! The dependent-quantisation search's path shuffles on `AArch64` (`tbl`):
//! 16 bytes (four positions of the four paths) per shuffle; an index past
//! the table, as [`super::lanes::ZERO`], writes zero.
use core::arch::aarch64::{vld1q_u8, vqtbl1q_u8, vst1q_u8};

use super::lanes::{LANES, Permute};
use super::{VVC_DQ_GROUP, VvcDqBlock, VvcDqRates, VvcDqScratch};

/// Bytes of one per-position, per-path array.
const BYTES: usize = VVC_DQ_GROUP * LANES;

/// `tbl`.
struct Neon;

impl Permute for Neon {
    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn permute(source: &[u8; BYTES], select: &[u8; 16]) -> [u8; BYTES] {
        let mut out = [0u8; BYTES];
        // SAFETY: NEON is part of AArch64; every load and store is of 16
        // bytes inside the 64-byte arrays.
        unsafe {
            let select = vld1q_u8(select.as_ptr());
            for (chunk, from) in out
                .as_chunks_mut::<16>()
                .0
                .iter_mut()
                .zip(source.as_chunks::<16>().0)
            {
                vst1q_u8(
                    chunk.as_mut_ptr(),
                    vqtbl1q_u8(vld1q_u8(from.as_ptr()), select),
                );
            }
        }
        out
    }
}

/// The NEON search.
///
/// # Safety
///
/// NEON must be available (it is on every `AArch64` target we build).
#[target_feature(enable = "neon")]
pub(super) unsafe fn search(
    block: &VvcDqBlock<'_>,
    rates: &VvcDqRates,
    scratch: &mut VvcDqScratch,
    levels: &mut [u16],
) -> Option<i64> {
    super::lanes::search::<Neon>(block, rates, scratch, levels)
}
