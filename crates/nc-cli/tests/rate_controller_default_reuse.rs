//! The default controller with the reuse term composed
//! (`rate_control/default_controller/reuse.rs`), alone and with the first-key
//! refinement (`rate_control/block_terms/first_key.rs`), the other block
//! terms off (layer propagation, key AQ, base-MC concentration, in-frame
//! steering): each term, fed from the interface's facts, acts on the
//! stream, and the refining picture is coded with its own tools
//! (`CodingIntent::RefineReference`). H.264 and VP9, a still half (refined
//! and held) beside a panning half, periodic keys.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, ParamOverrides, RateControlConfig,
    StreamSignal,
};

const WIDTH: usize = 256;
const HEIGHT: usize = 128;
const FRAMES: usize = 40;
/// A key every this many pictures: reuse prices keys and the pictures
/// after them.
const KEY_PERIOD: u32 = 15;

/// A textured left half that holds still with sensor-like noise, and a
/// right half that pans a sample a frame (or holds still too, `still`).
fn frame(index: usize, still: bool) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        let half = view.width() / 2;
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let moved = if x < half || still { x } else { x + index };
                let noise = (x * 7 + y * 13 + index * 29) % 3;
                *v = ((moved * 37 + y * 91) % 160 + 40 + noise) as u8;
            }
        }
    }
    picture
}

/// The stream with the reuse term where `reuse`, the first-key refinement
/// where `refine`, of a picture still everywhere where `still` (else half
/// pans).
fn stream<B: CodecBackend>(codec: Codec, (reuse, refine, still): (bool, bool, bool)) -> Vec<u8> {
    let mut params = ParamOverrides::default();
    if !refine {
        params.set("rate.first_key_refine_qp", 0.);
    }
    for (name, value) in [
        ("persist.reuse", f32::from(u8::from(reuse))),
        ("layers.propagation", 0.),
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
        quantizer: if codec == Codec::Vp9 { 120 } else { 30 },
        intra_period: KEY_PERIOD,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(300_000))
        .unwrap();
    (0..FRAMES)
        .flat_map(|index| encoder.encode(&frame(index, still)).data)
        .collect()
}

/// The term acts: the stream with it is not the one without it. The
/// first-key refinement is checked on a still picture: under the panning
/// half's camera motion it backs off.
fn term_acts<B: CodecBackend>(codec: Codec, refine: bool) {
    let (with, without) = if refine {
        ((true, true, true), (true, false, true))
    } else {
        ((true, false, false), (false, false, false))
    };
    assert!(
        stream::<B>(codec, with) != stream::<B>(codec, without),
        "{codec:?}: the term (first-key refinement {refine}) changed nothing"
    );
}

#[test]
fn the_reuse_term_acts_on_h264() {
    term_acts::<nc_h264::H264Backend>(Codec::H264, false);
}

#[test]
fn the_reuse_term_acts_on_vp9() {
    term_acts::<nc_vp9::Vp9Backend>(Codec::Vp9, false);
}

#[test]
fn the_first_key_refinement_acts_on_h264() {
    term_acts::<nc_h264::H264Backend>(Codec::H264, true);
}

#[test]
fn the_first_key_refinement_acts_on_vp9() {
    term_acts::<nc_vp9::Vp9Backend>(Codec::Vp9, true);
}

/// The empirical first-inter price was fitted at the opening key's size.
#[test]
fn the_opening_inter_price_uses_the_port_quote_after_a_coded_resize() {
    // Keep this synthetic texture within the opening model's bits-per-pixel
    // domain so the comparison isolates the reference geometry.
    let rate = |bps| RateControlConfig {
        min_quantizer: Some(220),
        ..RateControlConfig::new(bps)
    };
    for resize in [false, true] {
        let mut params = ParamOverrides::default();
        for (name, value) in [
            ("rate.controller", 5.),
            ("persist.reuse", 0.),
            ("layers.propagation", 0.),
            ("hold.enable", 0.),
            ("resolution.adaptive", 0.),
        ] {
            params.set(name, value);
        }
        let mut encoder = Encoder::<nc_av1::Av1Backend>::new(EncoderConfig {
            codec: Codec::Av1,
            width: WIDTH,
            height: HEIGHT,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 120,
            intra_period: 150,
            temporal_layers: 1,
            block_log2: 4,
            key_qp_offset: None,
            signal: StreamSignal::default(),
            params,
        })
        .unwrap();
        encoder.set_rate_control(rate(300_000)).unwrap();
        encoder.set_rate_trace(true);
        encoder.encode(&frame(0, true));
        if resize {
            encoder.set_coded_resolution(WIDTH / 2, HEIGHT / 2).unwrap();
        } else {
            encoder.set_rate_control(rate(270_000)).unwrap();
        }
        encoder.encode(&frame(1, true));
        encoder.finish_rate_trace();
        let key = encoder.take_rate_trace_row().unwrap();
        let inter = encoder.take_rate_trace_row().unwrap();
        assert_eq!((key.input, inter.input), (0, 1));
        let price = inter.pictures[0].forecast_bits().unwrap();
        let state = encoder.rate_controller_state();
        let (_, port_price) = state
            .iter()
            .find(|(name, _)| *name == "predicted_bits")
            .unwrap();
        if resize {
            assert_eq!(price, *port_price);
        } else {
            assert_ne!(
                price, *port_price,
                "a rate-only update keeps the opening price"
            );
        }
    }
}
