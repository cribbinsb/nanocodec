//! NEON AV2 intra kernels: the generic code on 8 lanes (4 for 4×4 blocks
//! and run remainders).

use crate::simd::neon::{I16x4, I16x8};

super::generic::av2_intra_kernels!(#[target_feature(enable = "neon")]; I16x4, I16x4, I16x8);
