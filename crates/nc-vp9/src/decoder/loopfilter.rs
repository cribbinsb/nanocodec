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

/// What the filter reads of the frame.
pub(super) struct FrameView<'a> {
    pub mi_cols: usize,
    pub mi_rows: usize,
    pub blocks: &'a [BlockInfo],
    pub grid: &'a [u32],
}

impl FrameView<'_> {
    fn at(&self, row: usize, col: usize) -> &BlockInfo {
        &self.blocks[self.grid[row * self.mi_cols + col] as usize]
    }
}

/// What the filter needs of each 8x8 unit, gathered once per frame for
/// all three planes.
#[derive(Debug, Clone, Copy)]
struct Unit {
    level: u8,
    tx: TxSize,
    uv_tx: TxSize,
    /// The unit starts its block horizontally / vertically (always for
    /// sub-8x8 blocks).
    block_left: bool,
    block_top: bool,
    /// Skipped inter block: only its outer edges are filtered.
    skip_inter: bool,
}

/// [`Unit`]s of every 8x8 unit of the frame.
struct Units {
    cols: usize,
    rows: usize,
    cells: Vec<Unit>,
}

impl Units {
    fn new(frame: &FrameView<'_>, levels: &Levels) -> Self {
        let mut cells = Vec::with_capacity(frame.mi_rows * frame.mi_cols);
        for row in 0..frame.mi_rows {
            for col in 0..frame.mi_cols {
                let info = frame.at(row, col);
                // Blocks are aligned to their size inside the superblock.
                let (bw, bh) = (info.size.width_mi(), info.size.height_mi());
                cells.push(Unit {
                    level: levels.of(info),
                    tx: info.tx_size,
                    uv_tx: info.size.uv_tx(info.tx_size),
                    block_left: info.size.width_4x4() == 1 || col & (bw - 1) == 0,
                    block_top: info.size.height_4x4() == 1 || row & (bh - 1) == 0,
                    skip_inter: info.skip && info.is_inter(),
                });
            }
        }
        Self {
            cols: frame.mi_cols,
            rows: frame.mi_rows,
            cells,
        }
    }

    fn at(&self, row: usize, col: usize) -> &Unit {
        &self.cells[row * self.cols + col]
    }
}

/// Deblock `recon` in place.
pub(super) fn apply(
    dsp: &nc_dsp::Dsp,
    recon: &mut Picture,
    frame: &FrameView<'_>,
    lf: &LoopFilter,
    levels: &Levels,
) {
    if lf.level == 0 {
        return;
    }
    let limits: Vec<Limits> = (0..=MAX_LOOP_FILTER as u8)
        .map(|level| Limits::with_sharpness(level, lf.sharpness))
        .collect();
    let units = Units::new(frame, levels);
    for sb_row in (0..frame.mi_rows).step_by(SB_MI) {
        for sb_col in (0..frame.mi_cols).step_by(SB_MI) {
            for plane in PlaneIndex::ALL {
                filter_superblock(
                    dsp,
                    recon.plane_mut(plane),
                    plane != PlaneIndex::Y,
                    &units,
                    (sb_row, sb_col),
                    &limits,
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
            vertical[r][c] = unit_edges(unit.skip_inter, tx, c >> ss, unit.block_left, border_col);
            horizontal[r][c] = unit_edges(unit.skip_inter, tx, r >> ss, unit.block_top, border_row);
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
