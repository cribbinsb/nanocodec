//! Temporal motion vectors: the vectors each frame keeps for later frames
//! (AV1 §7.19 motion field motion vector storage), their projection onto
//! the current frame (§7.9 motion field estimation), and the projection
//! of a projected vector to one of the current block's references
//! (§7.9.3, `get_mv_projection`).
//!
//! Both work on 8x8 units. Follows libaom `av1_copy_frame_mvs`,
//! `av1_setup_motion_field` and `motion_field_projection`
//! (`av1/common/mvref_common.c`, BSD-2-Clause, see `THIRD_PARTY.md`).
use super::frame_header::{
    ALTREF_FRAME, FrameType, GOLDEN_FRAME, LAST_FRAME, SlotHeader, TOTAL_REFS, relative_distance,
};
use super::motion::{INTRA_FRAME, MotionCell};
use super::sequence::Sequence;
use crate::backend::Av1Mv;

/// `REFMVS_LIMIT`: larger vector components are not kept.
const REFMVS_LIMIT: i32 = (1 << 12) - 1;
/// `MAX_FRAME_DISTANCE`: projection distances are clamped to this.
const MAX_FRAME_DISTANCE: i32 = 31;
/// `Div_Mult[]` (§7.9.3): `2^14 / d`.
const DIV_MULT: [i32; 32] = [
    0, 16384, 8192, 5461, 4096, 3276, 2730, 2340, 2048, 1820, 1638, 1489, 1365, 1260, 1170, 1092,
    1024, 963, 910, 862, 819, 780, 744, 712, 682, 655, 630, 606, 585, 564, 546, 528,
];
/// Fraction bits of `Div_Mult`.
const DIV_MULT_BITS: u32 = 14;
/// Bounds of a projected vector component (`MV_LOW + 1`, `MV_UPP - 1`).
const PROJECTED_MV_MAX: i32 = (1 << 14) - 1;
/// 1/8-sample vector units per 8x8 unit, log2.
const UNIT_SHIFT: u32 = 6;
/// How far a projection may move from its source 8x8 column, in 8x8
/// units (`MAX_OFFSET_WIDTH >> 3`; rows may not move out of their
/// superblock row of 8 units, `MAX_OFFSET_HEIGHT` 0).
const MAX_OFFSET_COLUMNS: isize = 8;
const PROJECTION_ROWS: isize = 8;
/// `MFMV_STACK_SIZE`: references projected at most.
const MFMV_STACK_SIZE: i32 = 3;
const LAST2_FRAME: usize = 2;
const BWDREF_FRAME: usize = 5;
const ALTREF2_FRAME: usize = 6;

/// One 8x8 unit's kept vector: its reference (`MfRefFrames`, or
/// `INTRA_FRAME` for none) and vector, aligned to 8 bytes so a block's
/// units are filled with one 64-bit store each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C, align(8))]
pub(crate) struct SavedMv {
    reference: i8,
    mv: Av1Mv,
}

impl SavedMv {
    const NONE: Self = Self {
        reference: INTRA_FRAME,
        mv: Av1Mv::ZERO,
    };
}

/// The vectors a frame keeps (§7.19), one per 8x8 unit.
#[derive(Debug, Clone, Default)]
pub(crate) struct SavedMotion {
    units: Vec<SavedMv>,
    columns: usize,
    rows: usize,
}

impl SavedMotion {
    /// The store of a frame of `mi_cols` x `mi_rows` 4x4 units, empty.
    pub(crate) fn new(mi_cols: usize, mi_rows: usize) -> Self {
        let (columns, rows) = (mi_cols.div_ceil(2), mi_rows.div_ceil(2));
        Self {
            units: vec![SavedMv::NONE; columns * rows],
            columns,
            rows,
        }
    }

    /// Keep the vectors of `cell`, the block at 4x4 unit (`mi_col`,
    /// `mi_row`) covering `w4` x `h4` units inside the frame: the last of
    /// its references that is not ahead of the frame (`side` false) with a
    /// small enough vector.
    pub(crate) fn record(
        &mut self,
        (mi_col, mi_row): (usize, usize),
        (w4, h4): (usize, usize),
        cell: &MotionCell,
        side: [bool; TOTAL_REFS],
    ) {
        let mut kept = SavedMv::NONE;
        for list in 0..2 {
            let reference = cell.refs[list];
            let mv = cell.mv[list];
            let small =
                i32::from(mv.row).abs() <= REFMVS_LIMIT && i32::from(mv.col).abs() <= REFMVS_LIMIT;
            if reference > INTRA_FRAME && !side[reference as usize] && small {
                kept = SavedMv { reference, mv };
            }
        }
        let (x8, y8) = (mi_col >> 1, mi_row >> 1);
        for row in y8..y8 + h4.div_ceil(2) {
            let start = row * self.columns;
            self.units[start + x8..start + x8 + w4.div_ceil(2)].fill(kept);
        }
    }
}

/// The references whose order hint is not behind the frame's
/// (`ref_frame_side` nonzero): their vectors are not kept.
pub(crate) fn reference_sides(
    seq: &Sequence,
    order_hint: u32,
    ref_order_hints: &[u32; TOTAL_REFS],
) -> [bool; TOTAL_REFS] {
    std::array::from_fn(|name| {
        name >= LAST_FRAME
            && seq.enable_order_hint
            && relative_distance(seq, ref_order_hints[name], order_hint) >= 0
    })
}

/// One 8x8 unit of the projected field: a reference frame's kept vector
/// (`MotionFieldMvs`) and the distance it spans (`MotionFieldRefOffset`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ProjectedMv {
    pub mv: Av1Mv,
    pub offset: i32,
}

/// A reference frame the field projects from.
pub(crate) struct ProjectionSource<'a> {
    pub header: &'a SlotHeader,
    pub motion: &'a SavedMotion,
}

/// The motion field of the current frame (§7.9), one entry per 8x8 unit.
#[derive(Debug, Default)]
pub(crate) struct MotionField {
    units: Vec<Option<ProjectedMv>>,
    columns: usize,
    rows: usize,
}

impl MotionField {
    /// The field of a frame of `mi_cols` x `mi_rows` 4x4 units with order
    /// hint `order_hint`, projected from its references `sources` (by
    /// reference name) as §7.9.1 orders them.
    pub(crate) fn estimate(
        &mut self,
        seq: &Sequence,
        (mi_cols, mi_rows): (usize, usize),
        order_hint: u32,
        sources: &[Option<ProjectionSource<'_>>; TOTAL_REFS],
    ) {
        self.columns = mi_cols >> 1;
        self.rows = mi_rows >> 1;
        self.units.clear();
        self.units.resize(self.columns * self.rows, None);
        let hint = |name: usize| sources[name].as_ref().map_or(0, |s| s.header.order_hint);
        let ahead = |name: usize| relative_distance(seq, hint(name), order_hint) > 0;
        let mut stamp = MFMV_STACK_SIZE - 1;
        if let Some(last) = &sources[LAST_FRAME] {
            // LAST is an overlay of the frame GOLDEN shows when its
            // ALTREF is GOLDEN.
            if last.header.ref_order_hints[ALTREF_FRAME] != hint(GOLDEN_FRAME) {
                self.project(seq, (mi_cols, mi_rows), order_hint, last, true);
            }
            stamp -= 1;
        }
        for name in [BWDREF_FRAME, ALTREF2_FRAME, ALTREF_FRAME] {
            if ahead(name)
                && (name != ALTREF_FRAME || stamp >= 0)
                && let Some(source) = &sources[name]
                && self.project(seq, (mi_cols, mi_rows), order_hint, source, false)
            {
                stamp -= 1;
            }
        }
        if stamp >= 0
            && let Some(source) = &sources[LAST2_FRAME]
        {
            self.project(seq, (mi_cols, mi_rows), order_hint, source, true);
        }
    }

    /// Project the kept vectors of `source` (§7.9.2); `backward` for a
    /// reference behind the frame. Returns false if it has none to give.
    fn project(
        &mut self,
        seq: &Sequence,
        (mi_cols, mi_rows): (usize, usize),
        order_hint: u32,
        source: &ProjectionSource<'_>,
        backward: bool,
    ) -> bool {
        let header = source.header;
        if matches!(header.frame_type, FrameType::Key | FrameType::IntraOnly)
            || (header.size.mi_cols(), header.size.mi_rows()) != (mi_cols, mi_rows)
        {
            return false;
        }
        let mut to_current = relative_distance(seq, header.order_hint, order_hint);
        if backward {
            to_current = -to_current;
        }
        let offsets: [i32; TOTAL_REFS] = std::array::from_fn(|name| {
            relative_distance(seq, header.order_hint, header.ref_order_hints[name])
        });
        let saved = source.motion;
        for y8 in 0..saved.rows {
            for x8 in 0..saved.columns {
                let unit = saved.units[y8 * saved.columns + x8];
                if unit.reference <= INTRA_FRAME {
                    continue;
                }
                let offset = offsets[unit.reference as usize];
                if offset <= 0
                    || offset > MAX_FRAME_DISTANCE
                    || to_current.abs() > MAX_FRAME_DISTANCE
                {
                    continue;
                }
                let projected = project_mv(unit.mv, to_current, offset);
                if let Some(index) = self.position((x8, y8), projected, backward) {
                    self.units[index] = Some(ProjectedMv {
                        mv: unit.mv,
                        offset,
                    });
                }
            }
        }
        true
    }

    /// Where a projection from 8x8 unit (`x8`, `y8`) along `mv` lands
    /// (libaom `get_block_position`): inside the frame, the source's
    /// 8-unit row band and 8 units either side of its 8-unit column band.
    fn position(&self, (x8, y8): (usize, usize), mv: Av1Mv, backward: bool) -> Option<usize> {
        let units = |v: i16| {
            let v = i32::from(v);
            (if v >= 0 {
                v >> UNIT_SHIFT
            } else {
                -((-v) >> UNIT_SHIFT)
            }) as isize
        };
        let sign = if backward { -1 } else { 1 };
        let row = y8 as isize + sign * units(mv.row);
        let col = x8 as isize + sign * units(mv.col);
        let base_row = (y8 as isize >> 3) << 3;
        let base_col = (x8 as isize >> 3) << 3;
        let inside = (0..self.rows as isize).contains(&row)
            && (0..self.columns as isize).contains(&col)
            && (base_row..base_row + PROJECTION_ROWS).contains(&row)
            && (base_col - MAX_OFFSET_COLUMNS..base_col + 8 + MAX_OFFSET_COLUMNS).contains(&col);
        inside.then(|| row as usize * self.columns + col as usize)
    }

    /// The projected vector at 4x4 unit (`mi_col`, `mi_row`), if any.
    pub(crate) fn at(&self, mi_col: usize, mi_row: usize) -> Option<ProjectedMv> {
        self.units[(mi_row >> 1) * self.columns + (mi_col >> 1)]
    }
}

/// `get_mv_projection(mv, numerator, denominator)` (§7.9.3).
pub(crate) fn project_mv(mv: Av1Mv, numerator: i32, denominator: i32) -> Av1Mv {
    let den = denominator.min(MAX_FRAME_DISTANCE);
    let num = numerator.clamp(-MAX_FRAME_DISTANCE, MAX_FRAME_DISTANCE);
    let scale = |v: i16| {
        let product = i32::from(v) * num * DIV_MULT[den as usize];
        let half = 1 << (DIV_MULT_BITS - 1);
        let rounded = if product < 0 {
            -((-product + half) >> DIV_MULT_BITS)
        } else {
            (product + half) >> DIV_MULT_BITS
        };
        rounded.clamp(-PROJECTED_MV_MAX, PROJECTED_MV_MAX) as i16
    };
    Av1Mv {
        row: scale(mv.row),
        col: scale(mv.col),
    }
}
