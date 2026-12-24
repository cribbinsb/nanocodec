//! Streams with a frame of delay (`structure.delay_frames`) in VP9, coded
//! through the engine: every packet shows one picture, the next in display order,
//! as the encoder reconstructed it: with odd lengths, keys that break a pair,
//! and random modes that take the averaged blocks' syntax. And packets of pictures
//! that later mini-GOPs do not predict from may be lost without harm to those.
#![allow(
    clippy::disallowed_methods,
    reason = "synthetic test inputs and checks: never an encoder decision"
)]
use nc_common::{Picture, PlaneIndex, RawFrame};
use nc_encoder::{
    Codec, EncodedFrame, Encoder, EncoderConfig, FrameRate, FrameType, ParamOverrides, StreamSignal,
};
use nc_vp9::{Decoder, Vp9Backend, shown_packets, split_superframe};

const WIDTH: usize = 200;
const HEIGHT: usize = 136;

/// A texture that pans, with a block moving against it.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let shift = usize::from(plane != PlaneIndex::Y);
        let mut view = picture.plane_mut(plane).view_mut();
        let block_x = (index * 3) % (WIDTH >> shift);
        for y in 0..view.height() {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                let inside = x.wrapping_sub(block_x) < (48 >> shift) && y < (40 >> shift);
                let panned = x + ((index * 2) >> shift);
                *sample = if inside {
                    (180 + (x - block_x + y) % 32) as u8
                } else {
                    (((panned / 5) * 23 + (y / 7) * 31) % 160) as u8
                };
            }
        }
    }
    picture
}

fn picture_bytes(picture: &Picture) -> Vec<u8> {
    let mut out = Vec::new();
    nc_common::yuv::write_frame(&mut out, picture).unwrap();
    out
}

/// `structure.pattern`: pairs, and pairs in two levels.
const PAIRS: f32 = 4.0;
const LAYERED_PAIRS: f32 = 5.0;

struct Coded {
    packets: Vec<Vec<u8>>,
    /// Reconstructions in display order.
    shown: Vec<Vec<u8>>,
}

/// `frames` frames, a key each `intra_period`, with `settings`.
fn code(frames: usize, intra_period: u32, settings: &[(&str, f32)]) -> Coded {
    let mut params = ParamOverrides::default().coding_every_frame();
    params.set("structure.delay_frames", 1.0);
    for &(name, value) in settings {
        params.set(name, value);
    }
    let mut encoder = Encoder::<Vp9Backend>::new_delayed(EncoderConfig {
        codec: Codec::Vp9,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 120,
        intra_period,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    let mut coded = Coded {
        packets: Vec::new(),
        shown: vec![Vec::new(); frames],
    };
    let mut anchor = Vec::new();
    let mut take = |encoder: &Encoder<Vp9Backend>, frame: EncodedFrame| {
        let index = frame.metadata.index as usize;
        coded.shown[index] = picture_bytes(encoder.reconstruction());
        if index.is_multiple_of(intra_period as usize) {
            assert_eq!(frame.metadata.frame_type, FrameType::Key, "frame {index}");
        }
        if index > coded.packets.len() && anchor.is_empty() {
            anchor = frame.data;
        } else {
            let pair = [std::mem::take(&mut anchor), frame.data].concat();
            coded
                .packets
                .extend(shown_packets(&pair).map(<[u8]>::to_vec));
        }
    };
    for index in 0..frames {
        let input = frame(index);
        let ready = encoder
            .encode_delayed(&RawFrame::from_picture(&input), None)
            .unwrap();
        if let Some(ready) = ready {
            take(&encoder, ready);
        }
        while let Some(ready) = encoder.encode_waiting() {
            take(&encoder, ready);
        }
    }
    if let Some(ready) = encoder.finish_delayed() {
        take(&encoder, ready);
    }
    coded
}

/// Each packet shows the next picture.
fn assert_shows(coded: &Coded, case: &str) {
    let mut decoder = Decoder::new();
    assert_eq!(coded.packets.len(), coded.shown.len(), "{case}: packets");
    for (index, (packet, expected)) in coded.packets.iter().zip(&coded.shown).enumerate() {
        let picture = decoder
            .decode(packet)
            .unwrap_or_else(|e| panic!("{case}: packet {index}: {e}"));
        assert!(
            picture_bytes(&picture) == *expected,
            "{case}: packet {index}"
        );
    }
}

#[test]
fn each_packet_shows_the_next_picture() {
    for pattern in [PAIRS, LAYERED_PAIRS] {
        for (frames, intra_period) in [(1, 100), (2, 100), (3, 100), (24, 100), (17, 6), (16, 5)] {
            let coded = code(frames, intra_period, &[("structure.pattern", pattern)]);
            assert_shows(
                &coded,
                &format!("pattern {pattern}, {frames} by {intra_period}"),
            );
            let superframes = coded.packets.iter().filter_map(|p| split_superframe(p));
            assert_eq!(superframes.count() > 0, frames > 2, "pairs are coded");
        }
    }
}

#[test]
fn random_modes_decode() {
    for seed in 1..=8u8 {
        for pattern in [PAIRS, LAYERED_PAIRS] {
            let settings = [
                ("debug.random_decisions", f32::from(seed)),
                ("structure.pattern", pattern),
            ];
            assert_shows(
                &code(13, 100, &settings),
                &format!("seed {seed}, {pattern}"),
            );
        }
    }
}

/// Of each four pictures of layered pairs, the first two are read by no later mini-GOP:
/// with their packets lost, the fourth and all that read it are exact.
#[test]
fn lost_pictures_apart_leave_the_base_intact() {
    let coded = code(25, 100, &[("structure.pattern", LAYERED_PAIRS)]);
    for lost_mini_gop in 0..6 {
        let first = 1 + 4 * lost_mini_gop;
        let mut decoder = Decoder::new();
        for (index, packet) in coded.packets.iter().enumerate() {
            if (first..first + 2).contains(&index) {
                continue;
            }
            let picture = decoder.decode(packet).unwrap();
            // The third is predicted from the lost second.
            if index != first + 2 {
                assert!(
                    picture_bytes(&picture) == coded.shown[index],
                    "without {first}: picture {index}"
                );
            }
        }
    }
}
