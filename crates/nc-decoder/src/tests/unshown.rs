//! [`Decoder::push_unshown`]: a picture fetched past packets that are not shown
//! is the one a full decode gives.

use super::packets::layered;
use super::{Packet, START, Stream, check, due, expected_from, streams};
use crate::{Codec, Decoder};

/// The pictures of `packets` that come out when only those `wanted` are shown.
fn fetch(codec: Codec, packets: &[Packet], wanted: impl Fn(&Packet) -> bool) -> Pictures {
    let mut decoder = Decoder::new(codec).unwrap();
    let mut pictures = Vec::new();
    for packet in packets {
        let holds_picture = if wanted(packet) {
            decoder.push(&packet.data, packet.time)
        } else {
            decoder.push_unshown(&packet.data)
        };
        assert!(holds_picture.unwrap(), "{codec:?}");
        pictures.extend(due(&mut decoder));
    }
    decoder.flush().unwrap();
    pictures.extend(due(&mut decoder));
    pictures
}

type Pictures = Vec<(i64, Vec<u8>)>;

/// The full decode's pictures whose time is `wanted`.
fn expected(stream: &Stream, wanted: impl Fn(i64) -> bool) -> Pictures {
    let mut pictures = expected_from(stream, START);
    pictures.retain(|(time, _)| wanted(*time));
    pictures
}

#[test]
fn each_picture_can_be_fetched_alone() {
    for stream in streams().iter().chain(&layered()) {
        let codec = stream.codec;
        for (at, packet) in stream.packets.iter().enumerate() {
            let key = stream.packets[..=at].iter().rposition(|p| p.key).unwrap();
            let time = packet.time;
            let got = fetch(codec, &stream.packets[key..=at], |p| p.time == time);
            let want = expected(stream, |t| t == time);
            check(&got, &want, &format!("{codec:?} packet {at}"));
        }
    }
}

/// Any subset of a stream's pictures, the skipped ones before, between and after.
#[test]
fn a_subset_of_the_pictures_can_be_shown() {
    for stream in streams().iter().chain(&layered()) {
        for (period, phase) in [(2, 0), (2, 1), (3, 1), (5, 4)] {
            let wanted = |time: i64| (time - START) / super::TICKS % period == phase;
            let got = fetch(stream.codec, &stream.packets, |p| wanted(p.time));
            let case = format!("{:?} every {period} from {phase}", stream.codec);
            check(&got, &expected(stream, wanted), &case);
        }
    }
}
