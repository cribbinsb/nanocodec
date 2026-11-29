//! The deblocking filter of the general decoder (dav2d `db_apply_tmpl.c`
//! and `deblock_tmpl.c`): every vertical edge of the frame, then every
//! horizontal one, each 4-line segment by nc-dsp's AV2 edge filter (AVM
//! `filt_choice` and the asymmetric ramp, the kernel the encoder's
//! reconstruction uses too).
//!
//! An edge's thresholds come from the quantizer of the 64x64 filter block
//! on each side with the side's segment delta (the mean of the two when
//! both filter, dav2d `setup_thr_sb_*`), offset per channel by the frame
//! header; sub-PU edges divide them by eight. Its maximum width comes from
//! its level ([`super::edges`]); edges on the top row of each 64-row band
//! leave the rows above shorter (luma at most 6 samples, chroma 2), as do
//! vertical edges along a tile's left side for the columns left of them
//! (dav2d `deblock_h_sb*`'s `edge`). A side
//! in a lossless segment is left unchanged. Edges along tile boundaries
//! come capped by the neighbouring tile's levels (`block::loop_filters`).

use nc_common::{BitDepth, PlaneViewMut};
use nc_dsp::{AV2_EDGE_LINES, Av2EdgeFilter, Dsp};

use super::FilterMaps;
use super::edges::{Direction, EdgeMap, LEVELS, MAX_CHROMA_LEVEL, MAX_LUMA_LEVEL, SUB_PU};
use crate::deblock::thresholds::{q_threshold_at, side_threshold_at};
use crate::general::block::pixels::Planes;
use crate::general::block::segmentation::SegmentMap;
use crate::general::block::{delta_qindex, segment_qindex};
use crate::general::frame_header::FrameHeader;
use crate::general::sample::Av2Sample;
use crate::general::sequence::{MAX_SEGMENTS, SequenceHeader};

/// Filter length (dav2d `max_width` × 2 + 2) by luma and chroma level.
const LUMA_LENGTHS: [u8; 4] = [4, 8, 14, 18];
const CHROMA_LENGTHS: [u8; 3] = [4, 8, 10];
/// The p side of a horizontal edge on a band's top row reaches at most 6
/// luma or 2 chroma samples up (dav2d `deblock_v_sb64*`'s `edge`).
const LUMA_BAND_TOP_LENGTH: u8 = 14;
const CHROMA_BAND_TOP_LENGTH: u8 = 6;
/// Rows of luma 4x4 units in a band (64 rows).
const BAND_UNITS: usize = 16;
/// Qindex units per deblocking delta step (dav2d `8 * delta_q`).
const DELTA_SCALE: i32 = 8;
/// Sub-PU edges scale both thresholds down by this shift.
const SUB_PU_SHIFT: u32 = 3;
const EDGE_SET_MASK: u8 = LEVELS | SUB_PU;
/// The bottom crop (dav2d "Crop deblock size on the bottom of the frame"):
/// a band within this many units of the frame's bottom has its 32-long
/// edges two units above the bottom shortened to level 2.
const CROP_REACH: usize = 4;
const CROP_ROWS_ABOVE: usize = 2;
/// The right crop: luma edges this many units left of the frame's right
/// side; chroma (bottom and right) edges on its last unit.
const CROP_LUMA_COLUMNS_LEFT: usize = 2;
const CROP_CHROMA_UNITS: usize = 1;

/// Quantizer and side thresholds of one filter block for one channel.
type Thresholds = (u16, u16);

/// A plane's filter channel: which edges it filters and their thresholds.
struct Channel<'a> {
    plane: usize,
    edges: &'a EdgeMap,
    chroma: bool,
    /// Per filter block and segment ([`Segments::count`] per block), by
    /// direction.
    thresholds: [Vec<Thresholds>; 2],
    /// Which directions the frame filters.
    directions: [bool; 2],
    /// The segment of each of the plane's 4x4 units.
    segments: Segments<'a>,
    /// The plane's unit columns where a tile starts (after the first).
    tile_columns: &'a [usize],
    /// The sample depth.
    depth: BitDepth,
}

/// A plane's segments as the filter reads them.
#[derive(Clone, Copy)]
struct Segments<'a> {
    /// The segment per unit, in frames with segmentation.
    map: Option<&'a SegmentMap>,
    /// Segments with thresholds per filter block.
    count: usize,
    /// The lossless segments, as a bit mask.
    lossless: u16,
}

impl Segments<'_> {
    /// The segment of unit (`column`, `row`).
    fn at(self, column: usize, row: usize) -> usize {
        self.map.map_or(0, |map| usize::from(map.get(row, column)))
    }

    /// Whether `segment` is lossless.
    fn lossless(self, segment: usize) -> bool {
        self.lossless >> segment & 1 != 0
    }
}

/// Deblock the reconstruction `planes` (padded to whole superblocks) of a
/// frame whose block layer filled `maps`.
pub fn filter<T: Av2Sample>(
    planes: &mut Planes<T>,
    maps: &mut FilterMaps,
    header: &FrameHeader,
    sequence: &SequenceHeader,
    dsp: &Dsp,
) {
    let deblock = &header.deblock;
    // Chroma is filtered only beside luma (dav2d builds no masks without
    // a luma direction).
    if !deblock.level_y.iter().any(|&on| on) {
        return;
    }
    adjust_edges(maps, header, sequence);
    let count = if header.segmentation.is_some() {
        MAX_SEGMENTS
    } else {
        1
    };
    // Each filter block's luma AC quantizer per segment (dav2d
    // `init_deblock_thr_lut_*`).
    let max = i32::from(sequence.max_qindex());
    let high_bit_depth = sequence.high_bit_depth;
    let segment_qindices = || {
        maps.qindex.iter().flat_map(move |&qindex| {
            (0..count).map(move |segment| segment_qindex(header, qindex, segment, max))
        })
    };
    let luma = |direction: usize| {
        let offset = DELTA_SCALE * i32::from(deblock.delta_q_y[direction]);
        segment_qindices()
            .map(|qindex| thresholds(qindex + offset, high_bit_depth))
            .collect()
    };
    let chroma = |ac: i8, delta: i8| -> Vec<Thresholds> {
        let base = i32::from(ac) + i32::from(sequence.quant.base_uv_ac_delta);
        segment_qindices()
            .map(|qindex| {
                let qindex = delta_qindex(qindex, base, max);
                thresholds(qindex + DELTA_SCALE * i32::from(delta), high_bit_depth)
            })
            .collect()
    };
    let segments = |chroma: bool| Segments {
        map: maps
            .segments
            .as_ref()
            .map(|maps| if chroma { &maps.chroma } else { &maps.luma }),
        count,
        lossless: header.lossless.segments,
    };
    let quantizer = &header.quantizer;
    let u = chroma(quantizer.u_ac, deblock.delta_q_u);
    // Tile column starts in luma and chroma units.
    let superblock_units = 1_usize << (header.superblock_log2 - 2);
    let starts = &header.tiles.column_starts;
    let luma_tiles: Vec<usize> = starts[1..starts.len() - 1]
        .iter()
        .map(|&start| usize::from(start) * superblock_units)
        .collect();
    let chroma_tiles: Vec<usize> = luma_tiles.iter().map(|&start| start / 2).collect();
    let channels = [
        Channel {
            plane: 0,
            edges: &maps.luma_edges,
            chroma: false,
            thresholds: [luma(0), luma(1)],
            directions: deblock.level_y,
            segments: segments(false),
            tile_columns: &luma_tiles,
            depth: sequence.depth(),
        },
        Channel {
            plane: 1,
            edges: &maps.chroma_edges,
            chroma: true,
            thresholds: [u.clone(), u],
            directions: [deblock.level_u; 2],
            segments: segments(true),
            tile_columns: &chroma_tiles,
            depth: sequence.depth(),
        },
        Channel {
            plane: 2,
            edges: &maps.chroma_edges,
            chroma: true,
            thresholds: [
                chroma(quantizer.v_ac, deblock.delta_q_v),
                chroma(quantizer.v_ac, deblock.delta_q_v),
            ],
            directions: [deblock.level_v; 2],
            segments: segments(true),
            tile_columns: &chroma_tiles,
            depth: sequence.depth(),
        },
    ];
    for channel in &channels {
        let plane = channel.plane;
        let stride = planes.stride[plane];
        let height = planes.data[plane].len() / stride;
        let Some(mut view) = PlaneViewMut::new(&mut planes.data[plane], stride, stride, height)
        else {
            continue;
        };
        for direction in [Direction::Vertical, Direction::Horizontal] {
            if channel.directions[direction as usize] {
                filter_direction(&mut view, channel, (maps.blocks_across, direction), dsp);
            }
        }
    }
}

/// Both thresholds of a channel's qindex (block qindex plus offsets) in a
/// sequence `high_bit_depth` steps deeper than 8 bits.
fn thresholds(qindex: i32, high_bit_depth: u8) -> Thresholds {
    (
        q_threshold_at(qindex, high_bit_depth),
        side_threshold_at(qindex, high_bit_depth),
    )
}

/// Shorten the 32-long horizontal luma edges two units above the bottom
/// of the frame's last bands (dav2d `dav2d_deblock_slice_cols`).
fn crop_bottom(edges: &mut EdgeMap) {
    let rows = edges.rows;
    for band in 0..rows.div_ceil(BAND_UNITS) {
        let top = band * BAND_UNITS;
        if top + BAND_UNITS + CROP_REACH > rows {
            let height = (rows - top).min(BAND_UNITS);
            let row = top + height - CROP_ROWS_ABOVE;
            edges.lower_line(
                Direction::Horizontal,
                row,
                MAX_LUMA_LEVEL,
                MAX_LUMA_LEVEL - 1,
            );
        }
    }
}

/// Shorten the edges whose filter would read past the 8-aligned frame:
/// AVM caps the transform size right of or below an edge within 16 luma
/// or 8 chroma samples of the frame's end at 16x16 or 8x8 (AVM v1.0.0
/// `set_lpf_parameters`' `clipped_ts`; dav2d ad6cdb05). Luma vertical
/// edges two units left of the right side, and chroma edges on the last
/// unit row and column, go one level down; [`crop_bottom`] does luma's
/// horizontal edges.
fn crop_frame_edges(luma: &mut EdgeMap, chroma: &mut EdgeMap) {
    let luma_column = luma.columns - CROP_LUMA_COLUMNS_LEFT;
    luma.lower_line(
        Direction::Vertical,
        luma_column,
        MAX_LUMA_LEVEL,
        MAX_LUMA_LEVEL - 1,
    );
    let (columns, rows) = (chroma.columns, chroma.rows);
    for (direction, line) in [
        (Direction::Horizontal, rows - CROP_CHROMA_UNITS),
        (Direction::Vertical, columns - CROP_CHROMA_UNITS),
    ] {
        chroma.lower_line(direction, line, MAX_CHROMA_LEVEL, MAX_CHROMA_LEVEL - 1);
    }
}

/// The changes to the block layer's edges before filtering: the crops at
/// the frame's edges, and tile boundaries where the sequence keeps loop
/// filters within tiles.
fn adjust_edges(maps: &mut FilterMaps, header: &FrameHeader, sequence: &SequenceHeader) {
    crop_bottom(&mut maps.luma_edges);
    crop_frame_edges(&mut maps.luma_edges, &mut maps.chroma_edges);
    if sequence.filters.disable_across_tiles {
        isolate_tiles(maps, header);
    }
}

/// Remove the edges on tile boundaries, luma and chroma (AVM v1.0.0
/// `set_lpf_parameters` and `filter_block_plane_vert`/`_horz` with
/// `disable_loopfilters_across_tiles`; dav2d ignores the flag).
fn isolate_tiles(maps: &mut FilterMaps, header: &FrameHeader) {
    let superblock_units = 1_usize << (header.superblock_log2 - 2);
    let tiles = &header.tiles;
    let lines = [
        (Direction::Vertical, &tiles.column_starts),
        (Direction::Horizontal, &tiles.row_starts),
    ];
    for (direction, starts) in lines {
        // The last entry ends the frame.
        for &start in &starts[1..starts.len() - 1] {
            let line = usize::from(start) * superblock_units;
            maps.luma_edges.clear_line(direction, line);
            maps.chroma_edges.clear_line(direction, line / 2);
        }
    }
}

/// Every edge of one direction of a channel, edge line by edge line.
#[allow(
    clippy::too_many_lines,
    reason = "keep both walkers with the shared direction setup"
)]
fn filter_direction<T: Av2Sample>(
    view: &mut PlaneViewMut<'_, T>,
    channel: &Channel<'_>,
    (blocks_across, direction): (usize, Direction),
    dsp: &Dsp,
) {
    let depth = channel.depth.of::<T>();
    let edges = channel.edges;
    let vertical = direction == Direction::Vertical;
    let (lines, along) = if vertical {
        (edges.columns, edges.rows)
    } else {
        (edges.rows, edges.columns)
    };
    let shift = u32::from(channel.chroma);
    let band = BAND_UNITS >> shift;
    let mut filters = vec![None; along];
    let block = |column: usize, row: usize| {
        let to_block = |units: usize| (units << shift) >> super::UNITS64_LOG2;
        to_block(row) * blocks_across + to_block(column)
    };
    let thresholds = &channel.thresholds[direction as usize];
    let segments = channel.segments;
    if segments.map.is_none()
        && segments.count == 1
        && !segments.lossless(0)
        && let Some(&first) = thresholds.first()
        && thresholds.iter().all(|&value| value == first)
    {
        let normal = uniform_filters(channel.chroma, false, first);
        let shortened = uniform_filters(channel.chroma, true, first);
        for line in 1..lines {
            let crop = if vertical {
                channel.tile_columns.contains(&line)
            } else {
                line % band == 0
            };
            let table = if crop { &shortened } else { &normal };
            let mut any = false;
            for (filter, set) in filters.iter_mut().zip(edges.line(direction, line)) {
                *filter = table[usize::from(set & EDGE_SET_MASK)];
                any |= filter.is_some();
            }
            if any {
                T::deblock_line(
                    dsp,
                    view,
                    (line * AV2_EDGE_LINES, vertical),
                    &filters,
                    depth,
                );
            }
        }
        return;
    }
    let side = |column: usize, row: usize| {
        let segment = segments.at(column, row);
        (
            thresholds[block(column, row) * segments.count + segment],
            segments.lossless(segment),
        )
    };
    // Segments with a lossless side, filtered after the rest of the line.
    let mut keeping = Vec::new();
    // The frame's left and top borders are not edges.
    for line in 1..lines {
        let mut any = false;
        let tile_edge = vertical && channel.tile_columns.contains(&line);
        for (position, filter) in filters.iter_mut().enumerate() {
            let (column, row) = if vertical {
                (line, position)
            } else {
                (position, line)
            };
            let set = edges.get(direction, column, row);
            *filter = None;
            if set & LEVELS == 0 {
                continue;
            }
            let (p_column, p_row) = if vertical {
                (column - 1, row)
            } else {
                (column, row - 1)
            };
            let (p, keep_p) = side(p_column, p_row);
            let (q, keep_q) = side(column, row);
            let (q, side) = scaled_thresholds(combine(p, q), set);
            // The highest level set (dav2d's kernels test the masks from
            // the top level down).
            let level = (set & LEVELS).ilog2() as usize;
            let (length_pos, band_top_length) = if channel.chroma {
                (CHROMA_LENGTHS[level], CHROMA_BAND_TOP_LENGTH)
            } else {
                (LUMA_LENGTHS[level], LUMA_BAND_TOP_LENGTH)
            };
            let length_neg = if (!vertical && row % band == 0) || tile_edge {
                length_pos.min(band_top_length)
            } else {
                length_pos
            };
            let edge = Av2EdgeFilter {
                length_neg,
                length_pos,
                q_threshold: q,
                side_threshold: side,
            };
            if keep_p || keep_q {
                keeping.push((position, edge, (keep_p, keep_q)));
            } else {
                *filter = Some(edge);
                any = true;
            }
        }
        let coordinate = line * AV2_EDGE_LINES;
        if any {
            T::deblock_line(dsp, view, (coordinate, vertical), &filters, depth);
        }
        // Segments of one edge line share no sample: their order is free.
        for (position, edge, keep) in keeping.drain(..) {
            let along = position * AV2_EDGE_LINES;
            let at = if vertical {
                (coordinate, along)
            } else {
                (along, coordinate)
            };
            T::deblock_edge_keeping(dsp, view, (at, vertical), (edge, keep), depth);
        }
    }
}

/// In a plane with uniform thresholds, the edge set and the p-side crop
/// determine the entire filter. Build both small tables once per direction.
/// This reuses the uniform-block thresholds as in dav2d's
/// `setup_thr_sb64_simple`.
fn uniform_filters(
    chroma: bool,
    crop: bool,
    thresholds: Thresholds,
) -> [Option<Av2EdgeFilter>; EDGE_SET_MASK as usize + 1] {
    let (lengths, band_top_length): (&[u8], u8) = if chroma {
        (&CHROMA_LENGTHS, CHROMA_BAND_TOP_LENGTH)
    } else {
        (&LUMA_LENGTHS, LUMA_BAND_TOP_LENGTH)
    };
    std::array::from_fn(|set| {
        let level = (set as u8 & LEVELS).checked_ilog2()? as usize;
        let &length_pos = lengths.get(level)?;
        let (q_threshold, side_threshold) = scaled_thresholds(thresholds, set as u8);
        Some(Av2EdgeFilter {
            length_neg: if crop {
                length_pos.min(band_top_length)
            } else {
                length_pos
            },
            length_pos,
            q_threshold,
            side_threshold,
        })
    })
}

/// Sub-PU edges use weaker thresholds and require a nonzero side threshold.
fn scaled_thresholds((mut q, mut side): Thresholds, set: u8) -> Thresholds {
    if set & SUB_PU != 0 {
        q >>= SUB_PU_SHIFT;
        side >>= SUB_PU_SHIFT;
        if side == 0 {
            q = 0;
        }
    }
    (q, side)
}

/// The thresholds of an edge from those of its two sides: their rounded
/// mean when both filter, else the one that does.
fn combine(p: Thresholds, q: Thresholds) -> Thresholds {
    let mean = |a: u16, b: u16| {
        if a != 0 && b != 0 {
            (a + b).div_ceil(2)
        } else {
            a | b
        }
    };
    (mean(p.0, q.0), mean(p.1, q.1))
}
