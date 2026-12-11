//! The default controller with layer propagation composed
//! (`rate_control/default_controller/propagation.rs`) beside the reuse term and the
//! first-key refinement, with the other block terms off (key AQ, base-MC
//! concentration, in-frame steering): the one implementation of the term
//! (`rate_control/block_terms/propagation.rs`), fed from the kept leaves the
//! interface lends, plans the base pictures' offsets. AV1 L1T3 (whose base pictures the term
//! offsets here; on this small synthetic picture the flat stream's cadence,
//! and the term with it, stays off: the flat form is checked on the dev
//! clips), a still half beside a panning half, periodic keys.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, ParamOverrides, RateControlConfig,
    StreamSignal,
};

const WIDTH: usize = 256;
const HEIGHT: usize = 128;
const FRAMES: usize = 48;
/// A key every this many pictures: the term starts again after each.
const KEY_PERIOD: u32 = 24;

/// A textured left half that holds still with sensor-like noise, and a
/// right half that pans a sample a frame.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        let half = view.width() / 2;
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let moved = if x < half { x } else { x + index };
                let noise = (x * 7 + y * 13 + index * 29) % 3;
                *v = ((moved * 37 + y * 91) % 160 + 40 + noise) as u8;
            }
        }
    }
    picture
}

/// The stream with layer propagation at `propagation`, on `layers`
/// temporal layers.
fn stream<B: CodecBackend>(codec: Codec, propagation: f32, layers: u8) -> Vec<u8> {
    let mut params = ParamOverrides::default();
    for (name, value) in [
        ("layers.propagation", propagation),
        ("layers.propagation_flat", 1.),
        // The engine's grid and pre-key span: AV1's own (a 3-unit grid, none
        // before a key) round this small picture's offsets to nothing.
        ("layers.propagation_grid", 1.),
        ("layers.propagation_prekey", 0.),
        ("rate.key_aq_qp", 0.),
        ("rate.base_mc_aq_qp", 0.),
    ] {
        params.set(name, value);
    }
    let mut encoder = Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 120,
        intra_period: KEY_PERIOD,
        temporal_layers: layers,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(200_000))
        .unwrap();
    (0..FRAMES)
        .flat_map(|index| encoder.encode(&frame(index)).data)
        .collect()
}

fn propagation_acts<B: CodecBackend>(codec: Codec, layers: u8) {
    // The term acts here: without it the stream differs.
    assert!(
        stream::<B>(codec, 0.8, layers) != stream::<B>(codec, 0., layers),
        "{codec:?} L1T{layers}: no layer propagation"
    );
}

#[test]
fn the_default_controllers_propagation_acts_on_layered_av1() {
    propagation_acts::<nc_av1::Av1Backend>(Codec::Av1, 3);
}
