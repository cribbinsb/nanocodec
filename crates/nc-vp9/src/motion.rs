//! VP9 NEWMV differences and scalar bilinear motion compensation (§6.4/§8.5).
//!
//! Default probability tables and syntax are reimplemented from libvpx v1.16.0
//! `vp9_entropymv.c`, `vp9_encodemv.c`, `vp9_decodemv.c`, and `vp9_filter.c`
//! (`WebM` Project, BSD-3-Clause; see `THIRD_PARTY.md`). This initial path uses
//! quarter-sample motion (even eighth-sample components), no probability updates,
//! and no reference scaling. Frame code owns reference-vector prediction.

use nc_common::Plane;
use nc_common::decode::{DecodeError, Result};

use crate::bool_coder::{BoolReader, BoolWriter};

const MAX_DIFFERENCE: i32 = 16_382;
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

fn write_chain(writer: &mut BoolWriter, value: usize, probs: [u8; 3]) {
    for (index, &probability) in probs.iter().enumerate() {
        writer.write(value != index, probability);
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

fn write_component(writer: &mut BoolWriter, value: i32, axis: usize) {
    writer.write(value < 0, 128);
    let z = value.unsigned_abs() - 1;
    let class = if z < 16 { 0 } else { (z >> 3).ilog2() as usize };
    let base = if class == 0 { 0 } else { 8 << class };
    let offset = z - base;
    let (code, length) = CLASS_CODES[class];
    let mut node = 0;
    for shift in (0..length).rev() {
        let bit = (code >> shift) & 1 != 0;
        writer.write(bit, CLASS_PROBS[axis][node / 2]);
        let next = CLASS_TREE[node + usize::from(bit)];
        if next > 0 {
            node = next as usize;
        }
    }
    let integer = (offset >> 3) as usize;
    if class == 0 {
        writer.write(integer != 0, CLASS0_PROBS[axis]);
    } else {
        for (bit, &probability) in INTEGER_PROBS[..class].iter().enumerate() {
            writer.write(integer & (1 << bit) != 0, probability);
        }
    }
    let probs = if class == 0 {
        CLASS0_FRACTION_PROBS[integer]
    } else {
        FRACTION_PROBS
    };
    write_chain(writer, ((offset >> 1) & 3) as usize, probs);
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
pub fn encode(writer: &mut BoolWriter, row: i32, col: i32) -> Result<()> {
    if [row, col]
        .iter()
        .any(|v| v & 1 != 0 || !(-MAX_DIFFERENCE..=MAX_DIFFERENCE).contains(v))
    {
        return Err(DecodeError::Unsupported(
            "VP9 motion difference requires bounded quarter-sample units",
        ));
    }
    let joint = usize::from(col != 0) + 2 * usize::from(row != 0);
    write_chain(writer, joint, JOINT_PROBS);
    if row != 0 {
        write_component(writer, row, 0);
    }
    if col != 0 {
        write_component(writer, col, 1);
    }
    Ok(())
}

/// Decode a NEWMV difference in eighth-luma-sample units with default contexts.
/// # Errors
/// Rejects truncation and out-of-range differences. Discard the reader on error.
pub fn decode(reader: &mut BoolReader<'_>) -> Result<(i32, i32)> {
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

/// Predict a tightly packed block using VP9's BILINEAR interpolation filter.
///
/// `(x, y)` are plane-sample coordinates; motion is in eighth-luma-sample units.
/// `subsampling` is 0 for Y and 1 for U/V in 4:2:0. Each separable pass rounds
/// independently, including at extended picture edges. The caller must signal
/// BILINEAR in the frame header, use an unscaled reference, and apply the codec's
/// block motion-vector clamp before calling this primitive.
/// # Errors
/// Rejects unsupported subsampling, empty/oversized blocks and short outputs.
pub fn predict_bilinear(
    reference: &Plane,
    x: i32,
    y: i32,
    row: i32,
    col: i32,
    subsampling: u8,
    width: usize,
    height: usize,
    output: &mut [u8],
) -> Result<()> {
    if subsampling > 1
        || width == 0
        || height == 0
        || width > 64
        || height > 64
        || output.len() < width * height
    {
        return Err(DecodeError::Unsupported(
            "VP9 bilinear block dimensions or subsampling",
        ));
    }
    let scale = 2 >> subsampling;
    let x_q4 = i64::from(x) * 16 + i64::from(col) * scale;
    let y_q4 = i64::from(y) * 16 + i64::from(row) * scale;
    let ix = x_q4.div_euclid(16);
    let iy = y_q4.div_euclid(16);
    let fx = x_q4.rem_euclid(16) as u32;
    let fy = y_q4.rem_euclid(16) as u32;
    let view = reference.view();
    let sample = |sx: i64, sy: i64| {
        let sx = sx.clamp(0, reference.width() as i64 - 1) as usize;
        let sy = sy.clamp(0, reference.height() as i64 - 1) as usize;
        u32::from(view.row(sy)[sx])
    };
    for dy in 0..height {
        for dx in 0..width {
            let sx = ix + dx as i64;
            let sy = iy + dy as i64;
            let top = (sample(sx, sy) * (16 - fx) + sample(sx + 1, sy) * fx + 8) >> 4;
            let bottom = (sample(sx, sy + 1) * (16 - fx) + sample(sx + 1, sy + 1) * fx + 8) >> 4;
            output[dy * width + dx] = ((top * (16 - fy) + bottom * fy + 8) >> 4) as u8;
        }
    }
    Ok(())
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

    #[test]
    fn bilinear_rounds_each_pass_and_extends_edges() {
        let mut plane = Plane::new(2, 2, 0).unwrap();
        plane.view_mut().row_mut(0).copy_from_slice(&[0, 1]);
        plane.view_mut().row_mut(1).copy_from_slice(&[1, 2]);
        let mut output = [0; 4];
        predict_bilinear(&plane, 0, 0, 4, 4, 0, 1, 1, &mut output).unwrap();
        // Horizontal rounding yields [1, 2], then vertical rounding gives 2.
        // One combined two-dimensional rounding would incorrectly give 1.
        assert_eq!(output[0], 2);
        predict_bilinear(&plane, 0, 0, -8, -8, 0, 2, 2, &mut output).unwrap();
        assert_eq!(output, [0, 0, 0, 0]);
        predict_bilinear(&plane, 0, 0, 8, 8, 0, 2, 2, &mut output).unwrap();
        assert_eq!(output, [2, 2, 2, 2]);
        predict_bilinear(&plane, 0, 0, 0, 0, 0, 2, 2, &mut output).unwrap();
        assert_eq!(output, [0, 1, 1, 2]);
        assert!(predict_bilinear(&plane, 0, 0, 0, 0, 2, 2, 2, &mut output).is_err());
    }
}
