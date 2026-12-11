//! The public rate statistics (`Encoder::rate_control_stats`, the
//! misprediction verdict), from the encoder's own counts whatever the
//! controller (`encoder/plugged_stats.rs`).
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    CodeDecision, Codec, Decision, Encoder, EncoderConfig, Feedback, ForcedQuantizer, FrameParams,
    FrameRate, ParamOverrides, RateConfig, RateControl, RateControlConfig, Retry, StreamSignal,
};
use std::time::Duration;

const WIDTH: usize = 96;
const HEIGHT: usize = 64;
/// Noise moving a sample a frame: every picture costs bits.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let u = (x + index) * 2_654_435_761 + y * 40_503;
                *v = ((u >> 7) % 251) as u8;
            }
        }
    }
    picture
}

/// `rate.controller` of the default controller.
const DEFAULT: f32 = 0.;

/// An H.264 encoder at nominal 30 fps under `controller`, with `extra`
/// parameters and rate control at `kbps`.
fn encoder(controller: f32, extra: &[(&str, f32)], kbps: u64) -> Encoder<nc_h264::H264Backend> {
    let mut params = ParamOverrides::default();
    params.set("rate.controller", controller);
    for &(name, value) in extra {
        params.set(name, value);
    }
    let config = EncoderConfig {
        codec: Codec::H264,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 300,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    };
    let mut encoder = Encoder::<nc_h264::H264Backend>::new(config).unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(kbps * 1000))
        .unwrap();
    encoder
}

#[test]
fn the_bitrate_runs_on_the_inputs_own_clock() {
    // Twelve pictures captured 100 ms apart on a nominal 30 fps stream.
    const INPUTS: usize = 12;
    const INTERVAL_US: i64 = 100_000;
    let mut encoder = encoder(DEFAULT, &[], 300);
    let bits: usize = (0..INPUTS)
        .map(|index| {
            encoder
                .encode_at(&frame(index), index as i64 * INTERVAL_US)
                .data
                .len()
                * 8
        })
        .sum();
    let actual = encoder.rate_control_stats().unwrap().actual_bps;
    // Over the inputs' 1.2 s, not the 0.4 s twelve nominal frames last.
    let captured_seconds = INPUTS as f64 * INTERVAL_US as f64 / 1e6;
    let on_capture = bits as f64 / captured_seconds;
    assert!(
        (actual / on_capture - 1.).abs() < 0.1,
        "{actual} bit/s against {on_capture} on the capture clock"
    );
}

#[test]
fn a_forced_quantizer_is_not_judged_against_the_forecast_it_replaced() {
    // A 96x64 key at 60 kbit/s forced to QP 8 under a plugged controller:
    // some four times the bits its decision forecast at the controller's own
    // quantizer, which is no misprediction (`rate.fail_on_misprediction`
    // would fail the run on one.
    {
        let controller = DEFAULT;
        let mut encoder = encoder(controller, &[("rate.fail_on_misprediction", 1.)], 60);
        encoder
            .force_next_quantizer(Some(ForcedQuantizer {
                quantizer: 8,
                level: None,
            }))
            .unwrap();
        let key = encoder.encode(&frame(0));
        assert_eq!(key.metadata.quantizer, 8);
        assert_eq!(
            key.metadata.rate_misprediction, None,
            "selector {controller}"
        );
        let summary = encoder.rate_misprediction_summary().unwrap();
        assert_eq!(summary.count, 0, "selector {controller}");
        encoder.set_rate_trace(true);
        // Nor by the trace (`Traced::note_step_overridden`).
        encoder.finish_rate_trace();
        assert_eq!(encoder.rate_trace_counts().unwrap().forecast_miss, 0);
        let row = encoder.take_rate_trace_row().unwrap();
        assert_eq!(row.pictures[0].forecast_bits(), None);
    }
}

/// The step [`RepeatAsker`] codes an ordinary picture at, and the far finer
/// one it asks for a repeat, sample levels.
const ORDINARY_STEP: f64 = 24.;
const REPEAT_STEP: f64 = 2.;

/// Codes every picture at [`ORDINARY_STEP`], and asks a coded repeat for
/// [`REPEAT_STEP`] with a forecast of one bit: a repeat is coded at the last
/// picture's quantizer whatever it asks, so a statistic that recorded the
/// requested quantizer, or a forecast judged against the repeat, would show.
struct RepeatAsker;

impl RateControl for RepeatAsker {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        Decision::Code(if frame.repeat {
            CodeDecision {
                forecast_bits: Some(1.),
                ..CodeDecision::at(REPEAT_STEP)
            }
        } else {
            CodeDecision::at(ORDINARY_STEP)
        })
    }

    fn feedback(&mut self, _event: Feedback<'_>) -> Option<Retry> {
        None
    }
}

#[test]
fn a_coded_repeat_is_recorded_at_its_own_quantizer() {
    // Every input shown twice, held repeats coded as repeat frames: the
    // statistics' quantizer is the one each repeat was coded at (the last
    // picture's), not the far finer one the controller asked, and its
    // overridden forecast is judged by nothing.
    let mut encoder = encoder(DEFAULT, &[("hold.code_skip", 1.)], 150);
    encoder
        .set_rate_controller(Box::new(RepeatAsker), RateControlConfig::new(150_000))
        .unwrap();
    let mut last = None;
    let mut repeats = 0;
    for index in 0..40 {
        let coded = encoder.encode(&frame(index / 2));
        if coded.metadata.repeat {
            repeats += 1;
            assert_eq!(Some(coded.metadata.quantizer), last, "input {index}");
            let stats = encoder.rate_control_stats().unwrap();
            assert_eq!(
                stats.current_quantizer, coded.metadata.quantizer,
                "input {index}"
            );
            assert_eq!(coded.metadata.rate_misprediction, None, "input {index}");
        } else {
            last = Some(coded.metadata.quantizer);
        }
    }
    assert!(repeats > 0, "no repeat was coded");
    assert_eq!(encoder.rate_misprediction_summary().unwrap().count, 0);
}

/// A caller that never reads the trace holds none of it: 40 inputs coded
/// with the trace and its warnings off (the default) keep no row and no
/// warning, where the same stream traced keeps every input's row and its
/// warnings; the warning counts are the same either way (review
/// 2026-12-07: every input's record was kept for callers that never took
/// it, as the C and WASM front ends).
#[test]
fn an_untraced_stream_retains_no_trace() {
    const INPUTS: usize = 40;
    let coded = |traced: bool| {
        // Starved: the pictures overrun their forecasts, so warnings fire.
        let mut encoder = encoder(DEFAULT, &[], 30);
        encoder.set_rate_trace(traced);
        encoder.set_rate_trace_warnings(traced);
        let stream: Vec<Vec<u8>> = (0..INPUTS)
            .map(|index| encoder.encode(&frame(index)).data)
            .collect();
        encoder.finish_rate_trace();
        let rows = std::iter::from_fn(|| encoder.take_rate_trace_row()).count();
        let warnings = std::iter::from_fn(|| encoder.take_rate_trace_warning()).count();
        (stream, rows, warnings, encoder.rate_trace_counts().unwrap())
    };
    let (quiet, quiet_rows, quiet_warnings, quiet_counts) = coded(false);
    let (traced, rows, warnings, counts) = coded(true);
    assert_eq!((quiet_rows, quiet_warnings), (0, 0));
    assert_eq!(rows, INPUTS);
    assert!(warnings > 0, "the starved stream raised no warning");
    assert_eq!(quiet_counts, counts);
    assert!(quiet == traced, "the trace changed the stream");
}

/// The counts and plan the default controller keeps reach the public
/// statistics (review 2026-12-07: 40 moving pictures at 30 kbit/s, a
/// 100 ms strict buffer and the quantizer pinned at 10 overran every
/// picture's peak and budget, which the former built-in controller
/// reported as 40 and 40; the default one reported 0 and 0, and its plan's
/// budget as 0).
#[test]
fn the_controllers_counts_and_plan_reach_the_statistics() {
    const INPUTS: usize = 40;
    let mut pinned = RateControlConfig::new(30_000);
    (pinned.min_quantizer, pinned.max_quantizer) = (Some(10), Some(10));
    (pinned.strict_buffer, pinned.buffer_ms) = (true, 100);
    let mut starved = encoder(DEFAULT, &[], 30);
    starved.set_rate_control(pinned).unwrap();
    for index in 0..INPUTS {
        starved.encode(&frame(index));
    }
    let stats = starved.rate_control_stats().unwrap();
    assert!(stats.peak_overflows > 0, "{stats:?}");
    assert!(stats.target_unreachable_frames > 0, "{stats:?}");
    // An ordinary stream plans every picture's budget.
    let mut ordinary = encoder(DEFAULT, &[], 150);
    for index in 0..INPUTS {
        ordinary.encode(&frame(index));
    }
    assert!(ordinary.rate_control_stats().unwrap().plan.budget_bits > 0.);
}
