//! Decoder configuration records, as MP4 sample entries (the payload of the
//! `avcC`, `hvcC`, `vvcC`, `av1C` and `vpcC` boxes) and Matroska's
//! `CodecPrivate` hold them: how packets are framed, and the parameter sets.
//! What a record itself says about the pictures ([`StreamFacts`]) counts only
//! where the parameter sets are silent; the rest is skipped.

use nc_common::decode::{DecodeError, Result};
use nc_common::{ChromaFormat, ChromaSampling, ColourDescription, StreamFacts};
use nc_encoder::Codec;

use crate::framing::{Framing, take_unit};

/// What a decoder takes from a configuration record.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Configuration<'a> {
    /// The framing of the stream's packets.
    pub framing: Framing,
    /// The parameter sets, in order: NAL units, or AV1's `configOBUs` as one.
    pub parameters: Vec<&'a [u8]>,
    /// What the record's own fields say about the pictures.
    pub facts: StreamFacts,
}

/// `configurationVersion` of `avcC` and `hvcC`.
const RECORD_VERSION: u8 = 1;
/// The low bits of a byte that hold `lengthSizeMinusOne`.
const LENGTH_SIZE_MASK: u8 = 3;
/// Bytes of the lengths before a record's own NAL units.
const RECORD_LENGTH_BYTES: usize = 2;

/// Read the configuration `record` of `codec`.
///
/// # Errors
/// A record that is truncated or of an unknown version, and AV2, which has no
/// configuration record yet.
pub(crate) fn parse(codec: Codec, record: &[u8]) -> Result<Configuration<'_>> {
    match codec {
        Codec::H264 => avc(record),
        Codec::Hevc => hevc(record),
        Codec::Vvc => vvc(record),
        Codec::Av1 => av1(record),
        // To a decoder the frames say it all.
        Codec::Vp9 => Ok(Configuration {
            framing: Framing::Whole,
            parameters: Vec::new(),
            facts: vp9_facts(record),
        }),
        Codec::Av2 => Err(DecodeError::Unsupported("AV2 configuration record")),
    }
}

/// The first `count` bytes of `data`, which moves past them.
fn take<'a>(data: &mut &'a [u8], count: usize) -> Result<&'a [u8]> {
    let (bytes, rest) = data.split_at_checked(count).ok_or(DecodeError::Truncated)?;
    *data = rest;
    Ok(bytes)
}

/// The next byte of `data`.
fn take_byte(data: &mut &[u8]) -> Result<u8> {
    take(data, 1).map(|byte| byte[0])
}

fn framing(length_size_byte: u8) -> Framing {
    Framing::LengthPrefixed(usize::from(length_size_byte & LENGTH_SIZE_MASK) + 1)
}

/// `AVCDecoderConfigurationRecord` (ISO/IEC 14496-15 §5.3.3.1.2).
fn avc(mut record: &[u8]) -> Result<Configuration<'_>> {
    /// Low bits of the byte that holds `numOfSequenceParameterSets`.
    const SPS_COUNT_MASK: u8 = 31;
    let data = &mut record;
    // The version, then the SPS's profile, compatibility and level.
    if take(data, 4)?[0] != RECORD_VERSION {
        return Err(DecodeError::Unsupported("avcC version"));
    }
    let framing = framing(take_byte(data)?);
    let mut parameters = Vec::new();
    for count_mask in [SPS_COUNT_MASK, u8::MAX] {
        for _ in 0..take_byte(data)? & count_mask {
            parameters.push(take_unit(data, RECORD_LENGTH_BYTES)?);
        }
    }
    // High profiles repeat the chroma format and depths here, and list SPS
    // extensions, which describe auxiliary pictures.
    Ok(Configuration {
        framing,
        parameters,
        facts: StreamFacts::default(),
    })
}

/// `HEVCDecoderConfigurationRecord` (ISO/IEC 14496-15 §8.3.3.1.2).
fn hevc(mut record: &[u8]) -> Result<Configuration<'_>> {
    /// The fields before `lengthSizeMinusOne`'s byte.
    const FIXED_BYTES: usize = 21;
    /// `chromaFormat` and `bitDepthLumaMinus8`, below reserved bits.
    const CHROMA_FORMAT: usize = 16;
    const LUMA_DEPTH: usize = 17;
    let data = &mut record;
    let fixed = take(data, FIXED_BYTES)?;
    if fixed[0] != RECORD_VERSION {
        return Err(DecodeError::Unsupported("hvcC version"));
    }
    let facts = sampling(fixed[CHROMA_FORMAT] & 3, fixed[LUMA_DEPTH] & 7);
    let framing = framing(take_byte(data)?);
    let mut parameters = Vec::new();
    for _ in 0..take_byte(data)? {
        take_byte(data)?; // array_completeness and the units' type
        take_array(data, &mut parameters)?;
    }
    Ok(Configuration {
        framing,
        parameters,
        facts,
    })
}

/// An array of a record: a 16-bit count, then each unit after its length.
fn take_array<'a>(data: &mut &'a [u8], parameters: &mut Vec<&'a [u8]>) -> Result<()> {
    let count = take(data, 2)?;
    for _ in 0..u16::from_be_bytes([count[0], count[1]]) {
        parameters.push(take_unit(data, RECORD_LENGTH_BYTES)?);
    }
    Ok(())
}

/// The facts in a record's `chroma_format_idc` and `bit_depth_minus8`.
fn sampling(chroma_format_idc: u8, depth_minus_8: u8) -> StreamFacts {
    let chroma = match chroma_format_idc {
        0 => ChromaSampling::Monochrome,
        1 => ChromaSampling::Chroma(ChromaFormat::Yuv420),
        2 => ChromaSampling::Chroma(ChromaFormat::Yuv422),
        _ => ChromaSampling::Chroma(ChromaFormat::Yuv444),
    };
    StreamFacts {
        bits: Some(depth_minus_8 + 8),
        chroma: Some(chroma),
        ..StreamFacts::default()
    }
}

/// The facts in the third byte of an `AV1CodecConfigurationRecord`.
fn av1_facts(flags: u8) -> StreamFacts {
    const HIGH_BIT_DEPTH: u8 = 1 << 6;
    const TWELVE_BIT: u8 = 1 << 5;
    const MONOCHROME: u8 = 1 << 4;
    const SUBSAMPLING_X: u8 = 1 << 3;
    const SUBSAMPLING_Y: u8 = 1 << 2;
    let has = |flag| flags & flag != 0;
    let shift = |flag| usize::from(has(flag));
    StreamFacts {
        bits: Some(match (has(HIGH_BIT_DEPTH), has(TWELVE_BIT)) {
            (false, _) => 8,
            (true, false) => 10,
            (true, true) => 12,
        }),
        chroma: if has(MONOCHROME) {
            Some(ChromaSampling::Monochrome)
        } else {
            ChromaFormat::from_subsampling(shift(SUBSAMPLING_X), shift(SUBSAMPLING_Y))
                .map(ChromaSampling::Chroma)
        },
        ..StreamFacts::default()
    }
}

/// What a VP9 record says: `VPCodecConfigurationRecord` (VP-codec-ISOBMFF
/// §2.2), with or without the box's version and flags, or Matroska's list of
/// features (`WebM` "VP9 Codec Feature Metadata"). Nothing where it is neither.
fn vp9_facts(record: &[u8]) -> StreamFacts {
    /// `version` 1 and no flags, before the record in its box.
    const BOX_VERSION: [u8; 4] = [1, 0, 0, 0];
    /// The features' ids; each value is one byte.
    const FEATURE_BITS: u8 = 3;
    const FEATURE_CHROMA: u8 = 4;
    let chroma = |subsampling| match subsampling {
        // 4:2:0 with chroma beside or on the luma samples.
        0 | 1 => Some(ChromaFormat::Yuv420),
        2 => Some(ChromaFormat::Yuv422),
        3 => Some(ChromaFormat::Yuv444),
        // Matroska's alone.
        4 => Some(ChromaFormat::Yuv440),
        _ => None,
    };
    let record = record.strip_prefix(&BOX_VERSION).unwrap_or(record);
    let mut facts = StreamFacts::default();
    // profile, level, depth with subsampling and range, the colour's three
    // code points, and the empty codecInitializationData's length.
    if let [_, _, packed, primaries, transfer, matrix, 0, 0] = *record {
        facts.bits = Some(packed >> 4);
        // 4 to 7 are reserved.
        facts.chroma = Some((packed >> 1) & 7)
            .filter(|&s| s < 4)
            .and_then(chroma)
            .map(ChromaSampling::Chroma);
        facts.full_range = Some(packed & 1 != 0);
        facts.colour = Some(ColourDescription {
            primaries,
            transfer,
            matrix,
        });
    } else {
        for feature in record.as_chunks::<3>().0 {
            match *feature {
                [FEATURE_BITS, 1, bits] => facts.bits = Some(bits),
                [FEATURE_CHROMA, 1, value] => {
                    facts.chroma = chroma(value).map(ChromaSampling::Chroma);
                }
                _ => {}
            }
        }
    }
    facts
}

/// `VvcDecoderConfigurationRecord` (ISO/IEC 14496-15 §11.2.4.2.2), with or
/// without the box's version and flags.
fn vvc(record: &[u8]) -> Result<Configuration<'_>> {
    /// The record's first five bits are ones.
    const RESERVED: u8 = 0xf8;
    /// `ptl_present_flag`, after `LengthSizeMinusOne`.
    const PTL_PRESENT: u8 = 1;
    /// `NAL_unit_type` of an array, and those whose arrays hold one unit and
    /// no count (OPI and DCI).
    const TYPE_MASK: u8 = 31;
    const SINGLE_UNIT_TYPES: [u8; 2] = [12, 13];
    /// The picture size and average frame rate.
    const SIZE_AND_RATE_BYTES: usize = 6;

    let mut record = match record {
        [0, 0, 0, 0, rest @ ..] => rest,
        _ => record,
    };
    let data = &mut record;
    let head = take_byte(data)?;
    if head & RESERVED != RESERVED {
        return Err(DecodeError::Malformed("vvcC reserved bits"));
    }
    let mut facts = StreamFacts::default();
    if head & PTL_PRESENT != 0 {
        // ols_idx (9 bits), num_sublayers (3), constant_frame_rate (2),
        // chroma_format_idc (2), bit_depth_minus8 (3).
        let fields = take(data, 3)?;
        facts = sampling(fields[1] & 3, fields[2] >> 5);
        let sublayers = (fields[1] >> 4) & 7;
        skip_vvc_ptl(data, sublayers)?;
        take(data, SIZE_AND_RATE_BYTES)?;
    }
    let mut parameters = Vec::new();
    for _ in 0..take_byte(data)? {
        let kind = take_byte(data)? & TYPE_MASK;
        if SINGLE_UNIT_TYPES.contains(&kind) {
            parameters.push(take_unit(data, RECORD_LENGTH_BYTES)?);
        } else {
            take_array(data, &mut parameters)?;
        }
    }
    Ok(Configuration {
        framing: framing(head >> 1),
        parameters,
        facts,
    })
}

/// Skip a `VvcPTLRecord(num_sublayers)` (ISO/IEC 14496-15 §11.2.4.2.2).
fn skip_vvc_ptl(data: &mut &[u8], sublayers: u8) -> Result<()> {
    /// `num_bytes_constraint_info`.
    const CONSTRAINT_BYTES_MASK: u8 = 63;
    /// Bytes of a `general_sub_profile_idc`.
    const SUB_PROFILE_BYTES: usize = 4;
    let constraint_bytes = take_byte(data)? & CONSTRAINT_BYTES_MASK;
    take(data, 2)?; // profile and tier, level
    take(data, usize::from(constraint_bytes))?;
    if sublayers > 1 {
        // `ptl_sublayer_level_present_flag[]` from the top bit down, one for
        // each sublayer but the highest, then padding to a byte.
        let present = take_byte(data)? >> (9 - sublayers);
        take(data, present.count_ones() as usize)?;
    }
    let sub_profiles = usize::from(take_byte(data)?);
    take(data, sub_profiles * SUB_PROFILE_BYTES)?;
    Ok(())
}

/// `AV1CodecConfigurationRecord` (AV1-ISOBMFF §2.3.3).
fn av1(record: &[u8]) -> Result<Configuration<'_>> {
    /// `marker` 1 and `version` 1.
    const MARKER_AND_VERSION: u8 = 0x81;
    /// The fields before `configOBUs`.
    const FIXED_BYTES: usize = 4;
    let (fixed, obus) = record
        .split_at_checked(FIXED_BYTES)
        .ok_or(DecodeError::Truncated)?;
    if fixed[0] != MARKER_AND_VERSION {
        return Err(DecodeError::Unsupported("av1C version"));
    }
    Ok(Configuration {
        framing: Framing::Whole,
        parameters: if obus.is_empty() {
            Vec::new()
        } else {
            vec![obus]
        },
        facts: av1_facts(fixed[2]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPS: &[u8] = &[0x67, 1];
    const PPS: &[u8] = &[0x68];

    /// `record` gives the two parameter sets after `prefix`-byte lengths, and
    /// every shorter one is an error, not a panic.
    fn check(codec: Codec, record: &[u8], prefix: usize) {
        let config = parse(codec, record).unwrap();
        assert_eq!(
            (config.framing, &config.parameters[..]),
            (Framing::LengthPrefixed(prefix), &[SPS, PPS][..]),
            "{codec:?}"
        );
        for end in 0..record.len() {
            assert!(parse(codec, &record[..end]).is_err(), "{codec:?} {end}");
        }
    }

    #[test]
    fn reads_the_parameter_sets_of_each_record() {
        let avc = [1, 66, 0, 30, 0xff, 0xe1, 0, 2, 0x67, 1, 1, 0, 1, 0x68];
        check(Codec::H264, &avc, 4);

        let mut hevc = vec![1];
        hevc.extend([0; 20]);
        hevc.extend([0xfd, 2]); // two-byte lengths, two arrays
        hevc.extend([33, 0, 1, 0, 2, 0x67, 1]);
        hevc.extend([34, 0, 1, 0, 1, 0x68]);
        check(Codec::Hevc, &hevc, 2);

        // Two sublayers, the lower one's level present, a sub-profile, and a
        // DCI array, which has no count.
        let mut vvc = vec![0xff, 0, 0x21, 0x1f, 1, 0x02, 0x33, 0x80, 0x80, 0x30, 1];
        vvc.extend([0; 4]);
        vvc.extend([0, 64, 0, 64, 0, 0, 2]);
        vvc.extend([13, 0, 2, 0x67, 1]);
        vvc.extend([16, 0, 1, 0, 1, 0x68]);
        check(Codec::Vvc, &vvc, 4);
        let boxed = [&[0; 4], &vvc[..]].concat();
        assert_eq!(parse(Codec::Vvc, &boxed), parse(Codec::Vvc, &vvc));
    }

    #[test]
    fn refuses_unknown_versions() {
        assert!(parse(Codec::H264, &[2; 32]).is_err());
        assert!(parse(Codec::Hevc, &[2; 32]).is_err());
        assert!(parse(Codec::Av1, &[0x82, 0, 0, 0]).is_err());
        assert!(parse(Codec::Av2, &[]).is_err());
        assert!(parse(Codec::Vp9, &[]).is_ok());
    }
}
