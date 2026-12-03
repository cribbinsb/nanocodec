//! Quality ceiling of rate control: the finest quantizer step any frame
//! may use, and the temporal-noise diagnostic of the rate log.
//!
//! The target bitrate is a ceiling, not a rate to hit (owner decision, 2026-11-08:
//! "a max quality is appropriate, we don't want to waste bits encoding
//! noise"). This absolute floor stops spending:
//! `rate.max_quality_qp` (the H.264 QP of the same pixel-domain step, so one
//! setting serves every codec). Frames it holds underspend; `RateController`
//! forgives that underspend beyond one buffer so it is never banked for a
//! later burst. A third, `rate.noise_floor_scale` ([`NoiseFloor`]), sets the
//! floor relative to the temporal noise of the still part of the picture,
//! so a noisy still camera stops coding its noise.

use nc_analysis::SceneSad;
use nc_analysis::noise::{LUMA_SIGMA_PER_LEVEL_SIGMA, MEAN_ABS_DIFF_PER_SIGMA};

use crate::bpp_curve;
use crate::params::RateParams;
use crate::qp_cadence::step_ratio;

/// H.264 quantizer step at QP 0 (H.264 §8.5.12.1: Qstep doubles every 6
/// QP from 0.625); HEVC uses the same scale.
const H264_STEP_AT_QP0: f64 = 0.625;
/// `rate.max_quality_qp` value that disables the floor.
const DISABLED: f64 = 0.;
/// Half-level samples of one 8x8 block: what a scene SAD sums over.
const LEVEL_SAMPLES: f64 = nc_analysis::scene_change::LEVEL_SAMPLES as f64;
/// Least share of the frame's 8x8 blocks whose best match is the zero
/// vector for `residual_sigma` to estimate the noise from them.
const MIN_STILL_FRACTION: f64 = 0.25;
/// A block's level SADs below this are counted per value by
/// [`residual_sigma`]: 4 per level sample.
const COUNTED_SADS: usize = 64;

/// The quality ceiling of rate control: the absolute floor
/// (`rate.max_quality_qp`), the noise-relative one (`rate.noise_floor_scale`)
/// and whether cadence base frames may go below them
/// (`rate.quality_floor_cadence`).
#[derive(Debug, Clone)]
pub(crate) struct QualityFloor {
    /// [`max_quality_step`], in rate-control step units; 0 when off.
    absolute: f64,
    noise: NoiseFloor,
    keeps_cadence: bool,
}

impl QualityFloor {
    /// `sample_step_scale`: the codec's `RateModel::sample_step_scale`,
    /// the sample-domain step of one rate-control step unit.
    pub(crate) fn new(params: &RateParams, sample_step_scale: f64) -> Self {
        Self {
            absolute: max_quality_step(params, sample_step_scale),
            noise: NoiseFloor::new(params, sample_step_scale),
            keeps_cadence: params.quality_floor_cadence >= 0.5,
        }
    }

    /// Finest step any frame may use, in rate-control step units (0: no
    /// floor): the coarser of the two floors.
    /// Finest step any frame may use at `bpp` bits per pixel, in
    /// rate-control step units (0: no floor): the coarser of the two floors.
    pub(crate) fn step(&self, bpp: f64) -> f64 {
        self.absolute.max(self.noise.step(bpp))
    }

    /// Whether the noise-relative floor needs every inter frame's sigma.
    pub(crate) fn wants_noise(&self) -> bool {
        self.noise.enabled()
    }

    /// Take the next frame's measured still-block sigma ([`NoiseFloor::observe`]).
    pub(crate) fn observe(&mut self, key: bool, frame_sigma: Option<f64>) {
        self.noise.observe(key, frame_sigma);
    }

    /// Whether cadence base frames keep their offset below the floor (the
    /// floor then bounds the inter level).
    pub(crate) fn keeps_cadence(&self) -> bool {
        self.keeps_cadence
    }
}

/// Finest step any frame may use (`rate.max_quality_qp`), in the
/// backend's rate-control step units (`sample_step_scale` samples each);
/// 0 when off.
pub(crate) fn max_quality_step(params: &RateParams, sample_step_scale: f64) -> f64 {
    let qp = f64::from(params.max_quality_qp);
    if qp > DISABLED {
        H264_STEP_AT_QP0 * step_ratio(qp) / sample_step_scale
    } else {
        0.
    }
}

/// The noise-relative quality floor (`rate.noise_floor_scale`): the finest
/// step any frame may use is a multiple of the temporal noise sigma of the
/// still part of the picture.
///
/// What it skips: quantizer steps finer than the noise. On a still scene
/// from a live camera every frame differs from the last by sensor noise
/// alone; a step well below the noise sigma codes that noise into every
/// frame (and the QP cadence's base frames re-code it in a burst), so the
/// rate controller fills any target without the picture getting closer to
/// the scene (docs/analysis/static-noise-2026-11-14.md: AV1 Default at
/// 1 Mbps on a still webcam spends 65 kbit per frame at a flat clean-PSNR).
/// Why safe: the sigma is measured only on blocks whose best match is the
/// zero vector ([`residual_sigma`]), so detail and motion never read as
/// noise, and the floor lifts as soon as too little of the picture is still
/// (an inter frame without the estimate releases it at once). Keys, which
/// have no motion analysis, keep the estimate of the frames before them.
/// Light changes move the estimate within a few frames ([`SIGMA_SMOOTHING`]).
#[derive(Debug, Clone)]
pub(crate) struct NoiseFloor {
    /// Steps per unit of sigma; 0 when off.
    scale: f64,
    /// Pixel-domain step of one rate-control step unit of the codec.
    pixel_step_per_unit: f64,
    /// `rate.noise_floor_max_qp` / `rate.noise_floor_max_qp_starved`: the
    /// coarsest the floor may make the step, as an H.264 QP, on a generous
    /// and on a starved stream (`bpp_curve.rs`). At generous rates the
    /// floor may only trim very fine refinement: unclamped (k 16 at
    /// 1 Mbps) it let a slow light ramp lose 5 dB and kept an uncovered
    /// background 3.4 dB down until the next key.
    max_qp: (f64, f64),
    /// Running sigma of the still blocks; `None` before the first estimate
    /// and while the picture is not still enough to measure it.
    sigma: Option<f64>,
}

/// Weight of a frame's sigma in the running estimate: about four frames'
/// memory, as the analyzer smooths its sensor-noise estimate.
const SIGMA_SMOOTHING: f64 = 0.25;

impl NoiseFloor {
    pub(crate) fn new(params: &RateParams, sample_step_scale: f64) -> Self {
        Self {
            scale: f64::from(params.noise_floor_scale),
            pixel_step_per_unit: sample_step_scale,
            max_qp: (
                f64::from(params.noise_floor_max_qp_starved),
                f64::from(params.noise_floor_max_qp),
            ),
            sigma: None,
        }
    }

    /// Whether the floor is on (it then needs every inter frame's sigma).
    pub(crate) fn enabled(&self) -> bool {
        self.scale > 0.
    }

    /// Take the next frame's measured sigma (`None`: too little of it is
    /// still). Keys carry no measurement and keep the estimate.
    pub(crate) fn observe(&mut self, key: bool, frame_sigma: Option<f64>) {
        if key {
            return;
        }
        self.sigma = frame_sigma.map(|s| self.sigma.map_or(s, |p| p + SIGMA_SMOOTHING * (s - p)));
    }

    /// Finest step the floor allows at `bpp` bits per pixel, in
    /// rate-control step units, at most the clamp's step; 0 when off or
    /// without an estimate.
    pub(crate) fn step(&self, bpp: f64) -> f64 {
        let clamp_qp = bpp_curve::interpolate(bpp, self.max_qp.0, self.max_qp.1);
        let clamp = H264_STEP_AT_QP0 * step_ratio(clamp_qp) / self.pixel_step_per_unit;
        self.sigma.filter(|_| self.enabled()).map_or(0., |s| {
            (self.scale * s / self.pixel_step_per_unit).min(clamp)
        })
    }
}

/// Temporal noise of a frame, for the rate log: the median change per
/// sample of the still blocks (`still_sads`, the scene's level SADs of the
/// blocks whose superblock the search left at the zero vector, of the
/// frame's `blocks`), as the luma sigma of the noise that would produce
/// it. Unchanged
/// content predicts itself exactly, so what those blocks still differ by is
/// noise (sensor and source compression); moving content is left out.
/// Unlike the analyzer's sensor-noise estimate (flattest blocks only, which
/// already compressed sources leave clean), it also sees the grain and
/// flicker of textured areas. `None` when too few blocks are still to tell.
pub(crate) fn residual_sigma(
    still_sads: impl Iterator<Item = SceneSad>,
    blocks: usize,
) -> Option<f64> {
    // A block's level SAD: at most 16 * 255.
    sigma_of_median(still_sads.map(|sad| sad.level() as u32), blocks)
}

/// [`residual_sigma`] of the blocks' level SADs.
fn sigma_of_median(still_sads: impl Iterator<Item = u32>, blocks: usize) -> Option<f64> {
    // The median by counting, in the one pass that reads the blocks: SADs
    // below `COUNTED_SADS` (4 per level sample, far above any still block's
    // noise) are counted per value, the rare larger ones kept for a
    // selection that runs only when the median lies among them. Exact:
    // the same rank of the same values as selecting over all of them,
    // which cost more than reading the blocks (AV1 veryfast 720p, a static
    // clip: 0.48 M instructions a frame, 0.22 M with the counts).
    let mut counted = [0u32; COUNTED_SADS];
    let mut large: Vec<u32> = Vec::new();
    let mut still = 0usize;
    for sad in still_sads {
        still += 1;
        match counted.get_mut(sad as usize) {
            Some(count) => *count += 1,
            None => large.push(sad),
        }
    }
    if still == 0 || (still as f64) < MIN_STILL_FRACTION * blocks as f64 {
        return None;
    }
    let middle = still / 2;
    let median = value_at_rank(&counted, middle).unwrap_or_else(|| {
        let counted_blocks = still - large.len();
        let (_, &mut median, _) = large.select_nth_unstable(middle - counted_blocks);
        median
    });
    Some(luma_sigma(f64::from(median)))
}

/// The luma noise sigma that gives a still block the level SAD
/// `level_sad`. The SAD gives the level's sigma; the floor is a quantizer
/// step on luma samples, whose noise sigma is twice the level's: the one
/// factor, stated here.
fn luma_sigma(level_sad: f64) -> f64 {
    let level_sigma = level_sad / LEVEL_SAMPLES / f64::from(MEAN_ABS_DIFF_PER_SIGMA);
    f64::from(LUMA_SIGMA_PER_LEVEL_SIGMA) * level_sigma
}

/// The value at 0-based `rank` among the values `counts` counts
/// (`counts[v]` of value `v`), or `None` when fewer are counted.
fn value_at_rank(counts: &[u32], rank: usize) -> Option<u32> {
    let mut below = 0usize;
    for (value, &count) in counts.iter().enumerate() {
        below += count as usize;
        if rank < below {
            return Some(value as u32);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::RateModel;

    const H26X: f64 = RateModel::QP.sample_step_scale;
    const AC_LOOKUP: f64 = RateModel::AC_LOOKUP_QINDEX.sample_step_scale;

    fn step(qp: f32, sample_step_scale: f64) -> f64 {
        let mut params = crate::ParamOverrides::default();
        params.set("rate.max_quality_qp", qp);
        max_quality_step(&RateParams::from_overrides(&params), sample_step_scale)
    }

    #[test]
    fn absolute_floor_is_the_h264_step_in_every_codec() {
        // H.264 QP 24: 2^(24/6) = 16 rate-control units, a 10-sample step;
        // 80 units of an eighth of a sample in AV1, VP9 and AV2 (whose
        // models share the AC lookup's scale; AV2 once used 1 and set the
        // ceiling 8x too fine).
        assert!((step(24., H26X) - 16.).abs() < 1e-9);
        assert!((step(24., AC_LOOKUP) - 80.).abs() < 1e-9);
        assert_eq!(step(0., H26X), 0.);
    }

    /// Bits per pixel of a starved stream: the floor's clamp (QP 30) is
    /// far coarser than these tests' floors.
    const STARVED_BPP: f64 = 0.001;

    #[test]
    fn a_generous_stream_clamps_the_noise_floor() {
        let mut params = crate::ParamOverrides::default();
        params.set("rate.noise_floor_scale", 16.);
        let mut floor = NoiseFloor::new(&RateParams::from_overrides(&params), H26X);
        floor.observe(false, Some(1.));
        // 16 x sigma 1 is a 16-sample step; at 1 bit per pixel the clamp is
        // H.264 QP 16: 0.625 * 2^(16/6) samples, 2^(16/6) units; starved,
        // QP 30 (20 samples) does not bind.
        assert!((floor.step(1.) - step_ratio(16.)).abs() < 1e-9);
        assert!((floor.step(STARVED_BPP) - 16. / H264_STEP_AT_QP0).abs() < 1e-9);
    }

    #[test]
    fn noise_floor_follows_the_still_sigma_and_lifts_without_it() {
        let mut params = crate::ParamOverrides::default();
        params.set("rate.noise_floor_scale", 4.);
        let mut floor = NoiseFloor::new(&RateParams::from_overrides(&params), H26X);
        assert_eq!(floor.step(STARVED_BPP), 0.);
        floor.observe(false, Some(1.));
        // 4 x sigma 1 = a 4-sample step, in 0.625-sample H.264 units.
        assert!((floor.step(STARVED_BPP) - 6.4).abs() < 1e-9);
        floor.observe(true, None);
        assert!(
            (floor.step(STARVED_BPP) - 6.4).abs() < 1e-9,
            "a key keeps the estimate"
        );
        floor.observe(false, None);
        assert_eq!(
            floor.step(STARVED_BPP),
            0.,
            "a moving frame lifts the floor"
        );
        let off = NoiseFloor::new(
            &RateParams::from_overrides(&crate::ParamOverrides::default()),
            H26X,
        );
        assert!(!off.enabled());
    }

    #[test]
    fn residual_sigma_needs_enough_still_blocks() {
        // A level SAD of 16 is 1 a level sample: a level sigma of
        // 1 / 1.128, a luma sigma of twice that.
        let sigma = sigma_of_median(std::iter::repeat_n(16, 30), 100).unwrap();
        assert!((sigma - 2. / f64::from(MEAN_ABS_DIFF_PER_SIGMA)).abs() < 1e-9);
        assert!(sigma_of_median(std::iter::empty(), 10).is_none());
    }

    /// The counted median is the selected one, whichever side of
    /// `COUNTED_SADS` it falls on.
    #[test]
    fn residual_sigma_is_the_median_of_the_still_sads() {
        let mut state = 0x2545_f491u32;
        let mut next = |range: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) % range
        };
        for (count, range) in [
            (1, 300),
            (2, 300),
            (97, 64),
            (500, 600),
            (501, 4000),
            (64, 2),
        ] {
            let sads: Vec<u32> = (0..count).map(|_| next(range)).collect();
            let mut sorted = sads.clone();
            sorted.sort_unstable();
            let median = f64::from(sorted[sorted.len() / 2]);
            let sigma = sigma_of_median(sads.iter().copied(), sads.len()).unwrap();
            let expected = luma_sigma(median);
            assert_eq!(sigma, expected, "{count} SADs below {range}");
        }
    }
}
