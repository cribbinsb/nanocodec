//! Per-tile neighbour state of the block-based AV2 coder, shared by the
//! engine-path encoder (`block_coder`) and the decoder (`tile_decoder`).
//!
//! Holds what later blocks' contexts read: per 8×8 position whether it is
//! coded, inter, skipped and its intra luma mode (AVM `MB_MODE_INFO` fields
//! read through `xd->neighbors_line_buffer`), the motion-vector grid, and the
//! per-plane coefficient entropy contexts in 4×4 units (AVM
//! `ENTROPY_CONTEXT`). Contexts follow AVM v1.0.0 `av2_get_intra_inter_context`,
//! `av2_get_skip_txfm_context`, `get_y_mode_idx_ctx` and `get_txb_ctx`.
//! It also collects the deblocking edge grid ([`EdgeGrid`]) of the tile.
use crate::coeff;
use crate::deblock::EdgeGrid;
use crate::intra_modes::Mode;
use crate::mv_refs::ReferenceGrid;
use nc_common::decode::{DecodeError, Result};

/// Mode-information granularity: every coded block is a multiple of 8×8.
pub(crate) const INFO_UNIT: usize = 8;
/// Coefficient entropy contexts are kept per 4×4 samples of each plane.
const CONTEXT_UNIT: usize = 4;
/// AVM `COEFF_CONTEXT_BITS`: low bits hold the level sum, high bits the DC sign.
const LEVEL_BITS: u8 = 3;
/// Largest level sum kept in an entropy context.
const MAX_CONTEXT_LEVEL: u32 = 7;
/// DC-sign codes stored above the level bits: negative, positive.
const DC_NEGATIVE: u8 = 1 << LEVEL_BITS;
const DC_POSITIVE: u8 = 2 << LEVEL_BITS;
/// Skip contexts of the luma transforms smaller than their block.
const SKIP_LEVEL_CAP: u8 = 4;
/// Chroma skip-context offsets: U always, V when U has coefficients.
const UV_SKIP_OFFSET: u8 = 6;

/// What a coded block leaves for its neighbours' contexts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BlockInfo {
    pub is_inter: bool,
    pub skip: bool,
    /// Intra luma mode; inter blocks read as DC (AVM `av2_get_joint_mode`).
    pub luma_mode: Mode,
}

/// Neighbour state of one tile.
#[derive(Debug)]
pub(crate) struct BlockState {
    width: usize,
    height: usize,
    info: Vec<Option<BlockInfo>>,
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
    /// State for a `width` x `height` tile (multiples of eight).
    /// # Errors
    /// Rejects unsupported dimensions.
    pub fn new(width: usize, height: usize) -> Result<Self> {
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
            motion: ReferenceGrid::new(width, height)?,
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
        let (x, y, last) = (x as isize, y as isize, size as isize - 1);
        let mut found = [None; 2];
        let mut count = 0;
        for (nx, ny) in [(x - 1, y + last), (x + last, y - 1), (x - 1, y), (x, y - 1)] {
            if let Some(info) = self.info_at(nx, ny) {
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

    /// `skip_txfm` symbol context, in 0..3.
    pub fn skip_context(&self, x: usize, y: usize, size: usize) -> usize {
        self.line_neighbours(x, y, size)
            .iter()
            .flatten()
            .map(|info| usize::from(info.skip))
            .sum()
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

    /// Record a coded block covering `size` x `size` samples at `(x, y)`.
    pub fn record(&mut self, x: usize, y: usize, size: usize, info: BlockInfo) {
        let stride = self.width / INFO_UNIT;
        for row in (y..(y + size).min(self.height)).step_by(INFO_UNIT) {
            for col in (x..(x + size).min(self.width)).step_by(INFO_UNIT) {
                self.info[row / INFO_UNIT * stride + col / INFO_UNIT] = Some(info);
            }
        }
    }

    /// Coefficient context of the `tx` x `tx` transform of `plane` at plane
    /// position `(x, y)` inside a block whose plane side is `block`.
    /// `u_nonzero` (V only): whether the block's U transform has coefficients.
    pub fn coeff_context(
        &self,
        plane: usize,
        (x, y): (usize, usize),
        tx: usize,
        block: usize,
        u_nonzero: bool,
    ) -> coeff::Context {
        let contexts = &self.coefficients[plane];
        let units = tx / CONTEXT_UNIT;
        let above = &contexts.above[x / CONTEXT_UNIT..x / CONTEXT_UNIT + units];
        let left = &contexts.left[y / CONTEXT_UNIT..y / CONTEXT_UNIT + units];
        let (above, left) = (
            if y == 0 { &[][..] } else { above },
            if x == 0 { &[][..] } else { left },
        );
        let sign = |value: u8| match value >> LEVEL_BITS {
            1 => -1,
            2 => 1,
            _ => 0,
        };
        let sum: i32 = above.iter().chain(left).map(|&v| sign(v)).sum();
        let level = |side: &[u8]| side.iter().fold(0, |acc, &v| acc | v) & ((1 << LEVEL_BITS) - 1);
        let skip = if plane == 0 {
            if tx == block {
                0
            } else {
                // AVM `skip_contexts[top][left]` is (top + left + 3) / 2.
                (level(above).min(SKIP_LEVEL_CAP) + level(left).min(SKIP_LEVEL_CAP) + 3) >> 1
            }
        } else {
            u8::from(above.iter().any(|&v| v != 0))
                + u8::from(left.iter().any(|&v| v != 0))
                + if plane == 1 {
                    UV_SKIP_OFFSET
                } else {
                    UV_SKIP_OFFSET * u8::from(u_nonzero)
                }
        };
        coeff::Context {
            is_inter: false,
            plane: plane as u8,
            skip,
            dc_sign: match sum.cmp(&0) {
                std::cmp::Ordering::Less => 1,
                std::cmp::Ordering::Greater => 2,
                std::cmp::Ordering::Equal => 0,
            },
        }
    }

    /// Store the entropy context of a coded (or skipped: all zero) transform.
    pub fn update_coeff_context(
        &mut self,
        plane: usize,
        (x, y): (usize, usize),
        tx: usize,
        coefficients: &[i32],
    ) {
        let level = coefficients
            .iter()
            .map(|c| c.unsigned_abs())
            .sum::<u32>()
            .min(MAX_CONTEXT_LEVEL) as u8;
        let value = level
            + match coefficients[0].cmp(&0) {
                std::cmp::Ordering::Less => DC_NEGATIVE,
                std::cmp::Ordering::Greater => DC_POSITIVE,
                std::cmp::Ordering::Equal => 0,
            };
        let units = tx / CONTEXT_UNIT;
        let contexts = &mut self.coefficients[plane];
        contexts.above[x / CONTEXT_UNIT..x / CONTEXT_UNIT + units].fill(value);
        contexts.left[y / CONTEXT_UNIT..y / CONTEXT_UNIT + units].fill(value);
    }

    /// Snapshot of the coefficient contexts a block at `(x, y)` of `size`
    /// may change, for rate trials.
    pub fn save_coeff_contexts(&self, x: usize, y: usize, size: usize) -> SavedContexts {
        SavedContexts {
            planes: std::array::from_fn(|plane| {
                let (px, py, side) = plane_area(plane, x, y, size);
                let contexts = &self.coefficients[plane];
                (
                    contexts.above[px..px + side].to_vec(),
                    contexts.left[py..py + side].to_vec(),
                )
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
            contexts.above[px..px + side].copy_from_slice(above);
            contexts.left[py..py + side].copy_from_slice(left);
        }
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

/// Coefficient contexts saved around one block.
#[derive(Debug, Clone)]
pub(crate) struct SavedContexts {
    planes: [(Vec<u8>, Vec<u8>); 3],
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
