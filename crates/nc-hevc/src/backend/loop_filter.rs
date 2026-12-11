//! HEVC's in-loop filtering behind coding (the engine's
//! [`nc_encoder::RowFilter`]): each CTB row is deblocked once the row
//! below it is coded, and its SAO decided and applied one and two rows
//! later, while the rows are still in cache.
//!
//! Lag 1: intra prediction of a CTB row reads the unfiltered last line of
//! the row above, which that row's deblocking changes, so a row is
//! deblocked only once the row below is coded.
//!
//! SAO runs two rows behind deblocking's latest row, so no line buffer is
//! needed beyond SAO's own (`sao::RowApply`):
//! - deblocking row `r` changes the last three lines of row `r - 1` and
//!   reads its last four before SAO (HEVC §8.7.2), so row `r - 1` is
//!   decided only after row `r` is deblocked;
//! - a row's SAO statistics read the deblocked, pre-SAO last line of the
//!   row above (§8.7.3.1), so row `r - 1` is decided before row `r - 2` is
//!   applied.
//!
//! The decisions are the whole-picture decision's, made row by row
//! (`nc_encoder::sao::RowDecision`): the slice-level choices (search or
//! reuse, λ, the components) are made at the first row, the per-CTB skips
//! from each row's coded CUs, and the picture-level bookkeeping (the types
//! kept for reuse, the outcome tracker) after the last row. Streams are
//! identical to filtering the whole picture after its last block.

use nc_common::{Picture, SourceFetch};
use nc_encoder::sao::RowDecision;
use nc_encoder::{CodecBackend, RowFilter};

use super::HevcBackend;
use crate::deblock::{self, Strength, deblock_ctb_row};
use crate::headers::LOG2_CTB;
use crate::sao::{self, Candidates, SaoModels};

/// CTB rows the SAO filter runs behind the row being deblocked.
const SAO_ROWS_BEHIND: usize = 2;
/// The row filter's lag: one CTB row (the module doc).
const LAG: usize = 1;

/// One picture's SAO in progress: decided rows and the per-CTB skips
/// gathered for the picture's bookkeeping.
#[derive(Debug)]
pub(super) struct SaoRows {
    decision: RowDecision<SaoModels>,
    /// The picture searches its types (else it reuses `sao_classes`).
    search: bool,
    /// CTBs that skip their statistics, rows decided so far.
    skipped: Option<Vec<bool>>,
    /// Each CTB's share of skipped area, rows decided so far.
    skip_shares: Vec<f32>,
}

impl HevcBackend {
    /// The row filter: lag 1, and borders final above the rows SAO has
    /// still to filter (deblocking's reach without SAO). Random syntax
    /// decides its SAO over the whole picture after its last row, so no
    /// row is final before then.
    pub(super) fn loop_filter_rows(&self) -> RowFilter {
        let reach_above = if self.random.is_some() {
            usize::MAX
        } else if self.sao_components.luma || self.sao_components.chroma {
            SAO_ROWS_BEHIND << LOG2_CTB
        } else {
            deblock::REACH_ABOVE
        };
        RowFilter {
            lag: LAG,
            reach_above,
        }
    }

    /// Filter behind coding at CTB row `row` (the module doc): deblock
    /// it, decide the SAO of the row above and apply the SAO of the row
    /// above that; after the last row, finish the picture.
    pub(super) fn filter_ctb_row(
        &mut self,
        source: &mut SourceFetch<'_>,
        recon: &mut Picture,
        row: usize,
    ) {
        if !self.filtered_picture_unread() {
            self.deblock_row(recon, row);
        }
        let last = row + 1 == recon.height().div_ceil(1 << LOG2_CTB);
        if self.random.is_some() {
            if last {
                self.random_sao(recon);
            }
            return;
        }
        if !(self.sao_components.luma || self.sao_components.chroma) {
            return;
        }
        if row == 0 {
            // A new coding of the picture (a re-coded frame codes every
            // block again) starts a new decision.
            self.sao_rows = Some(self.begin_sao_rows(recon));
            self.sao_filter.begin_picture();
        }
        if row >= 1 {
            self.decide_sao_row(source, recon, row - 1);
        }
        if row >= SAO_ROWS_BEHIND {
            self.apply_sao_row(recon, row - SAO_ROWS_BEHIND);
        }
        if last {
            self.decide_sao_row(source, recon, row);
            for pending in row.saturating_sub(SAO_ROWS_BEHIND - 1)..=row {
                self.apply_sao_row(recon, pending);
            }
            self.finish_sao();
        }
    }

    /// Whether nothing reads this picture's deblocked samples: nothing reads
    /// the picture, and its SAO decides every CTB off without statistics
    /// (the usage gate skips every unit: a disposable frame,
    /// `Encoder::apply_filter_effort`). The slice header's deblocking is
    /// signalled as before; a decoder deblocks from it, and only the
    /// encoder's unread copy stays unfiltered.
    fn filtered_picture_unread(&self) -> bool {
        !self.picture_use.read
            && self.random.is_none()
            && self.slice.is_inter()
            && self.sao_usage.is_some_and(|gate| gate.skips_every_unit())
    }

    fn deblock_row(&self, recon: &mut Picture, row: usize) {
        if let Some((beta_offset_div2, tc_offset_div2)) =
            self.deblocking.offsets_div2(self.info.deblock_offsets_div2)
        {
            let strength = Strength {
                chroma_qp_offset: self.info.chroma_qp_offset,
                beta_offset_div2,
                tc_offset_div2,
            };
            deblock_ctb_row(&self.dsp, recon, &self.grid, &strength, row);
        }
    }

    /// The picture's SAO before its first row: its λs, context models and
    /// whether it searches. SAO types are searched on key frames and every
    /// `hevc.sao_search_interval`-th frame, and reused (offsets
    /// re-derived) in between.
    fn begin_sao_rows(&self, recon: &Picture) -> SaoRows {
        let lambda = f64::from(self.lambda());
        let settings = sao::settings(
            [lambda, lambda * self.chroma_lambda_ratio()],
            self.sao_components,
        );
        let models = SaoModels::for_slice(self.slice, self.qp);
        let search = self.slice == crate::contexts::SliceKind::Intra
            || u64::from(self.poc).is_multiple_of(self.sao_components.search.interval)
            || self.sao_classes.is_empty();
        let predicted = self.slice.is_inter();
        let ctbs = recon.width().div_ceil(1 << LOG2_CTB) * recon.height().div_ceil(1 << LOG2_CTB);
        SaoRows {
            decision: RowDecision::new(settings, recon, models),
            search,
            skipped: predicted.then(|| Vec::with_capacity(ctbs)),
            skip_shares: Vec::with_capacity(ctbs),
        }
    }

    /// Decide CTB row `row`'s SAO: on P pictures its CTBs whose CUs are all
    /// skipped, or that the usage gate skips, are off without statistics.
    ///
    /// The all-skip CTBs copy already filtered reference samples and rarely
    /// take SAO, whose decision is 6-7 % of the encode (callgrind, crowd /
    /// static 720p). Measured when it became the Default's (2026-11-21):
    /// fixed QP (24 clips) J +0.0 [-0.2, +0.2]; whole encode Zen 5 -2.15 %,
    /// Graviton3 -1.62 %, Graviton4 -1.80 %; nceval.train (k 0.1) L3 (n 108)
    /// -0.20 % [-0.39, -0.01] BETTER (docs/analysis/unused-tools-2026-11-21.md).
    /// On at every rung since; the switch (`hevc.sao_skip_unchanged`) went
    /// with the full review (2026-12-02).
    fn decide_sao_row(&mut self, source: &mut SourceFetch<'_>, recon: &Picture, row: usize) {
        let predicted = self.slice.is_inter();
        let counts: Vec<(usize, usize)> = self.grid.ctb_row_skip_counts(row).collect();
        let shares: Vec<f32> = counts
            .iter()
            .map(|&(skipped, cells)| skipped as f32 / cells.max(1) as f32)
            .collect();
        let rows = self.sao_rows.as_mut().expect("SAO rows begun at row 0");
        let cols = shares.len();
        let usage = self.sao_usage.filter(|_| predicted).map(|gate| {
            (shares.iter().enumerate())
                .map(|(col, &share)| gate.skips(row * cols + col, share))
                .collect()
        });
        let own = predicted.then(|| {
            (counts.iter())
                .map(|&(skipped, cells)| skipped == cells)
                .collect()
        });
        let skipped = nc_encoder::merge_skips(own, usage);
        let candidates = if rows.search {
            Candidates::Search
        } else {
            Candidates::Reuse(&self.sao_classes)
        };
        let source = source.fetch_rows(nc_encoder::sao::row_source_lines(row, 1 << LOG2_CTB));
        rows.decision
            .decide_row(&self.dsp, (&source, recon), candidates, skipped.as_deref());
        if let (Some(all), Some(row_skipped)) = (rows.skipped.as_mut(), skipped) {
            all.extend(row_skipped);
        }
        rows.skip_shares.extend(shares);
    }

    /// Apply the decided SAO of CTB row `row`, unless nothing reads the
    /// picture: the decisions read only deblocked, pre-SAO samples (the
    /// module doc), so leaving the offsets out of an unread picture changes
    /// no syntax; a decoder still applies them.
    fn apply_sao_row(&mut self, recon: &mut Picture, row: usize) {
        if !self.picture_use.read {
            return;
        }
        let rows = self.sao_rows.as_ref().expect("SAO rows begun at row 0");
        (self.sao_filter).apply(&self.dsp, recon, rows.decision.decided(), row);
    }

    /// After the last row: keep a searched picture's types for reuse and
    /// record the outcome of its search.
    fn finish_sao(&mut self) {
        let SaoRows {
            decision,
            search,
            skipped,
            skip_shares,
            ..
        } = self.sao_rows.take().expect("SAO rows begun at row 0");
        let decision = decision.finish();
        if search && self.sao_components.search.interval > 1 {
            // A skipped CTB's "off" says nothing about its types: keep the
            // last search's until the CTB is coded again.
            let mut classes = sao::types(&decision);
            if let Some(skipped) = &skipped
                && self.sao_classes.len() == classes.len()
            {
                for ((class, old), &skip) in classes.iter_mut().zip(&self.sao_classes).zip(skipped)
                {
                    if skip {
                        *class = *old;
                    }
                }
            }
            self.pending_sao_classes = Some(classes);
        }
        self.sao_outcome.observe(
            sao::types(&decision),
            |ctb| !skipped.as_ref().is_some_and(|s| s[ctb]),
            |types| types.iter().any(Option::is_some),
            |ctb| skip_shares[ctb],
        );
        self.sao = Some(decision);
    }
}
