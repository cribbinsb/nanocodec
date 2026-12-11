//! Periodic keys arrive on time (`nc-encoder` `key_clock.rs`): the key
//! schedule counts every input, coded, held (`hold.rs`) or dropped by rate
//! control, so an input that is not coded never moves a later key; the input
//! at a key deadline is coded as the key even when frame hold would omit it
//! or rate control would drop it. A requested key restarts the schedule.
//! Single-layer and spatial streams keep the same schedule, untimed (one
//! input per nominal interval) and timestamped.
#![allow(
    clippy::disallowed_methods,
    reason = "synthetic test inputs and checks: never an encoder decision"
)]
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, EncodedFrame, Encoder, EncoderConfig, FrameRate, FrameType,
    ParamOverrides, RateControlConfig, StreamSignal, TimingSignal,
};

const WIDTH: usize = 128;
const HEIGHT: usize = 64;
const FPS: u32 = 30;
const FRAME_US: i64 = 33_333;

/// Source picture `shift`: a texture moved `2 shift` samples to the right.
fn picture(shift: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let moved = x + 2 * shift;
                *v = (100.
                    + 60. * (moved as f64 * 0.3 + y as f64 * 0.2).sin()
                    + ((moved * 37 + y * 91) % 23) as f64) as u8;
            }
        }
    }
    picture
}

/// Noise picture `seed`: every sample changes, so a starved rate controller
/// drops inter frames.
fn noise(seed: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    let mut state = 0x9e37_79b9_u32 ^ (seed as u32).wrapping_mul(0x85eb_ca6b);
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for v in view.row_mut(y) {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *v = (state >> 24) as u8;
            }
        }
    }
    picture
}

fn config(codec: Codec, intra_period: u32, params: ParamOverrides) -> EncoderConfig {
    EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: FPS, den: 1 },
        quantizer: match codec {
            Codec::Av1 | Codec::Vp9 | Codec::Av2 => 140,
            Codec::Vvc => 34,
            _ => 30,
        },
        intra_period,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal {
            timing: TimingSignal::Variable,
            ..StreamSignal::default()
        },
        params,
    }
}

/// Encode input `index`, at its nominal capture time when `timed`.
fn encode_input<B: CodecBackend>(
    encoder: &mut Encoder<B>,
    source: &Picture,
    index: usize,
    timed: bool,
) -> EncodedFrame {
    if timed {
        encoder.encode_at(source, index as i64 * FRAME_US)
    } else {
        encoder.encode(source)
    }
}

/// The inputs coded as keys, and how many inputs were omitted (held or
/// dropped).
#[derive(Debug, Default)]
struct Outcome {
    keys: Vec<usize>,
    omitted: usize,
    dropped: usize,
}

impl Outcome {
    fn record(&mut self, index: usize, frame: &EncodedFrame) {
        let meta = &frame.metadata;
        if meta.held || meta.dropped {
            assert!(frame.data.is_empty(), "input {index}: omitted with data");
            self.omitted += 1;
            self.dropped += usize::from(meta.dropped);
        } else if meta.frame_type == FrameType::Key {
            self.keys.push(index);
        }
    }
}

/// Period 8, a key requested at input 4, the picture still from input 4 to
/// 19, then motion again.
const FORCED_PERIOD: u32 = 8;
const REQUESTED: usize = 4;
const STILL_UNTIL: usize = 19;
const FORCED_INPUTS: usize = 30;

fn forced_then_still<B: CodecBackend>(
    codec: Codec,
    timed: bool,
    code_skip: bool,
    spatial: bool,
) -> Outcome {
    let mut params = ParamOverrides::default();
    params.set("hold.code_skip", if code_skip { 1. } else { 0. });
    if spatial {
        params.set("spatial.layers", 2.);
    }
    let mut encoder = Encoder::<B>::new(config(codec, FORCED_PERIOD, params)).unwrap();
    let mut keys = Outcome::default();
    for index in 0..FORCED_INPUTS {
        if index == REQUESTED {
            encoder.request_keyframe();
        }
        let shift = if (REQUESTED..=STILL_UNTIL).contains(&index) {
            REQUESTED
        } else {
            index
        };
        let frame = encode_input(&mut encoder, &picture(shift), index, timed);
        keys.record(index, &frame);
    }
    keys
}

/// The reviewer's case: the key due 8 inputs after the requested one is
/// coded on time although its input repeats the picture, and the next one
/// 8 inputs later; frame hold omits inputs in between (or, with
/// `hold.code_skip`, codes them as repeats).
/// Spatial streams code no repeat frames: they hold in both modes.
#[test]
fn vp9_keys_after_a_request_arrive_on_time_through_a_still_scene() {
    let mut late = Vec::new();
    for spatial in [false, true] {
        for timed in [false, true] {
            for code_skip in [false, true] {
                let keys =
                    forced_then_still::<nc_vp9::Vp9Backend>(Codec::Vp9, timed, code_skip, spatial);
                let case = format!("spatial {spatial} timed {timed} code_skip {code_skip}");
                assert_eq!(keys.omitted > 0, spatial || !code_skip, "{case}: {keys:?}");
                if keys.keys != [0, 4, 12, 20, 28] {
                    late.push(format!("{case}: {:?}", keys.keys));
                }
            }
        }
    }
    assert!(late.is_empty(), "keys off schedule: {late:#?}");
}

/// A starved CBR stream with frame drop on, flat (one temporal layer): rate
/// control drops inter frames, and each periodic key still falls on the
/// input at its deadline (a dropped input counts as elapsed time).
#[test]
fn dropped_frames_do_not_move_keys() {
    const PERIOD: u32 = 6;
    const INPUTS: usize = 40;
    // A stream that must drop: at 3 kbit/s the controller fits every inter
    // picture under the 100-bit drain without dropping (planned 8x into
    // lambda headroom, 96-bit pictures), and this test's subject is that
    // drops do not move keys.
    const STARVED_BPS: u64 = 2_000;
    for timed in [false, true] {
        let params = ParamOverrides::default().coding_every_frame();
        let mut encoder =
            Encoder::<nc_h264::H264Backend>::new(config(Codec::H264, PERIOD, params)).unwrap();
        let mut rate = RateControlConfig::new(STARVED_BPS);
        rate.frame_drop = true;
        encoder.set_rate_control(rate).unwrap();
        let mut keys = Outcome::default();
        for index in 0..INPUTS {
            let frame = encode_input(&mut encoder, &noise(index), index, timed);
            keys.record(index, &frame);
        }
        let due: Vec<usize> = (0..INPUTS).step_by(PERIOD as usize).collect();
        assert!(keys.dropped > 0, "timed {timed}: nothing dropped {keys:?}");
        assert_eq!(keys.keys, due, "timed {timed}: {keys:?}");
    }
}

/// An ordinary stream, every input coded and none dropped, across a frame
/// rate change: its keys stay where they were before inputs were counted
/// (pinned from main f349380b4).
#[test]
fn a_frame_rate_change_keeps_ordinary_keys() {
    const PERIOD: u32 = 10;
    const INPUTS: usize = 45;
    const CHANGE_AT: usize = 15;
    const NEW_FPS: u32 = 15;
    for timed in [false, true] {
        let params = ParamOverrides::default().coding_every_frame();
        let mut encoder =
            Encoder::<nc_h264::H264Backend>::new(config(Codec::H264, PERIOD, params)).unwrap();
        let mut keys = Outcome::default();
        let mut time_us = 0;
        for index in 0..INPUTS {
            if index == CHANGE_AT {
                encoder
                    .set_frame_rate(FrameRate {
                        num: NEW_FPS,
                        den: 1,
                    })
                    .unwrap();
            }
            let source = picture(index);
            let frame = if timed {
                encoder.encode_at(&source, time_us)
            } else {
                encoder.encode(&source)
            };
            let fps = if index >= CHANGE_AT { NEW_FPS } else { FPS };
            time_us += 1_000_000 / i64::from(fps);
            keys.record(index, &frame);
        }
        assert_eq!(keys.omitted, 0, "timed {timed}");
        let expected: &[usize] = if timed { PINNED_TIMED } else { PINNED_UNTIMED };
        assert_eq!(keys.keys, expected, "timed {timed}: {keys:?}");
    }
}

/// Main's keys for [`a_frame_rate_change_keeps_ordinary_keys`]. Timestamped
/// inputs are measured in nominal intervals of the rate in force, so once the
/// rate halves the time already passed counts half as many intervals: the
/// keys after the change come sooner (unchanged behaviour, pinned).
const PINNED_UNTIMED: &[usize] = &[0, 10, 20, 30, 40];
const PINNED_TIMED: &[usize] = &[0, 10, 18, 28, 38];

/// A camera captured at half the nominal rate, with three inputs given
/// without a capture time: those are placed a nominal interval after the
/// previous capture, on the same clock, and add no key (the reviewer's
/// sequence; the ordinal of an untimed input once re-keyed each of them).
#[test]
fn inputs_without_a_timestamp_in_a_timestamped_stream_add_no_key() {
    const PERIOD: u32 = 30;
    const INPUTS: usize = 40;
    const UNTIMED: [usize; 3] = [20, 22, 24];
    let params = ParamOverrides::default().coding_every_frame();
    let mut encoder =
        Encoder::<nc_vp9::Vp9Backend>::new(config(Codec::Vp9, PERIOD, params)).unwrap();
    let mut outcome = Outcome::default();
    for index in 0..INPUTS {
        let source = picture(index);
        let frame = if UNTIMED.contains(&index) {
            encoder.encode(&source)
        } else {
            encoder.encode_at(&source, 2 * index as i64 * FRAME_US)
        };
        outcome.record(index, &frame);
    }
    assert_eq!(outcome.keys, [0, 15, 30], "{outcome:?}");
}

/// Captured at twice the nominal rate, inputs 55-57 given without a capture
/// time: 57 reaches the deadline on its estimated time and is the key; the
/// real capture times after it are earlier than that estimate, and the
/// deadline it served gives no second key (the reviewer's sequence).
#[test]
fn a_deadline_reached_on_estimated_time_keys_once() {
    const PERIOD: u32 = 30;
    const INPUTS: usize = 70;
    const UNTIMED: [usize; 3] = [55, 56, 57];
    const CAPTURE_US: i64 = 16_667;
    let params = ParamOverrides::default().coding_every_frame();
    let mut encoder =
        Encoder::<nc_vp9::Vp9Backend>::new(config(Codec::Vp9, PERIOD, params)).unwrap();
    let mut outcome = Outcome::default();
    for index in 0..INPUTS {
        let source = picture(index);
        let frame = if UNTIMED.contains(&index) {
            encoder.encode(&source)
        } else {
            encoder.encode_at(&source, index as i64 * CAPTURE_US)
        };
        outcome.record(index, &frame);
    }
    let around = outcome
        .keys
        .iter()
        .filter(|k| (55..=60).contains(*k))
        .count();
    assert_eq!(around, 1, "{outcome:?}");
    assert_eq!(outcome.keys.len(), 2, "{outcome:?}");
}
