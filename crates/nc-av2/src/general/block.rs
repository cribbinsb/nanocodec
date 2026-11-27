//! The general block layer: a tile's superblocks, their partition trees
//! ([`partition`]) and each coding block's syntax ([`syntax`]), for every
//! AV2 block size and tree arrangement (dav2d `decode.c`:
//! `dav2d_decode_tile_sbrow`, `decode_sb`, `decode_b`).
//!
//! Decoder-only: the encoder's block layer (`crate::block_state`,
//! `crate::partition`) is untouched. The leaves are shared: the entropy
//! reader, [`crate::entropy::Cdf`] (models in [`super::cdfs`]), and in time
//! the coefficient reader, transforms and kernels.
//!
//! A frame's tiles are decoded one after another in raster order, each
//! from the frame's initial models with its own symbol reader and
//! contexts (dav2d `setup_tile`); the models later frames inherit are one
//! tile's or the average of the first tiles' ([`FinalModels`]).
//!
//! Each tool group reached from a block (intra, inter, residual, loop
//! filters, segmentation) answers
//! [`nc_common::decode::DecodeError::Unsupported`] naming itself until it
//! is built; docs/handoff/av2.md "The general block layer" lists the
//! interfaces each group plugs into.
/// Emit a block-trace line at a depth (dav2d indents by depth) when the
/// tile is traced. A macro so the arguments may borrow the tile's fields
/// beside its trace sink.
macro_rules! trace {
    ($tile:expr, $depth:expr, $($arguments:tt)*) => {
        if let Some(trace) = &mut $tile.trace {
            trace(format_args!("{:depth$}{}", "", format_args!($($arguments)*), depth = $depth));
        }
    };
}

mod coefficients;
pub mod context;
pub mod frame_refs;
mod inter;
mod inter_pred;
pub mod inter_record;
mod inter_syntax;
mod intra;
mod intrabc;
mod loop_filters;
pub mod motion;
mod motion_resolution;
mod palette;
mod partition;
pub mod pixels;
mod reconstruction;
pub mod record;
mod restoration;
pub mod segmentation;
pub mod size;
mod syntax;
pub mod transform;
mod warp_motion;

use crate::general::sample::{Av2Sample, Coefficient};
use std::fmt;

use std::rc::Rc;

use super::cdfs::Cdfs;
use super::filters::{FilterMaps, UNITS64_LOG2};
use super::frame_header::{FrameHeader, FrameType, TIP_FRAME_MODE};
use super::references::MAX_REFERENCES;
use super::sequence::{MAX_SEGMENTS, SequenceHeader};
use crate::entropy::{Cdf, Reader};
use crate::transform::dequantizer_step;
use coefficients::LEVELS;
use context::{AboveCache, Contexts};
use frame_refs::{FrameReferences, ReferenceScale};
use inter_pred::{InterPrediction, InterScratch};
use intra::LUMA_MAP_SIDE;
use motion::frame::{FrameMotion, ReferenceMotion, TemporalField};
use motion::vector::REFERENCES;
use motion::{MotionStore, StoreGeometry};
use nc_common::decode::{DecodeError, Result};
use nc_common::{BitDepth, Picture};
use nc_dsp::av2_dec::wedge::InterMasks;
use pixels::Planes;
use reconstruction::ChromaResiduals;
use segmentation::{SegmentMap, SegmentMaps};
use size::BlockSize;
use transform::TxSize;

/// Receives the block layer's trace lines, in dav2d's `DEBUG_BLOCK_INFO`
/// format (one call per line, without the newline).
pub type BlockTrace<'t> = &'t mut dyn FnMut(fmt::Arguments<'_>);

/// Luma samples per 4x4 unit, as a shift.
const UNIT_LOG2: u32 = 2;

/// The data of a tile without symbols (TIP frames).
const NO_SYMBOLS: &[u8] = &[0];
/// At most this many tiles (as a log2) take part in the average of the
/// final models (dav2d `dav2d_decode_frame_update_cdf`: eight).
const MAX_AVERAGED_TILES_LOG2: u32 = 3;
/// Coefficients of one transform (at most 32x32 are coded).
const COEFFICIENTS: usize = 32 * 32;
/// A block copy's source window: up to 64x64 samples and a column and a
/// row more for the bilinear filter.
const BLOCK_COPY_WINDOW: usize = 65 * 65;

/// The dequantizer steps (DC, AC) of each plane.
type Dequantizers = [[u32; 2]; 3];

/// What the block layer needs of the frame, in 4x4 units.
#[derive(Debug, Clone, Copy)]
struct Geometry {
    /// Width and height in 4x4 units, rounded up to 8x8 (dav2d `bw`,
    /// `bh`).
    columns: u32,
    rows: u32,
    /// The superblock and its side in units.
    root: BlockSize,
    superblock_units: u32,
}

/// The tile's extent in 4x4 units.
#[derive(Debug, Clone, Copy)]
struct Bounds {
    column_start: u32,
    column_end: u32,
    row_start: u32,
    row_end: u32,
}

/// The state of one tile being decoded (dav2d `Dav2dTaskContext` with its
/// `Dav2dTileState`): the symbol reader and models, the contexts, and
/// where the current block is.
#[allow(clippy::struct_excessive_bools, reason = "the tile's running flags")]
struct Tile<'a, 't, T: Av2Sample> {
    dsp: &'a nc_dsp::Dsp,
    /// The sequence's sample depth (read through [`Tile::depth`]).
    bit_depth: BitDepth,
    frame: &'a FrameHeader,
    sequence: &'a SequenceHeader,
    reader: Reader<'a>,
    cdfs: Option<&'a mut Cdfs>,
    /// The models adapt (`disable_cdf_update` 0).
    adapt: bool,
    contexts: Contexts,
    geometry: Geometry,
    bounds: Bounds,
    /// The current block's top-left luma position and its chroma block's.
    row: u32,
    column: u32,
    chroma_row: u32,
    chroma_column: u32,
    /// Inside an intra-only region of an inter frame (separate trees).
    intra_region: bool,
    /// The chroma tree of a 64x64 block split differently from luma, so
    /// chroma from luma may not use it (dav2d `sdp_cfl_disallowed`).
    #[allow(dead_code, reason = "the intra tool group reads it")]
    sdp_cfl_disallowed: bool,
    /// The running superblock quantizer (dav2d `last_qidx`).
    qindex: u16,
    /// What the loop filters need of the blocks: per 64x64 filter block
    /// the quantizer, CDEF set, CCSO and GDF flags; the deblocking edges;
    /// the units with a luma residual.
    filters: FilterMaps,
    /// The non-separable Wiener filters the tile's restoration units
    /// coded last.
    restoration_banks: restoration::Banks,
    /// The dequantizer steps (DC, AC) per segment and plane at `qindex`
    /// (dav2d `ts->dq`).
    dequant: [Dequantizers; MAX_SEGMENTS],
    /// The current block's segment id, and whether it was predicted from
    /// the reference's map (dav2d `seg_id`, `seg_pred`).
    segment: u8,
    segment_predicted: bool,
    /// The primary reference's segment map, when the frame predicts from
    /// it (dav2d `prev_segmap`).
    previous_segments: Option<&'a SegmentMap>,
    /// Per superblock row of 4x4 units (luma, chroma), the units already
    /// coded (dav2d `is_coded`), for above-right and below-left edges.
    coded: [[u64; 64]; 2],
    /// Per 4x4 unit of the current 64x64 (16x16 units): the luma
    /// directional mode index, forward skip coding and transform type
    /// (dav2d `luma_intra_dir_mode_map`, `luma_fsc_map`, `txtp_map`).
    luma_direction_map: [u8; LUMA_MAP_SIDE * LUMA_MAP_SIDE],
    luma_fsc_map: [u8; LUMA_MAP_SIDE * LUMA_MAP_SIDE],
    luma_type_map: [u8; LUMA_MAP_SIDE * LUMA_MAP_SIDE],
    /// Coefficient scratch: one luma transform, a block's chroma, the
    /// level buffer, the scans.
    luma_coefficients: Vec<Coefficient<T>>,
    chroma_residuals: ChromaResiduals<Coefficient<T>>,
    levels: Vec<i8>,
    /// Whether the last U transform had coefficients (V's skip context).
    u_has_coefficients: bool,
    /// The frame being reconstructed.
    planes: Planes<T>,
    /// The current palette block's index map, unpacked and packed (dav2d
    /// `scratch.pal_idx_y`).
    palette_map: Vec<u8>,
    palette_indices: Vec<u8>,
    /// Intra prediction's edge buffer (dav2d `scratch.edge`).
    edge: Vec<T>,
    /// The motion of decoded blocks, in frames whose blocks may predict
    /// vectors (inter frames, or frames allowing intra block copy).
    motion: Option<MotionStore>,
    /// A block copy's source window (dav2d `scratch.emu_edge`).
    window: Vec<T>,
    /// What inter blocks know of the frame's references.
    references: FrameReferences,
    /// Per plane, a reference's CCSO flags per 64x64 filter block, where
    /// the frame reuses them.
    reused_ccso: [Option<&'a [[bool; 3]]>; 3],
    /// The pictures of the reference ranks.
    reference_pictures: [Option<&'a Picture<T>>; MAX_REFERENCES],
    /// The wedge and inter-intra masks.
    masks: &'a InterMasks,
    /// The inter block being reconstructed.
    inter_prediction: Option<InterPrediction>,
    /// Inter prediction's scratch.
    inter_scratch: InterScratch<T>,
    /// The current inter block's sub-PU deblocking level.
    sub_pu_level: u8,
    /// The above references and motion modes at the current superblock's
    /// start (inter frames).
    above_cache: AboveCache,
    /// The deblocking contexts at tile boundaries.
    boundary_levels: loop_filters::TileEdges,
    /// The tile's row and column in the frame's tile grid.
    grid_position: (usize, usize),
    trace: Option<BlockTrace<'t>>,
}

/// A frame's decoded tiles: the reconstructed planes (padded to whole
/// superblocks), what the loop filters need, and the final models.
#[derive(Debug)]
pub struct DecodedTile<T: Av2Sample> {
    /// The reconstruction before loop filters.
    pub planes: Planes<T>,
    /// The loop filters' maps.
    pub filters: FilterMaps,
    /// The models after the tile.
    pub cdfs: Rc<Cdfs>,
    /// The frame's temporal motion field, kept with the picture for later
    /// frames (inter frames of sequences with motion fields).
    pub motion_field: Option<TemporalField>,
}

/// What a frame's tile reads beyond its headers and data.
#[derive(Debug, Clone, Copy)]
pub struct FrameInputs<'a, T: Av2Sample> {
    /// Per plane, a reference's CCSO flags per 64x64 filter block, where
    /// the frame reuses them.
    pub reused_ccso: [Option<&'a [[bool; 3]]>; 3],
    /// The pictures of the reference ranks (inter frames).
    pub references: [Option<&'a Picture<T>>; MAX_REFERENCES],
    /// The wedge and inter-intra masks.
    pub masks: &'a InterMasks,
    /// Cached diagonal transform scan tables.
    /// Pre-dispatched pixel kernels.
    pub dsp: &'a nc_dsp::Dsp,
    /// The references' motion: display orders and temporal fields.
    pub motion: &'a [ReferenceMotion; REFERENCES],
    /// The primary reference's segment map, where the frame predicts
    /// segment ids from it (dav2d `prev_segmap`).
    pub previous_segments: Option<&'a SegmentMap>,
    /// The scale of each reference rank of another size than the frame.
    pub scales: [Option<ReferenceScale>; MAX_REFERENCES],
}

/// Decode a frame's tiles through the general block layer: `tiles` holds
/// each tile's data in raster order (none in TIP frames, which code no
/// symbols).
/// # Errors
/// Names the first tool the layer does not have yet; malformed and
/// truncated data.
pub fn decode_tiles<T: Av2Sample>(
    sequence: &SequenceHeader,
    frame: &FrameHeader,
    mut cdfs: Rc<Cdfs>,
    tiles: &[&[u8]],
    inputs: FrameInputs<'_, T>,
    trace: Option<BlockTrace<'_>>,
) -> Result<DecodedTile<T>> {
    let count = frame.tiles.columns() * frame.tiles.rows();
    let coded = frame.tip.mode != TIP_FRAME_MODE;
    if coded && tiles.len() != count {
        return Err(DecodeError::Malformed("AV2 tile count"));
    }
    let data = |index: usize| if coded { tiles[index] } else { NO_SYMBOLS };
    // Every tile starts from the frame's initial models; a single tile
    // adapts them in place.
    let initial = (coded && count > 1).then(|| (*cdfs).clone());
    let mut final_models = FinalModels::new(sequence, frame, count);
    // The tiles borrow their unique working models for the entire decode.
    // A TIP frame has no symbols and keeps the inherited models.
    let models = coded.then(|| Rc::make_mut(&mut cdfs));
    let units = |size: u32| ((size + 7) >> 3) << 1;
    let root = BlockSize::superblock(frame.superblock_log2);
    let geometry = Geometry {
        columns: units(frame.width),
        rows: units(frame.height),
        root,
        superblock_units: root.units().0,
    };
    let mut filters = FilterMaps::new(geometry.columns, geometry.rows, frame.quantizer.base);
    filters.segments = SegmentMaps::of_frame(frame, (geometry.columns, geometry.rows));
    let previous_segments =
        SegmentMaps::predicting(filters.segments.as_ref(), inputs.previous_segments);
    let bounds = Bounds::of_tile(frame, geometry, 0);
    let mut tile = Tile {
        dsp: inputs.dsp,
        bit_depth: sequence.depth(),
        frame,
        sequence,
        reader: Reader::new(data(0))?,
        cdfs: models,
        adapt: !frame.disable_cdf_update,
        contexts: Contexts::new(geometry.columns as usize),
        geometry,
        bounds,
        row: 0,
        column: 0,
        chroma_row: 0,
        chroma_column: 0,
        intra_region: false,
        sdp_cfl_disallowed: false,
        qindex: frame.quantizer.base,
        filters,
        restoration_banks: restoration::Banks::new(),
        dequant: [[[0; 2]; 3]; MAX_SEGMENTS],
        segment: 0,
        segment_predicted: false,
        previous_segments,
        coded: [[0; 64]; 2],
        luma_direction_map: [context::NO_DIRECTION; LUMA_MAP_SIDE * LUMA_MAP_SIDE],
        luma_fsc_map: [0; LUMA_MAP_SIDE * LUMA_MAP_SIDE],
        luma_type_map: [0; LUMA_MAP_SIDE * LUMA_MAP_SIDE],
        luma_coefficients: vec![<Coefficient<T>>::default(); COEFFICIENTS],
        chroma_residuals: ChromaResiduals::new(),
        levels: vec![0; LEVELS],
        u_has_coefficients: false,
        planes: Planes::new(geometry.columns, geometry.rows, geometry.superblock_units),
        palette_map: Vec::with_capacity(palette::MAX_SIDE * palette::MAX_SIDE),
        palette_indices: Vec::with_capacity(palette::PACKED_INDICES),
        edge: vec![T::default(); nc_dsp::av2_dec::ipred::EDGE_LEN],
        motion: (!frame.is_intra() || frame.intra_block_copy.is_some()).then(|| {
            MotionStore::new(
                bounds.store_geometry(geometry, frame.superblock_log2),
                FrameMotion::new(sequence, frame, inputs.motion, &inputs.scales),
            )
        }),
        window: vec![T::default(); BLOCK_COPY_WINDOW],
        references: FrameReferences {
            scales: inputs.scales,
            ..FrameReferences::new(sequence, frame)
        },
        reused_ccso: inputs.reused_ccso,
        reference_pictures: inputs.references,
        masks: inputs.masks,
        inter_prediction: None,
        inter_scratch: InterScratch::default(),
        sub_pu_level: super::filters::edges::NO_SUB_PU,
        above_cache: AboveCache::default(),
        boundary_levels: loop_filters::TileEdges::new(geometry, count),
        grid_position: (0, 0),
        trace,
    };
    tile.dequant = tile.dequantizers(tile.qindex);
    for index in 0..count {
        tile.decode_tile(index, data(index), initial.as_ref(), &mut final_models)?;
    }
    let motion_field = tile
        .motion
        .filter(|_| !frame.is_intra())
        .and_then(|motion| motion.frame.into_field());
    let (planes, filters) = (tile.planes, tile.filters);
    if let Some(models) = final_models.into_models() {
        *Rc::make_mut(&mut cdfs) = models;
    }
    Ok(DecodedTile {
        planes,
        filters,
        cdfs,
        motion_field,
    })
}

impl Bounds {
    /// The extent of tile `index` (raster order) of `frame`.
    fn of_tile(frame: &FrameHeader, geometry: Geometry, index: usize) -> Self {
        let layout = &frame.tiles;
        let (row, column) = (index / layout.columns(), index % layout.columns());
        let units = |superblocks: u16| u32::from(superblocks) * geometry.superblock_units;
        Self {
            column_start: units(layout.column_starts[column]),
            column_end: units(layout.column_starts[column + 1]).min(geometry.columns),
            row_start: units(layout.row_starts[row]),
            row_end: units(layout.row_starts[row + 1]).min(geometry.rows),
        }
    }

    /// The motion store's geometry for a tile of these bounds.
    fn store_geometry(self, geometry: Geometry, superblock_log2: u8) -> StoreGeometry {
        StoreGeometry {
            columns: geometry.columns,
            rows: geometry.rows,
            superblock_log2,
            column_start: self.column_start,
            column_end: self.column_end,
            row_start: self.row_start,
            row_end: self.row_end,
        }
    }
}

/// The models a frame leaves for later frames, collected tile by tile
/// (dav2d `dav2d_decode_frame_update_cdf`): with several tiles, the
/// average of the first (up to eight, a power of two) tiles' final models
/// when the sequence averages them (`avg_cdf_type`), else the final models
/// of the frame's `context_update_tile_id`.
enum FinalModels {
    /// The only tile's working models are the result.
    Single,
    /// The final models of tile `tile`, once decoded.
    Tile { tile: usize, models: Option<Cdfs> },
    /// The sum of the first `1 << shift` tiles' models, each divided by
    /// `1 << shift`.
    Average { shift: u32, sum: Option<Cdfs> },
}

impl FinalModels {
    fn new(sequence: &SequenceHeader, frame: &FrameHeader, count: usize) -> Self {
        if count == 1 {
            Self::Single
        } else if sequence.transform.average_cdf_type {
            Self::Average {
                shift: count.ilog2().min(MAX_AVERAGED_TILES_LOG2),
                sum: None,
            }
        } else {
            Self::Tile {
                tile: usize::from(frame.context_update_tile),
                models: None,
            }
        }
    }

    /// Take in tile `index`'s final `models`.
    fn collect(&mut self, index: usize, models: &Cdfs) {
        match self {
            Self::Single => {}
            Self::Tile { tile, models: kept } => {
                if index == *tile {
                    *kept = Some(models.clone());
                }
            }
            Self::Average { shift, sum } => {
                if index >= 1 << *shift {
                    return;
                }
                if let Some(sum) = sum {
                    sum.add_scaled(models, *shift);
                } else {
                    let mut first = models.clone();
                    first.scale_down(*shift);
                    *sum = Some(first);
                }
            }
        }
    }

    /// The models later frames inherit, unless they are the working models.
    fn into_models(self) -> Option<Cdfs> {
        match self {
            Self::Single => None,
            Self::Tile { models, .. } => models,
            Self::Average { sum, .. } => sum,
        }
    }
}

impl<'a, T: Av2Sample> Tile<'a, '_, T> {
    /// Move on to tile `index` (raster order), coded in `data`: its extent,
    /// symbol reader, models (from the frame's `initial` ones), quantizer
    /// and restoration filter banks start afresh (dav2d `setup_tile`).
    fn start_tile(&mut self, index: usize, data: &'a [u8], initial: Option<&Cdfs>) -> Result<()> {
        let columns = self.frame.tiles.columns();
        self.grid_position = (index / columns, index % columns);
        self.bounds = Bounds::of_tile(self.frame, self.geometry, index);
        self.reader = Reader::new(data)?;
        if let (Some(models), Some(initial)) = (self.cdfs.as_deref_mut(), initial) {
            models.clone_from(initial);
        }
        self.qindex = self.frame.quantizer.base;
        self.dequant = self.dequantizers(self.qindex);
        self.restoration_banks = restoration::Banks::new();
        self.boundary_levels.next_tile();
        let store = self
            .bounds
            .store_geometry(self.geometry, self.frame.superblock_log2);
        if let Some(motion) = &mut self.motion {
            motion.set_tile(store);
        }
        Ok(())
    }

    /// Decode tile `index` from `data` (the first is set up already) and
    /// take in its final models.
    fn decode_tile(
        &mut self,
        index: usize,
        data: &'a [u8],
        initial: Option<&Cdfs>,
        final_models: &mut FinalModels,
    ) -> Result<()> {
        if index > 0 {
            self.start_tile(index, data, initial)?;
        }
        self.decode(data.len())?;
        self.finish_tile_edges();
        if let Some(models) = self.cdfs.as_deref() {
            final_models.collect(index, models);
        }
        Ok(())
    }

    /// Every superblock of the tile in raster order.
    fn decode(&mut self, size: usize) -> Result<()> {
        let range = self.reader.range();
        // dav2d traces no tile of a TIP frame (it has no symbols).
        if self.frame.tip.mode != TIP_FRAME_MODE {
            let (tile_row, tile_column) = self.grid_position;
            trace!(
                self,
                0,
                "decode_tile[tilerow={tile_row}/col={tile_column},y={}-{},x={}-{},size={size}]: r={range}",
                self.bounds.row_start,
                self.bounds.row_end,
                self.bounds.column_start,
                self.bounds.column_end
            );
        }
        let intra_frame = self.frame.is_intra();
        self.contexts.above.reset(intra_frame);
        let step = self.geometry.superblock_units;
        let mut row = self.bounds.row_start;
        while row < self.bounds.row_end {
            self.contexts.left.reset(intra_frame);
            if let Some(motion) = &mut self.motion {
                motion.start_row(row);
            }
            let mut column = self.bounds.column_start;
            while column < self.bounds.column_end {
                (self.row, self.column) = (row, column);
                self.sdp_cfl_disallowed = false;
                self.coded = [[0; 64]; 2];
                if let Some(motion) = &mut self.motion {
                    motion.start_superblock(row, column);
                }
                if !intra_frame {
                    self.cache_above(row, column);
                }
                let root = self.geometry.root;
                if self.frame.tip.mode == TIP_FRAME_MODE {
                    self.tip_superblock()?;
                } else {
                    // With separate trees from a 64x64 root, the chroma
                    // units come between the trees (`partition`).
                    let planes = if self.separate_root_trees() { 1 } else { 3 };
                    self.restoration_units(0..planes)?;
                    let mut direction = 0;
                    self.superblock(1, Some(root), Some(root), &mut direction)?;
                }
                if let Some(motion) = &mut self.motion {
                    motion.end_superblock(row, column);
                }
                column += step;
            }
            self.save_right_edge(row);
            row += step;
        }
        Ok(())
    }

    /// Copy the above references (and, below the tile's first row, motion
    /// modes) of the 256-wide column holding the superblock at (`row`,
    /// `column`) ([`AboveCache`]).
    fn cache_above(&mut self, row: u32, column: u32) {
        let start = (column as usize) & !(context::LEFT_UNITS - 1);
        let range = start..start + context::LEFT_UNITS;
        for side in 0..2 {
            self.above_cache.reference[side]
                .copy_from_slice(&self.contexts.above.reference[side][range.clone()]);
        }
        if row > self.bounds.row_start {
            self.above_cache
                .motion_mode
                .copy_from_slice(&self.contexts.above.motion_mode[range]);
        }
    }

    /// Read a binary symbol with the model `select` picks.
    fn bool(&mut self, select: impl FnOnce(&mut Cdfs) -> &mut Cdf<2>) -> Result<bool> {
        self.symbol(select).map(|symbol| symbol != 0)
    }

    /// Read a symbol with the model `select` picks: adapting it, or with
    /// its fixed probabilities when the frame does not adapt.
    fn symbol<const N: usize>(
        &mut self,
        select: impl FnOnce(&mut Cdfs) -> &mut Cdf<N>,
    ) -> Result<usize> {
        let models = self
            .cdfs
            .as_deref_mut()
            .ok_or(DecodeError::Malformed("AV2 TIP frame has coded symbols"))?;
        let cdf = select(models);
        if self.adapt {
            self.reader.symbol(cdf)
        } else {
            self.reader.fixed(cdf.inverse())
        }
    }

    /// One equiprobable bit.
    fn bypass(&mut self) -> Result<bool> {
        self.reader.literal(1).map(|bit| bit != 0)
    }

    /// A value below `n` (at least 2) in equiprobable bits, the shorter
    /// codes first (dav2d `dav2d_msac_decode_uniform`).
    fn uniform(&mut self, n: u32) -> Result<u32> {
        let bits = n.ilog2() + 1;
        let short = (1 << bits) - n;
        let value = self.reader.literal(bits - 1)?;
        Ok(if value < short {
            value
        } else {
            (value << 1) - short + u32::from(self.bypass()?)
        })
    }

    /// Whether a key or intra-only frame splits each 64x64 superblock into
    /// its luma and chroma trees at the root (dav2d `sdp_root_split`).
    fn separate_root_trees(&self) -> bool {
        self.geometry.root == BlockSize::B64x64
            && self.sequence.partition.separate_trees
            && self.intra_frame()
    }

    /// Whether the frame is key or intra-only.
    fn intra_frame(&self) -> bool {
        matches!(self.frame.frame_type, FrameType::Key | FrameType::Intra)
    }

    /// The sample depth, folded by [`BitDepth::of`] (the constant 8 bits
    /// in 8-bit tiles, so shifts and clips fold there).
    #[inline]
    fn depth(&self) -> BitDepth {
        self.bit_depth.of::<T>()
    }

    /// The index of the 64x64 filter block holding unit (`row`, `column`).
    fn filter_block(&self, row: u32, column: u32) -> usize {
        self.filters.filter_block(row, column)
    }
}

impl<'a, T: Av2Sample> Tile<'a, '_, T> {
    /// The picture of reference rank `rank`.
    fn reference_picture(&self, rank: usize) -> &'a Picture<T> {
        self.reference_pictures[rank].expect("inter blocks name decoded references")
    }
}

/// Luma samples of `units` 4x4 units.
fn samples(units: u32) -> u32 {
    units << UNIT_LOG2
}

/// A segment's luma AC quantizer index at superblock quantizer `qindex`:
/// with its segmentation quantizer delta, up to the sequence's largest
/// index `max` (dav2d `init_quant_tables`, `init_deblock_thr_lut_*`).
pub(crate) fn segment_qindex(frame: &FrameHeader, qindex: u16, segment: usize, max: i32) -> i32 {
    let qindex = i32::from(qindex);
    frame.segmentation.map_or(qindex, |segmentation| {
        (qindex + i32::from(segmentation.features.delta_q[segment])).clamp(0, max)
    })
}

/// A plane quantizer index from the luma AC index and a delta, up to the
/// sequence's largest index `max` (dav2d `clip_qidx`): lossless stays
/// lossless unless the delta is positive.
pub(crate) fn delta_qindex(qindex: i32, delta: i32, max: i32) -> i32 {
    if qindex == 0 && delta <= 0 {
        0
    } else {
        (qindex + delta).clamp(1, max)
    }
}

impl<T: Av2Sample> Tile<'_, '_, T> {
    /// The quantizer matrix of a plane's transforms of size `tx`, when the
    /// frame weights that plane (dav2d `f->qm[tx][plane]`: the first
    /// set's levels; level 15 is flat).
    fn quantizer_matrix(&self, plane: usize, tx: TxSize) -> Option<&'static [u8]> {
        let matrices = self.frame.quantizer.matrices?;
        let level = [matrices.y, matrices.u, matrices.v][plane][0];
        nc_dsp::quantizer_matrix::matrix(level, plane > 0, (tx.w, tx.h))
    }

    /// The DC and AC steps of each segment's planes at superblock
    /// quantizer `qindex` (dav2d `init_quant_tables`): each segment's
    /// quantizer delta applies first.
    fn dequantizers(&self, qindex: u16) -> [Dequantizers; MAX_SEGMENTS] {
        let mut steps = [[[0; 2]; 3]; MAX_SEGMENTS];
        let max = i32::from(self.sequence.max_qindex());
        for (segment, steps) in steps.iter_mut().enumerate() {
            *steps = self.plane_dequantizers(segment_qindex(self.frame, qindex, segment, max));
        }
        steps
    }

    /// The DC and AC steps of the current block's `plane`.
    fn dequantizer(&self, plane: usize) -> [u32; 2] {
        self.dequant[usize::from(self.segment)][plane]
    }

    /// The DC and AC steps of each plane at luma AC quantizer `yac`.
    fn plane_dequantizers(&self, yac: i32) -> Dequantizers {
        let quantizer = &self.frame.quantizer;
        let base = &self.sequence.quant;
        let max = i32::from(self.sequence.max_qindex());
        let step = |delta: i32| dequantizer_step(delta_qindex(yac, delta, max));
        [
            [
                step(i32::from(quantizer.y_dc) + i32::from(base.base_y_dc_delta)),
                dequantizer_step(yac),
            ],
            [
                step(i32::from(quantizer.u_dc) + i32::from(base.base_uv_dc_delta)),
                step(i32::from(quantizer.u_ac) + i32::from(base.base_uv_ac_delta)),
            ],
            [
                step(i32::from(quantizer.v_dc) + i32::from(base.base_uv_dc_delta)),
                step(i32::from(quantizer.v_ac) + i32::from(base.base_uv_ac_delta)),
            ],
        ]
    }
}
