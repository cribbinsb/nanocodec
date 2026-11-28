//! The VP9 token rate model of the shared forward trellis
//! ([`nc_encoder::ForwardCoeffRateModel`]) and the trellis quantiser built
//! on it.
//!
//! VP9 codes tokens in scan order (VP9 §9.3; libvpx `vp9_tokenize.c`).
//! Each token's probabilities come from its band and from the energy class
//! of two neighbours earlier in the scan; `more_coefs` (the end-of-block
//! decision) is coded before a token only after a nonzero token or at the
//! start, so a block can end only after a nonzero level. The state the
//! trellis carries is therefore the energy classes of the last
//! [`WINDOW`] scan positions (every scan's neighbours lie within it,
//! tested) and whether `more_coefs` is coded next. It is exact for every
//! token's probabilities; libvpx's own `vp9_optimize_b` prices the
//! neighbours from the unoptimised levels instead.

use nc_dsp::Dsp;
use nc_encoder::{Candidates, ForwardCoeffRateModel, ForwardTrellis};

use super::{
    COL_SCAN_4X4_INVERSE, COL_SCAN_8X8_INVERSE, COL_SCAN_16X16_INVERSE, DEFAULT_SCAN_4X4_INVERSE,
    DEFAULT_SCAN_8X8_INVERSE, DEFAULT_SCAN_16X16_INVERSE, DEFAULT_SCAN_32X32_INVERSE, Model,
    ROW_SCAN_4X4_INVERSE, ROW_SCAN_8X8_INVERSE, ROW_SCAN_16X16_INVERSE, ScanOrder, energy,
    scan_order, write_magnitude,
};
use crate::tables::{self, BandProbs};
use crate::transform::{Steps, TxSize, TxType};
use crate::tree::bit_cost;

/// Scan positions whose energy classes the state keeps: context
/// neighbours reach back at most 87 positions (32x32 default scan; 29 at
/// 16x16, 12 at 8x8, 6 at 4x4).
const WINDOW: usize = 128;
/// Probability of the equiprobable sign bit.
const SIGN_PROBABILITY: u8 = 128;

/// The energy classes of the last [`WINDOW`] scan positions (position `c`
/// in slot `c % WINDOW`), and whether `more_coefs` is coded next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TokenState {
    energies: [u8; WINDOW],
    more_coefs: bool,
}

/// The scan positions of each position's two context neighbours (the
/// scan's neighbour list through its inverse), so a context needs no
/// inverse lookups.
const fn neighbour_scans<const M: usize, const N: usize>(
    neighbors: &[u16; M],
    inverse: &[u16; N],
) -> [u16; M] {
    let mut out = [0; M];
    let mut i = 0;
    while i < M {
        out[i] = inverse[neighbors[i] as usize];
        i += 1;
    }
    out
}

const DEFAULT_4X4_NEIGHBOURS: [u16; 34] = neighbour_scans(
    &tables::DEFAULT_SCAN_4X4_NEIGHBORS,
    &DEFAULT_SCAN_4X4_INVERSE,
);
const ROW_4X4_NEIGHBOURS: [u16; 34] =
    neighbour_scans(&tables::ROW_SCAN_4X4_NEIGHBORS, &ROW_SCAN_4X4_INVERSE);
const COL_4X4_NEIGHBOURS: [u16; 34] =
    neighbour_scans(&tables::COL_SCAN_4X4_NEIGHBORS, &COL_SCAN_4X4_INVERSE);
const DEFAULT_8X8_NEIGHBOURS: [u16; 130] = neighbour_scans(
    &tables::DEFAULT_SCAN_8X8_NEIGHBORS,
    &DEFAULT_SCAN_8X8_INVERSE,
);
const ROW_8X8_NEIGHBOURS: [u16; 130] =
    neighbour_scans(&tables::ROW_SCAN_8X8_NEIGHBORS, &ROW_SCAN_8X8_INVERSE);
const COL_8X8_NEIGHBOURS: [u16; 130] =
    neighbour_scans(&tables::COL_SCAN_8X8_NEIGHBORS, &COL_SCAN_8X8_INVERSE);
const DEFAULT_16X16_NEIGHBOURS: [u16; 514] = neighbour_scans(
    &tables::DEFAULT_SCAN_16X16_NEIGHBORS,
    &DEFAULT_SCAN_16X16_INVERSE,
);
const ROW_16X16_NEIGHBOURS: [u16; 514] =
    neighbour_scans(&tables::ROW_SCAN_16X16_NEIGHBORS, &ROW_SCAN_16X16_INVERSE);
const COL_16X16_NEIGHBOURS: [u16; 514] =
    neighbour_scans(&tables::COL_SCAN_16X16_NEIGHBORS, &COL_SCAN_16X16_INVERSE);
const DEFAULT_32X32_NEIGHBOURS: [u16; 2050] = neighbour_scans(
    &tables::DEFAULT_SCAN_32X32_NEIGHBORS,
    &DEFAULT_SCAN_32X32_INVERSE,
);

/// [`neighbour_scans`] of the scan `scan_order` picks for `tx` and `ty`.
fn neighbour_scan(tx: TxSize, ty: TxType) -> &'static [u16] {
    match (tx, ty) {
        (TxSize::Tx4, TxType::AdstDct) => &ROW_4X4_NEIGHBOURS,
        (TxSize::Tx4, TxType::DctAdst) => &COL_4X4_NEIGHBOURS,
        (TxSize::Tx4, _) => &DEFAULT_4X4_NEIGHBOURS,
        (TxSize::Tx8, TxType::AdstDct) => &ROW_8X8_NEIGHBOURS,
        (TxSize::Tx8, TxType::DctAdst) => &COL_8X8_NEIGHBOURS,
        (TxSize::Tx8, _) => &DEFAULT_8X8_NEIGHBOURS,
        (TxSize::Tx16, TxType::AdstDct) => &ROW_16X16_NEIGHBOURS,
        (TxSize::Tx16, TxType::DctAdst) => &COL_16X16_NEIGHBOURS,
        (TxSize::Tx16, _) => &DEFAULT_16X16_NEIGHBOURS,
        (TxSize::Tx32, _) => &DEFAULT_32X32_NEIGHBOURS,
    }
}

/// Prices one transform block's tokens.
pub(crate) struct RateModel<'a> {
    probs: &'a BandProbs,
    tx: TxSize,
    bands: &'static [u8],
    order: ScanOrder,
    /// Scan positions of each position's context neighbours.
    neighbours: &'static [u16],
    /// Context of the first token, from the above and left blocks.
    initial: usize,
}

impl<'a> RateModel<'a> {
    pub(crate) fn new(model: Model, probs: &'a BandProbs, initial: usize) -> Self {
        Self {
            probs,
            tx: model.tx,
            bands: if model.tx == TxSize::Tx4 {
                &tables::BANDS_4X4
            } else {
                &tables::BANDS_8X8_PLUS
            },
            order: scan_order(model.tx, model.ty),
            neighbours: neighbour_scan(model.tx, model.ty),
            initial,
        }
    }

    /// The probabilities of the token at scan position `c` (band and
    /// neighbour context, VP9 §9.3.1).
    #[allow(clippy::inline_always)] // measured in c1c1ad202 (VP9 -1.5 % with the caps)
    #[inline(always)]
    fn probs_at(&self, state: &TokenState, c: usize) -> &[u8; 3] {
        let ctx = if c == 0 {
            self.initial
        } else {
            let a = state.energies[usize::from(self.neighbours[2 * c]) & (WINDOW - 1)];
            let b = state.energies[usize::from(self.neighbours[2 * c + 1]) & (WINDOW - 1)];
            usize::from((1 + a + b) >> 1)
        };
        &self.probs[usize::from(self.bands[c])][ctx]
    }
}

/// Bits of a magnitude above one: the Pareto tail tokens and their extra
/// bits (`write_magnitude`).
#[inline]
fn magnitude_bits(magnitude: i32, pivot: u8) -> f32 {
    let mut bits = 0.0;
    write_magnitude(
        &mut |bit, prob, _| bits += bit_cost(bit, prob),
        magnitude,
        pivot,
    );
    bits
}

impl ForwardCoeffRateModel for RateModel<'_> {
    type State = TokenState;

    fn initial_state(&self) -> TokenState {
        TokenState {
            energies: [0; WINDOW],
            more_coefs: true,
        }
    }

    /// The EOB token (`more_coefs` = 0) where it is coded; nothing after
    /// the last scan position.
    fn end_rate(&mut self, state: &TokenState, scan_pos: usize) -> Option<f32> {
        if scan_pos == self.order.scan.len() {
            return Some(0.0);
        }
        state
            .more_coefs
            .then(|| bit_cost(false, self.probs_at(state, scan_pos)[0]))
    }

    fn level_rates(
        &mut self,
        state: &TokenState,
        scan_pos: usize,
        levels: &[u32],
        bits: &mut [f32],
    ) {
        let probs = self.probs_at(state, scan_pos);
        let more = if state.more_coefs {
            bit_cost(true, probs[0])
        } else {
            0.0
        };
        let zero_bits = more + bit_cost(false, probs[1]);
        if levels.len() == 1 && levels[0] == 0 {
            bits[0] = zero_bits;
            return;
        }
        let nz_bit = bit_cost(true, probs[1]);
        let sign_bits = bit_cost(false, SIGN_PROBABILITY);
        if levels.len() == 2 && levels[0] == 0 && levels[1] == 1 {
            bits[0] = zero_bits;
            bits[1] = more + (nz_bit + bit_cost(false, probs[2]) + 0.0 + sign_bits);
            return;
        }
        let gt1_prefix = nz_bit + bit_cost(true, probs[2]);
        let n = levels.len().min(bits.len());
        for i in 0..n {
            let level = levels[i];
            bits[i] = match level {
                0 => zero_bits,
                1 => more + (nz_bit + bit_cost(false, probs[2]) + 0.0 + sign_bits),
                _ => more + (gt1_prefix + magnitude_bits(level as i32, probs[2]) + sign_bits),
            };
        }
    }

    #[inline]
    fn advance(&self, state: &mut TokenState, scan_pos: usize, level: u32) {
        state.energies[scan_pos & (WINDOW - 1)] = energy(level as i32);
        state.more_coefs = level != 0;
    }

    fn zero_step(&mut self, state: &mut TokenState, scan_pos: usize) -> f32 {
        let probs = self.probs_at(state, scan_pos);
        let more = if state.more_coefs {
            bit_cost(true, probs[0])
        } else {
            0.0
        };
        let rate = more + bit_cost(false, probs[1]);
        state.energies[scan_pos & (WINDOW - 1)] = 0;
        state.more_coefs = false;
        rate
    }
}

/// Trellis quantisation of VP9 transform blocks, with reusable buffers.
#[derive(Debug, Default)]
pub(crate) struct TrellisQuantizer {
    search: ForwardTrellis<TokenState>,
    candidates: Vec<Candidates>,
    /// The CSF weights of `quant.trellis_csf` (`nc_encoder::CsfWeights`).
    csf: nc_encoder::CsfWeights,
    chosen: Vec<u32>,
}

impl TrellisQuantizer {
    /// Choose the levels of a block from its raster `coefficients` by
    /// squared error plus `lambda` (sample SSE per bit) times `model`'s
    /// rate, keeping at most `max_states` survivors per scan position. On
    /// entry `levels` holds the plain quantiser's raster levels (rounding
    /// below half a step), some nonzero; the search spans their end of
    /// block, with candidates around each level rounded to the nearest.
    /// Returns the new end of block.
    pub(crate) fn quantize(
        &mut self,
        dsp: &Dsp,
        model: &mut RateModel<'_>,
        coefficients: &[i16],
        steps: Steps,
        (lambda, max_states, csf_tilt): (f32, usize, f32),
        (levels, plain_eob): (&mut [i32], Option<usize>),
    ) -> usize {
        let tx = model.tx;
        let shift = tx.dequant_shift();
        // Coefficients are 8x orthonormal (32x32: 4x, `coefficient_sse`).
        let scale_log2 = if tx == TxSize::Tx32 { 2 } else { 3 };
        let to_sse = 1.0 / f64::from(1_u32 << (2 * scale_log2));
        let eob = plain_eob.unwrap_or_else(|| model.order.end_of_block(dsp, levels));
        let scan = &model.order.scan[..eob];
        let dc_step = i64::from(steps.dc);
        let ac_step = i64::from(steps.ac);
        let dc_cap = nc_dsp::Vp9QuantStep::max_level(steps.dc, shift).min(super::MAX_LEVEL as u32);
        let ac_cap = nc_dsp::Vp9QuantStep::max_level(steps.ac, shift).min(super::MAX_LEVEL as u32);
        self.candidates.clear();
        self.candidates.reserve(eob);
        if let Some((&dc_p, ac_scan)) = scan.split_first() {
            let p = usize::from(dc_p);
            let magnitude = i64::from(coefficients[p].unsigned_abs());
            let nearest =
                nearest_level_capped(magnitude, levels[p].unsigned_abs(), dc_step, shift, dc_cap);
            self.candidates.push(Candidates::around(nearest, |level| {
                let error = (magnitude - ((i64::from(level) * dc_step) >> shift)) as f64;
                (error * error * to_sse) as f32
            }));
            for &p in ac_scan {
                let p = usize::from(p);
                let magnitude = i64::from(coefficients[p].unsigned_abs());
                let plain = levels[p].unsigned_abs();
                if plain == 0 && (magnitude << (shift + 1)) < ac_step {
                    let error = magnitude as f64;
                    self.candidates.push(Candidates {
                        levels: [0, 0, 0],
                        distortion: [(error * error * to_sse) as f32, 0.0, 0.0],
                        count: 1,
                    });
                    continue;
                }
                let nearest = nearest_level_capped(magnitude, plain, ac_step, shift, ac_cap);
                self.candidates.push(Candidates::around(nearest, |level| {
                    let error = (magnitude - ((i64::from(level) * ac_step) >> shift)) as f64;
                    (error * error * to_sse) as f32
                }));
            }
        }
        self.csf.weigh_candidates(csf_tilt, &mut self.candidates);
        self.chosen.resize(eob, 0);
        let coded = self.search.quantize(
            model,
            &self.candidates,
            lambda,
            max_states,
            &mut self.chosen,
        );
        for (&p, &level) in scan.iter().zip(&self.chosen) {
            let p = usize::from(p);
            let level = level as i32;
            levels[p] = if coefficients[p] < 0 { -level } else { level };
        }
        coded
    }
}

/// The level nearest `magnitude` (a coefficient's, before the 32x32
/// `shift`) at `step`, from the plain quantiser's `plain` (rounded below
/// half a step), bounded by pre-computed `cap`.
#[allow(clippy::inline_always)] // measured in c1c1ad202 (VP9 -1.5 % with probs_at)
#[inline(always)]
fn nearest_level_capped(magnitude: i64, plain: u32, step: i64, shift: u32, cap: u32) -> u32 {
    let past_half = 2 * (magnitude << shift) >= (2 * i64::from(plain) + 1) * step;
    if past_half && plain < cap {
        plain + 1
    } else {
        plain
    }
}

#[cfg(test)]
fn nearest_level(magnitude: i64, plain: u32, step: i64, shift: u32) -> u32 {
    let cap = nc_dsp::Vp9QuantStep::max_level(step as i32, shift).min(super::MAX_LEVEL as u32);
    nearest_level_capped(magnitude, plain, step, shift, cap)
}

#[cfg(test)]
mod tests {
    use super::super::cost;
    use super::*;
    use crate::coeff::PlaneType;
    use crate::probs::FrameContext;

    /// The state window holds every context neighbour.
    #[test]
    fn neighbours_lie_within_the_window() {
        for tx in [TxSize::Tx4, TxSize::Tx8, TxSize::Tx16, TxSize::Tx32] {
            for ty in [
                TxType::DctDct,
                TxType::AdstDct,
                TxType::DctAdst,
                TxType::AdstAdst,
            ] {
                let order = scan_order(tx, ty);
                for c in 1..order.scan.len() {
                    for k in 0..2 {
                        let n = usize::from(order.eob[usize::from(order.neighbors[2 * c + k])]) - 1;
                        assert!(n < c && c - n < WINDOW, "{tx:?} {ty:?} c {c} neighbour {n}");
                    }
                }
            }
        }
    }

    /// A level rounded up never dequantizes beyond 16 bits: at step 128
    /// the plain quantiser's cap is 255 (32640), and a coefficient of 32767
    /// is past its half step, but 256 · 128 = 32768 would overflow.
    #[test]
    fn rounding_up_stops_at_the_dequantized_cap() {
        let cap = nc_dsp::Vp9QuantStep::max_level(128, 0);
        assert_eq!(cap, 255);
        assert_eq!(nearest_level(32767, cap, 128, 0), cap);
        assert_eq!(nearest_level(32767, cap - 1, 128, 0), cap);
        assert_eq!(nearest_level(100, 0, 128, 0), 1);
        assert_eq!(nearest_level(63, 0, 128, 0), 0);
    }

    /// Summed token rates equal the coder's estimate (`coeff::cost`).
    #[test]
    fn rates_add_up_to_the_coded_cost() {
        let context = FrameContext::default();
        let mut seed = 5_u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            seed >> 16
        };
        for tx in [TxSize::Tx4, TxSize::Tx8, TxSize::Tx16, TxSize::Tx32] {
            let model = Model {
                tx,
                ty: TxType::DctDct,
                plane: PlaneType::Y,
                inter: true,
            };
            let probs = &context.coef[tx as usize][0][1];
            let order = scan_order(tx, TxType::DctDct);
            for initial in 0..3 {
                let mut levels = vec![0_i32; tx.area()];
                for &p in &order.scan[..tx.area().min(40)] {
                    let v = match next() % 8 {
                        0..=3 => 0,
                        4 | 5 => 1,
                        6 => 2 + (next() % 70) as i32,
                        _ => 2,
                    };
                    levels[usize::from(p)] = if next() % 2 == 0 { v } else { -v };
                }
                let eob = order.end_of_block(&Dsp::new(), &levels);
                let expected = cost((&levels, eob), model, probs, initial);
                let mut rates = RateModel::new(model, probs, initial);
                let mut state = rates.initial_state();
                let mut bits = 0.0;
                for c in 0..eob {
                    let level = levels[usize::from(order.scan[c])].unsigned_abs();
                    let mut b = [0.0];
                    rates.level_rates(&state, c, &[level], &mut b);
                    bits += b[0];
                    rates.advance(&mut state, c, level);
                }
                bits += rates.end_rate(&state, eob).expect("ends after a nonzero");
                assert!(
                    (bits - expected).abs() < 0.01,
                    "{tx:?}: {bits} vs {expected}"
                );
            }
        }
    }
}
