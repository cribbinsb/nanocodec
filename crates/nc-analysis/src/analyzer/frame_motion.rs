//! The analyzer's whole-frame motion search, run when the search did not
//! run row by row behind pre-analysis ([`super::pre_rows`]), and the
//! [`MotionInputs`] both read: the current frame's luma from the caller's
//! frame by fetch, or from the analyzer's own bordered buffer.

use nc_common::{Picture, PlaneIndex, Source, SourceFetch, SourcePlane};
use nc_dsp::Dsp;

use super::{SeedView, SourceFrame, Stage, StageTimer, timed};
use crate::effort::MotionEffort;
use crate::global::GlobalMotion;
use crate::grid::Grid;
use crate::motion::{self, MotionInputs, SB, SearchConfig};
use crate::mv::Mv;
use crate::preanalysis::PreAnalysis;
use crate::pyramid::Pyramid;

/// Run full-frame motion search when row-interleaved search did not run.
#[expect(
    clippy::too_many_arguments,
    reason = "internal helper extracted from Analyzer::analyze_with"
)]
pub(super) fn search_frame_motion(
    dsp: &Dsp,
    cur_fetch: Option<&mut SourceFetch<'_>>,
    (size, cur): ((usize, usize), &SourceFrame),
    (prev, prev_levels): (&Picture, &Pyramid),
    pre: &PreAnalysis,
    (seeds, external_hme): (Option<SeedView<'_>>, Option<&Grid<Mv>>),
    (config, noise_sigma): (SearchConfig, f32),
    timer: &mut impl StageTimer,
) -> (motion::MotionFields, MotionEffort) {
    let mut effort = MotionEffort::default();
    let fields = timed(timer, Stage::Motion, || {
        if let Some(fetch) = cur_fetch {
            // `search_fetch` replaces `cur` with each SB row's fetch: the
            // analyzer's own buffer (not written for this input) is never read.
            let unread = SourcePlane::from_area(
                cur.picture.plane(PlaneIndex::Y).view(),
                (0, 0),
                size.0,
                size.1,
            );
            let inputs = motion_inputs(
                (size, unread, &cur.pyramid),
                (prev, prev_levels),
                pre,
                (seeds, external_hme),
                (config, noise_sigma),
            );
            motion::search_fetch(dsp, fetch, &inputs, &mut effort)
        } else {
            let coded = (size.0.next_multiple_of(SB), size.1.next_multiple_of(SB));
            let source = Source::from_bordered_picture(&cur.picture, coded);
            let inputs = motion_inputs(
                (size, *source.plane(PlaneIndex::Y), &cur.pyramid),
                (prev, prev_levels),
                pre,
                (seeds, external_hme),
                (config, noise_sigma),
            );
            motion::search(dsp, &inputs, &mut effort)
        }
    });
    (fields, effort)
}

/// What the motion search of `cur` against `reference` reads.
pub(super) fn motion_inputs<'a>(
    (size, cur, cur_levels): ((usize, usize), SourcePlane<'a>, &'a Pyramid),
    (reference, reference_levels): (&'a Picture, &'a Pyramid),
    pre: &'a PreAnalysis,
    (seeds, external_hme): (Option<SeedView<'a>>, Option<&'a Grid<Mv>>),
    (config, noise_sigma): (SearchConfig, f32),
) -> MotionInputs<'a> {
    MotionInputs {
        size,
        cur,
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
