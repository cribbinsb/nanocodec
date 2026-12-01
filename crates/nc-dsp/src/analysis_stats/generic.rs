//! One block-parallel arithmetic graph; ISA modules only load/deinterleave
//! existing row statistics, supply vector operations and store complete records.

#![allow(
    clippy::inline_always,
    reason = "ISA primitives and the shared graph must inline into their target-feature wrapper"
)]

use super::{AnalysisBlock, AnalysisChanges, AnalysisSummary, Moments, SAD_PRESENT, scalar};

const MEAN_ROUND: i32 = (Moments::SAMPLES_8X8 / 2) as i32;
const SQUARE_ROUND: i32 = (Moments::SAMPLES_8X8 - 1) as i32;
const MAX_BLOCK_SAD: u32 = Moments::SAMPLES_8X8 * u8::MAX as u32;
const MAX_QUARTER_SAD: u32 = MAX_BLOCK_SAD / 4;

/// Methods execute their ISA, only inside its target-feature wrapper.
/// Raw loads read exactly LANES moments/quads and LANES/2 chroma tuples;
/// `run` enters only for complete batches, after Dsp's extent validation.
pub(super) trait Lanes: Copy {
    const LANES: usize;
    fn splat(value: i32) -> Self;
    fn add(self, other: Self) -> Self;
    fn sub(self, other: Self) -> Self;
    fn mul(self, other: Self) -> Self;
    fn max(self, other: Self) -> Self;
    fn shr6(self) -> Self;
    fn shl16(self) -> Self;
    fn shl31(self) -> Self;
    fn sign_bit(self) -> Self;
    fn sum(self) -> u32;
    unsafe fn store_records(header: Self, spread: Self, out: *mut AnalysisBlock);
    unsafe fn moments(src: *const Moments) -> (Self, Self);
    unsafe fn changes(c: AnalysisChanges<'_>, start: usize) -> (Self, Self);
}

/// ISA and validated extents are inherited from the wrapper/Dsp table.
#[inline(always)]
pub(super) unsafe fn run<V: Lanes>(
    moments: &[Moments],
    changes: Option<AnalysisChanges<'_>>,
    out: &mut [AnalysisBlock],
) -> AnalysisSummary {
    // Specialise once per row: key frames never load SADs or classify.
    if let Some(c) = changes {
        // SAFETY: the caller guarantees this ISA and all row extents.
        unsafe { batches::<V, true>(moments, c, out) }
    } else {
        let empty = AnalysisChanges {
            luma: &[],
            chroma: [&[], &[]],
            bottom: false,
            block_limit: 0,
            quarter_limit: 0,
        };
        // SAFETY: unchanged batches never read `empty`; moments/out cover the row.
        unsafe { batches::<V, false>(moments, empty, out) }
    }
}

#[inline(always)]
unsafe fn batches<V: Lanes, const CHANGED: bool>(
    moments: &[Moments],
    c: AnalysisChanges<'_>,
    out: &mut [AnalysisBlock],
) -> AnalysisSummary {
    let full = out.len() / V::LANES * V::LANES;
    let mut mean_sum = V::splat(0);
    let mut static_blocks = V::splat(0);
    // Inputs are bounded 8x8/4x4 statistics, so a larger limit accepts all.
    let block_limit = V::splat(c.block_limit.min(MAX_BLOCK_SAD) as i32);
    let quarter_limit = V::splat(c.quarter_limit.min(MAX_QUARTER_SAD) as i32);
    for start in (0..full).step_by(V::LANES) {
        // SAFETY: a complete batch fits the validated moments slice.
        let (sum, squares) = unsafe { V::moments(moments.as_ptr().add(start)) };
        mean_sum = mean_sum.add(sum.add(V::splat(MEAN_ROUND)).shr6());
        let spread = squares.sub(sum.mul(sum).add(V::splat(SQUARE_ROUND)).shr6());
        let header = if CHANGED {
            // SAFETY: all change slices cover this complete batch.
            let (sad, busiest) = unsafe { V::changes(c, start) };
            // The sign bit of distance - 1 implements the inclusive limits.
            let distance = sad.sub(block_limit).max(busiest.sub(quarter_limit));
            let still = distance.sub(V::splat(1)).sign_bit();
            static_blocks = static_blocks.add(still);
            sum.add(sad.add(V::splat(i32::from(SAD_PRESENT))).shl16())
                .add(still.shl31())
        } else {
            sum
        };
        // SAFETY: the complete output batch is inside the checked row.
        unsafe { V::store_records(header, spread, out.as_mut_ptr().add(start)) };
    }
    let tail = scalar(
        &moments[full..],
        CHANGED.then(|| c.tail(full)),
        &mut out[full..],
    );
    AnalysisSummary {
        mean_sum: tail.mean_sum + u64::from(mean_sum.sum()),
        static_blocks: tail.static_blocks + static_blocks.sum() as usize,
    }
}
