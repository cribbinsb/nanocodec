//! The per-section choices' exchange rate on a live encoder
//! (`RateControlConfig::compute_weight`, `rate.compute_weight`): a caller
//! raising it mid-stream changes the sections chosen after the change and
//! nothing before it; asking for the preset's own rate changes nothing; a
//! weight outside the parameter's range (NaN, infinite, negative, over 100)
//! is refused and changes nothing.
#![allow(
    clippy::disallowed_methods,
    reason = "synthetic test inputs and checks: never an encoder decision"
)]
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, Encoder, EncoderConfig, FrameRate, ParamOverrides, RateControlConfig, StreamSignal,
};

const WIDTH: usize = 192;
const HEIGHT: usize = 128;
const FRAMES: usize = 48;
/// The input the weight changes at.
const CHANGE: usize = 16;
const TARGET_BPS: u64 = 200_000;

/// A still textured scene with a square moving across it.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        let height = view.height();
        for y in 0..height {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let square = (x / 2 + 3 * index) % 64 < 16 && y < height / 2;
                *v = if square {
                    220
                } else {
                    (100. + 50. * (x as f64 * 0.21 + y as f64 * 0.13).sin()) as u8
                };
            }
        }
    }
    picture
}

/// What happens to the exchange rate at input [`CHANGE`].
#[derive(Clone, Copy)]
enum Change {
    /// The rate settings are left alone.
    Never,
    /// They are sent again with this `compute_weight` (`None`: the preset's).
    To(Option<f64>),
    /// They are sent again with this out-of-range weight, which is refused.
    Refused(f64),
}

/// The packets of an H.264 stream with `change`, and the option chosen at
/// each input (the rate log's `sf_in_force`).
fn coded(change: Change) -> (Vec<Vec<u8>>, Vec<f64>) {
    let mut encoder = Encoder::<nc_h264::H264Backend>::new(EncoderConfig {
        codec: Codec::H264,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 300,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: ParamOverrides::default(),
    })
    .unwrap();
    let rate = RateControlConfig::new(TARGET_BPS);
    encoder.set_rate_control(rate).unwrap();
    let mut packets = Vec::new();
    let mut choices = Vec::new();
    for index in 0..FRAMES {
        if index == CHANGE {
            match change {
                Change::Never => {}
                Change::To(compute_weight) => encoder
                    .set_rate_control(RateControlConfig {
                        compute_weight,
                        ..rate
                    })
                    .unwrap(),
                Change::Refused(weight) => assert!(
                    encoder
                        .set_rate_control(RateControlConfig {
                            compute_weight: Some(weight),
                            ..rate
                        })
                        .is_err(),
                    "{weight} taken"
                ),
            }
        }
        packets.push(encoder.encode(&frame(index)).data);
        choices.push(
            encoder
                .rate_controller_state()
                .iter()
                .find(|(name, _)| *name == "sf_in_force")
                .map_or(f64::NAN, |&(_, value)| value),
        );
    }
    (packets, choices)
}

#[test]
fn a_raised_compute_weight_changes_only_the_sections_after_it() {
    let (plain, plain_choices) = coded(Change::Never);
    let (cheaper, cheaper_choices) = coded(Change::To(Some(50.)));
    assert_eq!(plain[..CHANGE], cheaper[..CHANGE]);
    assert_ne!(
        plain_choices[CHANGE..],
        cheaper_choices[CHANGE..],
        "{plain_choices:?} {cheaper_choices:?}"
    );
}

#[test]
fn the_presets_own_compute_weight_changes_nothing() {
    let (plain, _) = coded(Change::Never);
    let (unset, _) = coded(Change::To(None));
    assert_eq!(plain, unset);
}

/// A live weight outside `rate.compute_weight`'s range is refused and leaves
/// the choice and the settings as they were: the stream is the one coded
/// without the update (pre-review of the 2026-12-09 stack, finding 8).
#[test]
fn an_out_of_range_compute_weight_is_refused_and_changes_nothing() {
    let (plain, plain_choices) = coded(Change::Never);
    for weight in [f64::NAN, f64::INFINITY, -1., 100.5] {
        let (refused, choices) = coded(Change::Refused(weight));
        assert_eq!(plain, refused, "{weight}");
        assert_eq!(
            plain_choices
                .iter()
                .map(|c| c.to_bits())
                .collect::<Vec<_>>(),
            choices.iter().map(|c| c.to_bits()).collect::<Vec<_>>(),
            "{weight}"
        );
    }
}
