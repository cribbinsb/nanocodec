//! Per-picture state of the decoder: the CTB layout (tiles, scan orders,
//! §6.5.1), what parsing needs about blocks already decoded (§6.4
//! availability, context selection, MPM and QP prediction), what the
//! in-loop filters need (§8.7), and the motion that later pictures read
//! through TMVP (§8.5.3.2.8).
//!
//! Block information is kept on the 4x4 luma grid, the minimum transform
//! and prediction block granularity of the Main profile.

#![allow(
    clippy::many_single_char_names,
    reason = "H.265 sample and block variables keep their specification names (x, y, w, h, n)"
)]

use nc_common::Picture;
use nc_common::decode::DecodeError;
use nc_encoder::Mv;

use super::params::{Pps, Sps, Tiles};
use super::sao::CtbSao;

/// log2 of the information grid (4x4 luma samples).
pub(super) const GRID_LOG2: u8 = 2;
/// Luma border of decoded pictures, enough for most motion vectors to
/// read in place; farther windows are clamped explicitly.
pub(super) const BORDER: usize = 80;

/// Motion of one prediction block (§8.5.3.2): per list a vector and a
/// reference index, −1 when the list is unused. Intra blocks use neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PuMotion {
    pub mv: [Mv; 2],
    pub ref_idx: [i8; 2],
}

impl PuMotion {
    /// No prediction from either list.
    pub const NONE: Self = Self {
        mv: [Mv { x: 0, y: 0 }; 2],
        ref_idx: [-1; 2],
    };

    /// `predFlagLX`.
    pub fn uses(&self, list: usize) -> bool {
        self.ref_idx[list] >= 0
    }
}

impl Default for PuMotion {
    fn default() -> Self {
        Self::NONE
    }
}

/// Flags of one 4x4 block.
pub(super) mod flag {
    /// `CuPredMode == MODE_INTRA`.
    pub const INTRA: u8 = 1;
    /// `cu_skip_flag`.
    pub const SKIP: u8 = 1 << 1;
    /// Deblocking and SAO leave the samples alone: `cu_transquant_bypass_flag`,
    /// or `pcm_flag` with `pcm_loop_filter_disabled_flag` (§8.7.2.5.7, §8.7.3).
    pub const NO_FILTER: u8 = 1 << 2;
    /// The luma transform block has non-zero coefficients (§8.7.2.4).
    pub const CODED: u8 = 1 << 3;
    /// A transform block edge runs along the left side (§8.7.2.3).
    pub const TU_EDGE_LEFT: u8 = 1 << 4;
    /// A transform block edge runs along the top side.
    pub const TU_EDGE_TOP: u8 = 1 << 5;
    /// A prediction block edge runs along the left side (§8.7.2.3).
    pub const PU_EDGE_LEFT: u8 = 1 << 6;
    /// A prediction block edge runs along the top side.
    pub const PU_EDGE_TOP: u8 = 1 << 7;
}

/// What is known about one 4x4 block.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct BlockInfo {
    /// The slice that decoded it, plus one; 0 while not yet decoded.
    pub slice: u16,
    /// `CtDepth`.
    pub depth: u8,
    /// [`flag`] bits.
    pub flags: u8,
    /// `IntraPredModeY` (DC for inter and PCM blocks, as MPM derivation
    /// treats them, §8.4.2).
    pub intra_mode: u8,
    /// `QpY` of its coding unit.
    pub qp: i8,
}

/// A reference picture as a slice saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RefPic {
    /// The DPB picture's unique id: pictures are told apart by identity
    /// (§8.7.2.4), and DPB slots are reused.
    pub id: u64,
    pub poc: i32,
    pub long_term: bool,
}

/// What a slice contributes to its picture's filtering and to TMVP of
/// later pictures.
#[derive(Debug, Clone)]
pub(super) struct SliceInfo {
    /// `SliceAddrRs`: the first CTB of the slice in raster order.
    pub address: usize,
    pub deblock_disabled: bool,
    pub beta_offset_div2: i32,
    pub tc_offset_div2: i32,
    pub loop_filter_across_slices: bool,
    /// `RefPicList0` / `RefPicList1`.
    pub lists: [Vec<RefPic>; 2],
}

/// CTB addressing of a picture (§6.5.1): raster/tile scan conversion and
/// tile membership.
#[derive(Debug, Clone)]
pub(super) struct Layout {
    pub log2_ctb: u8,
    pub ctb_w: usize,
    pub ctb_h: usize,
    pub rs_to_ts: Vec<usize>,
    pub ts_to_rs: Vec<usize>,
    /// `TileId` by raster address.
    pub tile_of: Vec<u16>,
    /// z-scan order of the 4x4 blocks inside a CTB (`MinTbAddrZs`
    /// relative to the CTB, §6.5.2), by raster position in the CTB.
    zscan: Vec<u16>,
}

impl Layout {
    pub fn new(sps: &Sps, pps: &Pps) -> Result<Self, DecodeError> {
        let (ctb_w, ctb_h) = sps.ctbs();
        let (columns, rows) = match &pps.tiles {
            Some(t) => tile_grid(t, ctb_w, ctb_h)?,
            None => (vec![0, ctb_w], vec![0, ctb_h]),
        };
        let count = ctb_w * ctb_h;
        let mut ts_to_rs = Vec::with_capacity(count);
        let mut tile_of = vec![0u16; count];
        let mut tile = 0u16;
        for r in rows.windows(2) {
            for c in columns.windows(2) {
                for y in r[0]..r[1] {
                    for x in c[0]..c[1] {
                        ts_to_rs.push(y * ctb_w + x);
                        tile_of[y * ctb_w + x] = tile;
                    }
                }
                tile += 1;
            }
        }
        let mut rs_to_ts = vec![0; count];
        for (ts, &rs) in ts_to_rs.iter().enumerate() {
            rs_to_ts[rs] = ts;
        }
        let side = 1usize << (sps.log2_ctb - GRID_LOG2);
        let mut zscan = vec![0u16; side * side];
        for (i, z) in zscan.iter_mut().enumerate() {
            let (x, y) = (i % side, i / side);
            // Interleave the bits of x and y (y above x).
            let mut v = 0;
            for bit in 0..8 {
                v |= ((x >> bit) & 1) << (2 * bit);
                v |= ((y >> bit) & 1) << (2 * bit + 1);
            }
            *z = v as u16;
        }
        Ok(Self {
            log2_ctb: sps.log2_ctb,
            ctb_w,
            ctb_h,
            rs_to_ts,
            ts_to_rs,
            tile_of,
            zscan,
        })
    }

    /// Raster address of the CTB containing luma `(x, y)`.
    pub fn ctb_of(&self, x: usize, y: usize) -> usize {
        (y >> self.log2_ctb) * self.ctb_w + (x >> self.log2_ctb)
    }

    /// Decoding order of the 4x4 block at luma `(x, y)` (`MinTbAddrZs`
    /// refined to 4x4 blocks, which orders blocks the same way).
    pub fn zorder(&self, x: usize, y: usize) -> usize {
        let mask = (1 << self.log2_ctb) - 1;
        let side = 1usize << (self.log2_ctb - GRID_LOG2);
        let inner = ((y & mask) >> GRID_LOG2) * side + ((x & mask) >> GRID_LOG2);
        (self.rs_to_ts[self.ctb_of(x, y)] << (2 * (self.log2_ctb - GRID_LOG2)))
            | usize::from(self.zscan[inner])
    }
}

/// Tile column and row boundaries in CTBs.
fn tile_grid(
    t: &Tiles,
    ctb_w: usize,
    ctb_h: usize,
) -> Result<(Vec<usize>, Vec<usize>), DecodeError> {
    if t.columns > ctb_w || t.rows > ctb_h {
        return Err(DecodeError::Malformed("more tiles than CTBs"));
    }
    Ok((
        Tiles::boundaries(t.columns, t.widths.as_deref(), ctb_w)?,
        Tiles::boundaries(t.rows, t.heights.as_deref(), ctb_h)?,
    ))
}

/// Everything decoded into one picture before it enters the DPB.
#[derive(Debug)]
pub(super) struct PictureState {
    pub samples: Picture,
    pub width: usize,
    pub height: usize,
    pub layout: Layout,
    /// Width of the 4x4 grid.
    pub stride: usize,
    pub info: Vec<BlockInfo>,
    pub motion: Vec<PuMotion>,
    pub slices: Vec<SliceInfo>,
    /// SAO parameters of every CTB, raster order.
    pub sao: Vec<CtbSao>,
}

impl PictureState {
    pub fn new(sps: &Sps, layout: Layout) -> Result<Self, DecodeError> {
        let stride = sps.width >> GRID_LOG2;
        let blocks = stride * (sps.height >> GRID_LOG2);
        let ctbs = layout.ctb_w * layout.ctb_h;
        Ok(Self {
            samples: Picture::new(sps.width, sps.height, BORDER)?,
            width: sps.width,
            height: sps.height,
            layout,
            stride,
            info: vec![BlockInfo::default(); blocks],
            motion: vec![PuMotion::NONE; blocks],
            slices: Vec::new(),
            sao: vec![CtbSao::default(); ctbs],
        })
    }

    /// Index of the 4x4 block at luma `(x, y)`.
    #[inline]
    pub fn block(&self, x: usize, y: usize) -> usize {
        (y >> GRID_LOG2) * self.stride + (x >> GRID_LOG2)
    }

    /// The availability process of §6.4.1 for the block at `(xn, yn)` seen
    /// from `(x, y)` by slice `slice` (index + 1).
    #[inline]
    pub fn available(&self, (x, y): (usize, usize), (xn, yn): (isize, isize), slice: u16) -> bool {
        if xn < 0 || yn < 0 || xn as usize >= self.width || yn as usize >= self.height {
            return false;
        }
        let (xn, yn) = (xn as usize, yn as usize);
        if self.info[self.block(xn, yn)].slice != slice {
            return false;
        }
        let layout = &self.layout;
        let (own, other) = (layout.ctb_of(x, y), layout.ctb_of(xn, yn));
        if own == other {
            // Same CTB, so same tile: decoding order inside it.
            return layout.zorder(xn, yn) < layout.zorder(x, y);
        }
        layout.tile_of[other] == layout.tile_of[own]
            && layout.rs_to_ts[other] < layout.rs_to_ts[own]
    }

    /// Set `f` on every 4x4 block of the `w`x`h` area at `(x, y)`.
    pub fn fill(
        &mut self,
        (x, y): (usize, usize),
        (w, h): (usize, usize),
        mut f: impl FnMut(&mut BlockInfo),
    ) {
        for by in (y >> GRID_LOG2)..((y + h) >> GRID_LOG2) {
            let row = by * self.stride;
            for b in &mut self.info[row + (x >> GRID_LOG2)..row + ((x + w) >> GRID_LOG2)] {
                f(b);
            }
        }
    }

    /// Mark a transform (`tu`) or prediction block's left and top edges.
    pub fn mark_edges(&mut self, (x, y): (usize, usize), (w, h): (usize, usize), tu: bool) {
        let (left, top) = if tu {
            (flag::TU_EDGE_LEFT, flag::TU_EDGE_TOP)
        } else {
            (flag::PU_EDGE_LEFT, flag::PU_EDGE_TOP)
        };
        for by in (y >> GRID_LOG2)..((y + h) >> GRID_LOG2) {
            let i = by * self.stride + (x >> GRID_LOG2);
            self.info[i].flags |= left;
        }
        let row = (y >> GRID_LOG2) * self.stride;
        for b in &mut self.info[row + (x >> GRID_LOG2)..row + ((x + w) >> GRID_LOG2)] {
            b.flags |= top;
        }
    }

    /// Store `motion` for the `w`x`h` prediction block at `(x, y)`.
    pub fn set_motion(&mut self, (x, y): (usize, usize), (w, h): (usize, usize), motion: PuMotion) {
        for by in (y >> GRID_LOG2)..((y + h) >> GRID_LOG2) {
            let row = by * self.stride;
            self.motion[row + (x >> GRID_LOG2)..row + ((x + w) >> GRID_LOG2)].fill(motion);
        }
    }

    /// The decoded picture's motion, as TMVP of later pictures reads it.
    pub fn into_motion(self) -> (Picture, Motion) {
        let slice_of = self
            .info
            .iter()
            .map(|b| b.slice.saturating_sub(1))
            .collect();
        let lists = self.slices.into_iter().map(|s| s.lists).collect();
        (
            self.samples,
            Motion {
                stride: self.stride,
                field: self.motion,
                slice_of,
                lists,
            },
        )
    }
}

/// What TMVP needs from a decoded picture (§8.5.3.2.8, §8.5.3.2.9).
#[derive(Debug, Default)]
pub(super) struct Motion {
    /// Width of the 4x4 grid.
    pub stride: usize,
    pub field: Vec<PuMotion>,
    /// Slice index of every 4x4 block (to find its reference lists).
    pub slice_of: Vec<u16>,
    /// Each slice's `RefPicList0` / `RefPicList1`.
    pub lists: Vec<[Vec<RefPic>; 2]>,
}

impl Motion {
    /// Motion and reference pictures of the block covering luma `(x, y)`.
    pub fn at(&self, x: usize, y: usize) -> Option<(PuMotion, &[Vec<RefPic>; 2])> {
        let i = (y >> GRID_LOG2) * self.stride + (x >> GRID_LOG2);
        let motion = *self.field.get(i)?;
        let lists = self.lists.get(usize::from(self.slice_of[i]))?;
        Some((motion, lists))
    }
}
