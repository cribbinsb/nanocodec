//! Streams with a frame of delay (`structure.delay_frames`) whose temporal
//! pattern changes at every mini-GOP (`nc-encoder` `structure.rs`), H.264, HEVC, VVC,
//! AV1, AV2 and VP9, in streams of one and of three temporal layers: whichever pattern
//! follows whichever, beside repeats, scheduled and requested keys and any
//! length, every input is answered at most one input after its own, the
//! decoder shows the encoder's reconstructions in display order, and under
//! strict CBR the buffer holds with every unit leaving when it is returned.
use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use nc_common::{RawFrame, SplitMix64};
use nc_encoder::{
    Codec, CodecBackend, ConfigError, Decision, EncodedFrame, Encoder, EncoderConfig, Feedback,
    FrameMetadata, FrameParams, FrameRate, FrameType, ParamOverrides, RateConfig, RateControl,
    RateControlConfig, Retry, StreamSignal, StructureChoice, StructureOptions, TemporalPattern,
};

use crate::constant_controller::Constant;
use crate::delayed_receiver::check_in_time;
use crate::delayed_repeats::{HEIGHT, WIDTH, decoded, frame, mid_quantizer, picture_bytes};

/// Inputs of each stream: odd, so that the last one waits for no other.
const INPUTS: usize = 241;
const FPS: u32 = 30;
/// The CBR target, and with a buffer of one second its bits.
const TARGET_BPS: u64 = 90_000;
/// One input in this many repeats the one before it, or asks for a key.
const REPEAT_ONE_IN: u64 = 9;
const KEY_ONE_IN: u64 = 37;
const KEY_PERIOD: u32 = 53;

/// The changes of pattern a stream made.
type Changes = Arc<Mutex<BTreeSet<(u8, u8)>>>;

/// The channel's buffer at the target rate, drained between arrivals.
#[derive(Default)]
struct Buffer {
    queued: f64,
    at: usize,
}

impl Buffer {
    /// The bits queued once a unit of `bytes` leaves at input `arrived`.
    fn after(&mut self, arrived: usize, bytes: usize) -> f64 {
        let drained = (arrived - self.at) as f64 * TARGET_BPS as f64 / f64::from(FPS);
        self.at = arrived;
        self.queued = f64::max(self.queued - drained, 0.) + 8. * bytes as f64;
        self.queued
    }
}

/// Every packet but the first lets one more picture be shown, in display order:
/// the constant delay, asked of the encoder's `answers` in coding order alone, as
/// a decoder given the whole stream shows every picture however late it came.
pub(crate) fn assert_constant_delay(codec: Codec, answers: &[(EncodedFrame, Vec<u8>)], case: &str) {
    let mut waiting = BTreeSet::new();
    let (mut packets, mut shown) = (0, 0);
    let mut last = None;
    for (at, (frame, _)) in answers.iter().enumerate() {
        let metadata = &frame.metadata;
        if metadata.held || metadata.dropped {
            continue;
        }
        let input = metadata.input;
        waiting.insert(input);
        let next = answers.get(at + 1).map(|(next, _)| next.metadata.input);
        let released = match codec {
            // One picture may wait (`sps_max_num_reorder_pics`, HEVC and H.266 §C.5.2;
            // `max_num_reorder_frames`, H.264 §E.2.1).
            Codec::H264 | Codec::Hevc | Codec::Vvc => waiting.len() - 1,
            // An anchor, answered before the input shown before it, is hidden
            // until a packet that shows its own picture (AV1 and VP9: what
            // follows that shows the anchor; AV2 §7.21.3).
            _ if next.is_some_and(|next| next < input) => 0,
            _ => waiting.len(),
        };
        for _ in 0..released {
            let picture = waiting.pop_first();
            assert!(picture > last, "{case}: {picture:?} after {last:?}");
            last = picture;
            shown += 1;
        }
        assert!(shown >= packets, "{case}: input {input}, {shown} shown");
        packets += 1;
    }
}

/// Codes every picture at one step, and draws every mini-GOP's pattern from
/// those offered.
struct Switching {
    inner: Constant,
    draws: SplitMix64,
    changes: Changes,
    /// One picture in this many that may be dropped is.
    drop_one_in: u64,
}

/// One picture in this many that may be dropped is, in the streams that drop at random.
const DROP_ONE_IN: u64 = 3;

impl RateControl for Switching {
    fn configure(&mut self, config: &RateConfig) {
        self.inner.configure(config);
    }
    fn advance(&mut self, elapsed: Duration) {
        self.inner.advance(elapsed);
    }
    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        if frame.droppable && self.draws.next_u64().is_multiple_of(self.drop_one_in) {
            return Decision::Drop;
        }
        self.inner.compute(frame)
    }
    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        self.inner.feedback(event)
    }
    fn plan_structure(&mut self, options: &StructureOptions<'_>) -> StructureChoice {
        let drawn = self.draws.next_u64() as usize % options.options.len();
        let pattern = options.options[drawn].pattern;
        let change = (options.current.code(), pattern.code());
        self.changes.lock().unwrap().insert(change);
        StructureChoice::Pattern {
            pattern,
            flat_cadence: None,
        }
    }
}

pub(crate) fn config(codec: Codec, layers: u8, adaptive: bool) -> EncoderConfig {
    let mut params = ParamOverrides::default();
    params.set("structure.delay_frames", 1.);
    // H.264 codes three layers unless told otherwise.
    params.set("layers.count", f32::from(layers));
    params.set("layers.adaptive", f32::from(u8::from(adaptive)));
    EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: FPS, den: 1 },
        quantizer: mid_quantizer(codec),
        intra_period: KEY_PERIOD,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: layers,
        signal: StreamSignal::default(),
        params,
    }
}

/// One stream's settings.
#[derive(Debug, Clone, Copy)]
struct Case {
    codec: Codec,
    layers: u8,
    /// `hold.code_skip`.
    code_skip: bool,
    /// Strict CBR by the default controller, its measurement policy drawing
    /// the patterns; else one step, and a new pattern at every mini-GOP.
    cbr: bool,
    /// Pictures nothing predicts from may be dropped, and one in this many is.
    drops: Option<u64>,
    /// The one pattern of the stream (`structure.pattern`).
    fixed: Option<TemporalPattern>,
}

/// An encoder of `case` whose patterns `seed` draws, and where it notes their
/// changes.
fn encoder<B: CodecBackend>(case: Case, seed: u32) -> (Encoder<B>, Changes) {
    let mut config = config(case.codec, case.layers, true);
    let skip = f32::from(u8::from(case.code_skip));
    config.params.set("hold.code_skip", skip);
    let fixed = case.fixed.map_or(0, TemporalPattern::code);
    config.params.set("structure.pattern", f32::from(fixed));
    let changes = Changes::default();
    if case.cbr {
        let params = &mut config.params;
        params.set("rate.structure_explore_seed", seed as f32);
        params.set("rate.structure_explore_stay", 0.2);
        params.set("rate.structure_explore_flat", 0.2);
        let mut encoder = Encoder::<B>::new_delayed(config).unwrap();
        let mut rate = RateControlConfig::new(TARGET_BPS);
        rate.strict_buffer = true;
        rate.buffer_ms = 1000;
        encoder.set_rate_control(rate).unwrap();
        return (encoder, changes);
    }
    let mut encoder = Encoder::<B>::new_delayed(config).unwrap();
    let switching = Switching {
        inner: Constant,
        draws: SplitMix64::new(u64::from(seed)),
        changes: Arc::clone(&changes),
        drop_one_in: case.drops.unwrap_or(1),
    };
    let mut rate = RateControlConfig::new(1_000_000);
    rate.frame_drop = case.drops.is_some();
    encoder
        .set_rate_controller(Box::new(switching), rate)
        .unwrap();
    (encoder, changes)
}

/// The layers of `coded`, in coding order: leaving out the upper ones, or the top
/// one, leaves pictures out, and only H.264, HEVC and VVC give a B pattern's pictures
/// layers of their own (`CodecBackend::REORDERED_LAYERS`).
fn check_layers(case: Case, coded: &[(EncodedFrame, Vec<u8>)]) {
    let layer = |frame: &EncodedFrame| frame.metadata.temporal_layer;
    for from in [1, case.layers - 1] {
        let left_out = coded.iter().filter(|(frame, _)| layer(frame) >= from);
        let left_out = left_out.count();
        assert!(left_out > INPUTS / 20, "{case:?}: {left_out} from {from}");
    }
    for (frame, _) in coded.iter().filter(|_| case.codec == Codec::Av2) {
        if !frame.data.is_empty() {
            let signalled = nc_av2::temporal_unit_layer(&frame.data).unwrap();
            assert_eq!(signalled, layer(frame), "{case:?}");
        }
    }
    let own_layers = matches!(case.codec, Codec::H264 | Codec::Hevc | Codec::Vvc);
    for pair in coded.windows(2).filter(|_| !own_layers) {
        let (anchor, between) = (&pair[0].0, &pair[1].0);
        if anchor.metadata.input > between.metadata.input {
            assert_eq!((layer(anchor), layer(between)), (0, 0), "{case:?}");
        }
    }
}

/// Code [`INPUTS`] inputs and check what leaves and what a decoder shows.
fn check<B: CodecBackend>(case: Case, seed: u32) -> Vec<(EncodedFrame, Vec<u8>)> {
    let (mut encoder, changes) = encoder::<B>(case, seed);
    encoder.set_rate_trace(case.drops.is_some());
    let mut events = SplitMix64::new(!u64::from(seed));
    let mut buffer = Buffer::default();
    let mut coded: Vec<(EncodedFrame, Vec<u8>)> = Vec::new();
    let mut arrivals = Vec::new();
    let mut take = |encoder: &Encoder<B>, frame: Option<EncodedFrame>, arrived: usize| {
        let returned = frame.is_some();
        coded.extend(frame.map(|frame| {
            let input = frame.metadata.input as usize;
            assert!((input..=input + 1).contains(&arrived), "{case:?}: {input}");
            arrivals.push(arrived);
            let queued = buffer.after(arrived, frame.data.len());
            assert!(
                !case.cbr || queued <= TARGET_BPS as f64,
                "{case:?}: {input}"
            );
            (frame, picture_bytes(encoder.reconstruction()))
        }));
        returned
    };
    let mut source = 0;
    for input in 0..INPUTS {
        source += usize::from(!events.next_u64().is_multiple_of(REPEAT_ONE_IN));
        if events.next_u64().is_multiple_of(KEY_ONE_IN) {
            encoder.request_keyframe();
        }
        let picture = frame(source);
        let raw = RawFrame::from_picture(&picture);
        let returned = encoder.encode_delayed(&raw, None).unwrap();
        take(&encoder, returned, input);
        loop {
            let waiting = encoder.encode_waiting();
            if !take(&encoder, waiting, input) {
                break;
            }
        }
    }
    let last = encoder.finish_delayed();
    take(&encoder, last, INPUTS);
    assert_eq!(coded.len(), INPUTS, "{case:?}");
    if case.cbr {
        let early =
            |pair: &[(EncodedFrame, Vec<u8>)]| pair[0].0.metadata.index > pair[1].0.metadata.index;
        let pairs = coded.windows(2).filter(|pair| early(pair)).count();
        assert!(
            (INPUTS / 20..INPUTS / 2 - INPUTS / 20).contains(&pairs),
            "{case:?}: {pairs} pairs"
        );
    } else if case.fixed.is_none() && case.drops.is_none() {
        let patterns = TemporalPattern::ALL
            .iter()
            .filter(|p| p.reorders() || p.layers() <= case.layers);
        assert_eq!(
            changes.lock().unwrap().len(),
            patterns.count().pow(2),
            "{case:?}"
        );
    }

    if case.drops.is_some() {
        check_drops(case, &coded);
        encoder.finish_rate_trace();
        let rows = std::iter::from_fn(|| encoder.take_rate_trace_row());
        let logged: u64 = rows.map(|row| row.bits()).sum();
        let counted = encoder.rate_control_stats().unwrap().total_bits;
        let sent = coded.iter().map(|(f, _)| 8 * f.data.len() as u64);
        let sent: u64 = sent.sum();
        assert_eq!((logged, counted), (sent, sent), "{case:?}");
    }
    assert_constant_delay(case.codec, &coded, &format!("{case:?}"));
    check_shown(case, &coded, |_| true);
    let gaps = case.drops.is_some();
    check_in_time(&encoder, &coded, &arrivals, gaps, &format!("{case:?}"));
    if case.layers > 1 {
        check_layers(case, &coded);
        check_shown(case, &coded, |layer| layer == 0);
        // A receiver of all layers but the top one, as a server filters.
        check_shown(case, &coded, |layer| layer + 1 < case.layers);
    }
    coded
}

/// Pictures were dropped, and what stands in for one is no dropped unit.
fn check_drops(case: Case, coded: &[(EncodedFrame, Vec<u8>)]) {
    let count = |of: fn(&FrameMetadata) -> bool| {
        let frames = coded.iter().filter(|(frame, _)| of(&frame.metadata));
        frames.count()
    };
    let stands_in = count(|m| m.stands_in);
    let dropped = count(|m| m.dropped) + stands_in;
    assert!(dropped > INPUTS / 20, "{case:?}: {dropped} dropped");
    // The anchors of these three are shown by their own output order.
    let needed = !matches!(case.codec, Codec::H264 | Codec::Hevc | Codec::Vvc)
        && case.fixed.is_none_or(TemporalPattern::reorders);
    assert_eq!(stands_in > 0, needed, "{case:?}: {stands_in} stand in");
    for (at, (frame, _)) in coded.iter().enumerate() {
        let metadata = &frame.metadata;
        let nothing_sent = metadata.dropped || metadata.held;
        assert_eq!(
            frame.data.is_empty(),
            nothing_sent,
            "{case:?}: {metadata:?}"
        );
        if metadata.stands_in {
            // It needs the anchor alone, coded before it and shown after it.
            assert_eq!(metadata.temporal_layer, 0, "{case:?}");
            let anchor = &coded[at - 1].0.metadata;
            assert_eq!(anchor.input, metadata.input + 1, "{case:?}");
            assert!(metadata.references.iter().eq([anchor.index]), "{case:?}");
        }
    }
}

/// Whether what stands in for a dropped picture is a picture itself, a copy of the
/// anchor shown after it.
fn repeats(codec: Codec) -> bool {
    codec == Codec::Av2
}

/// A receiver sent the units of the temporal layers `kept`, but those the metadata
/// says are not to be sent, shows every picture of those layers, and in AV2 an
/// anchor whose picture between was dropped twice.
fn check_shown(case: Case, coded: &[(EncodedFrame, Vec<u8>)], kept: impl Fn(u8) -> bool) {
    let sent = coded.iter().filter(|(frame, _)| {
        let metadata = &frame.metadata;
        kept(metadata.temporal_layer) && !metadata.held && !metadata.dropped
    });
    let shown = decoded(case.codec, sent.clone().map(|(f, _)| &f.data[..]));
    let mut units: Vec<_> = sent.collect();
    units.sort_by_key(|(frame, _)| frame.metadata.input);
    let mut pictures = Vec::new();
    for (at, (frame, recon)) in units.iter().enumerate() {
        let input = frame.metadata.input;
        if frame.metadata.codes_picture() {
            pictures.push((input, recon));
        } else if repeats(case.codec) {
            pictures.push((input, &units[at + 1].1));
        }
    }
    assert_eq!(shown.len(), pictures.len(), "{case:?}: a picture a unit");
    for (picture, (input, recon)) in shown.iter().zip(pictures) {
        assert!(picture == recon, "{case:?}: input {input}");
    }
}

fn check_all<B: CodecBackend>(codec: Codec) {
    for layers in [1, 3] {
        for (code_skip, cbr) in [(false, false), (true, false), (false, true), (true, true)] {
            let case = Case {
                codec,
                layers,
                code_skip,
                cbr,
                drops: None,
                fixed: None,
            };
            check::<B>(case, 5);
        }
    }
}

#[test]
fn h264_patterns_follow_one_another() {
    check_all::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_patterns_follow_one_another() {
    check_all::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn vvc_patterns_follow_one_another() {
    check_all::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn av1_patterns_follow_one_another() {
    check_all::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_patterns_follow_one_another() {
    check_all::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn av2_patterns_follow_one_another() {
    check_all::<nc_av2::Av2Backend>(Codec::Av2);
}

fn dropping(codec: Codec, layers: u8, drops: u64, fixed: Option<TemporalPattern>) -> Case {
    Case {
        codec,
        layers,
        code_skip: false,
        cbr: false,
        drops: Some(drops),
        fixed,
    }
}

/// Pictures nothing predicts from may be dropped in every pattern: at random, and all of them,
/// one before a key and the last one coded among them. Repeats are held or coded.
fn check_dropping<B: CodecBackend>(codec: Codec) {
    for layers in [1, 3] {
        for drops in [DROP_ONE_IN, 1] {
            let case = dropping(codec, layers, drops, None);
            check::<B>(case, 7);
            let code_skip = true;
            check::<B>(Case { code_skip, ..case }, 7);
        }
    }
    let in_order = [TemporalPattern::Flat, TemporalPattern::ThreeLayer];
    for pattern in in_order {
        let case = dropping(codec, pattern.layers(), DROP_ONE_IN, Some(pattern));
        check::<B>(case, 7);
    }
    let (mut before_a_key, mut last) = (0, 0);
    for pattern in [TemporalPattern::Pairs, TemporalPattern::LayeredPairs] {
        for seed in 7..11 {
            let coded = check::<B>(dropping(codec, 1, 1, Some(pattern)), seed);
            let is_drop = |frame: &EncodedFrame| frame.metadata.dropped || frame.metadata.stands_in;
            let after_drop = coded.windows(2).filter(|pair| is_drop(&pair[0].0));
            let keys = after_drop.filter(|pair| pair[1].0.metadata.frame_type == FrameType::Key);
            before_a_key += keys.count();
            last += usize::from(coded.last().is_some_and(|(frame, _)| is_drop(frame)));
        }
    }
    assert!(before_a_key > 0 && last > 0, "{before_a_key}, {last}");
}

#[test]
fn h264_drops_pictures_in_every_pattern() {
    check_dropping::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_and_vvc_drop_pictures_in_every_pattern() {
    check_dropping::<nc_hevc::HevcBackend>(Codec::Hevc);
    check_dropping::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn vp9_drops_pictures_in_every_pattern() {
    check_dropping::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn av1_drops_pictures_in_every_pattern() {
    check_dropping::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn av2_drops_pictures_in_every_pattern() {
    check_dropping::<nc_av2::Av2Backend>(Codec::Av2);
}

/// One pattern for the whole stream, by one setting (`structure.pattern`): each
/// one the codec can signal is coded in every mini-GOP, and a decoder shows it.
fn check_fixed<B: CodecBackend>(codec: Codec, layers: u8, pattern: TemporalPattern) {
    // The inputs in coding order, each with its temporal layer; a pattern's top
    // layer is the stream's.
    let expected: &[(u64, u8)] = match (pattern, layers) {
        (TemporalPattern::Flat, _) => &[(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)],
        (TemporalPattern::TwoLayer, _) => &[(0, 0), (1, 2), (2, 0), (3, 2), (4, 0)],
        (TemporalPattern::ThreeLayer, _) => &[(0, 0), (1, 2), (2, 1), (3, 2), (4, 0)],
        (TemporalPattern::Pairs | TemporalPattern::LayeredPairs, 1) => {
            &[(0, 0), (2, 0), (1, 0), (4, 0), (3, 0)]
        }
        (TemporalPattern::Pairs | TemporalPattern::LayeredPairs, _) => {
            &[(0, 0), (2, 0), (1, 2), (4, 0), (3, 2)]
        }
    };
    let mut config = config(codec, layers, true);
    config
        .params
        .set("structure.pattern", f32::from(pattern.code()));
    let mut encoder = Encoder::<B>::new_delayed(config).unwrap();
    let mut coded = Vec::new();
    for input in 0..13 {
        let picture = frame(input);
        let raw = RawFrame::from_picture(&picture);
        let first = encoder.encode_delayed(&raw, None).unwrap();
        coded.extend(first.map(|f| (f, picture_bytes(encoder.reconstruction()))));
        let waited = encoder.encode_waiting();
        coded.extend(waited.map(|f| (f, picture_bytes(encoder.reconstruction()))));
    }
    let last = encoder.finish_delayed();
    coded.extend(last.map(|f| (f, picture_bytes(encoder.reconstruction()))));
    let signalled: Vec<(u64, u8)> = coded
        .iter()
        .map(|(f, _)| (f.metadata.input, f.metadata.temporal_layer))
        .collect();
    let case = format!("{codec:?} {pattern:?} of {layers}");
    assert_eq!(&signalled[..expected.len()], expected, "{case}");
    // Four inputs on, the same again.
    let next: Vec<(u64, u8)> = expected[1..].iter().map(|&(i, t)| (i + 4, t)).collect();
    assert_eq!(signalled[expected.len()..][..4], next, "{case}");
    assert_constant_delay(codec, &coded, &case);
    let shown = decoded(codec, coded.iter().map(|(f, _)| &f.data[..]));
    coded.sort_by_key(|(f, _)| f.metadata.input);
    assert!(
        shown.iter().eq(coded.iter().map(|(_, recon)| recon)),
        "{case}"
    );
}

#[test]
fn a_caller_fixes_any_pattern_the_codec_can_signal() {
    for pattern in TemporalPattern::ALL {
        check_fixed::<nc_h264::H264Backend>(Codec::H264, 3, pattern);
        check_fixed::<nc_hevc::HevcBackend>(Codec::Hevc, 3, pattern);
        check_fixed::<nc_vvc::VvcBackend>(Codec::Vvc, 3, pattern);
        if pattern.reorders() {
            check_fixed::<nc_h264::H264Backend>(Codec::H264, 1, pattern);
            check_fixed::<nc_hevc::HevcBackend>(Codec::Hevc, 1, pattern);
            check_fixed::<nc_av2::Av2Backend>(Codec::Av2, 1, pattern);
            check_fixed::<nc_vvc::VvcBackend>(Codec::Vvc, 1, pattern);
            check_fixed::<nc_av1::Av1Backend>(Codec::Av1, 1, pattern);
            check_fixed::<nc_vp9::Vp9Backend>(Codec::Vp9, 1, pattern);
        } else {
            check_fixed::<nc_av1::Av1Backend>(Codec::Av1, 3, pattern);
            check_fixed::<nc_vp9::Vp9Backend>(Codec::Vp9, 3, pattern);
            check_fixed::<nc_av2::Av2Backend>(Codec::Av2, 3, pattern);
        }
    }
}

/// Settings that ask for what is not coded are refused: a pattern of more
/// layers than the stream's, one without delay, and in AV1 and AV2, whose B patterns
/// have one layer, those in a stream of more.
#[test]
fn a_pattern_the_stream_cannot_signal_is_refused() {
    let with = |codec, layers, delay, pattern: TemporalPattern| {
        let mut config = config(codec, layers, true);
        config.params.set("structure.delay_frames", delay);
        config
            .params
            .set("structure.pattern", f32::from(pattern.code()));
        config
    };
    let layered = Encoder::<nc_av1::Av1Backend>::new_delayed(with(
        Codec::Av1,
        3,
        1.,
        TemporalPattern::LayeredPairs,
    ));
    let layered_av2 =
        Encoder::<nc_av2::Av2Backend>::new_delayed(with(Codec::Av2, 3, 1., TemporalPattern::Pairs));
    let one_layer = Encoder::<nc_hevc::HevcBackend>::new_delayed(with(
        Codec::Hevc,
        1,
        1.,
        TemporalPattern::TwoLayer,
    ));
    let no_delay =
        Encoder::<nc_hevc::HevcBackend>::new(with(Codec::Hevc, 1, 0., TemporalPattern::Flat));
    assert!(matches!(layered, Err(ConfigError::Unsupported(_))));
    assert!(matches!(layered_av2, Err(ConfigError::Unsupported(_))));
    assert!(matches!(one_layer, Err(ConfigError::Unsupported(_))));
    assert!(matches!(no_delay, Err(ConfigError::Unsupported(_))));
}

/// Fixed layers (`layers.adaptive` 0) are the ones asked for, coded in order,
/// with a frame of delay as without.
#[test]
fn fixed_layers_are_coded_in_order() {
    let mut encoder =
        Encoder::<nc_hevc::HevcBackend>::new_delayed(config(Codec::Hevc, 3, false)).unwrap();
    let mut layers = Vec::new();
    for input in 0..6 {
        let picture = frame(input);
        let coded = encoder
            .encode_delayed(&RawFrame::from_picture(&picture), None)
            .unwrap();
        layers.extend(coded.map(|f| (f.metadata.input, f.metadata.temporal_layer)));
        assert!(encoder.encode_waiting().is_none());
    }
    assert_eq!(layers, [(0, 0), (1, 2), (2, 1), (3, 2), (4, 0)]);
}
