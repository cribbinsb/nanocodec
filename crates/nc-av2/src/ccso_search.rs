//! The encoder's CCSO choice ([`crate::ccso`]): per plane, a short ladder
//! of candidate filters, the offsets of each class, and each unit's flag,
//! all from one pass of statistics over the CDEF-filtered reconstruction
//! (SAO-style, as SVT-AV1 and libaom derive CCSO's offsets from class sums
//! at their fast speeds; AVM's full search (`av2/encoder/pickccso.c`)
//! refilters the picture for every candidate).
//!
//! For each candidate classification the pass adds up, per unit and class,
//! the count of samples and the sum of their errors (source minus
//! reconstruction). Adding offset `v` to a class of `n` samples with error
//! sum `S` changes its squared error by `n·v² − 2·v·S`, so the best code of
//! each class, the gain of each unit and the frame's rate-distortion cost
//! follow from the sums alone. Offsets are derived from every unit, units
//! whose gain does not pay for itself are switched off, and the offsets are
//! derived again from the units left on.
//!
//! The candidate order and the controls ([`SearchControls`]) follow
//! SVT-AV2's fast CCSO search (BSD-3-Clause-Clear, Alliance for Open Media;
//! `THIRD_PARTY.md`: `svt_aom_set_ccso_ctrls` level 5 and
//! `avm_compat/av2/encoder/pickccso.c`, `Docs/Appendix-CCSO.md` §3),
//! reimplemented:
//! - band-only filters first (`ccso_bo_only`: the offset depends only on
//!   the co-located deblocked luma sample's band), their statistics gathered
//!   once at the finest band count (64) and summed into the coarser counts,
//!   which is exact because a coarser band is a union of adjacent finer
//!   ones (`reuse_bo_class_stats`);
//! - then edge classifiers (one band; vertical or horizontal pair, edge
//!   threshold 16 or 8), SVT's first ones first;
//! - at most `max_candidates` fits per plane (`max_band_candidates`);
//! - the band ladder stops at the first band count that does not lower the
//!   cost (`early_termination`);
//! - chroma first, and luma only when a chroma plane took a filter
//!   (`luma_bypass`): CCSO's gain is mostly chroma's (docs/handoff/av2.md,
//!   "In-loop luma filters");
//! - statistics may be gathered on every n-th row only (`row_period`, as
//!   CDEF's search samples its rows), their distortion scaled up by n
//!   against the full picture's syntax bits; the per-sample edge
//!   classification is the search's whole cost;
//! - frames may skip the search (`av2.ccso_search`, so `nonbase.` can turn
//!   it off on the upper temporal layers, SVT's `skip_top_layers`): the
//!   caller then codes no CCSO.
//!
//! SVT's reuse of a reference frame's filters (`reuse_ccso`) is not taken:
//! it needs the reuse syntax, outside our coded subset.
//!
//! This search is codec-specific, not the engine's shared SAO decision
//! (`nc_encoder::sao`): CCSO classifies a plane by the *luma* around each
//! sample (cross-component, up to 64 bands or 3×3 edge classes per frame
//! and plane) and codes offsets from a fixed scaled table per frame, where
//! HEVC/VVC SAO classify a plane by its own samples per CTB, four bands or
//! four edge categories, with its own offset syntax.

use nc_common::{Picture, PlaneIndex, SourceFetch};
use nc_dsp::Dsp;
use nc_dsp::av2_dec::ccso;

use crate::ccso::{
    CcsoParams, CcsoSource, MAX_BAND_LOG2, PlaneFilter, UNIT, UnitFlags, neighbour_pair,
};

/// How much of the search runs (see the module doc).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SearchControls {
    /// Try the band-only ladder (1 to 64 bands).
    pub band_only: bool,
    /// Edge classifiers tried after it, from [`EDGE_CANDIDATES`].
    pub edge_classifiers: usize,
    /// Fits per plane at most.
    pub max_candidates: usize,
    /// Stop the band ladder at the first band count without a gain.
    pub early_exit: bool,
    /// Search luma only when a chroma plane took a filter.
    pub luma_after_chroma: bool,
    /// Gather statistics on every n-th row of each unit (1: every row).
    pub row_period: usize,
}

/// The edge classifiers, SVT's order first (`ext_filter_support` outer,
/// `quant_idx` inner): (`quant`, `support`) at scale 0, one band. Quant 0
/// is threshold 16, quant 1 threshold 8; support 0 the vertical pair, 1 the
/// horizontal. Scale 0 keeps offsets small (±1, ±3, ±7, −10) for 8-bit
/// video.
const EDGE_CANDIDATES: [(u8, u8); 4] = [(0, 0), (1, 0), (0, 1), (1, 1)];
/// The `quant` of each nibble of a pair's class byte, in
/// [`EDGE_CANDIDATES`]' order within a support.
const EDGE_THRESHOLDS: [u8; 2] = [0, 1];
/// Values of a pair's class byte: two 4-bit pair classes.
const JOINT_CLASSES: usize = 256;
/// Largest number of edge classifiers.
pub(crate) const MAX_EDGE_CLASSIFIERS: usize = EDGE_CANDIDATES.len();
/// Edge classes per sample: 3×3 (three levels per neighbour, one band).
const EDGE_CLASSES: usize = 9;
/// Bands of the band-only statistics: the finest band count.
const FINE_BANDS: usize = 1 << MAX_BAND_LOG2;
/// Right shift of an 8-bit luma sample to its fine band.
const FINE_BAND_SHIFT: u32 = 8 - MAX_BAND_LOG2 as u32;
/// Offset codes by value order, so the search tries each value once.
const CODES: u8 = 8;
/// Rounds of offset derivation and unit decisions.
const ROUNDS: usize = 2;
/// Approximate bits of a unit flag, either value.
const FLAG_BITS: f64 = 1.0;
/// Bits of a plane's filter syntax before its offsets: enable, reuse
/// flags, `ccso_bo_only`, `scale_idx`, `quant_idx`, `ext_filter_support`,
/// `edge_clf`, `max_band_log2`.
const FILTER_HEADER_BITS: f64 = 14.0;
/// Bits of a band-only plane's syntax before its offsets: enable, reuse
/// flags, `ccso_bo_only`, `scale_idx`, `max_band_log2`.
const BAND_ONLY_HEADER_BITS: f64 = 9.0;
/// Planes in search order: chroma first, so luma can follow its outcome.
const SEARCH_ORDER: [PlaneIndex; 3] = [PlaneIndex::V, PlaneIndex::U, PlaneIndex::Y];

/// A class's sample count and error sum in one unit.
#[derive(Debug, Clone, Copy, Default)]
struct ClassSum {
    count: i64,
    error: i64,
}

impl ClassSum {
    /// Change of squared error when `value` is added to every sample.
    fn delta(self, value: i64) -> i64 {
        self.count * value * value - 2 * value * self.error
    }

    fn add(self, other: Self) -> Self {
        Self {
            count: self.count + other.count,
            error: self.error + other.error,
        }
    }
}

/// Per unit, the class sums of one classification: `classes` sums per
/// unit, in a filter's entry order ([`PlaneFilter::entry`]).
struct UnitSums {
    classes: usize,
    sums: Vec<ClassSum>,
}

impl UnitSums {
    fn new(units: usize, classes: usize) -> Self {
        Self {
            classes,
            sums: vec![ClassSum::default(); units * classes],
        }
    }

    fn units(&self) -> impl Iterator<Item = &[ClassSum]> {
        self.sums.chunks_exact(self.classes)
    }

    fn unit_mut(&mut self, unit: usize) -> &mut [ClassSum] {
        &mut self.sums[unit * self.classes..(unit + 1) * self.classes]
    }

    fn len(&self) -> usize {
        self.sums.len() / self.classes
    }

    /// These fine band sums merged into `1 << band_log2` bands.
    fn coarsened(&self, band_log2: u8) -> Self {
        let bands = 1 << band_log2;
        let merged = self.classes / bands;
        let mut coarse = Self::new(self.len(), bands);
        for (unit, fine) in self.units().enumerate() {
            for (band, sum) in coarse.unit_mut(unit).iter_mut().enumerate() {
                *sum = fine[band * merged..(band + 1) * merged]
                    .iter()
                    .fold(ClassSum::default(), |acc, &s| acc.add(s));
            }
        }
        coarse
    }
}

/// One plane's statistics: the fine band sums and each edge classifier's.
struct PlaneStats {
    bands: Option<UnitSums>,
    edges: Vec<UnitSums>,
}

/// Choose the frame's CCSO from the CDEF-filtered `recon` (classified on
/// `deblocked`) and `source`, setting `flags`: each plane keeps the
/// candidate of least rate-distortion cost (`lambda` per bit, squared error
/// in luma units: chroma's weighed by `chroma_weight`), or none when no
/// candidate pays for its syntax.
pub(crate) fn choose(
    source: &mut SourceFetch<'_>,
    recon: &Picture,
    deblocked: &CcsoSource,
    flags: &mut UnitFlags,
    (lambda, chroma_weight): (f64, f64),
    (controls, dsp): (SearchControls, &Dsp),
) -> CcsoParams {
    let mut planes = [None; 3];
    for plane in SEARCH_ORDER {
        let chroma_on =
            planes[PlaneIndex::U as usize].is_some() || planes[PlaneIndex::V as usize].is_some();
        if plane == PlaneIndex::Y && controls.luma_after_chroma && !chroma_on {
            continue;
        }
        let weight = if plane == PlaneIndex::Y {
            1.0
        } else {
            chroma_weight
        };
        let stats = class_sums((source, recon, deblocked), plane, flags, controls, dsp);
        // Sampled rows stand for `row_period` rows each: the same bits
        // weigh `row_period` times more against their distortion.
        let plane_lambda = lambda / weight / controls.row_period as f64;
        if let Some(fit) = search_plane(&stats, plane_lambda, controls) {
            for (unit, &(x, y)) in flags.positions().iter().enumerate() {
                flags.set(plane, x, y, fit.units[unit]);
            }
            planes[plane as usize] = Some(fit.filter);
        }
    }
    CcsoParams::new(planes).expect("searched filters within syntax range")
}

/// The best candidate of one plane that pays for its syntax, if any.
fn search_plane(stats: &PlaneStats, lambda: f64, controls: SearchControls) -> Option<Fit> {
    let mut best: Option<Fit> = None;
    let mut fits = 0;
    if let Some(fine) = &stats.bands {
        for band_log2 in 0..=MAX_BAND_LOG2 {
            if fits == controls.max_candidates {
                break;
            }
            fits += 1;
            let filter = PlaneFilter::zero(true, 0, 0, 0, false, band_log2);
            let fit = fit(filter, &fine.coarsened(band_log2), lambda);
            let improves = best.as_ref().is_none_or(|best| fit.cost < best.cost);
            if improves {
                best = Some(fit);
            } else if controls.early_exit {
                break;
            }
        }
    }
    for (&(quant, support), sums) in EDGE_CANDIDATES.iter().zip(&stats.edges) {
        if fits == controls.max_candidates {
            break;
        }
        fits += 1;
        let fit = fit(
            PlaneFilter::zero(false, 0, quant, support, false, 0),
            sums,
            lambda,
        );
        if best.as_ref().is_none_or(|best| fit.cost < best.cost) {
            best = Some(fit);
        }
    }
    best.filter(|fit| fit.cost < 0.0)
}

/// One candidate's best filter for a plane, its unit flags and its cost
/// against leaving the plane unfiltered (squared error plus λ·bits, in the
/// plane's own error units).
struct Fit {
    filter: PlaneFilter,
    units: Vec<bool>,
    cost: f64,
}

/// Fit the offsets and unit flags of `filter`'s classification to `sums`.
fn fit(mut filter: PlaneFilter, sums: &UnitSums, lambda: f64) -> Fit {
    let mut units = vec![true; sums.len()];
    for _ in 0..ROUNDS {
        for class in 0..sums.classes {
            let total = sums
                .units()
                .zip(&units)
                .filter(|&(_, &on)| on)
                .fold(ClassSum::default(), |acc, (unit, _)| acc.add(unit[class]));
            let code = (0..CODES)
                .min_by(|&a, &b| {
                    let cost = |code: u8| {
                        total.delta(i64::from(filter.offset_value(code))) as f64
                            + lambda * f64::from(code_bits(code))
                    };
                    cost(a).total_cmp(&cost(b))
                })
                .expect("codes exist");
            filter.set_offset(class, code);
        }
        for (on, unit) in units.iter_mut().zip(sums.units()) {
            *on = unit_delta(&filter, unit) < 0;
        }
    }
    let distortion: i64 = sums
        .units()
        .zip(&units)
        .filter(|&(_, &on)| on)
        .map(|(unit, _)| unit_delta(&filter, unit))
        .sum();
    let offset_bits: u32 = (0..sums.classes)
        .map(|class| code_bits(filter.offset(class)))
        .sum();
    let header_bits = if filter.band_only {
        BAND_ONLY_HEADER_BITS
    } else {
        FILTER_HEADER_BITS
    };
    let bits = header_bits + f64::from(offset_bits) + FLAG_BITS * sums.len() as f64;
    Fit {
        filter,
        units,
        cost: distortion as f64 + lambda * bits,
    }
}

/// Squared-error change of one unit under `filter`.
fn unit_delta(filter: &PlaneFilter, unit: &[ClassSum]) -> i64 {
    unit.iter()
        .enumerate()
        .map(|(class, sum)| sum.delta(i64::from(filter.offset_value(filter.offset(class)))))
        .sum()
}

/// Bits of an offset code's unary syntax.
fn code_bits(code: u8) -> u32 {
    u32::from(code) + u32::from(code < CODES - 1)
}

/// Accumulate, in one pass over the plane, the fine band sums (with
/// `controls.band_only`) and the first `controls.edge_classifiers` edge
/// classifiers' sums, on every `controls.row_period`-th row of each unit.
/// Each row's edge classes come from the shared SIMD classifier
/// (`nc_dsp::av2_dec::ccso::search_classes`), both thresholds of a
/// neighbour pair in one byte, which indexes a joint histogram; the two
/// classifiers' own histograms are its marginals, taken once per unit.
#[inline(never)]
fn class_sums(
    (source, recon, deblocked): (&mut SourceFetch<'_>, &Picture, &CcsoSource),
    plane: PlaneIndex,
    flags: &UnitFlags,
    controls: SearchControls,
    dsp: &Dsp,
) -> PlaneStats {
    let positions = flags.positions();
    let edge_count = controls.edge_classifiers.min(MAX_EDGE_CLASSIFIERS);
    let mut stats = PlaneStats {
        bands: controls
            .band_only
            .then(|| UnitSums::new(positions.len(), FINE_BANDS)),
        edges: (0..edge_count)
            .map(|_| UnitSums::new(positions.len(), EDGE_CLASSES))
            .collect(),
    };
    let chroma = plane != PlaneIndex::Y;
    let kernel = if chroma {
        row_kernel::<2>(controls.band_only, edge_count)
    } else {
        row_kernel::<1>(controls.band_only, edge_count)
    };
    let Some(row_kernel) = kernel else {
        return stats;
    };
    let pairs = usize::from(edge_count > 0) + usize::from(edge_count > 2);
    let thresholds = EDGE_THRESHOLDS
        .map(|quant| PlaneFilter::zero(false, 0, quant, 0, false, 0).threshold() as u8);
    let shift = usize::from(chroma);
    let unit_width = UNIT >> shift;
    let recon = recon.plane(plane).view();
    let coded = plane.size_in(source.coded_size());
    let width = coded.0.min(recon.width());
    let height = coded.1.min(recon.height());
    let mut classes = [[0_u8; UNIT]; 2];
    for (unit, &(luma_x, luma_y)) in positions.iter().enumerate() {
        let x = luma_x >> shift;
        let y = luma_y >> shift;
        let right = (x + unit_width).min(width);
        let bottom = (y + unit_width).min(height);
        if x >= right {
            continue;
        }
        let area = source.fetch_plane(
            plane,
            x << shift..right << shift,
            y << shift..bottom << shift,
        );
        let mut bins = UnitBins::default();
        // A unit past the input's edge reads its source in up to three
        // parts (the replicated border is not one piece of memory).
        for part in area.parts(x..right, y..bottom).as_slice() {
            let (columns, rows) = (part.view.width(), part.view.height());
            let luma_len = columns << shift;
            let lx = (part.x << shift) as isize;
            // Sampled rows are counted from the unit's top, so a unit read
            // in parts samples the same rows as one read whole.
            let skipped = part.y - y;
            let first = part.y + skipped.next_multiple_of(controls.row_period) - skipped;
            for row in (first..part.y + rows).step_by(controls.row_period) {
                let ly = (row << shift) as isize;
                let span = |(dx, dy)| deblocked.span(lx + dx, ly + dy, luma_len);
                let centre = span((0, 0));
                for (support, classes) in classes.iter_mut().enumerate().take(pairs) {
                    let [a, b] = neighbour_pair(support as u8).map(span);
                    ccso::search_classes(
                        dsp,
                        &mut classes[..columns],
                        [centre, a, b],
                        thresholds,
                        chroma,
                    );
                }
                let samples = RowSamples {
                    centre,
                    classes: [&classes[0][..columns], &classes[1][..columns]],
                    original: part.view.row(row - part.y),
                    rebuilt: &recon.row(row)[part.x..part.x + columns],
                };
                row_kernel(&samples, &mut bins);
            }
        }
        if let Some(bands) = stats.bands.as_mut() {
            unpack(&bins.bands, bands.unit_mut(unit));
        }
        for (pair, edges) in stats.edges.chunks_mut(2).enumerate() {
            let marginals = bins.marginals(pair);
            for (edges, bins) in edges.iter_mut().zip(&marginals) {
                unpack(&bins[..EDGE_CLASSES], edges.unit_mut(unit));
            }
        }
    }
    stats
}

/// One unit's bins of `count << 32 | Σ(error + 255)`: a unit has at most
/// 65,536 samples with biased errors in 0..=510, so the error sum cannot
/// carry into the count. Each neighbour pair's bins are joint over its two
/// thresholds' classes, indexed by the classifier's byte.
struct UnitBins {
    bands: [u64; FINE_BANDS],
    pairs: [[u64; JOINT_CLASSES]; 2],
}

impl Default for UnitBins {
    fn default() -> Self {
        Self {
            bands: [0; FINE_BANDS],
            pairs: [[0; JOINT_CLASSES]; 2],
        }
    }
}

impl UnitBins {
    /// The two classifiers of neighbour pair `pair`: each threshold's bins
    /// (low nibble: `EDGE_THRESHOLDS[0]`, high: `EDGE_THRESHOLDS[1]`).
    fn marginals(&self, pair: usize) -> [[u64; 16]; 2] {
        let mut marginals = [[0; 16]; 2];
        for (joint, &bin) in self.pairs[pair].iter().enumerate() {
            marginals[0][joint & 15] += bin;
            marginals[1][joint >> 4] += bin;
        }
        marginals
    }
}

/// One row of a plane, the co-located deblocked luma and each neighbour
/// pair's classes.
struct RowSamples<'a> {
    centre: &'a [u8],
    classes: [&'a [u8]; 2],
    original: &'a [u8],
    rebuilt: &'a [u8],
}

/// A row accumulator ([`accumulate_row`]).
type RowKernel = fn(&RowSamples<'_>, &mut UnitBins);

/// The accumulator of a search shape for planes of `STEP` luma samples per
/// sample, or none when the shape gathers nothing.
fn row_kernel<const STEP: usize>(band_only: bool, edge_count: usize) -> Option<RowKernel> {
    Some(match (band_only, edge_count) {
        (false, 0) => return None,
        (true, 0) => accumulate_row::<STEP, true, false, false>,
        (false, 1..=2) => accumulate_row::<STEP, false, true, false>,
        (true, 1..=2) => accumulate_row::<STEP, true, true, false>,
        (false, _) => accumulate_row::<STEP, false, true, true>,
        (true, _) => accumulate_row::<STEP, true, true, true>,
    })
}

/// Add one row to `bins`: the fine bands with `BANDS`, the vertical pair's
/// joint classes with `VERTICAL`, the horizontal pair's with `HORIZONTAL`;
/// `STEP` luma samples per plane sample. Monomorphised, so each search
/// shape runs a loop without per-sample branches.
fn accumulate_row<
    const STEP: usize,
    const BANDS: bool,
    const VERTICAL: bool,
    const HORIZONTAL: bool,
>(
    row: &RowSamples<'_>,
    bins: &mut UnitBins,
) {
    // One zipped walk: no per-sample bounds checks.
    let centre = row.centre.as_chunks::<STEP>().0.iter().map(|pair| pair[0]);
    let [vertical, horizontal] = row.classes;
    let samples = row.original.iter().zip(row.rebuilt).zip(centre);
    for (((&source, &recon), luma), (&vertical, &horizontal)) in
        samples.zip(vertical.iter().zip(horizontal))
    {
        let update = (1_u64 << 32) | u64::from(u16::from(source) + 255 - u16::from(recon));
        if BANDS {
            bins.bands[usize::from(luma) >> FINE_BAND_SHIFT] += update;
        }
        if VERTICAL {
            bins.pairs[0][usize::from(vertical)] += update;
        }
        if HORIZONTAL {
            bins.pairs[1][usize::from(horizontal)] += update;
        }
    }
}

/// Unpack bins of `count << 32 | Σ(error + 255)` into class sums.
fn unpack(bins: &[u64], sums: &mut [ClassSum]) {
    for (sum, &packed) in sums.iter_mut().zip(bins) {
        let count = (packed >> 32) as i64;
        *sum = ClassSum {
            count,
            error: i64::from(packed as u32) - 255 * count,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sums_of(units: &[&[(i64, i64)]]) -> UnitSums {
        let classes = units[0].len();
        let mut sums = UnitSums::new(units.len(), classes);
        for (unit, values) in units.iter().enumerate() {
            for (sum, &(count, error)) in sums.unit_mut(unit).iter_mut().zip(*values) {
                *sum = ClassSum { count, error };
            }
        }
        sums
    }

    #[test]
    fn coarser_bands_sum_adjacent_fine_bands() {
        let fine: Vec<(i64, i64)> = (0..FINE_BANDS as i64).map(|b| (b + 1, 2 * b - 7)).collect();
        let sums = sums_of(&[&fine]);
        for band_log2 in 0..=MAX_BAND_LOG2 {
            let coarse = sums.coarsened(band_log2);
            let merged = FINE_BANDS >> band_log2;
            for (band, sum) in coarse.units().next().unwrap().iter().enumerate() {
                let expected = fine[band * merged..(band + 1) * merged]
                    .iter()
                    .fold((0, 0), |(n, e), &(count, error)| (n + count, e + error));
                assert_eq!((sum.count, sum.error), expected, "band_log2 {band_log2}");
            }
        }
    }

    #[test]
    fn fit_takes_the_offset_that_pays_and_drops_units_that_do_not() {
        // Unit 0: 1,000 samples one band short by 3 each; unit 1: one sample.
        let sums = sums_of(&[&[(1000, 3000), (0, 0)], &[(1, -1), (0, 0)]]);
        let fit = fit(PlaneFilter::zero(true, 0, 0, 0, false, 1), &sums, 1.0);
        assert_eq!(fit.filter.offset_value(fit.filter.offset(0)), 3);
        assert_eq!(fit.units, [true, false]);
        assert!(fit.cost < 0.0);
    }

    #[test]
    fn band_ladder_stops_at_the_first_band_count_without_gain() {
        let fine: Vec<(i64, i64)> = (0..FINE_BANDS).map(|_| (100, 300)).collect();
        let stats = PlaneStats {
            bands: Some(sums_of(&[&fine])),
            edges: Vec::new(),
        };
        let controls = SearchControls {
            band_only: true,
            edge_classifiers: 0,
            max_candidates: 8,
            early_exit: true,
            luma_after_chroma: true,
            row_period: 1,
        };
        // Every band wants the same offset, so one band is cheapest.
        let fit = search_plane(&stats, 10.0, controls).expect("pays");
        assert!(fit.filter.band_only);
        assert_eq!(fit.filter.band_log2, 0);
    }
}
