//! The units of a pair in a spatial stream with a frame of delay (`delay.rs`), whose
//! codec hides an anchor until its turn (AV1, VP9): which layer pictures and
//! headers go in which unit, and what the units' framing adds.
//!
//! ```text
//! coded    S0a S1a (hidden) | S0b S1b
//! sent     [S0a S0b S1a S1b]  shows b      [show S0a, show S1a]  shows a
//! ```
//!
//! A unit lists its layers bottom up (AV1 §7.5: `spatial_id` does not decrease), and
//! each layer in it ends in exactly one picture shown (same clause). So a
//! layer whose picture between is missing, dropped by rate control or not due,
//! has its anchor in the second unit, right before the header that shows it.
//! Without any picture between, one unit carries and shows the anchors.

use crate::spatial::MAX_SPATIAL_LAYERS;

/// How a codec frames the pictures of a spatial unit
/// ([`crate::CodecBackend::SPATIAL_FRAMING`]).
#[derive(Debug, Clone, Copy)]
pub struct SpatialFraming {
    /// What starts a unit, written with the base layer's picture where the unit
    /// starts with one (AV1: the temporal delimiter).
    pub start: &'static [u8],
    /// Finish a unit's bytes, the pictures of the given lengths (VP9: the superframe
    /// index, Annex B).
    pub finish: fn(&mut Vec<u8>, &[usize]),
}

impl SpatialFraming {
    /// Units that are their pictures' bytes, joined.
    pub const NONE: Self = Self {
        start: &[],
        finish: |_, _| {},
    };
}

/// One part of a unit: a coded picture of a spatial layer, or the header that shows
/// a hidden one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnitPart {
    Anchor(usize),
    Between(usize),
    Show(usize),
}

/// The layers of a pair that have an anchor, that of them have it hidden, and that
/// have a picture between, by `spatial_id`.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PairLayers {
    pub anchor: [bool; MAX_SPATIAL_LAYERS],
    pub hidden: [bool; MAX_SPATIAL_LAYERS],
    pub between: [bool; MAX_SPATIAL_LAYERS],
}

impl PairLayers {
    /// The parts of the unit that shows the pictures between (empty without any)
    /// and of the one that shows the anchors.
    pub(crate) fn units(&self) -> [Vec<UnitPart>; 2] {
        let mut units = [Vec::new(), Vec::new()];
        for layer in 0..MAX_SPATIAL_LAYERS {
            if self.anchor[layer] {
                units[usize::from(!self.between[layer])].push(UnitPart::Anchor(layer));
            }
            if self.between[layer] {
                units[0].push(UnitPart::Between(layer));
            }
            if self.hidden[layer] {
                units[1].push(UnitPart::Show(layer));
            }
        }
        units
    }
}

/// The header that shows a hidden anchor's layer ([`crate::EncodedFrame::shows`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayerShow {
    /// The layer (`0` = base).
    pub spatial_id: u8,
    /// Start offset of the header in [`crate::EncodedFrame::data`].
    pub byte_offset: usize,
    /// Its length, bytes.
    pub byte_len: usize,
}

/// An anchor unit coded and not yet shown.
#[derive(Debug, Clone, Default)]
pub(crate) struct HiddenUnit {
    /// Each layer's picture, bytes; `None` where the layer has none in the unit.
    pub lengths: [Option<usize>; MAX_SPATIAL_LAYERS],
    /// What shows each hidden layer; empty where the layer needs nothing.
    pub shows: [Vec<u8>; MAX_SPATIAL_LAYERS],
}

impl HiddenUnit {
    /// Append the headers that show the anchors to `data`; where each is.
    pub(crate) fn append_shows(&self, data: &mut Vec<u8>) -> Vec<LayerShow> {
        let hidden = (0u8..)
            .zip(&self.shows)
            .filter(|(_, show)| !show.is_empty());
        hidden
            .map(|(spatial_id, show)| {
                let byte_offset = data.len();
                data.extend_from_slice(show);
                LayerShow {
                    spatial_id,
                    byte_offset,
                    byte_len: show.len(),
                }
            })
            .collect()
    }

    /// Bytes the pair takes beside its pictures: the headers that show the anchors
    /// and the framing of its units (`overhead`, the codec's for pictures of given
    /// lengths and the last byte of a lone one), where the unit between has
    /// pictures of `between` bytes.
    pub(crate) fn container_bytes(
        &self,
        between: &[Option<usize>; MAX_SPATIAL_LAYERS],
        framing: SpatialFraming,
        overhead: impl Fn(&[usize], Option<u8>) -> usize,
    ) -> usize {
        let layers = PairLayers {
            anchor: self.lengths.map(|length| length.is_some()),
            hidden: self.shows.each_ref().map(|show| !show.is_empty()),
            between: between.map(|length| length.is_some()),
        };
        let mut bytes: usize = self.shows.iter().map(Vec::len).sum();
        for unit in layers.units().iter().filter(|unit| !unit.is_empty()) {
            let length = |part: &UnitPart| match *part {
                UnitPart::Anchor(layer) => self.lengths[layer].unwrap_or(0),
                UnitPart::Between(layer) => between[layer].unwrap_or(0),
                UnitPart::Show(layer) => self.shows[layer].len(),
            };
            let lengths: Vec<usize> = unit.iter().map(length).collect();
            // A lone part is a header that shows a picture: the base layer always has
            // its anchor, in the first unit with a picture between.
            let last = match unit.last() {
                Some(&UnitPart::Show(layer)) => self.shows[layer].last().copied(),
                _ => None,
            };
            bytes += overhead(&lengths, last);
            if unit[0] != UnitPart::Anchor(0) {
                bytes += framing.start.len();
            }
        }
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::UnitPart::{Anchor, Between, Show};
    use super::*;

    fn units(anchor: usize, hidden: usize, between: usize) -> [Vec<UnitPart>; 2] {
        let first = |count: usize| std::array::from_fn(|layer| layer < count);
        PairLayers {
            anchor: first(anchor),
            hidden: first(hidden),
            between: first(between),
        }
        .units()
    }

    #[test]
    fn each_layer_ends_in_one_picture_shown_a_unit() {
        assert_eq!(
            units(2, 2, 2),
            [
                vec![Anchor(0), Between(0), Anchor(1), Between(1)],
                vec![Show(0), Show(1)]
            ]
        );
        // The top layer's picture between dropped, then all.
        assert_eq!(
            units(2, 2, 1),
            [
                vec![Anchor(0), Between(0)],
                vec![Show(0), Anchor(1), Show(1)]
            ]
        );
        assert_eq!(
            units(2, 2, 0),
            [vec![], vec![Anchor(0), Show(0), Anchor(1), Show(1)]]
        );
        // A decimated top layer, due in either unit; its picture is shown at once.
        assert_eq!(
            units(2, 1, 1),
            [vec![Anchor(0), Between(0)], vec![Show(0), Anchor(1)]]
        );
        assert_eq!(
            units(1, 1, 2),
            [vec![Anchor(0), Between(0), Between(1)], vec![Show(0)]]
        );
    }
}
