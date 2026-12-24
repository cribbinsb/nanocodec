//! Streams with a frame of delay (`structure.delay_frames`) through the browser
//! bindings, all six codecs: every source frame is answered once, at most one
//! input after its own; the decoder shows each picture one interval after its
//! capture, bit-exact with the encoder's reconstruction; and over RTP with lost
//! and reordered packets it shows no wrong picture and is on time again after.

use nc_common::{Picture, ShownPicture};
use nc_encoder::RateControlConfig;

use crate::{BrowserDecoder, BrowserEncoder, RtpReceiver, RtpSender, SourceFrame, pixels};

const CODECS: [&str; 6] = ["h264", "hevc", "vvc", "av1", "vp9", "av2"];
const SIZE: (usize, usize) = (128, 96);
const FPS: u32 = 30;
/// A key period no test reaches.
const NO_KEYS: u32 = 900;
const DELAY: &str = "structure.delay_frames = 1\n";
const FRAME_US: f64 = 1e6 / FPS as f64;

/// A stream to code: which inputs repeat the one before, and what happens to it.
struct Case<'a> {
    name: &'static str,
    overrides: &'a str,
    key_period: u32,
    repeats: fn(usize) -> bool,
    /// A key is requested before this input.
    key_before: Option<usize>,
    /// CBR with frame dropping at this rate.
    dropping_bps: Option<u64>,
    size: (usize, usize),
    /// How many of its upper spatial layers the receiver leaves out (the operating point).
    layers_dropped: u8,
}

const PLAIN: Case<'static> = Case {
    name: "chosen patterns",
    overrides: "",
    key_period: NO_KEYS,
    repeats: |_| false,
    key_before: None,
    dropping_bps: None,
    size: SIZE,
    layers_dropped: 0,
};
/// Every mini-GOP a pair, so that every anchor waits for the picture before it (one
/// layer: H.264's presets have three, which only HEVC's and VVC's B patterns signal).
const PAIRS: &str = "structure.pattern = 4\nlayers.count = 1\n";

fn cases() -> Vec<Case<'static>> {
    vec![
        PLAIN,
        Case {
            name: "pairs, repeats",
            overrides: PAIRS,
            repeats: |i| i % 5 == 0 || i % 9 > 6,
            ..PLAIN
        },
        Case {
            name: "pairs, keys",
            overrides: PAIRS,
            key_period: 10,
            key_before: Some(6),
            ..PLAIN
        },
        Case {
            name: "layered pairs",
            overrides: "structure.pattern = 5\nlayers.count = 1\n",
            ..PLAIN
        },
        Case {
            name: "pairs, dropping",
            overrides: "structure.pattern = 4\nlayers.count = 1\nhold.enable = 0\n",
            dropping_bps: Some(2_000),
            ..PLAIN
        },
    ]
}

fn encoder(codec: &str, case: &Case) -> BrowserEncoder {
    let quantizer = if matches!(codec, "av1" | "vp9" | "av2") {
        140
    } else {
        32
    };
    let mut encoder = BrowserEncoder::new(
        codec,
        case.size.0,
        case.size.1,
        quantizer,
        FPS,
        case.key_period,
        "fast",
        Some(format!("{DELAY}{}", case.overrides)),
        false,
        None,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    if let Some(target) = case.dropping_bps {
        let mut config = RateControlConfig::new(target);
        config.frame_drop = true;
        config.buffer_ms = 300;
        encoder.inner.set_rate_control(config).unwrap();
    }
    encoder
}

/// Picture `index` of a texture that pans past a still one.
fn source(index: usize) -> SourceFrame {
    source_of(SIZE, index)
}

/// [`source`] at `width` x `height`.
fn source_of((width, height): (usize, usize), index: usize) -> SourceFrame {
    let mut source = SourceFrame::new(width, height).unwrap();
    let rgba: Vec<u8> = (0..width * height)
        .flat_map(|i| {
            let (x, y) = (i % width, i / width);
            let x = if x < width / 2 { x } else { x + 2 * index };
            let wave = ((3 * x + 2 * y) % 64).abs_diff(32) * 4;
            let v = (50 + wave + (x * 37 + y * 91) % 23) as u8;
            [v, v.wrapping_add(20), 255 - v, 255]
        })
        .collect();
    source.from_rgba(&rgba).unwrap();
    source
}

/// The source frame each of `count` inputs shows.
fn inputs(case: &Case, count: usize) -> Vec<usize> {
    let mut shown = 0;
    let picture = |input| {
        shown += usize::from(input > 0 && !(case.repeats)(input));
        shown
    };
    (0..count).map(picture).collect()
}

fn packed(picture: &Picture) -> Vec<u8> {
    let mut bytes = Vec::new();
    pixels::pack_i420(ShownPicture::whole(picture), &mut bytes);
    bytes
}

/// What each input's time shows: its own reconstruction, else the picture before
/// it, but in AV2, whose stand-in for a dropped picture shows the one after it.
fn expected(codec: &str, case: &Case, sources: &[usize]) -> Vec<Vec<u8>> {
    let mut twin = encoder(codec, case);
    let mut shown: Vec<Option<Vec<u8>>> = vec![None; sources.len()];
    let mut before = Vec::new();
    for input in 0..=sources.len() {
        if case.key_before == Some(input) {
            twin.request_keyframe();
        }
        let source = sources.get(input).map(|&index| source_of(case.size, index));
        let source = source.as_ref().map(SourceFrame::picture);
        for (frame, layers) in twin.inner.encode_reconstructed(source) {
            let reconstruction = &layers[layers.len() - 1 - usize::from(case.layers_dropped)];
            let place = frame.metadata.input as usize;
            if frame.metadata.codes_picture() {
                before = packed(reconstruction);
                shown[place] = Some(before.clone());
            } else if frame.metadata.stands_in && codec == "av2" {
                shown[place] = Some(before.clone());
            }
        }
    }
    let mut last = Vec::new();
    let pictures = shown.into_iter().map(|own| {
        last = own.unwrap_or_else(|| last.clone());
        last.clone()
    });
    pictures.collect()
}

/// A picture the encoder settled: its input, packet and own bytes.
struct Settled {
    input: usize,
    packet: Vec<u8>,
    coded_bytes: usize,
    repeat: bool,
    /// Nothing codes it: a repeat, or a stand-in for a dropped picture (AV2).
    uncoded: bool,
}

/// The pictures `encoder` has settled since the last call.
fn settled(encoder: &mut BrowserEncoder) -> Vec<Settled> {
    let mut pictures = Vec::new();
    while encoder.next_picture() {
        pictures.push(Settled {
            input: encoder.input_index() as usize,
            packet: encoder.take_packet(),
            coded_bytes: encoder.coded_bytes(),
            repeat: encoder.repeat(),
            uncoded: encoder.current.quantizer.is_none(),
        });
    }
    pictures
}

/// Code `case` and play it as the page does; the pictures dropped or held, and
/// those that left after one shown later.
fn play(codec: &str, case: &Case) -> (usize, usize) {
    let what = format!("{codec}, {}", case.name);
    let count = 24;
    let sources = inputs(case, count);
    let expected = expected(codec, case, &sources);
    let mut encoder = encoder(codec, case);
    let mut decoder = BrowserDecoder::new(codec).unwrap();
    decoder.set_operating_point(case.layers_dropped).unwrap();
    #[cfg(feature = "analysis")]
    decoder.set_analysis(true);
    let mut answered = vec![false; count];
    let (mut sent_bytes, mut own_bytes) = (0, 0);
    let (mut uncoded, mut reordered, mut newest) = (0, 0, 0);
    for now in 1..=count {
        let input = now - 1;
        if case.key_before == Some(input) {
            encoder.request_keyframe();
        }
        let picture = source_of(case.size, sources[input]);
        encoder.encode_input(&picture, None).unwrap();
        let mut pictures = settled(&mut encoder);
        if now == count {
            encoder.finish();
            pictures.extend(settled(&mut encoder));
        }
        for picture in pictures {
            assert!(picture.input + 1 >= input, "{what}: settled late");
            assert!(!answered[picture.input], "{what}: answered twice");
            answered[picture.input] = true;
            assert_eq!(picture.repeat, picture.packet.is_empty(), "{what}");
            sent_bytes += picture.packet.len();
            own_bytes += picture.coded_bytes;
            uncoded += usize::from(picture.uncoded);
            reordered += usize::from(picture.input < newest);
            newest = newest.max(picture.input);
            if !picture.repeat {
                let label = picture.input as f64;
                decoder.decode_delayed(&picture.packet, label).unwrap();
            }
        }
        let due = if now == count {
            input
        } else {
            now.saturating_sub(2)
        };
        for due in now.saturating_sub(2)..=due {
            if !answered[due] {
                assert_eq!((due, now), (0, 1), "{what}: input {due} is late");
                continue;
            }
            decoder.release_due(due as f64).unwrap();
            decoder.show_due(due as f64);
            assert!(
                decoder.decoded_i420().unwrap() == expected[due],
                "{what}: the picture at input {due} differs"
            );
            // AV2's reordered streams go through its general block decoder, which
            // keeps no records.
            #[cfg(feature = "analysis")]
            if codec != "av2" {
                decoder.analysis_frame();
                assert!(decoder.analysis_length() > 0, "{what}: records at {due}");
            }
        }
    }
    assert!(
        answered.iter().all(|&a| a),
        "{what}: an input is unanswered"
    );
    assert_eq!(own_bytes, sent_bytes, "{what}: every byte counts once");
    (uncoded, reordered)
}

#[test]
fn every_picture_is_shown_one_input_late_as_the_encoder_reconstructed_it() {
    for codec in CODECS {
        for case in cases() {
            let (uncoded, reordered) = play(codec, &case);
            if case.name.contains("repeats") || case.name.contains("dropping") {
                assert!(uncoded > 0, "{codec}, {}: every input was coded", case.name);
            }
            // AV1's and VP9's packets leave in display order.
            if case.name.contains("pairs") && !matches!(codec, "av1" | "vp9") {
                assert!(reordered > 0, "{codec}, {}: no B frames", case.name);
            }
        }
    }
}

/// The stream changes to a new size, larger then smaller, at a key, while the
/// decoder may hold pictures of the old one and the display always does: each
/// picture is shown at its own time and size, and scored against its source.
#[test]
fn a_new_size_reaches_the_display_with_its_own_picture() {
    const INPUTS: usize = 6;
    for codec in CODECS {
        for overrides in ["", PAIRS] {
            let mut decoder = BrowserDecoder::new(codec).unwrap();
            let mut expected = Vec::new();
            for size in [SIZE, (192, 128), (64, 64)] {
                let case = Case {
                    overrides,
                    size,
                    ..PLAIN
                };
                let sources = inputs(&case, INPUTS);
                let first = expected.len();
                for picture in self::expected(codec, &case, &sources) {
                    expected.push((size, picture));
                }
                let mut encoder = encoder(codec, &case);
                for (input, &index) in sources.iter().enumerate() {
                    encoder.encode_input(&source_of(size, index), None).unwrap();
                    let mut pictures = settled(&mut encoder);
                    if input + 1 == INPUTS {
                        encoder.finish();
                        pictures.extend(settled(&mut encoder));
                    }
                    for picture in pictures {
                        let label = (first + picture.input) as f64;
                        decoder.decode_delayed(&picture.packet, label).unwrap();
                    }
                    let Some(due) = (first + input).checked_sub(1) else {
                        continue;
                    };
                    let what = format!("{codec} {overrides:?}: the picture at {due}");
                    decoder.release_due(due as f64).unwrap();
                    assert!(decoder.show_due(due as f64), "{what} is late");
                    let (size, ref picture) = expected[due];
                    assert_eq!((decoder.width(), decoder.height()), size, "{what}");
                    let stream = (decoder.stream_width(), decoder.stream_height());
                    // VP9 signals no size but each frame's: the stream's is the largest so far.
                    let so_far = expected[..=due].iter().map(|&(size, _)| size).max();
                    let stream_size = if codec == "vp9" {
                        so_far.unwrap()
                    } else {
                        size
                    };
                    assert_eq!(stream, stream_size, "{what}: the stream's size");
                    assert!(decoder.decoded_i420().unwrap() == *picture, "{what}");
                    let own = packed(source_of(size, due % INPUTS).picture());
                    assert!(decoder.psnr(&own).unwrap() > 20.0, "{what}: its score");
                }
            }
        }
    }
}

/// Large enough for three layers of at least 64 samples.
const LAYERED_SIZE: (usize, usize) = (256, 256);

/// Spatial layers: a receiver of any number of them shows every picture of its top
/// layer one input late, as the encoder reconstructed it.
#[test]
fn every_spatial_layer_is_shown_one_input_late() {
    for codec in ["av1", "vp9"] {
        for layers in [2, 3] {
            for (name, repeats) in [
                ("spatial layers", PLAIN.repeats),
                ("spatial layers, repeats", |i: usize| {
                    i.is_multiple_of(5) || i % 9 > 6
                }),
            ] {
                let overrides = format!("{PAIRS}spatial.layers = {layers}\n");
                for layers_dropped in 0..layers {
                    let case = Case {
                        name,
                        overrides: &overrides,
                        repeats,
                        size: LAYERED_SIZE,
                        layers_dropped,
                        ..PLAIN
                    };
                    play(codec, &case);
                }
            }
        }
    }
}

/// Bytes are counted under the picture they code: an anchor sent in the packet of
/// the picture before it is still the anchor's.
#[test]
fn bytes_belong_to_the_picture_they_code() {
    let case = Case {
        overrides: PAIRS,
        ..PLAIN
    };
    for codec in ["av1", "vp9"] {
        let mut encoder = encoder(codec, &case);
        let mut anchors = 0;
        for input in 0..9 {
            encoder.encode_input(&source(input), None).unwrap();
            let pictures = settled(&mut encoder);
            let [between, anchor] = &pictures[..] else {
                continue;
            };
            assert_eq!(between.input + 1, anchor.input, "{codec}");
            assert!(between.coded_bytes < between.packet.len(), "{codec}");
            assert!(anchor.coded_bytes > anchor.packet.len(), "{codec}");
            anchors += 1;
        }
        assert!(anchors >= 3, "{codec}: {anchors} pairs");
    }
}

/// How a receiver has its losses repaired.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Repair {
    /// It asks for a key.
    Key,
    /// It acknowledges what it decodes and reports what it lost.
    Reports,
}

/// Over RTP, with packets reordered and some lost: what is shown is always the
/// encoder's picture of its label, and the last pictures are on time again.
#[test]
fn a_lossy_link_shows_no_wrong_picture_and_recovers_its_delay() {
    for codec in ["h264", "hevc", "vvc", "av1", "vp9"] {
        let keys = play_over_lossy_link(codec, Repair::Key, PAIRS);
        assert!(keys > 1, "{codec}: no loss needed a key");
        // The key is the only picture marked before the last loss: a mark that is lost leaves nothing to repair from.
        let references = format!("{PAIRS}ltr.interval = 40\n");
        let keys = play_over_lossy_link(codec, Repair::Reports, &references);
        assert_eq!(keys, 1, "{codec}: a reported loss was repaired by a key");
        // VP9 has no intra refresh, AV1 none in a stream with long-term references.
        let (repair, settings) = match codec {
            "vp9" => continue,
            "av1" => (Repair::Key, PAIRS),
            _ => (Repair::Reports, &references[..]),
        };
        play_over_lossy_link(codec, repair, &format!("{settings}refresh.period = 12\n"));
    }
}

/// The same with two spatial layers, of which some units lose only the upper one: the
/// lower is then on display until the reported loss is repaired.
#[test]
fn a_lossy_link_shows_no_wrong_spatial_layer_and_recovers_it() {
    for codec in ["av1", "vp9"] {
        let layered = format!("{PAIRS}spatial.layers = 2\n");
        play_over_lossy_link(codec, Repair::Reports, &layered);
    }
}

/// Inputs whose packets the link loses.
const LOST: [usize; 4] = [7, 12, 13, 22];
/// Inputs of which it loses the upper spatial layer.
const UPPER_LOST: [usize; 3] = [4, 17, 30];

/// Send what `encoder` has coded over the link: the packets that arrive, and how many
/// of the pictures sent are keys.
fn over_link(encoder: &mut BrowserEncoder, sender: &mut RtpSender) -> (Vec<Vec<u8>>, usize) {
    let (mut arriving, mut keys) = (Vec::new(), 0);
    while encoder.next_picture() {
        keys += usize::from(encoder.key());
        let unit = encoder.take_packet();
        let time = encoder.input_index() * FRAME_US;
        let packets = sender.packetize(encoder, &unit, time).unwrap();
        let input = encoder.input_index() as usize;
        if !LOST.contains(&input) {
            let upper_arrives = !UPPER_LOST.contains(&input);
            let packets =
                (0..packets).filter(|&index| upper_arrives || sender.packet_spatial_id(index) == 0);
            arriving.extend(packets.map(|index| sender.packet(index)));
        }
    }
    (arriving, keys)
}

/// Tell the encoder and its twin whether RTP frame `frame` arrived.
fn feed_back(encoder: &mut BrowserEncoder, twin: &mut BrowserEncoder, frame: f64, arrived: bool) {
    let sent = encoder.sent_frame(frame as u64);
    if arrived {
        encoder.acknowledge_frame(frame).unwrap();
    } else {
        encoder.report_lost_frame(frame).unwrap();
    }
    for (picture, layer) in sent {
        if arrived {
            twin.inner.acknowledge_layer(picture, layer);
        } else {
            twin.inner.report_layer_loss(picture, layer);
        }
    }
}

/// Play a stream of `overrides` over the link; the key frames coded.
fn play_over_lossy_link(codec: &str, repair: Repair, overrides: &str) -> usize {
    const DESCRIPTOR_ID: u8 = 3;
    const COUNT: usize = 48;
    let layered = overrides.contains("spatial.layers");
    let case = Case {
        overrides,
        size: if layered { LAYERED_SIZE } else { SIZE },
        ..PLAIN
    };
    let what = format!("{codec}, {repair:?}, {overrides:?}");
    let mut encoder = encoder(codec, &case);
    // The same requests at the same inputs give the same stream.
    let mut twin = self::encoder(codec, &case);
    let mut sender = RtpSender::new(codec, 400, DESCRIPTOR_ID).unwrap();
    let mut receiver = RtpReceiver::new(codec, DESCRIPTOR_ID, false).unwrap();
    let mut decoder = BrowserDecoder::new(codec).unwrap();
    decoder.set_stream_size(case.size.0, case.size.1);
    let mut reconstructed = vec![Vec::new(); COUNT];
    let (mut late, mut keys, mut reports, mut lower_shown) = (0, 0, 0, 0);
    for input in 0..COUNT {
        let frame = source_of(case.size, input);
        for (coded, layers) in twin.inner.encode_reconstructed(Some(frame.picture())) {
            reconstructed[coded.metadata.input as usize] =
                layers.iter().map(packed).collect::<Vec<_>>();
        }
        encoder.encode_input(&frame, None).unwrap();
        let (arriving, coded_keys) = over_link(&mut encoder, &mut sender);
        keys += coded_keys;
        // The packets of one input arrive in reverse.
        for packet in arriving.iter().rev() {
            receiver.push(packet).unwrap();
        }
        let mut refused = false;
        let due = input as f64 - 1.0;
        if input >= 2 {
            receiver.set_playout_deadline(nc_rtp::rtp_timestamp(
                ((due - 1.0) * FRAME_US).round() as i64
            ));
        }
        while let Some(unit) = receiver.pop() {
            let label = f64::from(receiver.timestamp()) / 90_000.0 * f64::from(FPS);
            let decoded = decoder.decode_labelled(&unit, label.round() as i64);
            refused |= decoded.is_err();
            if repair == Repair::Reports && decoded.is_ok() {
                for frame in receiver.frame_ids() {
                    feed_back(&mut encoder, &mut twin, frame, true);
                }
            }
        }
        match repair {
            Repair::Key if receiver.keyframe_needed() || refused => {
                encoder.request_keyframe();
                twin.request_keyframe();
            }
            Repair::Key => {}
            Repair::Reports => {
                for frame in receiver.lost_frames() {
                    reports += 1;
                    feed_back(&mut encoder, &mut twin, frame, false);
                }
            }
        }
        decoder.release_due(due).unwrap();
        decoder.show_due(due);
        let label = decoder.shown_label();
        // Nothing is lost before the first of them: every picture is on time.
        if (2..LOST[0].min(UPPER_LOST[0])).contains(&input) {
            assert!(
                (label - due).abs() < 0.5,
                "{what}: input {input} shows {label}"
            );
        }
        if label >= 0.0 {
            let layer = if layered {
                usize::from(decoder.spatial_id())
            } else {
                0
            };
            lower_shown += usize::from(layered && layer == 0);
            assert!(
                decoder.decoded_i420().unwrap() == reconstructed[label as usize][layer],
                "{what}: input {input} shows a wrong picture {label}"
            );
        }
        late = if (due - label).abs() < 0.5 {
            0
        } else {
            late + 1
        };
    }
    assert!(
        repair == Repair::Key || reports > 0,
        "{what}: nothing reported"
    );
    assert_eq!(late, 0, "{what}: the output stays late after a loss");
    if layered {
        assert!(lower_shown > 0, "{what}: the lower layer is never shown");
        assert_eq!(
            decoder.spatial_id(),
            1,
            "{what}: the upper layer stays lost"
        );
    }
    keys
}
