//! An inter block's syntax (dav2d `decode_b`'s inter branch, AVM
//! `read_inter_block_mode_info`): the TIP flag, single or compound
//! references, the mode, adaptive MVD, the joint scale, compound warps,
//! DRL indices, the residual precision and residuals with derived signs,
//! MV refinement, the compound blend and weight, block-adaptive weights,
//! inter-intra, the warp syntax and the interpolation filter.
//!
//! Ported from dav2d commit 237229e `src/decode.c` (`decode_b`,
//! `read_amvd`, `read_mv_residual`, `read_wedge_idx`, `jmvd_scale`) and
//! `src/env.h` (`get_comp_ctx`, `get_snglref_ctx`, `get_compref_ctx`,
//! `get_warp_ctx`, `get_filter_ctx`); BSD-2-Clause, see
//! `docs/licenses/dav2d`.
use super::inter_record::{
    CompoundType, EQUAL_WEIGHT, InterMode, InterRecord, MotionMode, NO_REFERENCE, Reference,
    TIP_FRAME,
};
use super::motion::Mv;
use super::record::BlockRecord;
use super::size::BlockSize;
use super::syntax::{Neighbour, Neighbours};
use super::{Tile, context};
use crate::entropy::Cdf;
use crate::general::cdfs::Cdfs;
use crate::general::frame_header::filter_mode;
use crate::general::sample::Av2Sample;
use nc_common::decode::{DecodeError, Result};
mod compound;
mod motion_vectors;
mod single;

/// The residual precisions (dav2d `mv_prec`, 0..6 for 8, 4, 2, 1, 1/2,
/// 1/4, 1/8 samples): whole samples, and the finest.
const PRECISION_INTEGER: u8 = 3;
const PRECISION_EIGHTH: u8 = 6;
/// Precisions at or above this never derive a residual sign.
const PRECISION_SIGN_DERIVE_MAX: u8 = 5;
/// The frame precision of eighth samples (`mv_precision` 3).
const FRAME_PRECISION_EIGHTH: u8 = 3;
/// The reduced precisions a block may pick instead of the frame's, by
/// whether the frame's is eighth samples (dav2d `mv_prec_tbl`).
const REDUCED_PRECISIONS: [[u8; 3]; 2] = [[3, 1, 0], [4, 3, 1]];
/// A residual's shell classes: `9 + precision` in all, the lower half
/// first; the eighth-sample precision's last two share a symbol.
const SHELL_CLASS_BASE: u32 = 9;
const SHELL_LAST_PAIR_SUM: u32 = 21;
/// The block-adaptive weight kinds: implicit (1), explicit (2, 3).
const BAWP_EXPLICIT: u8 = 2;
/// Bits of the explicit kind's context above the kind.
const BAWP_CONTEXT_SHIFT: u32 = 2;
/// The warp model candidates (index 0..=3).
const WARP_REFERENCES: u8 = 3;
/// WARPMV codes a residual only from the first two candidates.
const WARP_RESIDUAL_MAX_REFERENCE: u8 = 2;
/// Warp delta magnitudes: the first symbol's escape, steps by precision.
const WARP_DELTA_ESCAPE: usize = 7;
const WARP_DELTA_STEP: i8 = 2;
/// Compound weight indices coded (four flags) and their weights in
/// sixteenths, for references on one side or both (dav2d
/// `cwp_weighting_factor`).
const WEIGHT_FLAGS: usize = 4;
const WEIGHTS: [[i8; 5]; 2] = [[8, 12, 4, 10, 6], [8, 12, 4, 20, -4]];
/// TIP blocks' global weights (dav2d `dav2d_tip_wts`).
pub(super) const TIP_WEIGHTS: [i8; 8] = [8, 12, 16, 18, 20, 4, 6, -4];
/// Blocks whose larger side is at most this many units may use wedges.
const WEDGE_MAX_UNITS: u32 = 16;
/// The switchable filters (regular, smooth, sharp): a context neighbour
/// without one counts as this.
const SWITCHABLE_FILTERS: u8 = 3;
/// Filter contexts of compound blocks follow the single ones'.
const COMPOUND_FILTER_CONTEXT: usize = 4;
/// The wedge index of each (angle, distance) code; -1 is not used
/// (dav2d `wedge_angle_dist2idx`).
const WEDGE_INDICES: [[i8; 4]; 20] = [
    [-1, 0, 1, 2],
    [3, 4, 5, 6],
    [7, 8, 9, 10],
    [11, 12, 13, 14],
    [15, 16, 17, 18],
    [-1, 19, 20, 21],
    [22, 23, 24, 25],
    [26, 27, 28, 29],
    [30, 31, 32, 33],
    [34, 35, 36, 37],
    [-1, 38, 39, 40],
    [-1, 41, 42, 43],
    [-1, 44, 45, 46],
    [-1, 47, 48, 49],
    [-1, 50, 51, 52],
    [-1, 53, 54, 55],
    [-1, 56, 57, 58],
    [-1, 59, 60, 61],
    [-1, 62, 63, 64],
    [-1, 65, 66, 67],
];
/// Angles per wedge quadrant.
const WEDGE_QUADRANT_ANGLES: usize = 5;
/// Angle codes whose distances start at 1: outside 1..=9, and 5.
const WEDGE_CENTRED_ANGLES: std::ops::RangeInclusive<usize> = 1..=9;
const WEDGE_UNCENTRED_ANGLE: usize = 5;

/// What the model-selection code of a residual's shell needs: the offset
/// and component-split families (AVM's `nmvc` for inter vectors, `ndvc`
/// for block copies).
pub(super) struct ShellModels {
    pub offset_low: fn(&mut Cdfs, usize) -> &mut Cdf<2>,
    pub offset_class2: fn(&mut Cdfs) -> &mut Cdf<2>,
    pub offset_high: fn(&mut Cdfs, usize) -> &mut Cdf<2>,
    pub column_greater: fn(&mut Cdfs, usize) -> &mut Cdf<2>,
    pub column_index: fn(&mut Cdfs, usize) -> &mut Cdf<2>,
}

impl<T: Av2Sample> Tile<'_, '_, T> {
    /// Read an inter block's syntax (everything up to its transform
    /// partition).
    #[allow(clippy::too_many_lines, reason = "dav2d decode_b's inter branch")]
    pub(super) fn inter_syntax(
        &mut self,
        depth: usize,
        record: &BlockRecord,
        neighbours: Neighbours,
    ) -> Result<(InterRecord, u8)> {
        let size = record
            .luma
            .ok_or(DecodeError::Malformed("AV2 inter block without luma"))?;
        let (bw4, bh4) = size.units();
        let mut inter = InterRecord {
            references: [0, NO_REFERENCE],
            mode: InterMode::Near,
            drl: [0; 2],
            residual: [Mv::default(); 2],
            precision: [0; 2],
            amvd: false,
            motion_mode: MotionMode::Translation,
            warp_reference: 0,
            warp_with_residual: false,
            warp_delta: [0; 4],
            warp_inter_intra: false,
            inter_intra_mode: 0,
            wedge_index: -1,
            wedge_sign: false,
            mask_sign: false,
            compound: CompoundType::None,
            weight: EQUAL_WEIGHT,
            refine_mv: 0,
            bawp: [0; 2],
            filter: filter_mode::REGULAR,
        };
        let tip = self.tip_flag(depth, record, neighbours)?;
        let compound = if record.skip_mode {
            true
        } else if !tip
            && !self.segment_forces_global()
            && self.frame.reference_select
            && bw4 * bh4 >= 4
        {
            let context = self.compound_context(neighbours);
            self.bool(|m| &mut m.comp[context])?
        } else {
            false
        };
        // dav2d `mvprec_def`: 1 the frame's precision, 2 a reduced one.
        let mut precision_context = 1;
        let has_filter = if record.skip_mode {
            self.skip_mode_syntax(depth, &mut inter, neighbours)?;
            false
        } else if compound {
            self.compound_syntax(depth, size, &mut inter, neighbours, &mut precision_context)?
        } else {
            self.single_syntax(
                depth,
                record,
                tip,
                &mut inter,
                neighbours,
                &mut precision_context,
            )?
        };
        inter.filter = self.interp_filter(depth, (size, record.skip_mode), &inter, has_filter)?;
        Ok((inter, precision_context))
    }

    /// `is_tip`: whether the block predicts from the TIP frame.
    fn tip_flag(
        &mut self,
        depth: usize,
        record: &BlockRecord,
        neighbours: Neighbours,
    ) -> Result<bool> {
        let size = record.luma.unwrap_or(BlockSize::B4x4);
        let (bw4, bh4) = size.units();
        if record.skip_mode || self.frame.tip.mode == 0 || !record.shared_tree || bw4.min(bh4) < 2 {
            return Ok(false);
        }
        let context = (0..neighbours.count)
            .filter(|&n| self.neighbour_motion(neighbours.at[n])[0] == TIP_FRAME)
            .count();
        let tip = self.bool(|m| &mut m.tip[context])?;
        let range = self.reader.range();
        trace!(
            self,
            depth,
            "Post-tip[ctx={context},{}]: r={range}",
            u8::from(tip)
        );
        Ok(tip)
    }

    /// A context neighbour's references (none where absent).
    fn neighbour_motion(&self, neighbour: Option<Neighbour>) -> [Reference; 2] {
        neighbour.map_or([NO_REFERENCE; 2], |neighbour| {
            [
                self.neighbour_value(neighbour, |edge| &edge.reference[0]) as i8,
                self.neighbour_value(neighbour, |edge| &edge.reference[1]) as i8,
            ]
        })
    }

    /// The compound flag's context (dav2d `get_comp_ctx`, with intra's
    /// direction -1 counting as true where dav2d tests it as a truth
    /// value).
    fn compound_context(&self, neighbours: Neighbours) -> usize {
        let refs = &self.references;
        let side = |n: usize| {
            let neighbour = neighbours.at[n].expect("a counted neighbour");
            let references = self.neighbour_motion(Some(neighbour));
            let intrabc = self.neighbour_value(neighbour, |edge| &edge.intrabc) != 0;
            (references, intrabc)
        };
        let one_sided = |(references, intrabc): ([Reference; 2], bool)| {
            usize::from(!intrabc && refs.direction(references[0]) != 0)
        };
        match neighbours.count {
            2 => {
                let (a, b) = (side(0), side(1));
                match (a.0[1] == NO_REFERENCE, b.0[1] == NO_REFERENCE) {
                    (true, true) => {
                        usize::from((refs.direction(a.0[0]) == 1) ^ (refs.direction(b.0[0]) == 1))
                    }
                    (true, false) => 2 + one_sided(a),
                    (false, true) => 2 + one_sided(b),
                    (false, false) => 4,
                }
            }
            1 => {
                let a = side(0);
                if a.0[1] == NO_REFERENCE {
                    usize::from(!a.1 && refs.direction(a.0[0]) == 1)
                } else {
                    3
                }
            }
            _ => 1,
        }
    }

    /// The counts of each reference (and intra, index 0; TIP, index 8)
    /// among the context neighbours, as the reference flags' contexts
    /// read them.
    fn reference_counts(&self, neighbours: Neighbours) -> ([i32; 9], i32) {
        let mut counts = [0; 9];
        for &at in neighbours.at.iter().take(neighbours.count) {
            for reference in self.neighbour_motion(at) {
                counts[(i32::from(reference) + 1) as usize] += 1;
            }
        }
        let remaining = neighbours.count as i32 * 2 - counts[0] - counts[8];
        (counts, remaining)
    }

    /// A skip-mode block: its DRL index, references (a neighbour's pair,
    /// else the frame's) and the averaged compound.
    fn skip_mode_syntax(
        &mut self,
        depth: usize,
        inter: &mut InterRecord,
        neighbours: Neighbours,
    ) -> Result<()> {
        let max_drl_bits = self.frame.max_drl_bits;
        let mut drl = 0;
        let mut context = 0;
        while drl < max_drl_bits && self.bool(|m| &mut m.skip_mode_drl[context])? {
            drl += 1;
            context += usize::from(context < 2);
        }
        inter.drl[0] = drl;
        let range = self.reader.range();
        trace!(self, depth, "Post-drl[{drl},{drl}]: r={range}");
        inter.references = self.references.skip_mode;
        for &at in neighbours.at.iter().take(neighbours.count) {
            let motion = self.neighbour_motion(at);
            if motion[0] == TIP_FRAME {
                let [a, b] = self.frame.tip.references.map(|r| r as Reference);
                inter.references = [a.min(b), a.max(b)];
                break;
            } else if motion[1] != NO_REFERENCE {
                inter.references = motion;
                break;
            } else if motion[0] != NO_REFERENCE {
                break;
            }
        }
        inter.compound = CompoundType::Average;
        inter.mode = InterMode::NearNear;
        Ok(())
    }

    /// Whether the block's top or left neighbours (at the far and near
    /// units) predict from `reference` (dav2d `decode_b`'s `match_refs`,
    /// with the superblock-top cache, AVM #1091).
    fn neighbours_use(&self, size: BlockSize, reference: Reference) -> bool {
        let (bw4, bh4) = size.units();
        let b = self.bounds;
        let left = context::left_index(self.row);
        let column = self.column as usize;
        let matches = |edge: &context::Edge, index: usize| {
            edge.reference[0][index] as i8 == reference
                || edge.reference[1][index] as i8 == reference
        };
        let cached = |index: usize| {
            self.above_cache.reference[0][index] as i8 == reference
                || self.above_cache.reference[1][index] as i8 == reference
        };
        let at_superblock_top = self.row & (self.geometry.superblock_units - 1) == 0;
        let offset = column & (context::LEFT_UNITS - 1);
        matches(&self.contexts.left, left)
            || (self.row + bh4 <= b.row_end
                && matches(&self.contexts.left, left + bh4 as usize - 1))
            || if at_superblock_top {
                cached(offset & !1)
                    || (((self.column + bw4 - 2) & !1) < b.column_end
                        && cached((offset + bw4 as usize - 2) & !1))
            } else {
                matches(&self.contexts.above, column)
                    || (self.column + bw4 <= b.column_end
                        && matches(&self.contexts.above, column + bw4 as usize - 1))
            }
    }

    /// The motion modes of the spatial neighbours (translation where
    /// absent).
    fn neighbour_motion_modes(&self, size: BlockSize) -> [u8; 2] {
        self.spatial_neighbours(size).map(|neighbour| {
            neighbour.map_or(MotionMode::Translation as u8, |neighbour| {
                self.neighbour_value(neighbour, |edge| &edge.motion_mode)
            })
        })
    }
}
