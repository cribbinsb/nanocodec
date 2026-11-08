//! Closed-loop keyframe tile-group headers for the basic AV2 sequence subset.
//!
//! Follows AVM v1.0.0 `write_tilegroup_header` / `write_uncompressed_header`
//! and final AV2 frame/tile syntax. This writes only the byte-aligned prefix:
//! a valid entropy-coded tile must follow before the OBU is a picture.
//! AVM reference terms: BSD-3-Clause-Clear and separate AOM patent terms.

use crate::sequence::SequenceHeader;
use nc_common::BitWriter;
use nc_common::decode::{BitReader, DecodeError, Result};

/// `OBU_CLOSED_LOOP_KEY` in final AV2 (different from AV1 frame OBUs).
pub const CLOSED_LOOP_KEY: u8 = 4;

/// Fields that vary in the initial one-tile keyframe header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyframeHeader {
    /// Display/coding order hint; zero in single-picture sequences.
    pub order_hint: u16,
    /// Native eight-bit qindex; zero enables lossless 4x4 transforms.
    pub quantizer: u8,
    /// Signal per-block transform-size selection; false uses largest transforms.
    /// Must be false for lossless frames, where 4x4 is inferred.
    pub transform_select: bool,
}

fn validate(seq: &SequenceHeader, frame: KeyframeHeader) -> Result<()> {
    seq.validate()?;
    if frame.quantizer == 0 && frame.transform_select {
        return Err(DecodeError::Malformed(
            "AV2 lossless transform mode is inferred",
        ));
    }
    // Conservative single-tile limits, valid at every supported level.
    if seq.max_width > 4096 || seq.max_width.div_ceil(64) * seq.max_height.div_ceil(64) > 2304 {
        return Err(DecodeError::Unsupported("AV2 basic frame exceeds one tile"));
    }
    if (seq.single_picture && frame.order_hint != 0)
        || (!seq.single_picture && u32::from(frame.order_hint) >= 1 << seq.order_hint_bits)
    {
        return Err(DecodeError::Malformed(
            "AV2 frame order hint exceeds sequence width",
        ));
    }
    Ok(())
}

/// Write a byte-aligned closed-loop keyframe header for one entropy-coded tile.
///
/// Dimensions are the sequence maximum, all reference slots refresh, CDF updates
/// are disabled, and segmentation, quantizer matrices, delta-Q and filters are off.
/// Lossy frames use the requested transform-size mode and reduced luma set 2.
/// # Errors
/// Rejects invalid sequence parameters, order hints and oversized single tiles.
pub fn write_keyframe(seq: &SequenceHeader, frame: KeyframeHeader) -> Result<Vec<u8>> {
    validate(seq, frame)?;
    let mut bits = BitWriter::new();
    bits.put_bit(true); // first tile group in frame
    bits.put_uvlc(0); // no multi-frame header
    bits.put_uvlc(u32::from(seq.id));
    if seq.single_picture {
        // Single-picture sequences infer SELECT_SCREEN_CONTENT_TOOLS.
        bits.put_bit(false); // allow_screen_content_tools
    } else {
        bits.put_bit(true); // immediate_output_picture
        bits.put_bit(false); // frame_size_override
        bits.put_bits(u32::from(frame.order_hint), u32::from(seq.order_hint_bits));
    }
    bits.put_bit(false); // allow_intrabc, signalled even when screen tools are off
    bits.put_bit(true); // disable_cdf_update
    bits.put_bit(true); // uniform tile spacing
    if seq.max_width > 64 {
        bits.put_bit(false);
    } // log2_tile_cols = 0
    if seq.max_height > 64 {
        bits.put_bit(false);
    } // log2_tile_rows = 0
    bits.put_bits(u32::from(frame.quantizer), 8);
    bits.put_bit(false); // segmentation_enabled
    bits.put_bit(false); // using_qmatrix
    if frame.quantizer != 0 {
        bits.put_bit(false); // delta_q_present
        bits.put_bit(false); // vertical luma deblocking
        bits.put_bit(false); // horizontal luma deblocking; no chroma flags then
        bits.put_bit(frame.transform_select); // lossless infers ONLY_4X4
    }
    bits.put_bits(2, 2); // reduced_tx_set_used: luma DCT/identity set
    bits.byte_align_zero();
    Ok(bits.into_bytes())
}

/// Parse the emitted keyframe prefix and return its byte length.
///
/// The caller must verify the OBU type is [`CLOSED_LOOP_KEY`] and decode the
/// remaining bytes as one tile. This function does not certify tile conformance.
/// # Errors
/// Rejects unsupported tools, truncation, invalid order hints and alignment bits.
pub fn parse_keyframe(seq: &SequenceHeader, payload: &[u8]) -> Result<(KeyframeHeader, usize)> {
    validate(
        seq,
        KeyframeHeader {
            order_hint: 0,
            quantizer: 0,
            transform_select: false,
        },
    )?;
    let mut bits = BitReader::new(payload);
    fixed(&mut bits, 1, 1, "AV2 continuation tile group")?;
    if bits.read_uvlc()? != 0 {
        return Err(DecodeError::Unsupported("AV2 multi-frame header"));
    }
    if bits.read_uvlc()? != u32::from(seq.id) {
        return Err(DecodeError::Malformed("AV2 frame sequence id mismatch"));
    }
    let order_hint = if seq.single_picture {
        fixed(&mut bits, 0, 1, "AV2 screen-content tools")?;
        0
    } else {
        fixed(&mut bits, 1, 1, "AV2 delayed picture output")?;
        fixed(&mut bits, 0, 1, "AV2 frame size override")?;
        bits.read_bits(u32::from(seq.order_hint_bits))? as u16
    };
    fixed(&mut bits, 0, 1, "AV2 intra block copy")?;
    fixed(&mut bits, 1, 1, "AV2 adaptive CDF updates")?;
    fixed(&mut bits, 1, 1, "AV2 non-uniform tile spacing")?;
    if seq.max_width > 64 {
        fixed(&mut bits, 0, 1, "AV2 multiple tile columns")?;
    }
    if seq.max_height > 64 {
        fixed(&mut bits, 0, 1, "AV2 multiple tile rows")?;
    }
    let quantizer = bits.read_bits(8)? as u8;
    fixed(&mut bits, 0, 1, "AV2 frame segmentation")?;
    fixed(&mut bits, 0, 1, "AV2 quantizer matrices")?;
    let transform_select = if quantizer != 0 {
        fixed(&mut bits, 0, 1, "AV2 delta quantizers")?;
        fixed(&mut bits, 0, 1, "AV2 vertical deblocking")?;
        fixed(&mut bits, 0, 1, "AV2 horizontal deblocking")?;
        bits.read_bit()?
    } else {
        false
    };
    fixed(&mut bits, 2, 2, "AV2 alternate reduced transform set")?;
    while !bits.is_byte_aligned() {
        if bits.read_bit()? {
            return Err(DecodeError::Malformed("AV2 tile-group alignment"));
        }
    }
    Ok((
        KeyframeHeader {
            order_hint,
            quantizer,
            transform_select,
        },
        bits.position() / 8,
    ))
}

fn fixed(bits: &mut BitReader<'_>, value: u32, count: u32, name: &'static str) -> Result<()> {
    if bits.read_bits(count)? != value {
        return Err(DecodeError::Unsupported(name));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyframe_prefixes_preserve_tile_boundary() {
        for single_picture in [false, true] {
            for (max_width, max_height) in [(8, 8), (64, 64), (72, 40), (1920, 1080)] {
                let seq = SequenceHeader {
                    id: 3,
                    max_width,
                    max_height,
                    level: 31,
                    single_picture,
                    order_hint_bits: if single_picture { 0 } else { 8 },
                };
                for quantizer in [0, 1, 100, 255] {
                    let frame = KeyframeHeader {
                        order_hint: if single_picture { 0 } else { 254 },
                        quantizer,
                        transform_select: false,
                    };
                    let prefix = write_keyframe(&seq, frame).unwrap();
                    for len in 0..prefix.len() {
                        assert!(parse_keyframe(&seq, &prefix[..len]).is_err());
                    }
                    let mut packet = prefix.clone();
                    packet.extend([0xa5, 0x81, 0x00]);
                    assert_eq!(
                        parse_keyframe(&seq, &packet).unwrap(),
                        (frame, prefix.len())
                    );
                }
            }
        }
    }
}
