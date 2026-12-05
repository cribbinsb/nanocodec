//! The static copy's state and map rules.

use super::*;
use crate::coded_blocks::{Carry, CarrySource};
use nc_analysis::grid::Grid;
use nc_analysis::preanalysis::BlockStats;

/// A 64x32 picture: 4 x 2 units, 8 x 4 scene cells.
const SIZE: (usize, usize) = (64, 32);
const SLOT_0: ReferenceLink = ReferenceLink {
    slot: 0,
    distance: 1,
};

/// A scene whose cells changed by `change(col, row)` against a static
/// limit of 100.
fn scene(change: impl Fn(usize, usize) -> u16) -> PreAnalysis {
    let cells = (0..32)
        .map(|i| BlockStats::new(0, 0, Some(change(i % 8, i / 8)), false))
        .collect();
    PreAnalysis::from_blocks_with_limit(Grid::from_cells(8, 4, cells), 100)
}

fn coding(refined_scale: f32, step: f32, reference: ReferenceLink) -> CopyCoding {
    CopyCoding {
        refined_scale,
        change_scale: 1.,
        step,
        reference,
        offered: true,
        recorded: true,
    }
}

fn block(origin: (usize, usize), side: usize, copy: bool, step: f64, share: f32) -> CodedBlock {
    let carry = Carry {
        mv: (0, 0),
        from: CarrySource::Primary,
        share,
    };
    CodedBlock::new(origin, (side, side), (copy, step), Some(carry))
}

/// A state after a key at `step`.
fn keyed(step: f32) -> StaticCopy {
    let mut state = StaticCopy::default();
    state.begin_coding(coding(1., step, SLOT_0), None, SIZE);
    state.observe(FrameOutcome::Key { step }, SlotMask::only(0));
    state
}

/// Code an inter frame of `blocks` over `pre` at `step` into slot 0.
fn inter(state: &mut StaticCopy, pre: &PreAnalysis, step: f32, blocks: &[CodedBlock]) {
    state.begin_coding(coding(1., step, SLOT_0), Some(pre), SIZE);
    let outcome = FrameOutcome::Inter {
        blocks,
        reference: SLOT_0,
    };
    state.observe(outcome, SlotMask::only(0));
}

#[test]
fn step_codes_are_monotone() {
    assert!(step_code(8.) < step_code(8.5));
    assert_eq!(step_code(8.), step_code(8.));
    assert!(step_code(1e9) < COPIES_ONLY);
}

#[test]
fn a_static_area_refined_by_its_key_is_copied_and_a_changed_one_is_not() {
    let mut state = keyed(8.);
    // The left half static, the right half changed.
    let pre = scene(|col, _| if col < 4 { 0 } else { 500 });
    state.begin_coding(coding(1., 8., SLOT_0), Some(&pre), SIZE);
    assert!(state.covers(&Block::square(0, 0, 5)));
    assert!(state.covers(&Block::square(16, 16, 4)));
    assert!(!state.covers(&Block::square(32, 0, 4)));
    assert!(!state.covers(&Block::square(0, 0, 6)), "past the picture");
}

#[test]
fn a_starved_key_is_not_refined_at_a_finer_step() {
    let mut state = keyed(40.);
    let pre = scene(|_, _| 0);
    state.begin_coding(coding(1., 8., SLOT_0), Some(&pre), SIZE);
    assert!(!state.covers(&Block::square(0, 0, 4)));
    // A looser scale accepts it.
    state.begin_coding(coding(8., 8., SLOT_0), Some(&pre), SIZE);
    assert!(state.covers(&Block::square(0, 0, 4)));
}

#[test]
fn a_coding_refines_a_copy_keeps_and_a_change_or_a_moving_skip_unrefines() {
    let mut state = keyed(40.);
    let pre = scene(|col, _| if col < 2 { 500 } else { 0 });
    let blocks = [
        // Unit 0: copied while its source changed.
        block((0, 0), 16, true, 8., 1.),
        // Unit 1: coded with a residual at 8.
        block((16, 0), 16, false, 8., 0.5),
        // Unit 2: a skip at another vector.
        block((32, 0), 16, false, 8., 1.),
        // Unit 3: a copy of a static source.
        block((48, 0), 16, true, 8., 1.),
    ];
    inter(&mut state, &pre, 8., &blocks);
    let still = scene(|_, _| 0);
    state.begin_coding(coding(5., 8., SLOT_0), Some(&still), SIZE);
    assert!(!state.covers(&Block::square(0, 0, 4)));
    assert!(state.covers(&Block::square(16, 0, 4)));
    assert!(!state.covers(&Block::square(32, 0, 4)));
    assert!(
        state.covers(&Block::square(48, 0, 4)),
        "kept the key's 40 within 5 x 8"
    );
    state.begin_coding(coding(1., 8., SLOT_0), Some(&still), SIZE);
    assert!(
        !state.covers(&Block::square(48, 0, 4)),
        "40 is not within 8"
    );
}

#[test]
fn a_unit_coded_in_pieces_takes_its_coarsest() {
    let mut state = keyed(8.);
    let pre = scene(|_, _| 0);
    let blocks = [
        block((0, 0), 8, false, 4., 0.5),
        block((8, 0), 8, false, 16., 0.5),
        block((0, 8), 8, true, 4., 1.),
        block((8, 8), 8, false, 4., 0.5),
    ];
    inter(&mut state, &pre, 8., &blocks);
    state.begin_coding(coding(1., 16., SLOT_0), Some(&pre), SIZE);
    assert!(state.covers(&Block::square(0, 0, 4)));
    state.begin_coding(coding(1., 15., SLOT_0), Some(&pre), SIZE);
    assert!(!state.covers(&Block::square(0, 0, 4)));
}

#[test]
fn each_slot_keeps_its_own_picture_and_untrusted_codings_forget() {
    let mut state = keyed(8.);
    let pre = scene(|_, _| 0);
    // A layer-1 frame predicts from slot 0 and replaces slot 1.
    state.begin_coding(coding(1., 8., SLOT_0), Some(&pre), SIZE);
    let outcome = FrameOutcome::Inter {
        blocks: &[block((0, 0), 16, false, 30., 0.5)],
        reference: SLOT_0,
    };
    state.observe(outcome, SlotMask::only(1));
    let slot_1 = ReferenceLink {
        slot: 1,
        distance: 1,
    };
    state.begin_coding(coding(1., 8., slot_1), Some(&pre), SIZE);
    assert!(!state.covers(&Block::square(0, 0, 4)));
    assert!(
        state.covers(&Block::square(16, 0, 4)),
        "slot 1 carries slot 0's state"
    );
    state.begin_coding(coding(1., 8., SLOT_0), Some(&pre), SIZE);
    assert!(state.covers(&Block::square(0, 0, 4)), "slot 0 is untouched");
    // A coding whose blocks are not the layer's own record forgets what it
    // replaces.
    let mut off = coding(1., 8., SLOT_0);
    off.recorded = false;
    state.begin_coding(off, Some(&pre), SIZE);
    let outcome = FrameOutcome::Inter {
        blocks: &[],
        reference: SLOT_0,
    };
    state.observe(outcome, SlotMask::only(0));
    state.begin_coding(coding(1., 8., SLOT_0), Some(&pre), SIZE);
    assert!(!state.covers(&Block::square(0, 0, 4)));
}

#[test]
fn the_parameter_off_offers_nothing() {
    let mut state = keyed(8.);
    let pre = scene(|_, _| 0);
    state.begin_coding(coding(0., 8., SLOT_0), Some(&pre), SIZE);
    assert!(!state.keeps_state());
    assert!(!state.covers(&Block::square(0, 0, 4)));
}

#[test]
fn a_frame_with_little_static_area_copies_nothing_and_forgets() {
    let mut state = keyed(8.);
    // One unit of eight static: under MIN_STATIC_SHARE.
    let pre = scene(|col, row| if col < 2 && row < 2 { 0 } else { 500 });
    state.begin_coding(coding(1., 8., SLOT_0), Some(&pre), SIZE);
    assert!(!state.covers(&Block::square(0, 0, 4)));
    assert!(!state.keeps_state());
    let outcome = FrameOutcome::Inter {
        blocks: &[],
        reference: SLOT_0,
    };
    state.observe(outcome, SlotMask::only(0));
    let still = scene(|_, _| 0);
    state.begin_coding(coding(1., 8., SLOT_0), Some(&still), SIZE);
    assert!(
        !state.covers(&Block::square(0, 0, 4)),
        "the slot was forgotten"
    );
}
