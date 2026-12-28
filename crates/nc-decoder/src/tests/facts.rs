//! What configuration records say: our own streams' and those of other
//! encoders (x264, x265 and SVT-AV1 through ffmpeg, plain grey pictures),
//! whose answers are ffprobe's.

use nc_common::colour::{matrix, primaries, transfer};
use nc_common::{ChromaFormat, ChromaSampling, ColourDescription, PixelShape, StreamFacts};
use nc_encoder::Codec;

use super::{HEIGHT, WIDTH, stored, streams};
use crate::stream_facts;

const YUV420: Option<ChromaSampling> = Some(ChromaSampling::Chroma(ChromaFormat::Yuv420));
const YUV422: Option<ChromaSampling> = Some(ChromaSampling::Chroma(ChromaFormat::Yuv422));
const HDR10: ColourDescription = ColourDescription {
    primaries: primaries::BT2020,
    transfer: transfer::PQ,
    matrix: matrix::BT2020,
};

/// The code point that leaves primaries or transfer open.
const UNSPECIFIED: u8 = 2;

/// H.264 High, 176x144, pixels of 12:11, full range, BT.709 matrix.
const AVC_FULL_RANGE: &str = "0142c00affe1001a6742c00ada0b13b026e040402800000300080000030050\
                              78913501000468ce0fc8";
/// H.264 High 4:2:2, 10 bits, 178x146, pixels of 7:5, no colour.
const AVC_HIGH_422: &str = "017a000bffe1001e677a000bb6cb4182bc447ffe000e000a20000003002000000\
                            30141e2855401000468ce0fc8fefafa00";
/// AV1 Main, 10 bits, 176x144, full range BT.2100 PQ.
const AV1_HDR: &str = "81004c000a0e00000003bd7c7805f0a122013080";
/// H.265 Main 10, 176x144, pixels of 16:11, limited range BT.2100 HLG.
const HEVC_HLG: &str = "0102200000009000000000001ef000fcfdfafa00000f03200001001840010c01f\
                        fff02200000030090000003000003001e959409210001002d420101022000000300\
                        90000003000003001ea01620244d965654a4c2f046a122412080000003008000000\
                        3028422000100064401c073c189";
/// The four bytes of [`AV1_HDR`] before its sequence header.
const AV1_FIXED_BYTES: usize = 4;

fn bytes(hex: &str) -> Vec<u8> {
    let digits: Vec<u32> = hex.chars().filter_map(|c| c.to_digit(16)).collect();
    digits
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| (pair[0] * 16 + pair[1]) as u8)
        .collect()
}

#[test]
fn records_of_our_streams_tell_their_pictures() {
    for stream in &streams()[..3] {
        let (record, _) = stored(stream);
        let facts = stream_facts(stream.codec, &record).unwrap();
        let expected = StreamFacts {
            size: Some((WIDTH, HEIGHT)),
            bits: Some(8),
            chroma: YUV420,
            ..StreamFacts::default()
        };
        assert_eq!(facts, expected, "{:?}", stream.codec);
    }
}

#[test]
fn records_of_other_encoders_tell_shape_and_colour() {
    let expected = StreamFacts {
        size: Some((176, 144)),
        pixel_shape: Some(PixelShape {
            width: 12,
            height: 11,
        }),
        full_range: Some(true),
        colour: Some(ColourDescription {
            primaries: UNSPECIFIED,
            transfer: UNSPECIFIED,
            matrix: matrix::BT709,
        }),
        bits: Some(8),
        chroma: YUV420,
    };
    let facts = stream_facts(Codec::H264, &bytes(AVC_FULL_RANGE)).unwrap();
    assert_eq!(facts, expected);

    let expected = StreamFacts {
        size: Some((178, 146)),
        pixel_shape: Some(PixelShape {
            width: 7,
            height: 5,
        }),
        bits: Some(10),
        chroma: YUV422,
        ..StreamFacts::default()
    };
    let facts = stream_facts(Codec::H264, &bytes(AVC_HIGH_422)).unwrap();
    assert_eq!(facts, expected);

    let expected = StreamFacts {
        size: Some((176, 144)),
        pixel_shape: None,
        full_range: Some(true),
        colour: Some(HDR10),
        bits: Some(10),
        chroma: YUV420,
    };
    let facts = stream_facts(Codec::Av1, &bytes(AV1_HDR)).unwrap();
    assert_eq!(facts, expected);

    let expected = StreamFacts {
        pixel_shape: Some(PixelShape {
            width: 16,
            height: 11,
        }),
        full_range: Some(false),
        colour: Some(ColourDescription {
            transfer: transfer::HLG,
            ..HDR10
        }),
        ..expected
    };
    let facts = stream_facts(Codec::Hevc, &bytes(HEVC_HLG)).unwrap();
    assert_eq!(facts, expected);
}

/// The fields of the record itself answer where no parameter set is in it.
#[test]
fn a_record_without_parameter_sets_tells_what_it_can() {
    let expected = StreamFacts {
        bits: Some(10),
        chroma: YUV420,
        ..StreamFacts::default()
    };
    let av1 = &bytes(AV1_HDR)[..AV1_FIXED_BYTES];
    assert_eq!(stream_facts(Codec::Av1, av1).unwrap(), expected);
    // `hvcC`: 4:2:0, 10 bits, four-byte lengths, no array.
    let mut hevc = [0; 23];
    hevc[0] = 1;
    hevc[16..19].copy_from_slice(&[0xfd, 0xfa, 0xfa]);
    hevc[21] = 3;
    assert_eq!(stream_facts(Codec::Hevc, &hevc).unwrap(), expected);
}

#[test]
fn a_vp9_record_is_read_in_every_form() {
    // Profile 1, level 1, 8 bits, 4:4:4, limited range, unspecified colour.
    let record = [1, 10, 0x86, 2, 2, 2, 0, 0];
    let facts = stream_facts(Codec::Vp9, &record).unwrap();
    assert_eq!((facts.bits, facts.full_range), (Some(8), Some(false)));
    let yuv444 = Some(ChromaSampling::Chroma(ChromaFormat::Yuv444));
    assert_eq!(facts.chroma, yuv444);
    let boxed = [&[1, 0, 0, 0][..], &record].concat();
    assert_eq!(stream_facts(Codec::Vp9, &boxed).unwrap(), facts);
    // Matroska: profile, level, bits, subsampling.
    let features = [1, 1, 1, 2, 1, 10, 3, 1, 8, 4, 1, 3];
    let of_features = StreamFacts {
        bits: Some(8),
        chroma: yuv444,
        ..StreamFacts::default()
    };
    assert_eq!(stream_facts(Codec::Vp9, &features).unwrap(), of_features);
    assert_eq!(
        stream_facts(Codec::Vp9, &[]).unwrap(),
        StreamFacts::default()
    );
}

#[test]
fn damaged_records_are_errors_or_unknown() {
    let whole = bytes(AVC_FULL_RANGE);
    for length in 0..whole.len() {
        assert!(stream_facts(Codec::H264, &whole[..length]).is_err());
    }
    for at in 0..whole.len() {
        let mut damaged = whole.clone();
        damaged[at] ^= 0xff;
        let _ = stream_facts(Codec::H264, &damaged);
    }
    assert!(stream_facts(Codec::Av2, &whole).is_err());
}
