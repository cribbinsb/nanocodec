//! Deblocking of decoded frames (AV1 §7.14) from the decoder's own edge
//! state. Each block is recorded once: its position and size, its uniform
//! luma transform size (`LoopfilterTxSizes`; the leaves of an inter
//! transform tree are recorded as luma-only areas of their own), whether it
//! is a skipped inter block, whether it carries chroma, and its filter
//! levels (§7.14.4: segment features, superblock deltas, reference and
//! mode deltas). Chroma
//! sizes follow from the block size (`get_plane_residual_size`,
//! `get_tx_size`), so U and V share one record. What a later edge reads
//! across from an area (the transform side, the area's extent along the
//! edge and its levels) goes into its right column, stored column-major
//! for vertical edges, and its bottom row for horizontal ones: two
//! contiguous runs, not the area. The filter visits each area's transform
//! edges: the first against its neighbours' records, in runs over which
//! the filter length and level stay the same, the inner ones (both sides
//! this area's) whole, as libaom's `av1/common/av1_loopfilter.c` decides
//! them (BSD-2-Clause, Copyright (c) 2016, Alliance for Open Media; see
//! `THIRD_PARTY.md`).
//!
//! Order (§7.14.1): per plane, every vertical edge, then every horizontal
//! one. Within a pass edges never interact (a filter's reach on each side
//! stays within the smaller transform side across the edge), so areas are
//! visited in decoding order.
use super::block_info::splat_slice;
use super::block_size::BlockSize;
use super::frame_header::quant::{MAX_SEGMENTS, SEG_LVL_ALT_LF_Y_V};
use super::frame_header::{INTRA_FRAME, LoopFilter, TOTAL_REFS};
use super::subset::Segments;
use super::transform::{TxSize, chroma_block};
use nc_common::{ChromaFormat, Picture, PlaneIndex, PlaneViewMut};
use nc_dsp::{AV1_EDGE_LINES, Av1EdgeFilter, Av1FilterLength, EdgeRun};
use nc_dsp::{DepthKernels, Pixel};

/// Luma samples per 4x4 unit, log2.
const UNIT_LOG2: u8 = 2;
/// `MAX_LOOP_FILTER`.
const MAX_LEVEL: i32 = 63;
/// Level above which the deltas are scaled up (`nShift = lvlSeg >> 5`).
const DELTA_SCALE_SHIFT: u32 = 5;
/// `blimit = 2 · (level + 2) + limit`, `thresh = level >> 4` (§7.14.4).
const BLIMIT_LEVEL_OFFSET: u32 = 2;
const THRESH_SHIFT: u32 = 4;
/// Sharpness above which the inner limit shifts by two, not one.
const SHARPNESS_DOUBLE_SHIFT: u8 = 4;
/// `limit` is capped at `9 − sharpness` when sharpness is nonzero.
const SHARPNESS_LIMIT_BASE: u8 = 9;
/// The sides (4 and 8 samples, log2) below which the filter shortens.
const SIDE_4: u8 = 2;
const SIDE_8: u8 = 3;
/// Level index (`loop_filter_level[i]`) of U; V follows.
const U_LEVEL: usize = 2;

/// The levels of one block: `loop_filter_level[i]`-based for luma
/// vertical edges, luma horizontal edges, U and V.
pub(super) type BlockLevels = [u8; 4];

/// What an edge reads across from one 4x4 unit of an area's right column
/// (vertical edges) or bottom row (horizontal edges): the transform side
/// across the edge and the area's extent along it (log2 samples, 3 bits
/// each), and two levels of 6 bits: luma's for this direction, or U's and
/// V's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(transparent)]
struct Side(u32);

const SIDE_BITS: u32 = 3;
const SIDE_MASK: u32 = (1 << SIDE_BITS) - 1;
const LEVEL_BITS: u32 = 6;
const LEVEL_MASK: u32 = (1 << LEVEL_BITS) - 1;
const EXTENT_SHIFT: u32 = SIDE_BITS;
const LEVEL_SHIFT: u32 = 2 * SIDE_BITS;

impl Side {
    fn new(tx_side: u8, extent: u8, levels: [u8; 2]) -> Self {
        Self(
            u32::from(tx_side)
                | u32::from(extent) << EXTENT_SHIFT
                | u32::from(levels[0]) << LEVEL_SHIFT
                | u32::from(levels[1]) << (LEVEL_SHIFT + LEVEL_BITS),
        )
    }
    fn tx_side(self) -> u8 {
        (self.0 & SIDE_MASK) as u8
    }
    fn extent(self) -> u8 {
        ((self.0 >> EXTENT_SHIFT) & SIDE_MASK) as u8
    }
    /// Level 0 (luma, or U) or 1 (V).
    fn level(self, which: usize) -> u8 {
        ((self.0 >> (LEVEL_SHIFT + LEVEL_BITS * which as u32)) & LEVEL_MASK) as u8
    }
}

/// A block (or an inter transform tree leaf) as the loop filter sees it.
#[derive(Debug, Clone, Copy)]
pub(super) struct EdgeBlock {
    /// The block's size.
    pub size: BlockSize,
    /// A skipped inter block: only its block edges are filtered.
    pub skipped_inter: bool,
    /// The block's levels.
    pub levels: BlockLevels,
}

/// An area of a plane tiled by one transform size: its top-left unit,
/// its size, transform size and block size there (log2 samples), and two
/// levels (luma: vertical and horizontal edges; chroma: U and V).
#[derive(Debug, Clone, Copy)]
struct Area {
    origin: (u16, u16),
    size: (u8, u8),
    tx: (u8, u8),
    block: (u8, u8),
    skipped_inter: bool,
    levels: [u8; 2],
}

/// The areas of one plane (U and V share theirs), with their right-column
/// and bottom-row records.
#[derive(Debug, Default)]
struct PlaneSides {
    /// Every area, in decoding order.
    areas: Vec<Area>,
    /// Areas already filtered (a prefix of `areas`).
    filtered: usize,
    /// Units per row and per column.
    columns: usize,
    rows: usize,
    /// Right-column records, column-major (`x * rows + y`).
    right: Vec<Side>,
    /// Bottom-row records, row-major (`y * columns + x`).
    bottom: Vec<Side>,
}

impl PlaneSides {
    fn start_frame(&mut self, columns: usize, rows: usize) {
        (self.columns, self.rows) = (columns, rows);
        self.areas.clear();
        self.filtered = 0;
        self.right.resize(columns * rows, Side::default());
        self.bottom.resize(columns * rows, Side::default());
    }
    /// Record `area`, whose sides read `levels` for vertical and for
    /// horizontal edges; units outside the frame are left out.
    #[allow(
        clippy::inline_always,
        reason = "twice per block; out of line its set-up cost ~28M instructions on pan 360p"
    )]
    #[inline(always)]
    fn record(&mut self, area: Area, levels: [[u8; 2]; 2]) {
        self.areas.push(area);
        let (columns, rows) = (self.columns, self.rows);
        let (x4, y4) = (usize::from(area.origin.0), usize::from(area.origin.1));
        let (size, tx) = (area.size, area.tx);
        let (w4, h4) = (1 << (size.0 - UNIT_LOG2), 1 << (size.1 - UNIT_LOG2));
        let right = x4 + w4 - 1;
        if right < columns && y4 < rows {
            let first = right * rows;
            splat_slice(
                &mut self.right[first + y4..first + (y4 + h4).min(rows)],
                Side::new(tx.0, size.1, levels[0]),
            );
        }
        let bottom = y4 + h4 - 1;
        if bottom < rows && x4 < columns {
            let first = bottom * columns;
            splat_slice(
                &mut self.bottom[first + x4..first + (x4 + w4).min(columns)],
                Side::new(tx.1, size.0, levels[1]),
            );
        }
    }
}

/// A count of luma and of chroma areas: where the map stood at some point
/// of the frame's decoding.
#[derive(Debug, Clone, Copy)]
pub(super) struct AreaMark([usize; 2]);

/// Most bytes of an [`EdgeMap`] per 4x4 unit of luma, for luma and full-size
/// chroma: a transform's area, in a vector that may take twice its need, and
/// its two sides.
pub(super) const UNIT_BYTES: usize = 2 * (2 * size_of::<Area>() + 2 * size_of::<Side>());

/// The edge state of a frame, reused across frames.
#[derive(Debug, Default)]
pub(super) struct EdgeMap {
    /// The frame is deblocked (a luma level is nonzero, as [`apply`]
    /// tests): otherwise nothing is recorded, as nothing reads the map.
    recording: bool,
    luma: PlaneSides,
    /// U and V share their areas (and sizes).
    chroma: PlaneSides,
    /// The chroma subsampling (log2 per axis).
    subsampling: (usize, usize),
    /// Scratch pending-run slots reused across every plane/direction pass
    /// (every pass drains its active slots back to `None`).
    pending: Vec<Option<Run>>,
    /// The lane kernels' entry table, reused by every pass.
    lanes: nc_dsp::LoopFilterLanes,
}

/// A block's chroma plane size in a format subsampled by `subsampling`,
/// and the size of its chroma transforms `tx` (log2 samples).
fn chroma_sizes(block: BlockSize, subsampling: (usize, usize), tx: TxSize) -> ((u8, u8), (u8, u8)) {
    (
        chroma_block(block, subsampling),
        (tx.width_log2(), tx.height_log2()),
    )
}

impl EdgeMap {
    /// Shape the map for a frame of `mi_cols` x `mi_rows` luma units (both
    /// even) whose chroma is in `format`. Stale records are never read: a
    /// unit an edge reads across from is in the right column or bottom row
    /// of an area inside the frame, written before the filter runs. Frames
    /// that are not deblocked (`lf`'s luma levels both zero) record
    /// nothing.
    pub(super) fn start_frame(
        &mut self,
        mi_cols: usize,
        mi_rows: usize,
        format: ChromaFormat,
        lf: &LoopFilter,
    ) {
        self.recording = deblocked(lf);
        self.subsampling = format.subsampling();
        let (ss_x, ss_y) = self.subsampling;
        self.luma.start_frame(mi_cols, mi_rows);
        self.chroma.start_frame(mi_cols >> ss_x, mi_rows >> ss_y);
    }
    /// The areas recorded so far, as a bound for [`apply`].
    pub(super) fn mark(&self) -> AreaMark {
        AreaMark([self.luma.areas.len(), self.chroma.areas.len()])
    }
    /// Record a block at luma unit (`mi_col`, `mi_row`), whose luma is one
    /// area of `luma_tx` transforms (`None` when its transform tree's
    /// leaves are recorded with [`EdgeMap::leaf`]) and whose chroma, when
    /// it carries it, is coded in `chroma_tx` transforms (4x4 in lossless
    /// blocks: §5.11.34 `residual` stores that size in
    /// `LoopfilterTxSizes`, which §7.14.3 reads). Blocks starting outside
    /// the frame are not recorded.
    #[inline]
    pub(super) fn block(
        &mut self,
        (mi_col, mi_row): (usize, usize),
        block: EdgeBlock,
        luma_tx: Option<(u8, u8)>,
        chroma_tx: Option<TxSize>,
    ) {
        if !self.recording || mi_col >= self.luma.columns || mi_row >= self.luma.rows {
            return;
        }
        let l = block.levels;
        if let Some(tx) = luma_tx {
            let size = (block.size.width_log2(), block.size.height_log2());
            let area = Area {
                origin: (mi_col as u16, mi_row as u16),
                size,
                tx,
                block: size,
                skipped_inter: block.skipped_inter,
                levels: [l[0], l[1]],
            };
            self.luma.record(area, [[l[0]; 2], [l[1]; 2]]);
        }
        if let Some(chroma_tx) = chroma_tx {
            let (ss_x, ss_y) = self.subsampling;
            let (size, tx) = chroma_sizes(block.size, self.subsampling, chroma_tx);
            let levels = [l[U_LEVEL], l[U_LEVEL + 1]];
            let area = Area {
                origin: ((mi_col >> ss_x) as u16, (mi_row >> ss_y) as u16),
                size,
                tx,
                block: size,
                skipped_inter: block.skipped_inter,
                levels,
            };
            self.chroma.record(area, [levels, levels]);
        }
    }
    /// Record one leaf of an inter block's transform tree: a luma area of
    /// one `tx` transform at luma unit (`x4`, `y4`).
    #[allow(
        clippy::extra_unused_type_parameters,
        reason = "one copy per decoder instance, kept inlined (docs/handoff/high-bit-depth.md)"
    )]
    pub(super) fn leaf<T>(&mut self, (x4, y4): (usize, usize), tx: (u8, u8), block: EdgeBlock) {
        if !self.recording || x4 >= self.luma.columns || y4 >= self.luma.rows {
            return;
        }
        let l = block.levels;
        let area = Area {
            origin: (x4 as u16, y4 as u16),
            size: tx,
            tx,
            block: (block.size.width_log2(), block.size.height_log2()),
            skipped_inter: block.skipped_inter,
            levels: [l[0], l[1]],
        };
        self.luma.record(area, [[l[0]; 2], [l[1]; 2]]);
    }
}

/// The levels of every (segment, reference, mode type) of a frame
/// without superblock deltas (§7.14.4): dav1d's level table.
#[derive(Debug, Clone, Copy)]
pub(super) struct LevelTable {
    levels: [[[BlockLevels; 2]; TOTAL_REFS]; MAX_SEGMENTS],
}

impl LevelTable {
    pub(super) fn new(lf: &LoopFilter, segments: Option<&Segments>) -> Self {
        let levels = std::array::from_fn(|segment| {
            std::array::from_fn(|reference| {
                std::array::from_fn(|mode_type| {
                    block_levels(lf, segments, segment as u8, [0; 4], (reference, mode_type))
                })
            })
        });
        Self { levels }
    }
    /// The levels of a block of `segment` predicted from `reference`
    /// (`INTRA_FRAME` for intra blocks); `mode_type` is 1 for inter modes
    /// other than `GLOBALMV` (`NEARESTMV`, `NEARMV`, `NEWMV`).
    pub(super) fn get(&self, segment: u8, reference: usize, mode_type: usize) -> BlockLevels {
        self.levels[usize::from(segment)][reference][mode_type]
    }
}

/// The levels of a block of `segment` in a superblock whose loop filter
/// deltas are `deltas` (`DeltaLF[]` per `loop_filter_level[i]`),
/// predicted from `reference` with mode type `mode_type` (§7.14.4).
pub(super) fn block_levels(
    lf: &LoopFilter,
    segments: Option<&Segments>,
    segment: u8,
    deltas: [i8; 4],
    (reference, mode_type): (usize, usize),
) -> BlockLevels {
    std::array::from_fn(|i| {
        let offset = segments.and_then(|s| s.feature(segment, SEG_LVL_ALT_LF_Y_V + i));
        filter_level(lf, i, (deltas[i], offset), reference, mode_type)
    })
}

/// `get_filter_level` (§7.14.4) of edge class `i` (luma vertical, luma
/// horizontal, U, V): the frame's level moved by the superblock's delta
/// and the segment's offset (each clamped), then by the reference and
/// mode deltas.
fn filter_level(
    lf: &LoopFilter,
    i: usize,
    (delta, segment_offset): (i8, Option<i16>),
    reference: usize,
    mode_type: usize,
) -> u8 {
    let mut base = (i32::from(lf.level[i]) + i32::from(delta)).clamp(0, MAX_LEVEL);
    if let Some(offset) = segment_offset {
        base = (base + i32::from(offset)).clamp(0, MAX_LEVEL);
    }
    if !lf.delta_enabled {
        return base as u8;
    }
    let shift = base >> DELTA_SCALE_SHIFT;
    let mut level = base + (i32::from(lf.deltas.refs[reference]) << shift);
    if reference != INTRA_FRAME {
        level += i32::from(lf.deltas.modes[mode_type]) << shift;
    }
    level.clamp(0, MAX_LEVEL) as u8
}

/// `limit`, `blimit` and `thresh` of `level` (§7.14.4).
fn thresholds(sharpness: u8, level: u8, length: Av1FilterLength) -> Av1EdgeFilter {
    let shift = u32::from(sharpness > 0) + u32::from(sharpness > SHARPNESS_DOUBLE_SHIFT);
    let mut limit = level >> shift;
    if sharpness > 0 {
        limit = limit.min(SHARPNESS_LIMIT_BASE - sharpness);
    }
    let limit = limit.max(1);
    Av1EdgeFilter {
        length,
        limit,
        blimit: (2 * (u32::from(level) + BLIMIT_LEVEL_OFFSET) + u32::from(limit)) as u8,
        thresh: level >> THRESH_SHIFT,
    }
}

/// [`thresholds`] of every level of a frame (length 4 as a placeholder).
type Limits = [Av1EdgeFilter; MAX_LEVEL as usize + 1];

fn limits(sharpness: u8) -> Limits {
    std::array::from_fn(|level| thresholds(sharpness, level as u8, Av1FilterLength::Four))
}

/// Filter length from the smaller transform side across the edge (log2,
/// §7.14.3): luma 4 / 8 / 14 taps for 4 / 8 / 16+ samples, chroma 4 / 6.
fn filter_length(luma: bool, side_log2: u8) -> Av1FilterLength {
    match (luma, side_log2) {
        (_, SIDE_4) => Av1FilterLength::Four,
        (false, _) => Av1FilterLength::Six,
        (true, SIDE_8) => Av1FilterLength::Eight,
        (true, _) => Av1FilterLength::Fourteen,
    }
}

/// Whether a frame is deblocked at all: §7.14.1 skips the whole process
/// when both luma levels are zero (chroma levels are then not coded).
fn deblocked(lf: &LoopFilter) -> bool {
    lf.level[0] != 0 || lf.level[1] != 0
}

/// Deblock `recon` (§7.14) with the frame's `lf` parameters: the areas
/// recorded before `until` (every area when `None`) not filtered yet.
/// `width` x `height` is the frame size: edges at or beyond it are not
/// filtered.
///
/// Filtering a frame in parts, in decoding order, gives the frame-wide
/// result: within a plane and direction edges do not interact (see
/// [`PlanePass`]), and across a part's boundary a vertical edge reads and
/// writes only its own lines, while the horizontal edges inside a part
/// reach no sample of the next (each filter stays within the transforms on
/// its sides).
pub(super) fn apply<T: Pixel>(
    kernels: DepthKernels<'_>,
    recon: &mut Picture<T>,
    map: &mut EdgeMap,
    lf: &LoopFilter,
    (width, height): (usize, usize),
    runs: &mut Vec<EdgeRun<Av1EdgeFilter>>,
    until: Option<AreaMark>,
) {
    if !deblocked(lf) {
        return;
    }
    let ends = until.map_or([map.luma.areas.len(), map.chroma.areas.len()], |m| m.0);
    let parts = [map.luma.filtered..ends[0], map.chroma.filtered..ends[1]];
    let limits = limits(lf.sharpness);
    for plane in PlaneIndex::ALL {
        let index = plane as usize;
        if plane != PlaneIndex::Y && lf.level[index + 1] == 0 {
            continue;
        }
        let areas = parts[usize::from(plane != PlaneIndex::Y)].clone();
        if areas.is_empty() {
            continue;
        }
        // The lane kernels' last group of a column reads and writes back
        // whole groups of lines, unchanged, past the frame: into the border,
        // which is extended again after the loop filters.
        let size = recon.chroma_format().plane_size(plane, (width, height));
        let mut view = recon.plane_mut(plane).view_mut_to_end();
        let sides = if plane == PlaneIndex::Y {
            &map.luma
        } else {
            &map.chroma
        };
        for vertical in [true, false] {
            let pass = Pass {
                sides,
                pending: &mut map.pending,
                plane,
                limits: &limits,
                size,
                runs: &mut *runs,
                lanes: &mut map.lanes,
            };
            if vertical {
                pass.filter::<T, true>(kernels, &mut view, areas.clone());
            } else {
                pass.filter::<T, false>(kernels, &mut view, areas.clone());
            }
        }
    }
    map.luma.filtered = ends[0];
    map.chroma.filtered = ends[1];
}

/// What one [`PlanePass`] borrows.
struct Pass<'a> {
    sides: &'a PlaneSides,
    pending: &'a mut Vec<Option<Run>>,
    plane: PlaneIndex,
    limits: &'a Limits,
    size: (usize, usize),
    runs: &'a mut Vec<EdgeRun<Av1EdgeFilter>>,
    lanes: &'a mut nc_dsp::LoopFilterLanes,
}

impl Pass<'_> {
    /// Filter the edges of `areas` in one direction: into the lane
    /// kernels' entry table when the ISA and plane allow a lane pass,
    /// else as runs. Each way is its own [`PlanePass`] instance, so the
    /// runs path compiles as it did before the lane passes.
    fn filter<T: Pixel, const VERTICAL: bool>(
        self,
        kernels: DepthKernels<'_>,
        view: &mut PlaneViewMut<'_, T>,
        areas: core::ops::Range<usize>,
    ) {
        let fits = self.size.0 <= view.width() && self.size.1 <= view.height();
        let luma = self.plane == PlaneIndex::Y;
        if fits && kernels.av1_lane_pass(&*view, VERTICAL, !luma, self.lanes) {
            PlanePass::<T, VERTICAL, true>::new(self).filter(kernels, view, areas);
        } else {
            self.runs.clear();
            PlanePass::<T, VERTICAL, false>::new(self).filter(kernels, view, areas);
        }
    }
}

/// Lines of one edge waiting to be filtered: `start..end` along it, with
/// one filter.
#[derive(Debug, Clone, Copy)]
struct Run {
    start: usize,
    end: usize,
    filter: Av1EdgeFilter,
}

/// One pass over one plane: its vertical edges (`VERTICAL`) or its
/// horizontal ones, each pass compiled on its own.
///
/// Areas come in decoding order, which visits the areas along any one
/// edge line in order; so each line keeps one pending run, which the next
/// run on it extends when it continues it with the same filter. Edges
/// within a pass do not interact, so filtering later changes nothing, and
/// the filter is called once per run of lines rather than once per area.
///
/// Generic over the sample type though only [`PlanePass::filter`] touches
/// samples: each instance then calls its own copy of the run building,
/// which stays inlined (shared by both instances it was not: +2.8 % 8-bit
/// decode instructions, callgrind, crowd 720p of ours).
///
/// `DIRECT`: finished runs go straight into the lane kernels' entry table
/// (a lane pass), not into the run list that `Dsp::av1_loop_filter_runs`
/// would convert (AVX2 decode −0.60 % / −0.10 % instructions on
/// `aom720_good4_1000k` / `svt720_p8_1000k`, 2026-11-20).
struct PlanePass<'a, T, const VERTICAL: bool, const DIRECT: bool> {
    sides: &'a PlaneSides,
    plane: PlaneIndex,
    limits: &'a Limits,
    /// The plane's part of the frame, in samples.
    size: (usize, usize),
    /// The pending run of each edge line (unit across the edges), borrowed
    /// from [`EdgeMap`] so passes never reallocate.
    pending: &'a mut [Option<Run>],
    min_across: usize,
    max_across: usize,
    /// The pass's finished runs, in order, for one filter call.
    runs: &'a mut Vec<EdgeRun<Av1EdgeFilter>>,
    lanes: &'a mut nc_dsp::LoopFilterLanes,
    samples: core::marker::PhantomData<T>,
}

impl<'a, T: Pixel, const VERTICAL: bool, const DIRECT: bool> PlanePass<'a, T, VERTICAL, DIRECT> {
    fn new(pass: Pass<'a>) -> Self {
        let Pass {
            sides,
            pending: pending_buf,
            plane,
            limits,
            size,
            runs,
            lanes,
        } = pass;
        let lines = if VERTICAL { sides.columns } else { sides.rows };
        if pending_buf.len() < lines {
            pending_buf.resize(lines, None);
        }
        Self {
            sides,
            plane,
            limits,
            size,
            pending: &mut pending_buf[..lines],
            min_across: lines,
            max_across: 0,
            runs,
            lanes,
            samples: core::marker::PhantomData,
        }
    }

    fn luma(&self) -> bool {
        self.plane == PlaneIndex::Y
    }

    fn sides(&self) -> &'a PlaneSides {
        self.sides
    }

    /// Which of an area's two levels this pass reads: luma's vertical or
    /// horizontal edges, or U's or V's.
    fn level_index(&self) -> usize {
        match self.plane {
            PlaneIndex::Y => usize::from(!VERTICAL),
            PlaneIndex::U => 0,
            PlaneIndex::V => 1,
        }
    }

    /// Filter the edges of `areas` (indices into the plane's areas).
    fn filter(
        mut self,
        kernels: DepthKernels<'_>,
        view: &mut PlaneViewMut<'_, T>,
        areas: core::ops::Range<usize>,
    ) {
        let (plane_width, plane_height) = self.size;
        let which = self.level_index();
        for area in &self.sides().areas[areas] {
            let (x4, y4) = (usize::from(area.origin.0), usize::from(area.origin.1));
            let level = area.levels[which];
            // Coordinates across (x for a vertical edge) and along the edge.
            let (across, along, across_limit, along_limit) = if VERTICAL {
                (x4, y4, plane_width, plane_height)
            } else {
                (y4, x4, plane_height, plane_width)
            };
            let (size_across, size_along, tx_side, block_side) = if VERTICAL {
                (area.size.0, area.size.1, area.tx.0, area.block.0)
            } else {
                (area.size.1, area.size.0, area.tx.1, area.block.1)
            };
            let start = along << UNIT_LOG2;
            // MiCols/MiRows round the frame up to 8 samples (§5.9.5), so an
            // area can start beyond the last sample along the edge: none
            // of its edge lines are on screen (§7.14.2 `onScreen`).
            if start >= along_limit {
                continue;
            }
            let end = (start + (1 << size_along)).min(along_limit);
            let first = across << UNIT_LOG2;
            let last = (first + (1 << size_across)).min(across_limit);
            // A skipped inter block filters only its block edges.
            let filtered =
                |edge: usize| !area.skipped_inter || edge.trailing_zeros() >= u32::from(block_side);
            // Edges at or beyond the frame's last sample are off screen
            // (§7.14.2 `onScreen`), though blocks there are decoded.
            if (1..across_limit).contains(&first) && filtered(first) {
                self.edge((across, start, end), tx_side, level);
            }
            // The inner edges have this area's transforms on both sides.
            if level != 0 {
                let step = 1 << tx_side;
                let mut edge = first + step;
                if edge < last {
                    let length = filter_length(self.luma(), tx_side);
                    while edge < last {
                        if filtered(edge) {
                            self.run(edge >> UNIT_LOG2, start..end, (level, length));
                        }
                        edge += step;
                    }
                }
            }
        }
        if self.min_across <= self.max_across {
            for across in self.min_across..=self.max_across {
                if let Some(run) = self.pending[across].take() {
                    self.finish(across, run);
                }
            }
        }
        if DIRECT {
            kernels.av1_loop_filter_lanes(view, VERTICAL, self.lanes);
        } else if !self.runs.is_empty() {
            kernels.av1_loop_filter_runs(view, VERTICAL, self.runs, self.lanes);
        }
    }

    /// The edge at unit `across` from sample `start` to `end` along it, of
    /// an area whose transform side across the edge is `tx_side` (log2)
    /// and whose level is `level`, in segments of the areas on the other
    /// side. Each is aligned to its size, so it ends at the next multiple
    /// of its extent along the edge.
    fn edge(&mut self, (across, start, end): (usize, usize, usize), tx_side: u8, level: u8) {
        let sides = self.sides();
        let (records, stride) = if VERTICAL {
            (&sides.right, sides.rows)
        } else {
            (&sides.bottom, sides.columns)
        };
        let line = &records[(across - 1) * stride..across * stride];
        let which = usize::from(self.plane == PlaneIndex::V);
        let mut along = start;
        while along < end {
            let other = line[along >> UNIT_LOG2];
            let next = (((along >> other.extent()) + 1) << other.extent()).min(end);
            let edge_level = if level == 0 {
                other.level(which)
            } else {
                level
            };
            let length = filter_length(self.luma(), tx_side.min(other.tx_side()));
            self.run(across, along..next, (edge_level, length));
            along = next;
        }
    }

    /// Queue the lines `lines` of the edge at unit `across` with `level`
    /// (none at level 0) and filter length `length`: extend the line's
    /// pending run, or filter that and start a new one.
    // Inlined: called per edge segment, mostly to extend a run.
    #[inline]
    fn run(
        &mut self,
        across: usize,
        lines: core::ops::Range<usize>,
        (level, length): (u8, Av1FilterLength),
    ) {
        if level == 0 {
            return;
        }
        self.min_across = self.min_across.min(across);
        self.max_across = self.max_across.max(across);
        let filter = Av1EdgeFilter {
            length,
            ..self.limits[usize::from(level)]
        };
        let pending = &mut self.pending[across];
        if let Some(run) = pending
            && run.end == lines.start
            && run.filter == filter
        {
            run.end = lines.end;
            return;
        }
        let next = Run {
            start: lines.start,
            end: lines.end,
            filter,
        };
        if let Some(run) = pending.replace(next) {
            self.finish(across, run);
        }
    }

    /// Add the finished `run` of the edge line at unit `across` to the
    /// pass's run list (whole 4-line units, as the edge filter takes them).
    fn finish(&mut self, across: usize, run: Run) {
        if DIRECT {
            let first = run.start >> UNIT_LOG2;
            let units = run.end.div_ceil(AV1_EDGE_LINES) - first;
            self.lanes.set_av1(across, first, units, run.filter);
            return;
        }
        let (x, y) = if VERTICAL {
            (across << UNIT_LOG2, run.start)
        } else {
            (run.start, across << UNIT_LOG2)
        };
        self.runs.push(EdgeRun {
            x,
            y,
            lines: (run.end - run.start).next_multiple_of(AV1_EDGE_LINES),
            filter: run.filter,
        });
    }
}

/// Lines one edge call filters, as the unit size.
const _: () = assert!(AV1_EDGE_LINES == 1 << UNIT_LOG2);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_the_reference_and_mode_deltas() {
        let mut lf = LoopFilter {
            level: [40, 20, 10, 0],
            sharpness: 0,
            delta_enabled: true,
            ..LoopFilter::default()
        };
        lf.deltas.modes = [0, -2];
        // Default deltas: INTRA_FRAME +1, LAST 0, GOLDEN -1. Level 40 has
        // nShift 1, so the deltas double.
        let table = LevelTable::new(&lf, None);
        assert_eq!(table.get(0, INTRA_FRAME, 0), [42, 21, 11, 1]);
        assert_eq!(table.get(0, 1, 1), [36, 18, 8, 0]);
        assert_eq!(table.get(0, 4, 0), [38, 19, 9, 0]);
        lf.delta_enabled = false;
        assert_eq!(LevelTable::new(&lf, None).get(0, 4, 1), [40, 20, 10, 0]);
    }

    #[test]
    fn segment_offsets_and_superblock_deltas_move_the_base_level() {
        use super::super::frame_header::quant::SegmentationFeatures;
        let lf = LoopFilter {
            level: [40, 20, 10, 5],
            ..LoopFilter::default()
        };
        let mut features = SegmentationFeatures::default();
        // Segment 3: luma vertical -50 (clamps to 0), U +60 (clamps to 63).
        features.enabled[3][SEG_LVL_ALT_LF_Y_V] = true;
        features.data[3][SEG_LVL_ALT_LF_Y_V] = -50;
        features.enabled[3][SEG_LVL_ALT_LF_Y_V + 2] = true;
        features.data[3][SEG_LVL_ALT_LF_Y_V + 2] = 60;
        let segments = Segments {
            features,
            last_active: 3,
            pre_skip: false,
            update_map: true,
            temporal_update: false,
        };
        let table = LevelTable::new(&lf, Some(&segments));
        assert_eq!(table.get(0, 1, 1), [40, 20, 10, 5]);
        assert_eq!(table.get(3, 1, 1), [0, 20, 63, 5]);
        // The superblock delta applies (and clamps) before the segment's.
        let levels = block_levels(&lf, Some(&segments), 3, [30, -30, -20, 0], (1, 1));
        assert_eq!(levels, [13, 0, 60, 5]);
    }

    #[test]
    fn thresholds_follow_the_sharpness_rules() {
        let t = thresholds(0, 10, Av1FilterLength::Four);
        assert_eq!((t.limit, t.blimit, t.thresh), (10, 34, 0));
        // 40 >> 2 = 10, capped at 9 - 5 = 4.
        let t = thresholds(5, 40, Av1FilterLength::Four);
        assert_eq!((t.limit, t.blimit, t.thresh), (4, 88, 2));
        assert_eq!(thresholds(5, 1, Av1FilterLength::Four).limit, 1);
    }

    #[test]
    fn chroma_sizes_follow_get_tx_size() {
        let sizes = |w_log2, h_log2| {
            let block = BlockSize::new(w_log2, h_log2).unwrap();
            chroma_sizes(block, (1, 1), TxSize::chroma(block, (1, 1)))
        };
        // 4x16 luma: 4x8 chroma; 128x128: 64x64 plane, 32x32 transforms;
        // 16x64: 8x32; 128x64: 64x32 plane, 32x32 transforms.
        assert_eq!(sizes(2, 4), ((2, 3), (2, 3)));
        assert_eq!(sizes(7, 7), ((6, 6), (5, 5)));
        assert_eq!(sizes(4, 6), ((3, 5), (3, 5)));
        assert_eq!(sizes(7, 6), ((6, 5), (5, 5)));
    }

    #[test]
    fn lossless_chroma_records_its_4x4_transforms() {
        // A lossless 32x32 block codes its 16x16 chroma in 4x4 transforms
        // (§5.11.34): the chroma edges inside it are transform edges
        // (Argon test8743_6421 and ten more filtered them as one 16x16).
        let mut map = EdgeMap::default();
        let deblocked = LoopFilter {
            level: [1, 1, 1, 1],
            ..LoopFilter::default()
        };
        map.start_frame(8, 8, ChromaFormat::Yuv420, &deblocked);
        let block = EdgeBlock {
            size: BlockSize::new(5, 5).unwrap(),
            skipped_inter: false,
            levels: [3, 4, 5, 6],
        };
        map.block((0, 0), block, Some((2, 2)), Some(TxSize::TX_4X4));
        let area = map.chroma.areas[0];
        assert_eq!((area.size, area.tx), ((4, 4), (2, 2)));
        assert_eq!(map.chroma.right[3 * 4].tx_side(), 2);
    }

    #[test]
    fn frames_not_deblocked_record_nothing() {
        let mut map = EdgeMap::default();
        map.start_frame(8, 4, ChromaFormat::Yuv420, &LoopFilter::default());
        let block = EdgeBlock {
            size: BlockSize::new(4, 3).unwrap(),
            skipped_inter: false,
            levels: [0; 4],
        };
        map.block((0, 0), block, Some((3, 3)), Some(TxSize::TX_4X4));
        map.leaf::<u8>((0, 0), (3, 3), block);
        assert!(map.luma.areas.is_empty() && map.chroma.areas.is_empty());
    }

    #[test]
    fn records_cover_the_area_inside_the_frame() {
        let mut map = EdgeMap::default();
        let deblocked = LoopFilter {
            level: [1, 1, 1, 1],
            ..LoopFilter::default()
        };
        map.start_frame(8, 4, ChromaFormat::Yuv420, &deblocked);
        let block = EdgeBlock {
            size: BlockSize::new(5, 4).unwrap(),
            skipped_inter: true,
            levels: [3, 4, 5, 6],
        };
        // A 32x16 block at luma unit (4, 2): its right column (unit 11)
        // and bottom row (unit 5) are outside the 8x4-unit frame.
        map.block(
            (4, 2),
            block,
            Some((5, 4)),
            Some(TxSize::chroma(block.size, (1, 1))),
        );
        assert!(
            map.luma
                .right
                .iter()
                .chain(&map.luma.bottom)
                .all(|&r| r == Side::default())
        );
        assert_eq!(map.luma.areas.len(), 1);
        // A 16x8 block of 8x8 transforms at (0, 0): luma right column unit
        // 3 (rows 0 and 1), bottom row unit 1 (columns 0 to 3); its 8x4
        // chroma at chroma unit (0, 0).
        let block = EdgeBlock {
            size: BlockSize::new(4, 3).unwrap(),
            ..block
        };
        map.block(
            (0, 0),
            block,
            Some((3, 3)),
            Some(TxSize::chroma(block.size, (1, 1))),
        );
        let right = map.luma.right[3 * 4 + 1];
        assert_eq!((right.tx_side(), right.extent(), right.level(0)), (3, 3, 3));
        let bottom = map.luma.bottom[8 + 3];
        assert_eq!(
            (bottom.tx_side(), bottom.extent(), bottom.level(0)),
            (3, 4, 4)
        );
        assert_eq!(map.luma.right[2 * 4], Side::default());
        let chroma = map.chroma.right[2];
        assert_eq!(
            (chroma.tx_side(), chroma.level(0), chroma.level(1)),
            (3, 5, 6)
        );
    }
}
