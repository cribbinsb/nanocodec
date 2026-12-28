//! [`PacketParser`] against decoding: starts, sizes, and droppable packets that
//! really can be dropped.

use nc_common::decode::DecodeError;
use nc_encoder::requested_temporal_layers;

use super::{HEIGHT, Packet, START, WIDTH, check, decode, encode_with, expected_from};
use super::{Stream, stored, streams};
use crate::{Codec, Decoder, Droppable, PacketInfo, PacketParser, Start};

const LAYERS: u8 = 3;

/// Streams of three temporal layers, whose top one nothing refers to.
pub(super) fn layered() -> [Stream; 6] {
    fn encode<B: nc_encoder::CodecBackend>(codec: Codec) -> Stream {
        encode_with::<B>(codec, LAYERS, requested_temporal_layers(LAYERS))
    }
    [
        encode::<nc_h264::H264Backend>(Codec::H264),
        encode::<nc_hevc::HevcBackend>(Codec::Hevc),
        encode::<nc_vvc::VvcBackend>(Codec::Vvc),
        encode::<nc_av1::Av1Backend>(Codec::Av1),
        encode::<nc_vp9::Vp9Backend>(Codec::Vp9),
        encode::<nc_av2::Av2Backend>(Codec::Av2),
    ]
}

fn facts(parser: &mut PacketParser, packets: &[Packet]) -> Vec<PacketInfo> {
    let parse = |packet: &Packet| parser.parse(&packet.data).unwrap();
    packets.iter().map(parse).collect()
}

#[test]
fn starts_and_sizes_are_those_of_the_stream() {
    for stream in streams().iter().chain(&layered()) {
        let codec = stream.codec;
        let mut parser = PacketParser::new(codec).unwrap();
        let infos = facts(&mut parser, &stream.packets);
        for (at, (info, packet)) in infos.iter().zip(&stream.packets).enumerate() {
            let is_start = matches!(info.start, Start::Key | Start::OpenGop);
            assert_eq!(is_start, packet.key, "{codec:?} packet {at}: {info:?}");
            if let Some(size) = info.size {
                assert_eq!(size, (WIDTH, HEIGHT), "{codec:?} packet {at}");
            }
            assert!(!packet.key || info.size.is_some(), "{codec:?} packet {at}");
        }
        assert_eq!(infos[0].start, Start::Key, "{codec:?}");
    }
}

#[test]
fn droppable_packets_can_be_dropped() {
    for stream in layered() {
        let codec = stream.codec;
        let mut parser = PacketParser::new(codec).unwrap();
        let infos = facts(&mut parser, &stream.packets);
        let dropped = |info: &PacketInfo| info.droppable == Droppable::Yes;
        // Nothing says so in VP9: the next frame may use the last one's vectors.
        assert_eq!(infos.iter().any(dropped), codec != Codec::Vp9, "{codec:?}");
        let mut packets = stream.packets.iter().zip(&infos);
        let mut want = expected_from(&stream, START);
        for (packet, _) in packets.clone().filter(|(_, info)| dropped(info)) {
            want.retain(|(time, _)| *time != packet.time);
        }
        let kept: Vec<Packet> = packets
            .by_ref()
            .filter(|(_, info)| !dropped(info))
            .map(|(packet, _)| Packet {
                data: packet.data.clone(),
                ..*packet
            })
            .collect();
        let got = decode(&mut Decoder::new(codec).unwrap(), &kept);
        check(&got, &want, &format!("{codec:?} without droppable packets"));
    }
}

#[test]
fn what_a_missing_parameter_set_would_tell_is_unknown() {
    for stream in streams() {
        let mut parser = PacketParser::new(stream.codec).unwrap();
        let info = parser.parse(&stream.packets[1].data).unwrap();
        // VP9 has no parameter sets, but takes the size from a reference.
        assert_eq!(info.size, None, "{:?}", stream.codec);
    }
    let av1 = &streams()[3];
    let info = PacketParser::new(Codec::Av1)
        .unwrap()
        .parse(&av1.packets[1].data)
        .unwrap();
    assert_eq!(info.start, Start::Unknown);
    assert_eq!(info.droppable, Droppable::Unknown);
}

#[test]
fn a_configuration_record_tells_the_size() {
    for stream in &streams()[..3] {
        let (record, packets) = stored(stream);
        let mut parser = PacketParser::with_config(stream.codec, &record).unwrap();
        for info in facts(&mut parser, &packets) {
            assert_eq!(info.size, Some((WIDTH, HEIGHT)), "{:?}", stream.codec);
        }
    }
}

/// The answers a NAL unit type alone may tempt to guess.
#[test]
fn pictures_that_only_look_like_keys_are_told_apart() {
    // `first_mb_in_slice` 0, `slice_type` 7 (I), `pic_parameter_set_id` 0.
    const I_SLICE: [u8; 2] = [0b1000_1000, 0b1100_0000];
    let parse = |codec, unit: &[u8]| {
        let packet = [&[0, 0, 1], unit].concat();
        PacketParser::new(codec).unwrap().parse(&packet).unwrap()
    };
    let h264 = |units: &[u8]| parse(Codec::H264, units).start;
    let slice = [&[0x61][..], &I_SLICE].concat();
    assert_eq!(h264(&slice), Start::No);
    // The same after a recovery point SEI message of 0 further frames, of 2,
    // and before a P slice (`slice_type` 5).
    let with_recovery =
        |count: u8, slice: &[u8]| [&[0x06, 6, 1, count, 0x80, 0, 0, 1][..], slice].concat();
    assert_eq!(h264(&with_recovery(0b1100_0000, &slice)), Start::OpenGop);
    assert_eq!(h264(&with_recovery(0b0110_0000, &slice)), Start::No);
    let p_slice = [0x61, 0b1001_1010, 0b1000_0000];
    assert_eq!(h264(&with_recovery(0b1100_0000, &p_slice)), Start::No);

    // HEVC: a CRA picture (type 21) may have leading pictures; `RSV_IRAP_22` is
    // ignored.
    let hevc = |kind: u8| parse(Codec::Hevc, &[kind << 1, 1, 0x80, 0x80]);
    assert_eq!(hevc(21).start, Start::OpenGop);
    assert_eq!(hevc(19).start, Start::Key);
    assert_eq!(hevc(22), PacketInfo::EMPTY);
    // `TRAIL_N` may still be a reference of higher sub-layers, which only the
    // SPS tells; `TRAIL_R` is one.
    assert_eq!(hevc(0).droppable, Droppable::Unknown);
    assert_eq!(hevc(1).droppable, Droppable::No);

    // VVC: gradual refresh (type 10) is no start, a CRA picture (9) an open one.
    let vvc = |kind: u8| parse(Codec::Vvc, &[0, kind << 3 | 1, 0x80, 0x80]).start;
    assert_eq!(vvc(10), Start::No);
    assert_eq!(vvc(9), Start::OpenGop);
    assert_eq!(vvc(8), Start::Key);
}

#[test]
fn a_picture_header_alone_cannot_be_dropped() {
    // VVC §7.3.2.7: ph_gdr_or_irap_pic_flag 0, ph_non_ref_pic_flag 1. Its slices
    // come in units of their own.
    let mut parser = PacketParser::new(Codec::Vvc).unwrap();
    let info = parser
        .parse(&[0, 0, 1, 0, 19 << 3 | 1, 0b0111_1000, 0x80, 0x80])
        .unwrap();
    assert_eq!(info.droppable, Droppable::No);
}

#[test]
fn damaged_packets_are_errors_or_unknown() {
    for stream in streams() {
        let codec = stream.codec;
        for packet in &stream.packets {
            let mut parser = PacketParser::new(codec).unwrap();
            for end in 0..packet.data.len().min(200) {
                let _ = parser.parse(&packet.data[..end]);
            }
        }
        let mut parser = PacketParser::new(codec).unwrap();
        match parser.parse(&[0xff; 40]) {
            Err(DecodeError::Unsupported(_)) => panic!("{codec:?}"),
            Err(_) => {}
            Ok(info) => assert_eq!(info.start, Start::Unknown, "{codec:?}"),
        }
    }
}
