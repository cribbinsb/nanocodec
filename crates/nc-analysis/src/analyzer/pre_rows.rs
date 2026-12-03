//! A frame's pre-analysis measured in steps ([`PreRun`]), and the motion
//! search run superblock row by superblock row right behind it
//! ([`RowMotion`]): frame hold reads the rows as they are measured and stops
//! at the first changed block, and the frame's analysis measures the rest
//! with its search behind it, while the rows they share are in cache.

use nc_common::{Picture, Source, SourceFetch, SourcePlane};
use nc_dsp::Dsp;

use super::{
    Analyzer, InputFrame, ReferencePictures, SeedView, Stage, StageTimer,
    frame_motion::motion_inputs, replicate_edges, timed,
};
use crate::motion::{MotionFields, RowSearch, SB, SearchConfig};
use crate::preanalysis::{self, PreAnalysis, PreReference};
use crate::pyramid::Pyramid;
use crate::scene_change::SceneReference;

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
    Done(Box<PreAnalysis>),
}

/// A frame's pre-analysis being measured.
#[derive(Debug)]
pub(super) struct PreRun {
    pub(super) pass: preanalysis::PrePass,
    /// The last frame's noise estimate.
    source_noise: f32,
}

impl Analyzer {
    /// Begin the next frame's pre-analysis: its border extended when reading
    /// from the analyzer's own buffer (`from_fetch == false`), the static
    /// limits from `source_noise`. The pass fills the frame's half level
    /// from the input whether or not its search reads it: the scene's
    /// change is measured on it, and a coded frame leaves it in its
    /// reference slots for the frames predicted from them.
    pub(super) fn start_pre(
        &mut self,
        source_noise: f32,
        from_fetch: bool,
        timer: &mut impl StageTimer,
    ) -> PreRun {
        let next = &mut self.frames[self.next];
        if !from_fetch {
            timed(timer, Stage::Ingest, || replicate_edges(&mut next.picture));
        }
        let size = (next.picture.width(), next.picture.height());
        PreRun {
            pass: preanalysis::PrePass::new(size, source_noise, self.row_marks),
            source_noise,
        }
    }

    /// Measure `run`'s rows up to block row `end` against the reference in
    /// `slot`, reading the current frame from `cur` (or from `self.frames[self.next]`
    /// when `cur` is `None`), with `motion` the whole frame's search behind them
    /// ([`Analyzer::next_frame_pre`]).
    pub(super) fn measure_pre(
        &mut self,
        cur: Option<&mut SourceFetch<'_>>,
        run: &mut PreRun,
        (slot, refs): (usize, &ReferencePictures<'_>),
        end: usize,
        motion: Option<&mut RowMotion<'_>>,
    ) {
        let dsp = &self.dsp;
        let search = self.search;
        // The slot's reconstruction for the residual SADs, its source's
        // half level for the scene's change.
        let noise_sigma = run.source_noise;
        let prev_levels = self.levels.of(slot);
        let prev = prev_levels
            .zip(refs[slot])
            .map_or(PreReference::None, |(levels, picture)| {
                PreReference::Reconstruction {
                    picture,
                    scene: SceneReference {
                        half: levels.half(),
                        noise_sigma,
                    },
                }
            });
        let InputFrame { picture, pyramid } = &mut self.frames[self.next];
        let size = (picture.width(), picture.height());
        let run_step = |fetch: &mut SourceFetch<'_>| {
            if let (Some(motion), Some(reference)) = (motion, prev.picture().zip(prev_levels)) {
                motion.search_by_rows(
                    dsp,
                    (size, pyramid),
                    reference,
                    (&mut run.pass, fetch, prev),
                    search,
                );
            } else {
                run.pass
                    .run_to(dsp, (fetch, prev), end, pyramid.half_to_fill());
            }
        };
        if let Some(fetch) = cur {
            run_step(fetch);
        } else {
            let coded = (size.0.next_multiple_of(SB), size.1.next_multiple_of(SB));
            let mut whole = SourceFetch::whole(Source::from_bordered_picture(picture, coded));
            run_step(&mut whole);
        }
    }
}

/// The motion search of a frame run superblock row by superblock row right
/// behind its pre-analysis ([`Analyzer::next_frame_pre`]).
pub(super) struct RowMotion<'a> {
    pub(super) seeds: Option<SeedView<'a>>,
    pub(super) noise_sigma: f32,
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
        (pass, cur, prev): (
            &mut preanalysis::PrePass,
            &mut SourceFetch<'_>,
            PreReference<'_>,
        ),
        config: SearchConfig,
    ) {
        let (width, height) = size;
        let coded = (width.next_multiple_of(SB), height.next_multiple_of(SB));
        let mut search = RowSearch::new(width, height, config.hme_level1);
        let mut sb_rows = 0;
        while !search.is_done() {
            let y0 = sb_rows * SB;
            sb_rows += 1;
            pass.run_to(
                dsp,
                (cur, prev),
                sb_rows * SB / preanalysis::BLOCK,
                pyramid.half_to_fill(),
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
            search.search_row(dsp, &inputs);
        }
        self.fields = Some(search.finish());
    }
}
