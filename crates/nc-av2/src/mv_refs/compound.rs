//! The compound reference list (AVM v1.0.0 `av2_find_mv_refs`, the compound
//! paths of `setup_ref_mv_list`, `add_ref_mv_candidate`,
//! `fill_mvp_from_derived_smvp`, `add_ref_mv_bank_candidates`,
//! `check_rmb_cand` and `insert_mvp_candidate`; `av2/common/mvref_common.c`),
//! which compound blocks and skip mode select from, and the compound
//! modes' syntax.
//!
//! A frame's compound blocks all use one pair of references: rank 0 with
//! rank 1 in a frame of two, rank 0 with itself in a frame of one (where
//! only skip mode averages). The list is built from the same spatial scan
//! as the single-reference list ([`ReferenceGrid::scan`]), in this order:
//!
//! 1. compound neighbours add their vector pair;
//! 2. single-reference neighbours instead derive pairs: each one is paired
//!    with the first vector seen before it into the other reference (AVM
//!    `single_mv` and `derived_mv_stack`, with their own small capacity and
//!    comparison budgets); the derived pairs fill open selectable entries;
//! 3. the compound bank (recent pairs of the superblock row), when enabled;
//! 4. clamping of both vectors, then the global pair (zero, zero), then for
//!    blocks larger than 32×32 the row/column combinations of the first
//!    three entries, taken for both vectors alike.
//!
//! Skip mode and the compound modes that code the first vector's
//! difference take their predictors from this list, one entry for both
//! vectors; `NEAR_NEARMV` and `NEAR_NEWMV` name one entry per vector, each in
//! its own reference's single-reference list (dav2d `recon_b`).
//!
//! Temporal, trajectory, TIP and warp candidates are disabled by the
//! sequence. See `THIRD_PARTY.md` for reference terms.
use super::{
    BlockKey, DRL, DRL_MODEL_TYPES, EXTENSION_PAIRS, Entry, MAX_PRUNE_COMPARISONS, MAX_STACK,
    MIN_EXTENSION_SIDE, NewVectors, Pair, ReferenceGrid, Vector, drl_symbols,
};
use crate::entropy::{Reader, Writer};
use nc_common::decode::Result;
use nc_encoder::symbol_cost::symbol_bits;

/// AVM `MAX_DR_STACK_SIZE`: derived pairs and single vectors kept (and
/// the single-reference list's projected vectors).
pub(super) const DERIVED_CAPACITY: usize = 4;
/// AVM `MAX_DR_PR_NUM`: duplicate comparisons the derived-pair,
/// single-vector and projected-vector lists may each spend; later entries
/// are added unpruned.
pub(super) const DERIVED_PRUNE_COMPARISONS: u32 = 2;

/// AVM `default_skip_drl_cdf[idx]` (inverse): the skip-mode DRL
/// decisions, by position (the third and later share the last model).
const SKIP_DRL: [u16; 3] = [11134, 15392, 14336];
/// AVM `default_skip_mode_cdfs[ctx]` (inverse), by the number of skip-mode
/// neighbours.
pub const SKIP_MODE: [[u16; 2]; 3] = [[1804, 0], [10999, 0], [20284, 0]];

/// The skip-mode DRL decisions of `index`: (model, symbol) for each coded
/// decision, ending with a 0 unless the index is the last entry (AVM
/// `read_drl_idx` with `skip_drl_cdf`; dav2d `skip_mode_drl_idx`).
fn skip_drl_symbols(max_drl_bits: u8, index: usize) -> impl Iterator<Item = (usize, usize)> {
    (0..usize::from(max_drl_bits).min(index + 1))
        .map(move |step| (step.min(SKIP_DRL.len() - 1), usize::from(index > step)))
}

/// Write skip-mode DRL index `index`.
/// # Errors
/// Rejects an index beyond the DRL size and propagates entropy errors.
pub fn write_skip_drl(writer: &mut Writer, max_drl_bits: u8, index: usize) -> Result<()> {
    if index > usize::from(max_drl_bits) {
        return Err(nc_common::decode::DecodeError::Malformed(
            "AV2 skip-mode DRL index",
        ));
    }
    for (kind, symbol) in skip_drl_symbols(max_drl_bits, index) {
        writer.model(symbol, &[SKIP_DRL[kind], 0], |m| &mut m.skip_drl[kind])?;
    }
    Ok(())
}

/// The bits of [`write_skip_drl`].
pub(crate) fn skip_drl_bits(writer: &Writer, max_drl_bits: u8, index: usize) -> f32 {
    skip_drl_symbols(max_drl_bits, index)
        .map(|(kind, symbol)| {
            let model = writer.current(&[SKIP_DRL[kind], 0], |m| &m.skip_drl[kind]);
            symbol_bits(&model, symbol)
        })
        .sum()
}

/// Read a skip-mode DRL index.
/// # Errors
/// Propagates entropy errors.
pub fn read_skip_drl(reader: &mut Reader<'_>, max_drl_bits: u8) -> Result<usize> {
    let mut index = 0;
    while index < usize::from(max_drl_bits) {
        let kind = index.min(SKIP_DRL.len() - 1);
        if reader.model(&[SKIP_DRL[kind], 0], |m| &mut m.skip_drl[kind])? == 0 {
            break;
        }
        index += 1;
    }
    Ok(index)
}

/// A block's compound references.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PairCandidates {
    /// Eighth-pel `(this_mv, comp_mv)` pairs. Entries from `count` on are
    /// zero: AVM initialises the list to zero vectors, and a DRL index may
    /// name any of the `max_drl_bits + 1` entries.
    pub pairs: [Pair; MAX_STACK],
    /// Derived selectable entries, 1..=`max_drl_bits + 1`.
    pub count: u8,
    /// The sequence's DRL size.
    pub max_drl_bits: u8,
    /// The compound mode and DRL context, in 0..=4 (skip mode has its own
    /// models).
    pub mode_context: u8,
}

impl PairCandidates {
    /// The pair DRL index `index` names (zero vectors past the derived
    /// entries).
    #[must_use]
    pub fn pair(&self, index: usize) -> Pair {
        self.pairs[index.min(MAX_STACK - 1)]
    }
}

/// A list of `N` entries under construction whose duplicate check spends
/// at most `budget` comparisons (AVM `ref_mv_stack` with `drl_pr_count`,
/// `derived_mv_stack` with `drl_dr_pr_count`, `single_mv` with
/// `drl_dr_single_pr_count`).
#[derive(Debug)]
pub(super) struct Pruned<T, const N: usize> {
    entries: [T; N],
    count: usize,
    comparisons: u32,
    budget: u32,
}

impl<T: Copy + PartialEq + Default, const N: usize> Pruned<T, N> {
    pub(super) fn new(budget: u32) -> Self {
        Self {
            entries: [T::default(); N],
            count: 0,
            comparisons: 0,
            budget,
        }
    }

    /// Whether `entry` is not yet listed; while the budget lasts every
    /// comparison counts against it, after that nothing is pruned.
    fn is_new(&mut self, entry: T) -> bool {
        if self.comparisons >= self.budget {
            return true;
        }
        for &listed in &self.entries[..self.count] {
            self.comparisons += 1;
            if listed == entry {
                return false;
            }
        }
        true
    }

    /// Append `entry` unless it is listed (budget permitting) or the list
    /// holds `limit` entries already. AVM compares before it checks for
    /// room.
    pub(super) fn add(&mut self, entry: T, limit: usize) {
        if self.is_new(entry) && self.count < limit.min(N) {
            self.push(entry);
        }
    }

    fn push(&mut self, entry: T) {
        self.entries[self.count] = entry;
        self.count += 1;
    }

    pub(super) fn listed(&self) -> &[T] {
        &self.entries[..self.count]
    }
}

impl ReferenceGrid {
    /// Derive the compound references before coding the block of side
    /// `size` at `(x, y)`.
    /// # Errors
    /// Rejects invalid geometry or missing mandatory above/left neighbours.
    pub fn pair_candidates(&self, x: usize, y: usize, size: usize) -> Result<PairCandidates> {
        let key: BlockKey = (x, y, size);
        if let Some((cached, candidates)) = self.last_pairs.get()
            && cached == key
        {
            return Ok(candidates);
        }
        let candidates = self.derive_pair_candidates(x, y, size)?;
        self.last_pairs.set(Some((key, candidates)));
        Ok(candidates)
    }

    fn derive_pair_candidates(&self, x: usize, y: usize, size: usize) -> Result<PairCandidates> {
        // Like a single-reference block, a compound one may cross the
        // picture's right or bottom edge (other encoders' streams).
        self.check_origin(x, y, size)?;
        let (px, py) = (x as i32, y as i32);
        let spatial = self.scan(x, y, size)?;
        let limit = self.config.entries();
        let mut stack = Pruned::<Pair, MAX_STACK>::new(MAX_PRUNE_COMPARISONS);
        let mut derived = Pruned::<Pair, DERIVED_CAPACITY>::new(DERIVED_PRUNE_COMPARISONS);
        let mut singles = Pruned::<Single, DERIVED_CAPACITY>::new(DERIVED_PRUNE_COMPARISONS);
        let second_rank = self.second_rank();
        let mode_context = spatial.mode_context(|entry| entry.pair().map(|_| entry.new.any()));
        for entry in spatial.entries.into_iter().flatten() {
            // AVM `scan_blk_mbmi` stops looking once the list is full.
            if stack.count >= MAX_STACK {
                continue;
            }
            scan_entry(entry, second_rank, &mut stack, &mut derived, &mut singles);
        }
        if stack.count < limit {
            for &pair in derived.listed() {
                stack.add(pair, limit);
            }
        }
        if self.config.ref_mv_bank {
            for pair in self.bank.compound.newest_first() {
                if stack.count >= limit {
                    break;
                }
                if stack.is_new(pair)
                    && self.reaches_picture((px, py), size as i32, pair.0)
                    && self.reaches_picture((px, py), size as i32, pair.1)
                {
                    stack.push(pair);
                }
            }
        }
        for pair in &mut stack.entries[..stack.count] {
            *pair = (
                self.clamp_reference((px, py), size, pair.0),
                self.clamp_reference((px, py), size, pair.1),
            );
        }
        stack.add(((0, 0), (0, 0)), MAX_STACK);
        if size >= MIN_EXTENSION_SIDE {
            let original = stack.count;
            for (row, col) in EXTENSION_PAIRS {
                if row.max(col) < original {
                    let (a, b) = (stack.entries[row], stack.entries[col]);
                    stack.add(((a.0.0, b.0.1), (a.1.0, b.1.1)), MAX_STACK);
                }
            }
        }
        Ok(PairCandidates {
            pairs: stack.entries,
            count: stack.count.min(limit) as u8,
            max_drl_bits: self.config.max_drl_bits,
            mode_context,
        })
    }
}

/// A single-reference neighbour's vector and its reference rank.
type Single = (Vector, u8);

/// One spatial neighbour's contribution to the compound list of ranks 0 and
/// `second_rank` (AVM `add_ref_mv_candidate`): a compound neighbour's pair,
/// or a single neighbour's vector paired with the first one seen before it
/// into the other reference.
fn scan_entry(
    entry: Entry,
    second_rank: u8,
    stack: &mut Pruned<Pair, MAX_STACK>,
    derived: &mut Pruned<Pair, DERIVED_CAPACITY>,
    singles: &mut Pruned<Single, DERIVED_CAPACITY>,
) {
    if let Some(pair) = entry.pair() {
        stack.add(pair, MAX_STACK);
        return;
    }
    let vector = entry.vector();
    // Ranks 0 and `second_rank` are the only ones a frame has.
    let is_first = entry.reference == 0;
    let other = if is_first { second_rank } else { 0 };
    let paired = singles.listed().iter().find(|&&(_, rank)| rank == other);
    if let Some(&(paired, _)) = paired {
        let pair = if is_first {
            (vector, paired)
        } else {
            (paired, vector)
        };
        derived.add(pair, DERIVED_CAPACITY);
    }
    singles.add((vector, entry.reference), DERIVED_CAPACITY);
}

/// How a compound block's vectors are signalled (AVM
/// `inter_compound_mode`, in symbol order): each a DRL entry's (`Near`) or
/// one plus a coded difference (`New`). The mode that codes one difference
/// for both, `JOINT_NEWMV`, is not coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PairMode {
    NearNear,
    NearNew,
    NewNear,
    GlobalGlobal,
    NewNew,
}

impl PairMode {
    const COUNT: usize = 5;

    /// Which vectors have a coded difference.
    pub const fn new_vectors(self) -> NewVectors {
        NewVectors::of(
            matches!(self, Self::NewNear | Self::NewNew),
            matches!(self, Self::NearNew | Self::NewNew),
        )
    }

    /// Whether either has.
    pub const fn has_difference(self) -> bool {
        matches!(self, Self::NearNew | Self::NewNear | Self::NewNew)
    }

    /// DRL indices coded: one per vector where the first is not `New`, else
    /// one that both share (AVM `has_second_drl`).
    pub const fn drl_indices(self) -> usize {
        match self {
            Self::NearNear | Self::NearNew => 2,
            Self::NewNear | Self::NewNew => 1,
            Self::GlobalGlobal => 0,
        }
    }
}

/// A compound mode with each vector's DRL index and the entry it names, which
/// is the vector or what its difference is coded from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PairSignal {
    pub mode: PairMode,
    pub indices: [usize; 2],
    pub entries: Pair,
}

impl PairSignal {
    /// Write the mode and DRL indices of a block with this context and
    /// the sequence's DRL size. `symmetric`: the frame's two references lie equally far on either
    /// side.
    /// # Errors
    /// Propagates entropy errors.
    pub fn write(
        self,
        writer: &mut Writer,
        (mode_context, max_drl_bits): (u8, u8),
        symmetric: bool,
    ) -> Result<()> {
        let context = usize::from(mode_context);
        let joint = joint_context(symmetric);
        writer.model(0, &COMPOUND_JOINT[joint], |m| &mut m.compound_joint[joint])?;
        writer.model(self.mode as usize, &COMPOUND_MODE[context], |m| {
            &mut m.compound_mode[context]
        })?;
        for &index in &self.indices[..self.mode.drl_indices()] {
            for (kind, symbol) in drl_symbols(max_drl_bits, index) {
                writer.model(symbol, &[DRL[kind][context], 0], |m| {
                    &mut m.drl[kind][context]
                })?;
            }
        }
        Ok(())
    }
}

/// The context of the flag that one difference serves both vectors.
const fn joint_context(symmetric: bool) -> usize {
    !symmetric as usize
}

/// AVM `default_inter_compound_mode_is_joint_cdf` (inverse).
const COMPOUND_JOINT: [[u16; 2]; 2] = [[8048, 0], [4, 0]];
/// AVM `default_inter_compound_mode_non_joint_type_cdf` (inverse).
const COMPOUND_MODE: [[u16; PairMode::COUNT]; 5] = [
    [20591, 12767, 9575, 8320, 0],
    [11576, 7651, 4962, 4820, 0],
    [5989, 4044, 2576, 2519, 0],
    [20262, 14897, 11473, 11379, 0],
    [15820, 12433, 10186, 10151, 0],
];

/// The bits of a compound block's mode and DRL indices at its context, read
/// from the models once for the many pairs a block prices.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PairRates {
    mode: [f32; PairMode::COUNT],
    drl: [f32; MAX_STACK],
}

impl PairRates {
    /// The current rates of a block with `candidates`.
    pub fn new(writer: &Writer, candidates: &PairCandidates, symmetric: bool) -> Self {
        let context = usize::from(candidates.mode_context);
        let joint = joint_context(symmetric);
        let not_joint = symbol_bits(
            &writer.current(&COMPOUND_JOINT[joint], |m| &m.compound_joint[joint]),
            0,
        );
        let modes = writer.current(&COMPOUND_MODE[context], |m| &m.compound_mode[context]);
        let steps: [[f32; 2]; DRL_MODEL_TYPES] = std::array::from_fn(|kind| {
            let model = writer.current(&[DRL[kind][context], 0], |m| &m.drl[kind][context]);
            [symbol_bits(&model, 0), symbol_bits(&model, 1)]
        });
        Self {
            mode: std::array::from_fn(|symbol| not_joint + symbol_bits(&modes, symbol)),
            drl: std::array::from_fn(|index| {
                drl_symbols(candidates.max_drl_bits, index)
                    .map(|(kind, symbol)| steps[kind][symbol])
                    .sum()
            }),
        }
    }

    /// The bits of `signal`, without any difference.
    pub fn bits(&self, signal: PairSignal) -> f32 {
        let indices = &signal.indices[..signal.mode.drl_indices()];
        self.mode[signal.mode as usize] + indices.iter().map(|&i| self.drl[i]).sum::<f32>()
    }
}
