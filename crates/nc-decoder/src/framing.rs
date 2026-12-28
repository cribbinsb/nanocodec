//! A packet as its units: whole, or as NAL units: Annex B start codes (raw streams, RTP receivers),
//! or the length prefixes of MP4 and Matroska (ISO/IEC 14496-15 §4.3.2),
//! whose size the configuration record gives.

use nc_common::decode::{DecodeError, Result, annex_b_units};
use nc_encoder::Codec;

/// How the packets of a stream hold their units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Framing {
    /// The packet is one unit: AV1, VP9 and AV2, which frame their own.
    Whole,
    /// NAL units after start codes.
    AnnexB,
    /// Each NAL unit follows its length, big-endian in this many bytes (1 to 4).
    LengthPrefixed(usize),
}

impl Framing {
    /// The framing of `codec`'s packets outside MP4 and Matroska.
    pub(crate) fn of(codec: Codec) -> Self {
        match codec {
            Codec::H264 | Codec::Hevc | Codec::Vvc => Self::AnnexB,
            Codec::Av1 | Codec::Vp9 | Codec::Av2 => Self::Whole,
        }
    }

    /// The units of `packet`, headers included.
    ///
    /// # Errors
    /// A packet that does not follow the framing.
    pub(crate) fn units(self, packet: &[u8]) -> Result<Vec<&[u8]>> {
        match self {
            Self::Whole => Ok(vec![packet]),
            Self::AnnexB => annex_b_units(packet),
            Self::LengthPrefixed(bytes) => length_prefixed_units(packet, bytes),
        }
    }
}

/// Split length-prefixed units; empty ones, which some muxers write, are left
/// out.
fn length_prefixed_units(mut data: &[u8], bytes: usize) -> Result<Vec<&[u8]>> {
    let mut units = Vec::new();
    while !data.is_empty() {
        let unit = take_unit(&mut data, bytes)?;
        if !unit.is_empty() {
            units.push(unit);
        }
    }
    Ok(units)
}

/// The unit at the start of `data`, after its length of `bytes` bytes; `data`
/// moves past it.
///
/// # Errors
/// [`DecodeError::Truncated`] when `data` is shorter.
pub(crate) fn take_unit<'a>(data: &mut &'a [u8], bytes: usize) -> Result<&'a [u8]> {
    let (length, rest) = data.split_at_checked(bytes).ok_or(DecodeError::Truncated)?;
    let length = length
        .iter()
        .fold(0, |length, &byte| (length << 8) | usize::from(byte));
    let (unit, rest) = rest
        .split_at_checked(length)
        .ok_or(DecodeError::Truncated)?;
    *data = rest;
    Ok(unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_length_prefixed_units() {
        let packet = [0, 2, 0x67, 1, 0, 0, 0, 1, 0x65];
        let units = Framing::LengthPrefixed(2).units(&packet).unwrap();
        assert_eq!(units, [&[0x67, 1][..], &[0x65]]);
        for cut in [1, 3, 8] {
            assert_eq!(
                Framing::LengthPrefixed(2).units(&packet[..cut]),
                Err(DecodeError::Truncated)
            );
        }
        // The largest length does not overflow.
        assert!(
            Framing::LengthPrefixed(4)
                .units(&[0xff, 0xff, 0xff, 0xff, 1])
                .is_err()
        );
    }
}
