//! The in-loop filters (H.266 §8.8) inside the coding pass, CTU row by CTU
//! row behind coding (the engine's `RowFilter`, `nc_encoder::row_filter`),
//! as `VVdeC` filters CTU rows behind decoding. Filtering row `r` (called
//! once row `r + 1` is coded):
//! - deblocks row `r` (`filter::apply_rows`: its vertical edges, then its
//!   horizontal ones, whose top edge changes up to 3 lines of row `r − 1`);
//! - decides the SAO of row `r − 1` (`nc_encoder::sao::RowDecision`), whose
//!   statistics read one deblocked line of row `r`;
//! - applies the SAO of row `r − 2` (`sao::SaoRows`), which classifies
//!   from the deblocked last line of row `r − 3` in its line buffer and
//!   the deblocked first line of row `r − 1`;
//! - on the last row, finishes the SAO of the rows left, then decides and
//!   applies the luma ALF over the whole picture: its filters (the APS)
//!   are derived from every CTB's statistics, so it cannot start before
//!   the last row is offset.
//!
//! Every stage reads exactly the samples the whole-picture order gives it,
//! so the streams equal that order's: deblock all, decide SAO, apply SAO,
//! ALF. Intra prediction of row `r + 1` reads only the unfiltered last line
//! of row `r` (MRL and CCLM read one line above a CTU row, §8.4.5.2.8 and
//! §8.4.5.2.13), so one row of lag needs no pre-filter line buffer.

use nc_common::{Picture, SourceFetch};
use nc_encoder::RowFilter;

use super::VvcBackend;
use crate::contexts::Contexts;
use crate::sao::{SaoModels, SaoRows};

/// One coding pass's SAO, decided and applied row by row.
#[derive(Debug, Default)]
pub(super) struct InLoopRows {
    decision: Option<nc_encoder::sao::RowDecision<SaoModels>>,
    /// Whether this picture searches its SAO types (else it reuses them).
    searched: bool,
    /// The CTBs decided without statistics, rows decided so far, when any
    /// rule skips CTBs this picture.
    skipped: Option<Vec<bool>>,
    applied: SaoRows<u8>,
}

impl VvcBackend {
    /// The row filter: one row of lag (see the module doc). Filtering row
    /// `r` offsets row `r − 2`, two rows above its first line; with ALF
    /// the last row filters the whole picture.
    pub(super) fn in_loop_row_filter(&self) -> RowFilter {
        let reach_above = if self.tools.alf {
            usize::MAX
        } else {
            2 * self.geometry.ctu_size()
        };
        RowFilter {
            lag: 1,
            reach_above,
        }
    }

    /// Filter CTU row `row` (see the module doc).
    pub(super) fn filter_ctu_row(
        &mut self,
        source: &mut SourceFetch<'_>,
        recon: &mut Picture,
        row: usize,
    ) {
        let ctu = self.geometry.ctu_size();
        if row == 0 {
            self.begin_sao(recon);
        }
        let top = row * ctu;
        let lines = top..(top + ctu).min(recon.height());
        let last = row + 1 == recon.height().div_ceil(ctu);
        if !self.filtered_picture_unread() {
            self.deblock_rows(recon, lines);
        }
        if row >= 1 {
            self.decide_sao_row(source, recon, row - 1);
        }
        if row >= 2 {
            self.apply_sao_row(recon, row - 2);
        }
        if last {
            self.decide_sao_row(source, recon, row);
            self.finish_sao();
            for row in row.saturating_sub(1)..=row {
                self.apply_sao_row(recon, row);
            }
            self.filter_alf(source, recon);
        }
    }

    /// Whether this picture's SAO and ALF search no unit (the usage gate
    /// skips every unit: a disposable frame, `Encoder::apply_filter_effort`):
    /// both are off everywhere and read no samples.
    fn filters_unsearched(&self) -> bool {
        self.inter
            && self
                .filter_usage
                .is_some_and(|gate| gate.skips_every_unit())
    }

    /// Whether nothing reads this picture's filtered samples: nothing reads
    /// the picture and no SAO or ALF decision measures it
    /// ([`Self::filters_unsearched`]). Its deblocking is signalled as before
    /// and a decoder applies it; only the encoder's unread copy differs.
    fn filtered_picture_unread(&self) -> bool {
        !self.picture_use.read && self.filters_unsearched()
    }

    /// Deblock the CTU rows on luma `lines`.
    fn deblock_rows(&self, recon: &mut Picture, lines: std::ops::Range<usize>) {
        let qp = crate::filter::DeblockQp {
            frame: self.quantizers().qp,
            blocks: self
                .block_qp
                .as_ref()
                .map(|b| (&b.map, &self.slice_chroma_qp)),
            offsets: self.deblock_offsets,
        };
        crate::filter::apply_rows(&self.dsp, recon, &self.motion, &qp, lines);
    }

    /// Start this picture's SAO: types searched on key pictures and every
    /// `vvc.sao_search_interval`-th P picture, reused in between.
    fn begin_sao(&mut self, recon: &Picture) {
        let searched = !self.inter
            || self.sao_search.interval <= 1
            || self.poc.is_multiple_of(u16::from(self.sao_search.interval))
            || self.sao_search.classes.is_empty();
        let settings = nc_encoder::sao::Settings {
            channels: [true, true],
            lambdas: [
                f64::from(self.lambda * self.sao_search.luma_lambda_scale),
                f64::from(self.quantizers().chroma_lambda(self.lambda)),
            ],
            ctb: self.geometry.ctu_size(),
            row_step: self.sao_search.row_step,
            band: self.sao_search.band,
        };
        let models = SaoModels::of(&Contexts::new(self.qp, self.inter));
        self.in_loop = InLoopRows {
            decision: Some(nc_encoder::sao::RowDecision::new(settings, recon, models)),
            searched,
            skipped: None,
            applied: std::mem::take(&mut self.in_loop.applied),
        };
    }

    /// Decide the SAO of CTU row `row`. Its CTUs are coded, so their skip
    /// counts are final.
    fn decide_sao_row(&mut self, source: &mut SourceFetch<'_>, recon: &Picture, row: usize) {
        let skipped = nc_encoder::merge_skips(
            self.inter.then(|| self.motion.skipped_ctus_in_row(row)),
            self.sao_usage_skips(row),
        );
        let candidates = if self.in_loop.searched {
            nc_encoder::sao::Candidates::Search
        } else {
            nc_encoder::sao::Candidates::Reuse(&self.sao_search.classes)
        };
        let ctu = self.geometry.ctu_size();
        let source = source.fetch_rows(nc_encoder::sao::row_source_lines(row, ctu));
        let decision = self.in_loop.decision.as_mut().expect("begun on row 0");
        decision.decide_row(&self.dsp, (&source, recon), candidates, skipped.as_deref());
        if let Some(skipped) = skipped {
            self.in_loop.skipped.get_or_insert_default().extend(skipped);
        }
    }

    /// The CTUs of row `row` the usage gate skips (P pictures).
    fn sao_usage_skips(&self, row: usize) -> Option<Vec<bool>> {
        let gate = self.filter_usage.filter(|_| self.inter)?;
        let shares = self.motion.skip_shares_in_row(row);
        let start = row * shares.len();
        let skips = shares
            .iter()
            .enumerate()
            .map(|(i, &share)| gate.skips(start + i, share));
        Some(skips.collect())
    }

    /// Every row is decided: the picture's SAO (`self.sao`), its outcome,
    /// and on a search picture the types to reuse.
    fn finish_sao(&mut self) {
        let decision = self.in_loop.decision.take().expect("begun on row 0");
        self.sao = decision.finish();
        let skipped = self.in_loop.skipped.take();
        let skip_shares = self.motion.skip_shares_ctus();
        self.sao_outcome.observe(
            nc_encoder::sao::types(&self.sao),
            |ctb| !skipped.as_ref().is_some_and(|s| s[ctb]),
            |types| types.iter().any(Option::is_some),
            |ctb| skip_shares[ctb],
        );
        if self.in_loop.searched && self.sao_search.interval > 1 {
            // A skipped CTU's "off" says nothing about its classes: it keeps
            // the last search's until it is coded again.
            let mut classes = nc_encoder::sao::types(&self.sao);
            if let Some(skipped) = &skipped
                && classes.len() == self.sao_search.classes.len()
            {
                for ((class, old), &skip) in classes
                    .iter_mut()
                    .zip(&self.sao_search.classes)
                    .zip(skipped)
                {
                    if skip {
                        *class = *old;
                    }
                }
            }
            self.sao_search.pending = Some(classes);
        }
    }

    /// Decide and apply the luma ALF of the whole deblocked, offset picture.
    fn filter_alf(&mut self, source: &mut SourceFetch<'_>, recon: &mut Picture) {
        self.alf = crate::alf::Decision::default();
        // A picture that searches no unit has its ALF off without analysis,
        // and leaves the held bank (`alf_search.rs`) to the pictures that
        // derive or reuse one.
        if !self.tools.alf {
            return;
        }
        if self.filters_unsearched() {
            self.alf_search.pass_over();
            return;
        }
        let ctu = self.geometry.ctu_size();
        // All-skip P-frame CTBs copy samples their reference already
        // filtered: ALF stays off there without classification or
        // statistics (part of the VVC Fast bundle, `DEFAULT_PARAMS`; on at
        // every rung).
        let own = self.inter.then(|| self.motion.skipped_ctus());
        let skip_shares = self.motion.skip_shares_ctus();
        let usage = self
            .filter_usage
            .filter(|_| self.inter)
            .map(|gate| gate.skipped_units(&skip_shares));
        let skipped = nc_encoder::merge_skips(own, usage);
        self.alf = self.alf_search.filter(
            &self.dsp,
            (source, recon),
            ctu,
            self.inter,
            skipped.as_deref(),
            &skip_shares,
            self.lambda,
            &self.contexts,
            self.picture_use.read,
        );
    }

    /// Apply the decided SAO of CTU row `row`, unless nothing reads the
    /// picture and no ALF analysis reads the offset samples: the SAO
    /// decisions read only deblocked samples (the module doc).
    fn apply_sao_row(&mut self, recon: &mut Picture, row: usize) {
        if !self.picture_use.read && (!self.tools.alf || self.filters_unsearched()) {
            return;
        }
        let ctu = self.geometry.ctu_size();
        let cols = recon.width().div_ceil(ctu);
        let decided = match &self.in_loop.decision {
            Some(decision) => &decision.decided().ctbs,
            None => &self.sao.ctbs,
        };
        let params: Vec<crate::sao::CtbSao> = decided[row * cols..(row + 1) * cols]
            .iter()
            .map(|(p, _)| *p)
            .collect();
        self.in_loop
            .applied
            .apply(&self.dsp, recon, &params, row, ctu);
    }
}
