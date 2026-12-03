//! The analyzer's side of [`MotionAnalysis::scene_matches`]: whether a
//! frame's blocks are matched source against source (`source_match.rs`),
//! and the two pictures that match reads.

use nc_common::SourceFetch;

use super::{Analyzer, MotionAnalysis, Stage, StageTimer, timed};
use crate::preanalysis::PreAnalysis;
use crate::pyramid::Pyramid;
use crate::source_match::{self, SceneMatching, SourceLevels};

impl Analyzer {
    /// Whether the next frame's blocks are matched source against source
    /// at their vectors ([`MotionAnalysis::scene_matches`]), which
    /// [`MotionAnalysis::scene_blocks`] reads against the reconstruction.
    /// Off by default and set frame by frame: the match is a pass over
    /// every block with a vector, paid only on a frame whose analysis
    /// a per-block reader of the scene's motion will read.
    pub fn set_scene_matches(&mut self, measure: bool) {
        self.scene_matches = if measure {
            SceneMatching::Measured
        } else {
            SceneMatching::Off
        };
    }

    /// Fill the [`MotionAnalysis::scene_matches`] of `motion`, frame
    /// searched against `slot`, when asked for. The input's luma comes
    /// from `fetch` (the caller's frame, read in place).
    pub(super) fn measure_scene_matches(
        &mut self,
        motion: Option<&mut MotionAnalysis>,
        pre: &PreAnalysis,
        slot: usize,
        fetch: &mut SourceFetch<'_>,
        timer: &mut impl StageTimer,
    ) {
        let asked = self.scene_matches == SceneMatching::Measured;
        let reference = self.levels.of(slot).filter(|_| asked).map(Pyramid::half);
        let (Some(motion), Some(reference)) = (motion, reference) else {
            return;
        };
        let (width, height) = self.size;
        let luma = fetch
            .fetch_luma(0..width, 0..height)
            .block(0, 0, width, height);
        let levels = SourceLevels {
            luma,
            reference: reference.view(),
        };
        let scratch = (&self.dsp, &mut self.phase_levels);
        motion.scene_matches = timed(timer, Stage::Motion, || {
            source_match::scene_matches(&motion.fine, pre, &levels, scratch)
        });
    }
}
