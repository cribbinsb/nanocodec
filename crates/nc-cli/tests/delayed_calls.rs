//! Calls that arrive in the middle of a pair (`structure.delay_frames`,
//! `nc-encoder` `encoder/delay_queue.rs`), H.264, HEVC, VVC, AV1, AV2 and VP9, at both points: while an
//! input is held, and after the anchor is returned but before the picture between.
//! A key request or loss report keeps for the next input and leaves the pair whole;
//! calls that would misorder or drop the held input are refused without
//! disturbing it; AV1's coded size may switch.
#![allow(
    clippy::disallowed_methods,
    reason = "synthetic test inputs and checks: never an encoder decision"
)]
use nc_common::RawFrame;
use nc_encoder::{
    Codec, CodecBackend, ConfigError, EncodedFrame, Encoder, EncoderConfig, FrameRate, FrameType,
    ParamOverrides, RateControlConfig, StreamSignal, TemporalPattern,
};

use crate::delayed_repeats::{HEIGHT, WIDTH, decoded, frame, mid_quantizer, picture_bytes};
use crate::rate_controller_block_syntax::Fixed;

/// Inputs of each stream; after the key at 0, odd ones wait and even ones are
/// anchors.
const INPUTS: usize = 12;

/// Where in a pair a call is made.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Point {
    /// Input 5 was copied and waits.
    Held,
    /// The anchor, input 6, was returned; input 5 is due.
    AnchorReturned,
}

const POINTS: [Point; 2] = [Point::Held, Point::AnchorReturned];

impl Point {
    /// The input whose arrival leads to it.
    fn input(self) -> usize {
        match self {
            Self::Held => 5,
            Self::AnchorReturned => 6,
        }
    }
}

struct Coded {
    frame: EncodedFrame,
    recon: Vec<u8>,
}

/// The temporal pattern of a stream and its temporal layers.
type Structure = (TemporalPattern, u8);

const PAIRS: Structure = (TemporalPattern::Pairs, 1);

fn config(codec: Codec, (pattern, layers): Structure) -> EncoderConfig {
    let mut params = ParamOverrides::default();
    params.set("structure.delay_frames", 1.);
    // H.264 codes three layers unless told otherwise.
    params.set("layers.count", f32::from(layers));
    params.set("structure.pattern", f32::from(pattern.code()));
    EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: mid_quantizer(codec),
        intra_period: 1000,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: layers,
        signal: StreamSignal::default(),
        params,
    }
}

/// Code [`INPUTS`] inputs, `call` made at `point`; the pictures in coding order.
fn code<B: CodecBackend>(
    encoder: &mut Encoder<B>,
    point: Point,
    call: impl FnOnce(&mut Encoder<B>, &[Coded]),
) -> Vec<Coded> {
    let mut coded = Vec::new();
    let mut call = Some(call);
    let take = |encoder: &Encoder<B>, coded: &mut Vec<Coded>, frame: Option<EncodedFrame>| {
        let recon = picture_bytes(encoder.reconstruction());
        let returned = frame.is_some();
        coded.extend(frame.map(|frame| Coded { frame, recon }));
        returned
    };
    for input in 0..INPUTS {
        let source = frame(input);
        let returned = encoder
            .encode_delayed(&RawFrame::from_picture(&source), None)
            .unwrap();
        take(encoder, &mut coded, returned);
        if input == point.input() {
            call.take().unwrap()(encoder, &coded);
        }
        loop {
            let waiting = encoder.encode_waiting();
            if !take(encoder, &mut coded, waiting) {
                break;
            }
        }
    }
    let last = encoder.finish_delayed();
    take(encoder, &mut coded, last);
    coded
}

/// Every input was coded once, and the decoder shows `coded` in display order.
fn check_shown(codec: Codec, coded: &[Coded], case: &str) {
    let mut display: Vec<&Coded> = coded.iter().collect();
    display.sort_by_key(|c| c.frame.metadata.input);
    let shown = decoded(codec, coded.iter().map(|c| &c.frame.data[..]));
    assert_eq!(shown.len(), display.len(), "{case}: a picture an input");
    for (picture, c) in shown.iter().zip(display) {
        let input = c.frame.metadata.input;
        assert!(*picture == c.recon, "{case}: input {input}");
    }
}

fn check_inputs(coded: &[Coded], case: &str) {
    let mut inputs: Vec<u64> = coded.iter().map(|c| c.frame.metadata.input).collect();
    inputs.sort_unstable();
    assert!(inputs.into_iter().eq(0..INPUTS as u64), "{case}");
}

/// A key asked for by `ask`, in a stream begun by `begin`, codes the next input, and the stream decodes, from
/// that key alone too.
fn key_is_the_next_input<B: CodecBackend>(
    (codec, structure, what): (Codec, Structure, &str),
    begin: impl Fn(&mut Encoder<B>),
    ask: impl Fn(&mut Encoder<B>, &[Coded]),
) {
    for point in POINTS {
        let case = format!("{codec:?}, {structure:?}, {what}, {point:?}");
        let mut encoder = Encoder::<B>::new_delayed(config(codec, structure)).unwrap();
        begin(&mut encoder);
        let coded = code(&mut encoder, point, &ask);
        check_inputs(&coded, &case);
        let keys: Vec<u64> = coded
            .iter()
            .filter(|c| c.frame.metadata.frame_type == FrameType::Key)
            .map(|c| c.frame.metadata.input)
            .collect();
        assert_eq!(keys, [0, point.input() as u64 + 1], "{case}");
        check_shown(codec, &coded, &case);
        let second = coded
            .iter()
            .rposition(|c| c.frame.metadata.frame_type == FrameType::Key)
            .unwrap();
        check_shown(
            codec,
            &coded[second..],
            &format!("{case}, joined at the key"),
        );
    }
}

/// The last picture that others predict from is lost and reported: the next
/// input is a key. The last one nothing predicts from is lost: no key.
fn lose_the_last<B: CodecBackend>(codec: Codec, structure: Structure) {
    key_is_the_next_input::<B>(
        (codec, structure, "loss"),
        |_| {},
        |encoder, coded| {
            let lost = coded.iter().rfind(|c| c.frame.metadata.input % 2 == 0);
            encoder.report_loss(lost.unwrap().frame.metadata.index);
        },
    );
    for point in POINTS {
        let mut encoder = Encoder::<B>::new_delayed(config(codec, structure)).unwrap();
        let coded = code(&mut encoder, point, |encoder, coded| {
            let lost = coded.iter().rfind(|c| c.frame.metadata.input % 2 == 1);
            encoder.report_loss(lost.unwrap().frame.metadata.index);
        });
        let is_key = |c: &&Coded| c.frame.metadata.frame_type == FrameType::Key;
        assert_eq!(
            coded.iter().filter(is_key).count(),
            1,
            "{codec:?} {structure:?}"
        );
    }
}

/// An anchor is lost and reported before its picture between is coded, and
/// again once the key that repairs it is out.
fn lose_an_anchor<B: CodecBackend>(codec: Codec, structure: Structure) {
    // The picture between names the lost anchor, so a receiver knows that it
    // cannot show it; and a late report of a repaired loss costs no second key.
    let mut encoder = Encoder::<B>::new_delayed(config(codec, structure)).unwrap();
    let coded = code(&mut encoder, Point::AnchorReturned, |encoder, coded| {
        encoder.report_loss(coded.last().unwrap().frame.metadata.index);
    });
    let at = |input: u64| {
        let of_input = |c: &&Coded| c.frame.metadata.input == input;
        &coded.iter().find(of_input).unwrap().frame.metadata
    };
    assert!(at(5).references.iter().any(|index| index == at(6).index));
    assert_eq!(at(7).references.iter().count(), 0);
    encoder.report_loss(at(6).index);
    let source = frame(INPUTS);
    let next = encoder.encode_delayed(&RawFrame::from_picture(&source), None);
    assert!(next.unwrap().is_none(), "{codec:?}: a pair begins, no key");
}

#[test]
fn a_key_request_keeps_for_the_next_input() {
    fn check<B: CodecBackend>(codec: Codec) {
        key_is_the_next_input::<B>(
            (codec, PAIRS, "request"),
            |_| {},
            |encoder, _| encoder.request_keyframe(),
        );
    }
    check::<nc_h264::H264Backend>(Codec::H264);
    check::<nc_hevc::HevcBackend>(Codec::Hevc);
    check::<nc_vvc::VvcBackend>(Codec::Vvc);
    check::<nc_av1::Av1Backend>(Codec::Av1);
    check::<nc_vp9::Vp9Backend>(Codec::Vp9);
    check::<nc_av2::Av2Backend>(Codec::Av2);
}

/// A controller that returns block maps, installed within a pair on a stream
/// without their syntax, has its key at the next input.
#[test]
fn a_new_block_syntax_keeps_for_the_next_input() {
    fn check<B: CodecBackend>(codec: Codec) {
        let install = |encoder: &mut Encoder<B>, maps| {
            let rate = RateControlConfig::new(500_000);
            encoder
                .set_rate_controller(Fixed::boxed(maps), rate)
                .unwrap();
        };
        key_is_the_next_input::<B>(
            (codec, PAIRS, "block syntax"),
            |encoder| install(encoder, false),
            |encoder, _| install(encoder, true),
        );
    }
    check::<nc_h264::H264Backend>(Codec::H264);
    check::<nc_hevc::HevcBackend>(Codec::Hevc);
    check::<nc_vvc::VvcBackend>(Codec::Vvc);
    check::<nc_av1::Av1Backend>(Codec::Av1);
    check::<nc_vp9::Vp9Backend>(Codec::Vp9);
    check::<nc_av2::Av2Backend>(Codec::Av2);
}

#[test]
fn a_loss_report_keeps_for_the_next_input() {
    let layered = TemporalPattern::LayeredPairs;
    let in_order = (TemporalPattern::ThreeLayer, 3);
    for structure in [PAIRS, (layered, 3), in_order] {
        lose_the_last::<nc_h264::H264Backend>(Codec::H264, structure);
        lose_the_last::<nc_hevc::HevcBackend>(Codec::Hevc, structure);
        lose_the_last::<nc_vvc::VvcBackend>(Codec::Vvc, structure);
    }
    for structure in [PAIRS, (layered, 1), in_order] {
        lose_the_last::<nc_av1::Av1Backend>(Codec::Av1, structure);
        lose_the_last::<nc_vp9::Vp9Backend>(Codec::Vp9, structure);
        lose_the_last::<nc_av2::Av2Backend>(Codec::Av2, structure);
    }
    for structure in [PAIRS, (layered, 1)] {
        lose_an_anchor::<nc_h264::H264Backend>(Codec::H264, structure);
        lose_an_anchor::<nc_hevc::HevcBackend>(Codec::Hevc, structure);
        lose_an_anchor::<nc_vvc::VvcBackend>(Codec::Vvc, structure);
        lose_an_anchor::<nc_av1::Av1Backend>(Codec::Av1, structure);
        lose_an_anchor::<nc_vp9::Vp9Backend>(Codec::Vp9, structure);
        lose_an_anchor::<nc_av2::Av2Backend>(Codec::Av2, structure);
    }
}

/// What would misorder or drop the held input is refused, and the stream is the
/// one coded without the call.
fn refused_calls_change_nothing<B: CodecBackend>(codec: Codec) {
    let bytes =
        |coded: &[Coded]| -> Vec<u8> { coded.iter().flat_map(|c| c.frame.data.clone()).collect() };
    for point in POINTS {
        let mut encoder = Encoder::<B>::new_delayed(config(codec, PAIRS)).unwrap();
        let undisturbed = code(&mut encoder, point, |_, _| {});
        let case = format!("{codec:?}, {point:?}");
        let mut encoder = Encoder::<B>::new_delayed(config(codec, PAIRS)).unwrap();
        let coded = code(&mut encoder, point, |encoder, _| {
            let source = frame(INPUTS);
            let source = RawFrame::from_picture(&source);
            assert!(encoder.encode_raw(&source).is_err(), "{case}");
            assert!(encoder.encode_raw_at(&source, 0).is_err(), "{case}");
            assert!(encoder.set_resolution(WIDTH - 1, HEIGHT).is_err(), "{case}");
            // Another size and back before any input had it.
            encoder.set_resolution(WIDTH / 2, HEIGHT / 2).unwrap();
            encoder.set_resolution(WIDTH, HEIGHT).unwrap();
            if point == Point::AnchorReturned {
                let early = encoder.encode_delayed(&source, None);
                assert!(early.is_err(), "{case}: the picture between is due");
            }
        });
        check_inputs(&coded, &case);
        assert!(bytes(&coded) == bytes(&undisturbed), "{case}");
    }
}

#[test]
fn calls_that_would_break_a_pair_are_refused() {
    refused_calls_change_nothing::<nc_h264::H264Backend>(Codec::H264);
    refused_calls_change_nothing::<nc_hevc::HevcBackend>(Codec::Hevc);
    refused_calls_change_nothing::<nc_vvc::VvcBackend>(Codec::Vvc);
    refused_calls_change_nothing::<nc_av1::Av1Backend>(Codec::Av1);
    refused_calls_change_nothing::<nc_vp9::Vp9Backend>(Codec::Vp9);
    refused_calls_change_nothing::<nc_av2::Av2Backend>(Codec::Av2);
}

/// The stream may end with the picture between due: it is coded as what it is.
fn finishes_a_due_picture<B: CodecBackend>(codec: Codec) {
    let mut encoder = Encoder::<B>::new_delayed(config(codec, PAIRS)).unwrap();
    let mut coded = Vec::new();
    for input in 0..3 {
        let source = frame(input);
        let returned = encoder.encode_delayed(&RawFrame::from_picture(&source), None);
        coded.extend(returned.unwrap().map(|frame| Coded {
            frame,
            recon: picture_bytes(encoder.reconstruction()),
        }));
    }
    let frame = encoder.finish_delayed().expect("the picture between");
    let recon = picture_bytes(encoder.reconstruction());
    assert_eq!(frame.metadata.references.iter().count(), 2, "{codec:?}");
    coded.push(Coded { frame, recon });
    assert!(encoder.finish_delayed().is_none());
    check_shown(codec, &coded, &format!("{codec:?}, finished"));
}

#[test]
fn a_stream_can_finish_with_a_picture_due() {
    finishes_a_due_picture::<nc_h264::H264Backend>(Codec::H264);
    finishes_a_due_picture::<nc_hevc::HevcBackend>(Codec::Hevc);
    finishes_a_due_picture::<nc_vvc::VvcBackend>(Codec::Vvc);
    finishes_a_due_picture::<nc_av1::Av1Backend>(Codec::Av1);
    finishes_a_due_picture::<nc_vp9::Vp9Backend>(Codec::Vp9);
    finishes_a_due_picture::<nc_av2::Av2Backend>(Codec::Av2);
}

#[test]
fn av1_switches_its_coded_size_within_a_pair() {
    for point in POINTS {
        let mut encoder =
            Encoder::<nc_av1::Av1Backend>::new_delayed(config(Codec::Av1, PAIRS)).unwrap();
        let coded = code(&mut encoder, point, |encoder, _| {
            encoder.set_coded_resolution(WIDTH / 2, HEIGHT / 2).unwrap();
        });
        let case = format!("coded size, {point:?}");
        check_inputs(&coded, &case);
        assert_eq!(encoder.reconstruction_size(), (WIDTH / 2, HEIGHT / 2));
        check_shown(Codec::Av1, &coded, &case);
    }
}

/// The encoder's own switch (`resolution.adaptive`) in a starved stream with
/// every mini-GOP of `structure`: a mini-GOP has one size.
fn adapts_between_mini_gops(structure: Structure) {
    const STARVED_BPS: u64 = 3_000;
    const FRAMES: usize = 90;
    let mut config = config(Codec::Av1, structure);
    config.params.set("resolution.window_seconds", 0.1);
    config.params.set("resolution.down_floor_ratio", 2.);
    config.params.set("hold.enable", 0.);
    let mut encoder = Encoder::<nc_av1::Av1Backend>::new_delayed(config).unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(STARVED_BPS))
        .unwrap();
    let mut coded: Vec<Coded> = Vec::new();
    for input in 0..FRAMES {
        let source = frame(input);
        let first = encoder.encode_delayed(&RawFrame::from_picture(&source), None);
        let mut next = first.unwrap();
        while let Some(frame) = next.take() {
            let recon = picture_bytes(encoder.reconstruction());
            coded.push(Coded { frame, recon });
            next = encoder.encode_waiting();
        }
    }
    let last = encoder.finish_delayed();
    let recon = picture_bytes(encoder.reconstruction());
    coded.extend(last.map(|frame| Coded { frame, recon }));
    let case = format!("adaptive size, {structure:?}");
    check_shown(Codec::Av1, &coded, &case);

    let mut sizes = vec![0; FRAMES];
    for c in &coded {
        sizes[c.frame.metadata.input as usize] = c.recon.len();
    }
    // A pattern coded in order starts with its base picture, as the key is one;
    // a B pattern with the picture after it.
    let (pattern, _) = structure;
    let mini_gops = &sizes[usize::from(pattern.reorders())..];
    for (at, sizes) in mini_gops.chunks(pattern.period() as usize).enumerate() {
        assert!(
            sizes.iter().all(|&s| s == sizes[0]),
            "{case}: mini-GOP {at}"
        );
    }
    assert!(
        sizes.iter().any(|&s| s != sizes[0]),
        "{case}: never changed size"
    );
}

#[test]
fn av1_adapts_its_coded_size_between_mini_gops() {
    for structure in [
        PAIRS,
        (TemporalPattern::LayeredPairs, 1),
        (TemporalPattern::TwoLayer, 2),
        (TemporalPattern::ThreeLayer, 3),
    ] {
        adapts_between_mini_gops(structure);
    }
}

/// Only a caller that says it takes pictures out of order gets such an
/// encoder.
#[test]
fn an_encoder_for_pictures_in_order_refuses_pairs() {
    let refused = |result: Result<(), ConfigError>| {
        assert!(
            matches!(result, Err(ConfigError::Unsupported(_))),
            "{result:?}"
        );
    };
    refused(Encoder::<nc_h264::H264Backend>::new(config(Codec::H264, PAIRS)).map(drop));
    refused(Encoder::<nc_hevc::HevcBackend>::new(config(Codec::Hevc, PAIRS)).map(drop));
    refused(Encoder::<nc_vvc::VvcBackend>::new(config(Codec::Vvc, PAIRS)).map(drop));
    refused(Encoder::<nc_av1::Av1Backend>::new(config(Codec::Av1, PAIRS)).map(drop));
    refused(Encoder::<nc_vp9::Vp9Backend>::new(config(Codec::Vp9, PAIRS)).map(drop));
    refused(Encoder::<nc_av2::Av2Backend>::new(config(Codec::Av2, PAIRS)).map(drop));
}
