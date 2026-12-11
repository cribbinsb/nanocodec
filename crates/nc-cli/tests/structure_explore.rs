//! The seeded sticky random structure policy (`rate.structure_explore_seed`,
//! `structure_explore.rs`): a seed's stream codes the same packets every
//! time, each decision logs the drawn option's probability beside the
//! trees' winner, and the observation weights of the inputs are logged at
//! every decision.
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
const FRAMES: usize = 48;
const STAY: f32 = 0.5;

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

/// One logged decision: picture, trees' winner, option applied, its
/// probability, the admitted mask and the distance-2 error's weight.
type Row = (f64, f64, f64, f64, f64, f64);

/// An adaptive three-layer H.264 encoder with `overrides`.
fn encoder(overrides: &[(&str, f32)]) -> Encoder<nc_h264::H264Backend> {
    let mut params = ParamOverrides::default();
    params.set("layers.adaptive", 1.);
    for &(name, value) in overrides {
        params.set(name, value);
    }
    Encoder::<nc_h264::H264Backend>::new(EncoderConfig {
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
    .unwrap()
}

/// `name`'s value in `state` (`NaN` where absent).
fn value(state: &[(&str, f64)], name: &str) -> f64 {
    state
        .iter()
        .find(|(n, _)| *n == name)
        .map_or(f64::NAN, |&(_, v)| v)
}

/// The packets and the per-picture decision rows of an adaptive three-layer
/// H.264 stream under `seed` (0: the trees choose).
fn encode(seed: f32) -> (Vec<Vec<u8>>, Vec<Row>) {
    let mut encoder = encoder(&[
        ("rate.structure_explore_seed", seed),
        ("rate.structure_explore_stay", STAY),
    ]);
    encoder
        .set_rate_control(RateControlConfig::new(150_000))
        .unwrap();
    let (mut packets, mut rows) = (Vec::new(), Vec::new());
    for index in 0..FRAMES {
        packets.push(encoder.encode(&frame(index)).data);
        let state = encoder.rate_controller_state();
        let get = |name: &str| value(&state, name);
        rows.push((
            get("sf_decision"),
            get("sf_choice"),
            get("sf_in_force"),
            get("sf_explore_prob"),
            get("sf_admitted"),
            get("sf_w_err_d2"),
        ));
    }
    (packets, rows)
}

#[test]
fn a_seed_replays_and_logs_its_probabilities() {
    let (base, base_rows) = encode(0.);
    let (a, rows) = encode(9.);
    let (b, _) = encode(9.);
    assert_eq!(a, b, "a seed codes the same packets every time");
    // Without a seed the trees choose: no probability is logged.
    assert!(base_rows.iter().all(|row| row.3.is_nan()), "{base_rows:?}");
    let decided: Vec<&Row> = rows.iter().filter(|row| row.0 >= 0.).collect();
    assert!(decided.len() >= 4, "{rows:?}");
    for &&(_, _, in_force, probability, _, weight) in &decided {
        // The applied option's probability under the policy; NaN only where
        // the encoder's own choice applies.
        if in_force >= 0. {
            assert!(
                probability > 0. && probability <= 1.,
                "{probability}: {rows:?}"
            );
        } else {
            assert!(probability.is_nan(), "{rows:?}");
        }
        assert!((0. ..=1.).contains(&weight), "{weight}");
    }
    // Under a seed the stream departs from the trees' somewhere (6 options,
    // 2 to 8 decision points): the policy is really in charge.
    assert_ne!(a, base, "{rows:?}");
}

/// A force would override the draw, so the two together are refused (Gemini
/// review 2026-12-11, B2.2).
#[test]
fn exploration_with_a_force_is_refused() {
    let mut params = ParamOverrides::default();
    for (name, value) in [
        ("layers.adaptive", 1.),
        ("rate.structure_explore_seed", 9.),
        ("rate.structure_force", 1.),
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
    assert!(
        encoder
            .set_rate_control(RateControlConfig::new(150_000))
            .is_err()
    );
}

/// The inputs a decision scores beyond the analysis (the controller's
/// entering state, the previous option) are the trace row's
/// `controller_state` of the input the decision was taken on (read after
/// the input's advance, before its structure choice; the rate log's
/// column): the labels' inputs were captured there, so training and the
/// encoder read the same numbers, held inputs included (2026-12-11,
/// per-chunk labels; review: a held input's advance moves the buffer).
#[test]
fn a_decision_reads_the_rate_logs_controller_state_of_its_input() {
    let mut encoder = encoder(&[("rate.structure_explore_seed", 9.), ("hold.enable", 1.)]);
    encoder
        .set_rate_control(RateControlConfig::new(150_000))
        .unwrap();
    encoder.set_rate_trace(true);
    let (mut states, mut rows) = (Vec::new(), Vec::new());
    for index in 0..FRAMES {
        // Every third input repeats the one before: candidates for a hold.
        encoder.encode(&frame(index - usize::from(index % 3 == 2)));
        states.push(encoder.rate_controller_state());
        rows.extend(std::iter::from_fn(|| encoder.take_rate_trace_row()));
    }
    encoder.finish_rate_trace();
    rows.extend(std::iter::from_fn(|| encoder.take_rate_trace_row()));
    assert_eq!(rows.len(), FRAMES);
    let mut checked = 0;
    for (i, state) in states.iter().enumerate().skip(1) {
        let before = &states[i - 1];
        let decision = value(state, "sf_decision");
        if decision < 0. || decision.to_bits() == value(before, "sf_decision").to_bits() {
            continue;
        }
        let logged = &rows[i].controller_state;
        for (input, column) in [
            ("sf_buffer_fullness", "buffer_fullness"),
            ("sf_key_loan", "key_loan"),
            ("sf_level_q", "level_q"),
            ("sf_budget_bits", "budget_bits"),
            ("sf_excess_bits", "excess_bits"),
            ("sf_debit_bits", "debit_bits"),
        ] {
            #[expect(clippy::cast_possible_truncation, reason = "inputs are f32")]
            let want = f64::from(value(logged, column) as f32);
            assert_eq!(
                value(state, input).to_bits(),
                want.to_bits(),
                "{input} at input {i}"
            );
        }
        // The option in force before the decision (-1: the encoder's own).
        assert_eq!(
            value(state, "sf_previous_option"),
            value(before, "sf_in_force").max(-1.),
            "input {i}"
        );
        assert!(value(state, "sf_option_run") >= 1., "input {i}");
        checked += 1;
    }
    assert!(checked >= 4, "{checked} decisions");
}
