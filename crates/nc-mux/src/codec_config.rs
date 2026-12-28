//! The encoder's units as container samples, and each codec's decoder
//! configuration record, built from the first key frame's headers:
//!
//! - H.264 `AVCDecoderConfigurationRecord` (ISO/IEC 14496-15 §5.3.2.1),
//!   HEVC `HEVCDecoderConfigurationRecord` (§8.3.2.1), VVC
//!   `VvcDecoderConfigurationRecord` (§11.2.4.2): samples are the access
//!   unit's NAL units with 4-byte lengths in place of start codes; the
//!   parameter sets stay in-band too (sample entries `avc3`, `hev1`,
//!   `vvi1`), since every key frame repeats them and a resolution change
//!   brings new ones.
//! - AV1 `AV1CodecConfigurationRecord` (AV1-ISOBMFF §2.3): samples are
//!   temporal units without temporal delimiter OBUs (§2.4; Matroska's AV1
//!   mapping likewise).
//! - VP9 `VPCodecConfigurationRecord` (VP-codec-ISOBMFF §2.2), from the
//!   track's description: VP9 frames carry no parameter sets.
//!
//! The sample format (chroma, bit depth) comes from the parameter sets, so the
//! records are also right for other encoders' streams.

use nc_common::Codec;
use nc_common::decode::{BitReader, annex_b_units, unescape_rbsp};

use crate::av1_sequence::SequenceFormat;
use crate::error::{Result, invalid};
use crate::movie::VideoTrack;

/// Bytes of each NAL unit's length field (`lengthSizeMinusOne` + 1).
const NAL_LENGTH_BYTES: usize = 4;
/// `lengthSizeMinusOne` of every record.
const LENGTH_SIZE_MINUS_ONE: u8 = (NAL_LENGTH_BYTES - 1) as u8;

/// H.264 NAL unit types (Table 7-1).
const H264_SPS: u8 = 7;
const H264_PPS: u8 = 8;
/// HEVC NAL unit types (Table 7-1).
const HEVC_VPS: u8 = 32;
const HEVC_SPS: u8 = 33;
const HEVC_PPS: u8 = 34;
/// VVC NAL unit types (Table 5).
const VVC_SPS: u8 = 15;
const VVC_PPS: u8 = 16;
/// AV1 OBU types (§6.2.2).
const OBU_SEQUENCE_HEADER: u8 = 1;
const OBU_TEMPORAL_DELIMITER: u8 = 2;
/// `av1C`'s marker bit and version 1.
const AV1_RECORD_VERSION: u8 = 0x81;

/// The most SPSs `avcC` counts (`numOfSequenceParameterSets`, 5 bits).
const MAX_H264_SPS: u8 = 31;
/// H.264 profiles whose SPS gives the sample format (§7.3.2.1.1).
const H264_FORMAT_PROFILES: [u8; 13] =
    [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];
/// `chroma_format_idc` of 4:2:0 and 4:4:4.
const CHROMA_420: u32 = 1;
const CHROMA_444: u32 = 3;
/// The most bits past 8 a sample has in H.264, HEVC and VVC.
const MAX_BIT_DEPTH_MINUS8: u32 = 8;
/// `frame_marker` of a VP9 frame (VP9 §6.2).
const VP9_FRAME_MARKER: u32 = 2;

/// The decoder configuration record of the stream described by `track`, read
/// from its key packet `key` (as the encoder gives it).
///
/// It is the payload of MP4's `avcC`, `hvcC` or `av1C` box, of `vvcC` or
/// `vpcC` after that box's version and flags, and Matroska's `CodecPrivate`
/// (which VP9 does without).
///
/// # Errors
///
/// A packet that is malformed or lacks the parameter sets, and AV2, which has
/// no record.
pub fn configuration_record(track: &VideoTrack, key: &[u8]) -> Result<Vec<u8>> {
    match track.codec {
        Codec::H264 => avc_record(key),
        Codec::Hevc => hevc_record(key),
        Codec::Vvc => vvc_record(key, track),
        Codec::Av1 => av1_record(key),
        Codec::Vp9 => vp9_record(key, track),
        Codec::Av2 => Err(invalid("AV2 has no container mapping")),
    }
}

/// The caller's `record` of `codec` as the writers keep it: without the version
/// and flags that begin the boxes `vvcC` and `vpcC`.
///
/// # Errors
///
/// Bytes that do not begin as a record of `codec`.
pub(crate) fn given_record(codec: Codec, record: &[u8]) -> Result<Vec<u8>> {
    /// The first bytes with fixed values: `configurationVersion` (`avcC`,
    /// `hvcC`), five reserved ones (`vvcC`), `marker` and `version` (`av1C`).
    const VERSION: u8 = 1;
    const VVC_RESERVED: u8 = 0xF8;
    const AV1_MARKER_AND_VERSION: u8 = 0x81;
    /// Bytes of a `vpcC` without `codecInitializationData`.
    const VP9_BYTES: usize = 8;
    let record = match (codec, record) {
        (Codec::Vvc, [0, 0, 0, 0, rest @ ..]) | (Codec::Vp9, [1, 0, 0, 0, rest @ ..]) => rest,
        _ => record,
    };
    let begins = record.first().is_some_and(|&first| match codec {
        Codec::H264 | Codec::Hevc => first == VERSION,
        Codec::Vvc => first & VVC_RESERVED == VVC_RESERVED,
        Codec::Av1 => first == AV1_MARKER_AND_VERSION,
        Codec::Vp9 => record.len() == VP9_BYTES,
        Codec::Av2 => false,
    });
    if !begins {
        return Err(invalid("not a configuration record of the codec"));
    }
    Ok(record.to_vec())
}

/// `packet` (as the encoder gives it) in the form MP4 and Matroska store:
/// H.264, HEVC and VVC NAL units with 4-byte lengths in place of start codes,
/// AV1 without temporal delimiters, VP9 as it is.
///
/// # Errors
///
/// A malformed packet, and AV2, which has no container form.
pub fn container_packet(codec: Codec, packet: &[u8]) -> Result<Vec<u8>> {
    match codec {
        Codec::H264 | Codec::Hevc | Codec::Vvc => {
            let mut sample = Vec::with_capacity(packet.len());
            for nal in nal_units(packet)? {
                let length = u32::try_from(nal.len()).map_err(|_| invalid("NAL unit too long"))?;
                sample.extend_from_slice(&length.to_be_bytes());
                sample.extend_from_slice(nal);
            }
            Ok(sample)
        }
        Codec::Av1 => {
            let mut sample = Vec::with_capacity(packet.len());
            for obu in obus(packet)? {
                if obu.kind != OBU_TEMPORAL_DELIMITER {
                    sample.extend_from_slice(obu.bytes);
                }
            }
            Ok(sample)
        }
        Codec::Vp9 => Ok(packet.to_vec()),
        Codec::Av2 => Err(invalid("AV2 has no container mapping")),
    }
}

/// The NAL units of an Annex-B access unit (headers included).
fn nal_units(unit: &[u8]) -> Result<Vec<&[u8]>> {
    Ok(annex_b_units(unit)?)
}

/// The NAL units of `unit` whose type `kind_of` reads as `kind`.
fn units_of<'a>(units: &[&'a [u8]], kind_of: fn(&[u8]) -> u8, kind: u8) -> Vec<&'a [u8]> {
    units
        .iter()
        .copied()
        .filter(|nal| kind_of(nal) == kind)
        .collect()
}

fn h264_kind(nal: &[u8]) -> u8 {
    nal[0] & 0x1F
}

fn hevc_kind(nal: &[u8]) -> u8 {
    (nal[0] >> 1) & 0x3F
}

fn vvc_kind(nal: &[u8]) -> u8 {
    nal.get(1).map_or(0, |b| b >> 3)
}

/// One `[length][NAL unit]` entry of a record's array.
fn put_nal(out: &mut Vec<u8>, nal: &[u8]) -> Result<()> {
    let length = u16::try_from(nal.len()).map_err(|_| invalid("parameter set too long"))?;
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(nal);
    Ok(())
}

/// How many NAL units an array of a record has.
fn put_count(out: &mut Vec<u8>, count: usize) -> Result<()> {
    let count = u16::try_from(count).map_err(|_| invalid("too many parameter sets"))?;
    out.extend_from_slice(&count.to_be_bytes());
    Ok(())
}

/// The first unit of `kind`, or an error naming `what`.
fn first<'a>(units: &[&'a [u8]], what: &str) -> Result<&'a [u8]> {
    units
        .first()
        .copied()
        .ok_or_else(|| invalid(format!("first key frame without {what}")))
}

/// The first SPS after its two-byte NAL unit header (HEVC §7.3.1.2,
/// VVC §7.3.1.2).
fn sps_payload<'a>(sps: &[&'a [u8]]) -> Result<&'a [u8]> {
    first(sps, "an SPS")?
        .get(2..)
        .ok_or_else(|| invalid("short SPS"))
}

/// How samples are stored: `chroma_format_idc` and bits past 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SampleFormat {
    chroma: u8,
    luma_minus8: u8,
    chroma_minus8: u8,
}

impl SampleFormat {
    /// The two bit depths that follow `chroma` in an SPS.
    fn read_depths(chroma: u32, r: &mut BitReader<'_>) -> Result<Self> {
        let what = "bit depth out of range";
        Ok(Self {
            chroma: chroma as u8,
            luma_minus8: r.read_ue_max(MAX_BIT_DEPTH_MINUS8, what)? as u8,
            chroma_minus8: r.read_ue_max(MAX_BIT_DEPTH_MINUS8, what)? as u8,
        })
    }
}

/// `chroma_format_idc` and the flag that follows 4:4:4 (H.264 §7.3.2.1.1,
/// HEVC §7.3.2.2.1).
fn read_chroma_format(r: &mut BitReader<'_>) -> Result<u32> {
    let chroma = r.read_ue_max(CHROMA_444, "chroma format out of range")?;
    if chroma == CHROMA_444 {
        r.skip_bits(1)?; // separate_colour_plane_flag
    }
    Ok(chroma)
}

/// The sample format of an H.264 SPS `rbsp` of `profile`; 4:2:0 in 8 bits
/// where the profile leaves it out.
fn avc_format(profile: u8, rbsp: &[u8]) -> Result<SampleFormat> {
    if !H264_FORMAT_PROFILES.contains(&profile) {
        return Ok(SampleFormat {
            chroma: CHROMA_420 as u8,
            luma_minus8: 0,
            chroma_minus8: 0,
        });
    }
    let mut r = BitReader::new(rbsp);
    r.skip_bits(24)?; // profile, constraints, level
    r.read_ue()?; // seq_parameter_set_id
    let chroma = read_chroma_format(&mut r)?;
    SampleFormat::read_depths(chroma, &mut r)
}

/// `AVCDecoderConfigurationRecord` (14496-15 §5.3.2.1.2), High profile
/// fields included.
fn avc_record(unit: &[u8]) -> Result<Vec<u8>> {
    let units = nal_units(unit)?;
    let sps = units_of(&units, h264_kind, H264_SPS);
    let pps = units_of(&units, h264_kind, H264_PPS);
    let first_sps = first(&sps, "an SPS")?;
    let rbsp = unescape_rbsp(&first_sps[1..])?;
    let [profile, compatibility, level, ..] = rbsp[..] else {
        return Err(invalid("short SPS"));
    };
    let mut out = vec![
        1,
        profile,
        compatibility,
        level,
        0xFC | LENGTH_SIZE_MINUS_ONE,
    ];
    let sps_count = u8::try_from(sps.len()).ok().filter(|&n| n <= MAX_H264_SPS);
    out.push(0xE0 | sps_count.ok_or_else(|| invalid("too many SPS"))?);
    for nal in &sps {
        put_nal(&mut out, nal)?;
    }
    out.push(u8::try_from(pps.len()).map_err(|_| invalid("too many PPS"))?);
    for nal in &pps {
        put_nal(&mut out, nal)?;
    }
    // High profile: the sample format, no SPS extensions.
    let format = avc_format(profile, &rbsp)?;
    out.extend_from_slice(&[
        0xFC | format.chroma,
        0xF8 | format.luma_minus8,
        0xF8 | format.chroma_minus8,
        0,
    ]);
    Ok(out)
}

/// Bytes of HEVC's `general_profile_tier_level` fields, after the SPS's
/// first byte (`sps_video_parameter_set_id`, `sps_max_sub_layers_minus1`,
/// `sps_temporal_id_nesting_flag`): profile space, tier and idc (1),
/// compatibility flags (4), constraint flags (6), level (1).
const HEVC_GENERAL_PTL_BYTES: usize = 12;

/// The sample format of an HEVC SPS (§7.3.2.2.1), `rbsp` from its first byte.
fn hevc_format(rbsp: &[u8], sub_layers: u8) -> Result<SampleFormat> {
    let mut r = BitReader::new(rbsp);
    r.skip_bits(8 * (1 + HEVC_GENERAL_PTL_BYTES))?;
    // The sub-layers' own profiles and levels (§7.3.3).
    if sub_layers > 1 {
        let mut skip = 0;
        for _ in 1..sub_layers {
            skip += if r.read_bit()? { 88 } else { 0 };
            skip += if r.read_bit()? { 8 } else { 0 };
        }
        r.skip_bits(2 * usize::from(9_u8.saturating_sub(sub_layers)))?;
        r.skip_bits(skip)?;
    }
    r.read_ue()?; // sps_seq_parameter_set_id
    let chroma = read_chroma_format(&mut r)?;
    skip_size_and_window(&mut r)?;
    SampleFormat::read_depths(chroma, &mut r)
}

/// The picture size and conformance window of an HEVC or VVC SPS.
fn skip_size_and_window(r: &mut BitReader<'_>) -> Result<()> {
    r.read_ue()?;
    r.read_ue()?;
    if r.read_bit()? {
        for _ in 0..4 {
            r.read_ue()?;
        }
    }
    Ok(())
}

/// `HEVCDecoderConfigurationRecord` (14496-15 §8.3.2.1.2) with the VPS,
/// SPS and PPS arrays.
fn hevc_record(unit: &[u8]) -> Result<Vec<u8>> {
    let units = nal_units(unit)?;
    let vps = units_of(&units, hevc_kind, HEVC_VPS);
    let sps = units_of(&units, hevc_kind, HEVC_SPS);
    let pps = units_of(&units, hevc_kind, HEVC_PPS);
    let rbsp = unescape_rbsp(sps_payload(&sps)?)?;
    let ptl = rbsp
        .get(1..=HEVC_GENERAL_PTL_BYTES)
        .ok_or_else(|| invalid("short SPS"))?;
    let sub_layers = ((rbsp[0] >> 1) & 0x7) + 1;
    let nested = rbsp[0] & 1;
    let format = hevc_format(&rbsp, sub_layers)?;
    let mut out = vec![1];
    out.extend_from_slice(ptl);
    out.extend_from_slice(&[
        0xF0,
        0x00, // min_spatial_segmentation_idc 0
        0xFC, // parallelismType 0
        0xFC | format.chroma,
        0xF8 | format.luma_minus8,
        0xF8 | format.chroma_minus8,
        0,
        0, // avgFrameRate unspecified
        (sub_layers << 3) | (nested << 2) | LENGTH_SIZE_MINUS_ONE,
        3, // numOfArrays
    ]);
    for (kind, nals) in [(HEVC_VPS, vps), (HEVC_SPS, sps), (HEVC_PPS, pps)] {
        // array_completeness 0: `hev1`, more may come in-band.
        out.push(kind);
        put_count(&mut out, nals.len())?;
        for nal in &nals {
            put_nal(&mut out, nal)?;
        }
    }
    Ok(out)
}

/// `VvcDecoderConfigurationRecord` (14496-15 §11.2.4.2.2) with its
/// `VvcPTLRecord`, read from an SPS with profile, tier and level but no
/// general constraint info, sub-layer levels, sub-profiles or subpictures (as
/// `nc_vvc` writes them); others are refused.
fn vvc_record(unit: &[u8], track: &VideoTrack) -> Result<Vec<u8>> {
    let units = nal_units(unit)?;
    let sps = units_of(&units, vvc_kind, VVC_SPS);
    let pps = units_of(&units, vvc_kind, VVC_PPS);
    let rbsp = unescape_rbsp(sps_payload(&sps)?)?;
    let mut r = BitReader::new(&rbsp);
    r.skip_bits(8)?; // SPS and VPS ids
    let max_sub_layers_minus1 = r.read_bits(3)?;
    let chroma_format = r.read_bits(2)?;
    r.skip_bits(2)?; // CTU size
    if !r.read_bit()? {
        return Err(invalid("VVC SPS without profile, tier and level"));
    }
    let profile_tier = r.read_bits(8)?;
    let level = r.read_bits(8)?;
    let frame_only = r.read_bit()?;
    let multilayer = r.read_bit()?;
    if r.read_bit()? {
        return Err(invalid("VVC general constraint info not supported"));
    }
    let num_sublayers = max_sub_layers_minus1 + 1;
    let depth = vvc_bit_depth_minus8(&mut r, max_sub_layers_minus1)?;
    let mut out = vec![0xFF]; // reserved, lengthSizeMinusOne 3, ptl_present_flag
    // ols_idx 0, num_sublayers, constant_frame_rate 0, chroma_format_idc.
    let packed = (num_sublayers << 4) | chroma_format;
    out.extend_from_slice(&(packed as u16).to_be_bytes());
    out.push((depth << 5) | 0x1F); // bit_depth_minus8, reserved
    // VvcPTLRecord: one byte of general constraint info (the absent flag).
    out.push(1); // reserved 0, num_bytes_constraint_info 1
    out.push(profile_tier as u8);
    out.push(level as u8);
    out.push((u8::from(frame_only) << 7) | (u8::from(multilayer) << 6)); // gci_present_flag 0
    if num_sublayers > 1 {
        out.push(0); // no sublayer levels, reserved bits
    }
    out.push(0); // ptl_num_sub_profiles
    let dims = |v: u32| u16::try_from(v).unwrap_or(u16::MAX).to_be_bytes();
    out.extend_from_slice(&dims(track.width));
    out.extend_from_slice(&dims(track.height));
    out.extend_from_slice(&[0, 0]); // avg_frame_rate unspecified
    out.push(2); // num_of_arrays
    for (kind, nals) in [(VVC_SPS, sps), (VVC_PPS, pps)] {
        out.push(kind); // array_completeness 0: `vvi1`
        put_count(&mut out, nals.len())?;
        for nal in &nals {
            put_nal(&mut out, nal)?;
        }
    }
    Ok(out)
}

/// `sps_bitdepth_minus8` (VVC §7.3.2.4), with `r` after `gci_present_flag`.
fn vvc_bit_depth_minus8(r: &mut BitReader<'_>, max_sub_layers_minus1: u32) -> Result<u8> {
    r.align_zero()?;
    for _ in 0..max_sub_layers_minus1 {
        if r.read_bit()? {
            return Err(invalid("VVC sub-layer levels not supported"));
        }
    }
    r.align_zero()?;
    if r.read_bits(8)? != 0 {
        return Err(invalid("VVC sub-profiles not supported"));
    }
    r.skip_bits(1)?; // sps_gdr_enabled_flag
    if r.read_bit()? {
        r.skip_bits(1)?; // sps_res_change_in_clvs_allowed_flag
    }
    skip_size_and_window(r)?;
    if r.read_bit()? {
        return Err(invalid("VVC subpictures not supported"));
    }
    // The record has three bits for it.
    Ok(r.read_ue_max(7, "bit depth out of range")? as u8)
}

/// One OBU of a temporal unit.
struct Obu<'a> {
    kind: u8,
    /// The whole OBU, header included.
    bytes: &'a [u8],
    /// Its payload.
    payload: &'a [u8],
}

/// The OBUs of `unit` (each with `obu_has_size_field`, as ours are).
fn obus(unit: &[u8]) -> Result<Vec<Obu<'_>>> {
    let mut obus = Vec::new();
    let mut at = 0;
    while at < unit.len() {
        let header = unit[at];
        let kind = (header >> 3) & 0xF;
        let extension = header & 0x4 != 0;
        if header & 0x2 == 0 {
            return Err(invalid("AV1 OBU without a size field"));
        }
        let header_end = at + 1 + usize::from(extension);
        let mut r = BitReader::new(
            unit.get(header_end..)
                .ok_or_else(|| invalid("AV1 OBU header past the end"))?,
        );
        let size = r.read_leb128()?;
        let size_bytes = (unit.len() - header_end) - r.remaining_bits() / 8;
        let start = header_end + size_bytes;
        let end = usize::try_from(size)
            .ok()
            .and_then(|s| start.checked_add(s))
            .filter(|&end| end <= unit.len())
            .ok_or_else(|| invalid("AV1 OBU past the unit"))?;
        obus.push(Obu {
            kind,
            bytes: &unit[at..end],
            payload: &unit[start..end],
        });
        at = end;
    }
    Ok(obus)
}

/// `AV1CodecConfigurationRecord` (AV1-ISOBMFF §2.3.3): profile, the first
/// operating point's level and tier, the sample format, and the sequence
/// header OBU as `configOBUs`.
fn av1_record(unit: &[u8]) -> Result<Vec<u8>> {
    let obus = obus(unit)?;
    let header = obus
        .iter()
        .find(|o| o.kind == OBU_SEQUENCE_HEADER)
        .ok_or_else(|| invalid("first key frame without a sequence header"))?;
    let format = SequenceFormat::read(header.payload)?;
    let profile_level = (format.profile << 5) | format.level;
    let mut out = vec![AV1_RECORD_VERSION, profile_level, format.samples, 0];
    out.extend_from_slice(header.bytes);
    Ok(out)
}

/// VP9 levels (VP9 profile and level definitions): (level, `MaxLumaSampleRate`,
/// `MaxLumaPictureSize`).
const VP9_LEVELS: [(u8, u64, u64); 14] = [
    (10, 829_440, 36_864),
    (11, 2_764_800, 73_728),
    (20, 4_608_000, 122_880),
    (21, 9_216_000, 245_760),
    (30, 20_736_000, 552_960),
    (31, 36_864_000, 983_040),
    (40, 83_558_400, 2_228_224),
    (41, 160_432_128, 2_228_224),
    (50, 311_951_360, 8_912_896),
    (51, 588_251_136, 8_912_896),
    (52, 1_176_502_272, 8_912_896),
    (60, 1_176_502_272, 35_651_584),
    (61, 2_353_004_544, 35_651_584),
    (62, 4_706_009_088, 35_651_584),
];

/// `VPCodecConfigurationRecord` (VP-codec-ISOBMFF §2.2), the payload of the
/// version-1 `vpcC` box: profile 0, the level of the size and rate, 8-bit
/// 4:2:0 (colocated with luma: `chromaSubsampling` 1), the colour the
/// stream signals (VP9 itself says BT.601 unless told otherwise).
fn vp9_record(unit: &[u8], track: &VideoTrack) -> Result<Vec<u8>> {
    let mut r = BitReader::new(unit);
    if r.read_bits(2)? != VP9_FRAME_MARKER {
        return Err(invalid("not a VP9 frame"));
    }
    if r.read_bits(2)? != 0 {
        return Err(invalid("VP9 profiles past 0 not supported"));
    }
    let picture = u64::from(track.width) * u64::from(track.height);
    let rate = (picture * u64::from(track.frame_rate.num))
        .div_ceil(u64::from(track.frame_rate.den.max(1)));
    let level = VP9_LEVELS
        .iter()
        .find(|&&(_, max_rate, max_size)| rate <= max_rate && picture <= max_size)
        .map_or(62, |&(level, ..)| level);
    // Unspecified primaries and transfer; BT.601 matrix (VP9 CS_BT_601).
    let (primaries, transfer, matrix) = track
        .colour
        .description
        .map_or((2, 2, 6), |d| (d.primaries, d.transfer, d.matrix));
    let bit_depth_subsampling_range = (8 << 4) | (1 << 1) | u8::from(track.colour.full_range);
    Ok(vec![
        0, // profile
        level,
        bit_depth_subsampling_range,
        primaries,
        transfer,
        matrix,
        0,
        0, // codecInitializationDataSize
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annex_b_units_become_length_prefixed() {
        let unit = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x65, 9];
        assert_eq!(
            container_packet(Codec::H264, &unit).unwrap(),
            [0, 0, 0, 3, 0x67, 1, 2, 0, 0, 0, 2, 0x65, 9]
        );
    }

    #[test]
    fn av1_samples_drop_temporal_delimiters() {
        // Temporal delimiter (size 0), then a padding OBU of two bytes.
        let unit = [0x12, 0, 0x7A, 2, 0xAA, 0xBB];
        assert_eq!(
            container_packet(Codec::Av1, &unit).unwrap(),
            [0x7A, 2, 0xAA, 0xBB]
        );
    }

    #[test]
    fn avc_record_lists_the_parameter_sets() {
        // High profile, 4:2:0 (`ue` 0, 1, 0, 0).
        let unit = [
            0, 0, 0, 1, 0x67, 100, 0, 13, 0xAC, 0, 0, 0, 1, 0x68, 0xEE, 0, 0, 0, 1, 0x65, 1,
        ];
        let record = avc_record(&unit).unwrap();
        assert_eq!(record[..6], [1, 100, 0, 13, 0xFF, 0xE1]);
        assert_eq!(record[6..8], [0, 5]);
        assert_eq!(record[13..17], [1, 0, 2, 0x68]);
        assert_eq!(record[18..], [0xFD, 0xF8, 0xF8, 0]);
    }

    #[test]
    fn truncated_headers_are_errors_not_panics() {
        // An HEVC SPS NAL unit of one byte: shorter than its own header.
        assert!(hevc_record(&[0, 0, 0, 1, 0x42]).is_err());
        // An AV1 OBU header that announces an extension byte it lacks.
        assert!(obus(&[0x16]).is_err());
    }
}
