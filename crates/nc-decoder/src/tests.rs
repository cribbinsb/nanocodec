//! The common decoder over every codec: streams of our encoders with a frame
//! of delay (pictures coded out of display order) come back bit-exact, in
//! order and with their times, whole, from a configuration record and after a
//! jump.

use std::collections::BTreeMap;

use nc_common::decode::{DecodeError, annex_b_units};
use nc_common::{Picture, PlaneIndex, RawFrame};
use nc_encoder::{
    Codec, CodecBackend, EncodedFrame, Encoder, EncoderConfig, FrameRate, FrameType,
    ParamOverrides, SentUnits, StreamSignal, TemporalPattern,
};

use crate::{Decoder, Region, RegionScaler, RgbLayout, RgbMut, TimedPicture};

mod facts;
mod limits;
mod packets;
mod unshown;

const WIDTH: usize = 64;
const HEIGHT: usize = 48;
const INPUTS: usize = 14;
/// Inputs between key frames.
const KEY_PERIOD: u32 = 6;
/// The caller's clock: any numbers do.
const START: i64 = 90_000;
const TICKS: i64 = 3003;

/// One packet of a stream.
struct Packet {
    data: Vec<u8>,
    time: i64,
    key: bool,
}

/// A coded stream and the reconstruction shown at each time.
struct Stream {
    codec: Codec,
    packets: Vec<Packet>,
    expected: BTreeMap<i64, Vec<u8>>,
}

fn time_of(input: u64) -> i64 {
    START + input as i64 * TICKS
}

/// A moving pattern, so that later pictures carry motion and residuals.
fn source(input: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                *sample = (((x + 2 * input) * 5 + (y + input) * 3 + ((x ^ y) & 7) * 4) % 200) as u8;
            }
        }
    }
    picture
}

fn yuv(frame: &crate::ShownFrame<'_>) -> Vec<u8> {
    let mut out = Vec::new();
    frame.write_yuv(&mut out, 3).unwrap();
    out
}

/// A stream in pairs, with a frame of delay.
fn encode<B: CodecBackend>(codec: Codec) -> Stream {
    let mut params = ParamOverrides::default();
    params.set("structure.delay_frames", 1.);
    params.set("layers.count", 1.);
    params.set(
        "structure.pattern",
        f32::from(TemporalPattern::Pairs.code()),
    );
    encode_with::<B>(codec, 1, params)
}

fn encode_with<B: CodecBackend>(
    codec: Codec,
    temporal_layers: u8,
    params: ParamOverrides,
) -> Stream {
    let mut encoder = Encoder::<B>::new_delayed(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: match codec {
            Codec::H264 | Codec::Hevc | Codec::Vvc => 30,
            Codec::Av1 | Codec::Vp9 | Codec::Av2 => 120,
        },
        intra_period: KEY_PERIOD,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    let mut units = SentUnits::new(&encoder);
    let mut stream = Stream {
        codec,
        packets: Vec::new(),
        expected: BTreeMap::new(),
    };
    let mut take = |encoder: &Encoder<B>, frame: Option<EncodedFrame>| {
        let Some(frame) = frame else { return false };
        let recon = crate::ShownPicture::whole(encoder.reconstruction());
        let recon = yuv(&crate::ShownFrame::Eight(recon));
        stream.expected.insert(time_of(frame.metadata.input), recon);
        for unit in units.push(frame) {
            stream.packets.push(Packet {
                data: unit.data,
                time: time_of(unit.shows.input),
                key: unit.shows.frame_type == FrameType::Key,
            });
        }
        true
    };
    for input in 0..INPUTS {
        let picture = source(input);
        let first = encoder
            .encode_delayed(&RawFrame::from_picture(&picture), None)
            .unwrap();
        take(&encoder, first);
        loop {
            let waiting = encoder.encode_waiting();
            if !take(&encoder, waiting) {
                break;
            }
        }
    }
    let last = encoder.finish_delayed();
    take(&encoder, last);
    assert_eq!(stream.expected.len(), INPUTS, "{codec:?}");
    stream
}

fn streams() -> [Stream; 6] {
    [
        encode::<nc_h264::H264Backend>(Codec::H264),
        encode::<nc_hevc::HevcBackend>(Codec::Hevc),
        encode::<nc_vvc::VvcBackend>(Codec::Vvc),
        encode::<nc_av1::Av1Backend>(Codec::Av1),
        encode::<nc_vp9::Vp9Backend>(Codec::Vp9),
        encode::<nc_av2::Av2Backend>(Codec::Av2),
    ]
}

/// The pictures now due.
fn due(decoder: &mut Decoder) -> Vec<(i64, Vec<u8>)> {
    let mut pictures = Vec::new();
    while let Some(TimedPicture { time, frame, .. }) = decoder.next_picture() {
        pictures.push((time, yuv(&frame)));
    }
    pictures
}

/// Every picture of `packets`, the end of the stream included.
fn decode(decoder: &mut Decoder, packets: &[Packet]) -> Vec<(i64, Vec<u8>)> {
    let mut pictures = Vec::new();
    for packet in packets {
        assert!(decoder.push(&packet.data, packet.time).unwrap());
        pictures.extend(due(decoder));
    }
    decoder.flush().unwrap();
    pictures.extend(due(decoder));
    pictures
}

/// The pictures of `stream` shown from `time` on.
fn expected_from(stream: &Stream, time: i64) -> Vec<(i64, Vec<u8>)> {
    let shown = stream.expected.range(time..);
    shown.map(|(&time, recon)| (time, recon.clone())).collect()
}

/// The index of the last key frame's packet.
fn last_key(stream: &Stream) -> usize {
    let key = stream.packets.iter().rposition(|packet| packet.key);
    key.filter(|&at| at > 0).expect("a second key frame")
}

fn check(got: &[(i64, Vec<u8>)], want: &[(i64, Vec<u8>)], case: &str) {
    let times = |pictures: &[(i64, Vec<u8>)]| pictures.iter().map(|p| p.0).collect::<Vec<_>>();
    assert_eq!(times(got), times(want), "{case}");
    assert!(got == want, "{case}: samples differ");
}

/// How to fill a strip of pictures over hours: only the keys are read.
#[test]
fn a_key_frame_alone_gives_a_thumbnail() {
    const SMALL: (usize, usize) = (WIDTH / 4, HEIGHT / 4);
    let layout = RgbLayout::Rgb;
    let stride = SMALL.0 * layout.pixel_bytes();
    for stream in streams() {
        let mut scaler = RegionScaler::new();
        let mut thumbnail = |picture: &TimedPicture<'_>| {
            let mut data = vec![0; stride * SMALL.1];
            let out = RgbMut {
                data: &mut data,
                stride,
                width: SMALL.0,
                height: SMALL.1,
                layout,
            };
            let whole = Region::whole((WIDTH, HEIGHT));
            scaler
                .to_rgb(&picture.frame, picture.colour, whole, out)
                .unwrap();
            data
        };
        let mut all = BTreeMap::new();
        let mut decoder = Decoder::new(stream.codec).unwrap();
        let mut keys = BTreeMap::new();
        let mut key_decoder = Decoder::new(stream.codec).unwrap();
        for packet in &stream.packets {
            decoder.push(&packet.data, packet.time).unwrap();
            while let Some(picture) = decoder.next_picture() {
                all.insert(picture.time, thumbnail(&picture));
            }
            if packet.key {
                key_decoder.reset();
                key_decoder.push(&packet.data, packet.time).unwrap();
                key_decoder.flush().unwrap();
                let picture = key_decoder.next_picture().expect("a key frame's picture");
                keys.insert(picture.time, thumbnail(&picture));
            }
        }
        assert!(keys.len() > 1, "{:?}", stream.codec);
        for (time, picture) in keys {
            assert!(all[&time] == picture, "{:?} {time}", stream.codec);
        }
    }
}

#[test]
fn pictures_come_in_display_order_with_their_times() {
    for stream in streams() {
        let mut decoder = Decoder::new(stream.codec).unwrap();
        let got = decode(&mut decoder, &stream.packets);
        check(
            &got,
            &expected_from(&stream, START),
            &format!("{:?}", stream.codec),
        );
    }
}

#[test]
fn a_reset_decodes_as_a_new_decoder_does() {
    for stream in streams() {
        let codec = stream.codec;
        let key = last_key(&stream);
        let mut decoder = Decoder::new(codec).unwrap();
        // Left in the middle of a pair, a picture taken or not.
        for packets in [2, 3, 4] {
            for packet in &stream.packets[..packets] {
                decoder.push(&packet.data, packet.time).unwrap();
            }
            decoder.reset();
            assert!(decoder.next_picture().is_none(), "{codec:?}");
            // Nothing before the jump can be predicted from.
            let after = &stream.packets[packets];
            assert!(!after.key);
            assert!(decoder.push(&after.data, after.time).is_err(), "{codec:?}");
            decoder.reset();
            let got = decode(&mut decoder, &stream.packets[key..]);
            let want = expected_from(&stream, stream.packets[key].time);
            check(&got, &want, &format!("{codec:?} after {packets} packets"));
        }
    }
}

/// `units` as the payload of an array of a record or a packet: each after its
/// length of `bytes` bytes.
fn prefixed(units: &[&[u8]], bytes: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for unit in units {
        out.extend_from_slice(&(unit.len() as u32).to_be_bytes()[4 - bytes..]);
        out.extend_from_slice(unit);
    }
    out
}

/// `stream` as an MP4 file whose samples lack parameter sets holds it: its
/// record and samples.
fn stored(stream: &Stream) -> (Vec<u8>, Vec<Packet>) {
    let codec = stream.codec;
    let is_set = |unit: &[u8]| match codec {
        Codec::H264 => matches!(unit[0] & 31, 7 | 8),
        Codec::Hevc => matches!(unit[0] >> 1, 32..=34),
        Codec::Vvc => matches!(unit[1] >> 3, 15 | 16),
        _ => unreachable!("a codec of NAL units"),
    };
    let first = annex_b_units(&stream.packets[0].data).unwrap();
    let sets: Vec<&[u8]> = first.into_iter().filter(|unit| is_set(unit)).collect();
    let mut record = match codec {
        Codec::H264 => {
            let mut record = vec![1, 0, 0, 0, 0xff, 0xe0 | (sets.len() - 1) as u8];
            record.extend(prefixed(&sets[..sets.len() - 1], 2));
            record.push(1);
            record.extend(prefixed(&sets[sets.len() - 1..], 2));
            return (record, samples(stream, is_set));
        }
        Codec::Hevc => {
            let mut record = vec![1];
            record.extend([0; 20]);
            record.push(3);
            record
        }
        _ => vec![0xfe], // no profile, tier and level
    };
    record.push(1); // one array: units of any type
    record.extend([0, 0, sets.len() as u8]);
    record.extend(prefixed(&sets, 2));
    (record, samples(stream, is_set))
}

/// The packets with length prefixes and without parameter sets.
fn samples(stream: &Stream, is_set: impl Fn(&[u8]) -> bool) -> Vec<Packet> {
    let sample = |packet: &Packet| {
        let mut units = annex_b_units(&packet.data).unwrap();
        units.retain(|unit| !is_set(unit));
        Packet {
            data: prefixed(&units, 4),
            ..*packet
        }
    };
    stream.packets.iter().map(sample).collect()
}

#[test]
fn a_configuration_record_stands_for_the_parameter_sets() {
    for stream in &streams()[..3] {
        let case = format!("{:?} record", stream.codec);
        let (record, packets) = stored(stream);
        let mut decoder = Decoder::with_config(stream.codec, &record).unwrap();
        let got = decode(&mut decoder, &packets);
        check(&got, &expected_from(stream, START), &case);
        // A jump keeps them.
        decoder.reset();
        let key = last_key(stream);
        let got = decode(&mut decoder, &packets[key..]);
        check(&got, &expected_from(stream, packets[key].time), &case);
        // Without the record there is nothing to decode by.
        let mut decoder = Decoder::new(stream.codec).unwrap();
        assert!(decoder.push(&packets[0].data, 0).is_err(), "{case}");
    }
}

#[test]
fn an_av1_record_holds_the_sequence_header() {
    /// `obu_type` of a sequence header, in a header byte with a size field.
    const SEQUENCE_HEADER: u8 = (1 << 3) | 2;
    let stream = encode::<nc_av1::Av1Backend>(Codec::Av1);
    // A temporal delimiter (two bytes), then the sequence header.
    let strip = |data: &[u8]| {
        let at = if data[0] >> 3 == 2 { 2 } else { 0 };
        if data[at] == SEQUENCE_HEADER {
            let end = at + 2 + usize::from(data[at + 1]);
            (data[at..end].to_vec(), data[end..].to_vec())
        } else {
            (Vec::new(), data[at..].to_vec())
        }
    };
    let mut record = vec![0x81, 0, 0, 0];
    record.extend(strip(&stream.packets[0].data).0);
    assert!(
        record.len() > 4,
        "the key frame repeats its sequence header"
    );
    let sample = |packet: &Packet| Packet {
        data: strip(&packet.data).1,
        ..*packet
    };
    let packets: Vec<Packet> = stream.packets.iter().map(sample).collect();
    let mut decoder = Decoder::with_config(Codec::Av1, &record).unwrap();
    let got = decode(&mut decoder, &packets);
    check(&got, &expected_from(&stream, START), "AV1 record");
    decoder.reset();
    let key = last_key(&stream);
    let got = decode(&mut decoder, &packets[key..]);
    check(&got, &expected_from(&stream, packets[key].time), "AV1 jump");
}

#[test]
fn parameter_sets_alone_are_kept() {
    for stream in &streams()[..3] {
        let codec = stream.codec;
        let units = annex_b_units(&stream.packets[0].data).unwrap();
        let slice = units.len() - 1;
        let framed = |units: &[&[u8]]| {
            let mut out = Vec::new();
            for unit in units {
                out.extend_from_slice(&[0, 0, 0, 1]);
                out.extend_from_slice(unit);
            }
            out
        };
        let mut decoder = Decoder::new(codec).unwrap();
        assert_eq!(decoder.push(&framed(&units[..slice]), 1), Ok(false));
        assert!(decoder.next_picture().is_none());
        assert_eq!(decoder.push(&framed(&units[slice..]), 2), Ok(true));
        decoder.flush().unwrap();
        assert_eq!(decoder.next_picture().unwrap().time, 2, "{codec:?}");
    }
}

#[test]
fn garbage_is_an_error_and_the_next_key_frame_decodes() {
    for stream in streams() {
        let codec = stream.codec;
        let key = last_key(&stream);
        let mut decoder = Decoder::new(codec).unwrap();
        for packet in &stream.packets[..key] {
            let half = &packet.data[..packet.data.len() / 2];
            let _ = decoder.push(half, packet.time);
        }
        assert!(decoder.push(&[0xff; 40], 0).is_err(), "{codec:?}");
        decoder.reset();
        let got = decode(&mut decoder, &stream.packets[key..]);
        let want = expected_from(&stream, stream.packets[key].time);
        check(&got, &want, &format!("{codec:?} after garbage"));
    }
}

#[test]
fn settings_a_codec_lacks_are_refused() {
    let mut hevc = Decoder::new(Codec::Hevc).unwrap();
    assert!(hevc.set_operating_point(0).is_ok());
    assert!(hevc.set_operating_point(1).is_err());
    assert!(
        Decoder::new(Codec::Av1)
            .unwrap()
            .set_operating_point(31)
            .is_ok()
    );
    assert!(matches!(
        Decoder::new(Codec::Vp9).unwrap().push_nal(&[0x67], 0),
        Err(DecodeError::Unsupported(_))
    ));
}
