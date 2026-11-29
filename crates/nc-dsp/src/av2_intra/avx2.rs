//! AVX2 AV2 intra kernels: byte dot products for the four-tap
//! directional run and word lanes for smooth prediction.

use crate::av2_intra::Av2IntraFns;
use crate::simd::avx2::{I16x4, I16x8, I16x16};

mod byte_run;

/// This ISA's AV2 intra table.
pub(crate) fn av2_intra_fns() -> Av2IntraFns {
    Av2IntraFns {
        run4: byte_run::run4,
        run2: crate::intra_runs::run2,
        smooth,
    }
}

super::generic::av2_smooth_kernel!(#[target_feature(enable = "avx2")]; I16x4, I16x8, I16x16);
