//! The second reference beside temporal layers
//! (`CodecBackend::SECOND_REFERENCE_WITH_LAYERS`), through the shared
//! engine: a layered VP9 stream that keeps its high-quality frame in the
//! long-term slot decodes exactly against the encoder's reconstruction, its
//! base-layer sub-stream (kept by refresh mask, `access_unit_layer`)
//! decodes exactly on its own, and the frames carry the second reference.
use nc_common::{Picture, PlaneIndex, yuv};
use nc_encoder::{Codec, Encoder, EncoderConfig, FrameRate, ParamOverrides, StreamSignal};
use nc_vp9::Vp9Backend;
use nc_vp9::access_unit_layer;
use nc_vp9::stream::Decoder;

/// Temporal layers of every case (L1T3).
const LAYERS: u8 = 3;
const WIDTH: usize = 64;
const HEIGHT: usize = 48;

/// A static textured background with a bright square moving across it, so
/// an older high-quality frame predicts the background as well as the
/// previous frame does.
fn scene(frame: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let shift = usize::from(plane != PlaneIndex::Y);
        let mut view = picture.plane_mut(plane).view_mut();
        let square_x = (frame * 2) % (WIDTH >> shift);
        for y in 0..view.height() {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                let inside = x.wrapping_sub(square_x) < (16 >> shift) && y < (16 >> shift);
                *sample = if inside {
                    230
                } else {
                    ((x * 7 + y * 3) ^ (x * y / 5) ^ (plane as usize * 40)) as u8
                };
            }
        }
    }
    picture
}

fn bytes(picture: &Picture) -> Vec<u8> {
    let mut out = Vec::new();
    yuv::write_frame(&mut out, picture).unwrap();
    out
}

/// One coded frame: its packet, the encoder's reconstruction, its temporal
/// layer and whether it carried a second reference.
struct Coded {
    packet: Vec<u8>,
    recon: Vec<u8>,
    layer: u8,
    second: bool,
}

/// `frames` frames of [`scene`] coded L1T3 with `params`, one key.
fn code(params: &[(&str, f32)], frames: usize) -> Vec<Coded> {
    let mut config = EncoderConfig {
        codec: Codec::Vp9,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 120,
        intra_period: 1000,
        temporal_layers: LAYERS,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: ParamOverrides::default().coding_every_frame(),
    };
    for &(name, value) in params {
        config.params.set(name, value);
    }
    let mut encoder = Encoder::<Vp9Backend>::new(config).unwrap();
    (0..frames)
        .map(|frame| {
            let encoded = encoder.encode(&scene(frame));
            Coded {
                packet: encoded.data,
                recon: bytes(encoder.reconstruction()),
                layer: encoded.metadata.temporal_layer,
                second: encoded.metadata.references.iter().count() > 1,
            }
        })
        .collect()
}

/// The full stream and its base-layer sub-stream both decode exactly, and
/// the refresh mask names each frame's layer as the encoder coded it.
fn assert_stream_and_base_layer_decode(case: &str, coded: &[Coded]) {
    let mut full = Decoder::new();
    let mut base = Decoder::new();
    for (index, frame) in coded.iter().enumerate() {
        let decoded = full.decode(&frame.packet).unwrap();
        assert_eq!(bytes(&decoded), frame.recon, "{case}: frame {index}");
        let layer = access_unit_layer(&frame.packet, LAYERS).unwrap();
        assert_eq!(layer, frame.layer, "{case}: frame {index} layer");
        if layer == 0 {
            let decoded = base.decode(&frame.packet).unwrap();
            assert_eq!(bytes(&decoded), frame.recon, "{case}: base frame {index}");
        }
    }
}

#[test]
fn every_frame_second_reference_beside_fixed_layers() {
    let params = [("layers.adaptive", 0.0), ("refs.second", 1.0)];
    let coded = code(&params, 24);
    assert_stream_and_base_layer_decode("refs.second 1", &coded);
    assert!(coded.iter().any(|frame| frame.second && frame.layer > 0));
    // The blocks chose it: the stream differs from one without it.
    let without = code(&[("layers.adaptive", 0.0), ("structure.unified", 0.0)], 24);
    assert!(
        coded
            .iter()
            .zip(&without)
            .any(|(with, plain)| with.packet != plain.packet)
    );
}

#[test]
fn the_unified_plan_beside_adaptive_layers() {
    // VP9's default plan (`structure.unified` 1) beside the adaptive
    // structure: its flat mini-GOPs (this static scene's) carry the second
    // reference on their high-quality frames, where the plan stepped aside
    // for the whole stream before.
    let coded = code(&[], 32);
    assert_stream_and_base_layer_decode("plan, adaptive", &coded);
    assert!(coded.iter().any(|frame| frame.second));
}

#[test]
fn a_held_reference_past_its_reach_keeps_the_base_layer_valid() {
    // A hold longer than the stream (`refs.second_hold`, VP9 Slow): past
    // VP9's reach (64 frames) the held frame is replaced, by a base-layer
    // frame only (`SecondReference::refreshes`), so the base-layer
    // sub-stream holds the same frame in the slot.
    let params = [
        ("layers.adaptive", 0.0),
        ("refs.second", 1.0),
        ("refs.second_hold", 5.0),
    ];
    let coded = code(&params, 80);
    assert_stream_and_base_layer_decode("held", &coded);
}

#[test]
fn the_unified_plan_beside_fixed_layers_chains_the_cadence_bases() {
    // The plan beside a fixed L1T3 structure: the high-quality frame is the
    // QP cadence's base picture on the base layer
    // (`Encoder::holds_second_reference`), so a base picture predicts from
    // the previous one through the long-term slot as well as from the T0
    // before it. When every T0 frame refreshed the slot, the next T0's
    // primary reference was the held frame itself and no frame carried it.
    // Frames above the base layer never do.
    let params = [
        ("layers.adaptive", 0.0),
        ("structure.secondary_min_depth", 0.0),
    ];
    let coded = code(&params, 48);
    assert_stream_and_base_layer_decode("plan, fixed layers", &coded);
    assert!(coded.iter().any(|frame| frame.second && frame.layer == 0));
    assert!(!coded.iter().any(|frame| frame.second && frame.layer > 0));
}

#[test]
fn without_a_cadence_the_base_layer_renews_the_second_reference_past_its_reach() {
    // No QP cadence (period 1, no start-up): no frame is a cadence base, so
    // every base-layer frame holds the second reference
    // (`Encoder::holds_second_reference`) and a later frame predicting from
    // another picture of the mini-GOP still has it. Holding it on cadence
    // bases only left the key in the slot, which lapsed at VP9's reach (64
    // frames): no frame past it carried a second reference.
    let params = [
        ("layers.adaptive", 0.0),
        ("refs.second", 1.0),
        ("rate.cadence_period", 1.0),
        ("rate.cadence_startup_period", 0.0),
    ];
    let coded = code(&params, 160);
    assert_stream_and_base_layer_decode("no cadence", &coded);
    assert!(coded.iter().skip(100).any(|frame| frame.second));
}

/// One frame of a 96x64 scene for [`code_at`]: the textured background with
/// the square, at that size.
fn scene_at(frame: usize, (width, height): (usize, usize)) -> Picture {
    let mut picture = Picture::new(width, height, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let shift = usize::from(plane != PlaneIndex::Y);
        let mut view = picture.plane_mut(plane).view_mut();
        let square_x = (frame * 2) % (width >> shift);
        for y in 0..view.height() {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                let inside = x.wrapping_sub(square_x) < (16 >> shift) && y < (16 >> shift);
                *sample = if inside {
                    230
                } else {
                    ((x * 7 + y * 3) ^ (x * y / 5) ^ (plane as usize * 40)) as u8
                };
            }
        }
    }
    picture
}

#[test]
fn an_odd_phase_switch_to_layers_renews_the_second_reference_past_its_reach() {
    // Review 2026-12-09: flat for the first five frames, then L1T2 (the
    // forced rest), with a period-4 cadence: every later T0 is odd and every
    // cadence base even, so no high-quality frame renewed the slot and the
    // second reference lapsed at the reach (none from input 69 to 95). A
    // base-layer frame at the reach renews it (`SecondReference::refreshes`).
    let size = (96, 64);
    let mut config = EncoderConfig {
        codec: Codec::Vp9,
        width: size.0,
        height: size.1,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 120,
        intra_period: 1000,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: ParamOverrides::default().coding_every_frame(),
    };
    for (name, value) in [
        ("layers.count", 3.0),
        ("layers.adaptive", 1.0),
        ("hold.enable", 0.0),
        ("refs.second", 1.0),
        ("rate.cadence_startup_period", 0.0),
        ("rate.cadence_period", 4.0),
        ("rate.structure_force", 1.0),
        ("rate.structure_force_from", 0.0),
        ("rate.structure_force_rest", 2.0),
        ("rate.structure_force_frames", 5.0),
    ] {
        config.params.set(name, value);
    }
    let mut encoder = Encoder::<Vp9Backend>::new(config).unwrap();
    encoder
        .set_rate_control(nc_encoder::RateControlConfig::new(200_000))
        .unwrap();
    let mut decoder = Decoder::new();
    let mut late_second = 0;
    for frame in 0..96 {
        let encoded = encoder.encode(&scene_at(frame, size));
        let decoded = decoder.decode(&encoded.data).unwrap();
        assert_eq!(
            bytes(&decoded),
            bytes(encoder.reconstruction()),
            "frame {frame}"
        );
        if frame >= 69 && encoded.metadata.references.iter().count() > 1 {
            late_second += 1;
        }
    }
    assert!(late_second > 0, "no second reference past the reach");
}
