//! VP9 tree-coded symbols (`vpx_tree_index` trees, VP9 §9.3) and their bit
//! costs, plus the trees this subset codes. Trees follow libvpx
//! `vp9_entropymode.c` (BSD-3-Clause; see `THIRD_PARTY.md`).
//!
//! A tree is a flat array of pairs: entry `i` is the branch taken on bit
//! `i & 1` from node `i >> 1`; a positive entry is the index of the next
//! pair, zero or negative is the leaf `-entry`. Node `n` reads probability
//! `probs[n]`.

use nc_common::decode::{DecodeError, Result};

#[cfg(test)]
use crate::bool_coder::BoolWriter;
use crate::bool_coder::{BitSink, BoolReader};

/// A coding tree.
pub(crate) type Tree = [i8];

/// `vp9_intra_mode_tree`: DC, TM, V, H, D135, D117, D45, D63, D153, D207.
pub(crate) const INTRA_MODE: &Tree = &[
    0, 2, -9, 4, -1, 6, 8, 12, -2, 10, -4, -5, -3, 14, -8, 16, -6, -7,
];
/// `vp9_partition_tree`: NONE, HORZ, VERT, SPLIT.
pub(crate) const PARTITION: &Tree = &[0, 2, -1, 4, -2, -3];
/// `vp9_inter_mode_tree` over `INTER_OFFSET`: ZERO, NEAREST, NEAR, NEW.
pub(crate) const INTER_MODE: &Tree = &[-2, 2, 0, 4, -1, -3];
/// `vp9_switchable_interp_tree`: `EIGHTTAP` (0), `EIGHTTAP_SMOOTH` (1),
/// `EIGHTTAP_SHARP` (2).
pub(crate) const SWITCHABLE_INTERP: &Tree = &[0, 2, -1, -2];

/// Partition symbols.
pub(crate) const PARTITION_NONE: usize = 0;
pub(crate) const PARTITION_SPLIT: usize = 3;

/// Deepest path in any VP9 tree (the 11-class vector tree).
const MAX_DEPTH: usize = 10;

/// The bit path of `value` from its leaf up to the root: `(node, bit)`
/// pairs, deepest first, and their count. Each step finds the entry that
/// points at the current pair, so no search or allocation is needed.
fn reversed_path(tree: &Tree, value: usize) -> ([(usize, bool); MAX_DEPTH], usize) {
    let leaf = -(value as i8);
    let mut entry = tree
        .iter()
        .position(|&e| e == leaf)
        .unwrap_or_else(|| panic!("symbol {value} not in tree"));
    let mut steps = [(0, false); MAX_DEPTH];
    let mut len = 0;
    loop {
        steps[len] = (entry >> 1, entry & 1 == 1);
        len += 1;
        let pair = entry & !1;
        if pair == 0 {
            return (steps, len);
        }
        entry = tree
            .iter()
            .position(|&e| e > 0 && e as usize == pair)
            .expect("every pair but the root has a parent");
    }
}

/// Write `value` with node probabilities `probs`.
pub(crate) fn write(writer: &mut impl BitSink, tree: &Tree, probs: &[u8], value: usize) {
    let (steps, len) = reversed_path(tree, value);
    for &(node, bit) in steps[..len].iter().rev() {
        writer.write(bit, probs[node]);
    }
}

/// Read a symbol.
pub(crate) fn read(reader: &mut BoolReader<'_>, tree: &Tree, probs: &[u8]) -> Result<usize> {
    let mut index = 0;
    loop {
        let bit = reader.read(probs[index >> 1])?;
        let entry = *tree
            .get(index + usize::from(bit))
            .ok_or(DecodeError::Malformed("VP9 tree index"))?;
        if entry <= 0 {
            return Ok((-entry) as usize);
        }
        index = entry as usize;
    }
}

/// Estimated bits of coding `bit` with probability-of-zero `prob` (/256).
pub(crate) fn bit_cost(bit: bool, prob: u8) -> f32 {
    let p = if bit {
        256 - usize::from(prob)
    } else {
        usize::from(prob)
    };
    crate::tables::BIT_COST[p]
}

/// Estimated bits of `value` in `tree`.
pub(crate) fn cost(tree: &Tree, probs: &[u8], value: usize) -> f32 {
    let (steps, len) = reversed_path(tree, value);
    // Summed root first, as the bits are coded (float addition order).
    steps[..len]
        .iter()
        .rev()
        .map(|&(node, bit)| bit_cost(bit, probs[node]))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_symbol_round_trips_and_costs_sum_to_one() {
        for (tree, symbols) in [(INTRA_MODE, 10), (PARTITION, 4), (INTER_MODE, 4)] {
            let probs: Vec<u8> = (0..symbols).map(|i| (37 + 50 * i) as u8).collect();
            let mut writer = BoolWriter::new();
            for value in 0..symbols {
                write(&mut writer, tree, &probs, value);
            }
            let packet = writer.finish();
            let mut reader = BoolReader::new(&packet).unwrap();
            for value in 0..symbols {
                assert_eq!(read(&mut reader, tree, &probs).unwrap(), value);
            }
            let total: f32 = (0..symbols)
                .map(|v| 2f32.powf(-cost(tree, &probs, v)))
                .sum();
            assert!((total - 1.0).abs() < 1e-4, "{total}");
        }
    }
}
