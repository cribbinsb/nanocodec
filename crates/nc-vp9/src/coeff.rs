//! VP9 4x4 intra coefficient tokens, default scan and coefficient contexts.
//!
//! Implements specification coefficient token decoding/encoding, checked against
//! libvpx v1.16.0 `vp9_detokenize.c` (BSD-3-Clause; see `THIRD_PARTY.md`).

use nc_common::decode::{DecodeError, Result};

use crate::bool_coder::{BoolReader, BoolWriter};
use crate::tables;
use crate::tables::{BANDS, CATEGORY6, COEFFICIENTS, INTER_COEFFICIENTS, NEIGHBORS, PARETO, SCAN};

// Leaves represent 2, 3, 4, and categories 1..6, respectively.
const TAIL_TREE: [[i8; 2]; 8] = [
    [1, 3],
    [-1, 2],
    [-2, -3],
    [4, 5],
    [-4, -5],
    [6, 7],
    [-6, -7],
    [-8, -9],
];
const TAIL_CODES: [(u8, u32); 9] = [
    (0, 2),
    (2, 3),
    (3, 3),
    (4, 3),
    (5, 3),
    (12, 4),
    (13, 4),
    (14, 4),
    (15, 4),
];
const BASE: [i32; 9] = [2, 3, 4, 5, 7, 11, 19, 35, 67];
const EXTRA: [&[u8]; 9] = [
    &[],
    &[],
    &[],
    &[159],
    &[165, 145],
    &[173, 148, 140],
    &[176, 155, 140, 135],
    &[180, 157, 141, 134, 130],
    &CATEGORY6,
];

fn energy(magnitude: i32) -> u8 {
    match magnitude {
        0 => 0,
        1 => 1,
        2 => 2,
        3..=4 => 3,
        5..=10 => 4,
        _ => 5,
    }
}

fn context(cache: &[u8], index: usize, initial: usize, neighbors: &[usize]) -> usize {
    if index == 0 {
        initial
    } else {
        usize::from((1 + cache[neighbors[2 * index]] + cache[neighbors[2 * index + 1]]) >> 1)
    }
}

fn write_magnitude(writer: &mut BoolWriter, value: i32, pivot: u8) {
    let token = BASE.iter().rposition(|&base| value >= base).unwrap();
    let (code, length) = TAIL_CODES[token];
    let probs = &PARETO[usize::from(pivot) - 1];
    let mut node = 0;
    for shift in (0..length).rev() {
        let bit = (code >> shift) & 1 != 0;
        writer.write(bit, probs[node]);
        let child = TAIL_TREE[node][usize::from(bit)];
        if child < 0 {
            break;
        }
        node = child as usize;
    }
    let offset = value - BASE[token];
    for (i, &probability) in EXTRA[token].iter().enumerate() {
        writer.write(
            (offset >> (EXTRA[token].len() - 1 - i)) & 1 != 0,
            probability,
        );
    }
}

fn read_magnitude(reader: &mut BoolReader<'_>, pivot: u8) -> Result<i32> {
    let probs = &PARETO[usize::from(pivot) - 1];
    let mut node = 0;
    let token = loop {
        let bit = reader.read(probs[node])?;
        let child = TAIL_TREE[node][usize::from(bit)];
        if child < 0 {
            break (-child - 1) as usize;
        }
        node = child as usize;
    };
    let mut offset = 0;
    for &probability in EXTRA[token] {
        offset = (offset << 1) | i32::from(reader.read(probability)?);
    }
    Ok(BASE[token] + offset)
}

fn scan_order(size: usize, kind: usize) -> (&'static [usize], &'static [usize], &'static [usize]) {
    if size == 64 {
        return (&tables::SCAN_8, &tables::NEIGHBORS_8, &tables::BANDS_8);
    }
    match kind {
        1 => (&tables::ROW_SCAN, &tables::ROW_NEIGHBORS, &BANDS),
        2 => (&tables::COL_SCAN, &tables::COL_NEIGHBORS, &BANDS),
        _ => (&SCAN, &NEIGHBORS, &BANDS),
    }
}

/// Write quantized raster-order coefficients; return whether any are nonzero.
/// The caller supplies plane type (0 Y, 1 UV) and neighboring nonzero count (0..2).
pub(crate) fn encode<const N: usize>(
    writer: &mut BoolWriter,
    coefficients: &[i32; N],
    plane: usize,
    initial: usize,
    inter: bool,
    scan_type: usize,
) -> Result<bool> {
    if coefficients.iter().any(|&c| !(-16450..=16450).contains(&c)) {
        return Err(DecodeError::Malformed("VP9 coefficient exceeds category 6"));
    }
    if N != 16 && !(N == 64 && inter && scan_type == 0) {
        return Err(DecodeError::Unsupported("VP9 coefficient transform/scan"));
    }
    let (scan, neighbors, bands) = scan_order(N, scan_type);
    let eob = scan
        .iter()
        .rposition(|&i| coefficients[i] != 0)
        .map_or(0, |i| i + 1);
    let mut cache = [0; N];
    let mut needs_eob = true;
    for (c, &position) in scan.iter().enumerate() {
        let model = if N == 64 {
            &tables::INTER_COEFFICIENTS_8
        } else if inter {
            &INTER_COEFFICIENTS
        } else {
            &COEFFICIENTS
        };
        let probs = model[plane][bands[c]][context(&cache, c, initial, neighbors)];
        if needs_eob {
            writer.write(c < eob, probs[0]);
            if c == eob {
                break;
            }
        }
        let value = coefficients[position];
        let magnitude = value.abs();
        writer.write(magnitude != 0, probs[1]);
        needs_eob = magnitude != 0;
        if magnitude != 0 {
            writer.write(magnitude > 1, probs[2]);
            if magnitude > 1 {
                write_magnitude(writer, magnitude, probs[2]);
            }
            writer.write(value < 0, 128);
        }
        cache[position] = energy(magnitude);
    }
    Ok(eob != 0)
}

/// Decode quantized coefficients with the same context contract as `encode`.
pub(crate) fn decode<const N: usize>(
    reader: &mut BoolReader<'_>,
    plane: usize,
    initial: usize,
    inter: bool,
    scan_type: usize,
) -> Result<([i32; N], bool)> {
    if N != 16 && !(N == 64 && inter && scan_type == 0) {
        return Err(DecodeError::Unsupported("VP9 coefficient transform/scan"));
    }
    let (scan, neighbors, bands) = scan_order(N, scan_type);
    let mut coefficients = [0; N];
    let mut cache = [0; N];
    let mut needs_eob = true;
    let mut coded = false;
    for (c, &position) in scan.iter().enumerate() {
        let model = if N == 64 {
            &tables::INTER_COEFFICIENTS_8
        } else if inter {
            &INTER_COEFFICIENTS
        } else {
            &COEFFICIENTS
        };
        let probs = model[plane][bands[c]][context(&cache, c, initial, neighbors)];
        if needs_eob && !reader.read(probs[0])? {
            break;
        }
        needs_eob = reader.read(probs[1])?;
        coded = true;
        if needs_eob {
            let magnitude = if reader.read(probs[2])? {
                read_magnitude(reader, probs[2])?
            } else {
                1
            };
            coefficients[position] = if reader.read(128)? {
                -magnitude
            } else {
                magnitude
            };
            cache[position] = energy(magnitude);
        }
    }
    Ok((coefficients, coded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_runs_and_magnitude_category_boundaries() {
        for plane in 0..2 {
            for initial in 0..3 {
                for magnitude in [
                    0, 1, 2, 3, 4, 5, 6, 7, 10, 11, 18, 19, 34, 35, 66, 67, 16450,
                ] {
                    for position in [0, 7, 15] {
                        let mut coefficients = [0; 16];
                        coefficients[SCAN[position]] = magnitude;
                        if position > 0 {
                            coefficients[0] = -magnitude;
                        }
                        let mut writer = BoolWriter::new();
                        let nonzero =
                            encode(&mut writer, &coefficients, plane, initial, false, 0).unwrap();
                        let packet = writer.finish();
                        let mut reader = BoolReader::new(&packet).unwrap();
                        let decoded = decode(&mut reader, plane, initial, false, 0).unwrap();
                        assert_eq!(decoded, (coefficients, nonzero));
                    }
                }
            }
        }
    }
    #[test]
    fn inter_eight_by_eight_covers_last_coefficient_and_empty_block() {
        for initial in 0..3 {
            for last in [None, Some(0), Some(21), Some(63)] {
                let mut coefficients = [0; 64];
                if let Some(last) = last {
                    coefficients[tables::SCAN_8[last]] = -16450;
                }
                let mut writer = BoolWriter::new();
                let nonzero = encode(&mut writer, &coefficients, 0, initial, true, 0).unwrap();
                let packet = writer.finish();
                let mut reader = BoolReader::new(&packet).unwrap();
                assert_eq!(
                    decode(&mut reader, 0, initial, true, 0).unwrap(),
                    (coefficients, nonzero)
                );
            }
        }
    }
}
