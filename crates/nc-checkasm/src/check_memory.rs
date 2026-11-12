//! Memory-kernel boundaries: every cache-line alignment and masked tail,
//! untouched destination padding, and SSE totals crossing signed/u32 limits.
use crate::check::CheckReport;
use nc_common::{BorderStores, PlaneView, PlaneViewMut};
use nc_dsp::Dsp;

pub(crate) fn check(candidate: &Dsp, reference: &Dsp, report: &mut CheckReport) {
    for offset in 0..64 {
        for len in [0, 1, 31, 32, 63, 64, 65, 127, 128, 129, 255] {
            let src: Vec<_> = (0..len).map(|i| (i * 37 + 17) as u8).collect();
            for copy in [false, true] {
                let run = |dsp: &Dsp| {
                    let mut out = vec![0xa5; offset + len + 65];
                    let span = &mut out[offset..offset + len];
                    if copy {
                        dsp.copy(span, &src);
                    } else {
                        dsp.fill(span, 91);
                    }
                    dsp.finish();
                    out
                };
                record(
                    report,
                    candidate,
                    run(candidate) == run(reference),
                    "border alignment/tail",
                );
            }
        }
    }
    for w in 0..=129 {
        let (ss, ds, h) = (w + 3, w + 7, 3);
        let src: Vec<_> = (0..1 + (h - 1) * ss + w)
            .map(|i| (i * 17 + 31) as u8)
            .collect();
        let src = PlaneView::new(&src[1..], ss, w, h).unwrap();
        let run = |dsp: &Dsp| {
            let mut out = vec![0xa5; 3 + h * ds];
            let mut dst = PlaneViewMut::new(&mut out[3..], ds, w, h).unwrap();
            dsp.copy_plane(&src, &mut dst);
            out
        };
        record(
            report,
            candidate,
            run(candidate) == run(reference),
            "plane copy tail/padding",
        );
    }
    for w in [32767, 32768, 65535, 65536, 65537, 70000] {
        let a = vec![0; w];
        let b = vec![255; w];
        let a = PlaneView::new(&a, w, w, 1).unwrap();
        let b = PlaneView::new(&b, w, w, 1).unwrap();
        record(
            report,
            candidate,
            candidate.sse(&a, &b) == w as u64 * 255 * 255,
            "SSE wide total",
        );
    }
}
fn record(report: &mut CheckReport, dsp: &Dsp, same: bool, what: &str) {
    report.cases += 1;
    if !same {
        report.failures.push(format!("{} {what}", dsp.isa()));
    }
}
