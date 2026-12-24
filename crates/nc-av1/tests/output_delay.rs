//! Streams with a frame of delay (`structure.delay_frames`) in AV1, coded
//! through the engine: the hidden anchor shares the temporal unit of the
//! picture shown before it, every unit shows one picture (AV1 §7.5), and the
//! decoder shows the encoder's reconstructions in display order: with odd
//! lengths, keys that break a pair, and random modes that take the pair's own
//! syntax (compound across the picture, skip mode, projected vectors).

#![forbid(unsafe_code)]

use nc_av1::{Av1Backend, Decoder, temporal_units};
use nc_common::{Picture, PlaneIndex, RawFrame};
use nc_encoder::{
    Codec, EncodedFrame, Encoder, EncoderConfig, FrameRate, FrameType, ParamOverrides, StreamSignal,
};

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

/// `frames` frames coded in pairs, a key each `intra_period`, with `settings`: the
/// stream and the reconstructions in display order.
fn code(frames: usize, intra_period: u32, settings: &[(&str, f32)]) -> (Vec<u8>, Vec<Vec<u8>>) {
    let mut params = ParamOverrides::default().coding_every_frame();
    params.set("structure.delay_frames", 1.0);
    for &(name, value) in settings {
        params.set(name, value);
    }
    let mut encoder = Encoder::<Av1Backend>::new_delayed(EncoderConfig {
        codec: Codec::Av1,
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
    let mut stream = Vec::new();
    let mut shown = vec![Vec::new(); frames];
    let mut take = |encoder: &Encoder<Av1Backend>, coded: EncodedFrame| {
        stream.extend_from_slice(&coded.data);
        let index = coded.metadata.index as usize;
        shown[index] = picture_bytes(encoder.reconstruction());
        if index.is_multiple_of(intra_period as usize) {
            assert_eq!(coded.metadata.frame_type, FrameType::Key, "frame {index}");
        }
    };
    for index in 0..frames {
        let input = frame(index);
        let coded = encoder
            .encode_delayed(&RawFrame::from_picture(&input), None)
            .unwrap();
        if let Some(coded) = coded {
            take(&encoder, coded);
        }
        while let Some(coded) = encoder.encode_waiting() {
            take(&encoder, coded);
        }
    }
    if let Some(coded) = encoder.finish_delayed() {
        take(&encoder, coded);
    }
    (stream, shown)
}

/// Each unit of `stream` shows the next of `shown`.
fn assert_shows(stream: &[u8], shown: &[Vec<u8>], case: &str) {
    let mut decoder = Decoder::new();
    let units: Vec<&[u8]> = temporal_units(stream).collect();
    assert_eq!(units.len(), shown.len(), "{case}: one unit per picture");
    for (index, (unit, expected)) in units.iter().zip(shown).enumerate() {
        let picture = decoder
            .decode(unit)
            .unwrap_or_else(|e| panic!("{case}: unit {index}: {e}"));
        assert!(picture_bytes(&picture) == *expected, "{case}: unit {index}");
    }
}

#[test]
fn each_unit_shows_the_next_picture() {
    for (frames, intra_period) in [(1, 100), (2, 100), (3, 100), (24, 100), (17, 6), (16, 5)] {
        let (stream, shown) = code(frames, intra_period, &[]);
        assert_shows(&stream, &shown, &format!("{frames} by {intra_period}"));
    }
}

#[test]
fn random_modes_decode_with_and_without_projected_vectors() {
    for seed in 1..=4u8 {
        for temporal_mv in [0.0, 1.0] {
            let (stream, shown) = code(
                13,
                100,
                &[
                    ("debug.random_decisions", f32::from(seed)),
                    ("av1.temporal_mv", temporal_mv),
                ],
            );
            assert_shows(&stream, &shown, &format!("seed {seed}, {temporal_mv}"));
        }
    }
}

#[test]
fn the_projected_vectors_change_the_stream() {
    let (with, _) = code(9, 100, &[("av1.temporal_mv", 1.0)]);
    let (without, _) = code(9, 100, &[("av1.temporal_mv", 0.0)]);
    assert_ne!(with, without);
}
