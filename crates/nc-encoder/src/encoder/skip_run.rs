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
//! On a disposable frame (no slot keeps it), `decision.skip_run_disposable_scale`
//! admits a superblock without the test, from zero-vector SADs against the reference's reconstruction (the
//! analysis' own where it measured that picture, else measured here): every
//! 8x8 luma SAD and each
//! chroma block's SAD within that multiple of the backend's per-8x8 bounds
//! (`CodecBackend::skip_run_bounds`). Approximate, so not exact: nothing
//! predicts from such a frame, so a skip that should have coded a residual
//! costs that frame's quality only. A superblock it does not admit is
//! offered the exact test.
//!
//! On a frame nobody reads (`frame_reconstruction_unread`) a run's copy is
//! deferred, and then only the samples a later superblock's intra prediction
//! may read are copied, just before that superblock is coded (H.264 §8.3:
//! luma 16x16, 8x8 and 4x4 with their above-right samples, and chroma): the
//! right column of its left neighbour, the bottom row of the ones above and
//! above-right, the bottom-right corner of the one above-left. Nothing else
//! reads such a frame: it is not deblocked and its error is not measured.

use super::decision_replay::{Node, Step};
use super::{Encoder, FrameInputs};
use crate::backend::CodecBackend;
use crate::decision::{PRE_ANALYSIS_BLOCK_LOG2, is_static, leaf_extent};
use crate::partition::Block;
use nc_common::{Picture, PlaneIndex, Source};
use nc_dsp::BlockSize;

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
    /// The approximate admission's `[luma, chroma]` 8x8 SAD bounds, on
    /// disposable frames where it is on.
    approximate: Option<[u32; 2]>,
    /// Superblock columns of the frame.
    columns: usize,
    /// Per superblock, raster order: the edges of a run member whose copy
    /// was deferred that are still to be copied ([`Edge`] bits; unread
    /// frames only, empty otherwise).
    deferred: Vec<u8>,
}

/// The part of a deferred run member a neighbour's intra prediction reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edge {
    /// Its right column: read by the superblock right of it.
    Right = 0b001,
    /// Its bottom row: read by the superblocks below and below-left of it.
    Bottom = 0b010,
    /// Its bottom-right sample: read by the superblock below-right of it.
    Corner = 0b100,
}

impl Edge {
    /// Every edge of a member nothing has copied yet.
    const ALL: u8 = Self::Right as u8 | Self::Bottom as u8 | Self::Corner as u8;

    /// The pending bits copying this edge settles: the corner lies in both
    /// lines.
    fn settles(self) -> u8 {
        self as u8 | Self::Corner as u8
    }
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
    /// decisions, spatial layers, repeat frames, a
    /// replayed or transplanted coding, a coding stopped halfway).
    pub(super) fn skip_runs(
        &self,
        inter: Option<&FrameInputs<'_>>,
        (sb_log2, columns, rows): (u8, usize, usize),
        (secondary, replays, disposable): (bool, bool, bool),
    ) -> Option<SkipRuns> {
        let walked = self.window.is_some()
            || secondary
            || replays
            || self.random.is_some()
            || self.labels.is_some()
            || self.spatial.is_some()
            || self.transplant.is_some()
            || self.repeating;
        // A superblock no larger than the smallest block is always one leaf.
        let leaf = sb_log2 == self.backend.min_block_log2();
        inter?;
        if walked || !leaf || !self.backend.codes_skip_runs() {
            return None;
        }
        let scale = self.frame_decision_params.skip_run_disposable_scale;
        let approximate = (disposable && scale > 0.)
            .then(|| self.backend.skip_run_bounds())
            .flatten()
            .map(|bounds| bounds.map(|bound| (bound as f32 * scale) as u32));
        let deferred = if self.frame_reconstruction_unread {
            vec![0; columns * rows]
        } else {
            Vec::new()
        };
        Some(SkipRuns {
            approximate,
            columns,
            deferred,
        })
    }

    /// Whether superblock `sb` joins `run`: coded at the frame quantizer
    /// (a finer block may well code a residual, as in the leaf walk), with a
    /// zero skip vector, and admitted by the analysis on a disposable frame
    /// or else offered the static skip and accepted by the backend.
    pub(super) fn joins_skip_run(
        &mut self,
        sb: &Block,
        frame: &FrameInputs<'_>,
        (source, reference): (&Source<'_>, &Picture),
        (runs, run): (&SkipRuns, &SkipRun),
    ) -> bool {
        if self.leaf_qp_offset(sb) < 0 {
            return false;
        }
        if let Some(bounds) = runs.approximate
            && self.backend.zero_skip_vector(sb, run.count)
            && self.analysis_admits(sb, frame, (source, reference), bounds)
        {
            return true;
        }
        let static_block = frame.pre.is_some_and(|pre| is_static::<B>(pre, sb));
        let offer = (static_block, run.count);
        let Some(test) = self.static_skip_test(sb, frame, (source, reference), offer) else {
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

    /// Whether the analysis admits `sb` to an approximate run: every 8x8
    /// pre-analysis zero-vector SAD against the reference's reconstruction
    /// within `bounds[0]`, and the co-located chroma blocks' SADs (measured
    /// here: pre-analysis is luma only) within `bounds[1]`.
    fn analysis_admits(
        &self,
        sb: &Block,
        frame: &FrameInputs<'_>,
        (source, reference): (&Source<'_>, &Picture),
        [luma_bound, chroma_bound]: [u32; 2],
    ) -> bool {
        let luma_within = if frame.on_reference {
            frame.pre.is_some_and(|pre| {
                let cells = 1usize << (sb.log2_size() - PRE_ANALYSIS_BLOCK_LOG2);
                let (col0, row0) = (
                    sb.x >> PRE_ANALYSIS_BLOCK_LOG2,
                    sb.y >> PRE_ANALYSIS_BLOCK_LOG2,
                );
                (row0..row0 + cells).all(|row| {
                    (col0..col0 + cells).all(|col| {
                        pre.blocks
                            .try_get(col as isize, row as isize)
                            .and_then(nc_dsp::AnalysisBlock::sad_prev)
                            .is_some_and(|sad| u32::from(sad) <= luma_bound)
                    })
                })
            })
        } else {
            self.luma_quadrant_sads(sb, (source, reference))
                .is_some_and(|sads| sads.iter().all(|&sad| sad <= luma_bound))
        };
        luma_within
            && [PlaneIndex::U, PlaneIndex::V].into_iter().all(|plane| {
                self.chroma_sad(sb, plane, (source, reference))
                    .is_some_and(|sad| sad <= chroma_bound)
            })
    }

    /// The zero-vector SADs of `sb`'s four 8x8 luma quadrants against the
    /// reference (the analysis measured another picture), if `sb` is a
    /// 16x16 block inside it.
    fn luma_quadrant_sads(
        &self,
        sb: &Block,
        (source, reference): (&Source<'_>, &Picture),
    ) -> Option<[u32; 4]> {
        const SIDE: usize = 16;
        if sb.width() != SIDE {
            return None;
        }
        let from =
            reference
                .plane(PlaneIndex::Y)
                .region(sb.x as isize, sb.y as isize, SIDE, SIDE)?;
        let block = source.plane(PlaneIndex::Y).block(sb.x, sb.y, SIDE, SIDE);
        let quads = self.dsp.sad_quads_16x16(&block, &from);
        Some(quads.map(|q| q.iter().map(|&sad| u32::from(sad)).sum()))
    }

    /// The zero-vector SAD of `sb`'s co-located block in chroma `plane`, if
    /// it is one 8x8 block (4:2:0 macroblocks) inside both pictures.
    fn chroma_sad(
        &self,
        sb: &Block,
        plane: PlaneIndex,
        (source, reference): (&Source<'_>, &Picture),
    ) -> Option<u32> {
        let luma_width = reference.plane(PlaneIndex::Y).width();
        let chroma = reference.plane(plane);
        let shift = (luma_width / chroma.width()).trailing_zeros();
        let (x, y, side) = (sb.x >> shift, sb.y >> shift, sb.width() >> shift);
        let size = BlockSize::new(side, side)?;
        let from = chroma.region(x as isize, y as isize, side, side)?;
        let block = source.plane(plane).block(x, y, side, side);
        Some(self.dsp.sad(size, &block, &from))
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
            runs.deferred[first..first + count].fill(Edge::ALL);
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

    /// Before superblock `sb` is walked: copy the edges of the deferred run
    /// members its intra prediction may read.
    pub(super) fn copy_deferred_neighbours(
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
        for (c, r, edge) in [
            (left, Some(row), Edge::Right),
            (left, above, Edge::Corner),
            (Some(col), above, Edge::Bottom),
            (right, above, Edge::Bottom),
        ] {
            let (Some(c), Some(r)) = (c, r) else {
                continue;
            };
            let unit = r * runs.columns + c;
            if runs.deferred[unit] & edge as u8 != 0 {
                runs.deferred[unit] &= !edge.settles();
                let member = Block::square(c << log2, r << log2, log2);
                copy_edge(&member, edge, reference, recon);
            }
        }
    }
}

/// Copy `edge` of `member` from `reference`'s co-located samples into
/// `recon`, in every plane (4:2:0): what a zero-vector skip's
/// reconstruction holds there.
fn copy_edge(member: &Block, edge: Edge, reference: &Picture, recon: &mut Picture) {
    for plane in PlaneIndex::ALL {
        let shift = usize::from(plane != PlaneIndex::Y);
        let (x, y) = (member.x >> shift, member.y >> shift);
        let side = member.width() >> shift;
        let (last_x, last_y) = (x + side - 1, y + side - 1);
        let from = reference.plane(plane).view();
        let mut to = recon.plane_mut(plane).view_mut();
        match edge {
            Edge::Bottom => {
                to.row_mut(last_y)[x..=last_x].copy_from_slice(&from.row(last_y)[x..=last_x]);
            }
            Edge::Right => {
                for r in y..=last_y {
                    to.row_mut(r)[last_x] = from.row(r)[last_x];
                }
            }
            Edge::Corner => to.row_mut(last_y)[last_x] = from.row(last_y)[last_x],
        }
    }
}
