//! The colour a content interpretation OBU signals (AVM v1.0.0
//! `av2_read_content_interpretation_obu`, `av2_read_color_info`): display
//! metadata, which decoding ignores.

use nc_common::colour::{ColourDescription, ColourInfo, matrix, primaries, transfer};
use nc_common::decode::{BitReader, DecodeError, Result};

/// `ci_scan_type_idc`.
const SCAN_TYPE_BITS: u32 = 2;
/// The flags of the chroma position, aspect ratio and timing, which follow the
/// colour, and two reserved bits.
const LATER_PARTS_BITS: u32 = 5;
/// Rice-Golomb parameter of `color_description_idc`.
const IDC_RICE: u32 = 2;
/// Bits of a code point.
const CODE_POINT_BITS: u32 = 8;
/// `color_description_idc` whose code points follow it.
const IDC_EXPLICIT: u32 = 0;
/// The largest unary part this reads: the named descriptions end well below.
const MAX_QUOTIENT: u32 = 31;

/// The colour description a `color_description_idc` above
/// [`IDC_EXPLICIT`] names (AVM `avm_color_description_idc_t`), if known.
fn named(idc: u32) -> Option<ColourDescription> {
    let points = |primaries, transfer, matrix| ColourDescription {
        primaries,
        transfer,
        matrix,
    };
    match idc {
        1 => Some(ColourDescription::BT709),
        2 => Some(points(primaries::BT2020, transfer::PQ, matrix::BT2020)),
        3 => Some(points(primaries::BT2020, transfer::HLG, matrix::BT2020)),
        4 => Some(points(primaries::BT709, transfer::SRGB, matrix::IDENTITY)),
        5 => Some(points(primaries::BT709, transfer::SRGB, matrix::BT601)),
        _ => None,
    }
}

/// The colour of the OBU `payload`; the default when it signals none.
///
/// # Errors
/// Truncated data.
pub(super) fn colour(payload: &[u8]) -> Result<ColourInfo> {
    let mut bits = BitReader::new(payload);
    bits.read_bits(SCAN_TYPE_BITS)?;
    let present = bits.read_bit()?;
    bits.read_bits(LATER_PARTS_BITS)?;
    if !present {
        return Ok(ColourInfo::default());
    }
    let mut quotient = 0;
    while bits.read_bit()? {
        quotient += 1;
        if quotient > MAX_QUOTIENT {
            return Err(DecodeError::Malformed("AV2 colour description"));
        }
    }
    let idc = (quotient << IDC_RICE) + bits.read_bits(IDC_RICE)?;
    let description = if idc == IDC_EXPLICIT {
        let mut point = || bits.read_bits(CODE_POINT_BITS).map(|point| point as u8);
        Some(ColourDescription {
            primaries: point()?,
            transfer: point()?,
            matrix: point()?,
        })
    } else {
        named(idc)
    };
    Ok(ColourInfo {
        description,
        full_range: bits.read_bit()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_encoder::FrameRate;

    /// The encoder's OBU reads back as the colour it was given.
    #[test]
    fn reads_the_encoders_signal() {
        let rate = FrameRate { num: 30, den: 1 };
        for info in [
            ColourInfo::default(),
            ColourInfo {
                description: Some(ColourDescription::BT601_525),
                full_range: true,
            },
        ] {
            let payload = crate::packet::content_interpretation(info, rate, true);
            assert_eq!(colour(&payload).unwrap(), info);
        }
    }
}
