//! The opening scene's profile, for the start-up look-ahead
//! (`nc_encoder::startup_lookahead`): how far the camera moves and how much
//! of the picture is unchanged between a stream's first two frames,
//! measured before the first is coded.
//!
//! Nothing is coded yet and no frame is kept, so the two frames meet as
//! levels, like every other pair the analysis matches source against
//! source: the first frame's are the ones its own pre-analysis just filled
//! (the analyzer's input levels), the second frame's are all the caller
//! kept of it ([`Pyramid::build_view`] over its luma, read in place). The
//! measurements are the analysis' own, on those levels:
//!
//! - the static share is the scene pass' (`scene_change.rs`): each 8x8
//!   block's change between the two half levels against the static limit
//!   of the first frame's noise;
//! - the camera's motion is the fit (`global.rs`) of the quarter-level
//!   search's vectors (`motion::search_levels`, in luma samples, zero for a
//!   superblock whose blocks are all static), with the first frame's block
//!   statistics judging texture.
//!
//! The first frame is the one searched (its statistics are at hand), so the
//! vectors point from the second frame back to the first: the profile reads
//! only the displacement's size, which is the same either way.

use super::Analyzer;
use crate::global;
use crate::motion::{self, SB, SearchConfig};
use crate::preanalysis::BlockStats;
use crate::pyramid::Pyramid;
use crate::scene_change::{ScenePass, SceneReference};

/// Block rows one strip of the scene pass measures ([`ScenePass::strip`]).
const STRIP_ROWS: usize = 2;
/// 8x8 blocks along a superblock's edge.
const BLOCKS_PER_SB: usize = SB / crate::preanalysis::BLOCK;

/// The opening scene between a stream's first two frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StartupProfile {
    /// The camera's largest displacement over the picture, in luma samples
    /// ([`global::GlobalMotion::peak_displacement`]).
    pub peak_displacement: f32,
    /// The share of 8x8 blocks that did not change, `[0.0, 1.0]`.
    pub static_share: f32,
}

impl Analyzer {
    /// The profile between the frame just analysed (a stream's first: its
    /// levels are still this analyzer's input levels) and the frame whose
    /// levels are `next`, searched as `config` says. Builds whatever level
    /// or border of either the search reads. `None` where there is no
    /// analysed frame, either side's half level is missing, or `next` is
    /// of another frame size.
    pub fn startup_profile(
        &mut self,
        next: &mut Pyramid,
        config: SearchConfig,
    ) -> Option<StartupProfile> {
        let first = self.last.as_ref()?;
        let size = |levels: &Pyramid| (levels.half().width(), levels.half().height());
        let comparable = self.input_levels.holds_half()
            && next.holds_half()
            && size(&self.input_levels) == size(next);
        if !comparable {
            return None;
        }
        let dsp = self.dsp;
        // The scene pass sets static flags on the grid it is given: a copy,
        // so the first frame's own analysis keeps none (it has no reference).
        let mut blocks = first.pre.blocks.clone();
        let scene = SceneReference {
            half: next.half(),
            noise_sigma: first.noise_sigma,
        };
        let mut pass = ScenePass::new(blocks.cols(), &scene);
        // Each block's change (a level SAD): written by the pass, not read here.
        let mut changes = vec![0; blocks.cells().len()];
        let mut still = 0;
        for strip in 0..blocks.rows().div_ceil(STRIP_ROWS) {
            let levels = (self.input_levels.half(), next.half());
            still += pass.strip(&dsp, levels, strip, (&mut blocks, &mut changes));
        }
        let static_share = still as f32 / blocks.cells().len().max(1) as f32;

        let level1 = config.runs_level1(&first.pre);
        for levels in [&mut self.input_levels, &mut *next] {
            levels.build_quarter(&dsp);
            if level1 {
                levels.ensure_half_border();
            }
        }
        let all_static = |sb_col: usize, sb_row: usize| {
            let (c0, r0) = (sb_col * BLOCKS_PER_SB, sb_row * BLOCKS_PER_SB);
            (r0..(r0 + BLOCKS_PER_SB).min(blocks.rows())).all(|row| {
                let run = blocks.row_run(c0, row, BLOCKS_PER_SB);
                run.iter().all(BlockStats::is_static)
            })
        };
        let vectors = motion::search_levels(
            &dsp,
            (&config, level1),
            self.size,
            (&self.input_levels, next),
            all_static,
        );
        let (width, height) = self.size;
        let camera = global::fit(&vectors, SB, &blocks, width, height);
        Some(StartupProfile {
            peak_displacement: camera.peak_displacement(width, height),
            static_share,
        })
    }
}

#[cfg(test)]
mod tests {
    use nc_common::{Picture, PlaneIndex};
    use nc_dsp::Dsp;

    use super::{Analyzer, Pyramid, SearchConfig, StartupProfile};
    use crate::analyzer::{NO_REFERENCE_PICTURES, NoTimer};
    use crate::link::FrameLink;
    use crate::picture_input::analyze_picture;

    const WIDTH: usize = 320;
    const HEIGHT: usize = 192;

    /// Edge of the texture's cells, luma samples: wide enough that the
    /// quarter level still tells neighbouring cells apart.
    const CELL: usize = 12;

    /// A texture of [`CELL`]-square cells of unrelated values (no period a
    /// search could lock onto), shifted `shift` luma samples to the right.
    fn frame(shift: usize) -> Picture {
        let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
        let mut luma = picture.plane_mut(PlaneIndex::Y).view_mut();
        for y in 0..HEIGHT {
            for (x, sample) in luma.row_mut(y).iter_mut().enumerate() {
                let (cell_x, cell_y) = ((x + WIDTH - shift) / CELL, y / CELL);
                let mixed = (cell_x * 0x9E37 + cell_y * 0x79B9) ^ (cell_x * cell_y * 0x85EB);
                *sample = (40 + (mixed >> 3) % 176) as u8;
            }
        }
        picture
    }

    /// The profile between `first`, analysed as a stream's first frame, and
    /// the levels of `next`.
    fn profile(first: &Picture, next: &Picture) -> StartupProfile {
        let dsp = Dsp::new();
        let mut analyzer = Analyzer::new(WIDTH, HEIGHT, dsp).unwrap();
        analyze_picture(
            &mut analyzer,
            first,
            FrameLink::PREVIOUS,
            &NO_REFERENCE_PICTURES,
            &mut NoTimer,
        );
        let mut levels = Pyramid::new(WIDTH, HEIGHT).unwrap();
        levels.build(&dsp, next.plane(PlaneIndex::Y));
        analyzer
            .startup_profile(&mut levels, SearchConfig::default())
            .expect("both frames have levels")
    }

    #[test]
    fn a_repeated_frame_is_still() {
        let still = profile(&frame(0), &frame(0));
        assert_eq!(still.peak_displacement, 0.0);
        assert!((still.static_share - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn a_pan_reads_its_displacement_in_luma_samples() {
        for shift in [8, 16, 40] {
            let pan = profile(&frame(0), &frame(shift));
            assert!(
                (pan.peak_displacement - shift as f32).abs() <= 2.0,
                "a {shift}-sample pan read {}",
                pan.peak_displacement
            );
            assert!(pan.static_share < 0.2, "share {}", pan.static_share);
        }
    }

    #[test]
    fn levels_of_another_size_give_no_profile() {
        let dsp = Dsp::new();
        let mut analyzer = Analyzer::new(WIDTH, HEIGHT, dsp).unwrap();
        let first = frame(0);
        analyze_picture(
            &mut analyzer,
            &first,
            FrameLink::PREVIOUS,
            &NO_REFERENCE_PICTURES,
            &mut NoTimer,
        );
        let small = Picture::new(WIDTH / 2, HEIGHT, 0).unwrap();
        let mut levels = Pyramid::new(WIDTH / 2, HEIGHT).unwrap();
        levels.build(&dsp, small.plane(PlaneIndex::Y));
        assert!(
            analyzer
                .startup_profile(&mut levels, SearchConfig::default())
                .is_none()
        );
    }
}
