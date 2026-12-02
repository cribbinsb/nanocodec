//! Skip runs: the static background's fast path. On an inter frame of a
//! codec whose superblock is its smallest block (H.264 macroblocks), a
//! superblock the static skip would code as a zero-vector skip is not walked
//! as a leaf: it only extends a run, written when the next superblock is not
//! such a skip or the row ends ([`CodecBackend::code_skip_run`]), with its
//! reconstruction copied from the reference one sample row of the whole run
//! at a time ([`CodecBackend::copy_skip_run`]).
//!
//! Exact: a member is decided by the same static-skip test, offered under
//! the same conditions, as the leaf walk would decide it
//! (`static_skip.rs`, `inter_leaf.rs`), and gets the same syntax, the same
//! replay steps and the same reuse-term notes in the same order. Only the
//! work around the test goes: the leaf walk, the per-block coding call and
//! the per-block copy.
//!
//! On a frame nobody reads (`frame_reconstruction_unread`) a run's copy is
//! deferred: only a later superblock whose intra prediction may read a
//! member (its left, above-left, above and above-right neighbours, the H.264
//! §8.3 neighbourhood) copies it, just before it is coded, so every sample
//! intra prediction reads is the one coded.

use super::decision_replay::{Node, Step};
use super::{Encoder, FrameInputs};
use crate::backend::CodecBackend;
use crate::decision::{is_static, leaf_extent};
use crate::partition::Block;
use nc_common::{Picture, Source};

/// The superblocks of a row still to be written as skips: `count` of them,
/// from `start` rightwards.
#[derive(Debug, Default)]
pub(super) struct SkipRun {
    start: Option<Block>,
    count: usize,
}

impl SkipRun {
    fn push(&mut self, sb: Block) {
        if self.count == 0 {
            self.start = Some(sb);
        }
        self.count += 1;
    }
}

/// Skip runs' state over one coding: on an unread frame, which superblocks'
/// reconstruction is still to be copied.
#[derive(Debug)]
pub(super) struct SkipRuns {
    /// Superblock columns of the frame.
    columns: usize,
    /// Per superblock, raster order: a run member whose copy was deferred
    /// (unread frames only; empty otherwise).
    deferred: Vec<bool>,
}

impl SkipRuns {
    /// The raster index of superblock `sb`.
    fn unit(&self, sb: &Block) -> usize {
        (sb.y >> sb.log2_size()) * self.columns + (sb.x >> sb.log2_size())
    }
}

impl<B: CodecBackend> Encoder<B> {
    /// The skip runs of the coding about to start, or `None` where they do
    /// not apply: a key frame, a backend without them, a superblock larger
    /// than one leaf, or a frame whose leaves a tool decides otherwise or
    /// walks one by one (intra refresh, a second reference, labels, random
    /// decisions, spatial layers, the possible-intra map, repeat frames, a
    /// replayed or transplanted coding, a coding stopped halfway).
    pub(super) fn skip_runs(
        &self,
        inter: Option<&FrameInputs<'_>>,
        (sb_log2, columns, rows): (u8, usize, usize),
        (secondary, replays): (bool, bool),
    ) -> Option<SkipRuns> {
        let walked = self.window.is_some()
            || secondary
            || replays
            || self.random.is_some()
            || self.labels.is_some()
            || self.spatial.is_some()
            || self.intra_map.is_some()
            || self.transplant.is_some()
            || self.repeating;
        // A superblock no larger than the smallest block is always one leaf.
        let leaf = sb_log2 == self.backend.min_block_log2();
        if walked || inter.is_none() || !leaf || !self.backend.codes_skip_runs() {
            return None;
        }
        let deferred = if self.frame_reconstruction_unread {
            vec![false; columns * rows]
        } else {
            Vec::new()
        };
        Some(SkipRuns { columns, deferred })
    }

    /// Whether superblock `sb` joins `run`: coded at the frame quantizer
    /// (a finer block may well code a residual, as in the leaf walk), offered
    /// the static skip and accepted by the backend as a zero-vector skip.
    pub(super) fn joins_skip_run(
        &mut self,
        sb: &Block,
        frame: &FrameInputs<'_>,
        (source, reference): (&Source<'_>, &Picture),
        run: &SkipRun,
    ) -> bool {
        if self.leaf_qp_offset(sb) < 0 {
            return false;
        }
        let static_block = frame.pre.is_some_and(|pre| is_static::<B>(pre, sb));
        let Some(test) = self.static_skip_test(sb, frame, (source, reference), static_block) else {
            return false;
        };
        let joins = self
            .backend
            .joins_skip_run(sb, (source, reference), test, run.count);
        if joins {
            self.note_noise_skip(sb, test);
        }
        joins
    }

    /// Superblock `sb` joins `run`, its partition and decision recorded for
    /// a replayed re-code as the leaf walk records a static skip's.
    pub(super) fn extend_skip_run(&mut self, run: &mut SkipRun, sb: Block, unit: usize) {
        let node = Node::of(sb);
        self.replay.begin_superblock(unit);
        self.replay.push(Step::Partition { node, split: false });
        self.replay.push(Step::Decide { node });
        self.replay.end_superblock();
        run.push(sb);
    }

    /// Write `run` (if any) and copy its reconstruction, or defer the copy
    /// on an unread frame.
    pub(super) fn flush_skip_run(
        &mut self,
        runs: &mut SkipRuns,
        run: &mut SkipRun,
        (reference, recon): (&Picture, &mut Picture),
    ) {
        let count = std::mem::take(&mut run.count);
        let Some(start) = run.start.take().filter(|_| count > 0) else {
            return;
        };
        self.backend.code_skip_run(&start, count);
        if runs.deferred.is_empty() {
            self.backend.copy_skip_run(&start, count, reference, recon);
        } else {
            let first = runs.unit(&start);
            runs.deferred[first..first + count].fill(true);
        }
        let reuse_frame = self.reuse_frame.is_some();
        let step = self.sample_step(self.frame_quantizer);
        if let Some(term) = self.layer.reuse.as_mut().filter(|_| reuse_frame) {
            let extent = leaf_extent::<B>(&start);
            for i in 0..count {
                term.coded_block((start.x + i * extent.0, start.y), extent, (true, step));
            }
        }
    }

    /// Before superblock `sb` is walked: copy the deferred run members its
    /// intra prediction may read.
    pub(super) fn copy_deferred_neighbours(
        &self,
        runs: &mut SkipRuns,
        sb: &Block,
        (reference, recon): (&Picture, &mut Picture),
    ) {
        if runs.deferred.is_empty() {
            return;
        }
        let log2 = sb.log2_size();
        let (col, row) = (sb.x >> log2, sb.y >> log2);
        let left = col.checked_sub(1);
        let above = row.checked_sub(1);
        let right = Some(col + 1).filter(|&c| c < runs.columns);
        for (c, r) in [
            (left, Some(row)),
            (left, above),
            (Some(col), above),
            (right, above),
        ] {
            let (Some(c), Some(r)) = (c, r) else {
                continue;
            };
            let unit = r * runs.columns + c;
            if runs.deferred[unit] {
                runs.deferred[unit] = false;
                let member = Block::square(c << log2, r << log2, log2);
                self.backend.copy_skip_run(&member, 1, reference, recon);
            }
        }
    }
}
