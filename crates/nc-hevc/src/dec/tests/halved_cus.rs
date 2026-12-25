//! Streams with CUs of two prediction units (`hevc.rect_partitions`), chosen by
//! the partition search or at random, decode to the encoder's reconstruction.

use super::browser_tests::config;
use super::round_trips::compare;
use super::*;
use crate::HevcBackend;
use nc_encoder::{Encoder, EncoderConfig};

/// A stream that tries halves of every size, with `extra` parameters.
fn halves_config(extra: &[(&str, f32)]) -> EncoderConfig {
    let mut settings = config(136, 72, 30, false);
    settings.intra_period = 12;
    for &(name, value) in [
        ("hevc.rect_partitions", 1.0),
        ("planner.rd_split", 1.0),
        ("rate.aq_strength", 3.0),
        // Every shape of every size, coded to its end.
        ("planner.shape_gain", 0.0),
        ("planner.shape_max_log2", 7.0),
        ("planner.shape_rank_ratio", 0.0),
    ]
    .iter()
    .chain(extra)
    {
        settings.params.set(name, value);
    }
    settings
}

/// Bands 24 rows high and 40 columns wide that move apart: no quadtree
/// node follows their edges.
fn banded(frame: usize) -> Picture {
    let mut picture = Picture::new(136, 72, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let scale = 1 + usize::from(plane != PlaneIndex::Y);
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                let (lx, ly) = (x * scale, y * scale);
                let speed = (ly / 24 + lx / 40) % 3;
                let (u, v) = (lx + frame * speed, ly + frame * (speed / 2));
                *sample = (((u * 23) ^ (v * 17)) % 151 + (u * v / 97) % 60) as u8;
            }
        }
    }
    picture
}

/// CUs of two prediction units (`hevc.rect_partitions`): chosen by the
/// partition search, with bi-prediction, a second reference and block QPs,
/// and at random, every stream decodes to the
/// encoder's reconstruction.
#[test]
fn halved_cus_decode_exactly() {
    let code = |settings: EncoderConfig| {
        let mut encoder = Encoder::<HevcBackend>::new(settings).unwrap();
        let mut decoder = Decoder::new();
        let mut halves = 0;
        let packets = (0..10)
            .map(|frame| {
                let packet = encoder.encode(&banded(frame));
                halves += encoder.backend().halved_cus();
                compare(
                    &decoder.decode(&packet.data).unwrap(),
                    encoder.reconstruction(),
                );
                packet.data
            })
            .collect::<Vec<_>>();
        (packets, halves)
    };
    let pairs = [("decision.bi_pair", 1.0), ("refs.second", 1.0)];
    let bound = [pairs[0], pairs[1], ("planner.shape_rank_ratio", 0.95)];
    let gated = [
        ("planner.shape_gain", 16.0),
        ("planner.shape_max_log2", 4.0),
        ("planner.shape_rank_ratio", 0.98),
    ];
    for extra in [&[][..], &pairs[..], &pairs[1..], &bound[..], &gated[..]] {
        let (packets, halves) = code(halves_config(extra));
        assert!(halves > 0, "{extra:?}: no CU was halved");
        // A discarded coding leaves nothing behind.
        let mut recoded = halves_config(extra);
        recoded.params.set("debug.recode_identity", 1.0);
        assert_eq!(packets, code(recoded).0, "{extra:?}");
    }
    for seed in 1..=8 {
        let mut random = halves_config(&pairs);
        random.params.set("debug.random_decisions", seed as f32);
        assert!(code(random).1 > 0, "seed {seed}: no CU was halved");
    }
}

/// Halves share a residual and have no skip of their own: a label dump
/// with static trials records none for them, and codes the same stream.
#[test]
fn halved_cus_have_no_static_trials() {
    // CUs of 32x32 and up: the static test covers whole 16x16 units.
    let least = [("planner.inter_min_log2", 5.0)];
    let code = |labelled: bool| {
        let mut encoder = Encoder::<HevcBackend>::new(halves_config(&least)).unwrap();
        if labelled {
            let config = nc_encoder::labels::LabelConfig {
                clock: || 0,
                tools: Vec::new(),
                intra_trials: false,
                static_trials: true,
                cells: false,
                plan_terms: false,
                node_tool: None,
            };
            encoder.enable_labels(config).unwrap();
        }
        let packets: Vec<_> = (0..10).map(|i| encoder.encode(&banded(i)).data).collect();
        (packets, encoder.take_labels())
    };
    let (packets, labels) = code(true);
    assert_eq!(packets, code(false).0);
    let covered = |log2: [u8; 2]| log2[0] != log2[1] && log2.iter().all(|&side| side >= 4);
    let leaves = labels.iter().flat_map(|frame| &frame.leaves);
    let halves: Vec<_> = leaves.filter(|leaf| covered(leaf.log2)).collect();
    assert!(!halves.is_empty(), "no 32x32 CU was halved");
    assert!(halves.iter().all(|half| half.static_trial.is_none()));
}
