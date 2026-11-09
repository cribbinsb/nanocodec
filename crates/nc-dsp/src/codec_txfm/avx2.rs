//! AVX2 kernels: the generic code on 4 lanes for 4-point transforms and 8
//! lanes otherwise; HEVC inverses skip trailing zero coefficients.

mod wide {
    use crate::simd::avx2::{I32x4, I32x8};
    super::super::generic::codec_txfm_kernels!(#[target_feature(enable = "avx2")]; I32x4, I32x8, I32x8);
    super::super::generic::hevc_bounded_inverse_kernels!(#[target_feature(enable = "avx2")]; I32x8);
}

/// The AVX2 table.
pub(crate) fn codec_txfm_fns() -> super::CodecTxfmFns {
    let mut table = wide::codec_txfm_fns();
    wide::install_bounded_inverse(&mut table);
    table
}
