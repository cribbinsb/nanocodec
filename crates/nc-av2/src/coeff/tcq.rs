//! Trellis-coded quantisation (TCQ) of luma levels: the state machine, the
//! dequantiser and the level's coded parts. The encoder's search is
//! [`super::tcq_search`].
//!
//! In a TCQ frame every lossy luma transform (all our types are of the 2D
//! class) codes its levels with two interleaved scalar quantizers. A state
//! machine walks the coefficients in coding order (reverse scan, from the
//! last nonzero one): states 0, 1, 4 and 5 use Q0, whose reconstructions
//! are the even multiples of half a step, states 2, 3, 6 and 7 use Q1, the
//! odd ones (and zero); each level's parity picks the next state. The union
//! is a grid of half steps, while each coefficient pays for a level of the
//! full step. The current quantizer also selects the luma base models
//! (`coeff_base*_cdf[..][q_i]`), and high-range remainders count in steps
//! of two from one level earlier, so a level's parity is always coded with
//! its base and low-range part.
//!
//! Reimplemented from AVM v1.0.0 `av2/common/quant_common.c`
//! (`tcq_init_state`, `tcq_next_state`, `tcq_quant`), `quant_common.h`
//! (`tcq_enable`) and `av2/decoder/decodetxb.c` (`read_high_range`, the
//! TCQ dequantisation in `av2_read_coeffs_txb`); see `THIRD_PARTY.md`.

use super::{TxSize, levels};
use crate::transform::{self, Qindices};

/// States of the 8-state machine (AVM `TCQ_MAX_STATES`).
pub(crate) const STATES: usize = 8;
/// The state a block's first coded level (its last nonzero one) starts in.
pub(crate) const INITIAL_STATE: u8 = 0;
/// AVM `next_state_lut_8st`: the state after a level of even and odd parity.
pub(super) const NEXT_STATE: [[u8; 2]; STATES] = [
    [0, 4],
    [4, 0],
    [1, 5],
    [5, 1],
    [6, 2],
    [2, 6],
    [7, 3],
    [3, 7],
];

/// The state after coding a level of magnitude `level` in `state`.
#[must_use]
pub(crate) const fn next_state(state: u8, level: u32) -> u8 {
    NEXT_STATE[state as usize][(level & 1) as usize]
}

/// Whether `state` quantizes with Q1 (AVM `tcq_quant`: `state & 2`), which
/// also selects the second set of luma base models.
#[must_use]
pub(crate) const fn upper(state: u8) -> bool {
    state & 2 != 0
}

/// The reconstruction index of a level in half steps: `2 · level` under Q0,
/// `2 · level − 1` under Q1 (zero stays zero).
#[must_use]
pub(crate) const fn half_steps(level: u32, upper: bool) -> u32 {
    (2 * level).saturating_sub(upper as u32)
}

/// Dequantize the levels of a TCQ transform in place of
/// [`transform::dequantize`]: walking the coefficients in coding order, each
/// nonzero level's half-step index times the quantizer's step, masked to 24
/// bits as AVM does, rounded from Q3 and shifted one bit more than a plain
/// level. `eob` is the levels' end of block. Under a quantizer matrix `qm`
/// each step is weighted by its entry. The caller has checked the 20-bit
/// level limit.
pub(crate) fn dequantize(
    size: TxSize,
    (levels, eob): (&[i32], usize),
    qindex: Qindices,
    qm: Option<&[u8]>,
    out: &mut [i16],
) {
    out[..size.coded_len()].fill(0);
    let mut state = INITIAL_STATE;
    for at in levels::scan_positions(size)[..eob].iter().rev() {
        let pos = at.pos();
        let level = levels[pos];
        let magnitude = level.unsigned_abs();
        if magnitude != 0 {
            let index = half_steps(magnitude, upper(state));
            let value = rebuild(size, qindex.at(pos), qm, pos).magnitude(index);
            out[pos] = transform::clamp_coefficient(value * level.signum());
        }
        state = next_state(state, magnitude);
    }
}

/// The half-step dequantizer of the coefficient at raster `pos`: its
/// quantizer matrix entry, if any, weights the step.
pub(super) fn rebuild(
    size: TxSize,
    qindex: u8,
    qm: Option<&[u8]>,
    pos: usize,
) -> transform::HalfStepDequantizer {
    transform::HalfStepDequantizer::new(size, qindex).weighted(qm.map(|weights| weights[pos]))
}

/// The low part a TCQ level codes before its high-range remainder: from one
/// below `saturation` the remainder counts pairs, so the low part keeps the
/// level's parity (AVM `read_high_range` with `tcq_mode`).
#[must_use]
pub(crate) const fn low_part(level: u32, saturation: u32) -> u32 {
    let start = saturation - 1;
    if level < start {
        level
    } else {
        start + ((level - start) & 1)
    }
}

/// Whether a TCQ low part `coded` is followed by a high-range remainder.
#[must_use]
pub(crate) const fn has_remainder(coded: u32, saturation: u32) -> bool {
    coded + 1 >= saturation
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_follow_avm_and_split_into_two_quantizers() {
        // Both successors of a state use the same quantizer; four states
        // use each.
        for state in 0..STATES as u8 {
            assert_eq!(upper(next_state(state, 0)), upper(next_state(state, 1)));
        }
        assert_eq!((0..STATES as u8).filter(|&s| upper(s)).count(), STATES / 2);
        assert_eq!(next_state(0, 3), 4);
        assert_eq!(next_state(6, 2), 7);
        assert!(!upper(INITIAL_STATE));
    }

    #[test]
    fn low_parts_keep_parity_from_one_below_saturation() {
        let saturation = 6;
        for level in 0..40 {
            let low = low_part(level, saturation);
            assert!(low <= saturation);
            assert_eq!(low & 1, level & 1);
            if has_remainder(low, saturation) {
                assert_eq!((level - low) % 2, 0);
            } else {
                assert_eq!(low, level);
            }
        }
    }

    #[test]
    fn upper_quantizer_reconstructs_odd_half_steps() {
        assert_eq!(half_steps(0, true), 0);
        assert_eq!(half_steps(1, true), 1);
        assert_eq!(half_steps(3, false), 6);
    }
}
