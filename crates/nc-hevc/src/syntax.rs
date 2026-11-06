//! Entropy coding of a picture's slice data from recorded decisions.
//!
//! The backend decides and reconstructs every CU during the engine's
//! partition walk, but writes nothing yet: SAO parameters (HEVC §7.3.8.3)
//! come first in each CTU and depend on the deblocked picture, which only
//! exists once every CU is reconstructed. So the walk records its decisions
//! as [`Item`]s, and [`write_slice_data`] codes them, with the SAO syntax in
//! place, after the in-loop filters have run.
//!
//! Context selection reads the finished [`Grid`]; neighbour availability
//! follows z-scan order, so it sees exactly the CUs a decoder has decoded.

use nc_common::BitWriter;
use nc_encoder::{Block, Mv};

use crate::cabac::CabacWriter;
use crate::contexts::{Contexts, SliceKind};
use crate::grid::Grid;
use crate::headers::{LOG2_CTB, LOG2_MAX_TB, LOG2_MIN_CB, SIGN_DATA_HIDING};
use crate::mvpred::MAX_MERGE_CANDIDATES;
use crate::residual::write_residual;
use crate::sao::{self, PictureSao};
use crate::scan::Scans;

/// `mpm_idx` truncated-rice binarisation of 1 (cMax 2): bins "10". With
/// every neighbour DC, inter or unavailable (all of which count as DC), the
/// candidate list is {Planar, DC, Angular 26} (HEVC §8.4.2), so DC is entry 1.
const MPM_IDX_DC_BINS: (u32, u32) = (0b10, 2);
/// `intra_chroma_pred_mode` 4 (DM: chroma follows luma) is the single bin 0.
const CHROMA_PRED_MODE_DM_BIN: bool = false;
/// Exp-Golomb order of `abs_mvd_minus2` (§9.3.3.x, EG1).
pub const MVD_EG_ORDER: u32 = 1;

/// One plane's quantised residual for a transform block.
#[derive(Debug)]
pub struct PlaneResidual {
    /// log2 of the transform side.
    pub log2: u8,
    /// Levels, row-major (empty when not coded).
    pub levels: Vec<i32>,
    /// Any level is non-zero (`cbf`).
    pub coded: bool,
}

/// The three residual blocks of one transform unit.
#[derive(Debug)]
pub struct TransformUnit {
    /// Luma position of the unit.
    pub x: usize,
    /// Luma position of the unit.
    pub y: usize,
    /// log2 of the luma side.
    pub log2: u8,
    /// Luma residual.
    pub luma: PlaneResidual,
    /// Cb residual.
    pub cb: PlaneResidual,
    /// Cr residual.
    pub cr: PlaneResidual,
}

impl TransformUnit {
    /// Any of the three blocks has coefficients.
    #[must_use]
    pub fn coded(&self) -> bool {
        self.luma.coded || self.cb.coded || self.cr.coded
    }
}

/// How a CU is coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CuKind {
    /// Intra DC.
    Intra,
    /// `cu_skip_flag`: merge candidate `merge_idx`, no residual.
    Skip {
        /// Merge candidate index.
        merge_idx: usize,
    },
    /// Merge candidate `merge_idx` with a residual.
    Merge {
        /// Merge candidate index.
        merge_idx: usize,
    },
    /// AMVP: `mv` coded as a difference to AMVP candidate `mvp_idx` (`pred`).
    Amvp {
        /// The vector.
        mv: Mv,
        /// The predictor it is coded against.
        pred: Mv,
        /// `mvp_l0_flag`.
        mvp_idx: usize,
    },
}

/// One recorded CU.
#[derive(Debug)]
pub struct CuRecord {
    /// The CU.
    pub block: Block,
    /// Its coding mode.
    pub kind: CuKind,
    /// Its transform units in coding order.
    pub tus: Vec<TransformUnit>,
}

/// One element of the slice data, in coding order.
#[derive(Debug)]
pub enum Item {
    /// Start of the CTU with top-left luma sample `(x, y)`.
    Ctu {
        /// Luma position.
        x: usize,
        /// Luma position.
        y: usize,
    },
    /// A partition decision of the coding quadtree.
    Split {
        /// The node.
        node: Block,
        /// Split into four.
        split: bool,
    },
    /// A coding unit.
    Cu(CuRecord),
}

/// Write `slice_segment_data()` for `items` and return its bits, including
/// the trailing bits. `sao` holds the SAO parameters when SAO is on.
#[must_use]
pub fn write_slice_data(
    items: &[Item],
    slice: SliceKind,
    qp: i32,
    grid: &Grid,
    scans: &Scans,
    sao: Option<&PictureSao>,
) -> BitWriter {
    let mut w = CabacWriter::new();
    // Contexts are initialised at the start of every slice (§9.3.2.2).
    let mut ctx = Contexts::for_slice(slice, qp);
    let mut first_ctu = true;
    for item in items {
        match item {
            Item::Ctu { x, y } => {
                if !first_ctu {
                    // end_of_slice_segment_flag of the previous CTU.
                    w.encode_terminate(false);
                }
                first_ctu = false;
                if let Some(sao) = sao {
                    sao::write(&mut w, &mut ctx, sao, x >> LOG2_CTB, y >> LOG2_CTB);
                }
            }
            Item::Split { node, split } => {
                if split_flag_present(grid, node) {
                    let ctx_inc = split_ctx_inc(grid, node);
                    w.encode_bin(&mut ctx.split_cu_flag[ctx_inc], *split);
                }
            }
            Item::Cu(cu) => write_cu(&mut w, &mut ctx, grid, scans, slice, cu),
        }
    }
    // end_of_slice_segment_flag = 1, then rbsp_slice_segment_trailing_bits().
    w.encode_terminate(true);
    let mut data = w.finish();
    data.trailing_bits();
    data
}

/// `split_cu_flag` is present only for nodes inside the picture and above
/// the minimum size (§7.3.8.4); otherwise it is inferred.
#[must_use]
pub fn split_flag_present(grid: &Grid, node: &Block) -> bool {
    node.log2_size > LOG2_MIN_CB as u8 && node.is_inside(grid.width(), grid.height())
}

/// `ctxInc` of `split_cu_flag` (§9.3.4.2.2): one for each available left /
/// above neighbour that is deeper than `node`.
#[must_use]
pub fn split_ctx_inc(grid: &Grid, node: &Block) -> usize {
    let depth = LOG2_CTB as u8 - node.log2_size;
    let deeper = |xn: isize, yn: isize| {
        grid.available(node.x, node.y, xn, yn)
            .is_some_and(|c| c.depth > depth)
    };
    let (x, y) = (node.x as isize, node.y as isize);
    usize::from(deeper(x - 1, y)) + usize::from(deeper(x, y - 1))
}

/// `ctxInc` of `cu_skip_flag` (§9.3.4.2.2): skipped available neighbours.
fn skip_ctx_inc(grid: &Grid, block: &Block) -> usize {
    let skipped = |xn: isize, yn: isize| {
        grid.available(block.x, block.y, xn, yn)
            .is_some_and(|c| c.skip)
    };
    let (x, y) = (block.x as isize, block.y as isize);
    usize::from(skipped(x - 1, y)) + usize::from(skipped(x, y - 1))
}

/// `coding_unit()` (§7.3.8.5) with a single 2Nx2N prediction unit.
fn write_cu(
    w: &mut CabacWriter,
    ctx: &mut Contexts,
    grid: &Grid,
    scans: &Scans,
    slice: SliceKind,
    cu: &CuRecord,
) {
    let block = &cu.block;
    if slice == SliceKind::Predicted {
        let skip = matches!(cu.kind, CuKind::Skip { .. });
        w.encode_bin(&mut ctx.cu_skip_flag[skip_ctx_inc(grid, block)], skip);
    }
    match cu.kind {
        CuKind::Skip { merge_idx } => write_merge_idx(w, ctx, merge_idx),
        CuKind::Intra => {
            if slice == SliceKind::Predicted {
                w.encode_bin(&mut ctx.pred_mode_flag, true); // MODE_INTRA
            }
            if block.log2_size == LOG2_MIN_CB as u8 {
                w.encode_bin(&mut ctx.part_mode, true); // PART_2Nx2N
            }
            w.encode_bin(&mut ctx.prev_intra_luma_pred_flag, true);
            w.encode_bypass(MPM_IDX_DC_BINS.0, MPM_IDX_DC_BINS.1);
            w.encode_bin(&mut ctx.intra_chroma_pred_mode, CHROMA_PRED_MODE_DM_BIN);
            write_transform_tree(w, ctx, scans, block, &cu.tus, true);
        }
        CuKind::Merge { merge_idx } => {
            w.encode_bin(&mut ctx.pred_mode_flag, false); // MODE_INTER
            w.encode_bin(&mut ctx.part_mode, true); // PART_2Nx2N
            w.encode_bin(&mut ctx.merge_flag, true);
            write_merge_idx(w, ctx, merge_idx);
            // rqt_root_cbf is inferred 1 for a merged 2Nx2N CU.
            write_transform_tree(w, ctx, scans, block, &cu.tus, false);
        }
        CuKind::Amvp { mv, pred, mvp_idx } => {
            w.encode_bin(&mut ctx.pred_mode_flag, false); // MODE_INTER
            w.encode_bin(&mut ctx.part_mode, true); // PART_2Nx2N
            w.encode_bin(&mut ctx.merge_flag, false);
            write_mvd(w, ctx, mv, pred);
            w.encode_bin(&mut ctx.mvp_flag, mvp_idx == 1);
            let residual = cu.tus.iter().any(TransformUnit::coded);
            w.encode_bin(&mut ctx.rqt_root_cbf, residual);
            if residual {
                write_transform_tree(w, ctx, scans, block, &cu.tus, false);
            }
        }
    }
}

/// `transform_tree()` (§7.3.8.8) of a CU whose transform units are `tus`:
/// one unit at depth 0, or four 32x32 units at depth 1 for a 64x64 CU (the
/// split is implied by the 32x32 maximum).
fn write_transform_tree(
    w: &mut CabacWriter,
    ctx: &mut Contexts,
    scans: &Scans,
    block: &Block,
    tus: &[TransformUnit],
    intra: bool,
) {
    if let [tu] = tus {
        // Depth 0; chroma flags are present as log2TrafoSize > 2.
        w.encode_bin(&mut ctx.cbf_chroma[0], tu.cb.coded);
        w.encode_bin(&mut ctx.cbf_chroma[0], tu.cr.coded);
        // cbf_luma is inferred 1 for an inter unit without chroma
        // (rqt_root_cbf says something is coded).
        if intra || tu.cb.coded || tu.cr.coded {
            w.encode_bin(&mut ctx.cbf_luma[1], tu.luma.coded);
        } else {
            debug_assert!(tu.luma.coded);
        }
        write_tu_residuals(w, ctx, scans, tu);
        return;
    }
    debug_assert_eq!(block.log2_size, LOG2_MAX_TB as u8 + 1);
    let cb = tus.iter().any(|t| t.cb.coded);
    let cr = tus.iter().any(|t| t.cr.coded);
    w.encode_bin(&mut ctx.cbf_chroma[0], cb);
    w.encode_bin(&mut ctx.cbf_chroma[0], cr);
    for tu in tus {
        if cb {
            w.encode_bin(&mut ctx.cbf_chroma[1], tu.cb.coded);
        }
        if cr {
            w.encode_bin(&mut ctx.cbf_chroma[1], tu.cr.coded);
        }
        // At trafoDepth 1, cbf_luma is always present (ctxInc 0).
        w.encode_bin(&mut ctx.cbf_luma[0], tu.luma.coded);
        write_tu_residuals(w, ctx, scans, tu);
    }
}

/// `transform_unit()` residuals in Y, Cb, Cr order (§7.3.8.10).
fn write_tu_residuals(w: &mut CabacWriter, ctx: &mut Contexts, scans: &Scans, tu: &TransformUnit) {
    for (residual, luma) in [(&tu.luma, true), (&tu.cb, false), (&tu.cr, false)] {
        if residual.coded {
            write_residual(
                w,
                ctx,
                scans.get(residual.log2),
                &residual.levels,
                luma,
                SIGN_DATA_HIDING,
            );
        }
    }
}

/// `merge_idx` (§9.3.3.x): truncated rice with cMax `MaxNumMergeCand − 1`,
/// first bin context coded, the rest bypass.
fn write_merge_idx(w: &mut CabacWriter, ctx: &mut Contexts, idx: usize) {
    if MAX_MERGE_CANDIDATES < 2 {
        return;
    }
    w.encode_bin(&mut ctx.merge_idx, idx > 0);
    let c_max = MAX_MERGE_CANDIDATES - 1;
    let mut bin = 1;
    while bin < c_max && idx >= bin {
        w.encode_bypass(u32::from(idx > bin), 1);
        bin += 1;
    }
}

/// `mvd_coding()` (§7.3.8.9) of `mv − pred`.
fn write_mvd(w: &mut CabacWriter, ctx: &mut Contexts, mv: Mv, pred: Mv) {
    let d = [
        i32::from(mv.x) - i32::from(pred.x),
        i32::from(mv.y) - i32::from(pred.y),
    ];
    for v in d {
        w.encode_bin(&mut ctx.abs_mvd_greater0, v != 0);
    }
    for v in d {
        if v != 0 {
            w.encode_bin(&mut ctx.abs_mvd_greater1, v.abs() > 1);
        }
    }
    for v in d {
        if v != 0 {
            if v.abs() > 1 {
                write_exp_golomb(w, v.unsigned_abs() - 2, MVD_EG_ORDER);
            }
            w.encode_bypass(u32::from(v < 0), 1);
        }
    }
}

/// k-th order Exp-Golomb bypass bins (§9.3.3.3).
fn write_exp_golomb(w: &mut CabacWriter, mut value: u32, mut k: u32) {
    while value >= (1 << k) {
        w.encode_bypass(1, 1);
        value -= 1 << k;
        k += 1;
    }
    w.encode_bypass(0, 1);
    w.encode_bypass(value, k);
}
