//! ICL AV1 directional prediction: shared VBMI interpolation runs; retain
//! the existing 8x8 transpose tiles for horizontal prediction and short tails.
#![allow(clippy::inline_always)]

use crate::intra_prediction::IntraEdges;
use crate::intra_prediction::directional::DirectionalKernels;

use nc_common::PlaneViewMut;

struct IclDirectional;
impl DirectionalKernels for IclDirectional {
    #[inline(always)]
    fn run(window: &[u8], weight: usize, out: &mut [u8]) {
        // SAFETY: this adapter is used only by the ICL entry point below.
        unsafe { crate::intra_runs::avx512::run2(window, weight, out) }
    }
    #[inline(always)]
    fn store_transposed(columns: &[u8], side: usize, dst: &mut PlaneViewMut<'_>) {
        // SAFETY: ICL includes AVX2; the shared driver validates the tile.
        unsafe { super::generic::store_transposed::<crate::lpf_bytes::avx2::B>(columns, side, dst) }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vbmi")]
pub(crate) unsafe fn predict_angle(edges: &IntraEdges, angle: u16, dst: &mut PlaneViewMut<'_>) {
    edges.predict_angle_with::<IclDirectional>(angle, dst);
}
