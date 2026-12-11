//! The second reference beside temporal layers
//! (`CodecBackend::SECOND_REFERENCE_WITH_LAYERS`), through the shared
//! engine: a layered HEVC stream that keeps its high-quality picture in the
//! long-term slot (a short-term entry of every slice's reference picture
//! set) decodes exactly against the encoder's reconstruction, its
//! base-layer sub-stream (kept by `TemporalId`, `access_unit_layer`, §10)
//! decodes exactly on its own, and the pictures carry the second reference.
use nc_common::{Picture, PlaneIndex, yuv};
use nc_encoder::{Codec, Encoder, EncoderConfig, FrameRate, ParamOverrides, StreamSignal};
use nc_hevc::{Decoder, HevcBackend, access_unit_layer};

/// Temporal layers of every case (L1T3).
const LAYERS: u8 = 3;
const WIDTH: usize = 64;
const HEIGHT: usize = 48;

/// A static textured background with a bright square moving across it, so
/// an older high-quality picture predicts the background as well as the
/// previous picture does.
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

/// One coded picture: its access unit, the encoder's reconstruction, its
/// temporal layer and whether it carried a second reference.
struct Coded {
    packet: Vec<u8>,
    recon: Vec<u8>,
    layer: u8,
    second: bool,
}

/// `frames` pictures of [`scene`] coded L1T3 with `params`, one key.
fn code(params: &[(&str, f32)], frames: usize) -> Vec<Coded> {
    let mut config = EncoderConfig {
        codec: Codec::Hevc,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 1000,
        temporal_layers: LAYERS,
        block_log2: 6,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: ParamOverrides::default().coding_every_frame(),
    };
    for &(name, value) in params {
        config.params.set(name, value);
    }
    let mut encoder = Encoder::<HevcBackend>::new(config).unwrap();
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
/// each picture's `TemporalId` is the layer the encoder coded.
fn assert_stream_and_base_layer_decode(case: &str, coded: &[Coded]) {
    let mut full = Decoder::new();
    let mut base = Decoder::new();
    for (index, frame) in coded.iter().enumerate() {
        let decoded = full.decode(&frame.packet).unwrap();
        assert_eq!(bytes(&decoded), frame.recon, "{case}: frame {index}");
        let layer = access_unit_layer(&frame.packet).unwrap();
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
    // The unified plan (`structure.unified` 1) beside the adaptive
    // structure: its flat mini-GOPs (this static scene's) carry the second
    // reference on their high-quality pictures, where the plan stepped
    // aside for the whole stream before.
    let coded = code(&[("structure.unified", 1.0)], 32);
    assert_stream_and_base_layer_decode("plan, adaptive", &coded);
    assert!(coded.iter().any(|frame| frame.second));
}

#[test]
fn a_held_reference_beside_layers() {
    // A hold longer than the stream (`refs.second_hold`): the held picture
    // stays a kept entry of every layer's sets, at the widened POC LSBs.
    let params = [
        ("layers.adaptive", 0.0),
        ("refs.second", 1.0),
        ("refs.second_hold", 5.0),
    ];
    let coded = code(&params, 80);
    assert_stream_and_base_layer_decode("held", &coded);
}
