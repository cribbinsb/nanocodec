//! [`DecodeLimits`] in every codec: pictures beyond a limit are errors, those
//! within it decode as without one, and a refused stream decodes on once the
//! limit allows it.

use super::{HEIGHT, Packet, START, Stream, WIDTH, check, decode, expected_from, streams};
use crate::{DecodeError, DecodeLimits, Decoder};

/// Luma samples of the streams' pictures, whose size every codec codes as it is.
const SAMPLES: u64 = (WIDTH * HEIGHT) as u64;
/// Enough for these small pictures in any codec.
const AMPLE_MEMORY: u64 = 1 << 26;
/// Every reference slot of the codec that has the most.
const MOST_FRAMES: usize = 16;

const PICTURE_SAMPLES: fn(u64) -> DecodeLimits = |most| DecodeLimits {
    picture_samples: Some(most),
    ..DecodeLimits::default()
};
const MEMORY: fn(u64) -> DecodeLimits = |most| DecodeLimits {
    memory: Some(most),
    ..DecodeLimits::default()
};

fn limited(stream: &Stream, limits: DecodeLimits) -> Decoder {
    let mut decoder = Decoder::new(stream.codec).unwrap();
    decoder.set_limits(limits);
    decoder
}

/// The first error `packets` give.
fn first_error(decoder: &mut Decoder, packets: &[Packet]) -> Option<DecodeError> {
    let mut packets = packets.iter();
    packets.find_map(|packet| decoder.push(&packet.data, packet.time).err())
}

/// `stream` is refused under `limits` with an error naming `limit`, and decodes
/// from its start once they are lifted.
fn refused(stream: &Stream, limits: DecodeLimits, limit: &'static str) {
    let codec = stream.codec;
    let mut decoder = limited(stream, limits);
    let error = first_error(&mut decoder, &stream.packets);
    assert_eq!(
        error,
        Some(DecodeError::LimitExceeded(limit)),
        "{codec:?}, {limits:?}"
    );
    // Without a jump the pictures before the refused one would come out too.
    if limit == "kept frames" {
        decoder.reset();
    }
    decoder.set_limits(DecodeLimits::default());
    let got = decode(&mut decoder, &stream.packets);
    let case = format!("{codec:?} once {limit} is not limited");
    check(&got, &expected_from(stream, START), &case);
}

/// `stream` decodes under `limits` as without them.
fn admitted(stream: &Stream, limits: DecodeLimits) {
    let got = decode(&mut limited(stream, limits), &stream.packets);
    let case = format!("{:?}, {limits:?}", stream.codec);
    check(&got, &expected_from(stream, START), &case);
}

#[test]
fn the_picture_size_is_limited() {
    for stream in &streams() {
        admitted(stream, PICTURE_SAMPLES(SAMPLES));
        refused(stream, PICTURE_SAMPLES(SAMPLES - 1), "picture size");
    }
}

#[test]
fn the_kept_frames_are_limited() {
    let kept = |most| DecodeLimits {
        kept_frames: Some(most),
        ..DecodeLimits::default()
    };
    for stream in &streams() {
        admitted(stream, kept(MOST_FRAMES));
        refused(stream, kept(0), "kept frames");
    }
}

#[test]
fn the_memory_is_limited() {
    for stream in &streams() {
        admitted(stream, MEMORY(AMPLE_MEMORY));
        // Less than one picture's samples.
        refused(stream, MEMORY(SAMPLES), "memory");
    }
}

/// Whatever the memory, a stream decodes whole or fails with the limit's error:
/// no allocation on the way panics or is let through as another error.
#[test]
fn any_memory_limit_decodes_or_refuses() {
    for stream in &streams() {
        let mut decoded = false;
        let doubling = std::iter::successors(Some(SAMPLES), |memory| Some(2 * memory));
        for memory in doubling.take_while(|&memory| memory <= AMPLE_MEMORY) {
            let mut decoder = limited(stream, MEMORY(memory));
            match first_error(&mut decoder, &stream.packets) {
                None => decoded = true,
                Some(error) => {
                    assert_eq!(
                        error,
                        DecodeError::LimitExceeded("memory"),
                        "{:?} in {memory} bytes",
                        stream.codec
                    );
                    assert!(!decoded, "{:?}: more memory, less decoded", stream.codec);
                }
            }
        }
        assert!(decoded, "{:?} needs more than expected", stream.codec);
    }
}
