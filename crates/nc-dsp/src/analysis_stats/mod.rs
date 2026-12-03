//! Finish pre-analysis statistics across independent 8x8 blocks. Pixel moments
//! and quadrant SADs are already measured by the shared sample kernels; this
//! family computes the exact variance and the block SAD and packs each
//! block's record, on 8 AVX2 / 16 ICL / 4 NEON or SIMD128 blocks at a time.
//! Whether a block is static is not decided here: the scene's change sets
//! that flag (`nc-analysis`, `scene_change.rs`).
//! All arithmetic fits i32: sum <= 16320, sum^2 + 63 < 2^28, quadrant
//! SAD <= 4080 and block SAD <= 16320.

use crate::{Isa, Moments};

#[allow(unsafe_code)]
mod generic;
#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)]
mod neon;
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[allow(unsafe_code)]
mod simd128;
#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
mod x86;

// The previous SAD is at most 16,320, leaving two flag bits in its word.
const SAD_PRESENT: u16 = 1 << 14;
const STATIC: u16 = 1 << 15;

/// Statistics of one 8x8 luma block.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AnalysisBlock {
    /// Sum of the block's samples.
    pub sum: u16,
    sad_and_flags: u16,
    /// Sum of squared deviations from the mean (64 x the variance).
    pub sum_sq_dev: u32,
}

impl AnalysisBlock {
    /// Create a block from its exact source statistics and previous-frame change.
    ///
    /// # Panics
    /// If the previous SAD exceeds the 8x8 byte-block maximum of 16,320.
    #[must_use]
    pub const fn new(sum: u16, sum_sq_dev: u32, sad_prev: Option<u16>, is_static: bool) -> Self {
        let mut sad_and_flags = if is_static { STATIC } else { 0 };
        if let Some(sad) = sad_prev {
            assert!(sad <= 64 * u8::MAX as u16);
            sad_and_flags |= sad | SAD_PRESENT;
        }
        Self {
            sum,
            sad_and_flags,
            sum_sq_dev,
        }
    }

    /// Mean sample value rounded to nearest.
    #[must_use]
    pub const fn mean(&self) -> u8 {
        ((self.sum as u32 + 32) >> 6) as u8
    }

    /// SAD against the co-located block of the previous frame, when available.
    #[must_use]
    pub fn sad_prev(&self) -> Option<u16> {
        (self.sad_and_flags & SAD_PRESENT != 0).then_some(self.sad_and_flags & (SAD_PRESENT - 1))
    }

    /// Whether the block is unchanged since the previous frame.
    #[must_use]
    pub const fn is_static(&self) -> bool {
        self.sad_and_flags & STATIC != 0
    }

    /// This block with its static flag as `is_static` (the scene's change
    /// decides it), everything else unchanged.
    #[must_use]
    pub const fn with_static(mut self, is_static: bool) -> Self {
        self.sad_and_flags = (self.sad_and_flags & !STATIC) | if is_static { STATIC } else { 0 };
        self
    }

    /// Sum of the block's squared samples. `sum_sq_dev` is
    /// `floor((64 * sum_sq - sum^2) / 64)`, which is `sum_sq - ceil(sum^2 / 64)`
    /// since `64 * sum_sq` is a multiple of 64, so this inverts it exactly.
    #[must_use]
    pub fn sum_sq(&self) -> u32 {
        let sum = u32::from(self.sum);
        self.sum_sq_dev + (sum * sum).div_ceil(Moments::SAMPLES_8X8)
    }
}

/// A block row's luma quadrant SADs against the reference, four a block.
pub(crate) type QuadSads<'a> = &'a [[u16; 4]];

pub(crate) type StatsFn = unsafe fn(&[Moments], Option<QuadSads<'_>>, &mut [AnalysisBlock]);

pub(crate) fn scalar(moments: &[Moments], luma: Option<QuadSads<'_>>, out: &mut [AnalysisBlock]) {
    for (i, (out, &m)) in out.iter_mut().zip(moments).enumerate() {
        // Four quadrant SADs of at most 4080 each fit 16 bits.
        let sad_prev = luma.map(|quads| quads[i].iter().sum::<u16>());
        *out = AnalysisBlock::new(m.sum as u16, m.sum_sq_dev_8x8(), sad_prev, false);
    }
}

pub(crate) fn kernel(isa: Isa) -> StatsFn {
    match isa {
        #[cfg(target_arch = "x86_64")]
        Isa::Avx2 => x86::avx2,
        #[cfg(target_arch = "x86_64")]
        Isa::Avx512 => x86::icl,
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => neon::stats,
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Simd128 => simd128::stats,
        _ => scalar,
    }
}

#[cfg(test)]
mod tests {
    use crate::{AnalysisBlock, Dsp, Isa, Moments};

    #[test]
    #[should_panic(expected = "one moment per output block")]
    fn output_extent_is_checked() {
        let dsp = Dsp::with_isa(Isa::Scalar).expect("scalar");
        dsp.analysis_stats_row(&[], None, &mut [AnalysisBlock::default()]);
    }

    #[test]
    #[should_panic(expected = "luma changes cover the row")]
    fn luma_extent_is_checked() {
        let dsp = Dsp::with_isa(Isa::Scalar).expect("scalar");
        dsp.analysis_stats_row(
            &[Moments::default()],
            Some(&[]),
            &mut [AnalysisBlock::default()],
        );
    }
}
