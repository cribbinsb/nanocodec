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
use nc_encoder::{Block, CodedGroups, Mv};

use crate::cabac::{BinSink, CabacWriter};
use crate::contexts::{Contexts, INTER_PRED_IDC_LAST, SliceKind};
use crate::grid::Grid;
use crate::headers::{LOG2_CTB, LOG2_MIN_CB, LOG2_MIN_TB, SIGN_DATA_HIDING};
use crate::predict::{CHROMA_DM, ModeCode};
use crate::quant_group::QuantGroup;
use crate::rate::{BinCosts, BitEstimator};
use crate::residual::write_residual;
use crate::sao::{self, PictureSao};
use crate::scan::{ScanKind, Scans};

/// `cu_qp_delta_abs` prefix: truncated unary bins before the Exp-Golomb
/// suffix (§9.3.3.10).
const QP_DELTA_PREFIX: u32 = 5;
/// Exp-Golomb order of the `cu_qp_delta_abs` suffix.
const QP_DELTA_EG_ORDER: u32 = 0;
/// Bits of `rem_intra_luma_pred_mode` (fixed length, bypass).
const REM_INTRA_MODE_BITS: u32 = 5;
/// Bits of `intra_chroma_pred_mode` 0..=3 after its first bin (bypass).
const CHROMA_PRED_MODE_BITS: u32 = 2;
/// Exp-Golomb order of `abs_mvd_minus2` (§9.3.3.3, EG1).
pub const MVD_EG_ORDER: u32 = 1;

/// One plane's quantised residual for a transform block.
#[derive(Debug, Clone, Copy, Default)]
pub struct PlaneResidual {
    /// log2 of the transform side.
    pub log2: u8,
    /// Coefficient scan order (`scanIdx`).
    pub scan: ScanKind,
    /// The block's entry in the picture's [`LevelStore`] (meaningful only
    /// when coded).
    pub levels: u32,
    /// Any level is non-zero (`cbf`).
    pub coded: bool,
}

impl PlaneResidual {
    /// The block's levels in `store`, with its coded sub-blocks (as
    /// [`crate::residual::write_residual`] takes them).
    #[must_use]
    pub fn coded_levels(self, store: &LevelStore) -> (&[i16], CodedGroups) {
        store.get(self.levels, self.log2)
    }
}

/// The levels of every coded transform block of a picture, appended in
/// coding order, each with its coded sub-blocks (found once, when the
/// levels are final). Stored as `i16` (every HEVC level fits): the store is
/// written per coded block and read back by the slice writer a frame's
/// coding later, so its size is memory traffic. Cleared per picture, so
/// there is no per-block allocation; a block's entry stays out of
/// [`PlaneResidual`], which transform units copy around.
#[derive(Debug, Default)]
pub struct LevelStore {
    levels: Vec<i16>,
    /// Where each block's levels start, and its coded sub-blocks.
    blocks: Vec<(u32, CodedGroups)>,
}

impl LevelStore {
    /// Forget every block (a new picture).
    pub fn clear(&mut self) {
        self.levels.clear();
        self.blocks.clear();
    }

    /// The store's (levels, blocks) lengths, for undoing a coding trial.
    #[must_use]
    pub fn mark(&self) -> (usize, usize) {
        (self.levels.len(), self.blocks.len())
    }

    /// Forget the blocks pushed after `mark` (an undone coding trial).
    pub fn truncate(&mut self, (levels, blocks): (usize, usize)) {
        self.levels.truncate(levels);
        self.blocks.truncate(blocks);
    }

    /// Note in `tail` the blocks pushed after `mark`, for
    /// [`Self::restore_after`].
    pub fn save_after(&self, (levels, blocks): (usize, usize), tail: &mut LevelTail) {
        tail.levels.clear();
        tail.levels.extend_from_slice(&self.levels[levels..]);
        tail.blocks.clear();
        tail.blocks.extend_from_slice(&self.blocks[blocks..]);
    }

    /// Forget the blocks pushed after `mark` and push `tail`'s instead (a
    /// kept coding trial put back): its entries were taken at the same
    /// mark, so they point at the same places.
    pub fn restore_after(&mut self, mark: (usize, usize), tail: &LevelTail) {
        self.truncate(mark);
        self.levels.extend_from_slice(&tail.levels);
        self.blocks.extend_from_slice(&tail.blocks);
    }

    /// Append a coded block's row-major `levels` and its coded
    /// `sub_blocks`; returns the block's entry.
    pub fn push(&mut self, levels: &[i16], sub_blocks: CodedGroups) -> u32 {
        let start = u32::try_from(self.levels.len()).expect("level store under 4 Gi entries");
        let entry = u32::try_from(self.blocks.len()).expect("under 4 Gi coded blocks");
        self.levels.extend_from_slice(levels);
        self.blocks.push((start, sub_blocks));
        entry
    }

    /// The levels and coded sub-blocks of the `2^log2`-square block at
    /// `entry`.
    #[must_use]
    pub fn get(&self, entry: u32, log2: u8) -> (&[i16], CodedGroups) {
        let (start, sub_blocks) = self.blocks[entry as usize];
        let start = start as usize;
        (&self.levels[start..start + (1 << (2 * log2))], sub_blocks)
    }
}

/// The blocks a coding trial pushed onto a [`LevelStore`] after a mark
/// (`LevelStore::save_after`).
#[derive(Debug, Default)]
pub struct LevelTail {
    levels: Vec<i16>,
    blocks: Vec<(u32, CodedGroups)>,
}

impl LevelTail {
    /// Forget the noted blocks.
    pub fn clear(&mut self) {
        self.levels.clear();
        self.blocks.clear();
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

/// The luma intra modes of an intra CU, coded against each prediction
/// unit's candidate list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntraLuma {
    /// `PART_2Nx2N`: one mode.
    Whole(ModeCode),
    /// `PART_NxN` (8x8 CUs only, §7.3.8.5): one mode per 4x4 prediction
    /// unit, z order. `IntraSplitFlag` forces the first transform split.
    Quarters([ModeCode; 4]),
}

impl IntraLuma {
    /// The codes in syntax order.
    #[must_use]
    pub fn codes(&self) -> &[ModeCode] {
        match self {
            Self::Whole(code) => std::slice::from_ref(code),
            Self::Quarters(codes) => codes,
        }
    }

    /// `IntraSplitFlag`.
    #[must_use]
    pub fn split(self) -> bool {
        matches!(self, Self::Quarters(_))
    }
}

/// `prediction_unit()` of an inter CU (§7.3.8.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitMotion {
    /// `merge_flag` 1.
    Merge {
        /// Merge candidate index.
        merge_idx: usize,
    },
    /// `merge_flag` 0: the lists of [`CuKind::Amvp`].
    Amvp {
        /// List 0.
        l0: AmvpList,
        /// List 1 of a bi-predicted unit (B slices only).
        l1: Option<AmvpList>,
    },
}

/// How a CU is coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CuKind {
    /// Intra, with the luma mode(s) coded as `luma`.
    Intra {
        /// The luma modes against their candidate lists.
        luma: IntraLuma,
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
    /// AMVP: list 0's vector, and in a B slice optionally list 1's
    /// (`PRED_BI`), each coded as a difference to an AMVP candidate.
    Amvp {
        /// List 0.
        l0: AmvpList,
        /// List 1 of a bi-predicted unit (B slices only); `None` codes
        /// `PRED_L0` there.
        l1: Option<AmvpList>,
    },
    /// Two prediction units over one transform tree, the two
    /// [`Item::Unit`]s after the CU's item: within it they would double
    /// every item's size, for few CUs.
    Halves {
        /// `PART_2NxN` (the units stacked); else `PART_Nx2N`.
        stacked: bool,
    },
}

/// One reference list's motion of an AMVP prediction unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AmvpList {
    /// The vector.
    pub mv: Mv,
    /// `ref_idx_lX`, coded only in slices with two references.
    pub ref_idx: Option<u8>,
    /// The predictor it is coded against.
    pub pred: Mv,
    /// `mvp_lX_flag`.
    pub mvp_idx: usize,
}

impl AmvpList {
    /// `ref_idx_lX`, `mvd_coding` and `mvp_lX_flag` (§7.3.8.6).
    fn write<W: CuSink>(&self, w: &mut W, ctx: &mut Contexts) {
        if let Some(ref_idx) = self.ref_idx {
            // ref_idx_lX (§7.3.8.6): truncated rice with cMax
            // `num_ref_idx_lX_active_minus1` = 1, one context-coded bin.
            w.encode_bin(&mut ctx.ref_idx, ref_idx == 1);
        }
        write_mvd(w, ctx, self.mv, self.pred);
        w.encode_bin(&mut ctx.mvp_flag, self.mvp_idx == 1);
    }
}

/// Most units: a 64x64 CU holds sixteen 16x16 transforms, an 8x8 or 16x16
/// CU sixteen 4x4 / 8x8 ones at most at the depths the backend uses.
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

    /// Keep only the first `len` units (a losing coding trial's are
    /// dropped).
    pub fn truncate(&mut self, len: usize) {
        self.len = self.len.min(len);
    }

    /// The units, contiguous for both storage forms.
    #[must_use]
    pub fn as_slice(&self) -> &[TransformUnit] {
        match &self.storage {
            TuStorage::Inline(units) => &units[..self.len],
            TuStorage::Overflow(units) => &units[..self.len],
        }
    }

    /// The units, writable (chroma coded after a luma-decided tree).
    pub fn as_mut_slice(&mut self) -> &mut [TransformUnit] {
        match &mut self.storage {
            TuStorage::Inline(units) => &mut units[..self.len],
            TuStorage::Overflow(units) => &mut units[..self.len],
        }
    }
}

/// A CU's transform units in the picture's unit store: the recorded
/// units live in one per-picture list (as the levels do in the level
/// store), so an item stays small whatever its CU holds.
#[derive(Debug, Clone, Copy, Default)]
pub struct TuRange {
    start: u32,
    len: u32,
}

impl TuRange {
    /// The `len` units from `start` of the store.
    #[must_use]
    pub fn new(start: usize, len: usize) -> Self {
        Self {
            start: u32::try_from(start).expect("unit store under 4 Gi entries"),
            len: u32::try_from(len).expect("at most MAX_TUS units"),
        }
    }

    /// The units in `store`.
    #[must_use]
    pub fn units(self, store: &[TransformUnit]) -> &[TransformUnit] {
        let start = self.start as usize;
        &store[start..start + self.len as usize]
    }
}

/// One recorded CU.
#[derive(Debug, Clone)]
pub struct CuRecord {
    /// The CU.
    pub block: Block,
    /// Its coding mode.
    pub kind: CuKind,
    /// Its transform units in coding order.
    pub tus: TuRange,
}

/// One element of the slice data, in coding order. Items are written per
/// CU and read back by the slice writer at the end of the frame, so their
/// size is memory traffic: the transform units live in their own store.
#[derive(Debug, Clone)]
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
    /// A prediction unit of the [`CuKind::Halves`] before it, in `partIdx`
    /// order.
    Unit(UnitMotion),
}

/// The two [`Item::Unit`]s that `after` a [`CuKind::Halves`] starts with.
fn units_of_halves(after: &[Item]) -> [UnitMotion; 2] {
    match *after {
        [Item::Unit(first), Item::Unit(second), ..] => [first, second],
        _ => unreachable!("a CU of two halves is followed by its units"),
    }
}

/// Write `slice_segment_data()` for `items` and return its bits, including
/// the trailing bits. `sao` holds the SAO parameters and the components they
/// cover when SAO is on. With `block_qp` (`cu_qp_delta_enabled_flag`) each
/// CU's `QpY` is read from `grid` and coded as `cu_qp_delta`.
#[must_use]
pub fn write_slice_data(
    items: &[Item],
    (levels, units): (&LevelStore, &[TransformUnit]),
    slice: SliceKind,
    qp: i32,
    block_qp: bool,
    grid: &Grid,
    transform: TransformSyntax<'_>,
    sao: Option<(&PictureSao, sao::Components)>,
    merge_candidates: usize,
) -> BitWriter {
    let tables = Tables {
        transform,
        levels,
        units,
        merge_candidates,
    };
    let mut w = CabacWriter::new();
    // Contexts are initialised at the start of every slice (§9.3.2.2).
    let mut ctx = Contexts::for_slice(slice, qp);
    let mut group = block_qp.then(|| QuantGroup::new(qp));
    let mut first_ctu = true;
    let mut items = items.iter();
    while let Some(item) = items.next() {
        match item {
            Item::Ctu { x, y } => {
                if let Some(group) = group.as_mut() {
                    group.begin_group();
                }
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
            Item::Cu(cu) => {
                let mut qp = group.as_mut().map(|group| CuQp {
                    group,
                    qp: i32::from(grid.at(cu.block.x, cu.block.y).qp),
                });
                let cu = (cu, items.as_slice());
                write_cu(&mut w, &mut ctx, grid, &tables, slice, cu, &mut qp);
                if let Some(CuQp { group, qp }) = qp {
                    let residual =
                        cu.0.tus
                            .units(tables.units)
                            .iter()
                            .any(TransformUnit::coded);
                    let coded = group.finish_cu(qp, residual);
                    debug_assert_eq!(coded, qp, "recorded QpY disagrees with the deltas");
                }
            }
            // Written with the CU before them.
            Item::Unit(_) => {}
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
    node.log2_size() > LOG2_MIN_CB as u8 && node.is_inside(grid.width(), grid.height())
}

/// `ctxInc` of `split_cu_flag` (§9.3.4.2.2): one for each available left /
/// above neighbour that is deeper than `node`.
#[must_use]
pub fn split_ctx_inc(grid: &Grid, node: &Block) -> usize {
    let depth = LOG2_CTB as u8 - node.log2_size();
    let deeper = |xn: isize, yn: isize| grid.left_or_above(xn, yn).is_some_and(|c| c.depth > depth);
    let (x, y) = (node.x as isize, node.y as isize);
    usize::from(deeper(x - 1, y)) + usize::from(deeper(x, y - 1))
}

/// `ctxInc` of `cu_skip_flag` (§9.3.4.2.2): skipped available neighbours.
fn skip_ctx_inc(grid: &Grid, block: &Block) -> usize {
    let skipped = |xn: isize, yn: isize| grid.left_or_above(xn, yn).is_some_and(|c| c.skip);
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

/// The quantization group of the CU being written and the CU's `QpY`
/// (with `cu_qp_delta_enabled_flag`).
struct CuQp<'g> {
    group: &'g mut QuantGroup,
    qp: i32,
}

struct Tables<'a> {
    transform: TransformSyntax<'a>,
    /// The picture's level store.
    levels: &'a LevelStore,
    /// The picture's transform unit store.
    units: &'a [TransformUnit],
    /// `MaxNumMergeCand` of the slice: `merge_idx`'s cMax + 1.
    merge_candidates: usize,
}

/// Write `coding_unit()` (§7.3.8.5) of `cu`, `after` it the later items.
fn write_cu<W: CuSink>(
    w: &mut W,
    ctx: &mut Contexts,
    grid: &Grid,
    tables: &Tables<'_>,
    slice: SliceKind,
    (cu, after): (&CuRecord, &[Item]),
    qp: &mut Option<CuQp<'_>>,
) {
    let block = &cu.block;
    if slice.is_inter() {
        let skip = matches!(cu.kind, CuKind::Skip { .. });
        w.encode_bin(&mut ctx.cu_skip_flag[skip_ctx_inc(grid, block)], skip);
    }
    match cu.kind {
        CuKind::Skip { merge_idx } => write_merge_idx(w, ctx, merge_idx, tables.merge_candidates),
        CuKind::Intra { luma, chroma } => {
            if slice.is_inter() {
                w.encode_bin(&mut ctx.pred_mode_flag, true); // MODE_INTRA
            }
            if block.log2_size() == LOG2_MIN_CB as u8 {
                // part_mode: 1 for PART_2Nx2N, 0 for PART_NxN.
                w.encode_bin(&mut ctx.part_mode, !luma.split());
            }
            write_intra_luma_modes(w, ctx, luma.codes());
            // intra_chroma_pred_mode: "0" for DM, else "1" and two bypass bits.
            w.encode_bin(&mut ctx.intra_chroma_pred_mode, chroma != CHROMA_DM);
            if chroma != CHROMA_DM {
                w.encode_bypass(u32::from(chroma), CHROMA_PRED_MODE_BITS);
            }
            let tree = TreeKind::Intra {
                split: luma.split(),
            };
            write_transform_tree(w, ctx, tables, block, cu.tus.units(tables.units), tree, qp);
        }
        CuKind::Merge { merge_idx } => {
            w.encode_bin(&mut ctx.pred_mode_flag, false); // MODE_INTER
            w.encode_bin(&mut ctx.part_mode, true); // PART_2Nx2N
            write_merge_unit(w, ctx, tables, merge_idx);
            // rqt_root_cbf is inferred 1 for a merged 2Nx2N CU.
            write_transform_tree(
                w,
                ctx,
                tables,
                block,
                cu.tus.units(tables.units),
                TreeKind::Inter,
                qp,
            );
        }
        CuKind::Amvp { l0, l1 } => {
            w.encode_bin(&mut ctx.pred_mode_flag, false); // MODE_INTER
            w.encode_bin(&mut ctx.part_mode, true); // PART_2Nx2N
            write_amvp_unit(w, ctx, slice, block, (l0, l1));
            write_inter_residual(w, ctx, tables, cu, qp);
        }
        CuKind::Halves { stacked } => {
            write_halves(w, ctx, tables, slice, (cu, stacked, after), qp);
        }
    }
}

/// A [`CuKind::Halves`] after its `cu_skip_flag`, `after` it its units first.
/// Out of line: most CUs are whole.
#[inline(never)]
fn write_halves<W: CuSink>(
    w: &mut W,
    ctx: &mut Contexts,
    tables: &Tables<'_>,
    slice: SliceKind,
    (cu, stacked, after): (&CuRecord, bool, &[Item]),
    qp: &mut Option<CuQp<'_>>,
) {
    w.encode_bin(&mut ctx.pred_mode_flag, false); // MODE_INTER
    // part_mode without asymmetric partitions (Table 9-43): "01" for
    // PART_2NxN, "00" for PART_Nx2N.
    w.encode_bin(&mut ctx.part_mode, false);
    w.encode_bin(&mut ctx.part_mode_direction, stacked);
    for unit in units_of_halves(after) {
        match unit {
            UnitMotion::Merge { merge_idx } => write_merge_unit(w, ctx, tables, merge_idx),
            UnitMotion::Amvp { l0, l1 } => write_amvp_unit(w, ctx, slice, &cu.block, (l0, l1)),
        }
    }
    write_inter_residual(w, ctx, tables, cu, qp);
}

/// `prediction_unit()` (§7.3.8.6) of a merged unit.
#[allow(clippy::inline_always)] // The hot caller is one CU kind of three.
#[inline(always)]
fn write_merge_unit<W: CuSink>(
    w: &mut W,
    ctx: &mut Contexts,
    tables: &Tables<'_>,
    merge_idx: usize,
) {
    w.encode_bin(&mut ctx.merge_flag, true);
    write_merge_idx(w, ctx, merge_idx, tables.merge_candidates);
}

/// `prediction_unit()` (§7.3.8.6) of an AMVP unit of the CU `block`.
#[allow(clippy::inline_always)] // The hot caller is one CU kind of three.
#[inline(always)]
fn write_amvp_unit<W: CuSink>(
    w: &mut W,
    ctx: &mut Contexts,
    slice: SliceKind,
    block: &Block,
    (l0, l1): (AmvpList, Option<AmvpList>),
) {
    w.encode_bin(&mut ctx.merge_flag, false);
    if slice == SliceKind::Bi {
        write_inter_pred_idc(w, ctx, block, l1.is_some());
    }
    l0.write(w, ctx);
    if let Some(l1) = l1 {
        // `mvd_l1_zero_flag` is 0: list 1's difference is coded.
        l1.write(w, ctx);
    }
}

/// `rqt_root_cbf` and, if any unit is coded, the transform tree
/// of an inter CU that is not one merged unit (§7.3.8.5).
#[allow(clippy::inline_always)] // The hot caller is one CU kind of three.
#[inline(always)]
fn write_inter_residual<W: CuSink>(
    w: &mut W,
    ctx: &mut Contexts,
    tables: &Tables<'_>,
    cu: &CuRecord,
    qp: &mut Option<CuQp<'_>>,
) {
    let tus = cu.tus.units(tables.units);
    let residual = tus.iter().any(TransformUnit::coded);
    w.encode_bin(&mut ctx.rqt_root_cbf, residual);
    if residual {
        write_transform_tree(w, ctx, tables, &cu.block, tus, TreeKind::Inter, qp);
    }
}

/// `inter_pred_idc` of a prediction unit of the CU `block` (§9.3.4.2.2,
/// Table 9-41; no unit here is 8x4 or 4x8, which code bin 1 alone): bin 0
/// (context `CtDepth`) is 1 for `PRED_BI`; otherwise bin 1 (the last context)
/// is 0 for `PRED_L0`, the only uni-prediction coded.
fn write_inter_pred_idc<W: CuSink>(w: &mut W, ctx: &mut Contexts, block: &Block, bi: bool) {
    let ct_depth = LOG2_CTB as usize - usize::from(block.log2_size());
    w.encode_bin(&mut ctx.inter_pred_idc[ct_depth], bi);
    if !bi {
        w.encode_bin(&mut ctx.inter_pred_idc[INTER_PRED_IDC_LAST], false);
    }
}

/// Which transform hierarchy limit a CU's tree follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeKind {
    /// `max_transform_hierarchy_depth_inter`.
    Inter,
    /// `max_transform_hierarchy_depth_intra`, plus one level forced by
    /// `IntraSplitFlag` (`split`).
    Intra {
        /// `IntraSplitFlag` (`PART_NxN`).
        split: bool,
    },
}

impl TreeKind {
    /// `MaxTrafoDepth` (§7.4.9.8) given the SPS depths.
    #[must_use]
    pub fn max_depth(self, transform: &TransformSyntax<'_>) -> u8 {
        match self {
            Self::Inter => transform.inter_depth,
            Self::Intra { split } => transform.intra_depth + u8::from(split),
        }
    }

    /// Whether `split_transform_flag` is inferred 1 at depth 0
    /// (`IntraSplitFlag`).
    fn forced_first_split(self) -> bool {
        matches!(self, Self::Intra { split: true })
    }
}

/// The smallest transform log2 a CU of `cu_log2` may split to with
/// `max_depth` levels (`MaxTrafoDepth`), clamped to the SPS sizes.
#[must_use]
pub fn min_transform_log2(cu_log2: u8, max_depth: u8, max_log2: u8) -> u8 {
    cu_log2
        .saturating_sub(max_depth)
        .clamp(LOG2_MIN_TB as u8, max_log2)
}

/// `prev_intra_luma_pred_flag` of every prediction unit, then each unit's
/// `mpm_idx` or `rem_intra_luma_pred_mode` (§7.3.8.5).
fn write_intra_luma_modes<W: CuSink>(w: &mut W, ctx: &mut Contexts, codes: &[ModeCode]) {
    for code in codes {
        w.encode_bin(
            &mut ctx.prev_intra_luma_pred_flag,
            matches!(code, ModeCode::Mpm(_)),
        );
    }
    for code in codes {
        match *code {
            // mpm_idx: truncated rice, cMax 2, bypass bins.
            ModeCode::Mpm(idx) => match idx {
                0 => w.encode_bypass(0, 1),
                1 => w.encode_bypass(0b10, 2),
                _ => w.encode_bypass(0b11, 2),
            },
            ModeCode::Rem(rem) => w.encode_bypass(u32::from(rem), REM_INTRA_MODE_BITS),
        }
    }
}

/// `transform_tree()` (§7.3.8.8) with maximum-size implied splits and
/// optional splits.
fn write_transform_tree<W: CuSink>(
    w: &mut W,
    ctx: &mut Contexts,
    tables: &Tables<'_>,
    block: &Block,
    tus: &[TransformUnit],
    tree: TreeKind,
    qp: &mut Option<CuQp<'_>>,
) {
    debug_assert!(!tus.is_empty());
    let min_log2 = min_transform_log2(
        block.log2_size(),
        tree.max_depth(&tables.transform),
        tables.transform.max_log2,
    );
    let node = TransformNode {
        block: *block,
        depth: 0,
        parent_chroma: (true, true),
    };
    write_transform_node(w, ctx, tables, node, tus, tree, min_log2, qp);
}

/// A node of the transform tree being written.
#[derive(Debug, Clone, Copy)]
struct TransformNode {
    block: Block,
    /// `trafoDepth`.
    depth: usize,
    /// The parent's `cbf_cb` / `cbf_cr`, which gate this node's flags.
    parent_chroma: (bool, bool),
}

/// Whether `split_transform_flag` is coded at `node` (§7.3.8.8): inside
/// the SPS size range, above the CU's smallest transform, and not forced
/// by `IntraSplitFlag`.
#[must_use]
pub fn split_transform_flag_present(
    node_log2: u8,
    depth: usize,
    min_log2: u8,
    max_log2: u8,
    forced_first_split: bool,
) -> bool {
    node_log2 <= max_log2 && node_log2 > min_log2 && !(forced_first_split && depth == 0)
}

/// Chroma flags aggregate each subtree and gate its children's flags. A
/// 4x4 luma block's chroma belongs to its 8x8 parent: no flags of its own
/// (they are the parent's), and the residual follows the fourth block
/// (§7.3.8.8, §7.3.8.10), which is where the backend records it.
fn write_transform_node<W: CuSink>(
    w: &mut W,
    ctx: &mut Contexts,
    tables: &Tables<'_>,
    node: TransformNode,
    tus: &[TransformUnit],
    tree: TreeKind,
    min_log2: u8,
    qp: &mut Option<CuQp<'_>>,
) {
    let TransformNode {
        block,
        depth,
        parent_chroma,
    } = node;
    let split = tus.len() != 1 || tus[0].log2 != block.log2_size();
    if split_transform_flag_present(
        block.log2_size(),
        depth,
        min_log2,
        tables.transform.max_log2,
        tree.forced_first_split(),
    ) {
        w.encode_bin(
            &mut ctx.transform_split[usize::from(5 - block.log2_size())],
            split,
        );
    }
    let (cb, cr) = if block.log2_size() > LOG2_MIN_TB as u8 {
        let cb = tus.iter().any(|tu| tu.cb.coded);
        let cr = tus.iter().any(|tu| tu.cr.coded);
        if depth == 0 || parent_chroma.0 {
            w.encode_bin(&mut ctx.cbf_chroma[depth], cb);
        }
        if depth == 0 || parent_chroma.1 {
            w.encode_bin(&mut ctx.cbf_chroma[depth], cr);
        }
        (cb, cr)
    } else {
        parent_chroma
    };
    if split {
        let mut remaining = tus;
        for child in block.quadrants() {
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
            let child = TransformNode {
                block: child,
                depth: depth + 1,
                parent_chroma: (cb, cr),
            };
            write_transform_node(w, ctx, tables, child, leaves, tree, min_log2, qp);
            remaining = rest;
        }
        debug_assert!(remaining.is_empty());
    } else {
        let tu = &tus[0];
        let intra = matches!(tree, TreeKind::Intra { .. });
        if intra || depth != 0 || cb || cr {
            w.encode_bin(&mut ctx.cbf_luma[usize::from(depth == 0)], tu.luma.coded);
        } else {
            debug_assert!(tu.luma.coded);
        }
        // transform_unit() (§7.3.8.10): the group's delta comes with its
        // first unit that has a coded block (cbfChroma of a 4x4 luma unit
        // is its 8x8 parent's).
        if let Some(CuQp { group, qp }) = qp
            && group.delta_pending()
            && (tu.luma.coded || cb || cr)
        {
            write_cu_qp_delta(w, ctx, group.code_delta(*qp));
        }
        write_tu_residuals(w, ctx, tables, tu);
    }
}

/// `transform_unit()` residuals in Y, Cb, Cr order (§7.3.8.10).
fn write_tu_residuals<W: CuSink>(
    w: &mut W,
    ctx: &mut Contexts,
    tables: &Tables<'_>,
    tu: &TransformUnit,
) {
    for (residual, luma) in [(&tu.luma, true), (&tu.cb, false), (&tu.cr, false)] {
        if residual.coded {
            w.local(|w| {
                write_residual(
                    w,
                    ctx,
                    tables.transform.scans.get(residual.log2, residual.scan),
                    residual.coded_levels(tables.levels),
                    luma,
                    SIGN_DATA_HIDING,
                );
            });
        }
    }
}

/// `cu_qp_delta_abs` (prefix TR cMax 5, first bin context 0, the others
/// context 1; EG0 suffix, §9.3.3.10) and `cu_qp_delta_sign_flag` (§7.3.8.14).
fn write_cu_qp_delta<W: CuSink>(w: &mut W, ctx: &mut Contexts, delta: i32) {
    let magnitude = delta.unsigned_abs();
    for bin in 0..magnitude.min(QP_DELTA_PREFIX) {
        w.encode_bin(&mut ctx.cu_qp_delta_abs[usize::from(bin > 0)], true);
    }
    if magnitude < QP_DELTA_PREFIX {
        w.encode_bin(&mut ctx.cu_qp_delta_abs[usize::from(magnitude > 0)], false);
    } else {
        write_exp_golomb(w, magnitude - QP_DELTA_PREFIX, QP_DELTA_EG_ORDER);
    }
    if delta != 0 {
        w.encode_bypass(u32::from(delta < 0), 1);
    }
}

/// `merge_idx` (§9.3.3.2 TR): truncated rice with cMax `MaxNumMergeCand − 1`,
/// first bin context coded, the rest bypass.
fn write_merge_idx<W: CuSink>(w: &mut W, ctx: &mut Contexts, idx: usize, candidates: usize) {
    if candidates < 2 {
        return;
    }
    w.encode_bin(&mut ctx.merge_idx, idx > 0);
    let c_max = candidates - 1;
    let mut bin = 1;
    while bin < c_max && idx >= bin {
        w.encode_bypass(u32::from(idx > bin), 1);
        bin += 1;
    }
}

/// `mvd_coding()` (§7.3.8.9) of `mv − pred`.
fn write_mvd<W: CuSink>(w: &mut W, ctx: &mut Contexts, mv: Mv, pred: Mv) {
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
fn write_exp_golomb<W: CuSink>(w: &mut W, mut value: u32, mut k: u32) {
    while value >= (1 << k) {
        w.encode_bypass(1, 1);
        value -= 1 << k;
        k += 1;
    }
    w.encode_bypass(0, 1);
    w.encode_bypass(value, k);
}

/// A bin sink the CU writer runs on: the arithmetic coder, or a bit
/// estimate for whole-CU pricing (`backend/cu_trial.rs`).
pub trait CuSink: BinSink {
    /// Run `code` on this sink (the coder keeps its state in a local).
    fn local<R>(&mut self, code: impl FnOnce(&mut Self) -> R) -> R;
}

impl CuSink for CabacWriter {
    fn local<R>(&mut self, code: impl FnOnce(&mut Self) -> R) -> R {
        self.with_local(code)
    }
}

impl CuSink for BitEstimator<'_> {
    fn local<R>(&mut self, code: impl FnOnce(&mut Self) -> R) -> R {
        code(self)
    }
}

/// Estimated bits of CU `cu` (with the items after it) of a `slice` slice
/// written at contexts `ctx` (which adapt), without `cu_qp_delta`: the CU
/// writer run on a [`BitEstimator`].
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn estimate_cu_bits(
    costs: &BinCosts,
    ctx: &mut Contexts,
    grid: &Grid,
    (levels, units): (&LevelStore, &[TransformUnit]),
    transform: TransformSyntax<'_>,
    (merge_candidates, slice): (usize, SliceKind),
    cu: (&CuRecord, &[Item]),
) -> f32 {
    let tables = Tables {
        transform,
        levels,
        units,
        merge_candidates,
    };
    let mut estimate = BitEstimator::new(costs);
    write_cu(&mut estimate, ctx, grid, &tables, slice, cu, &mut None);
    estimate.bits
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
