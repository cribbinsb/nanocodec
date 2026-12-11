//! A forced structure twin and its anchor code the same pictures before the
//! twin's span, with the learned structure choice on as the continuation
//! policy (`default_controller.rs` `plan_structure`): the answer and its
//! allocation are decided together, so a forced rest pattern is planned at
//! the configured allocation, never at the learned option's (review
//! 2026-12-09, second round, finding 1: pictures 5-7 of such a pair were
//! planned at different depths).
#![allow(
    clippy::disallowed_methods,
    reason = "synthetic test inputs and checks: never an encoder decision"
)]
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, Encoder, EncoderConfig, FrameRate, ParamOverrides, RateControlConfig, StreamSignal,
};

const WIDTH: usize = 128;
const HEIGHT: usize = 96;
const FRAMES: usize = 16;
/// The twin's span starts here: every picture before it is shared.
const SPAN_FROM: usize = 8;

/// A textured picture panning a sample per frame.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                *v = (100. + 50. * ((x + index) as f64 * 0.3 + y as f64 * 0.2).sin()) as u8;
            }
        }
    }
    picture
}

/// The packets of an adaptive three-layer H.264 stream forcing L1T3 as the
/// rest pattern, the learned choice allowed only flat at depth 2 (`Fd2`),
/// with the extra parameters `extra`.
fn packets(extra: &[(&str, f32)]) -> Vec<Vec<u8>> {
    let rest = [("rate.structure_force_rest", 3.)];
    packets_with(&[&rest[..], extra].concat())
}

/// The packets of an adaptive three-layer H.264 stream whose learned choice
/// is allowed only flat at depth 2 (`Fd2`, an allocation other than the
/// configured depth 1), with the parameters `extra`.
fn packets_with(extra: &[(&str, f32)]) -> Vec<Vec<u8>> {
    let mut params = ParamOverrides::default();
    for (name, value) in [
        ("layers.adaptive", 1.),
        ("rate.structure_model_options", 4.),
    ]
    .iter()
    .chain(extra)
    {
        params.set(name, *value);
    }
    let mut encoder = Encoder::<nc_h264::H264Backend>::new(EncoderConfig {
        codec: Codec::H264,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 150,
        temporal_layers: 3,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(150_000))
        .unwrap();
    (0..FRAMES)
        .map(|index| encoder.encode(&frame(index)).data)
        .collect()
}

#[test]
fn a_twin_codes_its_anchors_pictures_before_its_span() {
    let anchor = packets(&[]);
    let twin = packets(&[
        ("rate.structure_force", 1.),
        ("rate.structure_force_from", SPAN_FROM as f32),
        ("rate.structure_force_frames", 4.),
    ]);
    assert_eq!(anchor[..SPAN_FROM], twin[..SPAN_FROM]);
    assert_ne!(
        anchor[SPAN_FROM..],
        twin[SPAN_FROM..],
        "the span forces flat"
    );
}

/// A span marked with nothing forced codes its anchor's stream when the
/// policy forces nothing itself, in a span where the learned option's
/// allocation (`Fd2`) differs from the configured one: answering that span
/// with the configured allocation (flat forced) codes it differently. Review
/// of stack v3, finding 3: the twin study's null then forced an absolute
/// depth of 1.02, which replaced the learned option's depth and turned the
/// inherited depth off. Since round 2 (finding 1: a marked span moves where
/// a policy's own force applies) the null carries its anchor's exact
/// arguments (`tools/dev/structure_twins.py`,
/// `eval/tests/test_structure_twins_null.py`).
#[test]
fn the_twin_null_holds_a_learned_allocation_unchanged() {
    let span = [
        ("rate.structure_force_from", SPAN_FROM as f32),
        ("rate.structure_force_frames", 4.),
    ];
    let anchor = packets_with(&[]);
    let configured = packets_with(&[&span[..], &[("rate.structure_force", 1.)]].concat());
    assert_ne!(
        anchor[SPAN_FROM..],
        configured[SPAN_FROM..],
        "the learned option's allocation differs from the configured one in the span"
    );
    assert_eq!(anchor, packets_with(&span), "the null is the anchor");
}

/// A forced allocation on a fixed layered structure (L1T2, `layers.adaptive`
/// 0: one pattern, never offered to the controller) is a configuration error,
/// not silently ignored (pre-review of the 2026-12-09 stack, finding 5: depth
/// 0.25 and 2.0 coded identical streams); on an adaptive stream it is taken.
/// A forced base share of 0 and a forced leaf penalty are allocations too
/// (review of stack v3, finding 2: both were accepted on fixed L1T2 and coded
/// the control's stream).
#[test]
fn a_forced_allocation_on_a_fixed_structure_is_refused() {
    let configure = |adaptive: f32, force: (&str, f32)| {
        let mut params = ParamOverrides::default();
        params.set("layers.adaptive", adaptive);
        params.set("rate.structure_force", 2.);
        params.set(force.0, force.1);
        let mut encoder = Encoder::<nc_h264::H264Backend>::new(EncoderConfig {
            codec: Codec::H264,
            width: WIDTH,
            height: HEIGHT,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 30,
            intra_period: 150,
            temporal_layers: 2,
            block_log2: 4,
            key_qp_offset: None,
            signal: StreamSignal::default(),
            params,
        })
        .unwrap();
        encoder.set_rate_control(RateControlConfig::new(100_000))
    };
    for force in [
        ("rate.structure_force_depth", 2.),
        ("rate.structure_force_base_cadence", 1.),
        ("rate.structure_force_base_cadence", 0.),
        ("rate.structure_force_leaf", 5.),
        ("rate.structure_force_leaf", 0.),
    ] {
        assert!(configure(0., force).is_err(), "{force:?} on fixed L1T2");
        assert!(configure(1., force).is_ok(), "{force:?} on adaptive L1T2");
    }
}

/// The rate log names what each boundary applied after the final selection
/// (`sf_in_force`): inside a span forcing flat it reports the force (-2),
/// not the learned winner (`sf_choice`, which stays the latched decision's),
/// and outside it the learned option (Astra review 3, 2026-12-11).
#[test]
fn the_trace_reports_a_forced_option_as_forced_not_as_the_learned_winner() {
    const L3: f64 = 2.;
    const FORCED: f64 = -2.;
    let mut params = ParamOverrides::default();
    for (name, value) in [
        ("layers.adaptive", 1.),
        ("rate.structure_model_options", 4.),
        ("rate.structure_force", 1.),
        ("rate.structure_force_from", SPAN_FROM as f32),
        ("rate.structure_force_frames", 4.),
    ] {
        params.set(name, value);
    }
    let mut encoder = Encoder::<nc_h264::H264Backend>::new(EncoderConfig {
        codec: Codec::H264,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 150,
        temporal_layers: 3,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(150_000))
        .unwrap();
    let mut rows = Vec::new();
    for index in 0..FRAMES {
        encoder.encode(&frame(index));
        let state = encoder.rate_controller_state();
        let value = |name: &str| {
            state
                .iter()
                .find(|(n, _)| *n == name)
                .map_or(f64::NAN, |&(_, v)| v)
        };
        rows.push((index, value("sf_in_force"), value("sf_choice")));
    }
    // the trace's values are small integers carried as floats
    let same = |a: f64, b: f64| (a - b).abs() < 0.5;
    let in_span = |index: usize| (SPAN_FROM..SPAN_FROM + 4).contains(&index);
    assert!(
        rows.iter()
            .filter(|&&(index, _, _)| in_span(index))
            .all(|&(_, in_force, _)| same(in_force, FORCED)),
        "{rows:?}"
    );
    assert!(
        rows.iter().any(|&(index, in_force, choice)| in_span(index)
            && same(choice, L3)
            && !same(in_force, choice)),
        "a forced flat beside the learned L1T3 winner: {rows:?}"
    );
    assert!(
        rows.iter()
            .any(|&(index, in_force, _)| index >= 4 && !in_span(index) && same(in_force, L3)),
        "the learned option applied outside the span: {rows:?}"
    );
}
