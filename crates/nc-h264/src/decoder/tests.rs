use super::packet::PacketParser;
use super::sei::is_exact_recovery_point;
use super::*;
use nc_common::{PacketFacts, PlaneIndex, Start};
use nc_encoder::{Codec, Encoder, EncoderConfig, FrameRate, ParamOverrides};
use slice::SliceType;
fn config(width: usize, height: usize, qp: u32, params: ParamOverrides) -> EncoderConfig {
    EncoderConfig {
        codec: Codec::H264,
        width,
        height,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: qp,
        intra_period: 4,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: 1,
        signal: nc_encoder::StreamSignal::default(),
        params,
    }
}
fn source(width: usize, height: usize, index: usize) -> Picture {
    let mut p = Picture::new(width, height, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = p.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                *v = if index == 0 {
                    128
                } else {
                    ((x * 13 + y * 7 + (x * y) % 71 + index * 3) % 256) as u8
                };
            }
        }
    }
    p
}
fn equal(a: &Picture, b: &Picture) {
    assert_eq!((a.width(), a.height()), (b.width(), b.height()));
    for plane in PlaneIndex::ALL {
        let (av, bv) = (a.plane(plane).view(), b.plane(plane).view());
        for y in 0..av.height() {
            assert_eq!(av.row(y), bv.row(y), "plane{plane:?}row{y}");
        }
    }
}
#[test]
fn resolution_changes_decode_exactly() {
    // Down to a cropped size and back: new SPS/PPS (other id) at each key.
    let sizes = [(160, 64), (102, 50), (160, 64)];
    let cfg = EncoderConfig {
        intra_period: 1000,
        ..config(160, 64, 30, ParamOverrides::default())
    };
    let mut enc = Encoder::<crate::H264Backend>::new(cfg).unwrap();
    let mut dec = Decoder::new();
    for (segment, &(width, height)) in sizes.iter().enumerate() {
        enc.set_resolution(width, height).unwrap();
        for index in 0..4 {
            let frame = enc.encode(&panning(width, height, index));
            let key = frame.metadata.frame_type == nc_encoder::FrameType::Key;
            assert_eq!(key, index == 0, "segment {segment} frame {index}");
            equal(&dec.decode(&frame.data).unwrap(), enc.reconstruction());
        }
    }
}
#[test]
fn roundtrip_default_flat_and_textured_frames() {
    for qp in [0, 14, 32, 51] {
        let mut enc =
            Encoder::<crate::H264Backend>::new(config(32, 32, qp, ParamOverrides::default()))
                .unwrap();
        let mut dec = Decoder::new();
        for index in 0..7 {
            let frame = enc.encode(&source(32, 32, index));
            let pic = dec
                .decode(&frame.data)
                .unwrap_or_else(|e| panic!("qp{qp} frame{index}: {e}"));
            equal(&pic, enc.reconstruction());
        }
    }
}

#[test]
fn scaling_list_roundtrip_exact_with_and_without_trellis() {
    for trellis in [0.0, 1.0] {
        for qp in [14, 28, 42] {
            let mut params = ParamOverrides::default();
            params.set("h264.scaling_list", 1.0);
            params.set("quant.trellis", trellis);
            let mut enc = Encoder::<crate::H264Backend>::new(config(64, 64, qp, params)).unwrap();
            let mut dec = Decoder::new();
            for index in 0..6 {
                let frame = enc.encode(&panning(64, 64, index));
                let pic = dec
                    .decode(&frame.data)
                    .unwrap_or_else(|e| panic!("trellis={trellis} qp={qp} frame={index}: {e}"));
                equal(&pic, enc.reconstruction());
            }
        }
    }
}

/// The RBSP of `write` with its trailing bits (§7.3.2.11).
fn rbsp(write: impl FnOnce(&mut nc_common::BitWriter)) -> Vec<u8> {
    let mut w = nc_common::BitWriter::new();
    write(&mut w);
    w.put_bit(true); // rbsp_stop_one_bit
    while !w.is_byte_aligned() {
        w.put_bit(false);
    }
    w.into_bytes()
}

/// A High-profile 4:0:0 stream of one `I_PCM` macroblock (`pcm`, raster
/// order) cropped by one sample on the left and top (§7.4.2.1.1: `CropUnitX`
/// and `CropUnitY` are 1 in 4:0:0), so its visible size, 15x15, is odd.
fn monochrome_odd_crop_stream(pcm: &[u8; 256]) -> Vec<u8> {
    monochrome_stream_with_qp_delta(pcm, 0)
}

/// [`monochrome_odd_crop_stream`] with `slice_qp_delta` coded as `qp_delta`.
fn monochrome_stream_with_qp_delta(pcm: &[u8; 256], qp_delta: i32) -> Vec<u8> {
    let sps = rbsp(|w| {
        w.put_bits(100, 8); // profile_idc: High
        w.put_bits(0, 8); // constraint flags
        w.put_bits(30, 8); // level_idc
        w.put_ue(0); // seq_parameter_set_id
        w.put_ue(0); // chroma_format_idc: 4:0:0
        w.put_ue(0); // bit_depth_luma_minus8
        w.put_ue(0); // bit_depth_chroma_minus8
        w.put_bit(false); // qpprime_y_zero_transform_bypass_flag
        w.put_bit(false); // seq_scaling_matrix_present_flag
        w.put_ue(0); // log2_max_frame_num_minus4
        w.put_ue(2); // pic_order_cnt_type
        w.put_ue(0); // max_num_ref_frames
        w.put_bit(false); // gaps_in_frame_num_value_allowed_flag
        w.put_ue(0); // pic_width_in_mbs_minus1
        w.put_ue(0); // pic_height_in_map_units_minus1
        w.put_bit(true); // frame_mbs_only_flag
        w.put_bit(true); // direct_8x8_inference_flag
        w.put_bit(true); // frame_cropping_flag
        for offset in [1, 0, 1, 0] {
            w.put_ue(offset); // left, right, top, bottom
        }
        w.put_bit(false); // vui_parameters_present_flag
    });
    let pps = rbsp(|w| {
        w.put_ue(0); // pic_parameter_set_id
        w.put_ue(0); // seq_parameter_set_id
        w.put_bit(false); // entropy_coding_mode_flag: CAVLC
        w.put_bit(false); // bottom_field_pic_order_in_frame_present_flag
        w.put_ue(0); // num_slice_groups_minus1
        w.put_ue(0); // num_ref_idx_l0_default_active_minus1
        w.put_ue(0); // num_ref_idx_l1_default_active_minus1
        w.put_bit(false); // weighted_pred_flag
        w.put_bits(0, 2); // weighted_bipred_idc
        w.put_se(0); // pic_init_qp_minus26
        w.put_se(0); // pic_init_qs_minus26
        w.put_se(0); // chroma_qp_index_offset
        w.put_bit(true); // deblocking_filter_control_present_flag
        w.put_bit(false); // constrained_intra_pred_flag
        w.put_bit(false); // redundant_pic_cnt_present_flag
    });
    let slice = rbsp(|w| {
        w.put_ue(0); // first_mb_in_slice
        w.put_ue(7); // slice_type: I (all slices)
        w.put_ue(0); // pic_parameter_set_id
        w.put_bits(0, 4); // frame_num
        w.put_ue(0); // idr_pic_id
        w.put_bit(false); // no_output_of_prior_pics_flag
        w.put_bit(false); // long_term_reference_flag
        w.put_se(qp_delta); // slice_qp_delta
        w.put_ue(1); // disable_deblocking_filter_idc
        w.put_ue(25); // mb_type: I_PCM
        while !w.is_byte_aligned() {
            w.put_bit(false); // pcm_alignment_zero_bit
        }
        for &sample in pcm {
            w.put_bits(u32::from(sample), 8); // pcm_sample_luma; no chroma in 4:0:0
        }
    });
    let mut stream = Vec::new();
    nc_common::nal::write_nal_unit(&[0x67], &sps, &mut stream);
    nc_common::nal::write_nal_unit(&[0x68], &pps, &mut stream);
    nc_common::nal::write_nal_unit(&[0x65], &slice, &mut stream);
    stream
}

/// A `slice_qp_delta` at the end of the `se(v)` range is refused as
/// malformed, not overflowed into the QP (a panic with overflow checks).
#[test]
fn extreme_slice_qp_delta_is_malformed() {
    let pcm = [128u8; 256];
    for qp_delta in [i32::MAX, -i32::MAX] {
        let mut decoder = Decoder::new();
        let results: Vec<_> = annex_b_units(&monochrome_stream_with_qp_delta(&pcm, qp_delta))
            .unwrap()
            .into_iter()
            .map(|unit| decoder.push_nal(unit))
            .collect();
        assert!(matches!(
            results.last(),
            Some(Err(DecodeError::Malformed("slice QP")))
        ));
    }
}

/// A 4:0:0 cropping window of odd size and origin decodes: luma is the
/// window, chroma the flat 4:2:0 planes of half its size, rounded up. It
/// used to be refused (`odd cropped 4:0:0 size`).
#[test]
fn monochrome_with_an_odd_cropped_size_decodes() {
    let pcm: [u8; 256] = std::array::from_fn(|i| (20 + i * 7 % 200) as u8);
    let mut decoder = Decoder::new();
    for unit in annex_b_units(&monochrome_odd_crop_stream(&pcm)).unwrap() {
        decoder.push_nal(unit).unwrap();
    }
    decoder.flush();
    // The general output API: the picture-copy calls need even sizes.
    let Some(DecodedPicture::Eight(picture)) = decoder.next_output() else {
        panic!("one 8-bit picture");
    };
    let view = picture.view();
    assert_eq!((view.width(), view.height()), (15, 15));
    let luma = view.plane(PlaneIndex::Y);
    for y in 0..15 {
        let expected: Vec<u8> = (0..15).map(|x| pcm[(y + 1) * 16 + x + 1]).collect();
        assert_eq!(luma.row(y), expected, "row {y}");
    }
    for plane in [PlaneIndex::U, PlaneIndex::V] {
        let chroma = view.plane(plane);
        assert_eq!((chroma.width(), chroma.height()), (8, 8));
        assert!((0..8).all(|y| chroma.row(y).iter().all(|&v| v == 128)));
    }
}

/// Level 6.2's largest picture (Table A-1: 8192x4320, 139 264 macroblocks)
/// decodes; the decoder used to stop at level 5.2's `MaxFS`.
#[test]
fn level_6_picture_size_decodes_exactly() {
    let (width, height) = (8192, 4320);
    let mut enc =
        Encoder::<crate::H264Backend>::new(config(width, height, 30, ParamOverrides::default()))
            .unwrap();
    let mut dec = Decoder::new();
    for index in 0..2 {
        let frame = enc.encode(&source(width, height, index));
        equal(&dec.decode(&frame.data).unwrap(), enc.reconstruction());
    }
}
#[cfg(feature = "analysis")]
#[test]
fn analysis_leaves_decoding_unchanged_and_tiles_each_picture() {
    use nc_common::stream_stats::{Pred, RecordKind, StreamStats, keys};
    let (width, height) = (48, 32);
    let mut enc =
        Encoder::<crate::H264Backend>::new(config(width, height, 28, ParamOverrides::default()))
            .unwrap();
    let mut dec = Decoder::new();
    dec.collect_stats(StreamStats::default());
    for index in 0..5 {
        let frame = enc.encode(&panning(width, height, index));
        equal(&dec.decode(&frame.data).unwrap(), enc.reconstruction());
    }
    let stats = dec.take_stats().unwrap();
    assert_eq!(stats.frames.len(), 5);
    let area = (width * height) as u64;
    for (index, frame) in stats.frames.iter().enumerate() {
        let covered: u64 = frame.tallies[keys::CB_SIZE]
            .values()
            .map(|t| t.weight)
            .sum();
        assert_eq!(covered, area, "frame {index}: macroblocks tile the picture");
        let intra = frame.get(keys::CB_PRED, Pred::Intra as i64).weight;
        assert_eq!(intra == area, index % 4 == 0, "frame {index}");
        let bits: u64 = frame.tallies[keys::CB_BITS]
            .values()
            .map(|t| t.weight)
            .sum();
        assert!(bits > 0, "frame {index}");
    }
    assert!(
        stats
            .records()
            .iter()
            .any(|r| r.kind == RecordKind::Prediction)
    );
}
#[test]
fn roundtrip_chroma_qp_offsets() {
    for offset in [-12.0, -3.0, 5.0] {
        let mut params = ParamOverrides::default();
        params.set("h264.chroma_qp_offset", offset);
        let mut enc = Encoder::<crate::H264Backend>::new(config(48, 32, 34, params)).unwrap();
        let mut dec = Decoder::new();
        for index in 0..6 {
            let frame = enc.encode(&source(48, 32, index));
            let pic = dec
                .decode(&frame.data)
                .unwrap_or_else(|e| panic!("offset{offset} frame{index}: {e}"));
            equal(&pic, enc.reconstruction());
        }
    }
}
#[test]
fn roundtrip_cropped_intra4_and_partition_options() {
    let mut params = ParamOverrides::default();
    params.set("h264.intra4x4_gate_satd", 0.0);
    params.set("h264.split_gate_satd", 0.0);
    let mut enc = Encoder::<crate::H264Backend>::new(config(50, 34, 22, params)).unwrap();
    let mut dec = Decoder::new();
    for index in 1..7 {
        let frame = enc.encode(&source(50, 34, index));
        let pic = dec
            .decode(&frame.data)
            .unwrap_or_else(|e| panic!("frame{index}:{e}"));
        equal(&pic, enc.reconstruction());
    }
}
#[test]
fn malformed_packets_return_errors() {
    let mut dec = Decoder::new();
    for bytes in [
        &[][..],
        &[0, 0, 0, 1][..],
        &[0, 0, 0, 1, 0xff][..],
        &[0, 0, 0, 1, 0x65][..],
    ] {
        assert!(dec.decode(bytes).is_err());
    }
}

/// Encoders in wide use write bytes of their own after a CABAC slice's end;
/// they are not the picture's.
#[test]
fn bytes_after_the_end_of_a_slice_are_ignored() {
    let mut encoder =
        Encoder::<crate::H264Backend>::new(config(32, 32, 24, ParamOverrides::default())).unwrap();
    let mut decoder = Decoder::new();
    for (index, after) in [&[0x80][..], &[0x5a, 0xc3, 0x11], &[0xff; 40]]
        .into_iter()
        .enumerate()
    {
        let mut packet = encoder.encode(&source(32, 32, index + 1)).data;
        packet.extend_from_slice(after);
        equal(&decoder.decode(&packet).unwrap(), encoder.reconstruction());
    }
}

/// A slice with its last bytes missing is an error, however few they are.
#[test]
fn a_slice_cut_short_is_refused() {
    /// The arithmetic decoder reads 9 bits ahead of what it decides
    /// (§9.3.1.2), so a cut of this many bytes always takes some it needs.
    const NEEDED: usize = 2;
    let mut encoder =
        Encoder::<crate::H264Backend>::new(config(32, 32, 24, ParamOverrides::default())).unwrap();
    let packet = encoder.encode(&source(32, 32, 1)).data;
    for missing in NEEDED..40 {
        let cut = &packet[..packet.len() - missing];
        assert!(Decoder::new().decode(cut).is_err(), "{missing} missing");
    }
}

#[test]
fn extreme_dc_and_fast_parameters_roundtrip() {
    for qp in [0, 51] {
        // The last picture repeats the one before.
        let mut params = ParamOverrides::default().coding_every_frame();
        params.set("h264.inter_zero_luma_scale", 4.0);
        params.set("h264.inter_zero_chroma_scale", 4.0);
        let mut enc = Encoder::<crate::H264Backend>::new(config(32, 32, qp, params)).unwrap();
        let mut dec = Decoder::new();
        for value in [0u8, 255, 0, 255, 255] {
            let mut p = Picture::new(32, 32, 0).unwrap();
            for plane in PlaneIndex::ALL {
                let mut view = p.plane_mut(plane).view_mut();
                for row in 0..view.height() {
                    view.row_mut(row).fill(value);
                }
            }
            let frame = enc.encode(&p);
            let decoded = dec.decode(&frame.data).unwrap();
            equal(&decoded, enc.reconstruction());
        }
    }
}

#[test]
fn packet_mutations_are_bounded_and_do_not_panic() {
    let mut enc =
        Encoder::<crate::H264Backend>::new(config(32, 32, 24, ParamOverrides::default())).unwrap();
    let original = enc.encode(&source(32, 32, 2)).data;
    for index in (0..original.len()).step_by((original.len() / 80).max(1)) {
        let mut corrupt = original.clone();
        corrupt[index] ^= 0xff;
        let _ = Decoder::new().decode(&corrupt);
    }
    for length in 0..original.len() / 2 {
        assert!(Decoder::new().decode(&original[..length]).is_err());
    }
    // Parameter sets after a picture must never change output dimensions after
    // reconstruction (even if a subsequent SPS is individually well formed).
    let mut reordered = original.clone();
    reordered.extend_from_slice(&original);
    assert!(Decoder::new().decode(&reordered).is_err());
}

#[test]
#[ignore = "requires NC_H264_DECODER_INPUT/OUTPUT retained external gate fixture"]
fn decode_external_standard_fixture() {
    use std::io::Write;
    let input = std::env::var("NC_H264_DECODER_INPUT").unwrap();
    let output = std::env::var("NC_H264_DECODER_OUTPUT").unwrap();
    let bytes = std::fs::read(input).unwrap();
    let mut out = std::fs::File::create(output).unwrap();
    let mut packet = Vec::new();
    let mut decoder = Decoder::new();
    let mut frames = 0;
    for unit in annex_b_units(&bytes).unwrap() {
        packet.extend_from_slice(&[0, 0, 0, 1]);
        packet.extend_from_slice(unit);
        if matches!(unit[0] & 31, 1 | 5) {
            let decoded = decoder
                .decode(&packet)
                .unwrap_or_else(|e| panic!("frame{frames}: {e}"));
            for plane in PlaneIndex::ALL {
                let view = decoded.plane(plane).view();
                for row in 0..view.height() {
                    out.write_all(view.row(row)).unwrap();
                }
            }
            packet.clear();
            frames += 1;
        }
    }
    assert!(frames > 0 && packet.is_empty());
}

#[test]
fn independent_cabac_decodes_decisions_bypass_and_termination() {
    use crate::cabac::{BinSink, CabacEncoder, SliceKind};
    use nc_common::BitWriter;
    let kinds = [
        (SliceKind::I, SliceType::I, 0),
        (SliceKind::P, SliceType::P, 0),
        (SliceKind::P, SliceType::P, 1),
        (SliceKind::P, SliceType::P, 2),
    ];
    for (kind, slice_type, init_idc) in kinds {
        for qp in [0, 24, 51] {
            let mut encoder = CabacEncoder::new(BitWriter::new(), kind, init_idc, qp);
            let mut bins = Vec::new();
            let mut rng = 0x1234_5678u32;
            for index in 0..4096 {
                rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let context = (rng as usize) % crate::tables::CONTEXT_COUNT;
                let value = rng & 0x8000_0000 != 0;
                if index % 5 == 0 {
                    encoder.encode_bypass(value);
                    bins.push((None, value));
                } else {
                    encoder.encode_decision(context, value);
                    bins.push((Some(context), value));
                }
            }
            encoder.encode_terminate(true);
            let bytes = encoder.finish();
            let mut decoder =
                cabac::Cabac::new(&bytes, (slice_type, init_idc), i32::from(qp), false).unwrap();
            for (context, value) in bins {
                let actual = if let Some(context) = context {
                    decoder.decision(context)
                } else {
                    decoder.bypass()
                };
                assert_eq!(actual, value);
            }
            assert!(decoder.terminate());
        }
    }
}

#[test]
fn continuous_reference_chain_crosses_two_frame_num_wraps() {
    for fast in [false, true] {
        let mut params = ParamOverrides::default();
        if fast {
            params.set("h264.inter_zero_luma_scale", 4.0);
            params.set("h264.inter_zero_chroma_scale", 4.0);
        }
        let mut settings = config(64, 48, 28, params);
        settings.intra_period = 1000;
        let mut encoder = Encoder::<crate::H264Backend>::new(settings).unwrap();
        let mut decoder = Decoder::new();
        for frame in 0..2 * crate::params::MAX_FRAME_NUM as usize + 8 {
            let mut moving = Picture::new(64, 48, 0).unwrap();
            for plane in PlaneIndex::ALL {
                let mut view = moving.plane_mut(plane).view_mut();
                let (width, height) = (view.width(), view.height());
                for row in 0..height {
                    for (col, value) in view.row_mut(row).iter_mut().enumerate() {
                        *value = ((((col + frame) % width) * 13 + ((row + 2 * frame) % height) * 7)
                            % 256) as u8;
                    }
                }
            }
            let packet = encoder.encode(&moving);
            // No key-frame reset hides a broken reference chain at the wraps.
            assert_eq!(
                packet.metadata.frame_type == nc_encoder::FrameType::Key,
                frame == 0
            );
            let decoded = decoder
                .decode(&packet.data)
                .unwrap_or_else(|error| panic!("fast={fast}, frame={frame}: {error}"));
            equal(&decoded, encoder.reconstruction());
        }
    }
}

/// A moving pattern, so inter frames carry real vectors.
fn moving(width: usize, height: usize, frame: usize) -> Picture {
    let mut p = Picture::new(width, height, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = p.plane_mut(plane).view_mut();
        let (w, h) = (view.width(), view.height());
        for row in 0..h {
            for (col, value) in view.row_mut(row).iter_mut().enumerate() {
                *value = ((((col + 2 * frame) % w) * 13 + ((row + frame) % h) * 7 + col * row % 5)
                    % 256) as u8;
            }
        }
    }
    p
}

/// The bytes of 12 frames encoded with `temporal_layers` and `params`.
fn layered_bytes(temporal_layers: u8, params: ParamOverrides) -> Vec<u8> {
    let mut settings = config(64, 48, 30, params);
    settings.temporal_layers = temporal_layers;
    let mut encoder = Encoder::<crate::H264Backend>::new(settings).unwrap();
    (0..12)
        .flat_map(|frame| encoder.encode(&moving(64, 48, frame)).data)
        .collect()
}

#[test]
fn layer_count_parameter_takes_precedence_over_the_stream_setting() {
    // Fixed patterns (adaptive choice off), so that only the count differs.
    let fixed = |count: Option<f32>| {
        let mut params = ParamOverrides::default();
        params.set("layers.adaptive", 0.0);
        if let Some(count) = count {
            params.set("layers.count", count);
        }
        params
    };
    let flat = layered_bytes(1, fixed(Some(1.0)));
    let layered = layered_bytes(3, fixed(None));
    assert_ne!(layered, flat);
    // A preset turns layering on...
    assert_eq!(layered_bytes(1, fixed(Some(3.0))), layered);
    // ...or off, whatever the stream setting says.
    assert_eq!(layered_bytes(3, fixed(Some(1.0))), flat);
}

#[test]
fn layered_streams_and_their_lower_layers_decode_exactly() {
    for layers in [2u8, 3] {
        // The fixed patterns (adaptive structure choice off).
        let mut params = ParamOverrides::default();
        params.set("layers.adaptive", 0.0);
        let mut settings = config(64, 48, 30, params);
        settings.intra_period = 11; // keys interrupt mini-GOPs mid-way
        settings.temporal_layers = layers;
        let mut encoder = Encoder::<crate::H264Backend>::new(settings).unwrap();
        let mut packets = Vec::new();
        for frame in 0..30 {
            if frame == 17 {
                encoder.request_keyframe();
            }
            let packet = encoder.encode(&moving(64, 48, frame));
            let layer = crate::access_unit_layer(&packet.data, layers).unwrap();
            assert_eq!(layer, packet.metadata.temporal_layer);
            packets.push((packet, encoder.reconstruction().clone()));
        }
        // Every operating point: all layers, then without the top layer(s).
        for max_layer in (0..layers).rev() {
            let mut decoder = Decoder::new();
            let mut decoded = 0;
            for (packet, recon) in &packets {
                if packet.metadata.temporal_layer > max_layer {
                    continue;
                }
                let picture = decoder.decode(&packet.data).unwrap_or_else(|e| {
                    panic!(
                        "layers {layers} max {max_layer} frame {}: {e}",
                        packet.metadata.index
                    )
                });
                equal(&picture, recon);
                decoded += 1;
            }
            if max_layer + 1 == layers {
                assert_eq!(decoded, packets.len());
            } else {
                assert!((1..packets.len()).contains(&decoded));
            }
        }
    }
}
#[test]
fn roundtrip_per_macroblock_qp_offsets() {
    // Variance AQ gives flat macroblocks finer and textured ones coarser
    // QPs: mb_qp_delta with QP prediction, its modulo wrap near the QP
    // limits, per-macroblock dequantisation and deblocking QP averages.
    let half_flat = |index: usize| {
        let mut p = source(48, 32, index + 1);
        let mut view = p.plane_mut(PlaneIndex::Y).view_mut();
        for y in 0..view.height() {
            view.row_mut(y)[..24].fill(100 + index as u8);
        }
        p
    };
    for qp in [0, 26, 51] {
        let mut params = ParamOverrides::default();
        params.set("rate.aq_strength", 3.0);
        let mut enc = Encoder::<crate::H264Backend>::new(config(48, 32, qp, params)).unwrap();
        let mut plain =
            Encoder::<crate::H264Backend>::new(config(48, 32, qp, ParamOverrides::default()))
                .unwrap();
        let mut dec = Decoder::new();
        let mut differs = false;
        for index in 0..6 {
            let frame = enc.encode(&half_flat(index));
            differs |= frame.data != plain.encode(&half_flat(index)).data;
            let pic = dec
                .decode(&frame.data)
                .unwrap_or_else(|e| panic!("qp{qp} frame{index}: {e}"));
            equal(&pic, enc.reconstruction());
        }
        assert!(differs || qp == 0 || qp == 51, "qp{qp}: AQ changed nothing");
    }
}
/// `picture` as an NV12 buffer whose rows are `pad` bytes longer than needed.
fn nv12_padded(picture: &Picture, pad: usize) -> (Vec<u8>, usize, Vec<u8>, usize) {
    let (y_view, u_view, v_view) = (
        picture.plane(PlaneIndex::Y).view(),
        picture.plane(PlaneIndex::U).view(),
        picture.plane(PlaneIndex::V).view(),
    );
    let y_stride = y_view.width() + pad;
    let uv_stride = 2 * u_view.width() + pad;
    let mut y = vec![0xEE; y_stride * y_view.height()];
    let mut uv = vec![0xEE; uv_stride * u_view.height()];
    for row in 0..y_view.height() {
        y[row * y_stride..][..y_view.width()].copy_from_slice(y_view.row(row));
    }
    for row in 0..u_view.height() {
        let pairs = u_view.row(row).iter().zip(v_view.row(row));
        for (x, (&cb, &cr)) in pairs.enumerate() {
            uv[row * uv_stride + 2 * x] = cb;
            uv[row * uv_stride + 2 * x + 1] = cr;
        }
    }
    (y, y_stride, uv, uv_stride)
}
#[test]
fn nv12_input_codes_the_same_stream_as_i420() {
    let (width, height) = (48, 32);
    let new = || {
        Encoder::<crate::H264Backend>::new(config(width, height, 26, ParamOverrides::default()))
            .unwrap()
    };
    let (mut planar, mut camera) = (new(), new());
    let mut dec = Decoder::new();
    for index in 0..5 {
        let picture = source(width, height, index);
        let (y, y_stride, uv, uv_stride) = nv12_padded(&picture, 7);
        let frame = nc_common::RawFrame::nv12(
            nc_common::PlaneView::new(&y, y_stride, width, height).unwrap(),
            nc_common::PlaneView::new(&uv, uv_stride, width, height / 2).unwrap(),
        );
        let expected = planar.encode(&picture);
        let got = camera.encode_raw(&frame).unwrap();
        assert_eq!(got, expected, "frame {index}");
        equal(&dec.decode(&got.data).unwrap(), camera.reconstruction());
    }
    let wrong = nc_common::RawFrame::packed_i420(&[0; 24], 4, 4).unwrap();
    assert!(camera.encode_raw(&wrong).is_err());
}
#[test]
fn colour_signalling_reaches_the_decoder() {
    use nc_encoder::{ColourDescription, ColourInfo};
    for colour in [
        ColourInfo::default(),
        ColourInfo {
            description: Some(ColourDescription::BT709),
            full_range: true,
        },
        ColourInfo {
            description: None,
            full_range: true,
        },
    ] {
        let mut cfg = config(32, 32, 30, ParamOverrides::default());
        cfg.signal.colour = colour;
        let mut enc = Encoder::<crate::H264Backend>::new(cfg).unwrap();
        let mut dec = Decoder::new();
        for index in 0..3 {
            let frame = enc.encode(&source(32, 32, index));
            equal(&dec.decode(&frame.data).unwrap(), enc.reconstruction());
        }
        assert_eq!(dec.colour(), Some(colour));
    }
}
#[test]
fn identity_matrix_is_rejected_for_420_output() {
    use nc_encoder::{ColourDescription, ColourInfo, ConfigError};
    let mut cfg = config(32, 32, 30, ParamOverrides::default());
    cfg.signal.colour = ColourInfo {
        description: Some(ColourDescription {
            matrix: nc_common::colour::matrix::IDENTITY,
            ..ColourDescription::BT709
        }),
        full_range: true,
    };
    assert_eq!(
        Encoder::<crate::H264Backend>::new(cfg).err(),
        Some(ConfigError::Colour)
    );
}
/// A non-repeating texture panning left by 20 samples per frame: motion
/// vectors point right, towards intra refresh's dirty region.
fn panning(width: usize, height: usize, frame: usize) -> Picture {
    let mut p = Picture::new(width, height, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = p.plane_mut(plane).view_mut();
        let shift = if plane == PlaneIndex::Y { 20 } else { 10 };
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let gx = x + shift * frame;
                *v = ((gx * gx * 7 + y * y * 3 + gx * y + plane as usize * 50) % 251) as u8;
            }
        }
    }
    p
}
/// Frames after which a decoder with corrupted references must match the
/// encoder again: one sweep to start a new one, one to complete it.
const RECOVERY_SWEEPS: u64 = 2;
#[test]
fn intra_refresh_recovers_from_wrong_references() {
    let (width, height, period) = (160, 64, 4);
    let mut enc =
        Encoder::<crate::H264Backend>::new(config(width, height, 26, ParamOverrides::default()))
            .unwrap();
    enc.set_intra_refresh(Some(nc_encoder::IntraRefresh { period }))
        .unwrap();
    let mut dec = Decoder::new();
    let corrupt_after = 5;
    let mut mismatched = false;
    for index in 0..20u64 {
        let frame = enc.encode(&panning(width, height, index as usize));
        assert_eq!(
            frame.metadata.frame_type == nc_encoder::FrameType::Key,
            index == 0,
            "refresh replaces periodic keys"
        );
        let pic = dec.decode(&frame.data).unwrap();
        if index == corrupt_after {
            dec.corrupt_references(0);
        }
        let exact = (0..3).all(|p| {
            let p = nc_common::PlaneIndex::ALL[p];
            let (a, b) = (pic.plane(p).view(), enc.reconstruction().plane(p).view());
            (0..a.height()).all(|y| a.row(y) == b.row(y))
        });
        if index > corrupt_after + RECOVERY_SWEEPS * u64::from(period) {
            assert!(exact, "frame {index} not recovered");
        } else if index > corrupt_after {
            mismatched |= !exact;
        } else {
            assert!(exact, "frame {index}");
        }
    }
    assert!(mismatched, "the corruption had no effect");
}
/// Encode a panning texture with a long-term reference every 4 frames in
/// `temporal_layers` fixed layers; the receiver loses `lost` and reports
/// it, and must decode every other frame exactly, with no key frame after
/// the first.
fn long_term_recovery(temporal_layers: u8, lost: &[u64], frames: u64) {
    let (width, height) = (128, 64);
    let mut params = ParamOverrides::default();
    params.set("ltr.interval", 4.0);
    params.set("layers.adaptive", 0.0);
    let cfg = EncoderConfig {
        intra_period: 1000,
        temporal_layers,
        ..config(width, height, 30, params)
    };
    let mut enc = Encoder::<crate::H264Backend>::new(cfg).unwrap();
    let mut dec = Decoder::new();
    for index in 0..frames {
        let frame = enc.encode(&panning(width, height, index as usize));
        assert_eq!(
            frame.metadata.frame_type == nc_encoder::FrameType::Key,
            index == 0,
            "frame {index}: recovery frames are inter"
        );
        if lost.contains(&index) {
            enc.report_loss(index);
            continue;
        }
        let pic = dec
            .decode(&frame.data)
            .unwrap_or_else(|e| panic!("frame {index}: {e}"));
        equal(&pic, enc.reconstruction());
        enc.acknowledge(index);
    }
}
/// A receiver that loses marked frames and keys, and reports each loss
/// three frames late, never shows a picture decoded from the wrong
/// reference: every frame either decodes exactly or is refused
/// (`MissingReference`). A lost mark leaves no picture under the new
/// long-term index; a lost IDR leaves a `frame_num` gap.
fn lost_marks_and_keys_are_refused(temporal_layers: u8, lost: &[u64]) {
    let (width, height) = (128, 64);
    let mut params = ParamOverrides::default();
    params.set("ltr.interval", 4.0);
    params.set("layers.adaptive", 0.0);
    let cfg = EncoderConfig {
        intra_period: 16,
        temporal_layers,
        ..config(width, height, 30, params)
    };
    let mut enc = Encoder::<crate::H264Backend>::new(cfg).unwrap();
    let mut dec = Decoder::new();
    let mut refused = 0;
    let mut last_decoded = 0;
    for index in 0..48 {
        if let Some(&late) = lost.iter().find(|&&l| l + 3 == index) {
            enc.report_loss(late);
        }
        let frame = enc.encode(&panning(width, height, index as usize));
        if lost.contains(&index) {
            continue;
        }
        match dec.decode(&frame.data) {
            Ok(pic) => {
                equal(&pic, enc.reconstruction());
                enc.acknowledge(index);
                last_decoded = index;
            }
            Err(DecodeError::MissingReference) => refused += 1,
            Err(e) => panic!("frame {index}: {e}"),
        }
    }
    assert!(refused > 0, "no frame depended on a lost one");
    assert_eq!(last_decoded, 47, "the receiver recovered");
}
#[test]
fn lost_marks_and_keys_are_refused_in_a_flat_chain() {
    // 8 is a mark (every 4 frames once acknowledged), 16 a key.
    lost_marks_and_keys_are_refused(1, &[8, 16, 29]);
}
#[test]
fn lost_keys_in_layered_long_term_streams_are_refused() {
    // Keys at 16 and 35 are lost: the T0 pictures after them name the key
    // as long-term index 0, which the receiver holds from frame 0 or 16
    // unless the gap through frame_num 0 drops it. The loss of 16, reported
    // at 19, is answered by a key there, which restarts the key schedule
    // (`key_clock.rs`): the next scheduled key is 35, not 32.
    lost_marks_and_keys_are_refused(3, &[16, 17, 18, 35]);
}
#[test]
fn lost_marks_and_keys_are_refused_with_three_layers() {
    // 8 is a T0 mark, 16 a key, 28 a T0 frame.
    lost_marks_and_keys_are_refused(3, &[8, 16, 28]);
}
/// Frame 9 is lost and its report reaches the encoder only after frame
/// 11 was sent: the frames between arrive, predict from the "non-existing"
/// frame the `frame_num` gap infers (§8.2.5.2) and must be refused, not
/// decoded from the wrong picture; the recovery frame then decodes exactly.
#[test]
fn frames_after_a_loss_are_refused_until_recovery() {
    let (width, height) = (128, 64);
    let mut params = ParamOverrides::default();
    params.set("ltr.interval", 4.0);
    params.set("layers.adaptive", 0.0);
    // A flat chain: frame 9 is referenced (the backend default is layered).
    params.set("layers.count", 1.0);
    let cfg = EncoderConfig {
        intra_period: 1000,
        ..config(width, height, 30, params)
    };
    let mut enc = Encoder::<crate::H264Backend>::new(cfg).unwrap();
    let mut dec = Decoder::new();
    for index in 0..14 {
        if index == 12 {
            enc.report_loss(9);
        }
        let frame = enc.encode(&panning(width, height, index as usize));
        match index {
            9 => {} // lost
            10 | 11 => assert_eq!(
                dec.decode(&frame.data).unwrap_err(),
                DecodeError::MissingReference,
                "frame {index}"
            ),
            _ => {
                let pic = dec
                    .decode(&frame.data)
                    .unwrap_or_else(|e| panic!("frame {index}: {e}"));
                equal(&pic, enc.reconstruction());
                enc.acknowledge(index);
            }
        }
    }
}
#[test]
fn long_term_reference_recovers_lost_frames() {
    // Each loss after a mark was acknowledged.
    long_term_recovery(1, &[9, 17], 26);
}
#[test]
fn long_term_reference_recovers_lost_frames_with_two_layers() {
    // Frame 10 is T0 (recovered from the LTR marked at 8, restarting the
    // pattern at 11); frame 14 is T1, whose loss needs nothing.
    long_term_recovery(2, &[10, 14], 40);
}
#[test]
fn long_term_reference_recovers_lost_frames_with_three_layers() {
    // Frame 10 is T1 (a reference, recovered from the LTR marked at 8,
    // restarting the pattern at 11); frame 14 is T2, whose loss needs
    // nothing.
    long_term_recovery(3, &[10, 14], 40);
}

/// Packets and reconstructions of `frames` moving frames with `params`,
/// under rate control at `bitrate` (bits/s) if given.
fn coded_sequence(
    settings: EncoderConfig,
    bitrate: Option<u64>,
    frames: usize,
) -> (
    Vec<Vec<u8>>,
    Vec<Picture>,
    Option<nc_encoder::RateControlStats>,
) {
    let (width, height) = (settings.width, settings.height);
    let mut encoder = Encoder::<crate::H264Backend>::new(settings).unwrap();
    if let Some(bps) = bitrate {
        let mut rate = nc_encoder::RateControlConfig::new(bps);
        rate.buffer_ms = 200;
        encoder.set_rate_control(rate).unwrap();
    }
    let (mut packets, mut recons) = (Vec::new(), Vec::new());
    for frame in 0..frames {
        if frame == 9 {
            encoder.request_keyframe();
        }
        packets.push(encoder.encode(&moving(width, height, frame)).data);
        recons.push(encoder.reconstruction().clone());
    }
    (packets, recons, encoder.rate_control_stats())
}

/// The recode contract (`CodecBackend::RECODE`): coding every frame twice
/// (`debug.recode_identity`) leaves the stream and the reconstruction
/// unchanged, across keys, a requested key, layers, the long-term
/// reference and rate control.
#[test]
fn recoding_every_frame_changes_nothing() {
    let cases: [(u8, f32, Option<u64>); 4] = [
        (1, 0., None),
        (3, 0., None),
        (1, 4., Some(150_000)),
        (2, 0., Some(150_000)),
    ];
    for (layers, ltr_interval, bitrate) in cases {
        let coded = |identity: f32| {
            let mut params = ParamOverrides::default();
            params.set("debug.recode_identity", identity);
            params.set("ltr.interval", ltr_interval);
            let mut settings = config(64, 48, 30, params);
            settings.intra_period = 7;
            settings.temporal_layers = layers;
            coded_sequence(settings, bitrate, 16)
        };
        let (once, once_recon, _) = coded(0.);
        let (twice, twice_recon, _) = coded(1.);
        assert_eq!(
            once, twice,
            "layers {layers} ltr {ltr_interval} rate {bitrate:?}"
        );
        for (a, b) in once_recon.iter().zip(&twice_recon) {
            equal(a, b);
        }
    }
}

/// `rate.recode_overflow`: frames that would overflow a small buffer are
/// coded again, coarser, and the stream still decodes to the encoder's
/// reconstruction.
#[test]
fn overflowing_frames_are_recoded_and_decode_exactly() {
    let mut params = ParamOverrides::default();
    params.set("rate.recode_overflow", 1.);
    let (packets, recons, stats) = coded_sequence(config(64, 48, 30, params), Some(20_000), 16);
    assert!(stats.unwrap().recoded_frames > 0);
    let mut decoder = Decoder::new();
    for (packet, recon) in packets.iter().zip(&recons) {
        equal(&decoder.decode(packet).unwrap(), recon);
    }
}
#[test]
fn shown_pictures_equal_decoded_ones() {
    // 102x50 is cropped from the coded 112x64 (frame cropping).
    for (width, height) in [(32, 32), (102, 50)] {
        let cfg = config(width, height, 30, ParamOverrides::default());
        let mut enc = Encoder::<crate::H264Backend>::new(cfg).unwrap();
        let (mut owned, mut borrowed) = (Decoder::new(), Decoder::new());
        for index in 0..6 {
            let frame = enc.encode(&source(width, height, index));
            let decoded = owned.decode(&frame.data).unwrap();
            borrowed.decode_shown(&frame.data).unwrap();
            let shown = borrowed.shown().unwrap();
            assert_eq!((shown.width(), shown.height()), (width, height));
            for plane in PlaneIndex::ALL {
                assert!(
                    shown
                        .plane(plane)
                        .rows()
                        .eq(decoded.plane(plane).view().rows())
                );
            }
        }
    }
}
#[test]
fn disposable_overlay_changes_only_disposable_frames_and_decodes() {
    const FRAMES: usize = 8;
    let layered = |settings: &[(&str, f32)]| {
        let mut params = ParamOverrides::default();
        params.set("layers.count", 2.0);
        params.set("layers.adaptive", 0.0);
        for &(name, value) in settings {
            params.set(name, value);
        }
        let cfg = EncoderConfig {
            intra_period: 300,
            ..config(64, 48, 30, params)
        };
        let mut enc = Encoder::<crate::H264Backend>::new(cfg).unwrap();
        let mut dec = Decoder::new();
        (0..FRAMES)
            .map(|index| {
                let frame = enc.encode(&panning(64, 48, index));
                equal(&dec.decode(&frame.data).unwrap(), enc.reconstruction());
                frame
            })
            .collect::<Vec<_>>()
    };
    let plain = layered(&[]);
    let cheap = layered(&[
        ("nonbase.h264.deblock_inter", 0.0),
        ("nonbase.h264.inter_zero_luma_scale", 3.0),
        ("nonbase.decision.subpel_half_only", 1.0),
    ]);
    // Only the disposable T1 frames run the cheap settings; T0 frames
    // reference only T0 frames, so they stay identical.
    for (a, b) in plain.iter().zip(&cheap) {
        assert_eq!(a.data == b.data, a.metadata.temporal_layer == 0);
    }
}
/// The chroma policy's offsets follow the last picture's luma/chroma error
/// ratio: each picture names a PPS sent with the key, and decodes to the
/// reconstruction. A discarded coding's ratio reaches no later picture.
#[test]
fn chroma_offsets_that_follow_the_error_ratio_decode_exactly() {
    let coded = |gap_slope: f32, recoded: f32| {
        let mut params = ParamOverrides::default();
        params.set("chroma.policy", 2.0);
        params.set("chroma.gap_slope", gap_slope);
        params.set("debug.recode_identity", recoded);
        let (packets, recons, _) = coded_sequence(config(64, 48, 34, params), None, 8);
        let mut decoder = Decoder::new();
        for (packet, recon) in packets.iter().zip(&recons) {
            equal(&decoder.decode(packet).unwrap(), recon);
        }
        packets
    };
    let following = coded(0.25, 0.0);
    assert_ne!(following, coded(0.0, 0.0), "the ratio moved no offset");
    assert_eq!(following, coded(0.25, 1.0));
}
#[test]
fn unseen_frames_signal_deblocking_without_running_it() {
    // A caller that never reads the reconstruction gets the same stream;
    // the disposable T1 frames' deblocking is only signalled, so their
    // encoder copy is the unfiltered picture while a decoder filters it.
    let unfiltered = unread_path_frames_left_unfiltered(&[], None);
    assert!(unfiltered > 0, "no disposable frame skipped its deblocking");
}
#[test]
fn unseen_frames_under_rate_control_skip_their_filters() {
    // Rate control observes frames' luma distortion (its key-quality
    // model): measured on the unfiltered picture of an unread frame it
    // differed from the read one's and moved later quantizers (H.264 medium,
    // crowd 720p, 450 kbps, two layers: QP 44 against 43 at frame 88, Astra
    // review 2026-12-02). Disposable frames now feed no distortion reader in
    // either mode, so the streams are equal and their filters still skip.
    let unfiltered = unread_path_frames_left_unfiltered(&[], Some(UNREAD_PATH_BITRATE));
    assert!(unfiltered > 0, "no disposable frame skipped its deblocking");
}
/// The rate (bits/s) the unread-path tests code under rate control at.
const UNREAD_PATH_BITRATE: u64 = 200_000;
/// Codes a two-layer stream with `settings` (under rate control at
/// `bitrate`, if given), reading the reconstruction and not: the streams
/// are equal, and every read reconstruction and every referenced unread one
/// equals the decode. Returns how many unread disposable frames do not (their
/// filters or reconstruction were left out).
fn unread_path_frames_left_unfiltered(settings: &[(&str, f32)], bitrate: Option<u64>) -> usize {
    unread_path_coding(settings, bitrate, (64, 48, 8), panning)
}
/// [`unread_path_frames_left_unfiltered`] of `frames` frames of `source`
/// at `width` x `height`, under a `bitrate` rate control's tightest buffer.
fn unread_path_coding(
    settings: &[(&str, f32)],
    bitrate: Option<u64>,
    (width, height, frames): (usize, usize, usize),
    source: fn(usize, usize, usize) -> Picture,
) -> usize {
    let layered = |read: bool| {
        let mut params = ParamOverrides::default();
        params.set("layers.count", 2.0);
        params.set("layers.adaptive", 0.0);
        for &(name, value) in settings {
            params.set(name, value);
        }
        let cfg = EncoderConfig {
            intra_period: 300,
            ..config(width, height, 30, params)
        };
        let mut enc = Encoder::<crate::H264Backend>::new(cfg).unwrap();
        if let Some(bps) = bitrate {
            enc.set_rate_control(nc_encoder::RateControlConfig::new(bps))
                .unwrap();
        }
        enc.set_reconstruction_read(read);
        let mut dec = Decoder::new();
        (0..frames)
            .map(|index| {
                let frame = enc.encode(&source(width, height, index));
                let decoded = dec.decode(&frame.data).unwrap();
                let recon = enc.reconstruction();
                let matches = PlaneIndex::ALL.into_iter().all(|plane| {
                    let (a, b) = (recon.plane(plane).view(), decoded.plane(plane).view());
                    (0..a.height()).all(|y| a.row(y) == b.row(y))
                });
                (frame, matches)
            })
            .collect::<Vec<_>>()
    };
    let read = layered(true);
    let unread = layered(false);
    let mut unfiltered = 0;
    for ((a, a_matches), (b, b_matches)) in read.into_iter().zip(unread) {
        assert_eq!(a.data, b.data);
        assert!(a_matches);
        let referenced = b.metadata.temporal_layer == 0;
        assert!(b_matches || !referenced);
        unfiltered += usize::from(!b_matches);
    }
    unfiltered
}
#[test]
fn a_stream_resize_keeps_the_unread_reconstruction() {
    // `set_resolution` rebuilds the encoder: a caller that does not read
    // the reconstruction keeps skipping the disposable frames' deblocking
    // after the switch, as before it (it was reset to read, review
    // 2026-12-02).
    const FRAMES: usize = 6;
    let mut params = ParamOverrides::default();
    params.set("layers.count", 2.0);
    params.set("layers.adaptive", 0.0);
    let cfg = EncoderConfig {
        intra_period: 300,
        ..config(64, 48, 30, params)
    };
    let mut enc = Encoder::<crate::H264Backend>::new(cfg).unwrap();
    enc.set_reconstruction_read(false);
    // Disposable frames whose encoder copy is not the decoded picture.
    let unfiltered = |enc: &mut Encoder<crate::H264Backend>, (width, height): (usize, usize)| {
        let mut dec = Decoder::new();
        (0..FRAMES)
            .filter(|&index| {
                let frame = enc.encode(&panning(width, height, index));
                let decoded = dec.decode(&frame.data).unwrap();
                let recon = enc.reconstruction();
                frame.metadata.temporal_layer > 0
                    && PlaneIndex::ALL.into_iter().any(|plane| {
                        let (a, b) = (recon.plane(plane).view(), decoded.plane(plane).view());
                        (0..a.height()).any(|y| a.row(y) != b.row(y))
                    })
            })
            .count()
    };
    assert!(unfiltered(&mut enc, (64, 48)) > 0, "before the resize");
    enc.set_resolution(96, 64).unwrap();
    assert!(unfiltered(&mut enc, (96, 64)) > 0, "after the resize");
}
#[test]
fn stream_fixed_parameters_are_not_per_frame() {
    for name in ["nonbase.h264.chroma_qp_offset", "nonbase.h264.cavlc"] {
        let mut params = ParamOverrides::default();
        params.set(name, 1.0);
        assert!(Encoder::<crate::H264Backend>::new(config(32, 32, 30, params)).is_err());
    }
}
#[test]
fn startup_lookahead_switch_turns_the_lookahead_off() {
    // A fixed-QP H.264 stream asks for the second frame (its moving-camera
    // key offset, `rate.fixed_qp_moving_key`); `rate.startup_lookahead` 0
    // asks for none, so the CLI and capture loops code the first frame at
    // once. Rate control reads no look-ahead, so a rate-controlled stream
    // never asks.
    let wants = |params: ParamOverrides, rate_controlled: bool| {
        let mut enc = Encoder::<crate::H264Backend>::new(config(64, 64, 30, params)).unwrap();
        if rate_controlled {
            enc.set_rate_control(nc_encoder::RateControlConfig::new(200_000))
                .unwrap();
        }
        enc.wants_look_ahead()
    };
    assert!(wants(ParamOverrides::default(), false));
    assert!(!wants(ParamOverrides::default(), true));
    let mut off = ParamOverrides::default();
    off.set("rate.startup_lookahead", 0.);
    assert!(!wants(off, false));
}

/// x264 streams of 18 pictures with an open group every 6 (no IDR picture but
/// the first), as progressive and as interlaced (MBAFF) frames.
const OPEN_GROUPS: [&[u8]; 2] = [
    include_bytes!("testdata/open_group_frames.264"),
    include_bytes!("testdata/open_group_mbaff.264"),
];

/// A copy of the visible samples.
fn visible(shown: &ShownPicture<'_>) -> Picture {
    let mut picture = Picture::new(shown.width(), shown.height(), 0).unwrap();
    shown.copy_to(&mut picture);
    picture
}

/// Every picture `units` give, in output order.
fn shown_pictures(decoder: &mut Decoder, units: &[&[u8]]) -> Vec<Picture> {
    for unit in units {
        decoder.push_nal(unit).unwrap();
    }
    decoder.flush();
    std::iter::from_fn(|| decoder.next_output())
        .map(|picture| {
            let DecodedPicture::Eight(picture) = picture else {
                panic!("an 8-bit stream");
            };
            visible(&picture.view())
        })
        .collect()
}

#[test]
fn decoding_begins_at_an_open_group() {
    for stream in OPEN_GROUPS {
        let units: Vec<&[u8]> = annex_b_units(stream).unwrap();
        let whole = shown_pictures(&mut Decoder::new(), &units);
        assert_eq!(whole.len(), 18);
        let of_type = |unit: &[u8], kind| unit[0] & NAL_TYPE_MASK == kind;
        let parameters: Vec<&[u8]> = units
            .iter()
            .copied()
            .filter(|unit| of_type(unit, NAL_SPS) || of_type(unit, NAL_PPS))
            .take(2)
            .collect();
        let starts: Vec<usize> = (0..units.len())
            .filter(|&at| {
                of_type(units[at], NAL_SEI)
                    && is_exact_recovery_point(&unescape_rbsp(&units[at][1..]).unwrap())
            })
            .collect();
        assert_eq!(starts.len(), 2);
        let mut reused = Decoder::new();
        for (group, &at) in starts.iter().enumerate() {
            let mut from_group = parameters.clone();
            from_group.extend(&units[at..]);
            reused.restart();
            for decoder in [&mut Decoder::new(), &mut reused] {
                let pictures = shown_pictures(decoder, &from_group);
                assert!(!pictures.is_empty() && pictures.len() < whole.len());
                for (got, want) in pictures.iter().rev().zip(whole.iter().rev()) {
                    equal(got, want);
                }
                // The I picture is the first one shown: the ones before it are left out.
                assert!(pictures.len() <= whole.len() - 6 * (group + 1) + 1);
            }
            // Without the recovery point nothing says the I picture is a start.
            let picture = units[at..].iter().find(|unit| of_type(unit, NAL_SLICE));
            let start = |units: &[&[u8]]| PacketParser::default().read(units).unwrap().start;
            assert_eq!(start(&[units[at], picture.unwrap()]), Start::OpenGop);
            assert_eq!(start(&[picture.unwrap()]), Start::No);
            let mut decoder = Decoder::new();
            for unit in &parameters {
                decoder.push_nal(unit).unwrap();
            }
            assert_eq!(
                decoder.push_nal(picture.unwrap()).unwrap_err(),
                DecodeError::MissingKey
            );
        }
    }
}

#[test]
fn only_an_immediate_recovery_point_is_a_start() {
    // recovery_frame_cnt 0 is the bit 1; 4 is 00101.
    assert!(is_exact_recovery_point(&[6, 1, 0b1100_0100, 0x80]));
    assert!(!is_exact_recovery_point(&[6, 1, 0b0010_1100, 0x80]));
    // After another message, and messages cut short.
    assert!(is_exact_recovery_point(&[5, 2, 0, 0, 6, 1, 0xc4, 0x80]));
    assert!(!is_exact_recovery_point(&[5, 200, 0, 0, 6, 1, 0xc4, 0x80]));
    assert!(!is_exact_recovery_point(&[0xff, 0xff]));
    assert!(!is_exact_recovery_point(&[]));
}
