//! The kept picture's noise-skipped share through the rate control trait
//! (`KeptStats::noise_skipped_share`): the share of the picture the
//! encoder's noise skip (`decision.noise_skip`, on in the still-camera
//! setting) coded as skips, which the skip-aware budget (`rate.skip_budget`)
//! reads. On a still, noisy scene with the still-camera setting, inter
//! pictures report a share above 0; without the noise skip every share is
//! 0. Every kept coded picture reports one, and none exceeds the whole
//! picture on a size that is not a multiple of the block size (review
//! 2026-12-07: counting skipped edge blocks' padding reported 1.049 on
//! 122x90).
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Decision, Encoder, EncoderConfig, Feedback, FrameParams, FrameRate,
    ParamOverrides, RateConfig, RateControl, RateControlConfig, Retry, StreamSignal,
    still_camera_params,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A size of whole blocks, and one whose right and bottom blocks are
/// partly padding.
const SIZES: [(usize, usize); 2] = [(128, 96), (122, 90)];
const FRAMES: usize = 12;
/// The step every picture is coded at, sample levels.
const STEP: f64 = 16.;
/// The source's luma noise amplitude (± samples): a still camera's sensor
/// noise, what the noise skip targets.
const NOISE: u32 = 3;

/// A small deterministic generator, so the clip needs no crate.
fn noise(seed: u32) -> u32 {
    let mut x = seed.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^ (x >> 12)
}

/// A still gradient with ±[`NOISE`] luma noise that changes every frame.
fn frame((width, height): (usize, usize), index: usize) -> Picture {
    let mut picture = Picture::new(width, height, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        let luma = plane == PlaneIndex::Y;
        for y in 0..view.height() {
            let row = view.width();
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let seed = ((index * height + y) * row + x) as u32;
                let jitter = if luma {
                    (noise(seed) % (2 * NOISE + 1)) as usize
                } else {
                    NOISE as usize
                };
                *v = (60 + x + y + jitter) as u8;
            }
        }
    }
    picture
}

/// Codes every picture at [`STEP`] and records each kept picture's share.
struct Probe {
    shares: Arc<Mutex<Vec<Option<f64>>>>,
}

impl RateControl for Probe {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn compute(&mut self, _frame: &FrameParams<'_>) -> Decision<'_> {
        Decision::code(STEP)
    }

    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        if let Feedback::Kept(_, stats) = event {
            self.shares.lock().unwrap().push(stats.noise_skipped_share);
        }
        None
    }
}

/// Each kept picture's share at `size`, with the still-camera setting or
/// without.
fn shares<B: CodecBackend>(
    codec: Codec,
    size: (usize, usize),
    still_camera: bool,
) -> Vec<Option<f64>> {
    let params = if still_camera {
        still_camera_params()
    } else {
        ParamOverrides::default()
    };
    let config = EncoderConfig {
        codec,
        width: size.0,
        height: size.1,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 60,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    };
    let mut encoder = Encoder::<B>::new(config).unwrap();
    let shares = Arc::new(Mutex::new(Vec::new()));
    let probe = Probe {
        shares: Arc::clone(&shares),
    };
    encoder
        .set_rate_controller(Box::new(probe), RateControlConfig::new(500_000))
        .unwrap();
    for index in 0..FRAMES {
        encoder.encode(&frame(size, index));
    }
    std::mem::take(&mut *shares.lock().unwrap())
}

fn noise_skip_reports_its_share<B: CodecBackend>(codec: Codec) {
    for size in SIZES {
        let still = shares::<B>(codec, size, true);
        assert_eq!(still.len(), FRAMES, "{codec:?} {size:?}");
        assert!(
            still
                .iter()
                .all(|s| s.is_some_and(|s| (0. ..=1.).contains(&s))),
            "{codec:?} {size:?}: {still:?}"
        );
        assert!(
            still[1..].iter().any(|s| s.is_some_and(|s| s > 0.)),
            "{codec:?} {size:?}: nothing noise-skipped: {still:?}"
        );
        let plain = shares::<B>(codec, size, false);
        assert!(
            plain.iter().all(|&s| s == Some(0.)),
            "{codec:?} {size:?}: {plain:?}"
        );
    }
}

#[test]
fn the_noise_skipped_share_reaches_a_controller_on_h264() {
    noise_skip_reports_its_share::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn the_noise_skipped_share_reaches_a_controller_on_av1() {
    noise_skip_reports_its_share::<nc_av1::Av1Backend>(Codec::Av1);
}
