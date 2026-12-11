//! A plugged rate controller chooses the temporal structure
//! (`RateControl::plan_structure`, `encoder/plugged_structure.rs`): its
//! choices are coded as chosen and decode to the encoder's reconstruction in
//! H.264, AV1 and VP9, the rows it is offered are the rows it is configured
//! with, an illegal answer falls back to the encoder's own choice and is
//! reported, and a chosen flat cadence is the one `FrameParams::cadence`
//! reports.
use crate::constant_controller::Constant;
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Decision, Encoder, EncoderConfig, Feedback, FlatCadence, FrameKind,
    FrameParams, FrameRate, LayerBudget, ParamOverrides, PictureRole, RateConfig, RateControl,
    RateControlConfig, Retry, StreamSignal, StructureChoice, StructureOptions, TemporalPattern,
    TimingSignal,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

const WIDTH: usize = 128;
const HEIGHT: usize = 96;
const FRAMES: usize = 40;
const FPS: u32 = 30;
const TARGET_BPS: u64 = 150_000;
/// Microseconds between inputs at [`FPS`].
const FRAME_US: i64 = 1_000_000 / FPS as i64;
/// The three-layer pattern's temporal ids (`structure.rs`).
const L1T3_IDS: [u8; 4] = [0, 2, 1, 2];

/// How the test controller answers.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Policy {
    /// Keep the trait's default (the encoder's choice).
    Default,
    /// Name the encoder's own pattern explicitly, with no cadence.
    FollowEncoder,
    /// These patterns in turn, one per decision point.
    Cycle(&'static [TemporalPattern]),
    /// A pattern that is never offered.
    Illegal,
    /// Flat with these cadences at successive boundaries that offer one
    /// (the last one repeated).
    Cadences(&'static [FlatCadence]),
}

/// One decision point as the controller saw it.
struct Ask {
    /// Pictures computed before it.
    picture: usize,
    /// The offered patterns and their rows.
    offered: Vec<(TemporalPattern, Vec<LayerBudget>)>,
    choice: StructureChoice,
}

/// One computed picture: its temporal id, its cadence place (role,
/// position, length; `None`: none) and the rows configured when it was
/// computed.
type Computed = (u8, Option<(PictureRole, u32, u32)>, Vec<LayerBudget>);

/// What the controller saw and answered.
#[derive(Default)]
struct Log {
    asks: Vec<Ask>,
    /// Per picture computed.
    pictures: Vec<Computed>,
    /// The rows last configured.
    rows: Vec<LayerBudget>,
    /// Every configuration's temporal ids.
    configured_ids: Vec<Vec<u8>>,
}

/// The reference controller, with the structure answered by a policy.
struct Chooser {
    inner: Constant,
    policy: Policy,
    log: Rc<RefCell<Log>>,
}

impl RateControl for Chooser {
    fn configure(&mut self, config: &RateConfig) {
        let mut log = self.log.borrow_mut();
        log.rows.clone_from(&config.layers);
        log.configured_ids
            .push(config.layers.iter().map(|l| l.temporal).collect());
        self.inner.configure(config);
    }
    fn advance(&mut self, elapsed: Duration) {
        self.inner.advance(elapsed);
    }
    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        let place = frame
            .cadence
            .filter(|_| frame.kind == FrameKind::Inter)
            .map(|place| (place.role, place.position, place.length));
        let mut log = self.log.borrow_mut();
        let rows = log.rows.clone();
        log.pictures.push((frame.temporal, place, rows));
        drop(log);
        self.inner.compute(frame)
    }
    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        self.inner.feedback(event)
    }
    fn plan_structure(&mut self, options: &StructureOptions<'_>) -> StructureChoice {
        let mut log = self.log.borrow_mut();
        let pattern = |pattern| StructureChoice::Pattern {
            pattern,
            flat_cadence: None,
        };
        let choice = match self.policy {
            Policy::Default => StructureChoice::EncoderChoice,
            Policy::FollowEncoder => pattern(options.encoder_pattern),
            Policy::Cycle(patterns) => pattern(patterns[log.asks.len() % patterns.len()]),
            Policy::Illegal => pattern(TemporalPattern::ThreeLayer),
            Policy::Cadences(cadences) => {
                let chosen = log
                    .asks
                    .iter()
                    .filter(|ask| {
                        matches!(
                            ask.choice,
                            StructureChoice::Pattern {
                                flat_cadence: Some(_),
                                ..
                            }
                        )
                    })
                    .count();
                let offered = options
                    .option(TemporalPattern::Flat)
                    .is_some_and(|o| !o.flat_cadences.is_empty());
                StructureChoice::Pattern {
                    pattern: TemporalPattern::Flat,
                    flat_cadence: offered.then(|| cadences[chosen.min(cadences.len() - 1)]),
                }
            }
        };
        let ask = Ask {
            picture: log.pictures.len(),
            offered: options
                .options
                .iter()
                .map(|o| (o.pattern, o.layers.to_vec()))
                .collect(),
            choice,
        };
        log.asks.push(ask);
        choice
    }
}

/// What one run coded.
struct Run {
    streams: Vec<Vec<u8>>,
    /// The temporal id of each coded (not held) input.
    temporal_ids: Vec<u8>,
    held: usize,
    retried: usize,
    illegal: u64,
    log: Log,
}

/// A detailed texture panning one sample a frame.
fn panning(frame: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                let u = x + frame;
                *sample = ((u * 13 + y * 7 + (u * y) % 17) % 251) as u8;
            }
        }
    }
    picture
}

fn planes_equal(a: &Picture, b: &Picture) -> bool {
    PlaneIndex::ALL.into_iter().all(|plane| {
        let (a, b) = (a.plane(plane).view(), b.plane(plane).view());
        a.width() == b.width()
            && a.height() == b.height()
            && (0..a.height()).all(|y| a.row(y) == b.row(y))
    })
}

/// A stream of `layers` temporal layers, adaptive when `adaptive`.
fn params(layers: u8, adaptive: bool) -> ParamOverrides {
    let mut params = ParamOverrides::default();
    params.set("layers.count", f32::from(layers));
    params.set("layers.adaptive", if adaptive { 1.0 } else { 0.0 });
    params
}

/// How a run is fed and rate controlled.
#[derive(Clone, Copy)]
struct Feed {
    /// The source picture of each input.
    source: fn(usize) -> Picture,
    rate: fn() -> RateControlConfig,
}

const PANNING: Feed = Feed {
    source: panning,
    rate: || RateControlConfig::new(TARGET_BPS),
};

/// Code [`FRAMES`] inputs in `codec` under `policy`, checking that each
/// decodes (through `decode`) to the encoder's reconstruction.
fn run<B: CodecBackend>(
    codec: Codec,
    params: ParamOverrides,
    policy: Policy,
    feed: Feed,
    decode: &mut dyn FnMut(&[u8]) -> Option<Picture>,
) -> Run {
    let log = Rc::new(RefCell::new(Log::default()));
    let config = EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: FPS, den: 1 },
        quantizer: if codec == Codec::H264 { 30 } else { 120 },
        intra_period: 1000,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        // Timed inputs: a repeated one can be held (`hold.rs`).
        signal: StreamSignal {
            timing: TimingSignal::Variable,
            ..StreamSignal::default()
        },
        params,
    };
    let mut encoder = Encoder::<B>::new(config).unwrap();
    encoder.set_rate_trace(true);
    let chooser = Chooser {
        inner: Constant,
        policy,
        log: Rc::clone(&log),
    };
    encoder
        .set_rate_controller(Box::new(chooser), (feed.rate)())
        .unwrap();
    let (mut streams, mut temporal_ids, mut held, mut retried) = (Vec::new(), Vec::new(), 0, 0);
    for frame in 0..FRAMES {
        let time = frame as i64 * FRAME_US;
        let coded = encoder.encode_at(&(feed.source)(frame), time);
        while let Some(row) = encoder.take_rate_trace_row() {
            retried += usize::from(row.codings() > 1);
        }
        if coded.metadata.held {
            held += 1;
            continue;
        }
        temporal_ids.push(coded.metadata.temporal_layer);
        if let Some(decoded) = decode(&coded.data) {
            assert!(
                planes_equal(&decoded, encoder.reconstruction()),
                "{codec:?} {policy:?}: frame {frame} decodes differently"
            );
        }
        streams.push(coded.data);
    }
    let illegal = encoder.rate_trace_counts().unwrap().illegal_structure;
    drop(encoder);
    Run {
        streams,
        temporal_ids,
        held,
        retried,
        illegal,
        log: Rc::try_unwrap(log).ok().unwrap().into_inner(),
    }
}

/// [`run`] in each of H.264, AV1 and VP9, with its own decoder.
fn run_fed(params: &ParamOverrides, policy: Policy, feed: Feed) -> Vec<Run> {
    let mut h264 = nc_h264::Decoder::new();
    let mut av1 = nc_av1::Decoder::default();
    let mut vp9 = nc_vp9::Decoder::new();
    vec![
        run::<nc_h264::H264Backend>(Codec::H264, params.clone(), policy, feed, &mut |data| {
            Some(h264.decode(data).unwrap())
        }),
        run::<nc_av1::Av1Backend>(Codec::Av1, params.clone(), policy, feed, &mut |data| {
            av1.decode_optional(data).unwrap()
        }),
        run::<nc_vp9::Vp9Backend>(Codec::Vp9, params.clone(), policy, feed, &mut |data| {
            vp9.decode_optional(data).unwrap()
        }),
    ]
}

fn run_each(params: &ParamOverrides, policy: Policy) -> Vec<Run> {
    run_fed(params, policy, PANNING)
}

/// The temporal ids the asks in `log` imply for the coded pictures: each
/// pattern from its picture on, in a stream signalling `layers` layers.
fn chosen_ids(log: &Log, layers: u8, pictures: usize) -> Vec<u8> {
    let mut ids = Vec::new();
    for (at, ask) in log.asks.iter().enumerate() {
        assert_eq!(
            ask.picture,
            ids.len(),
            "a decision point at picture {}",
            ask.picture
        );
        let StructureChoice::Pattern { pattern, .. } = ask.choice else {
            panic!("no pattern chosen at picture {}", ask.picture);
        };
        let next = log.asks.get(at + 1).map_or(pictures, |ask| ask.picture);
        let pattern_ids: &[u8] = match pattern {
            TemporalPattern::Flat => &[0],
            TemporalPattern::TwoLayer => &[0, layers - 1],
            TemporalPattern::ThreeLayer => &L1T3_IDS,
        };
        ids.extend((0..next - ids.len()).map(|i| pattern_ids[i % pattern_ids.len()]));
    }
    ids
}

#[test]
fn the_encoders_choice_named_or_defaulted_codes_the_same_stream() {
    let params = params(3, true);
    let default = run_each(&params, Policy::Default);
    let follow = run_each(&params, Policy::FollowEncoder);
    for (default, follow) in default.iter().zip(&follow) {
        assert_eq!(default.streams, follow.streams);
        assert!(!default.log.asks.is_empty());
    }
}

#[test]
fn a_forced_structure_is_coded_and_decodes_in_every_codec() {
    let params = params(3, true);
    for (pattern, expected) in [
        (TemporalPattern::Flat, [0u8; 4]),
        (TemporalPattern::ThreeLayer, L1T3_IDS),
        (TemporalPattern::TwoLayer, [0, 2, 0, 2]),
    ] {
        let only: &'static [TemporalPattern] = match pattern {
            TemporalPattern::Flat => &[TemporalPattern::Flat],
            TemporalPattern::TwoLayer => &[TemporalPattern::TwoLayer],
            TemporalPattern::ThreeLayer => &[TemporalPattern::ThreeLayer],
        };
        for run in run_each(&params, Policy::Cycle(only)) {
            let want: Vec<u8> = (0..FRAMES).map(|i| expected[i % 4]).collect();
            assert_eq!(run.temporal_ids, want, "{pattern:?}");
            let seen: Vec<u8> = run.log.pictures.iter().map(|p| p.0).collect();
            assert_eq!(seen, want, "{pattern:?}: the ids the controller was told");
            assert_eq!(run.illegal, 0);
        }
    }
}

/// The rows of a three-ID stream: shallow T0,T2 at 15 and 30 fps, deep
/// T0,T1,T2 at 7.5, 15 and 30, flat one row; the last carries the target.
fn check_rows(pattern: TemporalPattern, rows: &[LayerBudget], target_bps: u64) {
    let ids: Vec<u8> = rows.iter().map(|r| r.temporal).collect();
    let fps: Vec<f64> = rows.iter().map(|r| r.cumulative_fps).collect();
    let (want_ids, want_fps): (&[u8], &[f64]) = match pattern {
        TemporalPattern::Flat => (&[0], &[30.]),
        TemporalPattern::TwoLayer => (&[0, 2], &[15., 30.]),
        TemporalPattern::ThreeLayer => (&[0, 1, 2], &[7.5, 15., 30.]),
    };
    assert_eq!(ids, want_ids, "{pattern:?}");
    assert!(
        fps.iter().zip(want_fps).all(|(a, b)| (a - b).abs() < 1e-9),
        "{pattern:?} {fps:?}"
    );
    assert_eq!(rows.last().unwrap().cumulative_temporal_bps, target_bps);
}

/// From input 10 on, each source picture given twice (a 15 fps source sent
/// at 30): a recurring repeat, so every repeat after the first is held
/// (`hold.rs` "Recurrence"), boundaries among them.
fn panning_with_holds(frame: usize) -> Picture {
    const REPEATS_FROM: usize = 10;
    panning(if frame < REPEATS_FROM {
        frame
    } else {
        frame - frame % 2
    })
}

/// A small strict buffer: the key and some layered pictures are re-coded.
fn strict_rate() -> RateControlConfig {
    let mut rate = RateControlConfig::new(TARGET_BPS / 3);
    rate.buffer_ms = 200;
    rate.strict_buffer = true;
    rate
}

/// The reviewer's integration check: deep, shallow, flat, deep in turn in
/// a three-ID stream at 30 fps, with held boundaries and re-codes.
#[test]
fn each_stretch_is_priced_with_the_rows_it_was_offered_and_coded_as_chosen() {
    let params = params(3, true);
    let cycle = Policy::Cycle(&[
        TemporalPattern::ThreeLayer,
        TemporalPattern::TwoLayer,
        TemporalPattern::Flat,
        TemporalPattern::ThreeLayer,
    ]);
    let feed = Feed {
        source: panning_with_holds,
        rate: strict_rate,
    };
    for run in run_fed(&params, cycle, feed) {
        assert!(run.held > 0, "no input held");
        assert!(run.retried > 0, "no picture re-coded");
        // Neither a hold nor a re-code advanced the choice: one ask per
        // decision point, the coded ids follow the answers in order.
        assert_eq!(
            run.temporal_ids,
            chosen_ids(&run.log, 3, run.temporal_ids.len())
        );
        let computed: Vec<u8> = run.log.pictures.iter().map(|p| p.0).collect();
        assert_eq!(
            computed, run.temporal_ids,
            "computed ids against the packets"
        );
        for ask in &run.log.asks {
            let StructureChoice::Pattern { pattern, .. } = ask.choice else {
                unreachable!()
            };
            let (_, offered) = ask.offered.iter().find(|(p, _)| *p == pattern).unwrap();
            check_rows(pattern, offered, strict_rate().target_bps);
            // Configured before the stretch's first compute.
            assert_eq!(&run.log.pictures[ask.picture].2, offered, "{pattern:?}");
        }
    }
}

#[test]
fn an_illegal_answer_falls_back_to_the_encoders_choice_and_is_reported() {
    // Two layers: three are never offered.
    let params = params(2, true);
    let encoders = run_each(&params, Policy::Default);
    for (illegal, encoder) in run_each(&params, Policy::Illegal).iter().zip(&encoders) {
        assert!(illegal.log.asks.iter().all(|ask| {
            ask.offered
                .iter()
                .all(|(p, _)| *p != TemporalPattern::ThreeLayer)
        }));
        assert_eq!(illegal.illegal, illegal.log.asks.len() as u64);
        assert_eq!(illegal.streams, encoder.streams);
    }
}

#[test]
fn a_fixed_structure_asks_only_where_a_cadence_is_open() {
    // A fixed three-layer stream offers nothing.
    for run in run_each(&params(3, false), Policy::Default) {
        assert!(run.log.asks.is_empty());
        assert_eq!(run.temporal_ids[..4], L1T3_IDS);
    }
    // A fixed flat stream offers its cadence every four pictures.
    for run in run_each(&params(1, false), Policy::Default) {
        let pictures: Vec<usize> = run.log.asks.iter().map(|a| a.picture).collect();
        assert_eq!(pictures, (0..FRAMES).step_by(4).collect::<Vec<_>>());
    }
}

/// The base pictures the controller was told of.
fn bases(log: &Log) -> Vec<usize> {
    log.pictures
        .iter()
        .enumerate()
        .filter(|(_, p)| matches!(p.1, Some((PictureRole::Base, _, _))))
        .map(|(picture, _)| picture)
        .collect()
}

#[test]
fn a_chosen_flat_cadence_is_honoured_and_reported() {
    use FlatCadence::{EveryEight, EveryFour, NoBoost};
    let flat = params(1, false);
    // Every eight from the key, chosen again at each four-picture boundary:
    // the intervening boundary keeps its weak half.
    for run in run_each(&flat, Policy::Cadences(&[EveryEight])) {
        assert_eq!(bases(&run.log), (8..FRAMES).step_by(8).collect::<Vec<_>>());
        assert!(
            run.log.pictures[1..]
                .iter()
                .all(|p| p.1.is_some_and(|(_, _, length)| length == 8))
        );
    }
    // No boost, then every eight from the second boundary: its phase starts
    // there and is kept by the later answers.
    for run in run_each(&flat, Policy::Cadences(&[NoBoost, EveryEight])) {
        assert_eq!(bases(&run.log), (4..FRAMES).step_by(8).collect::<Vec<_>>());
        assert!(run.log.pictures[1..4].iter().all(|p| p.1.is_none()));
    }
    for run in run_each(&flat, Policy::Cadences(&[EveryFour])) {
        assert_eq!(bases(&run.log), (4..FRAMES).step_by(4).collect::<Vec<_>>());
    }
}
