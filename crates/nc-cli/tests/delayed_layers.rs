//! Spatial layers in streams with a frame of delay (AV1, VP9): in every mode,
//! whichever pattern the units follow, each unit sent shows one instant in every
//! layer it holds, in display order, and whoever receives any number of the layers
//! decodes them exactly (`nc_encoder::SentUnits`).
use std::collections::{BTreeMap, BTreeSet};

use nc_common::RawFrame;
use nc_encoder::{
    Codec, CodecBackend, EncodedFrame, Encoder, FrameType, SentUnit, SentUnits, rtp_layer_frames,
};

use crate::delayed_features::{STRUCTURES, Structure};
use crate::delayed_repeats::{HEIGHT, WIDTH, frame_of, picture_bytes};
use crate::delayed_switching::config;

const INPUTS: usize = 26;
/// An input that repeats the one before it.
const REPEATED: usize = 9;

/// `spatial.layers`, `spatial.inter_layer` and `spatial.enhancement_interval`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Mode(pub u8, u8, u8);

pub(crate) const MODES: [Mode; 9] = [
    Mode(2, 1, 1),
    Mode(2, 2, 1),
    Mode(2, 0, 1),
    Mode(3, 1, 1),
    Mode(3, 2, 1),
    Mode(3, 0, 1),
    Mode(2, 1, 2),
    Mode(2, 1, 3),
    Mode(2, 0, 2),
];

pub(crate) fn encoder<B: CodecBackend>(
    codec: Codec,
    mode: Mode,
    structure: Structure,
    hold: f32,
) -> Encoder<B> {
    let mut config = config(codec, 1, structure == Structure::Random);
    config.intra_period = 1000;
    config.params.set("hold.enable", hold);
    config.params.set("spatial.layers", f32::from(mode.0));
    config.params.set("spatial.inter_layer", f32::from(mode.1));
    config
        .params
        .set("spatial.enhancement_interval", f32::from(mode.2));
    crate::delayed_features::encoder(config, structure)
}

/// A stream as sent, and each layer's reconstruction of each input coded.
pub(crate) struct Coded {
    pub units: Vec<SentUnit>,
    pub pictures: BTreeMap<(u64, u8), Vec<u8>>,
    pub frames: Vec<EncodedFrame>,
}

impl Coded {
    /// Code the test clip, each input at the size the encoder then expects. `call` is
    /// made before each input and after each answer.
    pub fn of<B: CodecBackend>(
        encoder: &mut Encoder<B>,
        mut call: impl FnMut(&mut Encoder<B>, usize, Option<&EncodedFrame>),
    ) -> Self {
        let mut sent = SentUnits::new(encoder);
        let mut coded = Self {
            units: Vec::new(),
            pictures: BTreeMap::new(),
            frames: Vec::new(),
        };
        for input in 0..=INPUTS {
            let mut answer = if input == INPUTS {
                encoder.finish_delayed()
            } else {
                call(encoder, input, None);
                let shown = input - usize::from(input == REPEATED);
                let picture = frame_of(shown, encoder.input_size());
                encoder
                    .encode_delayed(&RawFrame::from_picture(&picture), None)
                    .unwrap()
            };
            while let Some(frame) = answer {
                let of = frame.metadata.input;
                assert!((of..=of + 1).contains(&(input as u64)), "input {of}");
                for layer in &frame.layers {
                    let picture = encoder.layer_reconstruction(layer.spatial_id).unwrap();
                    let bytes = picture_bytes(picture);
                    coded.pictures.insert((of, layer.spatial_id), bytes);
                }
                call(encoder, input, Some(&frame));
                coded.units.extend(sent.push(frame.clone()));
                coded.frames.push(frame);
                answer = encoder.encode_waiting();
            }
        }
        assert_eq!(coded.frames.len(), INPUTS);
        coded
    }

    /// Every unit shows the next input coded, and a receiver of any number of layers
    /// decodes it.
    fn check(&self, codec: Codec, layers: u8, case: &str) {
        let inputs: Vec<u64> = self.units.iter().map(|u| u.shows.input).collect();
        let coded: BTreeSet<u64> = self.pictures.keys().map(|&(input, _)| input).collect();
        assert_eq!(inputs, coded.into_iter().collect::<Vec<_>>(), "{case}");
        for top in 0..layers {
            let mut av1 = nc_av1::Decoder::new();
            let mut vp9 = nc_vp9::Decoder::new();
            let mut selected = nc_vp9::Decoder::new();
            let mut selected_av1 = nc_av1::Decoder::new();
            let view = layers - 1 - top;
            selected.set_operating_point(view).unwrap();
            selected_av1.set_operating_point(view).unwrap();
            for unit in &self.units {
                let input = unit.shows.input;
                let of = |&layer: &u8| self.pictures.get(&(input, layer));
                let expected = (0..=top).rev().find_map(|layer| of(&layer)).unwrap();
                let shown = if codec == Codec::Av1 {
                    let kept = nc_av1::filter_temporal_unit_layers(&unit.data, |_, s| s <= top);
                    picture_bytes(&av1.decode(&kept.unwrap()).unwrap())
                } else {
                    let kept = vp9_layers(unit, top);
                    picture_bytes(&vp9.decode(&kept).unwrap())
                };
                assert!(&shown == expected, "{case}: input {input}, layers to {top}");
                // A receiver of the whole stream that shows this layer; VP9's skips the
                // units without it once it left out a lower one.
                let view = if codec == Codec::Av1 {
                    let picture = selected_av1.decode_optional(&unit.data);
                    picture.unwrap().as_ref().map(picture_bytes)
                } else {
                    let picture = selected.decode_optional(&unit.data);
                    picture.unwrap().as_ref().map(picture_bytes)
                };
                let may_skip = codec == Codec::Vp9 && of(&top).is_none();
                assert!(
                    view.is_some() || may_skip,
                    "{case}: input {input}, view {top}"
                );
                assert!(
                    view.is_none_or(|view| &view == expected),
                    "{case}: input {input}, view {top}"
                );
            }
        }
        self.check_numbers(case);
    }

    /// How many of `layer`'s pictures are shown before one coded earlier.
    fn pictures_between(&self, layer: u8) -> usize {
        let coded = self.frames.windows(2);
        coded
            .filter(|pair| pair[1].metadata.input < pair[0].metadata.input)
            .filter(|pair| pair[1].layers.iter().any(|l| l.spatial_id == layer))
            .count()
    }

    /// The transport's frames count up by one, name only earlier ones, none before the
    /// last key and none said to be disposable, and cover the unit.
    fn check_numbers(&self, case: &str) {
        let (mut next, mut key) = (0, 0);
        let mut disposable = BTreeSet::new();
        for unit in &self.units {
            let mut end = 0;
            let frames = rtp_layer_frames(unit);
            if frames[0].key {
                key = next;
                assert!(!unit.disposable, "{case}: key {next} disposable");
            }
            for frame in frames {
                let crosses = |&&r: &&u64| r < key || disposable.contains(&r);
                let crossed = frame.references.iter().find(crosses);
                assert_eq!(crossed, None, "{case}: {next}, key {key}");
                if unit.disposable {
                    disposable.insert(next);
                }
                assert_eq!(frame.frame_number, next, "{case}");
                assert!(frame.references.iter().all(|&r| r < next), "{case}");
                assert!(frame.key || !frame.references.is_empty(), "{case}");
                next += 1;
                let range = frame.range.unwrap();
                assert_eq!(range.start, end, "{case}");
                end = range.end;
            }
            assert!(end <= unit.data.len(), "{case}");
        }
    }
}

/// VP9 `unit` with its layers up to `top`.
pub(crate) fn vp9_layers(unit: &SentUnit, top: u8) -> Vec<u8> {
    let kept = unit.layers.iter().filter(|l| l.spatial_id <= top);
    let kept: Vec<_> = kept
        .map(|l| l.byte_offset..l.byte_offset + l.byte_len)
        .collect();
    nc_vp9::filter_superframe_ranges(&unit.data, &kept).unwrap()
}

fn every_mode<B: CodecBackend>(codec: Codec) {
    for mode in MODES {
        for structure in STRUCTURES {
            for hold in [0., 1.] {
                let case = format!("{codec:?}, {mode:?}, {structure:?}, hold {hold}");
                let mut encoder = encoder::<B>(codec, mode, structure, hold);
                let coded = Coded::of(&mut encoder, |encoder, input, answer| {
                    if input == 13 && answer.is_none() {
                        encoder.request_keyframe();
                    }
                });
                coded.check(codec, mode.0, &case);
                let keys = coded.frames.iter().map(|f| &f.metadata);
                let keys: Vec<u64> = keys
                    .filter(|m| m.frame_type == FrameType::Key)
                    .map(|m| m.input)
                    .collect();
                assert_eq!(keys, [0, 13], "{case}");
                if structure == Structure::Fixed(4) && hold == 0. {
                    // Units in which a decimated layer starts again go in order, and it
                    // need not have a pair itself; the base layer does.
                    let (layer, least) = if mode.2 == 1 {
                        (mode.0 - 1, 11)
                    } else {
                        (0, 8)
                    };
                    let between = coded.pictures_between(layer);
                    assert!(between >= least, "{case}: {between} between");
                }
            }
        }
    }
}

/// The stream changes size before an input, whether another waits or not, and later
/// back.
fn resized_layers<B: CodecBackend>(codec: Codec) {
    const BACK: usize = 8;
    let (width, height) = (WIDTH, HEIGHT);
    let other = (width * 3 / 2, height * 3 / 2);
    for mode in MODES {
        for structure in STRUCTURES {
            let mut while_waiting = 0;
            for at in 4..7 {
                let case = format!("{codec:?}, {mode:?}, {structure:?}, resized at {at}");
                let mut encoder = encoder::<B>(codec, mode, structure, 0.);
                let mut answers = 0;
                let coded = Coded::of(&mut encoder, |encoder, input, answer| {
                    answers += usize::from(answer.is_some());
                    if answer.is_some() || (input != at && input != at + BACK) {
                        return;
                    }
                    while_waiting += usize::from(answers < input);
                    let to = if input == at { other } else { (width, height) };
                    encoder.set_resolution(to.0, to.1).unwrap();
                });
                coded.check(codec, mode.0, &case);
                let keys = coded.frames.iter().map(|f| &f.metadata);
                let keys: Vec<u64> = keys
                    .filter(|m| m.frame_type == FrameType::Key)
                    .map(|m| m.input)
                    .collect();
                assert_eq!(keys, [0, at as u64, (at + BACK) as u64], "{case}");
                for (&(input, layer), picture) in &coded.pictures {
                    let changed = (at..at + BACK).contains(&(input as usize));
                    let full = if changed { other } else { (width, height) };
                    let whole = picture.len() == full.0 * full.1 * 3 / 2;
                    assert_eq!(
                        whole,
                        layer + 1 == mode.0,
                        "{case}: input {input}, S{layer}"
                    );
                }
            }
            assert!(
                while_waiting > 0 || structure == Structure::Fixed(1),
                "{codec:?}, {mode:?}, {structure:?}: no size changed while an input waited"
            );
        }
    }
}

#[test]
fn av1_layers_change_size() {
    resized_layers::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_layers_change_size() {
    resized_layers::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn av1_layers_follow_every_pattern() {
    every_mode::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_layers_follow_every_pattern() {
    every_mode::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

/// A receiver that loses layer `lost.1`, and those above, of unit `lost.0`.
struct Receiver {
    codec: Codec,
    lost: (usize, u8),
    sent: usize,
    /// The numbers of the layers it decoded.
    held: BTreeSet<u64>,
    av1: nc_av1::Decoder,
    vp9: nc_vp9::Decoder,
    /// The highest layer it showed of each unit, and that the unit had.
    shown: Vec<(u8, u8)>,
}

impl Receiver {
    fn receive(&mut self, unit: &SentUnit, pictures: &BTreeMap<(u64, u8), Vec<u8>>, case: &str) {
        let is_lost = self.sent == self.lost.0;
        self.sent += 1;
        let mut kept: Vec<nc_encoder::LayerFrameMetadata> = Vec::new();
        for layer in &unit.layers {
            let below = !layer.inter_layer_ref
                || kept
                    .last()
                    .is_some_and(|l| l.spatial_id + 1 == layer.spatial_id);
            let held = |number: u64| {
                self.held.contains(&number) || kept.iter().any(|l| l.picture_index == number)
            };
            let arrived = !is_lost || layer.spatial_id < self.lost.1;
            if arrived && below && layer.references.iter().all(held) {
                kept.push(*layer);
            }
        }
        let has = unit.layers.last().unwrap().spatial_id;
        let Some(top) = kept.last().map(|l| l.spatial_id) else {
            self.shown.push((0, u8::MAX));
            return;
        };
        self.held.extend(kept.iter().map(|l| l.picture_index));
        let ids: BTreeSet<u8> = kept.iter().map(|l| l.spatial_id).collect();
        let picture = if self.codec == Codec::Av1 {
            let data = nc_av1::filter_temporal_unit_layers(&unit.data, |_, s| ids.contains(&s));
            picture_bytes(&self.av1.decode(&data.unwrap()).unwrap())
        } else {
            let ranges: Vec<_> = kept
                .iter()
                .map(|l| l.byte_offset..l.byte_offset + l.byte_len)
                .collect();
            let data = nc_vp9::filter_superframe_ranges(&unit.data, &ranges).unwrap();
            picture_bytes(&self.vp9.decode(&data).unwrap())
        };
        let input = unit.shows.input;
        assert!(
            picture == pictures[&(input, top)],
            "{case}: input {input}, S{top}"
        );
        self.shown.push((top, has));
    }
}

/// Answers between a loss and its report.
const LATE: usize = 2;

/// The last unit that may show a loss in unit `lost`.
fn repaired_by(lost: usize) -> usize {
    lost + LATE + 4
}

fn lost_layers<B: CodecBackend>(codec: Codec) {
    for mode in MODES {
        for structure in STRUCTURES {
            for lost in (4..9).flat_map(|unit| (0..mode.0).map(move |layer| (unit, layer))) {
                let case = format!("{codec:?}, {mode:?}, {structure:?}, lost {lost:?}");
                let mut encoder = encoder::<B>(codec, mode, structure, 0.);
                let mut units = SentUnits::new(&encoder);
                let mut receiver = Receiver {
                    codec,
                    lost,
                    sent: 0,
                    held: BTreeSet::new(),
                    av1: nc_av1::Decoder::new(),
                    vp9: nc_vp9::Decoder::new(),
                    shown: Vec::new(),
                };
                let mut pictures = BTreeMap::new();
                let mut due: Option<(usize, u64)> = None;
                let coded = Coded::of(&mut encoder, |encoder, _, answer| {
                    let Some(answer) = answer else { return };
                    for layer in &answer.layers {
                        let id = layer.spatial_id;
                        let picture = encoder.layer_reconstruction(id).unwrap();
                        pictures.insert((answer.metadata.input, id), picture_bytes(picture));
                    }
                    if let Some((wait, unit)) = &mut due {
                        *wait -= 1;
                        if *wait == 0 {
                            for picture in units.coded_with(*unit) {
                                for layer in lost.1..mode.0 {
                                    encoder.report_layer_loss(picture, layer);
                                }
                            }
                            due = None;
                        }
                    }
                    for unit in units.push(answer.clone()) {
                        if receiver.sent == lost.0 {
                            due = Some((LATE, unit.shows.index));
                        }
                        receiver.receive(&unit, &pictures, &case);
                    }
                });
                let keys = coded.frames.iter().map(|f| f.metadata.frame_type);
                let keys = keys.filter(|&t| t == FrameType::Key).count();
                assert!(keys == 1 || lost.1 == 0, "{case}: {keys} keys");
                assert!(
                    due.is_none() && receiver.sent > repaired_by(lost.0),
                    "{case}"
                );
                let (shown, has) = receiver.shown[lost.0];
                assert!(shown != has || lost.1 > has, "{case}: nothing lost");
                // The report is LATE answers old when the repair is coded, at most a
                // mini-GOP later.
                let repaired = repaired_by(lost.0);
                for (at, &(shown, has)) in receiver.shown.iter().enumerate() {
                    let whole = shown == has;
                    let due = at < lost.0 || at > repaired;
                    assert!(whole || !due, "{case}: unit {at} shows S{shown} of S{has}");
                }
            }
        }
    }
}

#[test]
fn av1_lost_layers_are_repaired() {
    lost_layers::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_lost_layers_are_repaired() {
    lost_layers::<nc_vp9::Vp9Backend>(Codec::Vp9);
}
