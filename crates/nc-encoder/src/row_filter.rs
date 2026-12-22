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
//! The pass also measures the frame's luma error as lines settle
//! ([`LumaError`]), while the reconstruction and source lines are still in
//! cache: a separate pass after coding re-read both whole luma planes (about
//! 1.8 MB per 720p frame, the largest single source of last-level cache
//! misses of H.264 medium, cachegrind 2026-12-02). Jetson, 720p, 4 encodes
//! at once, two runs each: L3 refills -4 to -9 % on H.264, -3 to -4 % on
//! VP9; cycles -0.9 / -1.1 % H.264 veryfast, -1.0 / +0.1 % medium, -0.5 /
//! -0.2 % VP9 medium; streams identical.
//!
//! The lag replaces line buffers: coding row `r` reads only unfiltered
//! samples of rows `r - lag..=r` (intra prediction's neighbours), so a
//! filter whose lag covers what its prediction reads needs no copy of
//! pre-filter lines. A filter that must run closer behind keeps its own
//! line buffers and still declares its lag here.

use core::ops::Range;

use nc_common::{Picture, PlaneIndex, SourceFetch};
use nc_dsp::Dsp;

use crate::backend::{CodecBackend, FilterWork, FramePlan, PictureUse};
use crate::chroma_offset::{ERROR_BAND_LINES, PlaneErrorSums};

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
    /// Nothing reads the picture and its backend signals the filters
    /// without running them (`CodecBackend::set_picture_use`): nothing
    /// runs.
    signalled_only: bool,
    /// The luma error being measured, if asked for.
    error: Option<LumaError>,
    /// The luma/chroma error ratio being measured, if asked for.
    ratio: Option<ChromaRatio>,
    /// Whether lines are measured as rows settle, not all in `finish`.
    measures_rows: bool,
}

/// What a [`FilterPass`] measures of the finished picture as its lines
/// settle. Both read the filtered picture, so neither comes with a picture
/// nothing reads.
#[derive(Default)]
pub(crate) struct SettledMeasures {
    pub(crate) luma_error: Option<LumaError>,
    /// The luma/chroma error ratio.
    pub(crate) chroma_ratio: bool,
}

/// What a finished [`FilterPass`] measured of what it was asked for.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct SettledErrors {
    /// The luma mean squared error, where the row filter measured it.
    pub(crate) luma_mse: Option<f64>,
    /// `MSE_Y / MSE_C`; `None` also where chroma has no error.
    pub(crate) chroma_ratio: Option<f64>,
}

/// The luma/chroma error ratio (`FrameContext::chroma_error_ratio`) of the
/// picture, summed on the block-row subsample of [`PlaneErrorSums`] as its
/// lines settle.
#[derive(Default)]
struct ChromaRatio {
    sums: PlaneErrorSums,
    /// Luma lines passed so far, whole [`ERROR_BAND_LINES`] bands.
    measured: usize,
}

impl ChromaRatio {
    /// Add the whole bands of the lines up to `settled` not passed yet
    /// (`usize::MAX`: the rest of the picture). `luma_summed`: the luma
    /// error pass adds the subsample's luma ([`LumaError::measure_to`]).
    fn measure_to(
        &mut self,
        dsp: &Dsp,
        (source, recon): (&mut SourceFetch<'_>, &Picture),
        (settled, luma_summed): (usize, bool),
    ) {
        let end = match settled {
            usize::MAX => source.coded_size().1.min(recon.height()),
            settled => settled / ERROR_BAND_LINES * ERROR_BAND_LINES,
        };
        if end <= self.measured {
            return;
        }
        let band = self.measured..end;
        if luma_summed {
            self.sums.add_chroma_rows(dsp, source, recon, band);
        } else {
            self.sums.add_rows(dsp, source, recon, band);
        }
        self.measured = end;
    }
}

/// The luma squared error between the reconstruction and the coded source
/// over the whole 8x8 cells of the coded area, summed band by band as the
/// reconstruction's lines become final. Integer sums: the total equals one
/// whole-area measurement exactly.
pub(crate) struct LumaError {
    /// The measured area: the coded size rounded down to whole 8x8 cells.
    width: usize,
    height: usize,
    /// Lines measured so far.
    measured: usize,
    sse: u64,
}

/// Side of the cells [`LumaError`] measures over.
const ERROR_CELL: usize = 8;

impl LumaError {
    /// The error of a coded area of `width` x `height` luma samples.
    pub(crate) fn new((width, height): (usize, usize)) -> Self {
        Self {
            width: width / ERROR_CELL * ERROR_CELL,
            height: height / ERROR_CELL * ERROR_CELL,
            measured: 0,
            sse: 0,
        }
    }

    /// Add the lines up to `end` not measured yet, those of the chroma
    /// ratio's subsample to `ratio` as well: its luma costs no second pass
    /// (one of its own was two thirds of the ratio's cost, 0.13 % of H.264
    /// medium's instructions at 720p).
    fn measure_to(
        &mut self,
        dsp: &Dsp,
        (source, recon): (&mut SourceFetch<'_>, &Picture),
        end: usize,
        mut ratio: Option<&mut PlaneErrorSums>,
    ) {
        let end = end.min(self.height);
        if self.width == 0 {
            return;
        }
        while self.measured < end {
            let (lines, sampled) = match &ratio {
                Some(_) => PlaneErrorSums::luma_run(self.measured..end, self.height),
                None => (self.measured..end, false),
            };
            self.measured = lines.end;
            let whole_blocks = PlaneErrorSums::block_columns(self.width);
            match ratio.as_deref_mut().filter(|_| sampled) {
                Some(sums) => {
                    let sse = luma_sse(dsp, (source, recon), 0..whole_blocks, lines.clone());
                    sums.add_luma(sse, whole_blocks * lines.len());
                    self.sse += sse;
                    if whole_blocks < self.width {
                        self.sse += luma_sse(dsp, (source, recon), whole_blocks..self.width, lines);
                    }
                }
                None => self.sse += luma_sse(dsp, (source, recon), 0..self.width, lines),
            }
        }
    }

    /// The mean squared error of the whole area (0 for an empty one).
    fn mean(&self) -> f64 {
        if self.width == 0 || self.height == 0 {
            0.
        } else {
            self.sse as f64 / (self.width * self.height) as f64
        }
    }
}

/// The luma squared error of `recon` over `columns` of `lines`, summed in the
/// parts the source lies in.
fn luma_sse(
    dsp: &Dsp,
    (source, recon): (&mut SourceFetch<'_>, &Picture),
    columns: Range<usize>,
    lines: Range<usize>,
) -> u64 {
    let recon = recon.plane(PlaneIndex::Y).view();
    let luma = source.fetch_luma(columns.clone(), lines.clone());
    luma.parts(columns, lines)
        .into_iter()
        .map(|part| {
            let recon = recon
                .sub_view(part.x, part.y, part.view.width(), part.view.height())
                .expect("inside the reconstruction");
            dsp.sse(&part.view, &recon)
        })
        .sum()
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
    /// `picture`: who reads the finished picture; the backend is told, and
    /// where nothing does and it can signal its filters it runs none.
    /// `measures`: what to measure as lines settle. A measurement is a reader
    /// of the filtered picture, so it never comes with an unread picture: measured on
    /// the unfiltered lines it would depend on whether the caller reads the
    /// reconstruction, and feed that into the stream (rate control,
    /// inheritance).
    pub(crate) fn new<B: CodecBackend>(
        backend: &mut B,
        plan: &FramePlan,
        coded_height: usize,
        (picture, measures): (PictureUse, SettledMeasures),
    ) -> Self {
        let SettledMeasures {
            luma_error: error,
            chroma_ratio: ratio,
        } = measures;
        debug_assert!(
            picture.read || (error.is_none() && !ratio),
            "a measured picture is read"
        );
        debug_assert!(
            picture.read || plan.references.is_disposable(),
            "a reference is read"
        );
        if backend.set_picture_use(picture) == FilterWork::SignalledOnly {
            debug_assert!(!picture.read, "a read picture is filtered");
            return Self {
                rows: None,
                signalled_only: true,
                error: None,
                ratio: None,
                measures_rows: false,
            };
        }
        let sb_log2 = backend.superblock_log2();
        let rows = backend.row_filter().map(|filter| RowPass {
            filter,
            sb_log2,
            rows: coded_height.div_ceil(1 << sb_log2),
            next: 0,
            extended: (!plan.references.is_disposable()).then_some(0),
        });
        // Lines are measured in the pass only where they settle within the
        // superblock row just filtered, while its source and reconstruction
        // are still cached. A whole-picture filter settles every line at
        // once, and AV1's in-row CDEF (reach of a whole superblock) settles
        // a row two rows behind coding: there the pass re-read cold lines
        // (Jetson, 4 encodes at once, cycles +0.2 to +0.6 % AV1 fast and
        // medium), so the frame end measures them as before (in
        // `finish` where the chroma ratio shares the luma pass).
        let measures_rows = rows
            .as_ref()
            .is_some_and(|pass| pass.filter.reach_above < 1 << pass.sb_log2);
        Self {
            rows,
            signalled_only: false,
            error: error.filter(|_| measures_rows || ratio),
            ratio: ratio.then(ChromaRatio::default),
            measures_rows,
        }
    }

    /// The superblock row starting at luma line `y` is coded: filter the
    /// rows the lag now allows.
    pub(crate) fn row_coded<B: CodecBackend>(
        &mut self,
        (backend, dsp): (&mut B, &Dsp),
        (source, recon): (&mut SourceFetch<'_>, &mut Picture),
        y: usize,
    ) {
        if let Some(pass) = self.rows.as_mut() {
            let coded = (y >> pass.sb_log2) + 1;
            while pass.next + pass.filter.lag < coded {
                pass.filter_next(backend, source, recon);
            }
            if self.measures_rows {
                let settled = pass.settled(recon);
                measure_settled(
                    (&mut self.error, &mut self.ratio),
                    dsp,
                    (source, recon),
                    settled,
                );
            }
        }
    }

    /// The last block is coded: filter what is left (or the whole picture,
    /// for a backend without a row filter) and finish its borders. Returns
    /// what was measured of the settled lines.
    pub(crate) fn finish<B: CodecBackend>(
        self,
        (backend, dsp): (&mut B, &Dsp),
        source: &mut SourceFetch<'_>,
        recon: &mut Picture,
    ) -> SettledErrors {
        let Self {
            rows,
            signalled_only,
            mut error,
            mut ratio,
            measures_rows: _,
        } = self;
        match rows {
            None if signalled_only => {}
            None => backend.filter_frame(source, recon),
            Some(mut pass) => {
                while pass.next < pass.rows {
                    pass.filter_next(backend, source, recon);
                }
                if let Some(extended) = pass.extended {
                    recon.extend_border_rows(extended..recon.height());
                }
            }
        }
        measure_settled((&mut error, &mut ratio), dsp, (source, recon), usize::MAX);
        SettledErrors {
            luma_mse: error.map(|error| error.mean()),
            chroma_ratio: ratio.and_then(|ratio| ratio.sums.ratio()),
        }
    }
}

/// Measure what is asked for of the lines up to `settled` (`usize::MAX`:
/// the rest of the picture).
fn measure_settled(
    (error, ratio): (&mut Option<LumaError>, &mut Option<ChromaRatio>),
    dsp: &Dsp,
    (source, recon): (&mut SourceFetch<'_>, &Picture),
    settled: usize,
) {
    if let Some(error) = error.as_mut() {
        let sums = ratio.as_mut().map(|ratio| &mut ratio.sums);
        error.measure_to(dsp, (&mut *source, recon), settled, sums);
    }
    if let Some(ratio) = ratio.as_mut() {
        ratio.measure_to(dsp, (source, recon), (settled, error.is_some()));
    }
}

impl RowPass {
    /// Luma lines no later filtering can change.
    fn settled(&self, recon: &Picture) -> usize {
        (self.next << self.sb_log2)
            .saturating_sub(self.filter.reach_above)
            .min(recon.height())
    }

    fn filter_next<B: CodecBackend>(
        &mut self,
        backend: &mut B,
        source: &mut SourceFetch<'_>,
        recon: &mut Picture,
    ) {
        backend.filter_superblock_row(source, recon, self.next);
        self.next += 1;
        let settled = self.settled(recon);
        if let Some(extended) = self.extended.as_mut()
            && settled > *extended
        {
            recon.extend_border_rows(*extended..settled);
            *extended = settled;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chroma_offset::plane_error_ratio;
    use nc_common::Source;

    fn textured(width: usize, height: usize, seed: usize) -> Picture {
        let mut picture = Picture::new(width, height, 0).unwrap();
        for (k, plane) in PlaneIndex::ALL.into_iter().enumerate() {
            let mut view = picture.plane_mut(plane).view_mut();
            for y in 0..view.height() {
                for x in 0..view.width() {
                    view.row_mut(y)[x] = ((x * (3 + seed) + y * (5 + k) + k * seed) % 199) as u8;
                }
            }
        }
        picture
    }

    /// Settled in steps that cut block rows, with or without the luma error
    /// pass beside it, the ratio is the whole-frame measurement's, and the
    /// luma error is the same with or without the ratio.
    #[test]
    fn settled_measures_match_whole_frame_ones() {
        let dsp = Dsp::new();
        for (width, height) in [(200, 184), (64, 48), (96, 264)] {
            let (source, recon) = (textured(width, height, 1), textured(width, height, 4));
            let whole = || SourceFetch::whole(Source::from(&source));
            let expected = plane_error_ratio(&dsp, &mut whole(), &recon);
            assert!(expected.is_some());
            let measured = |luma: bool, ratio: bool| {
                let mut error = luma.then(|| LumaError::new((width, height)));
                let mut ratio = ratio.then(ChromaRatio::default);
                for settled in (56..height).step_by(64).chain([usize::MAX]) {
                    let measures = (&mut error, &mut ratio);
                    measure_settled(measures, &dsp, (&mut whole(), &recon), settled);
                }
                (
                    error.map(|error| error.sse),
                    ratio.and_then(|ratio| ratio.sums.ratio()),
                )
            };
            let alone = measured(true, false);
            assert_eq!(measured(true, true), (alone.0, expected));
            assert_eq!(measured(false, true), (None, expected));
        }
    }
}
