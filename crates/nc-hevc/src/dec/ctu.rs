//! Slice segment data (H.265 §7.3.8): the CTU loop with tiles, WPP and
//! dependent slice segments (§9.3.1, §9.3.2), the coding quadtree, coding
//! units (with PCM and lossless bypass), prediction units, transform trees
//! with QP deltas (§8.6.1), and the reconstruction of each block (§8.4,
//! §8.5, §8.6).
//!
//! Chroma follows `ChromaArrayType` (§7.4.3.2.1): none in 4:0:0; in 4:2:2
//! each chroma transform block is two square blocks stacked vertically,
//! each with its own `cbf_cb` / `cbf_cr`, and chroma intra modes map
//! through Table 8-3; in 4:4:4 chroma transform blocks are the luma size
//! (4x4 included) and an `NxN` intra coding unit codes four chroma modes.

#![allow(
    clippy::many_single_char_names,
    reason = "H.265 sample and block variables keep their specification names (x, y, w, h, n)"
)]

use super::cabac::Engine;
use super::ctx::{self, Contexts};
use super::loop_filter::LoopFilter;
use super::mc;
use super::mvpred::Collocated;
use super::params::{MAX_QP, Pps, ScalingLists, Sps, qp_bd_offset};
use super::picture::{BlockInfo, Edges, GRID_LOG2, PictureState, flag};
use super::sao;
use super::slice::{SliceHeader, SliceSegment, SliceType};
use crate::inter::Component;
use crate::predict::{self, IntraFilters, Refs};
use crate::scan::Scans;
use nc_common::decode::{BitReader, DecodeError};
#[cfg(feature = "analysis")]
use nc_common::stream_stats::StreamStats;
use nc_common::{BitDepths, ChromaFormat, Picture, PlaneIndex};
use nc_dsp::{Dsp, Pixel};

// The analysis records (feature `analysis`); every hook below is compiled
// out without it.
#[cfg(feature = "analysis")]
mod analysis;
mod prediction_unit;
mod reconstruct;
mod transform_tree;
pub(super) use reconstruct::WideRange;

/// `levelScale` (§8.6.3).
const LEVEL_SCALE: [i32; 6] = [40, 45, 51, 57, 64, 72];
/// Coefficients of the largest transform block.
const MAX_COEFFS: usize = 32 * 32;
/// `cu_qp_delta_abs` prefix length before the Exp-Golomb suffix.
const QP_DELTA_PREFIX: u32 = 5;
/// `CuQpDeltaVal` lies in `−(26 + QpBdOffsetY / 2)..=25 + QpBdOffsetY / 2`
/// (§7.4.9.14).
const QP_DELTA_BELOW: i32 = 26;
const QP_DELTA_ABOVE: i32 = 25;
/// QP values wrap modulo this plus `QpBdOffsetY` (equation 8-283).
const QP_WRAP: i32 = MAX_QP + 1;
/// `tsShift = 5 + Log2(nTbS)`: transform-skip residuals are scaled up to
/// the inverse transform's scale (§8.6.4.2; 7 for 4x4 as in version 1).
const TRANSFORM_SKIP_SHIFT_BELOW: u32 = 5;
/// The smallest transform, the only one scaling lists apply to when
/// transform-skipped and the one `transform_skip_rotation_enabled_flag`
/// rotates.
const MIN_TRANSFORM_LOG2: u8 = 2;
const ROTATED_SIZE: usize = 1 << MIN_TRANSFORM_LOG2;
/// Cross-component prediction scales by `ResScaleVal / 8` (§7.3.8.12).
const CROSS_COMPONENT_SHIFT: u32 = 3;
/// `log_res_scale_abs_plus1` is truncated unary with `cMax` 4 (§9.3.3).
const MAX_LOG_RES_SCALE: u32 = 4;
/// `bdShift = RESIDUAL_BITS − BitDepth` after the transform (or transform
/// skip, §8.6.2).
const RESIDUAL_BITS: u32 = 20;
/// `bdShift = BitDepth + Log2(nTbS) − SCALING_SHIFT_BELOW` of the scaling
/// process (§8.6.3: `+ 10 − 15`), and its `+ 10` before `−
/// log2TransformRange` with extended precision.
const SCALING_SHIFT_BELOW: u32 = 5;
const SCALING_SHIFT_ABOVE: u32 = 10;

/// `PartMode` (Table 7-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    P2Nx2N,
    P2NxN,
    PNx2N,
    PNxN,
    P2NxnU,
    P2NxnD,
    PnLx2N,
    PnRx2N,
}

/// A prediction block `(x, y, w, h)` relative to its coding block.
type PartBlock = (usize, usize, usize, usize);

impl Part {
    /// The prediction blocks `(x, y, w, h)` relative to a CU of side `n`:
    /// the first `count` entries.
    fn blocks(self, n: usize) -> ([PartBlock; 4], usize) {
        let (h, q) = (n / 2, n / 4);
        let none = (0, 0, 0, 0);
        match self {
            Part::P2Nx2N => ([(0, 0, n, n), none, none, none], 1),
            Part::P2NxN => ([(0, 0, n, h), (0, h, n, h), none, none], 2),
            Part::PNx2N => ([(0, 0, h, n), (h, 0, h, n), none, none], 2),
            Part::PNxN => ([(0, 0, h, h), (h, 0, h, h), (0, h, h, h), (h, h, h, h)], 4),
            Part::P2NxnU => ([(0, 0, n, q), (0, q, n, n - q), none, none], 2),
            Part::P2NxnD => ([(0, 0, n, n - q), (0, n - q, n, q), none, none], 2),
            Part::PnLx2N => ([(0, 0, q, n), (q, 0, n - q, n), none, none], 2),
            Part::PnRx2N => ([(0, 0, n - q, n), (n - q, 0, q, n), none, none], 2),
        }
    }

    fn vertical_split(self) -> bool {
        matches!(self, Part::PNx2N | Part::PnLx2N | Part::PnRx2N)
    }

    fn horizontal_split(self) -> bool {
        matches!(self, Part::P2NxN | Part::P2NxnU | Part::P2NxnD)
    }
}

/// Everything about a slice that its segments' data needs.
pub(super) struct SliceContext<'a, T: Pixel> {
    pub sps: &'a Sps,
    pub pps: &'a Pps,
    pub header: &'a SliceHeader,
    /// The slice's index in the picture, plus one.
    pub slice: u16,
    pub refs: [Vec<&'a Picture<T>>; 2],
    pub col: Option<Collocated<'a>>,
    pub poc: i32,
    pub no_backward_pred: bool,
    pub dsp: &'a Dsp,
    pub scans: &'a Scans,
    /// The SPS's depths as the instance sees them (`BitDepths::of`).
    pub depths: BitDepths,
    /// Which instance of the residual parser blocks take.
    pub residual: ResidualPath,
    /// `Log2MaxTransformSkipSize` where `transform_skip_enabled_flag`, else
    /// 0 (no block codes `transform_skip_flag`).
    pub transform_skip_log2: u8,
    /// Residual arithmetic beyond 16 bits, `None` for the 16-bit path.
    pub wide: Option<WideRange>,
    /// The chroma geometry of the SPS.
    pub chroma: ChromaLayout,
}

/// The residual parser instance of a slice's blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResidualPath {
    /// Version 1: no range extension tool.
    Main,
    /// Range extension tools, 16-bit levels.
    Range,
    /// [`WideRange`] levels.
    Wide,
}

impl ResidualPath {
    pub fn of(sps: &Sps, pps: &Pps) -> Self {
        if WideRange::of(sps).is_some() {
            Self::Wide
        } else if sps.range.residual_tools()
            || pps.range.log2_max_transform_skip > MIN_TRANSFORM_LOG2
        {
            Self::Range
        } else {
            Self::Main
        }
    }
}

/// The chroma geometry of a sequence (`ChromaArrayType`, §7.4.3.2.1),
/// resolved once per slice for the block loops.
#[derive(Debug, Clone, Copy)]
pub(super) struct ChromaLayout {
    /// The chroma planes' format, `None` for 4:0:0.
    format: Option<ChromaFormat>,
    /// Log2 `SubWidthC`, `SubHeightC`.
    sx: usize,
    sy: usize,
    /// The smallest luma transform block coded with its own chroma blocks
    /// (8x8; 4x4 in 4:4:4; none in 4:0:0): smaller ones share their
    /// parent's (§7.3.8.8, §7.3.8.10).
    own_min_log2: u8,
    /// Chroma blocks per component of a transform unit: two in 4:2:2.
    blocks: usize,
    /// 4:4:4: chroma takes luma's mode-dependent scans and reference
    /// filtering.
    full: bool,
    /// How inter prediction addresses the chroma planes, `None` in 4:0:0.
    component: Option<Component>,
    /// The intra filters of luma and chroma blocks (§8.4.4.2), before
    /// `disableIntraBoundaryFilter`.
    intra_filters: [IntraFilters; 2],
}

/// `own_min_log2` of 4:0:0: no transform block has chroma.
const NO_CHROMA_LOG2: u8 = u8::MAX;
/// `own_min_log2` of the subsampled formats and of 4:4:4.
const SUBSAMPLED_CHROMA_MIN_LOG2: u8 = 3;
const FULL_CHROMA_MIN_LOG2: u8 = 2;

impl ChromaLayout {
    pub fn of(sps: &Sps) -> Self {
        let format = sps.chroma;
        let (sx, sy) = format.map_or((0, 0), ChromaFormat::subsampling);
        let full = format == Some(ChromaFormat::Yuv444);
        let smoothing = !sps.range.intra_smoothing_disabled;
        let filters = |luma: bool| IntraFilters {
            smooth: (luma || full) && smoothing,
            strong: luma && sps.strong_intra_smoothing,
            dc_edges: luma,
            angular_edges: luma,
        };
        Self {
            format,
            sx,
            sy,
            own_min_log2: match format {
                None => NO_CHROMA_LOG2,
                Some(_) if full => FULL_CHROMA_MIN_LOG2,
                Some(_) => SUBSAMPLED_CHROMA_MIN_LOG2,
            },
            blocks: if format == Some(ChromaFormat::Yuv422) {
                2
            } else {
                1
            },
            full,
            component: format.map(Component::chroma),
            intra_filters: [filters(true), filters(false)],
        }
    }
}

impl<T: Pixel> SliceContext<'_, T> {
    fn scaling(&self) -> Option<&ScalingLists> {
        self.pps.scaling.as_ref().or(self.sps.scaling.as_ref())
    }

    /// `ScalingFactor` of a block (`kind`: intra, transform skip), `None`
    /// for the flat 16: without scaling lists, and for transform-skip
    /// blocks above 4x4 (§8.6.4.2: m = 16).
    fn scaling_factors(
        &self,
        log2: u8,
        c: usize,
        (intra, transform_skip): (bool, bool),
    ) -> Option<&[u8]> {
        let matrix = if intra { 0 } else { 3 } + c;
        self.scaling()
            .filter(|_| !transform_skip || log2 == MIN_TRANSFORM_LOG2)
            .map(|s| s.factors(log2, matrix))
    }

    /// `initType` (§9.3.2.2).
    fn init_type(&self) -> usize {
        match (self.header.slice_type, self.header.cabac_init) {
            (SliceType::I, _) => 0,
            (SliceType::P, false) | (SliceType::B, true) => 1,
            (SliceType::P, true) | (SliceType::B, false) => 2,
        }
    }
}

/// CABAC and QP state that crosses slice segment boundaries.
#[derive(Debug, Default)]
pub(super) struct Carry {
    /// Contexts after the second CTB of the previous row (WPP, §9.3.2.4).
    wpp: Option<Contexts>,
    /// Contexts at the end of the previous slice segment (§9.3.2.4).
    dependent: Option<Contexts>,
    /// `QpY` of the last coding unit (`qPY_PREV`, §8.6.1).
    last_qp: i32,
}

/// The current quantization group (§8.6.1).
#[derive(Debug, Clone, Copy, Default)]
struct QuantGroup {
    /// `qPY_PRED`.
    pred: i32,
    /// `CuQpDeltaVal`.
    delta: i32,
    /// `IsCuQpDeltaCoded`.
    coded: bool,
}

/// Why the contexts are (re)initialised at a CTU (§9.3.1): the first CTU
/// of a tile, of a CTB row under WPP, or of a slice segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    Tile,
    Row,
    Segment { dependent: bool },
}

/// One coding unit being decoded.
#[derive(Debug, Clone, Copy)]
struct Cu {
    x: usize,
    y: usize,
    log2: u8,
    intra: bool,
    part: Part,
    bypass: bool,
    /// `IntraPredModeY` and `IntraPredModeC` of the four `PART_NxN`
    /// partitions (all equal otherwise; chroma differs only in 4:4:4).
    luma_modes: [u8; 4],
    chroma_modes: [u8; 4],
    /// `intra_chroma_pred_mode` is 4 (DM) per partition: cross-component
    /// prediction applies (§7.3.8.12).
    chroma_dm: [bool; 4],
}

/// Working memory of block decoding, kept by the decoder so that no
/// segment or block allocates or clears it. `levels` is all zero between
/// blocks: only the coded positions are set (and scaled in place) and
/// cleared again.
#[derive(Debug)]
pub(super) struct Scratch<T: Pixel> {
    /// Parsed, then scaled, levels: 16 bits by §7.4.9.11 (`CoeffMinY` to
    /// `CoeffMaxY`) and §8.6.3 (the scaled values' clamp).
    levels: Vec<i16>,
    /// `levels` of [`WideRange`] streams.
    wide_levels: Vec<i32>,
    positions: Vec<u16>,
    /// Residuals built in full (`reconstruct_general`), and the luma one
    /// cross-component prediction reads.
    residual: Vec<i32>,
    luma_residual: Vec<i32>,
    /// An inverse transform's output before it is widened into `residual`.
    transformed: Vec<i16>,
    pred: Vec<T>,
    /// Intra reference samples, refilled per block.
    refs: Refs<T>,
    buffers: mc::Buffers,
    /// Where analysis records go, when they are being collected.
    #[cfg(feature = "analysis")]
    pub stats: Option<StreamStats>,
}

impl<T: Pixel> Default for Scratch<T> {
    fn default() -> Self {
        Self {
            levels: vec![0; MAX_COEFFS],
            wide_levels: vec![0; MAX_COEFFS],
            positions: Vec::with_capacity(MAX_COEFFS),
            residual: vec![0; MAX_COEFFS],
            luma_residual: vec![0; MAX_COEFFS],
            transformed: vec![0; MAX_COEFFS],
            pred: vec![T::default(); MAX_COEFFS],
            refs: Refs::default(),
            buffers: mc::Buffers::default(),
            #[cfg(feature = "analysis")]
            stats: None,
        }
    }
}

/// Decode one slice segment's data into the picture.
pub(super) fn decode_segment<T: Pixel>(
    cx: &SliceContext<'_, T>,
    pic: &mut PictureState<T>,
    carry: &mut Carry,
    scratch: &mut Scratch<T>,
    filter: &mut LoopFilter<T>,
    data: &[u8],
    segment: &SliceSegment,
) -> Result<(), DecodeError> {
    let mut d = SegmentDecoder {
        cx,
        pic,
        filter,
        ctx: Contexts::new(cx.init_type(), cx.header.qp),
        qg: QuantGroup::default(),
        last_qp: cx.header.qp,
        qp: cx.header.qp,
        chroma_qp_offset: [0; 2],
        chroma_qp_offset_coded: false,
        s: scratch,
        #[cfg(feature = "analysis")]
        analysis: analysis::Analysis::default(),
    };
    d.run(carry, data, segment)
}

struct SegmentDecoder<'c, 'a, T: Pixel> {
    cx: &'c SliceContext<'a, T>,
    pic: &'c mut PictureState<T>,
    /// In-loop filtering of the CTB rows this segment completes.
    filter: &'c mut LoopFilter<T>,
    ctx: Contexts,
    qg: QuantGroup,
    last_qp: i32,
    /// `QpY` of the current coding unit.
    qp: i32,
    /// `CuQpOffsetCb`, `CuQpOffsetCr` (§7.4.9.14), and whether the current
    /// chroma QP offset group coded them (`IsCuChromaQpOffsetCoded`).
    chroma_qp_offset: [i32; 2],
    chroma_qp_offset_coded: bool,
    s: &'c mut Scratch<T>,
    /// What the current units' analysis records collect.
    #[cfg(feature = "analysis")]
    analysis: analysis::Analysis,
}

impl<T: Pixel> SegmentDecoder<'_, '_, T> {
    fn run(
        &mut self,
        carry: &mut Carry,
        data: &[u8],
        segment: &SliceSegment,
    ) -> Result<(), DecodeError> {
        let layout = self.pic.layout.clone();
        let total = layout.ctb_w * layout.ctb_h;
        let wpp = self.cx.pps.entropy_sync;
        let mut ts = layout.rs_to_ts[segment.address];
        let mut e = Engine::new(data, segment.data_offset)?;
        let mut first = true;
        let ctb_size = 1usize << layout.log2_ctb;
        loop {
            let rs = layout.ts_to_rs[ts];
            let (x0, y0) = (
                (rs % layout.ctb_w) * ctb_size,
                (rs / layout.ctb_w) * ctb_size,
            );
            let tile_start =
                ts == 0 || layout.tile_of[rs] != layout.tile_of[layout.ts_to_rs[ts - 1]];
            let row_start =
                rs.is_multiple_of(layout.ctb_w) || layout.tile_of[rs - 1] != layout.tile_of[rs];
            let start = if tile_start {
                Some(Start::Tile)
            } else if wpp && row_start {
                Some(Start::Row)
            } else {
                first.then_some(Start::Segment {
                    dependent: segment.dependent,
                })
            };
            if let Some(start) = start {
                self.start_substream(carry, (x0, y0), start);
            }
            first = false;
            self.ctu(&mut e, rs, (x0, y0))?;
            self.pic.progress.ctb_decoded(rs, rs / layout.ctb_w)?;
            self.filter
                .advance(self.cx.dsp, self.cx.pps, self.pic, false);
            let end = e.terminate();
            if wpp {
                // Store after the second CTB of a row in its tile.
                let second = (rs % layout.ctb_w == 1
                    && layout.tile_of[rs - 1] == layout.tile_of[rs])
                    || (rs % layout.ctb_w >= 2
                        && layout.tile_of[rs - 1] == layout.tile_of[rs]
                        && layout.tile_of[rs - 2] != layout.tile_of[rs]);
                if second {
                    carry.wpp = Some(self.ctx.clone());
                }
            }
            if e.overrun() {
                return Err(DecodeError::Truncated);
            }
            ts += 1;
            if end {
                e.slice_end()?;
                carry.dependent = Some(self.ctx.clone());
                carry.last_qp = self.last_qp;
                return Ok(());
            }
            if ts >= total {
                return Err(DecodeError::Malformed("slice data beyond the picture"));
            }
            let next = layout.ts_to_rs[ts];
            let new_tile = layout.tile_of[next] != layout.tile_of[rs];
            let new_row = next.is_multiple_of(layout.ctb_w)
                || layout.tile_of[next - 1] != layout.tile_of[next];
            if (self.cx.pps.tiles.is_some() && new_tile) || (wpp && new_row) {
                if !e.terminate() {
                    return Err(DecodeError::Malformed("end_of_subset_one_bit"));
                }
                e = Engine::new(data, e.substream_end()?)?;
            }
        }
    }

    /// Context and QP initialisation at the start of a substream or segment
    /// (§9.3.1, §9.3.2, §8.6.1).
    fn start_substream(&mut self, carry: &Carry, (x0, y0): (usize, usize), start: Start) {
        let fresh = || Contexts::new(self.cx.init_type(), self.cx.header.qp);
        self.ctx = match start {
            Start::Tile | Start::Segment { dependent: false } => fresh(),
            Start::Row => {
                // WPP: inherit from the CTB above-right when it is available.
                let ctb = 1isize << self.pic.layout.log2_ctb;
                let tr = (x0 as isize + ctb, y0 as isize - ctb);
                match &carry.wpp {
                    Some(c) if self.pic.available((x0, y0), tr, self.cx.slice) => c.clone(),
                    _ => fresh(),
                }
            }
            Start::Segment { dependent: true } => carry.dependent.clone().unwrap_or_else(fresh),
        };
        // qPY_PREV restarts at slices, tiles and (with WPP) CTB rows; a
        // dependent segment continues its slice.
        self.last_qp = if start == (Start::Segment { dependent: true }) {
            carry.last_qp
        } else {
            self.cx.header.qp
        };
    }

    /// `coding_tree_unit()` with its SAO syntax (§7.3.8.2).
    fn ctu(
        &mut self,
        e: &mut Engine<'_>,
        rs: usize,
        (x0, y0): (usize, usize),
    ) -> Result<(), DecodeError> {
        let header = self.cx.header;
        if header.sao[0] || header.sao[1] {
            let layout = &self.pic.layout;
            let slice_address = self.pic.slices[usize::from(self.cx.slice - 1)].address;
            let w = layout.ctb_w;
            let same_tile = |n: usize| layout.tile_of[n] == layout.tile_of[rs];
            let left =
                (!rs.is_multiple_of(w) && rs > slice_address && same_tile(rs - 1)).then(|| rs - 1);
            let up = (rs >= w && rs - w >= slice_address && same_tile(rs - w)).then(|| rs - w);
            #[cfg(feature = "analysis")]
            let start = e.bits_consumed();
            #[cfg_attr(
                not(feature = "analysis"),
                allow(unused_variables, clippy::let_unit_value)
            )]
            let signalled = sao::parse(
                e,
                &mut self.ctx,
                self.pic,
                rs,
                sao::Neighbours {
                    left,
                    up,
                    enabled: header.sao,
                    log2_offset_scale: self.cx.pps.range.log2_sao_offset_scale,
                },
            );
            #[cfg(feature = "analysis")]
            if self.s.stats.is_some() {
                self.sao_record(e, rs, (x0, y0), signalled, start);
            }
        }
        self.quadtree(e, (x0, y0), self.pic.layout.log2_ctb, 0)
    }

    /// `coding_quadtree()` (§7.3.8.4).
    fn quadtree(
        &mut self,
        e: &mut Engine<'_>,
        (x, y): (usize, usize),
        log2: u8,
        depth: u8,
    ) -> Result<(), DecodeError> {
        let sps = self.cx.sps;
        let size = 1usize << log2;
        let split = if x + size <= sps.width && y + size <= sps.height && log2 > sps.log2_min_cb {
            let deeper = |b: Option<&BlockInfo>| b.is_some_and(|b| b.depth > depth);
            let inc =
                usize::from(deeper(self.left_of((x, y)))) + usize::from(deeper(self.above((x, y))));
            e.bin(self.ctx.at(ctx::SPLIT_CU, inc))
        } else {
            log2 > sps.log2_min_cb
        };
        let qg_log2 = sps.log2_ctb - self.cx.pps.cu_qp_delta_depth.unwrap_or(0);
        if log2 >= qg_log2 {
            self.start_quant_group((x, y));
        }
        if self.cx.header.chroma_qp_offsets
            && let Some(offsets) = &self.cx.pps.range.chroma_qp_offsets
            && log2 >= sps.log2_ctb - offsets.depth
        {
            // A chroma QP offset group starts (§7.3.8.4).
            self.chroma_qp_offset_coded = false;
        }
        if split {
            let half = size / 2;
            for (dx, dy) in [(0, 0), (half, 0), (0, half), (half, half)] {
                if x + dx < sps.width && y + dy < sps.height {
                    self.quadtree(e, (x + dx, y + dy), log2 - 1, depth + 1)?;
                }
            }
            Ok(())
        } else {
            self.coding_unit(e, (x, y), log2, depth)
        }
    }

    /// The block information left of luma `(x, y)` if it is available
    /// (§6.4.1). Inside the current CTB it always is: the left neighbour
    /// comes earlier in z-order, and slices and tiles start at CTBs; only
    /// across a CTB edge does the full availability process run.
    #[inline]
    fn left_of(&self, (x, y): (usize, usize)) -> Option<&BlockInfo> {
        let ctb_mask = (1usize << self.pic.layout.log2_ctb) - 1;
        let inside = x & ctb_mask != 0;
        (inside
            || self
                .pic
                .available((x, y), (x as isize - 1, y as isize), self.cx.slice))
        .then(|| &self.pic.info[self.pic.block(x - 1, y)])
    }

    /// As [`Self::left_of`], for the block above.
    #[inline]
    fn above(&self, (x, y): (usize, usize)) -> Option<&BlockInfo> {
        let ctb_mask = (1usize << self.pic.layout.log2_ctb) - 1;
        let inside = y & ctb_mask != 0;
        (inside
            || self
                .pic
                .available((x, y), (x as isize, y as isize - 1), self.cx.slice))
        .then(|| &self.pic.info[self.pic.block(x, y - 1)])
    }

    /// Set the `size`x`size` area at luma `(x, y)` to `info`: its first row
    /// of 4x4 blocks, then copies of that row (a whole 64x64 coding unit
    /// stores 16 rows of 16 blocks).
    fn store_info(&mut self, (x, y): (usize, usize), size: usize, info: BlockInfo) {
        let blocks = size >> GRID_LOG2;
        let first = self.pic.block(x, y);
        self.pic.info[first..first + blocks].fill(info);
        for row in 1..blocks {
            let start = self.pic.block(x, y + (row << GRID_LOG2));
            self.pic.info.copy_within(first..first + blocks, start);
        }
    }

    /// `qPY_PRED` of the quantization group at `(x, y)` (§8.6.1).
    fn start_quant_group(&mut self, (x, y): (usize, usize)) {
        let ctb_mask = (1usize << self.pic.layout.log2_ctb) - 1;
        let prev = self.last_qp;
        let qp_at = |xn: usize, yn: usize| i32::from(self.pic.info[self.pic.block(xn, yn)].qp);
        // Neighbours count only inside the current CTB.
        let a = if x & ctb_mask != 0 {
            qp_at(x - 1, y)
        } else {
            prev
        };
        let b = if y & ctb_mask != 0 {
            qp_at(x, y - 1)
        } else {
            prev
        };
        self.qg = QuantGroup {
            pred: (a + b + 1) >> 1,
            delta: 0,
            coded: false,
        };
        self.qp = self.qg.pred;
    }

    /// `QpY` (eq. 8-283): `((qPY_PRED + CuQpDeltaVal + 52 + 2 ·
    /// QpBdOffsetY) % (52 + QpBdOffsetY)) − QpBdOffsetY`.
    fn update_qp(&mut self) {
        let offset = qp_bd_offset(self.cx.depths.luma);
        let wrap = QP_WRAP + offset;
        self.qp = (self.qg.pred + self.qg.delta + offset).rem_euclid(wrap) - offset;
    }

    /// `coding_unit()` (§7.3.8.5).
    fn coding_unit(
        &mut self,
        e: &mut Engine<'_>,
        (x, y): (usize, usize),
        log2: u8,
        depth: u8,
    ) -> Result<(), DecodeError> {
        let cx = self.cx;
        let sps = cx.sps;
        let size = 1usize << log2;
        let slice = cx.slice;
        #[cfg(feature = "analysis")]
        if self.s.stats.is_some() {
            self.start_cu(e);
        }
        let bypass = cx.pps.transquant_bypass && e.bin(self.ctx.at(ctx::TRANSQUANT_BYPASS, 0));
        let inter_slice = cx.header.slice_type != SliceType::I;
        let skip = inter_slice && {
            let skipped = |b: Option<&BlockInfo>| b.is_some_and(|b| b.flags & flag::SKIP != 0);
            let inc = usize::from(skipped(self.left_of((x, y))))
                + usize::from(skipped(self.above((x, y))));
            e.bin(self.ctx.at(ctx::SKIP, inc))
        };
        self.update_qp();
        let mut cu = Cu {
            x,
            y,
            log2,
            intra: false,
            part: Part::P2Nx2N,
            bypass,
            luma_modes: [predict::DC; 4],
            chroma_modes: [predict::DC; 4],
            chroma_dm: [false; 4],
        };
        if !skip {
            cu.intra = !inter_slice || e.bin(self.ctx.at(ctx::PRED_MODE, 0));
            if !cu.intra || log2 == sps.log2_min_cb {
                cu.part = self.part_mode(e, &cu)?;
            }
        }
        let mut flags = 0;
        if cu.intra {
            flags |= flag::INTRA;
        }
        if skip {
            flags |= flag::SKIP;
        }
        if bypass {
            flags |= flag::NO_FILTER;
            self.pic.filter_exempt = true;
        }
        let info = BlockInfo {
            slice,
            depth,
            flags,
            intra_mode: predict::DC,
            qp: self.qp as i8,
        };
        self.store_info((x, y), size, info);
        self.pic.mark_edges((x, y), (size, size), Edges::Both);
        if cu.intra {
            // Picture state is not cleared between pictures: intra blocks
            // predict from neither list.
            self.pic.set_intra_motion((x, y), size);
        }
        let predicted_qp = self.qp;
        if skip {
            let pu = (0, 0, size, size);
            self.prediction_unit(e, &cu, pu, 0, depth, true)?;
        } else if cu.intra {
            let pcm = cu.part == Part::P2Nx2N
                && sps
                    .pcm
                    .is_some_and(|p| (p.log2_min..=p.log2_max).contains(&log2))
                && e.terminate();
            if pcm {
                *e = self.pcm(e, &cu)?;
            } else {
                self.intra_modes(e, &mut cu);
                self.transform_root(e, &cu)?;
            }
        } else {
            let mut merge_2nx2n = false;
            let (blocks, count) = cu.part.blocks(size);
            for (i, &pu) in blocks[..count].iter().enumerate() {
                let merged = self.prediction_unit(e, &cu, pu, i, depth, false)?;
                merge_2nx2n = merged && cu.part == Part::P2Nx2N;
            }
            let coded = merge_2nx2n || e.bin(self.ctx.at(ctx::RQT_ROOT_CBF, 0));
            if coded {
                self.transform_root(e, &cu)?;
            }
        }
        if self.qp != predicted_qp {
            // A delta coded in this CU changed its QpY.
            let qp = self.qp as i8;
            self.pic.fill((x, y), (size, size), |b| b.qp = qp);
        }
        self.last_qp = self.qp;
        #[cfg(feature = "analysis")]
        if self.s.stats.is_some() {
            self.cu_record(e, &cu, skip, depth);
        }
        Ok(())
    }

    /// `part_mode` (§9.3.3.7, Table 9-43).
    fn part_mode(&mut self, e: &mut Engine<'_>, cu: &Cu) -> Result<Part, DecodeError> {
        let sps = self.cx.sps;
        if e.bin(self.ctx.at(ctx::PART_MODE, 0)) {
            return Ok(Part::P2Nx2N);
        }
        if cu.intra {
            if cu.log2 == 3 && sps.log2_min_tb > 2 {
                return Err(DecodeError::Malformed("intra NxN without 4x4 transforms"));
            }
            return Ok(Part::PNxN);
        }
        let horizontal = e.bin(self.ctx.at(ctx::PART_MODE, 1));
        if cu.log2 == sps.log2_min_cb {
            if horizontal {
                return Ok(Part::P2NxN);
            }
            if cu.log2 == 3 {
                return Ok(Part::PNx2N);
            }
            return Ok(if e.bin(self.ctx.at(ctx::PART_MODE, 2)) {
                Part::PNx2N
            } else {
                Part::PNxN
            });
        }
        if !sps.amp {
            return Ok(if horizontal { Part::P2NxN } else { Part::PNx2N });
        }
        // AMP: bin 2 (context 3) says symmetric, bin 3 (bypass) which side.
        let symmetric = e.bin(self.ctx.at(ctx::PART_MODE, 3));
        Ok(match (horizontal, symmetric) {
            (true, true) => Part::P2NxN,
            (false, true) => Part::PNx2N,
            (true, false) => {
                if e.bypass() {
                    Part::P2NxnD
                } else {
                    Part::P2NxnU
                }
            }
            (false, false) => {
                if e.bypass() {
                    Part::PnRx2N
                } else {
                    Part::PnLx2N
                }
            }
        })
    }

    /// `pcm_sample()` (§7.3.8.7): raw samples, then the arithmetic decoder
    /// restarts after them (§9.3.2.6).
    fn pcm<'d>(&mut self, e: &Engine<'d>, cu: &Cu) -> Result<Engine<'d>, DecodeError> {
        let pcm = self.cx.sps.pcm.ok_or(DecodeError::Malformed("pcm_flag"))?;
        let data = e.data();
        let start = e.next_byte();
        let mut r = BitReader::new(data.get(start..).ok_or(DecodeError::Truncated)?);
        let size = 1usize << cu.log2;
        let planes = if self.cx.chroma.format.is_some() {
            3
        } else {
            1
        };
        for (c, plane) in PlaneIndex::ALL.into_iter().enumerate().take(planes) {
            let bits = if c == 0 {
                pcm.bit_depth_luma
            } else {
                pcm.bit_depth_chroma
            };
            let (sx, sy) = self.subsampling(c);
            let (px, py, w, h) = (cu.x >> sx, cu.y >> sy, size >> sx, size >> sy);
            // `recSamples = pcm_sample << (BitDepth − PcmBitDepth)` (eq. 8-7).
            let depth = self.cx.depths.plane(c).bits();
            let mut view = self.pic.samples.plane_mut(plane).view_mut();
            for row in 0..h {
                let line = &mut view.row_mut(py + row)[px..px + w];
                for s in line {
                    *s = T::from_i32((r.read_bits(bits)? << (depth - bits)) as i32);
                }
            }
        }
        let size_bits = r.position();
        let mut flags = 0;
        if pcm.loop_filter_disabled {
            flags |= flag::NO_FILTER;
            self.pic.filter_exempt = true;
        }
        self.pic
            .fill((cu.x, cu.y), (size, size), |b| b.flags |= flags);
        Engine::new(data, start + size_bits.div_ceil(8))
    }

    /// Luma and chroma intra modes (§7.3.8.5, §8.4.2, §8.4.3).
    fn intra_modes(&mut self, e: &mut Engine<'_>, cu: &mut Cu) {
        let size = 1usize << cu.log2;
        let parts = if cu.part == Part::PNxN { 4 } else { 1 };
        let pb = if parts == 4 { size / 2 } else { size };
        let mut from_list = [false; 4];
        for f in &mut from_list[..parts] {
            *f = e.bin(self.ctx.at(ctx::PREV_INTRA_LUMA, 0));
        }
        let log2_ctb = self.pic.layout.log2_ctb;
        for (i, &listed) in from_list.iter().enumerate().take(parts) {
            let (x, y) = (cu.x + (i & 1) * pb, cu.y + (i >> 1) * pb);
            let left = self.left_of((x, y)).map(|b| b.intra_mode);
            // The above neighbour counts only inside the current CTB row.
            let above = if (y >> log2_ctb) << log2_ctb == y {
                None
            } else {
                self.above((x, y)).map(|b| b.intra_mode)
            };
            let mpm = predict::most_probable(left, above);
            let mode = if listed {
                let index = if e.bypass() {
                    1 + usize::from(e.bypass())
                } else {
                    0
                };
                mpm[index]
            } else {
                let mut mode = e.bypass_bits(5) as u8;
                let mut sorted = mpm;
                sorted.sort_unstable();
                for m in sorted {
                    if mode >= m {
                        mode += 1;
                    }
                }
                mode
            };
            cu.luma_modes[i] = mode;
            self.pic.fill((x, y), (pb, pb), |b| b.intra_mode = mode);
        }
        if parts == 1 {
            cu.luma_modes = [cu.luma_modes[0]; 4];
        }
        if let Some(format) = self.cx.sps.chroma {
            // 4:4:4 codes a chroma mode per partition, the others one.
            let chroma_parts = if format == ChromaFormat::Yuv444 {
                parts
            } else {
                1
            };
            for i in 0..chroma_parts {
                let coded = if e.bin(self.ctx.at(ctx::CHROMA_PRED, 0)) {
                    e.bypass_bits(2) as u8
                } else {
                    predict::CHROMA_DM
                };
                cu.chroma_dm[i] = coded == predict::CHROMA_DM;
                let mode = predict::chroma_mode(coded, cu.luma_modes[i]);
                cu.chroma_modes[i] = if format == ChromaFormat::Yuv422 {
                    predict::chroma_mode_422(mode)
                } else {
                    mode
                };
            }
            if chroma_parts == 1 {
                cu.chroma_modes = [cu.chroma_modes[0]; 4];
                cu.chroma_dm = [cu.chroma_dm[0]; 4];
            }
        }
        #[cfg(feature = "analysis")]
        if self.s.stats.is_some() {
            self.intra_records(cu, parts, pb);
        }
    }
}
