//! The default controller with the reuse term composed
//! (`rate_control/default_controller/reuse.rs`), and with the first-key
//! refinement (`rate_control/block_terms/first_key.rs`) alone, the other block
//! terms off (layer propagation, key AQ, base-MC concentration, in-frame
//! steering): each term, fed from the interface's facts, acts on the
//! stream, and the refining picture is coded with its own tools
//! (`CodingIntent::RefineReference`). Reuse on H.264 and VP9, the refinement
//! on every codec, a still half (refined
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
fn stream<B: CodecBackend>(codec: Codec, flags: (bool, bool, bool)) -> Vec<u8> {
    stream_with::<B>(codec, flags, &[])
}

/// [`stream`] with the `extra` parameters.
fn stream_with<B: CodecBackend>(
    codec: Codec,
    (reuse, refine, still): (bool, bool, bool),
    extra: &[(&str, f32)],
) -> Vec<u8> {
    let mut params = ParamOverrides::default();
    for &(name, value) in extra {
        params.set(name, value);
    }
    if !refine {
        params.set("rate.first_key_refine_qp", 0.);
    }
    for (name, value) in [
        ("persist.reuse", f32::from(u8::from(reuse))),
        ("layers.propagation", 0.),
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
/// first-key refinement is checked on a still picture (under the panning
/// half's camera motion it backs off) and with every other block term off, as
/// most presets ship: switching the reuse term off (2026-12-11) had silently
/// switched the refinement off with it wherever no other term was on.
fn term_acts<B: CodecBackend>(codec: Codec, refine: bool) {
    let (with, without) = if refine {
        ((false, true, true), (false, false, true))
    } else {
        ((true, false, false), (false, false, false))
    };
    assert!(
        stream::<B>(codec, with) != stream::<B>(codec, without),
        "{codec:?}: the term (first-key refinement {refine}) changed nothing"
    );
}

/// Under rate control variance AQ (`rate.aq_strength`, fixed QP only) plans
/// nothing and builds nothing: with the reuse term and propagation off, the
/// first-key refinement eligible, the stream at strength 1 is the stream at
/// 0 (review 2026-12-11: the planner gate read it and built the refinement).
#[test]
fn variance_aq_leaves_a_rate_controlled_stream_unchanged() {
    let flags = (false, true, true);
    assert_eq!(
        stream_with::<nc_h264::H264Backend>(Codec::H264, flags, &[("rate.aq_strength", 1.)]),
        stream::<nc_h264::H264Backend>(Codec::H264, flags)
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

#[test]
fn the_first_key_refinement_acts_on_hevc() {
    term_acts::<nc_hevc::HevcBackend>(Codec::Hevc, true);
}

#[test]
fn the_first_key_refinement_acts_on_vvc() {
    term_acts::<nc_vvc::VvcBackend>(Codec::Vvc, true);
}

#[test]
fn the_first_key_refinement_acts_on_av1() {
    term_acts::<nc_av1::Av1Backend>(Codec::Av1, true);
}

#[test]
fn the_first_key_refinement_acts_on_av2() {
    term_acts::<nc_av2::Av2Backend>(Codec::Av2, true);
}
