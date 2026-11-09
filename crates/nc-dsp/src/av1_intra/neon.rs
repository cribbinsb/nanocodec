//! NEON AV1 intra kernels: the generic code on 8 lanes.

super::generic::av1_intra_kernels!(#[target_feature(enable = "neon")]; crate::simd::neon::I16x8);
