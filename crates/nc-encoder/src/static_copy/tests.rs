//! The static copy's map rules.

use super::*;
use nc_analysis::grid::Grid;
use nc_analysis::preanalysis::BlockStats;
use nc_analysis::refined::RefinedRule;

/// A 64x32 picture: 4 x 2 units, 8 x 4 cells.
const SIZE: (usize, usize) = (64, 32);
/// The scene's static limit of the fixtures.
const STATIC_LIMIT: u32 = 100;
/// The fixtures' step: the rule below allows 0.1 x 40 = 4 a sample, an 8x8
/// SAD of 256, at scale 1.
const STEP: f32 = 40.;

/// A frame whose cells' change against the reference's source and SAD
/// against its reconstruction are both `sad(col, row)` (the fixture's one
/// number), under a refined rule of 0.1 x the step, no luma or drift term.
fn frame(sad: impl Fn(usize, usize) -> u16) -> PreAnalysis {
    let cells = (0..32)
        .map(|i| BlockStats::new(64 * 128, 0, Some(sad(i % 8, i / 8)), false))
        .collect();
    PreAnalysis::from_blocks_with_limit(Grid::from_cells(8, 4, cells), STATIC_LIMIT)
        .with_refinement(RefinedRule::new(0.1, 0., 1., 0.))
}

fn coding(step_scale: f32) -> CopyCoding {
    CopyCoding {
        step_scale,
        step: STEP,
        offered: true,
    }
}

fn map(pre: &PreAnalysis, coding: CopyCoding) -> StaticCopy {
    let mut copy = StaticCopy::default();
    copy.begin_coding(coding, Some(pre), SIZE);
    copy
}

#[test]
fn a_static_refined_area_is_copied_and_a_changed_one_is_not() {
    // The left half within both limits, the right half over the static one.
    let pre = frame(|col, _| if col < 4 { 50 } else { 500 });
    let copy = map(&pre, coding(1.));
    assert!(copy.covers(&Block::square(0, 0, 5)));
    assert!(copy.covers(&Block::square(16, 16, 4)));
    assert!(!copy.covers(&Block::square(32, 0, 4)));
    assert!(!copy.covers(&Block::square(0, 0, 6)), "past the picture");
}

#[test]
fn a_static_cell_far_from_its_reconstruction_is_not_refined() {
    // Every cell static (SAD 90 under the limit 100) except one at 300: at
    // scale 1 (an 8x8 limit of 256) only the units without it are copied.
    let pre = frame(|col, row| if (col, row) == (3, 1) { 300 } else { 90 });
    let copy = map(&pre, coding(1.));
    assert!(copy.covers(&Block::square(0, 0, 4)));
    assert!(!copy.covers(&Block::square(16, 0, 4)), "holds the far cell");
    assert!(!copy.covers(&Block::square(0, 0, 5)));
    // Static flag first: 300 is over the static limit at any scale.
    assert!(!map(&pre, coding(2.)).covers(&Block::square(16, 0, 4)));
}

#[test]
fn the_scale_sets_how_far_a_copy_may_be_from_the_source() {
    // SAD 90: 1.4 a sample, over 0.1 x 40 x 0.25 = 1 a sample, within 0.1
    // x 40 x 0.5 = 2.
    let pre = frame(|_, _| 90);
    assert!(!map(&pre, coding(0.25)).covers(&Block::square(0, 0, 4)));
    assert!(map(&pre, coding(0.5)).covers(&Block::square(0, 0, 4)));
}

#[test]
fn off_unoffered_or_without_a_reference_nothing_is_copied() {
    let pre = frame(|_, _| 0);
    assert!(!map(&pre, coding(0.)).covers(&Block::square(0, 0, 4)));
    let unoffered = CopyCoding {
        offered: false,
        ..coding(1.)
    };
    assert!(!map(&pre, unoffered).covers(&Block::square(0, 0, 4)));
    let mut copy = StaticCopy::default();
    copy.begin_coding(coding(1.), None, SIZE);
    assert!(!copy.covers(&Block::square(0, 0, 4)));
}

#[test]
fn a_frame_under_the_share_gate_copies_nothing() {
    // One unit column of four static: 25 % of the units.
    let pre = frame(|col, _| if col < 2 { 0 } else { 500 });
    assert!(!map(&pre, coding(1.)).covers(&Block::square(0, 0, 4)));
}

#[test]
fn a_superblock_verdict_answers_its_leaves() {
    let pre = frame(|col, _| if col < 4 { 0 } else { 500 });
    let mut copy = map(&pre, coding(1.));
    assert!(copy.begin_superblock(&Block::square(0, 0, 5)));
    assert!(copy.covers(&Block::square(0, 0, 5)));
    assert!(copy.covers(&Block::square(16, 16, 4)));
    assert!(!copy.begin_superblock(&Block::square(32, 0, 5)));
    assert!(!copy.covers(&Block::square(48, 16, 4)));
}
