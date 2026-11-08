//! The tile's bits, recorded during encoding and written once the frame's
//! forward probability updates are known (libvpx tokenizes first and packs
//! the bitstream afterwards for the same reason).
//!
//! Coefficient "more coefficients" and "nonzero" decisions (nodes 0 and 1
//! of every band/context model) are recorded by model slot and written with
//! the frame's updated probability; every other bit keeps the probability
//! it was coded with.

use crate::bool_coder::{BitSink, BoolWriter};
use crate::tables::BandProbs;
use crate::transform::TxSize;

/// Updatable coefficient nodes: 4 sizes x 2 plane types x 2 references x
/// 6 bands x 6 contexts x nodes 0 and 1.
pub(crate) const COEF_SLOTS: usize = 4 * 2 * 2 * 6 * 6 * UPDATED_NODES;
/// Nodes of each model the encoder updates (the pivot node 2 shapes the
/// Pareto tail and keeps its probability).
pub(crate) const UPDATED_NODES: usize = 2;
/// Marks a bit with a fixed probability.
const FIXED: u16 = u16::MAX;

/// The slot of node `node` (0 or 1) of a coefficient model.
pub(crate) fn coef_slot(
    tx: TxSize,
    plane: usize,
    reference: usize,
    band: usize,
    ctx: usize,
    node: usize,
) -> u16 {
    ((((((tx as usize * 2 + plane) * 2 + reference) * 6 + band) * 6 + ctx) * UPDATED_NODES) + node)
        as u16
}

/// The updatable node probabilities of a coefficient table, by slot.
pub(crate) fn slot_probs(coef: &[[[BandProbs; 2]; 2]; 4]) -> [u8; COEF_SLOTS] {
    let mut probs = [0; COEF_SLOTS];
    for (t, sizes) in coef.iter().enumerate() {
        for (p, planes) in sizes.iter().enumerate() {
            for (r, bands) in planes.iter().enumerate() {
                for (b, contexts) in bands.iter().enumerate() {
                    for (c, nodes) in contexts.iter().enumerate() {
                        for node in 0..UPDATED_NODES {
                            let tx = TxSize::from_log2(t as u8 + 2);
                            probs[usize::from(coef_slot(tx, p, r, b, c, node))] = nodes[node];
                        }
                    }
                }
            }
        }
    }
    probs
}

#[derive(Debug, Clone, Copy)]
struct Recorded {
    bit: bool,
    prob: u8,
    slot: u16,
}

/// Recorded tile bits.
#[derive(Debug, Default)]
pub(crate) struct TileRecorder {
    bits: Vec<Recorded>,
}

impl TileRecorder {
    /// A coefficient node decision coded with `prob`, replayed with the
    /// slot's final probability.
    pub(crate) fn write_coef(&mut self, bit: bool, prob: u8, slot: u16) {
        self.bits.push(Recorded { bit, prob, slot });
    }

    /// Write the tile with the coefficient slots' final probabilities.
    pub(crate) fn finish(self, slot_probs: &[u8; COEF_SLOTS]) -> Vec<u8> {
        let mut writer = BoolWriter::new();
        for recorded in self.bits {
            let prob = if recorded.slot == FIXED {
                recorded.prob
            } else {
                slot_probs[usize::from(recorded.slot)]
            };
            writer.write(recorded.bit, prob);
        }
        writer.finish()
    }
}

impl BitSink for TileRecorder {
    fn write(&mut self, bit: bool, prob: u8) {
        self.bits.push(Recorded {
            bit,
            prob,
            slot: FIXED,
        });
    }
}
