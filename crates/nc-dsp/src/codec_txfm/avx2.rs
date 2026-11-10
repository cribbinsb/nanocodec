//! AVX2 kernels: the generic code on 4 lanes for 4-point transforms and 8
//! lanes otherwise; HEVC inverses skip trailing zero coefficients.

mod wide {
    use crate::simd::avx2::{I32x4, I32x8};
    super::super::generic::codec_txfm_kernels!(#[target_feature(enable = "avx2")]; I32x4, I32x8, I32x8);
    super::super::generic::hevc_bounded_inverse_kernels!(#[target_feature(enable = "avx2")]; I32x8);
}

use core::arch::x86_64::{
    _mm256_castsi256_ps, _mm256_cmpeq_epi32, _mm256_loadu_si256, _mm256_movemask_ps,
    _mm256_setzero_si256,
};

/// The AVX2 table.
pub(crate) fn codec_txfm_fns() -> super::CodecTxfmFns {
    let mut table = wide::codec_txfm_fns();
    wide::install_bounded_inverse(&mut table);
    table.nonzero_mask = nonzero_mask;
    table
}

/// `generic::nonzero_mask`: eight levels at a time compared with zero, their
/// lane signs gathered by one `movemask`.
#[target_feature(enable = "avx2")]
unsafe fn nonzero_mask(levels: &[i32]) -> u64 {
    const LANES: usize = 8;
    const LANE_MASK: u64 = (1 << LANES) - 1;
    let (groups, rest) = levels.as_chunks::<LANES>();
    let zero = _mm256_setzero_si256();
    let mut mask = 0;
    for (g, group) in groups.iter().enumerate() {
        // SAFETY: AVX2 is enabled here; `group` holds 8 levels.
        let v = unsafe { _mm256_loadu_si256(group.as_ptr().cast()) };
        let zeros = _mm256_movemask_ps(_mm256_castsi256_ps(_mm256_cmpeq_epi32(v, zero)));
        mask |= (!(zeros as u64) & LANE_MASK) << (LANES * g);
    }
    if !rest.is_empty() {
        mask |= super::generic::nonzero_mask(rest) << (LANES * groups.len());
    }
    mask
}
