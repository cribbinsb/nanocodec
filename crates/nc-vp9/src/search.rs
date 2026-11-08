//! Candidate-first VP9 motion search with a bounded exhaustive fallback.
//! Like the shared realtime search, coherent motion is tested before local
//! refinement. Quantizer-relative exits are empirical, exposed for joint tuning.
use crate::{motion, tables};
use nc_common::decode::Result;
use nc_common::{Picture, Plane, PlaneIndex, PlaneView};
use nc_dsp::{BlockSize, Dsp};

nc_encoder::param_group! {
    pub(crate) struct SearchParams ("vp9") {
        merge16_sse_per_lambda: 0.5, [0.0, 32.0], "16x16 merge SSE per pixel relative to motion lambda; zero disables",
        exhaustive_search: 0.0, [0.0, 1.0], "use the exhaustive reference search when enabled",
        early_sse_per_lambda: 0.125, [0.0, 8.0], "per-pixel SSE threshold relative to motion lambda: higher exits earlier",
        diamond_passes: 2.0, [0.0, 8.0], "integer diamond steps before exhaustive fallback",
    }
}

pub(crate) struct Search {
    dsp: Dsp,
    lambda: i64,
    fast: bool,
    threshold: u32,
    merge_threshold: u32,
    diamond_passes: usize,
}
impl Search {
    pub(crate) fn new(qindex: u8) -> Self {
        let step = i64::from(tables::AC_QUANT[usize::from(qindex)]);
        let mut search = Self {
            dsp: Dsp::new(),
            lambda: (step * step / 64).max(1),
            fast: true,
            threshold: 0,
            merge_threshold: 0,
            diamond_passes: 0,
        };
        search.set_params(SearchParams::default());
        search
    }

    pub(crate) fn set_params(&mut self, params: SearchParams) {
        self.merge_threshold =
            (self.lambda as f64 * 256.0 * f64::from(params.merge16_sse_per_lambda)) as u32;
        self.fast = params.exhaustive_search < 0.5;
        self.threshold =
            (self.lambda as f64 * 64.0 * f64::from(params.early_sse_per_lambda)) as u32;
        self.diamond_passes = params.diamond_passes.round() as usize;
    }

    /// Cheap larger-block screen using shared DSP costs for zero and nearest.
    pub(crate) fn merge_motion(
        &self,
        source: &Picture,
        reference: &Picture,
        x: usize,
        y: usize,
        predictor: (i32, i32),
    ) -> Result<Option<(i32, i32)>> {
        if self.merge_threshold == 0 {
            return Ok(None);
        }
        let mut best = None;
        let mut best_sse = self.merge_threshold;
        for (i, mv) in [(0, 0), predictor].into_iter().enumerate() {
            if i == 1 && mv == (0, 0) {
                continue;
            }
            let mut sum = 0;
            for (dx, dy) in [(0, 0), (8, 0), (0, 8), (8, 8)] {
                let view = source
                    .plane(PlaneIndex::Y)
                    .region((x + dx) as isize, (y + dy) as isize, 8, 8)
                    .expect("complete merge candidate");
                sum += distortion(
                    &self.dsp,
                    &view,
                    reference.plane(PlaneIndex::Y),
                    x + dx,
                    y + dy,
                    mv,
                )?;
                if sum > best_sse {
                    break;
                }
            }
            if sum <= best_sse {
                best = Some(mv);
                best_sse = sum;
            }
        }
        Ok(best)
    }

    /// Vector, evaluated candidate count, and final SSE+rate cost. The latter
    /// two make focused search experiments independent of wall-clock noise.
    pub(crate) fn find(
        &self,
        source: &Picture,
        reference: &Picture,
        x: usize,
        y: usize,
        predictor: (i32, i32),
    ) -> Result<((i32, i32), usize, i64)> {
        const INTEGER_RADIUS: i32 = 4;
        let view = source
            .plane(PlaneIndex::Y)
            .region(x as isize, y as isize, 8, 8)
            .expect("complete coding block");
        let mut evaluations = 0;
        let mut cost = |mv: (i32, i32)| -> Result<(i64, u32)> {
            evaluations += 1;
            let distortion =
                distortion(&self.dsp, &view, reference.plane(PlaneIndex::Y), x, y, mv)?;
            let rate = motion_rate(mv, predictor);
            Ok((i64::from(distortion) + self.lambda * rate, distortion))
        };
        let mut best = (0, 0);
        let (mut best_cost, mut best_sse) = cost(best)?;
        let zero_cost = best_cost;
        if self.fast {
            if predictor != best && predictor.0.abs() <= 256 && predictor.1.abs() <= 256 {
                let (value, sse) = cost(predictor)?;
                if value < best_cost {
                    best = predictor;
                    best_cost = value;
                    best_sse = sse;
                }
            }
            if best_sse <= self.threshold {
                return Ok((best, evaluations, best_cost));
            }
            for _ in 0..self.diamond_passes {
                let center = (best.0.div_euclid(8) * 8, best.1.div_euclid(8) * 8);
                let previous = best;
                for (row, col) in [(-8, 0), (0, -8), (0, 8), (8, 0)] {
                    let candidate = (center.0 + row, center.1 + col);
                    if candidate.0.abs() > 256 || candidate.1.abs() > 256 {
                        continue;
                    }
                    let (value, sse) = cost(candidate)?;
                    if value < best_cost {
                        best = candidate;
                        best_cost = value;
                        best_sse = sse;
                    }
                }
                if best_sse <= self.threshold {
                    return Ok((best, evaluations, best_cost));
                }
                if best == previous {
                    break;
                }
            }
        }
        // Reset traversal/tie order so a rejected fast path has exactly the
        // original exhaustive result, including its subpel refinement basin.
        best = (0, 0);
        best_cost = zero_cost;
        // Difficult blocks retain the original bounded grids and subpel search.
        for (grid, center) in [(0, 0), predictor].into_iter().enumerate() {
            for row in -INTEGER_RADIUS..=INTEGER_RADIUS {
                for col in -INTEGER_RADIUS..=INTEGER_RADIUS {
                    let candidate = (
                        center.0.div_euclid(8) * 8 + row * 8,
                        center.1.div_euclid(8) * 8 + col * 8,
                    );
                    if grid == 1
                        && candidate.0.abs() <= INTEGER_RADIUS * 8
                        && candidate.1.abs() <= INTEGER_RADIUS * 8
                    {
                        continue;
                    }
                    if candidate.0.abs() > 256 || candidate.1.abs() > 256 {
                        continue;
                    }
                    let (value, _) = cost(candidate)?;
                    if value < best_cost {
                        best_cost = value;
                        best = candidate;
                    }
                }
            }
        }
        for step in [4, 2] {
            let center = best;
            for row in [-step, 0, step] {
                for col in [-step, 0, step] {
                    if row == 0 && col == 0 {
                        continue;
                    }
                    let candidate = (center.0 + row, center.1 + col);
                    let (value, _) = cost(candidate)?;
                    if value < best_cost {
                        best_cost = value;
                        best = candidate;
                    }
                }
            }
        }
        Ok((best, evaluations, best_cost))
    }
}

fn motion_rate(mv: (i32, i32), predictor: (i32, i32)) -> i64 {
    if mv == (0, 0) {
        return 1;
    }
    6 + i64::from(
        (mv.0 - predictor.0)
            .unsigned_abs()
            .checked_ilog2()
            .unwrap_or(0),
    ) + i64::from(
        (mv.1 - predictor.1)
            .unsigned_abs()
            .checked_ilog2()
            .unwrap_or(0),
    )
}

/// Existing DSP kernels evaluate exactly the same SSE as the scalar bilinear
/// prediction: VP9 luma phases are eighth-pel, with rounding after each pass.
/// Bounds refer to visible pixels, independent of whether callers padded planes.
fn distortion(
    dsp: &Dsp,
    source: &PlaneView<'_>,
    reference: &Plane,
    x: usize,
    y: usize,
    mv: (i32, i32),
) -> Result<u32> {
    let size = BlockSize::new(8, 8).expect("supported block");
    let rx = x as i32 + mv.1.div_euclid(8);
    let ry = y as i32 + mv.0.div_euclid(8);
    let fx = mv.1.rem_euclid(8) as usize;
    let fy = mv.0.rem_euclid(8) as usize;
    let extent = if fx == 0 && fy == 0 { 8 } else { 9 };
    if rx >= 0
        && ry >= 0
        && rx as usize + extent <= reference.width()
        && ry as usize + extent <= reference.height()
    {
        let window = reference
            .region(rx as isize, ry as isize, extent, extent)
            .expect("checked bounds");
        return Ok(if extent == 8 {
            dsp.variance(size, source, &window)
        } else {
            dsp.sub_pixel_variance(size, &window, fx, fy, source)
        }
        .sse);
    }
    let mut prediction = [0; 64];
    motion::predict_bilinear(
        reference,
        x as i32,
        y as i32,
        mv.0,
        mv.1,
        0,
        8,
        8,
        &mut prediction,
    )?;
    Ok((0..8)
        .map(|row| {
            (0..8)
                .map(|col| {
                    let difference =
                        i32::from(source.row(row)[col]) - i32::from(prediction[row * 8 + col]);
                    (difference * difference) as u32
                })
                .sum::<u32>()
        })
        .sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_first_search_reduces_work_on_translations() {
        let mut total = [0usize; 2];
        let mut costs = [0i64; 2];
        for kind in 0..3 {
            let mut reference = Picture::new(64, 64, 0).unwrap();
            let mut state = 17u32;
            for y in 0..64 {
                for x in 0..64 {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    reference.plane_mut(PlaneIndex::Y).view_mut().row_mut(y)[x] = match kind {
                        0 => 100,
                        1 => ((x * 3 + y * 5) % 256) as u8,
                        _ => state as u8,
                    };
                }
            }
            for vector in [(0, 0), (0, 8), (16, -8), (4, 2), (24, 32)] {
                let mut source = Picture::new(64, 64, 0).unwrap();
                for y in (0..64).step_by(8) {
                    for x in (0..64).step_by(8) {
                        let mut block = [0; 64];
                        motion::predict_bilinear(
                            reference.plane(PlaneIndex::Y),
                            x as i32,
                            y as i32,
                            vector.0,
                            vector.1,
                            0,
                            8,
                            8,
                            &mut block,
                        )
                        .unwrap();
                        for row in 0..8 {
                            source.plane_mut(PlaneIndex::Y).view_mut().row_mut(y + row)[x..x + 8]
                                .copy_from_slice(&block[row * 8..row * 8 + 8]);
                        }
                    }
                }
                for qindex in [0, 100, 200] {
                    let fast = Search::new(qindex);
                    let mut baseline = Search::new(qindex);
                    baseline.set_params(SearchParams {
                        exhaustive_search: 1.0,
                        ..SearchParams::default()
                    });
                    for predictor in [(0, 0), vector] {
                        for (x, y) in [(0, 0), (8, 16), (24, 24), (56, 56)] {
                            let a = fast.find(&source, &reference, x, y, predictor).unwrap();
                            let b = baseline.find(&source, &reference, x, y, predictor).unwrap();
                            total[0] += a.1;
                            total[1] += b.1;
                            costs[0] += a.2;
                            costs[1] += b.2;
                        }
                    }
                }
            }
        }
        eprintln!("translation candidates fast/baseline={total:?}, RD costs={costs:?}");
        assert!(
            total[0] * 2 < total[1],
            "candidate count must fall by at least half"
        );
        assert!(
            costs[0] * 100 <= costs[1] * 103,
            "aggregate motion RD cost regression exceeds 3%"
        );
    }

    #[test]
    fn failed_early_exit_preserves_exhaustive_result() {
        let mut reference = Picture::new(32, 32, 0).unwrap();
        let mut source = Picture::new(32, 32, 0).unwrap();
        for y in 0..32 {
            for x in 0..32 {
                reference.plane_mut(PlaneIndex::Y).view_mut().row_mut(y)[x] =
                    (x * 113 + y * 43 + x * y * 7) as u8;
                source.plane_mut(PlaneIndex::Y).view_mut().row_mut(y)[x] =
                    (x * 67 + y * 19 + x * y * 31) as u8;
            }
        }
        for qindex in [0, 100, 255] {
            let mut fast = Search::new(qindex);
            fast.set_params(SearchParams {
                early_sse_per_lambda: 0.0,
                ..SearchParams::default()
            });
            let mut baseline = Search::new(qindex);
            baseline.set_params(SearchParams {
                exhaustive_search: 1.0,
                ..SearchParams::default()
            });
            for predictor in [(0, 0), (16, -8), (-30, 18)] {
                let a = fast.find(&source, &reference, 8, 8, predictor).unwrap();
                let b = baseline.find(&source, &reference, 8, 8, predictor).unwrap();
                assert_eq!((a.0, a.2), (b.0, b.2));
                assert!(a.1 <= b.1 + 9);
            }
        }
    }

    #[test]
    fn dispatched_cost_matches_scalar_bilinear_at_all_phases_and_edges() {
        let mut picture = Picture::new(32, 24, 0).unwrap();
        let mut view = picture.plane_mut(PlaneIndex::Y).view_mut();
        for y in 0..24 {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                *sample = (x * 113 + y * 43 + x * y * 7) as u8;
            }
        }
        let plane = picture.plane(PlaneIndex::Y);
        let dsp = Dsp::new();
        for (x, y) in [(0, 0), (8, 8), (24, 16)] {
            let source = plane.region(x as isize, y as isize, 8, 8).unwrap();
            for row in (-18..=18).step_by(2) {
                for col in (-18..=18).step_by(2) {
                    let mut predicted = [0; 64];
                    motion::predict_bilinear(
                        plane,
                        x as i32,
                        y as i32,
                        row,
                        col,
                        0,
                        8,
                        8,
                        &mut predicted,
                    )
                    .unwrap();
                    let expected: u32 = (0..64)
                        .map(|i| {
                            let difference =
                                i32::from(source.row(i / 8)[i % 8]) - i32::from(predicted[i]);
                            (difference * difference) as u32
                        })
                        .sum();
                    assert_eq!(
                        distortion(&dsp, &source, plane, x, y, (row, col)).unwrap(),
                        expected
                    );
                }
            }
        }
    }
}
