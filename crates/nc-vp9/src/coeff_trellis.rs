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

/// What the context of one scan position reads: the state-window slots of
/// its two context neighbours (their scan positions modulo [`WINDOW`]) and
/// its band. Packed per position so a context costs one table load rather
/// than a band and two neighbour lookups, each bounds-checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContextTaps {
    above: u8,
    left: u8,
    band: u8,
}

/// The [`ContextTaps`] of every position of a scan of `N` positions from
/// its neighbour list (`neighbors`, two raster positions per scan
/// position), its inverse and its band table.
const fn context_taps<const M: usize, const N: usize>(
    neighbors: &[u16; M],
    inverse: &[u16; N],
    bands: &[u8],
) -> [ContextTaps; N] {
    const SLOT: u16 = WINDOW as u16 - 1;
    let mut out = [ContextTaps {
        above: 0,
        left: 0,
        band: 0,
    }; N];
    let mut c = 0;
    while c < N {
        out[c] = ContextTaps {
            above: (inverse[neighbors[2 * c] as usize] & SLOT) as u8,
            left: (inverse[neighbors[2 * c + 1] as usize] & SLOT) as u8,
            band: bands[c],
        };
        c += 1;
    }
    out
}

const DEFAULT_4X4_TAPS: [ContextTaps; 16] = context_taps(
    &tables::DEFAULT_SCAN_4X4_NEIGHBORS,
    &DEFAULT_SCAN_4X4_INVERSE,
    &tables::BANDS_4X4,
);
const ROW_4X4_TAPS: [ContextTaps; 16] = context_taps(
    &tables::ROW_SCAN_4X4_NEIGHBORS,
    &ROW_SCAN_4X4_INVERSE,
    &tables::BANDS_4X4,
);
const COL_4X4_TAPS: [ContextTaps; 16] = context_taps(
    &tables::COL_SCAN_4X4_NEIGHBORS,
    &COL_SCAN_4X4_INVERSE,
    &tables::BANDS_4X4,
);
const DEFAULT_8X8_TAPS: [ContextTaps; 64] = context_taps(
    &tables::DEFAULT_SCAN_8X8_NEIGHBORS,
    &DEFAULT_SCAN_8X8_INVERSE,
    &tables::BANDS_8X8_PLUS,
);
const ROW_8X8_TAPS: [ContextTaps; 64] = context_taps(
    &tables::ROW_SCAN_8X8_NEIGHBORS,
    &ROW_SCAN_8X8_INVERSE,
    &tables::BANDS_8X8_PLUS,
);
const COL_8X8_TAPS: [ContextTaps; 64] = context_taps(
    &tables::COL_SCAN_8X8_NEIGHBORS,
    &COL_SCAN_8X8_INVERSE,
    &tables::BANDS_8X8_PLUS,
);
const DEFAULT_16X16_TAPS: [ContextTaps; 256] = context_taps(
    &tables::DEFAULT_SCAN_16X16_NEIGHBORS,
    &DEFAULT_SCAN_16X16_INVERSE,
    &tables::BANDS_8X8_PLUS,
);
const ROW_16X16_TAPS: [ContextTaps; 256] = context_taps(
    &tables::ROW_SCAN_16X16_NEIGHBORS,
    &ROW_SCAN_16X16_INVERSE,
    &tables::BANDS_8X8_PLUS,
);
const COL_16X16_TAPS: [ContextTaps; 256] = context_taps(
    &tables::COL_SCAN_16X16_NEIGHBORS,
    &COL_SCAN_16X16_INVERSE,
    &tables::BANDS_8X8_PLUS,
);
const DEFAULT_32X32_TAPS: [ContextTaps; 1024] = context_taps(
    &tables::DEFAULT_SCAN_32X32_NEIGHBORS,
    &DEFAULT_SCAN_32X32_INVERSE,
    &tables::BANDS_8X8_PLUS,
);

/// [`context_taps`] of the scan `scan_order` picks for `tx` and `ty`.
fn scan_taps(tx: TxSize, ty: TxType) -> &'static [ContextTaps] {
    match (tx, ty) {
        (TxSize::Tx4, TxType::AdstDct) => &ROW_4X4_TAPS,
        (TxSize::Tx4, TxType::DctAdst) => &COL_4X4_TAPS,
        (TxSize::Tx4, _) => &DEFAULT_4X4_TAPS,
        (TxSize::Tx8, TxType::AdstDct) => &ROW_8X8_TAPS,
        (TxSize::Tx8, TxType::DctAdst) => &COL_8X8_TAPS,
        (TxSize::Tx8, _) => &DEFAULT_8X8_TAPS,
        (TxSize::Tx16, TxType::AdstDct) => &ROW_16X16_TAPS,
        (TxSize::Tx16, TxType::DctAdst) => &COL_16X16_TAPS,
        (TxSize::Tx16, _) => &DEFAULT_16X16_TAPS,
        (TxSize::Tx32, _) => &DEFAULT_32X32_TAPS,
    }
}

/// Prices one transform block's tokens.
pub(crate) struct RateModel<'a> {
    probs: &'a BandProbs,
    tx: TxSize,
    order: ScanOrder,
    /// The context taps of each scan position.
    taps: &'static [ContextTaps],
    /// Context of the first token, from the above and left blocks.
    initial: usize,
}

impl<'a> RateModel<'a> {
    pub(crate) fn new(model: Model, probs: &'a BandProbs, initial: usize) -> Self {
        Self {
            probs,
            tx: model.tx,
            order: scan_order(model.tx, model.ty),
            taps: scan_taps(model.tx, model.ty),
            initial,
        }
    }

    /// The probabilities of the token at scan position `c` (band and
    /// neighbour context, VP9 §9.3.1).
    #[allow(clippy::inline_always)] // measured in c1c1ad202 (VP9 -1.5 % with the caps)
    #[inline(always)]
    fn probs_at(&self, state: &TokenState, c: usize) -> &[u8; 3] {
        let taps = self.taps[c];
        let ctx = if c == 0 {
            self.initial
        } else {
            let a = state.energies[usize::from(taps.above) & (WINDOW - 1)];
            let b = state.energies[usize::from(taps.left) & (WINDOW - 1)];
            usize::from((1 + a + b) >> 1)
        };
        &self.probs[usize::from(taps.band)][ctx]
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
        // A power of two: scaling the integer square by it is exact, so the
        // f32 distortion is the square rounded once.
        let to_sse = 1.0 / (1_u32 << (2 * scale_log2)) as f32;
        let eob = plain_eob.unwrap_or_else(|| model.order.end_of_block(dsp, levels));
        let scan = &model.order.scan[..eob];
        let dc = QuantStep::new(steps.dc, shift);
        let ac = QuantStep::new(steps.ac, shift);
        self.candidates.clear();
        if let Some((&dc_p, ac_scan)) = scan.split_first() {
            let p = usize::from(dc_p);
            self.candidates
                .push(dc.candidates(coefficients[p], levels[p].unsigned_abs(), to_sse));
            // One reservation for the whole scan (the map's length is exact).
            self.candidates.extend(ac_scan.iter().map(|&p| {
                let p = usize::from(p);
                let magnitude = coefficients[p].unsigned_abs();
                let plain = levels[p].unsigned_abs();
                if plain == 0 && ac.below_half_step(magnitude) {
                    let error = u32::from(magnitude);
                    return Candidates {
                        levels: [0, 0, 0],
                        distortion: [(error * error) as f32 * to_sse, 0.0, 0.0],
                        count: 1,
                    };
                }
                ac.candidates(coefficients[p], plain, to_sse)
            }));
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

/// One quantiser step (DC or AC) of a block, as the trellis prices levels
/// at it.
#[derive(Debug, Clone, Copy)]
struct QuantStep {
    step: i32,
    /// The 32x32 dequantisation shift.
    shift: u32,
    /// The largest level whose dequantised value stays within 16 bits.
    cap: u32,
}

impl QuantStep {
    fn new(step: i32, shift: u32) -> Self {
        Self {
            step,
            shift,
            cap: nc_dsp::Vp9QuantStep::max_level(step, shift).min(super::MAX_LEVEL as u32),
        }
    }

    /// Whether a coefficient of `magnitude` lies below half a step, so that
    /// zero is its only candidate.
    #[inline]
    fn below_half_step(self, magnitude: u16) -> bool {
        (i32::from(magnitude) << (self.shift + 1)) < self.step
    }

    /// The level nearest `magnitude` (a coefficient's, before the 32x32
    /// `shift`), from the plain quantiser's `plain` (rounded below half a
    /// step), bounded by `cap`.
    #[allow(clippy::inline_always)] // measured in c1c1ad202 (VP9 -1.5 % with probs_at)
    #[inline(always)]
    fn nearest_level(self, magnitude: u16, plain: u32) -> u32 {
        // Within i64: a 16-bit magnitude shifted by at most 1, and a level
        // up to `MAX_LEVEL` times a 16-bit step.
        let past_half = 2 * (i64::from(magnitude) << self.shift)
            >= (2 * i64::from(plain) + 1) * i64::from(self.step);
        if past_half && plain < self.cap {
            plain + 1
        } else {
            plain
        }
    }

    /// The candidate levels of `coefficient`, whose plain level is `plain`,
    /// each with its squared error scaled by `to_sse`.
    #[inline]
    fn candidates(self, coefficient: i16, plain: u32, to_sse: f32) -> Candidates {
        let magnitude = coefficient.unsigned_abs();
        let nearest = self.nearest_level(magnitude, plain);
        Candidates::around(nearest, |level| {
            // Narrowest exact type: every candidate level is at most `cap`,
            // so it dequantises within 0..=i16::MAX, and the magnitude is at
            // most 2^15: the error's square is at most 2^30.
            let dequantised = (level as i32 * self.step) >> self.shift;
            let error = (i32::from(magnitude) - dequantised).unsigned_abs();
            (error * error) as f32 * to_sse
        })
    }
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
        let step = QuantStep::new(128, 0);
        let cap = step.cap;
        assert_eq!(cap, 255);
        assert_eq!(step.nearest_level(32767, cap), cap);
        assert_eq!(step.nearest_level(32767, cap - 1), cap);
        assert_eq!(step.nearest_level(100, 0), 1);
        assert_eq!(step.nearest_level(63, 0), 0);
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
        let shapes = [TxSize::Tx4, TxSize::Tx8, TxSize::Tx16, TxSize::Tx32]
            .into_iter()
            .flat_map(|tx| {
                [
                    TxType::DctDct,
                    TxType::AdstDct,
                    TxType::DctAdst,
                    TxType::AdstAdst,
                ]
                .map(|ty| (tx, ty))
            });
        for (tx, ty) in shapes {
            let model = Model {
                tx,
                ty,
                plane: PlaneType::Y,
                inter: true,
            };
            let probs = &context.coef[tx as usize][0][1];
            let order = scan_order(tx, ty);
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
                    "{tx:?} {ty:?}: {bits} vs {expected}"
                );
            }
        }
    }
}
