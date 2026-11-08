//! The VP9 backend through the shared engine, decoded by the subset
//! decoder: reconstruction identity across geometries, quantizers, key and
//! inter frames, rate control and dropped frames.
use nc_common::{Picture, PlaneIndex, yuv};
use nc_encoder::{
    Codec, Encoder, EncoderConfig, FrameRate, FrameType, ParamOverrides, RateControlConfig,
    StreamSignal,
};
use nc_vp9::Vp9Backend;
use nc_vp9::stream::Decoder;

fn config(width: usize, height: usize, quantizer: u32) -> EncoderConfig {
    EncoderConfig {
        codec: Codec::Vp9,
        width,
        height,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer,
        intra_period: 30,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: ParamOverrides::default(),
    }
}

fn bytes(picture: &Picture) -> Vec<u8> {
    let mut out = Vec::new();
    yuv::write_frame(&mut out, picture).unwrap();
    out
}

/// A textured picture moving `frame` samples right and half as many down.
fn moving(width: usize, height: usize, frame: usize) -> Picture {
    let mut picture = Picture::new(width, height, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let shift = usize::from(plane != PlaneIndex::Y);
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                let (u, v) = (x + (frame >> shift), y + (frame >> (shift + 1)));
                *sample = ((u * 7 + v * 3) ^ (u * v / 5) ^ (plane as usize * 40)) as u8;
            }
        }
    }
    picture
}

fn assert_round_trip(
    encoder: &mut Encoder<Vp9Backend>,
    decoder: &mut Decoder,
    source: &Picture,
) -> FrameType {
    let encoded = encoder.encode(source);
    let decoded = decoder.decode(&encoded.data).unwrap();
    assert_eq!(bytes(&decoded), bytes(encoder.reconstruction()));
    encoded.metadata.frame_type
}

#[test]
fn reconstruction_matches_across_geometry_and_quantizers() {
    // 74x42 and 18x10 are not whole 8x8 units: the decoder crops.
    for (width, height) in [(8, 8), (72, 40), (74, 42), (18, 10), (128, 72), (200, 136)] {
        for quantizer in [1, 60, 140, 255] {
            let mut encoder = Encoder::<Vp9Backend>::new(config(width, height, quantizer)).unwrap();
            let mut decoder = Decoder::new();
            for frame in 0..4 {
                let kind =
                    assert_round_trip(&mut encoder, &mut decoder, &moving(width, height, frame));
                assert_eq!(kind == FrameType::Key, frame == 0);
            }
        }
    }
}

#[test]
fn lossless_frames_are_exact() {
    let mut encoder = Encoder::<Vp9Backend>::new(config(72, 40, 0)).unwrap();
    let mut decoder = Decoder::new();
    for frame in 0..3 {
        let source = moving(72, 40, frame);
        assert_round_trip(&mut encoder, &mut decoder, &source);
        assert_eq!(bytes(encoder.reconstruction()), bytes(&source));
    }
}

#[test]
fn forced_keys_and_rate_control_round_trip() {
    let mut encoder = Encoder::<Vp9Backend>::new(config(128, 72, 120)).unwrap();
    let mut rc = RateControlConfig::new(200_000);
    rc.frame_drop = true;
    encoder.set_rate_control(rc).unwrap();
    let mut decoder = Decoder::new();
    for frame in 0..12 {
        if frame == 6 {
            encoder.request_keyframe();
        }
        let encoded = encoder.encode(&moving(128, 72, frame * 3));
        if encoded.metadata.dropped {
            continue;
        }
        let decoded = decoder.decode(&encoded.data).unwrap();
        assert_eq!(bytes(&decoded), bytes(encoder.reconstruction()));
        assert_eq!(
            encoded.metadata.frame_type == FrameType::Key,
            frame == 0 || frame == 6
        );
    }
}

#[test]
fn rejects_unsupported_configurations_and_malformed_packets() {
    let mut odd = config(72, 41, 100);
    assert!(Encoder::<Vp9Backend>::new(odd.clone()).is_err());
    odd.height = 40;
    odd.params.set("vp9.unknown_tool", 1.0);
    assert!(Encoder::<Vp9Backend>::new(odd).is_err());
    let mut encoder = Encoder::<Vp9Backend>::new(config(72, 40, 100)).unwrap();
    let key = encoder.encode(&moving(72, 40, 0)).data;
    let inter = encoder.encode(&moving(72, 40, 1)).data;
    assert!(
        Decoder::new().decode(&inter).is_err(),
        "inter frame before key frame"
    );
    for length in 0..key.len() {
        let _ = Decoder::new().decode(&key[..length]);
    }
}
