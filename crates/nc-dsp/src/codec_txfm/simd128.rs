//! WebAssembly SIMD128 kernels: the generic code on 4 lanes; the HEVC
//! 8/16/32-point inverses multiply 16-bit coefficient pairs and skip
//! trailing zero coefficients (`simd128_inverse`). This module only exists
//! in builds with SIMD128 enabled, so its kernels need no run-time check.

mod wide {
    use crate::simd::simd128::I32x4;
    super::super::generic::codec_txfm_kernels!(; I32x4, I32x4, I32x4);
}

/// The SIMD128 table.
pub(crate) fn codec_txfm_fns() -> super::CodecTxfmFns {
    let mut table = wide::codec_txfm_fns();
    super::simd128_inverse::install(&mut table);
    table
}
