//! VP9 NEWMV differences and their bit costs (§6.4.19).
//!
//! Default probability tables and syntax are reimplemented from libvpx v1.16.0
//! `vp9_entropymv.c`, `vp9_encodemv.c`, `vp9_decodemv.c`, and `vp9_filter.c`
//! (`WebM` Project, BSD-3-Clause; see `THIRD_PARTY.md`). This initial path uses
//! quarter-sample motion (even eighth-sample components), no probability updates,
//! and no reference scaling. Frame code owns reference-vector prediction.

use nc_common::decode::{DecodeError, Result};

use crate::bool_coder::{BoolReader, BoolWriter};

/// Largest NEWMV difference component the coded classes reach.
pub(crate) const MAX_DIFFERENCE: i32 = 16_382;
const JOINT_PROBS: [u8; 3] = [32, 64, 96];
const CLASS_TREE: [i8; 20] = [
    0, 2, -1, 4, 6, 8, -2, -3, 10, 12, -4, -5, -6, 14, 16, 18, -7, -8, -9, -10,
];
const CLASS_CODES: [(u8, u8); 11] = [
    (0, 1),
    (2, 2),
    (12, 4),
    (13, 4),
    (28, 5),
    (29, 5),
    (30, 5),
    (124, 7),
    (125, 7),
    (126, 7),
    (127, 7),
];
const CLASS_PROBS: [[u8; 10]; 2] = [
    [224, 144, 192, 168, 192, 176, 192, 198, 198, 245],
    [216, 128, 176, 160, 176, 176, 192, 198, 198, 208],
];
const CLASS0_PROBS: [u8; 2] = [216, 208];
const INTEGER_PROBS: [u8; 10] = [136, 140, 148, 160, 176, 192, 224, 234, 234, 240];
const CLASS0_FRACTION_PROBS: [[u8; 3]; 2] = [[128, 128, 64], [96, 112, 64]];
const FRACTION_PROBS: [u8; 3] = [64, 96, 64];

fn write_chain(emit: &mut impl FnMut(bool, u8), value: usize, probs: [u8; 3]) {
    for (index, &probability) in probs.iter().enumerate() {
        emit(value != index, probability);
        if value == index {
            break;
        }
    }
}

fn read_chain(reader: &mut BoolReader<'_>, probs: [u8; 3]) -> Result<usize> {
    for (index, &probability) in probs.iter().enumerate() {
        if !reader.read(probability)? {
            return Ok(index);
        }
    }
    Ok(3)
}

fn write_component(emit: &mut impl FnMut(bool, u8), value: i32, axis: usize) {
    emit(value < 0, 128);
    let z = value.unsigned_abs() - 1;
    let class = if z < 16 { 0 } else { (z >> 3).ilog2() as usize };
    let base = if class == 0 { 0 } else { 8 << class };
    let offset = z - base;
    let (code, length) = CLASS_CODES[class];
    let mut node = 0;
    for shift in (0..length).rev() {
        let bit = (code >> shift) & 1 != 0;
        emit(bit, CLASS_PROBS[axis][node / 2]);
        let next = CLASS_TREE[node + usize::from(bit)];
        if next > 0 {
            node = next as usize;
        }
    }
    let integer = (offset >> 3) as usize;
    if class == 0 {
        emit(integer != 0, CLASS0_PROBS[axis]);
    } else {
        for (bit, &probability) in INTEGER_PROBS[..class].iter().enumerate() {
            emit(integer & (1 << bit) != 0, probability);
        }
    }
    let probs = if class == 0 {
        CLASS0_FRACTION_PROBS[integer]
    } else {
        FRACTION_PROBS
    };
    write_chain(emit, ((offset >> 1) & 3) as usize, probs);
    // With allow_high_precision_mv=0, the low bit of magnitude-1 is inferred 1.
}

fn read_component(reader: &mut BoolReader<'_>, axis: usize) -> Result<i32> {
    let negative = reader.read(128)?;
    let mut node = 0;
    let class = loop {
        let bit = usize::from(reader.read(CLASS_PROBS[axis][node / 2])?);
        let next = CLASS_TREE[node + bit];
        if next <= 0 {
            break (-next) as usize;
        }
        node = next as usize;
    };
    let mut integer = 0;
    if class == 0 {
        integer = usize::from(reader.read(CLASS0_PROBS[axis])?);
    } else {
        for (bit, &probability) in INTEGER_PROBS[..class].iter().enumerate() {
            integer |= usize::from(reader.read(probability)?) << bit;
        }
    }
    let probs = if class == 0 {
        CLASS0_FRACTION_PROBS[integer]
    } else {
        FRACTION_PROBS
    };
    let fraction = read_chain(reader, probs)?;
    let base = if class == 0 { 0 } else { 8 << class };
    let magnitude = (base + (integer << 3) + (fraction << 1) + 2) as i32;
    if magnitude > MAX_DIFFERENCE {
        return Err(DecodeError::Malformed(
            "VP9 motion difference exceeds coded range",
        ));
    }
    Ok(if negative { -magnitude } else { magnitude })
}

/// Encode a NEWMV difference in eighth-luma-sample units with default contexts.
///
/// Components must be even because `allow_high_precision_mv` is false. Both
/// components are validated before anything is written.
/// # Errors
/// Rejects odd components and differences outside the VP9 coded range.
pub(crate) fn encode(writer: &mut BoolWriter, row: i32, col: i32) -> Result<()> {
    if [row, col]
        .iter()
        .any(|v| v & 1 != 0 || !(-MAX_DIFFERENCE..=MAX_DIFFERENCE).contains(v))
    {
        return Err(DecodeError::Unsupported(
            "VP9 motion difference requires bounded quarter-sample units",
        ));
    }
    emit(&mut |bit, prob| writer.write(bit, prob), row, col);
    Ok(())
}

fn emit(emit: &mut impl FnMut(bool, u8), row: i32, col: i32) {
    let joint = usize::from(col != 0) + 2 * usize::from(row != 0);
    write_chain(emit, joint, JOINT_PROBS);
    if row != 0 {
        write_component(emit, row, 0);
    }
    if col != 0 {
        write_component(emit, col, 1);
    }
}

/// Estimated bits of a NEWMV difference (even components, coded range).
pub(crate) fn cost(row: i32, col: i32) -> f32 {
    let mut bits = 0.0;
    emit(
        &mut |bit, prob| bits += crate::tree::bit_cost(bit, prob),
        row,
        col,
    );
    bits
}

/// Decode a NEWMV difference in eighth-luma-sample units with default contexts.
/// # Errors
/// Rejects truncation and out-of-range differences. Discard the reader on error.
pub(crate) fn decode(reader: &mut BoolReader<'_>) -> Result<(i32, i32)> {
    let joint = read_chain(reader, JOINT_PROBS)?;
    let row = if joint & 2 != 0 {
        read_component(reader, 0)?
    } else {
        0
    };
    let col = if joint & 1 != 0 {
        read_component(reader, 1)?
    } else {
        0
    };
    Ok((row, col))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_pinned_libvpx_motion_writer() {
        // Generated with the unmodified v1.16.0 encode_mv_component,
        // vp9_write_token, default_nmv_context and vpx_writer C routines.
        let expected = [
            0x0a, 0x34, 0x28, 0x85, 0xd4, 0xde, 0x6b, 0xfd, 0x64, 0xa0, 0xc8, 0x3c, 0x89, 0x3b,
            0x9f, 0x8b, 0x64, 0xef, 0xfa, 0x27, 0x9e, 0x47, 0xaf, 0xee, 0x7f, 0xfc, 0xef, 0x8c,
            0xf5, 0xbf, 0xff, 0xf4, 0x3f, 0xb8, 0x3f, 0x23, 0xff, 0xe8, 0xff, 0xf1, 0xff, 0xff,
            0xff, 0xd2, 0xff, 0xfd, 0x97, 0xff, 0xff, 0xff, 0xfe, 0x6b, 0xff, 0xff, 0xff, 0xfd,
            0xe4, 0x00,
        ];
        let values = [
            0, 2, -2, 6, -8, 14, 16, 18, -32, 64, 128, 256, 512, 1024, 2048, 4096, 8192, 16382,
        ];
        let mut writer = BoolWriter::new();
        for (index, row) in values.into_iter().enumerate() {
            encode(&mut writer, row, if index % 3 == 0 { 0 } else { -row }).unwrap();
        }
        assert_eq!(writer.finish(), expected);
    }

    #[test]
    fn every_even_component_and_joint_roundtrip() {
        let mut writer = BoolWriter::new();
        for value in (-MAX_DIFFERENCE..=MAX_DIFFERENCE).step_by(2) {
            encode(&mut writer, value, 0).unwrap();
            encode(&mut writer, 0, value).unwrap();
            encode(&mut writer, value, -value).unwrap();
        }
        let packet = writer.finish();
        let mut reader = BoolReader::new(&packet).unwrap();
        for value in (-MAX_DIFFERENCE..=MAX_DIFFERENCE).step_by(2) {
            assert_eq!(decode(&mut reader).unwrap(), (value, 0));
            assert_eq!(decode(&mut reader).unwrap(), (0, value));
            assert_eq!(decode(&mut reader).unwrap(), (value, -value));
        }
    }

    #[test]
    fn invalid_vectors_do_not_write_partial_syntax() {
        let mut writer = BoolWriter::new();
        for value in [1, -1, 16384, -16384, i32::MIN, i32::MAX] {
            assert!(encode(&mut writer, 0, value).is_err());
        }
        assert_eq!(writer.finish(), BoolWriter::new().finish());
    }
}
