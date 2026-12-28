//! Spatial layers under a controller driven through the rate control trait
//! (`nc-encoder` `encoder/plugged_spatial.rs`), generally: a small test
//! controller that knows nothing of the default one codes L2T1 and L3T1
//! VP9 and AV1. Per input: one `advance`; on a coded input one
//! `plan_unit`, then each kept picture bottom up, `compute`, its trials and
//! one `Kept` before the next `compute`; the container's exact bits
//! (VP9's superframe index or escape byte) on the unit's last `Kept`
//! only; drops by unit, never by picture.
#![allow(
    clippy::disallowed_methods,
    reason = "synthetic test inputs and checks: never an encoder decision"
)]
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    CadencePlace, CodeDecision, Codec, CodecBackend, Decision, EncodedFrame, Encoder,
    EncoderConfig, Feedback, ForcedQuantizer, FrameKind, FrameParams, FrameRate, HoldView,
    KeyCause, LayerDue, ParamOverrides, PictureRole, RateConfig, RateControl, RateControlConfig,
    ReceiverReport, Retry, StreamSignal, StructureChoice, StructureOptions, TemporalPattern,
    TimingSignal, kept_prefix,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const WIDTH: usize = 256;
const HEIGHT: usize = 144;
/// Capture interval of the inputs (30 fps), microseconds.
const FRAME_US: i64 = 33_333;
/// The step every picture is first coded at, sample levels.
const STEP: f64 = 24.;
/// The rate the streams are configured at, bits per second.
const TARGET_BPS: u64 = 400_000;

/// A texture panning two samples a frame.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let moved = x + 2 * index;
                *v = (100.
                    + 60. * (moved as f64 * 0.3 + y as f64 * 0.2).sin()
                    + ((moved * 37 + y * 91) % 23) as f64) as u8;
            }
        }
    }
    picture
}

/// One call the controller heard, in order.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Call {
    Advance,
    Plan {
        due: usize,
        kept: u8,
    },
    Compute {
        spatial: u8,
        kind: FrameKind,
        droppable: bool,
    },
    Trial {
        spatial: u8,
    },
    Kept {
        spatial: u8,
        bits: u64,
        container_bits: u64,
        areas: bool,
    },
}

/// Codes every picture at [`STEP`]; leaves the top layer out of every
/// other coded input it may; asks one retry of the first trial.
struct TopDrop {
    calls: Arc<Mutex<Vec<Call>>>,
    rows: Arc<Mutex<Vec<(u8, u8)>>>,
    plans: u32,
    spatial: u8,
    retried: bool,
    /// The room of the picture in hand (`max_bits`), to force a trial.
    room: Option<f64>,
}

impl RateControl for TopDrop {
    fn configure(&mut self, config: &RateConfig) {
        *self.rows.lock().unwrap() = config
            .layers
            .iter()
            .map(|l| (l.spatial, l.temporal))
            .collect();
    }

    fn advance(&mut self, _elapsed: Duration) {
        self.calls.lock().unwrap().push(Call::Advance);
    }

    fn plan_unit(&mut self, due: &[LayerDue]) -> u8 {
        self.plans += 1;
        let answer = if self.plans.is_multiple_of(2) {
            u8::try_from(due.len()).unwrap() - 1
        } else {
            u8::try_from(due.len()).unwrap()
        };
        let kept = kept_prefix(due, answer);
        self.calls.lock().unwrap().push(Call::Plan {
            due: due.len(),
            kept,
        });
        answer
    }

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        self.spatial = frame.spatial;
        self.calls.lock().unwrap().push(Call::Compute {
            spatial: frame.spatial,
            kind: frame.kind,
            droppable: frame.droppable,
        });
        // The first upper picture after the key is given no room: a trial.
        self.room =
            (!self.retried && frame.spatial > 0 && frame.kind == FrameKind::Inter).then_some(1.);
        Decision::Code(CodeDecision {
            max_bits: self.room,
            ..CodeDecision::at(STEP)
        })
    }

    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        let mut calls = self.calls.lock().unwrap();
        match event {
            Feedback::Trial(attempt) => {
                calls.push(Call::Trial {
                    spatial: self.spatial,
                });
                let first = !self.retried;
                self.retried = true;
                first.then_some(Retry {
                    step: attempt.step * 2.,
                    forecast_bits: None,
                })
            }
            Feedback::Kept(attempt, stats) => {
                calls.push(Call::Kept {
                    spatial: self.spatial,
                    bits: attempt.bits,
                    container_bits: stats.container_bits,
                    areas: stats.reference_areas.is_some(),
                });
                None
            }
        }
    }
}

/// What a stream of `layers` spatial layers coded `inputs` (an input
/// number each) told the controller, the coded units, and
/// the rows it was configured with.
fn code<B: CodecBackend>(
    codec: Codec,
    layers: u8,
    inputs: &[usize],
) -> (Vec<Call>, Vec<EncodedFrame>, Vec<(u8, u8)>) {
    let mut params = ParamOverrides::default();
    params.set("spatial.layers", f32::from(layers));
    let mut encoder = Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 140,
        intra_period: 1000,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal {
            timing: TimingSignal::Variable,
            ..StreamSignal::default()
        },
        params,
    })
    .unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let rows = Arc::new(Mutex::new(Vec::new()));
    let control = TopDrop {
        calls: Arc::clone(&calls),
        rows: Arc::clone(&rows),
        plans: 0,
        spatial: 0,
        retried: false,
        room: None,
    };
    let mut rate = RateControlConfig::new(TARGET_BPS);
    rate.frame_drop = true;
    encoder
        .set_rate_controller(Box::new(control), rate)
        .unwrap();
    let units = inputs
        .iter()
        .enumerate()
        .map(|(input, &source)| encoder.encode_at(&frame(source), input as i64 * FRAME_US))
        .collect();
    let calls = std::mem::take(&mut *calls.lock().unwrap());
    let rows = std::mem::take(&mut *rows.lock().unwrap());
    (calls, units, rows)
}

/// The calls of each input, split at its `advance`.
fn per_input(calls: &[Call]) -> Vec<&[Call]> {
    let starts: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter(|(_, call)| **call == Call::Advance)
        .map(|(at, _)| at)
        .collect();
    starts
        .iter()
        .zip(starts.iter().skip(1).copied().chain([calls.len()]))
        .map(|(&from, to)| &calls[from..to])
        .collect()
}

/// The call order and accounting of every input against its coded unit.
fn check_units(codec: Codec, layers: u8, calls: &[Call], units: &[EncodedFrame]) {
    let inputs = per_input(calls);
    assert_eq!(
        inputs.len(),
        units.len(),
        "{codec:?}: one advance per input"
    );
    for (input, (calls, unit)) in inputs.iter().zip(units).enumerate() {
        let what = format!("{codec:?} L{layers} input {input}: {calls:?}");
        if unit.metadata.held {
            assert_eq!(
                calls.len(),
                1,
                "a held input hears only its advance: {what}"
            );
            continue;
        }
        let Call::Plan { kept, .. } = calls[1] else {
            panic!("plan_unit follows the advance: {what}");
        };
        assert_eq!(unit.layers.len(), usize::from(kept), "{what}");
        let mut spatial = 0;
        let mut kept_bits = 0;
        let mut container = 0;
        for call in &calls[2..] {
            match *call {
                Call::Compute {
                    spatial: s,
                    droppable,
                    ..
                } => {
                    assert_eq!(s, spatial, "bottom up, one compute each: {what}");
                    assert!(!droppable, "spatial pictures never drop: {what}");
                }
                Call::Trial { spatial: s } => assert_eq!(s, spatial, "{what}"),
                Call::Kept {
                    spatial: s,
                    bits,
                    container_bits,
                    ..
                } => {
                    assert_eq!(s, spatial, "kept before the next compute: {what}");
                    let layer = &unit.layers[usize::from(s)];
                    assert_eq!(bits, 8 * layer.byte_len as u64, "{what}");
                    let last = usize::from(s) + 1 == unit.layers.len();
                    assert!(last || container_bits == 0, "container on the last: {what}");
                    kept_bits += bits;
                    container += container_bits;
                    spatial += 1;
                }
                Call::Advance | Call::Plan { .. } => panic!("one advance and plan: {what}"),
            }
        }
        assert_eq!(spatial, kept, "one kept per coded layer: {what}");
        // The container's bits are the packed unit's beyond its pictures.
        assert_eq!(kept_bits + container, 8 * unit.data.len() as u64, "{what}");
        if codec == Codec::Av1 {
            assert_eq!(container, 0, "{what}");
        }
    }
}

fn spatial_units_follow_the_contract<B: CodecBackend>(codec: Codec, layers: u8) {
    let inputs: Vec<usize> = (0..8).collect();
    let (calls, units, rows) = code::<B>(codec, layers, &inputs);
    check_units(codec, layers, &calls, &units);
    // A row per spatial layer.
    let spatial_rows: Vec<u8> = rows.iter().map(|&(s, _)| s).collect();
    assert_eq!(spatial_rows, (0..layers).collect::<Vec<_>>(), "{rows:?}");
    // The key unit restarts every layer; later pictures are inter.
    assert!(calls.iter().any(|c| matches!(
        c,
        Call::Compute {
            spatial: 1,
            kind: FrameKind::Key,
            ..
        }
    )));
    // Some inputs leave the top layer out, and the trial was retried.
    let coded: Vec<usize> = units
        .iter()
        .filter(|u| !u.metadata.held)
        .map(|u| u.layers.len())
        .collect();
    assert!(coded.contains(&usize::from(layers - 1)), "{coded:?}");
    assert!(
        calls.iter().any(|c| matches!(c, Call::Trial { .. })),
        "{calls:?}"
    );
    // The inter-layer enhancement pictures report their reference areas.
    assert!(
        calls.iter().any(|c| matches!(
            c,
            Call::Kept {
                spatial: 1,
                areas: true,
                ..
            }
        )),
        "{calls:?}"
    );
}

/// A forced quantizer (`--qp-replay`) is refused on a spatial stream: one
/// quantizer per input cannot name each layer's, and the controller would
/// be told the picture is not forced while the encoder forced it.
#[test]
fn a_forced_quantizer_is_refused_on_spatial_layers() {
    let mut params = ParamOverrides::default();
    params.set("spatial.layers", 2.);
    let mut encoder = Encoder::<nc_vp9::Vp9Backend>::new(EncoderConfig {
        codec: Codec::Vp9,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 140,
        intra_period: 1000,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(TARGET_BPS))
        .unwrap();
    let forced = ForcedQuantizer {
        quantizer: 8,
        level: None,
    };
    assert!(encoder.force_next_quantizer(Some(forced)).is_err());
    assert!(encoder.force_next_quantizer(None).is_ok());
    // Nothing was forced: the first unit is coded at the controller's plan.
    assert_ne!(encoder.encode(&frame(0)).metadata.quantizer, 8);
}

#[test]
fn vp9_l2t1_units_follow_the_contract() {
    spatial_units_follow_the_contract::<nc_vp9::Vp9Backend>(Codec::Vp9, 2);
}

#[test]
fn av1_l3t1_units_follow_the_contract() {
    spatial_units_follow_the_contract::<nc_av1::Av1Backend>(Codec::Av1, 3);
}

/// A VP9 unit of one picture (its top layer left out) carries the escape
/// byte exactly when its picture ends in a marker-like byte: the
/// container bits match the packed unit, checked by `check_units` on every
/// unit; here at least one single-picture unit is coded.
#[test]
fn vp9_single_picture_units_are_charged_their_exact_container() {
    let inputs: Vec<usize> = (0..12).collect();
    let (calls, units, _) = code::<nc_vp9::Vp9Backend>(Codec::Vp9, 2, &inputs);
    check_units(Codec::Vp9, 2, &calls, &units);
    assert!(units.iter().any(|u| u.layers.len() == 1));
}

/// What [`Scripted`] heard of one picture.
#[derive(Clone, Copy, Debug)]
struct Seen {
    spatial: u8,
    picture: u64,
    kind: FrameKind,
    key_cause: Option<KeyCause>,
    frames_to_next_key: Option<u32>,
    primary: Option<u64>,
    cadence: Option<CadencePlace>,
}

/// Codes every picture at `step`; answers `plan_unit` from `answers` (the
/// kept count of each coded input in turn; all due layers past its end).
struct Scripted {
    step: f64,
    answers: Vec<u8>,
    plans: usize,
    seen: Arc<Mutex<Vec<Seen>>>,
    reports: Arc<Mutex<Vec<ReceiverReport>>>,
}

impl RateControl for Scripted {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn plan_unit(&mut self, due: &[LayerDue]) -> u8 {
        let all = u8::try_from(due.len()).unwrap();
        let answer = self.answers.get(self.plans).copied().unwrap_or(all);
        self.plans += 1;
        answer
    }

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        self.seen.lock().unwrap().push(Seen {
            spatial: frame.spatial,
            picture: frame.ids.picture,
            kind: frame.kind,
            key_cause: frame.key_cause,
            frames_to_next_key: frame.frames_to_next_key,
            primary: frame.ids.primary,
            cadence: frame.cadence,
        });
        Decision::code(self.step)
    }

    fn feedback(&mut self, _event: Feedback<'_>) -> Option<Retry> {
        None
    }

    fn receiver_report(&mut self, report: ReceiverReport) {
        self.reports.lock().unwrap().push(report);
    }
}

/// An AV1 encoder of `layers` spatial layers (key period `intra_period`)
/// driven by a [`Scripted`] controller at `rate`.
fn scripted(
    layers: u8,
    intra_period: u32,
    control: Scripted,
    rate: RateControlConfig,
) -> Encoder<nc_av1::Av1Backend> {
    scripted_on(Codec::Av1, (layers, 1), intra_period, control, rate)
}

/// [`scripted`] for `codec`, with `temporal` fixed temporal layers.
fn scripted_on<B: CodecBackend>(
    codec: Codec,
    (layers, temporal): (u8, u8),
    intra_period: u32,
    control: Scripted,
    rate: RateControlConfig,
) -> Encoder<B> {
    let mut params = ParamOverrides::default();
    params.set("spatial.layers", f32::from(layers));
    params.set("layers.adaptive", 0.0);
    let mut encoder = Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 140,
        intra_period,
        temporal_layers: temporal,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal {
            timing: TimingSignal::Variable,
            ..StreamSignal::default()
        },
        params,
    })
    .unwrap();
    encoder
        .set_rate_controller(Box::new(control), rate)
        .unwrap();
    encoder
}

fn assert_same_picture(a: &Picture, b: &Picture, what: &str) {
    assert_eq!((a.width(), a.height()), (b.width(), b.height()), "{what}");
    for plane in PlaneIndex::ALL {
        let ss = usize::from(plane != PlaneIndex::Y);
        let (w, h) = ((a.width() + ss) >> ss, (a.height() + ss) >> ss);
        let (va, vb) = (a.plane(plane).view(), b.plane(plane).view());
        for y in 0..h {
            assert_eq!(
                &va.row(y)[..w],
                &vb.row(y)[..w],
                "{what}: {plane:?} row {y}"
            );
        }
    }
}

/// The largest AV1 quantizer index: a picture coded there is a required
/// packet, kept even over the strict room.
const AV1_COARSEST: u32 = 255;

/// A strict stream whose controller asks for far too fine a step: the
/// encoder's own bucket holds from an empty queue, through a nearly full
/// one, across a rate cut (the queued bits kept over the smaller buffer)
/// and its restoration. Replayed with the actual targets and intervals,
/// drain then judge, as the receiver's buffer: no unit overruns unless its
/// last picture is a required packet at the coarsest quantizer.
#[test]
fn a_strict_spatial_stream_holds_its_buffer_across_a_rate_cut() {
    const BUFFER_MS: u32 = 300;
    // Cut to a third for inputs 8 to 11, then restored.
    let rate_at = |input: usize| {
        if (8..12).contains(&input) {
            100_000
        } else {
            300_000
        }
    };
    let config = |target: u64| {
        let mut rate = RateControlConfig::new(target);
        rate.strict_buffer = true;
        rate.buffer_ms = BUFFER_MS;
        rate.buffer_initial_ms = Some(BUFFER_MS);
        rate
    };
    let seen = Arc::new(Mutex::new(Vec::new()));
    let control = Scripted {
        step: 2.,
        answers: Vec::new(),
        plans: 0,
        seen: Arc::clone(&seen),
        reports: Arc::default(),
    };
    let mut encoder = scripted(2, 1000, control, config(rate_at(0)));
    let mut queued = 0.;
    let (mut fullest, mut required) = (0_f64, 0_u64);
    for input in 0..16 {
        if input > 0 && rate_at(input) != rate_at(input - 1) {
            encoder.set_rate_control(config(rate_at(input))).unwrap();
        }
        let unit = encoder.encode_at(&frame(input), input as i64 * FRAME_US);
        let target = rate_at(input) as f64;
        let capacity = target * f64::from(BUFFER_MS) / 1000.;
        if input > 0 {
            queued = f64::max(0., queued - target * FRAME_US as f64 / 1e6);
        }
        let bits = 8. * unit.data.len() as f64;
        let last = unit.layers.last().expect("a coded unit");
        if queued + bits > capacity {
            assert_eq!(last.quantizer, AV1_COARSEST, "input {input} overran");
            required += 1;
        }
        queued += bits;
        fullest = fullest.max(queued / capacity);
    }
    assert!(fullest > 0.8, "the queue never filled: {fullest}");
    // A unit whose base took the room leaves its top layer over it even at
    // the coarsest quantizer (this controller's steps are far too fine),
    // and the cut to a third leaves whole units over it: they are kept, and
    // each overrun is counted once, not hidden.
    let overruns = encoder.rate_control_stats().map(|s| s.strict_overruns);
    assert_eq!(
        overruns,
        Some(required),
        "each required packet is counted once"
    );
}

/// L3T1 with S2 left out of one input and both enhancements of the next:
/// every later picture's references are pictures that were coded, and
/// each unit decodes to the encoder's reconstruction of its top layer.
#[test]
fn l3_units_dropping_enhancements_keep_references_and_decode() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let control = Scripted {
        step: STEP,
        answers: vec![3, 3, 3, 2, 1, 3, 3],
        plans: 0,
        seen: Arc::clone(&seen),
        reports: Arc::default(),
    };
    let mut rate = RateControlConfig::new(TARGET_BPS);
    rate.frame_drop = true;
    let mut encoder = scripted(3, 1000, control, rate);
    let mut decoder = nc_av1::Decoder::new();
    let mut coded: Vec<u64> = Vec::new();
    let mut counts = Vec::new();
    for input in 0..8 {
        let unit = encoder.encode_at(&frame(input), input as i64 * FRAME_US);
        counts.push(unit.layers.len());
        for layer in &unit.layers {
            for reference in layer.references.iter() {
                assert!(
                    coded.contains(&reference)
                        || unit.layers.iter().any(|l| l.picture_index == reference),
                    "input {input} S{} refers to {reference}, never coded",
                    layer.spatial_id
                );
            }
        }
        coded.extend(unit.layers.iter().map(|l| l.picture_index));
        let top = u8::try_from(unit.layers.len() - 1).unwrap();
        let picture = decoder.decode(&unit.data).expect("the unit decodes");
        let recon = encoder.layer_reconstruction(top).expect("its top layer");
        assert_same_picture(&picture, recon, &format!("input {input}"));
        decoder.recycle(picture);
    }
    assert_eq!(counts, [3, 3, 3, 2, 1, 3, 3, 3]);
}

/// A lost S1 picture is repaired from S0 of the next unit: S1 restarts
/// (`Key`, requested, from the lower picture) while S0 stays inter, its key
/// horizon counting on: the stream's key clock is untouched.
#[test]
fn an_enhancement_repair_leaves_the_base_layers_key_clock() {
    const PERIOD: u32 = 60;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let control = Scripted {
        step: STEP,
        answers: Vec::new(),
        plans: 0,
        seen: Arc::clone(&seen),
        reports: Arc::default(),
    };
    let mut encoder = scripted(2, PERIOD, control, RateControlConfig::new(TARGET_BPS));
    for input in 0..6 {
        encoder.encode_at(&frame(input), input as i64 * FRAME_US);
        if input == 3 {
            encoder.report_layer_loss(3, 1);
        }
    }
    let seen = seen.lock().unwrap();
    // Two pictures an input; input 4 is the repair unit.
    let (base, upper) = (seen[8], seen[9]);
    assert_eq!(
        (base.spatial, base.kind, base.key_cause),
        (0, FrameKind::Inter, None)
    );
    let previous = seen[6].frames_to_next_key.unwrap();
    assert_eq!(base.frames_to_next_key, Some(previous - 1), "{seen:?}");
    assert_eq!(
        (upper.spatial, upper.kind, upper.key_cause),
        (1, FrameKind::Key, Some(KeyCause::Requested))
    );
    assert!(
        upper.primary.is_some(),
        "a full-SVC repair predicts from S0"
    );
    assert_eq!(seen[11].kind, FrameKind::Inter);
}

/// Receiver reports on a spatial stream name the temporal unit and the
/// layer; the controller hears each named picture by its own id (the id its
/// `compute` was given): a layer acknowledged or lost, a whole unit
/// acknowledged (each of its pictures); a unit never coded names none.
#[test]
fn spatial_receiver_reports_name_each_picture_by_its_own_id() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let reports = Arc::new(Mutex::new(Vec::new()));
    let control = Scripted {
        step: STEP,
        answers: Vec::new(),
        plans: 0,
        seen: Arc::clone(&seen),
        reports: Arc::clone(&reports),
    };
    let mut encoder = scripted(2, 1000, control, RateControlConfig::new(TARGET_BPS));
    for input in 0..5 {
        encoder.encode_at(&frame(input), input as i64 * FRAME_US);
    }
    encoder.acknowledge_layer(2, 0);
    encoder.report_layer_loss(3, 1);
    encoder.acknowledge(4);
    encoder.acknowledge_layer(40, 1);
    // Two pictures an input, in coding order.
    let id = |input: usize, spatial: usize| seen.lock().unwrap()[2 * input + spatial].picture;
    assert_eq!(
        *reports.lock().unwrap(),
        [
            ReceiverReport::Acknowledged { picture: id(2, 0) },
            ReceiverReport::Lost { picture: id(3, 1) },
            ReceiverReport::Acknowledged { picture: id(4, 0) },
            ReceiverReport::Acknowledged { picture: id(4, 1) },
        ]
    );
    assert_ne!(id(4, 0), 4, "picture ids are not unit indices here");
}

/// Disabling rate control on a spatial stream removes the installed
/// controller: the next units are coded at the fixed quantizer, the
/// controller hears nothing more, and no rate statistics remain.
#[test]
fn disabling_rate_control_returns_a_spatial_stream_to_fixed_qp() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let control = Scripted {
        step: STEP,
        answers: Vec::new(),
        plans: 0,
        seen: Arc::clone(&seen),
        reports: Arc::default(),
    };
    let mut encoder = scripted(2, 1000, control, RateControlConfig::new(TARGET_BPS));
    for input in 0..3 {
        encoder.encode_at(&frame(input), input as i64 * FRAME_US);
    }
    let decided = seen.lock().unwrap().len();
    assert!(encoder.rate_control_stats().is_some());
    encoder.disable_rate_control();
    assert!(encoder.rate_control_stats().is_none());
    for input in 3..5 {
        let unit = encoder.encode_at(&frame(input), input as i64 * FRAME_US);
        assert_eq!(unit.layers.len(), 2, "both layers coded at fixed QP");
    }
    assert_eq!(
        seen.lock().unwrap().len(),
        decided,
        "the controller heard nothing more"
    );
}

/// The rate log's transmitted size of a VP9 spatial unit is the packed
/// unit's (payload and superframe index), as is the trace's queue.
#[test]
fn the_rate_log_counts_a_vp9_units_superframe_index() {
    let control = Scripted {
        step: STEP,
        answers: Vec::new(),
        plans: 0,
        seen: Arc::default(),
        reports: Arc::default(),
    };
    let mut encoder = scripted_on::<nc_vp9::Vp9Backend>(
        Codec::Vp9,
        (2, 1),
        1000,
        control,
        RateControlConfig::new(TARGET_BPS),
    );
    encoder.set_rate_trace(true);
    let mut packed = Vec::new();
    for input in 0..6 {
        let unit = encoder.encode_at(&frame(input), input as i64 * FRAME_US);
        let payload: usize = unit.layers.iter().map(|l| l.byte_len).sum();
        assert!(unit.data.len() > payload, "a superframe index");
        packed.push(8 * unit.data.len() as u64);
    }
    encoder.finish_rate_trace();
    let logged: Vec<u64> = std::iter::from_fn(|| encoder.take_rate_trace_row())
        .map(|row| row.bits())
        .collect();
    assert_eq!(logged, packed);
}

/// A periodic key captured late (period 60, the input at position 63) is
/// told the deadline the schedule has not served, 57 intervals on, in every
/// layer; a requested key restarts the schedule: a whole period.
#[test]
fn a_late_periodic_key_counts_to_the_next_unserved_deadline() {
    const PERIOD: u32 = 60;
    const LATE: i64 = 63;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let control = Scripted {
        step: STEP,
        answers: Vec::new(),
        plans: 0,
        seen: Arc::clone(&seen),
        reports: Arc::default(),
    };
    let mut encoder = scripted(2, PERIOD, control, RateControlConfig::new(TARGET_BPS));
    // Inputs at positions 0..59, then one at 63.
    let positions: Vec<i64> = (0..i64::from(PERIOD)).chain([LATE]).collect();
    for (input, &position) in positions.iter().enumerate() {
        encoder.encode_at(&frame(input), position * FRAME_US);
    }
    let late: Vec<Seen> = {
        let seen = seen.lock().unwrap();
        seen[seen.len() - 2..].to_vec()
    };
    for picture in &late {
        assert_eq!(picture.kind, FrameKind::Key, "{late:?}");
        assert_eq!(picture.key_cause, Some(KeyCause::Periodic), "{late:?}");
        let next = 2 * i64::from(PERIOD) - LATE;
        assert_eq!(
            picture.frames_to_next_key,
            u32::try_from(next).ok(),
            "{late:?}"
        );
    }
    encoder.request_keyframe();
    encoder.encode_at(&frame(99), (LATE + 1) * FRAME_US);
    let requested = {
        let seen = seen.lock().unwrap();
        seen[seen.len() - 2]
    };
    assert_eq!(requested.key_cause, Some(KeyCause::Requested));
    assert_eq!(requested.frames_to_next_key, Some(PERIOD));
}

/// A layered spatial picture carries its place in its temporal pattern, as
/// a layered single-layer picture does: L2T3 (T0 T2 T1 T2 in every layer)
/// tells each inter picture its position and period, T0 as the base
/// picture; a key has none.
#[test]
fn an_l2t3_spatial_picture_carries_its_temporal_position() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let control = Scripted {
        step: STEP,
        answers: Vec::new(),
        plans: 0,
        seen: Arc::clone(&seen),
        reports: Arc::default(),
    };
    let rate = RateControlConfig::new(TARGET_BPS);
    let mut encoder = scripted_on::<nc_av1::Av1Backend>(Codec::Av1, (2, 3), 1000, control, rate);
    for input in 0..9 {
        encoder.encode_at(&frame(input), input as i64 * FRAME_US);
    }
    let seen = seen.lock().unwrap();
    assert!(seen[..2].iter().all(|p| p.cadence.is_none()), "{seen:?}");
    for input in 1..9 {
        for spatial in 0..2 {
            let picture = &seen[2 * input + spatial];
            let place = picture.cadence.expect("a layered picture's place");
            assert_eq!(
                (place.position, place.length),
                (input as u32 % 4, 4),
                "{picture:?}"
            );
            let base = place.role == PictureRole::Base;
            assert_eq!(base, input % 4 == 0, "{picture:?}");
        }
    }
}

/// The rate trace records each spatial input's layer plan: the layers due
/// and kept (the controller's answer as the encoder clamps it), and an
/// input whose every layer was left out as dropped, not held.
#[test]
fn the_trace_records_each_units_layer_plan() {
    let control = Scripted {
        step: STEP,
        // The key unit keeps both whatever is asked.
        answers: vec![0, 1, 0, 2],
        plans: 0,
        seen: Arc::default(),
        reports: Arc::default(),
    };
    let mut rate = RateControlConfig::new(TARGET_BPS);
    rate.frame_drop = true;
    let mut encoder = scripted(2, 1000, control, rate);
    encoder.set_rate_trace(true);
    for input in 0..4 {
        encoder.encode_at(&frame(input), input as i64 * FRAME_US);
    }
    encoder.finish_rate_trace();
    let rows: Vec<_> = std::iter::from_fn(|| encoder.take_rate_trace_row()).collect();
    let plans: Vec<_> = rows
        .iter()
        .map(|row| row.unit_plan.map(|plan| (plan.kept, plan.due)))
        .collect();
    assert_eq!(
        plans,
        [Some((2, 2)), Some((1, 2)), Some((0, 2)), Some((2, 2))]
    );
    assert_eq!(rows[2].kind(), nc_encoder::rate_trace::InputKind::Dropped);
}

/// What [`Viewer`] was asked: per input (its `advance`), the layers whose
/// hold view the encoder read.
type ViewAsks = Arc<Mutex<Vec<Vec<u8>>>>;

/// Codes each layer at its own step ([`VIEW_STEPS`]) and gives frame hold
/// each layer's view at that step, noting which layer was asked.
struct Viewer {
    spatial: u8,
    asks: ViewAsks,
}

/// [`Viewer`]'s step of each spatial layer: distinct, so a reading of the
/// wrong layer would show.
const VIEW_STEPS: [f64; 2] = [20., 40.];

impl RateControl for Viewer {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {
        self.asks.lock().unwrap().push(Vec::new());
    }

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        self.spatial = frame.spatial;
        Decision::code(VIEW_STEPS[usize::from(frame.spatial)])
    }

    fn feedback(&mut self, _event: Feedback<'_>) -> Option<Retry> {
        None
    }

    fn hold_view_of(&self, spatial: u8) -> Option<HoldView> {
        if let Some(asked) = self.asks.lock().unwrap().last_mut() {
            asked.push(spatial);
        }
        Some(HoldView {
            inter_bits: 1_000.,
            inter_step: Some(VIEW_STEPS[usize::from(spatial)]),
            queue_share: 0.1,
        })
    }
}

/// An L2T1 AV1 stream under [`Viewer`], its enhancement coded every
/// `interval` units, coding each source four times (repeats to hold): the
/// units, the views read per input, and the encoder.
fn hold_run(interval: u8) -> (Vec<EncodedFrame>, Vec<Vec<u8>>, Encoder<nc_av1::Av1Backend>) {
    let asks: ViewAsks = Arc::default();
    let control = Viewer {
        spatial: 0,
        asks: Arc::clone(&asks),
    };
    let mut params = ParamOverrides::default();
    params.set("spatial.layers", 2.0);
    params.set("spatial.enhancement_interval", f32::from(interval));
    let mut encoder = Encoder::<nc_av1::Av1Backend>::new(EncoderConfig {
        codec: Codec::Av1,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 140,
        intra_period: 1000,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal {
            timing: TimingSignal::Variable,
            ..StreamSignal::default()
        },
        params,
    })
    .unwrap();
    let rate = RateControlConfig::new(TARGET_BPS);
    encoder
        .set_rate_controller(Box::new(control), rate)
        .unwrap();
    let units = (0..24)
        .map(|input| encoder.encode_at(&frame(input / 4), input as i64 * FRAME_US))
        .collect();
    let asks = asks.lock().unwrap().clone();
    (units, asks, encoder)
}

/// Frame hold on a spatial stream reads the hold view of the layer its
/// probe measures, the top layer when it is due: a held input of L2T1 asks
/// for S1's view alone. A rate cut right after a hold finds the held
/// interval already counted.
#[test]
fn a_held_spatial_input_reads_the_view_of_the_layer_it_probes() {
    let (units, asks, mut encoder) = hold_run(1);
    let held: Vec<usize> = (0..units.len())
        .filter(|&i| units[i].metadata.held)
        .collect();
    assert!(!held.is_empty(), "nothing held");
    for &input in &held {
        assert!(!asks[input].is_empty(), "input {input}: no view read");
        assert!(
            asks[input].iter().all(|&s| s == 1),
            "input {input}: {:?}",
            asks[input]
        );
    }
    // Code the next source until one of its repeats is held, then cut the
    // rate at once: the statistics already count the held interval.
    let held_next = (24..40).find(|&input| {
        let unit = encoder.encode_at(&frame(6 + (input - 24) / 4), input as i64 * FRAME_US);
        unit.metadata.held
    });
    assert!(held_next.is_some(), "no later hold");
    let before = encoder.rate_control_stats().unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(TARGET_BPS / 2))
        .unwrap();
    let after = encoder.rate_control_stats().unwrap();
    assert_eq!(before.actual_bps, after.actual_bps);
}

/// With the enhancement every second unit, an input whose unit codes S0
/// alone is probed at S0 (its view read, never S1's), one with S1 due at
/// S1. (Hold refuses every input here, as it does at a fixed quantizer:
/// an S0-only unit follows each enhancement, and the unit after it is due
/// an enhancement its last unit did not output.)
#[test]
fn an_enhancement_every_second_unit_probes_the_layer_due() {
    let (units, asks, _) = hold_run(2);
    for (input, unit) in units.iter().enumerate() {
        let layer = u8::try_from(unit.layers.len() - 1).unwrap();
        assert!(
            asks[input].iter().all(|&s| s == layer),
            "input {input}: {:?}",
            asks[input]
        );
    }
    assert!(units.iter().any(|u| u.layers.len() == 1));
}

/// A controller wrapped to check, at each inter picture, that its spatial
/// layer is configured with the rows of the pattern it codes.
struct Checked<R> {
    inner: R,
    rows: Vec<(u8, u8)>,
    patterns: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl<R: RateControl> RateControl for Checked<R> {
    fn configure(&mut self, config: &RateConfig) {
        self.rows = config
            .layers
            .iter()
            .map(|l| (l.spatial, l.temporal))
            .collect();
        self.inner.configure(config);
    }

    fn advance(&mut self, elapsed: Duration) {
        self.patterns.lock().unwrap().push(Vec::new());
        self.inner.advance(elapsed);
    }

    fn plan_unit(&mut self, due: &[LayerDue]) -> u8 {
        self.inner.plan_unit(due)
    }

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        if frame.kind == FrameKind::Inter {
            let layers: u8 = match frame.cadence.map(|c| c.length) {
                None | Some(1) => 1,
                Some(2) => 2,
                Some(_) => 3,
            };
            let rows = self.rows.iter().filter(|r| r.0 == frame.spatial).count();
            assert_eq!(
                usize::from(layers),
                rows,
                "S{} rows {:?}",
                frame.spatial,
                self.rows
            );
            if let Some(input) = self.patterns.lock().unwrap().last_mut() {
                input.push(layers);
            }
        }
        self.inner.compute(frame)
    }

    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        self.inner.feedback(event)
    }

    fn returns_block_maps(&self) -> bool {
        self.inner.returns_block_maps()
    }

    fn measurements(&self) -> nc_encoder::Measurements {
        self.inner.measurements()
    }

    fn hold_view_of(&self, spatial: u8) -> Option<HoldView> {
        self.inner.hold_view_of(spatial)
    }

    fn receiver_report(&mut self, report: ReceiverReport) {
        self.inner.receiver_report(report);
    }

    /// L1T3 over pictures [`LAYERED`], flat elsewhere: the test's own switches.
    fn plan_structure(&mut self, options: &StructureOptions<'_>) -> StructureChoice {
        let pattern = if LAYERED.contains(&options.picture) {
            TemporalPattern::ThreeLayer
        } else {
            TemporalPattern::Flat
        };
        StructureChoice::Pattern {
            pattern,
            flat_cadence: None,
        }
    }
}

/// The pictures [`Checked`] codes layered.
const LAYERED: std::ops::Range<u64> = 20..40;

/// An adaptive L2T3 stream whose controller switches its pattern between
/// flat and layered: at every inter picture, the controller's rows for its
/// spatial layer are those of the pattern that layer codes, so a switch
/// reconfigures each layer's rows from its own pattern before the unit's
/// first `compute` ([`Checked`] asserts it), whatever chooses the switch.
#[test]
fn every_spatial_pictures_rows_follow_its_own_layers_pattern() {
    let patterns: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
    let mut params = ParamOverrides::default();
    params.set("spatial.layers", 2.0);
    params.set("layers.adaptive", 1.0);
    params.set("hold.enable", 0.0);
    let mut encoder = Encoder::<nc_av1::Av1Backend>::new(EncoderConfig {
        codec: Codec::Av1,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 140,
        intra_period: 1000,
        temporal_layers: 3,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal {
            timing: TimingSignal::Variable,
            ..StreamSignal::default()
        },
        params,
    })
    .unwrap();
    let control = Checked {
        inner: Box::new(crate::constant_controller::Constant),
        rows: Vec::new(),
        patterns: Arc::clone(&patterns),
    };
    let rate = RateControlConfig::new(TARGET_BPS);
    encoder
        .set_rate_controller(Box::new(control), rate)
        .unwrap();
    // Still, moving, still.
    let source = |input: usize| match input {
        0..20 | 40.. => frame(0),
        _ => frame(input),
    };
    for input in 0..60 {
        encoder.encode_at(&source(input), input as i64 * FRAME_US);
    }
    let seen: Vec<u8> = patterns.lock().unwrap().iter().flatten().copied().collect();
    assert!(
        seen.contains(&1) && seen.contains(&3),
        "no pattern switch: {seen:?}"
    );
}
