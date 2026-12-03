//! The analyzer's whole-frame motion search, run when the search did not
//! run row by row behind pre-analysis ([`super::pre_rows`]), and the
//! [`MotionInputs`] both read; the current frame's luma comes from the
//! caller's frame, fetched one superblock row at a time.

use nc_common::{Picture, PlaneIndex, SourceFetch};
use nc_dsp::Dsp;

use super::{SeedView, Stage, StageTimer, timed};
use crate::global::GlobalMotion;
use crate::grid::Grid;
use crate::motion::{self, MotionInputs, SearchConfig};
use crate::mv::Mv;
use crate::preanalysis::PreAnalysis;
use crate::pyramid::Pyramid;

/// Run full-frame motion search when row-interleaved search did not run.
#[expect(
    clippy::too_many_arguments,
    reason = "internal helper extracted from Analyzer::analyze_source_spatial"
)]
pub(super) fn search_frame_motion(
    dsp: &Dsp,
    cur: &mut SourceFetch<'_>,
    (size, cur_levels): ((usize, usize), &Pyramid),
    (prev, prev_levels): (&Picture, &Pyramid),
    pre: &PreAnalysis,
    (seeds, external_hme): (Option<SeedView<'_>>, Option<&Grid<Mv>>),
    (config, noise_sigma): (SearchConfig, f32),
    timer: &mut impl StageTimer,
) -> motion::MotionFields {
    timed(timer, Stage::Motion, || {
        let inputs = motion_inputs(
            (size, cur_levels),
            (prev, prev_levels),
            pre,
            (seeds, external_hme),
            (config, noise_sigma),
        );
        motion::search_fetch(dsp, cur, &inputs)
    })
}

/// What the motion search of the input (`size`, its levels `cur_levels`)
/// against `reference` reads, besides the input's luma.
pub(super) fn motion_inputs<'a>(
    (size, cur_levels): ((usize, usize), &'a Pyramid),
    (reference, reference_levels): (&'a Picture, &'a Pyramid),
    pre: &'a PreAnalysis,
    (seeds, external_hme): (Option<SeedView<'a>>, Option<&'a Grid<Mv>>),
    (config, noise_sigma): (SearchConfig, f32),
) -> MotionInputs<'a> {
    MotionInputs {
        size,
        prev: reference.plane(PlaneIndex::Y),
        cur_quarter: cur_levels.quarter(),
        prev_quarter: reference_levels.quarter(),
        cur_half: cur_levels.half(),
        prev_half: reference_levels.half(),
        pre,
        last_hme: seeds.map(|s| s.hme),
        external_hme,
        last_32x32: seeds.map(|s| s.field_32x32),
        last_16x16: seeds.map(|s| s.field_16x16),
        last_global: seeds.map_or(GlobalMotion::NONE, |s| s.global),
        config,
        noise_sigma,
    }
}
