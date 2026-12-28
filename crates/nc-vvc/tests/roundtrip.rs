//! Engine integration, bounded subset decoding and unsupported configurations.
use nc_common::{Picture, PlaneIndex, yuv};
use nc_encoder::{
    Codec, Encoder, EncoderConfig, FrameRate, FrameType, ParamOverrides, RateControlConfig,
    StreamSignal,
};
use nc_vvc::{Decoder, VvcBackend};

fn config(width: usize, height: usize, quantizer: u32) -> EncoderConfig {
    EncoderConfig {
        codec: Codec::Vvc,
        width,
        height,
        quantizer,
        frame_rate: FrameRate { num: 30, den: 1 },
        intra_period: 1,
        temporal_layers: 1,
        block_log2: 5,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        // Some tests code repeated pictures.
        params: ParamOverrides::default().coding_every_frame(),
    }
}
fn source(w: usize, h: usize, frame: usize) -> Picture {
    let mut p = Picture::new(w, h, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = p.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, s) in view.row_mut(y).iter_mut().enumerate() {
                *s = match frame {
                    0 => 0,
                    1 => 255,
                    _ => ((x * 23 + y * 7 + frame * 31 + plane as usize * 53) ^ (x * y)) as u8,
                };
            }
        }
    }
    p
}
fn bytes(p: &Picture) -> Vec<u8> {
    let mut out = Vec::new();
    yuv::write_frame(&mut out, p).unwrap();
    out
}

#[test]
fn shared_engine_roundtrips_crops_extremes_and_quantizers() {
    for (w, h) in [(2, 2), (32, 32), (34, 66), (128, 96)] {
        for qp in [0, 1, 22, 37, 51, 63] {
            let mut encoder = Encoder::<VvcBackend>::new(config(w, h, qp)).unwrap();
            let mut decoder = Decoder::new();
            for frame in 0..4 {
                let packet = encoder.encode(&source(w, h, frame));
                assert_eq!(packet.metadata.frame_type, FrameType::Key);
                let decoded = decoder.decode(&packet.data).unwrap();
                assert_eq!(
                    bytes(&decoded),
                    bytes(encoder.reconstruction()),
                    "{w}x{h} QP{qp} frame{frame}"
                );
                // Every packet is an independently decodable IDR.
                assert_eq!(
                    bytes(&decoded),
                    bytes(&Decoder::new().decode(&packet.data).unwrap())
                );
            }
        }
    }
}

/// The chroma policy's slice offsets follow the last picture's luma/chroma
/// error ratio, with block quantizers and without, and each picture decodes
/// to the reconstruction, on the own-stream path and (two layers) the
/// general one. A discarded coding's ratio reaches no later picture.
#[test]
fn chroma_offsets_that_follow_the_error_ratio_decode_exactly() {
    for (layers, block_qp) in [(1, 0.0), (1, 1.0), (2, 0.0)] {
        let coded = |gap_slope: f32, recoded: f32| {
            let mut config = config(64, 64, 34);
            config.intra_period = 30;
            config.temporal_layers = layers;
            config.params.set("chroma.policy", 2.0);
            config.params.set("chroma.gap_slope", gap_slope);
            config.params.set("rate.aq_strength", block_qp);
            config.params.set("debug.recode_identity", recoded);
            let mut encoder = Encoder::<VvcBackend>::new(config).unwrap();
            let mut decoder = Decoder::new();
            (2..10)
                .map(|frame| {
                    let packet = encoder.encode(&source(64, 64, frame));
                    let decoded = decoder.decode(&packet.data).unwrap();
                    let same = bytes(&decoded) == bytes(encoder.reconstruction());
                    assert!(same, "{layers} layers, AQ {block_qp}, frame {frame}");
                    packet.data
                })
                .collect::<Vec<_>>()
        };
        let following = coded(0.25, 0.0);
        assert_ne!(following, coded(0.0, 0.0), "the ratio moved no offset");
        assert_eq!(following, coded(0.25, 1.0));
    }
}

#[test]
fn residuals_represent_source_and_qp() {
    let mut encoder = Encoder::<VvcBackend>::new(config(32, 32, 0)).unwrap();
    let black = source(32, 32, 0);
    let white = source(32, 32, 1);
    let a = encoder.encode(&black);
    assert_eq!(bytes(encoder.reconstruction()), bytes(&black));
    let b = encoder.encode(&white);
    assert_eq!(bytes(encoder.reconstruction()), bytes(&white));
    assert_ne!(a.data, b.data);
    let mut coarse = Encoder::<VvcBackend>::new(config(32, 32, 63)).unwrap();
    assert_ne!(a.data, coarse.encode(&black).data);
}

#[test]
fn unsupported_configurations_fail_before_encoding() {
    let mut c = config(64, 64, 64);
    assert!(Encoder::<VvcBackend>::new(c.clone()).is_err());
    c.quantizer = 32;
    c.temporal_layers = 4;
    assert!(Encoder::<VvcBackend>::new(c.clone()).is_err());
    c.temporal_layers = 1;
    c.block_log2 = 2;
    assert!(Encoder::<VvcBackend>::new(c.clone()).is_err());
    c.block_log2 = 5;
    c.width = 63;
    assert!(Encoder::<VvcBackend>::new(c.clone()).is_err());
    c.width = 4098;
    assert!(Encoder::<VvcBackend>::new(c.clone()).is_err());
    c.width = 64;
    c.codec = Codec::Hevc;
    assert!(Encoder::<VvcBackend>::new(c).is_err());
}

#[test]
fn truncated_packets_are_rejected_without_panicking() {
    let mut encoder = Encoder::<VvcBackend>::new(config(64, 64, 22)).unwrap();
    let packet = encoder.encode(&source(64, 64, 2)).data;
    for end in 0..packet.len() {
        assert!(
            Decoder::new().decode(&packet[..end]).is_err(),
            "accepted prefix {end}"
        );
    }
    for len in 0..128 {
        let garbage: Vec<_> = (0..len).map(|i| (i * 71 + len * 17) as u8).collect();
        assert!(Decoder::new().decode(&garbage).is_err());
    }
}

/// The two bytes of a NAL unit header of `nal_unit_type` `kind` (§7.3.1.2).
fn nal_header(kind: u8) -> [u8; 2] {
    [0, kind << 3 | 1]
}

#[test]
fn a_stream_may_end_with_a_suffix_aps_but_not_with_a_parameter_set() {
    const PPS: u8 = 16;
    const SUFFIX_APS: u8 = 18;
    let mut encoder = Encoder::<VvcBackend>::new(config(64, 64, 30)).unwrap();
    let packet = encoder.encode(&source(64, 64, 0));
    for (kind, is_complete) in [(SUFFIX_APS, true), (PPS, false)] {
        let mut decoder = Decoder::new();
        for unit in nc_common::decode::annex_b_units(&packet.data).unwrap() {
            decoder.push_nal(unit).unwrap();
        }
        let [a, b] = nal_header(kind);
        decoder.push_nal(&[a, b, 0, 0x80]).unwrap();
        assert_eq!(decoder.flush().is_ok(), is_complete, "NAL unit type {kind}");
    }
}

#[test]
fn shared_rate_control_and_resolution_change_remain_decodable() {
    let mut c = config(64, 64, 32);
    c.intra_period = 30;
    let mut encoder = Encoder::<VvcBackend>::new(c).unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(30_000))
        .unwrap();
    let mut decoder = Decoder::new();
    for frame in 0..8 {
        let packet = encoder.encode(&source(64, 64, frame));
        assert_eq!(
            bytes(&decoder.decode(&packet.data).unwrap()),
            bytes(encoder.reconstruction())
        );
        assert!(encoder.rate_control_stats().is_some());
    }
    encoder.set_resolution(66, 34).unwrap();
    let packet = encoder.encode(&source(66, 34, 2));
    assert_eq!(
        bytes(&decoder.decode(&packet.data).unwrap()),
        bytes(encoder.reconstruction())
    );
}

#[test]
fn shared_inter_selection_poc_wrap_and_key_recovery() {
    let mut c = config(64, 64, 22);
    c.intra_period = 1000;
    let mut encoder = Encoder::<VvcBackend>::new(c).unwrap();
    let mut decoder = Decoder::new();
    let still = source(64, 64, 0);
    let key = encoder.encode(&still);
    decoder.decode(&key.data).unwrap();
    for frame in 1..260 {
        let packet = encoder.encode(&still);
        assert_eq!(packet.metadata.frame_type, FrameType::Inter);
        assert!(packet.data.len() < key.data.len());
        assert_eq!(
            bytes(&decoder.decode(&packet.data).unwrap()),
            bytes(encoder.reconstruction())
        );
        if frame == 1 {
            assert!(Decoder::new().decode(&packet.data).is_err());
        }
    }
    encoder.request_keyframe();
    let key = encoder.encode(&still);
    assert_eq!(key.metadata.frame_type, FrameType::Key);
    assert_eq!(
        bytes(&Decoder::new().decode(&key.data).unwrap()),
        bytes(encoder.reconstruction())
    );
    assert_eq!(
        bytes(&decoder.decode(&key.data).unwrap()),
        bytes(encoder.reconstruction())
    );
}

#[test]
fn ac_residuals_preserve_texture_at_low_qp() {
    for log2 in [3, 4, 5] {
        let mut c = config(64, 64, 0);
        c.block_log2 = log2;
        let mut encoder = Encoder::<VvcBackend>::new(c).unwrap();
        let input = source(64, 64, 2);
        let packet = encoder.encode(&input);
        let decoded = Decoder::new().decode(&packet.data).unwrap();
        let a = bytes(&input);
        let b = bytes(&decoded);
        let sse: u64 = a
            .iter()
            .zip(&b)
            .map(|(&a, &b)| {
                let e = i32::from(a) - i32::from(b);
                (e * e) as u64
            })
            .sum();
        assert!(
            sse < 10 * a.len() as u64,
            "texture distortion log2{log2}: {sse}"
        );
    }
}

#[test]
fn key_offset_matches_direct_quantizer_and_clamps() {
    for (qp, offset, effective) in [(37, 9, 28), (0, i32::MAX, 0), (63, i32::MIN, 63)] {
        let mut cfg = config(32, 32, qp);
        cfg.key_qp_offset = Some(offset);
        // The encoder information message names the configured quantizer.
        cfg.params.set("stream.encoder_info", 0.);
        let mut adjusted = Encoder::<VvcBackend>::new(cfg).unwrap();
        let mut direct_cfg = config(32, 32, effective);
        direct_cfg.key_qp_offset = Some(0);
        direct_cfg.params.set("stream.encoder_info", 0.);
        let mut direct = Encoder::<VvcBackend>::new(direct_cfg).unwrap();
        let picture = source(32, 32, 2);
        assert_eq!(adjusted.encode(&picture).data, direct.encode(&picture).data);
    }
}

#[test]
fn angular_search_budget_is_validated_and_roundtrips() {
    for budget in [0., 8., 63.] {
        let mut cfg = config(34, 34, 37);
        cfg.params.set("vvc.angular_candidates", budget);
        cfg.intra_period = 3;
        cfg.block_log2 = 3;
        let mut encoder = Encoder::<VvcBackend>::new(cfg).unwrap();
        let mut decoder = Decoder::new();
        for frame in 2..5 {
            let packet = encoder.encode(&source(34, 34, frame));
            assert_eq!(
                bytes(&decoder.decode(&packet.data).unwrap()),
                bytes(encoder.reconstruction())
            );
        }
    }
    for invalid in [-1., 64., f32::NAN] {
        let mut cfg = config(32, 32, 37);
        cfg.params.set("vvc.angular_candidates", invalid);
        assert!(Encoder::<VvcBackend>::new(cfg).is_err());
    }
}

#[test]
fn independent_chroma_search_roundtrips_and_validates() {
    for enabled in [0., 1.] {
        let mut cfg = config(34, 34, 37);
        cfg.params.set("vvc.chroma_search", enabled);
        cfg.intra_period = 3;
        let mut encoder = Encoder::<VvcBackend>::new(cfg).unwrap();
        let mut decoder = Decoder::new();
        for frame in 0..5 {
            let packet = encoder.encode(&source(34, 34, frame));
            assert_eq!(
                bytes(&decoder.decode(&packet.data).unwrap()),
                bytes(encoder.reconstruction())
            );
        }
    }
    for invalid in [-1., 2., f32::NAN] {
        let mut cfg = config(32, 32, 37);
        cfg.params.set("vvc.chroma_search", invalid);
        assert!(Encoder::<VvcBackend>::new(cfg).is_err());
    }
}

#[test]
fn ctu_size_is_validated_and_64_codes_flat_pictures_in_fewer_bytes() {
    // A flat picture of whole 64x64 CTUs: CTU 64 codes a quarter of the
    // CUs and SAO parameter sets, so its key frame is smaller. The CTU size
    // alone: `vvc.tx64` (Default 1 from QP 34, which also needs CTU 64) is
    // pinned off, as it changes the 64x64 CUs' transform units too
    // (`large_transforms_roundtrip_and_code_smooth_pictures_in_fewer_bytes`).
    let flat = source(128, 128, 0);
    let key_bytes = |ctu: f32| {
        let mut cfg = config(128, 128, 37);
        cfg.params.set("vvc.ctu_size", ctu);
        cfg.params.set("vvc.tx64", 0.);
        cfg.block_log2 = (ctu as usize).ilog2() as u8;
        let mut encoder = Encoder::<VvcBackend>::new(cfg).unwrap();
        let packet = encoder.encode(&flat);
        assert_eq!(
            bytes(&Decoder::new().decode(&packet.data).unwrap()),
            bytes(encoder.reconstruction())
        );
        packet.data.len()
    };
    assert!(key_bytes(64.) < key_bytes(32.));
    for invalid in [16., 48., 128.] {
        let mut cfg = config(32, 32, 37);
        cfg.params.set("vvc.ctu_size", invalid);
        assert!(Encoder::<VvcBackend>::new(cfg).is_err());
    }
}

#[test]
fn large_transforms_roundtrip_and_code_smooth_pictures_in_fewer_bytes() {
    // A smooth gradient of whole 64x64 CTUs moving by a sample a frame:
    // with `vvc.tx64` its 64x64 CUs code one 64-point transform of 32x32
    // low frequencies (and 32x32 chroma) instead of four 32x32 ones.
    let gradient = |frame: usize| {
        let mut p = Picture::new(128, 128, 0).unwrap();
        for plane in PlaneIndex::ALL {
            let mut view = p.plane_mut(plane).view_mut();
            for y in 0..view.height() {
                for (x, s) in view.row_mut(y).iter_mut().enumerate() {
                    *s = (40 + usize::midpoint(x, frame) + y / 3 + 20 * plane as usize) as u8;
                }
            }
        }
        p
    };
    let stream_bytes = |tx64: f32, ctu: f32, qp: u32| {
        let mut cfg = config(128, 128, qp);
        cfg.intra_period = 30;
        cfg.params.set("vvc.ctu_size", ctu);
        cfg.params.set("vvc.tx64", tx64);
        // Transform sizes alone: the final decision stage (VVC Default,
        // 2026-11-21) may move a CU between inter and intra differently
        // with and without 64-point units.
        cfg.params.set("decision.final_stage", 0.);
        cfg.block_log2 = (ctu as usize).ilog2() as u8;
        let mut encoder = Encoder::<VvcBackend>::new(cfg).unwrap();
        let mut decoder = Decoder::new();
        let mut total = 0;
        for frame in 0..3 {
            let packet = encoder.encode(&gradient(frame));
            assert_eq!(
                bytes(&decoder.decode(&packet.data).unwrap()),
                bytes(encoder.reconstruction()),
                "tx64 {tx64} ctu {ctu} qp {qp} frame {frame}"
            );
            total += packet.data.len();
        }
        total
    };
    // Near-lossless (QP 4) the gradient's half-sample staircase is detail
    // above frequency 32 that a 64-point unit zeroes out (H.266 §7.4.11.x),
    // so the planner prices the zero-out and the streams cost about the same
    // (1720 against 1711 bytes): it must round-trip, but need not be smaller.
    // Before 2026-11-19 a QP floor kept 64-point units off at QP 4 and 22.
    // QP 22 codes them but, since the chroma QP offset -3 (2026-12-01), need
    // not save bytes on this gradient either: its finer chroma makes the 64x64
    // CU's chroma cost more than the 64-point luma unit saves (813 against
    // 802 bytes); QP 37 and 51 still save (313 against 366, 262 against 275).
    for qp in [4, 22] {
        stream_bytes(1., 64., qp);
    }
    for qp in [37, 51] {
        assert!(
            stream_bytes(1., 64., qp) < stream_bytes(0., 64., qp),
            "qp {qp}"
        );
    }
    // 32x32 CTUs have no 64-point transforms: the parameter changes nothing.
    assert_eq!(stream_bytes(1., 32., 37), stream_bytes(0., 32., 37));
}

#[test]
fn shown_pictures_equal_decoded_ones() {
    // 66x34 crops through the conformance window; recycled pictures (the
    // replaced references) carry stale samples into every later picture.
    let mut c = config(66, 34, 30);
    c.intra_period = 6;
    let mut encoder = Encoder::<VvcBackend>::new(c).unwrap();
    let (mut owned, mut shown) = (Decoder::new(), Decoder::new());
    for frame in 2..16 {
        let packet = encoder.encode(&source(66, 34, frame));
        let decoded = owned.decode(&packet.data).unwrap();
        assert_eq!(
            bytes(&decoded),
            bytes(encoder.reconstruction()),
            "frame {frame}"
        );
        shown.decode_shown(&packet.data).unwrap();
        let view = shown.shown().unwrap();
        let mut copy = Picture::new(view.width(), view.height(), 0).unwrap();
        view.copy_to(&mut copy);
        assert_eq!(bytes(&copy), bytes(&decoded), "frame {frame}");
    }
    assert!(shown.decode_shown(&[0, 0, 1]).is_err());
    assert!(shown.shown().is_none(), "a failed decode shows nothing");
}

/// A picture whose left half is flat and right half busy, so variance AQ
/// gives its CTBs different quantizers (`cu_qp_delta`).
fn split_texture(w: usize, h: usize, frame: usize) -> Picture {
    let mut p = source(w, h, frame + 2);
    for plane in PlaneIndex::ALL {
        let mut view = p.plane_mut(plane).view_mut();
        let half = view.width() / 2;
        for y in 0..view.height() {
            view.row_mut(y)[..half].fill(100 + (y / 16) as u8);
        }
    }
    p
}

/// A picture whose top and bottom halves of every 32 rows move apart, so
/// splits and binary shapes pay.
fn shearing_texture(w: usize, h: usize, frame: usize) -> Picture {
    let mut p = Picture::new(w, h, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = p.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            let shift = if y % 32 < 16 { frame * 3 } else { 0 };
            for (x, s) in view.row_mut(y).iter_mut().enumerate() {
                let u = x + shift;
                *s = ((u * 23 + y * 17 + plane as usize * 47) ^ (u * y / 7)) as u8;
            }
        }
    }
    p
}

#[test]
fn rd_split_streams_reconstruct_exactly_and_differ() {
    // The partition search codes, undoes and re-codes nodes: every stream
    // must still decode to the encoder's reconstruction (partial CTUs,
    // block quantizers, shapes).
    for ((w, h), mtt) in [(66, 34), (192, 136)]
        .into_iter()
        .flat_map(|size| [0., 1., 2.].map(|mtt| (size, mtt)))
    {
        let mut streams = Vec::new();
        for rd in [0., 1.] {
            let mut c = config(w, h, 32);
            c.intra_period = 8;
            c.params.set("vvc.mtt", mtt);
            c.params.set("planner.inter_min_log2", 3.);
            c.params.set("planner.rd_split", rd);
            c.params.set("rate.aq_strength", 3.);
            // The plain 8x8 floor: the default motion-gain gate (3d390f6d8)
            // keeps 16x16 on this content, leaving the search no choice.
            c.params.set("planner.fine_floor_bias", 0.);
            c.params.set("planner.fine_floor_motion_gain", 0.);
            c.params.set("planner.fine_floor_camera", 0.);
            let mut encoder = Encoder::<VvcBackend>::new(c).unwrap();
            let mut decoder = Decoder::new();
            let mut stream = Vec::new();
            for frame in 0..5 {
                let packet = encoder.encode(&shearing_texture(w, h, frame));
                let decoded = decoder.decode(&packet.data).unwrap();
                assert_eq!(
                    bytes(&decoded),
                    bytes(encoder.reconstruction()),
                    "{w}x{h} mtt {mtt} rd {rd} frame {frame}"
                );
                stream.extend(packet.data);
            }
            streams.push(stream);
        }
        assert_ne!(
            streams[0], streams[1],
            "{w}x{h} mtt {mtt}: the search changed nothing"
        );
    }
}

#[test]
fn intra_multi_type_tree_streams_reconstruct_exactly() {
    // Rectangular intra CUs (`vvc.intra_mtt`) on key pictures, chosen by the
    // key RD search's shapes or at random, beside inter-slice shapes:
    // every stream decodes on our own-stream path to the encoder's
    // reconstruction (rectangular references, wide angles, chroma).
    for ((w, h), intra_mtt, ctu) in [(66, 34), (192, 136)].into_iter().flat_map(|size| {
        [1., 2.]
            .into_iter()
            .flat_map(move |mtt| [32., 64.].map(|ctu| (size, mtt, ctu)))
    }) {
        let mut streams = Vec::new();
        // (seed, inter mtt, key RD search, its shapes everywhere, key-plan
        // shape ratio, the cheap shape trials: inherited directions and the
        // direction gate): the search's shapes, planned shapes coded as
        // planned, planned shapes under the search, random shapes, cheap
        // shape trials.
        let runs: [(f32, f32, f32, f32, f32, bool); 6] = [
            (0., 0., 1., 1., 0., false),
            (0., 2., 0., 0., 1.2, false),
            (0., 0., 1., 0., 1.2, false),
            (5., 0., 1., 1., 0., false),
            (9., 2., 1., 1., 0., false),
            (0., 0., 1., 1., 0., true),
        ];
        for (seed, mtt, rd, shapes, ratio, cheap) in runs {
            let mut c = config(w, h, 32);
            c.intra_period = 2;
            c.params.set("vvc.ctu_size", ctu);
            c.block_log2 = (ctu as usize).ilog2() as u8;
            c.params.set("vvc.intra_mtt", intra_mtt);
            c.params.set("vvc.mtt", mtt);
            c.params.set("planner.key_rd_split", rd);
            c.params.set("planner.key_rd_shapes", shapes);
            c.params.set("planner.key_shape_ratio", ratio);
            if cheap {
                c.params.set("vvc.shape_inherited_modes", 2.);
                c.params.set("vvc.split_inherited_modes", 2.);
            }
            c.params.set("debug.random_decisions", seed);
            let mut encoder = Encoder::<VvcBackend>::new(c).unwrap();
            let mut decoder = Decoder::new();
            let mut stream = Vec::new();
            for frame in 0..4 {
                let packet = encoder.encode(&shearing_texture(w, h, frame));
                let decoded = decoder.decode(&packet.data).unwrap();
                assert_eq!(
                    bytes(&decoded),
                    bytes(encoder.reconstruction()),
                    "{w}x{h} intra mtt {intra_mtt} ctu {ctu} seed {seed} mtt {mtt} rd {rd} ratio {ratio} cheap {cheap} frame {frame}"
                );
                stream.extend(packet.data);
            }
            streams.push(stream);
        }
        let mut c = config(w, h, 32);
        c.intra_period = 2;
        c.params.set("vvc.ctu_size", ctu);
        c.block_log2 = (ctu as usize).ilog2() as u8;
        c.params.set("planner.key_rd_split", 1.);
        c.params.set("planner.key_rd_shapes", 1.);
        let mut encoder = Encoder::<VvcBackend>::new(c).unwrap();
        let quadtree: Vec<u8> = (0..4)
            .flat_map(|frame| encoder.encode(&shearing_texture(w, h, frame)).data)
            .collect();
        // The runs with the key RD search, against it without shapes.
        for index in [0, 2, 5] {
            assert_ne!(
                streams[index], quadtree,
                "{w}x{h} intra mtt {intra_mtt} ctu {ctu} run {index}: no shape was coded"
            );
        }
    }
}

/// Block quantizers (`cu_qp_delta`) in flat and layered streams (the
/// layered parameter sets take our decoder's general path) decode to the
/// reconstruction, and change the stream.
#[test]
fn block_qp_streams_reconstruct_exactly_and_differ() {
    let (w, h) = (192, 136);
    for (qp, intra_period, layers) in [(4, 1, 1), (30, 3, 1), (49, 3, 1), (30, 8, 2), (30, 8, 3)] {
        let mut sizes = Vec::new();
        for strength in [0., 3.] {
            let mut c = config(w, h, qp);
            c.intra_period = intra_period;
            c.temporal_layers = layers;
            c.params.set("layers.adaptive", 0.);
            c.params.set("rate.aq_strength", strength);
            c.params.set("rate.aq_max_offset", 12.);
            let mut encoder = Encoder::<VvcBackend>::new(c).unwrap();
            let mut decoder = Decoder::new();
            let mut total = 0;
            for frame in 0..4 {
                let packet = encoder.encode(&split_texture(w, h, frame));
                total += packet.data.len();
                let decoded = decoder.decode(&packet.data).unwrap();
                assert_eq!(
                    bytes(&decoded),
                    bytes(encoder.reconstruction()),
                    "QP{qp} L1T{layers} AQ {strength} frame {frame}"
                );
            }
            sizes.push(total);
        }
        assert_ne!(sizes[0], sizes[1], "QP{qp} L1T{layers}: AQ changed nothing");
    }
}

/// The AMVR search (`vvc.amvr_search`, whole and four samples, with and
/// without its gate) decodes to the reconstruction. (These small synthetic
/// pictures rarely make a coarse vector win; real content does, which the
/// landing conformance arm `amvr` codes and checks against `VVdeC` and ffmpeg.)
#[test]
fn amvr_search_streams_reconstruct_exactly() {
    let (w, h) = (192, 136);
    for params in [
        &[("vvc.amvr_search", 1.0)][..],
        &[("vvc.amvr_search", 2.0)],
        &[("vvc.amvr_search", 2.0), ("vvc.amvr_search_min_mvd", 1.0)],
    ] {
        for qp in [30, 45] {
            let mut c = config(w, h, qp);
            c.intra_period = 8;
            for &(name, value) in params {
                c.params.set(name, value);
            }
            let mut encoder = Encoder::<VvcBackend>::new(c).unwrap();
            let mut decoder = Decoder::new();
            for frame in 0..6 {
                let packet = encoder.encode(&shearing_texture(w, h, frame));
                let decoded = decoder.decode(&packet.data).unwrap();
                assert_eq!(
                    bytes(&decoded),
                    bytes(encoder.reconstruction()),
                    "{params:?} QP{qp} frame {frame}"
                );
            }
        }
    }
}

#[test]
fn temporal_layers_decode_every_extracted_substream() {
    for layers in [2, 3] {
        for period in [6, 300] {
            let mut c = config(64, 64, 32);
            c.temporal_layers = layers;
            c.intra_period = period;
            let mut encoder = Encoder::<VvcBackend>::new(c).unwrap();
            let mut decoders: Vec<_> = (0..layers).map(|_| Decoder::new()).collect();
            let frames = if period == 300 { 262 } else { 15 };
            for frame in 0..frames {
                let packet = encoder.encode(&source(64, 64, frame + 2));
                let layer = nc_vvc::access_unit_layer(&packet.data).unwrap();
                assert!(layer < layers);
                for (maximum, decoder) in decoders.iter_mut().enumerate() {
                    if usize::from(layer) <= maximum {
                        let decoded = decoder.decode(&packet.data).unwrap_or_else(|e| {
                            panic!("L{layers} period{period} frame{frame} max{maximum}: {e}")
                        });
                        assert_eq!(
                            bytes(&decoded),
                            bytes(encoder.reconstruction()),
                            "L{layers} period{period} frame{frame} max{maximum}"
                        );
                    }
                }
            }
        }
    }
}

#[cfg(feature = "analysis")]
#[test]
fn analysis_leaves_decoding_unchanged_and_tiles_each_picture() {
    use nc_common::stream_stats::{Pred, RecordKind, StreamStats, keys};
    let (width, height) = (64, 32);
    let mut cfg = config(width, height, 32);
    cfg.intra_period = 30;
    let mut encoder = Encoder::<VvcBackend>::new(cfg).unwrap();
    let mut decoder = Decoder::new();
    decoder.collect_stats(StreamStats::default());
    for frame in 0..4 {
        let packet = encoder.encode(&source(width, height, frame + 2));
        let decoded = decoder.decode(&packet.data).unwrap();
        assert_eq!(
            bytes(&decoded),
            bytes(encoder.reconstruction()),
            "frame {frame}"
        );
        let records = decoder.stats().unwrap().records();
        assert!(records.iter().any(|r| r.kind == RecordKind::Prediction));
    }
    let stats = decoder.take_stats().unwrap();
    assert_eq!(stats.frames.len(), 4);
    for (index, frame) in stats.frames.iter().enumerate() {
        let covered: u64 = frame.tallies[keys::CB_SIZE]
            .values()
            .map(|t| t.weight)
            .sum();
        assert_eq!(
            covered,
            (width * height) as u64,
            "frame {index}: CUs tile the picture"
        );
        let intra = frame.get(keys::CB_PRED, Pred::Intra as i64).weight;
        assert_eq!(intra == covered, index == 0, "frame {index}");
    }
}

/// The second reference (`refs.second`): the key stays in RPL0 as a second
/// entry and CUs choose it with `ref_idx_l0` 1. A scene that leaves and
/// returns predicts from the key again, so the stream shrinks; every picture
/// decodes exactly, also after the key has left the DPB (past the POC
/// distance it may be listed at) and across the POC LSB wrap.
#[test]
fn second_reference_returns_to_the_key_and_decodes_exactly() {
    let (w, h) = (96, 64);
    // Scene A (the key), scene B for a few pictures, then A again.
    let scene = |frame: usize| split_texture(w, h, if (1..4).contains(&frame) { 7 } else { 0 });
    let mut totals = Vec::new();
    for second in [0., 1.] {
        let mut c = config(w, h, 30);
        c.intra_period = 1000;
        // Against a stream without the Default's reference plan.
        c.params.set("structure.unified", 0.0);
        c.params.set("refs.second", second);
        let mut encoder = Encoder::<VvcBackend>::new(c).unwrap();
        let mut decoder = Decoder::new();
        let mut total = 0;
        for frame in 0..300 {
            let packet = encoder.encode(&scene(frame));
            if frame < 8 {
                total += packet.data.len();
            }
            assert_eq!(
                bytes(&decoder.decode(&packet.data).unwrap()),
                bytes(encoder.reconstruction()),
                "refs.second {second} frame {frame}"
            );
        }
        totals.push(total);
    }
    assert!(totals[1] < totals[0], "{totals:?}");
}

/// The samples of a general output picture, as `bytes` writes a picture.
fn output_bytes(picture: &nc_common::DecodedPicture) -> Vec<u8> {
    let nc_common::DecodedPicture::Eight(picture) = picture else {
        panic!("our streams are 8-bit");
    };
    let view = picture.view();
    let mut out = Vec::new();
    for plane in PlaneIndex::ALL {
        let samples = view.plane(plane);
        for y in 0..samples.height() {
            out.extend_from_slice(samples.row(y));
        }
    }
    out
}

/// An LMCS APS (H.266 §7.3.2.6, §7.3.2.19): id 0, chroma present, every
/// bin's codeword unchanged. Our encoder never writes one, so the fast path
/// refuses it; the general path keeps it (no picture enables LMCS).
const LMCS_APS: [u8; 7] = [0x00, (17 << 3) | 1, 0x20, 0xf0, 0x00, 0x00, 0x80];

/// A stream with our SPS that later uses something our encoder does not
/// write is decoded by the general path from the last IDR picture on, and
/// every picture still comes out once, equal to the encoder's.
#[test]
fn fast_path_falls_back_to_the_general_path() {
    let (w, h, frames, foreign_at) = (64, 64, 6, 3);
    let mut encoder = Encoder::<VvcBackend>::new(EncoderConfig {
        intra_period: 100,
        ..config(w, h, 30)
    })
    .unwrap();
    let mut decoder = Decoder::new();
    let (mut expected, mut decoded) = (Vec::new(), Vec::new());
    for frame in 0..frames {
        let packet = encoder.encode(&source(w, h, frame + 2));
        expected.push(bytes(encoder.reconstruction()));
        let units = nc_common::decode::annex_b_units(&packet.data).unwrap();
        let slice = units.len() - 1;
        for (index, unit) in units.into_iter().enumerate() {
            if frame == foreign_at && index == slice {
                assert!(decoder.push_nal(&LMCS_APS[..]).unwrap().is_none());
            }
            if let Some(picture) = decoder.push_nal(unit).unwrap() {
                decoded.push(bytes(&picture));
            }
            while let Some(picture) = decoder.next_output() {
                decoded.push(output_bytes(&picture));
            }
        }
    }
    decoder.flush().unwrap();
    while let Some(picture) = decoder.next_output() {
        decoded.push(output_bytes(&picture));
    }
    assert_eq!(decoded.len(), frames);
    for (frame, (got, want)) in decoded.iter().zip(&expected).enumerate() {
        assert!(got == want, "frame {frame}");
    }
}
