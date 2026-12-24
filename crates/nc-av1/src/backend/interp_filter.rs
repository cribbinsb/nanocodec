//! Switchable interpolation filters (`av1.interp_switchable`): inter frames
//! whose header sets `is_filter_switchable` (AV1 §5.9.10) code each inter
//! block's `interp_filter` (§5.11.30; one filter for both directions, the
//! sequence's `enable_dual_filter` is 0).
//!
//! A single-reference block's filter is chosen by the engine's shared
//! search ([`nc_encoder::InterpFilterSearch`], which VP9 and AV2 use too):
//! regular first, then the candidates `av1.interp_switchable` names, by luma
//! error plus λ x symbol bits, gated by `gate.interp_search_max_gain`.
//! Compound blocks keep regular (their symbol is still coded). The winner's
//! luma prediction goes to the exact-luma cache, so coding the block does
//! not filter it again.

use nc_common::{Picture, PlaneIndex, PlaneView, PlaneViewMut, Source};
use nc_dsp::BlockSize;
use nc_dsp::mc::av1::filter::Av1Filter;
use nc_encoder::{Block, CodecBackend, InterpFilterSearch, cheapest_filter_symbol};

use super::Av1Backend;
use super::prediction::CachedLuma;
use super::prediction::Prediction;
use crate::inter;
use crate::modeinfo::{Av1Mv, InterRefs, ModeInfo};

/// `interp_filter` symbols (`INTERP_FILTERS`: regular, smooth, sharp).
const FILTER_SYMBOLS: usize = 3;
/// The context's "no usable neighbour filter" type (§8.3.2).
const NO_FILTER_TYPE: usize = 3;
/// Context offset of a compound block (`RefFrame[1] > INTRA_FRAME`).
const COMPOUND_CONTEXT_OFFSET: usize = 4;
/// Smallest block side (samples) whose `GLOBALMV` codes no filter
/// (`needs_interp_filter`: the identity global model is not translational).
const GLOBAL_NO_FILTER_MIN_SIDE: usize = 8;
/// Vector components are in 1/8 luma samples: whole-sample in luma at a
/// multiple of 8, in 4:2:0 chroma (half the density) at a multiple of 16.
const LUMA_WHOLE_SAMPLE: i16 = 8;
const CHROMA_WHOLE_SAMPLE: i16 = 16;

/// The filters a switchable block tries besides regular, by
/// `av1.interp_switchable` 1 to 3 (as `av2.interp_switchable`).
fn candidates(setting: u8) -> &'static [Av1Filter] {
    match setting {
        1 => &[Av1Filter::Smooth],
        2 => &[Av1Filter::Smooth, Av1Filter::Sharp],
        _ => &[Av1Filter::Sharp],
    }
}

/// The `interp_filter` symbol of `filter`.
fn symbol(filter: Av1Filter) -> u8 {
    filter as u8
}

impl Av1Backend {
    /// This frame's switchable filters: on an inter frame with
    /// `av1.interp_switchable` on, the candidates its blocks search besides
    /// regular; with random decisions, by chance (blocks then pick at random).
    pub(super) fn frame_switchable_filters(&mut self) -> Option<&'static [Av1Filter]> {
        if self.kind != crate::obu::FrameKind::Inter {
            return None;
        }
        match self.random.as_mut() {
            Some(random) => random.filter_switchable().then_some(&[][..]),
            None => match self.params.interp_switchable.round() as u8 {
                0 => None,
                setting => Some(candidates(setting)),
            },
        }
    }

    /// The filter of a single-reference block predicted from `reference`
    /// at `mv` (regular unless the frame switches filters).
    pub(super) fn choose_interp_filter(
        &mut self,
        block: &Block,
        reference: &Picture,
        mv: Av1Mv,
        source: &Source<'_>,
    ) -> Av1Filter {
        let Some(candidates) = self.switchable_filters else {
            return Av1Filter::Regular;
        };
        // Scaled references predict through §7.11.3.3's positions, where a
        // whole-sample vector is not a copy.
        let scaled = self.held_reference().is_some();
        if let Some(random) = self.random.as_mut() {
            // A zero vector from 8x8 up may be coded as GLOBALMV, which codes
            // no filter and predicts with regular (`needs_interp_filter`,
            // §5.11.23): from a scaled reference the filter changes that
            // prediction, so the block must predict with regular too.
            if scaled && mv == Av1Mv::ZERO && block.size() >= GLOBAL_NO_FILTER_MIN_SIDE {
                return Av1Filter::Regular;
            }
            return random.interp_filter();
        }
        if scaled {
            return Av1Filter::Regular;
        }
        let bits = self.filter_symbol_bits(block, false);
        let whole = |step: i16| mv.row % step == 0 && mv.col % step == 0;
        if whole(CHROMA_WHOLE_SAMPLE) {
            // Every plane copies whatever the filter: the cheapest symbol.
            return Av1Filter::ALL[cheapest_filter_symbol(&bits)];
        }
        if whole(LUMA_WHOLE_SAMPLE) {
            // Only chroma could differ: not worth a search.
            return Av1Filter::Regular;
        }
        if self.still_skipped == Some((block.x, block.y)) {
            // An armed skip's reconstruction is the engine's skip test's
            // prediction, made with the regular filter
            // (`CodecBackend::predict_at`).
            return Av1Filter::Regular;
        }
        self.search_filter(block, (reference, mv), source, &bits, candidates)
    }

    /// The shared search over the configured candidates; leaves a
    /// non-regular winner's luma in the exact-luma cache.
    fn search_filter(
        &mut self,
        block: &Block,
        (reference, mv): (&Picture, Av1Mv),
        source: &Source<'_>,
        bits: &[f32; FILTER_SYMBOLS],
        candidates: &[Av1Filter],
    ) -> Av1Filter {
        let n = block.size();
        let size = BlockSize::new(n, n).expect("AV1 blocks are kernel sizes");
        let src = source.plane(PlaneIndex::Y).block(block.x, block.y, n, n);
        let lambda = f64::from(self.lambda());
        let regular = Prediction::Inter {
            reference,
            mv,
            filter: Av1Filter::Regular,
        };
        let regular_stats = if let Some(stats) = self.cached_luma_stats(block, &regular) {
            stats
        } else {
            let trial = &mut self.scratch.filter_trial[..n * n];
            predict_luma(&self.dsp, reference, block, mv, Av1Filter::Regular, trial);
            let pred = PlaneView::new(trial, n, n, n).expect("prediction block");
            self.dsp.variance(size, &src, &pred)
        };
        let regular_rate = lambda * f64::from(bits[0]);
        let regular_sse = f64::from(regular_stats.sse);
        let mut search = InterpFilterSearch::new(
            Av1Filter::Regular,
            regular_sse + regular_rate,
            regular_sse,
            f64::from(self.gates.interp_search_max_gain),
        );
        let mut best_stats = regular_stats;
        for &candidate in candidates {
            let rate = lambda * f64::from(bits[usize::from(symbol(candidate))]);
            if !search.worth_trying(rate - regular_rate) {
                continue;
            }
            let trial = &mut self.scratch.filter_trial[..n * n];
            predict_luma(&self.dsp, reference, block, mv, candidate, trial);
            let pred = PlaneView::new(trial, n, n, n).expect("prediction block");
            let stats = self.dsp.variance(size, &src, &pred);
            if search.offer(candidate, f64::from(stats.sse) + rate) {
                best_stats = stats;
                std::mem::swap(
                    &mut self.scratch.filter_trial,
                    &mut self.scratch.filter_best,
                );
            }
        }
        let best = search.best();
        if best != Av1Filter::Regular {
            self.scratch.luma_prediction[..n * n]
                .copy_from_slice(&self.scratch.filter_best[..n * n]);
            self.scratch.cached_pair = None;
            self.scratch.cached_luma = Some(CachedLuma {
                block: *block,
                mv,
                filter: inter::kernel(best),
                secondary_ref: self.is_secondary(),
                stats: best_stats,
            });
        }
        best
    }

    /// The bits of each `interp_filter` symbol for `block` at the current
    /// probabilities.
    fn filter_symbol_bits(&self, block: &Block, compound: bool) -> [f32; FILTER_SYMBOLS] {
        let cdf = &self.cdfs.interp_filter[self.filter_context(block, compound)];
        std::array::from_fn(|s| cdf.bits(s))
    }

    /// The `interp_filter[0]` context (§8.3.2): the above and left blocks'
    /// filters where they use this block's first reference, and whether the
    /// block is compound.
    fn filter_context(&self, block: &Block, compound: bool) -> usize {
        let first_is_last2 = !compound && self.is_secondary();
        let kind = |cell: Option<ModeInfo>| {
            let uses_first = |cell: &ModeInfo| match cell.refs() {
                Some(InterRefs::Last) => !first_is_last2,
                Some(InterRefs::Last2) => first_is_last2,
                Some(InterRefs::LastLast2) => true,
                None => false,
            };
            cell.filter(uses_first)
                .map_or(NO_FILTER_TYPE, |cell| usize::from(cell.filter))
        };
        let (above, left) = self.neighbours(block);
        let (above, left) = (kind(above), kind(left));
        let neighbours = if left == above || above == NO_FILTER_TYPE {
            left
        } else if left == NO_FILTER_TYPE {
            above
        } else {
            NO_FILTER_TYPE
        };
        usize::from(compound) * COMPOUND_CONTEXT_OFFSET + neighbours
    }

    /// Code `block`'s `interp_filter` in a switchable frame (after its mode
    /// and vectors, §5.11.23) and record it in `info`. `global` is true for
    /// `GLOBALMV` / `GLOBAL_GLOBALMV`, which code none from 8x8 up and
    /// predict with regular.
    pub(super) fn write_interp_filter(
        &mut self,
        block: &Block,
        filter: Av1Filter,
        compound: bool,
        global: bool,
        info: &mut ModeInfo,
    ) {
        if self.switchable_filters.is_none() {
            return;
        }
        if global && block.size() >= GLOBAL_NO_FILTER_MIN_SIDE {
            // Regular is what the block predicted with: a zero vector
            // predicts alike with every filter from an unscaled reference,
            // and keeps regular from a scaled one (`choose_interp_filter`).
            info.filter = symbol(Av1Filter::Regular);
            return;
        }
        let ctx = self.filter_context(block, compound);
        self.writer.write_symbol(
            usize::from(symbol(filter)),
            &mut self.cdfs.interp_filter[ctx],
            FILTER_SYMBOLS,
        );
        info.filter = symbol(filter);
    }
}

/// `block`'s luma predicted from `reference` at `mv` with `filter` into
/// `out` (row-major, `n x n`).
fn predict_luma(
    dsp: &nc_dsp::Dsp,
    reference: &Picture,
    block: &Block,
    mv: Av1Mv,
    filter: Av1Filter,
    out: &mut [u8],
) {
    let n = block.size();
    let mut dst = PlaneViewMut::new(out, n, n, n).expect("buffer covers the block");
    inter::predict(
        dsp,
        reference.plane(PlaneIndex::Y),
        block.x,
        block.y,
        n,
        mv,
        false,
        filter,
        &mut dst,
    );
}
