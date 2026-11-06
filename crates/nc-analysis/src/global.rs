//! Global (camera) motion: a translation + zoom model fitted to the coarse
//! motion field.
//!
//! Model, in luma samples, with (x, y) measured from the picture centre:
//!
//! ```text
//!   mv_x = tx + zoom * x
//!   mv_y = ty + zoom * y
//! ```
//!
//! This covers pans, tilts and dolly/zoom moves (drones, handheld). The fit
//! is least squares over textured coarse blocks only (flat blocks match
//! anywhere, so their vectors are noise), repeated a few times with outliers
//! (independently moving objects) removed. The result seeds every block's
//! candidate list; AV1 could later signal it as a global motion model.

use crate::grid::Grid;
use crate::motion::{COARSE_SCALE, MotionBlock};
use crate::mv::Mv;
use crate::preanalysis::BlockStats;

/// Minimum mean variance (per sample) of a coarse block's area for its
/// vector to be trusted. Provisional.
const MIN_TEXTURE_VARIANCE: f64 = 4.0;
/// Refits with outliers removed.
const ROBUST_ITERATIONS: usize = 3;
/// Points further than this many median residuals from the fit are outliers...
const OUTLIER_MEDIAN_FACTOR: f64 = 2.5;
/// ...but residuals below this (in luma samples) are never outliers.
const OUTLIER_MIN_RESIDUAL: f64 = 2.0;
/// Fewer inliers than this and the model is not trusted.
const MIN_POINTS: usize = 8;

/// A fitted global motion model.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GlobalMotion {
    /// Horizontal translation, luma samples.
    pub tx: f32,
    /// Vertical translation, luma samples.
    pub ty: f32,
    /// Zoom: displacement per sample of distance from the centre.
    pub zoom: f32,
    /// Fraction of the trusted blocks the final fit explains (0 if no model).
    pub inlier_fraction: f32,
    centre_x: f32,
    centre_y: f32,
}

impl GlobalMotion {
    /// No camera motion.
    pub const NONE: GlobalMotion = GlobalMotion {
        tx: 0.0,
        ty: 0.0,
        zoom: 0.0,
        inlier_fraction: 0.0,
        centre_x: 0.0,
        centre_y: 0.0,
    };

    /// The model's vector at luma position (`x`, `y`), rounded to whole samples.
    #[must_use]
    pub fn mv_at(&self, x: f32, y: f32) -> Mv {
        let mx = self.tx + self.zoom * (x - self.centre_x);
        let my = self.ty + self.zoom * (y - self.centre_y);
        Mv::new(mx.round() as i16, my.round() as i16)
    }
}

/// One observation: block centre relative to the picture centre, and its vector.
#[derive(Debug, Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
    u: f64,
    v: f64,
}

/// Fit the model to `coarse` (quarter-resolution vectors) using the 8x8
/// `stats` grid to judge texture. `width` x `height` is the luma size.
#[must_use]
pub fn fit(
    coarse: &Grid<MotionBlock>,
    stats: &Grid<BlockStats>,
    width: usize,
    height: usize,
) -> GlobalMotion {
    let (centre_x, centre_y) = (width as f64 / 2.0, height as f64 / 2.0);
    let coarse_luma = f64::from(crate::motion::BLOCK as u16) * f64::from(COARSE_SCALE);
    let mut points: Vec<Point> = coarse
        .positions()
        .filter(|&(c, r)| is_textured(stats, c, r))
        .map(|(c, r)| {
            let mv = coarse.get(c, r).mv.scaled(COARSE_SCALE);
            Point {
                x: (c as f64 + 0.5) * coarse_luma - centre_x,
                y: (r as f64 + 0.5) * coarse_luma - centre_y,
                u: f64::from(mv.x),
                v: f64::from(mv.y),
            }
        })
        .collect();
    let trusted = points.len();
    if trusted < MIN_POINTS {
        return GlobalMotion::NONE;
    }

    let mut model = solve(&points);
    for _ in 0..ROBUST_ITERATIONS {
        let mut residuals: Vec<f64> = points.iter().map(|p| residual(model, p)).collect();
        let median = median(&mut residuals);
        let limit = OUTLIER_MIN_RESIDUAL.max(OUTLIER_MEDIAN_FACTOR * median);
        points.retain(|p| residual(model, p) <= limit);
        if points.len() < MIN_POINTS {
            return GlobalMotion::NONE;
        }
        model = solve(&points);
    }
    let (tx, ty, zoom) = model;
    GlobalMotion {
        tx: tx as f32,
        ty: ty as f32,
        zoom: zoom as f32,
        inlier_fraction: points.len() as f32 / trusted as f32,
        centre_x: centre_x as f32,
        centre_y: centre_y as f32,
    }
}

/// Mean variance of the 8x8 blocks covered by coarse block (`c`, `r`).
fn is_textured(stats: &Grid<BlockStats>, c: usize, r: usize) -> bool {
    let per = COARSE_SCALE as usize;
    let mut sum = 0.0;
    let mut count = 0.0;
    for row in r * per..(r + 1) * per {
        for col in c * per..(c + 1) * per {
            if let Some(b) = stats.try_get(col as isize, row as isize) {
                sum += f64::from(b.sum_sq_dev) / 64.0;
                count += 1.0;
            }
        }
    }
    count > 0.0 && sum / count >= MIN_TEXTURE_VARIANCE
}

/// Least-squares (tx, ty, zoom). From the normal equations: with
/// n points, X = sum x, Y = sum y, R = sum (x^2 + y^2),
/// P = sum (x u + y v), U = sum u, V = sum v:
/// zoom = (P - (U X + V Y) / n) / (R - (X^2 + Y^2) / n),
/// tx = (U - zoom X) / n, ty = (V - zoom Y) / n.
fn solve(points: &[Point]) -> (f64, f64, f64) {
    let n = points.len() as f64;
    let (mut sx, mut sy, mut su, mut sv, mut r, mut p) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for q in points {
        sx += q.x;
        sy += q.y;
        su += q.u;
        sv += q.v;
        r += q.x * q.x + q.y * q.y;
        p += q.x * q.u + q.y * q.v;
    }
    let denominator = r - (sx * sx + sy * sy) / n;
    let zoom = if denominator.abs() > f64::EPSILON {
        (p - (su * sx + sv * sy) / n) / denominator
    } else {
        0.0
    };
    ((su - zoom * sx) / n, (sv - zoom * sy) / n, zoom)
}

fn residual((tx, ty, zoom): (f64, f64, f64), p: &Point) -> f64 {
    (tx + zoom * p.x - p.u).abs() + (ty + zoom * p.y - p.v).abs()
}

fn median(values: &mut [f64]) -> f64 {
    let mid = values.len() / 2;
    values.select_nth_unstable_by(mid, f64::total_cmp);
    values[mid]
}
