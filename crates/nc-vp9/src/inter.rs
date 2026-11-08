//! Forward VP9 frames with one LAST reference and reset entropy contexts.
//!
//! Profile 0, error-resilient displayed frames, bilinear interpolation, one
//! tile, mixed 8x8/16x16 coding blocks and TX8 lossy DCT (TX4 for chroma
//! of 8x8 blocks). Lossless uses 8x8 blocks with TX4. Syntax follows libvpx v1.16.0 `vp9_bitstream.c`
//! (BSD-3-Clause; see `THIRD_PARTY.md`). No reference-library runtime dependency.

use nc_common::decode::{BitReader, DecodeError, Result};
use nc_common::{BitWriter, Picture};

use crate::bool_coder::{BoolReader, BoolWriter};
use crate::intra::{EncodedFrame, Syntax, Tile, dimensions};

// Inter mode, intra/inter, single reference, intra mode, partition, and MV
// update flags, in compressed-header order. All probabilities stay at defaults.
const UPDATE_GROUPS: [usize; 6] = [21, 4, 10, 36, 48, 65];

fn compressed_header(qindex: u8, tx8: bool) -> Vec<u8> {
    let mut writer = BoolWriter::new();
    if qindex != 0 {
        writer.write(false, 128);
        writer.write(tx8, 128); // ALLOW_8X8 or legacy ONLY_4X4
    }
    writer.write(false, 128); // no 4x4 coefficient model updates
    if tx8 {
        writer.write(false, 128);
    } // no 8x8 model updates
    for _ in 0..3 {
        writer.write(false, 252);
    }
    for count in UPDATE_GROUPS {
        for _ in 0..count {
            writer.write(false, 252);
        }
    }
    writer.finish()
}

fn check_compressed(data: &[u8], qindex: u8) -> Result<bool> {
    let mut reader = BoolReader::new(data)?;
    let mode = if qindex == 0 {
        0
    } else {
        2 * u8::from(reader.read(128)?) + u8::from(reader.read(128)?)
    };
    if mode > 1 {
        return Err(DecodeError::Unsupported("VP9 inter transform mode"));
    }
    let tx8 = mode == 1;
    if reader.read(128)? {
        return Err(DecodeError::Unsupported("VP9 coefficient updates"));
    }
    if tx8 && reader.read(128)? {
        return Err(DecodeError::Unsupported("VP9 8x8 coefficient updates"));
    }
    for _ in 0..3 + UPDATE_GROUPS.iter().sum::<usize>() {
        if reader.read(252)? {
            return Err(DecodeError::Unsupported("VP9 probability updates"));
        }
    }
    Ok(tx8)
}

fn header(width: usize, qindex: u8, compressed_size: usize) -> Vec<u8> {
    let mut bits = BitWriter::new();
    bits.put_bits(0x87, 8); // marker, Profile 0, inter, show, error resilient
    bits.put_bits(1, 8); // refresh reference slot zero
    for _ in 0..3 {
        bits.put_bits(0, 3); // all logical references map to the previous frame
        bits.put_bit(false); // same sign bias: compound mode is unavailable
    }
    bits.put_bit(true); // inherit dimensions from LAST
    bits.put_bit(false); // render size equals coded size
    bits.put_bit(false); // no high-precision motion vectors
    bits.put_bit(false); // fixed interpolation filter
    bits.put_bits(3, 2); // bilinear
    bits.put_bits(0, 2); // frame context zero
    bits.put_bits(u32::from(qindex / 8), 6); // initial untuned filter strength
    bits.put_bits(0, 3); // sharpness
    bits.put_bit(false); // filter deltas
    bits.put_bits(u32::from(qindex), 8);
    bits.put_bits(0, 3); // quantizer deltas
    bits.put_bit(false); // segmentation
    if width.div_ceil(64) >= 8 {
        bits.put_bit(false);
    }
    bits.put_bit(false); // tile rows
    bits.put_bits(compressed_size as u32, 16);
    bits.byte_align_zero();
    bits.into_bytes()
}

fn expect(bits: &mut BitReader<'_>, count: u32, value: u32) -> Result<()> {
    if bits.read_bits(count)? != value {
        return Err(DecodeError::Unsupported(
            "VP9 inter header outside emitted subset",
        ));
    }
    Ok(())
}

fn parse(packet: &[u8], width: usize) -> Result<(u8, &[u8], &[u8])> {
    let mut bits = BitReader::new(packet);
    expect(&mut bits, 8, 0x87)?;
    expect(&mut bits, 8, 1)?;
    expect(&mut bits, 12, 0)?;
    expect(&mut bits, 1, 1)?;
    expect(&mut bits, 3, 0)?;
    expect(&mut bits, 2, 3)?;
    expect(&mut bits, 2, 0)?;
    let filter_level = bits.read_bits(6)? as u8;
    expect(&mut bits, 4, 0)?;
    let qindex = bits.read_bits(8)? as u8;
    if filter_level != qindex / 8 {
        return Err(DecodeError::Unsupported(
            "VP9 inter filter strength outside emitted subset",
        ));
    }
    expect(&mut bits, 4, 0)?;
    if width.div_ceil(64) >= 8 {
        expect(&mut bits, 1, 0)?;
    }
    expect(&mut bits, 1, 0)?;
    let size = bits.read_bits(16)? as usize;
    let start = bits.position().div_ceil(8);
    let end = start + size;
    if size == 0 || end >= packet.len() {
        return Err(DecodeError::Truncated);
    }
    Ok((qindex, &packet[start..end], &packet[end..]))
}

/// Encode a displayed forward frame against the preceding reconstruction.
/// # Errors
/// Rejects unsupported or mismatched dimensions and allocation failures.
pub fn encode_inter(source: &Picture, reference: &Picture, qindex: u8) -> Result<EncodedFrame> {
    encode_inter_with_params(
        source,
        reference,
        qindex,
        crate::search::SearchParams::default(),
    )
}

pub(crate) fn encode_inter_with_params(
    source: &Picture,
    reference: &Picture,
    qindex: u8,
    params: crate::search::SearchParams,
) -> Result<EncodedFrame> {
    dimensions(source.width(), source.height())?;
    if (source.width(), source.height()) != (reference.width(), reference.height()) {
        return Err(DecodeError::Malformed("VP9 reference dimensions"));
    }
    let compressed = compressed_header(qindex, qindex != 0);
    let mut tile = Tile::new(
        source.width(),
        source.height(),
        Syntax::Write(BoolWriter::new()),
        Some(source),
        qindex,
    )?;
    tile.set_reference(reference);
    tile.set_inter_transform8(qindex != 0);
    tile.set_search_params(params);
    tile.process()?;
    crate::filter::apply_inter_blocks(
        &mut tile.reconstruction,
        qindex / 8,
        &tile.skipped,
        &tile.large_blocks,
    )?;
    let Syntax::Write(writer) = tile.syntax else {
        unreachable!()
    };
    let mut packet = header(source.width(), qindex, compressed.len());
    packet.extend(compressed);
    packet.extend(writer.finish());
    Ok(EncodedFrame {
        packet,
        reconstruction: tile.reconstruction,
    })
}

/// Decode an emitted forward frame using its preceding reconstruction.
/// # Errors
/// Rejects unsupported headers, truncated syntax and allocation failures.
pub fn decode_inter(packet: &[u8], reference: &Picture) -> Result<Picture> {
    dimensions(reference.width(), reference.height())?;
    let (qindex, compressed, data) = parse(packet, reference.width())?;
    let tx8 = check_compressed(compressed, qindex)?;
    let mut tile = Tile::new(
        reference.width(),
        reference.height(),
        Syntax::Read(BoolReader::new(data)?),
        None,
        qindex,
    )?;
    tile.set_reference(reference);
    tile.set_inter_transform8(tx8);
    tile.process()?;
    if tx8 {
        crate::filter::apply_inter_blocks(
            &mut tile.reconstruction,
            qindex / 8,
            &tile.skipped,
            &tile.large_blocks,
        )?;
    } else {
        crate::filter::apply(&mut tile.reconstruction, qindex / 8, 0, &tile.skipped)?;
    }
    Ok(tile.reconstruction)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_legacy_and_eight_by_eight_compressed_headers() {
        for (qindex, tx8) in [(0, false), (100, false), (100, true)] {
            assert_eq!(
                check_compressed(&compressed_header(qindex, tx8), qindex).unwrap(),
                tx8
            );
        }
    }
}
