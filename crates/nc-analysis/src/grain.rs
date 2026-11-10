//! Film grain noise model: the stochastic texture a coded picture lost,
//! described as an auto-regressive (AR) filter and a strength per
//! intensity, for codecs whose decoders re-synthesize grain (AV1 §7.18.3,
//! AV2, the VVC film grain characteristics SEI).
//!
//! The noise is the difference between the source and a grain-free version
//! of it. Here that version is the encoder's own reconstruction: what the
//! decoder shows before grain is added, so the model describes exactly the
//! texture that coding smoothed away (foliage, water spray, sensor noise)
//! and nothing the coded picture still has. Only blocks the reconstruction
//! left smooth are measured: there the difference is texture the quantiser
//! removed, while across edges it is mostly structured coding error
//! (ringing, displaced edges) that grain cannot stand in for. Each block's
//! mean difference is removed too: a DC error is not grain.
//!
//! The model follows the design of libaom's noise model
//! (`aom_dsp/noise_model.c`, BSD-2-Clause, see `THIRD_PARTY.md`): an AR fit
//! of the noise on flat blocks, chroma with one more term on the co-located
//! luma noise, and a noise strength per intensity bin (chroma strength as a
//! function of luma, as libaom's). It departs where real time needs it: the
//! AR filter solves Yule-Walker equations built from the noise's
//! autocorrelation (one dot product per offset, no per-sample matrix
//! update), and the grain-free picture is the reconstruction rather than a
//! Wiener-denoised source.

use nc_common::{Picture, PlaneIndex, PlaneView};

/// Largest AR lag (AV1 `ar_coeff_lag` is 0 to 3).
pub const MAX_LAG: usize = 3;

/// Luma intensity bins of the strength function, over 8-bit samples.
pub const INTENSITY_BINS: usize = 8;

/// 8-bit levels per intensity bin.
pub const BIN_WIDTH: usize = 256 / INTENSITY_BINS;

/// Side of the luma analysis block (chroma: half).
const BLOCK: usize = 16;

/// Fewer measured blocks than this in a bin and the bin's strength is not
/// trusted.
const MIN_BIN_BLOCKS: f64 = 4.0;

/// Fewer measured luma samples than this and the frame has no model
/// (four 16x16 blocks).
const MIN_SAMPLES: f64 = 1024.0;

/// Ridge added to the Yule-Walker diagonal, relative to the variance: keeps
/// the solve stable on nearly white or nearly degenerate noise.
const RIDGE: f64 = 1e-4;

/// The AR neighbourhood of lag `lag`: every (row, column) offset above and
/// left of a sample, rows top to bottom and columns left to right (the
/// coefficient order of AV1 `ar_coeffs_*`, §7.18.3.3).
pub fn ar_offsets(lag: usize) -> impl Iterator<Item = (isize, isize)> {
    let lag = lag as isize;
    (-lag..=0)
        .flat_map(move |dr| (-lag..=lag).map(move |dc| (dr, dc)))
        .take_while(|&(dr, dc)| !(dr == 0 && dc == 0))
}

/// A fitted noise model.
#[derive(Debug, Clone, PartialEq)]
pub struct NoiseModel {
    /// AR lag.
    pub lag: usize,
    /// Luma AR coefficients, in [`ar_offsets`] order.
    pub luma_ar: Vec<f64>,
    /// Cb and Cr AR coefficients in [`ar_offsets`] order, then the
    /// coefficient of the co-located luma noise (mean of its 2x2 samples).
    pub chroma_ar: [Vec<f64>; 2],
    /// Noise standard deviation (8-bit levels) of Y, Cb and Cr per luma
    /// intensity bin; `None` where too few blocks were measured.
    pub strength: [[Option<f64>; INTENSITY_BINS]; 3],
}

/// What [`NoiseStats::measure`] measures.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasureSettings {
    /// AR lag (at most [`MAX_LAG`]).
    pub lag: usize,
    /// Only luma blocks whose reconstruction steps by less than this many
    /// levels per sample on average are measured.
    pub max_activity: f32,
    /// Whether chroma noise is measured too (its correlations cost more
    /// than luma's); without it the chroma model is empty.
    pub chroma: bool,
}

/// The autocorrelation offsets the Yule-Walker equations of lag `lag` need:
/// every difference of two neighbourhood positions (sample included), one of
/// each `±d` pair: rows `0..=lag`, columns `-2 lag..=2 lag`, and on row 0
/// only columns `>= 0`.
fn correlation_offsets(lag: usize) -> Vec<(usize, isize)> {
    let reach = 2 * lag as isize;
    (0..=lag)
        .flat_map(|dr| (-reach..=reach).map(move |dc| (dr, dc)))
        .filter(|&(dr, dc)| dr > 0 || dc >= 0)
        .collect()
}

/// Second-order statistics of the noise, as means per measured sample, so
/// that frames combine by weighted averaging.
#[derive(Debug, Clone, PartialEq)]
pub struct NoiseStats {
    lag: usize,
    /// Measured luma samples of the frame (0 for a blend of frames that had
    /// some).
    luma_samples: f64,
    /// Luma `E[e(p) e(p + d)]` for each [`correlation_offsets`] `d`.
    luma: Vec<f64>,
    /// Per chroma plane: `E[c(p) c(p + d)]`, as `luma`.
    chroma: [Vec<f64>; 2],
    /// Per chroma plane: `E[l(p) c(p + a)]` for each [`ar_offsets`] `a`,
    /// then `a = 0`, where `l` is the 2x2 mean of the luma noise.
    cross: [Vec<f64>; 2],
    /// `E[l(p)²]` at chroma positions.
    luma_at_chroma: f64,
    /// Per plane and luma intensity bin: mean block noise variance and
    /// block count.
    bins: [[(f64, f64); INTENSITY_BINS]; 3],
}

/// The masked, block-mean-free noise of one plane. Differences of 8-bit
/// samples less their block mean fit `i16`, and a row's products fit `i32`
/// (510² · 4096 < 2³¹), so rows correlate in vectorisable 16-bit lanes.
struct NoisePlane {
    width: usize,
    height: usize,
    values: Vec<i16>,
    /// Rows holding any measured block (all others are zero).
    active: Vec<bool>,
}

impl NoisePlane {
    fn row(&self, y: usize) -> &[i16] {
        &self.values[y * self.width..(y + 1) * self.width]
    }

    /// `Σ e(p) f(p + (dr, dc))` over every `p` with `p + (dr, dc)` inside.
    fn correlate(&self, other: &Self, dr: usize, dc: isize) -> f64 {
        let shift = dc.unsigned_abs();
        if shift >= self.width || dr >= self.height {
            return 0.0;
        }
        let span = self.width - shift;
        let mut total = 0i64;
        for y in (0..self.height - dr).filter(|&y| self.active[y] && other.active[y + dr]) {
            let (a, b) = (self.row(y), other.row(y + dr));
            let (a, b) = if dc >= 0 {
                (&a[..span], &b[shift..])
            } else {
                (&a[shift..], &b[..span])
            };
            total += i64::from(dot(a, b));
        }
        total as f64
    }
}

/// Lanes of [`dot`]'s accumulator: a multiple of every SIMD width the
/// compiler targets, so the lane loop vectorises to multiply-add.
const DOT_LANES: usize = 16;

/// `Σ a[i] b[i]` of two equal-length rows (the sum fits `i32`, see
/// [`NoisePlane`]).
fn dot(a: &[i16], b: &[i16]) -> i32 {
    let mut lanes = [0i32; DOT_LANES];
    let ((a_chunks, a_tail), (b_chunks, b_tail)) =
        (a.as_chunks::<DOT_LANES>(), b.as_chunks::<DOT_LANES>());
    for (x, y) in a_chunks.iter().zip(b_chunks) {
        for ((lane, &x), &y) in lanes.iter_mut().zip(x).zip(y) {
            *lane += i32::from(x) * i32::from(y);
        }
    }
    let tail: i32 = a_tail
        .iter()
        .zip(b_tail)
        .map(|(&x, &y)| i32::from(x) * i32::from(y))
        .sum();
    lanes.iter().sum::<i32>() + tail
}

/// The visible-plane view of `p`'s plane `index`.
fn plane(p: &Picture, index: PlaneIndex) -> PlaneView<'_> {
    p.plane(index).view()
}

/// Mean absolute horizontal plus vertical step of `block`: how far from
/// smooth it is.
fn gradient_activity(block: &PlaneView<'_>) -> f32 {
    let (w, h) = (block.width(), block.height());
    let mut total = 0u32;
    for y in 0..h {
        let row = block.row(y);
        total += row
            .windows(2)
            .map(|p| u32::from(p[0].abs_diff(p[1])))
            .sum::<u32>();
        if y + 1 < h {
            total += row
                .iter()
                .zip(block.row(y + 1))
                .map(|(&a, &b)| u32::from(a.abs_diff(b)))
                .sum::<u32>();
        }
    }
    total as f32 / (w * h) as f32
}

/// Which luma blocks are measured, and each block's mean luma intensity bin.
struct BlockMask {
    columns: usize,
    rows: usize,
    /// Per block: the intensity bin when measured.
    selected: Vec<Option<usize>>,
}

impl BlockMask {
    fn new(coded: &PlaneView<'_>, (width, height): (usize, usize), max_activity: f32) -> Self {
        let (columns, rows) = (width / BLOCK, height / BLOCK);
        let selected = (0..rows * columns)
            .map(|i| {
                let (bx, by) = (i % columns, i / columns);
                let block = coded.sub_view(bx * BLOCK, by * BLOCK, BLOCK, BLOCK)?;
                if gradient_activity(&block) >= max_activity {
                    return None;
                }
                let sum: u32 = block.rows().flatten().map(|&v| u32::from(v)).sum();
                let mean = sum as usize / (BLOCK * BLOCK);
                Some(mean / BIN_WIDTH)
            })
            .collect();
        Self {
            columns,
            rows,
            selected,
        }
    }
}

/// The noise `source − coded` of `plane` on the masked blocks (`block` the
/// plane's block side), block mean removed and zero elsewhere; the masked
/// blocks' variances go into `bins`.
fn noise_plane(
    source: &PlaneView<'_>,
    coded: &PlaneView<'_>,
    mask: &BlockMask,
    block: usize,
    bins: &mut [(f64, f64); INTENSITY_BINS],
) -> NoisePlane {
    let (width, height) = (mask.columns * block, mask.rows * block);
    let mut values = vec![0i16; width * height];
    let mut active = vec![false; height];
    for (i, bin) in mask.selected.iter().enumerate() {
        let Some(bin) = *bin else { continue };
        let (x0, y0) = ((i % mask.columns) * block, (i / mask.columns) * block);
        active[y0..y0 + block].fill(true);
        let mut sum = 0i32;
        for y in y0..y0 + block {
            let (s, c) = (
                &source.row(y)[x0..x0 + block],
                &coded.row(y)[x0..x0 + block],
            );
            sum += s
                .iter()
                .zip(c)
                .map(|(&s, &c)| i32::from(s) - i32::from(c))
                .sum::<i32>();
        }
        let area = (block * block) as i32;
        let mean = (sum + area / 2).div_euclid(area);
        let mut energy = 0i64;
        for y in y0..y0 + block {
            let (s, c) = (
                &source.row(y)[x0..x0 + block],
                &coded.row(y)[x0..x0 + block],
            );
            let out = &mut values[y * width + x0..y * width + x0 + block];
            for ((o, &s), &c) in out.iter_mut().zip(s).zip(c) {
                let e = i32::from(s) - i32::from(c) - mean;
                energy += i64::from(e * e);
                *o = e as i16;
            }
        }
        let (variance, count) = &mut bins[bin];
        *variance += energy as f64 / f64::from(area);
        *count += 1.0;
    }
    NoisePlane {
        width,
        height,
        values,
        active,
    }
}

/// The luma noise averaged over each 2x2, at chroma resolution.
fn downsampled(luma: &NoisePlane) -> NoisePlane {
    let (width, height) = (luma.width / 2, luma.height / 2);
    let mut values = vec![0i16; width * height];
    let active: Vec<bool> = (0..height).map(|y| luma.active[2 * y]).collect();
    for y in (0..height).filter(|&y| active[y]) {
        let (top, bottom) = (luma.row(2 * y), luma.row(2 * y + 1));
        for (x, out) in values[y * width..(y + 1) * width].iter_mut().enumerate() {
            let sum: i32 = [top[2 * x], top[2 * x + 1], bottom[2 * x], bottom[2 * x + 1]]
                .into_iter()
                .map(i32::from)
                .sum();
            *out = ((sum + 2) >> 2) as i16;
        }
    }
    NoisePlane {
        width,
        height,
        values,
        active,
    }
}

impl NoiseStats {
    /// Measure the noise of `source` against `coded`, its reconstruction,
    /// over the visible `width` x `height` (4:2:0).
    #[must_use]
    pub fn measure(
        source: &Picture,
        coded: &Picture,
        size: (usize, usize),
        settings: &MeasureSettings,
    ) -> Self {
        let lag = settings.lag.min(MAX_LAG);
        let mask = BlockMask::new(&plane(coded, PlaneIndex::Y), size, settings.max_activity);
        let mut bins = [[(0.0, 0.0); INTENSITY_BINS]; 3];
        let luma = noise_plane(
            &plane(source, PlaneIndex::Y),
            &plane(coded, PlaneIndex::Y),
            &mask,
            BLOCK,
            &mut bins[0],
        );
        let luma_samples = mask.selected.iter().flatten().count() as f64 * (BLOCK * BLOCK) as f64;
        let offsets = correlation_offsets(lag);
        let autocorrelation = |noise: &NoisePlane, samples: f64| -> Vec<f64> {
            offsets
                .iter()
                .map(|&(dr, dc)| noise.correlate(noise, dr, dc) / samples.max(1.0))
                .collect()
        };
        let luma_corr = autocorrelation(&luma, luma_samples);
        let chroma_samples = luma_samples / 4.0;
        let mut chroma = [0, 1].map(|_| vec![0.0; offsets.len()]);
        let mut cross = [0, 1].map(|_| vec![0.0; ar_offsets(lag).count() + 1]);
        let mut luma_at_chroma = 0.0;
        if settings.chroma {
            let luma_half = downsampled(&luma);
            for (c, index) in [PlaneIndex::U, PlaneIndex::V].into_iter().enumerate() {
                let noise = noise_plane(
                    &plane(source, index),
                    &plane(coded, index),
                    &mask,
                    BLOCK / 2,
                    &mut bins[c + 1],
                );
                chroma[c] = autocorrelation(&noise, chroma_samples);
                // `l(p) c(p + a)` with `a` above or left: correlate `c` at
                // `p + a` against `l` at `p`, i.e. `c(q) l(q − a)`.
                cross[c] = ar_offsets(lag)
                    .chain(std::iter::once((0, 0)))
                    .map(|(dr, dc)| {
                        noise.correlate(&luma_half, dr.unsigned_abs(), -dc)
                            / chroma_samples.max(1.0)
                    })
                    .collect();
            }
            luma_at_chroma = luma_half.correlate(&luma_half, 0, 0) / chroma_samples.max(1.0);
        }
        for plane_bins in &mut bins {
            for (variance, count) in plane_bins.iter_mut() {
                if *count > 0.0 {
                    *variance /= *count;
                }
            }
        }
        Self {
            lag,
            luma_samples,
            luma: luma_corr,
            chroma,
            cross,
            luma_at_chroma,
            bins,
        }
    }

    /// Fold `newer` into these statistics with weight `weight` (0..=1);
    /// a frame without measured samples leaves them unchanged.
    pub fn blend(&mut self, newer: &Self, weight: f64) {
        if newer.luma_samples < MIN_SAMPLES || newer.lag != self.lag {
            return;
        }
        let mix = |old: &mut f64, new: f64| *old += weight * (new - *old);
        let mix_all = |old: &mut [f64], new: &[f64]| {
            for (o, &n) in old.iter_mut().zip(new) {
                mix(o, n);
            }
        };
        mix_all(&mut self.luma, &newer.luma);
        for c in 0..2 {
            mix_all(&mut self.chroma[c], &newer.chroma[c]);
            mix_all(&mut self.cross[c], &newer.cross[c]);
        }
        mix(&mut self.luma_at_chroma, newer.luma_at_chroma);
        for (old, new) in self.bins.iter_mut().zip(&newer.bins) {
            for (o, n) in old.iter_mut().zip(new) {
                // Bins blend by block count, so a bin this frame did not
                // measure keeps its strength.
                let total = o.1 + weight * n.1;
                if total > 0.0 {
                    o.0 = (o.0 * o.1 + weight * n.0 * n.1) / total;
                }
                o.1 = (1.0 - weight) * o.1 + weight * n.1;
            }
        }
        self.luma_samples = self.luma_samples.max(newer.luma_samples);
    }

    /// Whether these statistics have enough measured samples for a model.
    #[must_use]
    pub fn is_measured(&self) -> bool {
        self.luma_samples >= MIN_SAMPLES
    }

    /// The autocorrelation `r(d)` of `corr` at any offset (`r(−d) = r(d)`).
    fn at(&self, corr: &[f64], (dr, dc): (isize, isize)) -> f64 {
        let (dr, dc) = if dr < 0 || (dr == 0 && dc < 0) {
            (-dr, -dc)
        } else {
            (dr, dc)
        };
        // Row-major over rows 0..=lag and columns -2 lag..=2 lag, minus
        // row 0's 2 lag negative columns (`correlation_offsets`).
        let row = 4 * self.lag as isize + 1;
        corr[(dr * row + dc) as usize]
    }

    /// The fitted model, or `None` without enough measured noise.
    #[must_use]
    pub fn model(&self) -> Option<NoiseModel> {
        if !self.is_measured() || self.luma[0] <= 0.0 {
            return None;
        }
        let offsets: Vec<(isize, isize)> = ar_offsets(self.lag).collect();
        let n = offsets.len();
        let yule_walker = |corr: &[f64]| -> (Vec<f64>, Vec<f64>) {
            let mut matrix = vec![0.0; n * n];
            for (i, &a) in offsets.iter().enumerate() {
                for (j, &b) in offsets.iter().enumerate() {
                    matrix[i * n + j] = self.at(corr, (b.0 - a.0, b.1 - a.1));
                }
            }
            let rhs = offsets.iter().map(|&a| self.at(corr, a)).collect();
            (matrix, rhs)
        };
        let (matrix, rhs) = yule_walker(&self.luma);
        let luma_ar = solve(matrix, rhs, n)?;
        let chroma_ar = [0, 1].map(|c| {
            // The chroma system adds the luma term as a last unknown.
            let (square, rhs) = yule_walker(&self.chroma[c]);
            let m = n + 1;
            let mut matrix = vec![0.0; m * m];
            for i in 0..n {
                matrix[i * m..i * m + n].copy_from_slice(&square[i * n..(i + 1) * n]);
                matrix[i * m + n] = self.cross[c][i];
                matrix[n * m + i] = self.cross[c][i];
            }
            matrix[n * m + n] = self.luma_at_chroma;
            let mut rhs = rhs;
            rhs.push(self.cross[c][n]);
            if self.chroma[c][0] > 0.0 {
                solve(matrix, rhs, m).unwrap_or_else(|| vec![0.0; m])
            } else {
                vec![0.0; m]
            }
        });
        let strength = self.bins.map(|plane| {
            plane.map(|(variance, count)| (count >= MIN_BIN_BLOCKS).then(|| variance.sqrt()))
        });
        Some(NoiseModel {
            lag: self.lag,
            luma_ar,
            chroma_ar,
            strength,
        })
    }
}

/// Solve the symmetric `n` x `n` system `matrix · x = rhs` (Gaussian
/// elimination with partial pivoting, after a small ridge on the diagonal);
/// `None` when it is singular.
fn solve(mut matrix: Vec<f64>, mut rhs: Vec<f64>, n: usize) -> Option<Vec<f64>> {
    let scale = (0..n).map(|i| matrix[i * n + i]).fold(0.0, f64::max);
    if scale <= 0.0 {
        return None;
    }
    for i in 0..n {
        matrix[i * n + i] += RIDGE * scale;
    }
    for col in 0..n {
        let pivot = (col..n).max_by(|&a, &b| {
            matrix[a * n + col]
                .abs()
                .total_cmp(&matrix[b * n + col].abs())
        })?;
        if matrix[pivot * n + col].abs() < f64::EPSILON * scale {
            return None;
        }
        if pivot != col {
            for k in 0..n {
                matrix.swap(col * n + k, pivot * n + k);
            }
            rhs.swap(col, pivot);
        }
        for row in col + 1..n {
            let factor = matrix[row * n + col] / matrix[col * n + col];
            for k in col..n {
                matrix[row * n + k] -= factor * matrix[col * n + k];
            }
            rhs[row] -= factor * rhs[col];
        }
    }
    let mut x = vec![0.0; n];
    for row in (0..n).rev() {
        let tail: f64 = (row + 1..n).map(|k| matrix[row * n + k] * x[k]).sum();
        x[row] = (rhs[row] - tail) / matrix[row * n + row];
    }
    Some(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 2-D AR(1)-like field: each sample is white noise plus 0.5 of its
    /// left neighbour.
    fn correlated_noise(width: usize, height: usize) -> Vec<i16> {
        let mut state = 12345u32;
        let mut white = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            ((state >> 16) % 21) as i16 - 10
        };
        let mut values = vec![0i16; width * height];
        for y in 0..height {
            for x in 0..width {
                let left = if x > 0 { values[y * width + x - 1] } else { 0 };
                values[y * width + x] = white() + left / 2;
            }
        }
        values
    }

    #[test]
    fn correlation_offset_index_matches_lookup() {
        for lag in 0..=MAX_LAG {
            let stats = NoiseStats {
                lag,
                luma_samples: 0.0,
                luma: (0..correlation_offsets(lag).len())
                    .map(|i| i as f64)
                    .collect(),
                chroma: [Vec::new(), Vec::new()],
                cross: [Vec::new(), Vec::new()],
                luma_at_chroma: 0.0,
                bins: [[(0.0, 0.0); INTENSITY_BINS]; 3],
            };
            for (i, &(dr, dc)) in correlation_offsets(lag).iter().enumerate() {
                assert_eq!(stats.at(&stats.luma, (dr as isize, dc)), i as f64);
                assert_eq!(stats.at(&stats.luma, (-(dr as isize), -dc)), i as f64);
            }
        }
    }

    #[test]
    fn fits_a_left_neighbour_filter() {
        let (width, height) = (256, 128);
        let noise = NoisePlane {
            width,
            height,
            values: correlated_noise(width, height),
            active: vec![true; height],
        };
        let lag = 1;
        let samples = (width * height) as f64;
        let luma = correlation_offsets(lag)
            .iter()
            .map(|&(dr, dc)| noise.correlate(&noise, dr, dc) / samples)
            .collect();
        let stats = NoiseStats {
            lag,
            luma_samples: samples,
            luma,
            chroma: [0, 1].map(|_| vec![0.0; correlation_offsets(lag).len()]),
            cross: [vec![0.0; 5], vec![0.0; 5]],
            luma_at_chroma: 0.0,
            bins: [[(0.0, 0.0); INTENSITY_BINS]; 3],
        };
        let model = stats.model().expect("measured");
        // Offsets (-1,-1), (-1,0), (-1,1), (0,-1): only the left one is 0.5.
        let left = model.luma_ar[3];
        assert!((left - 0.5).abs() < 0.05, "left coefficient {left}");
        for &c in &model.luma_ar[..3] {
            assert!(c.abs() < 0.05, "coefficient {c}");
        }
    }
}
