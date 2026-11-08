//! VP9 Profile 0 keyframe headers (specification §6.2 and §7.2).
//!
//! Initial subset: one tile, no segmentation. Parses libvpx keyframes and
//! writes equivalent headers for reconstruction cross-checks before a native
//! coefficient encoder is available. No picture allocation happens here.

use nc_common::BitWriter;
use nc_common::decode::{BitReader, DecodeError, Result};

/// Fields needed to reconstruct a non-segmented Profile 0 keyframe.
// These are independently signalled syntax flags, not mutually exclusive states.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyframeHeader {
    /// Coded width (1..4096 for this single-tile subset).
    pub width: u32,
    /// Coded height (1..65536).
    pub height: u32,
    /// Display dimensions; may differ from the coded dimensions.
    pub render_size: (u32, u32),
    /// Whether this keyframe is displayed.
    pub show_frame: bool,
    /// Error resilient flag; infers no context refresh and parallel decoding.
    pub error_resilient: bool,
    /// Three-bit YUV color space (RGB is outside Profile 0).
    pub color_space: u8,
    /// Full range rather than studio range.
    pub full_range: bool,
    /// Update saved entropy context after decoding.
    pub refresh_context: bool,
    /// Do not adapt probabilities between frames.
    pub parallel_decoding: bool,
    /// Signalled context index (keyframes use the reset context).
    pub context_index: u8,
    /// Six-bit loop filter level.
    pub filter_level: u8,
    /// Three-bit sharpness.
    pub sharpness: u8,
    /// Whether the reference/mode loop filter deltas are enabled.
    pub filter_deltas_enabled: bool,
    /// Four reference and two mode deltas; omitted updates use keyframe defaults.
    pub filter_deltas: [i8; 6],
    /// Eight-bit quantizer index (not libvpx's public 0..63 quality scale).
    pub quantizer: u8,
    /// Y DC, UV DC and UV AC quantizer deltas.
    pub quantizer_deltas: [i8; 3],
}

/// Parsed keyframe partition boundaries; all slices borrow the original packet.
#[derive(Debug)]
pub struct Keyframe<'a> {
    /// Uncompressed header fields.
    pub header: KeyframeHeader,
    /// Boolean-coded transform mode and probability updates.
    pub compressed_header: &'a [u8],
    /// Boolean-coded single tile, still awaiting picture decoding.
    pub tile: &'a [u8],
}

fn signed(bits: &mut BitReader<'_>, width: u32) -> Result<i8> {
    let value = bits.read_bits(width)? as i8;
    Ok(if bits.read_bit()? { -value } else { value })
}

fn loop_filter(bits: &mut BitReader<'_>) -> Result<(u8, u8, bool, [i8; 6])> {
    let filter_level = bits.read_bits(6)? as u8;
    let sharpness = bits.read_bits(3)? as u8;
    let filter_deltas_enabled = bits.read_bit()?;
    let mut filter_deltas = [1, 0, -1, -1, 0, 0];
    if filter_deltas_enabled && bits.read_bit()? {
        for delta in &mut filter_deltas {
            if bits.read_bit()? {
                *delta = signed(bits, 6)?;
            }
        }
    }
    Ok((
        filter_level,
        sharpness,
        filter_deltas_enabled,
        filter_deltas,
    ))
}

/// Parse the initial supported keyframe subset and partition boundaries.
/// # Errors
/// Rejects truncation, invalid markers and unsupported profiles/inter/segmentation/tiles.
pub fn parse_keyframe(packet: &[u8]) -> Result<Keyframe<'_>> {
    let mut bits = BitReader::new(packet);
    if bits.read_bits(2)? != 2 {
        return Err(DecodeError::Malformed("VP9 frame marker"));
    }
    let low = bits.read_bit()?;
    let high = bits.read_bit()?;
    if low || high {
        return Err(DecodeError::Unsupported("VP9 profile other than 0"));
    }
    if bits.read_bit()? {
        return Err(DecodeError::Unsupported("VP9 show-existing frame"));
    }
    if bits.read_bit()? {
        return Err(DecodeError::Unsupported("VP9 inter frame"));
    }
    let show_frame = bits.read_bit()?;
    let error_resilient = bits.read_bit()?;
    if bits.read_bits(24)? != 0x49_83_42 {
        return Err(DecodeError::Malformed("VP9 sync code"));
    }
    let color_space = bits.read_bits(3)? as u8;
    if color_space == 7 {
        return Err(DecodeError::Malformed("VP9 Profile 0 cannot code RGB"));
    }
    let full_range = bits.read_bit()?;
    let width = bits.read_bits(16)? + 1;
    let height = bits.read_bits(16)? + 1;
    if width > 4096 {
        return Err(DecodeError::Unsupported("VP9 multi-tile width"));
    }
    let render_size = if bits.read_bit()? {
        (bits.read_bits(16)? + 1, bits.read_bits(16)? + 1)
    } else {
        (width, height)
    };
    let (refresh_context, parallel_decoding) = if error_resilient {
        (false, true)
    } else {
        (bits.read_bit()?, bits.read_bit()?)
    };
    let context_index = bits.read_bits(2)? as u8;
    let (filter_level, sharpness, filter_deltas_enabled, filter_deltas) = loop_filter(&mut bits)?;
    let quantizer = bits.read_bits(8)? as u8;
    let mut quantizer_deltas = [0; 3];
    for delta in &mut quantizer_deltas {
        if bits.read_bit()? {
            *delta = signed(&mut bits, 4)?;
        }
    }
    if bits.read_bit()? {
        return Err(DecodeError::Unsupported("VP9 segmentation"));
    }
    // For <=64 SB columns the minimum tile-column log2 is zero. A zero
    // terminates the unary increment, when more than one tile is possible.
    if width.div_ceil(64) >= 8 && bits.read_bit()? {
        return Err(DecodeError::Unsupported("VP9 tile columns"));
    }
    if bits.read_bit()? {
        return Err(DecodeError::Unsupported("VP9 tile rows"));
    }
    let compressed_size = bits.read_bits(16)? as usize;
    if compressed_size == 0 {
        return Err(DecodeError::Malformed("VP9 empty compressed header"));
    }
    let start = bits.position().div_ceil(8);
    let end = start + compressed_size;
    let compressed_header = packet.get(start..end).ok_or(DecodeError::Truncated)?;
    let tile = packet
        .get(end..)
        .filter(|s| !s.is_empty())
        .ok_or(DecodeError::Truncated)?;
    Ok(Keyframe {
        header: KeyframeHeader {
            width,
            height,
            render_size,
            show_frame,
            error_resilient,
            color_space,
            full_range,
            refresh_context,
            parallel_decoding,
            context_index,
            filter_level,
            sharpness,
            filter_deltas_enabled,
            filter_deltas,
            quantizer,
            quantizer_deltas,
        },
        compressed_header,
        tile,
    })
}

/// Write the supported uncompressed keyframe header, excluding coded partitions.
/// # Errors
/// Rejects dimensions, field ranges, inconsistent inferred flags and zero/oversized partitions.
pub fn write_keyframe(header: &KeyframeHeader, compressed_size: usize) -> Result<Vec<u8>> {
    let h = header;
    if !(1..=4096).contains(&h.width)
        || !(1..=65536).contains(&h.height)
        || !(1..=65536).contains(&h.render_size.0)
        || !(1..=65536).contains(&h.render_size.1)
        || h.color_space > 6
        || h.context_index > 3
        || h.filter_level > 63
        || h.sharpness > 7
        || !(1..=65535).contains(&compressed_size)
        || h.filter_deltas.iter().any(|d| !(-63..=63).contains(d))
        || h.quantizer_deltas.iter().any(|d| !(-15..=15).contains(d))
        || (h.error_resilient && (h.refresh_context || !h.parallel_decoding))
    {
        return Err(DecodeError::Malformed("VP9 keyframe field out of range"));
    }
    let mut bits = BitWriter::new();
    bits.put_bits(2, 2);
    bits.put_bits(0, 4); // profile 0, no show-existing, keyframe
    bits.put_bit(h.show_frame);
    bits.put_bit(h.error_resilient);
    bits.put_bits(0x49_83_42, 24);
    bits.put_bits(u32::from(h.color_space), 3);
    bits.put_bit(h.full_range);
    bits.put_bits(h.width - 1, 16);
    bits.put_bits(h.height - 1, 16);
    bits.put_bit(h.render_size != (h.width, h.height));
    if h.render_size != (h.width, h.height) {
        bits.put_bits(h.render_size.0 - 1, 16);
        bits.put_bits(h.render_size.1 - 1, 16);
    }
    if !h.error_resilient {
        bits.put_bit(h.refresh_context);
        bits.put_bit(h.parallel_decoding);
    }
    bits.put_bits(u32::from(h.context_index), 2);
    bits.put_bits(u32::from(h.filter_level), 6);
    bits.put_bits(u32::from(h.sharpness), 3);
    bits.put_bit(h.filter_deltas_enabled);
    if h.filter_deltas_enabled {
        bits.put_bit(true); // explicitly install every delta after keyframe reset
        for delta in h.filter_deltas {
            bits.put_bit(true);
            bits.put_bits(u32::from(delta.unsigned_abs()), 6);
            bits.put_bit(delta < 0);
        }
    }
    bits.put_bits(u32::from(h.quantizer), 8);
    for delta in h.quantizer_deltas {
        bits.put_bit(delta != 0);
        if delta != 0 {
            bits.put_bits(u32::from(delta.unsigned_abs()), 4);
            bits.put_bit(delta < 0);
        }
    }
    bits.put_bit(false); // segmentation disabled
    if h.width.div_ceil(64) >= 8 {
        bits.put_bit(false);
    }
    bits.put_bit(false); // one tile row
    bits.put_bits(compressed_size as u32, 16);
    bits.byte_align_zero();
    Ok(bits.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFERENCE: &[u8] = include_bytes!("../tests/data/keyframe-64x48.vp9");

    #[test]
    fn parses_external_reference_and_reemits_semantics() {
        let frame = parse_keyframe(REFERENCE).unwrap();
        assert_eq!((frame.header.width, frame.header.height), (64, 48));
        let mut rewritten = write_keyframe(&frame.header, frame.compressed_header.len()).unwrap();
        rewritten.extend_from_slice(frame.compressed_header);
        rewritten.extend_from_slice(frame.tile);
        let parsed = parse_keyframe(&rewritten).unwrap();
        assert_eq!(parsed.header, frame.header);
        assert_eq!(parsed.compressed_header, frame.compressed_header);
        assert_eq!(parsed.tile, frame.tile);
    }

    #[test]
    fn truncated_header_and_missing_tile_are_rejected() {
        let frame = parse_keyframe(REFERENCE).unwrap();
        let tile_start = REFERENCE.len() - frame.tile.len();
        for length in 0..=tile_start {
            assert!(
                parse_keyframe(&REFERENCE[..length]).is_err(),
                "length {length}"
            );
        }
        let mut header = frame.header;
        header.width = 4097;
        assert!(write_keyframe(&header, frame.compressed_header.len()).is_err());
    }
}
