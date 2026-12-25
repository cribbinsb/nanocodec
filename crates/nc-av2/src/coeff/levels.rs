//! Scan orders, coefficient regions and level-dependent contexts inside one
//! transform block, for the 2D (DCT/WHT) transform class.
//!
//! Reimplements AVM v1.0.0 `av2/common/scan.c` default scans and the
//! `txb_common.h` helpers `get_lf_limits`, `get_lower_levels_ctx_eob`,
//! `get_lower_levels_ctx_2d`, `get_lower_levels_ctx_lf_2d` (and chroma
//! variants), `get_br_ctx_2d`, `get_br_lf_ctx_2d`, `get_br_ctx_2d_chroma`
//! and `get_lp2tx_ctx`. Neighbours outside the block read as zero, like
//! AVM's padded level buffers.
use super::{PLANE_V, PLANE_Y, TxSize};
use nc_dsp::Dsp;

/// Largest low-range increment: one four-symbol model (AVM `COEFF_BASE_RANGE`).
pub(super) const MAX_LOW_RANGE: u32 = 3;
/// Base levels before the low range starts (AVM `NUM_BASE_LEVELS`,
/// `LF_NUM_BASE_LEVELS`).
const BASE_LEVELS: u32 = 2;
const LOW_FREQUENCY_BASE_LEVELS: u32 = 4;
/// Diagonal (row + column) limits of the low-frequency region
/// (AVM `LF_2D_LIM`, `LF_2D_LIM_UV`).
const LUMA_LOW_FREQUENCY_DIAGONALS: usize = 4;
const CHROMA_LOW_FREQUENCY_DIAGONALS: usize = 1;
/// Neighbour levels are clipped before summing: to five in the
/// low-frequency region, three elsewhere, five for low-range contexts
/// (AVM `clip_max5`, `clip_max3`, `MAX_VAL_BR_CTX`).
const LOW_FREQUENCY_CLIP: u32 = 5;
const DEFAULT_CLIP: u32 = 3;
const LOW_RANGE_CLIP: u32 = 5;
/// The largest of the clips: no context tells levels above it apart, so a
/// context state may saturate neighbour levels here.
pub(super) const CONTEXT_LEVEL_CAP: u32 =
    max(max(LOW_FREQUENCY_CLIP, DEFAULT_CLIP), LOW_RANGE_CLIP);
/// Right, below, below-right, two right, two below, as (row, column) steps.
pub(super) const NEIGHBOURS: [(usize, usize); 5] = [(0, 1), (1, 0), (1, 1), (0, 2), (2, 0)];
/// The saturated levels of a coefficient's template neighbours, in the
/// order of [`NEIGHBOURS`] (zero outside the block or not yet coded).
pub(super) type Neighbours = [u8; NEIGHBOURS.len()];
/// Template sizes: luma base contexts use all five neighbours, chroma base
/// and every low-range context the first three.
const LUMA_TEMPLATE: usize = 5;
const SMALL_TEMPLATE: usize = 3;
/// Luma low-frequency base contexts: DC 0..=8, the two first-diagonal
/// positions 9..=15, the rest 16..=20.
const LF_DC_MAX: usize = 8;
const LF_NEAR_DIAGONALS: usize = 2;
const LF_NEAR_MAX: usize = 6;
const LF_NEAR_OFFSET: usize = 9;
const LF_FAR_MAX: usize = 4;
const LF_FAR_OFFSET: usize = 16;
/// Luma default base contexts: magnitude 0..=4 plus a band offset of 0, 5
/// or 10 at diagonals below 6, below 8, and beyond.
const DEFAULT_MAX: usize = 4;
const DEFAULT_BANDS: [(usize, usize); 2] = [(6, 0), (8, 5)];
const DEFAULT_LAST_BAND_OFFSET: usize = 10;
/// Hidden-parity DC contexts: magnitude 0..=4 (AVM
/// `COEFF_BASE_PH_CONTEXTS - 1`).
const HIDDEN_DC_MAX: usize = 4;
/// Chroma base contexts: magnitude 0..=3, V offset by four.
const CHROMA_MAX: usize = 3;
const CHROMA_V_OFFSET: usize = 4;
/// Low-range contexts: magnitude 0..=6 (0..=3 for chroma); luma
/// low-frequency AC positions use the second group of seven.
const LOW_RANGE_MAX: usize = 6;
const CHROMA_LOW_RANGE_MAX: usize = 3;
const LOW_FREQUENCY_AC_LOW_RANGE_OFFSET: usize = 7;
/// Base contexts this derivation produces: the luma low-frequency family's
/// (the largest) run to its far group's last context.
pub(super) const BASE_CONTEXTS: usize = LF_FAR_OFFSET + LF_FAR_MAX + 1;
/// Low-range contexts this derivation produces (luma low-frequency AC's
/// group is the last).
pub(super) const LOW_RANGE_CONTEXTS: usize = LOW_FREQUENCY_AC_LOW_RANGE_OFFSET + LOW_RANGE_MAX + 1;
/// The largest base alphabet: zero to one past the low-frequency base
/// levels.
pub(super) const MAX_BASE_SYMBOLS: usize = LOW_FREQUENCY_BASE_LEVELS as usize + 2;
/// Transform-type EOB contexts: default, end near DC, end near the far corner
/// (AVM `get_lp2tx_ctx` with `lim = 2`).
const TX_TYPE_EOB_DEFAULT: usize = 0;
const TX_TYPE_EOB_NEAR_DC: usize = 1;
const TX_TYPE_EOB_FAR: usize = 2;
const TX_TYPE_EOB_LIMIT: usize = 2;

const fn max(a: u32, b: u32) -> u32 {
    if a > b { a } else { b }
}

const SCAN4: [u16; 16] = diagonal_scan(TxSize::Tx4);
const SCAN8: [u16; 64] = diagonal_scan(TxSize::Tx8);
const SCAN16: [u16; 256] = diagonal_scan(TxSize::Tx16);
const SCAN32: [u16; 1024] = diagonal_scan(TxSize::Tx32);

/// AVM `default_scan_NxN`: anti-diagonals from the DC outwards, each walked
/// from its bottom-left end to its top-right end. Raster positions.
const fn diagonal_scan<const N: usize>(tx: TxSize) -> [u16; N] {
    let width = tx.coded_width();
    let mut scan = [0; N];
    let mut index = 0;
    let mut diagonal = 0;
    while diagonal < 2 * width - 1 {
        let mut row = if diagonal < width {
            diagonal
        } else {
            width - 1
        };
        loop {
            let col = diagonal - row;
            if col >= width {
                break;
            }
            scan[index] = (row * width + col) as u16;
            index += 1;
            if row == 0 {
                break;
            }
            row -= 1;
        }
        diagonal += 1;
    }
    scan
}

/// End-of-block tables of the scans (`nc_dsp::eob_table`).
const EOB4: [u16; 16] = nc_dsp::eob_table(&SCAN4);
const EOB8: [u16; 64] = nc_dsp::eob_table(&SCAN8);
const EOB16: [u16; 256] = nc_dsp::eob_table(&SCAN16);
const EOB32: [u16; 1024] = nc_dsp::eob_table(&SCAN32);

pub(crate) fn eob_table_of(tx: TxSize) -> &'static [u16] {
    match tx {
        TxSize::Tx4 => &EOB4,
        TxSize::Tx8 => &EOB8,
        TxSize::Tx16 => &EOB16,
        TxSize::Tx32 | TxSize::Tx64 => &EOB32,
    }
}

/// End of block of raster `coefficients` (the coded region of `tx`): one
/// past the scan index of the last nonzero coefficient, zero if there is
/// none (nc-dsp's shared end-of-block kernel).
pub(super) fn end_of_block(dsp: &Dsp, coefficients: &[i32], tx: TxSize) -> usize {
    let table = eob_table_of(tx);
    dsp.last_nonzero_wide(&coefficients[..table.len()], table)
}

/// [`end_of_block`] of quantizer output `coefficients` holding exactly
/// `nonzero` nonzero values: an all-zero or DC-only block needs no pass.
pub(super) fn quantized_end_of_block(
    dsp: &Dsp,
    coefficients: &[i32],
    tx: TxSize,
    nonzero: u32,
) -> usize {
    match nonzero {
        0 => 0,
        1 if coefficients[0] != 0 => 1,
        _ => end_of_block(dsp, coefficients, tx),
    }
}

/// [`end_of_block`] and the OR of all magnitudes (which exceeds a limit of
/// all-ones bits exactly when one magnitude does), in one pass.
pub(super) fn end_and_magnitude_bits(dsp: &Dsp, coefficients: &[i32], tx: TxSize) -> (usize, u32) {
    let table = eob_table_of(tx);
    dsp.end_of_block_wide(&coefficients[..table.len()], table)
}

/// Scan order of a transform's coded region.
pub(super) fn scan(tx: TxSize) -> &'static [u16] {
    match tx {
        TxSize::Tx4 => &SCAN4,
        TxSize::Tx8 => &SCAN8,
        TxSize::Tx16 => &SCAN16,
        TxSize::Tx32 | TxSize::Tx64 => &SCAN32,
    }
}

/// One position of a scan with what the context derivations need of it,
/// precomputed per transform size: the coefficient walk reads it instead of
/// re-deriving the row, column, diagonal and map index of every
/// coefficient for every context.
#[derive(Debug, Clone, Copy)]
pub(super) struct ScanPosition {
    /// Raster position in the coded region.
    pos: u16,
    /// Index in [`LevelMap`].
    map: u16,
    /// Anti-diagonal (row + column).
    diagonal: u8,
    /// Row in the coded region.
    row: u8,
    /// Luma base-context offset and cap, resolved from the scan's geometry.
    luma_base_offset: u8,
    luma_base_cap: u8,
}

impl ScanPosition {
    /// The first scan position for every coded square.
    pub(super) const DC: Self = Self {
        pos: 0,
        map: 0,
        diagonal: 0,
        row: 0,
        luma_base_offset: 0,
        luma_base_cap: LF_DC_MAX as u8,
    };

    /// Raster position in the coded region.
    #[inline]
    pub(super) fn pos(self) -> usize {
        usize::from(self.pos)
    }

    /// The position's coding region in `plane`.
    #[inline]
    pub(super) fn region(self, plane: u8) -> Region {
        Region::of_diagonal(usize::from(self.diagonal), plane)
    }

    /// Anti-diagonal (row + column).
    #[inline]
    pub(super) fn diagonal(self) -> usize {
        usize::from(self.diagonal)
    }

    /// Row in the coded region.
    #[inline]
    pub(super) fn row(self) -> usize {
        usize::from(self.row)
    }
}

/// [`ScanPosition`]s of `scan` (the scan of `tx`).
const fn scan_positions_of<const N: usize>(scan: &[u16; N], tx: TxSize) -> [ScanPosition; N] {
    let log2 = tx.coded_log2();
    let mut positions = [ScanPosition::DC; N];
    let mut i = 0;
    while i < N {
        let pos = scan[i] as usize;
        let (row, col) = (pos >> log2, pos & ((1 << log2) - 1));
        let (offset, cap) = luma_base_layout(pos, row + col);
        positions[i] = ScanPosition {
            pos: pos as u16,
            map: (row * MAP_STRIDE + col) as u16,
            diagonal: (row + col) as u8,
            row: row as u8,
            luma_base_offset: offset as u8,
            luma_base_cap: cap as u8,
        };
        i += 1;
    }
    positions
}

const POSITIONS4: [ScanPosition; 16] = scan_positions_of(&SCAN4, TxSize::Tx4);
const POSITIONS8: [ScanPosition; 64] = scan_positions_of(&SCAN8, TxSize::Tx8);
const POSITIONS16: [ScanPosition; 256] = scan_positions_of(&SCAN16, TxSize::Tx16);
const POSITIONS32: [ScanPosition; 1024] = scan_positions_of(&SCAN32, TxSize::Tx32);

/// [`ScanPosition`]s of a transform's scan, in scan order.
pub(super) fn scan_positions(tx: TxSize) -> &'static [ScanPosition] {
    match tx {
        TxSize::Tx4 => &POSITIONS4,
        TxSize::Tx8 => &POSITIONS8,
        TxSize::Tx16 => &POSITIONS16,
        TxSize::Tx32 | TxSize::Tx64 => &POSITIONS32,
    }
}

/// The coding region of a coefficient, which picks its models and limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Region {
    /// Luma, row + column below four.
    LumaLow,
    /// Luma elsewhere.
    LumaDefault,
    /// Chroma DC.
    ChromaLow,
    /// Chroma elsewhere.
    ChromaDefault,
}

impl Region {
    /// Number of regions ([`Self::index`] is below it).
    pub(super) const COUNT: usize = 4;

    /// The region's index in per-region tables.
    #[inline]
    pub(super) fn index(self) -> usize {
        self as usize
    }

    /// Region of raster position `pos` (AVM `get_lf_limits`, 2D class).
    #[cfg(test)]
    fn of(pos: usize, tx: TxSize, plane: u8) -> Self {
        Self::of_diagonal(diagonal(pos, tx), plane)
    }

    /// Region of a position on anti-diagonal `diagonal` (row + column).
    #[inline]
    fn of_diagonal(diagonal: usize, plane: u8) -> Self {
        match (plane == PLANE_Y, diagonal) {
            (true, d) if d < LUMA_LOW_FREQUENCY_DIAGONALS => Self::LumaLow,
            (true, _) => Self::LumaDefault,
            (false, d) if d < CHROMA_LOW_FREQUENCY_DIAGONALS => Self::ChromaLow,
            (false, _) => Self::ChromaDefault,
        }
    }

    /// The two frequency regions and the length of the low-frequency
    /// prefix of their diagonal scan for this plane.
    pub(super) fn frequency_regions(plane: u8) -> (usize, Self, Self) {
        let (diagonals, low, default) = if plane == PLANE_Y {
            (
                LUMA_LOW_FREQUENCY_DIAGONALS,
                Self::LumaLow,
                Self::LumaDefault,
            )
        } else {
            (
                CHROMA_LOW_FREQUENCY_DIAGONALS,
                Self::ChromaLow,
                Self::ChromaDefault,
            )
        };
        // The smallest transform is 4x4. These diagonals are complete
        // in every size, so the prefix has the same length for all sizes.
        const { assert!(LUMA_LOW_FREQUENCY_DIAGONALS <= 4 && CHROMA_LOW_FREQUENCY_DIAGONALS <= 4) };
        (diagonals * (diagonals + 1) / 2, low, default)
    }

    /// Levels coded by the base symbol before the low range takes over.
    #[inline]
    pub(super) fn base_levels(self) -> u32 {
        match self {
            Self::LumaLow | Self::ChromaLow => LOW_FREQUENCY_BASE_LEVELS,
            Self::LumaDefault | Self::ChromaDefault => BASE_LEVELS,
        }
    }

    /// Chroma DC has no low-range symbol: its base symbol saturates directly.
    #[inline]
    pub(super) fn has_low_range(self) -> bool {
        self != Self::ChromaLow
    }

    /// Largest level carried by base and low-range symbols; a coefficient at
    /// this level continues with a high-range remainder (AVM `read_high_range`).
    #[inline]
    pub(super) fn saturation(self) -> u32 {
        self.base_levels()
            + 1
            + if self.has_low_range() {
                MAX_LOW_RANGE
            } else {
                0
            }
    }
}

fn diagonal(pos: usize, tx: TxSize) -> usize {
    let log2 = tx.coded_log2();
    (pos >> log2) + (pos & ((1 << log2) - 1))
}

/// Base context of the last coefficient (AVM `get_lower_levels_ctx_eob`):
/// by its scan index relative to an eighth and a quarter of the block.
pub(super) fn last_base_context(index: usize, tx: TxSize) -> usize {
    let area = tx.coded_len();
    if index == 0 {
        0
    } else if index <= area / 8 {
        1
    } else if index <= area / 4 {
        2
    } else {
        3
    }
}

/// Inter transform-type context from the last position's diagonal.
pub(super) fn tx_type_eob_context(eob: usize, tx: TxSize) -> usize {
    let diagonal = diagonal(eob - 1, tx);
    let max_diagonal = 2 * tx.coded_width() - 2;
    if diagonal < TX_TYPE_EOB_LIMIT {
        TX_TYPE_EOB_NEAR_DC
    } else if diagonal > max_diagonal - TX_TYPE_EOB_LIMIT {
        TX_TYPE_EOB_FAR
    } else {
        TX_TYPE_EOB_DEFAULT
    }
}

/// Zero columns right of and rows below the coded region in [`LevelMap`]:
/// the context templates reach two positions right and down.
const MAP_PADDING: usize = 2;
/// Row stride of [`LevelMap`]: the widest coded region plus the padding.
pub(super) const MAP_STRIDE: usize = TxSize::Tx64.coded_width() + MAP_PADDING;
/// The template neighbours as index offsets in [`LevelMap`], in the order
/// of [`NEIGHBOURS`].
const NEIGHBOUR_OFFSETS: [usize; 5] = {
    let mut offsets = [0; 5];
    let mut i = 0;
    while i < offsets.len() {
        offsets[i] = NEIGHBOURS[i].0 * MAP_STRIDE + NEIGHBOURS[i].1;
        i += 1;
    }
    offsets
};
/// Map entries from a position to its farthest template neighbour.
const NEIGHBOUR_WINDOW: usize = {
    let mut farthest = 0;
    let mut i = 0;
    while i < NEIGHBOUR_OFFSETS.len() {
        if NEIGHBOUR_OFFSETS[i] > farthest {
            farthest = NEIGHBOUR_OFFSETS[i];
        }
        i += 1;
    }
    farthest + 1
};

/// Base plus low-range levels of the coefficients coded so far (later in scan
/// order), saturated as in the decoder; zero elsewhere. Stored with zero
/// padding right and below (AVM's padded level buffer), so the context
/// templates read neighbours without bounds tests.
pub(super) struct LevelMap {
    levels: [u8; MAP_STRIDE * MAP_STRIDE],
}

impl LevelMap {
    /// An all-zero map (positions come with their map index, so the map
    /// does not depend on the transform size).
    pub(super) fn new() -> Self {
        Self {
            levels: [0; MAP_STRIDE * MAP_STRIDE],
        }
    }

    /// Record a coded level (at most [`Region::saturation`], so it fits a byte).
    pub(super) fn set(&mut self, at: ScanPosition, level: u32) {
        self.levels[usize::from(at.map)] = level.min(u32::from(u8::MAX)) as u8;
    }

    pub(super) fn get(&self, at: ScanPosition) -> u32 {
        u32::from(self.levels[usize::from(at.map)])
    }

    /// The template neighbours of `at`.
    pub(super) fn neighbours(&self, at: ScanPosition) -> Neighbours {
        let index = usize::from(at.map);
        // One bounds check for the template's window; the constant offsets
        // then index a fixed-size array without one each.
        let window: &[u8; NEIGHBOUR_WINDOW] = self.levels[index..index + NEIGHBOUR_WINDOW]
            .try_into()
            .expect("the padded map holds every template");
        NEIGHBOUR_OFFSETS.map(|offset| window[offset])
    }
}

/// Half the sum of the first `N` clipped neighbours, rounded up.
#[inline]
fn magnitude<const N: usize>(neighbours: Neighbours, cap: u8) -> usize {
    let mut sum = 0u32;
    let mut i = 0;
    while i < N {
        sum += u32::from(neighbours[i].min(cap));
        i += 1;
    }
    ((sum + 1) >> 1) as usize
}

/// Context of a hidden-parity DC level (AVM `get_base_ctx_ph`): half the
/// sum of its five template neighbours clipped at three, rounded up, at
/// most four.
#[inline]
pub(super) fn hidden_dc_context(neighbours: Neighbours) -> usize {
    magnitude::<LUMA_TEMPLATE>(neighbours, DEFAULT_CLIP as u8).min(HIDDEN_DC_MAX)
}

/// Base-symbol context of a coefficient other than the last one at `at`, in
/// its `region` of `plane`, from its template `neighbours`.
#[inline]
pub(super) fn base_context(
    neighbours: Neighbours,
    at: ScanPosition,
    region: Region,
    plane: u8,
) -> usize {
    match region {
        Region::ChromaLow | Region::ChromaDefault => {
            let cap = if region == Region::ChromaLow {
                LOW_FREQUENCY_CLIP as u8
            } else {
                DEFAULT_CLIP as u8
            };
            magnitude::<SMALL_TEMPLATE>(neighbours, cap).min(CHROMA_MAX)
                + usize::from(plane == PLANE_V) * CHROMA_V_OFFSET
        }
        Region::LumaLow | Region::LumaDefault => {
            luma_base_magnitude(neighbours, at, region) + luma_base_offset(at)
        }
    }
}

/// The part of a luma base context (other than the last coefficient's)
/// read from the template `neighbours` of `at` in `region`: their clipped
/// magnitude, capped for the position. [`base_context`] adds
/// [`luma_base_offset`], so equal magnitudes give equal contexts at a
/// position.
#[inline]
pub(super) fn luma_base_magnitude(
    neighbours: Neighbours,
    at: ScanPosition,
    region: Region,
) -> usize {
    let cap = if region == Region::LumaLow {
        LOW_FREQUENCY_CLIP as u8
    } else {
        DEFAULT_CLIP as u8
    };
    magnitude::<LUMA_TEMPLATE>(neighbours, cap).min(usize::from(at.luma_base_cap))
}

/// The clipped sum of two neighbour levels packed as nibbles, by their byte.
pub(super) type PairSums = [u8; 256];

const fn pair_sums(cap: u8) -> PairSums {
    let mut sums = [0; 256];
    let mut pair = 0;
    while pair < sums.len() {
        let (low, high) = ((pair & 15) as u8, (pair >> 4) as u8);
        sums[pair] = if low < cap { low } else { cap } + if high < cap { high } else { cap };
        pair += 1;
    }
    sums
}

static LOW_FREQUENCY_PAIR_SUMS: PairSums = pair_sums(LOW_FREQUENCY_CLIP as u8);
static DEFAULT_PAIR_SUMS: PairSums = pair_sums(DEFAULT_CLIP as u8);

/// The table [`packed_luma_base_magnitude`] reads for luma `region`.
pub(super) fn luma_pair_sums(region: Region) -> &'static PairSums {
    if region == Region::LumaLow {
        &LOW_FREQUENCY_PAIR_SUMS
    } else {
        &DEFAULT_PAIR_SUMS
    }
}

/// [`luma_base_magnitude`] from the neighbours as nibbles: `next` holds the
/// two on the next diagonal (right, below), `after` the three beyond (two
/// right, below-right, two below), lowest nibble first. `sums` is the
/// region's table ([`luma_pair_sums`]).
#[inline]
pub(super) fn packed_luma_base_magnitude(
    (next, after): (u32, u32),
    at: ScanPosition,
    sums: &PairSums,
) -> usize {
    let sum = |pair: u32| u32::from(sums[(pair & 0xFF) as usize]);
    let magnitude = (sum(next) + sum(after) + sum((after >> 8) & 15) + 1) >> 1;
    magnitude.min(u32::from(at.luma_base_cap)) as usize
}

/// Largest [`luma_base_magnitude`] (the DC's cap).
pub(super) const MAX_LUMA_BASE_MAGNITUDE: usize = LF_DC_MAX;

/// The luma base context of `at` at magnitude zero.
#[inline]
pub(super) fn luma_base_offset(at: ScanPosition) -> usize {
    usize::from(at.luma_base_offset)
}

/// Context groups depend only on the scan position. Resolve them once
/// when laying out each scan, as AV1 does for its base-context offsets.
const fn luma_base_layout(pos: usize, diagonal: usize) -> (usize, usize) {
    if pos == 0 {
        return (0, LF_DC_MAX);
    }
    if diagonal < LF_NEAR_DIAGONALS {
        return (LF_NEAR_OFFSET, LF_NEAR_MAX);
    }
    if diagonal < LUMA_LOW_FREQUENCY_DIAGONALS {
        return (LF_FAR_OFFSET, LF_FAR_MAX);
    }
    let mut band = 0;
    while band < DEFAULT_BANDS.len() {
        let (limit, offset) = DEFAULT_BANDS[band];
        if diagonal < limit {
            return (offset, DEFAULT_MAX);
        }
        band += 1;
    }
    (DEFAULT_LAST_BAND_OFFSET, DEFAULT_MAX)
}

/// Low-range context of the coefficient at `at` in its `region`, from its
/// template `neighbours`.
#[inline]
pub(super) fn low_range_context(neighbours: Neighbours, at: ScanPosition, region: Region) -> usize {
    let magnitude = magnitude::<SMALL_TEMPLATE>(neighbours, LOW_RANGE_CLIP as u8);
    match region {
        Region::LumaLow if at.pos != 0 => {
            magnitude.min(LOW_RANGE_MAX) + LOW_FREQUENCY_AC_LOW_RANGE_OFFSET
        }
        Region::LumaLow | Region::LumaDefault => magnitude.min(LOW_RANGE_MAX),
        Region::ChromaLow | Region::ChromaDefault => magnitude.min(CHROMA_LOW_RANGE_MAX),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_visit_every_position_once_in_diagonal_order() {
        assert_eq!(
            SCAN4,
            [0, 4, 1, 8, 5, 2, 12, 9, 6, 3, 13, 10, 7, 14, 11, 15]
        );
        for tx in TxSize::ALL {
            let scan = scan(tx);
            let mut seen = vec![false; tx.coded_len()];
            for pair in scan.windows(2) {
                let (a, b) = (usize::from(pair[0]), usize::from(pair[1]));
                assert!(diagonal(a, tx) <= diagonal(b, tx));
            }
            for &pos in scan {
                assert!(!std::mem::replace(&mut seen[usize::from(pos)], true));
            }
            assert!(seen.into_iter().all(|s| s));
        }
    }

    #[test]
    fn end_of_block_follows_the_scan() {
        for tx in TxSize::ALL {
            let scan = scan(tx);
            let mut coefficients = vec![0; tx.coded_len()];
            assert_eq!(end_of_block(&nc_dsp::Dsp::new(), &coefficients, tx), 0);
            for (index, &pos) in scan.iter().enumerate().step_by(7) {
                coefficients[usize::from(pos)] = if index % 2 == 0 { 3 } else { -1 };
                assert_eq!(
                    end_of_block(&nc_dsp::Dsp::new(), &coefficients, tx),
                    index + 1
                );
            }
        }
    }

    #[test]
    fn packed_base_magnitudes_match_the_unpacked() {
        for at in [POSITIONS8[0], POSITIONS8[1], POSITIONS8[5], POSITIONS8[20]] {
            let region = at.region(PLANE_Y);
            let cap = CONTEXT_LEVEL_CAP + 1;
            for code in 0..cap.pow(5) {
                let level = |i: u32| code / cap.pow(i) % cap;
                let [right, below, diagonal, right2, below2] =
                    std::array::from_fn(|i| level(i as u32));
                let packed = (right | below << 4, right2 | diagonal << 4 | below2 << 8);
                let unpacked = [right, below, diagonal, right2, below2].map(|l| l as u8);
                assert_eq!(
                    packed_luma_base_magnitude(packed, at, luma_pair_sums(region)),
                    luma_base_magnitude(unpacked, at, region)
                );
            }
        }
    }

    #[test]
    fn region_saturation_matches_avm_high_range_starts() {
        assert_eq!(Region::LumaLow.saturation(), 8);
        assert_eq!(Region::ChromaLow.saturation(), 5);
        assert_eq!(Region::LumaDefault.saturation(), 6);
        assert_eq!(Region::ChromaDefault.saturation(), 6);
        assert_eq!(Region::of(3, TxSize::Tx16, 0), Region::LumaLow);
        assert_eq!(Region::of(16 * 2 + 2, TxSize::Tx16, 0), Region::LumaDefault);
        assert_eq!(Region::of(1, TxSize::Tx8, 2), Region::ChromaDefault);
    }

    #[test]
    fn last_and_tx_type_contexts_scale_with_size() {
        assert_eq!(last_base_context(128, TxSize::Tx32), 1);
        assert_eq!(last_base_context(129, TxSize::Tx32), 2);
        assert_eq!(last_base_context(257, TxSize::Tx64), 3);
        assert_eq!(tx_type_eob_context(1, TxSize::Tx16), TX_TYPE_EOB_NEAR_DC);
        assert_eq!(tx_type_eob_context(256, TxSize::Tx16), TX_TYPE_EOB_FAR);
        assert_eq!(
            tx_type_eob_context(16 * 5 + 1, TxSize::Tx16),
            TX_TYPE_EOB_DEFAULT
        );
    }
}
