//! In-loop filtering inside the coding pass: a backend with a
//! [`RowFilter`] has each superblock row of its reconstruction filtered a
//! fixed number of rows behind coding, while the row is still in cache,
//! instead of in a second whole-picture pass after the last block (as
//! dav1d filters superblock rows behind decoding). Rows whose samples no later filtering can change have their
//! borders extended for prediction at once, so the reference needs no
//! whole-picture border pass either.
//!
//! A backend without a row filter keeps its whole-picture
//! [`CodecBackend::filter_frame`], called by [`FilterPass::finish`] after
//! the last block, so every codec filters through this one hook.
//!
//! The lag replaces line buffers: coding row `r` reads only unfiltered
//! samples of rows `r - lag..=r` (intra prediction's neighbours), so a
//! filter whose lag covers what its prediction reads needs no copy of
//! pre-filter lines. A filter that must run closer behind keeps its own
//! line buffers and still declares its lag here.

use nc_common::Picture;

use crate::backend::{CodecBackend, FramePlan};

/// How a backend filters its reconstruction during coding
/// ([`CodecBackend::row_filter`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowFilter {
    /// Superblock rows coding stays ahead of filtering: row `r` is filtered
    /// once row `r + lag` is coded. It covers every row whose unfiltered
    /// samples the coding of a later row reads, or the filter keeps those
    /// samples in line buffers of its own.
    pub lag: usize,
    /// Lines above a row's first line the filtering of that row can still
    /// change, in luma lines, a chroma line counting as the luma lines it
    /// covers (H.264: 3, the luma `p` samples of its top edge; VP9: 14, a
    /// 16-wide chroma edge's 7 chroma lines). Lines above that are final
    /// once the row above is filtered, and their borders are extended.
    pub reach_above: usize,
}

/// One coding's in-loop filtering: rows filtered and borders extended so
/// far. A re-coded frame starts a new pass (every block is coded again).
pub(crate) struct FilterPass {
    rows: Option<RowPass>,
    /// The picture is unseen and its backend signals the filters without
    /// running them (`CodecBackend::signals_unseen_filters`): nothing runs.
    signalled_only: bool,
}

/// The progress of a row filter through the picture.
struct RowPass {
    filter: RowFilter,
    sb_log2: u8,
    /// Superblock rows of the coded picture.
    rows: usize,
    /// The next superblock row to filter.
    next: usize,
    /// Luma lines whose borders are extended, or `None` when the picture is
    /// no reference and its borders are left alone.
    extended: Option<usize>,
}

impl FilterPass {
    /// The pass of the picture `backend` codes at `plan`, `coded_height`
    /// luma lines high. A picture some slot takes is a reference: its
    /// borders are extended for prediction (`ReferencePool::finish`).
    /// `unseen`: no slot takes it and the caller does not read the
    /// reconstruction, so a backend that can signal its filters runs none.
    pub(crate) fn new<B: CodecBackend>(
        backend: &B,
        plan: &FramePlan,
        coded_height: usize,
        unseen: bool,
    ) -> Self {
        if unseen && plan.references.refresh.is_empty() && backend.signals_unseen_filters() {
            return Self {
                rows: None,
                signalled_only: true,
            };
        }
        let sb_log2 = backend.superblock_log2();
        let rows = backend.row_filter().map(|filter| RowPass {
            filter,
            sb_log2,
            rows: coded_height.div_ceil(1 << sb_log2),
            next: 0,
            extended: (!plan.references.refresh.is_empty()).then_some(0),
        });
        Self {
            rows,
            signalled_only: false,
        }
    }

    /// The superblock row starting at luma line `y` is coded: filter the
    /// rows the lag now allows.
    pub(crate) fn row_coded<B: CodecBackend>(
        &mut self,
        backend: &mut B,
        (source, recon): (&Picture, &mut Picture),
        y: usize,
    ) {
        if let Some(pass) = self.rows.as_mut() {
            let coded = (y >> pass.sb_log2) + 1;
            while pass.next + pass.filter.lag < coded {
                pass.filter_next(backend, source, recon);
            }
        }
    }

    /// The last block is coded: filter what is left (or the whole picture,
    /// for a backend without a row filter) and finish its borders.
    pub(crate) fn finish<B: CodecBackend>(
        self,
        backend: &mut B,
        source: &Picture,
        recon: &mut Picture,
    ) {
        if self.signalled_only {
            return;
        }
        let Some(mut pass) = self.rows else {
            backend.filter_frame(source, recon);
            return;
        };
        while pass.next < pass.rows {
            pass.filter_next(backend, source, recon);
        }
        if let Some(extended) = pass.extended {
            recon.extend_border_rows(extended..recon.height());
        }
    }
}

impl RowPass {
    fn filter_next<B: CodecBackend>(
        &mut self,
        backend: &mut B,
        source: &Picture,
        recon: &mut Picture,
    ) {
        backend.filter_superblock_row(source, recon, self.next);
        self.next += 1;
        if let Some(extended) = self.extended.as_mut() {
            let settled = (self.next << self.sb_log2)
                .saturating_sub(self.filter.reach_above)
                .min(recon.height());
            if settled > *extended {
                recon.extend_border_rows(*extended..settled);
                *extended = settled;
            }
        }
    }
}
