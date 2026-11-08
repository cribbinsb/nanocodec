//! Spatial motion references for the uniform 8×8, single-reference AV2 subset.
//!
//! AVM v1.0.0 `setup_ref_mv_list`, `get_row_smvp_states`, `clamp_mv_ref`,
//! and `av2_find_mode_ctx` define the candidate order and contexts. The basic
//! sequence disables DRL reordering and temporal/ref-bank/derived references.
//! Consequently only the first two distinct spatial MVs and identity-global
//! fallback can affect the two selectable DRL entries. No generic stack search
//! or weights are needed. See `THIRD_PARTY.md` for reference terms.
use crate::entropy::{Reader, Writer};
use nc_common::decode::{DecodeError, Result};

type Vector = (i32, i32);

#[derive(Debug, Clone, Copy, PartialEq)]
struct Entry {
    vector: Vector,
    is_new: bool,
}

/// Coding state of one 8×8 position. Intra blocks are coded but never match
/// the single reference frame, so they add no candidates or context.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Cell {
    Uncoded,
    Intra,
    Inter(Entry),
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

/// Coding-order motion state for one independently decoded tile.
/// Commit each block immediately after decoding it; availability of diagonal
/// neighbors depends on actual partition traversal, not just pixel position.
#[derive(Debug)]
pub struct ReferenceGrid {
    width: usize,
    height: usize,
    entries: Vec<Cell>,
}

impl ReferenceGrid {
    /// Allocate one entry per 8×8 block in a positive multiple-of-eight picture.
    /// # Errors
    /// Rejects unsupported dimensions and excessive allocation.
    pub fn new(width: usize, height: usize) -> Result<Self> {
        if width == 0
            || height == 0
            || !width.is_multiple_of(8)
            || !height.is_multiple_of(8)
            || width > 4096
            || height > 4096
        {
            return Err(DecodeError::Unsupported("AV2 MV grid dimensions"));
        }
        Ok(Self {
            width,
            height,
            entries: vec![Cell::Uncoded; width / 8 * (height / 8)],
        })
    }

    fn index(&self, x: usize, y: usize) -> Result<usize> {
        if x >= self.width || y >= self.height || !x.is_multiple_of(8) || !y.is_multiple_of(8) {
            return Err(DecodeError::Malformed("AV2 MV grid block position"));
        }
        Ok(y / 8 * (self.width / 8) + x / 8)
    }

    fn cell(&self, x: i32, y: i32) -> Cell {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return Cell::Uncoded;
        }
        self.entries[y as usize / 8 * (self.width / 8) + x as usize / 8]
    }

    fn get(&self, x: i32, y: i32) -> Option<Entry> {
        match self.cell(x, y) {
            Cell::Inter(entry) => Some(entry),
            Cell::Uncoded | Cell::Intra => None,
        }
    }

    /// Derive the two usable references before coding an 8×8 inter block.
    /// Requires all previous blocks to be single-reference GLOBALMV or NEWMV.
    /// # Errors
    /// Rejects invalid coordinates or missing mandatory above/left neighbors.
    pub fn candidates(&self, x: usize, y: usize) -> Result<Candidates> {
        self.index(x, y)?;
        let (px, py) = (x as i32, y as i32);
        if x > 0 && self.cell(px - 1, py) == Cell::Uncoded
            || y > 0 && self.cell(px, py - 1) == Cell::Uncoded
        {
            return Err(DecodeError::Malformed("AV2 motion grid coding order"));
        }
        let left = self.get(px - 1, py);
        let above = self.get(px, py - 1);
        let mode_context = u8::from(left.is_some())
            + u8::from(above.is_some())
            + 2 * u8::from(left.is_some_and(|e| e.is_new) || above.is_some_and(|e| e.is_new));
        // Repeated 4x4 positions within an 8x8 neighbor only add weight.
        // With reordering disabled they cannot change the first two entries.
        let positions = [
            (px - 1, py),
            (px, py - 1),
            (px - 1, py + 8),
            (px + 8, py - 1),
            (px - 1, py - 1),
            (px - 9, py),
        ];
        let mut vectors = [(0, 0); 2];
        let mut count = 0;
        for (nx, ny) in positions {
            if let Some(entry) = self.get(nx, ny)
                && (count == 0 || vectors[0] != entry.vector)
            {
                vectors[count] = entry.vector;
                count += 1;
                if count == 2 {
                    break;
                }
            }
        }
        // AVM clamps after spatial duplicate removal, before inserting global.
        for vector in &mut vectors[..count] {
            vector.0 = vector
                .0
                .clamp(-py * 8 - 192, (self.height as i32 - py) * 8 + 128);
            vector.1 = vector
                .1
                .clamp(-px * 8 - 192, (self.width as i32 - px) * 8 + 128);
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

    /// Store the final absolute vector after the block has been reconstructed.
    /// `is_new`: coded as NEWMV (counted by later mode contexts).
    /// # Errors
    /// Rejects repeated blocks, invalid coordinates, or non-quarter-pel vectors.
    pub fn commit(&mut self, x: usize, y: usize, vector: Vector, is_new: bool) -> Result<()> {
        let index = self.index(x, y)?;
        if self.entries[index] != Cell::Uncoded
            || [vector.0, vector.1]
                .iter()
                .any(|&v| !(-32766..=32766).contains(&v) || v & 1 != 0)
        {
            return Err(DecodeError::Malformed("AV2 MV grid entry"));
        }
        self.entries[index] = Cell::Inter(Entry { vector, is_new });
        Ok(())
    }

    /// Record a coded intra block, which provides no motion candidates.
    /// # Errors
    /// Rejects repeated blocks and invalid coordinates.
    pub fn commit_intra(&mut self, x: usize, y: usize) -> Result<()> {
        let index = self.index(x, y)?;
        if self.entries[index] != Cell::Uncoded {
            return Err(DecodeError::Malformed("AV2 MV grid entry"));
        }
        self.entries[index] = Cell::Intra;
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

/// Approximate bits of `symbol` under fixed `cdf`, for mode ranking.
#[must_use]
pub(crate) fn fixed_symbol_bits(cdf: &[u16], symbol: usize) -> f32 {
    const TOTAL: f32 = 32_768.0;
    let upper = if symbol == 0 {
        TOTAL
    } else {
        f32::from(cdf[symbol - 1])
    };
    let lower = f32::from(cdf[symbol]);
    -((upper - lower).max(1.0) / TOTAL).log2()
}

/// Approximate bits of the inter mode and DRL syntax, for mode ranking.
#[must_use]
pub fn mode_bits(candidates: Candidates, mode: InterMode, index: usize) -> f32 {
    let context = usize::from(candidates.mode_context).min(MODE.len() - 1);
    let mut bits = fixed_symbol_bits(&MODE[context], mode.symbol());
    if mode.has_drl() {
        bits += fixed_symbol_bits(&[DRL[context], 0], index.min(1));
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
                    let c = grid.candidates(x, y)?;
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
                    grid.commit(x, y, (row, col), is_new)?;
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
        assert!(grid.candidates(8, 8).is_err());
        assert!(grid.commit(0, 0, (1, 0), false).is_err());
        grid.commit(0, 0, (0, 0), false).unwrap();
        assert!(grid.commit(0, 0, (0, 0), false).is_err());
    }
}
