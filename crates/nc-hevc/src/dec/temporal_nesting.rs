//! The sub-layer signalling of layered encoder streams: every coded picture's
//! NAL unit type, `TemporalId` and reference picture set are read back and
//! held to the temporal nesting and TSA rules (H.265 §7.4.2.2, §7.4.3.1,
//! §7.4.3.2.1, §8.3.2), for each structure the engine codes, and the stream
//! decodes exactly whole and with its upper sub-layers removed.

use super::Decoder;
use super::params::{Pps, Sps};
use super::slice::{self, nal};
use crate::HevcBackend;
use nc_common::decode::{annex_b_units, unescape_rbsp};
use nc_common::{Picture, PlaneIndex, RawFrame};
use nc_encoder::{
    Codec, EncodedFrame, Encoder, EncoderConfig, FrameRate, ParamOverrides, RateControlConfig,
    StreamSignal, TemporalPattern,
};

const WIDTH: usize = 64;
const HEIGHT: usize = 48;
/// Pictures of each stream: fewer than the POC LSBs count, so the LSBs of a
/// stream with one IDR picture are its POCs.
const FRAMES: usize = 60;
const VPS: u8 = 32;
/// Table 7-1.
const TRAIL: [u8; 2] = [0, 1];
const TSA: [u8; 2] = [2, 3];

/// One coded picture and the encoder's reconstruction of it.
struct Coded {
    data: Vec<u8>,
    recon: Picture,
    temporal_id: u8,
    /// Its CUs of two prediction units.
    halves: usize,
}

/// A picture the following ones may reference.
struct Decoded {
    poc: i32,
    temporal_id: u8,
    sub_layer_non_reference: bool,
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

fn encoder(layers: u8, intra_period: u32, params: &[(&str, f32)]) -> Encoder<HevcBackend> {
    Encoder::new(config(layers, intra_period, params)).unwrap()
}

fn config(layers: u8, intra_period: u32, params: &[(&str, f32)]) -> EncoderConfig {
    let mut overrides = ParamOverrides::default();
    overrides.set("layers.adaptive", 0.0);
    for &(name, value) in params {
        overrides.set(name, value);
    }
    EncoderConfig {
        codec: Codec::Hevc,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period,
        block_log2: 6,
        key_qp_offset: None,
        temporal_layers: layers,
        signal: StreamSignal::default(),
        params: overrides,
    }
}

/// Codes [`FRAMES`] pictures, `before(encoder, index)` called ahead of each;
/// inputs that code no picture are left out.
fn code(
    mut encoder: Encoder<HevcBackend>,
    repeats: bool,
    mut before: impl FnMut(&mut Encoder<HevcBackend>, u64),
) -> Vec<Coded> {
    let mut stream = Vec::new();
    for index in 0..FRAMES {
        before(&mut encoder, index as u64);
        let packet = encoder.encode(&source(index, repeats));
        if !packet.data.is_empty() {
            stream.push(Coded {
                temporal_id: crate::access_unit_layer(&packet.data).unwrap(),
                data: packet.data,
                recon: encoder.reconstruction().clone(),
                halves: encoder.backend().halved_cus(),
            });
        }
    }
    stream
}

/// Holds one inter picture to the reference rules, given the pictures since
/// the last IRAP picture in decoding order.
fn check_references(
    name: &str,
    (poc, temporal_id, nal_type): (i32, u8, u8),
    set: &[(i32, bool)],
    decoded: &[Decoded],
) {
    let at = format!("{name}: POC {poc}, TemporalId {temporal_id}, type {nal_type}");
    for &(reference, used) in set {
        let position = decoded
            .iter()
            .position(|picture| picture.poc == reference)
            .unwrap_or_else(|| panic!("{at}: no picture {reference} since the IRAP picture"));
        let picture = &decoded[position];
        // Kept or used: decoders fail on a set whose picture was removed.
        assert!(picture.temporal_id <= temporal_id, "{at}: {reference}");
        if TSA.contains(&nal_type) {
            assert!(
                picture.temporal_id < temporal_id,
                "{at}: a TSA picture's set holds {reference} (§8.3.2)"
            );
        }
        if used {
            assert!(
                !(picture.sub_layer_non_reference && picture.temporal_id == temporal_id),
                "{at}: predicts from the non-reference picture {reference}"
            );
            let superseded = decoded[position + 1..]
                .iter()
                .any(|between| between.temporal_id < picture.temporal_id);
            assert!(
                !superseded,
                "{at}: a lower sub-layer picture follows {reference} (temporal nesting)"
            );
        }
    }
}

/// The decoded pictures of the checker's own tests: `(poc, temporal_id)`.
fn references(pictures: &[(i32, u8)]) -> Vec<Decoded> {
    let picture = |&(poc, temporal_id)| Decoded {
        poc,
        temporal_id,
        sub_layer_non_reference: false,
    };
    pictures.iter().map(picture).collect()
}

/// A TSA picture that only keeps a picture of its own sub-layer is caught.
#[test]
#[should_panic(expected = "a TSA picture's set holds 1")]
fn a_kept_picture_of_the_same_sub_layer_is_no_tsa_set() {
    let decoded = references(&[(0, 0), (1, 1)]);
    check_references("", (2, 1, TSA[0]), &[(0, true), (1, false)], &decoded);
}

/// A reference behind a later picture of a lower sub-layer is caught.
#[test]
#[should_panic(expected = "a lower sub-layer picture follows 2")]
fn a_reference_behind_a_lower_sub_layer_does_not_nest() {
    let decoded = references(&[(0, 0), (2, 1), (4, 0)]);
    check_references("", (3, 2, TSA[0]), &[(2, true), (4, true)], &decoded);
}

/// Holds every picture of `stream` to the sub-layer rules.
fn check_signalling(name: &str, stream: &[Coded]) {
    let mut sets: Option<(Sps, Pps)> = None;
    let mut sps = None;
    let mut decoded: Vec<Decoded> = Vec::new();
    for unit in stream {
        for unit in annex_b_units(&unit.data).unwrap() {
            let nal_type = (unit[0] >> 1) & 63;
            let temporal_id = (unit[1] & 7) - 1;
            let rbsp = unescape_rbsp(&unit[2..]).unwrap();
            match nal_type {
                VPS => assert_eq!(rbsp[1] & 1, 1, "{name}: VPS nesting flag"),
                nal::SPS => {
                    assert_eq!(rbsp[0] & 1, 1, "{name}: SPS nesting flag");
                    sps = Some(Sps::parse(&rbsp).unwrap().1);
                }
                nal::PPS => {
                    let pps = Pps::parse(&rbsp).unwrap().1;
                    sets = Some((sps.take().unwrap(), pps));
                }
                nal::BLA_W_LP..=nal::RSV_IRAP_23 => {
                    assert_eq!(temporal_id, 0, "{name}: IRAP picture");
                    let (sps, pps) = sets.as_ref().unwrap();
                    let header = slice::parse(&rbsp, nal_type, sps, pps).unwrap().header;
                    decoded = vec![Decoded {
                        poc: header.unwrap().poc_lsb as i32,
                        temporal_id,
                        sub_layer_non_reference: false,
                    }];
                }
                0..=nal::RSV_VCL_N14 => {
                    let expected = if temporal_id == 0 { TRAIL } else { TSA };
                    assert!(
                        expected.contains(&nal_type),
                        "{name}: NAL type {nal_type} at TemporalId {temporal_id} (§7.4.2.2)"
                    );
                    let (sps, pps) = sets.as_ref().unwrap();
                    let header = slice::parse(&rbsp, nal_type, sps, pps).unwrap().header;
                    let header = header.unwrap();
                    let poc = header.poc_lsb as i32;
                    let short_term = header.short_term.negative.iter();
                    let set: Vec<_> = short_term
                        .chain(&header.short_term.positive)
                        .map(|&(delta, used)| (poc + delta, used))
                        .chain(header.long_term.iter().map(|entry| (entry.poc, entry.used)))
                        .collect();
                    let picture = (poc, temporal_id, nal_type);
                    check_references(name, picture, &set, &decoded);
                    decoded.push(Decoded {
                        poc,
                        temporal_id,
                        sub_layer_non_reference: nal_type.is_multiple_of(2),
                    });
                }
                _ => {}
            }
        }
    }
}

/// `stream` decodes to the encoder's pictures with every sub-layer kept and
/// with the upper ones removed (§10).
fn check_decoding(name: &str, stream: &[Coded]) {
    let highest = stream.iter().map(|unit| unit.temporal_id).max().unwrap();
    for kept in 0..=highest {
        let mut decoder = Decoder::new();
        for (index, unit) in stream.iter().enumerate() {
            if unit.temporal_id > kept {
                continue;
            }
            let picture = decoder
                .decode(&unit.data)
                .unwrap_or_else(|e| panic!("{name} up to {kept}, picture {index}: {e}"));
            for plane in PlaneIndex::ALL {
                let (ours, theirs) = (picture.plane(plane), unit.recon.plane(plane));
                assert!(
                    ours.view().rows().eq(theirs.view().rows()),
                    "{name} up to {kept}, picture {index}, {plane:?}"
                );
            }
        }
    }
}

/// Checks `stream`, whose pictures' `TemporalId`s are the set `layers`.
fn check(name: &str, stream: &[Coded], layers: &[u8]) {
    let mut seen: Vec<u8> = stream.iter().map(|unit| unit.temporal_id).collect();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen, layers, "{name}: sub-layers coded");
    check_signalling(name, stream);
    check_decoding(name, stream);
}

/// The `TemporalId`s of a stream of `layers` layers.
fn all(layers: u8) -> Vec<u8> {
    (0..layers).collect()
}

#[test]
fn fixed_patterns_nest() {
    for layers in 1..=3 {
        // Periodic keys and a requested one interrupt the mini-GOPs.
        let stream = code(encoder(layers, 11, &[]), false, |encoder, index| {
            if index == 17 {
                encoder.request_keyframe();
            }
        });
        check(&format!("{layers} layers"), &stream, &all(layers));
    }
}

#[test]
fn second_references_nest() {
    for layers in 1..=3 {
        for hold in [0.0, 0.5] {
            let params = [("refs.second", 1.0), ("refs.second_hold", hold)];
            let stream = code(encoder(layers, 1000, &params), false, |_, _| {});
            let name = format!("{layers} layers, second reference held {hold} s");
            check(&name, &stream, &all(layers));
        }
    }
}

#[test]
fn long_term_references_and_recovery_nest() {
    for layers in 1..=3 {
        let params = [("ltr.interval", 8.0)];
        // Losses in every sub-layer, at each place of the mini-GOP.
        let stream = code(encoder(layers, 1000, &params), false, |encoder, index| {
            if index > 0 {
                encoder.acknowledge(index - 1);
            }
            if [21, 30, 39, 48].contains(&index) {
                encoder.report_loss(index - 1);
            }
        });
        check(&format!("{layers} layers, LTR"), &stream, &all(layers));
    }
}

#[test]
fn intra_refresh_nests() {
    for layers in 1..=3 {
        let params = [("refresh.period", 6.0)];
        let stream = code(encoder(layers, 1000, &params), false, |_, _| {});
        check(&format!("{layers} layers, refresh"), &stream, &all(layers));
    }
}

#[test]
fn repeats_and_drops_nest() {
    for layers in 1..=3 {
        let stream = code(encoder(layers, 1000, &[]), true, |_, _| {});
        check(&format!("{layers} layers, repeats"), &stream, &all(layers));

        let mut dropping = encoder(layers, 1000, &[]);
        let mut rate = RateControlConfig::new(2_000);
        rate.peak_bps = Some(2_000);
        rate.frame_drop = true;
        dropping.set_rate_control(rate).unwrap();
        let stream = code(dropping, false, |_, _| {});
        let name = format!("{layers} layers, drops");
        assert!(stream.len() < FRAMES, "{name}: nothing dropped");
        check_signalling(&name, &stream);
        check_decoding(&name, &stream);
    }
}

/// Patterns drawn at random for each section of an adaptive stream: flat,
/// L1T2 and L1T3 mini-GOPs follow each other under one SPS.
#[test]
fn changing_patterns_nest() {
    for layers in 2..=3 {
        for second in [0.0, 1.0] {
            let params = [
                ("layers.adaptive", 1.0),
                ("refs.second", second),
                ("rate.structure_explore_seed", 5.0),
                ("rate.structure_explore_stay", 0.2),
            ];
            let mut adaptive = encoder(layers, 1000, &params);
            adaptive
                .set_rate_control(RateControlConfig::new(300_000))
                .unwrap();
            let stream = code(adaptive, false, |_, _| {});
            let name = format!("{layers} layers changing, second reference {second}");
            let ids: Vec<u8> = stream.iter().map(|unit| unit.temporal_id).collect();
            let has = |pattern: &[u8]| ids.windows(pattern.len()).any(|w| w == pattern);
            assert!(has(&[0, 0, 0]), "{name}: no flat stretch in {ids:?}");
            assert!(has(&[0, layers - 1, 0]), "{name}: no L1T2 in {ids:?}");
            check(&name, &stream, &all(layers));
        }
    }
}

/// Codes [`FRAMES`] inputs of a stream with a frame of delay, every third a
/// repeat if `repeats`, a key requested at 17 and 40: the units in coding order,
/// each with its input.
fn code_delayed(mut encoder: Encoder<HevcBackend>, repeats: bool) -> Vec<(u64, Coded)> {
    let mut stream = Vec::new();
    let mut take = |encoder: &Encoder<HevcBackend>, frame: Option<EncodedFrame>| {
        let returned = frame.is_some();
        stream.extend(frame.filter(|frame| !frame.data.is_empty()).map(|frame| {
            let coded = Coded {
                temporal_id: frame.metadata.temporal_layer,
                data: frame.data,
                recon: encoder.reconstruction().clone(),
                halves: encoder.backend().halved_cus(),
            };
            (frame.metadata.input, coded)
        }));
        returned
    };
    for index in 0..FRAMES {
        if [17, 40].contains(&index) {
            encoder.request_keyframe();
        }
        let picture = source(index, repeats);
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

/// [`check`] of a stream with a frame of delay, whose pictures are shown in the
/// order of their inputs.
fn check_delayed(name: &str, stream: Vec<(u64, Coded)>, layers: &[u8]) {
    let mut inputs: Vec<u64> = stream.iter().map(|&(input, _)| input).collect();
    let coded: Vec<Coded> = stream.into_iter().map(|(_, coded)| coded).collect();
    let mut seen: Vec<u8> = coded.iter().map(|unit| unit.temporal_id).collect();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen, layers, "{name}: sub-layers coded");
    check_signalling(name, &coded);
    for &kept in layers {
        let mut decoder = Decoder::new();
        let mut expected = Vec::new();
        for (input, unit) in inputs.iter().zip(&coded) {
            if unit.temporal_id <= kept {
                assert_eq!(
                    crate::access_unit_layer(&unit.data).unwrap(),
                    unit.temporal_id,
                    "{name}: input {input}"
                );
                decoder.push(&unit.data).unwrap();
                expected.push((input, &unit.recon));
            }
        }
        decoder.flush().unwrap();
        expected.sort_by_key(|&(input, _)| input);
        for (input, recon) in expected {
            let shown = decoder.next_output().expect("a picture an input");
            let (mut ours, mut theirs) = (Vec::new(), Vec::new());
            shown.write_yuv(&mut ours, 3).unwrap();
            nc_common::yuv::write_frame(&mut theirs, recon).unwrap();
            assert!(ours == theirs, "{name} up to {kept}, input {input}");
        }
        assert!(decoder.next_output().is_none(), "{name} up to {kept}");
    }
    inputs.sort_unstable();
    inputs.dedup();
    assert_eq!(inputs.len(), coded.len(), "{name}: a picture an input");
}

/// With a frame of delay every pattern keeps the TSA rules and nests in every
/// number of sub-layers that can signal it.
#[test]
fn patterns_with_delay_nest() {
    for layers in 1..=3 {
        for pattern in TemporalPattern::ALL {
            if pattern.layers() > layers {
                continue;
            }
            for (second, repeats) in [(0.0, false), (1.0, false), (0.0, true)] {
                let params = [
                    ("structure.delay_frames", 1.0),
                    ("structure.pattern", f32::from(pattern.code())),
                    ("refs.second", second),
                ];
                let encoder = Encoder::new_delayed(config(layers, 1000, &params)).unwrap();
                let stream = code_delayed(encoder, repeats);
                let name = format!(
                    "{pattern:?} in {layers} layers, second reference {second}, repeats {repeats}"
                );
                let ids = match pattern {
                    TemporalPattern::Flat => vec![0],
                    TemporalPattern::ThreeLayer => all(layers),
                    _ if layers == 1 => vec![0],
                    _ => vec![0, layers - 1],
                };
                check_delayed(&name, stream, &ids);
            }
        }
    }
}

/// The same where the patterns follow each other at random under one SPS.
#[test]
fn changing_patterns_with_delay_nest() {
    for layers in 1..=3 {
        for (seed, second) in [(1.0, 0.0), (2.0, 1.0), (3.0, 0.0), (4.0, 1.0)] {
            let params = [
                ("structure.delay_frames", 1.0),
                ("layers.adaptive", 1.0),
                ("refs.second", second),
                ("rate.structure_explore_seed", seed),
                ("rate.structure_explore_stay", 0.2),
                ("rate.structure_explore_flat", 0.2),
            ];
            let mut encoder = Encoder::new_delayed(config(layers, 1000, &params)).unwrap();
            encoder
                .set_rate_control(RateControlConfig::new(300_000))
                .unwrap();
            let stream = code_delayed(encoder, seed > 2.0);
            let name = format!("{layers} layers changing with delay, seed {seed}");
            check_delayed(&name, stream, &all(layers));
        }
    }
}

/// CUs of two prediction units (`hevc.rect_partitions`) in pictures between
/// their two references decode exactly.
#[test]
fn halved_cus_with_delay_decode_exactly() {
    for (random, second) in [(0.0, 0.0), (0.0, 1.0), (1.0, 0.0), (2.0, 1.0)] {
        let params = [
            ("structure.delay_frames", 1.0),
            ("hevc.rect_partitions", 1.0),
            ("planner.rd_split", 1.0),
            ("planner.shape_gain", 0.0),
            ("planner.shape_max_log2", 7.0),
            ("planner.shape_rank_ratio", 0.0),
            ("refs.second", second),
            ("debug.random_decisions", random),
        ];
        let encoder = Encoder::new_delayed(config(2, 1000, &params)).unwrap();
        let name = format!("halves, random {random}, second reference {second}");
        let stream = code_delayed(encoder, false);
        let halves: usize = stream.iter().map(|(_, coded)| coded.halves).sum();
        assert!(halves > 0, "{name}: no CU was halved");
        check_delayed(&name, stream, &[0, 1]);
    }
}
