//! Small scalar motion-search baseline for VP9's first forward coding path.
//!
//! This is a correctness baseline, not a tuned realtime preset. Integer search
//! spans four pixels around zero and the predictor, then refines to quarter pel.
use crate::{motion, tables};
use nc_common::decode::Result;
use nc_common::{Picture, PlaneIndex};

pub(crate) fn search(
    source: &Picture,
    reference: &Picture,
    x: usize,
    y: usize,
    predictor: (i32, i32),
    qindex: u8,
) -> Result<(i32, i32)> {
    const INTEGER_RADIUS: i32 = 4;
    let view = source.plane(PlaneIndex::Y).view();
    let step = i64::from(tables::AC_QUANT[usize::from(qindex)]);
    let lambda = (step * step / 64).max(1);
    let mut prediction = [0; 64];
    let mut cost = |mv: (i32, i32)| -> Result<i64> {
        motion::predict_bilinear(
            reference.plane(PlaneIndex::Y),
            x as i32,
            y as i32,
            mv.0,
            mv.1,
            0,
            8,
            8,
            &mut prediction,
        )?;
        let mut distortion = 0i64;
        for row in 0..8 {
            for col in 0..8 {
                let diff =
                    i64::from(view.row(y + row)[x + col]) - i64::from(prediction[row * 8 + col]);
                distortion += diff * diff;
            }
        }
        let rate = if mv == (0, 0) {
            1
        } else {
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
        };
        Ok(distortion + lambda * rate)
    };
    let mut best = (0, 0);
    let mut best_cost = cost(best)?;
    for center in [(0, 0), predictor] {
        for row in -INTEGER_RADIUS..=INTEGER_RADIUS {
            for col in -INTEGER_RADIUS..=INTEGER_RADIUS {
                let candidate = (
                    center.0.div_euclid(8) * 8 + row * 8,
                    center.1.div_euclid(8) * 8 + col * 8,
                );
                // Bound the baseline search and syntax differences independently of content.
                if candidate.0.abs() > 256 || candidate.1.abs() > 256 {
                    continue;
                }
                let value = cost(candidate)?;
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
                let candidate = (center.0 + row, center.1 + col);
                let value = cost(candidate)?;
                if value < best_cost {
                    best_cost = value;
                    best = candidate;
                }
            }
        }
    }
    Ok(best)
}
