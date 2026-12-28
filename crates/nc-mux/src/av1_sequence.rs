//! What `av1C` repeats of an AV1 sequence header (AV1 §5.5): profile, level,
//! tier and the sample format.

use nc_common::decode::{BitReader, Result};

/// `seq_level_idx` values above this one carry a tier bit (§5.5.1).
const LAST_LEVEL_WITHOUT_TIER: u32 = 7;
/// `color_primaries`, `transfer_characteristics` and `matrix_coefficients`
/// of sRGB, which is always 4:4:4 (§5.5.2).
const SRGB: [u32; 3] = [1, 13, 0];

/// Bits of [`SequenceFormat::samples`].
const TIER: u8 = 0x80;
const HIGH_BIT_DEPTH: u8 = 0x40;
const TWELVE_BIT: u8 = 0x20;
const MONOCHROME: u8 = 0x10;
const SUBSAMPLED_X: u8 = 0x08;
const SUBSAMPLED_Y: u8 = 0x04;

/// The fields, as `av1C` packs them (AV1-ISOBMFF §2.3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SequenceFormat {
    pub profile: u8,
    /// Of the first operating point.
    pub level: u8,
    /// Its tier, the bit depth and the chroma format; `chroma_sample_position`
    /// stays 0 (unknown).
    pub samples: u8,
}

impl SequenceFormat {
    /// Read a `sequence_header_obu()` payload.
    pub(crate) fn read(payload: &[u8]) -> Result<Self> {
        let mut r = BitReader::new(payload);
        let profile = r.read_bits(3)? as u8;
        r.skip_bits(1)?; // still_picture
        let reduced = r.read_bit()?;
        let (level, tier) = if reduced {
            (r.read_bits(5)? as u8, false)
        } else {
            operating_points(&mut r)?
        };
        skip_to_colour(&mut r, reduced)?;
        let colour = read_colour(&mut r, profile)?;
        Ok(Self {
            profile,
            level,
            samples: colour | if tier { TIER } else { 0 },
        })
    }
}

/// `color_config()` (§5.5.2) as far as the subsampling.
fn read_colour(r: &mut BitReader<'_>, profile: u8) -> Result<u8> {
    const BOTH: u8 = SUBSAMPLED_X | SUBSAMPLED_Y;
    let mut samples = 0;
    if r.read_bit()? {
        samples |= HIGH_BIT_DEPTH;
        if profile == 2 && r.read_bit()? {
            samples |= TWELVE_BIT;
        }
    }
    let monochrome = profile != 1 && r.read_bit()?;
    let description = if r.read_bit()? {
        [r.read_bits(8)?, r.read_bits(8)?, r.read_bits(8)?]
    } else {
        [2; 3] // unspecified
    };
    if monochrome {
        return Ok(samples | MONOCHROME | BOTH);
    }
    if description == SRGB {
        return Ok(samples);
    }
    r.skip_bits(1)?; // color_range
    samples |= match profile {
        0 => BOTH,
        1 => 0,
        _ if samples & TWELVE_BIT == 0 => SUBSAMPLED_X,
        _ if !r.read_bit()? => 0,
        _ if r.read_bit()? => BOTH,
        _ => SUBSAMPLED_X,
    };
    Ok(samples)
}

/// Timing, decoder model and operating points (§5.5.1): the first point's
/// level and tier.
fn operating_points(r: &mut BitReader<'_>) -> Result<(u8, bool)> {
    // Bits of one operating point's two buffer delays, with a decoder model.
    let mut delay_bits = None;
    if r.read_bit()? {
        // timing_info(): two 32-bit fields, then the picture interval.
        r.skip_bits(64)?;
        if r.read_bit()? {
            r.read_uvlc()?;
        }
        if r.read_bit()? {
            // decoder_model_info()
            delay_bits = Some(2 * (r.read_bits(5)? as usize + 1));
            r.skip_bits(32 + 5 + 5)?;
        }
    }
    let display_delay = r.read_bit()?;
    let points = r.read_bits(5)? + 1;
    let mut first = None;
    for _ in 0..points {
        r.skip_bits(12)?; // operating_point_idc
        let level = r.read_bits(5)?;
        let tier = level > LAST_LEVEL_WITHOUT_TIER && r.read_bit()?;
        first.get_or_insert((level as u8, tier));
        if let Some(bits) = delay_bits
            && r.read_bit()?
        {
            r.skip_bits(bits + 1)?; // and low_delay_mode_flag
        }
        if display_delay && r.read_bit()? {
            r.skip_bits(4)?;
        }
    }
    Ok(first.unwrap_or_default())
}

/// The picture size and coding tools between the operating points and
/// `color_config()` (§5.5.1).
fn skip_to_colour(r: &mut BitReader<'_>, reduced: bool) -> Result<()> {
    let width_bits = r.read_bits(4)? as usize + 1;
    let height_bits = r.read_bits(4)? as usize + 1;
    r.skip_bits(width_bits + height_bits)?;
    if !reduced && r.read_bit()? {
        r.skip_bits(4 + 3)?; // frame id lengths
    }
    r.skip_bits(3)?; // 128x128 superblocks, filter intra, intra edge filter
    if !reduced {
        // inter-intra, masked compound, warped motion, dual filter
        r.skip_bits(4)?;
        let order_hint = r.read_bit()?;
        if order_hint {
            r.skip_bits(2)?; // jnt_comp, ref_frame_mvs
        }
        // Chosen per frame, else one bit says whether.
        let screen_content = r.read_bit()? || r.read_bit()?;
        if screen_content && !r.read_bit()? {
            r.skip_bits(1)?; // seq_force_integer_mv
        }
        if order_hint {
            r.skip_bits(3)?;
        }
    }
    r.skip_bits(3) // superres, CDEF, loop restoration
}
