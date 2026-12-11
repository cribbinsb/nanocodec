//! The controller's complexity view of a base-layer picture under temporal
//! layers carries its camera motion: the reference is two pictures back, so
//! the compensable share is not measured, but the motion fit is
//! (`encoder/frame_schedule.rs` `cadence_motion_hint`).
#![allow(
    clippy::disallowed_methods,
    reason = "synthetic test inputs and checks: never an encoder decision"
)]
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, Encoder, EncoderConfig, FrameKind, FrameRate, ParamOverrides, RateControlConfig,
    StreamSignal,
};

/// Wide enough for the global motion fit's minimum number of points.
const WIDTH: usize = 384;
const HEIGHT: usize = 256;
/// Luma samples the camera pans each input.
const PAN: usize = 2;
const INPUTS: usize = 16;

/// Smooth texture panned `PAN` samples an input: a camera the global
/// motion fit follows.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 128).unwrap();
    let mut luma = picture.plane_mut(PlaneIndex::Y).view_mut();
    for y in 0..HEIGHT {
        for (x, sample) in luma.row_mut(y).iter_mut().enumerate() {
            let (x, y) = ((x + index * PAN) as f64, y as f64);
            let value = 128.
                + 40. * (0.131 * x + 0.071 * y).sin()
                + 30. * (0.053 * x - 0.113 * y + 1.).sin()
                + 25. * (0.217 * x + 0.171 * y + 2.).sin();
            *sample = value.round().clamp(0., 255.) as u8;
        }
    }
    picture
}

#[test]
fn base_layer_pictures_of_forced_l1t2_carry_camera_motion() {
    let mut params = ParamOverrides::default();
    params.set("layers.adaptive", 0.0);
    let config = EncoderConfig {
        codec: Codec::H264,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 300,
        temporal_layers: 2,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    };
    let mut encoder = Encoder::<nc_h264::H264Backend>::new(config).unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(400_000))
        .unwrap();
    encoder.set_rate_trace(true);
    for index in 0..INPUTS {
        encoder.encode(&frame(index));
    }
    encoder.finish_rate_trace();
    let pictures: Vec<_> = std::iter::from_fn(|| encoder.take_rate_trace_row())
        .flat_map(|row| row.pictures)
        .map(|picture| picture.params)
        .filter(|params| params.kind == FrameKind::Inter)
        .collect();
    let base: Vec<_> = pictures.iter().filter(|p| p.temporal == 0).collect();
    let upper: Vec<_> = pictures.iter().filter(|p| p.temporal == 1).collect();
    assert!(base.len() >= INPUTS / 2 - 1, "{pictures:?}");
    assert!(!upper.is_empty(), "{pictures:?}");
    for params in base {
        let camera = params.complexity.camera_motion;
        // Per picture: the fit over two pictures, halved.
        assert!(
            camera.is_some_and(|camera| (camera - PAN as f32).abs() < 1.),
            "{params:?}"
        );
        assert_eq!(params.complexity.compensable_share, None, "{params:?}");
    }
    // The upper layer predicts from the picture before it: both measured.
    for params in upper {
        assert!(params.complexity.camera_motion.is_some(), "{params:?}");
        assert!(params.complexity.compensable_share.is_some(), "{params:?}");
    }
}
