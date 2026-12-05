//! The static copy (`decision.static_copy`): the partition search does not
//! go into a block whose every 16x16 unit is static and already refined; the
//! block is a zero-vector copy of its reference, with no planning, search,
//! ranking, RD, residual or sample read inside it. Anywhere else the search
//! runs exactly as without it (owner, 2026-12-05: "only the tree is culled
//! when the whole block is covered with static"): its whole-block
//! candidates, its split decision and its descent, meeting the same rule
//! again at each node it visits.
//!
//! Per frame, one pass builds a byte map of the 16x16 units that may be
//! copied, and a node's test reads its rows of it ([`StaticCopy::covers`]:
//! one byte for a 16x16, four rows of four for a 64x64); a unit is set
//! where:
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
//! changed beyond (1); a unit coded in pieces takes its coarsest piece. The
//! update runs on every coded reference frame, offered the copy or not; only
//! a coding whose blocks are not this layer's own record (spatial layers, a
//! transplant, a repeat frame) forgets the slots it replaces, and a key
//! resets them.
//!
//! No camera gate: the per-unit scene change against the reference's source
//! is the test. The frame's global-motion fit was one (translation under half
//! a sample, `noise_skip::camera_is_still`), but on a still laptop camera it
//! read a median 2.45 samples (p90 5.2; 56 of 59 frames over the bound, a
//! 720p video call), so it offered nothing there and, forgetting the state
//! on every frame it failed, kept the call from ever being refined.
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
/// The least share of a frame's units static for copy at which the copy
/// runs on it: below it the frame neither copies nor keeps the state (its
/// slots are forgotten, rebuilt by later codings once the scene is static
/// enough), so a frame with little static area pays only the frame-start
/// pass. Speed heuristic, set from the 720p profile (2026-12-05, fastest
/// rungs, `decision.static_copy_change` 2; static share at x2 from the
/// encoder's cell labels): a video call at 9 % and a drone at 17 % gained
/// under 1 % of instructions against a 0.1-0.24 M upkeep; a phone outdoors at
/// 21 % gained only on H.264 (-7.7 %; -0.3 to -1.9 % elsewhere); a phone
/// indoors at 74 % and a CCTV camera at 92 % gained 8-34 % on every codec.
/// Per frame (30 frames each): the drone's share is at most 0.29 and the call's
/// 0.12, the phone outdoors over 0.35 on about a sixth of its frames, the phone
/// indoors and the CCTV camera never under 0.68; 0.35 leaves those two whole
/// and turns the copy off on every frame of the first two.
const MIN_STATIC_SHARE: f32 = 0.35;

/// The share gate samples every this many unit rows ([`MIN_STATIC_SHARE`]).
const SHARE_SAMPLE_ROWS: usize = 4;

/// A unit set in a byte map.
const SET: u8 = u8::MAX;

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

/// What [`StaticCopy::begin_superblock`] found of the superblock being
/// coded.
#[derive(Debug, Clone, Copy)]
struct SuperblockVerdict {
    block: Block,
    copy: bool,
    any_set: bool,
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
    /// Whether this coding's blocks are the layer's own record, so it
    /// updates the state (the caller's list); otherwise it forgets the slots
    /// it replaces.
    pub recorded: bool,
}

/// The refined state of each reference slot's picture, and this coding's
/// maps.
#[derive(Debug, Default)]
pub(crate) struct StaticCopy {
    /// Units per row and rows.
    cols: usize,
    rows: usize,
    /// Per slot, per unit (raster): the step code of its last coding,
    /// [`NOT_REFINED`] where it is not refined.
    states: [Vec<u8>; MAX_REFERENCE_SLOTS],
    /// The slots whose state is known.
    known: SlotMask,
    /// This coding's units static for copy ([`SET`], else 0), per unit.
    still: Vec<u8>,
    /// This coding's units to copy (static and refined): [`SET`], else 0.
    copies: Vec<u8>,
    /// Whether any unit of `copies` is set: the test of every node of a
    /// frame without one is this one compare.
    any: bool,
    /// Whether this coding keeps the state (the parameter is on) and may
    /// update it (`CopyCoding::recorded`): otherwise it forgets the slots it
    /// replaces.
    trusted: bool,
    /// Whether the parameter is on: the coding's blocks are recorded.
    keeping: bool,
    /// The superblock being coded ([`Self::begin_superblock`]): whether
    /// it is a copy (its leaf of the same size, an H.264 macroblock, reads
    /// this instead of the map) and whether any unit of it is set (where
    /// none is, its plan's nodes are answered with one compare).
    superblock: Option<SuperblockVerdict>,
    /// Scratch of [`Self::build_maps`]: a row of the larger of each scene
    /// cell column's two cells.
    pair_max: Vec<u16>,
    /// A frame's coded map, per unit: the coarsest code of its pieces coded
    /// other than as a copy ([`COPIES_ONLY`] where none was).
    coded: Vec<u8>,
    /// A frame's map of units with a piece coded as a copy ([`SET`], else
    /// 0).
    copied: Vec<u8>,
}

impl StaticCopy {
    /// Start coding `coding` of a `width` x `height` picture whose scene is
    /// `pre`: the maps of the units static for copy and to copy.
    pub fn begin_coding(
        &mut self,
        coding: CopyCoding,
        pre: Option<&PreAnalysis>,
        size: (usize, usize),
    ) {
        self.keeping = coding.refined_scale > 0.;
        self.superblock = None;
        self.trusted = self.keeping && coding.recorded;
        self.any = false;
        self.resize(size);
        let changes = pre.and_then(|pre| pre.scene().changes());
        let (true, Some((changes, cell_cols, static_limit))) = (self.trusted, changes) else {
            self.trusted = false;
            return;
        };
        let change_limit = (static_limit as f32 * coding.change_scale) as u32;
        // Too little static area for the copy to pay: the frame is coded
        // without it, keeps no state and forgets its slots'. Judged on a
        // sample of unit rows first, so such a frame pays a quarter pass.
        if self.sampled_share((changes, cell_cols), change_limit) < MIN_STATIC_SHARE {
            self.trusted = false;
            return;
        }
        self.still.fill(0);
        self.copies.fill(0);
        let refined = (coding.offered && self.known.contains(coding.reference.slot))
            .then(|| step_code(coding.step * coding.refined_scale));
        self.build_maps(
            (changes, cell_cols),
            change_limit,
            refined,
            coding.reference.slot,
        );
    }

    /// The share of the units of every [`SHARE_SAMPLE_ROWS`]th unit row
    /// whose four cells' change is within `change_limit`.
    fn sampled_share(&mut self, (changes, cell_cols): (&[u16], usize), change_limit: u32) -> f32 {
        let limit = u16::try_from(change_limit).unwrap_or(u16::MAX);
        let cell_rows = changes.len() / cell_cols.max(1);
        let whole_cols = self.cols.min(cell_cols / 2);
        let (mut still, mut units) = (0usize, 0usize);
        for row in (0..self.rows.min(cell_rows / 2)).step_by(SHARE_SAMPLE_ROWS) {
            still += self.row_still(changes, cell_cols, row, whole_cols, limit, None);
            units += self.cols;
        }
        if units == 0 {
            0.
        } else {
            still as f32 / units as f32
        }
    }

    /// Unit row `row`'s units (`whole_cols` of them) whose four cells'
    /// change is within `limit`, counted and, with `out`, set in it.
    fn row_still(
        &mut self,
        changes: &[u16],
        cell_cols: usize,
        row: usize,
        whole_cols: usize,
        limit: u16,
        out: Option<&mut [u8]>,
    ) -> usize {
        let top = &changes[2 * row * cell_cols..][..2 * whole_cols];
        let bottom = &changes[(2 * row + 1) * cell_cols..][..2 * whole_cols];
        // Zipped passes, so each vectorises: the larger of each column's two
        // cells, then of each unit's two columns, against the limit.
        self.pair_max.resize(2 * whole_cols, 0);
        for ((max, &t), &b) in self.pair_max.iter_mut().zip(top).zip(bottom) {
            *max = t.max(b);
        }
        let pairs = self.pair_max.as_chunks::<2>().0;
        match out {
            Some(out) => {
                let mut count = 0;
                for (still, pair) in out.iter_mut().zip(pairs) {
                    *still = if pair[0].max(pair[1]) <= limit {
                        SET
                    } else {
                        0
                    };
                    count += usize::from(*still & 1);
                }
                count
            }
            None => pairs
                .iter()
                .filter(|pair| pair[0].max(pair[1]) <= limit)
                .count(),
        }
    }

    /// Set the units whose four cells' change is within `change_limit` in
    /// `still`, and of those the ones whose state in `slot` is within
    /// `refined` (a step code; `None`: the state is unknown) in `copies`:
    /// one zipped pass a unit row.
    fn build_maps(
        &mut self,
        (changes, cell_cols): (&[u16], usize),
        change_limit: u32,
        refined: Option<u8>,
        slot: usize,
    ) {
        let limit = u16::try_from(change_limit).unwrap_or(u16::MAX);
        let cell_rows = changes.len() / cell_cols.max(1);
        let whole_cols = self.cols.min(cell_cols / 2);
        let mut still = std::mem::take(&mut self.still);
        for row in 0..self.rows.min(cell_rows / 2) {
            let units = &mut still[row * self.cols..][..whole_cols];
            self.row_still(changes, cell_cols, row, whole_cols, limit, Some(units));
        }
        self.still = still;
        // An unknown state refines nothing: no unit is copied.
        if let Some(refined) = refined {
            let codes = &self.states[slot];
            let mut any = 0;
            for ((copy, &still), &code) in self.copies.iter_mut().zip(&self.still).zip(codes) {
                *copy = still & if code <= refined { SET } else { 0 };
                any |= *copy;
            }
            self.any = any != 0;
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
        self.still = vec![0; cols * rows];
        self.copies = vec![0; cols * rows];
        self.states = Default::default();
        self.known = SlotMask::NONE;
    }

    /// Whether superblock `sb`, about to be coded, is a copy
    /// ([`Self::covers`]), remembered for its leaves.
    #[inline(always)]
    #[allow(
        clippy::inline_always,
        reason = "asked of every superblock: out of line it cost ~7 instructions an H.264 \
                  macroblock with the parameter off (callgrind, frame_cost)"
    )]
    pub fn begin_superblock(&mut self, sb: &Block) -> bool {
        // A 16x16 superblock (an H.264 macroblock) is one unit: one read.
        let copy = self.any && self.node_set(sb);
        let any_set = copy || (self.any && sb.width() > 1 << UNIT_LOG2 && self.any_unit(sb));
        self.superblock = Some(SuperblockVerdict {
            block: *sb,
            copy,
            any_set,
        });
        copy
    }

    /// Whether block `node` is a copy: every unit it covers is set in this
    /// coding's map. Inlined at every caller: a frame with none set (the
    /// parameter off, a moving camera, nothing refined) answers with one
    /// compare and no call.
    #[inline(always)]
    #[allow(
        clippy::inline_always,
        reason = "asked of every plan node and leaf: out of line it cost 25-42 k instructions \
                  a 720p frame with the parameter off (callgrind, frame_cost, H.264 and VVC)"
    )]
    pub fn covers(&self, node: &Block) -> bool {
        if !self.any {
            return false;
        }
        // The superblock's own verdict, for its leaf of the same size (an
        // H.264 macroblock): one compare, the map is not read again.
        match self.superblock {
            Some(verdict) if verdict.block == *node => verdict.copy,
            Some(verdict) if !verdict.any_set && verdict.block.contains(node) => false,
            _ => self.node_set(node),
        }
    }

    /// Whether every unit of `node` is set: a 16x16 (every H.264 macroblock)
    /// is one byte read here; a larger node reads its rows out of line.
    #[inline(always)]
    #[allow(
        clippy::inline_always,
        reason = "a 16x16's byte: out of line it cost ~48 instructions an H.264 macroblock \
                  (173 k a 720p frame, callgrind, frame_cost)"
    )]
    fn node_set(&self, node: &Block) -> bool {
        if node.width() == 1 << UNIT_LOG2 && node.height() == 1 << UNIT_LOG2 {
            let (col, row) = (node.x >> UNIT_LOG2, node.y >> UNIT_LOG2);
            return col < self.cols && self.copies.get(row * self.cols + col) == Some(&SET);
        }
        self.map_covers(node)
    }

    /// Whether any unit of `sb` is set: its rows of the map.
    #[inline(never)]
    fn any_unit(&self, sb: &Block) -> bool {
        let (c0, r0) = (sb.x >> UNIT_LOG2, sb.y >> UNIT_LOG2);
        let c1 = (c0 + (sb.width() >> UNIT_LOG2).max(1)).min(self.cols);
        let r1 = (r0 + (sb.height() >> UNIT_LOG2).max(1)).min(self.rows);
        (r0..r1).any(|row| {
            self.copies[row * self.cols + c0.min(c1)..row * self.cols + c1].contains(&SET)
        })
    }

    /// Whether every unit of `node` is set: its rows of the map (one byte
    /// for a 16x16).
    #[inline(never)]
    fn map_covers(&self, node: &Block) -> bool {
        let (c0, r0) = (node.x >> UNIT_LOG2, node.y >> UNIT_LOG2);
        let (cols, rows) = (node.width() >> UNIT_LOG2, node.height() >> UNIT_LOG2);
        if cols == 0 || rows == 0 || c0 + cols > self.cols || r0 + rows > self.rows {
            return false;
        }
        (r0..r0 + rows).all(|row| {
            let start = row * self.cols + c0;
            self.copies[start..start + cols]
                .iter()
                .all(|&unit| unit == SET)
        })
    }

    /// Whether this coding keeps the state, and so records the coded
    /// blocks it is written from (not a key, which sets every unit, nor a
    /// frame the share gate leaves without the copy).
    #[inline]
    pub fn keeps_state(&self) -> bool {
        self.trusted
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
        self.copied.resize(self.cols * self.rows, 0);
        let unit = 1usize << UNIT_LOG2;
        // A frame's blocks share few steps: the code (a logarithm) is taken
        // once per step change, not per block.
        // Compared by their bits: the same step is the same value.
        let mut last = (f64::NAN.to_bits(), NOT_REFINED);
        for block in blocks {
            let ((x, y), (width, height)) = (block.origin(), block.extent());
            let whole = width >= unit && height >= unit;
            if whole && block.copy {
                continue;
            }
            let code = if block.carried.is_some_and(|carry| carry.share >= 1.) {
                NOT_REFINED
            } else {
                if block.step.to_bits() != last.0 {
                    last = (block.step.to_bits(), step_code(block.step as f32));
                }
                last.1
            };
            let (c0, r0) = (x >> UNIT_LOG2, y >> UNIT_LOG2);
            if width == unit && height == unit {
                // One unit (every H.264 macroblock): one store.
                self.coded[r0 * self.cols + c0] = code;
                continue;
            }
            let c1 = ((x + width - 1) >> UNIT_LOG2).min(self.cols - 1) + 1;
            let r1 = ((y + height - 1) >> UNIT_LOG2).min(self.rows - 1) + 1;
            for row in r0..r1 {
                let units = row * self.cols + c0..row * self.cols + c1;
                if whole {
                    self.coded[units].fill(code);
                } else if block.copy {
                    self.copied[units].fill(SET);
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
        let carried = if carried { SET } else { 0 };
        let maps = self.still.iter().zip(&self.coded).zip(&self.copied);
        for (cell, ((&still, &coded), &copied)) in state.iter_mut().zip(maps) {
            // NOT_REFINED is all ones: or-ing the inverted mask unrefines.
            let kept = *cell | !(still & carried);
            // Without branches, so the pass vectorises: `only` selects
            // `kept`, `copied` the coarser of the coded pieces and `kept`.
            let only = if coded == COPIES_ONLY { SET } else { 0 };
            let pieces = (coded.max(kept) & copied) | (coded & !copied);
            *cell = (kept & only) | (pieces & !only);
        }
    }
}

#[cfg(test)]
mod tests;
