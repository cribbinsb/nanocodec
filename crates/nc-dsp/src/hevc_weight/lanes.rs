//! The weighted prediction kernel written once over [`I16Lanes`]: 8-lane
//! vectors, then 4 lanes, then the scalar reference for the last samples of
//! each row (chroma blocks may be 2 or 6 wide).

use super::HevcWeights;
use super::reference;
use crate::simd::I16Lanes;

/// One row of `w` samples on vectors `V` (8 lanes) and `H` (4 lanes).
#[allow(clippy::inline_always)] // must inline into `#[target_feature]` kernels
#[inline(always)]
fn row<V: I16Lanes, H: I16Lanes>(weights: &HevcWeights, a: &[i16], b: &[i16], dst: &mut [u8]) {
    let w = dst.len();
    let mut x = 0;
    while x + V::LANES <= w {
        let acc = V::acc_mul_add2(
            V::acc_zero(),
            V::load(&a[x..]),
            weights.w0,
            V::load(&b[x..]),
            weights.w1,
        );
        V::acc_round_shift_store_u8(acc, weights.round, weights.shift, &mut dst[x..]);
        x += V::LANES;
    }
    if x + H::LANES <= w {
        let acc = H::acc_mul_add2(
            H::acc_zero(),
            H::load(&a[x..]),
            weights.w0,
            H::load(&b[x..]),
            weights.w1,
        );
        H::acc_round_shift_store_u8(acc, weights.round, weights.shift, &mut dst[x..]);
        x += H::LANES;
    }
    reference::row(weights, &a[x..w], &b[x..w], &mut dst[x..]);
}

/// The kernel ([`super::WeightFn`]).
///
/// # Safety
///
/// `V`'s and `H`'s ISA must be available; the slices cover the block.
#[allow(clippy::inline_always)]
#[inline(always)]
pub(super) unsafe fn weight<V: I16Lanes, H: I16Lanes>(
    weights: &HevcWeights,
    a: &[i16],
    b: &[i16],
    w: usize,
    h: usize,
    dst: &mut [u8],
    dst_stride: usize,
) {
    for y in 0..h {
        row::<V, H>(
            weights,
            &a[y * w..(y + 1) * w],
            &b[y * w..(y + 1) * w],
            &mut dst[y * dst_stride..y * dst_stride + w],
        );
    }
}
