//! A frame's pre-analysis measured in steps ([`PreRun`]), and the motion
//! search run superblock row by superblock row right behind it
//! ([`RowMotion`]): frame hold reads the rows as they are measured and stops
//! at the first changed block, and the frame's analysis measures the rest
//! with its search behind it, while the rows they share are in cache.

use nc_common::{Picture, Source, SourceFetch, SourcePlane};
use nc_dsp::Dsp;

use super::{
    Analyzer, ReferencePictures, SeedView, SourceFrame, Stage, StageTimer,
    frame_motion::motion_inputs, replicate_edges, timed,
};
use crate::effort::MotionEffort;
use crate::motion::{MotionFields, RowSearch, SB, SearchConfig};
use crate::preanalysis::{self, PreAnalysis};
use crate::pyramid::Pyramid;
use crate::reference_error::ReferenceError;
use crate::source_change::{ChangeTurn, SourceChangeRows};

/// A next frame's pre-analysis, against the reference in `reference_slot`:
/// measured, or measured as far as frame hold needed
/// ([`Analyzer::pre_analyze_next_while`]).
#[derive(Debug)]
pub(super) struct PendingPre {
    pub(super) reference_slot: usize,
    pub(super) state: PreState,
}

#[derive(Debug)]
pub(super) enum PreState {
    Measuring(Box<PreRun>),
    Done(PreAnalysis),
}

/// A frame's pre-analysis being measured.
#[derive(Debug)]
pub(super) struct PreRun {
    pub(super) pass: preanalysis::PrePass,
    /// Whether the pass fills the frame's half level.
    pub(super) half: bool,
    /// Against the reconstruction: this frame's turn of [`preanalysis::SourceChange`].
    change: Option<ChangeTurn>,
    /// The last frame's noise estimate, and how many inputs back the
    /// reference lies.
    source_noise: f32,
    distance: u32,
}

impl Analyzer {
    /// Begin the next frame's pre-analysis: its border extended when reading
    /// from the analyzer's own buffer (`from_fetch == false`), the static
    /// limits from `source_noise`, and against the reconstruction this
    /// input's turn of [`preanalysis::SourceChange`] (its reference
    /// `distance` inputs back).
    pub(super) fn start_pre(
        &mut self,
        builds_pyramid: bool,
        (source_noise, distance): (f32, u32),
        from_fetch: bool,
        timer: &mut impl StageTimer,
    ) -> PreRun {
        let mut noise_hint = source_noise;
        if self.recon.is_some() {
            noise_hint = preanalysis::noise_with_static_floor(noise_hint, self.static_floor);
        }
        let against_recon = self.recon.is_some();
        let next = &mut self.frames[self.next];
        if !from_fetch {
            timed(timer, Stage::Ingest, || {
                if against_recon {
                    replicate_edges(&mut next.picture);
                } else {
                    next.picture.extend_borders();
                }
            });
        }
        let size = (next.picture.width(), next.picture.height());
        let (cols, rows) = (
            size.0.div_ceil(preanalysis::BLOCK),
            size.1.div_ceil(preanalysis::BLOCK),
        );
        // The source change's kept rows: read by the readers of the source's
        // own change against the reconstruction, and by frame hold's repeat
        // test (`Analyzer::next_repeats_last`) on either path.
        let keeps_rows = against_recon || self.repeat_test;
        let pass = preanalysis::PrePass::new(size, noise_hint, self.stat_rows, keeps_rows);
        if keeps_rows
            && !self
                .source_change
                .as_ref()
                .is_some_and(|c| c.fits(cols, rows))
        {
            // A new grid: nothing kept fits it.
            self.source_change = SourceChangeRows::new(cols, rows);
        }
        let input = self.inputs;
        let change = self
            .source_change
            .as_mut()
            .filter(|_| keeps_rows)
            .and_then(|c| c.begin(input));
        PreRun {
            pass,
            half: builds_pyramid,
            change,
            source_noise,
            distance,
        }
    }

    /// Measure `run`'s rows up to block row `end` against the reference in
    /// `slot`, reading the current frame from `cur` (or from `self.frames[self.next]`
    /// when `cur` is `None`), with `motion` the whole frame's search behind them
    /// ([`Analyzer::next_frame_pre`]).
    pub(super) fn measure_pre(
        &mut self,
        cur: Option<&mut SourceFetch<'_>>,
        retain_copy: bool,
        run: &mut PreRun,
        (slot, refs): (usize, &ReferencePictures<'_>),
        end: usize,
        motion: Option<&mut RowMotion<'_>>,
    ) {
        let dsp = &self.dsp;
        let search = self.search;
        let error = self.recon.as_ref().and_then(|recon| recon.error_of(slot));
        let (next, prev, prev_levels) = match self.recon.as_ref() {
            Some(recon) => (
                &mut self.frames[self.next],
                recon.slots[slot].and(refs[slot]),
                recon.slots[slot].map(|i| &recon.pyramids[i]),
            ),
            // The reference is never the frame being written (`next` is free).
            None => match self.slots[slot] {
                Some(i) => {
                    let [next, prev] = self
                        .frames
                        .get_disjoint_mut([self.next, i])
                        .expect("the next frame is not a reference");
                    (next, Some(&prev.picture), Some(&prev.pyramid))
                }
                None => (&mut self.frames[self.next], None, None),
            },
        };
        let mut change = source_change(self.source_change.as_mut(), run.change);
        let SourceFrame { picture, pyramid } = next;
        let size = (picture.width(), picture.height());
        let downsample = pyramid.downsample();
        let run_step = |fetch: &mut SourceFetch<'_>, copy_into: Option<&mut Picture>| {
            if let (Some(motion), Some(reference)) = (motion, prev.zip(prev_levels)) {
                motion.search_by_rows(
                    dsp,
                    (size, pyramid),
                    reference,
                    (
                        &mut run.pass,
                        fetch,
                        (prev, error),
                        change.as_mut(),
                        copy_into,
                    ),
                    search,
                );
            } else {
                let half = run.half.then(|| (pyramid.half_to_fill(), downsample));
                run.pass.run_to(
                    dsp,
                    (fetch, prev, change.as_mut(), copy_into),
                    end,
                    half,
                    error,
                );
            }
        };
        if let Some(fetch) = cur {
            run_step(fetch, retain_copy.then_some(&mut *picture));
        } else {
            let coded = (size.0.next_multiple_of(SB), size.1.next_multiple_of(SB));
            let mut whole = SourceFetch::whole(Source::from_bordered_picture(picture, coded));
            run_step(&mut whole, None);
        }
    }

    /// The frame's pre-analysis once `run` has measured every row: its frame-level values from the sampled
    /// rows, and against the reconstruction the source's own change.
    pub(super) fn finish_pre(
        &mut self,
        cur: Option<&mut SourceFetch<'_>>,
        run: PreRun,
        extend_retained: bool,
    ) -> PreAnalysis {
        let PreRun {
            pass,
            change: turn,
            source_noise,
            distance,
            ..
        } = run;
        let copied_all = pass.copied_all();
        let mut pre = {
            let mut change = source_change(self.source_change.as_mut(), turn);
            if let Some(fetch) = cur {
                pass.finish(fetch, change.as_mut())
            } else {
                let pic = &self.frames[self.next].picture;
                let coded = (
                    pic.width().next_multiple_of(SB),
                    pic.height().next_multiple_of(SB),
                );
                let mut whole = SourceFetch::whole(Source::from_bordered_picture(pic, coded));
                pass.finish(&mut whole, change.as_mut())
            }
        }
        .with_sample(self.frame_sample);
        if copied_all && extend_retained {
            self.frames[self.next].picture.extend_borders();
        }
        if let Some(rows) = self.source_change.as_mut() {
            rows.record(turn);
            // Against the source, the frame-level values come from the
            // source frame itself: the rows are kept for frame hold only.
            if self.recon.is_some() {
                rows.publish(&mut pre, (source_noise, distance));
            }
        }
        pre
    }
}

/// This input's [`preanalysis::SourceChange`] in its `turn`, when matching
/// against the reconstruction.
fn source_change(
    rows: Option<&mut SourceChangeRows>,
    turn: Option<ChangeTurn>,
) -> Option<preanalysis::SourceChange<'_>> {
    Some(rows?.change(turn?))
}

/// A frame's reference for pre-analysis: its picture, and against a
/// reconstruction its measured coding error where there is one.
type Reference<'a> = (Option<&'a Picture>, Option<&'a ReferenceError>);

/// The motion search of a frame run superblock row by superblock row right
/// behind its pre-analysis ([`Analyzer::next_frame_pre`]).
pub(super) struct RowMotion<'a> {
    pub(super) seeds: Option<SeedView<'a>>,
    pub(super) noise_sigma: f32,
    pub(super) effort: MotionEffort,
    /// The frame's fields, once searched.
    pub(super) fields: Option<MotionFields>,
}

impl RowMotion<'_> {
    /// Search `cur` against `reference` (both picture and levels), each
    /// superblock row once `pass` has measured its rows and the current
    /// levels hold them (`cur`'s half level is filled by `pass`, the
    /// quarter level built band by band behind it).
    fn search_by_rows(
        &mut self,
        dsp: &Dsp,
        (size, pyramid): ((usize, usize), &mut Pyramid),
        reference: (&Picture, &Pyramid),
        (pass, cur, (prev, error), mut change, mut copy_into): (
            &mut preanalysis::PrePass,
            &mut SourceFetch<'_>,
            Reference<'_>,
            Option<&mut preanalysis::SourceChange<'_>>,
            Option<&mut Picture>,
        ),
        config: SearchConfig,
    ) {
        let (width, height) = size;
        let coded = (width.next_multiple_of(SB), height.next_multiple_of(SB));
        let downsample = pyramid.downsample();
        let mut search = RowSearch::new(width, height, config.hme_level1);
        let mut sb_rows = 0;
        while !search.is_done() {
            let y0 = sb_rows * SB;
            sb_rows += 1;
            pass.run_to(
                dsp,
                (cur, prev, change.as_deref_mut(), copy_into.as_deref_mut()),
                sb_rows * SB / preanalysis::BLOCK,
                Some((pyramid.half_to_fill(), downsample)),
                error,
            );
            pyramid.build_band(dsp, (sb_rows * SB).min(height), config.hme_level1);
            let luma = cur.fetch_luma(0..coded.0, y0..y0 + SB);
            let cur_plane = SourcePlane::from_area(luma, (0, y0), coded.0, coded.1);
            let inputs = motion_inputs(
                (size, cur_plane, pyramid),
                reference,
                pass.so_far(),
                (self.seeds, None),
                (config, self.noise_sigma),
            );
            search.search_row(dsp, &inputs, &mut self.effort);
        }
        self.fields = Some(search.finish());
    }
}
