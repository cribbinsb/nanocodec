//! A mid-stream rate reconfiguration (`Encoder::set_rate_control`) under
//! the default controller: each setting the caller changes reaches the
//! controller's engine (`default_controller.rs` `engine_config`), not only those
//! the trait's `RateConfig` names.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, Encoder, EncoderConfig, FrameRate, ParamOverrides, RateControlConfig, StreamSignal,
};

const WIDTH: usize = 160;
const HEIGHT: usize = 96;
const FRAMES: usize = 40;
/// The input the second settings take effect at.
const SWITCH: usize = 20;
/// Inputs between keys: a periodic key after [`SWITCH`] reads the key
/// settings.
const KEY_PERIOD: u32 = 16;
/// [`tight`]'s target, bits per second, and buffer, ms.
const TIGHT_BPS: u64 = 30_000;
const TIGHT_BUFFER_MS: u32 = 100;
/// The block terms, off: the settings alone move the stream.
const PARITY: [(&str, f32); 2] = [("rate.key_aq_qp", 0.), ("rate.base_mc_aq_qp", 0.)];

/// Moving textured content: every rate setting acts on it.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let (u, w) = (x + 3 * index, y + index);
                *v = ((u * 37 + w * 91 + (u * w) % 23) % 211) as u8;
            }
        }
    }
    picture
}

/// The packets of the stream coded with `first` from the start and `second`
/// from [`SWITCH`], with [`PARITY`] set.
fn packets(first: RateControlConfig, second: RateControlConfig) -> Vec<Vec<u8>> {
    let mut params = ParamOverrides::default();
    for (name, value) in PARITY {
        params.set(name, value);
    }
    let config = EncoderConfig {
        codec: Codec::H264,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: KEY_PERIOD,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    };
    let mut encoder = Encoder::<nc_h264::H264Backend>::new(config).unwrap();
    encoder.set_rate_control(first).unwrap();
    (0..FRAMES)
        .map(|index| {
            if index == SWITCH {
                encoder.set_rate_control(second).unwrap();
            }
            encoder.encode(&frame(index)).data
        })
        .collect()
}

/// The switch from `first` to `second` reaches the controller: the
/// packets after [`SWITCH`] differ from those of a stream kept at `first`.
fn assert_reaches(what: &str, first: RateControlConfig, second: RateControlConfig) {
    let (switched, kept) = (packets(first, second), packets(first, first));
    assert!(
        switched[..SWITCH] == kept[..SWITCH],
        "{what}: before the switch"
    );
    assert!(switched != kept, "{what}: the switch changed nothing");
}

fn base() -> RateControlConfig {
    let mut config = RateControlConfig::new(150_000);
    config.buffer_ms = 300;
    config
}

/// A buffer the pictures fill, where a strict buffer re-codes.
fn tight() -> RateControlConfig {
    let mut config = RateControlConfig::new(TIGHT_BPS);
    config.buffer_ms = TIGHT_BUFFER_MS;
    config
}

#[test]
fn a_mid_stream_strict_buffer_reaches_the_controller() {
    let mut strict = tight();
    strict.strict_buffer = true;
    assert_reaches("strict on", tight(), strict);
    assert_reaches("strict off", strict, tight());
}

#[test]
fn a_mid_stream_max_step_reaches_the_controller() {
    let mut tight = base();
    tight.max_step = Some(1);
    // (Unset again, the bound no longer binds this clip: the step back
    // codes as the bound did.)
    assert_reaches("max step 1", base(), tight);
}

/// The key boost alone, changed mid-stream, reaches the engine from the
/// next periodic key (review 2026-12-07: set to 1, it changed seven
/// packets on the former built-in controller and none on the default one).
#[test]
fn a_mid_stream_keyframe_boost_reaches_the_controller() {
    let changed = RateControlConfig {
        keyframe_boost: 1.,
        ..base()
    };
    assert_reaches("key boost 1", base(), changed);
}
