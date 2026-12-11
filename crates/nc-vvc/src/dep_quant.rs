//! Dependent quantisation (H.266 §7.3.11.11 `QState`, §8.7.3): two scalar
//! quantisers, Q0 reconstructing at even multiples of half the QP + 1 step
//! and Q1 at odd ones (and zero), chosen per coefficient by a four-state
//! machine driven by the parity of the levels coded before it.
//!
//! The encoder picks the levels with the shared four-state search
//! (`Dsp::vvc_dep_quant`, after `VVenC`'s `DepQuant`, BSD-3-Clause-Clear,
//! `THIRD_PARTY.md`). This module gives it what is VVC syntax:
//! - the scan description of each block shape and channel
//!   ([`nc_dsp::VvcDqPosition`]: groups, the §9.3.4.2.8 template's
//!   neighbours inside and outside the group, the context offsets by
//!   anti-diagonal, which group ends code `sb_coded_flag`), built once per
//!   shape and kept;
//! - the block's bin prices from its context states as they stand
//!   ([`nc_dsp::VvcDqRates`]): `sig_coeff_flag` by quantiser state set,
//!   the first-pass bins combined per level, `sb_coded_flag`, the last
//!   position (by the whole block's sides, §9.3.4.2.4) and the Rice codes.
//!
//! The search prices what `coeff::walk` codes (test
//! `chosen_levels_cost_what_the_coder_prices`), with the contexts frozen
//! over the block.
use crate::coeff::{
    DIAGONAL_CLASSES, DIAGONAL_OFFSETS, TEMPLATE, context_bin_budget, last_coordinate_table,
};
use crate::coeff_contexts::CoeffContexts;
use crate::scan::GROUP_SIZE;
use nc_common::detmath::DetMath;
use nc_dsp::{
    Dsp, VVC_DQ_BIT, VVC_DQ_LEVEL_CONTEXTS, VVC_DQ_RICE_VALUES, VVC_DQ_SIG_CONTEXTS, VvcDqBlock,
    VvcDqKind, VvcDqPosition, VvcDqRates, VvcDqScratch, VvcQuantizer, vvc_dq_remainder_bits,
};

/// The QP whose quantisation step is one sample (`2^((qp − 4) / 6)`).
const QSTEP_UNIT_QP: f32 = 4.;
/// Largest coded region of a transform block, and its side.
const MAX_SIDE: usize = crate::transform_tree::MAX_CODED_SIDE;
/// Largest level: its reconstruction index `2k` (`2k − 1` in states 2 and 3)
/// must stay within `CoeffMax` = 32767 (§7.3.11.11, §7.4.11.11). A full-scale
/// 64x64 DC at QP 0 would otherwise reach `k` ≈ 23263, which a decoder rejects.
const MAX_LEVEL: u16 = i16::MAX as u16 / 2;
/// The smallest magnitude (in steps of QP + 1) whose nearest
/// reconstruction is not zero: no level is searched past the last one.
const MIN_CODED_MAGNITUDE: f32 = 0.5;
/// Chroma's `sig_coeff_flag` and level contexts per set (§9.3.4.2.8).
const CHROMA_SIG_CONTEXTS: usize = 8;
const CHROMA_LEVEL_CONTEXTS: usize = 11;
/// Rice parameters of the remainder codes.
const RICE_PARAMETERS: usize = 4;

/// How the encoder uses dependent quantisation (`vvc.dep_quant_*`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Settings {
    /// Multiples of the planes' λ: every block's, chroma's further and
    /// key pictures' further.
    pub lambda_scales: [f32; 3],
    /// The decisions' trial blocks also choose their levels by the search
    /// (`recon::Quant::decide_dependent`), as `VVenC` prices every RD
    /// check.
    pub decide: bool,
}

impl Settings {
    /// The search's λ by channel (luma, chroma) from the planes' `lambdas`
    /// in a `key` picture or not.
    pub(crate) fn lambdas(&self, lambdas: [f32; 2], key: bool) -> [f32; 2] {
        let [scale, chroma, key_scale] = self.lambda_scales;
        let key = if key { key_scale } else { 1. };
        [lambdas[0] * scale * key, lambdas[1] * scale * chroma * key]
    }
}

/// What the search of one block needs besides its coefficients.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DepQuant<'a> {
    pub(crate) contexts: &'a CoeffContexts,
    /// Channel: 0 luma, 1 chroma.
    pub(crate) ch: usize,
    /// λ in sample SSE per bit.
    pub(crate) lambda: f32,
    /// `contexts` stay the same until [`Scratch::forget_rates`] (the
    /// decisions' picture-start contexts): the block's prices are kept per
    /// channel and shape instead of read again.
    pub(crate) fixed_contexts: bool,
}

/// Scan descriptions by coded width, height and channel.
type Shapes = Vec<((usize, usize, usize), Vec<VvcDqPosition>)>;
/// Bin prices of fixed contexts by channel and transform block sides.
type FixedRates = Vec<((usize, (usize, usize)), VvcDqRates)>;
/// The Rice codes' bits by parameter and value.
type RiceTable = [[i32; VVC_DQ_RICE_VALUES]; RICE_PARAMETERS];

/// The search's buffers and the scan descriptions built so far, kept
/// between blocks.
#[derive(Debug, Default)]
pub(crate) struct Scratch {
    kernel: VvcDqScratch,
    shapes: Shapes,
    magnitudes: Vec<f32>,
    levels: Vec<u16>,
    /// The Rice codes' bits, the same for every block.
    rice: Option<RiceTable>,
    /// Prices of fixed contexts ([`DepQuant::fixed_contexts`]) by channel
    /// and transform block sides.
    fixed_rates: FixedRates,
}

impl Scratch {
    /// Drop the prices kept for fixed contexts (they changed).
    pub(crate) fn forget_rates(&mut self) {
        self.fixed_rates.clear();
    }
}

/// The scan description of a coded region of `width` x `height` in channel
/// `ch` from `shapes`, built on first use.
fn shape(shapes: &mut Shapes, (width, height): (usize, usize), ch: usize) -> &[VvcDqPosition] {
    let key = (width, height, ch);
    let index = shapes
        .iter()
        .position(|(k, _)| *k == key)
        .unwrap_or_else(|| {
            shapes.push((key, positions((width, height), ch)));
            shapes.len() - 1
        });
    &shapes[index].1
}

/// [`VvcDqPosition::next_group_right`] / `_below` of no group.
const NO_GROUP: u8 = u8::MAX;

/// The scan description of a coded region of `width` x `height` (each a
/// power of two up to 32, or an intra sub-partition's 1 or 2) in channel
/// `ch`.
fn positions((width, height): (usize, usize), ch: usize) -> Vec<VvcDqPosition> {
    let scan = crate::scan::rect_positions(width, height);
    let indices = crate::scan::rect_indices(width, height);
    let groups = crate::scan::rect_groups(width, height);
    let (columns, rows) = crate::scan::group_grid(width, height);
    let samples = width * height;
    let offsets = |sp: usize| {
        let p = scan[sp];
        let diag = (p % width + p / width).min(DIAGONAL_CLASSES - 1);
        let (sig, level) = DIAGONAL_OFFSETS[usize::from(ch != 0)][diag];
        (sig, level + 1)
    };
    let mut positions = vec![VvcDqPosition::default(); samples];
    let mut farthest = 0;
    for sp in 0..samples {
        let p = scan[sp];
        let (x, y) = (p % width, p / width);
        let inside = sp % GROUP_SIZE;
        let begin = sp - inside;
        let kind = if inside == GROUP_SIZE - 1 && sp > GROUP_SIZE && sp + 1 < samples {
            VvcDqKind::GroupStart
        } else if inside == 0 && sp > 0 && sp + GROUP_SIZE < samples {
            VvcDqKind::GroupEnd
        } else {
            VvcDqKind::Inside
        };
        let mut position = VvcDqPosition {
            raster: p as u16,
            x: x as u8,
            y: y as u8,
            inside: inside as u8,
            kind,
            group: groups[sp / GROUP_SIZE] as u8,
            next_group_right: NO_GROUP,
            next_group_below: NO_GROUP,
            ..VvcDqPosition::default()
        };
        if sp > 0 {
            position.next_inside = ((sp - 1) % GROUP_SIZE) as u8;
            (position.next_sig_offset, position.next_level_offset) = offsets(sp - 1);
            if inside == 0 {
                let next = groups[(sp - 1) / GROUP_SIZE];
                if next % columns + 1 < columns {
                    position.next_group_right = (next + 1) as u8;
                }
                if next + columns < columns * rows {
                    position.next_group_below = (next + columns) as u8;
                }
            }
        }
        for (dx, dy) in TEMPLATE {
            if x + dx >= width || y + dy >= height {
                continue;
            }
            let neighbour = indices[(y + dy) * width + x + dx];
            if neighbour < begin + GROUP_SIZE {
                let target = &mut positions[neighbour];
                target.dependents[usize::from(target.dependent_count)] = inside as u8;
                target.dependent_count += 1;
            } else {
                position.outside[usize::from(position.outside_count)] = (neighbour - begin) as u16;
                position.outside_count += 1;
                farthest = farthest.max(neighbour);
            }
        }
        position.reach = farthest.saturating_sub(sp) as u16;
        // Its dependents were noted while the positions before it (in scan
        // order) were described.
        position.dependents = positions[sp].dependents;
        position.dependent_count = positions[sp].dependent_count;
        positions[sp] = position;
    }
    positions
}

/// The bits of `bin` in 1/2^15 bits.
fn fixed(bits: f32) -> i32 {
    (bits * VVC_DQ_BIT as f32).round() as i32
}

/// The block's bin prices from `contexts` (channel `ch`, a transform block
/// of `sides` whose coded region is `coded`).
fn rates(
    contexts: &CoeffContexts,
    ch: usize,
    (sides, coded): ((usize, usize), (usize, usize)),
    rice: &RiceTable,
) -> VvcDqRates {
    // Chroma's context sets are shorter (§9.3.4.2.8: eight significance
    // and eleven level contexts).
    let (sig_contexts, level_contexts) = if ch == 0 {
        (VVC_DQ_SIG_CONTEXTS, VVC_DQ_LEVEL_CONTEXTS)
    } else {
        (CHROMA_SIG_CONTEXTS, CHROMA_LEVEL_CONTEXTS)
    };
    let mut sig = [[[0; 2]; VVC_DQ_SIG_CONTEXTS]; 3];
    for (set, state) in sig.iter_mut().zip([0u8, 2, 3]) {
        for (index, bits) in set[..sig_contexts].iter_mut().enumerate() {
            let context = contexts.sig_context(ch, state, index);
            *bits = [fixed(context.bits(false)), fixed(context.bits(true))];
        }
    }
    let mut level = [[0; 6]; VVC_DQ_LEVEL_CONTEXTS];
    for (ctx, row) in level[..level_contexts].iter_mut().enumerate() {
        let gt1 = contexts.gt1[ch][ctx];
        let parity = contexts.parity[ch][ctx];
        let gt2 = contexts.gt2[ch][ctx];
        let sign = 1.;
        let more = gt1.bits(true) + sign;
        *row = [
            0,
            fixed(gt1.bits(false) + sign),
            fixed(more + parity.bits(false) + gt2.bits(false)),
            fixed(more + parity.bits(true) + gt2.bits(false)),
            fixed(more + parity.bits(false) + gt2.bits(true)),
            fixed(more + parity.bits(true) + gt2.bits(true)),
        ];
    }
    let group = contexts.group[ch].map(|c| [fixed(c.bits(false)), fixed(c.bits(true))]);
    let mut table = [0f32; MAX_SIDE];
    let mut last_x = [0; 32];
    let mut last_y = [0; 32];
    last_coordinate_table(&contexts.last_x[ch], sides.0, ch, &mut table);
    for (bits, &value) in last_x[..coded.0].iter_mut().zip(&table) {
        *bits = fixed(value);
    }
    last_coordinate_table(&contexts.last_y[ch], sides.1, ch, &mut table);
    for (bits, &value) in last_y[..coded.1].iter_mut().zip(&table) {
        *bits = fixed(value);
    }
    VvcDqRates {
        sig,
        level,
        group,
        last_x,
        last_y,
        rice: *rice,
    }
}

/// The Rice codes' bits by parameter and value.
fn rice_table() -> RiceTable {
    std::array::from_fn(|rice| {
        std::array::from_fn(|value| vvc_dq_remainder_bits(value as u32, rice as u32))
    })
}

/// Levels of `coefficients` (raster order: the coded region of a transform
/// block of `sides`, `transform_tree::coded_samples`) chosen by the
/// four-state search into `levels`; `quantizer` is the block's at `qp`.
/// Returns whether any level is nonzero.
#[allow(
    clippy::too_many_arguments,
    reason = "one block's inputs, as quantize_rect's"
)]
pub(crate) fn quantize(
    dsp: &Dsp,
    search: &DepQuant<'_>,
    coefficients: &[i16],
    quantizer: &VvcQuantizer,
    qp: u32,
    levels: &mut [i32],
    sides: (usize, usize),
    scratch: &mut Scratch,
) -> bool {
    let block = (coefficients, quantizer, qp, sides);
    search_levels(dsp, search, block, levels, scratch).is_some()
}

/// [`quantize`], returning the chosen path's cost against the all-zero
/// block in 1/2^15 bits (λ-scaled squared error plus bits); `None` when
/// the all-zero block is cheapest.
fn search_levels(
    dsp: &Dsp,
    search: &DepQuant<'_>,
    (coefficients, quantizer, qp, sides): (&[i16], &VvcQuantizer, u32, (usize, usize)),
    levels: &mut [i32],
    scratch: &mut Scratch,
) -> Option<i64> {
    let (width, height) = (sides.0.min(MAX_SIDE), sides.1.min(MAX_SIDE));
    let samples = width * height;
    levels[..samples].fill(0);
    let Scratch {
        kernel,
        shapes,
        magnitudes,
        levels: chosen,
        rice,
        fixed_rates,
    } = scratch;
    // Magnitudes in steps of QP + 1, 2^(1/6) larger than QP's; the step
    // is linear in the coefficient, so one factor converts them all.
    let per_unit = quantizer.magnitude_in_steps(1) as f32 * 2f32.det_powf(-1. / 6.);
    magnitudes.clear();
    magnitudes.extend(
        coefficients[..samples]
            .iter()
            .map(|&c| f32::from(c.unsigned_abs()) * per_unit),
    );
    let positions = shape(shapes, (width, height), search.ch);
    let first = positions
        .iter()
        .rposition(|p| magnitudes[usize::from(p.raster)] >= MIN_CODED_MAGNITUDE)?;
    let step = 2f32.det_powf((qp as f32 + 1. - QSTEP_UNIT_QP) / 6.);
    let block = VvcDqBlock {
        positions,
        magnitudes,
        first,
        distortion_scale: step * step / search.lambda * VVC_DQ_BIT as f32,
        budget: context_bin_budget(samples) as i16,
        groups: samples / GROUP_SIZE,
        max_level: MAX_LEVEL,
    };
    let rice = rice.get_or_insert_with(rice_table);
    let fresh;
    let rates = if search.fixed_contexts {
        let key = (search.ch, sides);
        let index = fixed_rates
            .iter()
            .position(|(k, _)| *k == key)
            .unwrap_or_else(|| {
                let coded = (sides.0.min(MAX_SIDE), sides.1.min(MAX_SIDE));
                fixed_rates.push((key, rates(search.contexts, search.ch, (sides, coded), rice)));
                fixed_rates.len() - 1
            });
        &fixed_rates[index].1
    } else {
        fresh = rates(search.contexts, search.ch, (sides, (width, height)), rice);
        &fresh
    };
    chosen.resize(samples, 0);
    let cost = dsp.vvc_dep_quant(&block, rates, kernel, chosen)?;
    for (level, (&k, &c)) in levels.iter_mut().zip(chosen.iter().zip(coefficients)) {
        *level = if c < 0 { -i32::from(k) } else { i32::from(k) };
    }
    Some(cost)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coeff::next_state;
    use nc_common::detmath::DetMath;

    fn search(contexts: &CoeffContexts, lambda: f32) -> DepQuant<'_> {
        DepQuant {
            contexts,
            ch: 0,
            lambda,
            fixed_contexts: false,
        }
    }

    /// A full-scale DC (the forward transform's 8-bit peak, 32640) of a
    /// 64x64 block at QP 0 must still code an index `2k − (QState > 1)`
    /// within `CoeffMax` (§7.4.11.11), which the decoder enforces.
    #[test]
    fn full_scale_dc_at_qp_zero_stays_within_coeff_max() {
        let mut contexts = CoeffContexts::new(0, false);
        contexts.dependent = true;
        let sides = (64, 64);
        let quantizer = VvcQuantizer::rect(0, 6, 6);
        let mut coefficients = [0i16; MAX_SIDE * MAX_SIDE];
        coefficients[0] = 32640;
        let mut levels = [0i32; MAX_SIDE * MAX_SIDE];
        let mut scratch = Scratch::default();
        let dsp = Dsp::new();
        assert!(quantize(
            &dsp,
            &search(&contexts, 1e-3),
            &coefficients,
            &quantizer,
            0,
            &mut levels,
            sides,
            &mut scratch,
        ));
        assert!(
            i16::try_from(2 * levels[0].unsigned_abs()).is_ok(),
            "level {}",
            levels[0]
        );
    }

    fn random(state: &mut u64) -> u32 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state as u32
    }

    /// Bins priced at the contexts the block started with, as the search
    /// prices them (it does not adapt them within a block).
    #[derive(Default)]
    struct FrozenCost(f64);
    impl crate::coeff::Bins for FrozenCost {
        fn bin(
            &mut self,
            c: &mut crate::contexts::Context,
            value: bool,
        ) -> nc_common::decode::Result<bool> {
            self.0 += f64::from(c.bits(value));
            Ok(value)
        }
        fn bypass(&mut self, value: u32, bits: u32) -> nc_common::decode::Result<u32> {
            self.0 += f64::from(bits);
            Ok(value)
        }
    }

    /// The reconstruction of level `k` in quantiser state `state`, in steps
    /// of QP + 1 (§8.7.3).
    fn reconstruction(state: u8, k: u32) -> f64 {
        match k {
            0 => 0.,
            _ if state < 2 => f64::from(k),
            _ => f64::from(k) - 0.5,
        }
    }

    /// The search's cost of the path it chooses is the change in squared
    /// error over λ plus exactly the bits `coeff::emit_rect` codes its
    /// levels in, with the contexts as they stood before the block: the
    /// model prices what is coded (templates, group flags and skips,
    /// inferred significance, the bypass levels past the bin budget).
    #[test]
    fn chosen_levels_cost_what_the_coder_prices() {
        let mut rng = 0x9e37_79b9_7f4a_7c15;
        let dsp = Dsp::new();
        let mut scratch = Scratch::default();
        for (width, height) in [
            (4, 4),
            (8, 8),
            (16, 16),
            (32, 32),
            (16, 4),
            (4, 32),
            (32, 8),
        ] {
            for qp in [12, 27, 42] {
                for density in [1, 3, 9] {
                    for lambda_steps in [0.1f32, 0.4, 1.] {
                        let mut contexts = CoeffContexts::new(qp, false);
                        contexts.dependent = true;
                        let samples = width * height;
                        let mut coefficients = vec![0i16; samples];
                        for (p, c) in coefficients.iter_mut().enumerate() {
                            let falloff = 1 + (p % width + p / width) as u32;
                            if random(&mut rng).is_multiple_of(density) {
                                let scale = 6000 / falloff;
                                *c = (random(&mut rng) % (2 * scale + 1)) as i16 - scale as i16;
                            }
                        }
                        let quantizer =
                            VvcQuantizer::rect(qp as u8, width.ilog2() as u8, height.ilog2() as u8);
                        let step = 2f64.det_powf((f64::from(qp) + 1. - 4.) / 6.);
                        let weight = step * step;
                        let lambda = lambda_steps * weight as f32;
                        let mut levels = vec![0i32; samples];
                        let block = (&coefficients[..], &quantizer, qp, (width, height));
                        let search = search(&contexts, lambda);
                        let Some(cost) =
                            search_levels(&dsp, &search, block, &mut levels, &mut scratch)
                        else {
                            continue;
                        };
                        let mut priced = FrozenCost::default();
                        crate::coeff::emit_rect(
                            &mut priced,
                            &mut contexts.clone(),
                            &dsp,
                            &levels,
                            (width, height),
                            0,
                        );
                        let scan = crate::scan::rect_positions(width, height);
                        let last = scan.iter().rposition(|&p| levels[p] != 0).unwrap();
                        let per_unit = quantizer.magnitude_in_steps(1) * 2f64.det_powf(-1. / 6.);
                        let mut state = 0;
                        let mut distortion = 0.;
                        for &p in scan[..=last].iter().rev() {
                            let m = f64::from(coefficients[p].unsigned_abs()) * per_unit;
                            let k = levels[p].unsigned_abs();
                            let error = m - reconstruction(state, k);
                            distortion += (error * error - m * m) * weight / f64::from(lambda);
                            state = next_state(state, k);
                        }
                        let modelled = cost as f64 / f64::from(VVC_DQ_BIT) - distortion;
                        assert!(
                            (modelled - priced.0).abs() < 2e-3 * priced.0 + 0.05,
                            "{width}x{height} qp {qp} density {density} λ {lambda_steps}: \
                             model {modelled} coder {}",
                            priced.0
                        );
                    }
                }
            }
        }
    }
}
