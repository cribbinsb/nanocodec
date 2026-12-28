//! Temporal motion vectors: the vectors each frame keeps for later frames
//! (AV1 §7.19 motion field motion vector storage), their projection onto
//! the current frame (§7.9 motion field estimation), and the projection
//! of a projected vector to one of the current block's references
//! (§7.9.3, `get_mv_projection`). The decoder and the encoder's vector lists
//! (`backend/temporal_motion.rs`) share it.
//!
//! Both work on 8x8 units. The projection follows dav1d's `refmvs`
//! (`src/refmvs.c` `load_tmvs`, BSD-2-Clause, Copyright (c) 2020,
//! `VideoLAN` and dav1d authors; see `THIRD_PARTY.md`), reimplemented: a
//! vector only lands in its own 64-sample row band, so the field is built
//! one superblock row at a time, just before that row is decoded, into a
//! buffer of one superblock row (16 rows of units, which stays in cache)
//! instead of a whole frame. A run of equal kept vectors is projected once.
//! Which references project, and in what order, follows libaom
//! `av1_setup_motion_field` (`av1/common/mvref_common.c`, BSD-2-Clause).
use std::ops::Range;

use crate::display_order::relative_distance;
use crate::modeinfo::Av1Mv;

/// Reference frame names (AV1 §6.10.24): index into per-reference arrays.
pub(crate) const LAST_FRAME: usize = 1;
pub(crate) const LAST2_FRAME: usize = 2;
pub(crate) const GOLDEN_FRAME: usize = 4;
const BWDREF_FRAME: usize = 5;
const ALTREF2_FRAME: usize = 6;
pub(crate) const ALTREF_FRAME: usize = 7;
/// `TOTAL_REFS_PER_FRAME`: `INTRA_FRAME` plus the seven references.
pub(crate) const TOTAL_REFS: usize = 8;
/// `INTRA_FRAME` as a block's reference: no vector.
const INTRA_FRAME: i8 = 0;

/// `REFMVS_LIMIT`: larger vector components are not kept.
const REFMVS_LIMIT: i32 = (1 << 12) - 1;
/// `MAX_FRAME_DISTANCE`: projection distances are clamped to this.
const MAX_FRAME_DISTANCE: i32 = 31;
/// [`project_mv`] numerators lie within this distance.
pub(crate) const MAX_PROJECTION_DISTANCE: i32 = MAX_FRAME_DISTANCE;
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
/// A projection stays in its source's band of 8 rows of units (64
/// samples, `MAX_OFFSET_HEIGHT` 0) and moves at most 8 units left or right
/// of its source's band of 8 columns (`MAX_OFFSET_WIDTH`).
const BAND_UNITS: usize = 8;
const MAX_OFFSET_COLUMNS: usize = 8;
/// Rows of units the projected field holds: one 128x128 superblock row
/// (two 64x64 ones share it, each in its own half).
const FIELD_ROWS: usize = 16;
/// `MFMV_STACK_SIZE`: references projected at most.
const MFMV_STACK_SIZE: usize = 3;

/// One 8x8 unit's kept vector: its reference (`MfRefFrames`, or
/// `INTRA_FRAME` for none) and vector, packed in one word: a block's units
/// are filled with one 64-bit store each, and the projection finds runs of
/// equal units with one comparison each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SavedMv(u64);

/// Bit offsets of [`SavedMv`]'s fields.
const SAVED_COL_SHIFT: u32 = 16;
const SAVED_REFERENCE_SHIFT: u32 = 32;

impl SavedMv {
    pub(crate) const NONE: Self = Self::new(INTRA_FRAME, Av1Mv::ZERO);

    const fn new(reference: i8, mv: Av1Mv) -> Self {
        Self(
            (mv.row as u16 as u64)
                | (mv.col as u16 as u64) << SAVED_COL_SHIFT
                | (reference as u8 as u64) << SAVED_REFERENCE_SHIFT,
        )
    }

    /// What a block predicting from `refs` at `mvs` keeps: the last of its
    /// references that is not ahead of the frame (`side` false) with a small
    /// enough vector.
    pub(crate) fn of(refs: [i8; 2], mvs: [Av1Mv; 2], side: [bool; TOTAL_REFS]) -> Self {
        let mut kept = Self::NONE;
        for (reference, mv) in refs.into_iter().zip(mvs) {
            let small =
                i32::from(mv.row).abs() <= REFMVS_LIMIT && i32::from(mv.col).abs() <= REFMVS_LIMIT;
            if reference > INTRA_FRAME && !side[reference as usize] && small {
                kept = Self::new(reference, mv);
            }
        }
        kept
    }

    fn reference(self) -> i8 {
        (self.0 >> SAVED_REFERENCE_SHIFT) as u8 as i8
    }

    fn mv(self) -> Av1Mv {
        Av1Mv {
            row: self.0 as u16 as i16,
            col: (self.0 >> SAVED_COL_SHIFT) as u16 as i16,
        }
    }
}

/// The vectors a frame keeps (§7.19), one per 8x8 unit.
///
/// Like the decoder's `MotionGrid` (dav1d `splat_mv`), the store has a
/// block's worth of spare units past the frame's right and bottom edges,
/// so a block is written whole, one fixed-width run per row, never clipped
/// to the frame (units outside it are never read).
#[derive(Debug, Clone, Default)]
pub(crate) struct SavedMotion {
    units: Vec<SavedMv>,
    /// Units per row, the spare ones included.
    stride: usize,
    columns: usize,
    rows: usize,
}

/// The widest block (128 samples), in 8x8 units: the spare units past
/// each edge.
const MAX_BLOCK_UNITS: usize = 16;

impl SavedMotion {
    /// Bytes per 8x8 unit.
    pub(crate) const UNIT_BYTES: usize = size_of::<SavedMv>();

    /// The store of a frame of `mi_cols` x `mi_rows` 4x4 units, empty.
    pub(crate) fn new(mi_cols: usize, mi_rows: usize) -> Self {
        let (columns, rows) = (mi_cols.div_ceil(2), mi_rows.div_ceil(2));
        let stride = columns + MAX_BLOCK_UNITS;
        Self {
            units: vec![SavedMv::NONE; stride * (rows + MAX_BLOCK_UNITS)],
            stride,
            columns,
            rows,
        }
    }

    /// Keep `kept` for the block of `width_mi` x `height_mi` 4x4 units at
    /// (`mi_col`, `mi_row`).
    pub(crate) fn record(
        &mut self,
        (mi_col, mi_row): (usize, usize),
        (width_mi, height_mi): (usize, usize),
        kept: SavedMv,
    ) {
        // A block 4 units wide (high) covers half an 8x8 unit, whose
        // value is that of the block after it (at the odd unit).
        let at = (mi_row >> 1) * self.stride + (mi_col >> 1);
        let h8 = height_mi.div_ceil(2);
        match width_mi {
            1 | 2 => self.splat::<1>(at, h8, kept),
            4 => self.splat::<2>(at, h8, kept),
            8 => self.splat::<4>(at, h8, kept),
            16 => self.splat::<8>(at, h8, kept),
            _ => self.splat::<MAX_BLOCK_UNITS>(at, h8, kept),
        }
    }

    /// Write `kept` over `h8` rows of `W` units from position `at`, the
    /// block's area sliced once and walked by rows.
    #[allow(
        clippy::inline_always,
        reason = "once per block; each width is a few stores per row"
    )]
    #[inline(always)]
    fn splat<const W: usize>(&mut self, at: usize, h8: usize, kept: SavedMv) {
        let area = &mut self.units[at..at + (h8 - 1) * self.stride + W];
        for row in area.chunks_mut(self.stride) {
            let run: &mut [SavedMv; W] = (&mut row[..W]).try_into().expect("a row of W units");
            *run = [kept; W];
        }
    }

    /// Keep a whole frame's vectors: `unit_at(x8, y8)` gives the vector of the
    /// unit there and how many units its block still spans to the right.
    pub(crate) fn fill_rows(&mut self, unit_at: impl Fn(usize, usize) -> (SavedMv, usize)) {
        let rows = self.units.chunks_exact_mut(self.stride).take(self.rows);
        for (y8, row) in rows.enumerate() {
            let mut x8 = 0;
            while x8 < self.columns {
                let (kept, run) = unit_at(x8, y8);
                let end = (x8 + run).min(self.columns);
                row[x8..end].fill(kept);
                x8 = end;
            }
        }
    }

    /// The kept vectors of row `y8` of units.
    fn row(&self, y8: usize) -> &[SavedMv] {
        &self.units[y8 * self.stride..y8 * self.stride + self.columns]
    }
}

/// The references whose order hint is not behind the frame's
/// (`ref_frame_side` nonzero): their vectors are not kept.
pub(crate) fn reference_sides(
    order_hint_bits: u32,
    order_hint: u32,
    ref_order_hints: &[u32; TOTAL_REFS],
) -> [bool; TOTAL_REFS] {
    std::array::from_fn(|name| {
        name >= LAST_FRAME
            && relative_distance(order_hint_bits, ref_order_hints[name], order_hint) >= 0
    })
}

/// One 8x8 unit of the projected field: a reference frame's kept vector
/// (`MotionFieldMvs`) and the distance it spans (`MotionFieldRefOffset`,
/// 1 to 31; 0 marks a unit nothing projected to).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C, align(8))]
pub(crate) struct ProjectedMv {
    pub mv: Av1Mv,
    pub offset: i32,
}

impl ProjectedMv {
    pub(crate) const NONE: Self = Self {
        mv: Av1Mv::ZERO,
        offset: 0,
    };
}

/// A reference frame the field projects from.
pub(crate) struct ProjectionSource<'a> {
    pub order_hint: u32,
    /// The order hints of its own references, by name.
    pub ref_order_hints: &'a [u32; TOTAL_REFS],
    /// Its vectors; `None` when it is an intra frame.
    pub motion: Option<&'a SavedMotion>,
}

/// One reference frame's kept vectors as the current frame projects them
/// (§7.9.2).
struct Projection<'a> {
    motion: &'a SavedMotion,
    /// By reference name: the distance a kept vector spans and its scale
    /// factor. A zero span marks a vector that does not project.
    references: [(i32, i32); TOTAL_REFS],
}

/// The motion field of the current frame (§7.9), one entry per 8x8 unit,
/// held one superblock row at a time. The buffer outlives frames.
#[derive(Debug, Default)]
pub(crate) struct MotionField {
    units: Vec<ProjectedMv>,
    columns: usize,
    rows: usize,
}

impl MotionField {
    /// Clear the field for a frame of `mi_cols` x `mi_rows` 4x4 units.
    pub(crate) fn resize(&mut self, (mi_cols, mi_rows): (usize, usize)) {
        self.columns = mi_cols >> 1;
        self.rows = mi_rows >> 1;
        self.units.clear();
        self.units
            .resize(FIELD_ROWS * self.columns, ProjectedMv::NONE);
    }

    /// Row `y8` of the field (8x8 units; [`ProjectedMv::offset`] 0 where
    /// nothing projected); the row's superblock row must be the one last
    /// projected.
    pub(crate) fn row(&self, y8: usize) -> &[ProjectedMv] {
        let start = (y8 % FIELD_ROWS) * self.columns;
        &self.units[start..start + self.columns]
    }
}

/// The current frame's motion field and the references it projects from:
/// [`TemporalField::project_rows`] builds each superblock row before it
/// is decoded.
pub(crate) struct TemporalField<'a> {
    field: &'a mut MotionField,
    projections: [Option<Projection<'a>>; MFMV_STACK_SIZE],
}

impl<'a> TemporalField<'a> {
    /// The field of a frame of `mi_cols` x `mi_rows` 4x4 units with order
    /// hint `order_hint` of `order_hint_bits`, projected from its references
    /// `sources` (by reference name) as §7.9.1 orders them, in the buffer
    /// `field` resized for it.
    pub(crate) fn new(
        field: &'a mut MotionField,
        order_hint_bits: u32,
        (mi_cols, mi_rows): (usize, usize),
        order_hint: u32,
        sources: &[Option<ProjectionSource<'a>>; TOTAL_REFS],
    ) -> Self {
        let size = (mi_cols.div_ceil(2), mi_rows.div_ceil(2));
        let mut projections: [Option<Projection<'a>>; MFMV_STACK_SIZE] = Default::default();
        let mut count = 0;
        let mut previous: Option<&SavedMotion> = None;
        let mut add = |source: &ProjectionSource<'a>| {
            // A reference with no vectors to give does not take a place.
            let Some(motion) = source.motion.filter(|m| (m.columns, m.rows) == size) else {
                return false;
            };
            if count < MFMV_STACK_SIZE {
                // Several names of one frame in a row project the same units
                // to the same places.
                let repeats = count > 0 && previous.is_some_and(|m| std::ptr::eq(m, motion));
                if !repeats {
                    projections[count] =
                        Projection::new(order_hint_bits, order_hint, source, motion);
                }
                previous = Some(motion);
                count += 1;
            }
            true
        };
        let hint = |name: usize| sources[name].as_ref().map_or(0, |s| s.order_hint);
        let ahead = |name: usize| relative_distance(order_hint_bits, hint(name), order_hint) > 0;
        let mut stamp = MFMV_STACK_SIZE as i32 - 1;
        if let Some(last) = &sources[LAST_FRAME] {
            // LAST is an overlay of the frame GOLDEN shows when its
            // ALTREF is GOLDEN.
            if last.ref_order_hints[ALTREF_FRAME] != hint(GOLDEN_FRAME) {
                add(last);
            }
            stamp -= 1;
        }
        for name in [BWDREF_FRAME, ALTREF2_FRAME, ALTREF_FRAME] {
            if ahead(name)
                && (name != ALTREF_FRAME || stamp >= 0)
                && let Some(source) = &sources[name]
                && add(source)
            {
                stamp -= 1;
            }
        }
        if stamp >= 0
            && let Some(source) = &sources[LAST2_FRAME]
        {
            add(source);
        }
        Self { field, projections }
    }

    /// The field, for reading.
    pub(crate) fn field(&self) -> &MotionField {
        self.field
    }

    /// Build the field's rows `rows8` of units, columns `columns8` (a
    /// tile's part of one superblock row), from the references' rows
    /// `rows8` (§7.9.2; dav1d `load_tmvs`).
    pub(crate) fn project_rows(&mut self, columns8: Range<usize>, rows8: Range<usize>) {
        let field = &mut *self.field;
        let rows8 = rows8.start..rows8.end.min(field.rows);
        let columns8 = columns8.start..columns8.end.min(field.columns);
        for y8 in rows8.clone() {
            let start = (y8 % FIELD_ROWS) * field.columns;
            field.units[start + columns8.start..start + columns8.end].fill(ProjectedMv::NONE);
        }
        // Units this far outside the columns may project into them.
        let sources = columns8.start.saturating_sub(MAX_OFFSET_COLUMNS)
            ..(columns8.end + MAX_OFFSET_COLUMNS).min(field.columns);
        for projection in self.projections.iter().flatten() {
            for y8 in rows8.clone() {
                let band = y8 & !(BAND_UNITS - 1);
                let targets = band.max(rows8.start)..(band + BAND_UNITS).min(rows8.end);
                projection.project_row(field, y8, &sources, &targets, &columns8);
            }
        }
    }
}

impl<'a> Projection<'a> {
    /// The projection of `source`'s kept vectors onto the current frame of
    /// order hint `order_hint`; none when it is too far away to project.
    fn new(
        order_hint_bits: u32,
        order_hint: u32,
        source: &ProjectionSource<'a>,
        motion: &'a SavedMotion,
    ) -> Option<Self> {
        let distance = relative_distance(order_hint_bits, source.order_hint, order_hint);
        (distance.abs() <= MAX_FRAME_DISTANCE).then(|| Self {
            motion,
            references: std::array::from_fn(|name| {
                let span = relative_distance(
                    order_hint_bits,
                    source.order_hint,
                    source.ref_order_hints[name],
                );
                if name > INTRA_FRAME as usize && (1..=MAX_FRAME_DISTANCE).contains(&span) {
                    (span, distance * DIV_MULT[span as usize])
                } else {
                    (0, 0)
                }
            }),
        })
    }

    /// Project row `y8` of the kept vectors, units `sources`, into the
    /// field's rows `targets` and columns `columns`: each unit lands at
    /// most `MAX_OFFSET_COLUMNS` outside its band of columns. A run of
    /// equal units is projected once (they move alike).
    fn project_row(
        &self,
        field: &mut MotionField,
        y8: usize,
        sources: &Range<usize>,
        targets: &Range<usize>,
        columns: &Range<usize>,
    ) {
        let saved = self.motion.row(y8);
        let mut x8 = sources.start;
        while x8 < sources.end {
            let unit = saved[x8];
            let run_end = saved[x8 + 1..sources.end]
                .iter()
                .position(|&next| next != unit)
                .map_or(sources.end, |n| x8 + 1 + n);
            let (span, fraction) = self.references[unit.reference() as usize];
            if span != 0 {
                let mv = unit.mv();
                let target_y = y8.checked_add_signed(Self::units(mv.row, fraction));
                if let Some(target_y) = target_y.filter(|y| targets.contains(y)) {
                    let row = (target_y % FIELD_ROWS) * field.columns;
                    let shift = Self::units(mv.col, fraction);
                    let projected = ProjectedMv { mv, offset: span };
                    let distance = shift.unsigned_abs();
                    if distance <= MAX_OFFSET_COLUMNS {
                        // Every source stays within its band's reach, so all
                        // targets in this run form one span within the tile.
                        let first = (x8 as isize + shift).max(columns.start as isize);
                        let end = (run_end as isize + shift).min(columns.end as isize);
                        if first < end {
                            field.units[row + first as usize..row + end as usize].fill(projected);
                        }
                    } else if distance < BAND_UNITS + MAX_OFFSET_COLUMNS {
                        // Larger shifts can keep only part of each band. A
                        // shift of a full band plus its reach keeps no units.
                        let mut x = x8;
                        while x < run_end {
                            let band = x & !(BAND_UNITS - 1);
                            let band_end = (band + BAND_UNITS).min(run_end);
                            let reach = band.saturating_sub(MAX_OFFSET_COLUMNS).max(columns.start)
                                ..(band + BAND_UNITS + MAX_OFFSET_COLUMNS).min(columns.end);
                            let first = (x as isize + shift).max(reach.start as isize);
                            let end = (band_end as isize + shift).min(reach.end as isize);
                            if first < end {
                                field.units[row + first as usize..row + end as usize]
                                    .fill(projected);
                            }
                            x = band_end;
                        }
                    }
                }
            }
            x8 = run_end;
        }
    }

    /// The signed displacement in whole units, rounded toward zero.
    /// Signed rounding is symmetric, so the backward projection's two
    /// sign reversals cancel. A clamped component would still exceed
    /// the band's reach.
    fn units(v: i16, fraction: i32) -> isize {
        (rounded_component(v, fraction) / (1 << UNIT_SHIFT)) as isize
    }
}

/// `get_mv_projection(mv, numerator, denominator)` (§7.9.3) for distances
/// already within range (the spec's clamps): `numerator` within
/// [`MAX_PROJECTION_DISTANCE`] and `denominator` 1 to it, as the field and
/// the MV stack keep them, so a temporal candidate pays no clamp.
#[inline]
pub(crate) fn project_mv(mv: Av1Mv, numerator: i32, denominator: i32) -> Av1Mv {
    debug_assert!(numerator.abs() <= MAX_FRAME_DISTANCE);
    debug_assert!((1..=MAX_FRAME_DISTANCE).contains(&denominator));
    let fraction = numerator * DIV_MULT[denominator as usize & (DIV_MULT.len() - 1)];
    let scale =
        |v| rounded_component(v, fraction).clamp(-PROJECTED_MV_MAX, PROJECTED_MV_MAX) as i16;
    Av1Mv {
        row: scale(mv.row),
        col: scale(mv.col),
    }
}

#[inline]
fn rounded_component(v: i16, fraction: i32) -> i32 {
    // `Round2Signed(product, 14)` without a branch: for a negative
    // product, rounding the magnitude half up equals `(product + half
    // - 1) >> 14` (as dav1d's `mv_projection`).
    let product = i32::from(v) * fraction;
    let half = 1 << (DIV_MULT_BITS - 1);
    (product + half + (product >> 31)) >> DIV_MULT_BITS
}
