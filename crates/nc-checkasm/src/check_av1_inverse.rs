//! AV1 inverse transforms of every size and type (`Dsp::av1_inverse_add`)
//! against scalar: random, sparse, DC-only and extreme coefficients on a
//! random prediction inside a larger plane (stride and bounds), plus
//! per-size benchmarks of the kinds the decoder meets beyond square DCT.

use crate::{BenchResult, CheckReport, rng::Rng};
use nc_common::PlaneViewMut;
use nc_dsp::{Av1TxSize, Av1TxType, Dsp};

/// Coefficient patterns per (size, type).
const PATTERNS: usize = 5;
/// Extra columns right of the block and rows below it, which must not
/// change.
const MARGIN: usize = 3;

fn coefficient(pattern: usize, index: usize, rng: &mut Rng) -> i32 {
    match pattern {
        0 => i32::from(rng.next_u64() as u16 as i16),
        1 => rng.below(512) as i32 - 256,
        2 if rng.below(8) == 0 => rng.below(8192) as i32 - 4096,
        3 if index == 0 => i32::from(rng.next_u64() as u16 as i16),
        4 if index.is_multiple_of(2) => i32::from(i16::MAX),
        4 => i32::from(i16::MIN),
        _ => 0,
    }
}

pub(crate) fn check(
    candidate: &Dsp,
    reference: &Dsp,
    iterations: usize,
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    for size in Av1TxSize::ALL {
        let (w, h) = (size.width(), size.height());
        let stride = w + MARGIN;
        for kind in Av1TxType::ALL.into_iter().filter(|kind| kind.fits(size)) {
            for pattern in 0..PATTERNS {
                for _ in 0..iterations.max(1) {
                    let coeffs: Vec<i32> = (0..size.coded_area())
                        .map(|i| coefficient(pattern, i, rng))
                        .collect();
                    let eob = if pattern == 3 { 1 } else { size.coded_area() };
                    let mut expected = vec![0u8; stride * (h + MARGIN)];
                    rng.fill(&mut expected);
                    let mut actual = expected.clone();
                    for (dsp, pixels) in [(reference, &mut expected), (candidate, &mut actual)] {
                        let mut dst = PlaneViewMut::new(pixels, stride, w, h).expect("plane");
                        dsp.av1_inverse_add(size, kind, &coeffs, eob, &mut dst);
                    }
                    report.cases += 1;
                    if actual != expected {
                        report.failures.push(format!(
                            "av1_inverse_add {w}x{h} {kind:?} pattern={pattern}"
                        ));
                    }
                }
            }
        }
    }
}

/// Benchmarked kinds with their kernel names: both ADSTs, identity, and
/// the DCT (only rectangles run the new driver for it).
const BENCH_KINDS: [(Av1TxType, &str); 3] = [
    (Av1TxType::AdstAdst, "av1_inverse_adst_adst"),
    (Av1TxType::Idtx, "av1_inverse_idtx"),
    (Av1TxType::DctDct, "av1_inverse_dct_dct"),
];

pub(crate) fn bench(dsp: &Dsp, results: &mut Vec<BenchResult>) {
    let mut rng = Rng::new(0x1A7);
    let coeffs: Vec<i32> = (0..32 * 32).map(|_| rng.below(512) as i32 - 256).collect();
    let mut pixels = vec![128u8; 64 * 64];
    for size in Av1TxSize::ALL {
        let (w, h) = (size.width(), size.height());
        for (kind, name) in BENCH_KINDS {
            if !kind.fits(size) {
                continue;
            }
            results.push(BenchResult {
                kernel: name,
                size: (w, h),
                isa: dsp.isa(),
                ns_per_call: crate::bench::time(|| {
                    let mut dst = PlaneViewMut::new(&mut pixels, w, w, h).expect("plane");
                    dsp.av1_inverse_add(size, kind, &coeffs, size.coded_area(), &mut dst);
                    u32::from(pixels[0])
                }),
            });
        }
    }
}
