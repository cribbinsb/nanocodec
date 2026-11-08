//! AVX2 kernels: the generic code on 4 lanes for 4x4 and 8 lanes otherwise.

use crate::simd::avx2::{I32x4, I32x8};

super::generic::av2_txfm_kernels!(#[target_feature(enable = "avx2")]; I32x4, I32x8);
