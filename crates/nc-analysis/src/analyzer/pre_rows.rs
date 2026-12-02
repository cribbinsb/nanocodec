//! A frame's pre-analysis measured in steps ([`PreRun`]), and the motion
//! search run superblock row by superblock row right behind it
//! ([`RowMotion`]): frame hold reads the rows as they are measured and stops
//! at the first changed block, and the frame's analysis measures the rest
//! with its search behind it, while the rows they share are in cache.

use nc_common::{Picture, Plane};
use nc_dsp::Dsp;

use super::{
    Analyzer, ReferencePictures, SeedView, SourceFrame, Stage, StageTimer, motion_inputs,
    replicate_edges, source_change_period, timed,
};
use crate::effort::MotionEffort;
use crate::motion::{MotionFields, RowSearch, SB, SearchConfig};
use crate::preanalysis::{self, PreAnalysis};
use crate::pyramid::Pyramid;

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

/// A frame's turn of the source-change sample ([`preanalysis::SourceChange`]): every
/// `period`-th block row from `phase` is measured, against the input before
/// when `measure` (its kept rows hold it).
#[derive(Debug, Clone, Copy)]
struct ChangeTurn {
    period: usize,
    phase: usize,
    measure: bool,
}

/// A frame's pre-analysis being measured.
#[derive(Debug)]
pub(super) struct PreRun {
    pub(super) pass: preanalysis::PrePass,
    /// Whether the pass fills the frame's half level.
    pub(super) half: bool,
    /// Against the reconstruction: this frame's turn of [`preanalysis::SourceChange`].
    change: Option<ChangeTurn>,
    /// The last frame's noise estimate.
    source_noise: f32,
}

impl Analyzer {
    /// Begin the written next frame's pre-analysis: its border extended,
    /// the static limits from `source_noise`, and against the
    /// reconstruction this frame's turn of [`preanalysis::SourceChange`].
    pub(super) fn start_pre(
        &mut self,
        builds_pyramid: bool,
        source_noise: f32,
        timer: &mut impl StageTimer,
    ) -> PreRun {
        let mut noise_hint = source_noise;
        if self.recon.is_some() {
            noise_hint = preanalysis::noise_with_static_floor(noise_hint, self.static_floor);
        }
        let against_recon = self.recon.is_some();
        let next = &mut self.frames[self.next];
        timed(timer, Stage::Ingest, || {
            if against_recon {
                replicate_edges(&mut next.picture);
            } else {
                next.picture.extend_borders();
            }
        });
        let (cols, rows) = (
            next.picture.width().div_ceil(preanalysis::BLOCK),
            next.picture.height().div_ceil(preanalysis::BLOCK),
        );
        let pass =
            preanalysis::PrePass::new(&next.picture, noise_hint, self.stat_rows, against_recon);
        let period = source_change_period(rows);
        let phase = (self.serial % period as u64) as usize;
        if against_recon && self.source_change.len() != cols * rows {
            // A new grid: nothing kept fits it.
            self.source_change = vec![0; cols * rows];
            self.source_frames = 0;
            self.kept_rows = preanalysis::kept_rows(cols, rows, period)
                .ok()
                .map(|plane| (plane, None));
        }
        let change = self
            .kept_rows
            .as_mut()
            .filter(|_| against_recon)
            .map(|(_, serves)| {
                let measure = *serves == Some(phase);
                *serves = Some((phase + 1) % period);
                ChangeTurn {
                    period,
                    phase,
                    measure,
                }
            });
        PreRun {
            pass,
            half: builds_pyramid,
            change,
            source_noise,
        }
    }

    /// Measure `run`'s rows up to block row `end` against the reference in
    /// `slot`, with `motion` the whole frame's search behind them
    /// ([`Analyzer::next_frame_pre`]).
    pub(super) fn measure_pre(
        &mut self,
        run: &mut PreRun,
        (slot, refs): (usize, &ReferencePictures<'_>),
        end: usize,
        motion: Option<&mut RowMotion<'_>>,
    ) {
        let dsp = &self.dsp;
        let search = self.search;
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
        let mut change = source_change(&mut self.kept_rows, &mut self.source_change, run.change);
        let SourceFrame { picture, pyramid } = next;
        let downsample = pyramid.downsample();
        let frame = (&*picture, prev, change.as_mut());
        if let (Some(motion), Some(reference)) = (motion, prev.zip(prev_levels)) {
            motion.search_by_rows(
                dsp,
                (picture, pyramid),
                reference,
                (&mut run.pass, frame),
                search,
            );
        } else {
            let half = run.half.then(|| (pyramid.half_to_fill(), downsample));
            run.pass.run_to(dsp, frame, end, half);
        }
    }

    /// The frame's pre-analysis once `run` has measured every row: its frame-level values from the sampled
    /// rows, and against the reconstruction the source's own change.
    pub(super) fn finish_pre(&mut self, run: PreRun) -> PreAnalysis {
        let PreRun {
            pass,
            change: turn,
            source_noise,
            ..
        } = run;
        let mut pre = pass
            .finish(
                &self.frames[self.next].picture,
                source_change(&mut self.kept_rows, &mut self.source_change, turn).as_mut(),
            )
            .with_sample(self.frame_sample);
        if let Some(ChangeTurn {
            period,
            phase,
            measure: true,
        }) = turn
        {
            self.source_frames += 1;
            let cols = pre.blocks.cols();
            let sampled =
                preanalysis::SampledRows::from_grid(&self.source_change, cols, period, phase);
            pre.static_fraction = sampled.static_fraction(source_noise);
            pre.sampled = Some(sampled);
        }
        if turn.is_some_and(|t| self.source_frames >= t.period) {
            pre.source_sads = Some(self.source_change.clone());
        }
        pre
    }
}

/// This frame's [`preanalysis::SourceChange`] in its `turn`, when matching against the
/// reconstruction.
fn source_change<'a>(
    kept_rows: &'a mut Option<(Plane, Option<usize>)>,
    sads: &'a mut [u16],
    turn: Option<ChangeTurn>,
) -> Option<preanalysis::SourceChange<'a>> {
    let ChangeTurn {
        period,
        phase,
        measure,
    } = turn?;
    let (kept, _) = kept_rows.as_mut()?;
    Some(preanalysis::SourceChange {
        kept,
        sads,
        period,
        phase,
        measure,
    })
}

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
        (picture, pyramid): (&Picture, &mut Pyramid),
        reference: (&Picture, &Pyramid),
        (pass, (cur, prev, mut change)): (
            &mut preanalysis::PrePass,
            (
                &Picture,
                Option<&Picture>,
                Option<&mut preanalysis::SourceChange<'_>>,
            ),
        ),
        config: SearchConfig,
    ) {
        let height = picture.height();
        let downsample = pyramid.downsample();
        let mut search = RowSearch::new(picture.width(), height, config.hme_level1);
        let mut sb_rows = 0;
        while !search.is_done() {
            sb_rows += 1;
            pass.run_to(
                dsp,
                (cur, prev, change.as_deref_mut()),
                sb_rows * SB / preanalysis::BLOCK,
                Some((pyramid.half_to_fill(), downsample)),
            );
            pyramid.build_band(dsp, (sb_rows * SB).min(height), config.hme_level1);
            let inputs = motion_inputs(
                (picture, pyramid),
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
