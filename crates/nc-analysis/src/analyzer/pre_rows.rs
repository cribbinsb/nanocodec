//! A frame's pre-analysis measured in steps ([`PreRun`]), and the motion
//! search run superblock row by superblock row right behind it
//! ([`RowMotion`]): frame hold reads the rows as they are measured and stops
//! at the first changed block, and the frame's analysis measures the rest
//! with its search behind it, while the rows they share are in cache.

use nc_common::{Picture, SourceFetch};
use nc_dsp::Dsp;

use super::{Analyzer, ReferencePictures, SeedView, frame_motion::motion_inputs};
use crate::motion::{MotionFields, RowSearch, SB, SearchConfig};
use crate::preanalysis::{self, PreAnalysis, PreReference};
use crate::pyramid::Pyramid;
use crate::scene_change::SceneReference;

/// A next frame's pre-analysis, against the reference in `reference_slot`:
/// measured, or measured as far as frame hold needed
/// ([`Analyzer::pre_analyze_source_while`]).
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
    /// Begin the input's pre-analysis: the static limits from
    /// `source_noise`. The pass fills the frame's half level
    /// from the input whether or not its search reads it: the scene's
    /// change is measured on it, and a coded frame leaves it in its
    /// reference slots for the frames predicted from them.
    pub(super) fn start_pre(&self, source_noise: f32) -> PreRun {
        let mut pass = preanalysis::PrePass::new(self.size, self.pre_extras.row_marks);
        pass.set_chroma_cells(self.pre_extras.chroma_cells);
        pass.set_sum_diffs(self.pre_extras.refined.sum_diffs);
        pass.set_quad_maxima(self.pre_extras.refined.quad_maxima);
        PreRun { pass, source_noise }
    }

    /// Measure `run`'s rows up to block row `end` against the reference in
    /// `slot`, reading the input in place from `cur`, with `motion` the
    /// whole frame's search behind them
    /// ([`Analyzer::next_frame_pre`]).
    pub(super) fn measure_pre(
        &mut self,
        cur: &mut SourceFetch<'_>,
        run: &mut PreRun,
        (slot, refs): (usize, &ReferencePictures<'_>),
        end: usize,
        motion: Option<&mut RowMotion<'_>>,
    ) {
        let dsp = &self.dsp;
        let search = self.search;
        // The slot's reconstruction for the residual SADs, and its
        // source's half level, where kept, for the scene's change.
        let noise_sigma = run.source_noise;
        run.pass.set_refinement(self.refinement(noise_sigma));
        let prev =
            self.levels
                .committed_picture(slot, refs)
                .map_or(PreReference::None, |picture| PreReference::Reconstruction {
                    picture,
                    scene: self.levels.of(slot).map(|levels| SceneReference {
                        half: levels.half(),
                        noise_sigma,
                    }),
                });
        let pyramid = &mut self.input_levels;
        let search_levels = self.levels.searchable(slot);
        if let (Some(motion), Some(reference)) = (motion, prev.picture().zip(search_levels)) {
            motion.search_by_rows(
                dsp,
                (self.size, pyramid),
                reference,
                (&mut run.pass, cur, prev),
                search,
            );
        } else {
            run.pass
                .run_to(dsp, (cur, prev), end, pyramid.half_to_fill());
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
            let cur_plane = cur.fetch_luma(0..coded.0, y0..y0 + SB);
            let inputs = motion_inputs(
                (size, pyramid),
                reference,
                pass.so_far(),
                (self.seeds, None),
                (config, self.noise_sigma),
            );
            search.search_row(dsp, cur_plane, &inputs);
        }
        self.fields = Some(search.finish());
    }
}
