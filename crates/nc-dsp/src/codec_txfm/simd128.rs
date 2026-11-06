//! WebAssembly SIMD128 kernels: the generic code on 4 lanes. This module
//! only exists in builds with SIMD128 enabled, so its kernels need no
//! run-time check.

use crate::simd::simd128::I32x4;

super::generic::codec_txfm_kernels!(; I32x4, I32x4, I32x4);
