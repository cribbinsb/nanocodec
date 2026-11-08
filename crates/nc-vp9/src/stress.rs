//! VP9's random syntax choices for the syntax-coverage stress test
//! (`debug.random_decisions`, see `nc_encoder::DebugRng`).
//!
//! The engine already randomises partitions, intra/inter choice and
//! vectors. This module randomises what the VP9 backend decides itself,
//! always among legal options:
//!
//! - per frame: the loop-filter level (sometimes zero);
//! - inter blocks: `NEARESTMV`, `NEARMV`, `ZEROMV` or `NEWMV` (including a
//!   zero difference), whichever denote the engine's vector;
//! - intra blocks: any coded luma and chroma mode (DC, V, H, TM);
//! - every block: its residual dropped (`skip`) by chance.
//!
//! Real encodes never construct [`RandomSyntax`].

use nc_encoder::DebugRng;

use crate::loopfilter::MAX_LEVEL;
use crate::mvref::MvRefs;
use crate::types::{InterMode, IntraMode, Mv};

/// Chance (in 1/256) of a frame's filter level being zero.
const ZERO_LEVEL_CHANCE: u64 = 64;
/// Chance (in 1/256) of a block's residual being dropped.
const DROP_RESIDUAL_CHANCE: u64 = 40;

/// The backend's random source while the stress test runs.
#[derive(Debug, Clone)]
pub(crate) struct RandomSyntax {
    rng: DebugRng,
}

impl RandomSyntax {
    pub(crate) fn new(rng: DebugRng) -> Self {
        Self { rng }
    }

    /// A legal frame filter level.
    pub(crate) fn filter_level(&mut self) -> u8 {
        if self.rng.chance(ZERO_LEVEL_CHANCE) {
            0
        } else {
            1 + self.rng.below(u64::from(MAX_LEVEL)) as u8
        }
    }

    /// Any inter mode that denotes `mv`.
    pub(crate) fn inter_mode(&mut self, refs: &MvRefs, mv: Mv) -> InterMode {
        let mut modes = vec![InterMode::New];
        for (mode, vector) in [
            (InterMode::Zero, Mv::ZERO),
            (InterMode::Nearest, refs.nearest),
            (InterMode::Near, refs.near),
        ] {
            if vector == mv {
                modes.push(mode);
            }
        }
        modes[self.rng.below(modes.len() as u64) as usize]
    }

    /// Any of `modes` for luma and for chroma.
    pub(crate) fn intra_modes(&mut self, modes: &[IntraMode]) -> (IntraMode, IntraMode) {
        let len = modes.len() as u64;
        (
            modes[self.rng.below(len) as usize],
            modes[self.rng.below(len) as usize],
        )
    }

    /// Whether to drop the block's whole residual.
    pub(crate) fn drop_residual(&mut self) -> bool {
        self.rng.chance(DROP_RESIDUAL_CHANCE)
    }
}
