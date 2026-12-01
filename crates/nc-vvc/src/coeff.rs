//! H.266 §9.3 grouped diagonal AC/DC coefficient coding (§7.3.11.11):
//! sign data hiding, or the dependent quantisation state machine when the
//! slice uses it (`CoeffContexts::dependent`).
//!
//! Context derivation and binarization follow `VVenC` (BSD-3-Clause-Clear;
//! `THIRD_PARTY.md`). Encoder and bounded decoder share the syntax walk.
use crate::{
    cabac::CabacWriter, coeff_contexts::CoeffContexts, contexts::Context, decoder_cabac::Reader,
};
use nc_common::decode::{DecodeError, Result};
use nc_dsp::Dsp;

pub(crate) trait Bins {
    /// Whether the bins are read (decoding): the walk then skips what only
    /// writing or pricing needs, finding the coded values in the source.
    const READS: bool = false;
    /// Whether `bypass` inspects the bit value (false for `BitCost`).
    const NEEDS_BYPASS_VALUE: bool = true;
    fn bin(&mut self, c: &mut Context, value: bool) -> Result<bool>;
    fn bypass(&mut self, value: u32, bits: u32) -> Result<u32>;
    #[inline]
    fn with_local<R>(&mut self, code: impl FnOnce(&mut Self) -> R) -> R
    where
        Self: Sized,
    {
        code(self)
    }
}
#[allow(
    clippy::inline_always,
    reason = "inlined into the coefficient walk: one call per coded bin otherwise \
              (6.6M per 61-frame 720p VVC Fast encode)"
)]
impl Bins for CabacWriter {
    #[inline(always)]
    fn bin(&mut self, c: &mut Context, value: bool) -> Result<bool> {
        self.encode_bin(c, value);
        Ok(value)
    }
    #[inline(always)]
    fn bypass(&mut self, value: u32, bits: u32) -> Result<u32> {
        self.encode_bypass(value, bits);
        Ok(value)
    }
    #[inline]
    fn with_local<R>(&mut self, code: impl FnOnce(&mut Self) -> R) -> R {
        CabacWriter::with_local(self, code)
    }
}
#[allow(
    clippy::inline_always,
    reason = "coefficient decoding otherwise calls a CABAC wrapper for each bin"
)]
impl Bins for Reader<'_> {
    const READS: bool = true;
    #[inline(always)]
    fn bin(&mut self, c: &mut Context, _: bool) -> Result<bool> {
        self.bin(c)
    }
    #[inline(always)]
    fn bypass(&mut self, _: u32, bits: u32) -> Result<u32> {
        self.bypass_bits(bits)
    }
}

/// Coefficients of one luma coefficient group (§7.3.11.11).
use crate::scan::GROUP_SIZE;
/// Coefficient groups of the largest (32x32) transform block: one bit each
/// of the walk's coded-group mask.
const MAX_GROUPS: usize = 64;
const _: () = assert!(MAX_GROUPS <= u64::BITS as usize);

/// Scan or raster positions of one coefficient group, in coding order,
/// without allocating (a group holds at most `GROUP_SIZE`; a coded region
/// holds at most `MAX_SIDE` squared positions, so each fits 16 bits).
#[derive(Default)]
struct GroupPositions {
    positions: [u16; GROUP_SIZE],
    len: usize,
}
impl GroupPositions {
    fn push(&mut self, position: usize) {
        debug_assert!(position < MAX_SIDE * MAX_SIDE);
        self.positions[self.len] = position as u16;
        self.len += 1;
    }
    fn is_empty(&self) -> bool {
        self.len == 0
    }
    fn as_slice(&self) -> &[u16] {
        &self.positions[..self.len]
    }
}

const GROUP_START: [usize; 10] = [0, 1, 2, 3, 4, 6, 8, 12, 16, 24];
/// The last-position prefix group ([`GROUP_START`]) of each coordinate of a
/// coded side, looked up rather than searched for every priced block.
const POSITION_GROUPS: [u8; MAX_SIDE] = {
    let mut groups = [0; MAX_SIDE];
    let mut pos = 0;
    while pos < MAX_SIDE {
        let mut group = GROUP_START.len() - 1;
        while GROUP_START[group] > pos {
            group -= 1;
        }
        groups[pos] = group as u8;
        pos += 1;
    }
    groups
};
/// The last-position prefix group of coordinate `pos` (below [`MAX_SIDE`]).
fn position_group(pos: usize) -> usize {
    usize::from(POSITION_GROUPS[pos])
}

/// Context-coded bins one transform block may spend: H.266 caps them at
/// 1.75 times its sample count (§7.3.11.11 `remBinsPass1`).
pub(crate) const fn context_bin_budget(samples: usize) -> usize {
    samples * 28 / 16
}

/// A position's flags are context coded only while at least this many bins
/// of the budget remain (its significance, greater-than-one, parity and
/// greater-than-three flags); later positions are coded in bypass.
pub(crate) const MIN_REGULAR_BUDGET: usize = 4;

/// A group hides its first level's sign when its last and first nonzero
/// scan positions are more than this apart (§7.3.11.11 `signHidden`).
pub(crate) const SIGN_HIDING_THRESHOLD: usize = 3;

/// `CoeffMinY` and `CoeffMaxY` without extended precision (§7.4.11.11):
/// `TransCoeffLevel` is a 16-bit value, so a level's magnitude reaches
/// 32768 only when negative.
const COEFF_MIN: i32 = i16::MIN as i32;
const COEFF_MAX: i32 = i16::MAX as i32;
/// The contexts (indices into `last_x` / `last_y`) of the bins of a
/// last-position prefix of a transform block `side` samples along that
/// coordinate (§9.3.4.2.4: luma `offsetY[log2 − 1]`, 64-point sides too),
/// derived once per coordinate rather than for every bin.
#[derive(Clone, Copy)]
struct LastPrefixContexts {
    offset: usize,
    shift: usize,
}
impl LastPrefixContexts {
    fn new(side: usize, ch: usize) -> Self {
        let log2 = side.ilog2() as usize;
        let (offset, shift) = if ch == 0 {
            ([0, 0, 0, 3, 6, 10, 15][log2], (log2 + 1) >> 2)
        } else {
            (0, (side >> 3).min(2))
        };
        Self { offset, shift }
    }
    /// The context of bin `bin`.
    fn context(self, bin: usize) -> usize {
        self.offset + (bin >> self.shift)
    }
}

/// The coded side (§7.3.11.11 `log2ZoTbWidth`: a DCT-II keeps its 32
/// lowest frequencies) of a transform block side.
fn coded_side(side: usize) -> usize {
    side.min(MAX_SIDE)
}

/// The last-position prefix of `value` along a transform block side of
/// `side` samples: as many bins as its coded side needs (`cMax`), with
/// contexts by the whole side.
fn last_prefix(
    io: &mut impl Bins,
    c: &mut [Context],
    value: usize,
    side: usize,
    ch: usize,
) -> Result<usize> {
    let target = position_group(value);
    let largest = position_group(coded_side(side) - 1);
    let contexts = LastPrefixContexts::new(side, ch);
    let mut group = 0;
    while group < largest && io.bin(&mut c[contexts.context(group)], target > group)? {
        group += 1;
    }
    Ok(group)
}

/// Bits of coding `value` as one coordinate (`x` with `c.last_x`, `y`
/// with `c.last_y`) of a block's last significant position along a
/// transform block side of `side` samples, from the context states as they
/// stand (no adaptation between the bins).
pub(crate) fn last_coordinate_bits(
    contexts: &[Context],
    value: usize,
    side: usize,
    ch: usize,
) -> f32 {
    let largest = position_group(coded_side(side) - 1);
    let target = position_group(value);
    let prefix_contexts = LastPrefixContexts::new(side, ch);
    let prefix: f32 = (0..target.min(largest))
        .map(|bin| contexts[prefix_contexts.context(bin)].bits(true))
        .sum();
    let stop = if target < largest {
        contexts[prefix_contexts.context(target)].bits(false)
    } else {
        0.
    };
    let suffix = if target > 3 { (target - 2) >> 1 } else { 0 };
    prefix + stop + suffix as f32
}
/// [`last_coordinate_bits`] of every coordinate of a side of `side` (its
/// coded part) into `bits`, each prefix's bins summed once.
pub(crate) fn last_coordinate_table(
    contexts: &[Context],
    side: usize,
    ch: usize,
    bits: &mut [f32],
) {
    let coded = coded_side(side);
    let largest = position_group(coded - 1);
    let prefix_contexts = LastPrefixContexts::new(side, ch);
    let mut by_group = [0f32; GROUP_START.len()];
    let mut prefix = 0.;
    for (group, slot) in by_group.iter_mut().enumerate().take(largest + 1) {
        let stop = if group < largest {
            contexts[prefix_contexts.context(group)].bits(false)
        } else {
            0.
        };
        let suffix = if group > 3 { (group - 2) >> 1 } else { 0 };
        *slot = prefix + stop + suffix as f32;
        if group < largest {
            prefix += contexts[prefix_contexts.context(group)].bits(true);
        }
    }
    for (value, slot) in bits[..coded].iter_mut().enumerate() {
        *slot = by_group[position_group(value)];
    }
}

fn last_suffix(io: &mut impl Bins, group: usize, value: usize) -> Result<usize> {
    Ok(GROUP_START[group]
        + if group > 3 {
            io.bypass(
                value.saturating_sub(GROUP_START[group]) as u32,
                ((group - 2) >> 1) as u32,
            )? as usize
        } else {
            0
        })
}
/// The context template of a position (§9.3.4.2.8): the two positions to
/// its right, the two below and the one diagonally below-right, all later in
/// scan order and so coded before it.
pub(crate) const TEMPLATE: [(usize, usize); 5] = [(1, 0), (2, 0), (1, 1), (0, 1), (0, 2)];

/// Largest coded side of a transform block, and the side of the largest
/// one (a 64-point DCT-II codes 32 frequencies).
const MAX_SIDE: usize = crate::transform_tree::MAX_CODED_SIDE;
const LARGEST_SIDE: usize = 2 * MAX_SIDE;
/// Zero columns right of, and rows below, a block in [`Levels`]: the reach
/// of [`TEMPLATE`].
const PAD: usize = 2;

/// The magnitudes (in the end, the signed levels) decoded so far of a block,
/// on a grid `PAD` wider and taller than the block whose padding stays zero: every
/// position's [`TEMPLATE`] lies inside it, so it is read without bounds
/// tests. `AREA` is the padded grid's area (one instance per block size).
struct Levels<const SIDE: usize, const AREA: usize> {
    values: [i32; AREA],
    /// First-pass magnitudes and nonzero flags, packed as in the source grid.
    first_pass: [u8; AREA],
    log2: u32,
    height: usize,
}

impl<const SIDE: usize, const AREA: usize> Levels<SIDE, AREA> {
    fn new(width: usize, height: usize) -> Self {
        const { assert!(AREA == padded_area(SIDE)) };
        debug_assert!(width <= SIDE && height <= SIDE);
        Self {
            values: [0; AREA],
            first_pass: [0; AREA],
            log2: width.ilog2(),
            height,
        }
    }

    /// The grid index of raster position `pos` of the block.
    fn index(&self, pos: usize) -> usize {
        (pos >> self.log2) * (SIDE + PAD) + (pos & ((1 << self.log2) - 1))
    }
}

/// Storage needed by the shared syntax walk. Pricing has no reconstructed output.
trait LevelValues {
    const TRACKS_SIGN: bool = true;
    fn get(&self, pos: usize) -> i32;
    fn set(&mut self, pos: usize, value: i32);
    fn template_sum(&self, pos: usize) -> u32;
    /// The sum of `pos`'s [`TEMPLATE`] first-pass magnitudes
    /// ([`pass_one_magnitude`]) and how many of them are nonzero.
    fn pass_one_template(&self, pos: usize) -> (u32, u32);
}

impl<const SIDE: usize, const AREA: usize> LevelValues for Levels<SIDE, AREA> {
    fn get(&self, pos: usize) -> i32 {
        self.values[self.index(pos)]
    }

    fn set(&mut self, pos: usize, value: i32) {
        let index = self.index(pos);
        self.values[index] = value;
        self.first_pass[index] = packed_first_pass(value.unsigned_abs());
    }

    /// The sum of magnitudes at `pos`'s [`TEMPLATE`] positions (zero outside).
    #[inline]
    fn template_sum(&self, pos: usize) -> u32 {
        let reach = template_span::<SIDE, _>(&self.values, self.index(pos));
        let stride = SIDE + PAD;
        reach[1].unsigned_abs()
            + reach[2].unsigned_abs()
            + reach[stride + 1].unsigned_abs()
            + reach[stride].unsigned_abs()
            + reach[2 * stride].unsigned_abs()
    }

    fn pass_one_template(&self, pos: usize) -> (u32, u32) {
        first_pass_template::<SIDE>(&self.first_pass, self.index(pos))
    }
}

impl<const SIDE: usize, const AREA: usize> Levels<SIDE, AREA> {
    /// The block's levels in raster order into `levels`, when given.
    fn collect(&self, levels: Option<&mut Vec<i32>>) {
        let Some(levels) = levels else {
            return;
        };
        let width = 1 << self.log2;
        levels.clear();
        levels.reserve_exact(width * self.height);
        for row in self.values.chunks_exact(SIDE + PAD).take(self.height) {
            levels.extend_from_slice(&row[..width]);
        }
    }
}

/// A position's first-pass magnitude (at most 5) in the low bits of a
/// [`SourceLevels::first_pass`] entry, and whether it is nonzero above
/// them: the five template entries then add up to both template sums at
/// once (at most 25 below this shift, 5 above it: a byte holds both).
const NONZERO_SHIFT: u32 = 5;
/// The low bits of a summed [`SourceLevels::first_pass`] template.
const PASS_ONE_MASK: u32 = (1 << NONZERO_SHIFT) - 1;

/// Known encoder magnitudes, for writing and pricing. Every template neighbour is later
/// in the grouped scan, so the walk has priced it before any position reads
/// it: [`LevelValues::set`] records its first-pass magnitude and nonzero
/// flag, packed in one byte, on a grid `PAD` wider and taller than the block
/// whose padding, and every position not coded, stays zero. The grid is
/// sized to the block like [`Levels`] (36 bytes to clear for a 4x4) and
/// written once per coded position, rather than rebuilt from the source for
/// every coefficient group. Its row stride is fixed per grid size (`SIDE`,
/// the block's longer coded side, plus [`PAD`]), so a template's five
/// offsets are constants inside one bounds-checked span. Rice parameters,
/// needed only by levels above four and by bypass-coded positions, read the
/// source itself.
struct SourceLevels<'a, const SIDE: usize, const AREA: usize> {
    source: &'a [i32],
    width: usize,
    height: usize,
    log2: u32,
    /// First-pass magnitudes and nonzero flags, packed ([`NONZERO_SHIFT`]).
    first_pass: [u8; AREA],
}

impl<'a, const SIDE: usize, const AREA: usize> SourceLevels<'a, SIDE, AREA> {
    /// The grid's row stride.
    const STRIDE: usize = SIDE + PAD;
    fn new(source: &'a [i32], width: usize, height: usize) -> Self {
        const { assert!(AREA == padded_area(SIDE)) };
        debug_assert!(width <= SIDE && height <= SIDE);
        Self {
            source,
            width,
            height,
            log2: width.ilog2(),
            first_pass: [0; AREA],
        }
    }

    /// The grid index of raster position `pos` of the block.
    #[inline]
    fn index(&self, pos: usize) -> usize {
        (pos >> self.log2) * Self::STRIDE + (pos & (self.width - 1))
    }
}

impl<const SIDE: usize, const AREA: usize> LevelValues for SourceLevels<'_, SIDE, AREA> {
    const TRACKS_SIGN: bool = false;

    #[inline]
    fn get(&self, pos: usize) -> i32 {
        self.source[pos].unsigned_abs() as i32
    }

    #[inline]
    fn set(&mut self, pos: usize, value: i32) {
        let magnitude = value.unsigned_abs();
        let index = self.index(pos);
        self.first_pass[index] = packed_first_pass(magnitude);
    }

    #[inline]
    fn template_sum(&self, pos: usize) -> u32 {
        let (x, y) = (pos & (self.width - 1), pos >> self.log2);
        let w = self.width;
        let h = self.height;
        let mut sum = 0u32;
        if x + 1 < w {
            sum += self.source[pos + 1].unsigned_abs();
            if x + 2 < w {
                sum += self.source[pos + 2].unsigned_abs();
            }
            if y + 1 < h {
                sum += self.source[pos + w + 1].unsigned_abs();
            }
        }
        if y + 1 < h {
            sum += self.source[pos + w].unsigned_abs();
            if y + 2 < h {
                sum += self.source[pos + 2 * w].unsigned_abs();
            }
        }
        sum
    }

    #[inline]
    fn pass_one_template(&self, pos: usize) -> (u32, u32) {
        first_pass_template::<SIDE>(&self.first_pass, self.index(pos))
    }
}

/// Check one span for the five neighbours, whose offsets are then constants.
#[inline]
fn template_span<const SIDE: usize, T>(grid: &[T], index: usize) -> &[T] {
    let span = PAD * (SIDE + PAD) + 1;
    &grid[index..][..span]
}

#[inline]
fn packed_first_pass(magnitude: u32) -> u8 {
    (pass_one_magnitude(magnitude) | u32::from(magnitude != 0) << NONZERO_SHIFT) as u8
}

#[inline]
fn first_pass_template<const SIDE: usize>(grid: &[u8], index: usize) -> (u32, u32) {
    const { assert!(TEMPLATE.len() == 5) };
    let reach = template_span::<SIDE, _>(grid, index);
    let stride = SIDE + PAD;
    // TEMPLATE: (1, 0), (2, 0), (1, 1), (0, 1), (0, 2).
    // At most 5 x 5 below the shift, 5 above it.
    let packed = u32::from(reach[1])
        + u32::from(reach[2])
        + u32::from(reach[stride + 1])
        + u32::from(reach[stride])
        + u32::from(reach[2 * stride]);
    (packed & PASS_ONE_MASK, packed >> NONZERO_SHIFT)
}

/// A neighbour's magnitude as the first pass knows it: its flags imply at
/// most 4 or 5 (`sumAbsPass1`, §9.3.4.2.8).
#[inline]
pub(crate) fn pass_one_magnitude(magnitude: u32) -> u32 {
    magnitude.min(4 + (magnitude & 1))
}

/// Anti-diagonals past which a position's context offsets no longer change.
pub(crate) const DIAGONAL_CLASSES: usize = 11;
/// The `sig_coeff_flag` and greater-than/parity context offsets of a
/// position by its anti-diagonal (to [`DIAGONAL_CLASSES`]), luma then
/// chroma (§9.3.4.2.8: luma `d < 2`, `d < 5`; `d == 0`, `d < 3`, `d < 10`).
#[rustfmt::skip]
pub(crate) const DIAGONAL_OFFSETS: [[(u8, u8); DIAGONAL_CLASSES]; 2] = [
    [(8, 15), (8, 10), (4, 10), (4, 5), (4, 5), (0, 5), (0, 5), (0, 5), (0, 5), (0, 5), (0, 0)],
    [(4, 5), (4, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0)],
];

/// The `sig_coeff_flag` and greater-than/parity context offsets of a
/// position on anti-diagonal `diag` whose template holds `count` nonzero
/// levels summing to `sum` in first-pass magnitudes (§9.3.4.2.8).
#[inline]
pub(crate) fn template_contexts(sum: u32, count: u32, diag: usize, ch: usize) -> (usize, usize) {
    let (sig_offset, level_offset) =
        DIAGONAL_OFFSETS[usize::from(ch != 0)][diag.min(DIAGONAL_CLASSES - 1)];
    let sig = ((sum + 1) >> 1).min(3) as usize + usize::from(sig_offset);
    let level = (sum - count).min(4) as usize + 1 + usize::from(level_offset);
    (sig, level)
}
#[inline]
fn rice(values: &impl LevelValues, pos: usize, base: u32) -> u32 {
    rice_parameter(values.template_sum(pos), base)
}

/// The Rice parameter of a remainder whose template magnitudes sum to
/// `sum`, above a `base` the flags already implied (§9.3.3.2 `locSumAbs`).
pub(crate) fn rice_parameter(sum: u32, base: u32) -> u32 {
    match sum.saturating_sub(5 * base).min(31) {
        0..=6 => 0,
        7..=13 => 1,
        14..=27 => 2,
        _ => 3,
    }
}
/// Bits of [`remainder`] coding `value` with Rice parameter `rice` (all
/// bypass bins).
#[inline]
pub(crate) fn remainder_bits(value: u32, rice: u32) -> f32 {
    const CUTOFF: u32 = 5;
    const MAX_PREFIX: u32 = 12;
    let quotient = value >> rice;
    let bits = if quotient < CUTOFF {
        quotient + 1 + rice
    } else {
        let escape = (quotient - CUTOFF + 1).ilog2().min(MAX_PREFIX);
        let prefix_bins = CUTOFF + escape + u32::from(escape < MAX_PREFIX);
        let suffix_bits = if escape == MAX_PREFIX {
            15
        } else {
            escape + rice
        };
        prefix_bins + suffix_bits
    };
    bits as f32
}

/// Limited Rice/escape code, cutoff five and 15-bit transform dynamic range.
fn remainder(io: &mut impl Bins, value: u32, rice: u32) -> Result<u32> {
    const CUTOFF: u32 = 5;
    const MAX_PREFIX: u32 = 12; // 32 - cutoff - transform dynamic range (15).
    let quotient = value >> rice;
    let tail = quotient.saturating_sub(CUTOFF);
    let escape = (tail + 1).ilog2().min(MAX_PREFIX);
    let target = if quotient < CUTOFF {
        quotient
    } else {
        CUTOFF + escape
    };
    let mut prefix = 0;
    while prefix < CUTOFF + MAX_PREFIX && io.bypass(u32::from(prefix < target), 1)? != 0 {
        prefix += 1;
    }
    if prefix < CUTOFF {
        return Ok((prefix << rice) + io.bypass(value & ((1 << rice) - 1), rice)?);
    }
    let ext = prefix - CUTOFF;
    let base = (CUTOFF + ((1 << ext) - 1)) << rice;
    let bits = if ext == MAX_PREFIX { 15 } else { ext + rice };
    Ok(base + io.bypass(value.saturating_sub(base), bits)?)
}

/// The scan index of `source`'s last nonzero level (0 when none), a coded
/// region `width` x `height`: the shared end-of-block kernel
/// (`Dsp::end_of_block_wide`) over the grouped scan's table.
fn last_significant(dsp: &Dsp, source: &[i32], (width, height): (usize, usize)) -> usize {
    let table = crate::scan::rect_eob(width, height);
    let (end, _) = dsp.end_of_block_wide(&source[..table.len()], table);
    end.saturating_sub(1)
}

/// The last position (scan index `last` of a writer's levels; a reader's
/// from the bins) of a coded region `width` x `height` of a transform
/// block of `sides` (§9.3.4.2.4: each coordinate's prefix
/// contexts follow its own side of the whole block).
fn last_position<B: Bins>(
    io: &mut B,
    c: &mut CoeffContexts,
    (width, height): (usize, usize),
    (ch, sides): (usize, (usize, usize)),
    (scan, last): (&[usize], usize),
) -> Result<usize> {
    let pos = scan[last];
    let (x, y) = (pos & (width - 1), pos >> width.ilog2());
    let gx = last_prefix(io, &mut c.last_x[ch], x, sides.0, ch)?;
    let gy = last_prefix(io, &mut c.last_y[ch], y, sides.1, ch)?;
    let x = last_suffix(io, gx, x)?;
    let y = last_suffix(io, gy, y)?;
    if !B::READS {
        // A writer or pricer coded its own last position.
        return Ok(last);
    }
    Ok(crate::scan::rect_indices(width, height)[y * width + x])
}

/// §7.3.11.11 `dec_abs_level` of a bypass-coded position: magnitude `a`
/// (the encoder's) coded around §9.3.3.11 `ZeroPos`, 1 (2 in quantiser
/// states 2 and 3) shifted by the Rice parameter `rice`.
fn bypass_level(io: &mut impl Bins, a: u32, rice: u32, state: u8) -> Result<u32> {
    let zero = (if state < 2 { 1 } else { 2 }) << rice;
    let value = if a == 0 {
        zero
    } else if a <= zero {
        a - 1
    } else {
        a
    };
    let value = remainder(io, value, rice)?;
    Ok(match value.cmp(&zero) {
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Less => value + 1,
        std::cmp::Ordering::Greater => value,
    })
}

/// §7.3.11.11 `QStateTransTable`: the next quantiser state after a level
/// of this parity.
const STATE_TRANSITIONS: [[u8; 2]; 4] = [[0, 2], [2, 0], [1, 3], [3, 1]];

/// The quantiser state after coding magnitude `level` in state `state`.
pub(crate) fn next_state(state: u8, level: u32) -> u8 {
    STATE_TRANSITIONS[usize::from(state)][(level & 1) as usize]
}

/// The group's sign bins, in reverse scan order (`nonzero`: scan indices,
/// from the group's last significant one). The group's first significant
/// position hides its sign in the parity of the group's level sum when the
/// group spans more than [`SIGN_HIDING_THRESHOLD`] positions (§7.3.11.11).
fn signs<B: Bins, V: LevelValues>(
    io: &mut B,
    source: &[i32],
    values: &mut V,
    scan: &[usize],
    nonzero: &[u16],
    hiding: bool,
) -> Result<()> {
    let (Some(&last_sig), Some(&first_sig)) = (nonzero.first(), nonzero.last()) else {
        return Ok(());
    };
    let sign_hidden = hiding && usize::from(last_sig - first_sig) > SIGN_HIDING_THRESHOLD;
    if !B::READS && !V::TRACKS_SIGN {
        let count = nonzero.len() - usize::from(sign_hidden);
        if B::NEEDS_BYPASS_VALUE {
            for &sp in &nonzero[..count] {
                let p = scan[usize::from(sp)];
                io.bypass(u32::from(source[p] < 0), 1)?;
            }
        } else {
            for _ in 0..count {
                io.bypass(0, 1)?;
            }
        }
        return Ok(());
    }
    let mut sum = 0u32;
    for (i, &sp) in nonzero.iter().enumerate() {
        let p = scan[usize::from(sp)];
        let magnitude = values.get(p);
        if magnitude > -COEFF_MIN {
            return Err(DecodeError::Malformed("VVC coefficient range"));
        }
        sum += magnitude.unsigned_abs();
        let negative = if sign_hidden && i + 1 == nonzero.len() {
            sum % 2 == 1
        } else {
            io.bypass(u32::from(source[p] < 0), 1)? != 0
        };
        if negative {
            values.set(p, -magnitude);
        } else if magnitude > COEFF_MAX {
            return Err(DecodeError::Malformed("VVC coefficient range"));
        }
    }
    Ok(())
}

/// Read the levels of a `side`-square block of channel `ch` (§7.3.11.11)
/// into the result (`source` is unused by a reader); writers and pricers
/// code through [`emit_rect`].
#[cfg(test)]
pub(crate) fn code(
    io: &mut impl Bins,
    c: &mut CoeffContexts,
    source: &[i32],
    side: usize,
    ch: usize,
) -> Result<Vec<i32>> {
    code_rect(io, c, source, (side, side), ch)
}

/// [`code`] of a `width` x `height` transform block (each side 4 to 64,
/// or a luma intra sub-partition 1 or 2 wide or high): `source` and the
/// result hold its coded region's levels (`transform_tree::coded_samples`).
pub(crate) fn code_rect(
    io: &mut impl Bins,
    c: &mut CoeffContexts,
    source: &[i32],
    size: (usize, usize),
    ch: usize,
) -> Result<Vec<i32>> {
    let mut levels = Vec::new();
    walk_sized(io, c, (source, None), (ch, size), Some(&mut levels))?;
    Ok(levels)
}

/// [`code`] of an encoder's own levels, without collecting them: writing
/// them, or pricing them (`BitCost`) in the RD searches (square blocks, in
/// the tests; the coders use [`emit_rect`]).
#[cfg(test)]
pub(crate) fn emit(
    io: &mut impl Bins,
    c: &mut CoeffContexts,
    dsp: &Dsp,
    levels: &[i32],
    side: usize,
    ch: usize,
) {
    emit_rect(io, c, dsp, levels, (side, side), ch);
}

/// Code an encoder's own levels of a `width` x `height` block, without
/// collecting them: writing them, or pricing them (`BitCost`).
pub(crate) fn emit_rect(
    io: &mut impl Bins,
    c: &mut CoeffContexts,
    dsp: &Dsp,
    levels: &[i32],
    size: (usize, usize),
    ch: usize,
) {
    walk_sized(io, c, (levels, Some(dsp)), (ch, size), None)
        .expect("an encoder's levels are valid");
}

/// A transform block with only its DC coded. The last position is
/// `(0, 0)`, the significant flag is inferred, and the magnitude's
/// context and Rice parameter are zero. Its single sign is always coded.
fn emit_dc(
    io: &mut impl Bins,
    c: &mut CoeffContexts,
    dc: i32,
    (ch, (width, height)): (usize, (usize, usize)),
) -> Result<()> {
    last_prefix(io, &mut c.last_x[ch], 0, width, ch)?;
    last_prefix(io, &mut c.last_y[ch], 0, height, ch)?;
    let c = c.channel(ch);
    let abs = dc.unsigned_abs();
    if io.bin(&mut c.gt1[0], abs > 1)? {
        io.bin(&mut c.parity[0], abs & 1 != 0)?;
        if io.bin(&mut c.gt2[0], abs > 3)? {
            remainder(io, (abs - 4) >> 1, 0)?;
        }
    }
    io.bypass(u32::from(dc < 0), 1)?;
    Ok(())
}

/// [`walk`] of the coded region of channel `ch`'s transform block of
/// `size` on the smallest grid holding it (zeroing a 32x32 grid for every
/// 4x4 block cost more than the walk); the levels as coded into `levels`
/// when given.
fn walk_sized<B: Bins>(
    io: &mut B,
    c: &mut CoeffContexts,
    (source, dsp): (&[i32], Option<&Dsp>),
    (ch, size): (usize, (usize, usize)),
    levels: Option<&mut Vec<i32>>,
) -> Result<()> {
    if !is_coded_size(size.0, size.1) {
        return Err(DecodeError::Unsupported("VVC transform size"));
    }
    let coded = (coded_side(size.0), coded_side(size.1));
    let block = (ch, size);
    // A reader learns the last position from the bins; a writer finds it
    // in its levels.
    let last = if let Some(dsp) = dsp {
        last_significant(dsp, source, coded)
    } else {
        debug_assert!(B::READS, "writers code through `emit`, with the Dsp");
        0
    };
    if !B::READS && levels.is_none() {
        if last == 0 && (1..=32767).contains(&source[0].unsigned_abs()) {
            return emit_dc(io, c, source[0], block);
        }
        // A writer or pricer knows every magnitude up front: the source grid
        // ([`SourceLevels`], one byte a position) gives the contexts the
        // reconstructed one would, without clearing an `i32` grid per block.
        // Coded sides are powers of two up to `MAX_SIDE`.
        return match coded.0.max(coded.1) {
            1..=4 => walk_source::<4, { padded_area(4) }, _>(io, c, (source, last), coded, block),
            5..=8 => walk_source::<8, { padded_area(8) }, _>(io, c, (source, last), coded, block),
            9..=16 => {
                walk_source::<16, { padded_area(16) }, _>(io, c, (source, last), coded, block)
            }
            _ => walk_source::<MAX_SIDE, { padded_area(MAX_SIDE) }, _>(
                io,
                c,
                (source, last),
                coded,
                block,
            ),
        };
    }
    match coded.0.max(coded.1) {
        1..=4 => walk_grid::<4, { padded_area(4) }, _>(io, c, (source, last), coded, block, levels),
        5..=8 => walk_grid::<8, { padded_area(8) }, _>(io, c, (source, last), coded, block, levels),
        9..=16 => {
            walk_grid::<16, { padded_area(16) }, _>(io, c, (source, last), coded, block, levels)
        }
        _ => walk_grid::<MAX_SIDE, { padded_area(MAX_SIDE) }, _>(
            io,
            c,
            (source, last),
            coded,
            block,
            levels,
        ),
    }
}

/// Whether a `width` x `height` transform block is one we code: sides 4
/// to 64, or the narrow luma blocks of intra sub-partitions (at least
/// sixteen samples).
fn is_coded_size(width: usize, height: usize) -> bool {
    let side = |n: usize| n.is_power_of_two() && n <= LARGEST_SIDE;
    side(width) && side(height) && width * height >= GROUP_SIZE
}

/// [`Levels`]' area for a `side`-square block.
const fn padded_area(side: usize) -> usize {
    (side + PAD) * (side + PAD)
}

/// The reconstructed grid used by writing, decoding, or a caller collecting levels.
fn walk_grid<const SIDE: usize, const AREA: usize, B: Bins>(
    io: &mut B,
    c: &mut CoeffContexts,
    source: (&[i32], usize),
    coded: (usize, usize),
    block: (usize, (usize, usize)),
    levels: Option<&mut Vec<i32>>,
) -> Result<()> {
    let mut values = Levels::<SIDE, AREA>::new(coded.0, coded.1);
    walk(io, c, source, coded, block, &mut values)?;
    values.collect(levels);
    Ok(())
}

/// The writing or pricing walk over the encoder's own levels ([`SourceLevels`]).
fn walk_source<const SIDE: usize, const AREA: usize, B: Bins>(
    io: &mut B,
    c: &mut CoeffContexts,
    source: (&[i32], usize),
    coded: (usize, usize),
    block: (usize, (usize, usize)),
) -> Result<()> {
    let mut values = SourceLevels::<SIDE, AREA>::new(source.0, coded.0, coded.1);
    io.with_local(|io| walk(io, c, source, coded, block, &mut values))
}

/// The syntax walk of [`code`] over reconstructed or already-known magnitudes: the
/// coded region `width` x `height` of channel `ch`'s transform block of
/// `sides`.
fn walk<B: Bins, V: LevelValues>(
    io: &mut B,
    c: &mut CoeffContexts,
    source: (&[i32], usize),
    coded: (usize, usize),
    block: (usize, (usize, usize)),
    values: &mut V,
) -> Result<()> {
    if c.dependent {
        walk_inner::<B, V, true>(io, c, source, coded, block, values)
    } else {
        walk_inner::<B, V, false>(io, c, source, coded, block, values)
    }
}

fn walk_inner<B: Bins, V: LevelValues, const DEPENDENT: bool>(
    io: &mut B,
    c: &mut CoeffContexts,
    (source, last): (&[i32], usize),
    (width, height): (usize, usize),
    (ch, sides): (usize, (usize, usize)),
    values: &mut V,
) -> Result<()> {
    let scan = crate::scan::rect_positions(width, height);
    let last = last_position(io, c, (width, height), (ch, sides), (scan, last))?;
    let groups = crate::scan::rect_groups(width, height);
    let (columns, rows) = crate::scan::group_grid(width, height);
    let last_row_start = (rows - 1) * columns;
    let last_group = last / GROUP_SIZE;
    // Bit `g` set: group `g` (raster order of the group grid) is coded.
    let mut significant = 0u64;
    let mut budget = context_bin_budget(width * height);
    // §7.3.11.11 `QState`, from 0 at the last position; a group skipped by
    // its `sb_coded_flag` leaves it unchanged (sixteen zeros map every
    // state to itself).
    let mut state = 0u8;
    let log2 = width.ilog2();
    let width_mask = width - 1;
    let mut c = c.channel(ch);
    for g in (0..=last_group).rev() {
        let first = g * GROUP_SIZE;
        let end = (first + GROUP_SIZE - 1).min(last);
        let gp = groups[g];
        if g != 0 && g != last_group {
            // The group grid is power-of-two wide. The first and last
            // groups have inferred flags and need neither a context nor
            // a scan of the source to decide whether the flag is set.
            let column = gp & (columns - 1);
            let ctx = usize::from(
                (column + 1 < columns && significant >> (gp + 1) & 1 != 0)
                    || (gp < last_row_start && significant >> (gp + columns) & 1 != 0),
            );
            let present = !B::READS && scan[first..=end].iter().any(|&p| source[p] != 0);
            if !io.bin(&mut c.group[ctx], present)? {
                continue;
            }
        }
        significant |= 1 << gp;
        let mut nonzero = GroupPositions::default();
        let mut bypass_end = None;
        let mut has_gt3 = false;
        for sp in (first..=end).rev() {
            if budget < MIN_REGULAR_BUDGET {
                bypass_end = Some(sp);
                break;
            }
            let p = scan[sp];
            // The last level has inferred significance and level context 0:
            // neither is derived from its (zero) template.
            let level_ctx = if sp == last {
                0
            } else {
                let (sum, count) = values.pass_one_template(p);
                let diag = (p & width_mask) + (p >> log2);
                let (sig_offset, level_offset) =
                    DIAGONAL_OFFSETS[usize::from(ch != 0)][diag.min(DIAGONAL_CLASSES - 1)];
                if !(sp == first && g != 0 && nonzero.is_empty()) {
                    let sig_ctx = ((sum + 1) >> 1).min(3) as usize + usize::from(sig_offset);
                    budget -= 1;
                    let sig = io.bin(
                        c.significance(if DEPENDENT { state } else { 0 }, sig_ctx),
                        source[p] != 0,
                    )?;
                    if !sig {
                        if DEPENDENT {
                            state = next_state(state, 0);
                        }
                        continue;
                    }
                }
                (sum - count).min(4) as usize + 1 + usize::from(level_offset)
            };
            let abs = source[p].unsigned_abs();
            budget -= 1;
            let mut level = 1;
            if io.bin(&mut c.gt1[level_ctx], abs > 1)? {
                let parity = io.bin(&mut c.parity[level_ctx], abs & 1 != 0)?;
                let gt2 = io.bin(&mut c.gt2[level_ctx], abs > 3)?;
                budget -= 2;
                has_gt3 |= gt2;
                level = 2 + u32::from(parity) + 2 * u32::from(gt2);
            }
            values.set(p, level as i32);
            if DEPENDENT {
                state = next_state(state, level);
            }
            nonzero.push(sp);
        }
        // The nonzero levels so far are exactly the context-coded ones.
        if has_gt3 {
            remainders(io, (source, scan), values, nonzero.as_slice())?;
        }
        if let Some(bypass_end) = bypass_end {
            let span = (source, scan, first..=bypass_end);
            state = bypass_levels::<B, V, DEPENDENT>(io, span, values, state, &mut nonzero)?;
        }
        signs(io, source, values, scan, nonzero.as_slice(), !DEPENDENT)?;
    }
    Ok(())
}

/// The second pass of one group (VVC §7.3.11.11 `abs_remainder`): the
/// remainder of each context-coded level whose flags reached 4, at scan
/// positions `nonzero`.
#[inline]
fn remainders<B: Bins, V: LevelValues>(
    io: &mut B,
    (source, scan): (&[i32], &[usize]),
    values: &mut V,
    nonzero: &[u16],
) -> Result<()> {
    for &sp in nonzero {
        let p = scan[usize::from(sp)];
        if values.get(p) >= 4 {
            let rice_parameter = rice(values, p, 4);
            let value = source[p].unsigned_abs().saturating_sub(4) >> 1;
            let rem = remainder(io, value, rice_parameter)?;
            if B::READS || V::TRACKS_SIGN {
                values.set(p, values.get(p) + 2 * rem as i32);
            }
        }
    }
    Ok(())
}

/// The bypass-coded levels of one group (VVC §7.3.11.11 `dec_abs_level`)
/// once its context-coded bin budget ran out, over the scan positions
/// `positions` in reverse; returns the `QState` after them and adds the
/// nonzero ones to `nonzero`.
#[inline]
fn bypass_levels<B: Bins, V: LevelValues, const DEPENDENT: bool>(
    io: &mut B,
    (source, scan, positions): (&[i32], &[usize], core::ops::RangeInclusive<usize>),
    values: &mut V,
    mut state: u8,
    nonzero: &mut GroupPositions,
) -> Result<u8> {
    for sp in positions.rev() {
        let p = scan[sp];
        let level = bypass_level(
            io,
            source[p].unsigned_abs(),
            rice(values, p, 0),
            if DEPENDENT { state } else { 0 },
        )?;
        values.set(p, level as i32);
        if DEPENDENT {
            state = next_state(state, level);
        }
        if level != 0 {
            nonzero.push(sp);
        }
    }
    Ok(state)
}

/// A private context snapshot lets the shared planner price a candidate without
/// changing the entropy state of the picture being written.
#[derive(Default)]
pub(crate) struct BitCost(pub f32);
impl Bins for BitCost {
    const NEEDS_BYPASS_VALUE: bool = false;
    #[inline]
    fn bin(&mut self, c: &mut Context, value: bool) -> Result<bool> {
        self.0 += c.price_and_update(value);
        Ok(value)
    }
    #[inline]
    fn bypass(&mut self, value: u32, bits: u32) -> Result<u32> {
        self.0 += bits as f32;
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Give each sign-hiding group the parity its first level's sign needs
    /// by flipping that sign (any parity-consistent levels test the walk).
    fn hide_signs_by_flipping(levels: &mut [i32], side: usize) {
        for span in crate::scan::positions(side).as_chunks::<GROUP_SIZE>().0 {
            let nonzero: Vec<usize> = (0..GROUP_SIZE).filter(|&n| levels[span[n]] != 0).collect();
            let (Some(&first), Some(&last)) = (nonzero.first(), nonzero.last()) else {
                continue;
            };
            let sum: u32 = span.iter().map(|&p| levels[p].unsigned_abs()).sum();
            if last - first > SIGN_HIDING_THRESHOLD && (sum % 2 == 1) != (levels[span[first]] < 0) {
                levels[span[first]] = -levels[span[first]];
            }
        }
    }

    #[test]
    fn hidden_signs_follow_the_group_parity() {
        let positions = crate::scan::positions(4);
        for (levels_in_scan, expect_hidden) in [
            ([-1, 0, 0, 0, 2], true),  // sum 3 odd: first is negative
            ([1, 0, 0, 0, 1], true),   // sum 2 even: first is positive
            ([-1, 0, 0, 1, 0], false), // span 3: the sign is coded
        ] {
            let mut source = vec![0; 16];
            for (n, &level) in levels_in_scan.iter().enumerate() {
                source[positions[n]] = level;
            }
            let mut writer = CabacWriter::new();
            let mut contexts = CoeffContexts::new(37, true);
            emit(&mut writer, &mut contexts, &Dsp::new(), &source, 4, 0);
            writer.encode_terminate(true);
            let mut bits = writer.finish();
            bits.trailing_bits();
            let bytes = bits.into_bytes();
            let mut reader = Reader::new(&bytes).unwrap();
            let mut contexts = CoeffContexts::new(37, true);
            assert_eq!(
                code(&mut reader, &mut contexts, &[0; 16], 4, 0).unwrap(),
                source,
                "hidden {expect_hidden}"
            );
        }
    }

    #[test]
    fn dc_shortcut_prices_and_adapts_like_the_full_walk() {
        let dsp = Dsp::new();
        for size in [(4, 4), (1, 16), (16, 2), (32, 32), (64, 64)] {
            let coded = (coded_side(size.0), coded_side(size.1));
            for ch in [0, 1] {
                let mut expected_cdf = CoeffContexts::new(37, true);
                let mut actual_cdf = expected_cdf.clone();
                for dc in [1, -2, 3, -4, 5, -13, 32767] {
                    let mut source = vec![0; coded.0 * coded.1];
                    source[0] = dc;
                    let mut expected = BitCost(117.25);
                    let mut actual = BitCost(expected.0);
                    walk_grid::<32, { padded_area(32) }, _>(
                        &mut expected,
                        &mut expected_cdf,
                        (&source, 0),
                        coded,
                        (ch, size),
                        None,
                    )
                    .unwrap();
                    emit_rect(&mut actual, &mut actual_cdf, &dsp, &source, size, ch);
                    assert_eq!(
                        actual.0.to_bits(),
                        expected.0.to_bits(),
                        "{size:?} {ch} {dc}"
                    );
                    assert_eq!(actual_cdf, expected_cdf);
                }
            }
        }
    }

    /// Code `source` (a 4x4 block's levels) and read it back.
    fn read_back(source: &[i32]) -> Result<Vec<i32>> {
        let mut writer = CabacWriter::new();
        let mut contexts = CoeffContexts::new(37, true);
        emit(&mut writer, &mut contexts, &Dsp::new(), source, 4, 0);
        writer.encode_terminate(true);
        let mut bits = writer.finish();
        bits.trailing_bits();
        let bytes = bits.into_bytes();
        let mut reader = Reader::new(&bytes).unwrap();
        let mut contexts = CoeffContexts::new(37, true);
        code(&mut reader, &mut contexts, &[0; 16], 4, 0)
    }

    #[test]
    fn levels_span_coeff_min_to_coeff_max() {
        // TransCoeffLevel lies in CoeffMinY..=CoeffMaxY, −32768..=32767
        // (H.266 §7.4.11.11): the magnitude 32768 is legal only negative.
        let mut source = vec![0; 16];
        source[0] = -32768;
        assert_eq!(read_back(&source).unwrap(), source);
        source[0] = 32768;
        assert!(read_back(&source).is_err());
    }

    #[test]
    fn sparse_dense_and_escape_levels_roundtrip() {
        for side in [4, 8, 16, 32] {
            for inter in [false, true] {
                for ch in [0, 1] {
                    for pattern in 0..4 {
                        let mut source = vec![0; side * side];
                        for (i, level) in source.iter_mut().enumerate() {
                            *level = match pattern {
                                0 if i == side * side - 1 => -32767,
                                1 if i.is_multiple_of(17) => 32767,
                                2 => (i as i32 % 11) - 5,
                                3 => {
                                    if i.is_multiple_of(2) {
                                        -32767
                                    } else {
                                        32767
                                    }
                                }
                                _ => 0,
                            };
                        }
                        hide_signs_by_flipping(&mut source, side);
                        let mut writer = CabacWriter::new();
                        let mut contexts = CoeffContexts::new(37, inter);
                        emit(&mut writer, &mut contexts, &Dsp::new(), &source, side, ch);
                        writer.encode_terminate(true);
                        let mut bits = writer.finish();
                        bits.trailing_bits();
                        let bytes = bits.into_bytes();
                        let mut reader = Reader::new(&bytes).unwrap();
                        let mut contexts = CoeffContexts::new(37, inter);
                        let decoded =
                            code(&mut reader, &mut contexts, &vec![0; side * side], side, ch)
                                .unwrap();
                        assert_eq!(
                            decoded, source,
                            "side={side} inter={inter} ch={ch} pattern={pattern}"
                        );
                        assert!(reader.terminate().unwrap());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod pricing_tests;
