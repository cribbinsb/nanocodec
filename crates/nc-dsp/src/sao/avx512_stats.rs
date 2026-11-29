//! Edge statistics for wide byte rows on the Ice Lake tier. Each category
//! mask selects negative-one weights for unsigned-byte dot products. The
//! difference between the two accumulated sums gives the signed error.

use super::{Rect, SaoStats};
use core::arch::x86_64::{
    _mm512_cmplt_epu8_mask, _mm512_dpbusd_epi32, _mm512_maskz_loadu_epi8, _mm512_movm_epi8,
    _mm512_reduce_add_epi32, _mm512_setzero_si512,
};

/// Bound the magnitude of each source or reconstruction sum in i32.
pub(super) const MAX_ROWS: usize = i32::MAX as usize / (64 * u8::MAX as usize);

/// Collect up to 64 adjacent samples with a single fault-suppressing load
/// per row and per neighbour. The dispatcher checks the active footprint.
#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vpopcntdq,avx512vnni,popcnt")]
pub(super) unsafe fn stats(
    src: &[u8],
    src_stride: usize,
    rec: &[u8],
    rec_stride: usize,
    (a, b): (isize, isize),
    rect: Rect,
) -> SaoStats {
    let width = rect.x1 - rect.x0;
    let valid = u64::MAX >> (64 - width);
    let zero = _mm512_setzero_si512();
    let mut source_sums = [zero; 4];
    let mut recon_sums = [zero; 4];
    let mut counts = [0_i64; 4];
    // SAFETY: dispatch validated the two source planes and the neighbour
    // windows. Only the rectangle's active columns are loaded, even when
    // a trailing sample lies at a page boundary. Inactive lanes are flat.
    unsafe {
        for y in (rect.y0..rect.y1).step_by(rect.row_step) {
            let center = rec.as_ptr().add(y * rec_stride + rect.x0);
            let source = src.as_ptr().add(y * src_stride + rect.x0);
            let c = _mm512_maskz_loadu_epi8(valid, center.cast());
            let before = _mm512_maskz_loadu_epi8(valid, center.offset(a).cast());
            let after = _mm512_maskz_loadu_epi8(valid, center.offset(b).cast());
            let original = _mm512_maskz_loadu_epi8(valid, source.cast());
            let below_before = _mm512_cmplt_epu8_mask(c, before);
            let below_after = _mm512_cmplt_epu8_mask(c, after);
            let above_before = _mm512_cmplt_epu8_mask(before, c);
            let above_after = _mm512_cmplt_epu8_mask(after, c);
            // An inner edge is strictly on one side of one neighbour and
            // equal to the other. An outer edge is on the same side of both.
            let masks = [
                below_before & below_after,
                (below_before ^ below_after) & !(above_before | above_after),
                (above_before ^ above_after) & !(below_before | below_after),
                above_before & above_after,
            ];
            for (k, mask) in masks.into_iter().enumerate() {
                counts[k] += i64::from(mask.count_ones());
                let negative = _mm512_movm_epi8(mask);
                source_sums[k] = _mm512_dpbusd_epi32(source_sums[k], original, negative);
                recon_sums[k] = _mm512_dpbusd_epi32(recon_sums[k], c, negative);
            }
        }
    }
    SaoStats {
        sum: core::array::from_fn(|k| {
            // Both vectors hold negative sums. MAX_ROWS bounds each total.
            i64::from(_mm512_reduce_add_epi32(recon_sums[k]))
                - i64::from(_mm512_reduce_add_epi32(source_sums[k]))
        }),
        count: counts,
    }
}
