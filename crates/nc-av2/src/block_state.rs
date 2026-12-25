//! Per-tile neighbour state of the block-based AV2 coder, shared by the
//! engine-path encoder (`block_coder`) and the decoder (`tile_decoder`).
//!
//! Holds what later blocks' contexts read: per 8×8 position whether it is
//! coded, inter, skipped and its intra luma mode (AVM `MB_MODE_INFO` fields
//! read through `xd->neighbors_line_buffer`), the motion-vector grid, and the
//! per-plane coefficient entropy contexts in 4×4 units (AVM
//! `ENTROPY_CONTEXT`). Contexts follow AVM v1.0.0 `av2_get_intra_inter_context`,
//! `av2_get_skip_txfm_context`, `get_y_mode_idx_ctx` and
//! `av2_get_pred_context_switchable_interp`; coefficient
//! contexts come from [`coeff::Context::derive`] (AVM `get_txb_ctx`).
//! It also collects the deblocking edge grid ([`EdgeGrid`]) of the tile and
//! answers CDEF's per-8×8 skip question.
use std::cell::Cell;

use crate::coeff::{self, LevelStats, TxSize};
use crate::deblock::{BlockEdges, EdgeGrid};
use crate::interp_filter;
use crate::intra_modes::Mode;
use crate::motion::PrecisionContext;
use crate::mv_refs::{ListConfig, MAX_REFERENCES, ReferenceGrid, SavedMotion};
use crate::prediction::InterpFilter;
use nc_common::decode::{DecodeError, Result};

/// Mode-information granularity: every coded block is a multiple of 8×8.
pub(crate) const INFO_UNIT: usize = 8;
/// Superblock side: above neighbours of a superblock's top row are not
/// spatial neighbours (AVM `is_at_sb_top_boundary`).
const SUPERBLOCK: usize = crate::partition::SUPERBLOCK;
/// Coefficient entropy contexts are kept per 4×4 samples of each plane.
const CONTEXT_UNIT: usize = 4;
/// Most 4×4 context units one transform spans (TX64).
const MAX_TX_UNITS: usize = 16;
/// Context units outside the picture.
const OUTSIDE: [u8; MAX_TX_UNITS] = [0; MAX_TX_UNITS];

/// What a coded block leaves for its neighbours' contexts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "the block's coded flags")]
pub(crate) struct BlockInfo {
    pub is_inter: bool,
    pub skip: bool,
    /// Intra luma mode; inter blocks read as DC (AVM `av2_get_joint_mode`).
    pub luma_mode: Mode,
    /// An inter block's interpolation filter (AVM `interp_fltr`); `None`
    /// for intra blocks, whose reference never matches.
    pub filter: Option<InterpFilter>,
    /// Coded in skip mode (AVM `skip_mode`).
    pub skip_mode: bool,
    /// An inter block's (first) reference rank (AVM `ref_frame[0]`); 0 for
    /// intra blocks, which `is_inter` excludes wherever references are
    /// compared.
    pub reference: u8,
    /// An inter block averages two predictions (skip mode too): its second
    /// reference (AVM `ref_frame[1]`) is the grid's `second_rank`.
    pub compound: bool,
    /// Intra chroma mode; inter blocks read as DC (AVM `uv_mode`: the
    /// chroma-from-luma flag's context and the chroma edge filter's smooth
    /// neighbours).
    pub chroma_mode: Mode,
    /// A NEWMV block coded its difference at a precision coarser than the
    /// frame's (flexible MV resolution; the precision symbols' context).
    pub coarse_mv: bool,
}

/// A block's position and side, the key of a memoised neighbour lookup.
type LineKey = (usize, usize, usize);

/// AVM `REF_CONTEXTS`: contexts of the single-reference symbols.
pub(crate) const REFERENCE_CONTEXTS: usize = 3;

/// Neighbour state of one tile.
#[derive(Debug)]
pub(crate) struct BlockState {
    width: usize,
    height: usize,
    info: Vec<Option<BlockInfo>>,
    /// The last [`Self::line_neighbours`] answer and its block, until `info`
    /// changes: mode decision prices every candidate of a block with the
    /// same `is_inter` context (as `ReferenceGrid` memoises its candidates).
    last_line_neighbours: Cell<Option<(LineKey, [Option<BlockInfo>; 2])>>,
    pub motion: ReferenceGrid,
    /// Transform and skip information of every coded block, for deblocking.
    pub edges: EdgeGrid,
    coefficients: [CoeffPlane; 3],
}

#[derive(Debug)]
struct CoeffPlane {
    above: Vec<u8>,
    left: Vec<u8>,
}

impl BlockState {
    /// State for a `width` x `height` tile (multiples of eight) whose inter
    /// blocks use `lists`.
    /// # Errors
    /// Rejects unsupported dimensions.
    pub fn new(width: usize, height: usize, lists: ListConfig) -> Result<Self> {
        let coefficients = std::array::from_fn(|plane| {
            let (w, h) = if plane == 0 {
                (width, height)
            } else {
                (width / 2, height / 2)
            };
            CoeffPlane {
                above: vec![0; w / CONTEXT_UNIT],
                left: vec![0; h / CONTEXT_UNIT],
            }
        });
        Ok(Self {
            width,
            height,
            info: vec![None; width / INFO_UNIT * (height / INFO_UNIT)],
            last_line_neighbours: Cell::new(None),
            motion: ReferenceGrid::new(width, height, lists)?,
            edges: EdgeGrid::new(width, height),
            coefficients,
        })
    }

    fn info_at(&self, x: isize, y: isize) -> Option<BlockInfo> {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
            return None;
        }
        self.info[y as usize / INFO_UNIT * (self.width / INFO_UNIT) + x as usize / INFO_UNIT]
    }

    /// The first two available of bottom-left, above-right, left and above
    /// (AVM `fetch_spatial_neighbors_with_line_buffer`); a neighbour may
    /// appear twice.
    fn line_neighbours(&self, x: usize, y: usize, size: usize) -> [Option<BlockInfo>; 2] {
        let key = (x, y, size);
        if let Some((cached, neighbours)) = self.last_line_neighbours.get()
            && cached == key
        {
            return neighbours;
        }
        let neighbours = self.first_neighbours(x, y, size, true);
        self.last_line_neighbours.set(Some((key, neighbours)));
        neighbours
    }

    /// As [`Self::line_neighbours`], but above-right and above are not
    /// available at a superblock's top row (AVM `fetch_spatial_neighbors`).
    fn spatial_neighbours(&self, x: usize, y: usize, size: usize) -> [Option<BlockInfo>; 2] {
        self.first_neighbours(x, y, size, !y.is_multiple_of(SUPERBLOCK))
    }

    /// The first two available of bottom-left, above-right (if
    /// `above_allowed`), left and above (if `above_allowed`).
    fn first_neighbours(
        &self,
        x: usize,
        y: usize,
        size: usize,
        above_allowed: bool,
    ) -> [Option<BlockInfo>; 2] {
        let (x, y, last) = (x as isize, y as isize, size as isize - 1);
        let mut found = [None; 2];
        let mut count = 0;
        let candidates = [
            (x - 1, y + last, true),
            (x + last, y - 1, above_allowed),
            (x - 1, y, true),
            (x, y - 1, above_allowed),
        ];
        for (nx, ny, allowed) in candidates {
            if let Some(info) = self.info_at(nx, ny).filter(|_| allowed) {
                found[count] = Some(info);
                count += 1;
                if count == found.len() {
                    break;
                }
            }
        }
        found
    }

    /// `intra_inter` symbol context, in 0..4.
    pub fn intra_inter_context(&self, x: usize, y: usize, size: usize) -> usize {
        match self.line_neighbours(x, y, size) {
            [Some(a), Some(b)] => match (!a.is_inter, !b.is_inter) {
                (true, true) => 3,
                (false, false) => 0,
                _ => 1,
            },
            [Some(a), None] => 2 * usize::from(!a.is_inter),
            _ => 0,
        }
    }

    /// `switchable_interp` symbol context, in 0..4
    /// ([`interp_filter::context`]), of a block on (first) reference rank
    /// `reference`: a neighbour's filter counts only when it predicts from
    /// the same reference (AVM `get_ref_filter_type`).
    pub fn filter_context(&self, x: usize, y: usize, size: usize, reference: u8) -> usize {
        let second_rank = self.motion.second_rank();
        interp_filter::context(self.spatial_neighbours(x, y, size).map(|info| {
            info.filter(|i| i.reference == reference || i.compound && second_rank == reference)
                .and_then(|i| i.filter)
        }))
    }

    /// Context of the flag that a block has two references, in 0..5 (AVM
    /// `av2_get_reference_mode_context`), in a frame whose blocks may.
    pub fn compound_context(&self, x: usize, y: usize, size: usize) -> usize {
        let follows = |info: BlockInfo| info.is_inter && self.motion.follows(info.reference);
        // Intra counts as the following side beside a compound neighbour.
        let not_preceding = |info: BlockInfo| usize::from(!info.is_inter || follows(info));
        match self.line_neighbours(x, y, size) {
            [Some(a), Some(b)] => match (a.compound, b.compound) {
                (false, false) => usize::from(follows(a) != follows(b)),
                (false, true) => 2 + not_preceding(a),
                (true, false) => 2 + not_preceding(b),
                (true, true) => 4,
            },
            [Some(a), None] if a.compound => 3,
            [Some(a), None] => usize::from(follows(a)),
            _ => 1,
        }
    }

    /// The contexts of a NEWMV block's precision symbols at `(x, y)`
    /// ([`PrecisionContext`]): its spatial neighbours as the decoder
    /// records them, intra blocks and absent neighbours as neither (dav2d
    /// `mvprec_def`: 0, 1 at the frame's precision, 2 at a reduced one).
    pub fn precision_context(&self, x: usize, y: usize, size: usize) -> PrecisionContext {
        let mut context = PrecisionContext::default();
        for info in self.spatial_neighbours(x, y, size).into_iter().flatten() {
            if info.is_inter {
                if info.coarse_mv {
                    context.reduced_neighbour = true;
                } else {
                    context.default_neighbours += 1;
                }
            }
        }
        context
    }

    /// Context of the first single-reference symbol (rank 0 or not) in a
    /// frame with two references (AVM `av2_get_ref_pred_context` for rank
    /// 0): how the neighbours' references to rank 0 compare with theirs to
    /// later ranks (`av2_collect_neighbors_ref_counts`).
    pub fn single_reference_context(&self, x: usize, y: usize, size: usize) -> usize {
        let mut counts = [0_u8; 2];
        for info in self.line_neighbours(x, y, size).into_iter().flatten() {
            if info.is_inter {
                counts[usize::from(info.reference.min(1))] += 1;
                counts[1] += u8::from(info.compound);
            }
        }
        match counts[0].cmp(&counts[1]) {
            std::cmp::Ordering::Less => 0,
            std::cmp::Ordering::Equal => 1,
            std::cmp::Ordering::Greater => REFERENCE_CONTEXTS - 1,
        }
    }

    /// Contexts of the single-reference symbols of ranks
    /// `0..references - 1` (AVM `av2_get_ref_pred_context`): how the
    /// neighbours' references to each rank compare with theirs to later
    /// ranks (`av2_collect_neighbors_ref_counts`).
    pub fn reference_contexts(
        &self,
        x: usize,
        y: usize,
        size: usize,
        references: usize,
    ) -> [u8; MAX_REFERENCES] {
        let mut counts = [0_i8; MAX_REFERENCES];
        for info in self.line_neighbours(x, y, size).into_iter().flatten() {
            if info.is_inter {
                counts[usize::from(info.reference)] += 1;
                counts[usize::from(self.motion.second_rank())] += i8::from(info.compound);
            }
        }
        let mut later: i8 = counts[..references].iter().sum();
        let mut contexts = [0; MAX_REFERENCES];
        for (context, &count) in contexts.iter_mut().zip(&counts[..references]) {
            later -= count;
            *context = (count - later + 1).clamp(0, REFERENCE_CONTEXTS as i8 - 1) as u8;
        }
        contexts
    }

    /// `skip_txfm` symbol context, in 0..3.
    pub fn skip_context(&self, x: usize, y: usize, size: usize) -> usize {
        self.line_neighbours(x, y, size)
            .iter()
            .flatten()
            .map(|info| usize::from(info.skip))
            .sum()
    }

    /// `skip_mode` symbol context, in 0..3: the skip-mode blocks among the
    /// same neighbours (AVM `av2_get_skip_mode_context`).
    pub fn skip_mode_context(&self, x: usize, y: usize, size: usize) -> usize {
        self.line_neighbours(x, y, size)
            .iter()
            .flatten()
            .map(|info| usize::from(info.skip_mode))
            .sum()
    }

    /// The picture's luma size (`width`, `height`).
    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// Whether the coded 8×8 block at luma `(x, y)` skipped its luma
    /// transforms (AVM `skip_txfm[PLANE_TYPE_Y]`, read by `is_8x8_block_skip`
    /// for CDEF); intra blocks never do. Positions not yet coded read as not
    /// skipped.
    pub fn skips_transform(&self, x: usize, y: usize) -> bool {
        self.info_at(x as isize, y as isize)
            .is_some_and(|info| info.skip)
    }

    /// The share of the coded 8x8 units whose block coded no residual in
    /// any plane (an inter block with `skip_txfm`; intra blocks never skip),
    /// counted afresh: the encoder's debug check of its running count
    /// ([`crate::block_coder::UnitCount`]).
    pub fn skip_share(&self) -> f32 {
        let (mut skipped, mut coded) = (0usize, 0usize);
        for info in self.info.iter().flatten() {
            coded += 1;
            skipped += usize::from(info.skip);
        }
        skipped as f32 / coded.max(1) as f32
    }

    /// Whether the blocks above and left of luma `(x, y)` both skipped
    /// their transforms; `None` unless both are coded (the pre-transform
    /// skip's neighbour signal, SVT `lpd1_should_perform_tx`).
    pub fn above_and_left_skip(&self, x: usize, y: usize) -> Option<bool> {
        let above = self.info_at(x as isize, y as isize - 1)?;
        let left = self.info_at(x as isize - 1, y as isize)?;
        Some(above.skip && left.skip)
    }

    /// Whether the block covering luma `(x, y)` is already coded (AVM
    /// `is_mi_coded`, here kept for the whole tile).
    pub fn is_coded(&self, x: usize, y: usize) -> bool {
        self.info_at(x as isize, y as isize).is_some()
    }

    /// Luma modes of the above-right and bottom-left neighbours, for the
    /// intra mode context and list.
    pub fn mode_neighbours(&self, x: usize, y: usize, size: usize) -> (Option<Mode>, Option<Mode>) {
        let last = size as isize - 1;
        let mode = |info: Option<BlockInfo>| info.map(|i| i.luma_mode);
        (
            mode(self.info_at(x as isize + last, y as isize - 1)),
            mode(self.info_at(x as isize - 1, y as isize + last)),
        )
    }

    /// The chroma-from-luma flag's context of the block at `(x, y)`: how
    /// many of the blocks above and to the left predict their chroma from
    /// luma (AVM `get_cfl_ctx`; outside the picture counts as not).
    pub fn cfl_context(&self, x: usize, y: usize) -> usize {
        let cfl = |info: Option<BlockInfo>| {
            usize::from(info.is_some_and(|i| matches!(i.chroma_mode, Mode::ChromaFromLuma(_))))
        };
        cfl(self.info_at(x as isize, y as isize - 1))
            + cfl(self.info_at(x as isize - 1, y as isize))
    }

    /// Whether the blocks above and to the left of the block at `(x, y)`
    /// predict `plane` with a smooth mode (dav2d `sm_flag`, AVM
    /// `get_intra_edge_filter_type`: the luma mode of an intra block, the
    /// chroma mode for chroma; outside the picture and inter blocks are
    /// not), for the intra edge filter's strength.
    pub fn smooth_neighbours(&self, (x, y): (usize, usize), plane: usize) -> (bool, bool) {
        let smooth = |info: Option<BlockInfo>| {
            info.is_some_and(|i| {
                let mode = if plane == 0 {
                    i.luma_mode
                } else {
                    i.chroma_mode
                };
                matches!(
                    mode,
                    Mode::Smooth | Mode::SmoothVertical | Mode::SmoothHorizontal
                )
            })
        };
        (
            smooth(self.info_at(x as isize, y as isize - 1)),
            smooth(self.info_at(x as isize - 1, y as isize)),
        )
    }

    /// Record a coded block covering `size` x `size` samples at `(x, y)`.
    pub fn record(&mut self, x: usize, y: usize, size: usize, info: BlockInfo) {
        self.last_line_neighbours.set(None);
        let stride = self.width / INFO_UNIT;
        for row in (y..(y + size).min(self.height)).step_by(INFO_UNIT) {
            for col in (x..(x + size).min(self.width)).step_by(INFO_UNIT) {
                self.info[row / INFO_UNIT * stride + col / INFO_UNIT] = Some(info);
            }
        }
    }

    /// The 8x8 units inside the tile that [`Self::record`] of the block of
    /// side `size` at `(x, y)` writes.
    pub fn units_in(&self, x: usize, y: usize, size: usize) -> usize {
        let rows = (y..(y + size).min(self.height)).step_by(INFO_UNIT).len();
        let cols = (x..(x + size).min(self.width)).step_by(INFO_UNIT).len();
        rows * cols
    }

    /// Coefficient context of the `tx` transform of `plane` at plane position
    /// `(x, y)`, in a block whose plane side is `1 << plane_block_log2`
    /// (AVM `get_txb_ctx`). `u_coded` (V only): whether the block's most
    /// recent U transform had coefficients.
    /// # Errors
    /// Rejects geometry the context derivation does not allow.
    pub fn coeff_context(
        &self,
        plane: usize,
        (x, y): (usize, usize),
        tx: TxSize,
        plane_block_log2: u32,
        is_inter: bool,
        u_coded: bool,
    ) -> Result<coeff::Context> {
        let contexts = &self.coefficients[plane];
        let units = tx.units();
        let (ux, uy) = (x / CONTEXT_UNIT, y / CONTEXT_UNIT);
        // Contexts start at zero at the picture's top and left edges.
        // A transform crossing the picture edge reads zeros beyond it
        // (copies built only then: our encoder's transforms never cross).
        let (padded_above, padded_left);
        let above = if y == 0 {
            &OUTSIDE[..]
        } else if let Some(inside) = contexts.above.get(ux..ux + units) {
            inside
        } else {
            padded_above = zero_padded(&contexts.above[ux..]);
            &padded_above[..units]
        };
        let left = if x == 0 {
            &OUTSIDE[..]
        } else if let Some(inside) = contexts.left.get(uy..uy + units) {
            inside
        } else {
            padded_left = zero_padded(&contexts.left[uy..]);
            &padded_left[..units]
        };
        coeff::Context::derive(
            plane as u8,
            plane_block_log2,
            tx,
            is_inter,
            above,
            left,
            u_coded,
        )
    }

    /// Store the entropy context of a coded (or skipped: all zero) transform.
    pub fn update_coeff_context(
        &mut self,
        plane: usize,
        (x, y): (usize, usize),
        tx: TxSize,
        (levels, stats): (&[i32], LevelStats),
    ) {
        let context = if stats.eob() == 0 {
            0
        } else {
            coeff::entropy_context(levels)
        };
        self.set_coeff_context(plane, (x, y), tx, context);
    }

    /// Set the entropy contexts of the transform of `tx` at `(x, y)` in
    /// `plane` to `value` ([`coeff::entropy_context`] of its levels).
    pub fn set_coeff_context(
        &mut self,
        plane: usize,
        (x, y): (usize, usize),
        tx: TxSize,
        value: u8,
    ) {
        let units = tx.units();
        let contexts = &mut self.coefficients[plane];
        // Clipped to the picture for a transform crossing its edge.
        let (ux, uy) = (x / CONTEXT_UNIT, y / CONTEXT_UNIT);
        let columns = contexts.above.len();
        contexts.above[ux..(ux + units).min(columns)].fill(value);
        let rows = contexts.left.len();
        contexts.left[uy..(uy + units).min(rows)].fill(value);
    }

    /// Zero the entropy contexts of every plane over the block of side
    /// `size` at `(x, y)`, as a block without residual leaves them.
    pub fn clear_coeff_contexts(&mut self, x: usize, y: usize, size: usize) {
        for (plane, contexts) in self.coefficients.iter_mut().enumerate() {
            let (px, py, side) = plane_area(plane, x, y, size);
            // Clipped to the picture for a block crossing its edge.
            let columns = contexts.above.len();
            contexts.above[px..(px + side).min(columns)].fill(0);
            let rows = contexts.left.len();
            contexts.left[py..(py + side).min(rows)].fill(0);
        }
    }

    /// Snapshot of the coefficient contexts a block at `(x, y)` of `size`
    /// may change, for rate trials.
    pub fn save_coeff_contexts(&self, x: usize, y: usize, size: usize) -> SavedContexts {
        SavedContexts {
            planes: std::array::from_fn(|plane| {
                let (px, py, side) = plane_area(plane, x, y, size);
                let contexts = &self.coefficients[plane];
                let mut above = [0; MAX_SAVED_CONTEXTS];
                let mut left = [0; MAX_SAVED_CONTEXTS];
                above[..side].copy_from_slice(&contexts.above[px..px + side]);
                left[..side].copy_from_slice(&contexts.left[py..py + side]);
                (above, left)
            }),
            x,
            y,
            size,
        }
    }

    /// Restore a snapshot taken by [`BlockState::save_coeff_contexts`].
    pub fn restore_coeff_contexts(&mut self, saved: &SavedContexts) {
        for (plane, (above, left)) in saved.planes.iter().enumerate() {
            let (px, py, side) = plane_area(plane, saved.x, saved.y, saved.size);
            let contexts = &mut self.coefficients[plane];
            contexts.above[px..px + side].copy_from_slice(&above[..side]);
            contexts.left[py..py + side].copy_from_slice(&left[..side]);
        }
    }

    /// Note what the square of side `size` at `(x, y)` (inside the tile)
    /// holds for later blocks and the loop filters: its mode information,
    /// coefficient contexts and motion cells, the MV bank, and the
    /// deblocking records of the blocks coded since `edge_mark`
    /// ([`EdgeGrid::mark`]). An RD partition trial puts it back with
    /// [`Self::restore_square`].
    pub fn save_square(
        &self,
        (x, y): (usize, usize),
        size: usize,
        edge_mark: usize,
        saved: &mut SavedSquare,
    ) {
        let grid = (self.width / INFO_UNIT, self.height / INFO_UNIT);
        let cells = size / INFO_UNIT;
        nc_common::cell_grid::save_rect(
            &self.info,
            grid,
            (y / INFO_UNIT, x / INFO_UNIT),
            (cells, cells),
            &mut saved.info,
        );
        saved.coefficients = Some(self.save_coeff_contexts(x, y, size));
        self.motion.save_square((x, y), size, &mut saved.motion);
        saved.edge_mark = edge_mark;
        self.edges.save_after(edge_mark, &mut saved.edges);
    }

    /// Put back what [`Self::save_square`] noted of the same square.
    pub fn restore_square(&mut self, (x, y): (usize, usize), size: usize, saved: &SavedSquare) {
        self.last_line_neighbours.set(None);
        let grid = (self.width / INFO_UNIT, self.height / INFO_UNIT);
        let cells = size / INFO_UNIT;
        nc_common::cell_grid::restore_rect(
            &mut self.info,
            grid,
            (y / INFO_UNIT, x / INFO_UNIT),
            (cells, cells),
            &saved.info,
        );
        self.restore_coeff_contexts(saved.coefficients.as_ref().expect("a saved square"));
        self.motion.restore_square((x, y), size, &saved.motion);
        self.edges
            .restore_after(saved.edge_mark, ((x, y), size), &saved.edges);
    }

    /// Fail unless every block left of and above `(x, y)` is coded.
    /// # Errors
    /// Reports a coding-order violation.
    pub fn check_order(&self, x: usize, y: usize) -> Result<()> {
        let missing = |nx: isize, ny: isize| nx >= 0 && ny >= 0 && self.info_at(nx, ny).is_none();
        if missing(x as isize - 1, y as isize) || missing(x as isize, y as isize - 1) {
            return Err(DecodeError::Malformed("AV2 block coding order"));
        }
        Ok(())
    }
}

/// `inside` (the contexts of a transform up to the picture edge it
/// crosses) followed by zeros.
#[cold]
fn zero_padded(inside: &[u8]) -> [u8; MAX_TX_UNITS] {
    let mut padded = [0; MAX_TX_UNITS];
    padded[..inside.len()].copy_from_slice(inside);
    padded
}

/// The state of one square of the tile ([`BlockState::save_square`]),
/// buffers reused from trial to trial.
#[derive(Debug, Default)]
pub(crate) struct SavedSquare {
    info: Vec<Option<BlockInfo>>,
    coefficients: Option<SavedContexts>,
    motion: SavedMotion,
    edge_mark: usize,
    edges: Vec<BlockEdges>,
}

impl SavedSquare {
    /// The deblocking mark the square was saved against.
    pub fn edge_mark(&self) -> usize {
        self.edge_mark
    }
}

/// Context units along one side of the largest (64×64 luma) block.
const MAX_SAVED_CONTEXTS: usize = 64 / CONTEXT_UNIT;

/// Coefficient contexts saved around one block, in fixed arrays: saving
/// is per inter trial, and six small allocations each time were a visible
/// share of the allocator and `memcpy` time on the Jetson.
#[derive(Debug, Clone)]
pub(crate) struct SavedContexts {
    planes: [([u8; MAX_SAVED_CONTEXTS], [u8; MAX_SAVED_CONTEXTS]); 3],
    x: usize,
    y: usize,
    size: usize,
}

/// Context-unit range of `plane` covered by a luma block.
fn plane_area(plane: usize, x: usize, y: usize, size: usize) -> (usize, usize, usize) {
    let shift = usize::from(plane != 0);
    (
        (x >> shift) / CONTEXT_UNIT,
        (y >> shift) / CONTEXT_UNIT,
        (size >> shift) / CONTEXT_UNIT,
    )
}
