//! `nanocodec::mux` on the encoders' own packets: every codec's record and
//! container form, whole files and segments, and packets damaged at random,
//! which must be refused or written but never panic.

#![cfg(all(
    feature = "mux",
    feature = "h264",
    feature = "hevc",
    feature = "vvc",
    feature = "av1",
    feature = "vp9"
))]

use std::io::Cursor;

use nanocodec::common::SplitMix64;
use nanocodec::mux::{
    Container, FileWriter, Movie, SegmentKind, SegmentWriter, VideoPacket, VideoTrack,
    configuration_record, container_packet,
};
use nanocodec::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, ParamOverrides, RawFrame, StreamSignal,
};

const WIDTH: usize = 64;
const HEIGHT: usize = 48;
const RATE: FrameRate = FrameRate { num: 30, den: 1 };
/// Damaged packets tried of each codec.
const DAMAGED: u64 = 20_000;

/// Four frames: key, P, key, P.
fn stream<B: CodecBackend>(codec: Codec) -> (Codec, Vec<Vec<u8>>) {
    let config = EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: RATE,
        quantizer: 30,
        intra_period: 2,
        block_log2: if codec == Codec::Vvc { 5 } else { 4 },
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal::default(),
        params: ParamOverrides::default().coding_every_frame(),
    };
    let mut encoder = Encoder::<B>::new(config).unwrap();
    let packets = (0..4_u8).map(|index| {
        let picture = vec![100 + 10 * index; WIDTH * HEIGHT * 3 / 2];
        let frame = RawFrame::packed_i420(&picture, WIDTH, HEIGHT).unwrap();
        encoder.encode_raw(&frame).unwrap().data
    });
    (codec, packets.collect())
}

fn streams() -> [(Codec, Vec<Vec<u8>>); 5] {
    [
        stream::<nanocodec::h264::H264Backend>(Codec::H264),
        stream::<nanocodec::hevc::HevcBackend>(Codec::Hevc),
        stream::<nanocodec::vvc::VvcBackend>(Codec::Vvc),
        stream::<nanocodec::av1::Av1Backend>(Codec::Av1),
        stream::<nanocodec::vp9::Vp9Backend>(Codec::Vp9),
    ]
}

fn track(codec: Codec) -> VideoTrack {
    VideoTrack::new(codec, WIDTH as u32, HEIGHT as u32, RATE, 30)
}

fn containers(codec: Codec) -> impl Iterator<Item = Container> {
    let all = [Container::Mp4, Container::Matroska, Container::WebM];
    all.into_iter().filter(move |c| c.check(codec).is_ok())
}

fn contains(bytes: &[u8], part: &[u8]) -> bool {
    bytes.windows(part.len()).any(|w| w == part)
}

#[test]
fn every_codec_has_a_record_and_goes_into_files_and_segments() {
    for (codec, packets) in streams() {
        let record = configuration_record(&track(codec), &packets[0]).unwrap();
        // 4:2:0 in 8 bits, where each record says so.
        match codec {
            Codec::H264 => assert!(record.ends_with(&[0xFD, 0xF8, 0xF8, 0])),
            Codec::Hevc => assert_eq!(record[16..19], [0xFD, 0xF8, 0xF8]),
            Codec::Vvc => assert_eq!((record[2] & 3, record[3]), (1, 0x1F)),
            Codec::Av1 => assert_eq!(record[2] & 0x7F, 0b0000_1100),
            _ => assert_eq!(record[2], 0x82),
        }
        let video = |index: usize| VideoPacket::new(&packets[index], index as i64, index % 2 == 0);
        for container in containers(codec) {
            let movie = Movie::new(track(codec));
            let out = Cursor::new(Vec::new());
            let mut file = FileWriter::new(out, container, movie.clone()).unwrap();
            let mut writer = SegmentWriter::new(container, movie).unwrap();
            let mut segments = Vec::new();
            for index in 0..packets.len() {
                file.write_video(&video(index)).unwrap();
                segments.extend(writer.write_video(&video(index)).unwrap());
            }
            let file = file.finish(4).unwrap().into_inner();
            segments.extend(writer.finish(4).unwrap());
            let kinds: Vec<SegmentKind> = segments.iter().map(|s| s.kind).collect();
            let group = |pts| SegmentKind::Group { pts };
            assert_eq!(kinds, [SegmentKind::Start, group(0), group(2)]);
            if codec != Codec::Vp9 || container == Container::Mp4 {
                assert!(contains(&file, &record), "{codec:?} {container:?}");
                assert!(contains(&segments[0].data, &record));
            }
            for (index, packet) in packets.iter().enumerate() {
                let stored = container_packet(codec, packet).unwrap();
                assert!(contains(&file, &stored));
                assert!(contains(&segments[1 + index / 2].data, &stored));
            }
        }
    }
}

/// A copy from one file to another: the stored packets and their record give the
/// file the encoder's packets gave.
#[test]
fn stored_packets_with_their_record_are_written_as_they_are() {
    for (codec, packets) in streams() {
        let record = configuration_record(&track(codec), &packets[0]).unwrap();
        // As the boxes hold it, with their version and flags.
        let boxed = match codec {
            Codec::Vvc => [&[0; 4][..], &record].concat(),
            Codec::Vp9 => [&[1, 0, 0, 0][..], &record].concat(),
            _ => record.clone(),
        };
        let stored: Vec<Vec<u8>> = packets
            .iter()
            .map(|packet| container_packet(codec, packet).unwrap())
            .collect();
        let written = |record: Option<&[u8]>, packets: &[Vec<u8>], container| {
            let movie = Movie::new(VideoTrack {
                record: record.map(<[u8]>::to_vec),
                ..track(codec)
            });
            let out = Cursor::new(Vec::new());
            let mut file = FileWriter::new(out, container, movie.clone()).unwrap();
            let mut writer = SegmentWriter::new(container, movie).unwrap();
            let mut segments = Vec::new();
            for (index, packet) in packets.iter().enumerate() {
                let packet = VideoPacket::new(packet, index as i64, index % 2 == 0);
                file.write_video(&packet).unwrap();
                segments.extend(writer.write_video(&packet).unwrap());
            }
            segments.extend(writer.finish(4).unwrap());
            let segments: Vec<Vec<u8>> = segments.into_iter().map(|s| s.data).collect();
            (file.finish(4).unwrap().into_inner(), segments)
        };
        for container in containers(codec) {
            let encoded = written(None, &packets, container);
            for record in [&record, &boxed] {
                let copied = written(Some(record), &stored, container);
                assert!(copied == encoded, "{codec:?} {container:?}");
            }
        }
        let movie = |record: &[u8]| {
            Movie::new(VideoTrack {
                record: Some(record.to_vec()),
                ..track(codec)
            })
        };
        assert!(SegmentWriter::new(Container::Mp4, movie(&[])).is_err());
        assert!(SegmentWriter::new(Container::Mp4, movie(&[0; 5])).is_err());
        // A record alone is no stream.
        let writer = SegmentWriter::new(Container::Mp4, movie(&record)).unwrap();
        assert!(writer.finish(1).is_err());
    }
}

#[test]
fn packets_that_contradict_the_stream_are_refused_and_leave_it_whole() {
    let (codec, packets) = stream::<nanocodec::vp9::Vp9Backend>(Codec::Vp9);
    let movie = Movie::new(track(codec));
    let mut writer = SegmentWriter::new(Container::Mp4, movie).unwrap();
    let good = |pts, dts, key: bool| VideoPacket {
        dts: Some(dts),
        ..VideoPacket::new(&packets[usize::from(!key)], pts, key)
    };
    assert!(writer.write_video(&good(0, 0, false)).is_err(), "no key");
    assert!(writer.write_video(&good(1, 0, true)).is_ok());
    let bad = [
        VideoPacket::new(&packets[1], 3, false),
        good(3, 0, false),
        good(3, 4, false),
        good(i64::MAX, 1, false),
        good(3, i64::MIN, false),
        VideoPacket {
            data: &[],
            ..good(3, 1, false)
        },
    ];
    for packet in bad {
        assert!(writer.write_video(&packet).is_err(), "{packet:?}");
    }
    assert!(writer.write_video(&good(3, 1, false)).is_ok());
    assert_eq!(writer.finish(4).unwrap().len(), 2);
}

#[test]
fn damaged_packets_never_panic() {
    let mut random = SplitMix64::new(4);
    for (codec, packets) in streams() {
        for _ in 0..DAMAGED {
            let mut packet = packets[0].clone();
            // The headers are at the front: damage there reaches the parsers.
            let span = packet.len().min(64) as u64;
            for _ in 0..=random.next_u64() % 4 {
                packet[(random.next_u64() % span) as usize] = random.next_u64() as u8;
            }
            packet.truncate(1 + (random.next_u64() % (2 * span)) as usize);
            let _ = configuration_record(&track(codec), &packet);
            let _ = container_packet(codec, &packet);
        }
    }
}
