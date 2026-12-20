//! Independent prepared-reference fixtures for general intra and ISP prediction.
use crate::{Dsp, VvcIntraMode};
#[test]
#[ignore = "requires pinned VVdeC D_PRED trace (NC_VVC_GENERAL_PRED_TRACE)"]
fn official_general_predictions() {
    let trace =
        std::fs::read_to_string(std::env::var("NC_VVC_GENERAL_PRED_TRACE").unwrap()).unwrap();
    let dsp = Dsp::new();
    let mut meta = Vec::new();
    let mut edge = Vec::new();
    let mut count = [0; 3];
    for line in trace.lines() {
        let values = |s: &str| {
            s.split_whitespace()
                .map(|v| v.parse::<i32>().unwrap())
                .collect::<Vec<_>>()
        };
        if let Some(s) = line.strip_prefix("NC_META ") {
            meta = values(s);
        }
        if let Some(s) = line.strip_prefix("NC_EDGE ") {
            edge = values(s);
        }
        if let Some(s) = line.strip_prefix("NC_PRED ") {
            let expected = values(s);
            assert_eq!(&edge[..6], &expected[..6]);
            let size = (edge[3] as usize, edge[4] as usize);
            let direction = edge[5] as u8;
            let top = &edge[7..7 + meta[4] as usize];
            let left = &edge[7 + meta[4] as usize..];
            let mut output = vec![0; size.0 * size.1];
            let category = if meta[0] != 0 {
                dsp.vvc_intra_predict_isp(
                    (meta[2] as usize, meta[3] as usize),
                    size,
                    direction,
                    top,
                    left,
                    edge[6],
                    &mut output,
                );
                0
            } else if meta[1] != 0 {
                // The MRL trace's prepared buffer includes the offset line.
                continue;
            } else {
                let mode = match direction {
                    0 => VvcIntraMode::Planar,
                    1 => VvcIntraMode::Dc,
                    _ => VvcIntraMode::Angular {
                        direction,
                        luma: edge[0] == 0,
                    },
                };
                dsp.vvc_intra_predict_rect(size, mode, top, left, edge[6], &mut output);
                if size.0 == 64 || size.1 == 64 { 1 } else { 2 }
            };
            let actual: Vec<_> = output.into_iter().map(i32::from).collect();
            assert_eq!(
                actual,
                expected[6..],
                "block {:?} metadata {meta:?}",
                &edge[..6]
            );
            count[category] += 1;
        }
    }
    eprintln!(
        "matched ISP={}, 64-point={}, ordinary={}",
        count[0], count[1], count[2]
    );
    assert!(count[0] > 0 && count.iter().sum::<usize>() > 100);
}

#[test]
fn rectangular_predictions_match_the_scalar_reference_on_every_tier() {
    // The 8-bit rectangular route (`Dsp::vvc_intra_predict_rect`): the
    // 16-bit lane kernel at 8 bits, narrowed, against the scalar reference,
    // over every shape, direction and plane, from textured references.
    let scalar = Dsp::with_isa(crate::Isa::Scalar).unwrap();
    let edge: Vec<i32> = (0..128).map(|i| (i * 37 + (i * i) % 23) % 256).collect();
    let sides = [2, 4, 8, 16, 32, 64];
    for dsp in crate::Isa::ALL.into_iter().filter_map(Dsp::with_isa) {
        for (width, height) in sides
            .iter()
            .flat_map(|&w| sides.iter().map(move |&h| (w, h)))
            .filter(|&(w, h)| w != h && w * h >= 16)
        {
            let modes =
                [VvcIntraMode::Planar, VvcIntraMode::Dc]
                    .into_iter()
                    .chain((2..=66).flat_map(|direction| {
                        [true, false].map(|luma| VvcIntraMode::Angular { direction, luma })
                    }));
            for mode in modes {
                let top = &edge[..2 * width];
                let left = &edge[128 - 2 * height..];
                let mut want = vec![0u8; width * height];
                let mut got = vec![0u8; width * height];
                scalar.vvc_intra_predict_rect((width, height), mode, top, left, 91, &mut want);
                dsp.vvc_intra_predict_rect((width, height), mode, top, left, 91, &mut got);
                assert_eq!(got, want, "{:?} {width}x{height} {mode:?}", dsp.isa());
            }
        }
    }
}
