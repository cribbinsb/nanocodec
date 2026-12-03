//! AV2 CDEF, the constrained directional enhancement filter (AVM v1.0.0
//! `av2/common/cdef.c`, `av2/common/cdef_block.c`): the frame-header
//! parameters and their syntax (`setup_cdef` in `av2/decoder/decodeframe.c`,
//! `encode_cdef` in `av2/encoder/bitstream.c`), the picture filter shared by
//! the encoder reconstruction and our decoder, and the encoder's choice of
//! strengths.
//!
//! The filter runs after deblocking, on the whole picture, before it becomes
//! the reference. For 8-bit video AVM's block filter equals AV1's (same
//! directions, taps, `constrain`, damping, rounding and `adjust_strength`;
//! AVM clamps to the taps' range only when both strengths are on, which
//! cannot change a result), so the kernels are nc-dsp's `cdef_find_dir` and
//! `cdef_filter`, reading a padded copy of the unfiltered plane. AVM also
//! reads only unfiltered samples (its line and column buffers save them
//! before each 64×64 filter block changes them) and marks samples outside
//! the picture `CDEF_VERY_LARGE`, which the padding reproduces.
//!
//! A frame codes one to eight strength sets (`nb_cdef_strengths`); with two
//! or more, each 64×64 filter block (AVM's CDEF unit) codes which set it
//! uses, at its first non-skipped block, after that block's skip flag
//! (`read_cdef` in `av2/decoder/decodemv.c`, [`StrengthIndices`]). The sequence disables CDEF on
//! skipped transforms: an 8×8 block whose four 4×4 units all skipped their
//! luma transforms is left unfiltered (`av2_cdef_compute_sb_list`,
//! `is_8x8_block_skip`), and a filter block with no non-skipped block codes
//! no index and is not filtered (`cdef_strength = -1`). Lossless frames have no CDEF
//! syntax.
//!
//! The encoder chooses the strengths after the frame's reconstruction, but
//! the indices sit inside the block syntax: the block coder defers them in a
//! recording entropy writer and codes them when it finishes the tile
//! ([`crate::entropy::Writer::replay`]).
//!
//! Strength choice ([`search_and_filter`]): every candidate luma and chroma
//! strength around SVT-AV1's quantiser model
//! ([`nc_encoder::cdef_strengths_from_q`]) is measured per filter block on
//! sampled rows of 8×8 units, and [`nc_encoder::select_strength_sets`]
//! picks the frame's sets and each filter block's index by distortion and
//! index bits. The
//! probe ([`choose_and_filter`]) codes one set: per plane type the best of
//! off, the model's strength and a short shared ladder on sparser rows.

use nc_common::decode::{BitReader, DecodeError, Result};
use nc_common::{
    BitWriter, Picture, PlaneIndex, PlaneView, PlaneViewMut, Sample, SourceFetch, SourcePlane,
};
use nc_dsp::{
    BlockSize, CdefBlock, CdefLines, CdefSets, CdefSource, CdefStrengths, CdefUnit, DepthKernels,
    Dsp, Pixel,
};

use crate::block_state::BlockState;
use crate::cdf_models::TileCdfs;
use crate::entropy::{Cdf, Reader, Writer};
use crate::partition::SUPERBLOCK;

/// Luma side of the unit CDEF filters (`CDEF_BLOCKSIZE` / `CDEF_NBLOCKS`).
const UNIT: usize = 8;
/// Smallest damping (`cdef_damping_minus_3` codes the excess).
const MIN_DAMPING: u8 = 3;
/// Largest damping.
const MAX_DAMPING: u8 = MIN_DAMPING + (1 << DAMPING_BITS) - 1;
/// Width of `cdef_damping_minus_3`.
const DAMPING_BITS: u32 = 2;
/// Width of `nb_cdef_strengths - 1`.
const STRENGTH_COUNT_BITS: u32 = 3;
/// Secondary strengths per primary strength (`CDEF_SEC_STRENGTHS`): a coded
/// strength is `primary * 4 + secondary`.
const SECONDARY_STRENGTHS: u8 = 4;
/// Largest primary strength (`CDEF_PRI_STRENGTHS - 1`).
const MAX_PRIMARY: u8 = 15;
/// Largest coded secondary strength (3 means 4).
const MAX_CODED_SECONDARY: u8 = SECONDARY_STRENGTHS - 1;
/// Width of a full coded strength (`CDEF_STRENGTH_BITS`).
const STRENGTH_BITS: u32 = 6;
/// Coded strengths below this value use the short form (`less_4`).
const SHORT_STRENGTH_LIMIT: u32 = 4;
/// Width of a short-form coded strength.
const SHORT_STRENGTH_BITS: u32 = 2;
/// Most strength sets a frame codes (`nb_cdef_strengths`, 3 bits plus one).
pub(crate) const MAX_SETS: usize = 1 << STRENGTH_COUNT_BITS;
/// Side of a filter block (AVM's CDEF unit), the area one strength index
/// covers: 64×64 regardless of the superblock size
/// (`MI_IN_CDEF_LINEAR_LOG2`).
const FILTER_BLOCK: usize = 64;
// Our superblocks are filter blocks, which `StrengthIndices::context`
// relies on.
const _: () = assert!(SUPERBLOCK == FILTER_BLOCK);

/// One plane type's strength: primary 0..=15, secondary as coded 0..=3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Strength {
    /// Primary (directional) strength.
    pub primary: u8,
    /// Secondary strength as coded; 3 means 4.
    pub secondary: u8,
}

impl Strength {
    /// No filtering.
    pub const OFF: Self = Self {
        primary: 0,
        secondary: 0,
    };

    fn is_off(self) -> bool {
        self == Self::OFF
    }

    fn is_valid(self) -> bool {
        self.primary <= MAX_PRIMARY && self.secondary <= MAX_CODED_SECONDARY
    }

    /// The secondary strength the filter applies (`sec_strength += sec == 3`).
    fn secondary_value(self) -> u8 {
        self.secondary + u8::from(self.secondary == MAX_CODED_SECONDARY)
    }

    fn coded(self) -> u32 {
        u32::from(self.primary * SECONDARY_STRENGTHS + self.secondary)
    }

    fn from_coded(value: u32) -> Self {
        let value = value as u8;
        Self {
            primary: value / SECONDARY_STRENGTHS,
            secondary: value % SECONDARY_STRENGTHS,
        }
    }

    /// `encode_cdef`: a `less_4` flag, then two or six bits.
    fn write(self, bits: &mut BitWriter) {
        let coded = self.coded();
        let short = coded < SHORT_STRENGTH_LIMIT;
        bits.put_bit(short);
        bits.put_bits(
            coded,
            if short {
                SHORT_STRENGTH_BITS
            } else {
                STRENGTH_BITS
            },
        );
    }

    /// The coded value (`less_4` flag, then two or six bits).
    fn read_coded(bits: &mut BitReader<'_>) -> Result<u8> {
        let width = if bits.read_bit()? {
            SHORT_STRENGTH_BITS
        } else {
            STRENGTH_BITS
        };
        Ok(bits.read_bits(width)? as u8)
    }
}

/// One strength set: a luma and a chroma strength (`cdef_strengths[i]`,
/// `cdef_uv_strengths[i]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StrengthSet {
    /// Luma strength.
    pub luma: Strength,
    /// Strength of both chroma planes.
    pub chroma: Strength,
}

impl StrengthSet {
    /// No filtering in either plane type.
    pub const OFF: Self = Self {
        luma: Strength::OFF,
        chroma: Strength::OFF,
    };

    fn is_off(self) -> bool {
        self.luma.is_off() && self.chroma.is_off()
    }

    fn plane(self, plane: PlaneIndex) -> Strength {
        if plane == PlaneIndex::Y {
            self.luma
        } else {
            self.chroma
        }
    }
}

/// The frame's CDEF parameters: off (`cdef_frame_enable = 0`) or one to
/// [`MAX_SETS`] strength sets with their damping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CdefParams {
    enabled: bool,
    damping: u8,
    count: u8,
    sets: [StrengthSet; MAX_SETS],
    /// Blocks whose transforms are all skipped are filtered too, and code
    /// the strength index (`cdef_on_skip_txfm_frame_enable`). Our encoder
    /// never sets it.
    on_skipped: bool,
}

impl CdefParams {
    /// No CDEF in this frame.
    pub const OFF: Self = Self {
        enabled: false,
        damping: MIN_DAMPING,
        count: 1,
        sets: [StrengthSet::OFF; MAX_SETS],
        on_skipped: false,
    };

    /// One strength set with luma damping `damping` (3..=6; chroma uses one
    /// less).
    ///
    /// # Errors
    ///
    /// Rejects a damping or strength outside its syntax range.
    pub fn new(damping: u8, luma: Strength, chroma: Strength) -> Result<Self> {
        Self::with_sets(damping, &[StrengthSet { luma, chroma }])
    }

    /// One to [`MAX_SETS`] strength sets with luma damping `damping`.
    ///
    /// # Errors
    ///
    /// Rejects a damping, set count or strength outside its syntax range.
    pub fn with_sets(damping: u8, sets: &[StrengthSet]) -> Result<Self> {
        if !(MIN_DAMPING..=MAX_DAMPING).contains(&damping)
            || !(1..=MAX_SETS).contains(&sets.len())
            || sets
                .iter()
                .any(|set| !set.luma.is_valid() || !set.chroma.is_valid())
        {
            return Err(DecodeError::Malformed("AV2 CDEF parameter out of range"));
        }
        let mut params = Self {
            enabled: true,
            damping,
            count: sets.len() as u8,
            ..Self::OFF
        };
        params.sets[..sets.len()].copy_from_slice(sets);
        Ok(params)
    }

    /// Whether the frame codes CDEF parameters (`cdef_frame_enable`).
    #[must_use]
    pub fn is_on(self) -> bool {
        self.enabled
    }

    /// The strength sets the frame codes (none when off).
    #[must_use]
    pub fn sets(&self) -> &[StrengthSet] {
        if self.enabled {
            &self.sets[..usize::from(self.count)]
        } else {
            &[]
        }
    }

    /// Whether a block with `skip` (every transform skipped) is left out
    /// of filtering and of index coding.
    #[must_use]
    pub fn passes_over(self, skip: bool) -> bool {
        skip && !self.on_skipped
    }

    /// Whether blocks code a strength index (two or more sets).
    #[must_use]
    pub fn codes_indices(self) -> bool {
        self.sets().len() > 1
    }

    /// Whether filtering can change any sample.
    fn filters(self) -> bool {
        self.sets().iter().any(|set| !set.is_off())
    }

    /// Whether any set filters `plane`.
    fn filters_plane(self, plane: PlaneIndex) -> bool {
        self.sets().iter().any(|set| !set.plane(plane).is_off())
    }

    /// Write `setup_cdef`'s syntax. A single-picture sequence infers
    /// `cdef_frame_enable = 1`, so an off frame codes zero strengths there;
    /// it also infers adaptive CDEF on skipped transforms, coded off.
    pub fn write(self, bits: &mut BitWriter, single_picture: bool) {
        let coded = if single_picture {
            Self {
                enabled: true,
                ..self
            }
        } else {
            bits.put_bit(self.enabled);
            self
        };
        if !coded.enabled {
            return;
        }
        bits.put_bits(u32::from(coded.damping - MIN_DAMPING), DAMPING_BITS);
        bits.put_bits(u32::from(coded.count - 1), STRENGTH_COUNT_BITS);
        if single_picture {
            bits.put_bit(false); // cdef_on_skip_txfm_frame_enable
        }
        for set in coded.sets() {
            set.luma.write(bits);
            set.chroma.write(bits);
        }
    }

    /// Read `setup_cdef`'s syntax (see [`Self::write`]); `on_skipped` is
    /// the sequence's `cdef_on_skip_txfm`, `None` when each frame says
    /// (single pictures always do).
    ///
    /// # Errors
    ///
    /// Rejects truncation and strengths out of range.
    pub fn read(
        bits: &mut BitReader<'_>,
        single_picture: bool,
        on_skipped: Option<bool>,
    ) -> Result<Self> {
        if !single_picture && !bits.read_bit()? {
            return Ok(Self::OFF);
        }
        let damping = bits.read_bits(DAMPING_BITS)? as u8 + MIN_DAMPING;
        let count = bits.read_bits(STRENGTH_COUNT_BITS)? as usize + 1;
        let on_skipped = match on_skipped {
            Some(on_skipped) => on_skipped,
            None => bits.read_bit()?,
        };
        let mut coded = [(0, 0); MAX_SETS];
        for set in &mut coded[..count] {
            *set = (Strength::read_coded(bits)?, Strength::read_coded(bits)?);
        }
        Self::decoded(damping, &coded[..count], on_skipped, single_picture)
    }

    /// The parameters of a frame header that codes `damping`, the coded
    /// (luma, chroma) strength of each set and the skip choice, as
    /// [`CdefParams::read`] reads them (`single_picture`: of a single
    /// picture, whose one zero set means off).
    /// # Errors
    /// Rejects out-of-range values.
    pub fn decoded(
        damping: u8,
        coded: &[(u8, u8)],
        on_skipped: bool,
        single_picture: bool,
    ) -> Result<Self> {
        let mut sets = [StrengthSet::OFF; MAX_SETS];
        for (set, &(luma, chroma)) in sets.iter_mut().zip(coded) {
            set.luma = Strength::from_coded(u32::from(luma));
            set.chroma = Strength::from_coded(u32::from(chroma));
        }
        let count = coded.len();
        let params = Self {
            on_skipped,
            ..Self::with_sets(damping, &sets[..count.min(MAX_SETS)])?
        };
        // A single picture's one zero set is how it codes "off".
        Ok(
            if single_picture && !params.filters() && damping == MIN_DAMPING && count == 1 {
                Self::OFF
            } else {
                params
            },
        )
    }
}

/// `av2_get_cdef_context` when the left filter block uses set 0.
const LEFT_INDEX0_CONTEXT: usize = 2;
/// `av2_get_cdef_context` otherwise (no left block, or another set or none).
const OTHER_CONTEXT: usize = 0;

/// The strength set index of every 64×64 filter block (`cdef_strength` of
/// the block's first coding block): `None` until a non-skipped coding block
/// codes it, and for good when none does (AVM's -1: not filtered).
#[derive(Debug, Clone)]
pub(crate) struct StrengthIndices {
    columns: usize,
    indices: Vec<Option<u8>>,
}

impl StrengthIndices {
    /// No index coded yet in a `width` x `height` picture.
    pub(crate) fn new(width: usize, height: usize) -> Self {
        let columns = width.div_ceil(FILTER_BLOCK);
        Self {
            columns,
            indices: vec![None; columns * height.div_ceil(FILTER_BLOCK)],
        }
    }

    fn block(&self, x: usize, y: usize) -> usize {
        y / FILTER_BLOCK * self.columns + x / FILTER_BLOCK
    }

    /// The index of the filter block holding luma sample (`x`, `y`).
    pub(crate) fn get(&self, x: usize, y: usize) -> Option<u8> {
        self.indices[self.block(x, y)]
    }

    /// Set the index of the filter block holding luma sample (`x`, `y`).
    pub(crate) fn set(&mut self, x: usize, y: usize, index: Option<u8>) {
        let block = self.block(x, y);
        self.indices[block] = index;
    }

    /// Each filter block's strengths in `params` (raster order; `None`:
    /// passed over, no index coded, or CDEF off in the frame).
    pub(crate) fn chosen_sets(&self, params: &CdefParams) -> Vec<Option<StrengthSet>> {
        let sets = params.sets();
        self.indices
            .iter()
            .map(|index| index.and_then(|i| sets.get(usize::from(i)).copied()))
            .collect()
    }

    /// Each filter block's share of its 8×8 units that CDEF filters (with
    /// an index, not all skipped: [`filtered_units`]), raster order.
    pub(crate) fn filtered_shares(&self, state: &BlockState) -> Vec<f32> {
        let (width, height) = state.size();
        let mut counts = vec![(0u32, 0u32); self.indices.len()];
        for y in (0..height).step_by(UNIT) {
            for x in (0..width).step_by(UNIT) {
                let block = self.block(x, y);
                let filtered = self.indices[block].is_some() && !state.skips_transform(x, y);
                counts[block].0 += u32::from(filtered);
                counts[block].1 += 1;
            }
        }
        counts
            .iter()
            .map(|&(filtered, units)| filtered as f32 / units.max(1) as f32)
            .collect()
    }

    /// Whether the coding block at (`x`, `y`) codes its filter block's
    /// index: it is the first one CDEF does not pass over (`read_cdef`;
    /// `passed_over`: [`CdefParams::passes_over`] of its skip flag).
    pub(crate) fn codes_index(&self, x: usize, y: usize, passed_over: bool) -> bool {
        !passed_over && self.get(x, y).is_none()
    }

    /// Top-left luma samples of the filter blocks that have an index, in
    /// coding (raster) order.
    #[cfg(test)]
    fn coded_positions(&self) -> Vec<(usize, usize)> {
        self.indices
            .iter()
            .enumerate()
            .filter(|(_, index)| index.is_some())
            .map(|(block, _)| {
                (
                    block % self.columns * FILTER_BLOCK,
                    block / self.columns * FILTER_BLOCK,
                )
            })
            .collect()
    }

    /// `av2_get_cdef_context` for the filter block at (`x`, `y`). The above
    /// neighbour counts only inside the same superblock; ours are filter
    /// blocks, so it never does, and the left block decides alone.
    fn context(&self, x: usize, y: usize) -> usize {
        if x >= FILTER_BLOCK && self.get(x - FILTER_BLOCK, y) == Some(0) {
            LEFT_INDEX0_CONTEXT
        } else {
            OTHER_CONTEXT
        }
    }
}

/// Code `symbol` with the model `select` picks (fixed at its default from
/// `defaults` when the tile does not adapt).
fn write_symbol<const N: usize>(
    writer: &mut Writer,
    symbol: usize,
    defaults: &mut TileCdfs,
    select: impl Fn(&mut TileCdfs) -> &mut Cdf<N> + Copy,
) -> Result<()> {
    let fixed = *select(defaults).inverse();
    writer.model(symbol, &fixed, select)
}

/// Read a symbol with the model `select` picks (see [`write_symbol`]).
fn read_symbol<const N: usize>(
    reader: &mut Reader<'_>,
    defaults: &mut TileCdfs,
    select: impl Fn(&mut TileCdfs) -> &mut Cdf<N> + Copy,
) -> Result<usize> {
    let fixed = *select(defaults).inverse();
    reader.model(&fixed, select)
}

/// Write the strength index of the filter block at (`x`, `y`) (AVM
/// `write_cdef`): a "set 0" flag, then for three or more sets the index
/// less one from the model of that set count. `defaults` supplies fixed
/// probabilities when the tile does not adapt.
/// # Errors
/// Propagates entropy-coder errors.
pub(crate) fn write_index(
    writer: &mut Writer,
    params: CdefParams,
    indices: &StrengthIndices,
    (x, y): (usize, usize),
    defaults: &mut TileCdfs,
) -> Result<()> {
    let count = params.sets().len();
    if count < 2 {
        return Ok(());
    }
    let index = usize::from(
        indices
            .get(x, y)
            .expect("an index for every coded position"),
    );
    let context = indices.context(x, y);
    write_symbol(writer, usize::from(index == 0), defaults, |m| {
        &mut m.cdef_index0[context]
    })?;
    if index == 0 || count == 2 {
        return Ok(());
    }
    let symbol = index - 1;
    match count {
        3 => write_symbol(writer, symbol, defaults, |m| &mut m.cdef_index3),
        4 => write_symbol(writer, symbol, defaults, |m| &mut m.cdef_index4),
        5 => write_symbol(writer, symbol, defaults, |m| &mut m.cdef_index5),
        6 => write_symbol(writer, symbol, defaults, |m| &mut m.cdef_index6),
        7 => write_symbol(writer, symbol, defaults, |m| &mut m.cdef_index7),
        _ => write_symbol(writer, symbol, defaults, |m| &mut m.cdef_index8),
    }
}

/// `read_cdef` for the coding block at (`x`, `y`): when it is its filter
/// block's first non-skipped block, read the index (0 without syntax for a
/// single set) into `indices`. `defaults` (needed only when the frame codes
/// indices) supplies fixed probabilities when the tile does not adapt.
/// # Errors
/// Rejects truncated or malformed data.
pub(crate) fn read_index(
    reader: &mut Reader<'_>,
    params: CdefParams,
    indices: &mut StrengthIndices,
    (x, y): (usize, usize),
    skip: bool,
    defaults: Option<&mut TileCdfs>,
) -> Result<()> {
    if !params.is_on() || !indices.codes_index(x, y, params.passes_over(skip)) {
        return Ok(());
    }
    let count = params.sets().len();
    let index = match defaults {
        Some(defaults) if count > 1 => {
            let context = indices.context(x, y);
            let index0 = read_symbol(reader, defaults, |m| &mut m.cdef_index0[context])? == 1;
            if index0 {
                0
            } else if count == 2 {
                1
            } else {
                1 + match count {
                    3 => read_symbol(reader, defaults, |m| &mut m.cdef_index3)?,
                    4 => read_symbol(reader, defaults, |m| &mut m.cdef_index4)?,
                    5 => read_symbol(reader, defaults, |m| &mut m.cdef_index5)?,
                    6 => read_symbol(reader, defaults, |m| &mut m.cdef_index6)?,
                    7 => read_symbol(reader, defaults, |m| &mut m.cdef_index7)?,
                    _ => read_symbol(reader, defaults, |m| &mut m.cdef_index8)?,
                }
            }
        }
        _ if count > 1 => panic!("index models are needed when the frame codes indices"),
        _ => 0,
    };
    indices.set(x, y, Some(index as u8));
    Ok(())
}

/// An 8×8 luma unit CDEF filters, at luma sample (`x`, `y`), with its
/// direction, directional contrast (`var`) and its filter block's strength
/// set.
#[derive(Debug, Clone, Copy)]
struct Unit {
    x: usize,
    y: usize,
    dir: u8,
    var: i32,
    set: u8,
}

/// The units of a picture CDEF filters, in raster order: every 8×8 block
/// that is not all skipped (`av2_cdef_compute_sb_list`) in a filter block
/// with an index. Directions come from the unfiltered luma when
/// `with_directions`, otherwise they are 0, which is what a zero primary
/// strength uses.
fn filtered_units(
    dsp: &Dsp,
    luma: &PlaneView<'_>,
    state: &BlockState,
    indices: &StrengthIndices,
    with_directions: bool,
) -> Vec<Unit> {
    #[cfg(target_arch = "x86_64")]
    if with_directions && dsp.isa() == nc_dsp::Isa::Avx512 {
        return filtered_units_icl(dsp, luma, state, indices);
    }
    let mut units = Vec::new();
    for y in (0..luma.height()).step_by(UNIT) {
        for x in (0..luma.width()).step_by(UNIT) {
            let Some(set) = indices.get(x, y) else {
                continue;
            };
            if state.skips_transform(x, y) {
                continue;
            }
            let (dir, var) = if with_directions {
                dsp.cdef_find_dir(luma, (x, y))
            } else {
                (0, 0)
            };
            units.push(Unit {
                x,
                y,
                dir,
                var,
                set,
            });
        }
    }
    units
}

#[cfg(target_arch = "x86_64")]
#[inline(never)]
fn filtered_units_icl(
    dsp: &Dsp,
    luma: &PlaneView<'_>,
    state: &BlockState,
    indices: &StrengthIndices,
) -> Vec<Unit> {
    let coded = (0..luma.height()).step_by(UNIT).flat_map(|y| {
        (0..luma.width()).step_by(UNIT).filter_map(move |x| {
            let set = indices.get(x, y)?;
            (!state.skips_transform(x, y)).then_some(((x, y), set))
        })
    });
    let mut units = Vec::new();
    dsp.cdef_visit_directions(luma, coded, |(x, y), set, (dir, var)| {
        units.push(Unit {
            x,
            y,
            dir,
            var,
            set,
        });
    });
    units
}

/// The reusable buffers of [`filter_picture`]: nc-dsp's staged band state
/// and one band's unit list.
#[derive(Debug, Default)]
pub(crate) struct PictureFilterScratch<T: Sample = u8> {
    lines: CdefLines<T>,
    units: Vec<CdefUnit>,
}

/// Filter the finished (deblocked) picture in place with `params`:
/// nc-dsp's shared band driver (`Dsp::cdef_filter_band`, the AV1
/// decoder's), one row of filter blocks at a time. `unit_set` gives the
/// strength set of the 8×8 unit at a luma position, or `None` where the
/// unit is left alone ([`skipped_or_set`] for our block layer: the
/// selection of [`filtered_units`], directions found by the driver).
///
/// Deeper pictures (the general decoder's) filter at `kernels`' depth:
/// strengths and damping scale with it there (dav2d `cdef_slice`'s
/// `bitdepth_min_8`).
pub(crate) fn filter_picture<T: Pixel>(
    picture: &mut Picture<T>,
    unit_set: impl Fn(usize, usize) -> Option<u8>,
    params: CdefParams,
    kernels: DepthKernels<'_>,
    scratch: &mut PictureFilterScratch<T>,
) {
    if !params.filters() {
        return;
    }
    let strengths: Vec<CdefStrengths> = params
        .sets()
        .iter()
        .map(|set| CdefStrengths {
            luma_primary: set.luma.primary,
            luma_secondary: set.luma.secondary_value(),
            chroma_primary: set.chroma.primary,
            chroma_secondary: set.chroma.secondary_value(),
        })
        .collect();
    let sets = CdefSets::new(&strengths, params.damping);
    let PictureFilterScratch { lines, units } = scratch;
    lines.start(picture);
    let (width, height) = (picture.width(), picture.height());
    for top in (0..height).step_by(FILTER_BLOCK) {
        let rows = top..(top + FILTER_BLOCK).min(height);
        units.clear();
        for y in rows.clone().step_by(UNIT) {
            for x in (0..width).step_by(UNIT) {
                if let Some(set) = unit_set(x, y) {
                    units.push(CdefUnit { x, y, set });
                }
            }
        }
        kernels.cdef_filter_band(lines, picture, rows, units, &sets);
    }
}

/// The strength set of the unit at (`x`, `y`) in our block layer: its
/// filter block's set, unless all its transforms skipped and the frame
/// passes over such units (`passes_over_skipped`,
/// [`CdefParams::passes_over`]).
#[inline]
pub(crate) fn skipped_or_set(
    (state, indices): (&BlockState, &StrengthIndices),
    passes_over_skipped: bool,
    (x, y): (usize, usize),
) -> Option<u8> {
    let set = indices.get(x, y)?;
    (!passes_over_skipped || !state.skips_transform(x, y)).then_some(set)
}

/// What the encoder's CDEF does to the picture once its strengths are
/// chosen ([`choose_and_filter`], [`search_and_filter`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CdefOutput {
    /// Filter it: the picture becomes what a decoder outputs.
    Filtered,
    /// Leave it deblocked: nothing reads the picture. The strengths and
    /// indices are chosen and coded the same, so a decoder filters as it
    /// would have; the choice itself read only trial filterings of the
    /// deblocked picture, never the filtered one.
    ChosenOnly,
}

/// [`apply`] after a search, from the unfiltered planes it copied, where
/// `output` asks for the filtered picture.
fn apply_searched(
    picture: &mut Picture,
    units: &[Unit],
    (params, output): (CdefParams, CdefOutput),
    dsp: &Dsp,
    unfiltered: &mut UnfilteredPlanes,
) {
    if output == CdefOutput::ChosenOnly {
        return;
    }
    for plane in PlaneIndex::ALL {
        if params.filters_plane(plane) {
            let input = unfiltered.plane(picture, plane);
            filter_plane(picture, plane, input, units, params, dsp);
        }
    }
}

/// Filter `plane` of `picture` in place from its unfiltered copy `input`.
fn filter_plane(
    picture: &mut Picture,
    plane: PlaneIndex,
    input: &CdefSource,
    units: &[Unit],
    params: CdefParams,
    dsp: &Dsp,
) {
    filter_units(
        dsp,
        input,
        &mut picture.plane_mut(plane).view_mut(),
        units,
        params.damping,
        plane,
        |unit| params.sets[usize::from(unit.set)].plane(plane),
    );
}

/// `av2_cdef_filter_fb` for one plane: filter every listed unit, with the
/// strength `strength` gives it, from the padded unfiltered `input` into
/// `output`.
///
/// The units go to the kernels in one [`Dsp::cdef_filter_blocks`] call per
/// secondary strength (the call shares it between its blocks), not one
/// call per unit: the per-call checks and strength set-up were twice the
/// work of AV1's per-plane calls (x86 `cdef_filter_blocks` self cost 142M
/// against 46M instructions, crowd 720p CBR 600, 31 frames). Every unit
/// reads only the unfiltered `input` and writes its own block of `output`,
/// so the order of the calls cannot change the result.
fn filter_units(
    dsp: &Dsp,
    input: &CdefSource,
    output: &mut PlaneViewMut<'_>,
    units: &[Unit],
    damping: u8,
    plane: PlaneIndex,
    strength: impl Fn(&Unit) -> Strength,
) {
    let chroma = plane != PlaneIndex::Y;
    let size = UNIT >> usize::from(chroma);
    let damping = damping - u8::from(chroma);
    // The blocks of each coded secondary strength.
    let mut by_secondary: [Vec<CdefBlock>; SECONDARY_STRENGTHS as usize] = Default::default();
    for unit in units {
        let strength = strength(unit);
        if let Some(block) = trial_block(unit, strength, chroma) {
            by_secondary[usize::from(strength.secondary)].push(block);
        }
    }
    for (secondary, blocks) in (0..SECONDARY_STRENGTHS).zip(&by_secondary) {
        if !blocks.is_empty() {
            let secondary = Strength {
                primary: 0,
                secondary,
            }
            .secondary_value();
            dsp.cdef_filter_blocks(size, input, blocks, secondary, damping, output);
        }
    }
}

/// The filter's block description, absent when it leaves every sample alone.
fn trial_block(unit: &Unit, strength: Strength, chroma: bool) -> Option<CdefBlock> {
    let shift = usize::from(chroma);
    let pri = if chroma {
        strength.primary
    } else {
        nc_dsp::cdef_adjust_strength(strength.primary, unit.var)
    };
    (pri != 0 || strength.secondary != 0).then_some(CdefBlock {
        x: unit.x >> shift,
        y: unit.y >> shift,
        pri,
        dir: if strength.primary == 0 { 0 } else { unit.dir },
    })
}

/// AC steps (AV1 `ac_qlookup` scale) from which the damping grows by one:
/// AV1's `3 + (base_q_idx >> 6)` (SVT-AV1 real time) at qindex 64, 128, 192.
const DAMPING_STEPS: [f32; 3] = [72.0, 177.0, 552.0];

/// The quantiser model's strength set and damping for AC step `step` (AV1
/// `ac_qlookup` scale).
fn model_strengths(step: f32, intra: bool) -> (StrengthSet, u8) {
    let q = step.min(nc_encoder::CDEF_MODEL_MAX_Q);
    let (luma, chroma) = nc_encoder::cdef_strengths_from_q(q, intra);
    let set = StrengthSet {
        luma: Strength {
            primary: luma.0,
            secondary: luma.1,
        },
        chroma: Strength {
            primary: chroma.0,
            secondary: chroma.1,
        },
    };
    let damping = MIN_DAMPING + DAMPING_STEPS.iter().filter(|&&s| q >= s).count() as u8;
    (set, damping)
}

/// The units on every `period`-th row of units.
fn sampled_units(units: &[Unit], period: usize) -> Vec<Unit> {
    units
        .iter()
        .filter(|unit| (unit.y / UNIT).is_multiple_of(period))
        .copied()
        .collect()
}

/// Fewest units the probe measures when the picture has that many: on
/// static content few units code a residual (only those are filtered), and
/// every 16th row of them left a handful or none, so the probe chose off
/// or a strong set on noise (pool clip `otw_natural_noise`, 960x540 at
/// 100-180 kbps: AV2 Fast lost 0.08 dB at +0.5% bytes against the old
/// model, where the search, on twice the rows, did not). 64 holds that clip
/// (+0.23 dB at 100 kbps, +0.21 dB at 1000) at +3.8% c8a time on the lens
/// for the probe against the old model; 256 cost +6.1%, as the search.
const MIN_PROBE_UNITS: usize = 64;

/// The units on every `period`-th row of units, the period halved until
/// at least [`MIN_PROBE_UNITS`] are kept (or every unit): the sample costs
/// little where the coded units are sparse.
fn probe_units(units: &[Unit], period: usize) -> Vec<Unit> {
    let mut period = period.max(1);
    loop {
        let sampled = sampled_units(units, period);
        if period == 1 || sampled.len() >= MIN_PROBE_UNITS {
            return sampled;
        }
        period /= 2;
    }
}

/// The single-set probe: for luma and for chroma, the strength among off,
/// the quantiser model's and the shared probe ladder
/// ([`nc_encoder::cdef_probe_candidates`]; for luma then the grid's
/// stronger neighbours of the best, [`nc_encoder::cdef_probe_luma_refinement`])
/// with the least squared error against `source` on every
/// `check_row_period`-th row of units (more where few units are coded,
/// [`probe_units`]); then filter `picture` (deblocked, it becomes the
/// reference) with them, unless `output` says nothing reads it.
///
/// `step` is the frame's AC quantiser step on AV1's `ac_qlookup` scale.
/// Skipping the probe on the other rows saves most of the trial filtering
/// (fifteen sixteenths at Fast's period 16); whole rows of units keep the
/// sample representative of the picture's content.
pub(crate) fn choose_and_filter(
    source: &mut SourceFetch<'_>,
    picture: &mut Picture,
    (state, indices): (&BlockState, &StrengthIndices),
    (step, intra, check_row_period): (f32, bool, usize),
    output: CdefOutput,
    dsp: &Dsp,
    scratch: &mut CdefScratch,
) -> CdefParams {
    let (model, damping) = model_strengths(step, intra);
    scratch.unfiltered.start();
    let units = filtered_units(
        dsp,
        &picture.plane(PlaneIndex::Y).view(),
        state,
        indices,
        true,
    );
    // A frame with nothing to filter (every block skipped) codes CDEF off:
    // the reconstruction is the same, without the probe's plane copies
    // and the strength set's header bits (as [`search_and_filter`]).
    if units.is_empty() {
        return CdefParams::OFF;
    }
    let sampled = probe_units(&units, check_row_period);
    // The least sampled error among `candidates` (the first on ties).
    let mut best = |planes: &[PlaneIndex], candidates: &[(u8, u8)]| {
        let strengths: Vec<Strength> = candidates
            .iter()
            .map(|&(primary, secondary)| Strength { primary, secondary })
            .collect();
        let errors = unit_errors(
            (&mut *source, &*picture),
            &sampled,
            damping,
            &strengths,
            planes,
            (1, |_: &Unit| 0),
            dsp,
            scratch,
        );
        let mut chosen = 0;
        for (index, &error) in errors.iter().enumerate() {
            if error < errors[chosen] {
                chosen = index;
            }
        }
        (candidates[chosen], errors[chosen])
    };
    let luma_first = nc_encoder::cdef_probe_candidates(
        (model.luma.primary, model.luma.secondary),
        &nc_encoder::CDEF_PROBE_LUMA,
    );
    let (mut luma, least) = best(&[PlaneIndex::Y], &luma_first);
    let refinement = nc_encoder::cdef_probe_luma_refinement(luma, &luma_first);
    if !refinement.is_empty() {
        let (refined, error) = best(&[PlaneIndex::Y], &refinement);
        if error < least {
            luma = refined;
        }
    }
    let chroma_candidates = nc_encoder::cdef_probe_candidates(
        (model.chroma.primary, model.chroma.secondary),
        &nc_encoder::CDEF_PROBE_CHROMA,
    );
    let (chroma, _) = best(&[PlaneIndex::U, PlaneIndex::V], &chroma_candidates);
    let set = StrengthSet {
        luma: Strength {
            primary: luma.0,
            secondary: luma.1,
        },
        chroma: Strength {
            primary: chroma.0,
            secondary: chroma.1,
        },
    };
    if set.is_off() {
        return CdefParams::OFF;
    }
    let params = CdefParams::with_sets(damping, &[set]).expect("strengths within syntax range");
    apply_searched(
        picture,
        &units,
        (params, output),
        dsp,
        &mut scratch.unfiltered,
    );
    params
}

/// Header bits of one strength set, at most (two long-form strengths).
const SET_HEADER_BITS: f64 = 2.0 * (1 + STRENGTH_BITS) as f64;

/// The candidate strengths of one plane type around `model`
/// ([`nc_encoder::cdef_set_candidates`]).
fn candidates(model: Strength, primaries: &[u8], secondaries: &[u8]) -> Vec<Strength> {
    nc_encoder::cdef_set_candidates((model.primary, model.secondary), primaries, secondaries)
        .into_iter()
        .map(|(primary, secondary)| Strength { primary, secondary })
        .collect()
}

/// Approximate bits of one filter block's index with `count` sets: the
/// "set 0" flag, plus the index among the other sets for three or more.
fn index_bits(count: usize) -> f64 {
    match count {
        0 | 1 => 0.0,
        2 => 1.0,
        _ => 1.0 + ((count - 1) as f64).log2(),
    }
}

/// How [`search_and_filter`] searches.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SearchOptions {
    /// Most strength sets the frame may code (1..=[`MAX_SETS`]).
    pub max_sets: usize,
    /// Every `row_period`-th row of 8×8 units measures the candidates.
    pub row_period: usize,
}

/// The unfiltered planes of the picture being searched, each copied once
/// on first use: the search's trials and the final filtering read the same
/// deblocked samples (the search filters only into its trial buffer), so
/// the filtering need not copy them again (a 720p frame's planes are
/// ~1.4 MB; the second copy was ~0.3% of the encoder's Jetson cycles).
#[derive(Debug, Default)]
struct UnfilteredPlanes {
    planes: [CdefSource; PlaneIndex::ALL.len()],
    copied: [bool; PlaneIndex::ALL.len()],
}

impl UnfilteredPlanes {
    /// Forget the copies: a new picture is searched.
    fn start(&mut self) {
        self.copied = [false; PlaneIndex::ALL.len()];
    }

    /// The unfiltered `plane` of `picture`, which must not have been
    /// filtered since [`Self::start`].
    fn plane(&mut self, picture: &Picture, plane: PlaneIndex) -> &CdefSource {
        let index = plane as usize;
        if !self.copied[index] {
            self.planes[index].fill_from(&picture.plane(plane).view());
            self.copied[index] = true;
        }
        &self.planes[index]
    }
}

/// The CDEF search's reusable buffers, kept by the backend across frames.
#[derive(Debug, Default)]
pub(crate) struct CdefScratch {
    /// The unfiltered planes the trials and the filter read.
    unfiltered: UnfilteredPlanes,
    /// One candidate's trial filtering of a plane ([`unit_errors`]). Kept,
    /// and only grown, so a frame does not zero-fill a new plane-sized
    /// buffer per plane (~0.6% of x86 instructions in `memset`).
    trial: Vec<u8>,
    /// The blocks to filter at one candidate's strength.
    trial_blocks: Vec<CdefBlock>,
    /// [`filter_picture`]'s buffers.
    picture: PictureFilterScratch,
}

impl CdefScratch {
    /// Buffers for [`filter_picture`] without a search; the search's
    /// copies are forgotten.
    pub(crate) fn unsearched_source(&mut self) -> &mut PictureFilterScratch {
        self.unfiltered.start();
        &mut self.picture
    }
}

/// The encoder's strength search: measure every luma and chroma candidate
/// (around the quantiser model, `step` on AV1's `ac_qlookup` scale) per
/// filter block on every `row_period`-th row of units, choose up to
/// `max_sets` sets and each filter block's index (stored in `indices`, whose
/// coded filter blocks hold placeholders) by distortion plus `lambda`
/// (squared error per bit) times the index and header bits, and filter
/// `picture` with them, unless `output` says nothing reads it.
///
/// Sampling rows of units scales the trial filtering down by `row_period`;
/// whole rows keep each filter block's sample spread over its content.
pub(crate) fn search_and_filter(
    source: &mut SourceFetch<'_>,
    picture: &mut Picture,
    state: &BlockState,
    indices: &mut StrengthIndices,
    step: f32,
    intra: bool,
    (options, output): (SearchOptions, CdefOutput),
    lambda: f64,
    dsp: &Dsp,
    scratch: &mut CdefScratch,
) -> CdefParams {
    let (model, damping) = model_strengths(step, intra);
    scratch.unfiltered.start();
    let luma = candidates(
        model.luma,
        &nc_encoder::CDEF_SET_LUMA_PRIMARIES,
        &nc_encoder::CDEF_SET_LUMA_SECONDARIES,
    );
    let chroma = candidates(
        model.chroma,
        &nc_encoder::CDEF_SET_CHROMA_PRIMARIES,
        &nc_encoder::CDEF_SET_CHROMA_SECONDARIES,
    );
    let mut units = filtered_units(
        dsp,
        &picture.plane(PlaneIndex::Y).view(),
        state,
        indices,
        true,
    );
    if units.is_empty() {
        return CdefParams::OFF;
    }
    // One error-table row per filter block with an index.
    let mut rows = vec![usize::MAX; indices.indices.len()];
    let mut coded = Vec::new();
    for (block, index) in indices.indices.iter().enumerate() {
        if index.is_some() {
            rows[block] = coded.len();
            coded.push(block);
        }
    }
    let row = |unit: &Unit| rows[indices.block(unit.x, unit.y)];
    let sampled = sampled_units(&units, options.row_period);
    let tables = [
        (&luma, &[PlaneIndex::Y][..]),
        (&chroma, &[PlaneIndex::U, PlaneIndex::V][..]),
    ]
    .map(|(candidates, planes)| {
        unit_errors(
            (&mut *source, &*picture),
            &sampled,
            damping,
            candidates,
            planes,
            (coded.len(), row),
            dsp,
            scratch,
        )
    });
    let [luma_errors, chroma_errors] = &tables;
    let selection = nc_encoder::select_joint_strength_sets(
        (luma_errors, luma.len()),
        (chroma_errors, chroma.len()),
        options.row_period as u64,
        options.max_sets,
        lambda,
        |n| n as f64 * SET_HEADER_BITS + index_bits(n) * coded.len() as f64,
    );
    let sets: Vec<StrengthSet> = selection
        .sets
        .iter()
        .map(|&pair| StrengthSet {
            luma: luma[pair / chroma.len()],
            chroma: chroma[pair % chroma.len()],
        })
        .collect();
    if sets.iter().all(|set| set.is_off()) {
        return CdefParams::OFF;
    }
    for (&block, &choice) in coded.iter().zip(&selection.choices) {
        indices.indices[block] = Some(choice as u8);
    }
    for unit in &mut units {
        unit.set = indices
            .get(unit.x, unit.y)
            .expect("filtered units have an index");
    }
    let params = CdefParams::with_sets(damping, &sets).expect("strengths within syntax range");
    apply_searched(
        picture,
        &units,
        (params, output),
        dsp,
        &mut scratch.unfiltered,
    );
    params
}

/// Squared error against the source of `units` of `planes` filtered with
/// each candidate strength, summed per row of the error table: row
/// `row(unit)` of `rows`, `candidates.len()` values per row.
fn unit_errors(
    (source, picture): (&mut SourceFetch<'_>, &Picture),
    units: &[Unit],
    damping: u8,
    candidates: &[Strength],
    planes: &[PlaneIndex],
    (rows, row): (usize, impl Fn(&Unit) -> usize),
    dsp: &Dsp,
    scratch: &mut CdefScratch,
) -> Vec<u64> {
    let mut errors = vec![0; rows * candidates.len()];
    let error_rows: Vec<_> = units.iter().map(row).collect();
    let mut first = 0;
    let luma_runs: Vec<_> = if planes == [PlaneIndex::Y] {
        units
            .chunk_by(|left, right| left.y == right.y && left.x + UNIT == right.x)
            .map(|run| {
                let offset = first;
                first += run.len();
                (offset, run)
            })
            .collect()
    } else {
        Vec::new()
    };
    let CdefScratch {
        unfiltered: unfiltered_planes,
        trial,
        trial_blocks,
        ..
    } = scratch;
    for &plane in planes {
        let unfiltered = picture.plane(plane).view();
        let (width, height) = (unfiltered.width(), unfiltered.height());
        let storage = unfiltered_planes.plane(picture, plane);
        let side = UNIT >> usize::from(plane != PlaneIndex::Y);
        // Scoring reads only the measured blocks.
        if trial.len() < width * height {
            trial.resize(width * height, 0);
        }
        let filtered = &mut trial[..width * height];
        let min_luma_contrast = if plane == PlaneIndex::Y {
            units.iter().map(|unit| unit.var as u32).min()
        } else {
            None
        };
        let mut measured_rows = None;
        for (index, &candidate) in candidates.iter().enumerate() {
            let measured = if candidate.is_off() {
                unfiltered
            } else {
                // Only primary-only luma can leave a measured block
                // untouched. Attenuation is monotonic in contrast, so
                // test the weakest block once for the whole candidate.
                if candidate.secondary == 0
                    && min_luma_contrast.is_some_and(|min| {
                        nc_dsp::cdef_adjust_strength(candidate.primary, min as i32) == 0
                    })
                {
                    let rows = measured_rows.get_or_insert_with(|| unit_rows(units, plane, side));
                    for &y in rows.iter() {
                        filtered[y * width..(y + 1) * width].copy_from_slice(unfiltered.row(y));
                    }
                }
                let mut out = PlaneViewMut::new(filtered, width, width, height)
                    .expect("a plane-sized buffer");
                let chroma = plane != PlaneIndex::Y;
                trial_blocks.clear();
                trial_blocks.extend(
                    units
                        .iter()
                        .filter_map(|unit| trial_block(unit, candidate, chroma)),
                );
                if !trial_blocks.is_empty() {
                    dsp.cdef_filter_blocks(
                        side,
                        storage,
                        trial_blocks,
                        candidate.secondary_value(),
                        damping - u8::from(chroma),
                        &mut out,
                    );
                }
                PlaneView::new(filtered, width, width, height).expect("a plane-sized buffer")
            };
            let measured = (plane, &measured);
            let table = (&mut errors[..], candidates.len(), index);
            if luma_runs.is_empty() {
                add_unit_errors(
                    dsp,
                    (&mut *source, measured),
                    (units, &error_rows),
                    side,
                    table,
                );
            } else {
                add_run_errors(
                    dsp,
                    (&mut *source, measured),
                    (&luma_runs, &error_rows),
                    table,
                );
            }
        }
    }
    errors
}

/// Add each of `units`' squared error between `measured` and the source
/// (fetched a row of units at a time) to its row `rows[i]` of the error
/// table, at column `index` of `stride`.
fn add_unit_errors(
    dsp: &Dsp,
    (source, (plane, measured)): (&mut SourceFetch<'_>, (PlaneIndex, &PlaneView<'_>)),
    (units, rows): (&[Unit], &[usize]),
    side: usize,
    (errors, stride, index): (&mut [u64], usize, usize),
) {
    let mut first = 0;
    for row_units in units.chunk_by(|left, right| left.y == right.y) {
        let area = source.fetch_rows(row_units[0].y..row_units[0].y + UNIT);
        let original = area.plane(plane);
        let unit_rows = &rows[first..][..row_units.len()];
        first += row_units.len();
        for (unit, &row) in row_units.iter().zip(unit_rows) {
            errors[row * stride + index] += unit_sse(dsp, (original, measured), unit, side, plane);
        }
    }
}

/// [`add_unit_errors`] for luma `runs` (first unit's index, units), scored
/// by [`add_luma_run_errors`], the source fetched a row of units at a time.
fn add_run_errors(
    dsp: &Dsp,
    (source, (plane, measured)): (&mut SourceFetch<'_>, (PlaneIndex, &PlaneView<'_>)),
    (runs, rows): (&[(usize, &[Unit])], &[usize]),
    (errors, stride, index): (&mut [u64], usize, usize),
) {
    for row_runs in runs.chunk_by(|left, right| left.1[0].y == right.1[0].y) {
        let top = row_runs[0].1[0].y;
        let area = source.fetch_rows(top..top + UNIT);
        for &(first, run) in row_runs {
            let run_rows = &rows[first..][..run.len()];
            add_luma_run_errors(
                dsp,
                (area.plane(plane), measured),
                (run, run_rows),
                (&mut *errors, stride, index),
            );
        }
    }
}

/// Score a contiguous luma run with the shared row kernel, keeping
/// each 8x8 score in its own filter block's error row.
fn add_luma_run_errors(
    dsp: &Dsp,
    (original, measured): (&SourcePlane<'_>, &PlaneView<'_>),
    (run, rows): (&[Unit], &[usize]),
    (errors, stride, index): (&mut [u64], usize, usize),
) {
    const CELLS_PER_VECTOR: usize = 4;
    const CELLS_PER_CALL: usize = 32;
    if run.len() < CELLS_PER_VECTOR {
        for (unit, &row) in run.iter().zip(rows) {
            errors[row * stride + index] +=
                unit_sse(dsp, (original, measured), unit, UNIT, PlaneIndex::Y);
        }
        return;
    }
    let mut scores = [0u32; CELLS_PER_CALL];
    for (run, rows) in run.chunks(CELLS_PER_CALL).zip(rows.chunks(CELLS_PER_CALL)) {
        let (x, y) = (run[0].x, run[0].y);
        let width = run.len() * UNIT;
        let inside = "CDEF units lie inside the plane";
        // The run in the parts the source lies in (whole units each).
        for part in original.parts(x..x + width, y..y + UNIT) {
            let columns = part.view.width();
            let measured = measured.sub_view(part.x, y, columns, UNIT).expect(inside);
            let first = (part.x - x) / UNIT;
            dsp.sse_8x8_row(
                &part.view,
                &measured,
                &mut scores[first..first + columns / UNIT],
            );
        }
        for (&score, &row) in scores.iter().zip(rows) {
            errors[row * stride + index] += u64::from(score);
        }
    }
}

/// The rows of `plane` that the blocks of `units` (raster order, `side`
/// samples square in that plane) cover, ascending.
fn unit_rows(units: &[Unit], plane: PlaneIndex, side: usize) -> Vec<usize> {
    let shift = usize::from(plane != PlaneIndex::Y);
    let mut rows: Vec<usize> = Vec::new();
    for unit in units {
        let top = unit.y >> shift;
        if rows.last().is_none_or(|&last| last < top) {
            rows.extend(top..top + side);
        }
    }
    rows
}

/// Squared error of one unit of `plane` (`side` samples square) between
/// `original` and `measured`.
fn unit_sse(
    dsp: &Dsp,
    (original, measured): (&SourcePlane<'_>, &PlaneView<'_>),
    unit: &Unit,
    side: usize,
    plane: PlaneIndex,
) -> u64 {
    let shift = usize::from(plane != PlaneIndex::Y);
    let (x, y) = (unit.x >> shift, unit.y >> shift);
    let size = BlockSize::new(side, side).expect("CDEF units are 8x8 or 4x4");
    let inside = "units lie inside the plane";
    let original = original.block(x, y, side, side);
    let measured = measured.sub_view(x, y, side, side).expect(inside);
    u64::from(dsp.variance(size, &original, &measured).sse)
}

/// Uniformly random parameters (or off), so `debug.random_decisions`
/// streams exercise every strength and damping; with `multiple_sets`, also
/// every set count (pair with [`random_indices`]).
pub(crate) fn random_params(random: &mut nc_encoder::DebugRng, multiple_sets: bool) -> CdefParams {
    /// Chance (of 256) that a random frame leaves CDEF off.
    const OFF_CHANCE: u64 = 32;
    if random.chance(OFF_CHANCE) {
        return CdefParams::OFF;
    }
    let count = if multiple_sets {
        1 + random.below(MAX_SETS as u64) as usize
    } else {
        1
    };
    let mut strength = || Strength {
        primary: random.below(u64::from(MAX_PRIMARY) + 1) as u8,
        secondary: random.below(u64::from(SECONDARY_STRENGTHS)) as u8,
    };
    let mut sets = [StrengthSet::OFF; MAX_SETS];
    for set in &mut sets[..count] {
        set.luma = strength();
        set.chroma = strength();
    }
    let damping = MIN_DAMPING + random.below(u64::from(MAX_DAMPING - MIN_DAMPING) + 1) as u8;
    CdefParams::with_sets(damping, &sets[..count]).expect("strengths within syntax range")
}

/// Give every coded filter block a uniformly random index among `params`'
/// sets.
pub(crate) fn random_indices(
    random: &mut nc_encoder::DebugRng,
    params: CdefParams,
    indices: &mut StrengthIndices,
) {
    let count = params.sets().len().max(1) as u64;
    for index in indices.indices.iter_mut().flatten() {
        *index = random.below(count) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_syntax_roundtrips() {
        let sets = [
            CdefParams::OFF,
            CdefParams::new(3, Strength::OFF, Strength::OFF).unwrap(),
            CdefParams::new(
                5,
                Strength {
                    primary: 0,
                    secondary: 3,
                },
                Strength {
                    primary: 15,
                    secondary: 3,
                },
            )
            .unwrap(),
            CdefParams::new(
                6,
                Strength {
                    primary: 4,
                    secondary: 1,
                },
                Strength::OFF,
            )
            .unwrap(),
        ];
        for single_picture in [false, true] {
            for params in sets {
                let mut bits = BitWriter::new();
                params.write(&mut bits, single_picture);
                bits.put_bits(0x5, 3);
                bits.byte_align_zero();
                let bytes = bits.into_bytes();
                let mut reader = BitReader::new(&bytes);
                let read = CdefParams::read(
                    &mut reader,
                    single_picture,
                    (!single_picture).then_some(false),
                )
                .unwrap();
                let expected = if single_picture && !params.filters() {
                    CdefParams::OFF
                } else {
                    params
                };
                assert_eq!(read, expected);
                assert_eq!(reader.read_bits(3).unwrap(), 0x5);
            }
        }
    }

    fn sets(count: usize) -> Vec<StrengthSet> {
        (0..count)
            .map(|i| StrengthSet {
                luma: Strength {
                    primary: (i * 2) as u8,
                    secondary: (i % 4) as u8,
                },
                chroma: Strength {
                    primary: (15 - i) as u8,
                    secondary: ((i + 1) % 4) as u8,
                },
            })
            .collect()
    }

    #[test]
    fn several_strength_sets_roundtrip() {
        for count in [2, 3, MAX_SETS] {
            let params = CdefParams::with_sets(4, &sets(count)).unwrap();
            let mut bits = BitWriter::new();
            params.write(&mut bits, false);
            bits.byte_align_zero();
            let bytes = bits.into_bytes();
            let read = CdefParams::read(&mut BitReader::new(&bytes), false, Some(false)).unwrap();
            assert_eq!(read, params);
            assert_eq!(read.sets(), &sets(count)[..]);
        }
        assert!(CdefParams::with_sets(4, &sets(MAX_SETS + 1)).is_err());
        assert!(CdefParams::with_sets(4, &[]).is_err());
    }

    #[test]
    fn strength_indices_roundtrip_with_left_contexts() {
        const QINDEX: u8 = 120;
        // 5x3 filter blocks; every third has no index (all skipped).
        let (width, height) = (5 * FILTER_BLOCK, 3 * FILTER_BLOCK);
        for count in 1..=MAX_SETS {
            let params = CdefParams::with_sets(3, &sets(count)).unwrap();
            for adaptive in [false, true] {
                let mut written = StrengthIndices::new(width, height);
                for (i, index) in written.indices.iter_mut().enumerate() {
                    *index = (i % 3 != 2).then_some(((i * 5 + i / 4) % count) as u8);
                }
                let mut writer = Writer::new();
                let mut reader_models = None;
                if adaptive {
                    writer.enable_adaptation(QINDEX);
                    reader_models = Some(QINDEX);
                }
                let mut defaults = TileCdfs::new(QINDEX);
                for position in written.coded_positions() {
                    write_index(&mut writer, params, &written, position, &mut defaults).unwrap();
                }
                writer.literal(0x2a, 6).unwrap();
                let bytes = writer.finish();
                let mut reader = Reader::new(&bytes).unwrap();
                if let Some(qindex) = reader_models {
                    reader.enable_adaptation(qindex);
                }
                let mut read = StrengthIndices::new(width, height);
                for y in (0..height).step_by(FILTER_BLOCK) {
                    for x in (0..width).step_by(FILTER_BLOCK) {
                        // A skipped block first, then the block that codes.
                        let skip = written.get(x, y).is_none();
                        read_index(&mut reader, params, &mut read, (x, y), true, None).unwrap();
                        read_index(
                            &mut reader,
                            params,
                            &mut read,
                            (x, y),
                            skip,
                            Some(&mut defaults),
                        )
                        .unwrap();
                    }
                }
                assert_eq!(reader.literal(6).unwrap(), 0x2a);
                assert_eq!(read.indices, written.indices);
            }
        }
    }

    #[test]
    fn rejects_out_of_range_parameters() {
        let strong = Strength {
            primary: 16,
            secondary: 0,
        };
        assert!(CdefParams::new(3, strong, Strength::OFF).is_err());
        assert!(CdefParams::new(7, Strength::OFF, Strength::OFF).is_err());
        assert!(CdefParams::new(2, Strength::OFF, Strength::OFF).is_err());
    }
}
