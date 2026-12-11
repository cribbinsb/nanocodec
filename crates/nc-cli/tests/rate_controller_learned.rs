//! The default controller's learned size model
//! (`rate_control/size_model/learned.rs`) as the encoder builds it: the
//! limits and context the encoder hands it, read back from the
//! controller's state (`Encoder::rate_controller_state`).
#![allow(
    clippy::disallowed_methods,
    reason = "synthetic test inputs and checks: never an encoder decision"
)]
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, Encoder, EncoderConfig, FrameRate, LEARNED_SIGNALLED_STEP_STATE, ParamOverrides,
    RateControlConfig, StreamSignal,
};

const WIDTH: usize = 128;
const HEIGHT: usize = 64;

/// A textured picture panning a sample per frame.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                *v = (100. + 50. * ((x + index) as f64 * 0.3 + y as f64 * 0.2).sin()) as u8;
            }
        }
    }
    picture
}

/// The step the learned model treats as signalled, after two pictures of an
/// H.264 stream at 40 kbit/s with the caller's coarsest quantizer `max`.
fn signalled_step(max: Option<u32>) -> f64 {
    let params = ParamOverrides::default();
    let mut encoder = Encoder::<nc_h264::H264Backend>::new(EncoderConfig {
        codec: Codec::H264,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 150,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    encoder
        .set_rate_control(RateControlConfig {
            max_quantizer: max,
            ..RateControlConfig::new(40_000)
        })
        .unwrap();
    for index in 0..2 {
        encoder.encode(&frame(index));
    }
    encoder
        .rate_controller_state()
        .iter()
        .find(|(name, _)| *name == LEARNED_SIGNALLED_STEP_STATE)
        .map(|&(_, step)| step)
        .unwrap()
}

/// Without a caller bound the encoder plans past the codec's coarsest
/// quantizer (lambda headroom) but signals at most that quantizer: the
/// learned model is given the coarsest native step, the same as with the
/// bound set to it, not the planning limit (review 2026-12-09, finding 1).
/// A finer caller bound is its limit.
#[test]
fn the_learned_model_forecasts_at_the_signalled_limit() {
    let unbounded = signalled_step(None);
    assert!(unbounded.is_finite());
    assert_eq!(unbounded, signalled_step(Some(51)));
    assert!(signalled_step(Some(40)) < unbounded);
}
