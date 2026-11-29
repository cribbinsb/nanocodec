//! Dense AV1 level packing and base contexts, including signed extremes,
//! coefficients past EOB and all padded edges.
use crate::{check::CheckReport, rng::Rng};
use nc_dsp::{Av1DenseLevels, Dsp};

pub(crate) fn check(candidate: &Dsp, reference: &Dsp, rng: &mut Rng, report: &mut CheckReport) {
    let candidate = Av1DenseLevels::for_dsp(candidate);
    let reference = Av1DenseLevels::for_dsp(reference);
    check_square::<6, 36>(candidate, reference, rng, report);
    check_square::<10, 100>(candidate, reference, rng, report);
    check_square::<18, 324>(candidate, reference, rng, report);
}

fn check_square<const STRIDE: usize, const SIZE: usize>(
    kernel: Av1DenseLevels,
    scalar: Av1DenseLevels,
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    let side = STRIDE - Av1DenseLevels::REACH;
    let area = side * side;
    let mut levels = [0i16; SIZE];
    let mut order = [0u16; SIZE];
    for (position, value) in order[..area].iter_mut().enumerate() {
        *value = (position + 1) as u16;
    }
    for eob in 0..=area {
        for (i, level) in levels[..area].iter_mut().enumerate() {
            *level = match (i + eob) % 8 {
                0 => i16::MIN,
                1 => i16::MAX,
                2 => 0,
                3 => 1,
                4 => -2,
                _ => rng.next_u64() as i16,
            };
        }
        for i in (1..area).rev() {
            order.swap(i, rng.below(i + 1));
        }
        let mut expected_magnitudes = [0; SIZE];
        let mut actual_magnitudes = [0; SIZE];
        let expected =
            scalar.prepare::<STRIDE, SIZE>(&levels, &order, eob as u16, &mut expected_magnitudes);
        let actual =
            kernel.prepare::<STRIDE, SIZE>(&levels, &order, eob as u16, &mut actual_magnitudes);
        report.cases += 1;
        if expected != actual || expected_magnitudes != actual_magnitudes {
            report
                .failures
                .push(format!("dense AV1 level map {side}×{side} at eob {eob}"));
        }
    }
}
