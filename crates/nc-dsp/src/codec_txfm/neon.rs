//! NEON transforms; staged HEVC rows reuse eight narrow AV1 butterfly lanes.

mod wide {
    use crate::simd::neon::I32x4;
    super::super::generic::codec_txfm_kernels!(#[target_feature(enable = "neon")]; I32x4, I32x4, I32x4);
}

pub(crate) fn codec_txfm_fns() -> super::CodecTxfmFns {
    let mut table = wide::codec_txfm_fns();
    table.hevc_forward_bounded[2] = staged16_bounded;
    table.hevc_forward_bounded[3] = staged32_bounded;
    table
}

#[target_feature(enable = "neon")]
unsafe fn staged16_bounded(
    residual: &[i16],
    stride: usize,
    limit: u32,
    out: &mut [i32],
    approximate_rows: bool,
) -> bool {
    use super::generic::{self as g, HevcFdct16};
    // SAFETY: checked caller slices and this entry enables NEON.
    unsafe {
        if approximate_rows {
            g::hevc_forward_neon_rows::<HevcFdct16, 16, 4>(residual, stride, limit, out)
        } else {
            g::hevc_forward_bounded::<crate::simd::neon::I32x4, HevcFdct16, 16, 4>(
                residual, stride, limit, out, false,
            )
        }
    }
}

#[target_feature(enable = "neon")]
unsafe fn staged32_bounded(
    residual: &[i16],
    stride: usize,
    limit: u32,
    out: &mut [i32],
    approximate_rows: bool,
) -> bool {
    use super::generic::{self as g, HevcFdct32};
    // SAFETY: checked caller slices and this entry enables NEON.
    unsafe {
        if approximate_rows {
            g::hevc_forward_neon_rows::<HevcFdct32, 32, 5>(residual, stride, limit, out)
        } else {
            g::hevc_forward_bounded::<crate::simd::neon::I32x4, HevcFdct32, 32, 5>(
                residual, stride, limit, out, false,
            )
        }
    }
}
