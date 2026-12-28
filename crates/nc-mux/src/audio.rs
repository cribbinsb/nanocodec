//! What the containers need to know of a sound stream, read from its own
//! header. The packets and the header are copied; nothing is decoded.

use nc_common::decode::BitReader;

use crate::error::{Result, invalid};
use crate::movie::{AudioCodec, AudioTrack};

/// Opus always decodes to this rate (RFC 7845 §4).
pub(crate) const OPUS_SAMPLE_RATE: u32 = 48_000;
/// AAC's sampling frequencies by index (ISO/IEC 14496-3 Table 1.18).
const AAC_SAMPLE_RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];
/// `samplingFrequencyIndex` of a rate written out in 24 bits.
const AAC_EXPLICIT_RATE: usize = 15;
/// `audioObjectType` that continues in six more bits.
const AAC_ESCAPED_TYPE: u32 = 31;
/// Channels of each `channelConfiguration` (Table 1.19); 0: written elsewhere.
const AAC_CHANNELS: [u16; 8] = [0, 1, 2, 3, 4, 5, 6, 8];
/// Bytes of an `OpusHead` before its channel mapping table (RFC 7845 §5.1).
const OPUS_HEAD_BYTES: usize = 19;

/// The facts of a sound stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AudioFormat {
    pub sample_rate: u32,
    pub channels: u16,
    /// Opus samples (at 48 kHz) a decoder throws away at the start.
    pub pre_skip: u16,
}

impl AudioFormat {
    /// Read `track`'s header.
    pub(crate) fn read(track: &AudioTrack) -> Result<Self> {
        match track.codec {
            AudioCodec::Aac => aac(&track.header),
            AudioCodec::Opus => opus(&track.header),
        }
    }
}

/// `AudioSpecificConfig` (ISO/IEC 14496-3 §1.6.2.1): type, rate, channels.
fn aac(header: &[u8]) -> Result<AudioFormat> {
    let mut r = BitReader::new(header);
    if r.read_bits(5)? == AAC_ESCAPED_TYPE {
        r.skip_bits(6)?;
    }
    let sample_rate = match r.read_bits(4)? as usize {
        AAC_EXPLICIT_RATE => r.read_bits(24)?,
        index => *AAC_SAMPLE_RATES
            .get(index)
            .ok_or_else(|| invalid("AAC header with a reserved sampling rate"))?,
    };
    let channels = AAC_CHANNELS
        .get(r.read_bits(4)? as usize)
        .copied()
        .filter(|&channels| channels > 0)
        .ok_or_else(|| invalid("AAC header without a standard channel layout"))?;
    if sample_rate == 0 {
        return Err(invalid("AAC header with a sampling rate of 0"));
    }
    Ok(AudioFormat {
        sample_rate,
        channels,
        pre_skip: 0,
    })
}

/// `OpusHead` (RFC 7845 §5.1).
fn opus(header: &[u8]) -> Result<AudioFormat> {
    let short = || invalid("not an Opus identification header (OpusHead)");
    let head = header.get(..OPUS_HEAD_BYTES).ok_or_else(short)?;
    // The major version is the upper four bits, 0.
    if !head.starts_with(b"OpusHead") || head[8] >> 4 != 0 || head[9] == 0 {
        return Err(short());
    }
    let channels = head[9];
    let family = head[18];
    // Beyond family 0: stream count, coupled count, one byte a channel.
    let mapping = if family == 0 {
        0
    } else {
        2 + usize::from(channels)
    };
    if header.len() != OPUS_HEAD_BYTES + mapping || (family == 0 && channels > 2) {
        return Err(short());
    }
    Ok(AudioFormat {
        sample_rate: OPUS_SAMPLE_RATE,
        channels: u16::from(channels),
        pre_skip: u16::from_le_bytes([head[10], head[11]]),
    })
}

/// The payload of MP4's `dOps` box (Opus in ISO BMFF §4.3.2): the fields of a
/// checked `OpusHead` after its version, big-endian.
pub(crate) fn opus_specific(header: &[u8]) -> Vec<u8> {
    let mut out = vec![0, header[9]];
    out.extend(header[10..12].iter().rev()); // PreSkip
    out.extend(header[12..16].iter().rev()); // InputSampleRate
    out.extend(header[16..18].iter().rev()); // OutputGain
    out.extend_from_slice(&header[18..]); // the channel mapping
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// AAC-LC, 48 kHz, stereo.
    pub(crate) const AAC_HEADER: [u8; 2] = [0x11, 0x90];
    /// Stereo, a pre-skip of 312 samples, 48 kHz input.
    pub(crate) const OPUS_HEADER: [u8; 19] =
        *b"OpusHead\x01\x02\x38\x01\x80\xBB\x00\x00\x00\x00\x00";

    #[test]
    fn headers_give_rate_channels_and_pre_skip() {
        let aac = aac(&AAC_HEADER).unwrap();
        assert_eq!((aac.sample_rate, aac.channels), (48_000, 2));
        let head = opus(&OPUS_HEADER).unwrap();
        assert_eq!((head.sample_rate, head.channels), (48_000, 2));
        assert_eq!(head.pre_skip, 312);
        assert_eq!(
            opus_specific(&OPUS_HEADER),
            [0, 2, 1, 0x38, 0, 0, 0xBB, 0x80, 0, 0, 0]
        );
    }

    #[test]
    fn malformed_headers_are_errors() {
        for header in [
            &[][..],
            &[0x11],
            &[0x17, 0x80, 0, 0],
            &[0x16, 0x90],
            &[0x11, 0x80],
        ] {
            assert!(aac(header).is_err(), "{header:?}");
        }
        for length in 0..OPUS_HEAD_BYTES {
            assert!(opus(&OPUS_HEADER[..length]).is_err());
        }
        // A mapping family that announces a table it lacks.
        let mut mapped = OPUS_HEADER;
        mapped[18] = 1;
        assert!(opus(&mapped).is_err());
    }
}
