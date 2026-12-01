//! Mode-info syntax (AV1 §5.11.5 onward): intra and inter modes, `drl_mode`,
//! reference frames, partition symbols, and the contexts and bit costs of each.

use super::{
    ANGLE_DELTA_SYMBOLS, Av1Backend, CFL_MAX_LOG2, MAX_NEAR_INDEX, MIN_BLOCK_LOG2, UV_CFL_PRED,
};
use crate::block_size::BlockSize as MiSize;
use crate::cdf::CdfContext;
use crate::cfl::ChromaFromLuma;
use crate::intra::{
    FILTER_INTRA_MODES, LumaIntra, filter_intra_allowed, filter_intra_size_context,
};
use crate::modeinfo::{Av1Mv, BlockMode, MI_LOG2, ModeInfo};
use crate::mvcoding;
use crate::mvref::{CompoundMvStack, MvStack};
use crate::predict::IntraMode;
use crate::tables::{
    CFL_ALLOWED, CFL_NOT_ALLOWED, INTRA_MODE_CONTEXT, INTRA_MODES, Partition,
    UV_INTRA_MODES_CFL_ALLOWED, UV_INTRA_MODES_CFL_NOT_ALLOWED,
};
use nc_encoder::{Block, PartitionShape};

/// How an inter block's vector is signalled (AV1 `YMode` of inter blocks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InterMode {
    /// List position 0.
    Nearest,
    /// List position 1, 2 or 3 (`RefMvIdx`: 1 + the `drl_mode` run).
    Near(usize),
    /// The global (zero) vector.
    Global,
    /// A coded difference from list position 0, 1 or 2 (`RefMvIdx`: the
    /// `drl_mode` run). The encoder's own choice always predicts from 0.
    New(usize),
}

impl InterMode {
    /// The mode as recorded for later blocks.
    pub(super) fn block_mode(self) -> BlockMode {
        match self {
            Self::Nearest => BlockMode::Nearest,
            Self::Near(_) => BlockMode::Near,
            Self::Global => BlockMode::Global,
            Self::New(_) => BlockMode::New,
        }
    }

    /// Whether this is `NEWMV`.
    fn is_new(self) -> bool {
        matches!(self, Self::New(_))
    }

    /// The list position the mode names or predicts from, and the first
    /// `drl_mode` position: `NEWMV` codes the run from 0, `NEARMV` from 1
    /// (AV1 §5.11.23 `read_drl_mode`). `None` for modes without `drl_mode`.
    fn drl(self) -> Option<(usize, usize)> {
        match self {
            Self::New(index) => Some((index, 0)),
            Self::Near(index) => Some((index, 1)),
            Self::Nearest | Self::Global => None,
        }
    }
}

/// The `drl_mode` symbols coding list position `index` for a mode whose run
/// starts at `first` (AV1 §5.11.23): one symbol per position the stack can
/// still move past, until the run stops at `index`. Each item is the
/// position (for the context) and the symbol.
fn drl_symbols(
    stack: &MvStack,
    (index, first): (usize, usize),
) -> impl Iterator<Item = (usize, bool)> {
    (first..first + DRL_SYMBOLS)
        .filter(move |&position| stack.count > position + 1)
        .take_while(move |&position| position <= index)
        .map(move |position| (position, index > position))
}

/// How a compound inter block's vector pair is signalled (AV1 §5.11.23, §5.11.26
/// `compound_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CompoundInterMode {
    /// `NEAREST_NEARESTMV` (symbol 0): stack position 0 for both lists.
    NearestNearest,
    /// `NEAR_NEARMV` (symbol 1): stack position `1..=3` for both lists.
    NearNear(usize),
    /// `NEAREST_NEWMV` (symbol 2): position 0 for list 0, coded delta from 0 for list 1.
    NearestNew,
    /// `NEW_NEARESTMV` (symbol 3): coded delta from 0 for list 0, position 0 for list 1.
    NewNearest,
    /// `NEAR_NEWMV` (symbol 4): position `1..=3` for list 0, coded delta from that position for list 1.
    NearNew(usize),
    /// `NEW_NEARMV` (symbol 5): coded delta from position `1..=3` for list 0, that position for list 1.
    NewNear(usize),
    /// `GLOBAL_GLOBALMV` (symbol 6): zero vector for both lists.
    GlobalGlobal,
    /// `NEW_NEWMV` (symbol 7): coded delta from position `0..=2` for both lists.
    NewNew(usize),
}

impl CompoundInterMode {
    const fn symbol(self) -> usize {
        match self {
            Self::NearestNearest => 0,
            Self::NearNear(_) => 1,
            Self::NearestNew => 2,
            Self::NewNearest => 3,
            Self::NearNew(_) => 4,
            Self::NewNear(_) => 5,
            Self::GlobalGlobal => 6,
            Self::NewNew(_) => 7,
        }
    }

    pub(super) const fn block_mode(self) -> BlockMode {
        match self {
            Self::NearestNearest => BlockMode::Nearest,
            Self::NearNear(_) => BlockMode::Near,
            Self::GlobalGlobal => BlockMode::Global,
            Self::NearestNew
            | Self::NewNearest
            | Self::NearNew(_)
            | Self::NewNear(_)
            | Self::NewNew(_) => BlockMode::New,
        }
    }

    const fn drl(self) -> Option<(usize, usize)> {
        match self {
            Self::NewNew(index) => Some((index, 0)),
            Self::NearNear(index) | Self::NearNew(index) | Self::NewNear(index) => Some((index, 1)),
            Self::NearestNearest | Self::NearestNew | Self::NewNearest | Self::GlobalGlobal => None,
        }
    }

    const fn new_mv_base(self) -> [Option<usize>; 2] {
        match self {
            Self::NearestNearest | Self::NearNear(_) | Self::GlobalGlobal => [None, None],
            Self::NearestNew => [None, Some(0)],
            Self::NewNearest => [Some(0), None],
            Self::NearNew(index) => [None, Some(index)],
            Self::NewNear(index) => [Some(index), None],
            Self::NewNew(index) => [Some(index), Some(index)],
        }
    }
}

fn drl_symbols_compound(
    stack: &CompoundMvStack,
    (index, first): (usize, usize),
) -> impl Iterator<Item = (usize, bool)> {
    (first..first + DRL_SYMBOLS)
        .filter(move |&position| stack.count > position + 1)
        .take_while(move |&position| position <= index)
        .map(move |position| (position, index > position))
}

/// Most `drl_mode` symbols of one block.
const DRL_SYMBOLS: usize = 2;

impl Av1Backend {
    /// Key-frame mode CDF contexts come from the reconstructed neighbours'
    /// actual luma modes (AV1 `Intra_Mode_Context`).
    pub(super) fn key_mode_context(&self, block: &Block) -> (usize, usize) {
        let (above, left) = self.neighbours(block);
        // Every block of a key frame is intra: the detail byte is the mode.
        let context = |info: Option<ModeInfo>| {
            info.map_or(0, |info| {
                usize::from(INTRA_MODE_CONTEXT[usize::from(info.mode_detail)])
            })
        };
        (context(above), context(left))
    }

    /// How an inter block signals `mv`: the cheapest mode, or a random legal
    /// one in the syntax stress test.
    pub(super) fn choose_inter_mode(&mut self, stack: &MvStack, mv: Av1Mv) -> InterMode {
        match self.random.as_mut() {
            Some(random) => random.inter_mode(stack, mv),
            None => inter_mode_for(stack, mv),
        }
    }

    /// How a compound inter block signals `mvs`: the cheapest mode, or a
    /// random legal one in the syntax stress test.
    pub(super) fn choose_compound_inter_mode(
        &mut self,
        stack: &CompoundMvStack,
        mvs: [Av1Mv; 2],
    ) -> CompoundInterMode {
        match self.random.as_mut() {
            Some(random) => random.compound_mode(stack, mvs),
            None => compound_inter_mode_for(stack, mvs),
        }
    }

    /// Key-frame luma mode, directional angle delta and chroma mode, followed
    /// by `CfL` slopes when selected (AV1 §5.11.7 `intra_frame_mode_info`).
    pub(super) fn write_key_frame_intra_modes(
        &mut self,
        block: &Block,
        mode: LumaIntra,
        cfl: Option<&ChromaFromLuma>,
    ) {
        let (above, left) = self.key_mode_context(block);
        self.writer.write_symbol(
            mode.mode.symbol(),
            &mut self.cdfs.kf_y_mode[above][left],
            INTRA_MODES,
        );
        self.write_angle_and_uv_modes(block, mode, cfl);
    }

    /// `y_mode` and the chroma mode of an intra block in an inter frame
    /// (AV1 §5.11.22 `intra_block_mode_info`). The encoder's own choice is DC
    /// for both.
    pub(super) fn write_intra_modes(
        &mut self,
        block: &Block,
        mode: LumaIntra,
        cfl: Option<&ChromaFromLuma>,
    ) {
        self.writer.write_symbol(
            mode.mode.symbol(),
            &mut self.cdfs.y_mode[size_group(block)],
            INTRA_MODES,
        );
        self.write_angle_and_uv_modes(block, mode, cfl);
    }

    /// `angle_delta_y` for directional luma modes, `uv_mode` (the block's
    /// chroma mode with its angle delta, or `CfL` with its slopes), then
    /// filter intra where the sequence enables it (AV1 §5.11.7: palette is
    /// off, so `filter_intra_mode_info` follows the chroma syntax).
    fn write_angle_and_uv_modes(
        &mut self,
        block: &Block,
        luma: LumaIntra,
        cfl: Option<&ChromaFromLuma>,
    ) {
        if let Some(ctx) = luma.mode.angle_context() {
            self.writer.write_symbol(
                luma.angle_delta_symbol(),
                &mut self.cdfs.angle_delta[ctx],
                ANGLE_DELTA_SYMBOLS,
            );
        }
        let (allowed, nsyms) = uv_mode_alphabet(block);
        let uv = self.scratch.uv_mode;
        self.writer.write_symbol(
            if cfl.is_some() {
                UV_CFL_PRED
            } else {
                uv.mode.symbol()
            },
            &mut self.cdfs.uv_mode[allowed][luma.mode.symbol()],
            nsyms,
        );
        if let Some(ctx) = uv.mode.angle_context().filter(|_| cfl.is_none()) {
            self.writer.write_symbol(
                uv.angle_delta_symbol(),
                &mut self.cdfs.angle_delta[ctx],
                ANGLE_DELTA_SYMBOLS,
            );
        }
        if let Some(cfl) = cfl {
            self.writer
                .write_symbol(cfl.joint_sign(), &mut self.cdfs.cfl_sign, 8);
            for (p, &alpha) in cfl.alpha.iter().enumerate() {
                if alpha != 0 {
                    self.writer.write_symbol(
                        usize::from(alpha.unsigned_abs() - 1),
                        &mut self.cdfs.cfl_alpha[cfl.alpha_context(p)],
                        16,
                    );
                }
            }
        }
        if self.codes_filter_intra(block, luma.mode) {
            let ctx = filter_intra_size_context(block.log2_width, block.log2_height);
            self.writer
                .write_bool(luma.filter.is_some(), &mut self.cdfs.filter_intra[ctx]);
            if let Some(filter) = luma.filter {
                self.writer.write_symbol(
                    filter.symbol(),
                    &mut self.cdfs.filter_intra_mode,
                    FILTER_INTRA_MODES,
                );
            }
        }
    }

    /// The sequence enables filter intra (`av1.keyframe_filter_intra`).
    pub(super) fn filter_intra_enabled(&self) -> bool {
        self.params.keyframe_filter_intra >= 0.5
    }

    /// Whether an intra block with luma `mode` codes `use_filter_intra`.
    pub(super) fn codes_filter_intra(&self, block: &Block, mode: IntraMode) -> bool {
        self.filter_intra_enabled()
            && mode == IntraMode::Dc
            && filter_intra_allowed(block.log2_width, block.log2_height)
    }

    /// `LAST_FRAME` (`secondary_ref = false`) or `LAST2_FRAME`
    /// (`secondary_ref = true`) as a single reference (AV1 §5.11.25
    /// `read_ref_frames`: `single_ref_p1 = 0`, `single_ref_p3 = 0`,
    /// `single_ref_p4 = secondary_ref`).
    pub(super) fn write_ref_frame(
        &mut self,
        above: Option<ModeInfo>,
        left: Option<ModeInfo>,
        secondary_ref: bool,
    ) {
        if self.frame_reference_select() {
            self.writer.write_bool(
                false,
                &mut self.cdfs.comp_mode[comp_mode_context(above, left)],
            );
        }
        let (near_ctx, p4_ctx) = self.single_ref_contexts(above, left);
        self.writer.write_bool(
            false,
            &mut self.cdfs.single_ref[near_ctx][SINGLE_REF_P1_NODE],
        );
        self.writer.write_bool(
            false,
            &mut self.cdfs.single_ref[near_ctx][SINGLE_REF_P3_NODE],
        );
        self.writer.write_bool(
            secondary_ref,
            &mut self.cdfs.single_ref[p4_ctx][SINGLE_REF_P4_NODE],
        );
    }

    /// `(LAST_FRAME, LAST2_FRAME)` as a unidirectional compound reference pair
    /// (AV1 §5.11.25 `read_ref_frames`: `comp_mode = 1`, `comp_ref_type = 0`,
    /// `uni_comp_ref = 0`, `uni_comp_ref_p1 = 0`).
    pub(super) fn write_comp_ref_frame(&mut self, above: Option<ModeInfo>, left: Option<ModeInfo>) {
        let (near_ctx, _, uni_p1_ctx) = ref_count_contexts(above, left);
        self.writer.write_bool(
            true,
            &mut self.cdfs.comp_mode[comp_mode_context(above, left)],
        );
        self.writer.write_bool(
            false,
            &mut self.cdfs.comp_ref_type[comp_ref_type_context(above, left)],
        );
        self.writer
            .write_bool(false, &mut self.cdfs.uni_comp_ref[near_ctx][0]);
        self.writer
            .write_bool(false, &mut self.cdfs.uni_comp_ref[uni_p1_ctx][1]);
    }

    /// The inter mode `mode`, `drl_mode` and vector difference for vector
    /// `mv` (AV1 §5.11.23 `inter_block_mode_info`).
    pub(super) fn write_inter_mode(&mut self, stack: &MvStack, mv: Av1Mv, mode: InterMode) {
        let (w, cdfs) = (&mut self.writer, &mut self.cdfs);
        w.write_bool(!mode.is_new(), &mut cdfs.new_mv[stack.new_mv_context()]);
        if !mode.is_new() {
            w.write_bool(
                mode != InterMode::Global,
                &mut cdfs.zero_mv[stack.zero_mv_context()],
            );
            if mode != InterMode::Global {
                w.write_bool(
                    mode != InterMode::Nearest,
                    &mut cdfs.ref_mv[stack.ref_mv_context()],
                );
            }
        }
        for (position, symbol) in mode
            .drl()
            .into_iter()
            .flat_map(|drl| drl_symbols(stack, drl))
        {
            w.write_bool(symbol, &mut cdfs.drl[stack.drl_context(position)]);
        }
        if let InterMode::New(index) = mode {
            cdfs.mv.write(w, mv, stack.vector(index));
        }
    }

    /// The compound inter mode `mode`, `drl_mode` and vector differences for
    /// `mvs` (AV1 §5.11.23, §5.11.26 `read_compound_mode`, `assign_mv`).
    pub(super) fn write_compound_inter_mode(
        &mut self,
        stack: &CompoundMvStack,
        mvs: [Av1Mv; 2],
        mode: CompoundInterMode,
    ) {
        let (w, cdfs) = (&mut self.writer, &mut self.cdfs);
        w.write_symbol(
            mode.symbol(),
            &mut cdfs.compound_mode[stack.compound_mode_context()],
            8,
        );
        for (position, symbol) in mode
            .drl()
            .into_iter()
            .flat_map(|drl| drl_symbols_compound(stack, drl))
        {
            w.write_bool(symbol, &mut cdfs.drl[stack.drl_context(position)]);
        }
        let bases = mode.new_mv_base();
        for list in 0..2 {
            if let Some(index) = bases[list] {
                let ref_mv = stack.new_base_vector(index)[list];
                cdfs.mv.write(w, mvs[list], ref_mv);
            }
        }
    }

    /// How the `partition` symbol (AV1 §5.11.4) of a square node is coded,
    /// including the reduced forms used where the frame edge cuts the node
    /// (libaom `write_partition`). `partition` must be valid for the node.
    pub(super) fn partition_symbol(&self, node: &Block, partition: Partition) -> PartitionSymbol {
        let size_log2_mi = node.log2_size() - MI_LOG2 as u8;
        let (mi_row, mi_col) = (node.y >> MI_LOG2, node.x >> MI_LOG2);
        let half = 1usize << (size_log2_mi - 1);
        let has_rows = mi_row + half < self.grids.mode_info.mi_rows;
        let has_cols = mi_col + half < self.grids.mode_info.mi_cols;
        // Context: whether the above / left neighbours are smaller than this node.
        // (AV1 §9.3 `partition` ctx: the above block's width, the left's height.)
        let above = mi_row > 0
            && self.grids.mode_info.at(mi_row - 1, mi_col).size_mi.width() < size_log2_mi;
        let left = mi_col > 0
            && self.grids.mode_info.at(mi_row, mi_col - 1).size_mi.height() < size_log2_mi;
        let bsl = usize::from(node.log2_size() - MIN_BLOCK_LOG2);
        let ctx = bsl * 4 + usize::from(left) * 2 + usize::from(above);
        let cdf = &self.cdfs.partition[ctx].icdf;
        match (has_rows, has_cols) {
            (true, true) => PartitionSymbol::Full {
                ctx,
                nsyms: if node.log2_size() == MIN_BLOCK_LOG2 {
                    4
                } else {
                    10
                },
            },
            (false, true) => {
                // Bottom half outside: only HORZ or SPLIT are possible; libaom
                // gathers the "vertical-alike" probabilities for this case.
                debug_assert!(matches!(partition, Partition::Split | Partition::Horz));
                PartitionSymbol::Binary(gather(cdf, &VERT_ALIKE))
            }
            (true, false) => {
                // Right half outside: only VERT or SPLIT are possible.
                debug_assert!(matches!(partition, Partition::Split | Partition::Vert));
                PartitionSymbol::Binary(gather(cdf, &HORZ_ALIKE))
            }
            (false, false) => {
                debug_assert_eq!(partition, Partition::Split, "split is implied");
                PartitionSymbol::Implied
            }
        }
    }

    pub(super) fn write_partition_symbol(&mut self, node: &Block, partition: Partition) {
        match self.partition_symbol(node, partition) {
            PartitionSymbol::Full { ctx, nsyms } => {
                self.writer
                    .write_symbol(partition as usize, &mut self.cdfs.partition[ctx], nsyms);
            }
            PartitionSymbol::Binary(icdf) => {
                self.writer
                    .write_fixed(usize::from(partition == Partition::Split), &icdf, 2);
            }
            PartitionSymbol::Implied => {}
        }
    }
}

/// How one `partition` symbol is coded.
pub(super) enum PartitionSymbol {
    /// The full partition alphabet, with partition CDF `ctx`.
    Full { ctx: usize, nsyms: usize },
    /// `split_or_horz` / `split_or_vert` with a gathered binary CDF, which
    /// is not adapted (AV1 §8.3.2).
    Binary([u16; 2]),
    /// Nothing coded: the split is implied by the frame edge.
    Implied,
}

/// `single_ref_p1`, `single_ref_p3`, `single_ref_p4`: the three binary
/// choices that select `LAST_FRAME`, as indices into `single_ref[ctx]`.
pub(super) const SINGLE_REF_SYMBOLS_FOR_LAST: [usize; 3] = [0, 2, 3];

/// Which signalling denotes `mv`, cheapest first.
pub(super) fn inter_mode_for(stack: &MvStack, mv: Av1Mv) -> InterMode {
    if mv == stack.vector(0) {
        InterMode::Nearest
    } else if let Some(index) = (1..=MAX_NEAR_INDEX)
        .filter(|&i| i == 1 || i < stack.count)
        .find(|&i| mv == stack.vector(i))
    {
        InterMode::Near(index)
    } else if mv == Av1Mv::ZERO {
        InterMode::Global
    } else {
        InterMode::New(0)
    }
}

/// Bits of the inter mode, `drl_mode` and vector difference for `mv`:
/// infinite where only `NEWMV` denotes `mv` and its difference from the
/// list vector has no code ([`mvcoding::codable`]), so that mode decision
/// never chooses a vector the writer cannot signal. The second reference's
/// scaled seed reaches the picture's size either way; against a predicted
/// vector of the other sign that passed the ±2048-sample difference range
/// at 1280x720 (`ControlledBurn`, Slow, `base_q_idx` 160: the stream stopped
/// decoding one frame later), as VP9 `new_mv_codable` already refused.
pub(super) fn inter_mode_bits(cdfs: &CdfContext, stack: &MvStack, mv: Av1Mv) -> f32 {
    let mode = inter_mode_for(stack, mv);
    if let InterMode::New(index) = mode
        && !mvcoding::codable(mv, stack.vector(index))
    {
        return f32::INFINITY;
    }
    let mut bits = cdfs.new_mv[stack.new_mv_context()].bits(usize::from(!mode.is_new()));
    if !mode.is_new() {
        bits += cdfs.zero_mv[stack.zero_mv_context()].bits(usize::from(mode != InterMode::Global));
        if mode != InterMode::Global {
            bits +=
                cdfs.ref_mv[stack.ref_mv_context()].bits(usize::from(mode != InterMode::Nearest));
        }
    }
    for (position, symbol) in mode
        .drl()
        .into_iter()
        .flat_map(|drl| drl_symbols(stack, drl))
    {
        bits += cdfs.drl[stack.drl_context(position)].bits(usize::from(symbol));
    }
    if let InterMode::New(index) = mode {
        bits += cdfs.mv.bits(mv, stack.vector(index));
    }
    bits
}

/// Which compound signalling denotes `mvs`, cheapest first.
fn compound_inter_mode_for(stack: &CompoundMvStack, mvs: [Av1Mv; 2]) -> CompoundInterMode {
    let v0 = stack.vector(0);
    if mvs == v0 {
        return CompoundInterMode::NearestNearest;
    }
    for index in (1..=MAX_NEAR_INDEX).filter(|&i| i == 1 || i < stack.count) {
        if mvs == stack.vector(index) {
            return CompoundInterMode::NearNear(index);
        }
    }
    if mvs == [Av1Mv::ZERO, Av1Mv::ZERO] {
        return CompoundInterMode::GlobalGlobal;
    }
    if mvs[0] == v0[0] {
        return CompoundInterMode::NearestNew;
    }
    if mvs[1] == v0[1] {
        return CompoundInterMode::NewNearest;
    }
    for index in (1..=MAX_NEAR_INDEX).filter(|&i| i == 1 || i < stack.count) {
        let vk = stack.vector(index);
        if mvs[0] == vk[0] {
            return CompoundInterMode::NearNew(index);
        }
        if mvs[1] == vk[1] {
            return CompoundInterMode::NewNear(index);
        }
    }
    CompoundInterMode::NewNew(0)
}

/// Bits of the compound inter mode, `drl_mode` and vector differences for
/// `mvs`: infinite where a difference has no code ([`inter_mode_bits`]).
pub(super) fn compound_inter_mode_bits(
    cdfs: &CdfContext,
    stack: &CompoundMvStack,
    mvs: [Av1Mv; 2],
) -> f32 {
    let mode = compound_inter_mode_for(stack, mvs);
    let bases = mode.new_mv_base();
    let codable = (0..2).all(|list| {
        bases[list]
            .is_none_or(|index| mvcoding::codable(mvs[list], stack.new_base_vector(index)[list]))
    });
    if !codable {
        return f32::INFINITY;
    }
    let mut bits = cdfs.compound_mode[stack.compound_mode_context()].bits(mode.symbol());
    for (position, symbol) in mode
        .drl()
        .into_iter()
        .flat_map(|drl| drl_symbols_compound(stack, drl))
    {
        bits += cdfs.drl[stack.drl_context(position)].bits(usize::from(symbol));
    }
    for list in 0..2 {
        if let Some(index) = bases[list] {
            bits += cdfs.mv.bits(mvs[list], stack.new_base_vector(index)[list]);
        }
    }
    bits
}

/// `single_ref` binary tree node indices (AV1 §5.11.25, §8.3.2):
/// `p1` (`0`) splits `{LAST, LAST2, LAST3, GOLDEN}` vs `{BWDREF, ALTREF2, ALTREF}`;
/// `p3` (`2`) splits `{LAST, LAST2}` vs `{LAST3, GOLDEN}`;
/// `p4` (`3`) splits `LAST_FRAME` (`0`) vs `LAST2_FRAME` (`1`).
const SINGLE_REF_P1_NODE: usize = 0;

const SINGLE_REF_P3_NODE: usize = 2;

const SINGLE_REF_P4_NODE: usize = 3;

/// `ref_count_ctx(counts[0], counts[1])` values (AV1 §8.3.2).
const REF_COUNT_CTX_LESS: usize = 0;

const REF_COUNT_CTX_EQUAL: usize = 1;

const REF_COUNT_CTX_GREATER: usize = 2;

/// Bits of the `LAST_FRAME` (`secondary_ref = false`) or `LAST2_FRAME`
/// (`secondary_ref = true`) single-reference choice (AV1 §5.11.25, §8.3.2).
pub(super) fn ref_frame_bits(
    cdfs: &CdfContext,
    (near_ctx, p4_ctx): (usize, usize),
    secondary_ref: bool,
) -> f32 {
    cdfs.single_ref[near_ctx][SINGLE_REF_P1_NODE].bits(0)
        + cdfs.single_ref[near_ctx][SINGLE_REF_P3_NODE].bits(0)
        + cdfs.single_ref[p4_ctx][SINGLE_REF_P4_NODE].bits(usize::from(secondary_ref))
}

/// Bits of the `(LAST_FRAME, LAST2_FRAME)` unidirectional compound reference
/// choice (AV1 §5.11.25, §8.3.2).
pub(super) fn comp_ref_bits(
    cdfs: &CdfContext,
    above: Option<ModeInfo>,
    left: Option<ModeInfo>,
) -> f32 {
    let (near_ctx, _, uni_p1_ctx) = ref_count_contexts(above, left);
    cdfs.comp_mode[comp_mode_context(above, left)].bits(1)
        + cdfs.comp_ref_type[comp_ref_type_context(above, left)].bits(0)
        + cdfs.uni_comp_ref[near_ctx][0].bits(0)
        + cdfs.uni_comp_ref[uni_p1_ctx][1].bits(0)
}

/// Context of `comp_mode` (AV1 §8.3.2 `comp_mode` ctx).
/// Our encoder never uses backward references (`BWDREF`..=`ALTREF`), so
/// `check_backward` is always false and `single(n)` is simply `!n.is_inter()`.
pub(super) fn comp_mode_context(above: Option<ModeInfo>, left: Option<ModeInfo>) -> usize {
    match (above, left) {
        (Some(a), Some(l)) => match (a.is_compound(), l.is_compound()) {
            (false, false) => 0,
            (false, true) => 2 + usize::from(!a.is_inter()),
            (true, false) => 2 + usize::from(!l.is_inter()),
            (true, true) => 4,
        },
        (Some(n), None) | (None, Some(n)) => {
            if n.is_compound() {
                3
            } else {
                0
            }
        }
        (None, None) => 1,
    }
}

/// Context of `comp_ref_type` (AV1 §8.3.2 `comp_ref_type` ctx).
/// Every compound block we emit is unidirectional `(LAST_FRAME, LAST2_FRAME)`
/// and no block uses backward references.
fn comp_ref_type_context(above: Option<ModeInfo>, left: Option<ModeInfo>) -> usize {
    let comp = |n: Option<ModeInfo>| n.is_some_and(|m| m.is_compound());
    match (above, left) {
        (Some(a), Some(l)) if a.is_inter() && l.is_inter() => {
            match (a.is_compound(), l.is_compound()) {
                (false, false) => 3,
                (false | true, true) | (true, false) => 4,
            }
        }
        (Some(_), Some(_)) => {
            if comp(above) || comp(left) {
                3
            } else {
                2
            }
        }
        _ => {
            if comp(above) || comp(left) {
                4
            } else {
                2
            }
        }
    }
}

/// Context of `skip`: the number of skipped neighbours.
pub(super) fn skip_context(above: Option<ModeInfo>, left: Option<ModeInfo>) -> usize {
    usize::from(above.is_some_and(|m| m.skip)) + usize::from(left.is_some_and(|m| m.skip))
}

/// Context of `is_inter` (libaom `av1_get_intra_inter_context`).
pub(super) fn intra_inter_context(above: Option<ModeInfo>, left: Option<ModeInfo>) -> usize {
    match (above, left) {
        (Some(a), Some(l)) => match (!a.is_inter(), !l.is_inter()) {
            (true, true) => 3,
            (false, false) => 0,
            _ => 1,
        },
        (Some(n), None) | (None, Some(n)) => 2 * usize::from(!n.is_inter()),
        (None, None) => 0,
    }
}

/// Context of every single-reference symbol when all inter blocks use
/// `LAST_FRAME` (libaom `av1_get_pred_context_single_ref_p1/p3/p4`, whose
/// counts then tie at zero without an inter neighbour).
pub(super) fn last_only_ref_context(above: Option<ModeInfo>, left: Option<ModeInfo>) -> usize {
    if above.is_some_and(|m| m.is_inter()) || left.is_some_and(|m| m.is_inter()) {
        REF_COUNT_CTX_GREATER
    } else {
        REF_COUNT_CTX_EQUAL
    }
}

/// Contexts of `(single_ref_p1 / single_ref_p3 / uni_comp_ref, single_ref_p4, uni_comp_ref_p1)`
/// (AV1 §8.3.2 `ref_count_ctx`, libaom `av1_get_pred_context_single_ref_p1/p3/p4`).
/// Every inter neighbour uses `LAST_FRAME` and/or `LAST2_FRAME`
/// ([`ModeInfo::uses_last`], [`ModeInfo::uses_last2`]).
pub(super) fn ref_count_contexts(
    above: Option<ModeInfo>,
    left: Option<ModeInfo>,
) -> (usize, usize, usize) {
    let last = [above, left]
        .iter()
        .filter(|n| n.is_some_and(|m| m.uses_last()))
        .count();
    let last2 = [above, left]
        .iter()
        .filter(|n| n.is_some_and(|m| m.uses_last2()))
        .count();
    let near_ctx = if last + last2 == 0 {
        REF_COUNT_CTX_EQUAL
    } else {
        REF_COUNT_CTX_GREATER
    };
    let p4_ctx = match last.cmp(&last2) {
        std::cmp::Ordering::Less => REF_COUNT_CTX_LESS,
        std::cmp::Ordering::Equal => REF_COUNT_CTX_EQUAL,
        std::cmp::Ordering::Greater => REF_COUNT_CTX_GREATER,
    };
    let uni_p1_ctx = if last2 == 0 {
        REF_COUNT_CTX_EQUAL
    } else {
        REF_COUNT_CTX_GREATER
    };
    (near_ctx, p4_ctx, uni_p1_ctx)
}

/// The AV1 partition of a rectangular shape (AV1 §6.10.4).
pub(super) fn shape_partition(shape: PartitionShape) -> Partition {
    match shape {
        PartitionShape::Horizontal => Partition::Horz,
        PartitionShape::Vertical => Partition::Vert,
        PartitionShape::HorizontalTriple | PartitionShape::VerticalTriple => {
            unreachable!("AV1 declares only halves")
        }
    }
}

/// The `uv_mode` alphabet of a block: `CfL` is allowed for blocks up to
/// 32x32 (AV1 §5.11.24 `is_cfl_allowed`). Returns the CDF index and the
/// number of symbols.
pub(super) fn uv_mode_alphabet(block: &Block) -> (usize, usize) {
    // `is_cfl_allowed` (AV1 §5.11.8): both sides at most 32.
    if block.log2_width.max(block.log2_height) <= CFL_MAX_LOG2 {
        (CFL_ALLOWED, UV_INTRA_MODES_CFL_ALLOWED)
    } else {
        (CFL_NOT_ALLOWED, UV_INTRA_MODES_CFL_NOT_ALLOWED)
    }
}

/// `Size_Group` of a block (AV1 §9.3: 8x8 → 1, 16x16 → 2, 32x32 → 3).
pub(super) fn size_group(block: &Block) -> usize {
    MiSize::new(block.log2_width, block.log2_height)
        .expect("an AV1 block size")
        .size_group()
}

/// Partitions summed for `split_or_horz` (libaom `partition_gather_vert_alike`;
/// the 4-way split is included because superblocks are never 128x128).
pub(super) const VERT_ALIKE: [Partition; 6] = [
    Partition::Vert,
    Partition::Split,
    Partition::HorzA,
    Partition::VertA,
    Partition::VertB,
    Partition::Vert4,
];

/// Partitions summed for `split_or_vert` (libaom `partition_gather_horz_alike`).
pub(super) const HORZ_ALIKE: [Partition; 6] = [
    Partition::Horz,
    Partition::Split,
    Partition::HorzA,
    Partition::HorzB,
    Partition::VertA,
    Partition::Horz4,
];

/// A boolean inverse CDF whose "1" probability is the summed probability of
/// `parts` in the partition CDF (libaom `partition_gather_{horz,vert}_alike`;
/// AV1 §8.3.2 `split_or_horz` / `split_or_vert`).
pub(super) fn gather(icdf: &[u16], parts: &[Partition]) -> [u16; 2] {
    let prob = |p: Partition| -> u32 {
        let i = p as usize;
        let before = if i > 0 {
            u32::from(icdf[i - 1])
        } else {
            1 << 15
        };
        before - u32::from(icdf[i])
    };
    let sum: u32 = parts.iter().map(|&p| prob(p)).sum();
    [sum as u16, 0]
}
