//! A key interval changed on a running encoder (`Encoder::set_key_interval`):
//! the call codes no key, the new interval counts from the last key for the
//! inputs given after the call, and rate control follows it. In every codec,
//! with temporal and spatial layers, untimed and by capture time.
//! `delayed_keys.rs` has the streams with a frame of delay.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nc_common::Picture;
use nc_encoder::{
    Codec, CodecBackend, ConfigError, Decision, EncodedFrame, Encoder, EncoderConfig, Feedback,
    FrameParams, FrameRate, FrameType, IntraRefresh, ParamOverrides, RateConfig, RateControl,
    RateControlConfig, Retry, StreamSignal,
};

use crate::delayed_repeats::{HEIGHT, WIDTH, frame, frame_of, mid_quantizer, picture_bytes};

const FPS: u32 = 5;
const NOMINAL_US: i64 = 200_000;
const INPUTS: usize = 90;
const FIRST_INTERVAL: u32 = 8;

/// Something a caller asks for before an input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Ask {
    Interval(u32),
    Key,
}

/// Longer and shorter intervals, not yet passed and long passed, with a request
/// alone, beside a change and just after one.
const ASKS: [(usize, Ask); 9] = [
    // The last key is 8: the next is 28, not 16.
    (12, Ask::Interval(20)),
    // 9 after the key at 28.
    (31, Ask::Interval(9)),
    (40, Ask::Interval(50)),
    // 13 after the key at 37: due at once, then every 6.
    (50, Ask::Interval(6)),
    // Still to moving: the short interval and a key at once are one key.
    (57, Ask::Interval(40)),
    (68, Ask::Interval(7)),
    (68, Ask::Key),
    (72, Ask::Key),
    // The interval in force changes nothing.
    (77, Ask::Interval(7)),
];

/// The inputs that are keys in a stream of `inputs` begun with `interval`, input
/// `i` captured at `place(i)` nominal intervals: the contract, from the last key.
pub(crate) fn expected_keys(
    inputs: usize,
    mut interval: u32,
    asks: &[(usize, Ask)],
    place: impl Fn(usize) -> usize,
) -> Vec<usize> {
    let mut keys = vec![0];
    for input in 1..inputs {
        let mut asked = false;
        for (_, ask) in asks.iter().filter(|(at, _)| *at == input) {
            match *ask {
                Ask::Interval(frames) => interval = frames,
                Ask::Key => asked = true,
            }
        }
        let since = place(input) - place(*keys.last().unwrap());
        if asked || since >= interval as usize {
            keys.push(input);
        }
    }
    keys
}

pub(crate) fn ask<B: CodecBackend>(encoder: &mut Encoder<B>, ask: Ask) {
    match ask {
        Ask::Interval(frames) => encoder.set_key_interval(frames).unwrap(),
        Ask::Key => encoder.request_keyframe(),
    }
}

fn config(codec: Codec, params: ParamOverrides) -> EncoderConfig {
    EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: FPS, den: 1 },
        quantizer: mid_quantizer(codec),
        intra_period: FIRST_INTERVAL,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal::default(),
        params,
    }
}

/// Code [`INPUTS`] inputs, `asks` made before theirs; input `i` captured at
/// `place(i)` nominal intervals when `timed`.
fn code<B: CodecBackend>(
    encoder: &mut Encoder<B>,
    asks: &[(usize, Ask)],
    timed: Option<fn(usize) -> usize>,
) -> Vec<EncodedFrame> {
    (0..INPUTS)
        .map(|input| {
            for &(_, wanted) in asks.iter().filter(|(at, _)| *at == input) {
                ask(encoder, wanted);
            }
            match timed {
                Some(place) => encoder.encode_at(&frame(input), place(input) as i64 * NOMINAL_US),
                None => encoder.encode(&frame(input)),
            }
        })
        .collect()
}

fn keys(coded: &[EncodedFrame]) -> Vec<usize> {
    let is_key = |frame: &&EncodedFrame| frame.metadata.frame_type == FrameType::Key;
    let input = |frame: &EncodedFrame| frame.metadata.input as usize;
    coded.iter().filter(is_key).map(input).collect()
}

/// Every codec's streams: flat, three temporal layers, and where the codec has
/// them two and three spatial layers.
fn every_structure(mut check: impl FnMut(Codec, &str, ParamOverrides)) {
    const CODECS: [Codec; 6] = [
        Codec::H264,
        Codec::Hevc,
        Codec::Vvc,
        Codec::Av1,
        Codec::Vp9,
        Codec::Av2,
    ];
    for codec in CODECS {
        let mut cases: Vec<(&str, &[(&str, f32)])> = vec![
            ("flat", &[("layers.count", 1.)]),
            ("L1T3", &[("layers.count", 3.), ("layers.adaptive", 0.)]),
        ];
        if matches!(codec, Codec::Av1 | Codec::Vp9) {
            cases.push(("L2T1", &[("spatial.layers", 2.)]));
            let decimated = [("spatial.layers", 2.), ("spatial.enhancement_interval", 2.)];
            cases.push(("L2T1, S1 halved", Box::leak(Box::new(decimated))));
            cases.push(("L3T1", &[("spatial.layers", 3.)]));
        }
        for (name, settings) in cases {
            let mut params = ParamOverrides::default();
            for &(parameter, value) in settings {
                params.set(parameter, value);
            }
            check(codec, name, params);
        }
    }
}

/// `$call` with `B` the backend of `$codec`.
macro_rules! with_backend {
    ($codec:expr, $B:ident => $call:expr) => {
        match $codec {
            Codec::H264 => {
                type $B = nc_h264::H264Backend;
                $call
            }
            Codec::Hevc => {
                type $B = nc_hevc::HevcBackend;
                $call
            }
            Codec::Vvc => {
                type $B = nc_vvc::VvcBackend;
                $call
            }
            Codec::Av1 => {
                type $B = nc_av1::Av1Backend;
                $call
            }
            Codec::Vp9 => {
                type $B = nc_vp9::Vp9Backend;
                $call
            }
            Codec::Av2 => {
                type $B = nc_av2::Av2Backend;
                $call
            }
        }
    };
}

/// Captures at uneven places, some skipped.
fn uneven(input: usize) -> usize {
    input + input / 3 + input / 7
}

#[test]
fn keys_follow_the_interval_in_force() {
    fn check<B: CodecBackend>(config: &EncoderConfig, rate: bool, case: &str) {
        for timed in [None, Some(uneven as fn(usize) -> usize)] {
            let mut encoder = Encoder::<B>::new(config.clone()).unwrap();
            if rate {
                let target = RateControlConfig::new(60_000);
                encoder.set_rate_control(target).unwrap();
            }
            let coded = code(&mut encoder, &ASKS, timed);
            let place = timed.unwrap_or(|input| input);
            let expected = expected_keys(INPUTS, FIRST_INTERVAL, &ASKS, place);
            assert_eq!(keys(&coded), expected, "{case}, timed {}", timed.is_some());
        }
    }
    // The contract itself, spelled out once.
    let untimed = expected_keys(INPUTS, FIRST_INTERVAL, &ASKS, |input| input);
    assert_eq!(untimed, [0, 8, 28, 37, 50, 56, 68, 72, 79, 86]);
    every_structure(|codec, structure, params| {
        for rate in [false, true] {
            let case = format!("{codec:?} {structure}, rate control {rate}");
            let config = config(codec, params.clone());
            with_backend!(codec, B => check::<B>(&config, rate, &case));
        }
    });
}

/// Nothing is coded otherwise until the first input whose key moves: the call
/// asks for no key, and at a fixed quantizer changes no other picture.
#[test]
fn the_call_codes_no_key() {
    fn check<B: CodecBackend>(config: &EncoderConfig, case: &str) {
        let coded = |asks: &[(usize, Ask)]| {
            code(&mut Encoder::<B>::new(config.clone()).unwrap(), asks, None)
        };
        let plain = coded(&[]);
        let changed = coded(&[(10, Ask::Interval(30))]);
        assert_eq!(keys(&changed)[..3], [0, 8, 38], "{case}");
        for (input, (a, b)) in plain.iter().zip(&changed).enumerate().take(16) {
            assert!(a.data == b.data, "{case}: input {input}");
        }
        // The interval in force, set again before every input.
        let same: Vec<_> = (0..INPUTS)
            .map(|input| (input, Ask::Interval(FIRST_INTERVAL)))
            .collect();
        let same = coded(&same);
        let equal = plain.iter().zip(&same).all(|(a, b)| a.data == b.data);
        assert!(equal, "{case}: the interval in force changed the stream");
    }
    every_structure(|codec, structure, params| {
        let case = format!("{codec:?} {structure}");
        with_backend!(codec, B => check::<B>(&config(codec, params), &case));
    });
}

#[test]
fn an_interval_that_cannot_be_kept_is_refused() {
    let config = config(Codec::H264, ParamOverrides::default());
    let mut encoder = Encoder::<nc_h264::H264Backend>::new(config).unwrap();
    assert!(matches!(
        encoder.set_key_interval(0),
        Err(ConfigError::IntraPeriod)
    ));
    let sweep = IntraRefresh { period: 10 };
    encoder.set_intra_refresh(Some(sweep)).unwrap();
    assert!(matches!(
        encoder.set_key_interval(20),
        Err(ConfigError::IntraRefresh(_))
    ));
    assert_eq!(encoder.config().intra_period, FIRST_INTERVAL);
    encoder.set_intra_refresh(None).unwrap();
    encoder.set_key_interval(20).unwrap();
    assert_eq!(encoder.config().intra_period, 20);
}

/// At a fixed quantizer, a key of the codecs that derive its quantizer from the
/// interval is that of a stream created with the new one; a caller's own offset stays.
#[test]
fn a_fixed_quantizer_key_follows_the_interval() {
    fn check<B: CodecBackend>(codec: Codec, offset: Option<i32>) {
        const LONG: u32 = 80;
        const ASKED: usize = 5;
        let asked_key = |created: u32, change: Option<u32>| {
            let mut config = config(codec, ParamOverrides::default());
            config.intra_period = created;
            config.key_qp_offset = offset;
            let mut encoder = Encoder::<B>::new(config).unwrap();
            let mut asks = vec![(ASKED, Ask::Key)];
            asks.extend(change.map(|frames| (3, Ask::Interval(frames))));
            // The picture, as the headers may name the interval.
            for input in 0..=ASKED {
                for &(_, wanted) in asks.iter().filter(|(at, _)| *at == input) {
                    ask(&mut encoder, wanted);
                }
                encoder.encode(&frame(input));
            }
            picture_bytes(encoder.reconstruction())
        };
        let (short, long) = (asked_key(8, None), asked_key(LONG, None));
        assert_eq!(short != long, offset.is_none(), "{codec:?}: nothing to see");
        assert!(asked_key(8, Some(LONG)) == long, "{codec:?}");
        assert!(asked_key(LONG, Some(8)) == short, "{codec:?}");
    }
    for offset in [None, Some(4)] {
        check::<nc_hevc::HevcBackend>(Codec::Hevc, offset);
        check::<nc_vvc::VvcBackend>(Codec::Vvc, offset);
    }
}

/// A new stream size keeps the interval in force and the schedule.
#[test]
fn a_new_size_keeps_the_interval() {
    fn check<B: CodecBackend>(codec: Codec, layers: f32) {
        let mut params = ParamOverrides::default();
        params.set("spatial.layers", layers);
        let mut encoder = Encoder::<B>::new(config(codec, params)).unwrap();
        encoder
            .set_rate_control(RateControlConfig::new(60_000))
            .unwrap();
        let mut coded = Vec::new();
        for input in 0..60 {
            if input == 10 {
                encoder.set_key_interval(17).unwrap();
            }
            if input == 20 {
                encoder.set_resolution(WIDTH / 2, HEIGHT / 2).unwrap();
            }
            let size = encoder.input_size();
            coded.push(encoder.encode(&frame_of(input, size)));
        }
        assert_eq!(keys(&coded), [0, 8, 20, 37, 54], "{codec:?} {layers}");
    }
    check::<nc_h264::H264Backend>(Codec::H264, 1.);
    check::<nc_av1::Av1Backend>(Codec::Av1, 1.);
    check::<nc_av1::Av1Backend>(Codec::Av1, 2.);
}

/// What a controller hears: the interval configured, and each picture's distance
/// to the next key.
#[derive(Debug, Default)]
struct Heard {
    intervals: Vec<Option<u32>>,
    to_key: Vec<Option<u32>>,
}

struct Listening(Arc<Mutex<Heard>>);

impl RateControl for Listening {
    fn configure(&mut self, config: &RateConfig) {
        self.0.lock().unwrap().intervals.push(config.key_period);
    }

    fn advance(&mut self, _: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        const STEP: f64 = 16.;
        self.0.lock().unwrap().to_key.push(frame.frames_to_next_key);
        Decision::code(STEP)
    }

    fn feedback(&mut self, _: Feedback<'_>) -> Option<Retry> {
        None
    }
}

#[test]
fn a_controller_hears_the_schedule_the_encoder_keeps() {
    let heard = Arc::new(Mutex::new(Heard::default()));
    let mut params = ParamOverrides::default().coding_every_frame();
    params.set("layers.count", 1.);
    let mut encoder = Encoder::<nc_h264::H264Backend>::new(config(Codec::H264, params)).unwrap();
    encoder
        .set_rate_controller(
            Box::new(Listening(Arc::clone(&heard))),
            RateControlConfig::new(100_000),
        )
        .unwrap();
    let keys = keys(&code(&mut encoder, &ASKS, None));
    let heard = heard.lock().unwrap();
    let intervals: Vec<_> = heard.intervals.iter().flatten().copied().collect();
    assert_eq!(intervals, [8, 20, 9, 50, 6, 40, 7]);
    assert_eq!(heard.to_key.len(), INPUTS);
    // Told right for every picture whose next key no later call moved.
    let calls: Vec<usize> = ASKS.iter().map(|&(at, _)| at).collect();
    let mut checked = 0;
    for (input, told) in heard.to_key.iter().enumerate() {
        let Some(&next) = keys.iter().find(|&&key| key > input) else {
            continue;
        };
        if !calls.iter().any(|&at| (input + 1..=next).contains(&at)) {
            assert_eq!(*told, Some((next - input) as u32), "input {input}");
            checked += 1;
        }
    }
    assert!(checked >= INPUTS / 3, "{checked}");
}

/// The channel's buffer at the target rate.
struct Channel {
    bits_per_input: f64,
    queued: f64,
    most: f64,
}

/// How a CBR stream of `inputs` at `fps` keeps its rate: the most its buffer
/// held in buffers of one second, and the rate of each half over the target.
fn kept_rate<B: CodecBackend>(
    codec: Codec,
    fps: u32,
    interval: u32,
    asks: &[(usize, Ask)],
    source: &[Picture],
) -> (f64, [f64; 2]) {
    /// Bits a sample at 30 pictures a second, more at fewer.
    const BITS_PER_SAMPLE: f64 = 0.15;
    let per_input = BITS_PER_SAMPLE * (WIDTH * HEIGHT) as f64 * (30. / f64::from(fps)).sqrt();
    let target = per_input * f64::from(fps);
    let mut config = config(codec, ParamOverrides::default());
    config.frame_rate = FrameRate { num: fps, den: 1 };
    config.intra_period = interval;
    let mut encoder = Encoder::<B>::new(config).unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(target.round() as u64))
        .unwrap();
    let mut channel = Channel {
        bits_per_input: per_input,
        queued: 0.,
        most: 0.,
    };
    let mut halves = [0.; 2];
    for (input, picture) in source.iter().enumerate() {
        for &(_, wanted) in asks.iter().filter(|(at, _)| *at == input) {
            ask(&mut encoder, wanted);
        }
        let bits = 8. * encoder.encode(picture).data.len() as f64;
        channel.queued = f64::max(channel.queued - channel.bits_per_input, 0.) + bits;
        channel.most = channel.most.max(channel.queued);
        halves[2 * input / source.len()] += bits;
    }
    let half = per_input * source.len() as f64 / 2.;
    (channel.most / target, halves.map(|bits| bits / half))
}

/// The target and the buffer hold across changes of the interval, at 5 and at
/// 30 pictures a second, as they do in the streams of either interval alone.
#[test]
fn the_target_and_the_buffer_hold_across_a_change() {
    fn check<B: CodecBackend>(codec: Codec) {
        /// The controller's own bound (`rate.recode_overflow`).
        const MOST_BUFFERS: f64 = 1.15;
        const MOST_RATE: f64 = 1.03;
        for fps in [5, 30] {
            let (short, long) = (fps, 10 * fps);
            let source: Vec<Picture> = (0..40 * fps as usize).map(frame).collect();
            let half = source.len() / 2;
            // Into the repayment of a key just coded, and long after one.
            let near = half + fps as usize / 2;
            let far = half - 2;
            let mut changes = vec![(short, vec![]), (long, vec![])];
            for at in [near, far] {
                changes.push((short, vec![(at, Ask::Interval(long))]));
                changes.push((long, vec![(at, Ask::Interval(short))]));
            }
            // Still and moving by turns.
            changes.push((
                long,
                (1..8)
                    .flat_map(|turn| {
                        let at = turn * source.len() / 8 + turn;
                        let moving = turn % 2 == 1;
                        let interval = Ask::Interval(if moving { short } else { long });
                        let key = moving.then_some((at, Ask::Key));
                        [Some((at, interval)), key]
                    })
                    .flatten()
                    .collect(),
            ));
            for (interval, asks) in changes {
                let (most, rates) = kept_rate::<B>(codec, fps, interval, &asks, &source);
                let case = format!("{codec:?}, {fps} fps, {interval} then {asks:?}");
                println!("{case}: {most:.3} buffers, rates {rates:.3?}");
                assert!(most <= MOST_BUFFERS, "{case}: {most} buffers");
                assert!(rates.iter().all(|&r| r <= MOST_RATE), "{case}: {rates:?}");
            }
        }
    }
    check::<nc_h264::H264Backend>(Codec::H264);
    check::<nc_hevc::HevcBackend>(Codec::Hevc);
    check::<nc_vvc::VvcBackend>(Codec::Vvc);
    check::<nc_av1::Av1Backend>(Codec::Av1);
    check::<nc_vp9::Vp9Backend>(Codec::Vp9);
    check::<nc_av2::Av2Backend>(Codec::Av2);
}
