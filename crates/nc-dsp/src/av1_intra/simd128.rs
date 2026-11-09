//! SIMD128 AV1 intra kernels: the generic code on 8 lanes.

super::generic::av1_intra_kernels!(; crate::simd::simd128::I16x8);
