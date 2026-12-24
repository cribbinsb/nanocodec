//! The pair of a spatial stream as the units sent: the anchor unit the encoder
//! returned first and what it returned for the unit between, put together layer
//! by layer (`spatial/pair_framing.rs` gives the order).

use super::{Framed, unit};
use crate::backend::FrameType;
use crate::encoder::{EncodedFrame, LayerFrameMetadata};
use crate::feedback::ReferencedFrames;
use crate::spatial::{MAX_SPATIAL_LAYERS, PairLayers, SpatialFraming, UnitPart};

/// One of the two frames of a pair, its layers by `spatial_id`.
struct Side<'a> {
    frame: &'a EncodedFrame,
    layers: [Option<&'a LayerFrameMetadata>; MAX_SPATIAL_LAYERS],
}

impl<'a> Side<'a> {
    fn new(frame: &'a EncodedFrame) -> Self {
        let mut layers = [None; MAX_SPATIAL_LAYERS];
        for layer in &frame.layers {
            layers[usize::from(layer.spatial_id)] = Some(layer);
        }
        Self { frame, layers }
    }

    fn picture(&self, layer: usize) -> (&'a LayerFrameMetadata, &'a [u8]) {
        let coded = self.layers[layer].expect("the layer has a picture");
        let bytes = coded.byte_offset..coded.byte_offset + coded.byte_len;
        (coded, &self.frame.data[bytes])
    }

    fn has(&self) -> [bool; MAX_SPATIAL_LAYERS] {
        self.layers.map(|layer| layer.is_some())
    }
}

/// The unit being put together.
#[derive(Default)]
struct Assembly {
    data: Vec<u8>,
    lengths: Vec<usize>,
    /// Each layer in it, and the pictures coded in the layer.
    layers: Vec<LayerFrameMetadata>,
    pictures: Vec<Vec<u64>>,
}

impl Assembly {
    /// Append `bytes` of the layer picture `coded`, or of a header that shows it
    /// where `shows`.
    fn push(&mut self, coded: &LayerFrameMetadata, bytes: &[u8], shows: bool) {
        if self.layers.last().map(|l| l.spatial_id) != Some(coded.spatial_id) {
            let first = self.layers.is_empty();
            self.layers.push(LayerFrameMetadata {
                frame_type: FrameType::Inter,
                // What starts the unit belongs to its first layer.
                byte_offset: if first { 0 } else { self.data.len() },
                references: ReferencedFrames::NONE,
                inter_layer_ref: false,
                ..*coded
            });
            self.pictures.push(Vec::new());
        }
        self.data.extend_from_slice(bytes);
        self.lengths.push(bytes.len());
        let (Some(layer), Some(pictures)) = (self.layers.last_mut(), self.pictures.last_mut())
        else {
            return;
        };
        let needs: Vec<u64> = if shows {
            vec![coded.picture_index]
        } else {
            coded.references.iter().collect()
        };
        let outside = needs.into_iter().filter(|p| !pictures.contains(p));
        let references = layer.references.with(outside);
        // Whoever starts at an intra picture needs nothing from before the unit.
        let intra = [coded.frame_type, layer.frame_type].contains(&FrameType::Key);
        *layer = LayerFrameMetadata {
            frame_type: if intra && references.is_empty() {
                FrameType::Key
            } else {
                FrameType::Inter
            },
            byte_offset: layer.byte_offset,
            byte_len: self.data.len() - layer.byte_offset,
            references,
            inter_layer_ref: layer.inter_layer_ref || (!shows && coded.inter_layer_ref),
            ..*coded
        };
        if !shows {
            pictures.push(coded.picture_index);
        }
    }
}

/// The units of the hidden `anchor` and `between`, what the encoder returned for the
/// input shown before it: two, or one where that has no picture.
pub(super) fn pair(
    framing: SpatialFraming,
    anchor: &EncodedFrame,
    between: &EncodedFrame,
) -> Vec<Framed> {
    let (anchors, betweens) = (Side::new(anchor), Side::new(between));
    let mut shows = [None; MAX_SPATIAL_LAYERS];
    for show in &between.shows {
        let bytes = show.byte_offset..show.byte_offset + show.byte_len;
        shows[usize::from(show.spatial_id)] = Some(&between.data[bytes]);
    }
    let units = PairLayers {
        anchor: anchors.has(),
        hidden: shows.map(|show| show.is_some()),
        between: betweens.has(),
    }
    .units();
    let shown = [between.metadata, anchor.metadata];
    let framed = units
        .iter()
        .zip(shown)
        .filter(|(parts, _)| !parts.is_empty());
    framed
        .map(|(parts, shown)| {
            let mut assembly = Assembly::default();
            if parts[0] != UnitPart::Anchor(0) {
                assembly.data.extend_from_slice(framing.start);
            }
            for part in parts {
                match *part {
                    UnitPart::Anchor(layer) => {
                        let (coded, bytes) = anchors.picture(layer);
                        assembly.push(coded, bytes, false);
                    }
                    UnitPart::Between(layer) => {
                        let (coded, bytes) = betweens.picture(layer);
                        assembly.push(coded, bytes, false);
                    }
                    UnitPart::Show(layer) => {
                        let bytes = shows[layer].expect("a hidden layer is shown");
                        assembly.push(anchors.picture(layer).0, bytes, true);
                    }
                }
            }
            (framing.finish)(&mut assembly.data, &assembly.lengths);
            let side = |is: fn(&UnitPart) -> bool, index| parts.iter().any(is).then_some(index);
            let codes = [
                side(|p| matches!(p, UnitPart::Anchor(_)), anchor.metadata.index),
                side(
                    |p| matches!(p, UnitPart::Between(_)),
                    between.metadata.index,
                ),
            ];
            let mut unit = unit(
                &assembly.data,
                shown,
                codes.into_iter().flatten().collect(),
                Vec::new(),
            );
            unit.layers = assembly.layers;
            Framed {
                unit,
                pictures: assembly.pictures,
            }
        })
        .collect()
}
