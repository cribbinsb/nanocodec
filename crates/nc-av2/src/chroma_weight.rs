//! How the encoder weighs chroma squared error against luma: in inter block
//! decisions (skip or coded, layouts), chroma trimming and the chroma
//! trellis λ.
//!
//! Two sources set the weight. The chroma step: a chroma qindex offset
//! finer than luma is undone if chroma error is priced at the luma λ, so
//! the weight grows by the squared luma/chroma step ratio, as x264's and
//! HM's chroma λ do. Or the content: under PSNR-YUV (6:1:1) the marginal
//! value of chroma SSE relative to luma SSE is about (4/6)·`MSE_Y / MSE_C`, so
//! chroma that is already much cleaner than luma (crowd, pan: 12..18 dB)
//! is cheap to improve, while chroma close to luma's error (bodycam) is
//! not. The adaptive weight follows the previous frame's plane errors.
//!
//! The same error ratio can move the chroma quantizer itself
//! ([`adaptive_offset`]): a weight only reshuffles decisions at a fixed
//! chroma step, while the step sets what chroma costs. Pan clips (chroma
//! 17 dB cleaner than luma) gain from a finer chroma step, `bodycam_airport`
//! (4 dB) from a coarser one.

use nc_common::{Picture, PlaneIndex};
use nc_dsp::{BlockSize, Dsp};

use crate::block_coder::pixel_step;
use crate::transform::PlaneQindex;

/// Side of the blocks the plane errors are summed over.
const ERROR_BLOCK: usize = 16;
/// Every n-th row of error blocks is measured: the ratio needs no more.
const ERROR_ROW_PERIOD: usize = 4;
/// Bounds of the adaptive weight: the error ratio of a near-flat chroma
/// plane (or a lossless one) must not drive it to extremes.
const ADAPTIVE_MIN: f64 = 0.25;
const ADAPTIVE_MAX: f64 = 16.0;

/// The weight's controls (registered parameters).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ChromaWeight {
    /// Multiplier on the weight (`av2.chroma_distortion_weight`).
    pub scale: f32,
    /// The weight follows the chroma step (`av2.chroma_rd_by_step`).
    pub by_step: bool,
    /// The weight follows the previous frame's luma/chroma error ratio
    /// times this gain, in place of the step (`av2.chroma_weight_adapt`; 0
    /// off), once a ratio has been measured.
    pub adapt_gain: f32,
}

impl ChromaWeight {
    /// The engine chroma policy's weight (`nc_encoder::chroma_policy`):
    /// the squared luma/chroma step ratio alone.
    pub(crate) const BY_STEP: Self = Self {
        scale: 1.0,
        by_step: true,
        adapt_gain: 0.0,
    };

    /// The weight in a frame quantized at `qindex` whose last measured
    /// luma/chroma error ratio is `error_ratio`.
    pub(crate) fn of(self, qindex: PlaneQindex, error_ratio: Option<f64>) -> f64 {
        let scale = f64::from(self.scale);
        match error_ratio.filter(|_| self.adapt_gain > 0.0) {
            Some(ratio) => {
                scale * (f64::from(self.adapt_gain) * ratio).clamp(ADAPTIVE_MIN, ADAPTIVE_MAX)
            }
            None if self.by_step => scale / chroma_step_ratio(qindex).powi(2),
            None => scale,
        }
    }
}

/// Largest change [`adaptive_offset`] makes to the chroma qindex offset,
/// either way: the ratio of a near-flat chroma plane must not drive it
/// to the ends of the delta range.
const OFFSET_LIMIT: f32 = 16.0;

/// The chroma qindex change for a frame whose last measured luma/chroma
/// error ratio is `error_ratio`: `slope` qindex per dB that chroma is
/// cleaner than luma beyond `pivot_db`, negative (finer chroma) above the
/// pivot, within [`OFFSET_LIMIT`]. Zero before a ratio is measured.
pub(crate) fn adaptive_offset(error_ratio: Option<f64>, slope: f32, pivot_db: f32) -> f32 {
    error_ratio.map_or(0.0, |ratio| {
        let gap_db = 10.0 * ratio.log10() as f32;
        (-slope * (gap_db - pivot_db)).clamp(-OFFSET_LIMIT, OFFSET_LIMIT)
    })
}

/// The chroma AC step over the luma AC step.
pub(crate) fn chroma_step_ratio(qindex: PlaneQindex) -> f64 {
    pixel_step(qindex.chroma.ac) / pixel_step(qindex.luma.ac)
}

/// `MSE_Y / MSE_C` of `recon` against `source` on a row subsample, or `None`
/// when chroma has no error to compare with.
pub(crate) fn error_ratio(dsp: &Dsp, source: &Picture, recon: &Picture) -> Option<f64> {
    let mse = |plane| plane_mse(dsp, source, recon, plane);
    let chroma = f64::midpoint(mse(PlaneIndex::U), mse(PlaneIndex::V));
    (chroma > 0.0).then(|| mse(PlaneIndex::Y) / chroma)
}

/// Mean squared error of `plane` over every [`ERROR_ROW_PERIOD`]-th row of
/// whole [`ERROR_BLOCK`] blocks.
fn plane_mse(dsp: &Dsp, source: &Picture, recon: &Picture, plane: PlaneIndex) -> f64 {
    let size = BlockSize::new(ERROR_BLOCK, ERROR_BLOCK).expect("square block size");
    let (source, recon) = (source.plane(plane).view(), recon.plane(plane).view());
    let columns = source.width().min(recon.width()) / ERROR_BLOCK;
    let rows = source.height().min(recon.height()) / ERROR_BLOCK;
    let (mut sse, mut samples) = (0u64, 0u64);
    for row in (0..rows).step_by(ERROR_ROW_PERIOD) {
        for column in 0..columns {
            let (x, y) = (column * ERROR_BLOCK, row * ERROR_BLOCK);
            let source = source.sub_view(x, y, ERROR_BLOCK, ERROR_BLOCK);
            let recon = recon.sub_view(x, y, ERROR_BLOCK, ERROR_BLOCK);
            let (source, recon) = source
                .zip(recon)
                .expect("whole blocks lie inside the plane");
            sse += u64::from(dsp.variance(size, &source, &recon).sse);
            samples += (ERROR_BLOCK * ERROR_BLOCK) as u64;
        }
    }
    if samples == 0 {
        0.0
    } else {
        sse as f64 / samples as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_offset_follows_the_gap_within_its_limit() {
        // MSE_Y / MSE_C = 100 is a 20 dB gap: 10 dB past a 10 dB pivot.
        assert_eq!(adaptive_offset(Some(100.0), 1.0, 10.0), -10.0);
        // A 0 dB gap is 10 dB short of the pivot: coarser chroma.
        assert_eq!(adaptive_offset(Some(1.0), 1.0, 10.0), 10.0);
        assert_eq!(adaptive_offset(Some(1e6), 2.0, 10.0), -OFFSET_LIMIT);
        assert_eq!(adaptive_offset(None, 2.0, 10.0), 0.0);
        assert_eq!(adaptive_offset(Some(100.0), 0.0, 10.0), 0.0);
    }
}
