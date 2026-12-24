//! The sub-layer and reordering signalling of layered encoder streams: every
//! coded picture's NAL unit type, `TemporalId`, picture order count and reference
//! picture lists are read back and held to H.266 §7.4.2.2 and §8.3.2, for each
//! mini-GOP pattern with and without a frame of delay, and the stream decodes
//! exactly whole and with its upper sub-layers removed. H.266 has no temporal
//! nesting flag: HEVC's twin of this test (`nc-hevc` `temporal_nesting.rs`)
//! checks more.
use crate::decoder_headers::{PictureParameters, ReferenceEntry, Sequence, SliceHeader};
use crate::headers::{self, access_unit_layer};
use crate::{Decoder, VvcBackend};
use nc_common::decode::{annex_b_units, unescape_rbsp};
use nc_common::{Picture, PlaneIndex, RawFrame};
use nc_encoder::{
    Codec, CodecBackend, EncodedFrame, Encoder, EncoderConfig, FrameRate, ParamOverrides,
    RateControlConfig, StreamSignal, TemporalPattern,
};
use std::collections::BTreeSet;

const WIDTH: usize = 64;
const HEIGHT: usize = 48;
/// Inputs of each stream: fewer than the POC LSBs count, so a picture's LSBs are
/// its POC.
const FRAMES: usize = 60;
/// Inputs at which a key is asked for.
const KEYS_ASKED: [usize; 2] = [17, 40];
/// `sh_slice_type` of a B slice (Table 9).
const B_SLICE: u8 = 0;

/// One coded picture, its input and the encoder's reconstruction of it.
struct Coded {
    input: u64,
    data: Vec<u8>,
    recon: Picture,
    temporal_id: u8,
}

/// A picture the decoder holds.
#[derive(Clone, Copy)]
struct Held {
    poc: i32,
    temporal_id: u8,
}

/// A texture moving two samples per picture; every third picture repeats the
/// one before it when `repeats`.
fn source(index: usize, repeats: bool) -> Picture {
    let index = if repeats && index % 3 == 2 {
        index - 1
    } else {
        index
    };
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                let x = x + 2 * index;
                *sample = (((x * 37) ^ (y * 59)) % 97 + (x / 9 + y / 7) % 2 * 90) as u8;
            }
        }
    }
    picture
}

/// The backend's default configuration with `params` over it.
fn config(layers: u8, params: &[(&str, f32)]) -> EncoderConfig {
    let mut overrides = ParamOverrides::default();
    for &(name, value) in <VvcBackend as CodecBackend>::DEFAULT_PARAMS {
        overrides.set(name, value);
    }
    overrides.set("layers.adaptive", 0.0);
    for &(name, value) in params {
        overrides.set(name, value);
    }
    EncoderConfig {
        codec: Codec::Vvc,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 1000,
        block_log2: 6,
        key_qp_offset: None,
        temporal_layers: layers,
        signal: StreamSignal::default(),
        params: overrides,
    }
}

/// The pictures of a stream of [`FRAMES`] inputs, in coding order.
fn code(encoder: Encoder<VvcBackend>, repeats: bool) -> Vec<Coded> {
    code_clip(encoder, |index| source(index, repeats))
}

/// The same of the inputs `clip` gives.
fn code_clip(mut encoder: Encoder<VvcBackend>, clip: impl Fn(usize) -> Picture) -> Vec<Coded> {
    let mut stream = Vec::new();
    let mut take = |encoder: &Encoder<VvcBackend>, frame: Option<EncodedFrame>| {
        let returned = frame.is_some();
        stream.extend(
            frame
                .filter(|frame| !frame.data.is_empty())
                .map(|frame| Coded {
                    input: frame.metadata.input,
                    temporal_id: frame.metadata.temporal_layer,
                    data: frame.data,
                    recon: encoder.reconstruction().clone(),
                }),
        );
        returned
    };
    for index in 0..FRAMES {
        if KEYS_ASKED.contains(&index) {
            encoder.request_keyframe();
        }
        let picture = clip(index);
        let first = encoder.encode_delayed(&RawFrame::from_picture(&picture), None);
        take(&encoder, first.unwrap());
        loop {
            let waiting = encoder.encode_waiting();
            if !take(&encoder, waiting) {
                break;
            }
        }
    }
    let last = encoder.finish_delayed();
    take(&encoder, last);
    stream
}

/// Holds one inter picture to the reference rules, given the pictures `held`
/// before it: every entry of its lists is held and of no higher sub-layer. The
/// held pictures it lists, which stay. §8.3.2 asks this of active entries only,
/// but standard decoders fail on an inactive one whose picture was removed.
fn check_references(at: &str, current: Held, lists: &[Vec<i32>; 2], held: &[Held]) -> Vec<Held> {
    for list in lists {
        for &reference in list {
            let picture = held
                .iter()
                .find(|picture| picture.poc == reference)
                .unwrap_or_else(|| panic!("{at}: picture {reference} is not held"));
            assert!(
                picture.temporal_id <= current.temporal_id,
                "{at}: lists {reference} of a higher sub-layer"
            );
        }
    }
    let listed = |picture: &&Held| lists.iter().any(|list| list.contains(&picture.poc));
    held.iter().filter(listed).copied().collect()
}

/// A reference of a higher sub-layer is caught.
#[test]
#[should_panic(expected = "lists 1 of a higher sub-layer")]
fn a_reference_of_a_higher_sub_layer_is_refused() {
    let held = [(0, 0), (1, 1)].map(|(poc, temporal_id)| Held { poc, temporal_id });
    let current = Held {
        poc: 2,
        temporal_id: 0,
    };
    check_references("", current, &[vec![0, 1], vec![0]], &held);
}

/// A reference no picture since listed is caught.
#[test]
#[should_panic(expected = "picture 0 is not held")]
fn a_dropped_reference_is_refused() {
    let [zero, one, two] = [0, 1, 2].map(|poc| Held {
        poc,
        temporal_id: 0,
    });
    let mut held = check_references("", one, &[vec![0], vec![0]], &[zero]);
    held.push(one);
    let mut held = check_references("", two, &[vec![1], vec![1]], &held);
    held.push(two);
    let three = Held {
        poc: 3,
        temporal_id: 0,
    };
    check_references("", three, &[vec![0], vec![0]], &held);
}

/// Reads back every picture of `stream`, `delayed` by a frame or not: the SPS's
/// reordering and picture buffer, the NAL unit headers, the picture order counts
/// (pictures shown since the key) and the lists. How many pictures lie between their
/// references.
fn check_signalling(name: &str, delayed: bool, stream: &[Coded]) -> usize {
    let mut sequence = None;
    let mut parameters = None;
    let mut held: Vec<Held> = Vec::new();
    let mut key_input = 0;
    let mut between = 0;
    for picture in stream {
        assert_eq!(
            access_unit_layer(&picture.data).unwrap(),
            picture.temporal_id,
            "{name}: input {}",
            picture.input
        );
        for unit in annex_b_units(&picture.data).unwrap() {
            let (nal_type, temporal_id) = (unit[1] >> 3, (unit[1] & 7) - 1);
            let rbsp = unescape_rbsp(&unit[2..]).unwrap();
            match nal_type {
                headers::SPS_NUT => {
                    let parsed = Sequence::parse(&rbsp).unwrap();
                    for &[_, reorder, _] in &parsed.dpb {
                        assert_eq!(reorder, u32::from(delayed), "{name}: reordering");
                    }
                    sequence = Some(parsed);
                }
                headers::PPS_NUT => {
                    let sequence = sequence.as_ref().unwrap();
                    parameters = Some(PictureParameters::parse(&rbsp, sequence).unwrap());
                }
                headers::IDR_N_LP | headers::TRAIL_NUT => {
                    let (sequence, parameters) =
                        (sequence.as_ref().unwrap(), parameters.as_ref().unwrap());
                    let slice =
                        SliceHeader::parse(&rbsp, nal_type, sequence, parameters, None).unwrap();
                    let poc = slice.picture.order.lsb as i32;
                    let at = format!("{name}: POC {poc}, TemporalId {temporal_id}");
                    assert_eq!(temporal_id, picture.temporal_id, "{at}");
                    if nal_type == headers::IDR_N_LP {
                        assert_eq!(temporal_id, 0, "{at}: IRAP picture");
                        key_input = picture.input;
                        held.clear();
                    }
                    let shown_before = stream
                        .iter()
                        .filter(|other| (key_input..picture.input).contains(&other.input));
                    assert_eq!(poc as usize, shown_before.count(), "{at}: display place");
                    let current = Held { poc, temporal_id };
                    if nal_type == headers::TRAIL_NUT {
                        let lists = [0, 1].map(|list| {
                            let entries = slice.references[list].entries.iter();
                            let pocs = entries.map(|entry| match entry {
                                ReferenceEntry::Short(delta) => poc + delta,
                                ReferenceEntry::Long(_) => panic!("{at}: long-term entry"),
                            });
                            pocs.collect::<Vec<_>>()
                        });
                        held = check_references(&at, current, &lists, &held);
                        let follows = slice.active[1] > 0 && lists[1][0] > poc;
                        assert_eq!(slice.kind == B_SLICE, follows, "{at}: slice type");
                        between += usize::from(follows);
                    }
                    held.push(current);
                    let size = sequence.dpb[usize::from(temporal_id)][0] as usize;
                    assert!(held.len() <= size, "{at}: {} pictures held", held.len());
                }
                _ => {}
            }
        }
    }
    between
}

/// `stream` decodes to the encoder's pictures, in the order of their inputs,
/// with every sub-layer kept and with the upper ones removed (§C.6).
fn check_decoding(name: &str, stream: &[Coded]) {
    let highest = stream.iter().map(|unit| unit.temporal_id).max().unwrap();
    for kept in 0..=highest {
        let mut decoder = Decoder::new();
        let mut shown = Vec::new();
        let mut expected: Vec<&Coded> = stream
            .iter()
            .filter(|unit| unit.temporal_id <= kept)
            .collect();
        for unit in &expected {
            for nal in annex_b_units(&unit.data).unwrap() {
                let picture = decoder
                    .push_nal(nal)
                    .unwrap_or_else(|e| panic!("{name} up to {kept}, input {}: {e}", unit.input));
                shown.extend(picture.map(|picture| yuv(&picture)));
                take_outputs(&mut decoder, &mut shown);
            }
        }
        decoder.flush().unwrap();
        take_outputs(&mut decoder, &mut shown);
        expected.sort_by_key(|unit| unit.input);
        assert_eq!(shown.len(), expected.len(), "{name} up to {kept}: pictures");
        for (ours, unit) in shown.iter().zip(expected) {
            assert!(
                *ours == yuv(&unit.recon),
                "{name} up to {kept}, input {}",
                unit.input
            );
        }
    }
}

/// Move the pictures `decoder` can show to `shown`, as [`yuv`].
pub(crate) fn take_outputs(decoder: &mut Decoder, shown: &mut Vec<Vec<u8>>) {
    while let Some(picture) = decoder.next_output() {
        let mut bytes = Vec::new();
        picture
            .write_yuv(&mut bytes, PlaneIndex::ALL.len())
            .unwrap();
        shown.push(bytes);
    }
}

pub(crate) fn yuv(picture: &Picture) -> Vec<u8> {
    let mut bytes = Vec::new();
    nc_common::yuv::write_frame(&mut bytes, picture).unwrap();
    bytes
}

/// Checks `stream`, in which pictures lie between their references or not
/// (`reorders`), and held repeats code no picture (`repeats`).
fn check(name: &str, (delayed, reorders): (bool, bool), repeats: bool, stream: &[Coded]) {
    assert_eq!(stream.len() < FRAMES, repeats, "{name}: pictures coded");
    let between = check_signalling(name, delayed, stream);
    assert_eq!(between > 0, reorders, "{name}: pictures between two others");
    check_decoding(name, stream);
}

#[test]
fn patterns_without_delay_keep_the_sub_layer_rules() {
    for layers in 1..=3 {
        for repeats in [false, true] {
            let stream = code(Encoder::new(config(layers, &[])).unwrap(), repeats);
            let name = format!("{layers} layers, repeats {repeats}");
            check(&name, (false, false), repeats, &stream);
        }
    }
}

/// Sub-layers a stream of up to `layers` codes `pattern` in: pairs put the
/// picture between in the highest one and both anchors in the lowest.
fn sub_layers(pattern: TemporalPattern, layers: u8) -> usize {
    let own = match pattern {
        TemporalPattern::Flat => 1,
        TemporalPattern::ThreeLayer => 3,
        _ => 2,
    };
    own.min(usize::from(layers))
}

#[test]
fn patterns_with_delay_keep_the_sub_layer_rules() {
    for layers in 1..=3 {
        for pattern in TemporalPattern::ALL {
            if pattern.layers() > layers {
                continue;
            }
            for (second, repeats) in [(0.0, false), (1.0, false), (0.0, true)] {
                if second > 0.0 && layers > 1 {
                    continue; // Refused in VVC.
                }
                let params = [
                    ("structure.delay_frames", 1.0),
                    ("structure.pattern", f32::from(pattern.code())),
                    ("refs.second", second),
                ];
                let encoder = Encoder::new_delayed(config(layers, &params)).unwrap();
                let name = format!(
                    "{pattern:?} in {layers} layers, second reference {second}, repeats {repeats}"
                );
                let kinds = (true, pattern.reorders());
                let stream = code(encoder, repeats);
                let ids: BTreeSet<u8> = stream.iter().map(|unit| unit.temporal_id).collect();
                assert_eq!(ids.len(), sub_layers(pattern, layers), "{name}: sub-layers");
                check(&name, kinds, repeats, &stream);
            }
        }
    }
}

/// The same where the patterns follow each other at random under one SPS.
#[test]
fn changing_patterns_with_delay_keep_the_sub_layer_rules() {
    for layers in 1..=3 {
        for (seed, second) in [(1.0, 0.0), (2.0, 1.0), (3.0, 0.0), (4.0, 1.0)] {
            let second = if layers == 1 { second } else { 0.0 };
            let params = [
                ("structure.delay_frames", 1.0),
                ("layers.adaptive", 1.0),
                ("refs.second", second),
                ("rate.structure_explore_seed", seed),
                ("rate.structure_explore_stay", 0.2),
                ("rate.structure_explore_flat", 0.2),
            ];
            let mut encoder = Encoder::new_delayed(config(layers, &params)).unwrap();
            encoder
                .set_rate_control(RateControlConfig::new(300_000))
                .unwrap();
            let name = format!("{layers} layers changing with delay, seed {seed}");
            let repeats = seed > 2.0;
            check(&name, (true, true), repeats, &code(encoder, repeats));
        }
    }
}

/// A smooth wave of period 1 between -1 and 1: parabolas in place of a sine.
fn wave(x: f64) -> f64 {
    let phase = 2.0 * (x - x.floor()) - 1.0;
    4.0 * phase * (phase.abs() - 1.0)
}

/// A smooth texture that turns and grows about the centre.
fn turning(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    // Small enough an angle for the first terms of its sine and cosine.
    let angle = index as f64 * 0.02;
    let (sin, cos) = (angle, 1.0 - angle * angle / 2.0);
    let zoom = 1.0 - index as f64 * 0.005;
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        let (columns, rows) = (view.width() as f64, view.height() as f64);
        let scale = zoom * WIDTH as f64 / columns;
        for y in 0..view.height() {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                let (x, y) = (x as f64 - columns / 2.0, y as f64 - rows / 2.0);
                let (u, v) = ((x * cos - y * sin) * scale, (x * sin + y * cos) * scale);
                let texture = wave(u / 9.0) * 50.0 + wave(v / 7.0) * 40.0;
                *sample = (128.0 + texture + wave(u / 48.0 + v / 30.0) * 30.0) as u8;
            }
        }
    }
    picture
}

/// Affine motion beside a frame of delay: the pictures coded in order and the anchors
/// use it, those between say they do not, and every picture decodes.
#[test]
fn affine_motion_works_with_a_frame_of_delay() {
    for pattern in [TemporalPattern::Pairs, TemporalPattern::LayeredPairs] {
        for models in [1.0, 2.0] {
            let stream = |affine: f32| {
                let params = [
                    ("structure.delay_frames", 1.0),
                    ("structure.pattern", f32::from(pattern.code())),
                    ("vvc.affine", affine),
                    ("structure.unified", 0.0),
                    ("refs.second", 0.0),
                ];
                let encoder = Encoder::new_delayed(config(pattern.layers(), &params)).unwrap();
                code_clip(encoder, turning)
            };
            let name = format!("{pattern:?}, affine {models}");
            let (plain, affine) = (stream(0.0), stream(models));
            let first_anchor = |stream: &[Coded]| stream[1].data.clone();
            assert!(
                first_anchor(&affine) != first_anchor(&plain),
                "{name}: unused"
            );
            check(&name, (true, true), false, &affine);
        }
    }
}
