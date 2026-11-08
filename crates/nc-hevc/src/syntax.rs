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
use crate::headers::{LOG2_CTB, LOG2_MIN_CB, LOG2_MIN_TB, SIGN_DATA_HIDING};
use crate::mvpred::MAX_MERGE_CANDIDATES;
use crate::predict::{CHROMA_DM, ModeCode};
use crate::residual::write_residual;
use crate::sao::{self, PictureSao};
use crate::scan::{ScanKind, Scans};

/// Bits of `rem_intra_luma_pred_mode` (fixed length, bypass).
const REM_INTRA_MODE_BITS: u32 = 5;
/// Bits of `intra_chroma_pred_mode` 0..=3 after its first bin (bypass).
const CHROMA_PRED_MODE_BITS: u32 = 2;
/// Exp-Golomb order of `abs_mvd_minus2` (§9.3.3.x, EG1).
pub const MVD_EG_ORDER: u32 = 1;

/// One plane's quantised residual for a transform block.
#[derive(Debug, Clone, Copy, Default)]
pub struct PlaneResidual {
    /// log2 of the transform side.
    pub log2: u8,
    /// Coefficient scan order (`scanIdx`).
    pub scan: ScanKind,
    /// Start of the block's row-major levels in the picture's level store
    /// (`side²` entries; meaningful only when coded).
    pub levels: usize,
    /// Any level is non-zero (`cbf`).
    pub coded: bool,
}

impl PlaneResidual {
    /// The block's levels in `store`.
    #[must_use]
    pub fn levels<'a>(&self, store: &'a [i32]) -> &'a [i32] {
        &store[self.levels..self.levels + (1 << (2 * self.log2))]
    }
}

/// The three residual blocks of one transform unit.
#[derive(Debug, Clone, Copy, Default)]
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
    /// Intra, with the luma mode coded as `code`.
    Intra {
        /// The luma mode against the candidate list.
        code: ModeCode,
        /// `intra_chroma_pred_mode` (`predict::CHROMA_DM`: chroma follows
        /// luma).
        chroma: u8,
    },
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

/// Most units: a64x64 CU holds sixteen16x16 transforms.
pub const MAX_TUS: usize = 16;
/// Default TU32 needs at most four inline entries per CU.
const INLINE_TUS: usize = 4;

/// Keep the default record footprint small. Only the optional16x16 maximum
/// with a64x64 CU spills to one contiguous allocation.
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
enum TuStorage {
    Inline([TransformUnit; INLINE_TUS]),
    Overflow(Box<[TransformUnit; MAX_TUS]>),
}

/// The transform units of one CU in coding order. Default TU32 stays inline.
#[derive(Debug)]
pub struct TransformUnits {
    storage: TuStorage,
    len: usize,
}

impl Default for TransformUnits {
    fn default() -> Self {
        Self {
            storage: TuStorage::Inline([TransformUnit::default(); INLINE_TUS]),
            len: 0,
        }
    }
}

impl TransformUnits {
    /// Append a unit, spilling once only when a fifth unit is needed.
    pub fn push(&mut self, tu: TransformUnit) {
        assert!(self.len < MAX_TUS, "too many transform units in one CU");
        if self.len == INLINE_TUS
            && let TuStorage::Inline(inline) = &self.storage
        {
            let mut units = Box::new([TransformUnit::default(); MAX_TUS]);
            units[..INLINE_TUS].copy_from_slice(inline);
            self.storage = TuStorage::Overflow(units);
        }
        match &mut self.storage {
            TuStorage::Inline(units) => units[self.len] = tu,
            TuStorage::Overflow(units) => units[self.len] = tu,
        }
        self.len += 1;
    }

    /// The units, contiguous for both storage forms.
    #[must_use]
    pub fn as_slice(&self) -> &[TransformUnit] {
        match &self.storage {
            TuStorage::Inline(units) => &units[..self.len],
            TuStorage::Overflow(units) => &units[..self.len],
        }
    }
}

/// One recorded CU.
#[derive(Debug)]
pub struct CuRecord {
    /// The CU.
    pub block: Block,
    /// Its coding mode.
    pub kind: CuKind,
    /// Its transform units in coding order.
    pub tus: TransformUnits,
}

/// One element of the slice data, in coding order.
// The CU variant carries its transform units inline; the item list is reused
// from picture to picture, so the wasted space of the small variants costs
// no allocation, while boxing the CU would allocate once per CU.
#[allow(clippy::large_enum_variant)]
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
/// the trailing bits. `sao` holds the SAO parameters and the components they
/// cover when SAO is on.
#[must_use]
pub fn write_slice_data(
    items: &[Item],
    levels: &[i32],
    slice: SliceKind,
    qp: i32,
    grid: &Grid,
    transform: TransformSyntax<'_>,
    sao: Option<(&PictureSao, sao::Components)>,
) -> BitWriter {
    let tables = Tables { transform, levels };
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
                if let Some((sao, components)) = sao {
                    sao::write(
                        &mut w,
                        &mut ctx,
                        sao,
                        components,
                        (x >> LOG2_CTB, y >> LOG2_CTB),
                    );
                }
            }
            Item::Split { node, split } => {
                if split_flag_present(grid, node) {
                    let ctx_inc = split_ctx_inc(grid, node);
                    w.encode_bin(&mut ctx.split_cu_flag[ctx_inc], *split);
                }
            }
            Item::Cu(cu) => write_cu(&mut w, &mut ctx, grid, &tables, slice, cu),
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

/// SPS transform-tree constraints and coefficient scan tables.
pub struct TransformSyntax<'a> {
    /// Normative coefficient scan tables.
    pub scans: &'a Scans,
    /// SPS maximum transform log2.
    pub max_log2: u8,
    /// SPS `max_transform_hierarchy_depth_inter`.
    pub inter_depth: u8,
    /// SPS `max_transform_hierarchy_depth_intra`.
    pub intra_depth: u8,
}

struct Tables<'a> {
    transform: TransformSyntax<'a>,
    /// The picture's level store.
    levels: &'a [i32],
}

fn write_cu(
    w: &mut CabacWriter,
    ctx: &mut Contexts,
    grid: &Grid,
    tables: &Tables<'_>,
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
        CuKind::Intra { code, chroma } => {
            if slice == SliceKind::Predicted {
                w.encode_bin(&mut ctx.pred_mode_flag, true); // MODE_INTRA
            }
            if block.log2_size == LOG2_MIN_CB as u8 {
                w.encode_bin(&mut ctx.part_mode, true); // PART_2Nx2N
            }
            match code {
                ModeCode::Mpm(idx) => {
                    w.encode_bin(&mut ctx.prev_intra_luma_pred_flag, true);
                    // mpm_idx: truncated rice, cMax 2, bypass bins.
                    match idx {
                        0 => w.encode_bypass(0, 1),
                        1 => w.encode_bypass(0b10, 2),
                        _ => w.encode_bypass(0b11, 2),
                    }
                }
                ModeCode::Rem(rem) => {
                    w.encode_bin(&mut ctx.prev_intra_luma_pred_flag, false);
                    w.encode_bypass(u32::from(rem), REM_INTRA_MODE_BITS);
                }
            }
            // intra_chroma_pred_mode: "0" for DM, else "1" and two bypass bits.
            w.encode_bin(&mut ctx.intra_chroma_pred_mode, chroma != CHROMA_DM);
            if chroma != CHROMA_DM {
                w.encode_bypass(u32::from(chroma), CHROMA_PRED_MODE_BITS);
            }
            write_transform_tree(w, ctx, tables, block, cu.tus.as_slice(), true);
        }
        CuKind::Merge { merge_idx } => {
            w.encode_bin(&mut ctx.pred_mode_flag, false); // MODE_INTER
            w.encode_bin(&mut ctx.part_mode, true); // PART_2Nx2N
            w.encode_bin(&mut ctx.merge_flag, true);
            write_merge_idx(w, ctx, merge_idx);
            // rqt_root_cbf is inferred 1 for a merged 2Nx2N CU.
            write_transform_tree(w, ctx, tables, block, cu.tus.as_slice(), false);
        }
        CuKind::Amvp { mv, pred, mvp_idx } => {
            w.encode_bin(&mut ctx.pred_mode_flag, false); // MODE_INTER
            w.encode_bin(&mut ctx.part_mode, true); // PART_2Nx2N
            w.encode_bin(&mut ctx.merge_flag, false);
            write_mvd(w, ctx, mv, pred);
            w.encode_bin(&mut ctx.mvp_flag, mvp_idx == 1);
            let residual = cu.tus.as_slice().iter().any(TransformUnit::coded);
            w.encode_bin(&mut ctx.rqt_root_cbf, residual);
            if residual {
                write_transform_tree(w, ctx, tables, block, cu.tus.as_slice(), false);
            }
        }
    }
}

/// `transform_tree()` with maximum-size implied splits and optional splits.
fn write_transform_tree(
    w: &mut CabacWriter,
    ctx: &mut Contexts,
    tables: &Tables<'_>,
    block: &Block,
    tus: &[TransformUnit],
    intra: bool,
) {
    debug_assert!(!tus.is_empty());
    let optional_depth = if intra {
        tables.transform.intra_depth
    } else {
        tables.transform.inter_depth
    };
    // HEVC derives the minimum TU in this CU from its hierarchy limit,
    // clamped by the SPS minimum/maximum transform sizes.
    let min_log2 = block
        .log2_size
        .saturating_sub(optional_depth)
        .clamp(LOG2_MIN_TB as u8, tables.transform.max_log2);
    write_transform_node(w, ctx, tables, block, tus, intra, 0, min_log2, (true, true));
}

/// Chroma flags aggregate each subtree and gate its children's flags.
#[allow(clippy::too_many_arguments)]
fn write_transform_node(
    w: &mut CabacWriter,
    ctx: &mut Contexts,
    tables: &Tables<'_>,
    node: &Block,
    tus: &[TransformUnit],
    intra: bool,
    depth: usize,
    min_log2: u8,
    parent_chroma: (bool, bool),
) {
    let split = tus.len() != 1 || tus[0].log2 != node.log2_size;
    if node.log2_size <= tables.transform.max_log2 && node.log2_size > min_log2 {
        w.encode_bin(
            &mut ctx.transform_split[usize::from(5 - node.log2_size)],
            split,
        );
    }
    let cb = tus.iter().any(|tu| tu.cb.coded);
    let cr = tus.iter().any(|tu| tu.cr.coded);
    if depth == 0 || parent_chroma.0 {
        w.encode_bin(&mut ctx.cbf_chroma[depth], cb);
    }
    if depth == 0 || parent_chroma.1 {
        w.encode_bin(&mut ctx.cbf_chroma[depth], cr);
    }
    if split {
        let mut remaining = tus;
        for child in node.quadrants() {
            let count = remaining
                .iter()
                .take_while(|tu| {
                    tu.x >= child.x
                        && tu.x < child.x + child.size()
                        && tu.y >= child.y
                        && tu.y < child.y + child.size()
                })
                .count();
            debug_assert!(count > 0);
            let (leaves, rest) = remaining.split_at(count);
            write_transform_node(
                w,
                ctx,
                tables,
                &child,
                leaves,
                intra,
                depth + 1,
                min_log2,
                (cb, cr),
            );
            remaining = rest;
        }
        debug_assert!(remaining.is_empty());
    } else {
        let tu = &tus[0];
        if intra || depth != 0 || cb || cr {
            w.encode_bin(&mut ctx.cbf_luma[usize::from(depth == 0)], tu.luma.coded);
        } else {
            debug_assert!(tu.luma.coded);
        }
        write_tu_residuals(w, ctx, tables, tu);
    }
}

/// `transform_unit()` residuals in Y, Cb, Cr order (§7.3.8.10).
fn write_tu_residuals(
    w: &mut CabacWriter,
    ctx: &mut Contexts,
    tables: &Tables<'_>,
    tu: &TransformUnit,
) {
    for (residual, luma) in [(&tu.luma, true), (&tu.cb, false), (&tu.cr, false)] {
        if residual.coded {
            write_residual(
                w,
                ctx,
                tables.transform.scans.get(residual.log2, residual.scan),
                residual.levels(tables.levels),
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

#[cfg(test)]
mod transform_storage_tests {
    use super::{INLINE_TUS, MAX_TUS, TransformUnit, TransformUnits, TuStorage};

    #[test]
    fn default_capacity_stays_inline_and_overflow_is_contiguous() {
        let mut units = TransformUnits::default();
        for i in 0..INLINE_TUS {
            units.push(TransformUnit {
                x: i,
                ..TransformUnit::default()
            });
        }
        assert!(matches!(&units.storage, TuStorage::Inline(_)));
        units.push(TransformUnit {
            x: INLINE_TUS,
            ..TransformUnit::default()
        });
        assert!(matches!(&units.storage, TuStorage::Overflow(_)));
        let allocation = units.as_slice().as_ptr();
        for i in INLINE_TUS + 1..MAX_TUS {
            units.push(TransformUnit {
                x: i,
                ..TransformUnit::default()
            });
            assert_eq!(units.as_slice().as_ptr(), allocation);
        }
        assert_eq!(units.as_slice().len(), MAX_TUS);
        assert!(units.as_slice().iter().enumerate().all(|(i, tu)| tu.x == i));
        // Adding TU16 support must not inline sixteen entries into every CU.
        assert!(
            std::mem::size_of::<TransformUnits>()
                <= INLINE_TUS * std::mem::size_of::<TransformUnit>()
                    + 3 * std::mem::size_of::<usize>()
        );
    }

    #[test]
    #[should_panic(expected = "too many transform units")]
    fn overflow_is_bounded() {
        let mut units = TransformUnits::default();
        for _ in 0..=MAX_TUS {
            units.push(TransformUnit::default());
        }
    }
}
