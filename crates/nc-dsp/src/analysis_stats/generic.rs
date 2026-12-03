//! One block-parallel arithmetic graph; ISA modules only load/deinterleave
//! existing row statistics, supply vector operations and store complete records.

#![allow(
    clippy::inline_always,
    reason = "ISA primitives and the shared graph must inline into their target-feature wrapper"
)]

use super::{AnalysisBlock, Moments, QuadSads, SAD_PRESENT, scalar};

const SQUARE_ROUND: i32 = (Moments::SAMPLES_8X8 - 1) as i32;

/// Methods execute their ISA, only inside its target-feature wrapper.
/// Raw loads read exactly LANES moments or quadrant tuples;
/// `run` enters only for complete batches, after Dsp's extent validation.
pub(super) trait Lanes: Copy {
    const LANES: usize;
    fn splat(value: i32) -> Self;
    fn add(self, other: Self) -> Self;
    fn sub(self, other: Self) -> Self;
    fn mul(self, other: Self) -> Self;
    fn shr6(self) -> Self;
    fn shl16(self) -> Self;
    unsafe fn store_records(header: Self, spread: Self, out: *mut AnalysisBlock);
    unsafe fn moments(src: *const Moments) -> (Self, Self);
    /// Each block's SAD: the sum of its four quadrant SADs.
    unsafe fn block_sads(quads: *const [u16; 4]) -> Self;
}

/// ISA and validated extents are inherited from the wrapper/Dsp table.
#[inline(always)]
pub(super) unsafe fn run<V: Lanes>(
    moments: &[Moments],
    luma: Option<QuadSads<'_>>,
    out: &mut [AnalysisBlock],
) {
    // Specialise once per row: a frame without a reference loads no SADs.
    if let Some(luma) = luma {
        // SAFETY: the caller guarantees this ISA and all row extents.
        unsafe { batches::<V, true>(moments, luma, out) }
    } else {
        // SAFETY: unchanged batches never read the SADs; moments/out cover the row.
        unsafe { batches::<V, false>(moments, &[], out) }
    }
}

#[inline(always)]
unsafe fn batches<V: Lanes, const CHANGED: bool>(
    moments: &[Moments],
    luma: QuadSads<'_>,
    out: &mut [AnalysisBlock],
) {
    let full = out.len() / V::LANES * V::LANES;
    for start in (0..full).step_by(V::LANES) {
        // SAFETY: a complete batch fits the validated moments slice.
        let (sum, squares) = unsafe { V::moments(moments.as_ptr().add(start)) };
        let spread = squares.sub(sum.mul(sum).add(V::splat(SQUARE_ROUND)).shr6());
        let header = if CHANGED {
            // SAFETY: the SAD slice covers this complete batch.
            let sad = unsafe { V::block_sads(luma.as_ptr().add(start)) };
            sum.add(sad.add(V::splat(i32::from(SAD_PRESENT))).shl16())
        } else {
            sum
        };
        // SAFETY: the complete output batch is inside the checked row.
        unsafe { V::store_records(header, spread, out.as_mut_ptr().add(start)) };
    }
    scalar(
        &moments[full..],
        CHANGED.then(|| &luma[full..]),
        &mut out[full..],
    );
}
