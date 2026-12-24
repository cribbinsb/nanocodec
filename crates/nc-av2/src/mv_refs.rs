//! Motion-vector reference lists (DRL) for single-reference AV2 blocks of
//! any square size from 8×8 to 64×64.
//!
//! AVM v1.0.0 `setup_ref_mv_list`, `scan_blk_mbmi`, `add_ref_mv_candidate`,
//! `get_row_smvp_states`, `has_top_right`, `has_bottom_left`,
//! `is_valid_candidate`, `add_ref_mv_bank_candidates`, `check_rmb_cand`,
//! `insert_mvp_candidate`, `clamp_mv_ref`, `update_ref_mv_bank`,
//! `av2_reset_refmv_bank` and `av2_find_mode_ctx`
//! (`av2/common/mvref_common.c`, `av2_common_int.h`) define the list, in
//! this order:
//!
//! 1. the adjacent spatial neighbours and the non-adjacent left column;
//! 2. the reference MV bank (recent vectors of the superblock row), when
//!    the sequence enables it, up to `max_drl_bits + 1` entries;
//! 3. clamping, then the global vector (zero: identity global motion);
//! 4. for blocks larger than 32×32 on both sides, row/column combinations
//!    of the first three entries.
//!
//! Duplicates are pruned only while the list's comparison budget lasts
//! (AVM `MAX_PR_NUM`). The sequence disables DRL reordering, temporal
//! (TMVP) candidates and warp, so the weights AVM keeps never matter.
//!
//! A frame may have a second reference (ranks 0 and 1): an older picture
//! (`refs.second`), or in a picture between two the one shown after it.
//! Each block's list is then built for its own
//! reference: neighbours on that reference contribute their vectors, and
//! neighbours on the other one contribute their vectors projected by the
//! two references' distances (AVM `add_ref_mv_candidate`'s derived SMVP,
//! `get_mv_projection`), which fill open entries after the bank
//! (`add_derived_smvp_candidates`); between references on different sides
//! of the picture nothing is projected. Mode contexts count only neighbours on
//! the block's reference, and the bank keeps one list per reference
//! (`get_rmb_list_index`).
//!
//! Motion is stored per 8×8 cell. AVM reads 4×4 units, but every coded block
//! here covers whole cells, and the superblock-boundary rule of
//! `get_row_smvp_states` (8×8-aligned above positions) moves a position
//! only within its cell, except that it drops an 8-wide block's second
//! above position; so the cell grid sees exactly AVM's candidates and
//! duplicate comparisons.
//! `has_top_right` and `has_bottom_left` reduce to "already coded" for
//! 64×64 superblocks, which the grid records directly. See `THIRD_PARTY.md`
//! for reference terms.
mod compound;

use crate::entropy::{Reader, Writer};
pub(crate) use compound::skip_drl_bits;
use compound::{DERIVED_CAPACITY, DERIVED_PRUNE_COMPARISONS, Pruned};
pub use compound::{PairCandidates, SKIP_MODE, read_skip_drl, write_skip_drl};
pub(crate) use compound::{PairMode, PairRates, PairSignal};
use nc_common::decode::{DecodeError, Result};
use nc_encoder::symbol_cost::symbol_bits;

type Vector = (i32, i32);
/// The two vectors of a compound candidate (AVM `this_mv`, `comp_mv`).
pub type Pair = (Vector, Vector);

/// Motion grid granularity, in luma samples.
const CELL: usize = 8;
/// Largest block side the scan supports (64×64 superblocks).
const MAX_BLOCK: usize = 64;
/// Superblock side, in luma samples.
const SUPERBLOCK: usize = 64;
/// Largest picture side of the subset.
const MAX_DIMENSION: usize = 4096;
/// Column of the non-adjacent left candidates, in luma samples left of the
/// block (AVM `MVREF_COLS = 2`: column offset `-(2 << 1) + 1` 4×4 units).
const NON_ADJACENT_COLUMN: i32 = 12;
/// AVM `MV_BORDER` (16 samples in eighth-sample units) used by `clamp_mv_ref`.
const MV_BORDER: i32 = 128;
/// Eighth-sample units per luma sample.
const EIGHTHS: i32 = 8;
/// Largest stored vector component magnitude.
const MAX_COMPONENT: i32 = 32766;
/// AVM `MAX_REF_MV_STACK_SIZE`: entries of a reference list.
pub const MAX_STACK: usize = 6;
/// References a frame may name (`num_total_refs`, AVM
/// `INTER_REFS_PER_FRAME`). Our encoder names at most two: the previous
/// picture and the second reference.
pub const MAX_REFERENCES: usize = 7;
/// AVM `MAX_FRAME_DISTANCE`: projection distances are clamped to it.
const MAX_FRAME_DISTANCE: i32 = 31;
/// AVM `div_mult`: 16384 / distance, for MV projection.
const DIV_MULT: [i64; 32] = [
    0, 16384, 8192, 5461, 4096, 3276, 2730, 2340, 2048, 1820, 1638, 1489, 1365, 1260, 1170, 1092,
    1024, 963, 910, 862, 819, 780, 744, 712, 682, 655, 630, 606, 585, 564, 546, 528,
];
/// Fractional bits of the projection factors.
const PROJECTION_SHIFT: u32 = 14;
/// AVM `MV_UPP - 1`: the largest projected component.
const MAX_PROJECTED: i64 = (1 << 16) - 1;
/// AVM `MAX_PR_NUM`: duplicate comparisons a list may spend; later
/// candidates are appended unpruned.
const MAX_PRUNE_COMPARISONS: u32 = 16;
/// Blocks get row/column combination candidates only when both sides
/// exceed 8 4×4 units, 32 samples (AVM `max_ext_stack_size`, on
/// `xd->width` / `xd->height` in 4×4 units).
const MIN_EXTENSION_SIDE: usize = 64;
/// The combination candidates in AVM order: (row source, column source)
/// list indices (`setup_ref_mv_list`, "Add (`0_y`, `1_x`)" and so on).
const EXTENSION_PAIRS: [(usize, usize); 6] = [(0, 1), (1, 0), (0, 2), (2, 0), (1, 2), (2, 1)];
/// AVM `REF_MV_BANK_SIZE`.
const BANK_SIZE: usize = 4;
/// AVM `MAX_RMB_SB_HITS`: bank updates per superblock.
const BANK_SUPERBLOCK_UPDATES: u32 = 64;
/// AVM `BANK_SB_ABOVE_ROW_MAX_HITS`: blocks of the row above loaded into
/// the bank at a superblock's start.
const BANK_ABOVE_ROW_UPDATES: usize = 4;
/// DRL symbols beyond the third share the third's models
/// (AVM `av2_get_drl_cdf`: `drl_cdf[AVMMIN(idx, 2)]`).
const DRL_MODEL_TYPES: usize = 3;
/// AVM `MIN_MAX_DRL_BITS` and `MAX_MAX_DRL_BITS` (`MAX_REF_MV_STACK_SIZE - 1`).
const DRL_BITS: std::ops::RangeInclusive<u8> = 1..=(MAX_STACK as u8 - 1);

/// The sequence's reference-list configuration (AVM `def_max_drl_bits`,
/// `enable_refmvbank`; frames never override the DRL size).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListConfig {
    /// DRL symbols at most: `max_drl_bits + 1` selectable entries, 1..=5.
    pub max_drl_bits: u8,
    /// The reference MV bank adds recent vectors of the superblock row.
    pub ref_mv_bank: bool,
}

impl ListConfig {
    /// Two entries, no bank: the smallest list.
    pub const BASIC: Self = Self {
        max_drl_bits: 1,
        ref_mv_bank: false,
    };

    /// Reject a DRL size outside AVM's range.
    /// # Errors
    /// Rejects `max_drl_bits` outside 1..=5.
    pub fn validate(self) -> Result<Self> {
        if DRL_BITS.contains(&self.max_drl_bits) {
            Ok(self)
        } else {
            Err(DecodeError::Malformed("AV2 max_drl_bits"))
        }
    }

    /// Selectable list entries.
    fn entries(self) -> usize {
        usize::from(self.max_drl_bits) + 1
    }
}

/// Whether both components of `vector` are within [`MAX_COMPONENT`], as
/// the grid stores and our prediction takes them. A clamped list entry may
/// exceed it in pictures at least about 4080 samples wide or high
/// ([`ReferenceGrid`]'s clamp reaches [`MV_BORDER`] past the far edge, as
/// AVM's does with 32-bit vectors): our encoder never selects such an
/// entry.
#[must_use]
pub(crate) fn is_storable((row, col): Vector) -> bool {
    (-MAX_COMPONENT..=MAX_COMPONENT).contains(&row)
        && (-MAX_COMPONENT..=MAX_COMPONENT).contains(&col)
}

/// A stored vector. Components fit `i16`: [`ReferenceGrid::commit`]
/// rejects magnitudes above [`MAX_COMPONENT`]. The narrow fields keep a
/// [`Cell`] small (the grid is read for every candidate list, and on the
/// Jetson its cache footprint shows).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Narrow {
    row: i16,
    col: i16,
}

impl Narrow {
    fn new((row, col): Vector) -> Self {
        let narrow = |v: i32| i16::try_from(v).expect("components are checked on commit");
        Self {
            row: narrow(row),
            col: narrow(col),
        }
    }

    fn vector(self) -> Vector {
        (i32::from(self.row), i32::from(self.col))
    }
}

/// The motion of an inter block: one vector, or (`second`) the two vectors
/// of a compound block (AVM `mv[0]` and `mv[1]`), into rank 0 and the
/// frame's [`ReferenceGrid::second_rank`].
#[derive(Debug, Clone, Copy, PartialEq)]
struct Entry {
    first: Narrow,
    second: Option<Narrow>,
    /// Which vectors were coded as NEWMV (counted by mode contexts).
    new: NewVectors,
    /// The reference rank the first vector points into (a compound block's
    /// is rank 0).
    reference: u8,
}

/// Which of a block's vectors were coded with a difference. One byte, to
/// keep a [`Cell`] small.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NewVectors(u8);

impl NewVectors {
    /// Neither.
    pub const NONE: Self = Self(0);

    /// The first and the second as said.
    #[must_use]
    pub const fn of(first: bool, second: bool) -> Self {
        Self(first as u8 | (second as u8) << 1)
    }

    /// Whether vector `index` (0 or 1) was.
    #[must_use]
    pub const fn has(self, index: usize) -> bool {
        self.0 >> index & 1 != 0
    }

    fn any(self) -> bool {
        self != Self::NONE
    }
}

impl Entry {
    fn vector(self) -> Vector {
        self.first.vector()
    }

    fn pair(self) -> Option<Pair> {
        self.second
            .map(|second| (self.first.vector(), second.vector()))
    }

    /// Whether the block's vector into `reference` was coded as NEWMV;
    /// `None` where it has none. A compound block's second vector points
    /// into `second_rank`; the first is asked first (AVM
    /// `av2_find_mode_ctx`).
    fn new_on(self, reference: u8, second_rank: u8) -> Option<bool> {
        if self.reference == reference {
            Some(self.new.has(0))
        } else if self.second.is_some() && second_rank == reference {
            Some(self.new.has(1))
        } else {
            None
        }
    }
}

/// The motion an inter block commits to the grid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BlockMotion {
    /// A single-reference vector.
    Single {
        /// The block's vector.
        vector: Vector,
        /// Coded as NEWMV.
        is_new: bool,
        /// The reference rank it points into.
        reference: u8,
    },
    /// A compound block, or one in skip mode (`NEAR_NEARMV`).
    Compound {
        /// Its two vectors.
        pair: Pair,
        /// Those coded as NEWMV.
        new: NewVectors,
    },
}

/// Coding state of one 8×8 cell. Intra blocks are coded but never match
/// the single reference frame, so they add no candidates or context.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Cell {
    Uncoded,
    /// A coded block, identified by its first column (AVM `mi_col_start`,
    /// enough to tell blocks apart within one row; below
    /// [`MAX_DIMENSION`], so `u16`), with its motion when inter.
    Coded {
        column: u16,
        motion: Option<Entry>,
    },
}

impl Cell {
    fn motion(self) -> Option<Entry> {
        match self {
            Self::Coded { motion, .. } => motion,
            Self::Uncoded => None,
        }
    }
}

/// Neighbours in AVM scan order, with the top-left above entry that the
/// mode context always reads even when the ordered scan skips it.
struct Spatial {
    entries: [Option<Entry>; 9],
    above_left: Option<Entry>,
}

impl Spatial {
    /// The mode and DRL context (AVM `av2_find_mode_ctx`): on how many of
    /// the two sides a neighbour uses the block's references, and whether
    /// one of those coded a difference. `new_on` says that of a neighbour,
    /// `None` where it uses others.
    fn mode_context(&self, new_on: impl Fn(Entry) -> Option<bool>) -> u8 {
        // One bit where a neighbour of the side matches, two where one of
        // those is new.
        let side = |first: Option<Entry>, second: Option<Entry>| {
            let bits = |entry: Option<Entry>| match entry.and_then(&new_on) {
                None => 0,
                Some(is_new) => 1 | u8::from(is_new) << 1,
            };
            bits(first) | bits(second)
        };
        let left = side(self.entries[0], self.entries[2]);
        let above = side(self.entries[1], self.above_left);
        (left & 1) + (above & 1) + ((left | above) & 2)
    }
}

/// How an inter block's vector is signalled (AVM `inter_single_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterMode {
    /// A DRL candidate vector, unchanged.
    Near,
    /// Identity global motion: the zero vector.
    Global,
    /// A DRL candidate plus a coded difference.
    New,
}

impl InterMode {
    const ALL: [Self; 3] = [Self::Near, Self::Global, Self::New];

    fn symbol(self) -> usize {
        self as usize
    }

    /// Whether the mode codes a DRL index.
    #[must_use]
    pub const fn has_drl(self) -> bool {
        !matches!(self, Self::Global)
    }
}

/// A block's selectable DRL references and their common mode context.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candidates {
    /// Eighth-pel row/column predictors. Entries from `count` on are zero:
    /// AVM initialises the list to zero vectors, and a DRL index may name
    /// any of the `max_drl_bits + 1` entries.
    pub vectors: [Vector; MAX_STACK],
    /// Derived selectable entries, 1..=`max_drl_bits + 1`.
    pub count: u8,
    /// The sequence's DRL size.
    pub max_drl_bits: u8,
    /// AV2 single-inter-mode and DRL context, in 0..=4.
    pub mode_context: u8,
    /// Fixed signalling rates for this context and DRL limit.
    rates: &'static ModeRates,
}

impl Candidates {
    fn new(vectors: [Vector; MAX_STACK], count: usize, max_drl_bits: u8, mode_context: u8) -> Self {
        Self {
            vectors,
            count: count as u8,
            max_drl_bits,
            mode_context,
            rates: &MODE_RATES[usize::from(max_drl_bits)][usize::from(mode_context)],
        }
    }

    /// The predictor DRL index `index` names.
    /// # Errors
    /// Rejects an index beyond the DRL size.
    pub fn vector(&self, index: usize) -> Result<Vector> {
        if index > usize::from(self.max_drl_bits) {
            return Err(DecodeError::Malformed("AV2 DRL index"));
        }
        Ok(self.vectors[index])
    }

    /// The derived (selectable) predictors.
    #[must_use]
    pub fn derived(&self) -> &[Vector] {
        &self.vectors[..usize::from(self.count)]
    }
}

/// A reference list under construction (AVM `ref_mv_stack`, `refmv_count`,
/// `drl_pr_count`).
#[derive(Debug, Default)]
struct Stack {
    vectors: [Vector; MAX_STACK],
    count: usize,
    comparisons: u32,
}

impl Stack {
    /// Whether `vector` is not yet listed. While the comparison budget
    /// lasts, every comparison made counts against it; after that nothing
    /// is pruned.
    fn is_new(&mut self, vector: Vector) -> bool {
        if self.comparisons >= MAX_PRUNE_COMPARISONS {
            return true;
        }
        for &listed in &self.vectors[..self.count] {
            self.comparisons += 1;
            if listed == vector {
                return false;
            }
        }
        true
    }

    /// Append `vector` unless the list is full or (budget permitting) it is
    /// listed already.
    fn add(&mut self, vector: Vector) {
        if self.count < MAX_STACK && self.is_new(vector) {
            self.push(vector);
        }
    }

    fn push(&mut self, vector: Vector) {
        self.vectors[self.count] = vector;
        self.count += 1;
    }
}

/// Recent motion of one reference type in the superblock row (one AVM
/// `rmb_buffer` list), oldest first.
#[derive(Debug, Default, Clone)]
struct BankList<T> {
    entries: [T; BANK_SIZE],
    count: usize,
}

impl<T: Copy + PartialEq> BankList<T> {
    /// Make `entry` the newest (AVM `update_ref_mv_bank`): a listed entry
    /// moves to the end, a new one drops the oldest when full.
    fn update(&mut self, entry: T) {
        let listed = &mut self.entries[..self.count];
        if let Some(index) = listed.iter().position(|&e| e == entry) {
            listed[index..].rotate_left(1);
        } else if self.count < BANK_SIZE {
            self.entries[self.count] = entry;
            self.count += 1;
        } else {
            self.entries.rotate_left(1);
            self.entries[BANK_SIZE - 1] = entry;
        }
    }

    /// Newest first.
    fn newest_first(&self) -> impl Iterator<Item = T> + '_ {
        self.entries[..self.count].iter().rev().copied()
    }
}

/// The reference MV bank (AVM `REF_MV_BANK`): the single-reference lists
/// and the list of the one pair a frame's compound blocks use
/// ([`ReferenceGrid::second_rank`]), the only types the subset codes.
#[derive(Debug, Default, Clone)]
struct Bank {
    /// One list per single reference rank.
    single: [BankList<Vector>; MAX_REFERENCES],
    compound: BankList<Pair>,
    /// Updates in the current superblock, over both lists (AVM
    /// `rmb_sb_hits`). AVM also limits updates per 8×8 unit
    /// (`remain_hits`, `rmb_unit_hits`), but every block here starts on an
    /// 8×8 unit and adds at least one unit's allowance before its own
    /// update, so only this limit can bind.
    updates: u32,
}

impl Bank {
    fn update(&mut self, entry: Entry) {
        if self.updates >= BANK_SUPERBLOCK_UPDATES {
            return;
        }
        self.updates += 1;
        match entry.pair() {
            Some(pair) => self.compound.update(pair),
            None => self.single[usize::from(entry.reference)].update(entry.vector()),
        }
    }
}

/// A block's position and side, `(x, y, size)` in luma samples.
type BlockKey = (usize, usize, usize);

/// The motion state of a square of the grid and the bank, noted for an RD
/// partition trial ([`ReferenceGrid::save_square`]).
#[derive(Debug, Default, Clone)]
pub(crate) struct SavedMotion {
    cells: Vec<Cell>,
    bank: Bank,
}

/// Coding-order motion state for one independently decoded tile.
/// Call [`Self::begin_superblock`] before each superblock and commit each
/// block immediately after coding it: the availability of diagonal
/// neighbours depends on the actual partition traversal, and the bank on
/// the coding order.
#[derive(Debug)]
pub struct ReferenceGrid {
    width: usize,
    height: usize,
    config: ListConfig,
    /// Each reference rank's distance from the current picture in frames
    /// (AVM `ref_frame_relative_dist`), for the first `references` ranks:
    /// negative for one shown after it.
    distances: [i32; MAX_REFERENCES],
    references: usize,
    cells: Vec<Cell>,
    bank: Bank,
    /// The most recent block's candidate list and its reference rank,
    /// valid until the next commit.
    last: std::cell::Cell<Option<((BlockKey, u8), Candidates)>>,
    /// The most recent block's compound list, likewise.
    last_pairs: std::cell::Cell<Option<(BlockKey, PairCandidates)>>,
}

impl ReferenceGrid {
    /// Allocate one cell per 8×8 block in a positive multiple-of-eight picture.
    /// # Errors
    /// Rejects unsupported dimensions, an invalid configuration and
    /// excessive allocation.
    pub fn new(width: usize, height: usize, config: ListConfig) -> Result<Self> {
        if width == 0
            || height == 0
            || !width.is_multiple_of(CELL)
            || !height.is_multiple_of(CELL)
            || width > MAX_DIMENSION
            || height > MAX_DIMENSION
        {
            return Err(DecodeError::Unsupported("AV2 MV grid dimensions"));
        }
        Ok(Self {
            width,
            height,
            config: config.validate()?,
            distances: [1; MAX_REFERENCES],
            references: 1,
            cells: vec![Cell::Uncoded; width / CELL * (height / CELL)],
            bank: Bank::default(),
            last: std::cell::Cell::new(None),
            last_pairs: std::cell::Cell::new(None),
        })
    }

    /// Name the frame's references by their distances from the current
    /// picture in frames, in rank order (one to seven; negative for a
    /// picture shown after it). Call before the first block.
    /// # Errors
    /// Rejects a count outside 1..=7 and a distance of zero.
    pub fn set_reference_distances(&mut self, distances: &[i32]) -> Result<()> {
        if !(1..=MAX_REFERENCES).contains(&distances.len()) || distances.contains(&0) {
            return Err(DecodeError::Unsupported("AV2 reference distances"));
        }
        self.distances[..distances.len()].copy_from_slice(distances);
        self.references = distances.len();
        Ok(())
    }

    /// The frame's number of references (`num_total_refs`).
    #[must_use]
    pub fn reference_count(&self) -> usize {
        self.references
    }

    /// The rank a compound block's second vector points into: rank 1, or
    /// rank 0 again in a frame of one reference (AVM
    /// `av2_setup_skip_mode_allowed`).
    pub(crate) fn second_rank(&self) -> u8 {
        u8::from(self.references > 1)
    }

    /// Whether the two references lie equally far on either side of the
    /// current picture.
    pub(crate) fn is_symmetric(&self) -> bool {
        self.distances[0] == -self.distances[1]
    }

    /// Whether the picture of reference rank `reference` is shown after the
    /// current one.
    pub(crate) fn follows(&self, reference: u8) -> bool {
        self.distances[usize::from(reference)] < 0
    }

    /// Validate a square block of side `size` that starts at `(x, y)`
    /// inside the picture and may cross its right or bottom edge.
    fn check_origin(&self, x: usize, y: usize, size: usize) -> Result<()> {
        if !size.is_power_of_two()
            || !(CELL..=MAX_BLOCK).contains(&size)
            || !x.is_multiple_of(size)
            || !y.is_multiple_of(size)
            || x >= self.width
            || y >= self.height
        {
            return Err(DecodeError::Malformed("AV2 MV grid block position"));
        }
        Ok(())
    }

    fn cell(&self, x: i32, y: i32) -> Cell {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return Cell::Uncoded;
        }
        self.cells[y as usize / CELL * (self.width / CELL) + x as usize / CELL]
    }

    /// The non-adjacent left candidate in `row`, if it belongs to a block
    /// other than the left neighbour's (AVM `is_valid_candidate`).
    fn non_adjacent(&self, x: i32, row: i32, left: Cell) -> Option<Entry> {
        match (self.cell(x - NON_ADJACENT_COLUMN, row), left) {
            (Cell::Coded { column, motion }, Cell::Coded { column: inner, .. })
                if column != inner =>
            {
                motion
            }
            _ => None,
        }
    }

    /// Start the superblock whose top-left sample is `(x, y)`: the bank
    /// empties at each superblock row and then takes up to
    /// [`BANK_ABOVE_ROW_UPDATES`] inter blocks of the row above, left to
    /// right (AVM `decode_tile`, `av2_reset_refmv_bank`).
    /// # Errors
    /// Rejects a position off the superblock grid or outside the picture.
    pub fn begin_superblock(&mut self, x: usize, y: usize) -> Result<()> {
        if !x.is_multiple_of(SUPERBLOCK)
            || !y.is_multiple_of(SUPERBLOCK)
            || x >= self.width
            || y >= self.height
        {
            return Err(DecodeError::Malformed("AV2 superblock position"));
        }
        self.last.set(None);
        self.last_pairs.set(None);
        if !self.config.ref_mv_bank {
            return Ok(());
        }
        if x == 0 {
            self.bank = Bank::default();
        }
        self.bank.updates = 0;
        if y == 0 {
            return Ok(());
        }
        let (above, count) = self.above_row_entries(x, y);
        for &entry in &above[..count] {
            self.bank.update(entry);
        }
        Ok(())
    }

    /// The motion of the first [`BANK_ABOVE_ROW_UPDATES`] inter blocks on
    /// the row above the superblock at `(x, y)`, left to right: each block
    /// once, at its first column (AVM steps by the block's width), intra
    /// blocks passed over.
    fn above_row_entries(&self, x: usize, y: usize) -> ([Entry; BANK_ABOVE_ROW_UPDATES], usize) {
        let row = y as i32 - 1;
        let end = (x + SUPERBLOCK).min(self.width);
        let unused = Entry {
            first: Narrow::new((0, 0)),
            second: None,
            new: NewVectors::NONE,
            reference: 0,
        };
        let mut entries = [unused; BANK_ABOVE_ROW_UPDATES];
        let mut count = 0;
        for column in (x..end).step_by(CELL) {
            if let Cell::Coded {
                column: start,
                motion: Some(entry),
            } = self.cell(column as i32, row)
                && usize::from(start) == column
            {
                entries[count] = entry;
                count += 1;
                if count == BANK_ABOVE_ROW_UPDATES {
                    break;
                }
            }
        }
        (entries, count)
    }

    /// Derive the selectable references into reference rank 0 before
    /// coding the inter block of side `size` at `(x, y)`.
    /// # Errors
    /// Rejects invalid geometry or missing mandatory above/left neighbours.
    pub fn candidates(&self, x: usize, y: usize, size: usize) -> Result<Candidates> {
        self.candidates_for(x, y, size, 0)
    }

    /// Derive the selectable references into reference rank `reference`
    /// before coding the inter block of side `size` at `(x, y)`.
    /// # Errors
    /// Rejects invalid geometry, a rank the frame does not have, or missing
    /// mandatory above/left neighbours.
    pub fn candidates_for(
        &self,
        x: usize,
        y: usize,
        size: usize,
        reference: u8,
    ) -> Result<Candidates> {
        // The engine prices every candidate vector of a block (mode_bits),
        // each asking for the same list: derive it once until the grid
        // changes ([`Self::fill`] clears the memo).
        let key = ((x, y, size), reference);
        if let Some((cached, candidates)) = self.last.get()
            && cached == key
        {
            return Ok(candidates);
        }
        if usize::from(reference) >= self.references {
            return Err(DecodeError::Malformed("AV2 reference rank"));
        }
        let candidates = self.derive_candidates(x, y, size, reference)?;
        self.last.set(Some((key, candidates)));
        Ok(candidates)
    }

    fn scan(&self, x: usize, y: usize, size: usize) -> Result<Spatial> {
        let (px, py, last) = (x as i32, y as i32, size as i32 - 1);
        let left_top = self.cell(px - 1, py);
        let above_left = self.cell(px, py - 1);
        if px > 0 && matches!(left_top, Cell::Uncoded)
            || py > 0 && matches!(above_left, Cell::Uncoded)
        {
            return Err(DecodeError::Malformed("AV2 motion grid coding order"));
        }
        let (left_bottom, above_right) = if size == CELL {
            (left_top, above_left)
        } else {
            (self.cell(px - 1, py + last), self.cell(px + last, py - 1))
        };
        // At the top of a superblock an 8-wide block's first above
        // position already represents the whole cell.
        let above_first_scanned = size > CELL || !y.is_multiple_of(SUPERBLOCK);
        let above_left = above_left.motion();
        Ok(Spatial {
            entries: [
                left_bottom.motion(),
                above_right.motion(),
                left_top.motion(),
                above_left.filter(|_| above_first_scanned),
                self.cell(px - 1, py + last + 1).motion(),
                self.cell(px + last + 1, py - 1).motion(),
                self.cell(px - 1, py - 1).motion(),
                self.non_adjacent(px, py + last, left_bottom),
                self.non_adjacent(px, py, left_top),
            ],
            above_left,
        })
    }

    fn derive_candidates(
        &self,
        x: usize,
        y: usize,
        size: usize,
        reference: u8,
    ) -> Result<Candidates> {
        // The block may cross the picture's right or bottom edge: its
        // neighbour positions outside the picture are simply unavailable.
        self.check_origin(x, y, size)?;
        let (px, py) = (x as i32, y as i32);
        let spatial = self.scan(x, y, size)?;
        // AVM `av2_find_mode_ctx` counts neighbours on the block's
        // reference only.
        let second_rank = self.second_rank();
        let mode_context = spatial.mode_context(|entry| entry.new_on(reference, second_rank));
        let mut stack = Stack::default();
        let mut derived = Pruned::<Vector, DERIVED_CAPACITY>::new(DERIVED_PRUNE_COMPARISONS);
        for entry in spatial.entries.into_iter().flatten() {
            // AVM `scan_blk_mbmi` adds nothing, projected vectors included,
            // once the list is full.
            if stack.count >= MAX_STACK {
                continue;
            }
            // Both vectors of a compound neighbour count (AVM
            // `add_ref_mv_candidate`: `candidate->ref_frame[ref]` for `ref`
            // 0 and 1).
            let mut consider = |vector: Narrow, rank: u8| {
                if rank == reference {
                    stack.add(vector.vector());
                } else if self.follows(rank) == self.follows(reference) {
                    let projected = self.project(vector.vector(), reference, rank);
                    derived.add(projected, DERIVED_CAPACITY);
                }
            };
            consider(entry.first, entry.reference);
            if let Some(second) = entry.second {
                consider(second, second_rank);
            }
        }
        if self.config.ref_mv_bank {
            self.add_bank_candidates(&mut stack, (px, py), size as i32, reference);
        }
        // Projected vectors fill open entries after the bank (AVM
        // `fill_mvp_from_derived_smvp`), compared within the list's budget.
        let limit = self.config.entries();
        if stack.count < limit {
            for &vector in derived.listed() {
                if stack.is_new(vector) && stack.count < limit {
                    stack.push(vector);
                }
            }
        }
        // AVM clamps the derived entries before inserting global motion.
        for vector in &mut stack.vectors[..stack.count] {
            *vector = self.clamp_reference((px, py), size, *vector);
        }
        stack.add((0, 0));
        if size >= MIN_EXTENSION_SIDE {
            let derived = stack.count;
            for (row, col) in EXTENSION_PAIRS {
                if row.max(col) < derived {
                    stack.add((stack.vectors[row].0, stack.vectors[col].1));
                }
            }
        }
        Ok(Candidates::new(
            stack.vectors,
            stack.count.min(self.config.entries()),
            self.config.max_drl_bits,
            mode_context,
        ))
    }

    /// A neighbour's `vector` into reference rank `from`, scaled to rank
    /// `to` by their distances (AVM `get_mv_projection`; both references
    /// lie on the same side of the picture). The result may be an odd
    /// eighth-sample vector, which only the block that selects it as a
    /// predictor must avoid.
    fn project(&self, vector: Vector, to: u8, from: u8) -> Vector {
        let distance = |rank: u8| {
            self.distances[usize::from(rank)]
                .abs()
                .min(MAX_FRAME_DISTANCE)
        };
        let numerator = i64::from(distance(to));
        let denominator = distance(from);
        let factor = numerator * DIV_MULT[denominator as usize];
        let rounding = 1_i64 << (PROJECTION_SHIFT - 1);
        let scale = |v: i32| {
            let product = i64::from(v) * factor;
            let magnitude = (product.abs() + rounding) >> PROJECTION_SHIFT;
            let signed = if product < 0 { -magnitude } else { magnitude };
            signed.clamp(-MAX_PROJECTED, MAX_PROJECTED) as i32
        };
        (scale(vector.0), scale(vector.1))
    }

    /// `vector` clamped to reach at most [`MV_BORDER`] beyond the picture
    /// from the block of side `size` at `(px, py)` (AVM `clamp_mv_ref`).
    #[inline]
    fn clamp_reference(&self, (px, py): (i32, i32), size: usize, (row, col): Vector) -> Vector {
        let border = (size as i32) * EIGHTHS + MV_BORDER;
        (
            row.clamp(
                -py * EIGHTHS - border,
                (self.height as i32 - py) * EIGHTHS + MV_BORDER,
            ),
            col.clamp(
                -px * EIGHTHS - border,
                (self.width as i32 - px) * EIGHTHS + MV_BORDER,
            ),
        )
    }

    /// Whether a bank vector's reference block lies at least partly inside
    /// the picture (AVM `check_rmb_cand`; it divides with C truncation, as
    /// Rust's `/` does).
    fn reaches_picture(&self, (px, py): (i32, i32), size: i32, (row, col): Vector) -> bool {
        let (reference_x, reference_y) = (px + col / EIGHTHS, py + row / EIGHTHS);
        reference_x > -size
            && reference_y > -size
            && reference_x < self.width as i32
            && reference_y < self.height as i32
    }

    /// Fill open selectable entries from the bank, newest first, skipping
    /// vectors listed already (budget permitting) and vectors whose
    /// reference block would lie wholly outside the picture (AVM
    /// `add_ref_mv_bank_candidates`, `check_rmb_cand`).
    fn add_bank_candidates(
        &self,
        stack: &mut Stack,
        (px, py): (i32, i32),
        size: i32,
        reference: u8,
    ) {
        let limit = self.config.entries();
        for vector in self.bank.single[usize::from(reference)].newest_first() {
            if stack.count >= limit {
                break;
            }
            if stack.is_new(vector) && self.reaches_picture((px, py), size, vector) {
                stack.push(vector);
            }
        }
    }

    /// Store the final absolute vector of the inter block of side `size` at
    /// `(x, y)` after it has been coded. `is_new`: coded as NEWMV (counted by
    /// later mode contexts).
    /// # Errors
    /// Rejects repeated blocks, invalid geometry, or non-quarter-pel vectors.
    pub fn commit(
        &mut self,
        x: usize,
        y: usize,
        size: usize,
        vector: Vector,
        is_new: bool,
    ) -> Result<()> {
        let motion = BlockMotion::Single {
            vector,
            is_new,
            reference: 0,
        };
        self.commit_motion(x, y, size, motion)
    }

    /// Store the final motion of the inter block of side `size` at `(x, y)`
    /// after it has been coded.
    /// # Errors
    /// Rejects repeated blocks, invalid geometry, or non-quarter-pel vectors.
    pub fn commit_motion(
        &mut self,
        x: usize,
        y: usize,
        size: usize,
        motion: BlockMotion,
    ) -> Result<()> {
        let (vectors, new, reference) = match motion {
            BlockMotion::Single {
                vector,
                is_new,
                reference,
            } => ([vector, vector], NewVectors::of(is_new, false), reference),
            BlockMotion::Compound { pair, new } => ([pair.0, pair.1], new, 0),
        };
        if usize::from(reference) >= self.references {
            return Err(DecodeError::Malformed("AV2 reference rank"));
        }
        if !vectors.iter().all(|&vector| is_storable(vector)) {
            // Odd eighth-sample components are legal: a projected
            // predictor selected as is keeps them.
            return Err(DecodeError::Malformed("AV2 MV grid entry"));
        }
        let entry = Entry {
            first: Narrow::new(vectors[0]),
            second: matches!(motion, BlockMotion::Compound { .. }).then(|| Narrow::new(vectors[1])),
            new,
            reference,
        };
        self.fill(x, y, size, Some(entry))?;
        if self.config.ref_mv_bank {
            self.bank.update(entry);
        }
        Ok(())
    }

    /// Record a coded intra block, which provides no motion candidates.
    /// # Errors
    /// Rejects repeated blocks and invalid geometry.
    pub fn commit_intra(&mut self, x: usize, y: usize, size: usize) -> Result<()> {
        self.fill(x, y, size, None)
    }

    /// Note the cells of the square of side `size` at `(x, y)` (inside the
    /// picture) and the bank, whose updates follow the coding order.
    pub(crate) fn save_square(&self, (x, y): (usize, usize), size: usize, saved: &mut SavedMotion) {
        nc_common::cell_grid::save_rect(
            &self.cells,
            (self.width / CELL, self.height / CELL),
            (y / CELL, x / CELL),
            (size / CELL, size / CELL),
            &mut saved.cells,
        );
        saved.bank.clone_from(&self.bank);
    }

    /// Put back what [`Self::save_square`] noted of the same square.
    pub(crate) fn restore_square(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        saved: &SavedMotion,
    ) {
        self.last.set(None);
        self.last_pairs.set(None);
        nc_common::cell_grid::restore_rect(
            &mut self.cells,
            (self.width / CELL, self.height / CELL),
            (y / CELL, x / CELL),
            (size / CELL, size / CELL),
            &saved.cells,
        );
        self.bank.clone_from(&saved.bank);
    }

    fn fill(&mut self, x: usize, y: usize, size: usize, motion: Option<Entry>) -> Result<()> {
        self.last.set(None);
        self.last_pairs.set(None);
        self.check_origin(x, y, size)?;
        let stride = self.width / CELL;
        // The cells inside the picture (a block may cross its edge).
        let (right, bottom) = ((x + size).min(self.width), (y + size).min(self.height));
        // Row slices, not a flat index iterator: one bounds check a row
        // instead of one a cell (the iterator chain cost 0.4% of decoding
        // our 1080p stream).
        let rows = y / CELL..bottom / CELL;
        let row_cells = |row: usize| row * stride + x / CELL..row * stride + right / CELL;
        if rows.clone().any(|row| {
            self.cells[row_cells(row)]
                .iter()
                .any(|&cell| cell != Cell::Uncoded)
        }) {
            return Err(DecodeError::Malformed("AV2 MV grid entry"));
        }
        let column = u16::try_from(x).expect("checked against the picture width");
        for row in rows {
            self.cells[row_cells(row)].fill(Cell::Coded { column, motion });
        }
        Ok(())
    }
}

const MODE: [[u16; 3]; 5] = [
    [22725, 21668, 0],
    [11207, 11010, 0],
    [7357, 7054, 0],
    [18651, 18427, 0],
    [14480, 14191, 0],
];
/// AVM `default_drl_cdf[type][context]` (inverse), for ranking and for
/// fixed-probability coding.
const DRL: [[u16; 5]; DRL_MODEL_TYPES] = [
    [17047, 11653, 13201, 15166, 19449],
    [14076, 13425, 14561, 14860, 14464],
    [10611, 9535, 9986, 10415, 10311],
];

/// The DRL symbols of `index`: (model type, symbol) for each coded
/// decision, ending with a 0 unless the index is the last entry
/// (AVM `read_drl_idx`).
fn drl_symbols(max_drl_bits: u8, index: usize) -> impl Iterator<Item = (usize, usize)> {
    (0..drl_steps(max_drl_bits, index)).map(move |step| drl_symbol(step, index))
}

/// Number of DRL decisions, ending at the selected entry or the list limit.
const fn drl_steps(max_drl_bits: u8, index: usize) -> usize {
    let limit = max_drl_bits as usize;
    if index < limit { index + 1 } else { limit }
}

/// The fixed alphabet family and decision at one DRL step.
const fn drl_symbol(step: usize, index: usize) -> (usize, usize) {
    let last = DRL_MODEL_TYPES - 1;
    let kind = if step < last { step } else { last };
    (kind, (index > step) as usize)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ModeRates {
    mode: [f32; InterMode::ALL.len()],
    drl: [f32; MAX_STACK],
}

/// Mode decision uses the fixed syntax CDFs. Build the rates once with
/// the shared probability estimator, including the same DRL symbols and
/// addition order as coding. The adaptive writer uses its own live models.
static MODE_RATES: [[ModeRates; MODE.len()]; MAX_STACK] = {
    let empty = ModeRates {
        mode: [0.0; InterMode::ALL.len()],
        drl: [0.0; MAX_STACK],
    };
    let mut rates = [[empty; MODE.len()]; MAX_STACK];
    let mut limit = 0;
    while limit < MAX_STACK {
        let mut context = 0;
        while context < MODE.len() {
            let row = &mut rates[limit][context];
            let mut symbol = 0;
            while symbol < row.mode.len() {
                row.mode[symbol] = symbol_bits(&MODE[context], symbol);
                symbol += 1;
            }
            let mut index = 0;
            while index < MAX_STACK {
                let mut step = 0;
                let mut sum = -0.0;
                while step < drl_steps(limit as u8, index) {
                    let (kind, bit) = drl_symbol(step, index);
                    sum += symbol_bits(&[DRL[kind][context], 0], bit);
                    step += 1;
                }
                row.drl[index] = sum;
                index += 1;
            }
            context += 1;
        }
        limit += 1;
    }
    rates
};

/// Bits of the cheapest way to signal an existing vector under the
/// writer's current probabilities: `GLOBALMV`, or `NEARMV` with DRL index 0
/// (one DRL decision, as `max_drl_bits` is at least 1), at the cheapest
/// mode context. For the planner's per-leaf cost.
#[must_use]
pub fn cheapest_reuse_bits(writer: &Writer) -> f32 {
    const FIRST_DRL_TYPE: usize = 0;
    (0..MODE.len())
        .map(|context| {
            let mode = writer.current(&MODE[context], |m| &m.inter_mode[context]);
            let drl = writer.current(&[DRL[FIRST_DRL_TYPE][context], 0], |m| {
                &m.drl[FIRST_DRL_TYPE][context]
            });
            let global = symbol_bits(&mode, InterMode::Global.symbol());
            let near = symbol_bits(&mode, InterMode::Near.symbol()) + symbol_bits(&drl, 0);
            global.min(near)
        })
        .fold(f32::INFINITY, f32::min)
}

/// Code the single-reference inter mode with its neighbor-derived context.
/// # Errors
/// Rejects invalid contexts and propagates entropy errors.
pub fn write_inter_mode(writer: &mut Writer, context: u8, mode: InterMode) -> Result<()> {
    let cdf = MODE
        .get(usize::from(context))
        .ok_or(DecodeError::Malformed("AV2 MV mode context"))?;
    writer.model(mode.symbol(), cdf, |m| {
        &mut m.inter_mode[usize::from(context)]
    })
}

/// Decode the single-reference inter mode.
/// # Errors
/// Rejects invalid contexts and entropy errors.
pub fn read_inter_mode(reader: &mut Reader<'_>, context: u8) -> Result<InterMode> {
    let cdf = MODE
        .get(usize::from(context))
        .ok_or(DecodeError::Malformed("AV2 MV mode context"))?;
    let symbol = reader.model(cdf, |m| &mut m.inter_mode[usize::from(context)])?;
    Ok(InterMode::ALL[symbol])
}

/// Approximate bits of the inter mode and DRL syntax, for mode ranking.
#[must_use]
pub fn mode_bits(candidates: Candidates, mode: InterMode, index: usize) -> f32 {
    let drl = if mode.has_drl() {
        candidates.rates.drl[index]
    } else {
        0.0
    };
    candidates.rates.mode[mode.symbol()] + drl
}

/// Write DRL index `index` (`max_drl_bits` decisions at most).
/// # Errors
/// Rejects an underived index or invalid context and propagates entropy
/// errors.
pub fn write_drl(writer: &mut Writer, candidates: Candidates, index: usize) -> Result<()> {
    let context = usize::from(candidates.mode_context);
    if index >= usize::from(candidates.count) || context >= MODE.len() {
        return Err(DecodeError::Malformed("AV2 DRL index"));
    }
    for (kind, symbol) in drl_symbols(candidates.max_drl_bits, index) {
        writer.model(symbol, &[DRL[kind][context], 0], |m| {
            &mut m.drl[kind][context]
        })?;
    }
    Ok(())
}

/// Read a DRL index (AVM `read_drl_idx`). Indices past the derived entries
/// are legal and name zero vectors.
/// # Errors
/// Rejects an invalid context and entropy errors.
pub fn read_drl(reader: &mut Reader<'_>, candidates: Candidates) -> Result<usize> {
    let context = usize::from(candidates.mode_context);
    if context >= MODE.len() {
        return Err(DecodeError::Malformed("AV2 DRL context"));
    }
    let mut index = 0;
    while index < usize::from(candidates.max_drl_bits) {
        let kind = index.min(DRL_MODEL_TYPES - 1);
        if reader.model(&[DRL[kind][context], 0], |m| &mut m.drl[kind][context])? == 0 {
            break;
        }
        index += 1;
    }
    Ok(index)
}
#[cfg(test)]
mod tests {
    use super::*;
    const REFERENCE_HASHES: [u64; 20] = [
        18_108_579_133_170_363_140,
        18_108_579_133_170_363_140,
        18_108_579_133_170_363_140,
        18_108_579_133_170_363_140,
        1_347_904_059_069_687_898,
        15_521_649_158_962_192_692,
        6_452_403_573_578_437_995,
        16_277_340_703_219_229_390,
        6_600_393_617_970_150_283,
        6_539_078_507_857_285_089,
        730_523_105_399_700_258,
        17_786_036_967_685_468_393,
        13_695_811_693_275_090_668,
        17_861_732_359_718_822_651,
        5_355_437_261_173_124_684,
        656_526_331_992_512_881,
        6_489_671_396_705_318_174,
        7_725_099_750_821_090_629,
        942_966_438_731_786_527,
        4_975_158_960_919_833_534,
    ];

    /// AVM traces of the six-entry list with the reference MV bank (the
    /// whole list), from `tools/codegen/check_av2_mv_refs.py`.
    const FULL_LIST_HASHES: [u64; 20] = [
        10_124_604_356_780_897_156,
        10_124_604_356_780_897_156,
        10_124_604_356_780_897_156,
        10_124_604_356_780_897_156,
        14_872_152_748_070_535_610,
        6_348_782_961_930_729_898,
        17_457_308_889_268_577_101,
        8_069_586_520_036_873_239,
        14_571_438_519_859_541_643,
        12_682_055_044_823_212_259,
        2_038_814_211_512_361_940,
        4_576_082_905_058_028_793,
        10_871_935_114_642_004_332,
        9_911_531_742_396_180_873,
        207_988_313_197_210_709,
        12_461_661_955_524_228_393,
        2_583_631_729_601_320_958,
        786_343_296_595_360_182,
        5_409_526_391_379_836_242,
        12_329_721_540_583_931_873,
    ];

    /// The vector a trace commits for its `step`-th block under `pattern`
    /// (as the oracle's `leaf`): `(vector, is_new)`.
    fn trace_vector(pattern: i32, step: i32) -> ((i32, i32), bool) {
        match pattern {
            1 if step % 3 != 0 => ((((step / 3) % 3 - 1) * 16, ((step / 5) % 3 - 1) * 16), true),
            2 => (
                (((step * 37) % 129 - 64) * 16, ((step * 53) % 129 - 64) * 16),
                true,
            ),
            3 if step % 2 != 0 => ((((step * 17) % 5 - 2) * 2, ((step * 11) % 5 - 2) * 2), true),
            _ => ((0, 0), false),
        }
    }

    /// Hashes of the candidate lists of every 8×8 block (coding order) over
    /// the oracle's pictures and vector patterns, `record` choosing the
    /// values each list contributes.
    fn trace_hashes(config: ListConfig, record: impl Fn(&Candidates) -> Vec<i32>) -> Vec<u64> {
        let mut hashes = Vec::new();
        for (width, height) in [(8, 8), (24, 16), (64, 64), (72, 40), (128, 136)] {
            for pattern in 0..4 {
                let mut grid = ReferenceGrid::new(width, height, config).unwrap();
                let mut hash = nc_common::FNV1A_OFFSET;
                let mut step = 0_i32;
                crate::partition::write_8x8(&mut Writer::new(), width, height, |_, x, y| {
                    if x.is_multiple_of(SUPERBLOCK) && y.is_multiple_of(SUPERBLOCK) {
                        grid.begin_superblock(x, y)?;
                    }
                    let c = grid.candidates(x, y, 8)?;
                    for value in record(&c) {
                        hash = nc_common::fnv1a_step(hash, u64::from(value as u32));
                    }
                    let (vector, is_new) = trace_vector(pattern, step);
                    grid.commit(x, y, 8, vector, is_new)?;
                    step += 1;
                    Ok(())
                })
                .unwrap();
                hashes.push(hash);
            }
        }
        hashes
    }

    #[test]
    fn matches_original_avm_mv_reference_and_context_traces() {
        let basic = trace_hashes(ListConfig::BASIC, |c| {
            vec![
                i32::from(c.count),
                c.vectors[0].0,
                c.vectors[0].1,
                c.vectors[1].0,
                c.vectors[1].1,
                i32::from(c.mode_context),
            ]
        });
        assert_eq!(basic, REFERENCE_HASHES);
        let full_config = ListConfig {
            max_drl_bits: 5,
            ref_mv_bank: true,
        };
        let full = trace_hashes(full_config, |c| {
            let vectors = c.vectors.iter().flat_map(|&(row, col)| [row, col]);
            std::iter::once(i32::from(c.count))
                .chain(vectors)
                .chain([i32::from(c.mode_context)])
                .collect()
        });
        assert_eq!(full, FULL_LIST_HASHES);
    }

    #[test]
    fn fixed_mode_rate_cache_matches_the_symbol_walk() {
        for limit in DRL_BITS {
            for (context, mode_cdf) in MODE.iter().enumerate() {
                let list = Candidates::new([(0, 0); MAX_STACK], 1, limit, context as u8);
                for index in 0..=usize::from(limit) {
                    for mode in InterMode::ALL {
                        let drl = if mode.has_drl() {
                            drl_symbols(limit, index)
                                .map(|(kind, symbol)| symbol_bits(&[DRL[kind][context], 0], symbol))
                                .sum()
                        } else {
                            0.0
                        };
                        let expected = symbol_bits(mode_cdf, mode.symbol()) + drl;
                        assert_eq!(mode_bits(list, mode, index).to_bits(), expected.to_bits());
                    }
                }
            }
        }
    }

    #[test]
    fn cheapest_reuse_is_the_cheapest_mode_context() {
        let writer = Writer::new();
        let cheapest = cheapest_reuse_bits(&writer);
        for context in 0..MODE.len() {
            let c = Candidates::new([(0, 0); MAX_STACK], 1, 1, context as u8);
            let near = mode_bits(c, InterMode::Near, 0);
            let global = mode_bits(c, InterMode::Global, 0);
            assert!(cheapest <= near.min(global) + 1e-4, "context {context}");
        }
        assert!(cheapest > 0.0);
    }

    #[test]
    fn mode_drl_entropy_and_invalid_state() {
        let mut writer = Writer::new();
        for mode_context in 0..5 {
            for mode in [InterMode::Global, InterMode::New] {
                let c = Candidates::new(
                    [(0, 0), (16, -16), (0, 0), (0, 0), (0, 0), (0, 0)],
                    2,
                    1,
                    mode_context,
                );
                write_inter_mode(&mut writer, mode_context, mode).unwrap();
                for index in 0..2 {
                    write_drl(&mut writer, c, index).unwrap();
                }
            }
        }
        let packet = writer.finish();
        let mut reader = Reader::new(&packet).unwrap();
        for mode_context in 0..5 {
            for mode in [InterMode::Global, InterMode::New] {
                let c = Candidates::new(
                    [(0, 0), (16, -16), (0, 0), (0, 0), (0, 0), (0, 0)],
                    2,
                    1,
                    mode_context,
                );
                assert_eq!(read_inter_mode(&mut reader, mode_context).unwrap(), mode);
                for index in 0..2 {
                    assert_eq!(read_drl(&mut reader, c).unwrap(), index);
                }
            }
        }
        let mut grid = ReferenceGrid::new(16, 16, ListConfig::BASIC).unwrap();
        assert!(grid.candidates(8, 8, 8).is_err());
        // A block may cross the picture edge and code an odd eighth-sample
        // vector (other encoders' streams); it may not start outside.
        assert!(grid.candidates(0, 0, 32).is_ok());
        assert!(grid.candidates(16, 0, 8).is_err());
        assert!(grid.commit(0, 0, 8, (i32::MAX, 0), false).is_err());
        grid.commit(0, 0, 8, (0, 0), false).unwrap();
        assert!(grid.commit(0, 0, 8, (0, 0), false).is_err());
        assert!(grid.commit(0, 0, 16, (0, 0), false).is_err());
    }

    /// In a picture 4096 samples wide, the reference clamp of a block at
    /// the left edge lets a projected predictor reach 32896 eighths, past
    /// the stored range: the encoder must neither signal such an entry as
    /// is nor pick a skip pair holding one, and still codes the block.
    #[test]
    fn clamped_entries_beyond_the_stored_range_are_not_selected() {
        let grid = ReferenceGrid::new(4096, 64, ListConfig::BASIC).unwrap();
        let clamped = grid.clamp_reference((0, 0), 64, (0, i32::from(i16::MAX) * 2));
        assert!(clamped.1 > MAX_COMPONENT && !is_storable(clamped));
        let list = Candidates::new([clamped, (0, 0), (0, 0), (0, 0), (0, 0), (0, 0)], 2, 1, 0);
        assert_eq!(crate::block_coder::choose_signalling(list, clamped), None);
        assert!(crate::block_coder::choose_signalling(list, (0, 0)).is_some());
        assert!(is_storable((-MAX_COMPONENT, MAX_COMPONENT)));
    }

    /// A skip-mode block may cross the picture's right or bottom edge
    /// (other encoders' streams), as a single-reference block may.
    #[test]
    fn pair_candidates_take_edge_crossing_blocks() {
        let mut grid = ReferenceGrid::new(72, 40, ListConfig::BASIC).unwrap();
        grid.set_reference_distances(&[1, 2]).unwrap();
        grid.begin_superblock(0, 0).unwrap();
        assert!(grid.pair_candidates(0, 0, 64).is_ok());
        assert!(grid.pair_candidates(72, 0, 8).is_err());
    }
}
