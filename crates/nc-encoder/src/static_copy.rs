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
//! where each of its four 8x8 cells is:
//!
//! 1. **Static:** its scene change against the reference's source within
//!    the frame's static limit (the shared static flag's test,
//!    `scene_change::static_level_limit`; read here from the stored change
//!    and limit, so a row is one zipped pass, not four flag lookups a unit);
//! 2. **Refined:** its zero-vector luma SAD against the reference's
//!    RECONSTRUCTION within the shared refined rule (`nc_analysis::refined`:
//!    its step, luma and noise terms) read at `decision.static_copy` times
//!    this frame's step, without the rule's signed-drift term (the change
//!    against the reconstruction is not stored: measuring it would read the
//!    reference again; the SAD bounds it).
//!
//! Both are the pre-analysis' own measurements of this frame, made before
//! it is coded (full-resolution 8x8 SADs, `PrePass::run_to`): the map costs
//! no sample read and keeps no state. The refined test is the one that
//! bounds the copy's error: a frame-to-frame static test alone admitted
//! slow drift (H.264 veryfast `external_uvg_volleyball_720p`, 800 kbps, an
//! earlier form that kept each unit's last coded step instead, a0f68fed5:
//! the source moved a median 0.33 a sample a frame but 1.38 (p90 5.21)
//! since a copy run began, the copies' error followed it, and luma PSNR fell
//! 1.3 dB at equal bytes). A coarse or stale reference shows in the same SAD,
//! so no record of how each unit was coded is needed.
//!
//! The SAD is measured against the slot the analysis read; a coding that
//! predicts from another (`FrameInputs::on_reference` false) copies nothing.
//! A block reaching past the coded picture is never a copy.

use nc_analysis::preanalysis::PreAnalysis;
use nc_analysis::{RefinedRow, Residual};

use crate::partition::Block;

/// log2 of a unit's side (16x16 luma samples).
const UNIT_LOG2: u8 = 4;
/// The least share of a frame's units static for copy at which the copy
/// runs on it: below it the frame pays only a sampled pass. Speed
/// heuristic, set from the 720p profile (2026-12-05, fastest rungs,
/// measured with a static test at twice the limit; share at that test from
/// the encoder's cell labels): a video call at 9 % and a drone at 17 %
/// gained under 1 % of instructions; a phone outdoors at 21 % gained only on
/// H.264 (-7.7 %; -0.3 to -1.9 % elsewhere); a phone indoors at 74 % and a
/// CCTV camera at 92 % gained 8-34 % on every codec. Per frame (30 frames
/// each): the drone's share is at most 0.29 and the call's 0.12, the phone
/// outdoors over 0.35 on about a sixth of its frames, the phone indoors and
/// the CCTV camera never under 0.68; 0.35 leaves those two whole and turns
/// the copy off on every frame of the first two.
const MIN_STATIC_SHARE: f32 = 0.35;

/// The share gate samples every this many unit rows ([`MIN_STATIC_SHARE`]).
const SHARE_SAMPLE_ROWS: usize = 4;

/// A unit set in a byte map.
const SET: u8 = u8::MAX;

/// 8x8 cells a [`RefinedRow::word`] tests.
const CELLS_PER_WORD: usize = u64::BITS as usize;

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
    /// `decision.static_copy`: the multiple of the coding's step the
    /// refined rule is read at; 0 = off.
    pub step_scale: f32,
    /// The coding's sample step.
    pub step: f32,
    /// Whether the copy may be offered here (the caller's list, which
    /// includes that the analysis measured the reference it predicts from).
    pub offered: bool,
}

/// This coding's map of the units to copy.
#[derive(Debug, Default)]
pub(crate) struct StaticCopy {
    /// Units per row and rows.
    cols: usize,
    rows: usize,
    /// This coding's units to copy: [`SET`], else 0.
    copies: Vec<u8>,
    /// Whether any unit of `copies` is set: the test of every node of a
    /// frame without one is this one compare.
    any: bool,
    /// The superblock being coded ([`Self::begin_superblock`]): whether
    /// it is a copy (its leaf of the same size, an H.264 macroblock, reads
    /// this instead of the map) and whether any unit of it is set (where
    /// none is, its plan's nodes are answered with one compare).
    superblock: Option<SuperblockVerdict>,
    /// Scratch of the row passes: a row of the larger of each scene cell
    /// column's two cells.
    pair_max: Vec<u16>,
    /// Scratch of [`Self::build_map`]: a unit row's two cell rows' refined
    /// words, and-ed.
    refined: Vec<u64>,
}

impl StaticCopy {
    /// Start coding `coding` of a `width` x `height` picture whose
    /// pre-analysis is `pre`: the map of the units to copy.
    pub fn begin_coding(
        &mut self,
        coding: CopyCoding,
        pre: Option<&PreAnalysis>,
        size: (usize, usize),
    ) {
        self.superblock = None;
        self.any = false;
        if coding.step_scale <= 0. || !coding.offered {
            return;
        }
        let Some(pre) = pre else {
            return;
        };
        let Some((changes, cell_cols, static_limit)) = pre.scene().changes() else {
            return;
        };
        self.resize(size);
        let scene = (
            changes,
            cell_cols,
            u16::try_from(static_limit).unwrap_or(u16::MAX),
        );
        // Too little static area for the copy to pay: the frame is coded
        // without it. Judged on a sample of unit rows first, so such a frame
        // pays a quarter pass.
        if self.sampled_share(scene) < MIN_STATIC_SHARE {
            return;
        }
        let residual = pre.residual();
        let limit = residual
            .refined_limit_at(coding.step * coding.step_scale)
            .without_drift();
        self.build_map(scene, residual, limit);
    }

    /// The share of the units of every [`SHARE_SAMPLE_ROWS`]th unit row
    /// whose four cells' change is within the static limit.
    fn sampled_share(&mut self, (changes, cell_cols, limit): (&[u16], usize, u16)) -> f32 {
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

    /// Set the units whose four cells are static (`scene`) and refined at
    /// `limit` (`residual`'s SADs): per unit row, the static pass, then the
    /// two cell rows' refined words and-ed, a unit's two bits read from them.
    fn build_map(
        &mut self,
        (changes, cell_cols, static_limit): (&[u16], usize, u16),
        residual: Residual<'_>,
        limit: nc_analysis::refined::RefinedLimit,
    ) {
        let cell_rows = changes.len() / cell_cols.max(1);
        let whole_cols = self.cols.min(cell_cols / 2);
        let cells = residual.refined_cells(limit);
        let words = (2 * whole_cols).div_ceil(CELLS_PER_WORD);
        let mut copies = std::mem::take(&mut self.copies);
        copies.fill(0);
        let mut any = 0;
        for row in 0..self.rows.min(cell_rows / 2) {
            let units = &mut copies[row * self.cols..][..whole_cols];
            if self.row_still(
                changes,
                cell_cols,
                row,
                whole_cols,
                static_limit,
                Some(units),
            ) == 0
            {
                continue;
            }
            let (top, bottom) = (cells.row(2 * row), cells.row(2 * row + 1));
            self.refined.clear();
            self.refined
                .extend((0..words).map(|word| both_rows(&top, &bottom, word)));
            for (col, unit) in units.iter_mut().enumerate() {
                let cell = 2 * col;
                let pair = self.refined[cell / CELLS_PER_WORD] >> (cell % CELLS_PER_WORD);
                // A unit's two cells are adjacent bits of one word (64 is
                // even): both set, or not refined.
                *unit &= if pair & 3 == 3 { SET } else { 0 };
                any |= *unit;
            }
        }
        self.copies = copies;
        self.any = any != 0;
    }

    /// Size the map for a `width` x `height` picture.
    fn resize(&mut self, (width, height): (usize, usize)) {
        let (cols, rows) = (
            width.div_ceil(1 << UNIT_LOG2),
            height.div_ceil(1 << UNIT_LOG2),
        );
        if (cols, rows) == (self.cols, self.rows) {
            return;
        }
        (self.cols, self.rows) = (cols, rows);
        self.copies = vec![0; cols * rows];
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
}

/// The refined test of cells `64 * word` to `64 * word + 63` of two cell
/// rows, and-ed: a bit is set where the cell of both rows is refined.
fn both_rows(top: &RefinedRow<'_>, bottom: &RefinedRow<'_>, word: usize) -> u64 {
    top.word(word) & bottom.word(word)
}

#[cfg(test)]
mod tests;
