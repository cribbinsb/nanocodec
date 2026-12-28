//! Quality-led coding (`RateControlConfig::for_quality`): the quality asked for
//! is held for as long as the content fits the ceiling, no window passes
//! the ceiling, and both change while the stream runs.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, ParamOverrides, RateControlConfig,
    SessionSwitches, StreamSignal,
};

const WIDTH: usize = 160;
const HEIGHT: usize = 96;
/// Pictures a second, as a recording keeps them.
const FPS: u32 = 5;
/// A key every four seconds.
const KEY_PERIOD: u32 = 4 * FPS;
/// The ceiling's window: [`FPS`] pictures a second for ten seconds.
const WINDOW_MS: u32 = 10_000;
const WINDOW_PICTURES: usize = 50;
/// A ceiling no picture here comes near.
const ROOMY_BPS: u64 = 20_000_000;

/// Textured content moving `speed` samples a picture.
fn frame(index: usize, speed: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let (u, w) = (x + speed * index, y + index * speed / 3);
                *v = ((u * 37 + w * 91 + (u * w) % 23) % 211) as u8;
            }
        }
    }
    picture
}

fn encoder<B: CodecBackend>(codec: Codec, quantizer: u32) -> Encoder<B> {
    let mut params = ParamOverrides::default();
    SessionSwitches {
        fixed_qp: true,
        ..SessionSwitches::default()
    }
    .apply(&mut params);
    Encoder::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: FPS, den: 1 },
        quantizer,
        intra_period: KEY_PERIOD,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap()
}

/// Each picture's quantizer and bits, the settings changing at the inputs
/// `settings` names.
fn code<B: CodecBackend>(
    codec: Codec,
    frames: usize,
    speed: usize,
    settings: &[(usize, RateControlConfig)],
) -> Vec<(u32, u64)> {
    let mut encoder = encoder::<B>(codec, settings[0].1.quality_quantizer.unwrap());
    (0..frames)
        .map(|index| {
            if let Some((_, config)) = settings.iter().find(|(at, _)| *at == index) {
                encoder.set_rate_control(*config).unwrap();
            }
            let coded = encoder.encode(&frame(index, speed));
            (coded.metadata.quantizer, coded.data.len() as u64 * 8)
        })
        .collect()
}

/// The coarsest quantizer of each key period.
fn coarsest(pictures: &[(u32, u64)]) -> Vec<u32> {
    pictures
        .chunks(KEY_PERIOD as usize)
        .map(|period| period.iter().map(|p| p.0).max().unwrap())
        .collect()
}

fn holds_its_quality<B: CodecBackend>(codec: Codec, quality: u32) {
    // Two minutes: nothing saved in one key period is spent in a later one.
    let settings = [(
        0,
        RateControlConfig::for_quality(quality, ROOMY_BPS, WINDOW_MS),
    )];
    for speed in [0, 3] {
        let pictures = code::<B>(codec, 600, speed, &settings);
        let periods = coarsest(&pictures);
        assert!(
            periods[1..].iter().all(|&q| q == periods[1]),
            "{codec:?} speed {speed}: {periods:?}"
        );
        let at_quality = pictures.iter().filter(|p| p.0 == quality).count();
        assert!(at_quality * 4 >= pictures.len(), "{codec:?}: {at_quality}");
        for (index, key) in pictures.iter().step_by(KEY_PERIOD as usize).enumerate() {
            assert_eq!(key.0, pictures[0].0, "{codec:?} key {index}");
            assert!(key.0 < quality);
        }
    }
}

#[test]
fn a_roomy_ceiling_leaves_the_quality_alone() {
    holds_its_quality::<nc_h264::H264Backend>(Codec::H264, 30);
    holds_its_quality::<nc_hevc::HevcBackend>(Codec::Hevc, 30);
    holds_its_quality::<nc_av1::Av1Backend>(Codec::Av1, 130);
    holds_its_quality::<nc_vp9::Vp9Backend>(Codec::Vp9, 130);
}

/// The most bits of any window of `pictures`.
fn busiest_window(pictures: &[(u32, u64)]) -> u64 {
    pictures
        .windows(WINDOW_PICTURES)
        .map(|window| window.iter().map(|p| p.1).sum())
        .max()
        .unwrap()
}

#[test]
fn no_window_passes_the_ceiling() {
    let free = code::<nc_h264::H264Backend>(
        Codec::H264,
        200,
        3,
        &[(0, RateControlConfig::for_quality(26, ROOMY_BPS, WINDOW_MS))],
    );
    let ceiling = busiest_window(&free) / 10 / 2;
    let held = code::<nc_h264::H264Backend>(
        Codec::H264,
        200,
        3,
        &[(0, RateControlConfig::for_quality(26, ceiling, WINDOW_MS))],
    );
    let busiest = busiest_window(&held);
    assert!(
        busiest <= ceiling * 10,
        "{busiest} bits against {ceiling} bit/s"
    );
    // The ceiling is used, not hidden from.
    assert!(
        busiest * 2 >= ceiling * 10,
        "{busiest} bits against {ceiling} bit/s"
    );
}

#[test]
fn quality_and_ceiling_change_while_running() {
    let quality = |q, bps| RateControlConfig::for_quality(q, bps, WINDOW_MS);
    let switch = 2 * KEY_PERIOD as usize;
    let coarser = code::<nc_h264::H264Backend>(
        Codec::H264,
        2 * switch,
        3,
        &[
            (0, quality(26, ROOMY_BPS)),
            (switch, quality(36, ROOMY_BPS)),
        ],
    );
    let periods = coarsest(&coarser);
    assert!(periods[1] < 36 && periods[3] >= 36, "{periods:?}");
    let bits = |pictures: &[(u32, u64)]| pictures.iter().map(|p| p.1).sum::<u64>();
    let ceiling = bits(&coarser[..switch]) / 8 / 3;
    let capped = code::<nc_h264::H264Backend>(
        Codec::H264,
        2 * switch,
        3,
        &[(0, quality(26, ROOMY_BPS)), (switch, quality(26, ceiling))],
    );
    assert!(bits(&capped[switch..]) < bits(&capped[..switch]) / 2);
}

#[test]
fn settings_out_of_range_are_refused() {
    let mut encoder = encoder::<nc_h264::H264Backend>(Codec::H264, 30);
    let mut outside = RateControlConfig::for_quality(30, ROOMY_BPS, WINDOW_MS);
    outside.max_quantizer = Some(28);
    assert!(encoder.set_rate_control(outside).is_err());
    let too_long = RateControlConfig::for_quality(30, ROOMY_BPS, 100 * WINDOW_MS);
    assert!(encoder.set_rate_control(too_long).is_err());
}
