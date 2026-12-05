//! The static copy (`decision.static_copy`): the partition search does not
//! go into a block whose every 16x16 unit is static and already refined; the
//! block is a zero-vector copy of its reference, with no planning, search,
//! ranking, RD, residual or sample read inside it. Anywhere else the search
//! runs exactly as without it (owner, 2026-12-05: "only the tree is culled
//! when the whole block is covered with static"): its whole-block
//! candidates, its split decision and its descent, meeting the same rule
//! again at each node it visits.
//!
//! Per frame, one pass builds a bitmap of the 16x16 units that may be
//! copied, and a node's test is a mask of it ([`StaticCopy::covers`]); a
//! unit's bit is set where:
//!
//! 1. **Static for copy:** each of its four 8x8 cells changed by at most
//!    `decision.static_copy_change` times the frame's static limit against
//!    the reference's source (pre-analysis' scene change, the measurement
//!    the shared static flag reads at 1x; that flag itself is unchanged);
//! 2. **Refined:** the reference picture's unit was last *coded* (with a
//!    residual, or as intra) at a sample step at most `decision.static_copy`
//!    times this frame's step, and only copied unchanged since.
//!
//! Two parameters, not one: (1) is how much change in the source still
//! counts as nothing, (2) how coarse a copied reference may be; one is the
//! scene's, the other the coding's, and their area and quality effects are
//! measured apart (docs: the area-vs-threshold table).
//!
//! The refined state is kept, never measured: one byte per unit (a log-step
//! code, [`step_code`]) for the picture in each reference slot, written in
//! one pass at the end of each reference frame from the blocks its kept
//! coding coded (`coded_blocks.rs`). A unit is not refined where it was
//! coded without a residual at another vector, or copied while its source
//! changed beyond (1); a unit coded in pieces takes its coarsest piece. A
//! frame coded where the copy is not offered (a moving camera, intra
//! refresh, random decisions, spatial layers, repeat frames, a transplanted
//! or replayed coding, a second reference) forgets the slots it replaces.
//! A key sets every unit to the key's frame step: a starved key is coarse,
//! so its area is coded normally until a coding refines it
//! (`crates/nc-cli/tests/static_recovery.rs`, `static_copy_presets_recover`);
//! a damaged area likewise, its last coding set its step.
//!
//! Approximate by design: the scene change is luma only; a unit's step is
//! its blocks' (quantizer offsets included) but a key's is the frame's; the
//! block's own quantizer offset in this frame (AQ, the reuse term) is not
//! read; a block reaching past the coded picture is never a copy.

use nc_analysis::link::{MAX_REFERENCE_SLOTS, ReferenceLink, SlotMask};
use nc_analysis::preanalysis::PreAnalysis;

use crate::coded_blocks::CodedBlock;
use crate::partition::Block;

/// log2 of a unit's side (16x16 luma samples).
const UNIT_LOG2: u8 = 4;
/// Codes per octave of sample step: a code is about 4 % of step.
const CODES_PER_OCTAVE: f32 = 16.;
/// The code of step 1 (steps below 1/2^(this/16) share code 0).
const CODE_OF_STEP_ONE: f32 = 32.;
/// The largest code a step takes.
const MAX_CODE: u8 = 253;
/// A unit no coding has refined.
const NOT_REFINED: u8 = u8::MAX;
/// In a frame's coded map: no piece of the unit was coded other than as a
/// copy.
const COPIES_ONLY: u8 = 254;
/// Bits per bitmap word.
const WORD_BITS: usize = u64::BITS as usize;

/// The log-step code of sample step `step`: monotone, so codes compare as
/// steps do.
fn step_code(step: f32) -> u8 {
    (CODES_PER_OCTAVE * step.log2() + CODE_OF_STEP_ONE)
        .round()
        .clamp(0., f32::from(MAX_CODE)) as u8
}

/// What a finished frame did to the pictures the state is about.
#[derive(Debug, Clone, Copy)]
pub(crate) enum FrameOutcome<'a> {
    /// A key coded every unit at `step`.
    Key { step: f32 },
    /// An inter frame: `blocks` its kept coding, predicted from `reference`.
    Inter {
        blocks: &'a [CodedBlock],
        reference: ReferenceLink,
    },
}

/// The settings of one coding ([`StaticCopy::begin_coding`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct CopyCoding {
    /// `decision.static_copy`: 0 = off.
    pub refined_scale: f32,
    /// `decision.static_copy_change`.
    pub change_scale: f32,
    /// The coding's sample step.
    pub step: f32,
    /// The reference it predicts from.
    pub reference: ReferenceLink,
    /// Whether the copy may be offered here (the caller's list).
    pub offered: bool,
}

/// The refined state of each reference slot's picture, and this coding's
/// bitmaps.
#[derive(Debug, Default)]
pub(crate) struct StaticCopy {
    /// Units per row and rows.
    cols: usize,
    rows: usize,
    /// Bitmap words per unit row.
    words: usize,
    /// Per slot, per unit (raster): the step code of its last coding,
    /// [`NOT_REFINED`] where it is not refined.
    states: [Vec<u8>; MAX_REFERENCE_SLOTS],
    /// The slots whose state is known.
    known: SlotMask,
    /// This coding's units static for copy, per row `words` words.
    still: Vec<u64>,
    /// This coding's units to copy (static and refined).
    copies: Vec<u64>,
    /// Whether any bit of `copies` is set: the test of every node of a
    /// frame without one is this one compare.
    any: bool,
    /// Whether this coding keeps the state (the parameter is on) and may
    /// update it (offered): otherwise it forgets the slots it replaces.
    trusted: bool,
    /// Whether the parameter is on: the coding's blocks are recorded.
    keeping: bool,
    /// A frame's coded map, per unit: the coarsest code of its pieces coded
    /// other than as a copy ([`COPIES_ONLY`] where none was).
    coded: Vec<u8>,
    /// A frame's map of units with a piece coded as a copy.
    copied: Vec<bool>,
}

impl StaticCopy {
    /// Start coding `coding` of a `width` x `height` picture whose scene is
    /// `pre`: the bitmaps of the units static for copy and to copy.
    pub fn begin_coding(
        &mut self,
        coding: CopyCoding,
        pre: Option<&PreAnalysis>,
        size: (usize, usize),
    ) {
        self.keeping = coding.refined_scale > 0.;
        self.trusted = self.keeping && coding.offered;
        self.any = false;
        self.resize(size);
        self.still.fill(0);
        self.copies.fill(0);
        let changes = pre.and_then(|pre| pre.scene().changes());
        let (true, Some((changes, cell_cols, static_limit))) = (self.trusted, changes) else {
            self.trusted = false;
            return;
        };
        let change_limit = (static_limit as f32 * coding.change_scale) as u32;
        let refined = self
            .known
            .contains(coding.reference.slot)
            .then(|| step_code(coding.step * coding.refined_scale));
        self.build_bitmaps(
            (changes, cell_cols),
            change_limit,
            refined,
            coding.reference.slot,
        );
    }

    /// Set the bits of the units whose four cells' change is within
    /// `change_limit`, and of those whose state in `slot` is within
    /// `refined` (a step code; `None`: the state is unknown).
    fn build_bitmaps(
        &mut self,
        (changes, cell_cols): (&[u16], usize),
        change_limit: u32,
        refined: Option<u8>,
        slot: usize,
    ) {
        let cell_rows = changes.len() / cell_cols.max(1);
        let whole_cols = self.cols.min(cell_cols / 2);
        for row in 0..self.rows.min(cell_rows / 2) {
            let top = &changes[2 * row * cell_cols..][..2 * whole_cols];
            let bottom = &changes[(2 * row + 1) * cell_cols..][..2 * whole_cols];
            // An unknown state refines nothing: no codes to compare.
            let codes = match refined {
                Some(_) => &self.states[slot][row * self.cols..][..whole_cols],
                None => &[][..],
            };
            let words = row * self.words;
            // Each unit's two cells of the 8x8 grid in each of its rows.
            let pairs = top.as_chunks::<2>().0.iter().zip(bottom.as_chunks::<2>().0);
            for (col, (t, b)) in pairs.enumerate() {
                let change = u32::from(t[0].max(t[1]).max(b[0]).max(b[1]));
                if change > change_limit {
                    continue;
                }
                let bit = 1u64 << (col % WORD_BITS);
                self.still[words + col / WORD_BITS] |= bit;
                if refined.is_some_and(|limit| codes[col] <= limit) {
                    self.copies[words + col / WORD_BITS] |= bit;
                    self.any = true;
                }
            }
        }
    }

    /// Size the maps for a `width` x `height` picture; a new size forgets
    /// every slot.
    fn resize(&mut self, (width, height): (usize, usize)) {
        let (cols, rows) = (
            width.div_ceil(1 << UNIT_LOG2),
            height.div_ceil(1 << UNIT_LOG2),
        );
        if (cols, rows) == (self.cols, self.rows) {
            return;
        }
        (self.cols, self.rows) = (cols, rows);
        self.words = cols.div_ceil(WORD_BITS);
        self.still = vec![0; self.words * rows];
        self.copies = vec![0; self.words * rows];
        self.states = Default::default();
        self.known = SlotMask::NONE;
    }

    /// Whether block `node` is a copy: every unit it covers is set in this
    /// coding's bitmap. A frame with no unit set answers at once.
    #[inline]
    pub fn covers(&self, node: &Block) -> bool {
        self.any
            && node.width() >= 1 << UNIT_LOG2
            && node.height() >= 1 << UNIT_LOG2
            && self.all_set(node)
    }

    /// Whether every unit of `node` is set in `copies`, a row of words at a
    /// time.
    fn all_set(&self, node: &Block) -> bool {
        let (c0, r0) = (node.x >> UNIT_LOG2, node.y >> UNIT_LOG2);
        let (c1, r1) = (
            c0 + (node.width() >> UNIT_LOG2),
            r0 + (node.height() >> UNIT_LOG2),
        );
        if c1 > self.cols || r1 > self.rows {
            return false;
        }
        (r0..r1).all(|row| {
            let words = &self.copies[row * self.words..][..self.words];
            (c0..c1).step_by(WORD_BITS).all(|start| {
                let end = c1.min((start / WORD_BITS + 1) * WORD_BITS);
                let span = end - start;
                let mask = if span == WORD_BITS {
                    u64::MAX
                } else {
                    ((1u64 << span) - 1) << (start % WORD_BITS)
                };
                words[start / WORD_BITS] & mask == mask
            })
        })
    }

    /// Whether this coding keeps the state, and so records the coded
    /// blocks it is written from.
    #[inline]
    pub fn keeps_state(&self) -> bool {
        self.keeping
    }

    /// Update the state after a coded frame whose reconstruction replaced
    /// `refresh` (none: a frame no later frame predicts from, which changes
    /// nothing here).
    pub fn observe(&mut self, outcome: FrameOutcome<'_>, refresh: SlotMask) {
        let Some(first) = (0..MAX_REFERENCE_SLOTS).find(|&slot| refresh.contains(slot)) else {
            return;
        };
        let trusted = match outcome {
            FrameOutcome::Key { .. } => self.keeping,
            FrameOutcome::Inter { .. } => self.trusted,
        };
        if !trusted || self.cols == 0 {
            self.known.0 &= !refresh.0;
            return;
        }
        let mut state = std::mem::take(&mut self.states[first]);
        state.resize(self.cols * self.rows, NOT_REFINED);
        match outcome {
            FrameOutcome::Key { step } => state.fill(step_code(step)),
            FrameOutcome::Inter { blocks, reference } => {
                let carried = self.known.contains(reference.slot);
                if reference.slot != first && carried {
                    state.copy_from_slice(&self.states[reference.slot]);
                }
                self.map_coded(blocks);
                self.merge(&mut state, carried);
            }
        }
        for slot in (first + 1..MAX_REFERENCE_SLOTS).filter(|&slot| refresh.contains(slot)) {
            self.states[slot].clone_from(&state);
        }
        self.states[first] = state;
        self.known.0 |= refresh.0;
    }

    /// The frame's coded map from its kept coding's `blocks`: a block coded
    /// other than as a copy gives its units its step's code (no residual:
    /// not refined); a piece smaller than a unit takes the coarsest of the
    /// unit's pieces, and a copy piece marks the unit copied.
    fn map_coded(&mut self, blocks: &[CodedBlock]) {
        self.coded.clear();
        self.coded.resize(self.cols * self.rows, COPIES_ONLY);
        self.copied.clear();
        self.copied.resize(self.cols * self.rows, false);
        let unit = 1usize << UNIT_LOG2;
        for block in blocks {
            let ((x, y), (width, height)) = (block.origin(), block.extent());
            let whole = width >= unit && height >= unit;
            if whole && block.copy {
                continue;
            }
            let code = if block.carried.is_some_and(|carry| carry.share >= 1.) {
                NOT_REFINED
            } else {
                step_code(block.step as f32)
            };
            let (c0, r0) = (x >> UNIT_LOG2, y >> UNIT_LOG2);
            let c1 = ((x + width - 1) >> UNIT_LOG2).min(self.cols - 1) + 1;
            let r1 = ((y + height - 1) >> UNIT_LOG2).min(self.rows - 1) + 1;
            for row in r0..r1 {
                let units = row * self.cols + c0..row * self.cols + c1;
                if whole {
                    self.coded[units].fill(code);
                } else if block.copy {
                    self.copied[units].fill(true);
                } else {
                    for coded in &mut self.coded[units] {
                        *coded = if *coded == COPIES_ONLY {
                            code
                        } else {
                            (*coded).max(code)
                        };
                    }
                }
            }
        }
    }

    /// The new state, in one zipped pass: a unit coded whole takes its code;
    /// a copied unit keeps the reference's state (`carried`: it is known)
    /// where its source counted as static, else is not refined; a unit of
    /// both takes the coarser.
    fn merge(&self, state: &mut [u8], carried: bool) {
        for (row, cells) in state.chunks_exact_mut(self.cols).enumerate() {
            let words = &self.still[row * self.words..][..self.words];
            let base = row * self.cols;
            for (col, cell) in cells.iter_mut().enumerate() {
                let still = carried && words[col / WORD_BITS] >> (col % WORD_BITS) & 1 != 0;
                let kept = if still { *cell } else { NOT_REFINED };
                let coded = self.coded[base + col];
                *cell = if coded == COPIES_ONLY {
                    kept
                } else if self.copied[base + col] {
                    coded.max(kept)
                } else {
                    coded
                };
            }
        }
    }
}

#[cfg(test)]
mod tests;
