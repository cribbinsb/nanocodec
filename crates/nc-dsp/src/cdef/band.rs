//! In-place CDEF of a picture, one band of rows at a time (AV1 §7.15, AVM
//! `av2_cdef_frame`): the picture driver shared by the AV1 decoder and any
//! codec with AV1's 8x8 units, 64x64 strength sets and luma-derived
//! directions (AV2). Chroma blocks are the unit's chroma in the picture's
//! format: 4x4 (4:2:0), 4x8 (4:2:2, two 4x4 blocks: every output sample
//! depends only on its own unfiltered neighbourhood, the direction and the
//! strengths) or 8x8 (4:4:4, the luma block kernels).
//!
//! The structure is dav1d's `cdef_brow` (`src/cdef_apply_tmpl.c`,
//! BSD-2-Clause, Copyright © 2018 `VideoLAN` and dav1d authors, Copyright ©
//! 2018 Two Orioles, LLC; see `THIRD_PARTY.md`), reimplemented:
//!
//! - the picture is filtered in place, by bands of rows from the top; the
//!   unfiltered rows a band reads live in per-plane line buffers
//!   ([`CdefLines`]) that hold the band plus [`CDEF_PADDING`] rows on each
//!   side, not a copy of the picture (dav1d keeps two saved rows above and
//!   two saved columns to the left and reads the rest from the picture; one
//!   line buffer per plane gives every kernel a single strided 8-bit source
//!   instead, for about one copied byte per sample);
//! - every 8x8 unit is finished before the next: its direction is searched
//!   on the unfiltered luma, then its luma block and both chroma blocks are
//!   filtered while the samples are in cache;
//! - the caller lists only the units to filter: filter blocks without a
//!   strength set and units whose blocks all skipped their residual are
//!   never visited, and a unit whose strengths come to zero is not filtered;
//! - the direction is searched only when a primary strength uses it; the
//!   luma primary strength is scaled by the unit's directional contrast
//!   ([`cdef_adjust_strength`]), and a plane without a primary strength
//!   filters in direction 0, as the specification's `CdefDirection` use
//!   implies.
//!
//! Where the ISA has a two-block 4x4 kernel, a unit's U and V blocks share
//! one call: same position, strengths, damping and direction.

use super::{CDEF_PADDING, CdefArgs, CdefSource};
use crate::Dsp;
use core::ops::Range;
use nc_common::{BitDepth, Picture, PlaneIndex, PlaneViewMut, Sample};

/// Side of a luma CDEF unit, and of its 4:2:0 chroma blocks.
const LUMA_SIZE: usize = 8;
const CHROMA_SIZE: usize = 4;
/// `Cdef_Uv_Dir` (AV1 §7.15.1) of 4:2:2: the chroma direction of each luma
/// direction, in a plane half as wide (the other formats keep it).
const DIRECTION_422: [u8; 8] = [7, 0, 2, 4, 5, 6, 6, 6];

/// How a unit's chroma is filtered, resolved once per band: the
/// subsampling (log2 per axis), the side and count of the square blocks
/// the unit's chroma is filtered as (one 4x4 in 4:2:0, two 4x4 stacked in
/// 4:2:2, one 8x8 in 4:4:4) and the chroma direction of each luma one
/// (`Cdef_Uv_Dir`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ChromaLayout {
    sub_x: usize,
    sub_y: usize,
    side: usize,
    blocks: usize,
    directions: [u8; 8],
}

impl ChromaLayout {
    fn of<T: Sample>(picture: &Picture<T>) -> Self {
        let (sub_x, sub_y) = picture.chroma_format().subsampling();
        let side = LUMA_SIZE >> sub_x;
        Self {
            sub_x,
            sub_y,
            side,
            blocks: (LUMA_SIZE >> sub_y) / side,
            directions: if (sub_x, sub_y) == (1, 0) {
                DIRECTION_422
            } else {
                core::array::from_fn(|d| d as u8)
            },
        }
    }
    /// Chroma rows per luma unit.
    fn rows(self) -> usize {
        LUMA_SIZE >> self.sub_y
    }
    /// 4:2:0: one 4x4 block per plane, the format of every encoder,
    /// filtered inline; the others go out of line.
    fn is_420(self) -> bool {
        (self.sub_x, self.sub_y) == (1, 1)
    }
    /// The chroma direction of luma direction `dir`.
    fn direction(self, dir: u8) -> u8 {
        self.directions[usize::from(dir)]
    }
    /// The origin of the `index`th chroma block of the luma unit at (`x`,
    /// `y`).
    fn block(self, (x, y): (usize, usize), index: usize) -> (usize, usize) {
        (x >> self.sub_x, (y >> self.sub_y) + index * self.side)
    }
}

/// Largest primary strength.
const MAX_PRIMARY: u8 = 15;

/// One strength set of a frame (`cdef_y_*_strength[i]`,
/// `cdef_uv_*_strength[i]`), as the filter uses them: primary strengths
/// 0..=15, secondary strengths 0, 1, 2 or 4.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CdefStrengths {
    /// Luma primary strength, before [`cdef_adjust_strength`].
    pub luma_primary: u8,
    /// Luma secondary strength.
    pub luma_secondary: u8,
    /// Chroma primary strength.
    pub chroma_primary: u8,
    /// Chroma secondary strength.
    pub chroma_secondary: u8,
}

impl CdefStrengths {
    /// Whether this set changes any sample.
    #[must_use]
    pub fn filters(self) -> bool {
        self.filters_luma() || self.filters_chroma()
    }

    fn filters_luma(self) -> bool {
        self.luma_primary | self.luma_secondary != 0
    }

    fn filters_chroma(self) -> bool {
        self.chroma_primary | self.chroma_secondary != 0
    }

    /// Whether a unit with this set needs its direction.
    fn needs_direction(self) -> bool {
        self.luma_primary | self.chroma_primary != 0
    }
}

/// An 8x8 luma unit to filter: its top-left luma sample and the index of
/// its strength set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CdefUnit {
    /// Luma column of the unit's top-left sample.
    pub x: usize,
    /// Luma row of the unit's top-left sample.
    pub y: usize,
    /// Index of the unit's strength set.
    pub set: u8,
}

/// The luma primary strength scaled by the unit's directional contrast
/// `var` (libaom/dav1d `adjust_strength`, AV1 §7.15.1): zero for a flat
/// unit, otherwise `strength * (4 + min(floor(log2(var >> 6)), 12))`
/// sixteenths, rounded.
#[must_use]
pub fn cdef_adjust_strength(strength: u8, var: i32) -> u8 {
    // At most 15 * 16 + 8 >> 4: a byte.
    cdef_adjust_strength_wide(u16::from(strength), var) as u8
}

/// The unfiltered rows of each plane that the band being filtered reads:
/// per-plane line buffers, reused across bands and pictures.
#[derive(Debug, Clone, Default)]
pub struct CdefLines<T: Sample = u8> {
    planes: [CdefSource<T>; 3],
}

impl<T: Sample> CdefLines<T> {
    /// Line buffers with nothing copied yet.
    #[must_use]
    pub fn new() -> Self {
        Self {
            planes: std::array::from_fn(|_| CdefSource::new()),
        }
    }

    /// Begin filtering `picture` from its top band.
    pub fn start(&mut self, picture: &Picture<T>) {
        for (source, index) in self.planes.iter_mut().zip(PlaneIndex::ALL) {
            let plane = picture.plane(index);
            source.start(plane.width(), plane.height());
        }
    }

    /// The unfiltered rows of `plane` kept for the band filtered last
    /// (from [`CDEF_PADDING`] rows above its first unit): an encoder
    /// comparing the filtered band with them.
    #[must_use]
    pub fn plane(&self, plane: PlaneIndex) -> &CdefSource<T> {
        &self.planes[plane as usize]
    }
}

/// Most strength sets a frame codes (AV1 `cdef_bits` up to 3, AV2
/// `nb_cdef_strengths` up to 8).
pub const CDEF_MAX_SETS: usize = 8;
/// Primary strengths 0..=15.
const PRIMARY_STRENGTHS: usize = MAX_PRIMARY as usize + 1;

/// A frame's strength sets and damping, resolved once to the kernels'
/// arguments: per set, the chroma arguments and the luma arguments for
/// every adjusted primary strength (all for direction 0).
#[derive(Debug, Clone)]
pub struct CdefSets {
    strengths: [CdefStrengths; CDEF_MAX_SETS],
    /// `CdefDamping` (luma; chroma one less).
    damping: u8,
    luma: [[CdefArgs; PRIMARY_STRENGTHS]; CDEF_MAX_SETS],
    chroma: [CdefArgs; CDEF_MAX_SETS],
    count: usize,
}

impl CdefSets {
    /// Resolve `sets` with the frame's `damping` (`CdefDamping`; chroma
    /// uses one less).
    ///
    /// # Panics
    ///
    /// If there are more than [`CDEF_MAX_SETS`] sets or a strength is out
    /// of range.
    #[must_use]
    pub fn new(sets: &[CdefStrengths], damping: u8) -> Self {
        assert!(sets.len() <= CDEF_MAX_SETS, "too many CDEF strength sets");
        let unused = CdefArgs::new(0, 0, 0, damping);
        let mut resolved = Self {
            strengths: [CdefStrengths::default(); CDEF_MAX_SETS],
            damping,
            luma: [[unused; PRIMARY_STRENGTHS]; CDEF_MAX_SETS],
            chroma: [unused; CDEF_MAX_SETS],
            count: sets.len(),
        };
        for (i, set) in sets.iter().enumerate() {
            let secondary = |s: u8| matches!(s, 0 | 1 | 2 | 4);
            assert!(
                set.luma_primary <= MAX_PRIMARY
                    && set.chroma_primary <= MAX_PRIMARY
                    && secondary(set.luma_secondary)
                    && secondary(set.chroma_secondary),
                "CDEF strength out of range"
            );
            resolved.strengths[i] = *set;
            for (primary, args) in (0..).zip(&mut resolved.luma[i]) {
                *args = CdefArgs::new(primary, set.luma_secondary, 0, damping);
            }
            resolved.chroma[i] = CdefArgs::new(
                set.chroma_primary,
                set.chroma_secondary,
                0,
                damping.saturating_sub(1),
            );
        }
        resolved
    }

    /// The sets, in index order.
    #[must_use]
    pub fn sets(&self) -> &[CdefStrengths] {
        &self.strengths[..self.count]
    }

    /// Whether any set changes a sample.
    #[must_use]
    pub fn filters(&self) -> bool {
        self.sets().iter().any(|set| set.filters())
    }
}

/// Validate `picture` against `lines` and copy only the unfiltered luma/chroma
/// rows spanned by `units` (plus [`CDEF_PADDING`] halo rows). Returns `false`
/// when nothing in `rows` needs filtering.
fn prepare_band_lines<T: Sample>(
    lines: &mut CdefLines<T>,
    picture: &Picture<T>,
    rows: &Range<usize>,
    units: &[CdefUnit],
    sets: &CdefSets,
) -> bool {
    let filters_chroma = sets.sets().iter().any(|set| set.filters_chroma());
    let layout = ChromaLayout::of(picture);
    let [luma_lines, u_lines, v_lines] = &mut lines.planes;
    let luma_view = picture.plane(PlaneIndex::Y).view();
    let u_view = picture.plane(PlaneIndex::U).view();
    let v_view = picture.plane(PlaneIndex::V).view();
    assert_eq!(
        (luma_view.width(), luma_view.height()),
        (luma_lines.width(), luma_lines.height()),
        "CDEF source and plane sizes differ"
    );
    assert!(
        u_lines.width() == v_lines.width()
            && u_view.stride() == v_view.stride()
            && u_view.width() >= u_lines.width()
            && v_view.width() >= v_lines.width()
            && u_view.height() >= u_lines.height()
            && v_view.height() >= v_lines.height(),
        "CDEF chroma planes differ"
    );
    if units.is_empty() || !sets.filters() {
        luma_lines.drop_rows_before(rows.start.saturating_sub(CDEF_PADDING));
        if filters_chroma {
            let c_drop = (rows.start >> layout.sub_y).saturating_sub(CDEF_PADDING);
            u_lines.drop_rows_before(c_drop);
            v_lines.drop_rows_before(c_drop);
        }
        return false;
    }
    let (first_y, last_y) = units.iter().fold((usize::MAX, 0usize), |(lo, hi), u| {
        (lo.min(u.y), hi.max(u.y))
    });
    assert!(
        rows.contains(&first_y) && rows.contains(&last_y),
        "CDEF unit outside the band being filtered"
    );
    let band_fill_end = |last_end: usize, band_end: usize| {
        let needed = last_end + CDEF_PADDING;
        if needed > band_end {
            needed.max(band_end + CDEF_PADDING)
        } else {
            needed
        }
    };
    luma_lines.drop_rows_before(first_y.saturating_sub(CDEF_PADDING));
    luma_lines.fill_rows_to(&luma_view, band_fill_end(last_y + LUMA_SIZE, rows.end));
    if filters_chroma {
        let sub_y = layout.sub_y;
        let c_drop = (first_y >> sub_y).saturating_sub(CDEF_PADDING);
        let c_end = band_fill_end(
            (last_y >> sub_y) + layout.rows(),
            (rows.end + sub_y) >> sub_y,
        );
        for (source, view) in [(&mut *u_lines, &u_view), (&mut *v_lines, &v_view)] {
            source.drop_rows_before(c_drop);
            source.fill_rows_to(view, c_end);
        }
    }
    true
}

impl Dsp {
    /// CDEF of the luma rows `rows` of `picture`, in place: every unit of
    /// `units` (in raster order, each with its top row in `rows`) with its
    /// strength set from `sets`. Bands go from the top of the picture down,
    /// each starting where the previous ended; [`CdefLines::start`] begins
    /// a picture. `rows` must be a multiple of 8 rows except at the bottom.
    ///
    /// # Panics
    ///
    /// If a unit lies outside the picture or outside `rows`, a set index is
    /// out of range, or the bands are out of order.
    pub fn cdef_filter_band(
        &self,
        lines: &mut CdefLines,
        picture: &mut Picture,
        rows: Range<usize>,
        units: &[CdefUnit],
        sets: &CdefSets,
    ) {
        if !prepare_band_lines(lines, picture, &rows, units, sets) {
            return;
        }
        let layout = ChromaLayout::of(picture);
        let [luma_plane, u_plane, v_plane] = picture.planes_mut();
        let [luma_lines, u_lines, v_lines] = &lines.planes;
        let mut luma = luma_plane.view_mut();
        let mut chroma = [u_plane.view_mut(), v_plane.view_mut()];
        let (width, height) = (luma_lines.width(), luma_lines.height());
        let max_y = height.min(luma_lines.filled_rows());
        let luma_filter = crate::dispatch::CdefPlane::new(self, LUMA_SIZE, luma_lines, &luma);
        let luma_out = luma.data_mut();
        let luma_samples = luma_lines.samples();
        let find_dir = self.cdef_kernels().find_dir;
        let chroma_420_filters = layout.is_420().then(|| {
            [
                crate::dispatch::CdefPlane::new(self, CHROMA_SIZE, u_lines, &chroma[0]),
                crate::dispatch::CdefPlane::new(self, CHROMA_SIZE, v_lines, &chroma[1]),
            ]
        });
        for unit in units {
            assert!(
                rows.contains(&unit.y)
                    && unit.x + LUMA_SIZE <= width
                    && unit.y + LUMA_SIZE <= max_y,
                "CDEF unit outside the band being filtered"
            );
            let index = usize::from(unit.set);
            let set = sets.sets()[index];
            let (dir, var) = if set.needs_direction() {
                let start = luma_lines.index(unit.x, unit.y);
                // SAFETY: the table matches this CPU; unit bounds and
                // filled_rows were checked above.
                unsafe { find_dir(&luma_samples[start..], width) }
            } else {
                (0, 0)
            };
            if set.filters_luma() {
                let primary = if set.luma_primary == 0 {
                    0
                } else {
                    cdef_adjust_strength(set.luma_primary, var)
                };
                if primary | set.luma_secondary != 0 {
                    let dir = if set.luma_primary == 0 { 0 } else { dir };
                    let args = sets.luma[index][usize::from(primary)].with_dir(dir);
                    luma_filter.filter((unit.x, unit.y), &args, luma_out);
                }
            }
            if set.filters_chroma() {
                let dir = if set.chroma_primary == 0 { 0 } else { dir };
                if let Some(ref filters) = chroma_420_filters {
                    self.cdef_filter_chroma_with(
                        &sets.chroma[index].with_dir(dir),
                        [u_lines, v_lines],
                        filters,
                        (unit.x / 2, unit.y / 2),
                        &mut chroma,
                    );
                } else {
                    // `Cdef_Uv_Dir` maps the direction a primary strength uses.
                    let dir = if set.chroma_primary == 0 {
                        0
                    } else {
                        layout.direction(dir)
                    };
                    let args = sets.chroma[index].with_dir(dir);
                    self.cdef_filter_chroma_blocks(
                        layout,
                        &args,
                        [u_lines, v_lines],
                        (unit.x, unit.y),
                        &mut chroma,
                    );
                }
            }
        }
    }

    /// Filter the chroma of the luma unit at (`x`, `y`) in a format other
    /// than 4:2:0: `layout`'s blocks of U and V.
    #[inline(never)]
    fn cdef_filter_chroma_blocks(
        &self,
        layout: ChromaLayout,
        args: &CdefArgs,
        lines: [&CdefSource; 2],
        unit: (usize, usize),
        planes: &mut [PlaneViewMut<'_>; 2],
    ) {
        for block in 0..layout.blocks {
            let origin = layout.block(unit, block);
            if layout.side == CHROMA_SIZE {
                self.cdef_filter_chroma(args, lines, origin, planes);
            } else {
                for (source, plane) in lines.into_iter().zip(planes.iter_mut()) {
                    self.cdef_filter_block_at(layout.side, source, origin, args, plane);
                }
            }
        }
    }

    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn cdef_filter_chroma_with(
        &self,
        args: &CdefArgs,
        lines: [&CdefSource; 2],
        filters: &[crate::dispatch::CdefPlane<'_>; 2],
        (x, y): (usize, usize),
        planes: &mut [PlaneViewMut<'_>; 2],
    ) {
        let pair = self.cdef_kernels().block4_interior_pair;
        let source = lines[0];
        match pair {
            Some(pair) if is_interior(source, (x, y), CHROMA_SIZE) => {
                let [u, v] = planes;
                let stride = u.stride();
                let block = y * stride + x..(y + CHROMA_SIZE - 1) * stride + x + CHROMA_SIZE;
                let dst = [
                    u.data_mut()[block.clone()].as_mut_ptr(),
                    v.data_mut()[block].as_mut_ptr(),
                ];
                // SAFETY: as in `cdef_filter_chroma`.
                unsafe {
                    pair(
                        [lines[0].samples(), lines[1].samples()],
                        source.width(),
                        [source.index(x, y), lines[1].index(x, y)],
                        args,
                        [args.dir; 2],
                        dst,
                        stride,
                    );
                }
            }
            _ => {
                filters[0].filter((x, y), args, planes[0].data_mut());
                filters[1].filter((x, y), args, planes[1].data_mut());
            }
        }
    }

    /// Filter the U and V blocks at (`x`, `y`) of `planes`, two at a time
    /// where the ISA can and the blocks are interior.
    // Inlined into the band loop, as it was with one caller (the 4:2:0
    // path's instruction count is the measure, docs/handoff/chroma-formats.md).
    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn cdef_filter_chroma(
        &self,
        args: &CdefArgs,
        lines: [&CdefSource; 2],
        (x, y): (usize, usize),
        planes: &mut [PlaneViewMut<'_>; 2],
    ) {
        let pair = self.cdef_kernels().block4_interior_pair;
        let source = lines[0];
        match pair {
            Some(pair) if is_interior(source, (x, y), CHROMA_SIZE) => {
                let [u, v] = planes;
                let stride = u.stride();
                // The block's footprint in each plane (the caller checked
                // that both planes share the stride).
                let block = y * stride + x..(y + CHROMA_SIZE - 1) * stride + x + CHROMA_SIZE;
                let dst = [
                    u.data_mut()[block.clone()].as_mut_ptr(),
                    v.data_mut()[block].as_mut_ptr(),
                ];
                // SAFETY: the table matches this CPU; both blocks are
                // interior, and the kernel checks each source window
                // against its line buffer (`index` panics on rows already
                // dropped); each destination starts a 4x4 block of stride
                // `stride` inside its own plane's slice (sliced above), and
                // the two planes are distinct buffers.
                unsafe {
                    pair(
                        [lines[0].samples(), lines[1].samples()],
                        source.width(),
                        [source.index(x, y), lines[1].index(x, y)],
                        args,
                        [args.dir; 2],
                        dst,
                        stride,
                    );
                }
            }
            _ => {
                for (source, plane) in lines.into_iter().zip(planes.iter_mut()) {
                    self.cdef_filter_block_at(CHROMA_SIZE, source, (x, y), args, plane);
                }
            }
        }
    }
}

/// [`Dsp::cdef_filter_band`] of a high-bit-depth (`u16`, 10 or 12 bpc)
/// picture at `depth`, dispatched through `self.high.cdef`:
///
/// - strengths scaled by `1 << (BitDepth − 8)` and damping by `BitDepth − 8`
///   bits (libaom `av1_cdef_filter_fb`, dav1d `cdef_brow` at 16 bpc);
/// - direction searched on samples shifted down to 8 bits via `find_dir`;
/// - interior blocks filtered directly from the `u16` line buffer (and dual
///   U+V 4x4 chroma blocks paired in one 512-bit pass where available);
/// - frame-edge blocks filtered from a padded `i16` window (`0x8000` padding)
///   via the SIMD `edge` kernels.
impl Dsp {
    pub(crate) fn cdef_filter_band_u16(
        &self,
        lines: &mut CdefLines<u16>,
        picture: &mut Picture<u16>,
        rows: Range<usize>,
        units: &[CdefUnit],
        (sets, depth): (&CdefSets, BitDepth),
    ) {
        let bits = depth.above_eight();
        let fns = &self.high.cdef;
        if !prepare_band_lines(lines, picture, &rows, units, sets) {
            return;
        }
        let layout = ChromaLayout::of(picture);
        let [luma_plane, u_plane, v_plane] = picture.planes_mut();
        let [luma_lines, u_lines, v_lines] = &lines.planes;
        let mut luma = luma_plane.view_mut();
        let mut chroma = [u_plane.view_mut(), v_plane.view_mut()];
        let (luma_args, chroma_args) = resolve_band_args_u16(sets, bits);
        let (width, height) = (luma_lines.width(), luma_lines.height());
        for unit in units {
            assert!(
                rows.contains(&unit.y)
                    && unit.x + LUMA_SIZE <= width
                    && unit.y + LUMA_SIZE <= height,
                "CDEF unit outside the band being filtered"
            );
            let index = usize::from(unit.set);
            let set = sets.sets()[index];
            let (dir, var) = if set.needs_direction() {
                assert!(
                    unit.y + LUMA_SIZE <= luma_lines.filled_rows(),
                    "CDEF unit outside the picture"
                );
                let start = luma_lines.index(unit.x, unit.y);
                // SAFETY: `self.high` matches this CPU; `luma_lines` holds the
                // 8x8 unit starting at `start` with stride `width`.
                unsafe { (fns.find_dir)(&luma_lines.samples()[start..], width, bits) }
            } else {
                (0, 0)
            };
            let slot = if set.luma_primary == 0 {
                0
            } else {
                contrast_slot(var)
            };
            if let Some(base_args) = luma_args[index][slot] {
                let dir = if set.luma_primary == 0 { 0 } else { dir };
                let args = base_args.with_dir(dir);
                filter_block_u16(
                    fns,
                    LUMA_SIZE,
                    luma_lines,
                    (unit.x, unit.y),
                    &args,
                    &mut luma,
                );
            }
            if set.filters_chroma() {
                let dir = if set.chroma_primary == 0 { 0 } else { dir };
                if layout.is_420() {
                    filter_chroma_u16(
                        fns,
                        &chroma_args[index].with_dir(dir),
                        [u_lines, v_lines],
                        (unit.x / 2, unit.y / 2),
                        &mut chroma,
                    );
                } else {
                    // `Cdef_Uv_Dir` maps the direction a primary strength uses.
                    let dir = if set.chroma_primary == 0 {
                        0
                    } else {
                        layout.direction(dir)
                    };
                    let args = chroma_args[index].with_dir(dir);
                    filter_chroma_blocks_u16(
                        fns,
                        layout,
                        &args,
                        [u_lines, v_lines],
                        (unit.x, unit.y),
                        &mut chroma,
                    );
                }
            }
        }
    }
}

/// Contrast below `1 << VAR_SHIFT` is the lowest non-zero class.
const VAR_SHIFT: u32 = 6;
/// Highest contrast class (`0..=12`, plus `var == 0`).
const MAX_CLASS: u32 = 12;
/// Scale of the lowest non-zero class, in sixteenths.
const BASE_SCALE: u32 = 4;

const fn contrast_slots() -> usize {
    MAX_CLASS as usize + 2
}

fn resolve_band_args_u16(
    sets: &CdefSets,
    bits: u32,
) -> (
    [[Option<CdefArgs>; contrast_slots()]; CDEF_MAX_SETS],
    [CdefArgs; CDEF_MAX_SETS],
) {
    let scale = |strength: u8| u16::from(strength) << bits;
    let unused = CdefArgs::new(0, 0, 0, sets.damping);
    let mut luma_args = [[None; contrast_slots()]; CDEF_MAX_SETS];
    let mut chroma_args = [unused; CDEF_MAX_SETS];
    for (i, set) in sets.sets().iter().enumerate() {
        if set.filters_luma() {
            let sec = scale(set.luma_secondary);
            for (slot, entry) in luma_args[i].iter_mut().enumerate() {
                let pri = if set.luma_primary == 0 || slot == 0 {
                    0
                } else {
                    adjusted_from_class(scale(set.luma_primary), (slot - 1) as u32)
                };
                if pri | sec != 0 {
                    *entry = Some(CdefArgs::scaled(pri, sec, 0, (sets.damping, bits)));
                }
            }
        }
        if set.filters_chroma() {
            chroma_args[i] = CdefArgs::scaled(
                scale(set.chroma_primary),
                scale(set.chroma_secondary),
                0,
                (sets.damping.saturating_sub(1), bits),
            );
        }
    }
    (luma_args, chroma_args)
}

#[inline]
fn contrast_slot(var: i32) -> usize {
    if var == 0 {
        return 0;
    }
    let class = match (var as u32) >> VAR_SHIFT {
        0 => 0,
        high => high.ilog2().min(MAX_CLASS),
    };
    1 + class as usize
}

#[inline]
fn adjusted_from_class(strength: u16, class: u32) -> u16 {
    ((u32::from(strength) * (BASE_SCALE + class) + 8) >> 4) as u16
}

/// [`cdef_adjust_strength`] of a strength scaled to the depth (up to
/// `15 << 4`).
fn cdef_adjust_strength_wide(strength: u16, var: i32) -> u16 {
    match contrast_slot(var) {
        0 => 0,
        slot => adjusted_from_class(strength, (slot - 1) as u32),
    }
}

/// [`Dsp::cdef_filter_chroma_blocks`] of `u16` samples.
#[inline(never)]
fn filter_chroma_blocks_u16(
    fns: &super::HighCdefFns,
    layout: ChromaLayout,
    args: &CdefArgs,
    lines: [&CdefSource<u16>; 2],
    unit: (usize, usize),
    planes: &mut [PlaneViewMut<'_, u16>; 2],
) {
    for block in 0..layout.blocks {
        let origin = layout.block(unit, block);
        if layout.side == CHROMA_SIZE {
            filter_chroma_u16(fns, args, lines, origin, planes);
        } else {
            for (source, plane) in lines.into_iter().zip(planes.iter_mut()) {
                filter_block_u16(fns, layout.side, source, origin, args, plane);
            }
        }
    }
}

#[allow(clippy::inline_always)]
#[inline(always)]
fn filter_chroma_u16(
    fns: &super::HighCdefFns,
    args: &CdefArgs,
    lines: [&CdefSource<u16>; 2],
    (x, y): (usize, usize),
    planes: &mut [PlaneViewMut<'_, u16>; 2],
) {
    let source = lines[0];
    match fns.interior_pair4 {
        Some(pair) if is_interior(source, (x, y), CHROMA_SIZE) => {
            assert!(
                y + CHROMA_SIZE + CDEF_PADDING <= source.filled_rows()
                    && y + CHROMA_SIZE + CDEF_PADDING <= lines[1].filled_rows(),
                "CDEF chroma block reads source rows not copied yet"
            );
            let [u, v] = planes;
            let stride = u.stride();
            let block = y * stride + x..(y + CHROMA_SIZE - 1) * stride + x + CHROMA_SIZE;
            let dst = [
                u.data_mut()[block.clone()].as_mut_ptr(),
                v.data_mut()[block].as_mut_ptr(),
            ];
            // SAFETY: `fns` matches this CPU; both U and V blocks are interior
            // and their destinations are disjoint 4x4 regions validated above.
            unsafe {
                pair(
                    [source.samples(), lines[1].samples()],
                    source.width(),
                    [source.index(x, y), lines[1].index(x, y)],
                    args,
                    dst,
                    stride,
                );
            }
        }
        _ => {
            for (src, plane) in lines.into_iter().zip(planes.iter_mut()) {
                filter_block_u16(fns, CHROMA_SIZE, src, (x, y), args, plane);
            }
        }
    }
}

#[allow(clippy::inline_always)]
#[inline(always)]
fn filter_block_u16(
    fns: &super::HighCdefFns,
    size: usize,
    src: &CdefSource<u16>,
    (x, y): (usize, usize),
    args: &CdefArgs,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    assert!(
        x + size <= src.width() && y + size <= src.height(),
        "CDEF block outside the plane"
    );
    let idx = usize::from(size == LUMA_SIZE);
    let stride = dst.stride();
    let out = &mut dst.data_mut()[y * stride + x..];
    if is_interior(src, (x, y), size) {
        assert!(
            y + size + CDEF_PADDING <= src.filled_rows(),
            "CDEF block reads source rows not copied yet"
        );
        let origin = src.index(x, y);
        // SAFETY: `fns` matches this CPU; all taps of this interior block lie
        // inside `src` and `out` covers `size` rows (validated by kernels).
        unsafe { (fns.interior[idx])(src.samples(), src.width(), origin, args, out, stride) };
        return;
    }
    if idx == 0
        && let Some(border) = fns.border4
    {
        // SAFETY: dispatch selects this ISA and checks the block footprint.
        unsafe { border(src, (x, y), args, out, stride) };
        return;
    }
    if size == LUMA_SIZE {
        filter_edge_u16::<12, 144>(fns.edge[1], src, (x, y), args, out, stride);
    } else {
        filter_edge_u16::<8, 64>(fns.edge[0], src, (x, y), args, out, stride);
    }
}

#[inline]
fn filter_edge_u16<const SIDE: usize, const SAMPLES: usize>(
    filter: super::CdefEdge16Fn,
    src: &CdefSource<u16>,
    (x, y): (usize, usize),
    args: &CdefArgs,
    out: &mut [u16],
    stride: usize,
) {
    let width = src.width();
    let first_x = x.saturating_sub(CDEF_PADDING);
    let first_y = y.saturating_sub(CDEF_PADDING);
    let left = CDEF_PADDING.saturating_sub(x);
    let top = CDEF_PADDING.saturating_sub(y);
    let columns = (SIDE - left).min(width - first_x);
    let rows = (SIDE - top).min(src.height() - first_y);
    let start = src.index(first_x, first_y);
    let pixels = &src.samples()[start..][..(rows - 1) * width + columns];
    let mut halo = [super::CDEF_UNAVAILABLE as u16; SAMPLES];
    let active = &mut halo[top * SIDE..][..rows * SIDE];
    match columns {
        6 => copy_edge_rows::<6, SIDE>(pixels, width, active, left, columns),
        8 => copy_edge_rows::<8, SIDE>(pixels, width, active, left, columns),
        10 => copy_edge_rows::<10, SIDE>(pixels, width, active, left, columns),
        12 => copy_edge_rows::<12, SIDE>(pixels, width, active, left, columns),
        _ => copy_edge_rows::<0, SIDE>(pixels, width, active, left, columns),
    }
    // SAFETY: i16 and u16 have the same layout, valid samples fit i16,
    // and the sentinel retains its bit pattern. The selected kernel
    // supports the current ISA, and both footprints are checked.
    unsafe {
        let halo = core::slice::from_raw_parts(halo.as_ptr().cast::<i16>(), SAMPLES);
        filter(
            halo,
            SIDE,
            CDEF_PADDING * SIDE + CDEF_PADDING,
            args,
            out,
            stride,
        );
    }
}

#[inline]
fn copy_edge_rows<const COLUMNS: usize, const SIDE: usize>(
    input: &[u16],
    width: usize,
    halo: &mut [u16],
    left: usize,
    columns: usize,
) {
    let columns = if COLUMNS == 0 { columns } else { COLUMNS };
    for (src, dst) in input.chunks(width).zip(halo.as_chunks_mut::<SIDE>().0) {
        dst[left..][..columns].copy_from_slice(&src[..columns]);
    }
}

/// Whether every tap of the `size` block at (`x`, `y`) lies inside the
/// plane of `src`.
pub(crate) fn is_interior<T: Sample>(
    src: &CdefSource<T>,
    (x, y): (usize, usize),
    size: usize,
) -> bool {
    x >= CDEF_PADDING
        && y >= CDEF_PADDING
        && x + size + CDEF_PADDING <= src.width()
        && y + size + CDEF_PADDING <= src.height()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjusted_strengths_match_the_formula() {
        assert_eq!(cdef_adjust_strength(10, 0), 0);
        // Class 0 below 64: strength * 4 / 16.
        assert_eq!(cdef_adjust_strength(10, 63), (10 * 4 + 8) >> 4);
        // 64..128 is class 0 too (log2 of 1); 1 << 20 caps at 12.
        assert_eq!(cdef_adjust_strength(15, 100), (15 * 4 + 8) >> 4);
        assert_eq!(cdef_adjust_strength(15, 1 << 20), (15 * 16 + 8) >> 4);
        assert_eq!(cdef_adjust_strength(7, 1000), (7 * (4 + 3) + 8) >> 4);
    }
}
