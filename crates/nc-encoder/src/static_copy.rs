//! The static copy (`decision.static_copy`): a superblock that is static
//! and already refined is coded as a zero-vector copy of its reference with
//! no work inside it: no partition plan, search, ranking, RD, residual or
//! sample read. Its decision is two stored lookups:
//!
//! 1. **Static:** the scene marks every 8x8 cell of it unchanged beyond the
//!    noise against the reference's source (pre-analysis' flag, the one
//!    `decision::is_static` reads).
//! 2. **Refined:** every cell of the reference picture was last *coded*
//!    (with a residual, or as intra) at a sample step at most
//!    `decision.static_copy` times this frame's step, and has only been
//!    copied unchanged since ([`StaticCopy`] keeps that step per cell, for
//!    the picture in each reference slot).
//!
//! The refined state is kept, never measured: a reference frame's state is
//! its reference's, updated from the blocks its kept coding coded
//! (`coded_blocks.rs`), and is stored for every slot its reconstruction
//! replaces. A cell is not refined (its step infinite) where:
//! - it was coded without a residual at a vector other than zero, or copied
//!   while its source changed (its reconstruction is not the source);
//! - the frame was coded where the copy is not offered (intra refresh,
//!   random decisions, spatial layers, repeat frames, a transplanted or
//!   replayed coding, a second reference) or with the parameter off: every
//!   cell of the slots it replaced.
//!
//! A key sets every cell to the key's frame step: a starved key is coarse,
//! so its area is not refined at a finer inter step and is coded normally
//! until a coding refines it (`crates/nc-cli/tests/static_recovery.rs`,
//! `static_copy_presets_recover`). A damaged area is likewise coded
//! normally: its last coding is what set its step.
//!
//! Approximate by design: the static flag is luma only and allows change
//! within the noise, so slow drift and chroma-only change under a copy are
//! not seen; a cell's step is its block's step (quantizer offsets
//! included) but a key's is the frame's; the block's own quantizer offset
//! in this frame (AQ, the reuse term) is not read. A superblock reaching
//! past the coded picture is never copied (no descent to the blocks
//! inside it).

use nc_analysis::link::{MAX_REFERENCE_SLOTS, ReferenceLink, SlotMask};
use nc_analysis::preanalysis::PreAnalysis;

use crate::coded_blocks::CodedBlock;
use crate::partition::Block;

/// log2 of a state cell's side: the pre-analysis 8x8 grid.
const CELL_LOG2: u8 = 3;

/// The step of a cell that is not refined: no frame's step reaches it.
const NOT_REFINED: f32 = f32::INFINITY;

/// What a finished frame did to the pictures the state is about.
#[derive(Debug, Clone, Copy)]
pub(crate) enum FrameOutcome<'a> {
    /// A key coded every cell at `step`.
    Key { step: f32 },
    /// An inter frame: `blocks` its kept coding, predicted from
    /// `reference`, its scene in `pre`.
    Inter {
        blocks: &'a [CodedBlock],
        reference: ReferenceLink,
        pre: Option<&'a PreAnalysis>,
    },
}

/// The refined state of each reference slot's picture and this coding's
/// offer.
#[derive(Debug, Default)]
pub(crate) struct StaticCopy {
    /// Cells per row and rows of the state.
    cols: usize,
    rows: usize,
    /// Per slot, per 8x8 cell (raster): the step its reconstruction was
    /// last coded at, [`NOT_REFINED`] where it is not refined.
    states: [Vec<f32>; MAX_REFERENCE_SLOTS],
    /// The slots whose state is known.
    known: SlotMask,
    /// This coding's reference slot and step limit: offered only while
    /// `Some`.
    offer: Option<(usize, f32)>,
    /// Whether this coding keeps the state (the parameter is on): its
    /// coded blocks are recorded for [`Self::observe`].
    keeping: bool,
    /// Whether this coding is one the copy may be offered in: what it
    /// codes updates the state; any other forgets the slots it replaces.
    offerable: bool,
    /// The superblock being coded, where it is a copy: its leaves are
    /// coded as copies.
    copying: Option<Block>,
}

impl StaticCopy {
    /// Start a coding at sample step `step`, `scale` the parameter
    /// (0 = off), predicting from `reference`: the copy is offered where
    /// `offered` (the caller's list of codings that walk their blocks
    /// otherwise) and that reference's state is known.
    pub fn begin_coding(&mut self, scale: f32, step: f32, reference: ReferenceLink, offered: bool) {
        self.copying = None;
        self.keeping = scale > 0.;
        self.offerable = offered;
        self.offer = (self.keeping && offered && self.known.contains(reference.slot))
            .then_some((reference.slot, step * scale));
    }

    /// Whether superblock `sb` (inside a `width` x `height` picture) is a
    /// copy: static in every cell of `pre` and refined within this coding's
    /// limit. Remembered for its leaves ([`Self::covers`]).
    #[inline]
    pub fn begin_superblock(
        &mut self,
        pre: Option<&PreAnalysis>,
        sb: &Block,
        (width, height): (usize, usize),
    ) -> bool {
        self.copying = None;
        let (Some((slot, limit)), Some(pre)) = (self.offer, pre) else {
            return false;
        };
        if !sb.is_inside(width, height) {
            return false;
        }
        let (col, row) = (sb.x >> CELL_LOG2, sb.y >> CELL_LOG2);
        let side = (sb.width() >> CELL_LOG2).max(1);
        let copy = pre.scene().all_static(col, row, side, side)
            && self.refined(slot, (col, row), side, limit);
        if copy {
            self.copying = Some(*sb);
        }
        copy
    }

    /// Whether leaf `node` lies in the superblock being copied.
    #[inline]
    pub fn covers(&self, node: &Block) -> bool {
        self.copying.is_some_and(|sb| sb.contains(node))
    }

    /// Whether this coding keeps the state, and so records the coded
    /// blocks it is written from.
    #[inline]
    pub fn keeps_state(&self) -> bool {
        self.keeping
    }

    /// Whether every cell of slot `slot`'s `side` x `side` square from
    /// (`col`, `row`) was last coded at a step within `limit`; a row run at
    /// a time, stopping at the first that is not.
    fn refined(&self, slot: usize, (col, row): (usize, usize), side: usize, limit: f32) -> bool {
        if col + side > self.cols || row + side > self.rows {
            return false;
        }
        let state = &self.states[slot];
        (row..row + side).all(|r| {
            let start = r * self.cols + col;
            state[start..start + side].iter().all(|&step| step <= limit)
        })
    }

    /// Update the state after a coded frame of a `width` x `height`
    /// picture whose reconstruction replaced `refresh` (none: a frame no
    /// later frame predicts from, which changes nothing here).
    pub fn observe(&mut self, outcome: FrameOutcome<'_>, refresh: SlotMask, size: (usize, usize)) {
        let Some(first) = (0..MAX_REFERENCE_SLOTS).find(|&slot| refresh.contains(slot)) else {
            return;
        };
        let trusted = match outcome {
            FrameOutcome::Key { .. } => self.keeping,
            FrameOutcome::Inter { .. } => self.keeping && self.offerable,
        };
        if !trusted {
            self.known.0 &= !refresh.0;
            return;
        }
        let (cols, rows) = (
            size.0.div_ceil(1 << CELL_LOG2),
            size.1.div_ceil(1 << CELL_LOG2),
        );
        if (cols, rows) != (self.cols, self.rows) {
            (self.cols, self.rows) = (cols, rows);
            self.known = SlotMask::NONE;
        }
        let mut state = std::mem::take(&mut self.states[first]);
        state.resize(cols * rows, NOT_REFINED);
        match outcome {
            FrameOutcome::Key { step } => state.fill(step),
            FrameOutcome::Inter {
                blocks,
                reference,
                pre,
            } => {
                // The reference's state, carried; unknown: nothing refined.
                if reference.slot == first {
                    if !self.known.contains(first) {
                        state.fill(NOT_REFINED);
                    }
                } else if self.known.contains(reference.slot) {
                    state.copy_from_slice(&self.states[reference.slot]);
                } else {
                    state.fill(NOT_REFINED);
                }
                if let Some(pre) = pre {
                    self.unrefine_changed(&mut state, pre);
                }
                for block in blocks.iter().filter(|block| !block.copy) {
                    self.observe_coded(&mut state, block);
                }
            }
        }
        for slot in (first + 1..MAX_REFERENCE_SLOTS).filter(|&slot| refresh.contains(slot)) {
            self.states[slot].clone_from(&state);
        }
        self.states[first] = state;
        self.known.0 |= refresh.0;
    }

    /// Every cell of `state` whose source changed beyond the noise is not
    /// refined: a copy there (the only block [`Self::observe_coded`] does
    /// not rewrite) holds an older picture than its source. One pass over
    /// the frame's flags, a row at a time, not a lookup per block.
    fn unrefine_changed(&self, state: &mut [f32], pre: &PreAnalysis) {
        let scene = pre.scene();
        for (row, cells) in state.chunks_exact_mut(self.cols).enumerate() {
            let mut flags = scene.static_row(row);
            for cell in cells {
                // A cell past the analysed grid counts as changed.
                if !flags.next().unwrap_or(false) {
                    *cell = NOT_REFINED;
                }
            }
        }
    }

    /// A block coded other than as a copy into `state`: coded with a
    /// residual (or intra), its cells are refined at its step; without one
    /// (a skip at another vector) not refined.
    #[inline]
    fn observe_coded(&self, state: &mut [f32], block: &CodedBlock) {
        let ((x, y), (width, height)) = (block.origin(), block.extent());
        let (col, row) = (x >> CELL_LOG2, y >> CELL_LOG2);
        let (cols, rows) = ((width >> CELL_LOG2).max(1), (height >> CELL_LOG2).max(1));
        let step = if block.carried.is_some_and(|carry| carry.share >= 1.) {
            NOT_REFINED
        } else {
            block.step as f32
        };
        let cols = cols.min(self.cols.saturating_sub(col));
        for r in row..(row + rows).min(self.rows) {
            let start = r * self.cols + col;
            state[start..start + cols].fill(step);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coded_blocks::{Carry, CarrySource};
    use nc_analysis::grid::Grid;
    use nc_analysis::preanalysis::BlockStats;

    const SIZE: (usize, usize) = (64, 64);
    const SLOT_0: ReferenceLink = ReferenceLink {
        slot: 0,
        distance: 1,
    };

    fn coded(origin: (usize, usize), side: usize, copy: bool, step: f64, share: f32) -> CodedBlock {
        let carry = Carry {
            mv: (0, 0),
            from: CarrySource::Primary,
            share,
        };
        CodedBlock::new(origin, (side, side), (copy, step), Some(carry))
    }

    fn keyed(step: f32) -> StaticCopy {
        let mut state = StaticCopy::default();
        state.begin_coding(1., step, SLOT_0, false);
        state.observe(FrameOutcome::Key { step }, SlotMask::only(0), SIZE);
        state
    }

    fn inter(
        state: &mut StaticCopy,
        blocks: &[CodedBlock],
        reference: ReferenceLink,
        refresh: SlotMask,
    ) {
        state.begin_coding(1., 1., reference, true);
        let outcome = FrameOutcome::Inter {
            blocks,
            reference,
            pre: None,
        };
        state.observe(outcome, refresh, SIZE);
    }

    #[test]
    fn a_key_refines_at_its_step_only() {
        let state = keyed(8.);
        assert!(state.refined(0, (0, 0), 8, 8.));
        assert!(
            !state.refined(0, (0, 0), 8, 7.9),
            "a starved key is coarser than a finer inter step"
        );
    }

    #[test]
    fn offered_only_on_a_known_reference_with_the_parameter_on() {
        let mut state = keyed(8.);
        state.begin_coding(0., 8., SLOT_0, true);
        assert!(state.offer.is_none());
        state.begin_coding(
            1.,
            8.,
            ReferenceLink {
                slot: 1,
                distance: 1,
            },
            true,
        );
        assert!(state.offer.is_none(), "slot 1's picture is unknown");
        state.begin_coding(1., 8., SLOT_0, false);
        assert!(state.offer.is_none());
        state.begin_coding(1., 8., SLOT_0, true);
        assert_eq!(state.offer, Some((0, 8.)));
    }

    #[test]
    fn a_skip_at_another_vector_unrefines_and_a_residual_refines() {
        let mut state = keyed(20.);
        let blocks = [
            coded((0, 0), 16, false, 10., 1.),
            coded((16, 0), 16, false, 10., 0.5),
        ];
        inter(&mut state, &blocks, SLOT_0, SlotMask::only(0));
        assert!(!state.refined(0, (0, 0), 2, f32::MAX));
        assert!(state.refined(0, (2, 0), 2, 10.));
        assert!(!state.refined(0, (2, 0), 2, 9.));
    }

    #[test]
    fn a_copy_of_changed_source_unrefines_and_of_static_source_keeps() {
        let mut state = keyed(8.);
        // An 8x8-cell picture whose left half is static, right half moved.
        let cells = (0..64)
            .map(|i| BlockStats::new(0, 0, Some(0), i % 8 < 4))
            .collect();
        let pre = PreAnalysis::from_blocks(Grid::from_cells(8, 8, cells), 0.);
        state.begin_coding(1., 1., SLOT_0, true);
        let copies = [coded((0, 0), 64, true, 8., 1.)];
        let outcome = FrameOutcome::Inter {
            blocks: &copies,
            reference: SLOT_0,
            pre: Some(&pre),
        };
        state.observe(outcome, SlotMask::only(0), SIZE);
        assert!(state.refined(0, (0, 0), 4, 8.));
        assert!(!state.refined(0, (4, 0), 1, f32::MAX));
    }

    #[test]
    fn each_slot_keeps_its_own_picture() {
        let mut state = keyed(8.);
        // A layer-1 frame predicts from slot 0 and replaces slot 1.
        inter(
            &mut state,
            &[coded((0, 0), 16, false, 30., 0.5)],
            SLOT_0,
            SlotMask::only(1),
        );
        assert!(state.refined(0, (0, 0), 8, 8.), "slot 0 is untouched");
        assert!(!state.refined(1, (0, 0), 2, 8.));
        assert!(
            state.refined(1, (2, 0), 2, 8.),
            "slot 1 carries slot 0's state"
        );
        // A non-reference frame changes nothing.
        inter(
            &mut state,
            &[coded((0, 0), 64, false, 30., 0.5)],
            SLOT_0,
            SlotMask::NONE,
        );
        assert!(state.refined(0, (0, 0), 8, 8.));
    }

    #[test]
    fn an_untrusted_coding_forgets_the_slots_it_replaces() {
        let mut state = keyed(8.);
        state.begin_coding(1., 8., SLOT_0, false);
        let outcome = FrameOutcome::Inter {
            blocks: &[],
            reference: SLOT_0,
            pre: None,
        };
        state.observe(outcome, SlotMask::only(0), SIZE);
        state.begin_coding(1., 8., SLOT_0, true);
        assert!(state.offer.is_none());
    }
}
