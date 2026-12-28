//! What the engine tells a rate controller plugged through the trait
//! (`nc_encoder::RateControl`, `encoder/plugged_rate.rs`): a recording
//! controller codes every picture at one step and keeps what it was given.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    CadencePlace, Codec, ComplexityValues, Decision, Encoder, EncoderConfig, Feedback, FrameKind,
    FrameParams, FrameRate, KeyCause, ParamOverrides, PictureRole, RateConfig, RateControl,
    RateControlConfig, Retry, StreamSignal,
};
use nc_vp9::Vp9Backend;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What the recording controller was told.
#[derive(Default)]
struct Seen {
    configs: Vec<RateConfig>,
    frames: Vec<(FrameKind, ComplexityValues)>,
    keys: Vec<(Option<KeyCause>, Option<u32>, bool)>,
    kept_mse: Vec<Option<f64>>,
    /// The step each kept coding reported, and each picture's reference
    /// step.
    kept_steps: Vec<f64>,
    reference_steps: Vec<Option<f64>>,
    /// Each picture's temporal layer and cadence place.
    cadence: Vec<(u8, Option<CadencePlace>)>,
    /// Ask for the coarsest step allowed instead of the finest.
    coarsest: bool,
}

/// Codes every picture at the finest step it is allowed.
struct Recorder(Arc<Mutex<Seen>>);

impl RateControl for Recorder {
    fn configure(&mut self, config: &RateConfig) {
        self.0.lock().unwrap().configs.push(config.clone());
    }
    fn advance(&mut self, _: Duration) {}
    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        self.0
            .lock()
            .unwrap()
            .frames
            .push((frame.kind, frame.complexity.values()));
        self.0
            .lock()
            .unwrap()
            .keys
            .push((frame.key_cause, frame.frames_to_next_key, frame.repeat));
        self.0
            .lock()
            .unwrap()
            .reference_steps
            .push(frame.reference_step);
        self.0
            .lock()
            .unwrap()
            .cadence
            .push((frame.temporal, frame.cadence));
        let seen = self.0.lock().unwrap();
        let range = seen.configs.last().unwrap().step_range;
        let step = if seen.coarsest { range.1 } else { range.0 };
        Decision::code(step)
    }
    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        if let Feedback::Kept(attempt, stats) = event {
            let mut seen = self.0.lock().unwrap();
            seen.kept_mse.push(stats.luma_mse);
            seen.kept_steps.push(attempt.step);
        }
        None
    }
}

const WIDTH: usize = 64;
const HEIGHT: usize = 48;

fn config(params: ParamOverrides) -> EncoderConfig {
    layered_config(params, 1)
}

fn layered_config(params: ParamOverrides, temporal_layers: u8) -> EncoderConfig {
    EncoderConfig {
        codec: Codec::Vp9,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 120,
        intra_period: 10,
        temporal_layers,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    }
}

/// A textured picture moving `frame` samples right.
fn moving(frame: usize) -> Picture {
    textured(frame)
}

/// The texture shifted `shift` samples.
fn textured(shift: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                let u = x + shift;
                *sample = ((u * 7 + y * 3) ^ (u * y / 5)) as u8;
            }
        }
    }
    picture
}

/// Code `frames` moving pictures under `rate` with the recorder plugged.
fn record(params: ParamOverrides, rate: RateControlConfig, frames: usize) -> Seen {
    record_of(params, rate, frames, moving)
}

/// Code `frames` pictures `picture(frame)` under `rate` with the recorder.
fn record_of(
    params: ParamOverrides,
    rate: RateControlConfig,
    frames: usize,
    picture: fn(usize) -> Picture,
) -> Seen {
    record_requesting(params, rate, frames, picture, None)
}

/// [`record_of`], with a key requested before input `request`.
fn record_requesting(
    params: ParamOverrides,
    rate: RateControlConfig,
    frames: usize,
    picture: fn(usize) -> Picture,
    request: Option<usize>,
) -> Seen {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let mut encoder = Encoder::<Vp9Backend>::new(config(params)).unwrap();
    encoder
        .set_rate_controller(Box::new(Recorder(Arc::clone(&seen))), rate)
        .unwrap();
    for frame in 0..frames {
        if request == Some(frame) {
            encoder.request_keyframe();
        }
        encoder.encode(&picture(frame));
    }
    drop(encoder);
    Arc::try_unwrap(seen).ok().unwrap().into_inner().unwrap()
}

#[test]
fn an_unset_peak_reaches_the_controller_as_twice_the_target() {
    let seen = record(
        ParamOverrides::default(),
        RateControlConfig::new(100_000),
        1,
    );
    assert_eq!(seen.configs[0].peak_bps, Some(200_000));
    let mut rate = RateControlConfig::new(100_000);
    rate.peak_bps = Some(150_000);
    let seen = record(ParamOverrides::default(), rate, 1);
    assert_eq!(seen.configs[0].peak_bps, Some(150_000));
}

/// The quality ceiling (`rate.max_quality_qp`) is the finest step a plugged
/// controller may use, as for the default controller: raising it raises the
/// range's lower end, and the recorder (which asks for that end) codes there.
#[test]
fn the_quality_ceiling_bounds_the_finest_step() {
    let finest = |qp: f32| {
        let mut params = ParamOverrides::default();
        params.set("rate.max_quality_qp", qp);
        record(params, RateControlConfig::new(100_000), 1).configs[0]
            .step_range
            .0
    };
    let (off, ten, thirty) = (finest(0.), finest(10.), finest(30.));
    assert!(off < ten && ten < thirty, "{off} {ten} {thirty}");
    // H.264's step at QP 30 is 0.625 * 2^5 = 20 sample levels: the first
    // qindex at or above it.
    assert!((20.0..22.0).contains(&thirty), "{thirty}");
}

/// `--max-qp-step` reaches the controller in octaves; unset, nothing.
#[test]
fn the_callers_max_step_reaches_the_controller_in_octaves() {
    let seen = record(
        ParamOverrides::default(),
        RateControlConfig::new(100_000),
        1,
    );
    assert_eq!(seen.configs[0].max_step_change, None);
    let mut rate = RateControlConfig::new(100_000);
    rate.max_step = Some(20);
    let octaves = record(ParamOverrides::default(), rate, 1).configs[0]
        .max_step_change
        .unwrap();
    // 20 qindex around the seed 120: about half an octave (`RateModel`).
    assert!((0.3..0.7).contains(&octaves), "{octaves}");
}

/// `mc_sad` and `zero_motion_sad` are one unit against one reference: the
/// best match is never worse than the zero vector, on a pan (where it is
/// much better) and on a still picture (where both are coding noise).
#[test]
fn the_motion_compensated_sad_never_exceeds_the_zero_vector_sad() {
    let still: fn(usize) -> Picture = |_| textured(0);
    for (content, panning) in [(moving as fn(usize) -> Picture, true), (still, false)] {
        let seen = record_of(
            ParamOverrides::default(),
            RateControlConfig::new(100_000),
            8,
            content,
        );
        let inter: Vec<_> = seen
            .frames
            .iter()
            .filter(|(kind, _)| *kind == FrameKind::Inter)
            .filter_map(|(_, c)| c.zero_motion_sad.zip(c.mc_sad))
            .collect();
        assert_ne!(inter.len(), 0, "inter pictures with both SADs");
        for &(zero, mc) in &inter {
            assert!(mc <= zero, "panning {panning}: mc {mc} > zero {zero}");
            if panning {
                assert!(mc < 0.5 * zero, "a pan is predicted: mc {mc}, zero {zero}");
            }
        }
    }
}

/// Each key says why it is one, and every picture how far the next
/// scheduled key is (period 10): a request restarts the schedule.
#[test]
fn keys_carry_their_cause_and_pictures_the_next_keys_distance() {
    let seen = record_requesting(
        ParamOverrides::default(),
        RateControlConfig::new(100_000),
        14,
        moving,
        Some(5),
    );
    let causes: Vec<_> = seen.keys.iter().filter_map(|k| k.0).collect();
    assert_eq!(causes, [KeyCause::First, KeyCause::Requested]);
    let distance = |frame: usize| seen.keys[frame].1;
    assert_eq!(distance(0), Some(10));
    assert_eq!(distance(3), Some(7));
    assert_eq!(distance(5), Some(10));
    assert_eq!(distance(13), Some(2));
    assert!(seen.keys.iter().all(|k| !k.2), "no input is held");
    // VP9's defaults measure it (the cadence inheritance reads it).
    assert!(
        seen.kept_mse.iter().all(Option::is_some),
        "{:?}",
        seen.kept_mse
    );
    for mse in seen.kept_mse.iter().flatten() {
        assert!(mse.is_finite() && *mse >= 0., "{mse}");
    }
}

/// A controller the caller installed takes later rate updates (whatever
/// `rate.controller` selects), and either entry refuses the same settings.
#[test]
fn an_installed_controller_takes_rate_updates_and_both_entries_validate() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let mut encoder = Encoder::<Vp9Backend>::new(config(ParamOverrides::default())).unwrap();
    let recorder = || Box::new(Recorder(Arc::clone(&seen)));
    let mut bad = RateControlConfig::new(0);
    assert!(encoder.set_rate_controller(recorder(), bad).is_err());
    bad = RateControlConfig::new(500_000);
    (bad.min_quantizer, bad.max_quantizer) = (Some(200), Some(100));
    assert!(encoder.set_rate_controller(recorder(), bad).is_err());
    encoder
        .set_rate_controller(recorder(), RateControlConfig::new(500_000))
        .unwrap();
    encoder.encode(&moving(0));
    encoder
        .set_rate_control(RateControlConfig::new(750_000))
        .unwrap();
    encoder.encode(&moving(1));
    assert_eq!(
        seen.lock().unwrap().configs.last().unwrap().target_bps,
        750_000
    );
    assert_eq!(
        seen.lock().unwrap().frames.len(),
        2,
        "the installed one coded both"
    );
    assert!(encoder.set_rate_control(bad).is_err());
    let mut no_buffer = RateControlConfig::new(500_000);
    no_buffer.buffer_ms = 0;
    assert!(encoder.set_rate_control(no_buffer).is_err());
    assert_eq!(
        seen.lock().unwrap().configs.last().unwrap().target_bps,
        750_000
    );
}

/// Past the codec's coarsest quantizer the engine's planning headroom
/// raises only lambda: a controller asking for the top of its range is told
/// the step actually coded (the coarsest native quantizer's), and later
/// pictures see that as their reference step.
#[test]
fn the_reported_step_is_the_one_coded_at_the_coarsest_quantizer() {
    let coarsest_native = {
        let mut rate = RateControlConfig::new(100_000);
        rate.max_quantizer = Some(255);
        record(ParamOverrides::default(), rate, 1).configs[0]
            .step_range
            .1
    };
    let seen = Arc::new(Mutex::new(Seen {
        coarsest: true,
        ..Seen::default()
    }));
    let mut encoder = Encoder::<Vp9Backend>::new(config(ParamOverrides::default())).unwrap();
    encoder
        .set_rate_controller(
            Box::new(Recorder(Arc::clone(&seen))),
            RateControlConfig::new(100_000),
        )
        .unwrap();
    for frame in 0..3 {
        encoder.encode(&moving(frame));
    }
    let seen = seen.lock().unwrap();
    assert!(seen.configs[0].step_range.1 > coarsest_native, "headroom");
    assert_eq!(seen.kept_steps, [coarsest_native; 3]);
    assert_eq!(&seen.reference_steps[1..], [Some(coarsest_native); 2]);
}

/// The encoder tells the controller its own cadence: a flat stream's base
/// pictures open each cadence period (VP9: 8), an L1T3 stream's are its T0
/// pictures; keys have no place. The L1T3 stream is a fixed one: under rate
/// control an adaptive stream layers only where its controller chooses it,
/// and this recorder chooses nothing.
#[test]
fn pictures_carry_the_encoders_cadence_place() {
    let cadence = |layers: u8| {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let mut params = ParamOverrides::default();
        params.set("layers.adaptive", 0.);
        let mut settings = layered_config(params, layers);
        settings.intra_period = 30;
        let mut encoder = Encoder::<Vp9Backend>::new(settings).unwrap();
        encoder
            .set_rate_controller(
                Box::new(Recorder(Arc::clone(&seen))),
                RateControlConfig::new(100_000),
            )
            .unwrap();
        for frame in 0..20 {
            encoder.encode(&moving(frame));
        }
        // The encoder holds the recorder: release it before reading.
        drop(encoder);
        Arc::try_unwrap(seen)
            .ok()
            .unwrap()
            .into_inner()
            .unwrap()
            .cadence
    };
    let flat = cadence(1);
    assert_eq!(flat[0].1, None, "a key");
    for (index, (_, place)) in flat.iter().enumerate().skip(9) {
        let place = place.expect("an inter picture of a cadence");
        assert_eq!(place.length, 8);
        assert_eq!(place.position as usize, index % 8, "{index}");
        let base = place.role == PictureRole::Base;
        assert_eq!(base, index % 8 == 0, "{index}");
    }
    // A fixed L1T3 stream's layered pictures take the 4-picture pattern's
    // place.
    let layered = cadence(3);
    let mut patterned = 0;
    for (index, &(temporal, place)) in layered.iter().enumerate().skip(1) {
        let place = place.expect("an inter picture of a cadence");
        let base = place.role == PictureRole::Base;
        if temporal > 0 {
            assert!(!base, "{index}");
        }
        if place.length == 4 {
            patterned += 1;
            assert_eq!(base, temporal == 0, "{index}");
        }
    }
    assert!(
        layered
            .iter()
            .any(|&(t, p)| t == 0 && p.is_some_and(|p| p.length == 4)),
        "T0 pictures of the pattern in {layered:?}"
    );
    assert!(patterned > 4, "{layered:?}");
}
