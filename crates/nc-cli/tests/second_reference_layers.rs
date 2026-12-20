//! The second reference beside temporal layers
//! (`CodecBackend::SECOND_REFERENCE_WITH_LAYERS`), through the shared
//! engine: a layered stream that keeps its high-quality picture in the
//! long-term slot decodes exactly against the encoder's reconstruction, its
//! base-layer sub-stream decodes exactly on its own, and the pictures carry
//! the second reference. Checked for HEVC (the slot is a short-term entry of
//! every slice's reference picture set; base layer kept by `TemporalId`,
//! §10), AV2 (one more explicitly named reference slot; kept by
//! `temporal_id`) and VP9 (kept by refresh mask; its 64-frame reach adds the
//! renewal cases at the end).

use nc_av2::Av2Backend;
use nc_common::{Picture, PlaneIndex, yuv};
use nc_encoder::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, ParamOverrides, RateControlConfig,
    StreamSignal,
};
use nc_hevc::HevcBackend;
use nc_vp9::Vp9Backend;

/// Temporal layers of every case (L1T3).
const LAYERS: u8 = 3;
const SIZE: (usize, usize) = (64, 48);

/// A decoder of one codec's packets, each into its picture.
type Decode = Box<dyn FnMut(&[u8]) -> Picture>;

/// What a case needs of one codec: its encoder settings and decoders.
struct Target {
    codec: Codec,
    quantizer: u32,
    block_log2: u8,
    /// A fresh decoder of the codec's packets.
    decoder: fn() -> Decode,
    /// The temporal layer a packet's headers name.
    layer: fn(&[u8]) -> u8,
}

const HEVC: Target = Target {
    codec: Codec::Hevc,
    quantizer: 30,
    block_log2: 6,
    decoder: || {
        let mut decoder = nc_hevc::Decoder::new();
        Box::new(move |packet| decoder.decode(packet).unwrap())
    },
    layer: |packet| nc_hevc::access_unit_layer(packet).unwrap(),
};

const AV2: Target = Target {
    codec: Codec::Av2,
    quantizer: 120,
    block_log2: 3,
    decoder: || {
        let mut decoder = nc_av2::Decoder::default();
        Box::new(move |packet| decoder.decode(packet).unwrap())
    },
    layer: |packet| nc_av2::temporal_unit_layer(packet).unwrap(),
};

const VP9: Target = Target {
    codec: Codec::Vp9,
    quantizer: 120,
    block_log2: 4,
    decoder: || {
        let mut decoder = nc_vp9::stream::Decoder::new();
        Box::new(move |packet| decoder.decode(packet).unwrap())
    },
    layer: |packet| nc_vp9::access_unit_layer(packet, LAYERS).unwrap(),
};

/// A static textured background with a bright square moving across it, so
/// an older high-quality picture predicts the background as well as the
/// previous picture does.
fn scene(frame: usize, (width, height): (usize, usize)) -> Picture {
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

fn bytes(picture: &Picture) -> Vec<u8> {
    let mut out = Vec::new();
    yuv::write_frame(&mut out, picture).unwrap();
    out
}

/// One coded picture: its packet, the encoder's reconstruction, its
/// temporal layer and whether it carried a second reference.
struct Coded {
    packet: Vec<u8>,
    recon: Vec<u8>,
    layer: u8,
    second: bool,
}

/// The encoder configuration of `target` at `size`, `temporal_layers`
/// fixed, one key, with `params`.
fn config(
    target: &Target,
    size: (usize, usize),
    temporal_layers: u8,
    params: &[(&str, f32)],
) -> EncoderConfig {
    let mut config = EncoderConfig {
        codec: target.codec,
        width: size.0,
        height: size.1,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: target.quantizer,
        intra_period: 1000,
        temporal_layers,
        block_log2: target.block_log2,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: ParamOverrides::default().coding_every_frame(),
    };
    for &(name, value) in params {
        config.params.set(name, value);
    }
    config
}

/// `frames` pictures of [`scene`] coded L1T3 with `params`, one key.
fn code<B: CodecBackend>(target: &Target, params: &[(&str, f32)], frames: usize) -> Vec<Coded> {
    let mut encoder = Encoder::<B>::new(config(target, SIZE, LAYERS, params)).unwrap();
    (0..frames)
        .map(|frame| {
            let encoded = encoder.encode(&scene(frame, SIZE));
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
/// each picture's headers name the layer the encoder coded.
fn assert_stream_and_base_layer_decode(target: &Target, case: &str, coded: &[Coded]) {
    let codec = target.codec;
    let (mut full, mut base) = ((target.decoder)(), (target.decoder)());
    for (index, frame) in coded.iter().enumerate() {
        assert_eq!(
            bytes(&full(&frame.packet)),
            frame.recon,
            "{codec:?} {case}: frame {index}"
        );
        let layer = (target.layer)(&frame.packet);
        assert_eq!(layer, frame.layer, "{codec:?} {case}: frame {index} layer");
        if layer == 0 {
            assert_eq!(
                bytes(&base(&frame.packet)),
                frame.recon,
                "{codec:?} {case}: base frame {index}"
            );
        }
    }
}

fn every_frame_second_reference_beside_fixed_layers<B: CodecBackend>(target: &Target) {
    let params = [("layers.adaptive", 0.0), ("refs.second", 1.0)];
    let coded = code::<B>(target, &params, 24);
    assert_stream_and_base_layer_decode(target, "refs.second 1", &coded);
    assert!(coded.iter().any(|frame| frame.second && frame.layer > 0));
    // The blocks chose it: the stream differs from one without it.
    let without = code::<B>(
        target,
        &[("layers.adaptive", 0.0), ("structure.unified", 0.0)],
        24,
    );
    assert!(
        coded
            .iter()
            .zip(&without)
            .any(|(with, plain)| with.packet != plain.packet)
    );
}

fn the_unified_plan_beside_adaptive_layers<B: CodecBackend>(target: &Target) {
    // The unified plan (`structure.unified` 1) beside the adaptive
    // structure: its flat mini-GOPs (this static scene's) carry the second
    // reference on their high-quality pictures, where the plan stepped
    // aside for the whole stream before.
    let coded = code::<B>(target, &[("structure.unified", 1.0)], 32);
    assert_stream_and_base_layer_decode(target, "plan, adaptive", &coded);
    assert!(coded.iter().any(|frame| frame.second));
}

fn a_held_reference_beside_layers<B: CodecBackend>(target: &Target) {
    // A hold longer than the stream (`refs.second_hold`): the held picture
    // stays in the slot beside every layer's references (HEVC: a kept entry
    // of every layer's sets, at the widened POC LSBs). Past VP9's reach (64
    // frames) the held frame is replaced, by a base-layer frame only
    // (`SecondReference::refreshes`), so the base-layer sub-stream holds the
    // same frame in the slot.
    let params = [
        ("layers.adaptive", 0.0),
        ("refs.second", 1.0),
        ("refs.second_hold", 5.0),
    ];
    let coded = code::<B>(target, &params, 80);
    assert_stream_and_base_layer_decode(target, "held", &coded);
}

#[test]
fn hevc_every_frame_second_reference_beside_fixed_layers() {
    every_frame_second_reference_beside_fixed_layers::<HevcBackend>(&HEVC);
}

#[test]
fn hevc_the_unified_plan_beside_adaptive_layers() {
    the_unified_plan_beside_adaptive_layers::<HevcBackend>(&HEVC);
}

#[test]
fn hevc_a_held_reference_beside_layers() {
    a_held_reference_beside_layers::<HevcBackend>(&HEVC);
}

#[test]
fn av2_every_frame_second_reference_beside_fixed_layers() {
    every_frame_second_reference_beside_fixed_layers::<Av2Backend>(&AV2);
}

#[test]
fn av2_the_unified_plan_beside_adaptive_layers() {
    the_unified_plan_beside_adaptive_layers::<Av2Backend>(&AV2);
}

#[test]
fn av2_a_held_reference_beside_layers() {
    a_held_reference_beside_layers::<Av2Backend>(&AV2);
}

#[test]
fn vp9_every_frame_second_reference_beside_fixed_layers() {
    every_frame_second_reference_beside_fixed_layers::<Vp9Backend>(&VP9);
}

#[test]
fn vp9_the_unified_plan_beside_adaptive_layers() {
    the_unified_plan_beside_adaptive_layers::<Vp9Backend>(&VP9);
}

#[test]
fn vp9_a_held_reference_past_its_reach_keeps_the_base_layer_valid() {
    a_held_reference_beside_layers::<Vp9Backend>(&VP9);
}

#[test]
fn vp9_the_unified_plan_beside_fixed_layers_chains_the_cadence_bases() {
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
    let coded = code::<Vp9Backend>(&VP9, &params, 48);
    assert_stream_and_base_layer_decode(&VP9, "plan, fixed layers", &coded);
    assert!(coded.iter().any(|frame| frame.second && frame.layer == 0));
    assert!(!coded.iter().any(|frame| frame.second && frame.layer > 0));
}

#[test]
fn vp9_without_a_cadence_the_base_layer_renews_the_second_reference_past_its_reach() {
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
    let coded = code::<Vp9Backend>(&VP9, &params, 160);
    assert_stream_and_base_layer_decode(&VP9, "no cadence", &coded);
    assert!(coded.iter().skip(100).any(|frame| frame.second));
}

#[test]
fn vp9_an_odd_phase_switch_to_layers_renews_the_second_reference_past_its_reach() {
    // Review 2026-12-09: flat for the first five frames, then L1T2 (the
    // forced rest), with a period-4 cadence: every later T0 is odd and every
    // cadence base even, so no high-quality frame renewed the slot and the
    // second reference lapsed at the reach (none from input 69 to 95). A
    // base-layer frame at the reach renews it (`SecondReference::refreshes`).
    let size = (96, 64);
    let params = [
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
    ];
    let mut encoder = Encoder::<Vp9Backend>::new(config(&VP9, size, 1, &params)).unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(200_000))
        .unwrap();
    let mut decode = (VP9.decoder)();
    let mut late_second = 0;
    for frame in 0..96 {
        let encoded = encoder.encode(&scene(frame, size));
        assert_eq!(
            bytes(&decode(&encoded.data)),
            bytes(encoder.reconstruction()),
            "frame {frame}"
        );
        if frame >= 69 && encoded.metadata.references.iter().count() > 1 {
            late_second += 1;
        }
    }
    assert!(late_second > 0, "no second reference past the reach");
}
