//! Inter blocks predicted from one reference: their mode info syntax (AV1
//! §5.11.23 `inter_block_mode_info`, §5.11.25 `read_ref_frames`, §5.11.26
//! modes and `drl_mode`, §5.11.26 `assign_mv`, §5.11.28
//! `read_interintra_mode`, §5.11.27 `read_motion_mode`, §5.11.30
//! interpolation filters) and the warp model of locally warped blocks
//! (§7.10.4 `find_warp_samples`, §7.11.3.8).
//!
//! Neighbour scans (overlappable neighbours, warp samples, filter
//! contexts) follow libaom `av1/common/obmc.h`, `mvref_common.c`
//! (`av1_findSamples`, `av1_selectSamples`) and `pred_common.c`
//! (BSD-2-Clause, see `THIRD_PARTY.md`).
use super::super::block_info::Neighbours;
use super::super::block_size::BlockSize;
use super::super::frame_header::{INTERP_SWITCHABLE, TOTAL_REFS, WarpType};
use super::super::motion::{INTRA_FRAME, InterMode, MotionCell, NONE_FRAME};
use super::super::mv_stack::{MvBlock, MvStack, find_mv_stack};
use super::{BlockPos, FrameDecoder, MI_SIZE};
use crate::backend::Av1Mv;
use crate::decoder_range::SymbolReader;
use crate::mvcoding::MvPrecision;
use nc_common::decode::DecodeError;
use nc_dsp::av1_mc::filter::{Av1Filter, Av1Filters};
use nc_dsp::av1_mc::mask::{AV1_WEDGE_SIZES, AV1_WEDGE_TYPES, Av1InterIntraMode};
use nc_dsp::av1_mc::warp::{Av1Shear, Av1WarpSample, av1_setup_shear, av1_warp_estimation};

/// Reference names (§6.10.24).
const LAST_FRAME: i8 = 1;
const LAST2_FRAME: i8 = 2;
const LAST3_FRAME: i8 = 3;
const GOLDEN_FRAME: i8 = 4;
const BWDREF_FRAME: i8 = 5;
const ALTREF2_FRAME: i8 = 6;
const ALTREF_FRAME: i8 = 7;
/// `single_ref_p1` .. `single_ref_p6` as indices of the CDF row.
const SINGLE_REF_P1: usize = 0;
const SINGLE_REF_P2: usize = 1;
const SINGLE_REF_P3: usize = 2;
const SINGLE_REF_P4: usize = 3;
const SINGLE_REF_P5: usize = 4;
const SINGLE_REF_P6: usize = 5;
/// `interp_filter` symbols (`SWITCHABLE_FILTERS`), also the "no filter"
/// neighbour type of the filter context.
const SWITCHABLE_FILTERS: usize = 3;
/// Filter context offset of the horizontal filter
/// (`INTER_FILTER_DIR_OFFSET`).
const INTER_FILTER_DIR_OFFSET: usize = 2 * (SWITCHABLE_FILTERS + 1);
/// `interintra_mode` and `motion_mode` symbols.
const INTERINTRA_MODES: usize = 4;
const MOTION_MODES: usize = 3;
/// `MiSize` range that may use inter-intra (`BLOCK_8X8` ..= `BLOCK_32X32`
/// in size order, which leaves out 8x32 and 32x8).
const INTERINTRA_SIZES: std::ops::RangeInclusive<usize> = 3..=9;
/// `LEAST_SQUARES_SAMPLES_MAX`: warp samples kept.
const LEAST_SQUARES_SAMPLES_MAX: usize = 8;
/// Sample selection threshold range (`av1_selectSamples`), in 1/8 samples.
const SAMPLE_THRESHOLD: (usize, usize) = (16, 112);
/// Eighths per sample.
const SUBPEL_PER_SAMPLE: i32 = 8;
/// `max_neighbor_obmc` by `Mi_Width_Log2` (or height): OBMC neighbours
/// used per edge.
pub(super) const MAX_NEIGHBOR_OBMC: [usize; 6] = [0, 1, 2, 3, 4, 4];
/// Largest neighbour step of the OBMC scan (`BLOCK_64X64`), 4x4 units.
pub(super) const OBMC_MAX_STEP: usize = 16;
/// Smallest side of blocks that may use OBMC and warped motion
/// (`is_motion_variation_allowed_bsize`), 4x4 units.
const MOTION_VARIATION_MIN_MI: usize = 2;

/// A local warp model that passed the shear test (§7.11.3.6).
#[derive(Debug, Clone, Copy)]
pub(super) struct WarpModel {
    pub params: [i32; 6],
    pub shear: Av1Shear,
}

/// `motion_mode` (§6.10.26).
#[derive(Debug, Clone, Copy)]
pub(super) enum MotionMode {
    Simple,
    Obmc,
    /// `WARPED_CAUSAL`; `None` when the fitted model is unusable
    /// (`LocalValid` 0), which predicts by translation.
    Warped(Option<WarpModel>),
}

/// Inter-intra prediction of a block (`interintra`).
#[derive(Debug, Clone, Copy)]
pub(super) struct InterIntra {
    pub mode: Av1InterIntraMode,
    /// `wedge_interintra`: the wedge index, or `None` for a smooth mask.
    pub wedge: Option<usize>,
}

/// The mode info of a single-reference inter block.
#[derive(Debug, Clone, Copy)]
pub(super) struct InterModes {
    /// `RefFrame[0]`, and `RefFrame[1]` (`INTRA_FRAME` for inter-intra).
    pub refs: [i8; 2],
    pub mode: InterMode,
    pub mv: Av1Mv,
    pub filters: Av1Filters,
    pub motion: MotionMode,
    pub interintra: Option<InterIntra>,
}

impl InterModes {
    /// The block as the motion store records it.
    pub(super) fn cell(&self, size: BlockSize) -> MotionCell {
        MotionCell::inter(
            size,
            self.refs,
            self.mode,
            [self.mv, Av1Mv::ZERO],
            self.filters,
        )
    }
}

/// The frame-level inter tools the block layer follows.
#[derive(Debug, Clone, Copy)]
#[allow(clippy::struct_excessive_bools)] // the specification's flags
pub(in super::super) struct InterTools {
    /// `interpolation_filter`: a filter, or [`INTERP_SWITCHABLE`].
    pub interpolation_filter: u8,
    /// `is_motion_mode_switchable`.
    pub switchable_motion_mode: bool,
    pub allow_warped_motion: bool,
    /// `enable_interintra_compound`.
    pub interintra: bool,
    /// `enable_dual_filter`.
    pub dual_filter: bool,
    /// `use_ref_frame_mvs`: temporal MV candidates.
    pub use_ref_frame_mvs: bool,
    /// Order-hint distance from the frame to each reference.
    pub ref_offsets: [i32; TOTAL_REFS],
    /// The references whose vectors the frame keeps for later frames
    /// (§7.19), when the sequence uses temporal vectors.
    pub saved_sides: Option<[bool; TOTAL_REFS]>,
}

/// Whether `size` may use wedge masks (`av1_is_wedge_used`).
pub(super) fn wedge_used(size: BlockSize) -> bool {
    AV1_WEDGE_SIZES.contains(&(size.width(), size.height()))
}

impl FrameDecoder<'_> {
    /// `inter_block_mode_info()` of a single-reference block.
    pub(super) fn inter_modes(
        &mut self,
        r: &mut SymbolReader<'_>,
        block: BlockPos,
        near: Neighbours,
    ) -> Result<InterModes, DecodeError> {
        let reference = self.read_single_reference(r, near)?;
        let top_right = (
            block.mi_row as isize - 1,
            (block.mi_col + block.size.width_mi()) as isize,
        );
        let stack = find_mv_stack(
            &self.maps.motion,
            self.field,
            &self.mv_frame,
            MvBlock {
                mi_col: block.mi_col,
                mi_row: block.mi_row,
                size: block.size,
                refs: [reference, NONE_FRAME],
                top_right_decoded: self.decoded.luma_decoded(top_right.0, top_right.1),
            },
        );
        let (mv, mode) = self.inter_mode(r, &stack)?;
        let interintra = self.read_interintra(r, block.size)?;
        let refs = if interintra.is_some() {
            [reference, INTRA_FRAME]
        } else {
            [reference, NONE_FRAME]
        };
        let mut modes = InterModes {
            refs,
            mode,
            mv,
            filters: Av1Filters::both(Av1Filter::Regular),
            motion: MotionMode::Simple,
            interintra,
        };
        if interintra.is_none() {
            modes.motion = self.read_motion_mode(r, block, &modes)?;
        }
        modes.filters = self.read_interp_filters(r, block, &modes)?;
        Ok(modes)
    }

    /// `read_ref_frames()` of a single-reference block (§5.11.25).
    fn read_single_reference(
        &mut self,
        r: &mut SymbolReader<'_>,
        near: Neighbours,
    ) -> Result<i8, DecodeError> {
        let counts = near.reference_counts();
        let cdfs = &mut self.cdfs.single_ref;
        let mut bit = |p: usize, r: &mut SymbolReader<'_>| {
            r.boolean(&mut cdfs[counts.single_ref_context(p)][p])
        };
        Ok(if bit(SINGLE_REF_P1, r)? {
            if bit(SINGLE_REF_P2, r)? {
                ALTREF_FRAME
            } else if bit(SINGLE_REF_P6, r)? {
                ALTREF2_FRAME
            } else {
                BWDREF_FRAME
            }
        } else if bit(SINGLE_REF_P3, r)? {
            if bit(SINGLE_REF_P5, r)? {
                GOLDEN_FRAME
            } else {
                LAST3_FRAME
            }
        } else if bit(SINGLE_REF_P4, r)? {
            LAST2_FRAME
        } else {
            LAST_FRAME
        })
    }

    /// The precision of coded vector differences.
    fn mv_precision(&self) -> MvPrecision {
        if self.header.force_integer_mv {
            MvPrecision::Integer
        } else if self.header.allow_high_precision_mv {
            MvPrecision::Eighth
        } else {
            MvPrecision::Quarter
        }
    }

    /// The inter mode, `drl_mode` and vector (§5.11.26).
    fn inter_mode(
        &mut self,
        r: &mut SymbolReader<'_>,
        stack: &MvStack,
    ) -> Result<(Av1Mv, InterMode), DecodeError> {
        if !r.boolean(&mut self.cdfs.new_mv[stack.new_mv_context()])? {
            let index = self.drl_index(r, stack, 0)?;
            let precision = self.mv_precision();
            let mv = self.cdfs.mv.read(r, stack.vector(index, 0), precision)?;
            return Ok((mv, InterMode::NewMv));
        }
        if !r.boolean(&mut self.cdfs.zero_mv[stack.zero_mv_context()])? {
            return Ok((stack.global(0), InterMode::GlobalMv));
        }
        if !r.boolean(&mut self.cdfs.ref_mv[stack.ref_mv_context()])? {
            return Ok((stack.vector(0, 0), InterMode::NearestMv));
        }
        let index = self.drl_index(r, stack, 1)?;
        Ok((stack.vector(index, 0), InterMode::NearMv))
    }

    /// `RefMvIdx` from the `drl_mode` run starting at list position `first`
    /// (0 for `NEWMV`, 1 for `NEARMV`; §5.11.26 `read_drl_mode`).
    fn drl_index(
        &mut self,
        r: &mut SymbolReader<'_>,
        stack: &MvStack,
        first: usize,
    ) -> Result<usize, DecodeError> {
        let mut index = first;
        for position in first..first + 2 {
            if stack.count > position + 1 {
                if !r.boolean(&mut self.cdfs.drl[stack.drl_context(position)])? {
                    break;
                }
                index = position + 1;
            }
        }
        Ok(index)
    }

    /// `interintra`, its mode and wedge (§5.11.28), where the sequence
    /// and block size allow it.
    fn read_interintra(
        &mut self,
        r: &mut SymbolReader<'_>,
        size: BlockSize,
    ) -> Result<Option<InterIntra>, DecodeError> {
        if !self.inter_tools.interintra || !INTERINTRA_SIZES.contains(&size.index()) {
            return Ok(None);
        }
        let group = size.size_group();
        if !r.boolean(&mut self.cdfs.interintra[group])? {
            return Ok(None);
        }
        let mode = match r.symbol(&mut self.cdfs.interintra_mode[group], INTERINTRA_MODES)? {
            0 => Av1InterIntraMode::Dc,
            1 => Av1InterIntraMode::Vertical,
            2 => Av1InterIntraMode::Horizontal,
            _ => Av1InterIntraMode::Smooth,
        };
        let index = size.index();
        let wedge = if wedge_used(size) && r.boolean(&mut self.cdfs.wedge_interintra[index])? {
            Some(r.symbol(&mut self.cdfs.wedge_index[index], AV1_WEDGE_TYPES)?)
        } else {
            None
        };
        Ok(Some(InterIntra { mode, wedge }))
    }

    /// `read_motion_mode()` (§5.11.27, libaom `motion_mode_allowed`), with
    /// the warp model of a locally warped block.
    fn read_motion_mode(
        &mut self,
        r: &mut SymbolReader<'_>,
        block: BlockPos,
        modes: &InterModes,
    ) -> Result<MotionMode, DecodeError> {
        if !self.inter_tools.switchable_motion_mode
            || block.size.width_mi().min(block.size.height_mi()) < MOTION_VARIATION_MIN_MI
            || self.global_warp_block(block.size, modes)
            || !self.has_overlappable_neighbour(block)
        {
            return Ok(MotionMode::Simple);
        }
        let index = block.size.index();
        let samples = self.warp_samples(block, modes.refs[0]);
        let warp_allowed = samples.len >= 1 && self.inter_tools.allow_warped_motion;
        if !warp_allowed || self.header.force_integer_mv {
            let obmc = r.boolean(&mut self.cdfs.obmc[index])?;
            return Ok(if obmc {
                MotionMode::Obmc
            } else {
                MotionMode::Simple
            });
        }
        Ok(
            match r.symbol(&mut self.cdfs.motion_mode[index], MOTION_MODES)? {
                0 => MotionMode::Simple,
                1 => MotionMode::Obmc,
                _ => MotionMode::Warped(warp_model(samples.as_slice(), block, modes.mv)),
            },
        )
    }

    /// A `GLOBALMV` block of at least 8x8 whose reference has a
    /// non-translational global model (libaom `is_global_mv_block`), outside
    /// integer-vector frames: it is warped by that model.
    pub(super) fn global_warp_block(&self, size: BlockSize, modes: &InterModes) -> bool {
        !self.header.force_integer_mv && self.global_warp_mode(size, modes)
    }

    /// `is_global_mv_block` of the block's first reference.
    fn global_warp_mode(&self, size: BlockSize, modes: &InterModes) -> bool {
        let kind = self.header.global_motion[modes.refs[0] as usize].kind;
        modes.mode.is_global()
            && kind > WarpType::Translation
            && size.width_mi().min(size.height_mi()) >= MOTION_VARIATION_MIN_MI
    }

    /// Whether an inter block borders an inter block above or to the left
    /// (libaom `av1_count_overlappable_neighbors`).
    fn has_overlappable_neighbour(&self, block: BlockPos) -> bool {
        let mut found = false;
        self.overlappable_above(block, usize::MAX, |_, _, _| found = true);
        if !found {
            self.overlappable_left(block, usize::MAX, |_, _, _| found = true);
        }
        found
    }

    /// Visit up to `limit` inter blocks along the row above `block` (libaom
    /// `foreach_overlappable_nb_above`): `visit(offset, units, cell)` with
    /// the neighbour's column offset and overlap width in 4x4 units. Pairs
    /// of 4-wide blocks count as one, represented by the right one.
    pub(super) fn overlappable_above(
        &self,
        block: BlockPos,
        limit: usize,
        mut visit: impl FnMut(usize, usize, &MotionCell),
    ) {
        if block.mi_row == 0 {
            return;
        }
        let grid = &self.maps.motion;
        let end = (block.mi_col + block.size.width_mi()).min(self.header.width / MI_SIZE);
        let mut count = 0;
        let mut col = block.mi_col;
        while col < end && count < limit {
            let mut cell = grid.at(block.mi_row - 1, col);
            let mut step = cell.width_mi().min(OBMC_MAX_STEP);
            if step == 1 {
                col &= !1;
                cell = grid.at(block.mi_row - 1, col + 1);
                step = 2;
            }
            if cell.is_inter() {
                count += 1;
                visit(col - block.mi_col, block.size.width_mi().min(step), cell);
            }
            col += step;
        }
    }

    /// [`Self::overlappable_above`] down the column left of `block`.
    pub(super) fn overlappable_left(
        &self,
        block: BlockPos,
        limit: usize,
        mut visit: impl FnMut(usize, usize, &MotionCell),
    ) {
        if block.mi_col == 0 {
            return;
        }
        let grid = &self.maps.motion;
        let end = (block.mi_row + block.size.height_mi()).min(self.header.height / MI_SIZE);
        let mut count = 0;
        let mut row = block.mi_row;
        while row < end && count < limit {
            let mut cell = grid.at(row, block.mi_col - 1);
            let mut step = cell.height_mi().min(OBMC_MAX_STEP);
            if step == 1 {
                row &= !1;
                cell = grid.at(row + 1, block.mi_col - 1);
                step = 2;
            }
            if cell.is_inter() {
                count += 1;
                visit(row - block.mi_row, block.size.height_mi().min(step), cell);
            }
            row += step;
        }
    }

    /// The neighbours predicted from `reference` alone that a locally
    /// warped block fits its model to (libaom `av1_findSamples`), for
    /// blocks that may use warped motion.
    fn warp_samples(&self, block: BlockPos, reference: i8) -> WarpSamples {
        let mut samples = WarpSamples::default();
        let (w4, h4) = block.units();
        let grid = &self.maps.motion;
        let (mi_cols, mi_rows) = (self.header.width / MI_SIZE, self.header.height / MI_SIZE);
        let matches = |cell: &MotionCell| cell.refs == [reference, NONE_FRAME];
        let mut push = |cell: &MotionCell, (row, col): (isize, isize), (sign_r, sign_c)| {
            if matches(cell) {
                samples.push(sample(cell, (row, col), (sign_r, sign_c)));
            }
        };
        let (mut do_top_left, mut do_top_right) = (true, true);
        if block.mi_row > 0 {
            let first = grid.at(block.mi_row - 1, block.mi_col);
            let width = first.width_mi();
            if w4 <= width {
                let col_offset = -((block.mi_col % width) as isize);
                do_top_left &= col_offset == 0;
                do_top_right &= col_offset + width as isize <= w4 as isize;
                push(first, (0, col_offset), (-1, 1));
            } else {
                let mut i = 0;
                while i < w4.min(mi_cols - block.mi_col) {
                    let cell = grid.at(block.mi_row - 1, block.mi_col + i);
                    push(cell, (0, i as isize), (-1, 1));
                    i += cell.width_mi();
                }
            }
        }
        if block.mi_col > 0 {
            let first = grid.at(block.mi_row, block.mi_col - 1);
            let height = first.height_mi();
            if h4 <= height {
                let row_offset = -((block.mi_row % height) as isize);
                do_top_left &= row_offset == 0;
                push(first, (row_offset, 0), (1, -1));
            } else {
                let mut i = 0;
                while i < h4.min(mi_rows - block.mi_row) {
                    let cell = grid.at(block.mi_row + i, block.mi_col - 1);
                    push(cell, (i as isize, 0), (1, -1));
                    i += cell.height_mi();
                }
            }
        }
        if do_top_left && block.mi_row > 0 && block.mi_col > 0 {
            let cell = grid.at(block.mi_row - 1, block.mi_col - 1);
            push(cell, (0, 0), (-1, -1));
        }
        let right = block.mi_col + w4;
        let top_right_decoded = self
            .decoded
            .luma_decoded(block.mi_row as isize - 1, right as isize);
        if do_top_right
            && w4.max(h4) <= OBMC_MAX_STEP
            && top_right_decoded
            && right < mi_cols
            && block.mi_row > 0
        {
            let cell = grid.at(block.mi_row - 1, right);
            push(cell, (0, w4 as isize), (-1, 1));
        }
        samples
    }

    /// `read_interp_filter` (§5.11.30, libaom `read_mb_interp_filter`).
    fn read_interp_filters(
        &mut self,
        r: &mut SymbolReader<'_>,
        block: BlockPos,
        modes: &InterModes,
    ) -> Result<Av1Filters, DecodeError> {
        let frame = self.inter_tools.interpolation_filter;
        // Warped blocks need no filter (`av1_is_interp_needed`): locally
        // warped ones, and global ones (libaom's `is_nontrans_global_motion`
        // also counts identity models as non-translational).
        let kind = self.header.global_motion[modes.refs[0] as usize].kind;
        let global = modes.mode.is_global()
            && block.size.width_mi().min(block.size.height_mi()) >= MOTION_VARIATION_MIN_MI
            && kind != WarpType::Translation;
        let no_filter = global || matches!(modes.motion, MotionMode::Warped(_));
        if frame != INTERP_SWITCHABLE {
            return Ok(Av1Filters::both(Av1Filter::ALL[usize::from(frame)]));
        }
        if no_filter {
            return Ok(Av1Filters::both(Av1Filter::Regular));
        }
        let mut read = [Av1Filter::Regular; 2];
        for (dir, filter) in read.iter_mut().enumerate() {
            let ctx = self.filter_context(block, modes.refs[0], dir);
            let symbol = r.symbol(&mut self.cdfs.interp_filter[ctx], SWITCHABLE_FILTERS)?;
            *filter = Av1Filter::ALL[symbol];
            if !self.inter_tools.dual_filter {
                break;
            }
        }
        if !self.inter_tools.dual_filter {
            read[1] = read[0];
        }
        Ok(Av1Filters {
            x: read[1],
            y: read[0],
        })
    }

    /// The `interp_filter[dir]` context (§8.3.2, libaom
    /// `av1_get_pred_context_switchable_interp`): the neighbours' filters
    /// in that direction where they use the block's reference.
    fn filter_context(&self, block: BlockPos, reference: i8, dir: usize) -> usize {
        let grid = &self.maps.motion;
        let kind = |cell: &MotionCell| {
            if cell.refs.contains(&reference) {
                let filters = cell.filters();
                (if dir == 0 { filters.y } else { filters.x }) as usize
            } else {
                SWITCHABLE_FILTERS
            }
        };
        let left = if block.mi_col > 0 {
            kind(grid.at(block.mi_row, block.mi_col - 1))
        } else {
            SWITCHABLE_FILTERS
        };
        let above = if block.mi_row > 0 {
            kind(grid.at(block.mi_row - 1, block.mi_col))
        } else {
            SWITCHABLE_FILTERS
        };
        let neighbours = if left == above || above == SWITCHABLE_FILTERS {
            left
        } else if left == SWITCHABLE_FILTERS {
            above
        } else {
            SWITCHABLE_FILTERS
        };
        dir * INTER_FILTER_DIR_OFFSET + neighbours
    }
}

/// Up to [`LEAST_SQUARES_SAMPLES_MAX`] warp samples (`NumSamples`).
#[derive(Debug, Default)]
struct WarpSamples {
    samples: [Av1WarpSample; LEAST_SQUARES_SAMPLES_MAX],
    len: usize,
}

impl WarpSamples {
    /// Add a sample unless the list is full.
    fn push(&mut self, sample: Av1WarpSample) {
        if self.len < LEAST_SQUARES_SAMPLES_MAX {
            self.samples[self.len] = sample;
            self.len += 1;
        }
    }
    fn as_slice(&self) -> &[Av1WarpSample] {
        &self.samples[..self.len]
    }
}

/// One warp sample from neighbour `cell` at 4x4 offset (`row`, `col`)
/// from the block (libaom `record_samples`): the neighbour's centre and
/// where its vector moves it, in 1/8 samples.
fn sample(
    cell: &MotionCell,
    (row, col): (isize, isize),
    (sign_r, sign_c): (isize, isize),
) -> Av1WarpSample {
    let half_w = (cell.width_mi() * MI_SIZE / 2) as isize;
    let half_h = (cell.height_mi() * MI_SIZE / 2) as isize;
    let x = (col * MI_SIZE as isize + sign_c * half_w - 1) as i32 * SUBPEL_PER_SAMPLE;
    let y = (row * MI_SIZE as isize + sign_r * half_h - 1) as i32 * SUBPEL_PER_SAMPLE;
    let mv = cell.mv[0];
    Av1WarpSample {
        source: (x, y),
        destination: (x + i32::from(mv.col), y + i32::from(mv.row)),
    }
}

/// The local warp model of a `WARPED_CAUSAL` block with vector `mv`
/// (§7.11.3.8): samples whose motion differs much from the block's are
/// dropped first (libaom `av1_selectSamples`, keeping at least one).
fn warp_model(samples: &[Av1WarpSample], block: BlockPos, mv: Av1Mv) -> Option<WarpModel> {
    let (w, h) = (block.size.width(), block.size.height());
    let threshold = w.max(h).clamp(SAMPLE_THRESHOLD.0, SAMPLE_THRESHOLD.1) as i32;
    let mut kept = WarpSamples::default();
    for s in samples {
        let dx = s.destination.0 - s.source.0 - i32::from(mv.col);
        let dy = s.destination.1 - s.source.1 - i32::from(mv.row);
        if samples.len() == 1 || dx.abs() + dy.abs() <= threshold {
            kept.push(*s);
        }
    }
    if kept.len == 0 {
        kept.push(samples[0]);
    }
    let params = av1_warp_estimation(
        kept.as_slice(),
        (i32::from(mv.row), i32::from(mv.col)),
        (
            (block.mi_col * MI_SIZE) as u32,
            (block.mi_row * MI_SIZE) as u32,
        ),
        (w as u32, h as u32),
    )?;
    let shear = av1_setup_shear(&params)?;
    Some(WarpModel { params, shear })
}
