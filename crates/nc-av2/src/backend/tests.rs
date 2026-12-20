//! Unit tests of the AV2 backend (`backend.rs` and its modules).

use super::*;
use nc_common::detmath::DetMath;
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Encoder, FrameRate, FrameType, ParamOverrides, RateControlConfig,
};

fn config() -> EncoderConfig {
    EncoderConfig {
        codec: Codec::Av2,
        width: 16,
        height: 16,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 0,
        intra_period: 30,
        temporal_layers: 1,
        block_log2: 3,
        key_qp_offset: None,
        signal: nc_encoder::StreamSignal::default(),
        // The tests code repeated pictures.
        params: ParamOverrides::default().coding_every_frame(),
    }
}
fn bytes(picture: &Picture) -> Vec<u8> {
    let mut bytes = Vec::new();
    nc_common::yuv::write_frame(&mut bytes, picture).unwrap();
    bytes
}
#[test]
fn shared_engine_keyframes() {
    let config = config();
    let mut picture = Picture::new(config.width, config.height, 0).unwrap();
    let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
    let mut decoder = crate::Decoder::default();
    for frame in 0..4 {
        for plane in PlaneIndex::ALL {
            let mut view = picture.plane_mut(plane).view_mut();
            for y in 0..view.height() {
                view.row_mut(y).fill(60 + frame * 4);
            }
        }
        let source = bytes(&picture);
        if frame == 2 {
            encoder.request_keyframe();
        }
        let encoded = encoder.encode(&picture);
        assert_eq!(
            encoded.metadata.frame_type == FrameType::Key,
            frame == 0 || frame == 2
        );
        let decoded = decoder.decode(&encoded.data).unwrap();
        assert_eq!(bytes(&decoded), bytes(encoder.reconstruction()));
        assert_eq!(bytes(&decoded), source);
    }
}
/// Every quantizer (lossless to coarsest) and both entropy modes: a
/// packet the decoder rejects leaves its references untouched, so the
/// stream decodes on to the encoder's reconstruction across a forced key.
#[test]
fn rejected_packets_keep_the_reference_at_every_quantizer() {
    for quantizer in [0, 1, 100, 200, 255] {
        for cdf_adaptation in [0.0, 1.0] {
            let mut config = config();
            config.quantizer = quantizer;
            config.params.set("av2.cdf_adaptation", cdf_adaptation);
            let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
            let mut decoder = crate::Decoder::default();
            let mut source = Picture::new(16, 16, 0).unwrap();
            for index in 0..7 {
                for plane in PlaneIndex::ALL {
                    let mut view = source.plane_mut(plane).view_mut();
                    for y in 0..view.height() {
                        for (x, pixel) in view.row_mut(y).iter_mut().enumerate() {
                            *pixel = ((y * 11 + x * 37 + (index / 2) * 23) % 256) as u8;
                        }
                    }
                }
                if index == 4 {
                    encoder.request_keyframe();
                }
                let packet = encoder.encode(&source);
                assert!(decoder.decode_ref(&[0]).is_err());
                assert!(decoder.decode(&[]).is_err());
                let decoded = bytes(decoder.decode_ref(&packet.data).unwrap());
                assert_eq!(decoded, bytes(encoder.reconstruction()), "q {quantizer}");
                if quantizer == 0 {
                    assert_eq!(decoded, bytes(&source));
                }
            }
        }
    }
}

#[test]
fn quantizer_matrix_round_trips_exact_with_and_without_trellis() {
    for trellis in [0.0, 1.0] {
        for (qm_min, qm_max) in [(5.0, 15.0), (8.0, 15.0), (10.0, 10.0)] {
            let mut cfg = config();
            cfg.width = 64;
            cfg.height = 64;
            cfg.quantizer = 140;
            cfg.intra_period = 3;
            cfg.params.set("av2.qm_min", qm_min);
            cfg.params.set("av2.qm_max", qm_max);
            cfg.params.set("av2.qm_chroma_min", qm_min);
            cfg.params.set("av2.qm_chroma_max", qm_max);
            cfg.params.set("quant.trellis", trellis);
            let mut encoder = Encoder::<Av2Backend>::new(cfg).unwrap();
            let mut decoder = crate::Decoder::default();
            for frame in 0..5 {
                let mut source = Picture::new(64, 64, 0).unwrap();
                for plane in PlaneIndex::ALL {
                    let mut v = source.plane_mut(plane).view_mut();
                    for y in 0..v.height() {
                        for (x, s) in v.row_mut(y).iter_mut().enumerate() {
                            *s = ((x * 17 + y * 29 + x * y + frame * 7 + plane as usize * 31) % 256)
                                as u8;
                        }
                    }
                }
                let packet = encoder.encode(&source);
                let decoded = decoder.decode_ref(&packet.data).unwrap_or_else(|e| {
                    panic!("trellis={trellis} qm=({qm_min},{qm_max}) frame={frame}: {e}")
                });
                assert_eq!(bytes(decoded), bytes(encoder.reconstruction()));
            }
        }
    }
}

#[test]
fn order_hint_wrap_and_forced_key_keep_reference_chain() {
    let mut config = config();
    config.width = 8;
    config.height = 8;
    config.intra_period = 300;
    let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
    let mut decoder = crate::Decoder::default();
    let mut source = Picture::new(8, 8, 0).unwrap();
    for index in 0..261 {
        source
            .plane_mut(PlaneIndex::Y)
            .view_mut()
            .row_mut(0)
            .fill(index as u8);
        if index == 258 {
            encoder.request_keyframe();
        }
        let packet = encoder.encode(&source);
        assert_eq!(
            packet.metadata.frame_type == FrameType::Key,
            index == 0 || index == 258
        );
        assert_eq!(
            bytes(decoder.decode_ref(&packet.data).unwrap()),
            bytes(&source)
        );
    }
}

#[test]
fn shared_rate_feedback_reconfigures_and_fixed_quantizer_returns() {
    let config = config();
    let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
    let source = Picture::new(16, 16, 0).unwrap();
    let mut rc = RateControlConfig::new(80_000);
    rc.min_quantizer = Some(40);
    rc.max_quantizer = Some(180);
    encoder.set_rate_control(rc).unwrap();
    let first = encoder.encode(&source);
    assert!((40..=180).contains(&first.metadata.quantizer));
    assert!(encoder.rate_control_stats().is_some());
    rc.target_bps = 40_000;
    encoder.set_rate_control(rc).unwrap();
    let second = encoder.encode(&source);
    assert!((40..=180).contains(&second.metadata.quantizer));
    encoder.disable_rate_control();
    assert_eq!(encoder.encode(&source).metadata.quantizer, 0);
    assert!(encoder.rate_control_stats().is_none());
}
#[test]
fn entropy_and_transform_parameters_work_through_shared_engine() {
    for (adaptation, split) in [(0.0, 0.0), (1.0, 1.0), (1.0, 2.0)] {
        let mut config = config();
        config.quantizer = 0;
        config.params.set("av2.cdf_adaptation", adaptation);
        config.params.set("av2.tx_split", split);
        let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
        let mut decoder = crate::Decoder::default();
        let mut source = Picture::new(16, 16, 0).unwrap();
        for frame in 0..3 {
            for y in 0..16 {
                for (x, pixel) in source
                    .plane_mut(PlaneIndex::Y)
                    .view_mut()
                    .row_mut(y)
                    .iter_mut()
                    .enumerate()
                {
                    *pixel = ((x + frame) * 17 + y * 11) as u8;
                }
            }
            let packet = encoder.encode(&source);
            assert_eq!(
                bytes(decoder.decode_ref(&packet.data).unwrap()),
                bytes(&source)
            );
        }
    }
}

#[test]
fn retired_scene_detect_loads_and_changes_nothing() {
    let mut baseline = Encoder::<Av2Backend>::new(config()).unwrap();
    let mut default_packets = Vec::new();
    for enabled in [false, true] {
        let mut config = config();
        config.width = 64;
        config.height = 64;
        config.params.set("scene.detect", f32::from(enabled));
        config.params.set("rate.cadence_fixed_qp", 0.0);
        assert!(Av2Backend::new(&config).is_ok());
        if !enabled {
            let mut plain = config.clone();
            plain.params = ParamOverrides::default().coding_every_frame();
            plain.params.set("rate.cadence_fixed_qp", 0.0);
            baseline = Encoder::<Av2Backend>::new(plain).unwrap();
        }
        let mut source = Picture::new(config.width, config.height, 0).unwrap();
        let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
        let mut decoder = crate::Decoder::default();
        for frame in 0..12 {
            for plane in PlaneIndex::ALL {
                let mut view = source.plane_mut(plane).view_mut();
                for y in 0..view.height() {
                    view.row_mut(y).fill(if frame < 8 { 40 } else { 210 });
                }
            }
            if frame == 11 {
                encoder.request_keyframe();
                baseline.request_keyframe();
            }
            let encoded = encoder.encode(&source);
            // An abrupt change (frame 8) is coded as an inter frame; only
            // the first frame and the requested key are keys.
            assert_eq!(
                encoded.metadata.frame_type == FrameType::Key,
                frame == 0 || frame == 11
            );
            assert_eq!(
                bytes(decoder.decode_ref(&encoded.data).unwrap()),
                bytes(&source)
            );
            if enabled {
                assert_eq!(encoded.data, default_packets[frame]);
            } else {
                assert_eq!(encoded.data, baseline.encode(&source).data);
                default_packets.push(encoded.data);
            }
        }
    }
    let mut invalid = config();
    invalid.params.set("scene.detect", 2.0);
    assert!(Av2Backend::new(&invalid).is_err());
}

#[test]
fn references_survive_drops_and_forced_keys() {
    let mut config = config();
    config.width = 64;
    config.height = 64;
    let mut source = Picture::new(config.width, config.height, 0).unwrap();
    let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
    let mut decoder = crate::Decoder::default();
    let mut rc = RateControlConfig::new(1_000);
    rc.frame_drop = true;
    rc.buffer_ms = 1000;
    rc.min_quantizer = Some(1);
    rc.max_quantizer = Some(2);
    encoder.set_rate_control(rc).unwrap();
    let mut dropped = 0;
    let mut previous = Vec::new();
    for frame in 0..10 {
        for plane in PlaneIndex::ALL {
            let mut view = source.plane_mut(plane).view_mut();
            for y in 0..view.height() {
                for (x, pixel) in view.row_mut(y).iter_mut().enumerate() {
                    *pixel = (x * 17 + y * 31 + (x * y + 1) * (frame + 1) * 53) as u8;
                }
            }
        }
        if frame == 6 {
            encoder.request_keyframe();
        }
        let encoded = encoder.encode(&source);
        if frame == 6 {
            assert!(!encoded.metadata.dropped);
            assert_eq!(encoded.metadata.frame_type, FrameType::Key);
        }
        if encoded.metadata.dropped {
            dropped += 1;
            assert_eq!(encoded.data, [] as [u8; 0]);
            assert_eq!(bytes(encoder.reconstruction()), previous);
        } else {
            let decoded = decoder.decode_ref(&encoded.data).unwrap();
            assert_eq!(bytes(decoded), bytes(encoder.reconstruction()));
            previous = bytes(decoded);
        }
    }
    assert!(
        dropped > 0,
        "fixture must drop frames before forced refresh"
    );
}

#[test]
fn deblocked_reconstruction_is_the_decoded_picture_and_the_reference() {
    let mut recons = Vec::new();
    for deblock in [0.0, 1.0] {
        let mut config = config();
        config.width = 64;
        config.height = 48;
        config.quantizer = 210;
        config.params.set("av2.deblock", deblock);
        let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
        let mut decoder = crate::Decoder::default();
        let mut source = Picture::new(64, 48, 0).unwrap();
        for frame in 0..4 {
            for plane in PlaneIndex::ALL {
                let mut view = source.plane_mut(plane).view_mut();
                for y in 0..view.height() {
                    for (x, pixel) in view.row_mut(y).iter_mut().enumerate() {
                        *pixel = ((x + 2 * frame) * 9 + y * 5 + (x * y) % 23) as u8;
                    }
                }
            }
            let packet = encoder.encode(&source);
            let decoded = decoder.decode_ref(&packet.data).unwrap();
            assert_eq!(bytes(decoded), bytes(encoder.reconstruction()));
        }
        recons.push(bytes(encoder.reconstruction()));
    }
    assert_ne!(recons[0], recons[1], "the filter must change the picture");
}

/// Quantizer matrices weight TCQ's half steps as the decoder does: each
/// frame (key and inter, every TCQ mode) decodes to the encoder's
/// reconstruction, and the matrices change the stream.
#[test]
fn tcq_with_quantizer_matrices_reconstructs_exactly() {
    let packets = |qm: f32, tcq: f32| {
        let mut config = config();
        (config.width, config.height, config.quantizer) = (96, 64, 140);
        for name in [
            "av2.qm_min",
            "av2.qm_max",
            "av2.qm_chroma_min",
            "av2.qm_chroma_max",
        ] {
            config.params.set(name, qm);
        }
        config.params.set("av2.tcq", tcq);
        let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
        let mut decoder = crate::Decoder::default();
        (0..4)
            .map(|frame| {
                let packet = encoder.encode(&moving(96, 64, frame));
                let decoded = decoder.decode_ref(&packet.data).unwrap();
                assert_eq!(
                    bytes(decoded),
                    bytes(encoder.reconstruction()),
                    "qm {qm}, tcq {tcq}, frame {frame}"
                );
                packet.data
            })
            .collect::<Vec<_>>()
    };
    for tcq in [1.0, 2.0] {
        assert_ne!(packets(4.0, tcq), packets(15.0, tcq));
    }
}

/// Lossless frames code flat matrix levels whatever the settings.
#[test]
fn lossless_frames_code_flat_quantizer_matrices() {
    let mut params = ToolParams::default();
    (params.qm_min, params.qm_max) = (2.0, 8.0);
    (params.qm_chroma_min, params.qm_chroma_max) = (3.0, 3.0);
    let flat = crate::transform::FLAT_QM_LEVEL;
    assert_eq!(frame_qm_levels(0, &params), [flat, flat]);
    assert_eq!(frame_qm_levels(1, &params), [2, 3]);
}

/// Block AQ codes superblock quantizer deltas (`delta_q`) that our
/// decoder follows exactly (dequantization and per-block deblocking),
/// and changes the stream; without AQ the header codes none.
#[test]
fn block_qp_streams_reconstruct_exactly_and_differ() {
    let packets = |aq_strength: f32| {
        let mut config = config();
        (config.width, config.height, config.quantizer) = (192, 128, 150);
        config.params.set("rate.aq_strength", aq_strength);
        config.params.set("rate.aq_max_offset", 12.0);
        let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
        let mut decoder = crate::Decoder::default();
        (0..4)
            .map(|frame| {
                // A flat left half beside the moving pattern.
                let mut source = moving(192, 128, frame);
                for plane in PlaneIndex::ALL {
                    let mut view = source.plane_mut(plane).view_mut();
                    let half = view.width() / 2;
                    for y in 0..view.height() {
                        view.row_mut(y)[..half].fill(90 + frame as u8);
                    }
                }
                let packet = encoder.encode(&source);
                let decoded = decoder.decode_ref(&packet.data).unwrap();
                assert_eq!(bytes(decoded), bytes(encoder.reconstruction()));
                packet.data
            })
            .collect::<Vec<_>>()
    };
    assert_ne!(packets(0.0), packets(3.0));
}

/// The RD partition search (`planner.rd_split`) codes, undoes and
/// re-codes nodes and puts kept codings back: CDFs, the symbol log,
/// contexts, the MV bank, deblocking records, CDEF slots and deferred
/// symbols must come back exactly, so every stream decodes to the
/// encoder's reconstruction (partial superblocks, superblock deltas,
/// Slow's tools, a second reference, frames that start recording at the
/// first trial), and the search changes the stream.
#[test]
fn rd_split_streams_roundtrip_and_differ() {
    let variants: [&[(&str, f32)]; 6] = [
        &[("rate.aq_strength", 3.0)],
        &[
            ("av2.tcq", 2.0),
            ("av2.skip_mode", 1.0),
            ("av2.skip_mode_candidates", 6.0),
            ("av2.ref_mv_bank", 1.0),
            ("av2.max_drl_bits", 5.0),
            ("av2.ccso", 1.0),
        ],
        &[("refs.second", 1.0), ("refs.second_full", 1.0)],
        &[("av2.cdef", 1.0)],
        &[("av2.cdef", 0.0), ("av2.interp_switchable", 1.0)],
        &[("av2.parity_hiding", 1.0), ("av2.p_intra_modes", 3.0)],
    ];
    for (width, height) in [(72, 40), (192, 136)] {
        for extra in variants {
            let packets = |rd_split: f32| {
                let mut config = config();
                (config.width, config.height, config.quantizer) = (width, height, 150);
                config.intra_period = 8;
                config.params.set("planner.rd_split", rd_split);
                config.params.set("planner.inter_min_log2", 3.0);
                // The 8x8 inter floor (Default since the AV1 parity
                // bundle, 5d3ca10bb) settles these bands' leaves before
                // the RD search sees them; this test is of the search.
                config.params.set("planner.fine_floor_bias", 0.0);
                config.params.set("planner.fine_floor_motion_gain", 0.0);
                config.params.set("planner.fine_floor_camera", 0.0);
                for &(name, value) in extra {
                    config.params.set(name, value);
                }
                let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
                let mut decoder = crate::Decoder::default();
                (0..5)
                    .map(|frame| {
                        let source = banded(width, height, frame);
                        let packet = encoder.encode(&source);
                        let decoded = decoder.decode_ref(&packet.data).unwrap();
                        assert_eq!(
                            bytes(decoded),
                            bytes(encoder.reconstruction()),
                            "{width}x{height} {extra:?} frame {frame}"
                        );
                        packet.data
                    })
                    .collect::<Vec<_>>()
            };
            assert_ne!(
                packets(0.0),
                packets(1.0),
                "{width}x{height} {extra:?}: the search changed nothing"
            );
        }
    }
}

/// Bands of 16 rows moving apart, so splits pay at band edges.
fn banded(width: usize, height: usize, frame: usize) -> Picture {
    let mut picture = Picture::new(width, height, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            let shift = if y % 32 < 16 { frame * 3 } else { 0 };
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                let u = x + shift;
                *sample = ((u * 23 + y * 17 + plane as usize * 47) ^ (u * y / 7)) as u8;
            }
        }
    }
    picture
}

/// A pattern scrolling by whole samples, so inter frames use vectors.
fn moving(width: usize, height: usize, frame: usize) -> Picture {
    let mut picture = Picture::new(width, height, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        let (plane_width, plane_height) = (view.width(), view.height());
        for row in 0..plane_height {
            for (col, sample) in view.row_mut(row).iter_mut().enumerate() {
                let x = (col + 3 * frame) % plane_width;
                let y = (row + frame) % plane_height;
                *sample = ((x * 13 + y * 7 + (x * y) % 5) % 256) as u8;
            }
        }
    }
    picture
}

/// Packets and reconstructions of 16 moving 64x48 frames at qindex
/// 160 (key every 7, a requested key at frame 9) with `params`, under
/// rate control at `bitrate` (bits/s, 200 ms buffer) if given.
fn coded_sequence(
    params: &[(&str, f32)],
    bitrate: Option<u64>,
) -> (
    Vec<Vec<u8>>,
    Vec<Vec<u8>>,
    Option<nc_encoder::RateControlStats>,
) {
    let mut config = config();
    (
        config.width,
        config.height,
        config.quantizer,
        config.intra_period,
    ) = (64, 48, 160, 7);
    for &(name, value) in params {
        config.params.set(name, value);
    }
    let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
    if let Some(bps) = bitrate {
        let mut rate = RateControlConfig::new(bps);
        rate.buffer_ms = 200;
        encoder.set_rate_control(rate).unwrap();
    }
    let (mut packets, mut recons) = (Vec::new(), Vec::new());
    for frame in 0..16 {
        if frame == 9 {
            encoder.request_keyframe();
        }
        packets.push(encoder.encode(&moving(64, 48, frame)).data);
        recons.push(bytes(encoder.reconstruction()));
    }
    (packets, recons, encoder.rate_control_stats())
}

/// A smooth picture drifting one luma sample (half a chroma sample) a
/// frame: its blocks' skip candidate is then no whole-sample copy.
fn drifting(width: usize, height: usize, frame: usize) -> Picture {
    let mut picture = Picture::new(width, height, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let scale = 1 + usize::from(plane != PlaneIndex::Y);
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                let (u, v) = ((x * scale + frame) as f32, (y * scale) as f32);
                let wave = 60. * (u * 0.13).det_sin() + 40. * (v * 0.11 + u * 0.05).det_cos();
                *sample = (128. + wave + 8. * plane as usize as f32) as u8;
            }
        }
    }
    picture
}

/// The engine's skip test (`decision.early_skip`) on a drifting picture,
/// predicts (`CodecBackend::predict_at`), and on a held one, whose blocks
/// are copies; with a frame filter, switchable filters and skip mode: the
/// stream decodes to the reconstruction.
#[test]
fn armed_skips_decode_to_the_reconstruction() {
    let cases: [&[(&str, f32)]; 3] = [
        &[],
        &[("av2.interp_switchable", 2.0)],
        &[("av2.skip_mode", 1.0), ("av2.skip_mode_candidates", 6.0)],
    ];
    for (case, drift) in cases.into_iter().flat_map(|case| [(case, 1), (case, 0)]) {
        let coded = || {
            let mut config = config();
            (config.width, config.height, config.quantizer) = (192, 128, 160);
            config.params.set("decision.early_skip", 1.0);
            for &(name, value) in case {
                config.params.set(name, value);
            }
            let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
            let (mut packets, mut recons) = (Vec::new(), Vec::new());
            for frame in 0..10 {
                packets.push(encoder.encode(&drifting(192, 128, frame * drift)).data);
                recons.push(bytes(encoder.reconstruction()));
            }
            (packets, recons)
        };
        let (packets, recons) = coded();
        let mut decoder = crate::Decoder::default();
        for (packet, recon) in packets.iter().zip(&recons) {
            assert_eq!(
                &bytes(decoder.decode_ref(packet).unwrap()),
                recon,
                "{case:?} drift {drift}"
            );
        }
    }
}

/// The recode contract (`CodecBackend::RECODE`): coding every frame
/// twice (`debug.recode_identity`) leaves the stream and the
/// reconstruction unchanged, with keys, a requested key and rate control.
#[test]
fn recoding_every_frame_changes_nothing() {
    for bitrate in [None, Some(150_000)] {
        let once = coded_sequence(&[("debug.recode_identity", 0.)], bitrate);
        let twice = coded_sequence(&[("debug.recode_identity", 1.)], bitrate);
        assert_eq!(once.0, twice.0, "rate {bitrate:?}");
        assert_eq!(once.1, twice.1, "rate {bitrate:?}");
    }
}

/// `rate.recode_overflow`: frames that would overflow a small buffer
/// are coded again, coarser, and still decode to the reconstruction.
#[test]
fn overflowing_frames_are_recoded_and_decode_exactly() {
    let (packets, recons, stats) = coded_sequence(&[("rate.recode_overflow", 1.)], Some(20_000));
    assert!(stats.unwrap().recoded_frames > 0);
    let mut decoder = crate::Decoder::default();
    for (packet, recon) in packets.iter().zip(&recons) {
        assert_eq!(&bytes(decoder.decode_ref(packet).unwrap()), recon);
    }
}

/// Switchable frames (searched filters, and random per-block filters in
/// random-decision frames, which also pick random fixed filters) decode
/// to the reconstruction, and the search changes the stream.
#[test]
fn switchable_filters_decode_to_the_reconstruction() {
    let fixed = coded_sequence(&[], None).0;
    for params in [
        &[("av2.interp_switchable", 1.0)][..],
        &[
            ("av2.interp_switchable", 2.0),
            ("gate.interp_search_max_gain", 0.25),
        ],
        &[("debug.random_decisions", 5.0)],
        &[("av2.interp_filter", 2.0)],
        &[("av2.interp_filter", 3.0)],
    ] {
        let (packets, recons, _) = coded_sequence(params, None);
        assert_ne!(packets, fixed, "{params:?}");
        let mut decoder = crate::Decoder::default();
        for (packet, recon) in packets.iter().zip(&recons) {
            assert_eq!(
                &bytes(decoder.decode_ref(packet).unwrap()),
                recon,
                "{params:?}"
            );
        }
    }
}

/// Skip mode (chosen, and random with random skip-mode DRL indices,
/// with a deeper list and the bank) decodes to the reconstruction and
/// changes the stream.
#[test]
fn skip_mode_decodes_to_the_reconstruction() {
    let plain = coded_sequence(&[], None).0;
    for params in [
        &[("av2.skip_mode", 1.0)][..],
        &[
            ("av2.skip_mode", 1.0),
            ("av2.max_drl_bits", 5.0),
            ("av2.ref_mv_bank", 1.0),
            ("av2.skip_mode_candidates", 6.0),
        ],
        &[("av2.skip_mode", 1.0), ("debug.random_decisions", 3.0)],
    ] {
        let (packets, recons, _) = coded_sequence(params, None);
        assert_ne!(packets, plain, "{params:?}");
        let mut decoder = crate::Decoder::default();
        for (packet, recon) in packets.iter().zip(&recons) {
            assert_eq!(
                &bytes(decoder.decode_ref(packet).unwrap()),
                recon,
                "{params:?}"
            );
        }
    }
}

/// Flexible MV resolution (`av2.flex_mv`: whole-sample vectors at whole
/// samples, rounded fractional vectors, random precisions, with the bank,
/// long lists, a second reference and switchable filters) decodes to the
/// reconstruction on the subset path and changes the stream.
#[test]
fn flexible_mv_resolution_decodes_to_the_reconstruction() {
    // Against the tool off: the Default turns it on (`DEFAULT_PARAMS`).
    let plain = coded_sequence(&[("av2.flex_mv", 0.0)], None).0;
    for params in [
        &[("av2.flex_mv", 1.0)][..],
        &[("av2.flex_mv", 2.0)],
        &[("av2.flex_mv", 2.0), ("av2.flex_mv_min_mvd", 2.0)],
        &[
            ("av2.flex_mv", 2.0),
            ("av2.max_drl_bits", 5.0),
            ("av2.ref_mv_bank", 1.0),
            ("refs.second", 1.0),
            ("av2.interp_switchable", 1.0),
            ("decision.early_skip", 1.0),
        ],
        &[("av2.flex_mv", 1.0), ("debug.random_decisions", 3.0)],
        &[("av2.flex_mv", 0.0), ("nonbase.av2.flex_mv", 2.0)],
    ] {
        let (packets, recons, _) = coded_sequence(params, None);
        assert_ne!(packets, plain, "{params:?}");
        let mut decoder = crate::Decoder::default();
        for (packet, recon) in packets.iter().zip(&recons) {
            assert_eq!(
                &bytes(decoder.decode_ref(packet).unwrap()),
                recon,
                "{params:?}"
            );
            assert!(decoder.used_subset(), "{params:?}");
        }
    }
}

/// The second reference (`refs.second`): frames after the key name it
/// as rank 1, blocks choose per block, and our decoder follows (both
/// rankings, with the bank and long lists, under rate control, and with
/// skip mode requested, which frames with two references leave off).
#[test]
fn second_reference_decodes_to_the_reconstruction() {
    // Against a stream without the Default's reference plan.
    let plain = coded_sequence(&[("structure.unified", 0.0)], None).0;
    for (params, bitrate) in [
        (&[("refs.second", 1.0)][..], None),
        (&[("refs.second", 1.0), ("refs.second_full", 1.0)], None),
        (
            &[
                ("refs.second", 1.0),
                ("av2.max_drl_bits", 5.0),
                ("av2.ref_mv_bank", 1.0),
            ],
            None,
        ),
        (&[("refs.second", 1.0), ("av2.skip_mode", 1.0)], None),
        (&[("refs.second", 1.0)], Some(150_000)),
    ] {
        let (packets, recons, _) = coded_sequence(params, bitrate);
        assert_ne!(packets, plain, "{params:?}");
        let mut decoder = crate::Decoder::default();
        for (packet, recon) in packets.iter().zip(&recons) {
            assert_eq!(
                &bytes(decoder.decode_ref(packet).unwrap()),
                recon,
                "{params:?}"
            );
        }
    }
}

/// Sizes that are not whole 8x8 blocks are coded padded and cropped back
/// by the conformance window; lossless pictures survive exactly.
#[test]
fn any_even_size_decodes_at_the_visible_size() {
    for (width, height) in [(66, 34), (18, 10), (2, 2)] {
        for quantizer in [0, 160] {
            let mut config = config();
            config.width = width;
            config.height = height;
            config.quantizer = quantizer;
            let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
            let mut decoder = crate::Decoder::default();
            let mut source = Picture::new(width, height, 0).unwrap();
            for frame in 0..3 {
                for plane in PlaneIndex::ALL {
                    let mut view = source.plane_mut(plane).view_mut();
                    for y in 0..view.height() {
                        for (x, pixel) in view.row_mut(y).iter_mut().enumerate() {
                            *pixel = ((x + 3 * frame) * 13 + y * 7) as u8;
                        }
                    }
                }
                let packet = encoder.encode(&source);
                let decoded = decoder.decode_ref(&packet.data).unwrap();
                assert_eq!((decoded.width(), decoded.height()), (width, height));
                assert_eq!(bytes(decoded), bytes(encoder.reconstruction()));
                if quantizer == 0 {
                    assert_eq!(bytes(decoded), bytes(&source));
                }
            }
        }
    }
}

/// Explicit (`av2.cfl=1`) and implicit (`av2.cfl=2`) chroma-from-luma
/// streams decode bit-exactly on the subset (fast) path, across superblock
/// boundaries, non-64-aligned cropped dimensions, and lossless coding.
#[test]
fn cfl_streams_decode_on_the_subset_path() {
    for cfl_mode in [1.0, 2.0] {
        for (width, height, quantizer) in [(128, 96, 140), (66, 34, 150), (72, 40, 0)] {
            let mut config = config();
            config.width = width;
            config.height = height;
            config.quantizer = quantizer;
            config.params.set("av2.cfl", cfl_mode);
            let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
            let mut decoder = crate::Decoder::default();
            let mut source = Picture::new(width, height, 0).unwrap();
            for frame in 0..3 {
                // Correlate chroma with luma so CfL is picked frequently.
                {
                    let mut y_view = source.plane_mut(PlaneIndex::Y).view_mut();
                    for y in 0..height {
                        for (x, p) in y_view.row_mut(y).iter_mut().enumerate() {
                            *p = ((x * 5 + y * 3 + frame * 17) as u8).wrapping_add(40);
                        }
                    }
                }
                let ch = height / 2;
                for (plane_idx, sign) in [(PlaneIndex::U, 1_i32), (PlaneIndex::V, -1_i32)] {
                    let mut c_view = source.plane_mut(plane_idx).view_mut();
                    for cy in 0..ch {
                        for (cx, p) in c_view.row_mut(cy).iter_mut().enumerate() {
                            let l = ((cx * 10 + cy * 6 + frame * 17) as u8).wrapping_add(40);
                            let v = 128 + sign * ((i32::from(l) - 128) / 2);
                            *p = v.clamp(16, 240) as u8;
                        }
                    }
                }
                let packet = encoder.encode(&source);
                let decoded = decoder.decode_ref(&packet.data).unwrap();
                assert_eq!((decoded.width(), decoded.height()), (width, height));
                let decoded_bytes = bytes(decoded);
                assert!(
                    decoder.used_subset(),
                    "av2.cfl={cfl_mode} {width}x{height} q={quantizer} frame={frame} fell back to general path"
                );
                assert_eq!(
                    decoded_bytes,
                    bytes(encoder.reconstruction()),
                    "av2.cfl={cfl_mode} {width}x{height} q={quantizer} frame={frame}"
                );
                if quantizer == 0 {
                    assert_eq!(decoded_bytes, bytes(&source));
                }
            }
        }
    }
}

/// Streams with the implicit intra tools (`av2.intra_edge_filter`,
/// `av2.ibp`, each alone and together) decode on the subset path to the
/// encoder's reconstruction: its predictions through the decoder's kernels
/// (`crate::intra_tools`) see the same edges, smooth neighbours and limits.
/// Diagonal stripes and flat patches make directional, DC and smooth modes
/// all win somewhere; cropped sizes cover the picture limits.
#[test]
fn intra_tool_streams_decode_on_the_subset_path() {
    for (edge_filter, ibp) in [(1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
        for (width, height, quantizer) in [(128, 96, 120), (66, 34, 180)] {
            let mut config = config();
            config.width = width;
            config.height = height;
            config.quantizer = quantizer;
            config.params.set("av2.intra_edge_filter", edge_filter);
            config.params.set("av2.ibp", ibp);
            let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
            let mut decoder = crate::Decoder::default();
            let mut source = Picture::new(width, height, 0).unwrap();
            for frame in 0..3 {
                for (index, plane) in PlaneIndex::ALL.into_iter().enumerate() {
                    let mut view = source.plane_mut(plane).view_mut();
                    for y in 0..view.height() {
                        for (x, p) in view.row_mut(y).iter_mut().enumerate() {
                            let stripe = (x * 3 + y * 2 + frame * 5 + index * 7) % 23;
                            let flat = (x / 16 + y / 16) % 3 == 0;
                            *p = if flat {
                                90 + (x / 4) as u8
                            } else {
                                40 + 8 * stripe as u8
                            };
                        }
                    }
                }
                let packet = encoder.encode(&source);
                let decoded = bytes(decoder.decode_ref(&packet.data).unwrap());
                let label = format!(
                    "edge {edge_filter} ibp {ibp} {width}x{height} q={quantizer} frame={frame}"
                );
                assert!(decoder.used_subset(), "{label} fell back to general path");
                assert_eq!(decoded, bytes(encoder.reconstruction()), "{label}");
            }
        }
    }
}

#[test]
fn rejects_unknown_params() {
    let mut config = config();
    config.params.set("av2.unknown_tool", 1.0);
    assert!(Encoder::<Av2Backend>::new(config).is_err());
}

/// A sequence-header tool takes no key or non-base value: with every
/// `av2.*` parameter per frame, `key.av2.cfl` 1 over 0 (or a non-base 0
/// over 1) coded `CfL` flags the sequence header did not enable, or left out
/// ones it did (avmdec: invalid stream).
#[test]
fn sequence_tools_take_no_frame_values() {
    for settings in [
        [("av2.cfl", 0.0), ("key.av2.cfl", 1.0)],
        [("av2.cfl", 1.0), ("nonbase.av2.cfl", 0.0)],
        [("av2.ccso", 0.0), ("key.av2.ccso", 1.0)],
        [("av2.ref_mv_bank", 1.0), ("nonbase.av2.ref_mv_bank", 0.0)],
    ] {
        let mut config = config();
        for (name, value) in settings {
            config.params.set(name, value);
        }
        assert!(
            matches!(
                Encoder::<Av2Backend>::new(config),
                Err(nc_encoder::ConfigError::Param(
                    nc_encoder::ParamError::NotPerFrame(_)
                ))
            ),
            "{settings:?}"
        );
    }
}

/// A tool a sequence-header flag gates (parity hiding, TCQ) takes effect on
/// the non-base frames whose value switches it on over a stream value that
/// has it off, and every frame decodes to the reconstruction. Before, the
/// non-base value was silently ignored (the streams were identical).
#[test]
fn gated_tools_switch_on_per_frame() {
    let packets = |settings: &[(&str, f32)]| {
        let mut config = config();
        (config.width, config.height, config.quantizer) = (96, 64, 140);
        // Non-base frames are the disposable ones: a fixed L1T2 stream's T1.
        config.temporal_layers = 2;
        config.params.set("layers.adaptive", 0.0);
        for &(name, value) in settings {
            config.params.set(name, value);
        }
        let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
        let mut decoder = crate::Decoder::default();
        (0..6)
            .map(|frame| {
                let packet = encoder.encode(&moving(96, 64, frame));
                let decoded = decoder.decode_ref(&packet.data).unwrap();
                assert_eq!(
                    bytes(decoded),
                    bytes(encoder.reconstruction()),
                    "{settings:?} frame {frame}"
                );
                packet.data
            })
            .collect::<Vec<_>>()
    };
    for (name, on) in [("av2.parity_hiding", 1.0), ("av2.tcq", 2.0)] {
        let nonbase = format!("nonbase.{name}");
        let off = packets(&[("av2.parity_hiding", 0.0), (name, 0.0)]);
        let switched = packets(&[("av2.parity_hiding", 0.0), (name, 0.0), (&nonbase, on)]);
        assert_ne!(off, switched, "{name}");
    }
}

/// A receiver that lost a frame before the first long-term mark recovers
/// from the key frame, still the long-term reference: the recovery frame
/// names the AV2 slot holding the key. Without the physical slot map (a
/// long-term stream without a second reference named the engine's slot
/// directly), that slot was one the key had emptied: avmdec "Inter frame
/// requests nonexistent reference", ours "no key frame yet".
#[test]
fn long_term_recovery_from_the_key_frame_decodes() {
    const LOST: u64 = 5;
    let mut config = config();
    (config.width, config.height, config.quantizer) = (64, 48, 140);
    config.intra_period = 1000;
    config.params.set("ltr.interval", 20.0);
    let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
    let mut decoder = crate::Decoder::default();
    for frame in 0..12_u64 {
        let packet = encoder.encode(&moving(64, 48, frame as usize));
        if frame == LOST {
            encoder.report_loss(frame);
            continue;
        }
        let decoded = decoder
            .decode_ref(&packet.data)
            .unwrap_or_else(|e| panic!("frame {frame}: {e}"));
        assert_eq!(
            bytes(decoded),
            bytes(encoder.reconstruction()),
            "frame {frame}"
        );
        encoder.acknowledge(frame);
    }
}

/// Every CCSO search shape (band-only ladder with or without its early
/// exit, edge classifiers only, luma searched regardless of chroma, and no
/// search on the non-base layer) codes streams that decode to the
/// reconstruction, at a size whose last units overhang the picture, and
/// turning the search off on non-base frames changes the stream.
#[test]
fn ccso_search_controls_roundtrip() {
    let packets = |settings: &[(&str, f32)]| {
        let mut config = config();
        (config.width, config.height, config.quantizer) = (296, 168, 170);
        config.temporal_layers = 2;
        config.params.set("layers.adaptive", 0.0);
        config.params.set("av2.ccso", 1.0);
        for &(name, value) in settings {
            config.params.set(name, value);
        }
        let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
        let mut decoder = crate::Decoder::default();
        (0..4)
            .map(|frame| {
                let packet = encoder.encode(&moving(296, 168, frame));
                let decoded = decoder.decode_ref(&packet.data).unwrap();
                assert_eq!(
                    bytes(decoded),
                    bytes(encoder.reconstruction()),
                    "{settings:?} frame {frame}"
                );
                packet.data
            })
            .collect::<Vec<_>>()
    };
    let searched = packets(&[]);
    for settings in [
        &[
            ("av2.ccso_early_exit", 0.0),
            ("av2.ccso_edge_classifiers", 4.0),
        ][..],
        &[
            ("av2.ccso_band_only", 0.0),
            ("av2.ccso_edge_classifiers", 4.0),
        ],
        &[
            ("av2.ccso_luma_after_chroma", 0.0),
            ("av2.ccso_max_candidates", 2.0),
        ],
    ] {
        packets(settings);
    }
    assert_ne!(searched, packets(&[("nonbase.av2.ccso_search", 0.0)]));
}
