//! Keys in streams with a frame of delay (`structure.delay_frames`), in every
//! codec and B pattern, scheduled, requested and by a changed interval: the key
//! is the very input the contract names, and decoding can begin at each one.
//! Nothing after a key refers to anything before it, nothing before it in coding
//! order is shown after it, and a decoder that starts there shows the encoder's
//! reconstructions, bit-exact. `tools/ci/landing_conformance.py` (`delayedkeys`)
//! starts the standard decoders at each key.
use nc_common::RawFrame;
use nc_encoder::{
    Codec, CodecBackend, EncodedFrame, Encoder, FrameType, RateControlConfig, TemporalPattern,
};

use crate::delayed_repeats::{decoded, frame, picture_bytes};
use crate::key_interval::{Ask, ask, expected_keys};

const INPUTS: usize = 80;
const FIRST_INTERVAL: u32 = 11;

/// When a caller makes a call of `ASKS`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum When {
    /// Before the input is given: another may wait.
    Before,
    /// After the input before it was given, and before the due picture is taken:
    /// that input, or the picture between two anchors, is still to be coded.
    BeforeDue,
}

/// Requests and changes at every place of a pair and of a longer pattern, on
/// consecutive inputs, and beside scheduled keys.
const ASKS: [(usize, Ask); 16] = [
    (5, Ask::Key),
    (6, Ask::Key),
    (9, Ask::Key),
    // Last key 20; the next would be 31.
    (23, Ask::Interval(15)),
    (37, Ask::Key),
    (40, Ask::Key),
    // Shorter than what has passed: due at once, while an input waits.
    (46, Ask::Interval(4)),
    (51, Ask::Interval(30)),
    (56, Ask::Interval(3)),
    (56, Ask::Key),
    // The input before is a scheduled key, still due where the call comes early.
    (60, Ask::Interval(9)),
    (63, Ask::Interval(8)),
    (68, Ask::Key),
    (69, Ask::Key),
    (72, Ask::Interval(2)),
    (75, Ask::Interval(20)),
];

struct Coded {
    frame: EncodedFrame,
    recon: Vec<u8>,
}

fn code<B: CodecBackend>(encoder: &mut Encoder<B>, when: When) -> Vec<Coded> {
    let mut coded = Vec::new();
    let mut take = |encoder: &Encoder<B>, frame: Option<EncodedFrame>| {
        let recon = picture_bytes(encoder.reconstruction());
        let returned = frame.is_some();
        coded.extend(frame.map(|frame| Coded { frame, recon }));
        returned
    };
    let ask_for = |encoder: &mut Encoder<B>, input: usize| {
        for &(_, wanted) in ASKS.iter().filter(|(at, _)| *at == input) {
            ask(encoder, wanted);
        }
    };
    for input in 0..INPUTS {
        if when == When::Before {
            ask_for(encoder, input);
        }
        let source = frame(input);
        let returned = encoder
            .encode_delayed(&RawFrame::from_picture(&source), None)
            .unwrap();
        take(encoder, returned);
        if when == When::BeforeDue {
            ask_for(encoder, input + 1);
        }
        loop {
            let waiting = encoder.encode_waiting();
            if !take(encoder, waiting) {
                break;
            }
        }
    }
    let last = encoder.finish_delayed();
    take(encoder, last);
    coded
}

/// `coded` from its picture `from` on decodes alone to the reconstructions, and
/// stands by itself: in its order, its references and what is shown.
fn check_beginning(codec: Codec, coded: &[Coded], from: usize, case: &str) {
    let key = &coded[from].frame.metadata;
    let (before, after) = coded.split_at(from);
    for c in before {
        assert!(c.frame.metadata.input < key.input, "{case}: shown after");
    }
    for c in &after[1..] {
        let metadata = &c.frame.metadata;
        assert!(metadata.input > key.input, "{case}: shown before");
        let within = |index| index >= key.index;
        let input = metadata.input;
        assert!(
            metadata.references.iter().all(within),
            "{case}: input {input}"
        );
    }
    let mut display: Vec<&Coded> = after.iter().collect();
    display.sort_by_key(|c| c.frame.metadata.input);
    let shown = decoded(codec, after.iter().map(|c| &c.frame.data[..]));
    assert_eq!(shown.len(), display.len(), "{case}");
    for (picture, c) in shown.iter().zip(display) {
        let input = c.frame.metadata.input;
        assert!(*picture == c.recon, "{case}: input {input}");
    }
}

/// The temporal pattern (`None`: a new one at every mini-GOP) and the layers.
type Structure = (Option<TemporalPattern>, u8);

fn check<B: CodecBackend>(codec: Codec, (pattern, layers): Structure, when: When) {
    let case = format!("{codec:?}, {pattern:?}, {layers} layers, {when:?}");
    let mut config = crate::delayed_switching::config(codec, layers, pattern.is_none());
    config.intra_period = FIRST_INTERVAL;
    config.params.set("hold.enable", 0.);
    let params = &mut config.params;
    if let Some(pattern) = pattern {
        params.set("structure.pattern", f32::from(pattern.code()));
    } else {
        params.set("rate.structure_explore_seed", 7.);
        params.set("rate.structure_explore_stay", 0.);
        params.set("rate.structure_explore_flat", 0.2);
    }
    let mut encoder = Encoder::<B>::new_delayed(config).unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(200_000))
        .unwrap();
    let coded = code(&mut encoder, when);
    assert_eq!(coded.len(), INPUTS, "{case}");
    let keys: Vec<usize> = (0..INPUTS)
        .filter(|&at| coded[at].frame.metadata.frame_type == FrameType::Key)
        .collect();
    let inputs: Vec<usize> = keys
        .iter()
        .map(|&at| coded[at].frame.metadata.input as usize)
        .collect();
    let expected = expected_keys(INPUTS, FIRST_INTERVAL, &ASKS, |input| input);
    assert_eq!(inputs, expected, "{case}");
    let reordered = coded
        .windows(2)
        .filter(|pair| pair[0].frame.metadata.input > pair[1].frame.metadata.input);
    assert!(reordered.count() > INPUTS / 20, "{case}: hardly a pair");
    for at in keys {
        let input = coded[at].frame.metadata.input;
        check_beginning(codec, &coded, at, &format!("{case}, from {input}"));
    }
}

fn check_all<B: CodecBackend>(codec: Codec) {
    let own_layers = matches!(codec, Codec::H264 | Codec::Hevc | Codec::Vvc);
    let layered = (
        Some(TemporalPattern::LayeredPairs),
        if own_layers { 3 } else { 1 },
    );
    for structure in [(Some(TemporalPattern::Pairs), 1), layered, (None, 3)] {
        for when in [When::Before, When::BeforeDue] {
            check::<B>(codec, structure, when);
        }
    }
}

#[test]
fn h264_decoding_begins_at_every_key() {
    check_all::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_decoding_begins_at_every_key() {
    check_all::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn vvc_decoding_begins_at_every_key() {
    check_all::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn av1_decoding_begins_at_every_key() {
    check_all::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_decoding_begins_at_every_key() {
    check_all::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn av2_decoding_begins_at_every_key() {
    check_all::<nc_av2::Av2Backend>(Codec::Av2);
}
