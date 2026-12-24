//! Temporal vector candidates of a picture between its two references
//! (`use_ref_frame_mvs`, AV1 §7.9): the vectors its references keep, projected
//! onto it by `crate::motion_field`, which the decoder shares. In a pair the
//! following anchor's vectors cross the picture between, so half of each is
//! that picture's own motion, and the vector list offers it for a few bits
//! where no coded neighbour moves alike.
//!
//! SVT-AV1 and libaom use the field in their random-access presets and not in
//! real-time low delay, where it repeats what the neighbours say; streams coded in
//! display order do not signal it here either.
//!
//! Measured in pairs, medium, 16 dev clips x 4 rates, strict CBR: J -3.6 % for
//! about 10 % more instructions (longer lists offer more vectors to try); fixed
//! QP, 5 clips: -1.9 % for 7.8 %.

use std::ops::Range;
use std::sync::Arc;

use super::Av1Backend;
use crate::display_order::{ORDER_HINT_BITS, relative_distance};
use crate::modeinfo::{Av1Mv, ModeInfo, ModeInfoGrid};
use crate::motion_field::{
    LAST_FRAME, LAST2_FRAME, MAX_PROJECTION_DISTANCE, MotionField, ProjectedMv, ProjectionSource,
    SavedMotion, SavedMv, TOTAL_REFS, TemporalField, project_mv, reference_sides,
};
use crate::mvref::quarter_precision;
use crate::obu::{FrameKind, reference_slots};
use nc_encoder::{EncoderConfig, MAX_REFERENCE_SLOTS, ReferenceLink, SlotMask};

/// 8x8 units per superblock row.
const SUPERBLOCK_UNITS: usize = 8;

/// The motion projected onto one 8x8 unit, as vectors into `LAST_FRAME` and
/// `LAST2_FRAME` (§7.10.2.6).
pub(crate) type UnitMotion = [Av1Mv; 2];

/// A unit nothing projects to; no vector component is this large.
pub(crate) const NO_MOTION: UnitMotion = [Av1Mv {
    row: i16::MIN,
    col: i16::MIN,
}; 2];

/// The current picture's projected motion, one superblock row at a time. Both
/// vectors of a unit are worked out once here, not per block and list.
#[derive(Debug, Default)]
pub(crate) struct FrameMotion {
    units: Vec<UnitMotion>,
    columns: usize,
}

impl FrameMotion {
    /// Row `y8` of 8x8 units, in the superblock row last projected.
    #[inline]
    pub(crate) fn row(&self, y8: usize) -> &[UnitMotion] {
        let start = y8 % SUPERBLOCK_UNITS * self.columns;
        &self.units[start..start + self.columns]
    }

    /// Take rows `rows` of `field`, whose references lie `distances` pictures
    /// before this one. A run of units that moves alike is worked out once.
    fn take(&mut self, field: &MotionField, distances: [i32; 2], rows: Range<usize>) {
        self.units.clear();
        let mut held = (ProjectedMv::NONE, NO_MOTION);
        for y8 in rows {
            let row = field.row(y8);
            self.columns = row.len();
            self.units.extend(row.iter().map(|&unit| {
                if unit != held.0 {
                    let to =
                        |distance| quarter_precision(project_mv(unit.mv, distance, unit.offset));
                    let motion = if unit.offset == 0 {
                        NO_MOTION
                    } else {
                        distances.map(to)
                    };
                    held = (unit, motion);
                }
                held.1
            }));
        }
    }
}

/// What a slot's picture leaves to project.
#[derive(Debug)]
struct SlotMotion {
    order_hint: u32,
    /// The order hints of its references, by name.
    ref_order_hints: [u32; TOTAL_REFS],
    /// `None` for a key picture.
    motion: Option<SavedMotion>,
}

/// The kept vectors of each slot, and the current picture's field.
#[derive(Debug, Default)]
pub(super) struct TemporalMotion {
    slots: [Option<Arc<SlotMotion>>; MAX_REFERENCE_SLOTS],
    order_hint: u32,
    /// The pictures behind the current one's reference names; none in a picture
    /// without the field.
    sources: [Option<Arc<SlotMotion>>; TOTAL_REFS],
    /// Pictures from `LAST_FRAME` and from `LAST2_FRAME` to the current one
    /// (negative: the reference is shown after it), clamped as §7.9.3 asks.
    distances: [i32; 2],
    field: MotionField,
    motion: FrameMotion,
}

impl TemporalMotion {
    /// The state of a stream of `config`, where it has a frame of delay.
    pub(super) fn for_stream(config: &EncoderConfig) -> Option<Self> {
        nc_encoder::delays_output(&config.params).then(Self::default)
    }

    /// The order hints behind reference names `slots` (`ref_frame_idx`).
    fn order_hints(&self, slots: &[usize]) -> [u32; TOTAL_REFS] {
        let mut hints = [0; TOTAL_REFS];
        for (hint, &slot) in hints[LAST_FRAME..].iter_mut().zip(slots) {
            *hint = self.slots[slot].as_ref().map_or(0, |kept| kept.order_hint);
        }
        hints
    }

    /// Start the picture shown at `order_hint`, of `mi` 4x4 units, whose
    /// reference names stand for `slots`.
    fn start_frame(&mut self, order_hint: u32, mi: (usize, usize), slots: &[usize]) {
        self.order_hint = order_hint;
        for (source, &slot) in self.sources[LAST_FRAME..].iter_mut().zip(slots) {
            source.clone_from(&self.slots[slot]);
        }
        let hints = self.order_hints(slots);
        self.distances = [LAST_FRAME, LAST2_FRAME].map(|name| {
            relative_distance(ORDER_HINT_BITS, order_hint, hints[name])
                .clamp(-MAX_PROJECTION_DISTANCE, MAX_PROJECTION_DISTANCE)
        });
        self.field.resize(mi);
    }

    /// Project the row of superblocks starting at row `mi_row` of 4x4 units.
    fn start_superblock_row(&mut self, mi: (usize, usize), mi_row: usize) {
        let sources = self.sources.each_ref().map(|source| {
            source.as_ref().map(|kept| ProjectionSource {
                order_hint: kept.order_hint,
                ref_order_hints: &kept.ref_order_hints,
                motion: kept.motion.as_ref(),
            })
        });
        let first = mi_row / 2;
        let rows = first..(first + SUPERBLOCK_UNITS).min(mi.1 / 2);
        TemporalField::new(
            &mut self.field,
            ORDER_HINT_BITS,
            mi,
            self.order_hint,
            &sources,
        )
        .project_rows(0..mi.0 / 2, rows.clone());
        self.motion.take(&self.field, self.distances, rows);
    }

    /// Keep the vectors of the committed picture in the slots it `refresh`es (none
    /// of an intra picture, which names no `slots`).
    fn commit(&mut self, grid: &ModeInfoGrid, order_hint: u32, slots: &[usize], refresh: SlotMask) {
        let intra = slots.is_empty();
        let ref_order_hints = self.order_hints(slots);
        let kept = Arc::new(SlotMotion {
            order_hint,
            ref_order_hints,
            motion: (!intra).then(|| {
                let sides = reference_sides(ORDER_HINT_BITS, order_hint, &ref_order_hints);
                kept_motion(grid, sides)
            }),
        });
        for (slot, held) in self.slots.iter_mut().enumerate() {
            if refresh.contains(slot) {
                *held = Some(Arc::clone(&kept));
            }
        }
    }
}

/// The vectors a coded picture keeps (§7.19): each 8x8 unit's is that of its last
/// 4x4 unit's block, one run per block and row.
fn kept_motion(grid: &ModeInfoGrid, sides: [bool; TOTAL_REFS]) -> SavedMotion {
    let mut kept = SavedMotion::new(grid.mi_cols, grid.mi_rows);
    kept.fill_rows(|x8, y8| {
        let (row, col) = (2 * y8 + 1, 2 * x8 + 1);
        let cell = grid.at(row, col);
        (
            kept_vector(grid, (row, col), *cell, sides),
            cell.width_mi().div_ceil(2),
        )
    });
    kept
}

fn kept_vector(
    grid: &ModeInfoGrid,
    (row, col): (usize, usize),
    cell: ModeInfo,
    sides: [bool; TOTAL_REFS],
) -> SavedMv {
    if !cell.is_inter() {
        return SavedMv::NONE;
    }
    let (last, last2) = (LAST_FRAME as i8, LAST2_FRAME as i8);
    if cell.is_compound() {
        SavedMv::of([last, last2], [cell.mv, grid.mv2_at(row, col)], sides)
    } else {
        let name = if cell.is_last2_only() { last2 } else { last };
        SavedMv::of([name, 0], [cell.mv; 2], sides)
    }
}

impl Av1Backend {
    /// `ref_frame_idx` of the current picture; none for a key.
    fn named_slots(&self) -> Option<[usize; TOTAL_REFS - 1]> {
        (self.kind == FrameKind::Inter).then(|| {
            reference_slots(
                self.references.reference.slot,
                self.references.secondary.map(|link| link.slot),
                self.context_slot(),
            )
        })
    }

    /// Whether the current picture's vector lists take temporal candidates
    /// (`use_ref_frame_mvs`). Not under intra refresh: after a loss the
    /// decoder's field differs, and with it the length of a vector list, which
    /// the symbols' contexts follow.
    pub(super) fn uses_motion_field(&self) -> bool {
        self.temporal_motion.is_some()
            && !self.past_independent()
            && self.kind == FrameKind::Inter
            && self.params.temporal_mv >= 0.5
            && self.spatial.as_ref().is_none_or(|sp| {
                // Vectors of another layer's picture, of another size, are not
                // projected (§7.9.2).
                let own = |link: ReferenceLink| {
                    sp.slot_layer[link.slot] == Some(sp.current_layer.spatial_id)
                };
                own(self.references.reference) && self.references.secondary.is_none_or(own)
            })
    }

    /// The field the current picture's vector lists read, where it has one.
    #[inline]
    pub(super) fn frame_motion(&self) -> Option<&FrameMotion> {
        self.temporal_motion
            .as_ref()
            .filter(|_| self.uses_motion_field())
            .map(|temporal| &temporal.motion)
    }

    /// Start the current picture's field, once its order hint is known.
    pub(super) fn start_motion_field(&mut self) {
        if !self.uses_motion_field() {
            return;
        }
        let mi = self.grids.mode_info.size();
        let slots = self.named_slots();
        if let (Some(temporal), Some(order), Some(slots)) =
            (&mut self.temporal_motion, &self.order, slots)
        {
            temporal.start_frame(order.current(), mi, &slots);
        }
    }

    /// Project the vectors of the superblock row at `mi_row`, before its first
    /// block is decided.
    pub(super) fn project_superblock_row(&mut self, mi_row: usize) {
        if !self.uses_motion_field() {
            return;
        }
        let mi = self.grids.mode_info.size();
        if let Some(temporal) = &mut self.temporal_motion {
            temporal.start_superblock_row(mi, mi_row);
        }
    }

    /// Keep the committed picture's vectors where a later one can project them:
    /// not those of a picture no other refers to.
    pub(super) fn keep_motion(&mut self, refresh: SlotMask) {
        if self.references.secondary_follows() && self.kind == FrameKind::Inter {
            return;
        }
        let slots = self.named_slots();
        if let (Some(temporal), Some(order)) = (&mut self.temporal_motion, &self.order) {
            let slots = slots.as_ref().map_or(&[][..], |slots| &slots[..]);
            temporal.commit(&self.grids.mode_info, order.current(), slots, refresh);
        }
    }
}
