//! Spatial layers take a single-layer frame's per-picture tools
//! (`Encoder::apply_role_tools`; external audit 2026-12-11, finding 2.2).
//! The filter effort reads the layer's own last kept picture: the
//! skip-share deblocking rule (`filter.deblock_skip_share`) acts on the
//! disposable layer pictures of an L2T3 stream (it never saw a share
//! before).

use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, EncodedFrame, Encoder, EncoderConfig, FrameRate, ParamOverrides,
    StreamSignal,
};

const WIDTH: usize = 256;
const HEIGHT: usize = 128;
const INPUTS: usize = 8;

/// Frame `index` of a texture whose left quarter pans a sample a frame:
/// most of each inter picture is skipped, the rest coded with residual
/// edges to deblock.
fn slow_pan(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let moved = if x < WIDTH / 4 { x + index } else { x };
                *v = (60 + (moved * 7 + y * 13 + (moved * y) % 17) % 140) as u8;
            }
        }
    }
    picture
}

/// An encoder of two spatial layers and `temporal_layers` fixed temporal
/// layers with `settings`.
fn spatial_encoder<B: CodecBackend>(
    codec: Codec,
    temporal_layers: u8,
    settings: &[(&str, f32)],
) -> Encoder<B> {
    let mut params = ParamOverrides::default();
    params.set("spatial.layers", 2.);
    params.set("layers.adaptive", 0.);
    for &(name, value) in settings {
        params.set(name, value);
    }
    Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 140,
        intra_period: 1000,
        temporal_layers,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap()
}

fn units(encoder: &mut Encoder<impl CodecBackend>, inputs: usize) -> Vec<EncodedFrame> {
    (0..inputs)
        .map(|index| encoder.encode(&slow_pan(index)))
        .collect()
}

#[test]
fn spatial_filter_effort_reads_the_layers_own_skip_share() {
    let coded = |share: f32| -> Vec<Vec<u8>> {
        let mut encoder = spatial_encoder::<nc_av1::Av1Backend>(
            Codec::Av1,
            3,
            &[("filter.deblock_skip_share", share)],
        );
        units(&mut encoder, INPUTS)
            .into_iter()
            .map(|unit| unit.data)
            .collect()
    };
    assert_ne!(
        coded(0.01),
        coded(1.),
        "the disposable layer pictures kept their deblocking"
    );
}
