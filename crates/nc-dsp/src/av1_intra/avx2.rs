//! AVX2 AV1 intra kernels: the generic code on 8 lanes.

super::generic::av1_intra_kernels!(#[target_feature(enable = "avx2")]; crate::simd::avx2::I16x8);
