//! An inter block's signalling: what it codes for its prediction, and the
//! cheapest way to signal a vector.

use crate::motion::MvPrecision;
use crate::mv_refs::{self, BlockMotion, Candidates, InterMode, NewVectors, PairSignal};
use crate::prediction::InterpFilter;

/// An inter block's signalling, fixed before residual trials.
#[derive(Debug, Clone, Copy)]
pub(super) struct InterBlock {
    pub x: usize,
    pub y: usize,
    pub size: usize,
    /// The block's interpolation filter.
    pub filter: InterpFilter,
    /// The reference rank it predicts from (0 in skip mode).
    pub reference: u8,
    pub signal: Signal,
}

/// How an inter block's prediction is signalled.
#[derive(Debug, Clone, Copy)]
pub(super) enum Signal {
    /// A single-reference vector.
    Single {
        mv: (i32, i32),
        mode: InterMode,
        index: usize,
        candidates: Candidates,
        /// The context its filter symbol is coded in; `None` when it codes
        /// none (a fixed-filter frame, or a mode that codes no filter).
        filter_context: Option<usize>,
        /// The precision a NEWMV difference is coded at (the frame's,
        /// quarter samples, for every other mode).
        precision: MvPrecision,
    },
    /// Skip mode: entry `index` of the skip-mode list.
    Skip {
        index: usize,
        pair: mv_refs::Pair,
        max_drl_bits: u8,
    },
    /// Both references averaged ([`super::pair`]).
    Pair {
        pair: mv_refs::Pair,
        signal: PairSignal,
        mode_context: u8,
        max_drl_bits: u8,
        filter_context: Option<usize>,
    },
}

impl InterBlock {
    /// The motion the block leaves for later reference lists.
    pub(super) fn motion(&self) -> BlockMotion {
        match self.signal {
            Signal::Single { mv, mode, .. } => BlockMotion::Single {
                vector: mv,
                is_new: mode == InterMode::New,
                reference: self.reference,
            },
            Signal::Skip { pair, .. } => BlockMotion::Compound {
                pair,
                new: NewVectors::NONE,
            },
            Signal::Pair { pair, signal, .. } => BlockMotion::Compound {
                pair,
                new: signal.mode.new_vectors(),
            },
        }
    }
}

/// The cheapest way to signal `mv`: NEARMV when it is a DRL candidate,
/// GLOBALMV for zero, otherwise NEWMV from the nearest candidate.
pub(crate) fn choose_signalling(
    candidates: Candidates,
    mv: (i32, i32),
) -> Option<(InterMode, usize)> {
    // A vector beyond the stored range (a clamped list entry in a very wide
    // picture, `mv_refs::is_storable`) cannot be coded.
    if !mv_refs::is_storable(mv) {
        return None;
    }
    let mut best = if mv == (0, 0) {
        Some((InterMode::Global, 0))
    } else {
        None
    };
    for (index, &vector) in candidates.derived().iter().enumerate() {
        if vector == mv {
            let near = (InterMode::Near, index);
            best = Some(match best {
                Some(current)
                    if mv_refs::mode_bits(candidates, current.0, current.1)
                        <= mv_refs::mode_bits(candidates, near.0, near.1) =>
                {
                    current
                }
                _ => near,
            });
        }
    }
    if best.is_some() {
        return best;
    }
    // A NEWMV difference is coded in quarter samples, so its predictor
    // must be quarter-sample too: a vector projected from the other
    // reference may not be (`mv_refs`), and is passed over. Every list
    // holds the zero vector unless projected vectors fill it.
    (0..candidates.derived().len())
        .filter(|&i| is_quarter_sample(candidates.vectors[i]))
        .min_by_key(|&i| {
            let v = candidates.vectors[i];
            (mv.0 - v.0).abs() + (mv.1 - v.1).abs()
        })
        .map(|index| (InterMode::New, index))
}

/// Whether skip mode can code `pair`: both vectors within the stored range
/// (`mv_refs::is_storable`).
pub(super) fn codable_pair(pair: mv_refs::Pair) -> bool {
    mv_refs::is_storable(pair.0) && mv_refs::is_storable(pair.1)
}

/// Whether both components of an eighth-sample vector are whole quarter
/// samples.
pub(super) fn is_quarter_sample((row, col): (i32, i32)) -> bool {
    row % 2 == 0 && col % 2 == 0
}
