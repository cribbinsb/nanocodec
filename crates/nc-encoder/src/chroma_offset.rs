//! Frame-level chroma quantizer offset adjustments, shared by the codecs that
//! code a frame chroma delta (AV1 `DeltaQUAc`, AV2 `u_ac_delta_q`, VP9
//! `delta_q_uv`) or a QP-dependent chroma QP offset (H.264 one PPS per
//! offset, HEVC slice offsets, the VVC SPS chroma QP table). Each moves the
//! codec's own chroma offset (codec qindex or QP units); callers round and
//! clamp to their syntax range.
//!
//! - [`noise_attenuated_chroma_offset`]: a finer chroma quantizer pays on
//!   clean content but would spend bits coding sensor noise, so the offset
//!   fades out as the analyzer's noise estimate rises.
//! - [`coarse_chroma_extra`]: a further offset ramped in by the frame
//!   quantizer. At coarse quantizers chroma is cheap to keep, while clips
//!   coding at fine quantizers (bodycam) lose MS-SSIM to finer chroma, so
//!   one offset for all rates is a compromise (docs/handoff/av2.md).
//! - [`error_gap_offset`] with [`plane_error_ratio`]: the offset follows how
//!   much cleaner chroma was than luma in the previous frame. Under PSNR-YUV
//!   (6:1:1) the marginal value of chroma SSE is about (4/6)·`MSE_Y/MSE_C`
//!   of luma's, so chroma far cleaner than luma (crowd, pan: 12-18 dB) is
//!   cheap to improve and chroma near luma's error (bodycam) is not.
//! - [`adaptive_error_weight`]: the same ratio as chroma's squared-error
//!   weight in block decisions (AV2, VP9), where a weight only reshuffles
//!   decisions at the frame's chroma step.

use core::ops::Range;

use nc_common::{Picture, PlaneIndex, SourceFetch};
use nc_dsp::{BlockSize, Dsp};

/// Side of the blocks [`plane_error_ratio`] sums plane errors over.
const ERROR_BLOCK: usize = 16;
/// Every n-th row of error blocks is measured: the ratio needs no more.
const ERROR_ROW_PERIOD: usize = 4;
/// Largest change [`error_gap_offset`] makes, either way: the ratio of a
/// near-flat chroma plane must not drive it to the ends of a delta range.
const GAP_OFFSET_LIMIT: f32 = 16.0;
/// Bounds of [`adaptive_error_weight`]: the error ratio of a near-flat
/// chroma plane (or a lossless one) must not drive it to extremes.
const ADAPTIVE_WEIGHT_MIN: f64 = 0.25;
const ADAPTIVE_WEIGHT_MAX: f64 = 16.0;

/// `base` (a chroma qindex offset, codec units) attenuated linearly to zero
/// at noise sigma `scale`; a non-positive `scale` disables the adaptation.
/// Callers round and clamp to their syntax range.
///
/// AV1 evidence (scale 2): five TRAIN noise families sit above the cutoff,
/// natural lowlight is 0.22–0.49; with base −24 the 15-natural-clip TRAIN
/// mean PSNR/VMAF-v1 BD-rate is −7.77%/−6.28% versus offset 0 (see
/// docs/handoff/av1.md).
#[must_use]
pub fn noise_attenuated_chroma_offset(base: f32, sigma: f32, scale: f32) -> f32 {
    let attenuation = if scale > 0.0 {
        (1.0 - sigma.max(0.0) / scale).clamp(0.0, 1.0)
    } else {
        1.0
    };
    base * attenuation
}

/// `extra` (a chroma qindex offset) ramped in linearly by the frame
/// quantizer `qindex`: none at or below `start`, all of it from `end` on
/// (a step at `start` when `end` is not above it).
#[must_use]
pub fn coarse_chroma_extra(qindex: f32, extra: f32, start: f32, end: f32) -> f32 {
    let span = (end - start).max(1.0);
    extra * ((qindex - start) / span).clamp(0.0, 1.0)
}

/// A codec's chroma offset with [`coarse_chroma_extra`] on top: `base` at
/// every quantizer, plus `extra` ramped in from `start` to `end` (codec
/// quantizer units). The H.26x codecs read it at each QP to build their
/// QP-dependent offsets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChromaRamp {
    /// Offset at every quantizer.
    pub base: f32,
    /// Further offset, none at or below `start`, all of it from `end` on.
    pub extra: f32,
    /// Quantizer at which `extra` starts to apply.
    pub start: f32,
    /// Quantizer from which all of `extra` applies.
    pub end: f32,
}

impl ChromaRamp {
    /// The offset at quantizer `q`.
    #[must_use]
    pub fn offset(&self, q: f32) -> f32 {
        self.base + coarse_chroma_extra(q, self.extra, self.start, self.end)
    }

    /// Whether the offset depends on the quantizer at all.
    #[must_use]
    pub fn is_ramped(&self) -> bool {
        self.extra != 0.0
    }
}

/// The chroma qindex change for a frame whose last measured luma/chroma
/// error ratio is `error_ratio` ([`plane_error_ratio`]): `slope` qindex per
/// dB that chroma is cleaner than luma beyond `pivot_db`, negative (finer
/// chroma) above the pivot, within [`GAP_OFFSET_LIMIT`]. Zero before a
/// ratio is measured.
#[must_use]
pub fn error_gap_offset(error_ratio: Option<f64>, slope: f32, pivot_db: f32) -> f32 {
    error_ratio.map_or(0.0, |ratio| {
        let gap_db = 10.0 * ratio.log10() as f32;
        (-slope * (gap_db - pivot_db)).clamp(-GAP_OFFSET_LIMIT, GAP_OFFSET_LIMIT)
    })
}

/// What a unit of chroma squared error is worth against luma's under
/// PSNR-YUV (6:1:1 in dB) per unit of `MSE_Y / MSE_C`, for 4:2:0: a plane's
/// PSNR moves by its SSE change over its own MSE, chroma weighs 1/6 of luma
/// per plane and has a quarter of its samples, so 4/6.
pub const PSNR_YUV_CHROMA_GAIN: f32 = 4.0 / 6.0;

/// Chroma's squared-error weight against luma's for a frame whose last
/// measured luma/chroma error ratio is `error_ratio`: the ratio times
/// `gain` (PSNR-YUV values chroma error at about 4/6 of it), within
/// [`ADAPTIVE_WEIGHT_MIN`]..[`ADAPTIVE_WEIGHT_MAX`].
#[must_use]
pub fn adaptive_error_weight(gain: f32, error_ratio: f64) -> f64 {
    (f64::from(gain) * error_ratio).clamp(ADAPTIVE_WEIGHT_MIN, ADAPTIVE_WEIGHT_MAX)
}

/// `MSE_Y / MSE_C` of `recon` against `source` on a row subsample, or `None`
/// when chroma has no error to compare with.
#[must_use]
pub fn plane_error_ratio(dsp: &Dsp, source: &mut SourceFetch<'_>, recon: &Picture) -> Option<f64> {
    let mut sums = PlaneErrorSums::default();
    let rows = source.coded_size().1.min(recon.height());
    sums.add_rows(dsp, source, recon, 0..rows);
    sums.ratio()
}

/// [`plane_error_ratio`] summed band by band: a row filter adds each band of
/// luma rows once its lines settle, and reads the ratio after the last. Integer sums: the same ratio as
/// the whole-frame measurement, from bands in any order that cover the
/// frame once.
#[derive(Debug, Clone, Copy, Default)]
pub struct PlaneErrorSums {
    /// Per plane: squared error, samples.
    planes: [(u64, u64); 3],
}

impl PlaneErrorSums {
    /// Add the measured blocks of luma rows `rows` (the chroma rows they
    /// cover): every [`ERROR_ROW_PERIOD`]-th row of whole [`ERROR_BLOCK`]
    /// blocks, each counted in the band holding its first line. Each block
    /// row is fetched whole, so a block reaching past `rows.end` reads its
    /// own lines, not the band's.
    pub fn add_rows(
        &mut self,
        dsp: &Dsp,
        source: &mut SourceFetch<'_>,
        recon: &Picture,
        rows: Range<usize>,
    ) {
        let size = BlockSize::new(ERROR_BLOCK, ERROR_BLOCK).expect("square block size");
        for (plane, sums) in PlaneIndex::ALL.into_iter().zip(&mut self.planes) {
            let shift = usize::from(plane != PlaneIndex::Y);
            let band = rows.start >> shift..rows.end >> shift;
            let recon = recon.plane(plane).view();
            let coded = plane.size_in(source.coded_size());
            let columns = coded.0.min(recon.width()) / ERROR_BLOCK;
            let block_rows = coded.1.min(recon.height()) / ERROR_BLOCK;
            let first = band.start.div_ceil(ERROR_BLOCK * ERROR_ROW_PERIOD) * ERROR_ROW_PERIOD;
            for row in (first..block_rows).step_by(ERROR_ROW_PERIOD) {
                let y = row * ERROR_BLOCK;
                if y >= band.end {
                    break;
                }
                let area = source.fetch_rows(y << shift..(y + ERROR_BLOCK) << shift);
                let source = area.plane(plane);
                for x in (0..columns).map(|column| column * ERROR_BLOCK) {
                    let recon = recon
                        .sub_view(x, y, ERROR_BLOCK, ERROR_BLOCK)
                        .expect("whole blocks lie inside the plane");
                    let source = source.block(x, y, ERROR_BLOCK, ERROR_BLOCK);
                    sums.0 += u64::from(dsp.variance(size, &source, &recon).sse);
                    sums.1 += (ERROR_BLOCK * ERROR_BLOCK) as u64;
                }
            }
        }
    }

    /// `MSE_Y / MSE_C` of the rows added, or `None` when chroma has no
    /// error to compare with.
    #[must_use]
    pub fn ratio(&self) -> Option<f64> {
        let mse = |(sse, samples): (u64, u64)| {
            if samples == 0 {
                0.0
            } else {
                sse as f64 / samples as f64
            }
        };
        let [luma, cb, cr] = self.planes.map(mse);
        let chroma = f64::midpoint(cb, cr);
        (chroma > 0.0).then(|| luma / chroma)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_common::{PlaneView, PlaneViewMut, RawFrame, Source, SourceBuffers};

    #[test]
    fn bands_sum_to_the_whole_frame_ratio() {
        let (width, height) = (96, 200);
        let mut source = Picture::new(width, height, 0).unwrap();
        let mut recon = Picture::new(width, height, 0).unwrap();
        for (k, plane) in PlaneIndex::ALL.into_iter().enumerate() {
            let (mut s, mut r) = (
                source.plane_mut(plane).view_mut(),
                recon.plane_mut(plane).view_mut(),
            );
            for y in 0..s.height() {
                for x in 0..s.width() {
                    s.row_mut(y)[x] = ((x * 3 + y * 5 + k) % 200) as u8;
                    r.row_mut(y)[x] = ((x * 7 + y * 2 + k * 3) % 180) as u8;
                }
            }
        }
        let dsp = Dsp::new();
        let whole = || SourceFetch::whole(Source::from(&source));
        let ratio = plane_error_ratio(&dsp, &mut whole(), &recon).unwrap();
        let mut sums = PlaneErrorSums::default();
        for first in (0..height).step_by(64).rev() {
            sums.add_rows(&dsp, &mut whole(), &recon, first..(first + 64).min(height));
        }
        assert_eq!(sums.ratio(), Some(ratio));
        // Bands whose ends fall inside blocks, from a frame fetched area by
        // area (NV12 chroma copied per fetch: a read outside a fetched area
        // panics).
        let packed = nv12(&source);
        let frame = RawFrame::packed_nv12(&packed, width, height).unwrap();
        let split = |uv: &PlaneView<'_>, u: &mut PlaneViewMut<'_>, v: &mut PlaneViewMut<'_>| {
            dsp.deinterleave_uv(uv, u, v);
        };
        let mut buffers = SourceBuffers::new();
        let mut fetch = SourceFetch::new(frame, (width, height), &mut buffers, &split);
        let mut sums = PlaneErrorSums::default();
        for first in (0..height).step_by(37) {
            sums.add_rows(&dsp, &mut fetch, &recon, first..(first + 37).min(height));
        }
        assert_eq!(sums.ratio(), Some(ratio));
    }

    /// `p` as tightly packed NV12.
    fn nv12(p: &Picture) -> Vec<u8> {
        let (y, cb, cr) = (
            p.plane(PlaneIndex::Y).view(),
            p.plane(PlaneIndex::U).view(),
            p.plane(PlaneIndex::V).view(),
        );
        let luma = y.rows().flatten().copied();
        let chroma = (0..cb.height())
            .flat_map(|y| cb.row(y).iter().zip(cr.row(y)).flat_map(|(&b, &r)| [b, r]));
        luma.chain(chroma).collect()
    }

    #[test]
    fn coarse_extra_ramps_between_start_and_end() {
        assert_eq!(coarse_chroma_extra(100.0, -12.0, 120.0, 180.0), 0.0);
        assert_eq!(coarse_chroma_extra(150.0, -12.0, 120.0, 180.0), -6.0);
        assert_eq!(coarse_chroma_extra(255.0, -12.0, 120.0, 180.0), -12.0);
        assert_eq!(coarse_chroma_extra(121.0, -12.0, 120.0, 120.0), -12.0);
        let ramp = ChromaRamp {
            base: 1.0,
            extra: -3.0,
            start: 26.0,
            end: 32.0,
        };
        assert_eq!(
            (ramp.offset(20.0), ramp.offset(29.0), ramp.offset(40.0)),
            (1.0, -0.5, -2.0)
        );
    }

    #[test]
    fn gap_offset_follows_the_gap_within_its_limit() {
        // MSE_Y / MSE_C = 100 is a 20 dB gap: 10 dB past a 10 dB pivot.
        assert_eq!(error_gap_offset(Some(100.0), 1.0, 10.0), -10.0);
        // A 0 dB gap is 10 dB short of the pivot: coarser chroma.
        assert_eq!(error_gap_offset(Some(1.0), 1.0, 10.0), 10.0);
        assert_eq!(error_gap_offset(Some(1e6), 2.0, 10.0), -GAP_OFFSET_LIMIT);
        assert_eq!(error_gap_offset(None, 2.0, 10.0), 0.0);
        assert_eq!(error_gap_offset(Some(100.0), 0.0, 10.0), 0.0);
    }

    #[test]
    fn offset_fades_linearly_to_zero_at_the_scale() {
        assert_eq!(noise_attenuated_chroma_offset(-24.0, 0.0, 2.0), -24.0);
        assert_eq!(noise_attenuated_chroma_offset(-24.0, 1.0, 2.0), -12.0);
        assert_eq!(noise_attenuated_chroma_offset(-24.0, 2.0, 2.0), 0.0);
        assert_eq!(noise_attenuated_chroma_offset(-24.0, 9.0, 2.0), 0.0);
        assert_eq!(noise_attenuated_chroma_offset(-24.0, 9.0, 0.0), -24.0);
    }
}
