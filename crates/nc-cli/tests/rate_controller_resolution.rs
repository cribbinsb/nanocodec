//! Adaptive coded resolution (`resolution.adaptive`, an AV1 default) under
//! a controller through the rate control trait (`rate_control/api.rs`): it
//! reads the controller's inter level, so a stream held past the codec's coarsest step on smooth content
//! switches to the half size.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Decision, Encoder, EncoderConfig, Feedback, FrameParams, FrameRate, ParamOverrides, RateConfig,
    RateControl, RateControlConfig, Retry, StreamSignal,
};
use std::time::Duration;

const WIDTH: usize = 256;
const HEIGHT: usize = 144;
const FRAMES: usize = 120;

/// A smooth gradient drifting one sample a frame: little lost to halving.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                *v = (40 + (x + index) / 3 + y / 2).min(255) as u8;
            }
        }
    }
    picture
}

/// Asks for the coarsest step the encoder maps (the encoder clamps it).
struct Coarsest {
    step: f64,
}

impl RateControl for Coarsest {
    fn configure(&mut self, config: &RateConfig) {
        self.step = config.step_range.1;
    }

    fn advance(&mut self, _: Duration) {}

    fn compute(&mut self, _: &FrameParams<'_>) -> Decision<'_> {
        Decision::code(self.step)
    }

    fn feedback(&mut self, _: Feedback<'_>) -> Option<Retry> {
        None
    }
}

#[test]
fn a_plugged_stream_past_the_coarsest_step_codes_at_half_size_on_av1() {
    let config = EncoderConfig {
        codec: nc_encoder::Codec::Av1,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 120,
        intra_period: 600,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: ParamOverrides::default(),
    };
    let mut encoder = Encoder::<nc_av1::Av1Backend>::new(config).unwrap();
    encoder
        .set_rate_controller(
            Box::new(Coarsest { step: 0. }),
            RateControlConfig::new(20_000),
        )
        .unwrap();
    let half = (WIDTH / 2, HEIGHT / 2);
    let switched = (0..FRAMES).position(|index| {
        encoder.encode(&frame(index));
        encoder.reconstruction_size() == half
    });
    assert!(switched.is_some(), "never coded at half size");
}
