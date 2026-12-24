//! Strict CBR in streams with a frame of delay (`structure.delay_frames`), H.264, HEVC,
//! VVC, AV1, AV2 and VP9, replayed as a channel sees them: every packet leaves when the
//! encoder returns it, so two may leave together, and the buffer drains by the
//! time between arrivals. Short streams dense with requested keys and repeats, in pairs and
//! with a new pattern at every mini-GOP, with even and uneven capture times, alone and beside loss reports, intra refresh, new
//! sizes and spatial layers: the buffer never overruns but by a picture already at
//! the coarsest quantizer, which nothing can make smaller (a key there overruns
//! in a stream without delay too; a picture held after it adds nothing), and a decoder shows what was coded.
use nc_common::{RawFrame, SplitMix64};
use nc_encoder::{
    Codec, CodecBackend, EncodedFrame, Encoder, FrameType, RateControlConfig, SentUnits,
};

use crate::delayed_features::recovery_count;
use crate::delayed_layers::vp9_layers;
use crate::delayed_repeats::{HEIGHT, WIDTH, decoded, frame_of, picture_bytes};
use crate::delayed_switching::config;

const INPUTS: usize = 90;
/// One input in this many repeats the one before it.
const REPEAT_ONE_IN: u64 = 9;
/// Frames of the test picture's motion from one source picture to the next:
/// fast, so that pictures are costly beside the buffer.
const SPEED: usize = 3;
/// One input in this many asks for a key.
const KEY_ONE_IN: u64 = 11;
const TARGETS_BPS: [u64; 2] = [60_000, 90_000];
const SEEDS: u64 = 16;
/// As many beside another feature.
const SEEDS_BESIDE: u64 = 5;
/// One input in this many is lost, or changes the size, where the case says so.
const EVENT_ONE_IN: u64 = 13;
/// The nominal interval at 30 frames per second, microseconds.
const INTERVAL_US: u64 = 33_333;
const MICROS_PER_SECOND: f64 = 1e6;
/// The buffer: one second, less than the bits a rounded count may be out by.
const BUFFER_MS: u32 = 1000;
const ROUNDING_BITS: f64 = 1.;
/// The most a picture at the coarsest quantizer may fill the buffer to; the most seen
/// is 1.06.
const MOST_FULL: f64 = 1.1;

/// What the stream does besides.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Beside {
    Nothing,
    /// A long-term reference, and losses reported.
    Losses,
    /// A sweep of ten frames.
    Refresh,
    /// Changes between the whole size and half.
    Resizes,
    /// Two spatial layers.
    Layers,
}

#[derive(Debug, Clone, Copy)]
struct Case {
    codec: Codec,
    target_bps: u64,
    seed: u64,
    /// A new pattern at every mini-GOP; else pairs.
    switching: bool,
    /// Capture times from a fifth to nearly twice the nominal interval apart.
    uneven: bool,
    beside: Beside,
}

impl Case {
    fn encoder<B: CodecBackend>(self) -> Encoder<B> {
        let mut config = config(self.codec, if self.switching { 3 } else { 1 }, true);
        if self.switching {
            let params = &mut config.params;
            params.set("rate.structure_explore_seed", (self.seed + 1) as f32);
            params.set("rate.structure_explore_stay", 0.2);
            params.set("rate.structure_explore_flat", 0.2);
        }
        match self.beside {
            Beside::Nothing | Beside::Resizes => {}
            Beside::Losses => config.params.set("ltr.interval", 7.),
            Beside::Refresh => config.params.set("refresh.period", 10.),
            Beside::Layers => config.params.set("spatial.layers", 2.),
        }
        let mut encoder = Encoder::<B>::new_delayed(config).unwrap();
        let mut rate = RateControlConfig::new(self.target_bps);
        rate.strict_buffer = true;
        rate.buffer_ms = BUFFER_MS;
        encoder.set_rate_control(rate).unwrap();
        encoder
    }

    fn coarsest(self) -> u32 {
        match self.codec {
            Codec::Av1 | Codec::Vp9 | Codec::Av2 => 255,
            Codec::Vvc => 63,
            _ => 51,
        }
    }
}

/// What left, in coding order, and the channel it left on.
#[derive(Default)]
struct Sent {
    pictures: Vec<(EncodedFrame, Vec<u8>)>,
    /// What a transport sends, in a stream with spatial layers.
    units: Option<SentUnits>,
    unit_bytes: Vec<Vec<u8>>,
    queued: f64,
}

impl Sent {
    fn take<B: CodecBackend>(&mut self, case: Case, encoder: &Encoder<B>, frame: EncodedFrame) {
        self.queued += 8. * frame.data.len() as f64;
        let buffer = case.target_bps as f64 * f64::from(BUFFER_MS) / 1000.;
        let quantizers: Vec<u32> = match &frame.layers[..] {
            [] => vec![frame.metadata.quantizer],
            layers => layers.iter().map(|layer| layer.quantizer).collect(),
        };
        let coarsest = quantizers.iter().all(|&q| q == case.coarsest());
        assert!(
            frame.metadata.held || self.queued <= buffer + ROUNDING_BITS || coarsest,
            "{case:?}: input {}, {} of {buffer} bits at quantizers {quantizers:?}",
            frame.metadata.input,
            self.queued,
        );
        assert!(
            self.queued <= buffer * MOST_FULL,
            "{case:?}: input {}, {} of {buffer} bits",
            frame.metadata.input,
            self.queued,
        );
        let top = frame.layers.last();
        let top = top.and_then(|layer| encoder.layer_reconstruction(layer.spatial_id));
        let recon = picture_bytes(top.unwrap_or_else(|| encoder.reconstruction()));
        if let Some(units) = self.units.as_mut() {
            let sent = units.push(frame.clone());
            self.unit_bytes
                .extend(sent.iter().map(|unit| match case.codec {
                    Codec::Vp9 => vp9_layers(unit, 1),
                    _ => unit.data.clone(),
                }));
        }
        self.pictures.push((frame, recon));
    }
}

/// The receiver's reports: it says at each input that it has every picture coded since the
/// last one, or, sometimes, that it lost the one the next would predict from.
#[derive(Default)]
struct Reports {
    /// The pictures reported on.
    reported: usize,
    /// The picture said to be lost, until the next one is coded.
    lost: Option<u64>,
    /// Losses repaired, and those without a key.
    repairs: usize,
    recoveries: usize,
}

impl Reports {
    fn send<B: CodecBackend>(&mut self, encoder: &mut Encoder<B>, sent: &Sent, loss: bool) {
        let new = sent.pictures[self.reported..]
            .iter()
            .map(|(frame, _)| frame);
        let new = new.filter(|frame| frame.metadata.codes_picture());
        let new: Vec<u64> = new.map(|frame| frame.metadata.index).collect();
        self.reported = sent.pictures.len();
        let lost = new.iter().copied().max().filter(|_| loss);
        for index in new.into_iter().filter(|&index| Some(index) != lost) {
            encoder.acknowledge(index);
        }
        if let Some(lost) = lost {
            encoder.report_loss(lost);
            self.lost = Some(lost);
        }
    }

    /// The first picture coded after a loss is a key or predicts from before it.
    fn check(&mut self, case: Case, frame: &EncodedFrame) {
        let coded = &frame.metadata;
        if !coded.codes_picture() {
            return;
        }
        if let Some(lost) = self.lost.take() {
            assert!(
                coded.frame_type == FrameType::Key || coded.references.iter().all(|r| r < lost),
                "{case:?}: {} needs {lost}, lost",
                coded.index
            );
            self.repairs += 1;
            self.recoveries += usize::from(coded.frame_type != FrameType::Key);
        }
    }
}

/// Codes `case` and checks the buffer and the pictures: the stream, in coding order, and
/// the losses repaired without a key.
fn check<B: CodecBackend>(case: Case) -> (Vec<Vec<u8>>, usize) {
    let mut encoder = case.encoder::<B>();
    let mut events = SplitMix64::new(case.seed);
    let mut sent = Sent {
        units: (case.beside == Beside::Layers).then(|| SentUnits::new(&encoder)),
        ..Sent::default()
    };
    let mut captured_us = 0;
    let mut source = 0;
    let (mut size, mut resizes) = ((WIDTH, HEIGHT), 0);
    let mut reports = Reports::default();
    for input in 0..INPUTS {
        let passed = match (input, case.uneven) {
            (0, _) => 0,
            (_, false) => INTERVAL_US,
            (_, true) => INTERVAL_US / 5 + events.next_u64() % (INTERVAL_US * 8 / 5),
        };
        captured_us += passed as i64;
        let drained = passed as f64 / MICROS_PER_SECOND * case.target_bps as f64;
        sent.queued = f64::max(sent.queued - drained, 0.);
        if events.next_u64().is_multiple_of(KEY_ONE_IN) {
            encoder.request_keyframe();
        }
        if matches!(case.beside, Beside::Losses | Beside::Resizes) && input > 0 {
            let event = events.next_u64().is_multiple_of(EVENT_ONE_IN);
            if case.beside == Beside::Losses {
                reports.send(&mut encoder, &sent, event);
            } else if event {
                let whole = size == (WIDTH, HEIGHT);
                size = if whole {
                    (WIDTH / 2, HEIGHT / 2)
                } else {
                    (WIDTH, HEIGHT)
                };
                encoder.set_resolution(size.0, size.1).unwrap();
                resizes += 1;
            }
        }
        source += usize::from(!events.next_u64().is_multiple_of(REPEAT_ONE_IN));
        let picture = frame_of(source * SPEED, size);
        let raw = RawFrame::from_picture(&picture);
        let first = encoder.encode_delayed(&raw, Some(captured_us)).unwrap();
        if let Some(first) = first {
            reports.check(case, &first);
            sent.take(case, &encoder, first);
        }
        while let Some(waited) = encoder.encode_waiting() {
            reports.check(case, &waited);
            sent.take(case, &encoder, waited);
        }
    }
    if let Some(last) = encoder.finish_delayed() {
        sent.take(case, &encoder, last);
    }
    let expected = [Beside::Resizes, Beside::Losses].map(|beside| beside == case.beside);
    let happened = [resizes, reports.repairs];
    assert_eq!(happened.map(|n| n > 0), expected, "{case:?}: {happened:?}");
    let mut pictures = sent.pictures;
    assert_eq!(pictures.len(), INPUTS, "{case:?}");
    let shown = match (case.beside, case.codec) {
        (Beside::Layers, Codec::Av1) => {
            let mut decoder = nc_av1::Decoder::new();
            let decode = |unit: &Vec<u8>| picture_bytes(&decoder.decode(unit).unwrap());
            sent.unit_bytes.iter().map(decode).collect()
        }
        (Beside::Layers, _) => {
            let mut decoder = nc_vp9::Decoder::new();
            let decode = |unit: &Vec<u8>| picture_bytes(&decoder.decode(unit).unwrap());
            sent.unit_bytes.iter().map(decode).collect()
        }
        _ => decoded(case.codec, pictures.iter().map(|(f, _)| &f.data[..])),
    };
    let stream: Vec<Vec<u8>> = pictures.iter().map(|(f, _)| f.data.clone()).collect();
    pictures.retain(|(frame, _)| !frame.metadata.held);
    pictures.sort_by_key(|(frame, _)| frame.metadata.input);
    assert!(shown.iter().eq(pictures.iter().map(|(_, r)| r)), "{case:?}");
    (stream, reports.recoveries)
}

/// Intra refresh was at work in `case`, coded as `stream`: it is another stream than
/// without, and where the codec has a message for it, sweeps were promised.
fn check_swept<B: CodecBackend>(case: Case, stream: &[Vec<u8>]) {
    let beside = Beside::Nothing;
    assert!(check::<B>(Case { beside, ..case }).0 != stream, "{case:?}");
    if matches!(case.codec, Codec::H264 | Codec::Hevc) {
        let promises = stream
            .iter()
            .filter_map(|unit| recovery_count(case.codec, unit));
        assert!(promises.count() > 0, "{case:?}: no sweep");
    }
}

fn sweep<B: CodecBackend>(codec: Codec, beside: Beside, seeds: u64) {
    let mut recoveries = 0;
    for seed in 0..seeds {
        for target_bps in TARGETS_BPS {
            for (switching, uneven) in [(false, false), (false, true), (true, false), (true, true)]
            {
                let case = Case {
                    codec,
                    target_bps,
                    seed,
                    switching,
                    uneven,
                    beside,
                };
                let (stream, recovered) = check::<B>(case);
                recoveries += recovered;
                if beside == Beside::Refresh {
                    check_swept::<B>(case, &stream);
                }
            }
        }
    }
    let expected = beside == Beside::Losses;
    assert_eq!(
        recoveries > 0,
        expected,
        "{codec:?}: {recoveries} without a key"
    );
}

#[test]
fn h264_never_overruns_the_buffer() {
    sweep::<nc_h264::H264Backend>(Codec::H264, Beside::Nothing, SEEDS);
}

#[test]
fn hevc_never_overruns_the_buffer() {
    sweep::<nc_hevc::HevcBackend>(Codec::Hevc, Beside::Nothing, SEEDS);
}

#[test]
fn vvc_never_overruns_the_buffer() {
    sweep::<nc_vvc::VvcBackend>(Codec::Vvc, Beside::Nothing, SEEDS);
}

#[test]
fn av1_never_overruns_the_buffer() {
    sweep::<nc_av1::Av1Backend>(Codec::Av1, Beside::Nothing, SEEDS);
}

#[test]
fn vp9_never_overruns_the_buffer() {
    sweep::<nc_vp9::Vp9Backend>(Codec::Vp9, Beside::Nothing, SEEDS);
}

#[test]
fn av2_never_overruns_the_buffer() {
    sweep::<nc_av2::Av2Backend>(Codec::Av2, Beside::Nothing, SEEDS);
}

#[test]
fn losses_never_overrun_the_buffer() {
    sweep::<nc_h264::H264Backend>(Codec::H264, Beside::Losses, SEEDS_BESIDE);
    sweep::<nc_hevc::HevcBackend>(Codec::Hevc, Beside::Losses, SEEDS_BESIDE);
    sweep::<nc_vvc::VvcBackend>(Codec::Vvc, Beside::Losses, SEEDS_BESIDE);
    sweep::<nc_av1::Av1Backend>(Codec::Av1, Beside::Losses, SEEDS_BESIDE);
    sweep::<nc_vp9::Vp9Backend>(Codec::Vp9, Beside::Losses, SEEDS_BESIDE);
    sweep::<nc_av2::Av2Backend>(Codec::Av2, Beside::Losses, SEEDS_BESIDE);
}

#[test]
fn intra_refresh_never_overrun_the_buffer() {
    sweep::<nc_h264::H264Backend>(Codec::H264, Beside::Refresh, SEEDS_BESIDE);
    sweep::<nc_hevc::HevcBackend>(Codec::Hevc, Beside::Refresh, SEEDS_BESIDE);
    sweep::<nc_vvc::VvcBackend>(Codec::Vvc, Beside::Refresh, SEEDS_BESIDE);
    sweep::<nc_av1::Av1Backend>(Codec::Av1, Beside::Refresh, SEEDS_BESIDE);
}

#[test]
fn new_sizes_never_overrun_the_buffer() {
    sweep::<nc_h264::H264Backend>(Codec::H264, Beside::Resizes, SEEDS_BESIDE);
    sweep::<nc_hevc::HevcBackend>(Codec::Hevc, Beside::Resizes, SEEDS_BESIDE);
    sweep::<nc_vvc::VvcBackend>(Codec::Vvc, Beside::Resizes, SEEDS_BESIDE);
    sweep::<nc_av1::Av1Backend>(Codec::Av1, Beside::Resizes, SEEDS_BESIDE);
    sweep::<nc_vp9::Vp9Backend>(Codec::Vp9, Beside::Resizes, SEEDS_BESIDE);
    sweep::<nc_av2::Av2Backend>(Codec::Av2, Beside::Resizes, SEEDS_BESIDE);
}

#[test]
fn spatial_layers_never_overrun_the_buffer() {
    sweep::<nc_av1::Av1Backend>(Codec::Av1, Beside::Layers, SEEDS_BESIDE);
    sweep::<nc_vp9::Vp9Backend>(Codec::Vp9, Beside::Layers, SEEDS_BESIDE);
}
