//! Spatial motion references for single-reference AV2 blocks of any square
//! size from 8×8 to 64×64.
//!
//! AVM v1.0.0 `setup_ref_mv_list`, `get_row_smvp_states`, `has_top_right`,
//! `has_bottom_left`, `is_valid_candidate`, `clamp_mv_ref` and
//! `av2_find_mode_ctx` (`av2/common/mvref_common.c`) define the candidate
//! order and contexts. Our sequence disables DRL reordering, temporal,
//! reference-bank and warp candidates, and every block uses the same single
//! reference, so derived candidates never appear: only the first two distinct
//! spatial vectors and the identity-global fallback can reach the two
//! selectable DRL entries, and weights never matter.
//!
//! Motion is stored per 8×8 cell. AVM reads 4×4 units, but every coded block
//! here covers whole cells, and the superblock-boundary rule of
//! `get_row_smvp_states` (8×8-aligned above positions) only moves a position
//! within its cell, so the cell grid sees exactly AVM's candidates.
//! `has_top_right` and `has_bottom_left` reduce to "already coded" for
//! 64×64 superblocks, which the grid records directly. See `THIRD_PARTY.md`
//! for reference terms.
use crate::entropy::{Reader, Writer};
use nc_common::decode::{DecodeError, Result};
use nc_encoder::symbol_cost::symbol_bits;

type Vector = (i32, i32);

/// Motion grid granularity, in luma samples.
const CELL: usize = 8;
/// Largest block side the scan supports (64×64 superblocks).
const MAX_BLOCK: usize = 64;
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

/// A stored inter vector. Components fit `i16`: [`ReferenceGrid::commit`]
/// rejects magnitudes above [`MAX_COMPONENT`]. The narrow fields keep a
/// [`Cell`] at 10 bytes instead of 24 (the grid is read for every
/// candidate list, and on the Jetson its cache footprint shows).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Entry {
    row: i16,
    col: i16,
    is_new: bool,
}

impl Entry {
    fn new((row, col): Vector, is_new: bool) -> Self {
        let narrow = |v: i32| i16::try_from(v).expect("components are checked on commit");
        Self {
            row: narrow(row),
            col: narrow(col),
            is_new,
        }
    }

    fn vector(self) -> Vector {
        (i32::from(self.row), i32::from(self.col))
    }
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

/// First two selectable DRL references and their common mode context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidates {
    /// Eighth-pel row/column predictors, clamped to the current block's border.
    pub vectors: [Vector; 2],
    /// Number of selectable entries (one or two).
    pub count: u8,
    /// AV2 single-inter-mode and DRL context, in 0..=4.
    pub mode_context: u8,
}

/// A block's position and side, `(x, y, size)` in luma samples.
type BlockKey = (usize, usize, usize);

/// Coding-order motion state for one independently decoded tile.
/// Commit each block immediately after coding it: the availability of
/// diagonal neighbours depends on the actual partition traversal.
#[derive(Debug)]
pub struct ReferenceGrid {
    width: usize,
    height: usize,
    cells: Vec<Cell>,
    /// The most recent block's candidate list, valid until the next commit.
    last: std::cell::Cell<Option<(BlockKey, Candidates)>>,
}

impl ReferenceGrid {
    /// Allocate one cell per 8×8 block in a positive multiple-of-eight picture.
    /// # Errors
    /// Rejects unsupported dimensions and excessive allocation.
    pub fn new(width: usize, height: usize) -> Result<Self> {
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
            cells: vec![Cell::Uncoded; width / CELL * (height / CELL)],
            last: std::cell::Cell::new(None),
        })
    }

    /// Validate a square block of side `size` at `(x, y)`, inside the picture.
    fn check_block(&self, x: usize, y: usize, size: usize) -> Result<()> {
        if !size.is_power_of_two()
            || !(CELL..=MAX_BLOCK).contains(&size)
            || !x.is_multiple_of(size)
            || !y.is_multiple_of(size)
            || x + size > self.width
            || y + size > self.height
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

    fn get(&self, x: i32, y: i32) -> Option<Entry> {
        match self.cell(x, y) {
            Cell::Coded { motion, .. } => motion,
            Cell::Uncoded => None,
        }
    }

    /// The non-adjacent left candidate in `row`, if it belongs to a block
    /// other than the left neighbour's (AVM `is_valid_candidate`).
    fn non_adjacent(&self, x: i32, row: i32) -> Option<Entry> {
        match (
            self.cell(x - NON_ADJACENT_COLUMN, row),
            self.cell(x - 1, row),
        ) {
            (Cell::Coded { column, motion }, Cell::Coded { column: inner, .. })
                if column != inner =>
            {
                motion
            }
            _ => None,
        }
    }

    /// Derive the two usable references before coding the inter block of side
    /// `size` at `(x, y)`.
    /// # Errors
    /// Rejects invalid geometry or missing mandatory above/left neighbours.
    pub fn candidates(&self, x: usize, y: usize, size: usize) -> Result<Candidates> {
        // The engine prices every candidate vector of a block (mode_bits),
        // each asking for the same list: derive it once until the grid
        // changes ([`Self::fill`] clears the memo).
        if let Some((key, candidates)) = self.last.get()
            && key == (x, y, size)
        {
            return Ok(candidates);
        }
        let candidates = self.derive_candidates(x, y, size)?;
        self.last.set(Some(((x, y, size), candidates)));
        Ok(candidates)
    }

    fn derive_candidates(&self, x: usize, y: usize, size: usize) -> Result<Candidates> {
        self.check_block(x, y, size)?;
        let (px, py, last) = (x as i32, y as i32, size as i32 - 1);
        if x > 0 && self.cell(px - 1, py) == Cell::Uncoded
            || y > 0 && self.cell(px, py - 1) == Cell::Uncoded
        {
            return Err(DecodeError::Malformed("AV2 motion grid coding order"));
        }
        let left = [self.get(px - 1, py + last), self.get(px - 1, py)];
        let above = [self.get(px + last, py - 1), self.get(px, py - 1)];
        let matched = |side: &[Option<Entry>; 2]| u8::from(side.iter().any(Option::is_some));
        let new = left.iter().chain(&above).flatten().any(|e| e.is_new);
        let mode_context = matched(&left) + matched(&above) + 2 * u8::from(new);
        // Adjacent positions in AVM scan order (left at the bottom row, above
        // at the last column, left, above, bottom-left, top-right, top-left),
        // then the non-adjacent column at the bottom and top rows.
        let adjacent = [
            (px - 1, py + last),
            (px + last, py - 1),
            (px - 1, py),
            (px, py - 1),
            (px - 1, py + last + 1),
            (px + last + 1, py - 1),
            (px - 1, py - 1),
        ];
        let scan = adjacent
            .into_iter()
            .map(|(nx, ny)| self.get(nx, ny))
            .chain([py + last, py].map(|row| self.non_adjacent(px, row)));
        let mut vectors = [(0, 0); 2];
        let mut count = 0;
        for entry in scan.flatten() {
            if count == 0 || vectors[0] != entry.vector() {
                vectors[count] = entry.vector();
                count += 1;
                if count == vectors.len() {
                    break;
                }
            }
        }
        // AVM clamps after spatial duplicate removal, before inserting global.
        let border = (size as i32) * EIGHTHS + MV_BORDER;
        for vector in &mut vectors[..count] {
            vector.0 = vector.0.clamp(
                -py * EIGHTHS - border,
                (self.height as i32 - py) * EIGHTHS + MV_BORDER,
            );
            vector.1 = vector.1.clamp(
                -px * EIGHTHS - border,
                (self.width as i32 - px) * EIGHTHS + MV_BORDER,
            );
        }
        if count == 0 || count == 1 && vectors[0] != (0, 0) {
            vectors[count] = (0, 0);
            count += 1;
        }
        Ok(Candidates {
            vectors,
            count: count as u8,
            mode_context,
        })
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
        if [vector.0, vector.1]
            .iter()
            .any(|&v| !(-MAX_COMPONENT..=MAX_COMPONENT).contains(&v) || v & 1 != 0)
        {
            return Err(DecodeError::Malformed("AV2 MV grid entry"));
        }
        self.fill(x, y, size, Some(Entry::new(vector, is_new)))
    }

    /// Record a coded intra block, which provides no motion candidates.
    /// # Errors
    /// Rejects repeated blocks and invalid geometry.
    pub fn commit_intra(&mut self, x: usize, y: usize, size: usize) -> Result<()> {
        self.fill(x, y, size, None)
    }

    fn fill(&mut self, x: usize, y: usize, size: usize, motion: Option<Entry>) -> Result<()> {
        self.last.set(None);
        self.check_block(x, y, size)?;
        let stride = self.width / CELL;
        let cells = (y / CELL..(y + size) / CELL)
            .flat_map(|row| (x / CELL..(x + size) / CELL).map(move |col| row * stride + col));
        if cells
            .clone()
            .any(|index| self.cells[index] != Cell::Uncoded)
        {
            return Err(DecodeError::Malformed("AV2 MV grid entry"));
        }
        let column = u16::try_from(x).expect("checked against the picture width");
        for index in cells {
            self.cells[index] = Cell::Coded { column, motion };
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
const DRL: [u16; 5] = [17047, 11653, 13201, 15166, 19449];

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

/// Code GLOBALMV (false) or NEWMV (true) with neighbor-derived context.
/// # Errors
/// Rejects invalid contexts and propagates entropy errors.
pub fn write_mode(writer: &mut Writer, context: u8, is_new: bool) -> Result<()> {
    write_inter_mode(
        writer,
        context,
        if is_new {
            InterMode::New
        } else {
            InterMode::Global
        },
    )
}

/// Decode GLOBALMV or NEWMV, rejecting NEARMV (not emitted by the picture encoder).
/// # Errors
/// Rejects invalid contexts, unsupported modes and entropy errors.
pub fn read_mode(reader: &mut Reader<'_>, context: u8) -> Result<bool> {
    match read_inter_mode(reader, context)? {
        InterMode::Global => Ok(false),
        InterMode::New => Ok(true),
        InterMode::Near => Err(DecodeError::Unsupported("AV2 near motion mode")),
    }
}

/// Approximate bits of the inter mode and DRL syntax, for mode ranking.
#[must_use]
pub fn mode_bits(candidates: Candidates, mode: InterMode, index: usize) -> f32 {
    let context = usize::from(candidates.mode_context).min(MODE.len() - 1);
    let mut bits = symbol_bits(&MODE[context], mode.symbol());
    if mode.has_drl() {
        bits += symbol_bits(&[DRL[context], 0], index.min(1));
    }
    bits
}

/// Write the single DRL decision for `max_drl_bits=1`, even with only one entry.
/// # Errors
/// Rejects invalid index/context and propagates entropy errors.
pub fn write_drl(writer: &mut Writer, candidates: Candidates, index: usize) -> Result<()> {
    if index >= usize::from(candidates.count) || index > 1 {
        return Err(DecodeError::Malformed("AV2 DRL index"));
    }
    let probability = *DRL
        .get(usize::from(candidates.mode_context))
        .ok_or(DecodeError::Malformed("AV2 DRL context"))?;
    writer.model(index, &[probability, 0], |m| {
        &mut m.drl[usize::from(candidates.mode_context)]
    })
}

/// Read the single DRL decision for `max_drl_bits=1`.
/// # Errors
/// Rejects invalid context, unavailable references and entropy errors.
pub fn read_drl(reader: &mut Reader<'_>, candidates: Candidates) -> Result<usize> {
    let probability = *DRL
        .get(usize::from(candidates.mode_context))
        .ok_or(DecodeError::Malformed("AV2 DRL context"))?;
    let index = reader.model(&[probability, 0], |m| {
        &mut m.drl[usize::from(candidates.mode_context)]
    })?;
    if index >= usize::from(candidates.count) {
        return Err(DecodeError::Malformed("AV2 DRL index"));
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

    #[test]
    fn matches_original_avm_mv_reference_and_context_traces() {
        let mut reference = 0;
        for (width, height) in [(8, 8), (24, 16), (64, 64), (72, 40), (128, 136)] {
            for pattern in 0..4 {
                let mut grid = ReferenceGrid::new(width, height).unwrap();
                let mut hash = 14_695_981_039_346_656_037_u64;
                let mut step = 0_i32;
                crate::partition::write_8x8(&mut Writer::new(), width, height, |_, x, y| {
                    let c = grid.candidates(x, y, 8)?;
                    for value in [
                        i32::from(c.count),
                        c.vectors[0].0,
                        c.vectors[0].1,
                        c.vectors[1].0,
                        c.vectors[1].1,
                        i32::from(c.mode_context),
                    ] {
                        hash = (hash ^ u64::from(value as u32)).wrapping_mul(1_099_511_628_211);
                    }
                    let (mut row, mut col, mut is_new) = (0, 0, false);
                    match pattern {
                        1 => {
                            is_new = step % 3 != 0;
                            if is_new {
                                row = ((step / 3) % 3 - 1) * 16;
                                col = ((step / 5) % 3 - 1) * 16;
                            }
                        }
                        2 => {
                            is_new = true;
                            row = ((step * 37) % 129 - 64) * 16;
                            col = ((step * 53) % 129 - 64) * 16;
                        }
                        3 => {
                            is_new = step % 2 != 0;
                            if is_new {
                                row = ((step * 17) % 5 - 2) * 2;
                                col = ((step * 11) % 5 - 2) * 2;
                            }
                        }
                        _ => {}
                    }
                    grid.commit(x, y, 8, (row, col), is_new)?;
                    step += 1;
                    Ok(())
                })
                .unwrap();
                assert_eq!(
                    hash, REFERENCE_HASHES[reference],
                    "{width}x{height} pattern{pattern}"
                );
                reference += 1;
            }
        }
    }

    #[test]
    fn mode_drl_entropy_and_invalid_state() {
        let mut writer = Writer::new();
        for mode_context in 0..5 {
            for is_new in [false, true] {
                let c = Candidates {
                    mode_context,
                    count: 2,
                    vectors: [(0, 0), (16, -16)],
                };
                write_mode(&mut writer, mode_context, is_new).unwrap();
                for index in 0..2 {
                    write_drl(&mut writer, c, index).unwrap();
                }
            }
        }
        let packet = writer.finish();
        let mut reader = Reader::new(&packet).unwrap();
        for mode_context in 0..5 {
            for is_new in [false, true] {
                let c = Candidates {
                    mode_context,
                    count: 2,
                    vectors: [(0, 0), (16, -16)],
                };
                assert_eq!(read_mode(&mut reader, mode_context).unwrap(), is_new);
                for index in 0..2 {
                    assert_eq!(read_drl(&mut reader, c).unwrap(), index);
                }
            }
        }
        let mut grid = ReferenceGrid::new(16, 16).unwrap();
        assert!(grid.candidates(8, 8, 8).is_err());
        assert!(grid.candidates(0, 0, 32).is_err());
        assert!(grid.commit(0, 0, 8, (1, 0), false).is_err());
        grid.commit(0, 0, 8, (0, 0), false).unwrap();
        assert!(grid.commit(0, 0, 8, (0, 0), false).is_err());
        assert!(grid.commit(0, 0, 16, (0, 0), false).is_err());
    }
}
