//! Streams with a frame of delay (`structure.delay_frames`) that also change size
//! (`Encoder::set_resolution`), in all six codecs: whichever pattern the call falls
//! in and wherever in it, every input is coded once, leaves at most one input after
//! its own, and is shown bit-exact, in order, one constant interval late.
//!
//! And with a long-term reference (`ltr.interval`) and losses reported at any moment: the first
//! picture coded for a new input after the report repairs the picture, whether the
//! receiver lost pictures or not.
//!
//! And with intra refresh (`refresh.period`): whoever starts at any mini-GOP with the wrong
//! pictures has the right ones two sweeps later, and from the point a recovery
//! point message promises.
use std::collections::BTreeSet;

use nc_common::{Picture, PlaneIndex, RawFrame};
use nc_encoder::{Codec, CodecBackend, EncodedFrame, Encoder, EncoderConfig, FrameType, SentUnits};

use crate::delayed_receiver::check_in_time;
use crate::delayed_repeats::{HEIGHT, WIDTH, decoded, frame_of, picture_bytes};
use crate::delayed_switching::{assert_constant_delay, config};

/// Patterns drawn anew at every mini-GOP, from this seed.
const SEED: f32 = 5.;

/// The temporal structure of a stream.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Structure {
    /// `structure.pattern`.
    Fixed(u8),
    /// A random one at every mini-GOP (`rate.structure_explore_seed`), under strict
    /// CBR.
    Random,
}

/// Pairs, layered pairs, L1T1 and random patterns.
pub(crate) const STRUCTURES: [Structure; 4] = [
    Structure::Fixed(4),
    Structure::Fixed(5),
    Structure::Fixed(1),
    Structure::Random,
];

/// An encoder of `config` with `structure`.
pub(crate) fn encoder<B: CodecBackend>(
    mut config: EncoderConfig,
    structure: Structure,
) -> Encoder<B> {
    match structure {
        Structure::Fixed(pattern) => {
            config.params.set("structure.pattern", f32::from(pattern));
            Encoder::new_delayed(config).unwrap()
        }
        Structure::Random => {
            config.params.set("rate.structure_explore_seed", SEED);
            let mut encoder = Encoder::new_delayed(config).unwrap();
            let mut rate = nc_encoder::RateControlConfig::new(300_000);
            rate.strict_buffer = true;
            rate.buffer_ms = 1000;
            encoder.set_rate_control(rate).unwrap();
            encoder
        }
    }
}

/// The answers of an encoder in coding order, each with its reconstruction, and
/// the inputs they arrived at.
#[derive(Default)]
pub(crate) struct Answers {
    pub coded: Vec<(EncodedFrame, Vec<u8>)>,
    pub arrivals: Vec<usize>,
}

impl Answers {
    fn take<B: CodecBackend>(
        &mut self,
        encoder: &Encoder<B>,
        frame: Option<EncodedFrame>,
        arrived: usize,
    ) -> bool {
        let Some(frame) = frame else {
            return false;
        };
        let input = frame.metadata.input as usize;
        assert!((input..=input + 1).contains(&arrived), "input {input}");
        self.coded
            .push((frame, picture_bytes(encoder.reconstruction())));
        self.arrivals.push(arrived);
        true
    }

    /// Code `inputs` inputs of the size `size` gives each. `call` is made before each
    /// one arrives and, with `true`, again once the first answer to it is out.
    pub fn of<B: CodecBackend>(
        encoder: &mut Encoder<B>,
        inputs: usize,
        size: impl Fn(usize) -> (usize, usize),
        call: impl FnMut(&mut Encoder<B>, usize, bool, &[(EncodedFrame, Vec<u8>)]),
    ) -> Self {
        Self::of_pictures(encoder, inputs, |input| frame_of(input, size(input)), call)
    }

    /// [`Self::of`] the pictures `source` draws.
    fn of_pictures<B: CodecBackend>(
        encoder: &mut Encoder<B>,
        inputs: usize,
        source: impl Fn(usize) -> Picture,
        mut call: impl FnMut(&mut Encoder<B>, usize, bool, &[(EncodedFrame, Vec<u8>)]),
    ) -> Self {
        let mut answers = Self::default();
        for input in 0..inputs {
            call(encoder, input, false, &answers.coded);
            let picture = source(input);
            let raw = RawFrame::from_picture(&picture);
            let first = encoder.encode_delayed(&raw, None).unwrap();
            answers.take(encoder, first, input);
            call(encoder, input, true, &answers.coded);
            loop {
                let waiting = encoder.encode_waiting();
                if !answers.take(encoder, waiting, input) {
                    break;
                }
            }
        }
        let last = encoder.finish_delayed();
        answers.take(encoder, last, inputs);
        assert_eq!(answers.coded.len(), inputs);
        answers
    }

    /// The stream decodes to the reconstructions in display order, each in time.
    pub fn check<B: CodecBackend>(&self, encoder: &Encoder<B>, case: &str) {
        let codec = encoder.config().codec;
        let mut display: Vec<_> = self
            .coded
            .iter()
            .filter(|c| c.0.metadata.codes_picture())
            .collect();
        display.sort_by_key(|(frame, _)| frame.metadata.input);
        let shown = decoded(codec, self.coded.iter().map(|(frame, _)| &frame.data[..]));
        assert_eq!(shown.len(), display.len(), "{case}: pictures shown");
        for (picture, (frame, recon)) in shown.iter().zip(display) {
            assert!(picture == recon, "{case}: input {}", frame.metadata.input);
        }
        assert_constant_delay(codec, &self.coded, case);
        check_in_time(encoder, &self.coded, &self.arrivals, false, case);
    }

    /// Pictures shown before one coded earlier.
    pub fn between(&self) -> usize {
        let input = |at: usize| self.coded[at].0.metadata.input;
        (1..self.coded.len())
            .filter(|&at| input(at) < input(at - 1))
            .count()
    }

    pub fn keys(&self) -> Vec<u64> {
        let keys = self.coded.iter().map(|(frame, _)| &frame.metadata);
        keys.filter(|m| m.frame_type == FrameType::Key)
            .map(|m| m.input)
            .collect()
    }
}

/// That a test of `structure` coded B patterns, `between` pictures in all.
fn assert_reordered(structure: Structure, between: usize, case: &str) {
    assert!(
        between > 0 || structure == Structure::Fixed(1),
        "{case}: no picture between"
    );
}

/// What a stream that changes size does besides.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Beside {
    Nothing,
    /// A long-term reference: an anchor is lost, and reported, three inputs after the
    /// second change.
    LongTerm,
    /// An intra refresh sweep every so many frames.
    Refresh(u8),
}

/// A stream that changes size before input `at` and back seven inputs later. `early`:
/// each change is asked for while a picture may still be due.
fn resizes<B: CodecBackend>(codec: Codec, beside: Beside) {
    const INPUTS: usize = 19;
    const BACK: usize = 7;
    let small = (WIDTH / 2, HEIGHT / 2 + 8);
    for structure in STRUCTURES {
        let (mut between, mut while_waiting, mut promised) = (0, 0, 0);
        for (at, early) in (3..8).flat_map(|at| [(at, false), (at, true)]) {
            let case =
                format!("{codec:?}, {structure:?}, {beside:?}, resized at {at}, early {early}");
            let changed = at..at + BACK;
            let size = |input: usize| {
                if changed.contains(&input) {
                    small
                } else {
                    (WIDTH, HEIGHT)
                }
            };
            let mut config = config(codec, 1, structure == Structure::Random);
            config.intra_period = 1000;
            // Held inputs are `delayed_repeats.rs`'s.
            config.params.set("hold.enable", 0.);
            match beside {
                Beside::Nothing => {}
                Beside::LongTerm => config.params.set("ltr.interval", 4.),
                Beside::Refresh(period) => config.params.set("refresh.period", period.into()),
            }
            let mut encoder = encoder::<B>(config, structure);
            let mut lost = None;
            let answers = Answers::of(&mut encoder, INPUTS, size, |encoder, input, after, out| {
                if beside == Beside::LongTerm && !after && input == at + BACK + 3 {
                    let index = |(frame, _): &(EncodedFrame, Vec<u8>)| frame.metadata.index;
                    let picture = out.iter().map(index).max().unwrap();
                    for (frame, _) in out.iter().filter(|coded| index(coded) != picture) {
                        encoder.acknowledge(frame.metadata.index);
                    }
                    encoder.report_loss(picture);
                    lost = Some((picture, out.len()));
                }
                let next = if early { input + 1 } else { input };
                if early == after && next > 0 && size(next) != size(next - 1) {
                    let (width, height) = size(next);
                    while_waiting += usize::from(out.len() < next);
                    encoder.set_resolution(width, height).unwrap();
                }
            });
            assert_eq!(answers.keys(), [0, at as u64, (at + BACK) as u64], "{case}");
            for (frame, recon) in &answers.coded {
                let (width, height) = size(frame.metadata.input as usize);
                assert_eq!(recon.len(), width * height * 3 / 2, "{case}");
            }
            answers.check(&encoder, &case);
            between += answers.between();
            assert_eq!(lost.is_some(), beside == Beside::LongTerm, "{case}");
            if let Some((picture, told)) = lost {
                let mut later = answers.coded[told..].iter();
                assert!(
                    later.all(|(frame, _)| frame.metadata.references.iter().all(|r| r != picture)),
                    "{case}: {picture} not repaired"
                );
            }
            // Sweeps begin at each of the sizes.
            let sizes = [0..at, at..at + BACK, at + BACK..INPUTS];
            promised += usize::from(sizes.iter().all(|inputs| {
                let mut coded = answers.coded.iter();
                coded.any(|(frame, _)| {
                    inputs.contains(&(frame.metadata.input as usize))
                        && recovery_count(codec, &frame.data).is_some()
                })
            }));
        }
        let case = format!("{codec:?}, {structure:?}, {beside:?}");
        assert_reordered(structure, between, &case);
        if matches!(codec, Codec::H264 | Codec::Hevc) {
            let refreshes = matches!(beside, Beside::Refresh(_));
            assert_eq!(promised > 0, refreshes, "{case}: recovery points");
        }
        assert!(
            while_waiting > 0 || structure == Structure::Fixed(1),
            "{case}: no size changed while an input waited"
        );
    }
}

#[test]
fn a_new_size_takes_effect_behind_the_waiting_input() {
    resizes::<nc_h264::H264Backend>(Codec::H264, Beside::Nothing);
    resizes::<nc_hevc::HevcBackend>(Codec::Hevc, Beside::Nothing);
    resizes::<nc_vvc::VvcBackend>(Codec::Vvc, Beside::Nothing);
    resizes::<nc_av1::Av1Backend>(Codec::Av1, Beside::Nothing);
    resizes::<nc_vp9::Vp9Backend>(Codec::Vp9, Beside::Nothing);
    resizes::<nc_av2::Av2Backend>(Codec::Av2, Beside::Nothing);
}

#[test]
fn a_new_size_starts_a_new_long_term_reference() {
    resizes::<nc_h264::H264Backend>(Codec::H264, Beside::LongTerm);
    resizes::<nc_hevc::HevcBackend>(Codec::Hevc, Beside::LongTerm);
    resizes::<nc_vvc::VvcBackend>(Codec::Vvc, Beside::LongTerm);
    resizes::<nc_av1::Av1Backend>(Codec::Av1, Beside::LongTerm);
    resizes::<nc_vp9::Vp9Backend>(Codec::Vp9, Beside::LongTerm);
    resizes::<nc_av2::Av2Backend>(Codec::Av2, Beside::LongTerm);
}

#[test]
fn a_new_size_starts_a_new_sweep() {
    resizes::<nc_h264::H264Backend>(Codec::H264, Beside::Refresh(3));
    resizes::<nc_hevc::HevcBackend>(Codec::Hevc, Beside::Refresh(3));
    resizes::<nc_vvc::VvcBackend>(Codec::Vvc, Beside::Refresh(3));
    resizes::<nc_av1::Av1Backend>(Codec::Av1, Beside::Refresh(3));
}

/// A quantizer set for the first input of a new size codes it, though the change waits
/// for the input before it.
fn forces_across_sizes<B: CodecBackend>(codec: Codec) {
    const INPUTS: usize = 14;
    let base = crate::delayed_switching::config(codec, 1, false).quantizer;
    let quantizer = |input: usize| base + input as u32 % 5;
    let mut while_waiting = 0;
    for at in 3..8 {
        let size = |input: usize| {
            if input < at {
                (WIDTH, HEIGHT)
            } else {
                (WIDTH / 2, HEIGHT / 2)
            }
        };
        let mut config = config(codec, 1, false);
        config.params.set("hold.enable", 0.);
        let mut encoder = encoder::<B>(config, Structure::Fixed(4));
        let rate = nc_encoder::RateControlConfig::new(300_000);
        encoder.set_rate_control(rate).unwrap();
        let answers = Answers::of(&mut encoder, INPUTS, size, |encoder, input, after, out| {
            if after && input + 1 == at {
                while_waiting += usize::from(out.len() < at);
                let (width, height) = size(at);
                encoder.set_resolution(width, height).unwrap();
            } else if !after {
                let forced = nc_encoder::ForcedQuantizer {
                    quantizer: quantizer(input),
                    level: None,
                };
                encoder.force_next_quantizer(Some(forced)).unwrap();
            }
        });
        assert!(answers.keys().contains(&(at as u64)), "{codec:?}, {at}");
        for (frame, _) in &answers.coded {
            let input = frame.metadata.input as usize;
            assert_eq!(
                frame.metadata.quantizer,
                quantizer(input),
                "{codec:?}, resized at {at}: input {input}"
            );
        }
    }
    assert!(while_waiting > 0, "{codec:?}");
}

#[test]
fn a_forced_quantizer_outlives_a_change_of_size() {
    forces_across_sizes::<nc_h264::H264Backend>(Codec::H264);
    forces_across_sizes::<nc_hevc::HevcBackend>(Codec::Hevc);
    forces_across_sizes::<nc_vvc::VvcBackend>(Codec::Vvc);
    forces_across_sizes::<nc_av1::Av1Backend>(Codec::Av1);
    forces_across_sizes::<nc_vp9::Vp9Backend>(Codec::Vp9);
    forces_across_sizes::<nc_av2::Av2Backend>(Codec::Av2);
}

/// A receiver that loses one unit, and with it every unit that needs it, and
/// reports the first one `late` answers after it was due.
struct Receiver {
    units: SentUnits,
    lost_unit: usize,
    late: usize,
    sent: usize,
    /// Pictures it does not have.
    missing: BTreeSet<u64>,
    lost_units: BTreeSet<u64>,
    /// Answers seen, and how many when it reported.
    answers: usize,
    due: Option<(u64, usize)>,
    reported_at: Option<usize>,
    /// Pictures the lost unit coded.
    lost_pictures: Vec<u64>,
    /// Data it decoded, and the pictures shown by it.
    received: Vec<Vec<u8>>,
    shows: Vec<u64>,
}

impl Receiver {
    fn new<B: CodecBackend>(encoder: &Encoder<B>, lost_unit: usize, late: usize) -> Self {
        Self {
            units: SentUnits::new(encoder),
            lost_unit,
            late,
            sent: 0,
            missing: BTreeSet::new(),
            lost_units: BTreeSet::new(),
            answers: 0,
            due: None,
            reported_at: None,
            lost_pictures: Vec::new(),
            received: Vec::new(),
            shows: Vec::new(),
        }
    }

    fn take<B: CodecBackend>(
        &mut self,
        encoder: &mut Encoder<B>,
        coded: &[(EncodedFrame, Vec<u8>)],
    ) {
        for (frame, _) in &coded[self.answers..] {
            self.answers += 1;
            for unit in self.units.push(frame.clone()) {
                let needs = unit
                    .references
                    .iter()
                    .any(|name| self.lost_units.contains(name));
                if self.sent == self.lost_unit || needs {
                    self.lost_units.insert(unit.shows.index);
                    self.missing.extend(&unit.codes);
                    if self.sent == self.lost_unit {
                        self.lost_pictures.clone_from(&unit.codes);
                        // A header alone shows a picture coded before.
                        let lost = unit.codes.first().copied();
                        let lost = lost.unwrap_or(unit.shows.index);
                        self.due = Some((lost, self.answers + self.late));
                    }
                } else {
                    for &picture in &unit.codes {
                        encoder.acknowledge(picture);
                    }
                    self.received.push(unit.data);
                    self.shows.push(unit.shows.input);
                }
                self.sent += 1;
            }
        }
        if let Some((picture, _)) = self.due.filter(|&(_, at)| at <= self.answers) {
            encoder.report_loss(picture);
            self.due = None;
            self.reported_at = Some(self.answers);
        }
    }
}

/// What the codec's decoder shows of `units`, as sent.
fn decoded_units(codec: Codec, units: &[Vec<u8>]) -> Vec<Vec<u8>> {
    if codec != Codec::Vp9 {
        return decoded(codec, units.iter().map(|unit| &unit[..]));
    }
    let mut decoder = nc_vp9::Decoder::new();
    let shown = units.iter().map(|unit| decoder.decode(unit).unwrap());
    shown.map(|picture| picture_bytes(&picture)).collect()
}

/// Lose each of the units after the key, reported at once or later, in a stream with a
/// long-term reference or (`refreshed`) with intra refresh, where a key is the repair.
fn losses<B: CodecBackend>(codec: Codec, refreshed: bool) {
    const INPUTS: usize = 24;
    const INTERVAL: f32 = 5.;
    let (mut without_key, mut keys) = (0, 0);
    for structure in STRUCTURES {
        // Streams whose lost unit held an anchor, only a picture between, and reports
        // that came with the picture between still to be coded.
        let (mut anchors, mut betweens, mut mid_pair) = (0, 0, 0);
        for (lost, late) in (1..11).flat_map(|lost| [(lost, 0), (lost, 1), (lost, 4)]) {
            let case = format!("{codec:?}, {structure:?}, unit {lost} lost, told {late} later");
            let mut config = config(codec, 1, structure == Structure::Random);
            config.intra_period = 1000;
            config.params.set("hold.enable", 0.);
            let feature = if refreshed {
                "refresh.period"
            } else {
                "ltr.interval"
            };
            config.params.set(feature, INTERVAL);
            let mut encoder = encoder::<B>(config, structure);
            let mut receiver = Receiver::new(&encoder, lost, late);
            let answers = Answers::of(
                &mut encoder,
                INPUTS,
                |_| (WIDTH, HEIGHT),
                |encoder, _, _, coded| receiver.take(encoder, coded),
            );
            receiver.take(&mut encoder, &answers.coded);
            // Who lost nothing decodes the repaired stream too.
            answers.check(&encoder, &case);
            let recon = |input: u64| {
                let of = |c: &&(EncodedFrame, Vec<u8>)| c.0.metadata.input == input;
                &answers.coded.iter().find(of).unwrap().1
            };
            receiver.shows.sort_unstable();
            let shown = decoded_units(codec, &receiver.received);
            assert_eq!(shown.len(), receiver.shows.len(), "{case}: pictures shown");
            for (picture, &input) in shown.iter().zip(&receiver.shows) {
                assert!(
                    picture == recon(input),
                    "{case}: input {input} after the loss"
                );
            }
            assert_eq!(
                receiver.received.len() + receiver.lost_units.len(),
                receiver.sent,
                "{case}"
            );
            assert!(receiver.lost_units.len() < receiver.sent / 2, "{case}");
            let input_of = |at: usize| answers.coded[at].0.metadata.input;
            let place = |picture: u64| {
                let is = |c: &(EncodedFrame, Vec<u8>)| c.0.metadata.index == picture;
                answers.coded.iter().position(is).unwrap()
            };
            let is_anchor = |at: usize| at + 1 < INPUTS && input_of(at + 1) < input_of(at);
            let lost_places = receiver.lost_pictures.iter().map(|&p| place(p));
            let lost_places: Vec<usize> = lost_places.collect();
            if lost_places.iter().any(|&at| is_anchor(at)) {
                anchors += 1;
            } else if lost_places.iter().any(|&at| is_anchor(at - 1)) {
                betweens += 1;
            }
            // At most the picture between is coded before the repair.
            let told = receiver.reported_at.unwrap();
            mid_pair += usize::from(is_anchor(told - 1));
            for (frame, _) in answers.coded.iter().skip(told + 1) {
                let index = frame.metadata.index;
                assert!(
                    !receiver.missing.contains(&index),
                    "{case}: {index} not repaired"
                );
            }
            // Until the next picture is marked the key is the long-term reference, and
            // it was received; later the marked one may itself be lost, or not
            // acknowledged yet, and only a key repairs that.
            if !refreshed && told < INTERVAL as usize {
                assert_eq!(answers.keys(), [0], "{case}: a key repairs it");
            }
            match answers.keys().len() {
                1 => without_key += 1,
                n => {
                    assert_eq!(n, 2, "{case}");
                    keys += 1;
                }
            }
        }
        println!(
            "{codec:?}, {structure:?}: {anchors} anchors, {betweens} between, {mid_pair} mid-pair"
        );
        if structure != Structure::Fixed(1) {
            let case = format!("{codec:?}, {structure:?}");
            assert!(anchors > 0, "{case}: no anchor lost");
            assert!(mid_pair > 0, "{case}: no report within a pair");
            // Sent in one unit with its anchor, or alone.
            assert!(
                betweens > 0 || B::SPLIT_PAIR.is_some(),
                "{case}: none between lost"
            );
        }
    }
    println!("{codec:?}: {without_key} streams without a key, {keys} with one");
    assert!(keys > 0 || !refreshed, "{codec:?}: no key repairs a loss");
}

#[test]
fn a_reported_loss_is_repaired_from_the_long_term_reference() {
    losses::<nc_h264::H264Backend>(Codec::H264, false);
    losses::<nc_hevc::HevcBackend>(Codec::Hevc, false);
    losses::<nc_vvc::VvcBackend>(Codec::Vvc, false);
    losses::<nc_av1::Av1Backend>(Codec::Av1, false);
    losses::<nc_vp9::Vp9Backend>(Codec::Vp9, false);
    losses::<nc_av2::Av2Backend>(Codec::Av2, false);
}

#[test]
fn a_key_repairs_a_reported_loss_in_a_refreshed_stream() {
    losses::<nc_h264::H264Backend>(Codec::H264, true);
    losses::<nc_hevc::HevcBackend>(Codec::Hevc, true);
    losses::<nc_vvc::VvcBackend>(Codec::Vvc, true);
    losses::<nc_av1::Av1Backend>(Codec::Av1, true);
}

/// A picture nothing like [`frame_of`]'s.
fn grey(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            view.row_mut(y).fill((90 + index % 3) as u8);
        }
    }
    picture
}

/// `recovery_poc_cnt` or `recovery_frame_cnt` of a coded picture's recovery point SEI
/// message (H.265 §D.2.8, H.264 §D.1.8).
pub(crate) fn recovery_count(codec: Codec, data: &[u8]) -> Option<u64> {
    const RECOVERY_POINT: u8 = 6;
    let header: &[u8] = match codec {
        Codec::H264 => &[0, 0, 1, 6],
        Codec::Hevc => &[0, 0, 1, 39 << 1, 1],
        _ => return None,
    };
    let sei = data.windows(header.len()).enumerate();
    let payload = sei
        .filter(|(_, window)| *window == header)
        .map(|(at, _)| &data[at + header.len()..])
        .find(|payload| payload[0] == RECOVERY_POINT)?;
    // An exponential Golomb code, short enough for four bytes.
    let bits = u32::from_be_bytes([payload[2], payload[3], payload[4], payload[5]]);
    let zeros = bits.leading_zeros();
    let code = (bits << zeros >> (31 - zeros)) - 1;
    Some(u64::from(if codec == Codec::Hevc {
        // Signed: a positive value v is coded as 2v - 1.
        code.div_ceil(2)
    } else {
        code
    }))
}

/// Join at every mini-GOP: decode a stream of grey pictures coded alike up to
/// there, so that every reference is wrong, and `frame_of`'s stream from there.
fn joins<B: CodecBackend>(codec: Codec) {
    const INPUTS: usize = 44;
    let (mut joined, mut wrong, mut promised) = (0, 0, 0);
    for structure in STRUCTURES {
        for period in [5, 8] {
            let mut config = config(codec, 1, structure == Structure::Random);
            config.params.set("hold.enable", 0.);
            config.params.set("refresh.period", period as f32);
            let size = |_| (WIDTH, HEIGHT);
            let mut encoder = encoder::<B>(config.clone(), structure);
            let answers = Answers::of(&mut encoder, INPUTS, size, |_, _, _, _| ());
            let case = format!("{codec:?}, {structure:?}, period {period}");
            assert_eq!(answers.keys(), [0], "{case}");
            answers.check(&encoder, &case);
            let mut other = self::encoder::<B>(config, structure);
            let others = Answers::of_pictures(&mut other, INPUTS, grey, |_, _, _, _| ());

            let input = |at: usize| answers.coded[at].0.metadata.input as usize;
            let promises: Vec<(usize, usize)> = (0..INPUTS)
                .filter_map(|at| {
                    let count = recovery_count(codec, &answers.coded[at].0.data)?;
                    Some((at, input(at) + count as usize))
                })
                .collect();
            // The first one may be promised at the first picture after the key.
            for &(at, point) in promises.iter().filter(|(_, point)| *point < INPUTS) {
                let shown_there = (at..INPUTS).find(|&i| input(i) == point).unwrap();
                assert!(
                    (0..shown_there).all(|before| input(before) < point),
                    "{case}: a picture shown after {point} is coded before it"
                );
            }
            assert_reordered(structure, answers.between(), &case);
            for start in 1..INPUTS - 1 {
                let place =
                    |of: &Answers| of.coded[..start].iter().map(|c| c.0.metadata.input).max();
                // Where every input before it is coded, by both.
                if place(&answers) != Some(start as u64 - 1) || place(&others) != place(&answers) {
                    continue;
                }
                joined += 1;
                let data = |of: &Answers, at: usize| of.coded[at].0.data.clone();
                let stream: Vec<Vec<u8>> = (0..INPUTS)
                    .map(|at| data(if at < start { &others } else { &answers }, at))
                    .collect();
                let shown = decoded(codec, stream.iter().map(|data| &data[..]));
                let mut recovered = start + 2 * period + 4;
                // The next sweep's start promises its own.
                if let Some(&(_, point)) = promises.iter().find(|(at, _)| *at == start) {
                    recovered = recovered.min(point);
                    promised += 1;
                }
                for (frame, recon) in &answers.coded[start..] {
                    let input = frame.metadata.input as usize;
                    let exact = shown[input] == *recon;
                    wrong += usize::from(!exact);
                    assert!(
                        exact || input < recovered,
                        "{case}: from {start}, {input} wrong"
                    );
                }
            }
        }
    }
    println!(
        "{codec:?}: {joined} joins, {promised} at a promise, {wrong} pictures wrong before recovery"
    );
    assert!(joined > 100 && wrong > joined);
    let promises = matches!(codec, Codec::H264 | Codec::Hevc);
    assert_eq!(promised > 0, promises, "{codec:?}: joins at a promise");
}

#[test]
fn intra_refresh_recovers_who_starts_with_wrong_pictures() {
    joins::<nc_h264::H264Backend>(Codec::H264);
    joins::<nc_hevc::HevcBackend>(Codec::Hevc);
    joins::<nc_vvc::VvcBackend>(Codec::Vvc);
    joins::<nc_av1::Av1Backend>(Codec::Av1);
}
