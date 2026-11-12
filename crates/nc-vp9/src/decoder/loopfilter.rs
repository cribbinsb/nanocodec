//! In-loop deblocking of a decoded frame with every Profile 0 feature:
//! per-segment levels, reference/mode deltas, rectangular and sub-8x8
//! blocks (VP9 §8.8; libvpx `vp9_loopfilter.c` `vp9_loop_filter_frame_init`
//! and `vp9_filter_block_plane_non420`, BSD-3-Clause, see
//! `THIRD_PARTY.md`).
//!
//! Superblocks run in raster order; in each, every plane filters all its
//! vertical edges, then all horizontal ones. Each 8x8 unit's edges come
//! from its block's transform size: 16-wide on 16x16/32x32 transform
//! edges, 8-wide on 8x8 edges and every 32-sample boundary, 4-wide
//! otherwise, plus the internal edge of 4x4 transforms. Skipped inter
//! blocks filter only their outer edges; a unit of level 0 filters none.

use nc_common::{Picture, Plane, PlaneIndex};
use nc_dsp::{Vp9FilterLimits as Limits, Vp9FilterWidth as Width};

use super::block::{BlockInfo, INTRA_FRAME, PredMode};
use super::frame::SB_MI;
use super::header::{LoopFilter, MAX_LOOP_FILTER, SegFeature, Segmentation};
use crate::segmentation::MAX_SEGMENTS;
use crate::transform::TxSize;
use crate::types::MI_SIZE;

/// Reference frames (intra, LAST, GOLDEN, ALTREF) and mode classes
/// (`MAX_MODE_LF_DELTAS`: ZEROMV, other inter modes).
const REFERENCES: usize = 4;
const MODE_CLASSES: usize = 2;

/// `lfi_n->lvl`: the level of every segment, reference and mode class
/// (`vp9_loop_filter_frame_init`).
pub(super) struct Levels([[[u8; MODE_CLASSES]; REFERENCES]; MAX_SEGMENTS]);

impl Levels {
    pub(super) fn new(lf: &LoopFilter, seg: &Segmentation) -> Self {
        let base = i32::from(lf.level);
        // Deltas count double from level 32 (`n_shift`).
        let scale = 1 << (base >> 5);
        let mut levels = [[[0u8; MODE_CLASSES]; REFERENCES]; MAX_SEGMENTS];
        for (segment, table) in levels.iter_mut().enumerate() {
            let level = match seg.feature(segment as u8, SegFeature::AltLf) {
                Some(data) if seg.absolute => i32::from(data),
                Some(data) => base + i32::from(data),
                None => base,
            }
            .clamp(0, MAX_LOOP_FILTER);
            if !lf.deltas_enabled {
                *table = [[level as u8; MODE_CLASSES]; REFERENCES];
                continue;
            }
            let clamp = |value: i32| value.clamp(0, MAX_LOOP_FILTER) as u8;
            table[0][0] = clamp(level + i32::from(lf.ref_deltas[0]) * scale);
            for (reference, modes) in table.iter_mut().enumerate().skip(1) {
                for (mode, entry) in modes.iter_mut().enumerate() {
                    *entry = clamp(
                        level
                            + i32::from(lf.ref_deltas[reference]) * scale
                            + i32::from(lf.mode_deltas[mode]) * scale,
                    );
                }
            }
        }
        Self(levels)
    }

    /// `get_filter_level` (`mode_lf_lut`: ZEROMV and intra modes are class 0).
    fn of(&self, info: &BlockInfo) -> u8 {
        let class = usize::from(info.ref_frame[0] > INTRA_FRAME && info.mode != PredMode::ZeroMv);
        self.0[usize::from(info.segment_id)][info.ref_frame[0] as usize][class]
    }
}

/// Edges of one unit in one direction.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct UnitEdges {
    /// Filter at the unit's left/top edge.
    edge: Option<Width>,
    /// 4-wide filter 4 samples in (4x4 transforms).
    internal: bool,
}

/// What the filter needs of each 8x8 unit, recorded as blocks decode.
#[derive(Debug, Clone, Copy)]
pub(super) struct Unit {
    level: u8,
    tx: TxSize,
    uv_tx: TxSize,
    /// Skipped inter block: only its outer edges are filtered.
    skip_inter: bool,
    /// Sub-8x8 blocks start a block at every unit.
    sub8x8: bool,
    /// The block's top-left 8x8 unit.
    origin: (u32, u32),
}

impl Unit {
    /// The unit record of a block at `(mi_row, mi_col)`.
    pub(super) fn of(info: &BlockInfo, levels: &Levels, (mi_row, mi_col): (usize, usize)) -> Self {
        Self {
            level: levels.of(info),
            tx: info.tx_size,
            uv_tx: info.size.uv_tx(info.tx_size),
            skip_inter: info.skip && info.is_inter(),
            sub8x8: info.size.is_sub8x8(),
            origin: (mi_row as u32, mi_col as u32),
        }
    }

    /// The unit at `(row, col)` starts its block horizontally / vertically.
    fn block_left(&self, col: usize) -> bool {
        self.sub8x8 || col == self.origin.1 as usize
    }

    fn block_top(&self, row: usize) -> bool {
        self.sub8x8 || row == self.origin.0 as usize
    }
}

/// [`Unit`]s of every 8x8 unit of the frame.
pub(super) struct Units {
    cols: usize,
    rows: usize,
    cells: Vec<Unit>,
}

impl Units {
    /// Units of a frame of `cols` x `rows` 8x8 units, before any block.
    pub(super) fn new(cols: usize, rows: usize) -> Self {
        let unfiltered = Unit {
            level: 0,
            tx: TxSize::Tx4,
            uv_tx: TxSize::Tx4,
            skip_inter: false,
            sub8x8: false,
            origin: (0, 0),
        };
        Self {
            cols,
            rows,
            cells: vec![unfiltered; cols * rows],
        }
    }

    /// Record `unit` over the 8x8 units of rows `rows` and columns `cols`.
    pub(super) fn fill(
        &mut self,
        rows: std::ops::Range<usize>,
        cols: std::ops::Range<usize>,
        unit: Unit,
    ) {
        for row in rows {
            let start = row * self.cols;
            self.cells[start + cols.start..start + cols.end].fill(unit);
        }
    }

    fn at(&self, row: usize, col: usize) -> &Unit {
        &self.cells[row * self.cols + col]
    }
}

/// The frame's deblocking, one superblock row at a time.
///
/// Filtering a superblock row touches only that row and the bottom of the
/// one above (already filtered), and intra prediction reads unfiltered
/// samples of the row above only, so the decoder filters each row as soon
/// as the row below it has decoded, while its samples are still in cache
/// (as libvpx's decoder does); the result equals filtering the whole frame
/// afterwards.
pub(super) struct Deblocker {
    /// Limits per filter level; empty when the frame is not filtered.
    limits: Vec<Limits>,
}

impl Deblocker {
    pub(super) fn new(lf: &LoopFilter) -> Self {
        let limits = if lf.level == 0 {
            Vec::new()
        } else {
            (0..=MAX_LOOP_FILTER as u8)
                .map(|level| Limits::with_sharpness(level, lf.sharpness))
                .collect()
        };
        Self { limits }
    }

    /// Deblock the superblock row starting at 8x8 unit row `sb_row` in
    /// place; its blocks must all be decoded.
    pub(super) fn filter_row(
        &self,
        dsp: &nc_dsp::Dsp,
        recon: &mut Picture,
        units: &Units,
        sb_row: usize,
    ) {
        if self.limits.is_empty() {
            return;
        }
        for sb_col in (0..units.cols).step_by(SB_MI) {
            for plane in PlaneIndex::ALL {
                filter_superblock(
                    dsp,
                    recon.plane_mut(plane),
                    plane != PlaneIndex::Y,
                    units,
                    (sb_row, sb_col),
                    &self.limits,
                );
            }
        }
    }
}

/// The edges of a unit along one direction (`vp9_filter_block_plane_non420`
/// mask building). `index` is the unit's position along the direction in
/// plane 8x8 units, `block_edge` whether the unit starts its block,
/// `border` whether a chroma unit is the frame's last mode-info unit.
fn unit_edges(
    skip_inter: bool,
    tx: TxSize,
    index: usize,
    block_edge: bool,
    border: bool,
) -> UnitEdges {
    let edge = if skip_inter && !block_edge {
        None
    } else {
        match tx {
            TxSize::Tx32 if index.is_multiple_of(4) => {
                Some(if border { Width::Eight } else { Width::Sixteen })
            }
            TxSize::Tx16 if index.is_multiple_of(2) => {
                Some(if border { Width::Eight } else { Width::Sixteen })
            }
            TxSize::Tx32 | TxSize::Tx16 => None,
            // 8-wide filtering on every 32-sample boundary.
            TxSize::Tx8 => Some(Width::Eight),
            TxSize::Tx4 => Some(if index.is_multiple_of(4) {
                Width::Eight
            } else {
                Width::Four
            }),
        }
    };
    UnitEdges {
        edge,
        internal: !skip_inter && tx == TxSize::Tx4,
    }
}

/// The plane's unit offsets (every `step`-th 8x8 unit) of a superblock at
/// `start` that lie before `limit`, and their count.
fn units_inside(start: usize, limit: usize, step: usize) -> ([usize; SB_MI], usize) {
    let mut units = [0; SB_MI];
    let mut count = 0;
    for unit in (0..SB_MI).step_by(step).take_while(|&u| start + u < limit) {
        units[count] = unit;
        count += 1;
    }
    (units, count)
}

/// Filter the `units` x 8 lines across the edge at plane sample `(x, y)`;
/// lines beyond the plane are skipped.
fn filter_edge(
    dsp: &nc_dsp::Dsp,
    plane: &mut Plane,
    (x, y): (usize, usize),
    (vertical, units): (bool, usize),
    width: Width,
    limits: Limits,
) {
    let (plane_w, plane_h) = (plane.width(), plane.height());
    let mut view = plane.view_mut();
    let stride = view.stride();
    let span = units * MI_SIZE;
    let (step, along, lines) = if vertical {
        (1, stride, span.min(plane_h - y))
    } else {
        (stride, 1, span.min(plane_w - x))
    };
    dsp.vp9_filter_edge(
        view.data_mut(),
        y * stride + x,
        step,
        along,
        lines,
        width,
        limits,
    );
}

#[allow(
    clippy::too_many_lines,
    reason = "mask building and both passes of one superblock plane"
)]
fn filter_superblock(
    dsp: &nc_dsp::Dsp,
    plane: &mut Plane,
    chroma: bool,
    frame: &Units,
    (sb_row, sb_col): (usize, usize),
    limits: &[Limits],
) {
    let ss = usize::from(chroma);
    let step = 1 << ss;
    let (row_units, row_count) = units_inside(sb_row, frame.rows, step);
    let (col_units, col_count) = units_inside(sb_col, frame.cols, step);
    let (rows, cols) = (&row_units[..row_count], &col_units[..col_count]);
    let mut vertical = [[UnitEdges::default(); SB_MI]; SB_MI];
    let mut horizontal = vertical;
    let mut level = [[0u8; SB_MI]; SB_MI];
    for &r in rows {
        for &c in cols {
            let (row, col) = (sb_row + r, sb_col + c);
            let unit = frame.at(row, col);
            level[r][c] = unit.level;
            if unit.level == 0 {
                continue;
            }
            let tx = if chroma { unit.uv_tx } else { unit.tx };
            let border_col = chroma && col == frame.cols - 1;
            let border_row = chroma && row == frame.rows - 1;
            vertical[r][c] = unit_edges(
                unit.skip_inter,
                tx,
                c >> ss,
                unit.block_left(col),
                border_col,
            );
            horizontal[r][c] = unit_edges(
                unit.skip_inter,
                tx,
                r >> ss,
                unit.block_top(row),
                border_row,
            );
            // `mask_4x4_int` follows the column border; the horizontal
            // pass also drops it on the last chroma row.
            vertical[r][c].internal &= !border_col;
            horizontal[r][c].internal = vertical[r][c].internal && !border_row;
        }
    }
    let to_plane = |units: usize| (units * MI_SIZE) >> ss;
    // A run of equal edges along the other axis is one kernel call, in the
    // same per-line order: an 8-line stripe is touched only by its own edges.
    let key = |edges: &[[UnitEdges; SB_MI]; SB_MI], r: usize, c: usize| (edges[r][c], level[r][c]);
    for &c in cols {
        let x = to_plane(sb_col + c);
        for run in rows.chunk_by(|&a, &b| key(&vertical, a, c) == key(&vertical, b, c)) {
            let (r, units) = (run[0], run.len());
            let y = to_plane(sb_row + r);
            let edges = vertical[r][c];
            let limits = limits[usize::from(level[r][c])];
            if let Some(width) = edges.edge
                && x != 0
            {
                filter_edge(dsp, plane, (x, y), (true, units), width, limits);
            }
            if edges.internal {
                filter_edge(dsp, plane, (x + 4, y), (true, units), Width::Four, limits);
            }
        }
    }
    for &r in rows {
        let y = to_plane(sb_row + r);
        for run in cols.chunk_by(|&a, &b| key(&horizontal, r, a) == key(&horizontal, r, b)) {
            let (c, units) = (run[0], run.len());
            let x = to_plane(sb_col + c);
            let edges = horizontal[r][c];
            let limits = limits[usize::from(level[r][c])];
            if let Some(width) = edges.edge
                && y != 0
            {
                filter_edge(dsp, plane, (x, y), (false, units), width, limits);
            }
            if edges.internal {
                filter_edge(dsp, plane, (x, y + 4), (false, units), Width::Four, limits);
            }
        }
    }
}
