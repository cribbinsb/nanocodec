//! `--simulate-loss FRAME[:LAYER]`: a coded frame, or one spatial layer of it, is
//! reported lost and left out of the stream, and every other one acknowledged at
//! once. With a frame of delay what cannot be decoded without it is lost with it:
//! the pictures coded before the encoder could repair it, and both pictures of a pair
//! that is sent as one unit.

use nc_encoder::{
    Codec, CodecBackend, EncodedFrame, Encoder, FrameMetadata, FrameType, LayerFrameMetadata,
    SentUnit,
};

/// `--simulate-loss FRAME[:SPATIAL_ID]`.
#[derive(Clone, Copy, Debug)]
pub struct SimulatedLoss {
    frame: u64,
    spatial_id: Option<u8>,
}

impl std::str::FromStr for SimulatedLoss {
    type Err = String;

    fn from_str(spec: &str) -> Result<Self, String> {
        let bad =
            || format!("bad value for --simulate-loss: {spec} (expected FRAME or FRAME:LAYER)");
        let (frame, layer) = match spec.split_once(':') {
            Some((frame, layer)) => (frame, Some(layer)),
            None => (spec, None),
        };
        Ok(Self {
            frame: frame.parse().map_err(|_| bad())?,
            spatial_id: layer.map(str::parse).transpose().map_err(|_| bad())?,
        })
    }
}

/// A named spatial layer must be one the encoder codes (its resolved
/// configuration: presets and fixed-QP settings applied).
pub fn check<B: CodecBackend>(
    loss: Option<SimulatedLoss>,
    encoder: &Encoder<B>,
) -> Result<(), String> {
    let layers = encoder.spatial_config().map_or(1, |spatial| spatial.layers);
    match loss.and_then(|loss| loss.spatial_id) {
        Some(layer) if layer >= layers => Err(format!(
            "--simulate-loss names spatial layer {layer}; the stream codes {layers} spatial \
             layer(s), numbered from 0"
        )),
        _ => Ok(()),
    }
}

/// What `--simulate-loss` left out so far.
pub struct SimulatedLosses {
    asked: Option<SimulatedLoss>,
    delayed: bool,
    /// A picture coded early shares the unit of the one shown before it
    /// (`CodecBackend::SPLIT_PAIR`).
    pairs_share_unit: bool,
    /// Frames lost whole, by index.
    lost: Vec<u64>,
    /// Layer pictures lost, by [`LayerFrameMetadata::picture_index`].
    lost_layers: Vec<u64>,
    /// The layers whose anchor, not shown yet, is lost.
    hidden_lost: u8,
    /// The highest index so far.
    last: u64,
}

/// The set of every layer.
const ALL_LAYERS: u8 = u8::MAX;

/// Whether the set of layers `mask` has `spatial_id`.
const fn has(mask: u8, spatial_id: u8) -> bool {
    mask & (1 << spatial_id) != 0
}

impl SimulatedLosses {
    pub fn new<B: CodecBackend>(asked: Option<SimulatedLoss>, encoder: &Encoder<B>) -> Self {
        Self {
            asked,
            delayed: nc_encoder::delays_output(&encoder.config().params),
            pairs_share_unit: B::SPLIT_PAIR.is_some(),
            lost: Vec::new(),
            lost_layers: Vec::new(),
            hidden_lost: 0,
            last: 0,
        }
    }

    /// Lose `frame`, or layers of it, if it is time, and tell `encoder` what arrived.
    /// Whether the whole frame is lost.
    pub fn apply<B: CodecBackend>(
        &mut self,
        frame: &mut EncodedFrame,
        encoder: &mut Encoder<B>,
    ) -> Result<bool, String> {
        let Some(asked) = self.asked else {
            return Ok(false);
        };
        let index = frame.metadata.index;
        if !frame.metadata.codes_picture() {
            // Nothing makes it lost: after a lost anchor the picture before it is never
            // dropped, as the reported loss protects the picture coded next.
            self.coded_early(index);
            if self.hidden_lost != 0 {
                remove_layers(frame, 0, std::mem::take(&mut self.hidden_lost));
            }
            return Ok(false);
        }
        if frame.metadata.frame_type == FrameType::Key {
            // Nothing after it needs what came before, and in a stream with spatial
            // layers a new size numbers from 0 again.
            self.lost.clear();
            self.lost_layers.clear();
            self.last = index;
        }
        let between = index < self.last;
        let early = self.coded_early(index);
        // One unit with the picture between, which is the one asked for.
        let named =
            index == asked.frame || (early && self.pairs_share_unit && index == asked.frame + 1);
        // Without the base layer the whole unit is lost.
        let named_layers = match asked.spatial_id {
            _ if !named => 0,
            Some(layer) if layer > 0 => 1 << layer,
            _ => ALL_LAYERS,
        };
        let lost = self.lost_layers(&frame.layers, named_layers);
        let whole = if frame.layers.is_empty() {
            named || self.needs_lost(&frame.metadata)
        } else {
            let with_anchor = between && self.pairs_share_unit && self.lost.contains(&(index + 1));
            with_anchor || frame.layers.iter().all(|l| has(lost, l.spatial_id))
        };
        if whole {
            self.lost.push(index);
            let layers = frame.layers.iter().map(|layer| layer.picture_index);
            self.lost_layers.extend(layers);
            encoder.report_loss(index);
            return Ok(true);
        }
        // A spatial unit that loses one layer is still sent.
        if lost == 0 && self.hidden_lost == 0 {
            encoder.acknowledge(index);
            return Ok(false);
        }
        for layer in &frame.layers {
            if has(lost, layer.spatial_id) {
                self.lost_layers.push(layer.picture_index);
                encoder.report_layer_loss(index, layer.spatial_id);
            } else {
                encoder.acknowledge_layer(index, layer.spatial_id);
            }
        }
        if early || between {
            // The codec's framing comes with the other of the pair
            // (`nc_encoder::SentUnits`).
            let shows = std::mem::take(&mut self.hidden_lost);
            remove_layers(frame, lost, shows);
            self.hidden_lost = if early { lost } else { 0 };
        } else {
            filter_unit(encoder.config().codec, frame, lost)?;
        }
        Ok(false)
    }

    /// Whether input `index`, whose turn it is, comes before the one shown before it.
    fn coded_early(&mut self, index: u64) -> bool {
        let early = self.delayed && index > self.last + 1;
        self.last = self.last.max(index);
        early
    }

    /// Whether the picture of `metadata` cannot be decoded for want of a lost one,
    /// coded before the encoder repaired it: with a frame of delay only. In a stream
    /// without spatial layers, whose references are named by index.
    fn needs_lost(&self, metadata: &FrameMetadata) -> bool {
        self.delayed && metadata.references.iter().any(|r| self.lost.contains(&r))
    }

    /// The set of `layers` lost, `named` among them: with each those that predict from
    /// it.
    fn lost_layers(&self, layers: &[LayerFrameMetadata], named: u8) -> u8 {
        layers.iter().fold(0, |lost, layer| {
            let sid = layer.spatial_id;
            let from_below = sid > 0 && layer.inter_layer_ref && has(lost, sid - 1);
            let from_before = self.delayed
                && layer
                    .references
                    .iter()
                    .any(|r| self.lost_layers.contains(&r));
            if has(named, sid) || from_below || from_before {
                lost | (1 << sid)
            } else {
                lost
            }
        })
    }

    /// Those of `units` that neither code nor show a lost frame.
    pub fn received(&self, mut units: Vec<SentUnit>) -> Vec<SentUnit> {
        units.retain(|unit| {
            let mut pictures = unit.codes.iter().chain([&unit.shows.index]);
            pictures.all(|index| !self.lost.contains(index))
        });
        units
    }
}

/// Take the pictures of the layers `lost` out of `frame`, not framed yet, and the
/// headers that show those of `shows`.
fn remove_layers(frame: &mut EncodedFrame, lost: u8, shows: u8) {
    let coded = std::mem::take(&mut frame.data);
    let data = &mut frame.data;
    let mut keep = |offset: &mut usize, len: usize| {
        let bytes = &coded[*offset..*offset + len];
        *offset = data.len();
        data.extend_from_slice(bytes);
    };
    frame.layers.retain(|layer| !has(lost, layer.spatial_id));
    for layer in &mut frame.layers {
        keep(&mut layer.byte_offset, layer.byte_len);
    }
    frame.shows.retain(|show| !has(shows, show.spatial_id));
    for show in &mut frame.shows {
        keep(&mut show.byte_offset, show.byte_len);
    }
}

/// Take the layers `lost` out of the finished unit `frame`.
fn filter_unit(codec: Codec, frame: &mut EncodedFrame, lost: u8) -> Result<(), String> {
    frame.data = match codec {
        Codec::Av1 => nc_av1::filter_temporal_unit_layers(&frame.data, |_, sid| !has(lost, sid)),
        Codec::Vp9 => {
            let coded: Vec<u8> = frame.layers.iter().map(|l| l.spatial_id).collect();
            nc_vp9::filter_superframe_layers(&frame.data, |index| {
                coded.get(index).is_some_and(|&sid| !has(lost, sid))
            })
        }
        codec => return Err(format!("{codec:?} does not support spatial layer loss")),
    }
    .map_err(|e| e.to_string())?;
    frame.layers.retain(|layer| !has(lost, layer.spatial_id));
    let mut offset = 0;
    let remaining = frame.layers.len();
    for (at, layer) in frame.layers.iter_mut().enumerate() {
        layer.byte_offset = offset;
        if at + 1 == remaining {
            layer.byte_len = frame.data.len().saturating_sub(offset);
        }
        offset += layer.byte_len;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture of the top layer keeps its index though it is dropped, so the next one,
    /// an index further, is no picture coded early.
    #[test]
    fn the_picture_after_a_dropped_one_is_in_its_turn() {
        for delayed in [false, true] {
            let mut losses = SimulatedLosses {
                asked: None,
                delayed,
                pairs_share_unit: true,
                lost: Vec::new(),
                lost_layers: Vec::new(),
                hidden_lost: 0,
                last: 0,
            };
            // Input 5 is dropped; then a pair.
            let early = [1, 2, 3, 4, 5, 6, 8, 7].map(|index| losses.coded_early(index));
            let pair = [false, false, false, false, false, false, delayed, false];
            assert_eq!(early, pair, "delayed {delayed}");
        }
    }
}
