//! First-key frame size prediction from frame-0 source luma statistics.
//!
//! Before any key frame has been coded, [`RateController::bootstrap_step`] has
//! no observed key model. A single-scalar spatial variance hint mispredicts
//! first-key bits by 2-3.6x on textured or noisy scenes (causing whole-frame
//! buffer-overflow re-codes on 10-17% of pool first keys across AV1, H.264,
//! VP9, VVC, and AV2).
//!
//! This module computes a 32-bin log-spaced histogram of 8x8 block gradient,
//! 8x8 high-frequency Laplacian, and 2x/4x pyramid gradients on frame 0 once
//! per stream, then evaluates a deadzone survival curve
//! `mean_blocks log(1 + 2 * energy / step)` at any candidate quantizer step.
//! Calibrated per codec over the 184-family unsealed clip pool (5-fold
//! family-CV log-RMSE 0.14-0.16 vs 0.40-0.53 for `bootstrap_step`, strictly
//! monotonic in step on 184/184 clips).

use nc_common::PlaneView;

/// Number of log-spaced energy bins in each per-block histogram.
const NUM_BINS: usize = 32;
/// Lowest bin edge (luma units).
const BIN_MIN: f64 = 0.25;
/// Log2 span from `BIN_MIN` (0.25) to 256.0: 10 octaves across 31 intervals.
const BINS_PER_OCTAVE: f64 = (NUM_BINS - 1) as f64 / 10.0;

/// Precomputed bin edges `0.25 * 2^(i * 10 / 31)` matching `np.geomspace(0.25, 256.0, 32)`.
fn bin_edges() -> [f64; NUM_BINS] {
    let mut edges = [0.0; NUM_BINS];
    for (i, edge) in edges.iter_mut().enumerate() {
        *edge = BIN_MIN * (i as f64 / BINS_PER_OCTAVE).exp2();
    }
    edges
}

/// Per-codec fitted weights for the first-key deadzone survival model.
///
/// `weights` order:
/// `[bias, w_log_px, w_log_step, w_lap1, w_lap2, w_g1, w_g2, w_g2sq, w_g4]`.
/// `fast_bias` is added to `ln(bits)` when key-frame trellis quantization is
/// disabled (`quant.trellis < 0.5 || quant.trellis_key < 0.5`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FirstKeyCalibration {
    /// Linear weights `[bias, w_px, w_step, w_lap1, w_lap2, w_g1, w_g2, w_g2sq, w_g4]`.
    pub weights: [f64; 9],
    /// Log-bits offset when key-frame trellis quantization is disabled.
    pub fast_bias: f64,
}

/// Compact frame-0 luma energy histograms (512 bytes) extracted once per stream.
#[derive(Debug, Clone)]
pub(crate) struct FirstKeyFeatures {
    pixels: f64,
    h_lap: [f32; NUM_BINS],
    h_g: [f32; NUM_BINS],
    h_g2: [f32; NUM_BINS],
    h_g4: [f32; NUM_BINS],
}

#[inline]
fn bin_index(val: f64) -> usize {
    if val <= BIN_MIN {
        0
    } else {
        let idx = ((val / BIN_MIN).log2() * BINS_PER_OCTAVE).ceil() as isize;
        idx.clamp(0, (NUM_BINS - 1) as isize) as usize
    }
}

impl FirstKeyFeatures {
    /// Extract 32-bin histograms of 8x8 block gradient, 8x8 Laplacian, and
    /// 2x/4x pyramid gradients from the frame-0 luma plane.
    ///
    /// Returns `None` for pictures smaller than 8x8 luma samples.
    pub(crate) fn extract(y: PlaneView<'_, u8>) -> Option<Self> {
        let w = y.width();
        let h = y.height();
        let bw = w / 8;
        let bh = h / 8;
        if bw == 0 || bh == 0 {
            return None;
        }
        let cw = bw * 8;
        let ch = bh * 8;
        let n_blocks = bw * bh;
        let inv_n = 1.0 / n_blocks as f32;

        // 1. 8x8 block gradient and Laplacian + 2x downsampled luma (y2).
        let w2 = bw * 4;
        let h2 = bh * 4;
        let mut y2 = vec![0.0f32; w2 * h2];
        let mut g_counts = [0u32; NUM_BINS];
        let mut lap_counts = [0u32; NUM_BINS];

        for by in 0..bh {
            let y0 = by * 8;
            // Cache the up to 10 rows needed (y0-1 ..= y0+8) for fast indexing.
            let mut blk_g = vec![0u32; bw];
            let mut blk_lap = vec![0u32; bw];

            for dy in 0..8 {
                let r = y0 + dy;
                let row = y.row(r);
                let row_next = if r + 1 < ch { Some(y.row(r + 1)) } else { None };
                let row_prev = if r > 0 { Some(y.row(r - 1)) } else { None };

                for bx in 0..bw {
                    let x0 = bx * 8;
                    let mut gs = 0u32;
                    let mut ls = 0u32;
                    for dx in 0..8 {
                        let c = x0 + dx;
                        let p = i32::from(row[c]);
                        if c + 1 < cw {
                            gs += p.abs_diff(i32::from(row[c + 1]));
                        }
                        if let Some(rn) = row_next {
                            gs += p.abs_diff(i32::from(rn[c]));
                        }
                        if c > 0 && c + 1 < cw && r > 0 && r + 1 < ch {
                            let rp = row_prev.unwrap();
                            let rn = row_next.unwrap();
                            let lap = 4 * p
                                - i32::from(rp[c])
                                - i32::from(rn[c])
                                - i32::from(row[c - 1])
                                - i32::from(row[c + 1]);
                            ls += lap.unsigned_abs();
                        }
                    }
                    blk_g[bx] += gs;
                    blk_lap[bx] += ls;
                }

                // 2x box downsample on even rows.
                if dy % 2 == 0 {
                    let rn = y.row(r + 1);
                    let dst = &mut y2[(r / 2) * w2..(r / 2 + 1) * w2];
                    for c2 in 0..w2 {
                        let c = c2 * 2;
                        let s = u32::from(row[c])
                            + u32::from(row[c + 1])
                            + u32::from(rn[c])
                            + u32::from(rn[c + 1]);
                        dst[c2] = s as f32 * 0.25;
                    }
                }
            }

            for bx in 0..bw {
                g_counts[bin_index(f64::from(blk_g[bx]) / 64.0)] += 1;
                lap_counts[bin_index(f64::from(blk_lap[bx]) / 256.0)] += 1;
            }
        }

        // 2. 2x downsampled 4x4 block gradient + 4x downsampled luma (y4).
        let w4 = bw * 2;
        let h4 = bh * 2;
        let mut y4 = vec![0.0f32; w4 * h4];
        let mut g2_counts = [0u32; NUM_BINS];

        for by in 0..bh {
            let mut blk_g2 = vec![0.0f32; bw];
            for dy in 0..4 {
                let r = by * 4 + dy;
                let row = &y2[r * w2..(r + 1) * w2];
                let row_next = if r + 1 < h2 {
                    Some(&y2[(r + 1) * w2..(r + 2) * w2])
                } else {
                    None
                };
                for bx in 0..bw {
                    let x0 = bx * 4;
                    let mut gs = 0.0f32;
                    for dx in 0..4 {
                        let c = x0 + dx;
                        let p = row[c];
                        if c + 1 < w2 {
                            gs += (p - row[c + 1]).abs();
                        }
                        if let Some(rn) = row_next {
                            gs += (p - rn[c]).abs();
                        }
                    }
                    blk_g2[bx] += gs;
                }
                if dy % 2 == 0 {
                    let rn = &y2[(r + 1) * w2..(r + 2) * w2];
                    let dst = &mut y4[(r / 2) * w4..(r / 2 + 1) * w4];
                    for c4 in 0..w4 {
                        let c = c4 * 2;
                        dst[c4] = 0.25 * (row[c] + row[c + 1] + rn[c] + rn[c + 1]);
                    }
                }
            }
            for bx in 0..bw {
                g2_counts[bin_index(f64::from(blk_g2[bx]) / 16.0)] += 1;
            }
        }

        // 3. 4x downsampled 2x2 block gradient.
        let mut g4_counts = [0u32; NUM_BINS];
        for by in 0..bh {
            let mut blk_g4 = vec![0.0f32; bw];
            for dy in 0..2 {
                let r = by * 2 + dy;
                let row = &y4[r * w4..(r + 1) * w4];
                let row_next = if r + 1 < h4 {
                    Some(&y4[(r + 1) * w4..(r + 2) * w4])
                } else {
                    None
                };
                for bx in 0..bw {
                    let x0 = bx * 2;
                    let mut gs = 0.0f32;
                    for dx in 0..2 {
                        let c = x0 + dx;
                        let p = row[c];
                        if c + 1 < w4 {
                            gs += (p - row[c + 1]).abs();
                        }
                        if let Some(rn) = row_next {
                            gs += (p - rn[c]).abs();
                        }
                    }
                    blk_g4[bx] += gs;
                }
            }
            for bx in 0..bw {
                g4_counts[bin_index(f64::from(blk_g4[bx]) / 4.0)] += 1;
            }
        }

        let norm = |counts: [u32; NUM_BINS]| -> [f32; NUM_BINS] {
            let mut out = [0.0f32; NUM_BINS];
            for i in 0..NUM_BINS {
                out[i] = counts[i] as f32 * inv_n;
            }
            out
        };

        Some(Self {
            pixels: (w * h) as f64,
            h_lap: norm(lap_counts),
            h_g: norm(g_counts),
            h_g2: norm(g2_counts),
            h_g4: norm(g4_counts),
        })
    }

    /// Predict first-key coded bits at `sample_step` (orthonormal sample-domain
    /// quantizer step).
    pub(crate) fn predict_bits(
        &self,
        cal: &FirstKeyCalibration,
        sample_step: f64,
        fast_key: bool,
    ) -> f64 {
        let st = sample_step.max(BIN_MIN);
        let inv_st = 2.0 / st;
        let edges = bin_edges();

        let mut s_lap1 = 0.0;
        let mut s_lap2 = 0.0;
        let mut s_g1 = 0.0;
        let mut s_g2 = 0.0;
        let mut s_g2sq = 0.0;
        let mut s_g4 = 0.0;

        for i in 0..NUM_BINS {
            let r = edges[i] * inv_st;
            let l1 = r.ln_1p();
            let l2 = (r * r).ln_1p();
            let hl = f64::from(self.h_lap[i]);
            let hg = f64::from(self.h_g[i]);
            let hg2 = f64::from(self.h_g2[i]);
            let hg4 = f64::from(self.h_g4[i]);
            s_lap1 += hl * l1;
            s_lap2 += hl * l2;
            s_g1 += hg * l1;
            s_g2 += hg2 * l1;
            s_g2sq += hg2 * l2;
            s_g4 += hg4 * l1;
        }

        let w = &cal.weights;
        let log_bits = w[0]
            + w[1] * self.pixels.ln()
            + w[2] * st.ln()
            + w[3] * s_lap1.max(1e-4).ln()
            + w[4] * s_lap2.max(1e-4).ln()
            + w[5] * s_g1.max(1e-4).ln()
            + w[6] * s_g2.max(1e-4).ln()
            + w[7] * s_g2sq.max(1e-4).ln()
            + w[8] * s_g4.max(1e-4).ln()
            + if fast_key { cal.fast_bias } else { 0.0 };
        log_bits.exp().max(1.0)
    }

    /// Solve for the native rate-control quantizer step whose predicted bits
    /// equal `target_bits`, via bisection over `[min_step, max_step]`.
    pub(crate) fn step_for_bits(
        &self,
        cal: &FirstKeyCalibration,
        sample_step_scale: f64,
        steps: &[f64],
        bounds: (u32, u32),
        target_bits: f64,
        fast_key: bool,
    ) -> f64 {
        let target = target_bits.max(1.0);
        let lo_step = steps[bounds.0 as usize] * sample_step_scale;
        let hi_step = steps[bounds.1 as usize] * sample_step_scale;
        let mut lo = lo_step.max(BIN_MIN).ln();
        let mut hi = hi_step.max(lo_step.max(BIN_MIN)).ln();

        if self.predict_bits(cal, lo.exp(), fast_key) <= target {
            return steps[bounds.0 as usize];
        }
        if self.predict_bits(cal, hi.exp(), fast_key) >= target {
            return steps[bounds.1 as usize];
        }
        for _ in 0..20 {
            let mid = 0.5 * (lo + hi);
            if self.predict_bits(cal, mid.exp(), fast_key) > target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        (0.5 * (lo + hi)).exp() / sample_step_scale
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_common::Plane;

    #[test]
    fn monotonic_and_responsive_to_texture() {
        let cal = FirstKeyCalibration {
            weights: [
                0.635606, 0.940353, 0.14836, 0.841426, 0.142821, -1.421371, 0.475305, 0.402741,
                0.694098,
            ],
            fast_bias: 0.135586,
        };
        let mut flat = Plane::<u8>::new(64, 64, 0).unwrap();
        flat.view_mut().data_mut().fill(128);
        let mut busy = Plane::<u8>::new(64, 64, 0).unwrap();
        {
            let mut view = busy.view_mut();
            for y in 0..64 {
                let row = view.row_mut(y);
                for (x, p) in row.iter_mut().enumerate() {
                    *p = (((x * 37 + y * 73) ^ (x * y)) & 0xff) as u8;
                }
            }
        }
        let f_flat = FirstKeyFeatures::extract(flat.view()).unwrap();
        let f_busy = FirstKeyFeatures::extract(busy.view()).unwrap();

        let b_flat = f_flat.predict_bits(&cal, 16.0, false);
        let b_busy = f_busy.predict_bits(&cal, 16.0, false);
        assert!(b_busy > b_flat * 3.0, "busy {b_busy} vs flat {b_flat}");

        let b_fine = f_busy.predict_bits(&cal, 8.0, false);
        let b_coarse = f_busy.predict_bits(&cal, 32.0, false);
        assert!(b_fine > b_busy && b_busy > b_coarse);
    }
}
