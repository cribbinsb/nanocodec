//! Unit tests of spatial scalability (`spatial.rs` and its modules).

use super::*;
use crate::config::{Codec, StreamSignal};
use crate::params::ParamOverrides;
use crate::rate_control::LayerShare;
use crate::spatial::rate_split::{
    KEY_MAX_FINER_THAN_BASE, MOVING_STARTUP_KEY_MAX_LEAD, MOVING_STARTUP_KEY_MIN_LEAD,
};
use crate::{FrameRate, RateControlConfig};
use std::collections::HashSet;

fn sample_config() -> EncoderConfig {
    let mut params = ParamOverrides::default();
    params.set("spatial.layers", 2.0);
    EncoderConfig {
        codec: Codec::Av1,
        width: 1280,
        height: 720,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 120,
        intra_period: 30,
        temporal_layers: 1,
        block_log2: 6,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    }
}

#[test]
fn scalability_modes_parse_and_map_layers() {
    for (name, s, t, key) in [
        ("L1T1", 1, 1, false),
        ("l1t2", 1, 2, false),
        ("L1T3", 1, 3, false),
        ("L2T1", 2, 1, false),
        ("l2t2", 2, 2, false),
        ("L2T3", 2, 3, false),
        ("L2T1_KEY", 2, 1, true),
        ("l2t2_key", 2, 2, true),
        ("L2T3_KEY", 2, 3, true),
        ("L3T1", 3, 1, false),
        ("l3t2", 3, 2, false),
        ("L3T3", 3, 3, false),
        ("L3T1_KEY", 3, 1, true),
        ("l3t2_key", 3, 2, true),
        ("L3T3_KEY", 3, 3, true),
    ] {
        let mode = ScalabilityMode::parse(name).unwrap();
        assert_eq!(
            (
                mode.spatial_layers(),
                mode.temporal_layers(),
                mode.is_key_mode()
            ),
            (s, t, key)
        );
        assert_eq!(ScalabilityMode::parse(mode.as_str()), Some(mode));
    }
    assert!(ScalabilityMode::parse("L1T1_KEY").is_none());
    assert!(ScalabilityMode::parse("L4T1").is_none());
    assert!(ScalabilityMode::parse("L2T4").is_none());
    assert!(ScalabilityMode::parse("L3T4").is_none());
}

#[test]
fn base_and_three_layer_dimensions_cover_dyadic_and_custom_ratios() {
    assert_eq!(base_layer_size((1280, 720), 0.5).unwrap(), (640, 360));
    assert_eq!(base_layer_size((1280, 720), 2.0 / 3.0).unwrap(), (854, 480));
    assert_eq!(base_layer_size((1280, 720), 0.6667).unwrap(), (854, 480));
    assert_eq!(base_layer_size((1280, 720), 0.8).unwrap(), (1024, 576));
    assert_eq!(base_layer_size((1280, 720), 1.0).unwrap(), (1280, 720));
    assert!(base_layer_size((2, 720), 0.5).is_err());

    assert_eq!(
        three_layer_sizes((1280, 720), 0.25, 0.5).unwrap(),
        [(320, 180), (640, 360), (1280, 720)]
    );
    assert_eq!(
        three_layer_sizes((1280, 720), 0.375, 2.0 / 3.0).unwrap(),
        [(480, 270), (854, 480), (1280, 720)]
    );
    assert_eq!(
        three_layer_sizes((1884, 64), 0.25, 0.5).unwrap(),
        [(472, 16), (942, 32), (1884, 64)]
    );
    assert!(three_layer_sizes((1280, 720), 0.6, 0.5).is_err());
    assert!(three_layer_sizes((6, 720), 0.25, 0.5).is_err());
}

#[test]
fn spatial_config_rejects_incompatible_tools_and_invalid_three_layer_combos() {
    let base = sample_config();
    assert!(
        SpatialConfig::from_encoder_config(&base, true)
            .unwrap()
            .is_some()
    );
    assert!(matches!(
        SpatialConfig::from_encoder_config(&base, false),
        Err(ConfigError::SpatialScalability(_))
    ));
    for (param, value) in [
        ("ltr.interval", 10.0),
        ("refresh.period", 30.0),
        ("refs.second", 1.0),
        ("resolution.adaptive", 1.0),
    ] {
        let mut cfg = base.clone();
        cfg.params.set(param, value);
        assert!(
            SpatialConfig::from_encoder_config(&cfg, true).is_err(),
            "{param}={value} must be rejected with spatial layers"
        );
    }

    // 3-layer rejected on max_spatial_layers == 2 (e.g. VP9), with enhancement_interval > 1,
    // or when s0_rate_share + s1_rate_share > 0.90:
    let mut l3 = sample_config();
    l3.params.set("spatial.layers", 3.0);
    let ok_l3 = SpatialConfig::from_encoder_config_max(&l3, 3)
        .unwrap()
        .unwrap();
    assert_eq!(ok_l3.layers, 3);
    assert_eq!(ok_l3.layer_sizes, vec![(320, 180), (640, 360), (1280, 720)]);
    assert!(matches!(
        SpatialConfig::from_encoder_config_max(&l3, 2),
        Err(ConfigError::SpatialScalability(_))
    ));
    let mut l3_decim = l3.clone();
    l3_decim.params.set("spatial.enhancement_interval", 2.0);
    assert!(matches!(
        SpatialConfig::from_encoder_config_max(&l3_decim, 3),
        Err(ConfigError::SpatialScalability(_))
    ));
    let mut l3_shares = l3;
    l3_shares.params.set("spatial.s0_rate_share", 0.45);
    l3_shares.params.set("spatial.s1_rate_share", 0.50);
    assert!(matches!(
        SpatialConfig::from_encoder_config_max(&l3_shares, 3),
        Err(ConfigError::SpatialScalability(_))
    ));
}

/// Verify that for EVERY operating point advertised in `operating_points`,
/// filtering coded layer pictures by `idc` leaves a self-contained stream
/// whose `referenced_pictures` were all kept earlier!
fn assert_all_operating_points_reference_closed(
    temporal_layers: u8,
    enhancement_interval: u32,
    inter_layer: InterLayerMode,
) {
    let mut s =
        SpatialStructure::with_layers(2, temporal_layers, enhancement_interval, inter_layer, None);
    let ops = build_operating_points(
        (854, 480),
        (1280, 720),
        FrameRate { num: 30, den: 1 },
        temporal_layers,
        enhancement_interval,
        inter_layer.active_on_inter_unit(),
    );
    let mut tus = Vec::new();
    for tu in 0..36 {
        tus.push(s.next_temporal_unit_layers(tu == 0 || tu == 18, 2));
    }
    assert_eq!(ops[0].max_spatial_id, 1);
    assert_eq!(ops[0].max_temporal_id, temporal_layers - 1);
    assert_eq!(ops.last().unwrap().idc, 0x0101);

    for op in &ops {
        let in_op = |p: &SpatialLayerPlan| {
            ((op.idc >> p.temporal_id) & 1 != 0) && ((op.idc >> (8 + p.spatial_id)) & 1 != 0)
        };
        let mut decoded: HashSet<u64> = HashSet::new();
        for tu in &tus {
            for plan in tu.layer_plans() {
                if in_op(plan) {
                    for dep in plan.referenced_pictures.iter() {
                        assert!(
                            decoded.contains(&dep),
                            "OP {:#x} missing S{} dep {dep} at TU {}",
                            op.idc,
                            plan.spatial_id,
                            tu.tu_index
                        );
                    }
                    decoded.insert(plan.picture_index);
                }
            }
        }
    }
}

#[test]
fn operating_points_are_closed_across_all_modes_and_intervals() {
    for temporal_layers in 1..=3 {
        for inter_layer in [
            InterLayerMode::Off,
            InterLayerMode::On,
            InterLayerMode::KeyOnly,
        ] {
            for interval in [1, 2, 3, 4, 5, 6, 8] {
                assert_all_operating_points_reference_closed(
                    temporal_layers,
                    interval,
                    inter_layer,
                );
            }
        }
    }
}

#[test]
fn three_layer_dpb_map_and_operating_points_are_closed_across_l3t1_l3t2_l3t3() {
    assert_eq!(spatial_pool_slots(2, InterLayerMode::On), 5);
    assert_eq!(spatial_pool_slots(3, InterLayerMode::On), 8);
    assert_eq!(spatial_pool_slots(2, InterLayerMode::KeyOnly), 4);
    assert_eq!(spatial_pool_slots(3, InterLayerMode::KeyOnly), 6);
    assert_eq!(inter_layer_scratch_slot(2, 0), 4);
    assert_eq!(inter_layer_scratch_slot(3, 0), 6);
    assert_eq!(inter_layer_scratch_slot(3, 1), 7);

    for temporal_layers in 1..=3 {
        for inter_layer in [
            InterLayerMode::Off,
            InterLayerMode::On,
            InterLayerMode::KeyOnly,
        ] {
            let mut s = SpatialStructure::with_layers(3, temporal_layers, 1, inter_layer, None);
            let ops = build_three_layer_operating_points(
                [(320, 180), (640, 360), (1280, 720)],
                FrameRate { num: 30, den: 1 },
                temporal_layers,
            );
            assert_eq!(ops.len(), usize::from(temporal_layers) * 3);
            assert_eq!(ops[0].max_spatial_id, 2);
            assert_eq!(ops[0].max_temporal_id, temporal_layers - 1);
            assert_eq!(ops.last().unwrap().idc, 0x0101);

            let mut tus = Vec::new();
            for tu in 0..36 {
                // Exercise S2-only repair on TU 9, S1 repair on TU 15, S2 drop on TU 21,
                // and key TU on TU 24:
                if tu == 9 {
                    s.request_layer_repair(2);
                } else if tu == 15 {
                    s.request_layer_repair(1);
                }
                let kept = if tu == 21 { 2 } else { 3 };
                let plan = s.next_temporal_unit_layers(tu == 0 || tu == 24, kept);
                if temporal_layers == 3 && inter_layer == InterLayerMode::On && tu == 1 {
                    // Disposable T2 TU in L3T3: S0 -> slot 6, S1 -> slot 7, S2 -> NONE!
                    assert_eq!(
                        plan.base.references.refresh,
                        SlotMask::only(inter_layer_scratch_slot(3, 0))
                    );
                    let s1 = plan.upper[0].unwrap();
                    assert_eq!(
                        s1.references.refresh,
                        SlotMask::only(inter_layer_scratch_slot(3, 1))
                    );
                    assert_eq!(
                        s1.references.secondary,
                        Some(ReferenceLink {
                            slot: inter_layer_scratch_slot(3, 0),
                            distance: 0,
                        })
                    );
                    let s2 = plan.upper[1].unwrap();
                    assert_eq!(s2.references.refresh, SlotMask::NONE);
                    assert_eq!(
                        s2.references.secondary,
                        Some(ReferenceLink {
                            slot: inter_layer_scratch_slot(3, 1),
                            distance: 0,
                        })
                    );
                }
                if temporal_layers == 3 && inter_layer == InterLayerMode::KeyOnly && tu == 1 {
                    // Disposable T2 TU in L3T3_KEY: scratch slots 6, 7 stay completely unused!
                    assert_eq!(plan.base.references.refresh, SlotMask::NONE);
                    let s1 = plan.upper[0].unwrap();
                    assert_eq!(s1.references.refresh, SlotMask::NONE);
                    assert_eq!(s1.references.secondary, None);
                    let s2 = plan.upper[1].unwrap();
                    assert_eq!(s2.references.refresh, SlotMask::NONE);
                    assert_eq!(s2.references.secondary, None);
                }
                tus.push(plan);
            }

            for op in &ops {
                let in_op = |p: &SpatialLayerPlan| {
                    ((op.idc >> p.temporal_id) & 1 != 0)
                        && ((op.idc >> (8 + p.spatial_id)) & 1 != 0)
                };
                let mut decoded: HashSet<u64> = HashSet::new();
                for tu in &tus {
                    for plan in tu.layer_plans() {
                        if in_op(plan) {
                            for dep in plan.referenced_pictures.iter() {
                                assert!(
                                    decoded.contains(&dep),
                                    "L3T{temporal_layers} (inter={inter_layer:?}) OP {:#x} missing S{} dep {dep} at TU {}",
                                    op.idc,
                                    plan.spatial_id,
                                    tu.tu_index
                                );
                            }
                            decoded.insert(plan.picture_index);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn ksvc_three_layer_single_layer_forwarding_is_reference_closed() {
    for temporal_layers in 1..=3 {
        let mut s =
            SpatialStructure::with_layers(3, temporal_layers, 1, InterLayerMode::KeyOnly, None);
        let ops = build_three_layer_operating_points(
            [(320, 180), (640, 360), (1280, 720)],
            FrameRate { num: 30, den: 1 },
            temporal_layers,
        );
        let mut tus = Vec::new();
        for tu in 0..36 {
            if tu == 9 {
                s.request_layer_repair(2);
            } else if tu == 15 {
                s.request_layer_repair(1);
            }
            let kept = if tu == 21 { 2 } else { 3 };
            tus.push(s.next_temporal_unit_layers(tu == 0 || tu == 24, kept));
        }
        // A K-SVC receiver targeting `max_s` receives `{S0..=max_s}` on key TUs and
        // `{max_s}` ONLY on every non-key TU (including S1/S2 repair TUs).
        for op in &ops {
            let mut decoded: HashSet<u64> = HashSet::new();
            for tu in &tus {
                for plan in tu.layer_plans() {
                    let in_time = (op.idc >> plan.temporal_id) & 1 != 0;
                    let in_ksvc = if tu.key_unit {
                        plan.spatial_id <= op.max_spatial_id
                    } else {
                        plan.spatial_id == op.max_spatial_id
                    };
                    if in_time && in_ksvc {
                        for dep in plan.referenced_pictures.iter() {
                            assert!(
                                decoded.contains(&dep),
                                "L3T{temporal_layers}_KEY single-layer receiver OP {:#x} missing S{} dep {dep} at TU {}",
                                op.idc,
                                plan.spatial_id,
                                tu.tu_index
                            );
                        }
                        decoded.insert(plan.picture_index);
                    }
                }
            }
        }
    }
}

#[test]
fn l2t1_l2t2_l2t3_slot_isolation_and_key_units() {
    let mut s = SpatialStructure::with_layers(2, 3, 1, InterLayerMode::On, None);
    let tu0 = s.next_temporal_unit_layers(true, 2);
    assert_eq!(
        (tu0.base.frame_type, tu0.base.intra_only),
        (FrameType::Key, false)
    );
    assert_eq!(tu0.base.references.refresh, SlotMask::ALL);
    let enh0 = tu0.upper[0].unwrap();
    assert_eq!(
        (enh0.frame_type, enh0.intra_only),
        (FrameType::Inter, false)
    );
    assert_eq!(enh0.references.reference.slot, BASE_SLOT_OFFSET);
    assert_eq!(enh0.references.secondary, None);
    assert_eq!(enh0.references.refresh, ENHANCEMENT_TEMPORAL_SLOTS);
    assert_eq!(
        enh0.referenced_pictures.iter().collect::<Vec<_>>(),
        vec![tu0.base.picture_index]
    );

    let tu1 = s.next_temporal_unit_layers(false, 2);
    assert_eq!(tu1.base.temporal_id, 2);
    assert_eq!(tu1.base.references.refresh, INTER_LAYER_SCRATCH_MASK);
    let enh1 = tu1.upper[0].unwrap();
    assert_eq!(enh1.temporal_id, 2);
    assert_eq!(enh1.references.refresh, SlotMask::NONE);
    assert!(ENHANCEMENT_TEMPORAL_SLOTS.contains(enh1.references.reference.slot));
    assert_eq!(
        enh1.references.secondary,
        Some(ReferenceLink {
            slot: INTER_LAYER_SCRATCH_SLOT,
            distance: 0,
        })
    );

    let mut indep = SpatialStructure::with_layers(2, 2, 1, InterLayerMode::Off, None);
    let k0 = indep.next_temporal_unit_layers(true, 2);
    let e0 = k0.upper[0].unwrap();
    assert_eq!((e0.frame_type, e0.intra_only), (FrameType::Key, true));
    assert_eq!(e0.references.refresh, ENHANCEMENT_TEMPORAL_SLOTS);
    assert_eq!(e0.referenced_pictures, ReferencedFrames::NONE);
}

#[test]
fn decimated_enhancement_cadence_and_enhancement_first_drops() {
    let mut s = SpatialStructure::with_layers(2, 1, 6, InterLayerMode::On, None);
    let mut coded_s1 = Vec::new();
    for tu in 0..19 {
        let drop_s1 = tu == 12;
        let plan = s.next_temporal_unit_layers(tu == 0, if drop_s1 { 1 } else { 2 });
        if let Some(enh) = plan.upper[0] {
            coded_s1.push((tu, enh.references.reference.distance));
        }
    }
    assert_eq!(coded_s1, vec![(0, 1), (6, 6), (18, 6)]);
}

#[test]
fn rate_split_and_combined_cbr_buffer_handle_720p5_bursts() {
    let mut total = RateControlConfig::new(500_000);
    total.buffer_ms = 1000;
    let [base, enh] = split_rate_control(
        total,
        &[0.40, 0.60],
        FrameRate { num: 30, den: 1 },
        300,
        6,
        InterLayerMode::On,
    )
    .unwrap()[..] else {
        panic!("two layer budgets");
    };
    assert_eq!(base.config.target_bps, 200_000);
    assert_eq!(enh.config.target_bps, 300_000);
    assert_eq!(base.frame_rate, FrameRate { num: 30, den: 1 });
    assert_eq!(enh.frame_rate, FrameRate { num: 30, den: 6 });
    assert_eq!((base.intra_period, enh.intra_period), (300, 50));
    assert_eq!(enh.config.keyframe_boost, 1.0);

    let mut cbr =
        CombinedCbrBuffer::with_share_caps(total, FrameRate { num: 30, den: 1 }, &[0.35, 0.65]);
    for tu in 0..150 {
        let s0_bits = 6_666;
        let s1_bits = if tu % 6 == 0 { 60_000 } else { 0 };
        cbr.observe_tu(s0_bits + s1_bits, None, true);
    }
    assert_eq!(cbr.buffer_overflows(), 0);
    assert_eq!(cbr.peak_tu_bits(), 66_666);
    assert!((cbr.actual_bps() - 500_000.0).abs() < 100.0);
}

#[test]
fn combined_buffer_drains_untimed_units_at_the_changed_frame_rate() {
    let mut cbr = CombinedCbrBuffer::with_share_caps(
        RateControlConfig::new(500_000),
        FrameRate { num: 30, den: 1 },
        &[0.35, 0.65],
    );
    cbr.set_frame_rate(FrameRate { num: 15, den: 1 });
    for _ in 0..15 {
        cbr.observe_tu(10_000, None, true);
    }
    // 15 units of 1/15 s: one second, 150 kbit.
    assert!((cbr.actual_bps() - 150_000.0).abs() < 1.0);
}

#[test]
fn three_layer_rate_split_and_upward_bit_flow_conserve_total_budget() {
    let mut total = RateControlConfig::new(600_000);
    total.buffer_ms = 1000;
    total.peak_bps = Some(1_200_000);
    let shares = [0.12, 0.25, 0.63];
    let [s0, s1, s2] = split_rate_control(
        total,
        &shares,
        FrameRate { num: 30, den: 1 },
        300,
        1,
        InterLayerMode::On,
    )
    .unwrap()[..] else {
        panic!("three layer budgets");
    };
    assert_eq!(
        s0.config.target_bps + s1.config.target_bps + s2.config.target_bps,
        600_000
    );
    assert_eq!(s0.config.target_bps, 72_000);
    assert_eq!(s1.config.target_bps, 150_000);
    assert_eq!(s2.config.target_bps, 378_000);

    let mut cbr = CombinedCbrBuffer::with_share_caps(total, FrameRate { num: 30, den: 1 }, &shares);
    for _ in 0..8 {
        cbr.observe_step_inter_layer_hit_rate(0, 4, 100);
        cbr.observe_step_inter_layer_hit_rate(1, 4, 100);
    }
    // Static scene: both S0 (180p) and S1 (360p) undershoot, flowing unspent bits to S2 (720p):
    let u0_nom = 72_000.0 / 30.0; // 2400 bits
    let u1_nom = 150_000.0 / 30.0; // 5000 bits
    let u2_nom = 378_000.0 / 30.0; // 12600 bits
    let u0 = cbr.reallocate_unspent_lower_bits(0, u0_nom, 0.0, 400);
    assert!(u0 > 1_000.0);
    let (r1, carry_s2) = cbr.split_s0_reallocation_for_s1(u0, 0.95, 640 * 360, Some(150));
    let f1 = cbr.reallocate_unspent_lower_bits(1, u1_nom, r1, 1_200);
    let to_s2 = carry_s2 + f1;
    assert!(
        to_s2 > 2_500.0,
        "S2 must receive unspent S0 + S1 bits ({to_s2})"
    );
    let drain_sum = (u0_nom - u0) + (u1_nom + r1 - f1) + (u2_nom + to_s2);
    assert!((drain_sum - 600_000.0 / 30.0).abs() < 1e-6);
}

#[test]
fn layer_peaks_split_in_proportion_to_their_targets() {
    let mut total = RateControlConfig::new(600_000);
    total.peak_bps = Some(1_200_000);
    for interval in [1, 6] {
        let [base, enh] = split_rate_control(
            total,
            &[0.35, 0.65],
            FrameRate { num: 30, den: 1 },
            300,
            interval,
            InterLayerMode::On,
        )
        .unwrap()[..] else {
            panic!("two layer budgets");
        };
        assert_eq!(base.config.peak_bps, Some(420_000));
        assert_eq!(enh.config.peak_bps, Some(780_000));
    }
}

fn facts(droppable: bool, controller_drop: bool, floor: f64) -> LayerDropFacts {
    LayerDropFacts {
        droppable,
        controller_drop,
        floor_bits: Some(floor),
    }
}

#[test]
fn unit_drop_drops_s2_then_s1_before_s0() {
    let room = |limit: f64| move |bits: f64| bits > limit;
    let calm = (facts(true, false, 1_000.0), facts(true, false, 4_000.0));
    assert_eq!(
        decide_unit_drop_layers(false, false, &[true, true], &[calm.0, calm.1], room(0.0)),
        SpatialUnitDrop::KeepLayers(2)
    );
    assert_eq!(
        decide_unit_drop_layers(true, true, &[true, true], &[calm.0, calm.1], room(0.0)),
        SpatialUnitDrop::KeepLayers(2)
    );
    assert_eq!(
        decide_unit_drop_layers(
            true,
            false,
            &[true, true],
            &[calm.0, calm.1],
            room(10_000.0)
        ),
        SpatialUnitDrop::KeepLayers(2)
    );
    assert_eq!(
        decide_unit_drop_layers(true, false, &[true, true], &[calm.0, calm.1], room(2_000.0)),
        SpatialUnitDrop::KeepLayers(1)
    );
    assert_eq!(
        decide_unit_drop_layers(true, false, &[true, true], &[calm.0, calm.1], room(500.0)),
        SpatialUnitDrop::Unit
    );
    let base_wants = (facts(true, true, 1_000.0), facts(true, false, 4_000.0));
    assert_eq!(
        decide_unit_drop_layers(
            true,
            false,
            &[true, true],
            &[base_wants.0, base_wants.1],
            room(10_000.0)
        ),
        SpatialUnitDrop::KeepLayers(2)
    );
    assert_eq!(
        decide_unit_drop_layers(
            true,
            false,
            &[true, false],
            &[base_wants.0, base_wants.1],
            room(10_000.0)
        ),
        SpatialUnitDrop::Unit
    );
    let pinned = (facts(true, true, 1_000.0), facts(false, true, 4_000.0));
    assert_eq!(
        decide_unit_drop_layers(true, false, &[true, true], &[pinned.0, pinned.1], room(0.0)),
        SpatialUnitDrop::KeepLayers(2)
    );
    let enh_wants = (facts(true, false, 1_000.0), facts(true, true, 4_000.0));
    assert_eq!(
        decide_unit_drop_layers(
            true,
            false,
            &[true, true],
            &[enh_wants.0, enh_wants.1],
            room(10_000.0)
        ),
        SpatialUnitDrop::KeepLayers(1)
    );

    // 3-layer top-down dropping: S0=800, S1=2200, S2=6000 (total 9000):
    let l3_due = [true, true, true];
    let l3_calm = [
        facts(true, false, 800.0),
        facts(true, false, 2_200.0),
        facts(true, false, 6_000.0),
    ];
    // Room 10_000: keep all 3 layers.
    assert_eq!(
        decide_unit_drop_layers(true, false, &l3_due, &l3_calm, room(10_000.0)),
        SpatialUnitDrop::KeepLayers(3)
    );
    // Room 4_000: S0+S1+S2 (9000) overflows, S0+S1 (3000) fits -> drop S2 only!
    assert_eq!(
        decide_unit_drop_layers(true, false, &l3_due, &l3_calm, room(4_000.0)),
        SpatialUnitDrop::KeepLayers(2)
    );
    // Room 1_500: S0+S1 (3000) also overflows, S0 (800) fits -> drop S2 and S1, keep S0!
    assert_eq!(
        decide_unit_drop_layers(true, false, &l3_due, &l3_calm, room(1_500.0)),
        SpatialUnitDrop::KeepLayers(1)
    );
    // Room 400: even S0 overflows -> drop Unit!
    assert_eq!(
        decide_unit_drop_layers(true, false, &l3_due, &l3_calm, room(400.0)),
        SpatialUnitDrop::Unit
    );
    // S1 wants to drop on its own while S2 does NOT: S2 stays so S1 must stay too!
    let s1_only_wants = [
        facts(true, false, 800.0),
        facts(true, true, 2_200.0),
        facts(true, false, 6_000.0),
    ];
    assert_eq!(
        decide_unit_drop_layers(true, false, &l3_due, &s1_only_wants, room(10_000.0)),
        SpatialUnitDrop::KeepLayers(3)
    );
}

#[test]
fn enhancement_clock_reports_explicit_intervals_only_off_cadence() {
    let nominal = 1.0 / 30.0;
    let mut clock = EnhancementClock::default();
    for _ in 0..6 {
        clock.advance(None, nominal);
    }
    assert_eq!(clock.take(6), None);
    for _ in 0..7 {
        clock.advance(None, nominal);
    }
    let seven = clock.take(6).expect("off cadence");
    assert!((seven - 7.0 * nominal).abs() < 1e-12);
    clock.advance(Some(0.1), nominal);
    assert_eq!(clock.take(1), Some(0.1));
}

#[test]
fn per_layer_loss_distinguishes_s0_key_s1_repair_s2_repair_and_non_reference_tus() {
    let mut s = SpatialStructure::with_layers(3, 3, 1, InterLayerMode::On, None);
    let _tu0 = s.next_temporal_unit_layers(true, 3);
    let _tu1 = s.next_temporal_unit_layers(false, 3); // T2 non-reference
    let _tu2 = s.next_temporal_unit_layers(false, 3); // T1 reference

    // Losing T2 (TU 1) needs no repair on any layer.
    assert!(!s.needs_layer_repair(0, 1));
    assert!(!s.needs_layer_repair(1, 1));
    assert!(!s.needs_layer_repair(2, 1));

    // Losing S2 only on TU 2 repairs S2 from same-TU S1 while keeping S0 and S1 temporal!
    assert!(s.needs_layer_repair(2, 2));
    s.request_layer_repair(2);
    assert!(!s.needs_layer_repair(2, 2));
    assert!(s.needs_layer_repair(1, 2));
    let tu3 = s.next_temporal_unit_layers(false, 1);
    assert!(!tu3.key_unit);
    assert_eq!(tu3.repair_from_layer, Some(2));
    let s1_3 = tu3.upper[0].unwrap();
    let s2_3 = tu3.upper[1].unwrap();
    assert!(!s1_3.enhancement_repair);
    assert!(s1_3.references.secondary.is_some()); // S1 still uses temporal + S0!
    assert!(s2_3.enhancement_repair);
    assert_eq!(s2_3.references.secondary, None); // S2 predicts solely from S1!
    assert_eq!(s2_3.references.refresh, TOP_ENHANCEMENT_TEMPORAL_SLOTS);
    assert_eq!(
        s2_3.referenced_pictures.iter().collect::<Vec<_>>(),
        vec![s1_3.picture_index]
    );

    // Losing S1 on TU 3 repairs BOTH S1 (from S0) and S2 (from repaired S1)!
    assert!(s.needs_layer_repair(1, 3));
    s.request_layer_repair(1);
    let tu4 = s.next_temporal_unit_layers(false, 1);
    assert_eq!(tu4.repair_from_layer, Some(1));
    let s1_4 = tu4.upper[0].unwrap();
    let s2_4 = tu4.upper[1].unwrap();
    assert!(s1_4.enhancement_repair);
    assert!(s2_4.enhancement_repair);
    assert_eq!(
        s1_4.referenced_pictures.iter().collect::<Vec<_>>(),
        vec![tu4.base.picture_index]
    );
    assert_eq!(
        s2_4.referenced_pictures.iter().collect::<Vec<_>>(),
        vec![s1_4.picture_index]
    );

    // Independent layers (inter_layer=0) repair S1 with an INTRA_ONLY_FRAME.
    let mut indep = SpatialStructure::with_layers(2, 1, 6, InterLayerMode::Off, None);
    let _ = indep.next_temporal_unit_layers(true, 2);
    let _ = indep.next_temporal_unit_layers(false, 2);
    assert!(!indep.needs_layer_repair(1, 1));
    assert!(indep.needs_layer_repair(1, 0));
    indep.request_layer_repair(1);
    let repair_tu = indep.next_temporal_unit_layers(false, 2);
    assert!(!repair_tu.key_unit);
    assert_eq!(repair_tu.repair_from_layer, Some(1));
    let enh_rep = repair_tu.upper[0].unwrap();
    assert_eq!(
        (enh_rep.frame_type, enh_rep.intra_only),
        (FrameType::Key, true)
    );
    assert_eq!(enh_rep.references.refresh, ENHANCEMENT_TEMPORAL_SLOTS);
    assert_eq!(enh_rep.referenced_pictures, ReferencedFrames::NONE);
}

#[test]
fn ksvc_per_layer_loss_repairs_only_the_affected_spatial_layer() {
    let mut ksvc = SpatialStructure::with_layers(3, 3, 1, InterLayerMode::KeyOnly, None);
    let k_tu0 = ksvc.next_temporal_unit_layers(true, 3);
    let k_s1_0 = k_tu0.upper[0].unwrap();
    let k_s2_0 = k_tu0.upper[1].unwrap();
    assert_eq!(
        (k_s1_0.frame_type, k_s1_0.intra_only),
        (FrameType::Inter, false)
    );
    assert_eq!(
        k_s1_0.referenced_pictures.iter().collect::<Vec<_>>(),
        vec![k_tu0.base.picture_index]
    );
    assert_eq!(
        (k_s2_0.frame_type, k_s2_0.intra_only),
        (FrameType::Inter, false)
    );
    assert_eq!(
        k_s2_0.referenced_pictures.iter().collect::<Vec<_>>(),
        vec![k_s1_0.picture_index]
    );
    let _k_tu1 = ksvc.next_temporal_unit_layers(false, 3); // T2
    let _k_tu2 = ksvc.next_temporal_unit_layers(false, 3); // T1
    assert!(ksvc.needs_layer_repair(2, 2));
    ksvc.request_layer_repair(2);
    let k_tu3 = ksvc.next_temporal_unit_layers(false, 3);
    assert_eq!(k_tu3.base.temporal_id, 0);
    assert_eq!(k_tu3.base.frame_type, FrameType::Inter);
    assert_eq!(k_tu3.base.references.refresh, BASE_TEMPORAL_SLOTS);
    let k_s1_3 = k_tu3.upper[0].unwrap();
    assert!(!k_s1_3.enhancement_repair);
    assert_eq!(
        (k_s1_3.frame_type, k_s1_3.intra_only),
        (FrameType::Inter, false)
    );
    assert_eq!(k_s1_3.temporal_id, 0);
    assert_eq!(k_s1_3.references.secondary, None);
    assert_eq!(
        k_s1_3.referenced_pictures.iter().collect::<Vec<_>>(),
        vec![k_s1_0.picture_index]
    );
    let k_s2_3 = k_tu3.upper[1].unwrap();
    assert!(k_s2_3.enhancement_repair);
    assert_eq!(k_s2_3.temporal_id, 0);
    assert_eq!(
        (k_s2_3.frame_type, k_s2_3.intra_only),
        (FrameType::Key, true)
    );
    assert_eq!(k_s2_3.references.refresh, TOP_ENHANCEMENT_TEMPORAL_SLOTS);
    assert_eq!(k_s2_3.referenced_pictures, ReferencedFrames::NONE);

    // TU 4 is disposable T2; TU 5 is referenced T1 -> losing S1 on TU 5 repairs ONLY S1 on TU 6!
    let _k_tu4 = ksvc.next_temporal_unit_layers(false, 3); // T2
    assert!(!ksvc.needs_layer_repair(1, 4));
    let _k_tu5 = ksvc.next_temporal_unit_layers(false, 3); // T1
    assert!(ksvc.needs_layer_repair(1, 5));
    ksvc.request_layer_repair(1);
    let k_tu6 = ksvc.next_temporal_unit_layers(false, 3);
    let k_s1_6 = k_tu6.upper[0].unwrap();
    let k_s2_6 = k_tu6.upper[1].unwrap();
    assert!(k_s1_6.enhancement_repair);
    assert_eq!(
        (k_s1_6.frame_type, k_s1_6.intra_only),
        (FrameType::Key, true)
    );
    assert_eq!(k_s1_6.referenced_pictures, ReferencedFrames::NONE);
    assert!(!k_s2_6.enhancement_repair);
    assert_eq!(
        (k_s2_6.frame_type, k_s2_6.intra_only),
        (FrameType::Inter, false)
    );
    assert_eq!(k_s2_6.references.secondary, None);
    assert_eq!(
        k_s2_6.referenced_pictures.iter().collect::<Vec<_>>(),
        vec![k_s2_3.picture_index]
    );
}

fn share_request(spatial_id: u8, key: bool) -> ShareRequest {
    ShareRequest {
        spatial_id,
        key,
        from_lower_key: spatial_id > 0 && key,
        has_coded_upper_layer: spatial_id == 0,
        layer_index: 0,
        inter_layer: InterLayerMode::On,
        enhancement_interval: 1,
        interval: None,
        ceiling: 1.0,
        prior_layer_bits: 0,
        lower_quantizer: 100,
        reallocated_bits: 0.0,
        static_fraction: 0.0,
        layer_pixels: 640 * 360,
        upper_inter_level: None,
        startup_profile: None,
    }
}

#[test]
fn layer_shares_follow_the_combined_buffer_plan() {
    let cbr = CombinedCbrBuffer::with_share_caps(
        RateControlConfig::new(500_000),
        FrameRate { num: 30, den: 1 },
        &[0.35, 0.65],
    );
    assert_eq!(cbr.plan_share(&share_request(0, true)), LayerShare::WHOLE);

    let inter_s1 = ShareRequest {
        prior_layer_bits: 4_000,
        reallocated_bits: 1_500.0,
        ..share_request(1, false)
    };
    let share = cbr.plan_share(&inter_s1);
    assert_eq!(share.reallocated_bits, 1_500.0);
    assert_eq!(share.room_bits, cbr.remaining_tu_room(None, 1.0, 4_000));
    assert_eq!(share.key_anchor, None);

    let moving = ShareRequest {
        startup_profile: Some((4.0, 0.05)),
        ..share_request(1, true)
    };
    let share = cbr.plan_share(&moving);
    assert!(share.clear_key_loan);
    assert_eq!(
        share.key_anchor.map(|a| (a.min, a.max)),
        Some((
            100 + MOVING_STARTUP_KEY_MIN_LEAD,
            100 + MOVING_STARTUP_KEY_MAX_LEAD
        ))
    );
    let still = ShareRequest {
        startup_profile: Some((0.2, 0.9)),
        ..share_request(1, true)
    };
    let share = cbr.plan_share(&still);
    assert!(!share.clear_key_loan);
    assert_eq!(
        share.key_anchor.map(|a| a.min),
        Some(100 - KEY_MAX_FINER_THAN_BASE)
    );
}

#[test]
fn static_aware_rate_split_caps_s0_and_reallocates_unspent_bits_to_s1() {
    let mut total = RateControlConfig::new(500_000);
    total.buffer_ms = 1000;
    let mut cbr =
        CombinedCbrBuffer::with_share_caps(total, FrameRate { num: 30, den: 1 }, &[0.35, 0.65]);
    for _ in 0..10 {
        cbr.observe_step_inter_layer_hit_rate(0, 5, 100);
    }
    let base_pixels = 640 * 360;
    let (static_share, static_scale, min_q) =
        cbr.plan_lower_layer_inter_constraints(0, 0.95, base_pixels, Some(160));
    assert!(
        (0.15..=0.21).contains(&static_share),
        "static share should drop near the 0.15 floor, got {static_share}"
    );
    assert!(static_scale < 0.60);
    assert!(
        min_q.unwrap() >= 156,
        "static S0 quantizer should be floored near S1 (160), got {min_q:?}"
    );

    let s0_nominal = 500_000.0 * 0.35 / 30.0;
    let s1_nominal = 500_000.0 * 0.65 / 30.0;
    let s0_actual = 2_000u64;
    let reallocated = cbr.reallocate_unspent_lower_bits(0, s0_nominal, 0.0, s0_actual);
    assert!(reallocated > 2_500.0);
    let combined_drain = (s0_nominal - reallocated) + (s1_nominal + reallocated);
    assert!((combined_drain - 500_000.0 / 30.0).abs() < 1e-6);

    let low_cbr = CombinedCbrBuffer::with_share_caps(
        RateControlConfig::new(150_000),
        FrameRate { num: 30, den: 1 },
        &[0.35, 0.65],
    );
    let (low_share, _, low_min_q) =
        low_cbr.plan_lower_layer_inter_constraints(0, 0.95, base_pixels, Some(160));
    assert!(
        low_share > static_share,
        "low-bitrate guard should raise S0 floor ({low_share} vs {static_share})"
    );
    assert!(low_min_q.unwrap() < min_q.unwrap());

    for _ in 0..10 {
        cbr.observe_step_inter_layer_hit_rate(0, 40, 100);
    }
    let (active_share, active_scale, active_min_q) =
        cbr.plan_lower_layer_inter_constraints(0, 0.05, base_pixels, Some(160));
    assert!((active_share - 0.35).abs() < 1e-6);
    assert!((active_scale - 1.0).abs() < 1e-6);
    assert_eq!(active_min_q, None);
}

#[test]
fn key_only_rate_shares_and_combined_buffer_reallocation() {
    let mut cfg = sample_config();
    cfg.params.set("spatial.base_rate_share", 0.35);
    cfg.params.set("spatial.s0_rate_share", 0.08);
    cfg.params.set("spatial.s1_rate_share", 0.26);
    cfg.params.set("spatial.inter_layer", 2.0);
    let sp2 = SpatialConfig::from_encoder_config_max(&cfg, 3)
        .unwrap()
        .unwrap();
    assert!(
        (sp2.layer_rate_shares[0] - f64::from(SpatialParams::default().key_base_rate_share)).abs()
            < 1e-6
    );

    cfg.params.set("spatial.layers", 3.0);
    let sp3 = SpatialConfig::from_encoder_config_max(&cfg, 3)
        .unwrap()
        .unwrap();
    assert!(
        (sp3.layer_rate_shares[0] - f64::from(SpatialParams::default().key_s0_rate_share)).abs()
            < 1e-6
    );
    assert!(
        (sp3.layer_rate_shares[1] - f64::from(SpatialParams::default().key_s1_rate_share)).abs()
            < 1e-6
    );

    let cbr = CombinedCbrBuffer::with_share_caps(
        RateControlConfig::new(500_000),
        FrameRate { num: 30, den: 1 },
        &sp2.layer_rate_shares,
    )
    .with_inter_layer(InterLayerMode::KeyOnly);
    let static_s0 = ShareRequest {
        inter_layer: InterLayerMode::KeyOnly,
        static_fraction: 0.95,
        upper_inter_level: Some(160),
        ..share_request(0, false)
    };
    let s0_share = cbr.plan_share(&static_s0);
    assert!(s0_share.budget_scale < 0.70);
    assert!(s0_share.min_inter_quantizer.is_some());

    let moving_key = ShareRequest {
        inter_layer: InterLayerMode::KeyOnly,
        startup_profile: Some((4.0, 0.05)),
        ..share_request(1, true)
    };
    let key_share = cbr.plan_share(&moving_key);
    assert!(key_share.clear_key_loan);
    assert_eq!(
        key_share.key_anchor.map(|a| (a.min, a.max)),
        Some((
            100 + MOVING_STARTUP_KEY_MIN_LEAD,
            100 + MOVING_STARTUP_KEY_MAX_LEAD
        ))
    );
}

#[test]
fn spatial_hq_slots_stay_disjoint_from_temporal_and_scratch_slots() {
    for (nl, tl, il) in [
        (2u8, 1u8, InterLayerMode::On),
        (2, 3, InterLayerMode::On),
        (2, 1, InterLayerMode::KeyOnly),
        (2, 3, InterLayerMode::KeyOnly),
        (3, 1, InterLayerMode::On),
        (3, 3, InterLayerMode::On),
        (3, 1, InterLayerMode::KeyOnly),
        (3, 3, InterLayerMode::KeyOnly),
    ] {
        let mut occupied = 0u8;
        for s in 0..nl {
            let temporal = if tl == 1 && s == 0 {
                1u8 << layer_slot_offset(s)
            } else {
                layer_temporal_slots(s).0
            };
            occupied |= temporal;
        }
        if tl > 1 && il.active_on_inter_unit() {
            for step in 0..(nl - 1) {
                occupied |= 1u8 << inter_layer_scratch_slot(nl, step);
            }
        }
        if tl > 1 && nl == 2 {
            occupied |= (1u8 << 4) | (1u8 << 5);
        }
        let mut hq_mask = 0u8;
        for s in 0..nl {
            if let Some(slot) = spatial_hq_slot(nl, tl, il, s) {
                assert!(slot < MAX_REFERENCE_SLOTS);
                let bit = 1u8 << slot;
                assert_eq!(
                    occupied & bit,
                    0,
                    "HQ slot {slot} collides on nl={nl} tl={tl} il={il:?} s={s}"
                );
                assert_eq!(
                    hq_mask & bit,
                    0,
                    "duplicate HQ slot {slot} on nl={nl} tl={tl} il={il:?}"
                );
                hq_mask |= bit;
            }
        }
    }
    assert_eq!(spatial_hq_slot(3, 3, InterLayerMode::On, 0), None);
    assert_eq!(spatial_hq_slot(3, 1, InterLayerMode::KeyOnly, 0), Some(1));
    assert_eq!(spatial_hq_slot(3, 1, InterLayerMode::KeyOnly, 1), Some(6));
    assert_eq!(spatial_hq_slot(3, 1, InterLayerMode::KeyOnly, 2), Some(7));
}

#[test]
fn update_layer_references_preserves_primary_picture_index() {
    let mut sched = SpatialStructure::with_layers(2, 1, 1, InterLayerMode::KeyOnly, None);
    let hq_slot = spatial_hq_slot(2, 1, InterLayerMode::KeyOnly, 1).unwrap();

    // Key TU 0: S0 pic 0, S1 pic 1 refreshes HQ slot.
    let mut tu0 = sched.next_temporal_unit_layers(true, 2);
    let s1_tu0 = tu0.upper[0].as_mut().unwrap();
    let mut refs0 = s1_tu0.references;
    refs0.refresh = SlotMask(refs0.refresh.0 | SlotMask::only(hq_slot).0);
    sched.update_layer_references(s1_tu0, refs0);
    assert_eq!(
        s1_tu0.referenced_pictures.iter().collect::<Vec<_>>(),
        vec![0]
    );

    // Inter TU 1: S1 pic 3 references S1 pic 1 (primary).
    let tu1 = sched.next_temporal_unit_layers(false, 2);
    assert_eq!(
        tu1.upper[0]
            .as_ref()
            .unwrap()
            .referenced_pictures
            .iter()
            .collect::<Vec<_>>(),
        vec![1]
    );

    // Inter TU 2: S1 pic 5 references S1 pic 3 (primary) + S1 pic 1 (HQ secondary), never itself (5).
    let mut tu2 = sched.next_temporal_unit_layers(false, 2);
    let s1_tu2 = tu2.upper[0].as_mut().unwrap();
    let mut refs2 = s1_tu2.references;
    refs2.secondary = Some(ReferenceLink {
        slot: hq_slot,
        distance: 2,
    });
    sched.update_layer_references(s1_tu2, refs2);
    assert_eq!(
        s1_tu2.referenced_pictures.iter().collect::<Vec<_>>(),
        vec![3, 1]
    );

    // Full SVC: S0 key HQ-slot refresh must not overwrite S1's slot_picture.
    let mut full = SpatialStructure::with_layers(2, 1, 1, InterLayerMode::On, None);
    let s0_hq = spatial_hq_slot(2, 1, InterLayerMode::On, 0).unwrap();
    let mut f_tu0 = full.next_temporal_unit_layers(true, 2);
    let mut s0_refs = f_tu0.base.references;
    s0_refs.refresh = SlotMask(s0_refs.refresh.0 | SlotMask::only(s0_hq).0);
    full.update_layer_references(&mut f_tu0.base, s0_refs);
    let f_tu1 = full.next_temporal_unit_layers(false, 2);
    assert_eq!(
        f_tu1.upper[0]
            .as_ref()
            .unwrap()
            .referenced_pictures
            .iter()
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
}

/// Codes `count` temporal units of a two-layer, interval-one scheduler from
/// `key` (a key unit when set), observing `still` after each; the temporal
/// ids of each layer.
fn layer_temporal_ids(
    s: &mut SpatialStructure,
    count: usize,
    key: bool,
    still: Option<crate::structure::StillObservation>,
) -> [Vec<u8>; 2] {
    let mut ids = [Vec::new(), Vec::new()];
    for i in 0..count {
        let plan = s.next_temporal_unit_layers(key && i == 0, 2);
        for (sid, layer) in ids.iter_mut().enumerate() {
            layer.push(
                plan.layer(sid as u8)
                    .expect("both layers coded")
                    .temporal_id,
            );
        }
        s.observe_motion(crate::structure::tests::still_signal(still));
    }
    ids
}

#[test]
fn a_scene_cut_forgets_the_noisy_still_evidence_of_every_layer() {
    use crate::structure::tests::{NOISY, noise_rule};
    let noisy_still = || {
        let mut s = SpatialStructure::with_layers(2, 3, 1, InterLayerMode::On, Some(noise_rule()));
        // A measured noisy still: both layers' vetoes hold (the first
        // mini-GOP was chosen before any evidence).
        let ids = layer_temporal_ids(&mut s, 12, true, Some(NOISY));
        for layer in &ids {
            assert!(layer[4..].iter().all(|&t| t == 0), "{ids:?}");
        }
        s
    };
    // A cut, its observation dropped: the first mini-GOP after it, chosen
    // before fresh evidence, layers on every layer.
    let mut cut = noisy_still();
    cut.forget_still_evidence();
    let ids = layer_temporal_ids(&mut cut, 4, true, None);
    for layer in &ids {
        assert!(layer.iter().any(|&t| t > 0), "{ids:?}");
    }
    // A periodic key keeps the scene's evidence: every layer stays flat.
    let mut periodic = noisy_still();
    let ids = layer_temporal_ids(&mut periodic, 4, true, None);
    for layer in &ids {
        assert!(layer.iter().all(|&t| t == 0), "{ids:?}");
    }
}
