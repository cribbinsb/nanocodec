//! The local warp model of a `WARPED_CAUSAL` block: its neighbour samples
//! (AV1 §7.10.4 `find_warp_samples`, libaom `av1_findSamples`), their
//! selection (libaom `av1_selectSamples`) and the least-squares fit
//! (§7.11.3.8, nc-dsp's [`av1_warp_estimation`]) checked by the shear test
//! (§7.11.3.6).
//!
//! The encoder's warp search (`backend/local_warp.rs`) and the decoder
//! (`decoder/tile/inter.rs`) must derive the same model from the same
//! neighbours, so both call this one implementation; each supplies its own
//! mode-info grid through [`WarpCell`] and a cell lookup.

use nc_dsp::mc::av1::warp::{Av1Shear, Av1WarpSample, av1_setup_shear, av1_warp_estimation};

use crate::modeinfo::Av1Mv;

/// `LEAST_SQUARES_SAMPLES_MAX`: warp samples kept.
pub(crate) const LEAST_SQUARES_SAMPLES_MAX: usize = 8;
/// Sample selection threshold range (`av1_selectSamples`), in 1/8 samples.
const SAMPLE_THRESHOLD: (usize, usize) = (16, 112);
/// Eighths per sample.
const SUBPEL_PER_SAMPLE: i32 = 8;
/// Luma samples per 4x4 mode-info unit.
const MI_SIZE: usize = 4;
/// Largest block side, in 4x4 units, whose top-right neighbour is sampled
/// (64: libaom `has_top_right` returns 0 above `BLOCK_64X64`), also the
/// largest step of the overlappable-neighbour scan.
const TOP_RIGHT_MAX_MI: usize = 16;

/// A local warp model that passed the shear test (§7.11.3.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WarpModel {
    pub params: [i32; 6],
    pub shear: Av1Shear,
}

/// Up to [`LEAST_SQUARES_SAMPLES_MAX`] warp samples (`NumSamples`).
#[derive(Debug, Default)]
pub(crate) struct WarpSamples {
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

    /// `NumSamples` is 0.
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(crate) fn as_slice(&self) -> &[Av1WarpSample] {
        &self.samples[..self.len]
    }
}

/// What the sample scan reads of a coded neighbour's mode info.
pub(crate) trait WarpCell {
    /// The neighbour block's width in 4x4 units.
    fn width_mi(&self) -> usize;
    /// The neighbour block's height in 4x4 units.
    fn height_mi(&self) -> usize;
    /// Its (first) motion vector.
    fn first_mv(&self) -> Av1Mv;
    /// Whether it is an inter block.
    fn is_inter(&self) -> bool;
}

/// A block whose warp samples are gathered, and which of its neighbours
/// are coded.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WarpBlock {
    /// Position in 4x4 units.
    pub mi_row: usize,
    pub mi_col: usize,
    /// Size in 4x4 units.
    pub w4: usize,
    pub h4: usize,
    /// The row above and the column to the left are available.
    pub above: bool,
    pub left: bool,
    /// The 4x4 unit above-right of the block is coded and in the tile.
    pub top_right: bool,
    /// The frame's size in 4x4 units.
    pub mi_cols: usize,
    pub mi_rows: usize,
}

/// The neighbours predicted from the block's reference alone (`matches`)
/// that a locally warped block fits its model to (§7.10.4
/// `find_warp_samples`): the blocks along the top and left edges, then the
/// top-left and top-right corners. `cell(row, col)` is the mode info of
/// 4x4 unit (`row`, `col`), read only where `block` says it is coded.
pub(crate) fn find_warp_samples<'g, C: WarpCell + 'g>(
    block: &WarpBlock,
    cell: impl Fn(usize, usize) -> &'g C,
    matches: impl Fn(&C) -> bool,
) -> WarpSamples {
    let mut samples = WarpSamples::default();
    let mut push = |c: &C, at: (isize, isize), signs: (isize, isize)| {
        if matches(c) {
            samples.push(sample(c, at, signs));
        }
    };
    let (w4, h4) = (block.w4, block.h4);
    let (mut do_top_left, mut do_top_right) = (true, true);
    if block.above {
        let first = cell(block.mi_row - 1, block.mi_col);
        let width = first.width_mi();
        if w4 <= width {
            let col_offset = -((block.mi_col % width) as isize);
            do_top_left &= col_offset == 0;
            do_top_right &= col_offset + width as isize <= w4 as isize;
            push(first, (0, col_offset), (-1, 1));
        } else {
            let mut i = 0;
            while i < w4.min(block.mi_cols - block.mi_col) {
                let c = cell(block.mi_row - 1, block.mi_col + i);
                push(c, (0, i as isize), (-1, 1));
                i += c.width_mi();
            }
        }
    }
    if block.left {
        let first = cell(block.mi_row, block.mi_col - 1);
        let height = first.height_mi();
        if h4 <= height {
            let row_offset = -((block.mi_row % height) as isize);
            do_top_left &= row_offset == 0;
            push(first, (row_offset, 0), (1, -1));
        } else {
            let mut i = 0;
            while i < h4.min(block.mi_rows - block.mi_row) {
                let c = cell(block.mi_row + i, block.mi_col - 1);
                push(c, (i as isize, 0), (1, -1));
                i += c.height_mi();
            }
        }
    }
    if do_top_left && block.above && block.left {
        push(cell(block.mi_row - 1, block.mi_col - 1), (0, 0), (-1, -1));
    }
    if do_top_right && w4.max(h4) <= TOP_RIGHT_MAX_MI && block.top_right && block.above {
        push(
            cell(block.mi_row - 1, block.mi_col + w4),
            (0, w4 as isize),
            (-1, 1),
        );
    }
    samples
}

/// Whether an inter block borders `block` above or to the left (libaom
/// `av1_count_overlappable_neighbors` above 0), without which a block codes
/// no `motion_mode` (§5.11.27). The scan steps as the OBMC scan does, so a
/// pair of 4-wide (4-high) neighbours is represented by its second block.
pub(crate) fn has_overlappable_neighbour<'g, C: WarpCell + 'g>(
    block: &WarpBlock,
    cell: impl Fn(usize, usize) -> &'g C,
) -> bool {
    if block.above {
        let end = (block.mi_col + block.w4).min(block.mi_cols);
        let mut col = block.mi_col;
        while col < end {
            let mut c = cell(block.mi_row - 1, col);
            let mut step = c.width_mi().min(TOP_RIGHT_MAX_MI);
            if step == 1 {
                col &= !1;
                c = cell(block.mi_row - 1, col + 1);
                step = 2;
            }
            if c.is_inter() {
                return true;
            }
            col += step;
        }
    }
    if block.left {
        let end = (block.mi_row + block.h4).min(block.mi_rows);
        let mut row = block.mi_row;
        while row < end {
            let mut c = cell(row, block.mi_col - 1);
            let mut step = c.height_mi().min(TOP_RIGHT_MAX_MI);
            if step == 1 {
                row &= !1;
                c = cell(row + 1, block.mi_col - 1);
                step = 2;
            }
            if c.is_inter() {
                return true;
            }
            row += step;
        }
    }
    false
}

/// One warp sample from neighbour `cell` at 4x4 offset (`row`, `col`)
/// from the block (libaom `record_samples`): the neighbour's centre and
/// where its vector moves it, in 1/8 samples.
fn sample<C: WarpCell>(
    cell: &C,
    (row, col): (isize, isize),
    (sign_r, sign_c): (isize, isize),
) -> Av1WarpSample {
    let half_w = (cell.width_mi() * MI_SIZE / 2) as isize;
    let half_h = (cell.height_mi() * MI_SIZE / 2) as isize;
    let x = (col * MI_SIZE as isize + sign_c * half_w - 1) as i32 * SUBPEL_PER_SAMPLE;
    let y = (row * MI_SIZE as isize + sign_r * half_h - 1) as i32 * SUBPEL_PER_SAMPLE;
    let mv = cell.first_mv();
    Av1WarpSample {
        source: (x, y),
        destination: (x + i32::from(mv.col), y + i32::from(mv.row)),
    }
}

/// The local warp model of a `WARPED_CAUSAL` `w`x`h` (luma samples) block
/// at 4x4 unit (`mi_row`, `mi_col`) with vector `mv` (§7.11.3.8), or `None`
/// when it is unusable (`LocalValid` 0, which predicts by translation).
/// Samples whose motion differs much from the block's are dropped first
/// (libaom `av1_selectSamples`, keeping at least one).
pub(crate) fn warp_model(
    samples: &[Av1WarpSample],
    (mi_row, mi_col): (usize, usize),
    (w, h): (usize, usize),
    mv: Av1Mv,
) -> Option<WarpModel> {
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
        kept.push(*samples.first()?);
    }
    let params = av1_warp_estimation(
        kept.as_slice(),
        (i32::from(mv.row), i32::from(mv.col)),
        ((mi_col * MI_SIZE) as u32, (mi_row * MI_SIZE) as u32),
        (w as u32, h as u32),
    )?;
    let shear = av1_setup_shear(&params)?;
    Some(WarpModel { params, shear })
}

impl WarpCell for crate::modeinfo::ModeInfo {
    fn width_mi(&self) -> usize {
        Self::width_mi(self)
    }
    fn height_mi(&self) -> usize {
        Self::height_mi(self)
    }
    fn first_mv(&self) -> Av1Mv {
        self.mv
    }
    fn is_inter(&self) -> bool {
        Self::is_inter(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modeinfo::{BlockMode, InterRefs, ModeInfo};

    /// A grid of 16x16 inter blocks (`LAST_FRAME`) whose vectors follow a
    /// zoom about the origin: `mv = position / 16`, in 1/8 samples.
    fn zoom_grid(mi: usize) -> Vec<ModeInfo> {
        (0..mi * mi)
            .map(|i| {
                let (row, col) = (i / mi, i % mi);
                let (block_row, block_col) = (row / 4 * 4, col / 4 * 4);
                ModeInfo {
                    mode: BlockMode::New,
                    mode_detail: InterRefs::Last.code(),
                    mv: Av1Mv {
                        row: (block_row * 4 * 8 / 16) as i16,
                        col: (block_col * 4 * 8 / 16) as i16,
                    },
                    ..ModeInfo::block(4, 4)
                }
            })
            .collect()
    }

    fn block(mi_row: usize, mi_col: usize) -> WarpBlock {
        WarpBlock {
            mi_row,
            mi_col,
            w4: 4,
            h4: 4,
            above: mi_row > 0,
            left: mi_col > 0,
            top_right: true,
            mi_cols: 16,
            mi_rows: 16,
        }
    }

    #[test]
    fn a_zooming_neighbourhood_fits_a_scaling_model() {
        let grid = zoom_grid(16);
        let at = |row: usize, col: usize| &grid[row * 16 + col];
        let scan = block(8, 8);
        assert!(has_overlappable_neighbour(&scan, at));
        let samples =
            find_warp_samples(&scan, at, |c: &ModeInfo| c.refs() == Some(InterRefs::Last));
        // Above, left, top-left and top-right.
        assert_eq!(samples.as_slice().len(), 4);
        let mv = at(8, 8).mv;
        let model = warp_model(samples.as_slice(), (8, 8), (16, 16), mv).expect("valid fit");
        // Vectors grow by 1/16 of the position: a 1.0625 scale.
        let scale = (1 << 16) + (1 << 16) / 16;
        assert!((model.params[2] - scale).abs() < 256, "{:?}", model.params);
        assert!((model.params[5] - scale).abs() < 256, "{:?}", model.params);
    }

    #[test]
    fn a_block_with_no_coded_neighbour_has_no_samples() {
        let grid = zoom_grid(16);
        let at = |row: usize, col: usize| &grid[row * 16 + col];
        let scan = block(0, 0);
        assert!(!has_overlappable_neighbour(&scan, at));
        assert!(find_warp_samples(&scan, at, |_: &ModeInfo| true).is_empty());
    }
}
