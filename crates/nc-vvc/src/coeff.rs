//! H.266 §9.3 grouped diagonal AC/DC coefficient coding without dependent
//! quantization, with sign data hiding (§7.3.11.11).
//!
//! Context derivation and binarization follow `VVenC` (BSD-3-Clause-Clear;
//! `THIRD_PARTY.md`). Encoder and bounded decoder share the syntax walk.
use crate::{
    cabac::CabacWriter, coeff_contexts::CoeffContexts, contexts::Context, decoder_cabac::Reader,
};
use nc_common::decode::{DecodeError, Result};

pub(crate) trait Bins {
    fn bin(&mut self, c: &mut Context, value: bool) -> Result<bool>;
    fn bypass(&mut self, value: u32, bits: u32) -> Result<u32>;
}
impl Bins for CabacWriter {
    fn bin(&mut self, c: &mut Context, value: bool) -> Result<bool> {
        self.encode_bin(c, value);
        Ok(value)
    }
    fn bypass(&mut self, value: u32, bits: u32) -> Result<u32> {
        self.encode_bypass(value, bits);
        Ok(value)
    }
}
impl Bins for Reader<'_> {
    fn bin(&mut self, c: &mut Context, _: bool) -> Result<bool> {
        self.bin(c)
    }
    fn bypass(&mut self, _: u32, bits: u32) -> Result<u32> {
        self.bypass_bits(bits)
    }
}

/// Coefficients of one 4x4 coefficient group (§7.3.11.11).
const GROUP_SIZE: usize = 16;
/// Coefficient groups of the largest (32x32) transform block.
const MAX_GROUPS: usize = 64;

/// Scan positions of one coefficient group, in coding order, without
/// allocating (a group holds at most `GROUP_SIZE`).
#[derive(Default)]
struct GroupPositions {
    positions: [usize; GROUP_SIZE],
    len: usize,
}
impl GroupPositions {
    fn push(&mut self, position: usize) {
        self.positions[self.len] = position;
        self.len += 1;
    }
    fn is_empty(&self) -> bool {
        self.len == 0
    }
    fn as_slice(&self) -> &[usize] {
        &self.positions[..self.len]
    }
}

const GROUP_START: [usize; 10] = [0, 1, 2, 3, 4, 6, 8, 12, 16, 24];
fn position_group(pos: usize) -> usize {
    GROUP_START.iter().rposition(|&p| p <= pos).unwrap()
}

/// Context-coded bins one transform block may spend: H.266 caps them at
/// 1.75 times its sample count (§7.3.11.11 `remBinsPass1`).
pub(crate) const fn context_bin_budget(side: usize) -> usize {
    side * side * 28 / 16
}

/// A position's flags are context coded only while at least this many bins
/// of the budget remain (its significance, greater-than-one, parity and
/// greater-than-three flags); later positions are coded in bypass.
pub(crate) const MIN_REGULAR_BUDGET: usize = 4;

/// A group hides its first level's sign when its last and first nonzero
/// scan positions are more than this apart (§7.3.11.11 `signHidden`).
pub(crate) const SIGN_HIDING_THRESHOLD: usize = 3;
/// The context (index into `last_x` / `last_y`) of bin `bin` of a
/// last-position prefix (§9.3.4.2.4).
fn last_prefix_context(bin: usize, side: usize, ch: usize) -> usize {
    let log2 = side.ilog2() as usize;
    let (offset, shift) = if ch == 0 {
        ([0, 0, 0, 3, 6, 10][log2], (log2 + 1) >> 2)
    } else {
        (0, (side >> 3).min(2))
    };
    offset + (bin >> shift)
}
fn last_prefix(
    io: &mut impl Bins,
    c: &mut [Context],
    value: usize,
    side: usize,
    ch: usize,
) -> Result<usize> {
    let target = position_group(value);
    let mut group = 0;
    while group < position_group(side - 1)
        && io.bin(&mut c[last_prefix_context(group, side, ch)], target > group)?
    {
        group += 1;
    }
    Ok(group)
}

/// Bits of coding (`x`, `y`) as a block's last significant position, from
/// the context states as they stand (no adaptation between the bins).
pub(crate) fn last_position_bits(
    c: &CoeffContexts,
    (x, y): (usize, usize),
    side: usize,
    ch: usize,
) -> f32 {
    let largest = position_group(side - 1);
    [(x, &c.last_x[ch]), (y, &c.last_y[ch])]
        .into_iter()
        .map(|(value, contexts)| {
            let target = position_group(value);
            let prefix: f32 = (0..target.min(largest))
                .map(|bin| contexts[last_prefix_context(bin, side, ch)].bits(true))
                .sum();
            let stop = if target < largest {
                contexts[last_prefix_context(target, side, ch)].bits(false)
            } else {
                0.
            };
            let suffix = if target > 3 { (target - 2) >> 1 } else { 0 };
            prefix + stop + suffix as f32
        })
        .sum()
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

fn neighbours(values: &[i32], pos: usize, side: usize) -> impl Iterator<Item = u32> + '_ {
    let (x, y) = (pos % side, pos / side);
    TEMPLATE
        .into_iter()
        .filter(move |&(dx, dy)| x + dx < side && y + dy < side)
        .map(move |(dx, dy)| values[(y + dy) * side + x + dx].unsigned_abs())
}

/// A neighbour's magnitude as the first pass knows it: its flags imply at
/// most 4 or 5 (`sumAbsPass1`, §9.3.4.2.8).
pub(crate) fn pass_one_magnitude(magnitude: u32) -> u32 {
    magnitude.min(4 + (magnitude & 1))
}

fn contexts(values: &[i32], pos: usize, side: usize, ch: usize) -> (usize, usize) {
    let (mut sum, mut count) = (0, 0);
    for a in neighbours(values, pos, side) {
        sum += pass_one_magnitude(a);
        count += u32::from(a != 0);
    }
    template_contexts(sum, count, pos % side + pos / side, ch)
}

/// The `sig_coeff_flag` and greater-than/parity context offsets of a
/// position on anti-diagonal `diag` whose template holds `count` nonzero
/// levels summing to `sum` in first-pass magnitudes (§9.3.4.2.8).
pub(crate) fn template_contexts(sum: u32, count: u32, diag: usize, ch: usize) -> (usize, usize) {
    let sig = ((sum + 1) >> 1).min(3) as usize
        + if diag < 2 { 4 } else { 0 }
        + if ch == 0 && diag < 5 { 4 } else { 0 };
    let level = (sum - count).min(4) as usize
        + 1
        + if diag == 0 {
            if ch == 0 { 15 } else { 5 }
        } else if ch == 0 {
            if diag < 3 {
                10
            } else if diag < 10 {
                5
            } else {
                0
            }
        } else {
            0
        };
    (sig, level)
}
fn rice(values: &[i32], pos: usize, side: usize, base: u32) -> u32 {
    rice_parameter(neighbours(values, pos, side).sum(), base)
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
pub(crate) fn remainder_bits(value: u32, rice: u32) -> f32 {
    let mut cost = BitCost::default();
    remainder(&mut cost, value, rice).expect("pricing a remainder cannot fail");
    cost.0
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

fn last_position(
    io: &mut impl Bins,
    c: &mut CoeffContexts,
    source: &[i32],
    side: usize,
    ch: usize,
    scan: &[usize],
) -> Result<usize> {
    let last = scan.iter().rposition(|&p| source[p] != 0).unwrap_or(0);
    let (x, y) = (scan[last] % side, scan[last] / side);
    let gx = last_prefix(io, &mut c.last_x[ch], x, side, ch)?;
    let gy = last_prefix(io, &mut c.last_y[ch], y, side, ch)?;
    let x = last_suffix(io, gx, x)?;
    let y = last_suffix(io, gy, y)?;
    let last = scan
        .iter()
        .position(|&p| p == y * side + x)
        .ok_or(DecodeError::Malformed("VVC last coefficient"))?;
    Ok(last)
}

/// The scan index of `position` within the group starting at scan index
/// `first` (`position` is one of that group's positions).
fn scan_index(scan: &[usize], first: usize, position: Option<&usize>) -> usize {
    position.map_or(first, |&p| {
        first
            + scan[first..first + GROUP_SIZE]
                .iter()
                .position(|&q| q == p)
                .expect("position in its group")
    })
}

/// The group's sign bins, in reverse scan order (`nonzero`, which starts at
/// the group's last significant position). The group's first significant
/// position hides its sign in the parity of the group's level sum when the
/// group spans more than [`SIGN_HIDING_THRESHOLD`] positions (§7.3.11.11).
fn signs(
    io: &mut impl Bins,
    source: &[i32],
    values: &mut [i32],
    scan: &[usize],
    first: usize,
    nonzero: &[usize],
) -> Result<()> {
    let first_sig = scan_index(scan, first, nonzero.last());
    let last_sig = scan_index(scan, first, nonzero.first());
    let sign_hidden = last_sig - first_sig > SIGN_HIDING_THRESHOLD;
    let mut sum = 0u32;
    for (i, &p) in nonzero.iter().enumerate() {
        if values[p] > 32767 {
            return Err(DecodeError::Malformed("VVC coefficient range"));
        }
        sum += values[p].unsigned_abs();
        let negative = if sign_hidden && i + 1 == nonzero.len() {
            sum % 2 == 1
        } else {
            io.bypass(u32::from(source[p] < 0), 1)? != 0
        };
        if negative {
            values[p] = -values[p];
        }
    }
    Ok(())
}

pub(crate) fn code(
    io: &mut impl Bins,
    c: &mut CoeffContexts,
    source: &[i32],
    side: usize,
    ch: usize,
) -> Result<Vec<i32>> {
    let scan = crate::scan::positions(side);
    let last = last_position(io, c, source, side, ch, scan)?;
    let mut values = vec![0i32; side * side];
    let groups = crate::scan::groups(side);
    let mut significant = [false; MAX_GROUPS];
    let mut budget = context_bin_budget(side);
    for g in (0..=last / GROUP_SIZE).rev() {
        let first = g * GROUP_SIZE;
        let end = (first + GROUP_SIZE - 1).min(last);
        let gp = groups[g];
        let gs = side / 4;
        let ctx = usize::from(
            (gp % gs + 1 < gs && significant[gp + 1]) || (gp / gs + 1 < gs && significant[gp + gs]),
        );
        let present = scan[first..=end].iter().any(|&p| source[p] != 0);
        if g != 0 && g != last / GROUP_SIZE && !io.bin(&mut c.group[ch][ctx], present)? {
            continue;
        }
        significant[gp] = true;
        let mut nonzero = GroupPositions::default();
        let mut regular = GroupPositions::default();
        let mut bypass = GroupPositions::default();
        for sp in (first..=end).rev() {
            let p = scan[sp];
            if budget < MIN_REGULAR_BUDGET {
                bypass.push(p);
                continue;
            }
            let (sig_ctx, mut level_ctx) = contexts(&values, p, side, ch);
            let inferred = sp == last || (sp == first && g != 0 && nonzero.is_empty());
            let sig = if inferred {
                true
            } else {
                budget -= 1;
                io.bin(&mut c.sig[ch][sig_ctx], source[p] != 0)?
            };
            if !sig {
                continue;
            }
            if sp == last {
                level_ctx = 0;
            }
            let abs = source[p].unsigned_abs();
            budget -= 1;
            let mut level = 1;
            if io.bin(&mut c.gt1[ch][level_ctx], abs > 1)? {
                let parity = io.bin(&mut c.parity[ch][level_ctx], abs & 1 != 0)?;
                let gt2 = io.bin(&mut c.gt2[ch][level_ctx], abs > 3)?;
                budget -= 2;
                level = 2 + u32::from(parity) + 2 * u32::from(gt2);
            }
            values[p] = level as i32;
            regular.push(p);
            nonzero.push(p);
        }
        for &p in regular.as_slice() {
            if values[p] >= 4 {
                let rice_parameter = rice(&values, p, side, 4);
                let rem = remainder(
                    io,
                    source[p].unsigned_abs().saturating_sub(4) >> 1,
                    rice_parameter,
                )?;
                values[p] += 2 * rem as i32;
            }
        }
        for &p in bypass.as_slice() {
            let rice_parameter = rice(&values, p, side, 0);
            let zero = 1 << rice_parameter; // dependent quantization is disabled, state is zero.
            let a = source[p].unsigned_abs();
            let rem = if a == 0 {
                zero
            } else if a <= zero {
                a - 1
            } else {
                a
            };
            let rem = remainder(io, rem, rice_parameter)?;
            values[p] = match rem.cmp(&zero) {
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Less => (rem + 1) as i32,
                std::cmp::Ordering::Greater => rem as i32,
            };
            if values[p] != 0 {
                nonzero.push(p);
            }
        }
        signs(io, source, &mut values, scan, first, nonzero.as_slice())?;
    }
    Ok(values)
}

/// A private context snapshot lets the shared planner price a candidate without
/// changing the entropy state of the picture being written.
#[derive(Default)]
pub(crate) struct BitCost(pub f32);
impl Bins for BitCost {
    fn bin(&mut self, c: &mut Context, value: bool) -> Result<bool> {
        self.0 += c.bits(value);
        c.update(value);
        Ok(value)
    }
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
            let mut coded = BitCost::default();
            let mut contexts = CoeffContexts::new(37, true);
            assert_eq!(
                code(&mut coded, &mut contexts, &source, 4, 0).unwrap(),
                source
            );
            let mut writer = CabacWriter::new();
            let mut contexts = CoeffContexts::new(37, true);
            code(&mut writer, &mut contexts, &source, 4, 0).unwrap();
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
                        assert_eq!(
                            code(&mut writer, &mut contexts, &source, side, ch).unwrap(),
                            source
                        );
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
