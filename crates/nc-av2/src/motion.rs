//! Final AV2 motion-vector difference syntax, at the frame's quarter-sample
//! precision or, with flexible MV resolution, at whole samples.
//!
//! Uses AVM v1.0.0 shell/pair magnitude coding and the separate row/column
//! bypass signs from `write_inter_mode`. Optional tile-local adaptation; no adaptive MVD or sign
//! derivation. Inputs are differences in eighth-pel units, not absolute MVs.
//! A NEWMV block's precision symbol (AVM §5.20.7.6 `pb_mv_precision`, read
//! after its DRL index) is [`write_precision`]; a reduced-precision
//! difference adds to its predictor rounded to that precision
//! ([`predictor_at`]).
//! AVM terms: BSD-3-Clause-Clear and separate AOM patent license.
use crate::entropy::{Reader, Writer};
use crate::general::block::motion::Mv;
use nc_common::decode::{DecodeError, Result};
use nc_common::detmath::DetMath;
use nc_encoder::symbol_cost::symbol_bits;

/// Largest supported even eighth-pel component (signed 16-bit AVM difference).
pub const MAX_COMPONENT: i32 = 32766;
const CLASS_LOW: &[u16] = &[25271, 15467, 8920, 5330, 3373, 1889, 765, 0];
const CLASS_HIGH: &[u16] = &[14299, 5341, 1206, 116, 44, 40, 36, 0];
const OFFSET: [u16; 16] = [
    14825, 13834, 13840, 14072, 13724, 12406, 12342, 10205, 10578, 9310, 6541, 2003, 16384, 16384,
    16384, 16384,
];
const LOW_OFFSET: [u16; 2] = [18181, 11802];
const COL_GREATER: [u16; 2] = [27105, 27912];
const COL_INDEX: [u16; 4] = [19323, 19227, 18723, 19880];
const CLASS_LOW_INTEGER: &[u16] = &[24088, 19045, 14560, 10082, 6046, 2748, 0];
const CLASS_HIGH_INTEGER: &[u16] = &[12790, 2608, 204, 36, 32, 28, 0];
const CLASS_LOW_FOUR: &[u16] = &[25249, 13861, 7205, 2893, 785, 0];
const CLASS_HIGH_FOUR: &[u16] = &[8518, 962, 92, 46, 36, 0];
const CLASS_LOW_EIGHT: &[u16] = &[28308, 19769, 10263, 1928, 0];
const CLASS_HIGH_EIGHT: &[u16] = &[11439, 2204, 179, 119, 60, 0];
const PRECISION_DEFAULT: [[u16; 2]; 3] = [[12118, 0], [17010, 0], [28197, 0]];
const PRECISION_REDUCED: [[u16; 3]; 2] = [[1428, 263, 0], [571, 92, 0]];

/// A NEWMV difference's precision (AVM `pb_mv_precision`): the frame's
/// quarter samples, or with flexible MV resolution one of its reduced
/// precisions (dav2d `mv_prec_tbl`: whole, four and eight samples, in
/// symbol order). Our encoder codes quarter and whole samples; the decoder
/// reads all four.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MvPrecision {
    /// Eight samples.
    EightSamples,
    /// Four samples.
    FourSamples,
    /// Whole samples.
    Integer,
    /// Quarter samples, the frame's (`mv_precision` 2).
    Quarter,
}

/// The reduced precisions in the order of their symbol.
const REDUCED: [MvPrecision; 3] = [
    MvPrecision::Integer,
    MvPrecision::FourSamples,
    MvPrecision::EightSamples,
];

impl MvPrecision {
    /// AVM's `MvSubpelPrecision` value (dav2d `mv_prec`: 0 eight samples
    /// to 5 quarter samples).
    const fn code(self) -> u8 {
        match self {
            Self::EightSamples => 0,
            Self::FourSamples => 1,
            Self::Integer => 3,
            Self::Quarter => 5,
        }
    }

    /// Log2 of the eighth-sample units in one step of this precision.
    const fn shift(self) -> u32 {
        const EIGHTH: u8 = 6;
        (EIGHTH - self.code()) as u32
    }

    /// The highest shell class coded in the joint class's first half (AVM
    /// `num_mv_class` = 9 + precision, the lower half first).
    const fn lower_classes(self) -> usize {
        const SHELL_CLASS_BASE: u8 = 9;
        u8::midpoint(SHELL_CLASS_BASE, self.code()) as usize
    }

    /// Whether both components of `vector` (eighths) lie on this
    /// precision's grid.
    #[must_use]
    pub fn holds(self, (row, col): (i32, i32)) -> bool {
        let mask = (1 << self.shift()) - 1;
        row & mask == 0 && col & mask == 0
    }
}

/// `vector` (eighths) rounded to `precision` as AVM rounds a predictor
/// (`lower_mv_precision`, dav2d `mv_reduce_prec`; quarter-sample vectors
/// are kept).
#[must_use]
pub fn round_to((row, col): (i32, i32), precision: MvPrecision) -> (i32, i32) {
    let rounded = Mv { y: row, x: col }.reduce_precision(precision.code());
    (rounded.y, rounded.x)
}

/// The vector a NEWMV difference at `precision` adds to, from its DRL
/// entry `predictor`: rounded to the precision for a reduced one (whole
/// samples or coarser: AVM `av2_get_ref_mv_from_stack` with
/// `pb_mv_precision` below the frame's), as is at quarter samples.
#[must_use]
pub fn predictor_at(predictor: (i32, i32), precision: MvPrecision) -> (i32, i32) {
    match precision {
        MvPrecision::Quarter => predictor,
        reduced => round_to(predictor, reduced),
    }
}

/// The contexts of a NEWMV block's precision symbols from its two spatial
/// neighbours (dav2d `mv_precision` contexts): how many of them are inter
/// blocks at the frame's precision, and whether either is at a reduced
/// one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PrecisionContext {
    /// Neighbours at the frame's precision, 0..=2.
    pub default_neighbours: usize,
    /// A neighbour coded a reduced precision.
    pub reduced_neighbour: bool,
}

/// Write a NEWMV block's precision in a quarter-sample frame of a sequence
/// with flexible MV resolution (AVM `write_pb_mv_precision`): whether it
/// is the frame's, then which reduced one (whole samples are the first).
/// # Errors
/// Propagates entropy-coder errors.
pub fn write_precision(
    writer: &mut Writer,
    context: PrecisionContext,
    precision: MvPrecision,
) -> Result<()> {
    let default = context.default_neighbours;
    let reduced = precision != MvPrecision::Quarter;
    // Symbol 1 keeps the frame's precision (dav2d `mvprec_def`).
    writer.model(usize::from(!reduced), &PRECISION_DEFAULT[default], |m| {
        &mut m.mv_precision_default[default]
    })?;
    if reduced {
        let rest = usize::from(context.reduced_neighbour);
        writer.model(reduced_symbol(precision), &PRECISION_REDUCED[rest], |m| {
            &mut m.mv_precision_reduced[rest]
        })?;
    }
    Ok(())
}

/// Bits of [`write_precision`]'s symbols for `precision` with the
/// writer's live models (or the defaults where the tile does not adapt),
/// without coding anything.
#[must_use]
pub fn precision_bits(writer: &Writer, context: PrecisionContext, precision: MvPrecision) -> f32 {
    let default = context.default_neighbours;
    let first = writer.current(&PRECISION_DEFAULT[default], |m| {
        &m.mv_precision_default[default]
    });
    let reduced = precision != MvPrecision::Quarter;
    let mut bits = symbol_bits(&first, usize::from(!reduced));
    if reduced {
        let rest = usize::from(context.reduced_neighbour);
        let second = writer.current(&PRECISION_REDUCED[rest], |m| &m.mv_precision_reduced[rest]);
        bits += symbol_bits(&second, reduced_symbol(precision));
    }
    bits
}

/// Read what [`write_precision`] writes.
/// # Errors
/// Rejects truncation.
pub fn read_precision(reader: &mut Reader<'_>, context: PrecisionContext) -> Result<MvPrecision> {
    let default = context.default_neighbours;
    if reader.model(&PRECISION_DEFAULT[default], |m| {
        &mut m.mv_precision_default[default]
    })? == 1
    {
        return Ok(MvPrecision::Quarter);
    }
    let rest = usize::from(context.reduced_neighbour);
    let symbol = reader.model(&PRECISION_REDUCED[rest], |m| {
        &mut m.mv_precision_reduced[rest]
    })?;
    Ok(REDUCED[symbol])
}

/// The reduced-precision symbol of `precision` (a reduced one).
fn reduced_symbol(precision: MvPrecision) -> usize {
    REDUCED
        .iter()
        .position(|&p| p == precision)
        .expect("a reduced precision")
}

/// Approximate bits of a vector difference component: class prefix plus
/// offset bits.
const COMPONENT_BASE_BITS: f32 = 2.0;

/// Magnitudes (in steps of the difference's precision) below 128 pixels
/// along either axis at quarter samples.
const COMMON_COMPONENTS: usize = 512;
static COMPONENT_BITS: std::sync::LazyLock<[f32; COMMON_COMPONENTS]> =
    std::sync::LazyLock::new(|| std::array::from_fn(|magnitude| component_bits(magnitude as u32)));

fn component_bits(magnitude: u32) -> f32 {
    COMPONENT_BASE_BITS + 2.0 * (magnitude as f32 + 1.0).det_log2()
}

/// The approximate component prices of [`difference_bits_at`], fetched
/// once for pricing many differences (one lookup per component).
#[derive(Clone, Copy)]
pub(crate) struct ComponentPrices {
    table: &'static [f32; COMMON_COMPONENTS],
    shift: u32,
}

impl ComponentPrices {
    pub(crate) fn at(precision: MvPrecision) -> Self {
        Self {
            table: &COMPONENT_BITS,
            shift: precision.shift(),
        }
    }

    /// Approximate bits of the difference `vector - predictor` (eighths).
    #[inline]
    pub(crate) fn difference(self, vector: (i32, i32), predictor: (i32, i32)) -> f32 {
        let component = |delta: i32| {
            let magnitude = delta.unsigned_abs() >> self.shift;
            self.table
                .get(magnitude as usize)
                .copied()
                .unwrap_or_else(|| component_bits(magnitude))
        };
        component(vector.0 - predictor.0) + component(vector.1 - predictor.1)
    }
}

/// Approximate bits of coding `vector` (eighth-pel row, column) as a
/// difference from `predictor`, for ranking predictors and modes.
#[must_use]
pub fn difference_bits(vector: (i32, i32), predictor: (i32, i32)) -> f32 {
    difference_bits_at(vector, predictor, MvPrecision::Quarter)
}

/// As [`difference_bits`], for a difference at `precision` (its
/// predictor already rounded, [`predictor_at`]): the same price per step
/// of the precision.
#[must_use]
pub fn difference_bits_at(
    vector: (i32, i32),
    predictor: (i32, i32),
    precision: MvPrecision,
) -> f32 {
    ComponentPrices::at(precision).difference(vector, predictor)
}

/// The joint shell class: which half, then the class in it, each half's
/// models by precision (AVM `joint_shell_class_cdf_0` / `_1`).
fn write_class(writer: &mut Writer, class: usize, precision: MvPrecision) -> Result<()> {
    let lower = precision.lower_classes();
    let upper = class > lower;
    writer.model(usize::from(upper), &[1189, 0], |m| &mut m.mv_set)?;
    let symbol = if upper { class - lower - 1 } else { class };
    match (precision, upper) {
        (MvPrecision::Quarter, false) => writer.model(symbol, CLASS_LOW, |m| &mut m.mv_class_low),
        (MvPrecision::Quarter, true) => writer.model(symbol, CLASS_HIGH, |m| &mut m.mv_class_high),
        (MvPrecision::Integer, false) => {
            writer.model(symbol, CLASS_LOW_INTEGER, |m| &mut m.mv_class_low_integer)
        }
        (MvPrecision::Integer, true) => {
            writer.model(symbol, CLASS_HIGH_INTEGER, |m| &mut m.mv_class_high_integer)
        }
        (MvPrecision::FourSamples, false) => {
            writer.model(symbol, CLASS_LOW_FOUR, |m| &mut m.mv_class_low_four)
        }
        (MvPrecision::FourSamples, true) => {
            writer.model(symbol, CLASS_HIGH_FOUR, |m| &mut m.mv_class_high_four)
        }
        (MvPrecision::EightSamples, false) => {
            writer.model(symbol, CLASS_LOW_EIGHT, |m| &mut m.mv_class_low_eight)
        }
        (MvPrecision::EightSamples, true) => {
            writer.model(symbol, CLASS_HIGH_EIGHT, |m| &mut m.mv_class_high_eight)
        }
    }
}

/// Read what [`write_class`] writes.
fn read_class(reader: &mut Reader<'_>, precision: MvPrecision) -> Result<usize> {
    let lower = precision.lower_classes();
    let upper = reader.model(&[1189, 0], |m| &mut m.mv_set)? != 0;
    let symbol = match (precision, upper) {
        (MvPrecision::Quarter, false) => reader.model(CLASS_LOW, |m| &mut m.mv_class_low)?,
        (MvPrecision::Quarter, true) => reader.model(CLASS_HIGH, |m| &mut m.mv_class_high)?,
        (MvPrecision::Integer, false) => {
            reader.model(CLASS_LOW_INTEGER, |m| &mut m.mv_class_low_integer)?
        }
        (MvPrecision::Integer, true) => {
            reader.model(CLASS_HIGH_INTEGER, |m| &mut m.mv_class_high_integer)?
        }
        (MvPrecision::FourSamples, false) => {
            reader.model(CLASS_LOW_FOUR, |m| &mut m.mv_class_low_four)?
        }
        (MvPrecision::FourSamples, true) => {
            reader.model(CLASS_HIGH_FOUR, |m| &mut m.mv_class_high_four)?
        }
        (MvPrecision::EightSamples, false) => {
            reader.model(CLASS_LOW_EIGHT, |m| &mut m.mv_class_low_eight)?
        }
        (MvPrecision::EightSamples, true) => {
            reader.model(CLASS_HIGH_EIGHT, |m| &mut m.mv_class_high_eight)?
        }
    };
    Ok(if upper { lower + 1 + symbol } else { symbol })
}

fn write_uniform(writer: &mut Writer, count: u32, value: u32) -> Result<()> {
    if count <= 1 {
        return Ok(());
    }
    let bits = count.ilog2() + 1;
    let split = (1 << bits) - count;
    if value < split {
        writer.literal(value, bits - 1)
    } else {
        writer.literal(split + ((value - split) >> 1), bits - 1)?;
        writer.literal((value - split) & 1, 1)
    }
}

fn read_uniform(reader: &mut Reader<'_>, count: u32) -> Result<u32> {
    if count <= 1 {
        return Ok(0);
    }
    let bits = count.ilog2() + 1;
    let split = (1 << bits) - count;
    let prefix = reader.literal(bits - 1)?;
    if prefix < split {
        Ok(prefix)
    } else {
        Ok(split + 2 * (prefix - split) + reader.literal(1)?)
    }
}

/// Encode one signed vector difference (eighths) at `precision`. Zero is representable; the caller
/// must enforce any mode-specific nonzero or reference-vector restrictions.
/// # Errors
/// Rejects components off the precision's grid and magnitudes above
/// [`MAX_COMPONENT`] before writing.
pub fn write_mv(writer: &mut Writer, row: i32, col: i32, precision: MvPrecision) -> Result<()> {
    write_magnitude(writer, (row, col), precision)?;
    write_signs(writer, (row, col))
}

/// The two parts of [`write_mv`]: a compound block codes both vectors'
/// magnitudes before the signs of either. This is the magnitude.
/// # Errors
/// As [`write_mv`].
pub(crate) fn write_magnitude(
    writer: &mut Writer,
    (row, col): (i32, i32),
    precision: MvPrecision,
) -> Result<()> {
    if [row, col]
        .iter()
        .any(|&v| !(-MAX_COMPONENT..=MAX_COMPONENT).contains(&v))
        || !precision.holds((row, col))
    {
        return Err(DecodeError::Malformed("AV2 MVD component range"));
    }
    let row_abs = row.unsigned_abs() >> precision.shift();
    let col_abs = col.unsigned_abs() >> precision.shift();
    let shell = row_abs + col_abs;
    let class = if shell < 2 { 0 } else { shell.ilog2() as usize };
    let offset = shell - if class == 0 { 0 } else { 1 << class };
    write_class(writer, class, precision)?;
    match class {
        0 | 1 => writer.model(offset as usize, &[LOW_OFFSET[class], 0], |m| {
            &mut m.mv_low_offset[class]
        })?,
        2 => {
            for index in 0..3 {
                let bit = offset != index;
                if index == 0 {
                    writer.model(usize::from(bit), &[19579, 0], |m| &mut m.mv_class2_offset)?;
                } else {
                    writer.literal(u32::from(bit), 1)?;
                }
                if !bit {
                    break;
                }
            }
        }
        _ => {
            for (index, &probability) in OFFSET[..class].iter().enumerate() {
                writer.model(((offset >> index) & 1) as usize, &[probability, 0], |m| {
                    &mut m.mv_offset[index]
                })?;
            }
        }
    }
    if shell != 0 {
        let max_pair = shell / 2;
        let pair = col_abs.min(shell - col_abs);
        for index in 0..max_pair.min(2) {
            let bit = pair != index;
            writer.model(usize::from(bit), &[COL_GREATER[index as usize], 0], |m| {
                &mut m.mv_col_greater[index as usize]
            })?;
            if !bit {
                break;
            }
        }
        if max_pair > 2 && pair >= 2 {
            write_uniform(writer, max_pair - 1, pair - 2)?;
        }
        if pair != max_pair || shell & 1 != 0 {
            writer.model(
                usize::from(col_abs > max_pair),
                &[COL_INDEX[class.min(3)], 0],
                |m| &mut m.mv_col_index[class.min(3)],
            )?;
        }
    }
    Ok(())
}

/// The signs of a difference's nonzero components, row first
/// ([`write_magnitude`]).
/// # Errors
/// Propagates entropy errors.
pub(crate) fn write_signs(writer: &mut Writer, (row, col): (i32, i32)) -> Result<()> {
    for component in [row, col] {
        if component != 0 {
            writer.literal(u32::from(component < 0), 1)?;
        }
    }
    Ok(())
}

/// Decode one signed vector difference at `precision`, in eighths.
/// # Errors
/// Rejects truncation or decoded values outside the signed 16-bit subset.
pub fn read_mv(reader: &mut Reader<'_>, precision: MvPrecision) -> Result<(i32, i32)> {
    let class = read_class(reader, precision)?;
    let offset = match class {
        0 | 1 => reader.model(&[LOW_OFFSET[class], 0], |m| &mut m.mv_low_offset[class])? as u32,
        2 => {
            let mut value = 0;
            for index in 0..3 {
                let bit = if index == 0 {
                    reader.model(&[19579, 0], |m| &mut m.mv_class2_offset)? as u32
                } else {
                    reader.literal(1)?
                };
                if bit == 0 {
                    break;
                }
                value += 1;
            }
            value
        }
        _ => {
            let mut value = 0;
            for (index, &probability) in OFFSET[..class].iter().enumerate() {
                value |=
                    (reader.model(&[probability, 0], |m| &mut m.mv_offset[index])? as u32) << index;
            }
            value
        }
    };
    let shell = offset + if class == 0 { 0 } else { 1 << class };
    let mut col = 0;
    if shell != 0 {
        let max_pair = shell / 2;
        let mut pair = 0;
        for index in 0..max_pair.min(2) {
            if reader.model(&[COL_GREATER[index as usize], 0], |m| {
                &mut m.mv_col_greater[index as usize]
            })? == 0
            {
                break;
            }
            pair += 1;
        }
        if max_pair > 2 && pair >= 2 {
            pair += read_uniform(reader, max_pair - 1)?;
        }
        col = pair;
        if (pair != max_pair || shell & 1 != 0)
            && reader.model(&[COL_INDEX[class.min(3)], 0], |m| {
                &mut m.mv_col_index[class.min(3)]
            })? != 0
        {
            col = shell - pair;
        }
    }
    let shift = precision.shift();
    let mut components = [((shell - col) << shift) as i32, (col << shift) as i32];
    if components.iter().any(|&v| v > MAX_COMPONENT) {
        return Err(DecodeError::Malformed("AV2 decoded MVD component range"));
    }
    for value in &mut components {
        if *value != 0 && reader.literal(1)? != 0 {
            *value = -*value;
        }
    }
    Ok((components[0], components[1]))
}

#[cfg(test)]
mod tests {
    use super::*;
    const VECTORS: [(i32, i32); 32] = [
        (0, 0),
        (0, 2),
        (2, 0),
        (-2, 2),
        (2, -2),
        (-2, -2),
        (0, 4),
        (2, 4),
        (4, 4),
        (0, 8),
        (2, 8),
        (4, 8),
        (6, 8),
        (8, 8),
        (10, 8),
        (12, 8),
        (14, 8),
        (16, 8),
        (0, 30),
        (2, 30),
        (30, 32),
        (64, -64),
        (126, 128),
        (-254, 256),
        (510, -512),
        (-1022, -1024),
        (2046, 2048),
        (-4094, 4096),
        (8190, -8192),
        (16382, 16384),
        (32766, 0),
        (-32766, 32766),
    ];
    const REFERENCE_BYTES: &[u8] = &[
        3, 206, 1, 31, 144, 52, 175, 118, 137, 100, 215, 185, 59, 23, 224, 21, 143, 77, 81, 97,
        227, 67, 23, 127, 168, 231, 63, 235, 123, 127, 252, 61, 53, 255, 84, 59, 159, 255, 255,
        200, 191, 255, 200, 226, 175, 255, 255, 240, 52, 207, 255, 255, 255, 252, 76, 123, 255,
        255, 255, 255, 226, 101, 235, 255, 255, 188, 174, 188, 165, 127, 255, 255, 242,
    ];

    const ADAPTIVE_REFERENCE_BYTES: &[u8] = &[
        4, 245, 73, 227, 178, 159, 197, 18, 234, 54, 115, 32, 118, 49, 180, 79, 60, 149, 199, 177,
        13, 133, 242, 66, 129, 40, 191, 245, 72, 255, 255, 123, 212, 7, 253, 233, 97, 255, 255,
        253, 191, 255, 246, 244, 155, 255, 255, 222, 74, 127, 255, 255, 255, 7, 139, 255, 255, 255,
        243, 120, 215, 202, 57, 58, 181, 255, 255, 244,
    ];

    #[test]
    fn adaptive_motion_matches_original_c() {
        let mut writer = Writer::new();
        writer.enable_adaptation(100);
        for (row, col) in VECTORS {
            write_mv(&mut writer, row, col, MvPrecision::Quarter).unwrap();
        }
        let packet = writer.finish();
        assert_eq!(packet, ADAPTIVE_REFERENCE_BYTES);
        let mut reader = Reader::new(&packet).unwrap();
        reader.enable_adaptation(100);
        for vector in VECTORS {
            assert_eq!(read_mv(&mut reader, MvPrecision::Quarter).unwrap(), vector);
        }
    }

    #[test]
    fn matches_original_avm_motion_writer() {
        let mut writer = Writer::new();
        for (row, col) in VECTORS {
            write_mv(&mut writer, row, col, MvPrecision::Quarter).unwrap();
        }
        assert_eq!(writer.finish(), REFERENCE_BYTES);
        let mut reader = Reader::new(REFERENCE_BYTES).unwrap();
        for vector in VECTORS {
            assert_eq!(read_mv(&mut reader, MvPrecision::Quarter).unwrap(), vector);
        }
    }

    #[test]
    fn mixed_full_range_roundtrip_and_bounds() {
        let mut vectors = VECTORS.to_vec();
        let mut state = 91_u32;
        for _ in 0..4096 {
            let pair = std::array::from_fn::<_, 2, _>(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                ((state % 32767) as i32 - 16383) * 2
            });
            vectors.push((pair[0], pair[1]));
        }
        let mut writer = Writer::new();
        for &(row, col) in &vectors {
            write_mv(&mut writer, row, col, MvPrecision::Quarter).unwrap();
        }
        let packet = writer.finish();
        let mut reader = Reader::new(&packet).unwrap();
        for vector in vectors {
            assert_eq!(read_mv(&mut reader, MvPrecision::Quarter).unwrap(), vector);
        }
        for component in [i32::MIN, -32768, -3, 1, 32768, i32::MAX] {
            let mut writer = Writer::new();
            assert!(write_mv(&mut writer, component, 0, MvPrecision::Quarter).is_err());
            assert_eq!(writer.finish(), Writer::new().finish());
        }
    }

    #[test]
    fn whole_sample_differences_round_trip() {
        let mut vectors: Vec<(i32, i32)> = VECTORS
            .iter()
            .map(|&(row, col)| (row / 8 * 8, col / 8 * 8))
            .collect();
        let mut state = 7_u32;
        for _ in 0..2048 {
            let pair = std::array::from_fn::<_, 2, _>(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                ((state % 8191) as i32 - 4095) * 8
            });
            vectors.push((pair[0], pair[1]));
        }
        for adaptive in [false, true] {
            let mut writer = Writer::new();
            if adaptive {
                writer.enable_adaptation(100);
            }
            for &(row, col) in &vectors {
                write_mv(&mut writer, row, col, MvPrecision::Integer).unwrap();
            }
            let packet = writer.finish();
            let mut reader = Reader::new(&packet).unwrap();
            if adaptive {
                reader.enable_adaptation(100);
            }
            for &vector in &vectors {
                assert_eq!(read_mv(&mut reader, MvPrecision::Integer).unwrap(), vector);
            }
        }
        let mut writer = Writer::new();
        assert!(write_mv(&mut writer, 4, 0, MvPrecision::Integer).is_err());
        assert!(write_mv(&mut writer, 32760, 32760, MvPrecision::Integer).is_ok());
    }

    #[test]
    fn coarse_differences_round_trip() {
        for (precision, step) in [
            (MvPrecision::FourSamples, 32),
            (MvPrecision::EightSamples, 64),
        ] {
            let vectors: Vec<(i32, i32)> = (-60..60)
                .map(|i: i32| (i * step, (i * 7 % 31) * step))
                .filter(|&(r, c)| r.abs() <= MAX_COMPONENT && c.abs() <= MAX_COMPONENT)
                .collect();
            let mut writer = Writer::new();
            writer.enable_adaptation(100);
            for &(row, col) in &vectors {
                write_mv(&mut writer, row, col, precision).unwrap();
            }
            let packet = writer.finish();
            let mut reader = Reader::new(&packet).unwrap();
            reader.enable_adaptation(100);
            for &vector in &vectors {
                assert_eq!(read_mv(&mut reader, precision).unwrap(), vector);
            }
        }
        assert_eq!(predictor_at((20, -20), MvPrecision::FourSamples), (32, -32));
        assert_eq!(predictor_at((40, 0), MvPrecision::EightSamples), (64, 0));
    }

    #[test]
    fn precision_symbols_round_trip_in_every_context() {
        let contexts: Vec<PrecisionContext> = (0..3)
            .flat_map(|default_neighbours| {
                [false, true].map(|reduced_neighbour| PrecisionContext {
                    default_neighbours,
                    reduced_neighbour,
                })
            })
            .collect();
        let precisions = [
            MvPrecision::Quarter,
            MvPrecision::Integer,
            MvPrecision::FourSamples,
            MvPrecision::EightSamples,
        ];
        let mut writer = Writer::new();
        writer.enable_adaptation(100);
        for (i, &context) in contexts.iter().cycle().take(60).enumerate() {
            write_precision(&mut writer, context, precisions[i % 4]).unwrap();
        }
        let packet = writer.finish();
        let mut reader = Reader::new(&packet).unwrap();
        reader.enable_adaptation(100);
        for (i, &context) in contexts.iter().cycle().take(60).enumerate() {
            assert_eq!(
                read_precision(&mut reader, context).unwrap(),
                precisions[i % 4]
            );
        }
    }

    #[test]
    fn the_frame_precision_is_the_likely_symbol_beside_default_neighbours() {
        // With both neighbours at the frame's precision AVM's model keeps
        // it 86 % of the time: a hundred such blocks code in a few bytes.
        let context = PrecisionContext {
            default_neighbours: 2,
            reduced_neighbour: false,
        };
        let mut writer = Writer::new();
        for _ in 0..100 {
            write_precision(&mut writer, context, MvPrecision::Quarter).unwrap();
        }
        assert!(writer.finish().len() < 8);
    }

    #[test]
    fn predictors_round_as_avm_lowers_precision() {
        // To the nearest whole sample, halves toward zero (dav2d
        // `mv_reduce_prec`).
        assert_eq!(round_to((4, -4), MvPrecision::Integer), (0, 0));
        assert_eq!(round_to((5, -5), MvPrecision::Integer), (8, -8));
        assert_eq!(round_to((-3, 3), MvPrecision::Integer), (0, 0));
        assert_eq!(predictor_at((6, 2), MvPrecision::Quarter), (6, 2));
        assert_eq!(predictor_at((6, 2), MvPrecision::Integer), (8, 0));
        assert!(MvPrecision::Integer.holds((-16, 8)));
        assert!(!MvPrecision::Integer.holds((-16, 2)));
    }
}
