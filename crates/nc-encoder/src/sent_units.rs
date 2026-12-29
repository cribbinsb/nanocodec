//! What a stream is sent as: units that show one picture each, in the order a
//! container or a receiver takes them. The one framing every caller (the CLI's
//! containers, the C API, RTP, the browser module) uses.
//!
//! In most streams a unit is one coded picture. With a frame of delay
//! (`delay.rs`) AV1 and VP9 code the picture shown second of a pair, the
//! anchor, first and hidden, and a unit must show exactly one picture (AV1 §7.5
//! "temporal unit", VP9 Annex B), so the pair is framed again:
//!
//! ```text
//! coded     anchor 2 (hidden) | picture 1, "show 2"
//! sent      [anchor 2, picture 1]  shows 1      ["show 2"]  shows 2
//! ```
//!
//! Units then leave in display order. H.264, HEVC and VVC units leave in
//! decoding order, each stamped with its own picture's time, and the receiver
//! puts them in order; so do AV2's.

mod layered;

use std::collections::VecDeque;

use crate::backend::{CodecBackend, FrameType};
use crate::delay::delays_output;
use crate::encoder::{EncodedFrame, Encoder, FrameMetadata, LayerFrameMetadata};
use crate::feedback::ReferencedFrames;
use crate::spatial::SpatialFraming;

/// Divides a hidden anchor and what follows it, joined, into units that show one
/// picture each ([`CodecBackend::SPLIT_PAIR`]).
pub type PairSplitter = fn(&[u8]) -> Vec<&[u8]>;

/// Units remembered for later references and a receiver's reports: as many
/// as pictures that may still be referred to (`MAX_REFERENCE_AGE`).
const REMEMBERED_UNITS: usize = 256;

/// One unit to send or store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentUnit {
    /// Its bytes.
    pub data: Vec<u8>,
    /// The picture it shows; a stand-in's own where it is a unit by itself. Its
    /// index names the unit.
    pub shows: FrameMetadata,
    /// The spatial layers of that picture ([`EncodedFrame::layers`]). With a frame of
    /// delay a layer's bytes hold all its pictures and headers in the unit, and
    /// `picture_index` and `references` count the layers as they are sent, one more
    /// for each.
    pub layers: Vec<LayerFrameMetadata>,
    /// The pictures coded in it, in decoding order: usually the one it shows, both
    /// of a pair, or none.
    pub codes: Vec<u64>,
    /// The units that must have been decoded before it, by name.
    pub references: Vec<u64>,
    /// Its number in the order units are sent, one more for each: what a
    /// transport's descriptor counts ([`crate::rtp_layer_frames`]). Without a frame
    /// of delay, the name.
    pub number: u64,
    /// The numbers of `references`.
    pub reference_numbers: Vec<u64>,
    /// No later unit needs it: a picture between two anchors, or a header that
    /// only shows a picture. Always false without a frame of delay, where the
    /// temporal layer says so.
    pub disposable: bool,
}

/// Turns the frames an encoder returns into the units to send.
#[derive(Debug, Clone)]
pub struct SentUnits {
    /// `None` where every frame with data is a unit as it is.
    split: Option<PairFraming>,
    /// The input shown next ([`FrameMetadata::input`]).
    next: u64,
    /// A hidden anchor waiting for the picture shown before it.
    anchor: Option<EncodedFrame>,
    /// The latest units of a stream with a frame of delay.
    sent: Option<Sent>,
}

/// How a pair becomes units, in a codec that hides the anchor.
#[derive(Debug, Clone, Copy)]
enum PairFraming {
    Pictures(PairSplitter),
    /// Of a spatial stream (`sent_units/layered.rs`).
    Layers(SpatialFraming),
}

/// A unit put together, before it is numbered.
struct Framed {
    unit: SentUnit,
    /// The pictures coded in each of `unit.layers`, as the encoder numbers them.
    pictures: Vec<Vec<u64>>,
}

/// The units sent of a stream whose pictures are not sent in the order of their
/// indices.
#[derive(Debug, Clone, Default)]
struct Sent {
    /// The number of the next unit.
    next: u64,
    /// The latest units, oldest first.
    units: VecDeque<Remembered>,
}

#[derive(Debug, Clone)]
struct Remembered {
    name: u64,
    number: u64,
    codes: Vec<u64>,
    /// Each layer's number and the pictures coded in it, in a spatial stream.
    layers: Vec<(u64, Vec<u64>)>,
}

impl Framed {
    /// A unit without spatial layers.
    fn of(unit: SentUnit) -> Self {
        Self {
            unit,
            pictures: Vec::new(),
        }
    }

    /// `frame` as a unit of its own; `None` if there is nothing to send.
    fn whole(frame: EncodedFrame) -> Option<Self> {
        let unit = whole(frame)?;
        let pictures = unit.layers.iter().map(|l| vec![l.picture_index]).collect();
        Some(Self { unit, pictures })
    }
}

impl Sent {
    /// Number `unit`, next to be sent, and name the units that carry the pictures
    /// it refers to.
    fn add(&mut self, framed: Framed) -> SentUnit {
        let mut unit = framed.unit;
        if !unit.layers.is_empty() {
            return self.add_layered(unit, framed.pictures);
        }
        let carriers: Vec<&Remembered> = unit
            .references
            .iter()
            .filter_map(|picture| self.units.iter().rfind(|u| u.codes.contains(picture)))
            .collect();
        unit.reference_numbers = carriers.iter().map(|u| u.number).collect();
        unit.references = carriers.iter().map(|u| u.name).collect();
        unit.disposable = self.is_apart(&unit);
        unit.number = self.next;
        self.next += 1;
        self.remember(&unit, Vec::new());
        unit
    }

    /// [`Self::add`] of a unit of spatial layers, `pictures` coded in each: every
    /// layer has a number of its own.
    fn add_layered(&mut self, mut unit: SentUnit, pictures: Vec<Vec<u64>>) -> SentUnit {
        if unit.shows.frame_type == FrameType::Key {
            // Nothing refers past it, and after a new size the encoder numbers its
            // pictures from 0 again (`Encoder::set_resolution`).
            self.units.clear();
        }
        unit.disposable = self.is_apart(&unit);
        unit.number = self.next;
        let mut layers: Vec<(u64, Vec<u64>)> = Vec::with_capacity(pictures.len());
        for (layer, coded) in unit.layers.iter_mut().zip(pictures) {
            let mut numbers = ReferencedFrames::NONE;
            for picture in layer.references.iter() {
                let holds = |(_, coded): &&(u64, Vec<u64>)| coded.contains(&picture);
                if let Some((number, _)) = layers.iter().find(holds) {
                    numbers = numbers.with([*number]);
                    continue;
                }
                let earlier = self.units.iter().rev().find_map(|u| {
                    let (number, _) = u.layers.iter().find(holds)?;
                    Some((*number, u.name, u.number))
                });
                if let Some((number, name, first)) = earlier {
                    numbers = numbers.with([number]);
                    if !unit.references.contains(&name) {
                        unit.references.push(name);
                        unit.reference_numbers.push(first);
                    }
                }
            }
            (layer.picture_index, layer.references) = (self.next, numbers);
            layers.push((self.next, coded));
            self.next += 1;
        }
        self.remember(&unit, layers);
        unit
    }

    /// Whether no later unit needs `unit`.
    fn is_apart(&self, unit: &SentUnit) -> bool {
        // Nothing predicts from a picture coded after one shown later.
        let later = |&picture: &u64| {
            self.units
                .iter()
                .any(|u| u.codes.iter().any(|&c| c > picture))
        };
        unit.codes.iter().all(later)
    }

    fn remember(&mut self, unit: &SentUnit, layers: Vec<(u64, Vec<u64>)>) {
        if self.units.len() == REMEMBERED_UNITS {
            self.units.pop_front();
        }
        self.units.push_back(Remembered {
            name: unit.shows.index,
            number: unit.number,
            codes: unit.codes.clone(),
            layers,
        });
    }
}

impl SentUnits {
    /// The units of `encoder`'s stream, from its first frame on.
    #[must_use]
    pub fn new<B: CodecBackend>(encoder: &Encoder<B>) -> Self {
        let delayed = delays_output(&encoder.config().params);
        Self {
            split: B::SPLIT_PAIR.filter(|_| delayed).map(|split| {
                if encoder.spatial_config().is_some() {
                    PairFraming::Layers(B::SPATIAL_FRAMING)
                } else {
                    PairFraming::Pictures(split)
                }
            }),
            next: 0,
            anchor: None,
            sent: delayed.then(Sent::default),
        }
    }

    /// The encoder returned `frame`: the units now complete, none where nothing
    /// is to be sent (yet).
    pub fn push(&mut self, frame: EncodedFrame) -> Vec<SentUnit> {
        let units = self.framed(frame).into_iter();
        match &mut self.sent {
            Some(sent) => units.map(|framed| sent.add(framed)).collect(),
            None => units.map(|framed| framed.unit).collect(),
        }
    }

    /// [`Self::push`] before the frames are numbered.
    fn framed(&mut self, frame: EncodedFrame) -> Vec<Framed> {
        let Some(split) = self.split else {
            return Framed::whole(frame).into_iter().collect();
        };
        if frame.metadata.codes_picture() && frame.metadata.input != self.next {
            self.anchor = Some(frame);
            return Vec::new();
        }
        self.next = frame.metadata.input + 1;
        let Some(anchor) = self.anchor.take() else {
            return Framed::whole(frame).into_iter().collect();
        };
        self.next = anchor.metadata.input + 1;
        match split {
            PairFraming::Layers(framing) => layered::pair(framing, &anchor, &frame),
            PairFraming::Pictures(split) if frame.metadata.codes_picture() => {
                pair(split, &anchor, &frame).map(Framed::of).into()
            }
            PairFraming::Pictures(split) => {
                vec![Framed::of(shown_late(split, &anchor, &frame.data))]
            }
        }
    }

    /// The pictures coded in unit `name`: what to report to the encoder
    /// ([`crate::Encoder::report_loss`], [`crate::Encoder::acknowledge`]) when a
    /// receiver names that unit.
    #[must_use]
    pub fn coded_with(&self, name: u64) -> Vec<u64> {
        let mut units = self.sent.iter().flat_map(|sent| &sent.units);
        units
            .rfind(|unit| unit.name == name)
            .map_or_else(|| vec![name], |unit| unit.codes.clone())
    }
}

impl SentUnit {
    /// `frame` as a unit of its own, as in a stream without a frame of delay;
    /// `None` if there is nothing to send.
    #[must_use]
    pub fn of(frame: EncodedFrame) -> Option<Self> {
        whole(frame)
    }
}

/// The hidden `anchor` and the picture `between` as two units.
fn pair(split: PairSplitter, anchor: &EncodedFrame, between: &EncodedFrame) -> [SentUnit; 2] {
    let (hidden, shown) = (anchor.metadata, between.metadata);
    let mut references: Vec<u64> = hidden.references.iter().collect();
    for reference in shown.references.iter() {
        if reference != hidden.index && !references.contains(&reference) {
            references.push(reference);
        }
    }
    let joined = [&anchor.data[..], &between.data].concat();
    let units = split(&joined);
    let [first, second] = units[..] else {
        unreachable!("a pair shows two pictures");
    };
    let mut shown = shown;
    // The unit can be left out only where both its pictures can.
    shown.temporal_layer = shown.temporal_layer.min(hidden.temporal_layer);
    [
        unit(first, shown, vec![hidden.index, shown.index], references),
        unit(second, hidden, Vec::new(), vec![hidden.index]),
    ]
}

/// `frame` as a unit of its own; `None` if there is nothing to send.
fn whole(frame: EncodedFrame) -> Option<SentUnit> {
    let shows = frame.metadata;
    let codes = shows.codes_picture().then_some(shows.index);
    let references = shows.references.iter().collect();
    (!frame.data.is_empty()).then(|| SentUnit {
        layers: frame.layers,
        ..unit(&frame.data, shows, codes.into_iter().collect(), references)
    })
}

/// The hidden `anchor` whose picture between was dropped: the one unit that
/// `stand_in` completes, which shows it.
fn shown_late(split: PairSplitter, anchor: &EncodedFrame, stand_in: &[u8]) -> SentUnit {
    let shows = anchor.metadata;
    let joined = [&anchor.data[..], stand_in].concat();
    debug_assert_eq!(split(&joined).len(), 1, "an anchor alone is one unit");
    unit(
        &joined,
        shows,
        vec![shows.index],
        shows.references.iter().collect(),
    )
}

/// A unit as a stream without a frame of delay numbers it.
fn unit(data: &[u8], shows: FrameMetadata, codes: Vec<u64>, references: Vec<u64>) -> SentUnit {
    SentUnit {
        data: data.to_vec(),
        shows,
        layers: Vec::new(),
        codes,
        number: shows.index,
        reference_numbers: references.clone(),
        references,
        disposable: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 9 after a picture between shows the anchor, in a unit of its own.
    fn cut(pair: &[u8]) -> Vec<&[u8]> {
        match pair.len() {
            3 => vec![&pair[..2], &pair[2..]],
            _ => vec![pair],
        }
    }

    fn units(split: Option<PairSplitter>) -> SentUnits {
        SentUnits {
            split: split.map(PairFraming::Pictures),
            next: 0,
            anchor: None,
            sent: Some(Sent::default()),
        }
    }

    /// Input `input` as coded picture `index`.
    fn frame(input: u64, index: u64, data: &[u8], references: [Option<u64>; 2]) -> EncodedFrame {
        EncodedFrame {
            data: data.to_vec(),
            metadata: FrameMetadata {
                index,
                input,
                frame_type: FrameType::Inter,
                temporal_layer: 0,
                timestamp_us: input as i64 * 10,
                dropped: false,
                stands_in: false,
                held: false,
                repeat: false,
                quantizer: 0,
                references: ReferencedFrames::from_pair(references[0], references[1]),
                context_saved: false,
                anchor: false,
                small_anchor: false,
                rate_misprediction: None,
            },
            layers: Vec::new(),
            shows: Vec::new(),
        }
    }

    fn dropped(input: u64, data: &[u8]) -> EncodedFrame {
        let mut frame = frame(input, input, data, [None, None]);
        frame.metadata.stands_in = !data.is_empty();
        frame.metadata.dropped = data.is_empty();
        frame
    }

    #[test]
    fn a_hidden_anchor_shares_the_unit_of_the_picture_before_it() {
        let mut sent = units(Some(cut));
        assert_eq!(sent.push(frame(0, 0, &[0], [None, None])).len(), 1);
        assert_eq!(sent.push(frame(2, 2, &[2], [Some(0), None])), []);
        let pair = sent.push(frame(1, 1, &[1, 9], [Some(0), Some(2)]));
        let summary: Vec<_> = pair
            .iter()
            .map(|u| (&u.data[..], u.shows.index, &u.references[..]))
            .collect();
        assert_eq!(
            summary,
            [(&[2, 1][..], 1, &[0][..]), (&[9][..], 2, &[1][..])]
        );
        assert_eq!((&pair[0].codes[..], pair[1].codes.len()), (&[2, 1][..], 0));
        assert_eq!(sent.coded_with(1), [2, 1]);
        assert_eq!(sent.coded_with(2), []);
        assert_eq!((pair[0].number, pair[1].number), (1, 2));
        assert!(!pair[0].disposable && pair[1].disposable);
        // In order again: picture 2 is in the unit that shows 1.
        let next = &sent.push(frame(3, 3, &[3], [Some(2), None]))[0];
        assert_eq!((&next.references[..], next.number), (&[1][..], 3));
        assert!(!next.disposable);
    }

    #[test]
    fn pictures_out_of_order_are_numbered_as_they_are_sent() {
        let mut sent = units(None);
        sent.push(frame(0, 0, &[0], [None, None]));
        let anchor = &sent.push(frame(2, 2, &[2], [Some(0), None]))[0];
        assert_eq!((anchor.number, anchor.disposable), (1, false));
        let between = &sent.push(frame(1, 1, &[1], [Some(0), Some(2)]))[0];
        assert_eq!((between.number, between.disposable), (2, true));
        assert_eq!(between.references, [0, 2]);
        assert_eq!(between.reference_numbers, [0, 1]);
    }

    #[test]
    fn an_input_not_coded_has_no_unit_or_completes_the_anchors() {
        let mut sent = units(Some(cut));
        sent.push(frame(0, 0, &[0], [None, None]));
        assert_eq!(sent.push(dropped(1, &[])), []);
        assert_eq!(sent.push(frame(3, 3, &[3], [Some(0), None])), []);
        let units = sent.push(dropped(2, &[9]));
        assert_eq!(units.len(), 1);
        assert_eq!((&units[0].data[..], units[0].shows.index), (&[3, 9][..], 3));
        assert_eq!(units[0].codes, [3]);
        assert_eq!(sent.push(frame(4, 4, &[4], [Some(3), None])).len(), 1);
    }

    #[test]
    fn other_codecs_send_every_picture_as_it_is_coded() {
        let mut sent = units(None);
        for input in [0, 2, 1] {
            let sent = sent.push(frame(input, input, &[1], [None, None]));
            assert_eq!(sent[0].shows.input, input);
        }
        assert_eq!(sent.push(dropped(3, &[])), []);
        // AV2's stand-in is a unit that codes no picture of its own.
        let stand_in = sent.push(dropped(4, &[7]));
        assert_eq!(stand_in[0].codes, []);
    }
}
