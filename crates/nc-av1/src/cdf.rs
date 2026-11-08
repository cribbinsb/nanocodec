//! Adaptive CDFs (AV1 §8.2.6) and the per-frame CDF context.
//!
//! Every symbol is coded with a CDF that adapts towards the symbols seen
//! (`disable_cdf_update = 0`): after each symbol its CDF moves by a rate
//! that starts fast and slows as the CDF's counter grows (libaom
//! `update_cdf`, `aom_dsp/prob.h`, BSD-2-Clause, Alliance for Open Media).
//! [`CdfContext`] owns one copy of every CDF the encoder writes; a frame
//! starts from the defaults (key frames) or from the context its reference
//! saved at the end of its tile (inter frames, `load_cdfs`), see
//! [`crate::backend`].
//!
//! CDFs are stored in libaom's inverse convention (`32768 − cdf`, last
//! symbol's entry 0), as the default tables are.

use crate::coeff::CoeffCdfs;
use crate::mvcoding::MvCdfs;
use crate::tables::{
    ANGLE_DELTA_CDF, CFL_ALPHA_CDF, CFL_SIGN_CDF, DRL_CDF, INTRA_INTER_CDF, KF_Y_MODE_CDF,
    NEWMV_CDF, PARTITION_CDF, REFMV_CDF, SINGLE_REF_CDF, SKIP_CDF, TX_SIZE_CDF, TXFM_PARTITION_CDF,
    UV_MODE_CDF, Y_MODE_CDF, ZEROMV_CDF,
};

/// Probability scale: CDFs are 15-bit fixed point (AV1 §4.10.7).
pub const PROB_TOP: u16 = 1 << 15;
/// The adaptation counter saturates here (AV1 §8.2.6).
const COUNT_MAX: u8 = 32;
/// Counter values above which adaptation slows by one more step.
const COUNT_SLOW: u8 = 15;
/// Adaptation rate before the counter and alphabet-size terms.
const RATE_BASE: u32 = 3;
/// Cap on the alphabet-size term of the rate (`Min(FloorLog2(N), 2)`).
const RATE_ALPHABET_MAX: u32 = 2;

/// Cost units per bit of [`Cdf::cost_q9`] (libaom `AV1_PROB_COST_SHIFT`).
pub const COST_UNITS_PER_BIT: u32 = 1 << 9;

/// One adaptive CDF of up to `N` symbols, with its counter (the spec's
/// extra last array entry) and a cache of its symbol costs.
///
/// Rate estimation prices far more symbols than are coded, so the cost of
/// every symbol is computed once per CDF state, as integers in 1/512 bit
/// (libaom `av1_cost_tokens_from_cdf`, SVT-AV1's per-context rate tables),
/// and dropped whenever the CDF adapts. Equality ignores the cache.
#[derive(Debug, Clone, Copy)]
pub struct Cdf<const N: usize> {
    /// Inverse CDF; entries past the alphabet in use are zero padding.
    pub icdf: [u16; N],
    count: u8,
    /// Whether `costs` matches `icdf`.
    costed: bool,
    /// [`Cdf::bits`] of each symbol in 1/512 bit, when `costed`.
    costs: [u16; N],
}

impl<const N: usize> PartialEq for Cdf<N> {
    fn eq(&self, other: &Self) -> bool {
        self.icdf == other.icdf && self.count == other.count
    }
}

impl<const N: usize> Eq for Cdf<N> {}

impl<const N: usize> Cdf<N> {
    /// A fresh CDF (counter 0) with inverse CDF `icdf`.
    #[must_use]
    pub const fn new(icdf: [u16; N]) -> Self {
        Self {
            icdf,
            count: 0,
            costed: false,
            costs: [0; N],
        }
    }

    /// Cost of coding `symbol` with this CDF as it stands, in 1/512 bit
    /// ([`COST_UNITS_PER_BIT`]): [`Cdf::bits`] rounded, computed once per
    /// CDF state.
    pub fn cost_q9(&mut self, symbol: usize) -> u32 {
        if !self.costed {
            for (s, cost) in self.costs.iter_mut().enumerate() {
                let bits = symbol_bits(&self.icdf, s);
                *cost = (bits * COST_UNITS_PER_BIT as f32).round() as u16;
            }
            self.costed = true;
        }
        u32::from(self.costs[symbol])
    }

    /// Move the CDF towards `symbol` of an `nsyms`-symbol alphabet (AV1
    /// §8.2.6, the update at the end of `read_symbol`).
    pub fn adapt(&mut self, symbol: usize, nsyms: usize) {
        let rate = RATE_BASE
            + u32::from(self.count > COUNT_SLOW)
            + u32::from(self.count >= COUNT_MAX)
            + nsyms.ilog2().min(RATE_ALPHABET_MAX);
        // In the inverse convention the entries below the coded symbol move
        // towards 32768 and the others towards 0.
        for (i, p) in self.icdf[..nsyms - 1].iter_mut().enumerate() {
            if i < symbol {
                *p += (PROB_TOP - *p) >> rate;
            } else {
                *p -= *p >> rate;
            }
        }
        self.count += u8::from(self.count < COUNT_MAX);
        self.costed = false;
    }

    /// Cost in bits of coding `symbol` with this CDF as it stands.
    #[must_use]
    pub fn bits(&self, symbol: usize) -> f32 {
        symbol_bits(&self.icdf, symbol)
    }
}

/// Cost in bits of symbol `s` under inverse CDF `icdf`.
#[must_use]
pub fn symbol_bits(icdf: &[u16], s: usize) -> f32 {
    let high = if s == 0 { PROB_TOP } else { icdf[s - 1] };
    probability_bits(u32::from(high - icdf[s]))
}

/// Mantissa bits of [`probability_bits`]'s table index.
const MANTISSA_BITS: u32 = 7;
/// `−log2(m / 2^MANTISSA_BITS)` at the centre of each mantissa bucket
/// `m ∈ [2^7, 2^8)`, like libaom's `av1_prob_cost` table.
const MANTISSA_COST: [f32; 1 << MANTISSA_BITS] = mantissa_cost_table();

/// `−log2(p / 32768)` for a 15-bit probability `p`: normalise `p` to
/// [2^14, 2^15), whole bits from the shift, the rest from a 128-entry
/// table (libaom `av1_cost_symbol`). Mode decision calls this per candidate,
/// where a floating-point `log2` showed up in profiles.
#[must_use]
pub fn probability_bits(p: u32) -> f32 {
    let p = p.clamp(1, u32::from(PROB_TOP) - 1);
    let shift = p.leading_zeros() - (u32::BITS - 15);
    let normalised = p << shift;
    let index = (normalised >> (14 - MANTISSA_BITS)) as usize - MANTISSA_COST.len();
    shift as f32 + MANTISSA_COST[index]
}

const fn mantissa_cost_table() -> [f32; 1 << MANTISSA_BITS] {
    let buckets = 1 << MANTISSA_BITS;
    let mut table = [0.0; 1 << MANTISSA_BITS];
    let mut i = 0;
    while i < buckets {
        let ratio = (buckets as f64 + i as f64 + 0.5) / buckets as f64;
        table[i] = (1.0 - log2_unit(ratio)) as f32;
        i += 1;
    }
    table
}

/// `log2(x)` for `x ∈ [1, 2)` by repeated squaring, one result bit per step.
const fn log2_unit(mut x: f64) -> f64 {
    const RESULT_BITS: u32 = 24;
    let mut result = 0.0;
    let mut bit = 0.5;
    let mut i = 0;
    while i < RESULT_BITS {
        x *= x;
        if x >= 2.0 {
            x /= 2.0;
            result += bit;
        }
        bit /= 2.0;
        i += 1;
    }
    result
}

/// Clears adaptation counters (`av1_reset_cdf_symbol_counters`), for CDFs
/// and nested arrays of them.
pub trait ResetCounters {
    /// Set every counter to 0.
    fn reset_counters(&mut self);
}

impl<const N: usize> ResetCounters for Cdf<N> {
    fn reset_counters(&mut self) {
        self.count = 0;
    }
}

impl<T: ResetCounters, const M: usize> ResetCounters for [T; M] {
    fn reset_counters(&mut self) {
        self.iter_mut().for_each(ResetCounters::reset_counters);
    }
}

/// Builds adaptive CDFs from a (nested) default table.
pub trait FromDefaults {
    /// The same nesting with each inverse CDF made a [`Cdf`].
    type Cdfs;
    /// Fresh CDFs with these defaults.
    fn cdfs(&self) -> Self::Cdfs;
}

impl<const N: usize> FromDefaults for [u16; N] {
    type Cdfs = Cdf<N>;
    fn cdfs(&self) -> Cdf<N> {
        Cdf::new(*self)
    }
}

impl<T: FromDefaults, const M: usize> FromDefaults for [T; M] {
    type Cdfs = [T::Cdfs; M];
    fn cdfs(&self) -> Self::Cdfs {
        std::array::from_fn(|i| self[i].cdfs())
    }
}

/// Every CDF the encoder codes with (AV1 `init_non_coeff_cdfs` and
/// `init_coeff_cdfs`, restricted to the syntax this encoder writes).
#[derive(Debug, Clone)]
pub struct CdfContext {
    /// `partition`, by size and neighbour context.
    pub partition: [Cdf<10>; 20],
    /// `skip`, by neighbour context.
    pub skip: [Cdf<2>; 3],
    /// `intra_frame_y_mode`, by above and left mode context.
    pub kf_y_mode: [[Cdf<13>; 5]; 5],
    /// `angle_delta_y`, by directional mode (zero delta for V/H).
    pub angle_delta: [Cdf<7>; 8],
    /// `y_mode` of intra blocks in inter frames, by size group.
    pub y_mode: [Cdf<13>; 4],
    /// `uv_mode`, by `CfL` allowed and luma mode.
    pub uv_mode: [[Cdf<14>; 13]; 2],
    /// `CfL` joint sign.
    pub cfl_sign: Cdf<8>,
    /// Nonzero `CfL` slope magnitudes, conditioned on both signs.
    pub cfl_alpha: [Cdf<16>; 6],
    /// `is_inter`, by neighbour context.
    pub intra_inter: [Cdf<2>; 4],
    /// `single_ref_p1` .. `single_ref_p6`, by neighbour context.
    pub single_ref: [[Cdf<2>; 6]; 3],
    /// `new_mv`, by `NewMvContext`.
    pub new_mv: [Cdf<2>; 6],
    /// `zero_mv`, by `ZeroMvContext`.
    pub zero_mv: [Cdf<2>; 2],
    /// `ref_mv`, by `RefMvContext`.
    pub ref_mv: [Cdf<2>; 6],
    /// `drl_mode`, by `DrlCtxStack` context.
    pub drl: [Cdf<2>; 3],
    /// `txfm_split` of inter transform trees, by `txfm_partition_context`.
    pub txfm_split: [Cdf<2>; 21],
    /// Intra `tx_depth`, by size category and neighbour context.
    pub tx_depth: [[Cdf<3>; 3]; 4],
    /// Motion-vector difference CDFs (`MvCtx` 0).
    pub mv: MvCdfs,
    /// Transform type and coefficient CDFs.
    pub coeff: CoeffCdfs,
}

impl CdfContext {
    /// The default CDFs of a frame whose `base_q_idx` selects coefficient
    /// set `q_ctx` (AV1 §7.20 `init_non_coeff_cdfs`, `init_coeff_cdfs`).
    #[must_use]
    pub fn new(q_ctx: usize) -> Self {
        Self {
            partition: PARTITION_CDF.cdfs(),
            skip: SKIP_CDF.cdfs(),
            kf_y_mode: KF_Y_MODE_CDF.cdfs(),
            angle_delta: ANGLE_DELTA_CDF.cdfs(),
            y_mode: Y_MODE_CDF.cdfs(),
            uv_mode: UV_MODE_CDF.cdfs(),
            cfl_sign: Cdf::new(CFL_SIGN_CDF),
            cfl_alpha: CFL_ALPHA_CDF.cdfs(),
            intra_inter: INTRA_INTER_CDF.cdfs(),
            single_ref: SINGLE_REF_CDF.cdfs(),
            new_mv: NEWMV_CDF.cdfs(),
            zero_mv: ZEROMV_CDF.cdfs(),
            ref_mv: REFMV_CDF.cdfs(),
            drl: DRL_CDF.cdfs(),
            txfm_split: TXFM_PARTITION_CDF.cdfs(),
            tx_depth: TX_SIZE_CDF.cdfs(),
            mv: MvCdfs::default(),
            coeff: CoeffCdfs::new(q_ctx),
        }
    }

    /// The context as a reference frame saves it at the end of its tile
    /// (`disable_frame_end_update_cdf = 0`, one tile so
    /// `context_update_tile_id = 0`): the final CDFs with every counter
    /// cleared (AV1 §7.20 `save_cdfs`; libaom `av1_reset_cdf_symbol_counters`
    /// after the frame-end update).
    #[must_use]
    pub fn saved(&self) -> Self {
        let mut saved = self.clone();
        saved.reset_counters();
        saved
    }
}

impl ResetCounters for CdfContext {
    fn reset_counters(&mut self) {
        self.partition.reset_counters();
        self.skip.reset_counters();
        self.kf_y_mode.reset_counters();
        self.angle_delta.reset_counters();
        self.y_mode.reset_counters();
        self.uv_mode.reset_counters();
        self.cfl_sign.reset_counters();
        self.cfl_alpha.reset_counters();
        self.intra_inter.reset_counters();
        self.single_ref.reset_counters();
        self.new_mv.reset_counters();
        self.zero_mv.reset_counters();
        self.ref_mv.reset_counters();
        self.drl.reset_counters();
        self.txfm_split.reset_counters();
        self.tx_depth.reset_counters();
        self.mv.reset_counters();
        self.coeff.reset_counters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probability_bits_tracks_log2() {
        for p in [1u32, 3, 100, 4096, 16384, 20000, 32767] {
            let exact = 15.0 - (p as f32).log2();
            let fast = probability_bits(p);
            assert!((exact - fast).abs() < 0.01, "p {p}: {exact} vs {fast}");
        }
    }

    #[test]
    fn adaptation_follows_libaom() {
        // libaom update_cdf on a 4-symbol CDF, coding symbol 2 with count 0:
        // rate = 3 + 0 + 0 + 2 = 5.
        let mut cdf = Cdf::new([24576u16, 16384, 8192, 0]);
        cdf.adapt(2, 4);
        assert_eq!(cdf.icdf, [24576 + 256, 16384 + 512, 8192 - 256, 0]);
    }

    #[test]
    fn repeated_symbol_becomes_cheap_and_counter_saturates() {
        let mut cdf = Cdf::new([16384u16, 0]);
        let before = cdf.bits(1);
        for _ in 0..100 {
            cdf.adapt(1, 2);
        }
        assert!(cdf.bits(1) < before / 4.0);
        assert_eq!(cdf.count, COUNT_MAX);
        cdf.reset_counters();
        assert_eq!(cdf.count, 0);
    }
}
